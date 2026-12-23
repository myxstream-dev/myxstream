//! One `Session` task per running plugin: it owns the upgraded
//! stream, the WebSocket codec and
//! the firewall (through [`core::SessionCore`]), reports admitted commands to
//! the `sdk` provider's inbox, and writes the provider's outbound events in
//! order.
//!
//! **Outbound queue.** One ordered, bounded queue of 1024
//! messages per session. The provider never waits on it (`try_send`); a full
//! queue is the overflow case: the provider drops that package's contexts
//! locally and bumps the session's reset generation; the session writes
//! everything already queued (at most 2 s), forgets every context in its
//! firewall and reports `Drained`, after which the provider re-announces.
//! No single event is silently dropped. A message whose first byte cannot be
//! written within 2 s of reaching the head is dropped and counted.
//! A partly written message that misses its deadline ends the stream.
//!
//! **Context table.** Admit, retire and inspector-open messages travel
//! on the same queue as the frames, so a context is in the firewall before
//! its `willAppear` is written and out of it before its `willDisappear`.

pub(crate) mod core;
#[cfg(test)]
mod fuzz;
#[cfg(test)]
mod task_fuzz;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use myxstream_actions::events::PictureBudget;
use myxstream_core::secret::Secret;
use myxstream_core::values::{Id, PackageId};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

pub use self::core::SessionEnd;
use self::core::{CoreEvent, SessionCore};
use crate::protocol::firewall::ContextEntry;
use crate::protocol::inbound::Inbound;
use crate::protocol::limits::REGISTRATION_WINDOW;
use crate::protocol::ws::{FrameDecoder, WsEvent, encode_host_close, encode_text};

type Input = Pin<Box<dyn AsyncRead + Send>>;
type Output = Pin<Box<dyn AsyncWrite + Send>>;

/// Messages queued to one plugin.
pub(crate) const OUTBOUND_QUEUE: usize = 1_024;
/// The per-send bound.
pub(crate) const SEND_TIMEOUT: Duration = Duration::from_secs(2);
/// The overflow flush bound.
pub(crate) const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);
/// Bytes read from the plugin socket per read.
const READ_CHUNK: usize = 8 * 1_024;
/// The session stops reading while this many bytes of pictures are in flight.
const PICTURE_WINDOW: usize = 64 * 1024 * 1024;
/// How long a session waits to report to a stopped provider.
const REPORT_TIMEOUT: Duration = Duration::from_secs(5);
/// The plugin socket is read only while fewer messages than this wait to be
/// written: one message in flight plus at most one control frame produced by
/// a read. Pongs are taken, and control messages pulled,
/// only when nothing is pending, so the writer's backlog never exceeds two
/// messages.
pub(crate) const READ_PENDING_BOUND: usize = 2;

/// Session ids: each spawned session gets the next one, so the provider can
/// ignore a superseded session's late events.
static NEXT_SESSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// One message for a session, in queue order.
#[derive(Debug)]
pub(crate) enum SessionControl {
    /// A text message to the plugin (an encoded host event).
    Send(String),
    /// The visible deployment of a context.
    Admit {
        /// The plugin-visible context.
        context: String,
        /// What the firewall checks against.
        entry: ContextEntry,
    },
    /// The context ceased to be visible.
    Retire {
        /// The plugin-visible context.
        context: String,
    },
    /// Replaces this package's stored instance inventory.
    StoredContexts(std::collections::HashSet<String>),
    /// A Property Inspector opened (registered) or closed for a context.
    Inspector {
        /// The plugin-visible context.
        context: String,
        /// Whether it is now open.
        open: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Signals {
    closing: bool,
    reset: u64,
}

/// Why a message could not be queued.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum QueueError {
    /// The 1024-message queue is full (overflow).
    Full,
    /// The session has ended.
    Closed,
}

/// The provider's handle on one session.
#[derive(Clone, Debug)]
pub struct SessionHandle {
    id: u64,
    installation: Id,
    control: mpsc::Sender<SessionControl>,
    // The launcher and provider share the latest-value close and reset signal.
    signals: Arc<watch::Sender<Signals>>,
}

impl SessionHandle {
    /// This session's id (unique in the process).
    #[must_use]
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// The installation this session belongs to.
    #[must_use]
    pub const fn installation(&self) -> &Id {
        &self.installation
    }

