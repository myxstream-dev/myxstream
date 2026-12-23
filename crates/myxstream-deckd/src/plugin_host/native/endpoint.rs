//! One deckd-run listener and its single-use launch tickets.

use std::collections::HashMap;
use std::future::{pending, poll_fn};
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::task::{Context, Poll};
use std::time::Duration;

use myxstream_core::secret::Secret;
use myxstream_plugins::launch::{NativeRegistration, registration_value};
use rustix::io::Errno;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, sleep_until, timeout};

const BIND_ATTEMPTS: usize = 16;
const MAX_UNREGISTERED: usize = 64;
const MAX_LAUNCHES: usize = 256;
const ISSUE_TIMEOUT: Duration = Duration::from_secs(5);
const DESCRIPTOR_RETRY: Duration = Duration::from_millis(100);
const ACCEPT_RETRY: Duration = Duration::from_millis(10);
const WARN_INTERVAL: Duration = Duration::from_secs(30);

type Registration = NativeRegistration<TcpStream>;
type Accepted = io::Result<(TcpStream, SocketAddr)>;
type Issue = (bool, oneshot::Sender<io::Result<Ticket>>);
type TicketTable = HashMap<Secret<String>, (bool, oneshot::Sender<Registration>)>;

pub(in crate::plugin_host) struct Ticket {
    pub(in crate::plugin_host) value: Secret<String>,
    pub(in crate::plugin_host) connection: oneshot::Receiver<Registration>,
}

pub(super) struct Endpoint {
    issuer: Issuer,
    task: JoinHandle<()>,
}

#[derive(Clone, Debug)]
pub(crate) struct Issuer {
    requests: mpsc::Sender<Issue>,
    failure: watch::Receiver<Option<String>>,
    port: u16,
}

impl Endpoint {
    pub(super) async fn bind() -> io::Result<Self> {
        let (v4, v6) = bind_loopback(TcpListener::bind).await?;
        Self::start(v4, v6, TcpListener::poll_accept)
    }

    pub(super) fn start(
        v4: TcpListener,
        v6: Option<TcpListener>,
        poll_accept: impl Fn(&TcpListener, &mut Context<'_>) -> Poll<Accepted> + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let port = v4.local_addr()?.port();
        let (requests, inbox) = mpsc::channel(MAX_LAUNCHES);
        let (ended, failure) = watch::channel(None);
        let task = tokio::spawn(serve(v4, v6, inbox, ended, poll_accept));
        Ok(Self {
            issuer: Issuer {
                requests,
                failure,
                port,
            },
            task,
        })
    }

    pub(super) const fn port(&self) -> u16 {
        self.issuer.port()
    }

    pub(super) async fn issue(&self) -> io::Result<Ticket> {
        self.issuer.issue(false).await
    }

    pub(super) const fn issuer(&self) -> &Issuer {
        &self.issuer
    }

    pub(super) async fn close(mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }
}

impl Issuer {
    pub(in crate::plugin_host) const fn port(&self) -> u16 {
        self.port
    }

    pub(in crate::plugin_host) async fn page(&self) -> io::Result<Ticket> {
        self.issue(true).await
    }

    async fn issue(&self, page: bool) -> io::Result<Ticket> {
        timeout(ISSUE_TIMEOUT, async {
            let (send, reply) = oneshot::channel();
            self.requests
                .send((page, send))
                .await
                .map_err(|_| self.closed())?;
            reply.await.map_err(|_| self.closed())?
        })
        .await?
    }

