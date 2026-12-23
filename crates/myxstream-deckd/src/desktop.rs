//! Desktop event and action seams.
//!
//! The coordinator knows only seam-neutral observations. The one product
//! adapter lives in its platform module. Tests inject fake adapters.
//!
//! `child_output` covers bounded collection of subprocess pipes and exit status.
//! `tests` covers the module's test fixtures.

mod child_output;

pub(crate) use child_output::{ChildOutputError, wait_child_with_bounded_output};

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use myxstream_actions::Error as ActionError;
use myxstream_actions::capabilities::{CapabilityRequest, DesktopCapability, HostCapability};
use myxstream_actions_builtin::host::DesktopSnapshot;
use myxstream_deck_model::context::DesktopContext;
use myxstream_ipc::dto::deck::general::{DesktopApplication, DesktopId};
use myxstream_ipc::dto::deck::status::{LockReason, SessionLock};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::engine::Handle;
use crate::error::DeckError;
use myxstream_actions_builtin::host::MediaSnapshot;

/// Desktop-session XDG home overrides for child processes.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct DesktopHomes(pub(crate) Vec<(&'static str, OsString)>);

impl DesktopHomes {
    pub(crate) fn from_lookup(mut lookup: impl FnMut(&str) -> Option<OsString>) -> Self {
        let values = [
            ("MYXSTREAM_DESKTOP_CONFIG_HOME", "XDG_CONFIG_HOME"),
            ("MYXSTREAM_DESKTOP_DATA_HOME", "XDG_DATA_HOME"),
            ("MYXSTREAM_DESKTOP_STATE_HOME", "XDG_STATE_HOME"),
            ("MYXSTREAM_DESKTOP_CACHE_HOME", "XDG_CACHE_HOME"),
        ]
        .into_iter()
        .filter_map(|(source, target)| {
            lookup(source)
                .filter(|value| !value.is_empty() && Path::new(value).is_absolute())
                .map(|value| (target, value))
        })
        .collect();
        Self(values)
    }

    pub(crate) fn apply(&self, command: &mut Command) {
        command.envs(
            self.0
                .iter()
                .map(|(name, value)| (OsStr::new(name), value.as_os_str())),
        );
    }
}

/// A source observation delivered to the desktop coordinator.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DesktopEvent {
    /// The debounced active application/workspace sample.
    Context(DesktopContext),
    /// Session-lock availability/state changed.
    SessionLock(SessionLock),
    /// A suspend interval was observed and the five-second settle ended.
    Wake,
    /// Latest tools, applications, integration state and system readings.
    Snapshot(DesktopSnapshot),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClockPair {
    pub(crate) monotonic: Duration,
    pub(crate) boottime: Duration,
}

/// Expensive integration state currently consumed by live built-in keys.
/// The runtime supplies this set from the deployed controls; keeping it on
/// the runtime join stops the passive one-second sample from spawning
/// commands (the integration toggles).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DesktopSnapshotNeeds {
    pub(crate) applications: bool,
    pub(crate) integration_operations: BTreeSet<String>,
    pub(crate) system_metrics: BTreeSet<String>,
    pub(crate) disk_mounts: BTreeSet<String>,
    pub(crate) ai_usage: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum DesktopSourceError {
    #[error("no desktop session")]
    NoDesktopSession,
    #[error("desktop IPC failed")]
    Ipc,
    #[error("desktop lock signal unsupported")]
    Unsupported,
}

