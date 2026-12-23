//! Connection-scoped meter selections and phase-locked realtime publication.
//!
//! - `clocks` owns the publication grids, ready stamps and graph retries.
//! - `reconcile` matches demand to taps and maintains the live watch set.
//! - `publishing` builds and sends frame, levels and scope rows.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use myxstream_ipc::codec::MethodName;
use myxstream_ipc::dto::audio::Topic;
use myxstream_ipc::dto::audio::meter::{SelectParams, SelectResult, SelectedLevel};
use myxstream_ipc::dto::audio::notifications::MeterSelectedParams;
use myxstream_ipc::dto::audio::target::{LevelSource, SelectableSourceInput};
use myxstream_ipc::dto::audio::values::{MeterValue, SelectedValue};
use myxstream_ipc::server::{ConnectionHandle, ConnectionId, Hub};
use myxstream_ipc::types::{BoundedVec, Count};
use myxstream_mixer::model::{LevelTarget, MixerModel};
use myxstream_pw::{
    MeterPlane, Quantised as PwQuantised, SelectedLevels, TapKey, TapReadings, current_level,
    frame_level, key_for,
};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::controllers::LoudnessSample;
use crate::engine::Handle as EngineHandle;

mod clocks;
mod publishing;
mod reconcile;

use clocks::{Clocks, GRAPH_RETRY_INTERVAL, GraphRetry, ReadyStamp, arm_failed_recovery};
use publishing::{
    DisplayTapKeys, MeterMethods, ScopeCursors, publish_frame, publish_levels, publish_scope,
    target_source,
};
use reconcile::{EffectLayouts, committed, reconcile_pass, recover_graph};

#[cfg(feature = "bench")]
pub(crate) use publishing::{benchmark_frame, benchmark_levels};

pub(crate) const COMMAND_CAPACITY: usize = 64;
const LIFECYCLE_WAIT: Duration = Duration::from_secs(4);

/// The meter task's diagnostics gauges:
/// `meterWatches`, `deviceMonitorResolutionFailures` and `scopeTaps`.
#[derive(Debug, Default)]
struct Gauges {
    watches: AtomicUsize,
    monitor_failures: AtomicUsize,
    scope_taps: AtomicUsize,
}

impl Gauges {
    /// No plane: nothing is watched or decimating (the failure count is
    /// cumulative and stays).
    fn clear(&self) {
        self.watches.store(0, Ordering::Relaxed);
        self.scope_taps.store(0, Ordering::Relaxed);
    }
}

struct Task {
    hub: Hub<Topic>,
    engine: EngineHandle,
    state: watch::Receiver<Arc<crate::engine::Snapshot>>,
    reader: Arc<dyn myxstream_mixer::backend::AudioReader>,
    gauges: Arc<Gauges>,
    commands: mpsc::Receiver<Command>,
    selections: mpsc::UnboundedReceiver<(ConnectionId, oneshot::Sender<()>)>,
    reconcile: Arc<Notify>,
    ready: Arc<ReadyStamp>,
}

#[derive(Debug, Default)]
struct SelectionState {
    levels: SelectedLevels<SelectedSource>,
    subscribed: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct SelectedSource {
    target: LevelTarget,
    key: Option<TapKey>,
}

impl From<LevelTarget> for SelectedSource {
    fn from(target: LevelTarget) -> Self {
        let key = key_for(&target).ok();
        Self { target, key }
    }
}

#[derive(Debug, Default)]
/// The hub connection-slot API is touched synchronously by both RPC handlers
/// and the meter task. The critical section only copies bounded selection
/// state and never crosses an await.
pub(crate) struct SelectionSlot(Mutex<SelectionState>);

fn lock_selection(slot: &SelectionSlot) -> MutexGuard<'_, SelectionState> {
    slot.0.lock().unwrap_or_else(|poisoned| {
        tracing::error!("meter selection lock poisoned; recovering current state");
        slot.0.clear_poison();
        poisoned.into_inner()
    })
}

enum Command {
    Install(Box<dyn MeterPlane>, oneshot::Sender<()>),
    ResetLoudness(String),
    Stop(oneshot::Sender<()>),
}

