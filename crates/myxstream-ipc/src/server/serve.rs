//! The server: configuration, the accept loop and shutdown.

use std::collections::HashSet;
use std::fmt;
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio::task::JoinSet;
use tokio::time::Instant;

use super::bounds::Bounds;
use super::connection::{Shared, run};
use super::counters::bump;
use super::hub::{DaemonShared, Hub, topic_bit};
use super::methods::{Methods, Service};
use super::outbound::CloseReason;
use super::transport::{Listener, effective_uid, peer_admitted};
use crate::dto::system::{
    ASCII_FRAMES, AppId, Hello, Limits, MAX_TOPICS, PROTOCOL, Topic, TopicClass,
};
use crate::limits::Channel;
use crate::types::{Count, FeatureToken, Text, TopicName, UniqueVec, ValueError};

/// How often a refused-for-capacity connection is logged at most.
const REJECT_LOG_INTERVAL: Duration = Duration::from_secs(10);
/// Pause after a failed `accept` (for example `EMFILE`), so the loop does
/// not spin.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug)]
enum ShutdownMode {
    CloseNow,
    Drain(Duration),
}

/// What one daemon's server answers in `system.hello` and which limits it
/// enforces.
#[derive(Clone, Debug)]
pub struct ServerConfig {
    channel: Channel,
    app_id: AppId,
    version: Text<64>,
    features: Vec<FeatureToken>,
    limits: Limits,
    shutdown: ShutdownMode,
}

impl ServerConfig {
    /// A server for `channel` answering as `app_id` at product `version`,
    /// with the feature tokens every daemon has and the channel's frame
    /// limits.
    ///
    /// # Errors
    ///
    /// Refuses [`Channel::InspectorHelper`]: that channel is symmetric, has
    /// no `system` namespace and is not served by this server.
    pub fn new(channel: Channel, app_id: AppId, version: Text<64>) -> Result<Self, ServerError> {
        if channel == Channel::InspectorHelper {
            return Err(ServerError::UnsupportedChannel);
        }
        Ok(Self {
            channel,
            app_id,
            version,
            features: vec![FeatureToken::new(ASCII_FRAMES).map_err(ServerError::Features)?],
            limits: Limits::for_channel(channel),
            shutdown: ShutdownMode::CloseNow,
        })
    }

    /// Adds a daemon-doc `limits` member (audiod: `maxLevelSelection`).
    ///
    /// # Errors
    ///
    /// As [`Limits::with`].
    pub fn with_limit(mut self, name: &str, value: Count) -> Result<Self, ValueError> {
        self.limits = self.limits.with(name, value)?;
        Ok(self)
    }

    /// Opts this daemon into draining the one admitted request on each
    /// connection at shutdown. The default remains close-now.
    #[must_use]
    pub const fn with_shutdown_drain(mut self, deadline: Duration) -> Self {
        self.shutdown = ShutdownMode::Drain(deadline);
        self
    }
}

/// Why a server could not be built.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ServerError {
    /// The topic allow-list has more than 64 topics.
    #[error("the topic allow-list has more than 64 topics")]
    TooManyTopics,
    /// A topic name breaks the grammar.
    #[error("topic name breaks the grammar: {0}")]
    InvalidTopic(&'static str),
    /// Two topics share a name or a value.
    #[error("topic listed twice: {0}")]
    DuplicateTopic(&'static str),
    /// The feature tokens repeat or exceed 64.
    #[error("invalid feature list: {0}")]
    Features(ValueError),
    /// The inspector helper channel is not served by this server.
    #[error("the inspector helper channel is not served by the daemon server")]
    UnsupportedChannel,
}

/// One daemon's IPC server.
///
/// Build it with [`Server::new`], hand [`Server::hub`] to the engine, then
/// run [`Server::serve`] with the [`Listener`] from
/// [`super::BoundSocket::listen`] once the daemon is ready.
pub struct Server<S: Service> {
    pub(crate) shared: Arc<Shared<S>>,
    shutdown: ShutdownMode,
}

impl<S: Service> fmt::Debug for Server<S> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Server")
            .field("methods", &self.shared.methods)
            .finish_non_exhaustive()
    }
}

impl<S: Service> Server<S> {
    /// A server with the daemon's method table and state.
    ///
    /// # Errors
    ///
    /// As [`Server::new_with`].
    pub fn new(
        config: ServerConfig,
        methods: Methods<S>,
        service: Arc<S>,
    ) -> Result<Self, ServerError> {
        Self::new_with(config, methods, |_| service)
    }

    /// A server whose daemon state is built from its [`Hub`], so the engine
    /// can hold the hub from construction (no `OnceLock`).
    ///
    /// # Errors
    ///
    /// Refuses an allow-list longer than 64, a topic name outside the
    /// grammar, a repeated topic, and a bad feature list. `service` is not
    /// called when the server cannot be built.
    pub fn new_with(
        config: ServerConfig,
        methods: Methods<S>,
        service: impl FnOnce(Hub<S::Topic>) -> Arc<S>,
    ) -> Result<Self, ServerError> {
        let realtime_bits = validate_topics::<S::Topic>()?;
        let hello = Hello {
            app_id: config.app_id,
            version: config.version,
            protocol: Count::new(PROTOCOL).unwrap_or(Count::MAX),
            features: UniqueVec::new(config.features).map_err(ServerError::Features)?,
            limits: config.limits,
        };
        let daemon = Arc::new(DaemonShared::new(
            Bounds::for_channel(config.channel),
            realtime_bits,
        ));
        // clone: the service's hub shares the daemon state.
        let service = service(Hub::new(Arc::clone(&daemon)));
        Ok(Self {
            shared: Arc::new(Shared {
                methods,
                service,
                hello,
                daemon,
            }),
            shutdown: config.shutdown,
        })
    }