    /// Queues one message without waiting (reverse traffic is
    /// fire-and-forget).
    pub(crate) fn try_send(&self, message: SessionControl) -> Result<(), QueueError> {
        self.control.try_send(message).map_err(|error| match error {
            mpsc::error::TrySendError::Full(_) => QueueError::Full,
            mpsc::error::TrySendError::Closed(_) => QueueError::Closed,
        })
    }

    /// Starts an overflow reset; returns its generation (reported back in
    /// [`SessionEvent::Drained`]).
    pub(crate) fn reset(&self) -> u64 {
        let mut generation = 0;
        self.signals.send_modify(|signals| {
            signals.reset = signals.reset.saturating_add(1);
            generation = signals.reset;
        });
        generation
    }

    /// Closes the session: the host close frame (1000) is written, then the
    /// session ends and drops the socket.
    pub fn close(&self) {
        self.signals.send_modify(|signals| signals.closing = true);
    }
}

/// What a session reports to the `sdk` provider.
#[derive(Debug)]
pub(crate) enum SessionEvent {
    /// The session started; this is its handle.
    Started(SessionHandle),
    /// The plugin registered.
    Registered {
        /// The session.
        session: u64,
        /// The installation.
        installation: Id,
    },
    /// An admitted command.
    Command {
        /// The session.
        session: u64,
        /// The installation.
        installation: Id,
        /// The command.
        command: Inbound,
        /// Held until the runtime has consumed or superseded the picture.
        picture_budget: PictureBudget,
    },
    /// A recognised, unprovided capability was requested.
    NotProvided {
        session: u64,
        installation: Id,
        capability: &'static str,
    },
    /// An overflow reset finished: the queue drained and the firewall forgot
    /// every context.
    Drained {
        /// The session.
        session: u64,
        /// The installation.
        installation: Id,
        /// The reset generation.
        generation: u64,
    },
    /// The session ended.
    Ended {
        /// The session.
        session: u64,
        /// The installation.
        installation: Id,
        /// Why.
        end: SessionEnd,
    },
}

/// Where sessions report: the `sdk` provider's session inbox.
#[derive(Clone, Debug)]
pub struct SessionSink(
    pub(crate) mpsc::Sender<SessionEvent>,
    Arc<std::sync::Mutex<std::collections::BTreeMap<Id, std::sync::Weak<Semaphore>>>>,
);

impl SessionSink {
    pub(crate) fn new(sender: mpsc::Sender<SessionEvent>) -> Self {
        Self(sender, Arc::default())
    }

