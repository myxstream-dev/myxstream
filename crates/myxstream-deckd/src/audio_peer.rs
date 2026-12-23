//! deckd's audiod peer.
//!
//! One actor owns the connection, its control-row revision state, the
//! connection-scoped meter selection and every mutation. The public handle
//! is the built-in provider's narrow [`AudioCapability`]: it never exposes
//! an unfiltered meter topic and never queues a mutation across reconnects.
//!
//! `requests` covers audio capability dispatch and connection-scoped level subscriptions.
//! `publication` covers audio control row and target projection.
//! `bench` holds the audio peer benchmarks' fixtures.
//! `tests` covers connection and capability behaviour.

mod publication;
mod requests;

use publication::{
    active_target_appearances, appearance_key, forget_listed_targets, host_row, publish_rows,
    publish_targets, publish_unlisted_targets, reconcile_retained_targets, retain_session_targets,
};
use requests::{
    CommandResult, apply_command, deliver_levels, level_source, prune_closed_levels,
    selected_sources, update_selection,
};

#[cfg(test)]
use publication::audio_target;

use crate::wire::wire_invariant;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use async_trait::async_trait;
use futures_core::Stream;
use myxstream_actions::Error as ActionError;
use myxstream_actions::capabilities::{
    AudioCapability, CapabilityRequest, HostCapability, LevelStream, LevelTarget, MeasuredLevel,
};
use myxstream_actions_builtin::host::{
    AudioTargetAppearance, AudioTargets, ControlRow as HostControlRow, ControlRows,
};
use myxstream_ipc::client::{
    ClientError, ConnectOptions, Connection, Event, Events, Reason, SystemHello, SystemSubscribe,
    sanitise_for_display,
};
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::audio::Topic;
use myxstream_ipc::dto::audio::diagnostics::{
    Counters, DiagnosticName, DiagnosticsBounds, NonNegative, SessionDiagnostics, Timing,
};
use myxstream_ipc::dto::audio::meter;
use myxstream_ipc::dto::audio::model::{Channel, ControlRow, Mix};
use myxstream_ipc::dto::audio::notifications::{AudioNotification, MeterSelectedParams};
use myxstream_ipc::dto::audio::target::{ControlTarget, LevelSource, SelectableSourceInput};
use myxstream_ipc::dto::audio::values::TargetId;
use myxstream_ipc::dto::audio::values::{BoundedMap, NonNegativeRange, Quantised};
use myxstream_ipc::dto::audio::{channel, control, mix};
use myxstream_ipc::dto::deck::status::AudioLinkState;
use myxstream_ipc::dto::system::{Hello, SubscriptionSet, TopicsParams};
use myxstream_ipc::error::Code;
use myxstream_ipc::types::{BoundedVec, Count, Revision, UniqueVec};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

const COMMANDS: usize = 64;
const MAX_LEVEL_SOURCES: usize = 64;
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const RECONNECT: Duration = Duration::from_millis(500);
const PUBLISH_DELAY: Duration = Duration::from_millis(20);
/// The most audio target appearances deckd retains for targets audiod no
/// longer lists, or while it is away. The oldest is evicted
/// first.
const RETAINED_TARGETS: std::num::NonZeroUsize = match std::num::NonZeroUsize::new(256) {
    Some(limit) => limit,
    None => std::num::NonZeroUsize::MIN,
};

const DISCONNECTED: &str = "Audio daemon disconnected";
const UPDATE_REQUIRED: &str = "Audio daemon needs the Control Desk API update";
const FEEDBACK_UNAVAILABLE: &str = "Audio feedback unavailable";
const GENERATION_CHANGED: &str = "Audio connection changed before dispatch";
const UNCONFIRMED: &str = "Audio operation unconfirmed; it will not be retried";
const INVALID_RESPONSE: &str = "Invalid audio response; operation unconfirmed and not retried";

/// The peer state shared with the runtime/status surface.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LinkStatus {
    pub(crate) link: AudioLinkState,
    pub(crate) generation: u64,
    pub(crate) reason: String,
}

impl Default for LinkStatus {
    fn default() -> Self {
        Self {
            link: AudioLinkState::Disconnected,
            generation: 0,
            reason: String::from(DISCONNECTED),
        }
    }
}

/// The peer counters. [`AudioPeerBridge`] converts this redacted
/// snapshot and its bounded request-duration histogram into the common DTO.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct DiagnosticsSnapshot {
    pub(crate) connection_attempts: u64,
    pub(crate) connections_established: u64,
    pub(crate) connections_lost: u64,
    pub(crate) connection_failures: u64,
    pub(crate) protocol_failures: u64,
    pub(crate) resyncs: u64,
    pub(crate) notifications_applied: u64,
    pub(crate) level_selection_changes: u64,
    pub(crate) requests_dispatched: u64,
    pub(crate) requests_completed: u64,
    pub(crate) requests_failed: u64,
    pub(crate) requests_refused_generation: u64,
    pub(crate) request_timing: RequestTimingSnapshot,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct RequestTimingSnapshot {
    pub(crate) count: u64,
    pub(crate) window_count: u64,
    pub(crate) p50_ms: u64,
    pub(crate) p95_ms: u64,
    pub(crate) max_ms: u64,
}

#[derive(Debug, Default)]
struct Diagnostics {
    connection_attempts: AtomicU64,
    connections_established: AtomicU64,
    connections_lost: AtomicU64,
    connection_failures: AtomicU64,
    protocol_failures: AtomicU64,
    resyncs: AtomicU64,
    notifications_applied: AtomicU64,
    level_selection_changes: AtomicU64,
    requests_dispatched: AtomicU64,
    requests_completed: AtomicU64,
    requests_failed: AtomicU64,
    requests_refused_generation: AtomicU64,
    // Mutex: request completions and the once-per-second diagnostics bridge
    // share one bounded (512-item) synchronous histogram. The lock is never
    // held across an await; an actor round trip would distort the timing it
    // records, so a channel is not an equivalent replacement.
    request_timing: Mutex<RequestTiming>,
}

#[derive(Debug, Default)]
struct RequestTiming {
    count: u64,
    window: VecDeque<u64>,
}

