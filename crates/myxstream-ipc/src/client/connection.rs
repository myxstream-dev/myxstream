//! One client connection.
//!
//! Each connection is one actor task that owns the socket, the pending-call
//! table and the frame splitter. It reads continuously,
//! so the server's stall window never fires on a live client,
//! and it writes without blocking its reads. Handles talk to it through a
//! bounded command channel; replies come back on per-call `oneshot`s and
//! notifications on a bounded event channel.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::io;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::Interest;
use tokio::net::UnixStream;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, Sleep};
use tracing::Span;

use super::endpoint::Endpoint;
use super::error::{ClientError, Reason};
use super::method::{CONNECT_TIMEOUT, HelloReply, Method, PROTOCOL, SystemHello, TimeoutPolicy};
use super::notify::{Event, NotificationSet, Route};
use crate::codec::{
    EncodeError, FrameSplitter, Inbound, MethodName, NoParams, Payload, RequestId, SplitEvent,
    encode_request, parse_inbound,
};
use crate::error::RpcError;
use crate::limits::Channel;

/// Bytes read from the socket per `read` call.
const READ_CHUNK: usize = 64 * 1_024;
/// Reads per readiness wake-up before the actor looks at its other inputs.
const READS_PER_WAKE: usize = 16;
/// The actor takes no new call while this many request bytes are unwritten,
/// so callers feel the daemon's read gate as back-pressure.
const WRITE_HIGH_WATER: usize = 64 * 1_024;
/// Queued calls between the handles and the actor.
const COMMAND_CAPACITY: usize = 64;
/// The default capacity of the event channel to the consumer.
pub const DEFAULT_EVENT_CAPACITY: usize = 256;
/// The default byte budget of the event channel: the received frame bytes
/// of the notifications queued for the consumer.
pub const DEFAULT_EVENT_BYTES: usize = 8 * 1_024 * 1_024;
/// Spans of calls the caller gave up on, kept so a late reply is logged in
/// its call's span. Older ones are forgotten first.
const LATE_SPANS: usize = 64;
/// The first and the largest pause between connect attempts while the
/// daemon's listen backlog is full (`EAGAIN`).
const CONNECT_RETRY_FIRST: Duration = Duration::from_millis(10);
const CONNECT_RETRY_MAX: Duration = Duration::from_millis(100);

/// How to open a connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConnectOptions {
    timeouts: TimeoutPolicy,
    event_capacity: usize,
    event_bytes: usize,
    log_error_replies: bool,
}

impl ConnectOptions {
    /// The CLI and GUI profile: the 10 s default and the per-method
    /// table, [`DEFAULT_EVENT_CAPACITY`] and
    /// [`DEFAULT_EVENT_BYTES`].
    #[must_use]
    pub const fn standard() -> Self {
        Self {
            timeouts: TimeoutPolicy::Standard,
            event_capacity: DEFAULT_EVENT_CAPACITY,
            event_bytes: DEFAULT_EVENT_BYTES,
            log_error_replies: false,
        }
    }

    /// The deckd peer's profile: 2 s for every call.
    #[must_use]
    pub const fn peer() -> Self {
        Self {
            timeouts: TimeoutPolicy::PEER,
            event_capacity: DEFAULT_EVENT_CAPACITY,
            event_bytes: DEFAULT_EVENT_BYTES,
            log_error_replies: false,
        }
    }

    /// Replaces the timeout policy.
    #[must_use]
    pub const fn with_timeouts(mut self, timeouts: TimeoutPolicy) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Replaces the event channel capacity (at least 1).
    #[must_use]
    pub const fn with_event_capacity(mut self, capacity: usize) -> Self {
        self.event_capacity = if capacity == 0 { 1 } else { capacity };
        self
    }

    /// Replaces the event channel byte budget: the received frame bytes of
    /// the notifications queued and not yet taken by the consumer. A
    /// notification that would exceed it is handled exactly as one that
    /// meets a full channel (a loss signal, [`Event`]). A notification is
    /// always admitted into an empty channel, so a budget below one frame
    /// still makes progress.
    #[must_use]
    pub const fn with_event_bytes(mut self, bytes: usize) -> Self {
        self.event_bytes = bytes;
        self
    }

    /// Logs each correlated JSON-RPC error reply at `info`. The GUI enables
    /// this. CLI connections use the default logging policy.
    #[must_use]
    pub const fn with_error_reply_logging(mut self) -> Self {
        self.log_error_replies = true;
        self
    }
}

impl Default for ConnectOptions {
    fn default() -> Self {
        Self::standard()
    }
}