impl std::fmt::Debug for Command {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Install(_, _) => formatter.write_str("Install"),
            Self::ResetLoudness(mix_id) => formatter
                .debug_tuple("ResetLoudness")
                .field(mix_id)
                .finish(),
            Self::Stop(_) => formatter.write_str("Stop"),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct MeterSurface {
    hub: Hub<Topic>,
    commands: mpsc::Sender<Command>,
    selections: mpsc::UnboundedSender<(ConnectionId, oneshot::Sender<()>)>,
    reconcile: Arc<Notify>,
    ready: Arc<ReadyStamp>,
    gauges: Arc<Gauges>,
    // Exactly one owner takes this handle and joins it during audiod
    // shutdown. The mutex protects only `Option::take` and is never held
    // across an await.
    task: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl MeterSurface {
    pub(crate) fn new(hub: Hub<Topic>, engine: &EngineHandle) -> Self {
        let (commands, receiver) = mpsc::channel(COMMAND_CAPACITY);
        // Unbounded by type only: each entry is sent by a `meter.select`
        // handler that then awaits its acknowledgement, so at most one entry
        // per in-flight handler is queued.
        let (selections, selection_rx) = mpsc::unbounded_channel();
        let reconcile = Arc::new(Notify::new());
        let ready = Arc::new(ReadyStamp::new());
        let gauges = Arc::new(Gauges::default());
        let task = tokio::spawn(run(Task {
            hub: hub.clone(),       // clone: publisher task and RPC surface share the hub.
            engine: engine.clone(), // clone: the meter task feeds controller latest-value cells.
            state: engine.state_receiver(),
            reader: engine.reader(),
            gauges: Arc::clone(&gauges), // clone: diagnostics observe the publisher's gauges.
            commands: receiver,
            selections: selection_rx,
            reconcile: Arc::clone(&reconcile), // clone: coalesced reconcile wakeups do not occupy the command queue.
            ready: Arc::clone(&ready), // clone: every sender stamps when its event became ready.
        }));
        Self {
            hub,
            commands,
            selections,
            reconcile,
            ready,
            gauges,
            task: Arc::new(Mutex::new(Some(task))),
        }
    }

    /// Lifecycle installs the already-started product plane after both
    /// `PipeWire` contexts have connected. Tests install a fake plane.
    pub(crate) async fn install(&self, plane: Box<dyn MeterPlane>) -> bool {
        let deadline = tokio::time::Instant::now() + LIFECYCLE_WAIT;
        let (reply, done) = oneshot::channel();
        // Stamped once the queue has room, when the command becomes ready.
        let Ok(Ok(permit)) = tokio::time::timeout_at(deadline, self.commands.reserve()).await
        else {
            tracing::warn!("meter-plane install request timed out");
            return false;
        };
        self.ready.mark();
        permit.send(Command::Install(plane, reply));
        if tokio::time::timeout_at(deadline, done).await.is_err() {
            tracing::warn!("meter-plane install acknowledgement timed out");
            return false;
        }
        true
    }

    /// Hands a loudness restart to the meter task without waiting. The
    /// lifecycle loop applies it inline, so a full queue (a meter task that
    /// has stopped draining) drops the restart instead of holding that loop.
    pub(crate) fn reset_loudness(&self, mix_id: String) {
        self.ready.mark();
        let target_id = mix_id.clone(); // clone: queue-failure logging retains only the command's target id.
        match self.commands.try_send(Command::ResetLoudness(mix_id)) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!(
                    command = "ResetLoudness",
                    target_id,
                    reason = "full",
                    "meter command was dropped because the queue is unavailable"
                );
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                tracing::warn!(
                    command = "ResetLoudness",
                    target_id,
                    reason = "closed",
                    "meter command was dropped because the queue is unavailable"
                );
            }
        }
    }

    pub(crate) fn subscriptions_changed(&self, connection: ConnectionId, selected: bool) {
        if let Some(handle) = self.hub.connection(connection)
            && let Some(slot) = handle.slot::<SelectionSlot>()
        {
            let mut state = lock_selection(&slot);
            if selected && !state.subscribed {
                state.levels.subscribed();
            }
            state.subscribed = selected;
        }
        self.ready.mark();
        self.reconcile.notify_one();
    }