    fn picture_window(&self, installation: &Id) -> Arc<Semaphore> {
        // Session attachment is synchronous. The lock only manages weak
        // semaphore handles and never guards I/O or a permit wait.
        let mut windows = self
            .1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        windows.retain(|_, window| window.strong_count() != 0);
        if let Some(window) = windows.get(installation).and_then(std::sync::Weak::upgrade) {
            return window;
        }
        let window = Arc::new(Semaphore::new(PICTURE_WINDOW));
        windows.insert(installation.to_owned(), Arc::downgrade(&window));
        window
    }
}

/// A spawned session.
#[derive(Debug)]
pub(crate) struct Spawned {
    /// Its handle.
    pub(crate) handle: SessionHandle,
    /// The task; it returns why the session ended.
    pub(crate) task: JoinHandle<SessionEnd>,
    /// Observations for the task-level tests.
    #[cfg(test)]
    pub(crate) probe: Arc<Probe>,
}

pub(crate) struct Upgraded {
    pub(crate) package: Option<PackageId>,
    pub(crate) decoder: FrameDecoder,
    pub(crate) received: Vec<WsEvent>,
    pub(crate) sdk_log: mpsc::Sender<String>,
}

pub(crate) fn spawn_upgraded(
    installation: Id,
    token: Secret<String>,
    reader: Input,
    writer: Output,
    sink: SessionSink,
    upgraded: Upgraded,
) -> Spawned {
    let (control, control_rx) = mpsc::channel(OUTBOUND_QUEUE);
    let (signals, signals_rx) = watch::channel(Signals::default());
    let handle = SessionHandle {
        id: NEXT_SESSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        installation,
        control,
        signals: Arc::new(signals),
    };
    let started = Instant::now();
    let picture_window = sink.picture_window(&handle.installation);
    let mut core = SessionCore::upgraded(token, started.into_std(), upgraded.decoder);
    core.firewall_mut().set_package(upgraded.package);
    let task = Task {
        // clone: the task reports with its own copy of the handle.
        handle: handle.clone(),
        core,
        received: upgraded.received,
        sdk_log: upgraded.sdk_log,
        reader,
        writer,
        sink,
        control: control_rx,
        signals: signals_rx,
        // The firewall's window is "more than 60 s"; the timer fires just
        // after it so the expiry check always holds when it fires.
        registration_deadline: started
            .checked_add(REGISTRATION_WINDOW.saturating_add(Duration::from_millis(1)))
            .unwrap_or(started),
        pending: VecDeque::new(),
        reset_seen: 0,
        flush_deadline: None,
        closing: false,
        send_timeouts: 0,
        oversize: 0,
        picture_window,
        #[cfg(test)]
        probe: Arc::new(Probe::default()),
    };
    #[cfg(test)]
    // clone: the test keeps a handle on the task's observations.
    let probe = Arc::clone(&task.probe);
    Spawned {
        handle,
        task: tokio::spawn(task.run()),
        #[cfg(test)]
        probe,
    }
}

/// One message being written.
#[derive(Debug)]
struct Pending {
    bytes: Vec<u8>,
    written: usize,
    /// Set when it reaches the head: the message must be fully written by
    /// then (an unstarted one is dropped, a partly written one ends the
    /// session).
    deadline: Option<Instant>,
}

struct Task {
    handle: SessionHandle,
    core: SessionCore,
    received: Vec<WsEvent>,
    sdk_log: mpsc::Sender<String>,
    reader: Input,
    writer: Output,
    sink: SessionSink,
    control: mpsc::Receiver<SessionControl>,
    signals: watch::Receiver<Signals>,
    registration_deadline: Instant,
    pending: VecDeque<Pending>,
    reset_seen: u64,
    flush_deadline: Option<Instant>,
    closing: bool,
    send_timeouts: u64,
    oversize: u64,
    picture_window: Arc<Semaphore>,
    #[cfg(test)]
    probe: Arc<Probe>,
}

enum Step {
    Signals(bool),
    Read(std::io::Result<usize>),
    Wrote(std::io::Result<usize>),
    SendExpired,
    Control(Option<SessionControl>),
    RegistrationExpired,
    FlushExpired,
}

impl Task {
    async fn run(mut self) -> SessionEnd {
        // clone: the provider keeps its own handle to this session.
        let started = SessionEvent::Started(self.handle.clone());
        if !report(&self.sink, started).await {
            self.core.end(SessionEnd::HostClosed, &mut Vec::new());
        }
        if !self.received.is_empty() {
            let mut events = Vec::new();
            self.core.receive_frames(
                std::mem::take(&mut self.received),
                Instant::now().into_std(),
                &mut events,
            );
            if !self.handle_events(events).await {
                self.core.end(SessionEnd::HostClosed, &mut Vec::new());
            }
        }
        let mut buffer = vec![0_u8; READ_CHUNK];
        let end = loop {
            #[cfg(test)]
            self.probe
                .iterations
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let now = Instant::now();
            if self.pending.is_empty()
                && let Some(pong) = self.core.take_pong()
            {
                self.pending.push_back(Pending {
                    bytes: pong,
                    written: 0,
                    deadline: None,
                });
            }
            #[cfg(test)]
            self.probe
                .high_water
                .fetch_max(self.pending.len(), std::sync::atomic::Ordering::Relaxed);
            if let Some(head) = self.pending.front_mut()
                && head.deadline.is_none()
            {
                head.deadline = Some(after(now, SEND_TIMEOUT));
            }
            if let Some(end) = self.core.ended()
                && self.pending.is_empty()
            {
                break end;
            }
            if self.core.ended().is_none() && !self.finish_reset(now).await {
                self.core.end(SessionEnd::HostClosed, &mut Vec::new());
            }
            let step = self.next_step(&mut buffer).await;
            let mut events = Vec::new();
            match step {
                Step::Signals(open) => self.on_signals(open, &mut events),
                Step::Read(Ok(0) | Err(_)) | Step::Wrote(Ok(0) | Err(_)) => {
                    self.pending.clear();
                    self.core.end(SessionEnd::StreamEnded, &mut events);
                }
                Step::Read(Ok(read)) => {
                    let data = buffer.get(..read).unwrap_or_default();
                    self.core
                        .receive(data, Instant::now().into_std(), &mut events);
                }
                Step::Wrote(Ok(written)) => self.advance(written),
                Step::SendExpired => self.send_expired(&mut events),
                Step::Control(Some(message)) => self.apply(message),
                Step::Control(None) => self.on_signals(false, &mut events),
                Step::RegistrationExpired => self
                    .core
                    .expire_registration(Instant::now().into_std(), &mut events),
                // `finish_reset` acts on it at the top of the next turn.
                Step::FlushExpired => {}
            }
            if !self.handle_events(events).await {
                self.core.end(SessionEnd::HostClosed, &mut Vec::new());
            }
            if self.core.ended().is_some() {
                // Pending writes (a close frame) get one bounded flush.
                self.flush_pending().await;
            }
        };
        // clone: the event carries its own copy of the id.
        let installation = self.handle.installation.clone();
        let _ = report(
            &self.sink,
            SessionEvent::Ended {
                session: self.handle.id,
                installation,
                end,
            },
        )
        .await;
        let _ = tokio::time::timeout(SEND_TIMEOUT, self.writer.shutdown()).await;
        end
    }