    /// The handle producers use to publish notifications and read counters.
    #[must_use]
    pub fn hub(&self) -> Hub<S::Topic> {
        // clone: the hub shares the daemon state with every connection.
        Hub::new(Arc::clone(&self.shared.daemon))
    }

    /// The daemon service shared by all connections. Lifecycle owners use
    /// this to stop service-owned planes after the accept loop has drained.
    #[must_use]
    pub fn service(&self) -> Arc<S> {
        Arc::clone(&self.shared.service) // clone: lifecycle owns a service handle while the server drains connections.
    }

    /// Serves one Unix stream after the caller has performed transport-level
    /// admission. The listener uses the same connection entry after its peer
    /// checks; embedders with an already-admitted stream (including a socket
    /// pair) do not need a second listener or a harness feature.
    pub async fn serve_admitted_stream(&self, stream: tokio::net::UnixStream) -> bool {
        let Some(conn) = self.shared.daemon.register() else {
            return false;
        };
        run(stream, conn, Arc::clone(&self.shared)).await; // clone: an admitted connection shares the daemon state used by accept.
        true
    }

    /// Accepts and serves connections until `shutdown` resolves. The default
    /// closes every connection immediately and writes no final reply. A
    /// daemon may opt into bounded drain through
    /// [`ServerConfig::with_shutdown_drain`]; audiod uses that mode.
    ///
    /// # Errors
    ///
    /// Returns the error of the final unlink, if any.
    pub async fn serve(
        self,
        listener: Listener,
        shutdown: impl Future<Output = ()>,
    ) -> io::Result<()> {
        let Listener {
            inner: listener,
            identity,
        } = listener;
        let own_uid = effective_uid();
        let daemon = &self.shared.daemon;
        let mut tasks = JoinSet::new();
        let mut last_reject_log: Option<Instant> = None;
        tokio::pin!(shutdown);
        loop {
            let accepted = tokio::select! {
                () = &mut shutdown => break,
                Some(_) = tasks.join_next(), if !tasks.is_empty() => continue,
                accepted = listener.accept() => accepted,
            };
            let stream = match accepted {
                Ok((stream, _)) => stream,
                Err(error) => {
                    tracing::warn!(%error, "accept failed");
                    tokio::select! {
                        () = &mut shutdown => break,
                        () = tokio::time::sleep(ACCEPT_RETRY) => continue,
                    }
                }
            };
            // Close without reading or writing a byte.
            let credentials = stream.peer_cred().ok();
            if !peer_admitted(credentials.map(|peer| peer.uid()), own_uid) {
                bump(&daemon.counters.peer_refused);
                tracing::warn!(
                    peer_uid = credentials.map(|peer| peer.uid()),
                    peer_pid = credentials.and_then(|peer| peer.pid()),
                    "refused a connection from another user"
                );
                drop(stream);
                continue;
            }
            // Register the connection, or reject it when the daemon is full.
            let Some(conn) = daemon.register() else {
                bump(&daemon.counters.connections_rejected);
                let now = Instant::now();
                if last_reject_log
                    .is_none_or(|logged| now.duration_since(logged) >= REJECT_LOG_INTERVAL)
                {
                    last_reject_log = Some(now);
                    tracing::warn!("refused a connection: the connection limit is reached");
                }
                drop(stream);
                continue;
            };
            tracing::debug!(connection = %conn.id, "connection accepted");
            // clone: each connection task shares the server state.
            tasks.spawn(run(stream, conn, Arc::clone(&self.shared)));
        }
        drop(listener);
        match self.shutdown {
            ShutdownMode::CloseNow => close_now(daemon, &mut tasks).await,
            ShutdownMode::Drain(deadline) => {
                // Stop each read gate without closing its
                // outbound FIFO. The reader changes that to after-flush only
                // after its admitted handler has queued notifications/reply.
                for conn in daemon.connections() {
                    conn.request_drain();
                }
                if tokio::time::timeout(deadline, drain(&mut tasks))
                    .await
                    .is_err()
                {
                    tracing::warn!(?deadline, "IPC connection drain timed out; closing clients");
                    close_now(daemon, &mut tasks).await;
                }
            }
        }
        identity.unlink_if_owned().map(|_| ())
    }
}

async fn drain(tasks: &mut JoinSet<()>) {
    while tasks.join_next().await.is_some() {}
}

async fn close_now(daemon: &DaemonShared, tasks: &mut JoinSet<()>) {
    for conn in daemon.connections() {
        daemon.close_now(&conn, CloseReason::Shutdown);
    }
    tasks.abort_all();
    drain(tasks).await;
}

/// Checks the allow-list and returns the bits of its realtime topics.
fn validate_topics<T: Topic>() -> Result<u64, ServerError> {
    if T::ALL.len() > MAX_TOPICS {
        return Err(ServerError::TooManyTopics);
    }
    let mut names = HashSet::new();
    let mut realtime = 0;
    for (index, topic) in T::ALL.iter().enumerate() {
        let name = topic.name();
        if TopicName::new(name).is_err() {
            return Err(ServerError::InvalidTopic(name));
        }
        let first = T::ALL.iter().position(|other| other == topic);
        if !names.insert(name) || first != Some(index) {
            return Err(ServerError::DuplicateTopic(name));
        }
        if topic.class() == TopicClass::Realtime {
            realtime |= topic_bit(*topic);
        }
    }
    Ok(realtime)
}