/// All operating-system observations used by the five schedulers. The
/// production adapter owns IPC details; paused-time tests inject a fake.
#[async_trait]
pub trait DesktopIntegration: Send + Sync + fmt::Debug {
    async fn event_line(&self) -> Result<String, DesktopSourceError>;
    async fn context(&self) -> Result<DesktopContext, DesktopSourceError>;
    async fn lock_state(&self) -> Result<Option<bool>, DesktopSourceError>;
    async fn snapshot(
        &self,
        force_integration: bool,
        needs: &DesktopSnapshotNeeds,
    ) -> Result<DesktopSnapshot, DesktopSourceError>;
    /// One bounded snapshot used immediately before an editor Control Test.
    /// Product adapters may make a requested disk reading synchronously;
    /// the passive source keeps its non-blocking cadence.
    async fn control_test_snapshot(
        &self,
        needs: &DesktopSnapshotNeeds,
    ) -> Result<DesktopSnapshot, DesktopSourceError> {
        self.snapshot(false, needs).await
    }
    /// The application rows shared by the passive provider snapshot and the
    /// authoring picker. Product implementations cache their bounded scan.
    fn applications(&self) -> (Vec<DesktopApplication>, Vec<DesktopId>) {
        (Vec::new(), Vec::new())
    }
    /// Admitted AI agent rows requested by the authoring picker.
    fn ai_usage_agents(&self) -> Vec<myxstream_ipc::dto::deck::general::AiUsageAgentSource> {
        Vec::new()
    }
    fn clock_pair(&self) -> Result<ClockPair, DesktopSourceError>;
}

/// The runtime, status and render join that the desktop sources drive.
/// Implementations send fire-and-forget commands and never block the
/// coordinator:
/// `session_lock_changed` updates `DeckStatus.sessionLock` and emits
/// `deck.changed`; `reload_theme` reloads the palette, publishes the new
/// `themeDigest` with `deck.changed`, and requests a render; sleep, unlock
/// and wake target the connected-deck runtime actors.
///
/// Theme triggers: the skin source's change stream (`lifecycle`'s
/// `follow_theme`) calls `reload_theme(false)` for each
/// reported change; the desktop sources call only `reload_theme(true)`,
/// after a resume. The desktop sources never poll the theme
/// files.
pub(crate) trait DesktopRuntime: Send + Sync + fmt::Debug {
    fn desktop_snapshot_needs(&self) -> DesktopSnapshotNeeds {
        DesktopSnapshotNeeds::default()
    }
    fn session_lock_changed(&self, status: SessionLock);
    fn sleep_on_lock(&self);
    fn wake_on_unlock(&self);
    fn reload_theme(&self, force: bool);
    fn system_wake(&self);
    /// Replaces `HostSnapshot.desktop`, invalidates affected built-in
    /// contexts and requests their render through the device runtime.
    fn desktop_snapshot_changed(&self, snapshot: DesktopSnapshot);
}

/// Target of focus-context observations.
#[async_trait]
pub(crate) trait ContextTarget: Send + Sync + fmt::Debug {
    async fn context_changed(&self, context: DesktopContext) -> Result<(), DeckError>;
}

/// `DeckEngine` adapter for [`ContextTarget`].
#[derive(Clone, Debug)]
pub(crate) struct EngineContexts(pub(crate) Handle);

#[async_trait]
impl ContextTarget for EngineContexts {
    async fn context_changed(&self, context: DesktopContext) -> Result<(), DeckError> {
        let timestamp = now_timestamp()?;
        let devices = self
            .0
            .committed()
            .catalog
            .state()
            .collections
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        let handle = self.0.clone(); // clone: every delivered future owns the engine front door.
        fan_out_context(devices, move |device| {
            let handle = handle.clone(); // clone: one ordered engine request per device.
            let context = context.clone(); // clone: each device stores the same observation independently.
            async move {
                handle
                    .desktop_context(device, context, timestamp)
                    .await
                    .map(|_| ())
            }
        })
        .await
    }
}