impl Diagnostics {
    fn snapshot(&self) -> DiagnosticsSnapshot {
        let get = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        DiagnosticsSnapshot {
            connection_attempts: get(&self.connection_attempts),
            connections_established: get(&self.connections_established),
            connections_lost: get(&self.connections_lost),
            connection_failures: get(&self.connection_failures),
            protocol_failures: get(&self.protocol_failures),
            resyncs: get(&self.resyncs),
            notifications_applied: get(&self.notifications_applied),
            level_selection_changes: get(&self.level_selection_changes),
            requests_dispatched: get(&self.requests_dispatched),
            requests_completed: get(&self.requests_completed),
            requests_failed: get(&self.requests_failed),
            requests_refused_generation: get(&self.requests_refused_generation),
            request_timing: self.request_timing.lock().map_or_else(
                |_| RequestTimingSnapshot::default(),
                |timing| timing.snapshot(),
            ),
        }
    }

    fn observe_request(&self, elapsed: Duration) {
        let millis = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        if let Ok(mut timing) = self.request_timing.lock() {
            timing.count = timing.count.saturating_add(1);
            timing.window.push_back(millis);
            if timing.window.len() > 512 {
                timing.window.pop_front();
            }
        }
    }
}

impl RequestTiming {
    fn snapshot(&self) -> RequestTimingSnapshot {
        let mut values = self.window.iter().copied().collect::<Vec<_>>();
        values.sort_unstable();
        let percentile = |numerator: usize, denominator: usize| {
            if values.is_empty() {
                return 0;
            }
            let index = values
                .len()
                .saturating_mul(numerator)
                .div_ceil(denominator)
                .saturating_sub(1)
                .min(values.len() - 1);
            values.get(index).copied().unwrap_or(0)
        };
        RequestTimingSnapshot {
            count: self.count,
            window_count: u64::try_from(values.len()).unwrap_or(u64::MAX),
            p50_ms: percentile(50, 100),
            p95_ms: percentile(95, 100),
            max_ms: values.last().copied().unwrap_or(0),
        }
    }
}

fn session_diagnostics(
    snapshot: DiagnosticsSnapshot,
    uptime: Duration,
    link: &LinkStatus,
    controls: &ControlRows,
) -> Result<SessionDiagnostics, crate::error::DeckError> {
    use crate::error::DeckError;

    const SITE: &str = "session_diagnostics";

    let name = |value| {
        DiagnosticName::new(value)
            .map_err(|error| wire_invariant(SITE, "DiagnosticName", error.reason(), None))
    };
    let count = |value| Count::new(value).unwrap_or(Count::MAX);
    let counters = Counters::new(vec![
        (
            name("connectionAttempts")?,
            count(snapshot.connection_attempts),
        ),
        (
            name("connectionFailures")?,
            count(snapshot.connection_failures),
        ),
        (
            name("connectionsEstablished")?,
            count(snapshot.connections_established),
        ),
        (name("connectionsLost")?, count(snapshot.connections_lost)),
        (
            name("levelSelectionChanges")?,
            count(snapshot.level_selection_changes),
        ),
        (
            name("notificationsApplied")?,
            count(snapshot.notifications_applied),
        ),
        (name("protocolFailures")?, count(snapshot.protocol_failures)),
        (
            name("requestsCompleted")?,
            count(snapshot.requests_completed),
        ),
        (
            name("requestsDispatched")?,
            count(snapshot.requests_dispatched),
        ),
        (name("requestsFailed")?, count(snapshot.requests_failed)),
        (
            name("requestsRefusedGeneration")?,
            count(snapshot.requests_refused_generation),
        ),
        (name("resyncs")?, count(snapshot.resyncs)),
    ])
    .map_err(|error| wire_invariant(SITE, "counters", error.reason(), None))?;
    let non_negative = |value: f64| {
        NonNegative::new(value).ok_or(DeckError::Internal("invalid audio peer diagnostics value"))
    };
    let gauges = BoundedMap::new(vec![
        (
            name("connected")?,
            non_negative(if link.link == AudioLinkState::Connected {
                1.0
            } else {
                0.0
            })?,
        ),
        (
            name("targets")?,
            non_negative(f64::from(
                u32::try_from(controls.rows.len()).unwrap_or(u32::MAX),
            ))?,
        ),
    ])
    .map_err(|error| wire_invariant(SITE, "gauges", error.reason(), None))?;
    let timing = snapshot.request_timing;
    let timings = BoundedMap::new(vec![(
        name("request")?,
        Timing {
            count: count(timing.count),
            window_count: count(timing.window_count),
            p50_ms: non_negative(f64::from(u32::try_from(timing.p50_ms).unwrap_or(u32::MAX)))?,
            p95_ms: non_negative(f64::from(u32::try_from(timing.p95_ms).unwrap_or(u32::MAX)))?,
            max_ms: non_negative(f64::from(u32::try_from(timing.max_ms).unwrap_or(u32::MAX)))?,
        },
    )])
    .map_err(|error| wire_invariant(SITE, "timings", error.reason(), None))?;
    Ok(SessionDiagnostics {
        uptime_seconds: Quantised::<NonNegativeRange, 3>::round(uptime.as_secs_f64())
            .ok_or(DeckError::Internal("invalid audio peer diagnostics uptime"))?,
        counters,
        gauges,
        timings,
        recent_activity: BoundedVec::new(Vec::new())
            .map_err(|error| wire_invariant(SITE, "recentActivity", error.reason(), None))?,
        bounds: DiagnosticsBounds {
            timing_samples_per_metric: count(512),
            recent_activity: count(50),
        },
    })
}

/// Opens one audiod connection. The production implementation uses the
/// product socket; tests hand the actor one side of a socketpair.
#[async_trait]
pub(crate) trait Connector: Send + Sync + fmt::Debug {
    async fn connect(&self) -> Result<(Connection, Events<AudioNotification>), ClientError>;
}

/// Product socket connector, constructed only by deckd's serve lifecycle.
#[derive(Clone, Debug)]
pub(crate) struct SocketConnector {
    endpoint: myxstream_ipc::client::Endpoint,
}