/// A handle to one daemon connection. Cloning it shares the connection;
/// the connection closes when the last handle and the last
/// [`PendingCall`] are dropped.
#[derive(Clone, Debug)]
pub struct Connection {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    commands: mpsc::Sender<Command>,
    shared: Arc<Shared>,
    channel: Channel,
    timeouts: TimeoutPolicy,
    closed: watch::Receiver<Option<Reason>>,
    _task: AbortOnDrop,
}

/// State the handles, the event stream and the actor share without a lock:
/// the id counter, a wake-up, a close request and the event bytes queued.
#[derive(Debug)]
struct Shared {
    next_id: AtomicU64,
    wake: Notify,
    close_request: AtomicU8,
    event_bytes: AtomicUsize,
    /// Set by the actor while it holds a loss signal back for lack of byte
    /// budget; the consumer then wakes it after giving bytes back.
    losses_held: AtomicBool,
}

impl Shared {
    /// Asks the actor to close the connection with `reason`. The first
    /// request wins.
    fn request_close(&self, reason: Reason) {
        let code = match reason {
            Reason::InvalidReply => 1,
            Reason::Incompatible => 2,
            Reason::NotRunning | Reason::WentAway | Reason::Timeout => 3,
        };
        // A lost race means an earlier request already set the reason.
        let _ = self
            .close_request
            .compare_exchange(0, code, Ordering::AcqRel, Ordering::Acquire);
        self.wake.notify_one();
    }

    fn take_close_request(&self) -> Option<Reason> {
        match self.close_request.swap(0, Ordering::AcqRel) {
            0 => None,
            1 => Some(Reason::InvalidReply),
            2 => Some(Reason::Incompatible),
            _ => Some(Reason::WentAway),
        }
    }
}

/// Aborts the actor when the last handle goes (every task
/// has an owner).
#[derive(Debug)]
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Debug)]
enum Command {
    Call(Outbound),
    #[cfg(test)]
    PendingCount(oneshot::Sender<usize>),
}

#[derive(Debug)]
struct Outbound {
    id: u64,
    method: &'static str,
    span: Span,
    frame: Vec<u8>,
    reply: oneshot::Sender<Result<Payload, ClientError>>,
}

impl Connection {
    /// Connects to `endpoint` within the 2 s connect timeout
    /// and starts the connection's reader. Notifications are decoded as
    /// `N` and delivered on the returned [`Events`]; clients that never
    /// subscribe use [`super::NoNotifications`] and may drop it.
    ///
    /// # Errors
    ///
    /// `DaemonUnavailable(NotRunning)` when the socket is absent or refused,
    /// or the connect times out.
    pub async fn connect<N: NotificationSet>(
        endpoint: &Endpoint,
        options: ConnectOptions,
    ) -> Result<(Self, Events<N>), ClientError> {
        let stream = connect_within(|| UnixStream::connect(endpoint.path())).await?;
        tracing::debug!(channel = ?endpoint.channel(), "daemon connected");
        Ok(Self::start(stream, endpoint.channel(), options))
    }

    /// Starts a client on an already admitted local stream.
    ///
    /// This is the in-process transport seam used by daemon contract tests:
    /// the server side of the pair still runs through [`crate::server::Server`]
    /// and therefore exercises the real framing, request and notification
    /// paths. Product clients should normally use [`Self::connect`].
    #[doc(hidden)]
    #[must_use]
    pub fn from_admitted_stream<N: NotificationSet>(
        stream: UnixStream,
        channel: Channel,
        options: ConnectOptions,
    ) -> (Self, Events<N>) {
        Self::start(stream, channel, options)
    }

    /// Starts the actor on an already connected stream.
    pub(crate) fn start<N: NotificationSet>(
        stream: UnixStream,
        channel: Channel,
        options: ConnectOptions,
    ) -> (Self, Events<N>) {
        let (commands, command_rx) = mpsc::channel(COMMAND_CAPACITY);
        let (events, event_rx) = mpsc::channel(options.event_capacity);
        let (closed_tx, closed_rx) = watch::channel(None);
        let shared = Arc::new(Shared {
            next_id: AtomicU64::new(1),
            wake: Notify::new(),
            close_request: AtomicU8::new(0),
            event_bytes: AtomicUsize::new(0),
            losses_held: AtomicBool::new(false),
        });
        let actor = Actor::<N> {
            stream,
            commands: command_rx,
            events,
            // clone: the actor and the handles share the lock-free state.
            shared: Arc::clone(&shared),
            closed: closed_tx,
            splitter: FrameSplitter::replies(channel),
            pending: HashMap::new(),
            outbound: Vec::new(),
            written: 0,
            lost: Vec::new(),
            late: VecDeque::new(),
            event_budget: options.event_bytes,
            log_error_replies: options.log_error_replies,
        };
        let task = tokio::spawn(actor.run());
        let inner = Inner {
            commands,
            shared,
            channel,
            timeouts: options.timeouts,
            // clone: the event stream reads the close reason too.
            closed: closed_rx.clone(),
            _task: AbortOnDrop(task),
        };
        let events = Events {
            rx: event_rx,
            closed: closed_rx,
            // clone: the consumer gives back the bytes it takes.
            shared: Arc::clone(&inner.shared),
            finished: false,
        };
        let connection = Self {
            inner: Arc::new(inner),
        };
        (connection, events)
    }