async fn fan_out_context<F, Fut>(
    devices: Vec<myxstream_core::values::Id>,
    mut deliver: F,
) -> Result<(), DeckError>
where
    F: FnMut(myxstream_core::values::Id) -> Fut,
    Fut: std::future::Future<Output = Result<(), DeckError>>,
{
    let mut first_error = None;
    for device in devices {
        if let Err(error) = deliver(device).await
            && first_error.is_none()
        {
            first_error = Some(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Serial desktop-event coordinator.
#[derive(Debug)]
pub(crate) struct Coordinator {
    contexts: Arc<dyn ContextTarget>,
    runtime: Arc<dyn DesktopRuntime>,
    context: Option<DesktopContext>,
    lock: Option<SessionLock>,
    desktop_locked: Option<bool>,
    snapshot: Option<DesktopSnapshot>,
}

impl Coordinator {
    #[must_use]
    pub(crate) fn new(contexts: Arc<dyn ContextTarget>, runtime: Arc<dyn DesktopRuntime>) -> Self {
        Self {
            contexts,
            runtime,
            context: None,
            lock: None,
            desktop_locked: None,
            snapshot: None,
        }
    }

    /// Applies one already-debounced observation.
    pub(crate) async fn apply(&mut self, event: DesktopEvent) -> Result<(), DeckError> {
        match event {
            DesktopEvent::Context(context) => {
                if self.context.as_ref() == Some(&context) {
                    return Ok(());
                }
                self.contexts
                    .context_changed(context.clone()) // clone: cache the observation only after successful dispatch.
                    .await?;
                self.context = Some(context); // retained only after the target accepted the observation.
                Ok(())
            }
            DesktopEvent::SessionLock(status) => {
                if self.lock == Some(status) {
                    return Ok(());
                }
                self.lock = Some(status);
                self.runtime.session_lock_changed(status);
                // Unavailable observations update the DTO only and
                // never overwrite the last actionable edge.
                if status.available && status.locked != self.desktop_locked {
                    self.desktop_locked = status.locked;
                    if status.locked == Some(true) {
                        self.runtime.sleep_on_lock();
                    } else if status.locked == Some(false) {
                        self.runtime.wake_on_unlock();
                    }
                }
                Ok(())
            }
            DesktopEvent::Wake => {
                self.runtime.system_wake();
                self.runtime.reload_theme(true);
                Ok(())
            }
            DesktopEvent::Snapshot(snapshot) => {
                if self.snapshot.as_ref() != Some(&snapshot) {
                    self.runtime.desktop_snapshot_changed(snapshot.clone()); // clone: runtime publication and dedupe cache own the same value.
                    self.snapshot = Some(snapshot);
                }
                Ok(())
            }
        }
    }
}

const SOURCE_QUEUE: usize = 32;
const FOCUS_DEBOUNCE: Duration = Duration::from_millis(150);
const FOCUS_RECONNECT_MIN: Duration = Duration::from_millis(250);
const FOCUS_RECONNECT_MAX: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_secs(1);
pub(crate) const AI_USAGE_INTERVAL: Duration = Duration::from_secs(15);
const LOCK_BACKOFF_MAX: Duration = Duration::from_secs(5);
const WAKE_SETTLE: Duration = Duration::from_secs(5);
const SOURCE_STOP: Duration = Duration::from_secs(5);

/// Owner of the coordinator and the four desktop source actors (focus,
/// lock, snapshot, wake). `lifecycle` builds it with
/// [`Self::spawn_joined`] at serve time and stops it at shutdown.
pub(crate) struct DesktopSources {
    stop: watch::Sender<bool>,
    lock: watch::Receiver<SessionLock>,
    /// Held, never read: the snapshot source stops once every refresh
    /// sender is gone, so the sources keep one for their whole lifetime.
    _refresh: DesktopSnapshotRefresh,
    tasks: Vec<JoinHandle<()>>,
}

/// Immediate refresh edge used after a product-integration toggle press.
#[derive(Clone, Debug)]
pub(crate) struct DesktopSnapshotRefresh(mpsc::Sender<()>);

impl DesktopSnapshotRefresh {
    pub(crate) fn channel() -> (Self, mpsc::Receiver<()>) {
        let (sender, receiver) = mpsc::channel(1);
        (Self(sender), receiver)
    }

    fn request(&self) {
        let _queued_or_already_pending = self.0.try_send(());
    }
}

impl fmt::Debug for DesktopSources {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DesktopSources")
            .finish_non_exhaustive()
    }
}

impl DesktopSources {
    /// Starts the desktop actors with the pre-created refresh edge used by
    /// the built-in desktop capability. The composition root needs that edge
    /// before the provider is started; ownership of the receiver still moves
    /// here exactly once.
    #[must_use]
    pub(crate) fn spawn_joined(
        integration: Arc<dyn DesktopIntegration>,
        contexts: Arc<dyn ContextTarget>,
        runtime: Arc<dyn DesktopRuntime>,
        refresh: DesktopSnapshotRefresh,
        refresh_rx: mpsc::Receiver<()>,
    ) -> Self {
        let (events, mut event_rx) = mpsc::channel(SOURCE_QUEUE);
        let (stop, stop_rx) = watch::channel(false);
        let (lock_tx, lock) = watch::channel(unconfigured_lock());
        let snapshot_runtime = Arc::clone(&runtime); // clone: source reads live-control needs while coordinator publishes changes.
        let coordinator = tokio::spawn(async move {
            let mut coordinator = Coordinator::new(contexts, runtime);
            while let Some(event) = event_rx.recv().await {
                if let Err(error) = coordinator.apply(event).await {
                    tracing::warn!(?error, "desktop event delivery failed");
                }
            }
        });
        let tasks = vec![
            tokio::spawn(focus_source(
                Arc::clone(&integration), // clone: every source shares the integration seam.
                events.clone(),           // clone: each source owns an independent queue handle.
                stop_rx.clone(),          // clone: every source observes the same stop edge.
            )),
            tokio::spawn(lock_source(
                Arc::clone(&integration), // clone: every source shares the integration seam.
                events.clone(),           // clone: each source owns an independent queue handle.
                lock_tx,
                stop_rx.clone(), // clone: every source observes the same stop edge.
            )),
            tokio::spawn(snapshot_source(
                Arc::clone(&integration), // clone: the snapshot source shares the integration seam.
                events.clone(), // clone: the snapshot source owns an independent queue handle.
                snapshot_runtime,
                refresh_rx,
                stop_rx.clone(), // clone: the snapshot source observes the shared stop edge.
            )),
            tokio::spawn(wake_source(integration, events, stop_rx)),
            coordinator,
        ];
        Self {
            stop,
            lock,
            _refresh: refresh,
            tasks,
        }
    }

    /// The startup lifecycle waits at most one second before lighting decks.
    pub(crate) async fn first_lock(&mut self) -> SessionLock {
        if self.lock.borrow().reason != LockReason::NotConfigured {
            return *self.lock.borrow();
        }
        let _changed = tokio::time::timeout(POLL_INTERVAL, self.lock.changed()).await;
        *self.lock.borrow()
    }

    pub(crate) async fn stop(mut self) {
        self.stop.send_replace(true);
        let deadline = tokio::time::Instant::now() + SOURCE_STOP;
        for mut task in self.tasks.drain(..) {
            if tokio::time::timeout_at(deadline, &mut task).await.is_err() {
                task.abort();
                let _joined = task.await;
            }
        }
    }
}

async fn focus_source(
    integration: Arc<dyn DesktopIntegration>,
    events: mpsc::Sender<DesktopEvent>,
    mut stop: watch::Receiver<bool>,
) {
    let mut backoff = FOCUS_RECONNECT_MIN;
    let mut connected = false;
    loop {
        if !connected {
            if send_context(integration.as_ref(), &events).await.is_err() {
                if back_off(&events, &mut backoff, &mut stop).await {
                    return;
                }
                continue;
            }
            connected = true;
        }
        let line = tokio::select! {
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() { return; }
                continue;
            }
            line = integration.event_line() => line,
        };
        let Ok(line) = line else {
            connected = false;
            if back_off(&events, &mut backoff, &mut stop).await {
                return;
            }
            continue;
        };
        backoff = FOCUS_RECONNECT_MIN;
        if !relevant_event(&line) {
            continue;
        }
        let mut failed = false;
        loop {
            let quiet = tokio::time::sleep(FOCUS_DEBOUNCE);
            tokio::pin!(quiet);
            tokio::select! {
                changed = stop.changed() => {
                    if changed.is_err() || *stop.borrow() { return; }
                }
                () = &mut quiet => {
                    if send_context(integration.as_ref(), &events).await.is_err() {
                        failed = true;
                    }
                    break;
                }
                next = integration.event_line() => if next.is_ok() {
                    backoff = FOCUS_RECONNECT_MIN;
                } else {
                    failed = true;
                    break;
                }
            }
        }
        if failed {
            connected = false;
            if back_off(&events, &mut backoff, &mut stop).await {
                return;
            }
        }
    }
}

/// After a focus-source failure: report the context unavailable, wait the
/// current reconnect delay, then double it up to 5 s. `true` when
/// the source must stop instead.
async fn back_off(
    events: &mpsc::Sender<DesktopEvent>,
    backoff: &mut Duration,
    stop: &mut watch::Receiver<bool>,
) -> bool {
    if send_or_stop(events, DesktopEvent::Context(unavailable_context()), stop).await
        || wait_or_stop(*backoff, stop).await
    {
        return true;
    }
    *backoff = (*backoff * 2).min(FOCUS_RECONNECT_MAX);
    false
}

fn relevant_event(line: &str) -> bool {
    ["activewindowv2>>", "workspacev2>>", "focusedmonv2>>"]
        .iter()
        .any(|prefix| line.starts_with(prefix))
}

async fn send_context(
    integration: &dyn DesktopIntegration,
    events: &mpsc::Sender<DesktopEvent>,
) -> Result<(), DesktopSourceError> {
    let context = integration.context().await?;
    events
        .send(DesktopEvent::Context(context))
        .await
        .map_err(|_| DesktopSourceError::Ipc)
}

async fn lock_source(
    integration: Arc<dyn DesktopIntegration>,
    events: mpsc::Sender<DesktopEvent>,
    lock: watch::Sender<SessionLock>,
    mut stop: watch::Receiver<bool>,
) {
    let mut backoff = POLL_INTERVAL;
    loop {
        let (status, delay) = match integration.lock_state().await {
            Ok(Some(locked)) => {
                backoff = POLL_INTERVAL;
                (
                    Some(SessionLock {
                        available: true,
                        locked: Some(locked),
                        reason: LockReason::None,
                    }),
                    POLL_INTERVAL,
                )
            }
            Ok(None) => {
                backoff = POLL_INTERVAL;
                (None, POLL_INTERVAL)
            }
            Err(DesktopSourceError::NoDesktopSession) => (
                Some(unavailable_lock(LockReason::NoDesktopSession)),
                LOCK_BACKOFF_MAX,
            ),
            Err(DesktopSourceError::Unsupported) => (
                Some(unavailable_lock(LockReason::Unsupported)),
                LOCK_BACKOFF_MAX,
            ),
            Err(DesktopSourceError::Ipc) => {
                let delay = backoff;
                backoff = (backoff * 2).min(LOCK_BACKOFF_MAX);
                (Some(unavailable_lock(LockReason::IpcError)), delay)
            }
        };
        if let Some(status) = status {
            lock.send_if_modified(|before| {
                let changed = *before != status;
                *before = status;
                changed
            });
            if send_or_stop(&events, DesktopEvent::SessionLock(status), &mut stop).await {
                return;
            }
        }
        if wait_or_stop(delay, &mut stop).await {
            return;
        }
    }
}

async fn wake_source(
    integration: Arc<dyn DesktopIntegration>,
    events: mpsc::Sender<DesktopEvent>,
    mut stop: watch::Receiver<bool>,
) {
    let mut clock = SuspendClock::default();
    if let Ok(sample) = integration.clock_pair() {
        let _baseline = clock.sample(sample.monotonic, sample.boottime);
    }
    loop {
        if wait_or_stop(POLL_INTERVAL, &mut stop).await {
            return;
        }
        let woke = integration
            .clock_pair()
            .is_ok_and(|sample| clock.sample(sample.monotonic, sample.boottime));
        if woke {
            if wait_or_stop(WAKE_SETTLE, &mut stop).await {
                return;
            }
            if send_or_stop(&events, DesktopEvent::Wake, &mut stop).await {
                return;
            }
        }
    }
}

async fn snapshot_source(
    integration: Arc<dyn DesktopIntegration>,
    events: mpsc::Sender<DesktopEvent>,
    runtime: Arc<dyn DesktopRuntime>,
    mut refresh: mpsc::Receiver<()>,
    mut stop: watch::Receiver<bool>,
) {
    let mut tick = tokio::time::interval(POLL_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let force = tokio::select! {
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() { return; }
                continue;
            }
            requested = refresh.recv() => {
                if requested.is_none() { return; }
                true
            }
            _ = tick.tick() => false,
        };
        let needs = runtime.desktop_snapshot_needs();
        let snapshot = integration
            .snapshot(force, &needs)
            .await
            .unwrap_or_default();
        if send_or_stop(&events, DesktopEvent::Snapshot(snapshot), &mut stop).await {
            return;
        }
    }
}

async fn send_or_stop(
    events: &mpsc::Sender<DesktopEvent>,
    event: DesktopEvent,
    stop: &mut watch::Receiver<bool>,
) -> bool {
    tokio::select! {
        result = events.send(event) => result.is_err(),
        changed = stop.changed() => changed.is_err() || *stop.borrow(),
    }
}

async fn wait_or_stop(delay: Duration, stop: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        () = tokio::time::sleep(delay) => false,
        changed = stop.changed() => changed.is_err() || *stop.borrow(),
    }
}

