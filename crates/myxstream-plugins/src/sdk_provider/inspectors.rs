//! Property Inspector sessions.
//!
//! The GUI connection owns a session. The issued WebSocket value binds the
//! page to that same session and one action context. Only a registered
//! socket receives page frames.

use myxstream_actions::{ContextId, Controller};
use myxstream_core::values::{Id, PackageId};
use myxstream_ipc::types::JsonObject;
use tokio::sync::{mpsc, oneshot};

/// The daemon-wide session limit.
pub const MAX_SESSIONS: usize = 64;
/// The largest frame either way.
pub const MAX_FRAME_BYTES: usize = 262_144;

/// The deckd connection that owns a session (an opaque per-connection
/// number the RPC layer assigns).
pub type ConnectionId = u64;

/// `InspectorCounters`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct InspectorCounters {
    /// Page frames admitted.
    pub accepted: u64,
    /// Page frames dropped (unknown, malformed, wrong context or
    /// over size, refused settings).
    pub dropped: u64,
    /// Frames delivered to the page.
    pub sent: u64,
    /// Settings writes.
    pub settings_changed: u64,
    /// Requests the helper blocked (reported at close).
    pub blocked: u64,
}

/// The `InspectorSession` data deckd's `wire.rs` turns into the DTO; `slot`
/// and `contentRoot` are the runtime's and the package store's.
#[derive(Clone, Debug, PartialEq)]
pub struct InspectorOpened {
    /// The session handle.
    pub session_id: Id,
    /// The installation.
    pub installation: Id,
    /// The package's manifest `UUID`.
    pub package: PackageId,
    /// The package name (window header).
    pub package_name: String,
    /// The action UUID.
    pub action: String,
    /// The action name (window header).
    pub action_name: String,
    /// The plugin action context (`inActionInfo.context`).
    pub context: String,
    /// The controller.
    pub controller: Controller,
    /// The effective PI path inside the content root.
    pub inspector_path: String,
    /// `inInfo`.
    pub info: JsonObject,
    /// `inActionInfo`.
    pub action_info: JsonObject,
}

/// The SDK actor’s result for an inbound page frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InspectorReply {
    /// Whether the frame was admitted.
    pub accepted: bool,
    /// Whether the page has registered.
    pub registered: bool,
    /// The session's counters.
    pub counters: InspectorCounters,
}

/// Why a session closed by itself (`plugin.inspector.closed`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CloseReason {
    /// Its context went away (the plugin is not told).
    ContextRetired,
    /// The page's registration failed.
    RegistrationFailed,
    /// The page could not keep up with its plugin's frames.
    BacklogOverflow,
}

/// The actor's outputs to one page. Its terminal reason bypasses frame backpressure.
#[derive(Debug)]
pub struct InspectorSink {
    /// Frames for the registered page socket.
    frames: mpsc::Sender<String>,
    /// The terminal reason when the actor removes the session itself.
    closed: oneshot::Sender<CloseReason>,
}

impl InspectorSink {
    /// Creates the frame queue and its independent close notification.
    ///
    /// # Panics
    /// Panics if the frame queue capacity is zero.
    #[must_use]
    pub fn channel(
        capacity: usize,
    ) -> (Self, mpsc::Receiver<String>, oneshot::Receiver<CloseReason>) {
        let (frames, outgoing) = mpsc::channel(capacity);
        let (closed, terminal) = oneshot::channel();
        (Self { frames, closed }, outgoing, terminal)
    }
}

/// Why an inspector request is refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum InspectorError {
    #[error("this control has no live plugin action")]
    NoLivePluginAction,
    #[error("the plugin is not running")]
    NotRunning,
    #[error("this action has no Property Inspector")]
    NoPropertyInspector,
    #[error("an inspector is already open for this control")]
    AlreadyOpen,
    /// One session per connection.
    #[error("too many inspector sessions on this connection")]
    ConnectionLimit,
    /// 64 sessions per daemon.
    #[error("too many inspector sessions are open")]
    DaemonLimit,
    #[error("unknown inspector session")]
    UnknownSession,
    #[error("the inspector session belongs to another client")]
    ForeignSession,
}

/// One open session.
#[derive(Debug)]
pub(crate) struct Session {
    pub(crate) id: Id,
    pub(crate) owner: ConnectionId,
    pub(crate) context: ContextId,
    pub(crate) installation: Id,
    pub(crate) plugin_context: String,
    pub(crate) registered: bool,
    pub(crate) counters: InspectorCounters,
    frames: mpsc::Sender<String>,
    closed: Option<oneshot::Sender<CloseReason>>,
    pub(crate) registration: Option<myxstream_core::secret::Secret<String>>,
}

impl Session {
    pub(crate) fn new(
        id: Id,
        owner: ConnectionId,
        context: ContextId,
        installation: Id,
        plugin_context: String,
        sink: InspectorSink,
    ) -> Self {
        Self {
            id,
            owner,
            context,
            installation,
            plugin_context,
            registered: false,
            counters: InspectorCounters::default(),
            frames: sink.frames,
            closed: Some(sink.closed),
            registration: None,
        }
    }

    pub(crate) fn signal_close(&mut self, reason: CloseReason) {
        if let Some(closed) = self.closed.take() {
            let _ = closed.send(reason);
        }
    }

    pub(crate) fn drop_frame(&mut self) {
        self.counters.dropped = self.counters.dropped.saturating_add(1);
    }

    /// Hands a frame to the owning connection; `false` when the connection
    /// can take no more (its backlog overflowed or it closed), which ends
    /// the session.
    pub(crate) fn deliver(&mut self, frame: String) -> bool {
        if frame.len() > MAX_FRAME_BYTES {
            self.drop_frame();
            return true;
        }
        if self.frames.try_send(frame).is_ok() {
            self.counters.sent = self.counters.sent.saturating_add(1);
            true
        } else {
            false
        }
    }
}