    async fn next_step(&mut self, buffer: &mut [u8]) -> Step {
        let ended = self.core.ended().is_some();
        let head_deadline = self.pending.front().and_then(|head| head.deadline);
        let head: &[u8] = self
            .pending
            .front()
            .and_then(|head| head.bytes.get(head.written..))
            .unwrap_or_default();
        let has_head = !head.is_empty();
        let registered = self.core.firewall().is_registered();
        let receive_control = self.pending.is_empty() && !ended && !self.closing;
        // Biased; the write and every deadline come before the read.
        // A branch after the read is polled only
        // when the read is pending, so a plugin that keeps sending
        // frames would otherwise hold off its own 2 s write bound. The
        // control queue stays after the read: it is taken only while nothing
        // is pending, so a flooding plugin delays only its own messages,
        // which the overflow reset (with its flush bound, above) handles.
        tokio::select! {
            biased;
            changed = self.signals.changed(), if !self.closing => Step::Signals(changed.is_ok()),
            wrote = self.writer.write(head), if has_head => Step::Wrote(wrote),
            () = tokio::time::sleep_until(head_deadline.unwrap_or_else(Instant::now)), if head_deadline.is_some() => Step::SendExpired,
            () = tokio::time::sleep_until(self.registration_deadline), if !registered && !ended => Step::RegistrationExpired,
            () = tokio::time::sleep_until(self.flush_deadline.unwrap_or_else(Instant::now)), if self.flush_deadline.is_some() && !ended => Step::FlushExpired,
            read = self.reader.read(buffer), if !ended && self.pending.len() < READ_PENDING_BOUND => Step::Read(read),
            message = self.control.recv(), if receive_control => Step::Control(message),
        }
    }