fn unavailable_context() -> DesktopContext {
    DesktopContext {
        available: false,
        application_class: String::new(),
        workspace: String::new(),
        source: String::from("desktop"),
    }
}

const fn unavailable_lock(reason: LockReason) -> SessionLock {
    SessionLock {
        available: false,
        locked: None,
        reason,
    }
}

fn now_timestamp() -> Result<myxstream_ipc::types::Timestamp, DeckError> {
    let core = myxstream_core::timestamp::Timestamp::new(time::OffsetDateTime::now_utc())
        .map_err(|_| DeckError::Internal("system time is outside the timestamp range"))?;
    myxstream_ipc::types::Timestamp::new(core)
        .map_err(|_| DeckError::Internal("system time is outside the wire range"))
}

/// Host-facing desktop action seam.
#[derive(Clone)]
pub(crate) struct DesktopActions {
    inner: Arc<dyn DesktopActionSeam>,
    refresh: DesktopSnapshotRefresh,
    runtime: Arc<dyn HostCapability>,
}

/// One seam-neutral hotkey preset row supplied by the platform adapter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HotkeyPresetRow {
    pub(crate) group: String,
    pub(crate) label: String,
    pub(crate) modifiers: Vec<HotkeyModifier>,
    pub(crate) key: String,
}