impl SocketConnector {
    #[must_use]
    pub(crate) fn new(endpoint: myxstream_ipc::client::Endpoint) -> Self {
        Self { endpoint }
    }
}

#[async_trait]
impl Connector for SocketConnector {
    async fn connect(&self) -> Result<(Connection, Events<AudioNotification>), ClientError> {
        Connection::connect(&self.endpoint, ConnectOptions::peer()).await
    }
}

/// Owner of the peer actor. Dropping it is an emergency stop; lifecycle
/// uses [`Self::stop`] so every level stream ends before shutdown continues.
pub(crate) struct AudioPeer {
    handle: AudioPeerHandle,
    controls: watch::Receiver<Arc<ControlRows>>,
    targets: watch::Receiver<Arc<AudioTargets>>,
    link: watch::Receiver<LinkStatus>,
    diagnostics: Arc<Diagnostics>,
    started: std::time::Instant,
    pending: Option<PendingPeer>,
    task: Option<JoinHandle<()>>,
    exited: watch::Receiver<()>,
}

type PendingPeer = (
    Arc<dyn Connector>,
    mpsc::Receiver<Command>,
    watch::Sender<Arc<ControlRows>>,
    watch::Sender<Arc<AudioTargets>>,
    watch::Sender<LinkStatus>,
    watch::Sender<()>,
);

impl fmt::Debug for AudioPeer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("AudioPeer").finish_non_exhaustive()
    }
}

impl AudioPeer {
    #[cfg_attr(not(test), expect(dead_code, reason = "tests start the peer eagerly"))]
    #[must_use]
    pub(crate) fn spawn(connector: Arc<dyn Connector>) -> Self {
        let mut peer = Self::new(connector);
        peer.start();
        peer
    }

    /// Creates the provider-facing channels without beginning any socket
    /// work. The serve lifecycle uses this to build the provider graph, then
    /// starts the audio peer at the final pre-readiness step.
    #[must_use]
    pub(crate) fn new(connector: Arc<dyn Connector>) -> Self {
        let (commands, command_rx) = mpsc::channel(COMMANDS);
        let (controls_tx, controls) = watch::channel(Arc::new(ControlRows {
            connected: false,
            error: String::from(DISCONNECTED),
            rows: Vec::new(),
        }));
        let (targets_tx, targets) = watch::channel(Arc::new(AudioTargets::default()));
        let (link_tx, link) = watch::channel(LinkStatus::default());
        let diagnostics = Arc::new(Diagnostics::default());
        let (exit, exited) = watch::channel(());
        Self {
            handle: AudioPeerHandle {
                commands,
                link: link.clone(), // clone: calls reject against the actor's current generation.
            },
            controls,
            targets,
            link,
            diagnostics,
            started: std::time::Instant::now(),
            pending: Some((
                connector,
                command_rx,
                controls_tx,
                targets_tx,
                link_tx,
                exit,
            )),
            task: None,
            exited,
        }
    }

    /// Starts the one peer actor. Calling it twice is harmless.
    pub(crate) fn start(&mut self) {
        let Some((connector, commands, controls, targets, link, exit)) = self.pending.take() else {
            return;
        };
        self.started = std::time::Instant::now();
        let peer = run(
            connector,
            commands,
            controls,
            targets,
            link,
            Arc::clone(&self.diagnostics), // clone: the owner reads counters while the actor updates them.
        );
        self.task = Some(tokio::spawn(async move {
            // Dropped with this future, however it ends, which closes `exited`.
            let _exit = exit;
            peer.await;
        }));
    }

    #[must_use]
    pub(crate) fn is_finished(&self) -> bool {
        self.task
            .as_ref()
            .is_some_and(tokio::task::JoinHandle::is_finished)
    }

    /// Closes when the started actor's task ends, by returning or by an
    /// abort: the lifecycle's cue to run its health check.
    #[must_use]
    pub(crate) fn exit_signal(&self) -> watch::Receiver<()> {
        self.exited.clone() // clone: the lifecycle waits on its own receiver.
    }

    #[cfg(feature = "dev-harness")]
    pub(crate) fn abort_for_harness(&mut self) {
        if let Some(task) = self.task.as_mut() {
            task.abort();
        }
    }

    #[must_use]
    pub(crate) fn handle(&self) -> AudioPeerHandle {
        self.handle.clone() // clone: provider host and lifecycle share the actor front door.
    }

    #[must_use]
    pub(crate) fn controls(&self) -> watch::Receiver<Arc<ControlRows>> {
        self.controls.clone() // clone: every consumer gets an independent latest-value cursor.
    }

    #[must_use]
    pub(crate) fn targets(&self) -> watch::Receiver<Arc<AudioTargets>> {
        self.targets.clone() // clone: every consumer gets an independent latest-value cursor.
    }

    #[must_use]
    pub(crate) fn link(&self) -> watch::Receiver<LinkStatus> {
        self.link.clone() // clone: runtime status and notifications observe the same state.
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "diagnostics are consumed through the runtime bridge"
        )
    )]
    #[must_use]
    pub(crate) fn diagnostics(&self) -> DiagnosticsSnapshot {
        self.diagnostics.snapshot()
    }

    /// Starts the status, host and diagnostics bridge to the device runtime,
    /// which implements [`PeerRuntime`]; the serve lifecycle owns the bridge.
    #[must_use]
    pub(crate) fn bridge(&self, runtime: Arc<dyn PeerRuntime>) -> AudioPeerBridge {
        AudioPeerBridge::spawn(
            self.link(),
            self.controls(),
            self.targets(),
            Arc::clone(&self.diagnostics), // clone: peer and bridge read the same atomic metrics.
            self.started,
            runtime,
        )
    }

    pub(crate) async fn stop(mut self) {
        if self.task.is_none() {
            self.pending.take();
            return;
        }
        let (reply, stopped) = oneshot::channel();
        let graceful = tokio::time::timeout(STOP_TIMEOUT, async {
            self.handle.commands.send(Command::Stop(reply)).await.ok()?;
            stopped.await.ok()?;
            self.task.as_mut()?.await.ok()?;
            Some(())
        })
        .await
        .ok()
        .flatten()
        .is_some();
        if !graceful && let Some(task) = &mut self.task {
            task.abort();
            let _joined = task.await;
        }
    }
}