    pub(crate) fn connection_closed(&self) {
        self.ready.mark();
        self.reconcile.notify_one();
    }

    pub(crate) fn reconcile(&self) {
        self.ready.mark();
        self.reconcile.notify_one();
    }

    pub(crate) fn watch_count(&self) -> usize {
        self.gauges.watches.load(Ordering::Relaxed)
    }

    pub(crate) fn monitor_failures(&self) -> usize {
        self.gauges.monitor_failures.load(Ordering::Relaxed)
    }

    /// The scope decimators running (`scopeTaps`).
    pub(crate) fn scope_taps(&self) -> usize {
        self.gauges.scope_taps.load(Ordering::Relaxed)
    }

    pub(crate) async fn select(
        &self,
        connection: &ConnectionHandle<Topic>,
        params: SelectParams,
    ) -> Result<SelectResult, &'static str> {
        let Some(slot) = connection.slot::<SelectionSlot>() else {
            return Err("connection closed during meter.select");
        };
        let selected = params
            .sources
            .into_vec()
            .into_iter()
            .map(SelectableSourceInput::into_inner)
            .map(|source| source_target(source).map(SelectedSource::from))
            .collect::<Result<Vec<_>, _>>()?;
        {
            let mut state = lock_selection(&slot);
            state
                .levels
                .select(selected)
                .map_err(|_| "invalid meter selection")?;
        }
        let sources = {
            let state = lock_selection(&slot);
            state
                .levels
                .selection()
                .iter()
                .map(|source| target_source(&source.target))
                .collect::<Result<Vec<_>, _>>()?
        };
        let (done, observed) = oneshot::channel();
        self.ready.mark();
        self.selections
            .send((connection.id(), done))
            .map_err(|_| "meter task stopped")?;
        observed.await.map_err(|_| "meter task stopped")?;
        Ok(SelectResult {
            sources: BoundedVec::new(sources).map_err(|_| "invalid meter selection")?,
        })
    }

    /// Stops the meter plane and joins the meter task, within
    /// `LIFECYCLE_WAIT`; on that timeout it aborts the task. The shutdown
    /// bounds this step more tightly, so a caller may drop the stop
    /// first: the task is then aborted too, never left running detached.
    pub(crate) async fn stop(&self) {
        let task = lock_task(&self.task).take();
        let Some(mut task) = task else { return };
        let _abort = AbortOnDrop(task.abort_handle());
        let deadline = tokio::time::Instant::now() + LIFECYCLE_WAIT;
        let (done, stopped) = oneshot::channel();
        // Stamped once the queue has room, when the command becomes ready.
        let sent = match tokio::time::timeout_at(deadline, self.commands.reserve()).await {
            Ok(Ok(permit)) => {
                self.ready.mark();
                permit.send(Command::Stop(done));
                true
            }
            Ok(Err(_)) | Err(_) => false,
        };
        if sent && tokio::time::timeout_at(deadline, stopped).await.is_err() {
            tracing::warn!("meter-plane stop acknowledgement timed out");
        }
        if tokio::time::timeout_at(deadline, &mut task).await.is_err() {
            tracing::warn!("meter task stop timed out");
            task.abort();
            let _aborted = task.await;
        }
    }
}

/// Aborts a task when dropped. Aborting a task that has already ended does
/// nothing.
#[derive(Debug)]
struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn lock_task(task: &Mutex<Option<JoinHandle<()>>>) -> MutexGuard<'_, Option<JoinHandle<()>>> {
    task.lock().unwrap_or_else(|poisoned| {
        tracing::error!("meter task-owner lock poisoned; recovering current state");
        task.clear_poison();
        poisoned.into_inner()
    })
}

fn source_target(source: LevelSource) -> Result<LevelTarget, &'static str> {
    match source {
        LevelSource::Input { channel_id } => Ok(LevelTarget::Input {
            channel_id: channel_id.as_str().to_owned(),
        }),
        LevelSource::Output { mix_id } => Ok(LevelTarget::Output {
            mix_id: mix_id.as_str().to_owned(),
        }),
        LevelSource::Mix { channel_id, mix_id } => Ok(LevelTarget::Send {
            channel_id: channel_id.as_str().to_owned(),
            mix_id: mix_id.as_str().to_owned(),
        }),
        _ => Err("invalid selectable meter source"),
    }
}