    /// A close request (or every handle gone): write the host close frame
    /// and end.
    fn on_signals(&mut self, open: bool, events: &mut Vec<CoreEvent>) {
        let signals = *self.signals.borrow_and_update();
        if (signals.closing || !open) && !self.closing {
            self.closing = true;
            if self.core.ended().is_none() {
                // Drop anything not yet started; finish a partial message.
                self.pending.retain(|pending| pending.written > 0);
                self.pending.push_back(Pending {
                    bytes: encode_host_close(),
                    written: 0,
                    deadline: None,
                });
                self.core.end(SessionEnd::HostClosed, events);
            }
        }
    }

    /// The head missed its 2 s bound: an unstarted message is dropped and
    /// counted; a partly written one cannot be cut from the stream, so the
    /// session ends.
    fn send_expired(&mut self, events: &mut Vec<CoreEvent>) {
        let started = self.pending.front().is_some_and(|head| head.written > 0);
        if started {
            tracing::warn!("a plugin stopped reading its socket; the session ends");
            self.pending.clear();
            self.core.end(SessionEnd::SendStalled, events);
            return;
        }
        self.pending.pop_front();
        self.send_timeouts = self.send_timeouts.saturating_add(1);
        if self.send_timeouts == 1 {
            tracing::warn!("a message to a plugin was not sent within 2 s; dropped");
        }
    }

    fn advance(&mut self, written: usize) {
        if let Some(head) = self.pending.front_mut() {
            head.written = head.written.saturating_add(written);
            if head.written >= head.bytes.len() {
                self.pending.pop_front();
            }
        }
    }

    fn apply(&mut self, message: SessionControl) {
        match message {
            SessionControl::Send(text) => {
                if let Ok(bytes) = encode_text(&text) {
                    self.pending.push_back(Pending {
                        bytes,
                        written: 0,
                        deadline: None,
                    });
                } else {
                    self.oversize = self.oversize.saturating_add(1);
                    if self.oversize == 1 {
                        tracing::warn!("a message to a plugin exceeds 8 MiB; dropped");
                    }
                }
            }
            SessionControl::Admit { context, entry } => {
                self.core.firewall_mut().admit_context(context, entry);
            }
            SessionControl::Retire { context } => {
                self.core.firewall_mut().retire_context(&context);
            }
            SessionControl::StoredContexts(stored) => {
                self.core.firewall_mut().set_stored_contexts(stored);
            }
            SessionControl::Inspector { context, open } => {
                self.core.firewall_mut().set_inspector_open(&context, open);
            }
        }
    }

    /// Finishes an overflow reset once the queue has drained; `false` when
    /// the provider is gone.
    async fn finish_reset(&mut self, now: Instant) -> bool {
        let reset = self.signals.borrow().reset;
        if reset == self.reset_seen {
            return true;
        }
        let deadline = *self.flush_deadline.get_or_insert(after(now, FLUSH_TIMEOUT));
        if now >= deadline {
            self.abandon_queue();
            self.flush_deadline = None;
            if !self.pending.is_empty() {
                // A partly written message is still stuck after the flush
                // bound: the stream is wedged.
                tracing::warn!("a plugin's queue did not drain within 2 s; the session ends");
                self.pending.clear();
                self.core.end(SessionEnd::SendStalled, &mut Vec::new());
                return true;
            }
        }
        if !self.control.is_empty() || !self.pending.is_empty() {
            return true;
        }
        self.core.firewall_mut().retire_all();
        self.reset_seen = reset;
        self.flush_deadline = None;
        // clone: the event carries its own copy of the id.
        let installation = self.handle.installation.clone();
        report(
            &self.sink,
            SessionEvent::Drained {
                session: self.handle.id,
                installation,
                generation: reset,
            },
        )
        .await
    }