/// The device runtime's side of the bridge. `publish_audio_link` updates
/// `DeckStatus.audio.link` and emits `deck.changed`; controls replace the
/// built-in host watch; invalidation preserves pressed state while dropping
/// old-generation queued gestures.
pub(crate) trait PeerRuntime: Send + Sync + fmt::Debug {
    fn publish_audio_link(&self, status: LinkStatus);
    fn replace_audio_controls(&self, controls: Arc<ControlRows>);
    fn replace_audio_targets(&self, targets: Arc<AudioTargets>);
    fn invalidate_audio(&self);
    fn replace_audio_diagnostics(&self, diagnostics: SessionDiagnostics);
}

pub(crate) struct AudioPeerBridge {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl fmt::Debug for AudioPeerBridge {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AudioPeerBridge")
            .finish_non_exhaustive()
    }
}

impl AudioPeerBridge {
    fn spawn(
        mut link: watch::Receiver<LinkStatus>,
        mut controls: watch::Receiver<Arc<ControlRows>>,
        mut targets: watch::Receiver<Arc<AudioTargets>>,
        diagnostics: Arc<Diagnostics>,
        started: std::time::Instant,
        runtime: Arc<dyn PeerRuntime>,
    ) -> Self {
        let (stop, mut stop_rx) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut diagnostics_tick = tokio::time::interval(Duration::from_secs(1));
            diagnostics_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            diagnostics_tick.tick().await;
            let mut previous = link.borrow().clone(); // clone: bridge keeps its own transition edge.
            runtime.publish_audio_link(previous.clone()); // clone: status publication and edge tracking own values.
            // The watch borrow ends before any runtime call.
            let rows = Arc::clone(&controls.borrow()); // clone: host owns the latest immutable rows.
            runtime.replace_audio_controls(Arc::clone(&rows)); // clone: the first diagnostics snapshot reads the same rows.
            let appearances = {
                let borrowed = targets.borrow();
                // clone: the runtime owns the initial immutable appearances after the borrow ends.
                Arc::clone(&borrowed)
            };
            runtime.replace_audio_targets(appearances);
            if let Ok(snapshot) =
                session_diagnostics(diagnostics.snapshot(), started.elapsed(), &previous, &rows)
            {
                runtime.replace_audio_diagnostics(snapshot);
            }
            loop {
                tokio::select! {
                    // The peer publishes a generation's link edge before its
                    // rows (`publish_connected`). Polling in that order keeps
                    // the edge (and its invalidation) ahead of the rows it
                    // introduces when both are ready.
                    biased;
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() { break; }
                    }
                    changed = link.changed() => {
                        if changed.is_err() { break; }
                        let next = link.borrow().clone(); // clone: release the watch borrow before callbacks.
                        if previous.generation != next.generation
                            || (previous.link == AudioLinkState::Connected
                                && next.link != AudioLinkState::Connected)
                        {
                            runtime.invalidate_audio();
                        }
                        runtime.publish_audio_link(next.clone()); // clone: retain the next edge after publication.
                        previous = next;
                    }
                    changed = controls.changed() => {
                        if changed.is_err() { break; }
                        let rows = Arc::clone(&controls.borrow()); // clone: host owns immutable rows once the watch borrow has ended.
                        runtime.replace_audio_controls(rows);
                    }
                    changed = targets.changed() => {
                        if changed.is_err() { break; }
                        let appearances = {
                            let borrowed = targets.borrow();
                            // clone: the runtime owns the immutable appearances after the borrow ends.
                            Arc::clone(&borrowed)
                        };
                        runtime.replace_audio_targets(appearances);
                    }
                    _ = diagnostics_tick.tick() => {
                        let edge = link.borrow().clone(); // clone: diagnostics own the link edge once the watch borrow has ended.
                        let rows = Arc::clone(&controls.borrow()); // clone: diagnostics own the rows once the watch borrow has ended.
                        if let Ok(snapshot) = session_diagnostics(
                            diagnostics.snapshot(),
                            started.elapsed(),
                            &edge,
                            &rows,
                        ) {
                            runtime.replace_audio_diagnostics(snapshot);
                        }
                    }
                }
            }
        });
        Self { stop, task }
    }

    pub(crate) async fn stop(mut self) {
        self.stop.send_replace(true);
        if tokio::time::timeout(STOP_TIMEOUT, &mut self.task)
            .await
            .is_err()
        {
            self.task.abort();
            let _joined = (&mut self.task).await;
        }
    }
}