/// Generic modifier families representable on the authoring wire.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HotkeyModifier {
    Ctrl,
    Alt,
    Shift,
    Super,
}

impl fmt::Debug for DesktopActions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DesktopActions")
            .finish_non_exhaustive()
    }
}

impl DesktopActions {
    #[must_use]
    pub(crate) fn new(
        inner: Arc<dyn DesktopActionSeam>,
        refresh: DesktopSnapshotRefresh,
        runtime: Arc<dyn HostCapability>,
    ) -> Self {
        Self {
            inner,
            refresh,
            runtime,
        }
    }
}

#[async_trait]
pub trait DesktopActionSeam: Send + Sync + fmt::Debug {
    /// Latest bounded MPRIS facts. Non-desktop test seams have no player.
    fn media_snapshot(&self) -> watch::Receiver<Arc<MediaSnapshot>> {
        watch::channel(Arc::new(MediaSnapshot::default())).1
    }

    /// Starts long-lived desktop observers after deckd owns its runtime.
    async fn start(&self) -> Result<(), ActionError> {
        Ok(())
    }

    /// Fixed authoring rows owned by the platform adapter.
    fn hotkey_presets(&self) -> Vec<HotkeyPresetRow> {
        Vec::new()
    }

    /// Fixed rows with any representable live bindings applied.
    async fn hotkey_presets_with_bindings(&self) -> Result<Vec<HotkeyPresetRow>, ActionError> {
        Ok(self.hotkey_presets())
    }