    /// The channel this connection speaks.
    #[must_use]
    pub fn channel(&self) -> Channel {
        self.inner.channel
    }

    /// Why the connection closed, or `None` while it is open.
    #[must_use]
    pub fn close_reason(&self) -> Option<Reason> {
        *self.inner.closed.borrow()
    }

    /// Resolves when the connection closes, with the reason. The reader
    /// notices EOF at once, without a pending call.
    pub async fn closed(&self) -> Reason {
        // clone: each waiter needs its own watch receiver.
        let mut closed = self.inner.closed.clone();
        match closed.wait_for(Option::is_some).await {
            Ok(reason) => (*reason).unwrap_or(Reason::WentAway),
            Err(_) => Reason::WentAway,
        }
    }

    /// Sends a call to `M` and returns its pending reply, without waiting
    /// for it. Calls are written in the order `send` completes, so
    /// awaiting several `send`s before their replies pipelines them.
    /// The timeout is `M`'s per the connection's [`TimeoutPolicy`], counted from now.
    ///
    /// Replies and notifications travel on separate channels, so a caller
    /// may observe a reply before notifications that preceded it on the
    /// wire are taken from [`Events`]. The revision rules make
    /// this safe: a notification at or below an applied snapshot is
    /// discarded ([`super::Resync`]) and an entity is
    /// applied only at or above its last revision
    /// ([`super::EntityRevisions`]).
    ///
    /// # Errors
    ///
    /// `DaemonUnavailable(NotRunning)` when the connection is closed;
    /// `Rpc(-32600 limit_exceeded)` when the request exceeds the daemon's
    /// `maxRequestBytes`, refused without sending;
    /// `DaemonUnavailable(Timeout)` when the call could not be queued in
    /// time.
    pub async fn send<M: Method>(
        &self,
        params: &M::Params,
    ) -> Result<PendingCall<M::Result>, ClientError> {
        let timeout = self.inner.timeouts.timeout_for(M::NAME);
        self.send_with(M::NAME, M::wire_params(params), timeout)
            .await
    }

    /// Sends a call to `M` and waits for its reply. The ordering note of
    /// [`Connection::send`] applies.
    ///
    /// # Errors
    ///
    /// As [`Connection::send`] and [`PendingCall`].
    pub async fn call<M: Method>(&self, params: &M::Params) -> Result<M::Result, ClientError> {
        self.send::<M>(params).await?.await
    }