impl Drop for AudioPeer {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

/// Cloneable provider-facing peer handle.
#[derive(Clone, Debug)]
pub(crate) struct AudioPeerHandle {
    commands: mpsc::Sender<Command>,
    link: watch::Receiver<LinkStatus>,
}

impl AudioPeerHandle {
    fn connected_generation(&self) -> Result<u64, ActionError> {
        let status = self.link.borrow();
        if status.link == AudioLinkState::Connected {
            Ok(status.generation)
        } else {
            Err(capability(&status.reason))
        }
    }
}

#[async_trait]
impl HostCapability for AudioPeerHandle {
    async fn invoke(&self, request: CapabilityRequest) -> Result<serde_json::Value, ActionError> {
        let permit = self
            .commands
            .reserve()
            .await
            .map_err(|_| capability(DISCONNECTED))?;
        // Sample immediately before
        // enqueue, after queue capacity is held.
        let generation = self.connected_generation()?;
        let (reply, answer) = oneshot::channel();
        permit.send(Command::Invoke {
            generation,
            request,
            reply,
        });
        answer.await.map_err(|_| capability(DISCONNECTED))?
    }
}

#[async_trait]
impl AudioCapability for AudioPeerHandle {
    async fn level(&self, target: LevelTarget) -> Result<LevelStream, ActionError> {
        let source = level_source(target)?;
        let permit = self
            .commands
            .reserve()
            .await
            .map_err(|_| capability(DISCONNECTED))?;
        let generation = self.connected_generation()?;
        let (reply, answer) = oneshot::channel();
        permit.send(Command::AddLevel {
            generation,
            source,
            reply,
        });
        let frames = answer.await.map_err(|_| capability(DISCONNECTED))??;
        Ok(Box::pin(frames))
    }
}

enum Command {
    Invoke {
        generation: u64,
        request: CapabilityRequest,
        reply: oneshot::Sender<Result<serde_json::Value, ActionError>>,
    },
    AddLevel {
        generation: u64,
        source: LevelSource,
        reply: oneshot::Sender<LevelSubscription>,
    },
    Stop(oneshot::Sender<()>),
}

type LevelSubscription = Result<LatestReceiver<Result<MeasuredLevel, ActionError>>, ActionError>;

struct Subscriber {
    source: LevelSource,
    frames: LatestSender<Result<MeasuredLevel, ActionError>>,
}

struct LatestState<T> {
    value: Option<T>,
    receiver_open: bool,
    sender_open: bool,
    waker: Option<Waker>,
}

// Mutex: this is a one-sender/one-receiver latest-value slot whose poll path
// must atomically replace the value and waker. It is bounded to one item,
// never held across an await, and cannot backpressure the realtime peer;
// these invariants make a shared synchronous lock appropriate.
struct LatestSender<T>(Arc<Mutex<LatestState<T>>>);

struct LatestReceiver<T> {
    state: Arc<Mutex<LatestState<T>>>,
    level_closed: Arc<Notify>,
}

fn latest_channel<T>(level_closed: &Arc<Notify>) -> (LatestSender<T>, LatestReceiver<T>) {
    let state = Arc::new(Mutex::new(LatestState {
        value: None,
        receiver_open: true,
        sender_open: true,
        waker: None,
    }));
    (
        LatestSender(Arc::clone(&state)), // clone: sender and receiver share one latest-value slot.
        LatestReceiver {
            state,
            level_closed: Arc::clone(level_closed), // clone: all receivers wake the same peer.
        },
    )
}

impl<T> LatestSender<T> {
    fn send_replace(&self, value: T) -> bool {
        let Ok(mut state) = self.0.lock() else {
            return false;
        };
        if !state.receiver_open {
            return false;
        }
        state.value = Some(value);
        let wake = state.waker.take();
        drop(state);
        if let Some(waker) = wake {
            waker.wake();
        }
        true
    }

    fn is_closed(&self) -> bool {
        self.0.lock().map_or(true, |state| !state.receiver_open)
    }
}

impl<T> Drop for LatestSender<T> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.lock() {
            state.sender_open = false;
            if let Some(waker) = state.waker.take() {
                waker.wake();
            }
        }
    }
}

impl<T> Stream for LatestReceiver<T> {
    type Item = T;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<T>> {
        let Ok(mut state) = self.state.lock() else {
            return Poll::Ready(None);
        };
        if let Some(value) = state.value.take() {
            return Poll::Ready(Some(value));
        }
        if !state.sender_open {
            return Poll::Ready(None);
        }
        state.waker = Some(context.waker().clone()); // clone: the channel owns the wake registration after this poll.
        Poll::Pending
    }
}

impl<T> Drop for LatestReceiver<T> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            state.receiver_open = false;
            state.value = None;
        }
        // The closed flags are durable and the peer sweeps them on each wake,
        // so concurrent drops can share one wake even when commands are full.
        self.level_closed.notify_one();
    }
}

struct Session {
    connection: Connection,
    events: Events<AudioNotification>,
    generation: u64,
    rows: BTreeMap<ControlTarget, AppliedRow>,
    list_revision: Revision,
    channels: BTreeMap<myxstream_ipc::types::AudioId, Channel>,
    mixes: BTreeMap<myxstream_ipc::types::AudioId, Mix>,
    /// Appearances of targets audiod does not list now, carried from one
    /// connection to the next for the deckd process's lifetime.
    retained_targets: RetainedTargets,
}

/// The last known appearance of each target audiod does not list, or of
/// every target while audiod is away. Stored action settings
/// carry ids but not names, so a key keeps showing its target's name,
/// unavailable. At most [`RETAINED_TARGETS`] entries; retaining one more
/// evicts the oldest.
#[derive(Debug)]
struct RetainedTargets(lru::LruCache<String, AudioTargetAppearance>);

impl Default for RetainedTargets {
    fn default() -> Self {
        Self(lru::LruCache::new(RETAINED_TARGETS))
    }
}

impl RetainedTargets {
    /// Keeps `appearance`, unavailable, as the newest entry.
    fn retain(&mut self, mut appearance: AudioTargetAppearance) {
        appearance.available = false;
        // `put` replaces an entry and makes it the newest; it evicts the
        // oldest when full. Entries are never read through `get`, so the
        // order is retention order.
        self.0.put(appearance_key(&appearance.target), appearance);
    }

    /// Drops the entry of a target audiod lists again.
    fn forget(&mut self, key: &str) {
        self.0.pop(key);
    }

    fn appearances(&self) -> impl Iterator<Item = &AudioTargetAppearance> {
        self.0.iter().map(|(_, appearance)| appearance)
    }
}

/// One applied control row: the revision that applied it, the wire row,
/// and its host form, converted once when the row changes so that each
/// coalesced publication only sorts and copies.
struct AppliedRow {
    revision: Revision,
    row: ControlRow,
    host: HostControlRow,
}

impl AppliedRow {
    fn new(revision: Revision, row: ControlRow) -> Self {
        let host = host_row(&row);
        Self {
            revision,
            row,
            host,
        }
    }
}

/// The row index of one `control.list` reply.
fn listed_rows(listed: control::ListResult) -> BTreeMap<ControlTarget, AppliedRow> {
    let revision = listed.revision;
    listed
        .controls
        .into_vec()
        .into_iter()
        .map(|row| (row.target().clone(), AppliedRow::new(revision, row))) // clone: the ordered index owns its typed key.
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Failure {
    Disconnected,
    Incompatible,
    Unavailable,
    InvalidResponse,
    Unconfirmed,
}

impl Failure {
    const fn state(self) -> AudioLinkState {
        match self {
            Self::Disconnected => AudioLinkState::Disconnected,
            Self::Incompatible => AudioLinkState::Incompatible,
            Self::Unavailable => AudioLinkState::Unavailable,
            Self::InvalidResponse => AudioLinkState::InvalidResponse,
            Self::Unconfirmed => AudioLinkState::Unconfirmed,
        }
    }

    const fn text(self) -> &'static str {
        match self {
            Self::Disconnected => DISCONNECTED,
            Self::Incompatible => UPDATE_REQUIRED,
            Self::Unavailable => FEEDBACK_UNAVAILABLE,
            Self::InvalidResponse => INVALID_RESPONSE,
            Self::Unconfirmed => UNCONFIRMED,
        }
    }
}