    async fn invoke(&self, request: CapabilityRequest) -> Result<serde_json::Value, ActionError>;

    /// Stops and joins observers before the desktop seam is released.
    async fn shutdown(&self) {}
}

#[async_trait]
impl HostCapability for DesktopActions {
    async fn invoke(
        &self,
        mut request: CapabilityRequest,
    ) -> Result<serde_json::Value, ActionError> {
        if request.operation == "desktop.probe" {
            request.operation = String::from("desktop.observePath");
        }
        let integration = request.operation == "desktop.integration";
        let virtual_device = (request.operation == "desktop.virtualDeck")
            .then(|| {
                request
                    .arguments
                    .get("device")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .flatten();
        if request.operation == "desktop.virtualDeck" && request.arguments.contains_key("set") {
            let device = virtual_device
                .as_deref()
                .ok_or_else(|| ActionError::Capability {
                    capability: "desktop",
                    message: String::from("Virtual deck request has no device"),
                })?;
            let mut arguments = serde_json::Map::new();
            arguments.insert(
                "device".into(),
                serde_json::Value::String(device.to_owned()),
            );
            let visible = self
                .runtime
                .invoke(CapabilityRequest {
                    operation: String::from("virtual.visibility.get"),
                    arguments,
                })
                .await?
                .as_bool()
                .ok_or_else(|| ActionError::Capability {
                    capability: "desktop",
                    message: String::from("Virtual deck returned an invalid state"),
                })?;
            request
                .arguments
                .insert("visible".into(), serde_json::Value::Bool(visible));
        }
        let result = self.inner.invoke(request).await;
        if let (Some(device), Ok(visible)) = (virtual_device, result.as_ref()) {
            let visible = visible.as_bool().ok_or_else(|| ActionError::Capability {
                capability: "desktop",
                message: String::from("Virtual deck returned an invalid state"),
            })?;
            let mut arguments = serde_json::Map::new();
            arguments.insert("device".into(), serde_json::Value::String(device));
            arguments.insert("visible".into(), serde_json::Value::Bool(visible));
            self.runtime
                .invoke(CapabilityRequest {
                    operation: String::from("virtual.visibility"),
                    arguments,
                })
                .await?;
        }
        if integration && result.is_ok() {
            self.refresh.request();
        }
        result
    }
}

impl DesktopCapability for DesktopActions {}

/// Pure wake detector. A jump of at least 0.5 seconds is one wake.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct SuspendClock {
    offset: Option<Duration>,
}

impl SuspendClock {
    #[must_use]
    pub(crate) fn sample(&mut self, monotonic: Duration, boottime: Duration) -> bool {
        let offset = boottime.saturating_sub(monotonic);
        let previous = self.offset.replace(offset);
        previous.is_some_and(|before| offset.saturating_sub(before) >= Duration::from_millis(500))
    }
}

#[must_use]
pub(crate) const fn unconfigured_lock() -> SessionLock {
    SessionLock {
        available: false,
        locked: None,
        reason: LockReason::NotConfigured,
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;