fn seq(value: u64) -> Count {
    Count::new(value).unwrap_or(Count::MAX)
}

fn reading(plane: Option<&dyn MeterPlane>, key: &TapKey) -> Option<TapReadings> {
    plane.and_then(|plane| plane.readings(key))
}

fn feed_controllers(
    model: &MixerModel,
    plane: Option<&dyn MeterPlane>,
    engine: &EngineHandle,
    now: Instant,
) {
    for channel in &model.channels {
        let Ok(key) = TapKey::input(&channel.id) else {
            continue;
        };
        let Some(readings) = reading(plane, &key) else {
            continue;
        };
        let level = current_level(&readings.levels.borrow(), now);
        engine.ingest_ducking_level(
            channel.id.clone(), // clone: the latest-value image owns its channel key.
            level.rms_dbfs,
            channel.muted,
            now,
        );
    }
    for mix in model.mixes.iter().filter(|mix| mix.loudness.is_some()) {
        let Ok(key) = TapKey::output(&mix.id) else {
            continue;
        };
        let Some(readings) = reading(plane, &key) else {
            continue;
        };
        let latest = readings.loudness.as_ref().and_then(|receiver| {
            receiver.borrow().clone() // clone: controller input outlives the watch borrow.
        });
        let Some(latest) = latest else { continue };
        engine.ingest_loudness(
            mix.id.clone(), // clone: the latest-value image owns its mix key.
            LoudnessSample {
                momentary_lufs: latest.value.momentary_lufs,
                short_term_lufs: latest.value.short_term_lufs,
            },
            latest.at,
        );
    }
}

fn wire_level(
    readings: &TapReadings,
    now: Instant,
) -> Option<(MeterValue, MeterValue, MeterValue)> {
    let level = frame_level(&readings.levels.borrow(), now);
    Some((
        MeterValue::new(level.peak)?,
        MeterValue::new(level.rms)?,
        MeterValue::new(level.held_peak)?,
    ))
}

/// One `meter.selected` frame for `connection`, on a tick or at once after
/// `meter.select`. Either way it is a production for the
/// connection, so it first test-and-clears the connection's drop flag: the full frame `meter.select` sends also answers a
/// subscription made before it, and the next tick owes none.
fn publish_selected(
    connection: &ConnectionHandle<Topic>,
    plane: Option<&dyn MeterPlane>,
    method: Option<&MethodName>,
    sequence: u64,
) {
    let dropped = connection.take_dropped(Topic::SelectedLevels);
    let Some(slot) = connection.slot::<SelectionSlot>() else {
        return;
    };
    if dropped {
        lock_selection(&slot).levels.dropped();
    }
    let now = Instant::now();
    let frame = lock_selection(&slot).levels.tick(|source| {
        let readings = reading(plane, source.key.as_ref()?)?;
        Some(PwQuantised::of(&readings.levels.borrow(), now))
    });
    let Some(frame) = frame else { return };
    let rows = frame
        .readings
        .into_iter()
        .filter_map(|(source, reading)| {
            Some(SelectedLevel {
                source: target_source(&source.target).ok()?,
                peak: SelectedValue::new(reading.peak())?,
                rms: SelectedValue::new(reading.rms())?,
            })
        })
        .collect();
    if let Ok(readings) = BoundedVec::new(rows)
        && let Some(method) = method
    {
        let _delivery = connection.push_realtime(
            Topic::SelectedLevels,
            "selection",
            method,
            &MeterSelectedParams {
                seq: seq(sequence),
                full: frame.full,
                readings,
            },
        );
    }
}

/// The branch of the meter task's `select!` that completed, with its
/// output. The branch bodies run after the select, so the task can note
/// first whether the select waited.
enum Event {
    Command(Option<Command>),
    Selected(Option<(ConnectionId, oneshot::Sender<()>)>),
    Reconcile,
    GraphRetry(tokio::time::Instant),
    GraphRecovery(tokio::time::Instant),
    Levels(tokio::time::Instant),
    Frame(tokio::time::Instant),
    /// A tick of the selected-levels clock.
    SelectedTick(tokio::time::Instant),
}