    /// The flush bound passed: discard what is still queued (context
    /// messages are moot, the firewall forgets every context next).
    fn abandon_queue(&mut self) {
        let mut dropped = 0_u64;
        while let Ok(message) = self.control.try_recv() {
            if matches!(message, SessionControl::Send(_)) {
                dropped = dropped.saturating_add(1);
            }
        }
        let before = self.pending.len();
        self.pending.retain(|pending| pending.written > 0);
        dropped = dropped.saturating_add(
            u64::try_from(before.saturating_sub(self.pending.len())).unwrap_or(u64::MAX),
        );
        if dropped > 0 {
            tracing::warn!(
                dropped,
                "plugin queue flush exceeded 2 s; queued messages discarded"
            );
        }
    }

    /// Acts on core events; `false` when the provider is gone.
    async fn handle_events(&mut self, events: Vec<CoreEvent>) -> bool {
        for event in events {
            let message = match event {
                CoreEvent::Write(bytes) => {
                    self.pending.push_back(Pending {
                        bytes,
                        written: 0,
                        deadline: None,
                    });
                    continue;
                }
                CoreEvent::Registered => {
                    // The provider owns registration and context reconciliation.
                    let event = SessionEvent::Registered {
                        session: self.handle.id,
                        // clone: the event carries its own copy of the id.
                        installation: self.handle.installation.clone(),
                    };
                    if !report(&self.sink, event).await {
                        return false;
                    }
                    continue;
                }
                CoreEvent::Accepted(Inbound::LogMessage { message }, _) => {
                    let _ = tokio::time::timeout(SEND_TIMEOUT, self.sdk_log.send(message)).await;
                    continue;
                }
                CoreEvent::Accepted(command, bytes) => {
                    let mut picture_budget = PictureBudget::default();
                    if bytes != 0 {
                        // clone: the permit keeps its session window alive through decode.
                        let window = Arc::clone(&self.picture_window);
                        let permit = tokio::select! {
                            biased;
                            _ = self.signals.wait_for(|signals| signals.closing) => return false,
                            permit = window.acquire_many_owned(bytes) => permit,
                        };
                        let Ok(permit) = permit else {
                            return false;
                        };
                        picture_budget = PictureBudget::hold(permit);
                    }
                    SessionEvent::Command {
                        session: self.handle.id,
                        // clone: the event carries its own copy of the id.
                        installation: self.handle.installation.clone(),
                        command,
                        picture_budget,
                    }
                }
                CoreEvent::NotProvided(capability) => SessionEvent::NotProvided {
                    session: self.handle.id,
                    // clone: the notice owns its copy of the installation id.
                    installation: self.handle.installation.clone(),
                    capability,
                },
                CoreEvent::Ended(_) => continue,
            };
            // Backpressure the plugin's socket when the runtime is busy.
            // An explicit close still interrupts a queued display command.
            if !tokio::select! {
                biased;
                _ = self.signals.wait_for(|signals| signals.closing) => false,
                sent = self.sink.0.send(message) => sent.is_ok(),
            } {
                return false;
            }
        }
        true
    }

    /// Writes what is pending within one send bound (after the session
    /// ended: the close frame).
    async fn flush_pending(&mut self) {
        let deadline = after(Instant::now(), SEND_TIMEOUT);
        while let Some(head) = self.pending.front() {
            let bytes = head.bytes.get(head.written..).unwrap_or_default();
            match tokio::time::timeout_at(deadline, self.writer.write(bytes)).await {
                Ok(Ok(written)) if written > 0 => self.advance(written),
                _ => {
                    self.pending.clear();
                    break;
                }
            }
        }
    }
}

/// `instant + duration` (unreachable overflow keeps `instant`).
fn after(instant: Instant, duration: Duration) -> Instant {
    instant.checked_add(duration).unwrap_or(instant)
}

/// Reports to the provider; `false` when it is gone.
async fn report(sink: &SessionSink, event: SessionEvent) -> bool {
    matches!(
        tokio::time::timeout(REPORT_TIMEOUT, sink.0.send(event)).await,
        Ok(Ok(()))
    )
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::Probe;