async fn run(
    connector: Arc<dyn Connector>,
    mut commands: mpsc::Receiver<Command>,
    controls: watch::Sender<Arc<ControlRows>>,
    targets: watch::Sender<Arc<AudioTargets>>,
    link: watch::Sender<LinkStatus>,
    diagnostics: Arc<Diagnostics>,
) {
    let mut generation = 0_u64;
    let mut first = true;
    let mut subscribers = BTreeMap::new();
    let mut next_subscriber = 0_u64;
    let level_closed = Arc::new(Notify::new());
    let mut retained = RetainedTargets::default();
    loop {
        if !first {
            let delay = tokio::time::sleep(RECONNECT);
            tokio::pin!(delay);
            loop {
                tokio::select! {
                    () = &mut delay => break,
                    () = level_closed.notified() => {
                        prune_closed_levels(&mut subscribers);
                    }
                    command = commands.recv() => {
                        if disconnected_command(command, &diagnostics) {
                            return;
                        }
                    }
                }
            }
        }
        first = false;
        diagnostics
            .connection_attempts
            .fetch_add(1, Ordering::Relaxed);
        let Ok((connection, events)) = connector.connect().await else {
            diagnostics
                .connection_failures
                .fetch_add(1, Ordering::Relaxed);
            publish_failure(&controls, &link, generation, Failure::Disconnected);
            publish_unlisted_targets(&targets, &retained);
            continue;
        };
        diagnostics
            .connections_established
            .fetch_add(1, Ordering::Relaxed);
        prune_closed_levels(&mut subscribers);
        match resync(
            connection,
            events,
            generation.saturating_add(1),
            &subscribers,
            &diagnostics,
        )
        .await
        {
            Ok(mut session) => {
                generation = session.generation;
                session.retained_targets = std::mem::take(&mut retained);
                forget_listed_targets(&mut session);
                publish_connected(&controls, &link, &session);
                publish_targets(&targets, &session);
                match connected_loop(
                    &mut session,
                    &mut subscribers,
                    &mut next_subscriber,
                    &level_closed,
                    &mut commands,
                    &controls,
                    &targets,
                    &link,
                    &diagnostics,
                )
                .await
                {
                    LoopExit::Stop(reply) => {
                        drop(session);
                        let _ignored = reply.send(());
                        return;
                    }
                    LoopExit::Failed(failure) => {
                        diagnostics.connections_lost.fetch_add(1, Ordering::Relaxed);
                        retained = retain_session_targets(&mut session);
                        publish_failure(&controls, &link, generation, failure);
                        publish_unlisted_targets(&targets, &retained);
                    }
                }
            }
            Err(failure) => {
                if matches!(failure, Failure::Incompatible | Failure::Unavailable) {
                    diagnostics
                        .protocol_failures
                        .fetch_add(1, Ordering::Relaxed);
                } else {
                    diagnostics
                        .connection_failures
                        .fetch_add(1, Ordering::Relaxed);
                }
                publish_failure(&controls, &link, generation, failure);
                publish_unlisted_targets(&targets, &retained);
            }
        }
    }
}

fn disconnected_command(command: Option<Command>, diagnostics: &Diagnostics) -> bool {
    let Some(command) = command else {
        return true;
    };
    match command {
        Command::Invoke { reply, .. } => {
            diagnostics
                .requests_refused_generation
                .fetch_add(1, Ordering::Relaxed);
            let _ignored = reply.send(Err(capability(GENERATION_CHANGED)));
        }
        Command::AddLevel { reply, .. } => {
            diagnostics
                .requests_refused_generation
                .fetch_add(1, Ordering::Relaxed);
            let _ignored = reply.send(Err(capability(GENERATION_CHANGED)));
        }
        Command::Stop(reply) => {
            let _ignored = reply.send(());
            return true;
        }
    }
    false
}

async fn resync(
    connection: Connection,
    events: Events<AudioNotification>,
    generation: u64,
    subscribers: &BTreeMap<u64, Subscriber>,
    diagnostics: &Diagnostics,
) -> Result<Session, Failure> {
    let topics = TopicsParams::new([Topic::Controls, Topic::Mixer, Topic::SelectedLevels])
        .map_err(|_| Failure::Unavailable)?;
    let selection = meter::SelectParams {
        sources: UniqueVec::new(selected_sources(subscribers)?)
            .map_err(|_| Failure::Unavailable)?,
    };
    // Send every request before awaiting a reply: the server executes these
    // in order, while resync completes in one round trip.
    let hello = connection
        .send::<SystemHello<Hello>>(&NoParams {})
        .await
        .map_err(resync_failure)?;
    let subscribed = connection
        .send::<SystemSubscribe<TopicsParams<Topic>, SubscriptionSet>>(&topics)
        .await
        .map_err(resync_failure)?;
    let listed = connection
        .send::<control::List>(&NoParams {})
        .await
        .map_err(resync_failure)?;
    let channels = connection
        .send::<channel::List>(&NoParams {})
        .await
        .map_err(resync_failure)?;
    let mixes = connection
        .send::<mix::List>(&NoParams {})
        .await
        .map_err(resync_failure)?;
    let selected = connection
        .send::<meter::Select>(&selection)
        .await
        .map_err(resync_failure)?;
    let hello = hello.await.map_err(resync_failure)?;
    connection.verify_hello(&hello).map_err(resync_failure)?;
    if hello.app_id != myxstream_ipc::dto::system::AppId::Audio {
        return Err(Failure::Unavailable);
    }
    subscribed.await.map_err(resync_failure)?;
    let listed = listed.await.map_err(resync_failure)?;
    let channels = channels.await.map_err(resync_failure)?;
    let mixes = mixes.await.map_err(resync_failure)?;
    selected.await.map_err(resync_failure)?;
    diagnostics.resyncs.fetch_add(1, Ordering::Relaxed);
    let list_revision = listed.revision;
    Ok(Session {
        connection,
        events,
        generation,
        rows: listed_rows(listed),
        list_revision,
        channels: channels
            .channels
            .into_vec()
            .into_iter()
            // clone: the index key and stored channel each own the same stable id.
            .map(|channel| (channel.id.clone(), channel))
            .collect(),
        mixes: mixes
            .mixes
            .into_vec()
            .into_iter()
            // clone: the index key and stored mix each own the same stable id.
            .map(|mix| (mix.id.clone(), mix))
            .collect(),
        retained_targets: RetainedTargets::default(),
    })
}