    /// Sends a call by name with an explicit timeout.
    /// [`Connection::send`] is this with the method's policy timeout.
    ///
    /// # Errors
    ///
    /// As [`Connection::send`]. A name that is not a valid method name
    /// is refused locally as `Rpc(-32600 invalid_request)`,
    /// the daemon's own answer to it.
    pub(crate) async fn send_with<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &'static str,
        params: Option<&P>,
        timeout: Duration,
    ) -> Result<PendingCall<R>, ClientError> {
        let deadline = Instant::now().checked_add(timeout);
        if self.close_reason().is_some() {
            return Err(Reason::NotRunning.into());
        }
        let method_name =
            MethodName::new(method).ok_or_else(|| ClientError::Rpc(RpcError::invalid_request()))?;
        let id = self.inner.shared.next_id.fetch_add(1, Ordering::Relaxed);
        // One span per RPC, carried to the reply.
        let span = tracing::debug_span!("rpc", method = %method_name, id);
        // The span is entered only around synchronous work: a guard held
        // across `.await` would make this future `!Send`.
        let frame = span.in_scope(|| {
            // Ids past 2^53 − 1 cannot be sent; the connection is spent and
            // the caller reconnects (ids restart at 1 per connection).
            let request_id =
                RequestId::number(id).ok_or(ClientError::DaemonUnavailable(Reason::WentAway))?;
            let limit = self.inner.channel.max_request_bytes();
            let frame =
                encode_request(&request_id, &method_name, params, limit).map_err(|error| {
                    if let EncodeError::TooLarge { length, .. } = error {
                        tracing::debug!(length, "request exceeds maxRequestBytes; not sent");
                        ClientError::Rpc(RpcError::request_too_large(limit))
                    } else {
                        tracing::error!(%error, "request params cannot be encoded");
                        ClientError::Rpc(RpcError::internal())
                    }
                })?;
            tracing::debug!(bytes = frame.len(), "rpc request");
            Ok::<_, ClientError>(frame)
        })?;
        let (reply, rx) = oneshot::channel();
        let command = Command::Call(Outbound {
            id,
            method,
            // clone: the actor logs the reply in the same span.
            span: span.clone(),
            frame,
            reply,
        });
        let queued = match deadline {
            Some(deadline) => {
                tokio::time::timeout_at(deadline, self.inner.commands.send(command)).await
            }
            None => Ok(self.inner.commands.send(command).await),
        };
        match queued {
            Ok(Ok(())) => {
                Ok(PendingCall {
                    rx,
                    sleep: deadline.map(|deadline| Box::pin(tokio::time::sleep_until(deadline))),
                    // clone: a pending reply keeps its connection open.
                    inner: Arc::clone(&self.inner),
                    method: method_name,
                    id,
                    span,
                    done: false,
                    _result: PhantomData,
                })
            }
            Ok(Err(_)) => Err(Reason::NotRunning.into()),
            Err(_) => {
                span.in_scope(|| tracing::debug!("rpc could not be queued before its timeout"));
                Err(Reason::Timeout.into())
            }
        }
    }

    /// Calls `system.hello` and checks `protocol`.
    ///
    /// # Errors
    ///
    /// As [`Connection::call`], and `DaemonUnavailable(Incompatible)` (the
    /// connection is then closed) when `protocol` is not 1.
    pub async fn hello<H: HelloReply>(&self) -> Result<H, ClientError> {
        let hello = self.call::<SystemHello<H>>(&NoParams {}).await?;
        self.verify_hello(&hello)?;
        Ok(hello)
    }

    /// Checks a `system.hello` result received through a pipelined
    /// [`Connection::send`].
    ///
    /// # Errors
    ///
    /// `DaemonUnavailable(Incompatible)` when `protocol` is not 1; the
    /// connection is then closed.
    pub fn verify_hello<H: HelloReply>(&self, hello: &H) -> Result<(), ClientError> {
        if hello.protocol() == PROTOCOL {
            Ok(())
        } else {
            tracing::warn!(
                protocol = hello.protocol(),
                "daemon speaks another protocol"
            );
            self.inner.shared.request_close(Reason::Incompatible);
            Err(Reason::Incompatible.into())
        }
    }

    /// Rejects a reply that decoded but breaks a check only the caller
    /// knows (the peer's target echo): closes the
    /// connection and returns `DaemonUnavailable(InvalidReply)`.
    #[must_use]
    pub fn reject_reply(&self) -> ClientError {
        self.inner.shared.request_close(Reason::InvalidReply);
        Reason::InvalidReply.into()
    }
}

/// The reply to one sent call. Awaiting it yields the decoded result.
/// Dropping it before the reply arrives removes its pending entry, and a
/// reply that arrives later is discarded.
#[derive(Debug)]
#[must_use = "a dropped pending call discards its reply"]
pub struct PendingCall<R> {
    rx: oneshot::Receiver<Result<Payload, ClientError>>,
    sleep: Option<Pin<Box<Sleep>>>,
    inner: Arc<Inner>,
    method: MethodName,
    id: u64,
    span: Span,
    done: bool,
    _result: PhantomData<fn() -> R>,
}

impl<R: DeserializeOwned> PendingCall<R> {
    /// Decodes a reply into `R`; a reply that does not decode closes the
    /// connection as `InvalidReply`.
    fn decode_payload(&self, payload: &Payload) -> Result<R, ClientError> {
        payload.decode().map_err(|error| {
            let _entered = self.span.enter();
            tracing::warn!(
                method = %self.method,
                id = self.id,
                %error,
                "reply does not decode; closing the connection"
            );
            self.inner.shared.request_close(Reason::InvalidReply);
            Reason::InvalidReply.into()
        })
    }
}