    fn closed(&self) -> io::Error {
        let reason = self
            .failure
            .borrow()
            .as_deref()
            .unwrap_or("plugin endpoint closed")
            .to_owned();
        io::Error::new(ErrorKind::BrokenPipe, reason)
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) async fn bind_loopback(
    bind: impl AsyncFn(SocketAddr) -> io::Result<TcpListener>,
) -> io::Result<(TcpListener, Option<TcpListener>)> {
    for _ in 0..BIND_ATTEMPTS {
        let v4 = bind((Ipv4Addr::LOCALHOST, 0).into()).await?;
        let port = v4.local_addr()?.port();
        match bind((Ipv6Addr::LOCALHOST, port).into()).await {
            Ok(v6) => return Ok((v4, Some(v6))),
            Err(error) if error.kind() == ErrorKind::AddrInUse => {}
            Err(error) if ipv6_unavailable(&error) => return Ok((v4, None)),
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        ErrorKind::AddrInUse,
        "could not bind one port on both loopback addresses",
    ))
}

fn ipv6_unavailable(error: &io::Error) -> bool {
    matches!(
        errno(error),
        Some(Errno::ADDRNOTAVAIL | Errno::AFNOSUPPORT | Errno::PROTONOSUPPORT)
    )
}

fn errno(error: &io::Error) -> Option<Errno> {
    error.raw_os_error().map(Errno::from_raw_os_error)
}

async fn accept(
    v4: &TcpListener,
    v6: Option<&TcpListener>,
    retry_at: Instant,
    poll_accept: &impl Fn(&TcpListener, &mut Context<'_>) -> Poll<Accepted>,
) -> Accepted {
    if retry_at > Instant::now() {
        sleep_until(retry_at).await;
    }
    let accept_v6 = async {
        match v6 {
            Some(v6) => poll_fn(|cx| poll_accept(v6, cx)).await,
            None => pending().await,
        }
    };
    tokio::select! {
        result = poll_fn(|cx| poll_accept(v4, cx)) => result,
        result = accept_v6 => result,
    }
}

async fn serve(
    v4: TcpListener,
    v6: Option<TcpListener>,
    mut inbox: mpsc::Receiver<Issue>,
    ended: watch::Sender<Option<String>>,
    poll_accept: impl Fn(&TcpListener, &mut Context<'_>) -> Poll<Accepted>,
) {
    let mut pending = JoinSet::<Option<Registration>>::new();
    let mut tickets = TicketTable::new();
    let mut errors = AcceptErrors::default();
    let mut retry_at = Instant::now();
    loop {
        tokio::select! {
            request = inbox.recv() => {
                let Some((page, request)) = request else { break };
                let _ = request.send(issue(&mut tickets, page));
            }
            result = pending.join_next(), if !pending.is_empty() => {
                if let Some(Ok(Some(registration))) = result
                    && tickets.get(registration.value())
                        .is_some_and(|(page, _)| *page == registration.is_page())
                    && let Some((_, recipient)) = tickets.remove(registration.value())
                {
                    let _ = recipient.send(registration);
                }
            }
            accepted = accept(&v4, v6.as_ref(), retry_at, &poll_accept) => {
                match accepted {
                    Ok((socket, peer)) => {
                        if peer.ip().is_loopback() && pending.len() < MAX_UNREGISTERED {
                            pending.spawn(NativeRegistration::accept(socket, Instant::now()));
                        }
                    }
                    Err(error) => {
                        let Some(next) = errors.retry_at(&error) else {
                            let reason = format!("plugin endpoint listener lost: {error}");
                            tracing::warn!(%error, "plugin endpoint listener lost");
                            ended.send_replace(Some(reason));
                            inbox.close();
                            break;
                        };
                        retry_at = next;
                    }
                }
            }
        }
    }
    drop(inbox);
    drop(tickets);
    pending.shutdown().await;
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum FailureKind {
    Os(i32),
    Io(ErrorKind),
}

#[derive(Default)]
struct AcceptErrors(HashMap<FailureKind, Instant>);

impl AcceptErrors {
    fn retry_at(&mut self, error: &io::Error) -> Option<Instant> {
        let delay = match errno(error) {
            Some(Errno::BADF | Errno::NOTSOCK | Errno::INVAL) => return None,
            Some(Errno::MFILE | Errno::NFILE) => DESCRIPTOR_RETRY,
            _ => ACCEPT_RETRY,
        };
        let now = Instant::now();
        let key = error
            .raw_os_error()
            .map_or(FailureKind::Io(error.kind()), FailureKind::Os);
        if self
            .0
            .get(&key)
            .is_none_or(|last| now.duration_since(*last) >= WARN_INTERVAL)
        {
            tracing::warn!(%error, "plugin endpoint accept failed; retrying");
            self.0.insert(key, now);
        }
        Some(now + delay)
    }
}

fn issue(tickets: &mut TicketTable, page: bool) -> io::Result<Ticket> {
    tickets.retain(|_, (_, waiting)| !waiting.is_closed());
    if tickets.len() >= MAX_LAUNCHES {
        return Err(io::Error::other("too many pending plugin launches"));
    }
    let value = loop {
        let value = registration_value().map_err(io::Error::other)?;
        if !tickets.contains_key(&value) {
            break value;
        }
    };
    let (send, connection) = oneshot::channel();
    // clone: the endpoint owns the ticket until its recipient redeems it.
    tickets.insert(value.clone(), (page, send));
    Ok(Ticket { value, connection })
}