fn resync_failure(error: ClientError) -> Failure {
    match error {
        ClientError::DaemonUnavailable(Reason::Incompatible) => Failure::Incompatible,
        ClientError::DaemonUnavailable(Reason::InvalidReply) => Failure::Unavailable,
        ClientError::DaemonUnavailable(_) => Failure::Disconnected,
        ClientError::Rpc(error) if error.code() == Code::MethodNotFound => Failure::Incompatible,
        _ => Failure::Unavailable,
    }
}

enum LoopExit {
    Stop(oneshot::Sender<()>),
    Failed(Failure),
}

#[expect(
    clippy::too_many_arguments,
    reason = "the connected loop coordinates the owned session, command, publication, link, and diagnostics channels"
)]
async fn connected_loop(
    session: &mut Session,
    subscribers: &mut BTreeMap<u64, Subscriber>,
    next_subscriber: &mut u64,
    level_closed: &Arc<Notify>,
    commands: &mut mpsc::Receiver<Command>,
    controls: &watch::Sender<Arc<ControlRows>>,
    targets: &watch::Sender<Arc<AudioTargets>>,
    link: &watch::Sender<LinkStatus>,
    diagnostics: &Diagnostics,
) -> LoopExit {
    let mut rows_dirty = false;
    let mut targets_dirty = false;
    let mut publish_pending = false;
    let publish = tokio::time::sleep(Duration::from_hours(24));
    tokio::pin!(publish);
    loop {
        let change = tokio::select! {
            () = &mut publish, if publish_pending => {
                publish_pending = false;
                if std::mem::take(&mut rows_dirty) {
                    publish_rows(controls, session);
                }
                if std::mem::take(&mut targets_dirty) {
                    publish_targets(targets, session);
                }
                continue;
            }
            event = session.events.recv() => {
                match apply_event(session, subscribers, event, diagnostics).await {
                    Ok(change) => change,
                    Err(failure) => return LoopExit::Failed(failure),
                }
            }
            () = level_closed.notified() => {
                if prune_closed_levels(subscribers)
                    && let Err(failure) = update_selection(session, subscribers, diagnostics).await
                {
                    return LoopExit::Failed(failure);
                }
                PublicationChange::None
            }
            command = commands.recv() => {
                let Some(command) = command else {
                    return LoopExit::Failed(Failure::Disconnected);
                };
                match apply_command(
                    session,
                    subscribers,
                    next_subscriber,
                    level_closed,
                    command,
                    link,
                    diagnostics,
                ).await {
                    CommandResult::Continue { changed } => PublicationChange::rows(changed),
                    CommandResult::Stop(reply) => return LoopExit::Stop(reply),
                    CommandResult::Failed(failure) => return LoopExit::Failed(failure),
                }
            }
        };
        match change {
            PublicationChange::None => continue,
            PublicationChange::MixerMetadata => {}
            PublicationChange::Rows => rows_dirty = true,
            PublicationChange::Targets => targets_dirty = true,
        }
        if !publish_pending {
            publish_pending = true;
            publish
                .as_mut()
                .reset(tokio::time::Instant::now() + PUBLISH_DELAY);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PublicationChange {
    None,
    /// A mixer edit still opens the shared publication window.
    MixerMetadata,
    Rows,
    Targets,
}

impl PublicationChange {
    fn rows(changed: bool) -> Self {
        if changed { Self::Rows } else { Self::None }
    }
}

async fn apply_event(
    session: &mut Session,
    subscribers: &mut BTreeMap<u64, Subscriber>,
    event: Option<Event<AudioNotification>>,
    diagnostics: &Diagnostics,
) -> Result<PublicationChange, Failure> {
    match event {
        Some(Event::Notification { item, .. }) => {
            diagnostics
                .notifications_applied
                .fetch_add(1, Ordering::Relaxed);
            match item {
                AudioNotification::ControlChanged(result) => Ok(PublicationChange::rows(upsert(
                    session,
                    result.revision,
                    result.control,
                ))),
                AudioNotification::ControlRemoved(result) => {
                    let current = session
                        .rows
                        .get(&result.target)
                        .map(|applied| applied.revision);
                    if result.revision > session.list_revision
                        && current.is_none_or(|revision| result.revision >= revision)
                    {
                        Ok(PublicationChange::rows(
                            session.rows.remove(&result.target).is_some(),
                        ))
                    } else {
                        Ok(PublicationChange::None)
                    }
                }
                AudioNotification::ControlInvalidated(_) => {
                    replace_rows(session).await?;
                    Ok(PublicationChange::Rows)
                }
                AudioNotification::MixerInvalidated(_) => {
                    replace_mixer(session).await?;
                    Ok(PublicationChange::Targets)
                }
                AudioNotification::ChannelChanged(result) => {
                    Ok(update_channel(session, result.channel))
                }
                AudioNotification::ChannelRemoved(result) => {
                    if !session.channels.contains_key(&result.id) {
                        return Ok(PublicationChange::None);
                    }
                    let previous = active_target_appearances(session);
                    session.channels.remove(&result.id);
                    reconcile_retained_targets(session, previous);
                    Ok(PublicationChange::Targets)
                }
                AudioNotification::MixChanged(result) => Ok(update_mix(session, result.mix)),
                AudioNotification::MixRemoved(result) => {
                    if !session.mixes.contains_key(&result.id) {
                        return Ok(PublicationChange::None);
                    }
                    let previous = active_target_appearances(session);
                    session.mixes.remove(&result.id);
                    reconcile_retained_targets(session, previous);
                    Ok(PublicationChange::Targets)
                }
                AudioNotification::MeterSelected(frame) => {
                    if deliver_levels(subscribers, &frame) {
                        update_selection(session, subscribers, diagnostics).await?;
                    }
                    Ok(PublicationChange::None)
                }
                _ => Ok(PublicationChange::None),
            }
        }
        Some(Event::RealtimeDropped(Topic::SelectedLevels)) => {
            update_selection(session, subscribers, diagnostics).await?;
            Ok(PublicationChange::None)
        }
        Some(Event::ResyncRequired(Topic::Mixer)) => {
            replace_mixer(session).await?;
            Ok(PublicationChange::Targets)
        }
        Some(Event::ResyncRequired(Topic::Controls)) => Err(Failure::Unavailable),
        Some(Event::Closed(_)) | None => Err(Failure::Disconnected),
        Some(Event::ResyncRequired(_) | Event::RealtimeDropped(_) | Event::OwnedSessionLost) => {
            Ok(PublicationChange::None)
        }
    }
}

fn update_channel(session: &mut Session, channel: Channel) -> PublicationChange {
    let change = match session.channels.get(&channel.id) {
        Some(previous)
            if previous.name == channel.name
                && previous.icon == channel.icon
                && previous.colour == channel.colour =>
        {
            if previous == &channel {
                PublicationChange::None
            } else {
                PublicationChange::MixerMetadata
            }
        }
        _ => PublicationChange::Targets,
    };
    let inserted = session
        .channels
        // clone: the index and its stored channel each own the notification id.
        .insert(channel.id.clone(), channel)
        .is_none();
    if inserted {
        forget_listed_targets(session);
    }
    change
}

fn update_mix(session: &mut Session, mix: Mix) -> PublicationChange {
    let change = match session.mixes.get(&mix.id) {
        Some(previous)
            if previous.name == mix.name
                && previous.icon == mix.icon
                && previous.colour == mix.colour =>
        {
            if previous == &mix {
                PublicationChange::None
            } else {
                PublicationChange::MixerMetadata
            }
        }
        _ => PublicationChange::Targets,
    };
    // clone: the index and its stored mix each own the notification id.
    let inserted = session.mixes.insert(mix.id.clone(), mix).is_none();
    if inserted {
        forget_listed_targets(session);
    }
    change
}

async fn replace_rows(session: &mut Session) -> Result<(), Failure> {
    let listed = session
        .connection
        .call::<control::List>(&NoParams {})
        .await
        .map_err(resync_failure)?;
    session.list_revision = listed.revision;
    session.rows = listed_rows(listed);
    Ok(())
}

async fn replace_mixer(session: &mut Session) -> Result<(), Failure> {
    let previous = active_target_appearances(session);
    let channels = session
        .connection
        .call::<channel::List>(&NoParams {})
        .await
        .map_err(resync_failure)?;
    let mixes = session
        .connection
        .call::<mix::List>(&NoParams {})
        .await
        .map_err(resync_failure)?;
    session.channels = channels
        .channels
        .into_vec()
        .into_iter()
        // clone: the index key and stored channel each own the same stable id.
        .map(|channel| (channel.id.clone(), channel))
        .collect();
    session.mixes = mixes
        .mixes
        .into_vec()
        .into_iter()
        // clone: the index key and stored mix each own the same stable id.
        .map(|mix| (mix.id.clone(), mix))
        .collect();
    reconcile_retained_targets(session, previous);
    Ok(())
}

/// Applies `row` at `revision` unless the list or the row's own last
/// revision is newer. Returns whether the row's content
/// changed. An equal row still replaces the stored one at the newer
/// revision: `Float` equality treats 0.0 and -0.0 as equal, and the newer
/// row is the one kept.
fn upsert(session: &mut Session, revision: Revision, row: ControlRow) -> bool {
    if revision <= session.list_revision {
        return false;
    }
    match session.rows.get_mut(row.target()) {
        Some(applied) if revision < applied.revision => false,
        Some(applied) if applied.row == row => {
            *applied = AppliedRow::new(revision, row);
            false
        }
        Some(applied) => {
            *applied = AppliedRow::new(revision, row);
            true
        }
        None => {
            // clone: the ordered index owns its typed key independently of the row.
            let target = row.target().clone();
            session.rows.insert(target, AppliedRow::new(revision, row));
            true
        }
    }
}

fn publish_connected(
    controls: &watch::Sender<Arc<ControlRows>>,
    link: &watch::Sender<LinkStatus>,
    session: &Session,
) {
    link.send_if_modified(|status| {
        let next = LinkStatus {
            link: AudioLinkState::Connected,
            generation: session.generation,
            reason: String::new(),
        };
        if *status == next {
            false
        } else {
            *status = next;
            true
        }
    });
    publish_rows(controls, session);
}

fn publish_failure(
    controls: &watch::Sender<Arc<ControlRows>>,
    link: &watch::Sender<LinkStatus>,
    generation: u64,
    failure: Failure,
) {
    publish_link(link, generation, failure);
    // Rows carry live values only, so a disconnect clears them; the names
    // that survive it are the retained target appearances.
    let next = ControlRows {
        connected: false,
        error: String::from(failure.text()),
        rows: Vec::new(),
    };
    controls.send_if_modified(|current| {
        if current.as_ref() == &next {
            false
        } else {
            *current = Arc::new(next);
            true
        }
    });
}

fn publish_link(link: &watch::Sender<LinkStatus>, generation: u64, failure: Failure) {
    let next = LinkStatus {
        link: failure.state(),
        generation,
        reason: String::from(failure.text()),
    };
    link.send_if_modified(|status| {
        if *status == next {
            false
        } else {
            *status = next;
            true
        }
    });
}

fn capability(message: &str) -> ActionError {
    ActionError::Capability {
        capability: "audio",
        message: message.to_owned(),
    }
}

/// Criterion-only fixtures for coalesced peer rows and request dispatch.
#[cfg(feature = "bench")]
pub mod bench;

#[cfg(test)]
pub(crate) mod tests;