impl<R> PendingCall<R> {
    /// Waits for the undecoded reply, or the call's timeout.
    fn poll_payload(&mut self, cx: &mut Context<'_>) -> Poll<Result<Payload, ClientError>> {
        if self.done {
            return Poll::Ready(Err(Reason::WentAway.into()));
        }
        if let Poll::Ready(outcome) = Pin::new(&mut self.rx).poll(cx) {
            self.done = true;
            return Poll::Ready(match outcome {
                // The actor ended without answering: the connection is gone.
                Err(_) => Err(Reason::WentAway.into()),
                Ok(reply) => reply,
            });
        }
        if let Some(sleep) = self.sleep.as_mut()
            && sleep.as_mut().poll(cx).is_ready()
        {
            // Remove the pending entry; a late reply is
            // discarded and the connection stays open.
            self.span.in_scope(|| tracing::debug!("rpc timed out"));
            self.done = true;
            self.rx.close();
            self.inner.shared.wake.notify_one();
            return Poll::Ready(Err(Reason::Timeout.into()));
        }
        Poll::Pending
    }
}

impl<R: DeserializeOwned> Future for PendingCall<R> {
    type Output = Result<R, ClientError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        this.poll_payload(cx)
            .map(|reply| reply.and_then(|payload| this.decode_payload(&payload)))
    }
}

impl<R> Drop for PendingCall<R> {
    fn drop(&mut self) {
        if !self.done {
            self.rx.close();
            self.inner.shared.wake.notify_one();
        }
    }
}

/// The notifications of one connection, in arrival order, ending with
/// [`Event::Closed`].
#[derive(Debug)]
pub struct Events<N: NotificationSet> {
    rx: mpsc::Receiver<Event<N>>,
    closed: watch::Receiver<Option<Reason>>,
    shared: Arc<Shared>,
    finished: bool,
}

impl<N: NotificationSet> Events<N> {
    /// The next event; `None` after [`Event::Closed`] has been returned.
    /// Cancel-safe.
    pub async fn recv(&mut self) -> Option<Event<N>> {
        if let Some(event) = self.rx.recv().await {
            if let Event::Notification { frame_bytes, .. } = &event {
                // Gives back what the actor added before queueing it. SeqCst
                // pairs with the actor's store-then-load in `flush_losses`,
                // so a held loss signal is never left without a wake-up.
                self.shared
                    .event_bytes
                    .fetch_sub(*frame_bytes, Ordering::SeqCst);
                if self.shared.losses_held.swap(false, Ordering::SeqCst) {
                    self.shared.wake.notify_one();
                }
            }
            return Some(event);
        }
        if self.finished {
            return None;
        }
        self.finished = true;
        let reason = (*self.closed.borrow()).unwrap_or(Reason::WentAway);
        Some(Event::Closed(reason))
    }
}

/// Why the actor stops.
enum Close {
    /// Every pending call fails with this reason.
    Unavailable(Reason),
    /// An `id: null` error reply: every pending call fails with
    /// that error.
    NullId(RpcError),
    /// Every handle is gone.
    Dropped,
}

/// What woke the actor.
enum Turn {
    Wake,
    Ready(io::Result<tokio::io::Ready>),
    Command(Option<Command>),
    Flushed,
}

/// A loss the consumer must hear about once there is room.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Lost<T> {
    Structural(T),
    Realtime(T),
    Owned,
}

struct Waiter {
    method: &'static str,
    span: Span,
    reply: oneshot::Sender<Result<Payload, ClientError>>,
}

struct Actor<N: NotificationSet> {
    stream: UnixStream,
    commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<Event<N>>,
    shared: Arc<Shared>,
    closed: watch::Sender<Option<Reason>>,
    splitter: FrameSplitter,
    pending: HashMap<u64, Waiter>,
    outbound: Vec<u8>,
    written: usize,
    lost: Vec<Lost<N::Topic>>,
    /// Spans of abandoned calls, newest last, at most [`LATE_SPANS`].
    late: VecDeque<(u64, Span)>,
    event_budget: usize,
    log_error_replies: bool,
}

impl<N: NotificationSet> Actor<N> {
    async fn run(mut self) {
        let close = self.serve().await;
        self.shutdown(close);
    }