impl Event {
    /// The scheduled deadline of a tick event.
    fn due(&self) -> Option<tokio::time::Instant> {
        match self {
            Self::GraphRetry(due)
            | Self::GraphRecovery(due)
            | Self::Levels(due)
            | Self::Frame(due)
            | Self::SelectedTick(due) => Some(*due),
            Self::Command(_) | Self::Selected(_) | Self::Reconcile => None,
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one select loop owns meter task state and preserves branch ordering"
)]
async fn run(task: Task) {
    let Task {
        hub,
        engine,
        state,
        reader,
        gauges,
        mut commands,
        mut selections,
        reconcile,
        ready,
    } = task;
    let methods = MeterMethods::new();
    let mut plane: Option<Box<dyn MeterPlane>> = None;
    let mut effect_layouts = EffectLayouts::new();
    let mut clocks = Clocks::start();
    let mut graph_tick = tokio::time::interval(GRAPH_RETRY_INTERVAL);
    graph_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut graph_retry = GraphRetry::default();
    let mut levels_seq = 0_u64;
    let mut scope_cursors = ScopeCursors::new();
    let mut display_keys = DisplayTapKeys::default();
    loop {
        let mut waited = false;
        let event = {
            let recovery_due = graph_retry
                .recovery_due()
                .unwrap_or_else(tokio::time::Instant::now);
            let next = async {
                tokio::select! {
                    biased;
                    command = commands.recv() => Event::Command(command),
                    selected = selections.recv() => Event::Selected(selected),
                    () = reconcile.notified() => Event::Reconcile,
                    due = graph_tick.tick(), if graph_retry.fast() => Event::GraphRetry(due),
                    () = tokio::time::sleep_until(recovery_due), if graph_retry.slow() => Event::GraphRecovery(recovery_due),
                    due = clocks.levels.tick.tick(), if clocks.levels.on => Event::Levels(due),
                    due = clocks.meters.clock.tick.tick(), if clocks.meters.clock.on => Event::Frame(due),
                    due = clocks.selected.clock.tick.tick(), if clocks.selected.clock.on => Event::SelectedTick(due),
                }
            };
            let mut next = std::pin::pin!(next);
            std::future::poll_fn(|cx| {
                let poll = next.as_mut().poll(cx);
                // A pending poll with budget left waited for a branch; one
                // the cooperative budget forced is a yield, and the task
                // stays busy.
                if poll.is_pending() && tokio::task::coop::has_budget_remaining() {
                    waited = true;
                }
                poll
            })
            .await
        };
        let became_ready = [ready.take(), event.due()].into_iter().flatten().min();
        clocks.polled(&event, waited, became_ready, tokio::time::Instant::now());
        match event {
            Event::Command(command) => match command {
                Some(Command::Install(value, done)) => {
                    plane = Some(value);
                    let pass = reconcile_pass(
                        &hub,
                        &state,
                        &reader,
                        &gauges,
                        &mut plane,
                        &mut effect_layouts,
                        &mut scope_cursors,
                        &BTreeSet::new(),
                    )
                    .await;
                    graph_retry.observed(&pass);
                    clocks.reconciled(
                        &pass,
                        !scope_cursors.is_empty(),
                        tokio::time::Instant::now(),
                    );
                    let _observed = done.send(());
                }
                Some(Command::ResetLoudness(mix_id)) => {
                    if let (Some(plane), Ok(key)) = (plane.as_mut(), TapKey::output(&mix_id)) {
                        let _reset = plane.reset_loudness(&key);
                    }
                }
                Some(Command::Stop(done)) => {
                    if let Some(mut plane) = plane.take() {
                        plane.stop().await;
                    }
                    gauges.clear();
                    let _sent = done.send(());
                    return;
                }
                None => break,
            },
            Event::Selected(selected) => match selected {
                Some((connection, done)) => {
                    if let Some(connection) = hub.connection(connection) {
                        publish_selected(
                            &connection,
                            plane.as_deref(),
                            methods.selected.as_ref(),
                            clocks.selected.seq_now(),
                        );
                    }
                    let _sent = done.send(());
                    let pass = reconcile_pass(
                        &hub,
                        &state,
                        &reader,
                        &gauges,
                        &mut plane,
                        &mut effect_layouts,
                        &mut scope_cursors,
                        &BTreeSet::new(),
                    )
                    .await;
                    graph_retry.observed(&pass);
                    clocks.reconciled(
                        &pass,
                        !scope_cursors.is_empty(),
                        tokio::time::Instant::now(),
                    );
                }
                None => break,
            },
            Event::Reconcile => {
                let pass = reconcile_pass(
                    &hub,
                    &state,
                    &reader,
                    &gauges,
                    &mut plane,
                    &mut effect_layouts,
                    &mut scope_cursors,
                    &BTreeSet::new(),
                )
                .await;
                graph_retry.observed(&pass);
                clocks.reconciled(
                    &pass,
                    !scope_cursors.is_empty(),
                    tokio::time::Instant::now(),
                );
            }
            Event::GraphRetry(_) => {
                graph_retry.take_fast();
                let pass = reconcile_pass(
                    &hub,
                    &state,
                    &reader,
                    &gauges,
                    &mut plane,
                    &mut effect_layouts,
                    &mut scope_cursors,
                    &BTreeSet::new(),
                )
                .await;
                graph_retry.observed_fast(&pass);
                clocks.reconciled(
                    &pass,
                    !scope_cursors.is_empty(),
                    tokio::time::Instant::now(),
                );
            }
            Event::GraphRecovery(_) => {
                let pass = recover_graph(
                    &mut graph_retry,
                    &hub,
                    &state,
                    &reader,
                    &gauges,
                    &mut plane,
                    &mut effect_layouts,
                    &mut scope_cursors,
                )
                .await;
                clocks.reconciled(
                    &pass,
                    !scope_cursors.is_empty(),
                    tokio::time::Instant::now(),
                );
            }
            Event::Levels(_) => {
                if hub.has_subscribers(Topic::Levels) {
                    levels_seq = levels_seq.saturating_add(1);
                    let snapshot = committed(&state);
                    publish_levels(
                        &hub,
                        &snapshot.model,
                        &mut display_keys,
                        plane.as_deref(),
                        methods.levels.as_ref(),
                        levels_seq,
                    );
                }
            }
            Event::Frame(_) => {
                graph_retry.observe_replacements(plane.as_deref());
                arm_failed_recovery(&mut graph_retry, plane.as_deref());
                let frame_seq = clocks.meters.tick(tokio::time::Instant::now());
                let snapshot = committed(&state);
                feed_controllers(&snapshot.model, plane.as_deref(), &engine, Instant::now());
                if hub.has_subscribers(Topic::Meters) {
                    publish_frame(
                        &hub,
                        &snapshot.model,
                        &mut display_keys,
                        plane.as_deref(),
                        &effect_layouts,
                        &engine,
                        methods.frame.as_ref(),
                        frame_seq,
                    );
                }
                publish_scope(
                    &hub,
                    plane.as_deref(),
                    methods.scope.as_ref(),
                    &mut scope_cursors,
                    frame_seq,
                );
                clocks.meters.after_tick(!scope_cursors.is_empty());
            }
            Event::SelectedTick(_) => {
                let seq = clocks.selected.tick(tokio::time::Instant::now());
                for connection in hub.subscribers(Topic::SelectedLevels) {
                    publish_selected(
                        &connection,
                        plane.as_deref(),
                        methods.selected.as_ref(),
                        seq,
                    );
                }
                clocks.selected.after_tick(false);
            }
        }
        if !clocks.levels.on && !clocks.meters.clock.on {
            display_keys = DisplayTapKeys::default();
        }
    }
    if let Some(mut plane) = plane {
        plane.stop().await;
    }
    gauges.clear();
}

#[cfg(test)]
mod clock_tests;

#[cfg(test)]
mod reconcile_tests;

#[cfg(test)]
mod stop_tests;

#[cfg(test)]
mod tests;