    async fn serve(&mut self) -> Close {
        let mut buffer = None;
        loop {
            if let Some(reason) = self.shared.take_close_request() {
                return Close::Unavailable(reason);
            }
            let unwritten = self.outbound.len().saturating_sub(self.written);
            let interest = if unwritten > 0 {
                Interest::READABLE.add(Interest::WRITABLE)
            } else {
                Interest::READABLE
            };
            let accepting = unwritten < WRITE_HIGH_WATER;
            let flushing = !self.lost.is_empty() && self.byte_room();
            let turn = tokio::select! {
                biased;
                () = self.shared.wake.notified() => Turn::Wake,
                ready = self.stream.ready(interest) => Turn::Ready(ready),
                command = self.commands.recv(), if accepting => Turn::Command(command),
                permit = self.events.reserve(), if flushing => {
                    match permit {
                        Ok(permit) => {
                            if !self.lost.is_empty() {
                                permit.send(lost_event(self.lost.remove(0)));
                            }
                        }
                        Err(_) => self.lost.clear(),
                    }
                    Turn::Flushed
                }
            };
            let close = match turn {
                Turn::Wake => {
                    self.sweep();
                    self.flush_losses();
                    None
                }
                Turn::Ready(Err(_)) => Some(Close::Unavailable(Reason::WentAway)),
                Turn::Ready(Ok(ready)) => {
                    let mut close = None;
                    if ready.is_readable() || ready.is_read_closed() {
                        close = self.read(buffer.get_or_insert_with(|| vec![0_u8; READ_CHUNK]));
                    }
                    if close.is_none() && (ready.is_writable() || ready.is_write_closed()) {
                        close = self.write();
                    }
                    close
                }
                Turn::Command(Some(command)) => self.command(command),
                Turn::Command(None) => Some(Close::Dropped),
                Turn::Flushed => None,
            };
            if let Some(close) = close {
                return close;
            }
        }
    }

    fn command(&mut self, command: Command) -> Option<Close> {
        match command {
            Command::Call(outbound) => {
                if outbound.reply.is_closed() {
                    // The caller is gone before the request was written.
                    return None;
                }
                self.outbound.extend_from_slice(&outbound.frame);
                self.pending.insert(
                    outbound.id,
                    Waiter {
                        method: outbound.method,
                        span: outbound.span,
                        reply: outbound.reply,
                    },
                );
                self.write()
            }
            #[cfg(test)]
            Command::PendingCount(reply) => {
                self.sweep();
                let _ = reply.send(self.pending.len());
                None
            }
        }
    }

    /// Drops the entries of calls whose caller is gone (timed out or
    /// dropped): their late replies are then discarded.
    fn sweep(&mut self) {
        let gone: Vec<u64> = self
            .pending
            .iter()
            .filter_map(|(id, waiter)| waiter.reply.is_closed().then_some(*id))
            .collect();
        for id in gone {
            if let Some(waiter) = self.pending.remove(&id) {
                self.late.push_back((id, waiter.span));
                if self.late.len() > LATE_SPANS {
                    self.late.pop_front();
                }
            }
        }
    }

    fn read(&mut self, buffer: &mut [u8]) -> Option<Close> {
        for _ in 0..READS_PER_WAKE {
            match self.stream.try_read(buffer) {
                Ok(0) => {
                    tracing::debug!("daemon closed the connection");
                    return Some(Close::Unavailable(Reason::WentAway));
                }
                Ok(length) => {
                    let mut input = buffer.get(..length).unwrap_or_default();
                    while let Some(event) = self.splitter.feed(&mut input) {
                        if let Some(close) = self.frame(event) {
                            return Some(close);
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return None,
                Err(error) => {
                    tracing::debug!(kind = ?error.kind(), "daemon connection read failed");
                    return Some(Close::Unavailable(Reason::WentAway));
                }
            }
        }
        None
    }

    fn write(&mut self) -> Option<Close> {
        while let Some(rest) = self
            .outbound
            .get(self.written..)
            .filter(|rest| !rest.is_empty())
        {
            match self.stream.try_write(rest) {
                Ok(0) => return Some(Close::Unavailable(Reason::WentAway)),
                Ok(length) => self.written = self.written.saturating_add(length),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    // Compact once the written prefix is large, so the buffer
                    // stays near one high-water mark plus one request.
                    if self.written >= WRITE_HIGH_WATER {
                        self.outbound.drain(..self.written);
                        self.written = 0;
                    }
                    return None;
                }
                Err(error) => {
                    tracing::debug!(kind = ?error.kind(), "daemon connection write failed");
                    return Some(Close::Unavailable(Reason::WentAway));
                }
            }
        }
        self.outbound.clear();
        self.outbound.shrink_to(WRITE_HIGH_WATER);
        self.written = 0;
        None
    }

    fn frame(&mut self, event: SplitEvent) -> Option<Close> {
        let frame = match event {
            SplitEvent::Frame(frame) => frame,
            SplitEvent::Oversize { limit } => {
                // A reply over the client's limit closes the
                // connection as WentAway.
                tracing::warn!(
                    limit = limit.get(),
                    "daemon frame exceeds maxFrameBytes; closing"
                );
                return Some(Close::Unavailable(Reason::WentAway));
            }
        };
        let frame_bytes = frame.len().saturating_add(1);
        match parse_inbound(&frame) {
            Err(error) => {
                tracing::warn!(%error, "invalid frame from the daemon; closing");
                Some(Close::Unavailable(Reason::InvalidReply))
            }
            Ok(Inbound::Success { id, result }) => {
                self.resolve(&id, Ok(result));
                None
            }
            Ok(Inbound::Failure {
                id: Some(id),
                error,
            }) => {
                self.resolve(&id, Err(ClientError::Rpc(error)));
                None
            }
            Ok(Inbound::Failure { id: None, error }) => {
                tracing::warn!(
                    kind = error.kind().as_str(),
                    "uncorrelated error reply; closing"
                );
                Some(Close::NullId(error))
            }
            Ok(Inbound::Notification { method, params }) => {
                self.notification(&method, &params, frame_bytes);
                None
            }
        }
    }

    fn resolve(&mut self, id: &RequestId, outcome: Result<Payload, ClientError>) {
        let waiter = match id {
            RequestId::Number(number) => self.pending.remove(number),
            RequestId::String(_) => None,
        };
        if let Some(waiter) = waiter {
            let _entered = waiter.span.enter();
            if self.log_error_replies
                && let Err(ClientError::Rpc(error)) = &outcome
            {
                log_refused_reply(waiter.method, error);
            }
            if waiter.reply.send(outcome).is_ok() {
                tracing::debug!("rpc reply");
            } else {
                tracing::debug!("late rpc reply discarded");
            }
            return;
        }
        let late = match id {
            RequestId::Number(number) => self
                .late
                .iter()
                .position(|(late, _)| late == number)
                .and_then(|index| self.late.remove(index)),
            RequestId::String(_) => None,
        };
        if let Some((_, span)) = late {
            span.in_scope(|| tracing::debug!("late rpc reply discarded"));
        } else {
            tracing::debug!(%id, "reply to no pending call; discarded");
        }
    }

    fn notification(&mut self, method: &MethodName, params: &Payload, frame_bytes: usize) {
        let Some(route) = N::route(method) else {
            tracing::debug!(%method, "unknown notification; ignored");
            return;
        };
        match N::decode(method, params) {
            Ok(item) => self.deliver(
                route,
                Event::Notification { item, frame_bytes },
                frame_bytes,
            ),
            Err(error) => match route {
                Route::Structural(topic) => {
                    tracing::warn!(%method, %error, "structural notification does not decode; re-snapshot");
                    self.note_loss(Lost::Structural(topic));
                }
                Route::Owned => {
                    tracing::warn!(%method, %error, "session notification does not decode; closing the session");
                    self.note_loss(Lost::Owned);
                }
                Route::Realtime(_) => {
                    tracing::debug!(%method, %error, "realtime notification does not decode; dropped");
                }
            },
        }
    }

    /// Delivers `event` without ever waiting: a full channel, or one whose
    /// queued bytes would exceed the budget, turns it into a loss reported
    /// once there is room, so the reader keeps draining.
    fn deliver(&mut self, route: Route<N::Topic>, event: Event<N>, bytes: usize) {
        self.flush_losses();
        let loss = match route {
            Route::Structural(topic) => Lost::Structural(topic),
            Route::Realtime(topic) => Lost::Realtime(topic),
            Route::Owned => Lost::Owned,
        };
        if self.lost.contains(&loss) {
            // Its own loss signal is still held: this one is covered by it
            // and must not overtake it.
            return;
        }
        let queued = self.shared.event_bytes.load(Ordering::SeqCst);
        if queued != 0 && queued.saturating_add(bytes) > self.event_budget {
            self.note_loss(loss);
            return;
        }
        // Added before queueing, so the consumer never gives back more
        // than was added.
        self.shared.event_bytes.fetch_add(bytes, Ordering::SeqCst);
        match self.events.try_send(event) {
            Ok(()) => {}
            Err(TrySendError::Closed(_)) => {
                self.shared.event_bytes.fetch_sub(bytes, Ordering::SeqCst);
            }
            Err(TrySendError::Full(_)) => {
                self.shared.event_bytes.fetch_sub(bytes, Ordering::SeqCst);
                self.note_loss(loss);
            }
        }
    }

    fn note_loss(&mut self, loss: Lost<N::Topic>) {
        if !self.lost.contains(&loss) {
            self.lost.push(loss);
        }
        self.flush_losses();
    }

    /// Whether the byte budget leaves room for a loss signal: the queued
    /// notification bytes are below the budget (or none are queued). While
    /// the budget is exhausted a loss signal is held, so that stretch gives
    /// one signal, as with a full channel. A frame that does not fit while
    /// budget is left signals at once, so one episode may signal more than
    /// once; that is harmless, as `Resync` keeps one re-snapshot in flight.
    fn byte_room(&self) -> bool {
        let queued = self.shared.event_bytes.load(Ordering::SeqCst);
        queued == 0 || queued < self.event_budget
    }

    fn flush_losses(&mut self) {
        while !self.lost.is_empty() {
            if !self.byte_room() {
                // Store, then re-check: the consumer gives bytes back, then
                // swaps the flag (both SeqCst), so one side sees the other.
                self.shared.losses_held.store(true, Ordering::SeqCst);
                if !self.byte_room() {
                    return;
                }
            }
            match self.events.try_reserve() {
                Ok(permit) => permit.send(lost_event(self.lost.remove(0))),
                Err(TrySendError::Full(())) => return,
                Err(TrySendError::Closed(())) => {
                    self.lost.clear();
                    return;
                }
            }
        }
    }

    fn shutdown(mut self, close: Close) {
        let (reason, error) = match close {
            Close::Unavailable(reason) => (reason, ClientError::DaemonUnavailable(reason)),
            Close::NullId(error) => (Reason::InvalidReply, ClientError::Rpc(error)),
            Close::Dropped => (
                Reason::WentAway,
                ClientError::DaemonUnavailable(Reason::WentAway),
            ),
        };
        tracing::debug!(%reason, pending = self.pending.len(), "daemon connection closed");
        // Publish first: a caller woken by its failure sees a closed link.
        self.closed.send_replace(Some(reason));
        for (_, waiter) in self.pending.drain() {
            // clone: every pending caller receives the same failure.
            let _ = waiter.reply.send(Err(error.clone()));
        }
        // Calls queued but never written fail with the close reason.
        self.commands.close();
        while let Ok(command) = self.commands.try_recv() {
            match command {
                Command::Call(outbound) => {
                    let _ = outbound
                        .reply
                        .send(Err(ClientError::DaemonUnavailable(reason)));
                }
                #[cfg(test)]
                Command::PendingCount(reply) => {
                    let _ = reply.send(0);
                }
            }
        }
    }
}

fn log_refused_reply(method: &str, error: &RpcError) {
    tracing::info!(
        method,
        error_code = error.code().value(),
        error_kind = error.kind().as_str(),
        error_id = error.fixed_identifier().unwrap_or(""),
        data_path = error.data().text("path").unwrap_or(""),
        data_state = error.data().text("state").unwrap_or(""),
        data_rule = error.data().text("rule").unwrap_or(""),
        "JSON-RPC request refused by daemon"
    );
}

fn lost_event<N: NotificationSet>(loss: Lost<N::Topic>) -> Event<N> {
    match loss {
        Lost::Structural(topic) => Event::ResyncRequired(topic),
        Lost::Realtime(topic) => Event::RealtimeDropped(topic),
        Lost::Owned => Event::OwnedSessionLost,
    }
}

/// Runs `attempt` until it connects, within the 2 s connect timeout.
/// `EAGAIN` (the daemon's listen backlog is full) is retried
/// after a short pause growing from 10 to 100 ms; every other failure, and
/// the timeout, is `NotRunning`.
pub(crate) async fn connect_within<S, F, Fut>(mut attempt: F) -> Result<S, ClientError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = io::Result<S>>,
{
    let attempts = async {
        let mut pause = CONNECT_RETRY_FIRST;
        loop {
            match attempt().await {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    tracing::debug!("daemon listen backlog full; retrying the connect");
                    tokio::time::sleep(pause).await;
                    pause = pause.saturating_mul(2).min(CONNECT_RETRY_MAX);
                }
                outcome => return outcome,
            }
        }
    };
    match tokio::time::timeout(CONNECT_TIMEOUT, attempts).await {
        Ok(Ok(stream)) => Ok(stream),
        Ok(Err(error)) => {
            tracing::debug!(kind = ?error.kind(), "daemon connect failed");
            Err(Reason::NotRunning.into())
        }
        Err(_) => {
            tracing::debug!("daemon connect timed out");
            Err(Reason::NotRunning.into())
        }
    }
}

#[cfg(test)]
mod impl_tests;
