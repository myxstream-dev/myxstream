//! Product deckd serve lifecycle.
//!
//! The binary performs argv, lock, early-bind and restore recovery, constructs
//! every system adapter, then hands those inert seams here. This module owns
//! only the ordered joins between already-selected adapters and private
//! actors.
//!
//! `startup` owns recovery, garbage collection, and reference discovery.
//! `tests` owns lifecycle tests.
//!
//! `plugin_urls` handles admission and serial launches for plugin links.
//! `coordinator` covers ordered startup, supervision and shutdown of the deck service.

mod coordinator;

pub(super) use coordinator::coordinate;

mod plugin_urls;
mod startup;

pub(crate) use plugin_urls::LAUNCH_TIMEOUT as PLUGIN_URL_LAUNCH_TIMEOUT;

pub(crate) use startup::{StartupGc, catalog_references};
use startup::{exit_holding_lock, startup_failed, stop_during_startup};

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use myxstream_actions::Error as ActionError;
use myxstream_actions::capabilities::{
    AudioCapability, CapabilityRequest, ClockCapability, DeckDisplayCapability, DesktopCapability,
    HostCapabilities, HostCapability, NavigationCapability, SoundCapability,
};
use myxstream_actions::provider::ActionProvider;
use myxstream_actions_builtin::host::{
    BuiltinProvider, ControlRows, HostServices, HostSnapshot, MediaSnapshot, RandomIndex,
};
use myxstream_artwork::DeckTheme;
use myxstream_core::roots::inventory::Store;
use myxstream_core::skin::ProtocolHints;
use myxstream_core::skin::source::{SkinSnapshot, SkinSource};
use myxstream_core::values::{Asset, Digest, Id, PackageId};
use myxstream_deck_hid::{HidConfig, HidService, HidTransport, HidapiTransport};
use myxstream_deck_model::codec::deck_state::{Catalog, Control, GestureKind};
use myxstream_ipc::client::{Daemon, Endpoint};
use myxstream_ipc::dto::deck::DeckTopic;
use myxstream_ipc::dto::plugin::PluginNotification;
use myxstream_ipc::dto::system::AppId;
use myxstream_ipc::limits::Channel;
use myxstream_ipc::server::{BoundSocket, Hub, Server, ServerConfig};
use myxstream_ipc::types::{StoreName, Text};
use myxstream_plugins::sdk_provider::resources::ActionResourceStore;
use myxstream_plugins::sdk_provider::settings::{SettingsBackend, StoreSettings};
use myxstream_plugins::sdk_provider::{HostNotice, SdkProvider};
use myxstream_render::Renderer;
use myxstream_store::locks::InstanceLock;
use tokio::sync::{mpsc, oneshot, watch};

use crate::assets::Library;
use crate::audio_peer::{AudioPeer, SocketConnector};
#[cfg(feature = "dev-harness")]
use crate::audio_peer::{AudioPeerHandle, LinkStatus, PeerRuntime};
use crate::desktop::{
    DesktopActionSeam, DesktopActions, DesktopIntegration, DesktopRuntime, DesktopSnapshotRefresh,
    DesktopSources, EngineContexts,
};
use crate::device_runtime::{
    DeviceRuntime, DeviceRuntimeCapabilities, HidBridge, RuntimeJoin, RuntimeTheme,
    SystemRuntimeClock, ThemeReload,
};
use crate::engine::actions::ProviderRegistry;
use crate::interchange::ArchiveService;
use crate::plugin_host::PluginHost;
use crate::plugin_host::backend::{PluginEventSink, PluginRuntimeHook, StoreBackend};
use crate::plugin_host::domain::RealPluginDomain;
use crate::plugin_host::runtime_hook::DeckPluginRuntime;
use crate::render_scheduler::{
    ActionAvailability, FrameOutput, LiveFrameScheduler, RenderScheduler,
};
use crate::rpc::{BrightnessCoalescer, DeckService, RenderSeam, RuntimeView};
use crate::sound::{LifecycleSound, SystemSound};

pub const EXIT_OK: u8 = 0;
pub const EXIT_FAILURE: u8 = 1;
pub const EXIT_ALREADY_RUNNING: u8 = 4;
pub const EXIT_ACTOR_LOST: u8 = 6;

const TASK_STOP: Duration = Duration::from_secs(5);
const SERVER_STOP: Duration = Duration::from_secs(5);
/// The named-actor health check's grid.
const HEALTH_PERIOD: Duration = Duration::from_millis(50);

/// Every system-facing adapter selected by the product binary after tool
/// dispatch. Creating this bundle starts no daemon, HID thread or child.
pub struct ProductSeams<H = HidapiTransport> {
    renderer: Renderer,
    clock: Arc<dyn crate::device_runtime::RuntimeClock>,
    hid: H,
    desktop: Arc<dyn DesktopIntegration>,
    desktop_actions: Arc<dyn DesktopActionSeam>,

    plugin_spawn: Arc<dyn myxstream_plugins::launch::ProcessSpawn>,
    sound: Box<dyn LifecycleSound>,
    theme: Arc<dyn SkinSource>,
    #[cfg(feature = "dev-harness")]
    peer_observer: Option<Arc<dyn LifecycleObserver>>,
}

impl<H> std::fmt::Debug for ProductSeams<H> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProductSeams")
            .finish_non_exhaustive()
    }
}

impl ProductSeams<HidapiTransport> {
    #[expect(
        clippy::too_many_arguments,
        reason = "the product main supplies each system seam explicitly"
    )]
    #[must_use]
    pub fn new(
        renderer: Renderer,
        clock: SystemRuntimeClock,
        hid: HidapiTransport,
        desktop: Arc<dyn DesktopIntegration>,
        desktop_actions: Arc<dyn DesktopActionSeam>,

        plugin_spawn: Arc<dyn myxstream_plugins::launch::ProcessSpawn>,
        sound: SystemSound,
        theme: Arc<dyn SkinSource>,
    ) -> Self {
        Self {
            renderer,
            clock: Arc::new(clock),
            hid,
            desktop,
            desktop_actions,

            plugin_spawn,
            sound: Box::new(sound),
            theme,
            #[cfg(feature = "dev-harness")]
            peer_observer: None,
        }
    }
}

impl<H> ProductSeams<H> {
    #[cfg(feature = "dev-harness")]
    #[expect(
        clippy::too_many_arguments,
        reason = "the isolated harness supplies every system seam explicitly"
    )]
    pub(crate) fn from_parts(
        renderer: Renderer,
        clock: Arc<dyn crate::device_runtime::RuntimeClock>,
        hid: H,
        desktop: Arc<dyn DesktopIntegration>,
        desktop_actions: Arc<dyn DesktopActionSeam>,

        plugin_spawn: Arc<dyn myxstream_plugins::launch::ProcessSpawn>,
        sound: Box<dyn LifecycleSound>,
        theme: Arc<dyn SkinSource>,
        peer_observer: Arc<dyn LifecycleObserver>,
    ) -> Self {
        Self {
            renderer,
            clock,
            hid,
            desktop,
            desktop_actions,

            plugin_spawn,
            sound,
            theme,
            peer_observer: Some(peer_observer),
        }
    }
}

#[cfg(feature = "dev-harness")]
#[derive(Debug)]
struct ObservedPeerRuntime {
    primary: Arc<dyn PeerRuntime>,
    observer: Arc<dyn LifecycleObserver>,
}

#[cfg(feature = "dev-harness")]
pub(crate) trait LifecycleObserver: PeerRuntime {
    fn attach_audio(&self, handle: AudioPeerHandle);
    fn attach_runtime(&self, runtime: Arc<crate::device_runtime::DeviceRuntime>);
    fn attach_plugins(
        &self,
        provider: Arc<SdkProvider>,
        state: std::path::PathBuf,
        data: std::path::PathBuf,
    ) -> crate::harness::plugins::Owner;
    fn lifecycle_event(&self, step: &'static str);
}

/// Fault injection: `MYXSTREAM_DECK_HARNESS_FAULT` names one
/// lifecycle edge to fail. Compiled only into harness builds.
#[cfg(feature = "dev-harness")]
fn harness_fault(name: &str) -> bool {
    std::env::var_os("MYXSTREAM_DECK_HARNESS_FAULT").as_deref() == Some(std::ffi::OsStr::new(name))
}

#[cfg(feature = "dev-harness")]
fn observe_lifecycle(observer: Option<&Arc<dyn LifecycleObserver>>, step: &'static str) {
    if let Some(observer) = observer {
        observer.lifecycle_event(step);
    }
}

#[cfg(feature = "dev-harness")]
impl PeerRuntime for ObservedPeerRuntime {
    fn publish_audio_link(&self, status: LinkStatus) {
        // clone: the primary and the observer each receive the same link edge.
        self.primary.publish_audio_link(status.clone());
        self.observer.publish_audio_link(status);
    }

    fn replace_audio_controls(&self, controls: Arc<myxstream_actions_builtin::host::ControlRows>) {
        // clone: the primary and the observer each receive the same rows.
        self.primary.replace_audio_controls(Arc::clone(&controls));
        self.observer.replace_audio_controls(controls);
    }

    fn replace_audio_targets(&self, targets: Arc<myxstream_actions_builtin::host::AudioTargets>) {
        // clone: the primary and observer each receive the same immutable appearances.
        self.primary.replace_audio_targets(Arc::clone(&targets));
        self.observer.replace_audio_targets(targets);
    }

    fn invalidate_audio(&self) {
        self.primary.invalidate_audio();
        self.observer.invalidate_audio();
    }

    fn replace_audio_diagnostics(
        &self,
        diagnostics: myxstream_ipc::dto::audio::diagnostics::SessionDiagnostics,
    ) {
        // clone: the primary and the observer each receive the same diagnostics.
        self.primary.replace_audio_diagnostics(diagnostics.clone());
        self.observer.replace_audio_diagnostics(diagnostics);
    }
}

fn named_actor_loss(
    engine: &crate::engine::DeckEngine,
    runtime: Option<&crate::device_runtime::DeviceRuntimeHandle>,
    sdk: &SdkProvider,
    hid: Option<&HidService>,
    audio: Option<&AudioPeer>,
) -> Option<&'static str> {
    if engine.is_finished() {
        Some("engine")
    } else if runtime.is_some_and(crate::device_runtime::DeviceRuntimeHandle::is_finished) {
        Some("device-runtime")
    } else if sdk.is_finished() {
        Some("plugin-host")
    } else if hid.is_some_and(HidService::is_finished) {
        Some("hid-worker")
    } else if audio.is_some_and(AudioPeer::is_finished) {
        Some("audio-peer")
    } else {
        None
    }
}

/// The first point of the grid `origin + k * period` (k = 0, 1, ...)
/// strictly after `at`. A timer that sleeps while it has nothing to do
/// resumes here, where an interval started at `origin` would tick next.
pub(crate) fn next_grid_point(
    origin: tokio::time::Instant,
    period: Duration,
    at: tokio::time::Instant,
) -> tokio::time::Instant {
    let Some(elapsed) = at.checked_duration_since(origin) else {
        return origin;
    };
    let period_nanos = period.as_nanos().max(1);
    let steps = elapsed.as_nanos() / period_nanos + 1;
    u64::try_from(steps.saturating_mul(period_nanos))
        .ok()
        .and_then(|nanos| origin.checked_add(Duration::from_nanos(nanos)))
        .unwrap_or(at)
}

/// The exit signals of the tokio actors the health check names. The HID
/// worker has none: its thread ends only through [`HidService::stop`] at
/// shutdown, and a panic there aborts the process, so a
/// health pass still checks it but never needs to be woken for it.
struct ActorExits([watch::Receiver<()>; 4]);

impl ActorExits {
    fn new(
        engine: &crate::engine::DeckEngine,
        runtime: &crate::device_runtime::DeviceRuntimeHandle,
        sdk: &SdkProvider,
        audio: &AudioPeer,
    ) -> Self {
        Self([
            engine.exit_signal(),
            runtime.exit_signal(),
            sdk.exit_signal(),
            audio.exit_signal(),
        ])
    }

    /// Resolves once any of the actors has ended, at once if one already
    /// has. Nothing is sent on the channels, so each resolves only on close.
    async fn first(&mut self) {
        let [engine, runtime, sdk, audio] = &mut self.0;
        tokio::select! {
            _ = engine.changed() => {}
            _ = runtime.changed() => {}
            _ = sdk.changed() => {}
            _ = audio.changed() => {}
        }
    }
}

async fn wait_for_named_actor_loss(
    engine: &crate::engine::DeckEngine,
    runtime: Option<&crate::device_runtime::DeviceRuntimeHandle>,
    sdk: &SdkProvider,
    hid: Option<&HidService>,
    audio: Option<&AudioPeer>,
) -> &'static str {
    let mut health = tokio::time::interval(HEALTH_PERIOD);
    loop {
        health.tick().await;
        if let Some(actor) = named_actor_loss(engine, runtime, sdk, hid, audio) {
            return actor;
        }
    }
}

/// Product Tokio runtime and SIGINT/SIGTERM streams, installed immediately
/// after early bind and restore recovery.
pub struct SignalFlag {
    runtime: tokio::runtime::Runtime,
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
}

impl std::fmt::Debug for SignalFlag {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SignalFlag").finish_non_exhaustive()
    }
}

impl SignalFlag {
    /// Install the product Tokio runtime and Unix signal streams.
    ///
    /// # Errors
    /// Returns an operating-system error when the runtime or either signal
    /// stream cannot be created.
    pub fn install() -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        let (interrupt, terminate) = {
            let _entered = runtime.enter();
            (
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?,
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?,
            )
        };
        Ok(Self {
            runtime,
            interrupt,
            terminate,
        })
    }
}

/// The locked, early-bound and recovered daemon. The product `main` and
/// the harness both obtain it only through [`prepare`], so the harness
/// exercises the same lock → logging → recovery order the installed binary runs.
pub struct Prepared {
    roots: myxstream_core::roots::Roots,
    lock: InstanceLock,
    socket: BoundSocket,
    /// The restore recovery outcome; read by the harness, consumed by [`run`].
    pub recovery: StartupRecovery,
}

impl std::fmt::Debug for Prepared {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Prepared")
            .field("recovery", &self.recovery)
            .finish_non_exhaustive()
    }
}

/// Why [`prepare`] refused to start. The binary turns each into its exit
/// status and stderr text; this library never writes to stderr itself.
#[derive(Debug, thiserror::Error)]
pub enum PrepareFailure {
    /// Another deckd holds the instance lock (exit 4).
    #[error("another myxstream-deckd is already running; refusing to start")]
    AlreadyRunning,
    /// The runtime directory, lock or socket could not be prepared.
    #[error("socket preparation failed: {0}")]
    Socket(String),
    /// Restore recovery failed in a way no bounded store status can represent.
    #[error("startup recovery status could not be represented: {0}")]
    Recovery(String),
}

impl PrepareFailure {
    /// The exit status for this refusal.
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::AlreadyRunning => EXIT_ALREADY_RUNNING,
            Self::Socket(_) | Self::Recovery(_) => EXIT_FAILURE,
        }
    }
}

/// Lock, early-bind, start logging, then complete restore recovery before anything can
/// load a deck-owned store.
///
/// `start_logging` runs after the lock and bind succeed and before recovery, so
/// recovery's warnings and the completion line reach the journal; a lock
/// refusal therefore installs no subscriber.
///
/// # Errors
/// [`PrepareFailure`] for lock contention, an unsafe runtime directory or
/// socket, or an unrepresentable recovery status.
pub fn prepare(
    roots: &myxstream_store::roots::Roots,
    start_logging: impl FnOnce(),
) -> Result<Prepared, PrepareFailure> {
    let lock_path = roots.deck_lock_path();
    let (lock, socket) =
        match myxstream_ipc::server::prepare_socket(&roots.deck_socket_path(), || {
            InstanceLock::acquire(&lock_path)
        }) {
            Ok(prepared) => prepared,
            Err(myxstream_ipc::server::PrepareError::Lock(
                myxstream_store::StoreError::LockContended,
            )) => return Err(PrepareFailure::AlreadyRunning),
            Err(error) => return Err(PrepareFailure::Socket(error.to_string())),
        };
    start_logging();
    let recovery = match complete_startup_recovery(roots.resolved()) {
        Ok(recovery) => recovery,
        Err(error) => {
            let _closed = socket.close();
            return Err(PrepareFailure::Recovery(error));
        }
    };
    if recovery.completed > 0 {
        // One info line per start.
        tracing::info!(
            completed = recovery.completed,
            "an interrupted device restore was completed"
        );
    }
    if let Some(error) = recovery.failure.as_ref() {
        tracing::error!(
            journal = %error.journal.display(),
            reason = ?error.reason,
            device = error.device_id.as_ref().map(Id::as_str),
            "restore recovery requires operator repair; serving degraded"
        );
    }
    Ok(Prepared {
        // clone: lifecycle owns resolved roots while the caller's Roots keeps path provenance.
        roots: roots.resolved().clone(),
        lock,
        socket,
        recovery,
    })
}

/// Run the prepared daemon. The instance lock is held until this returns
/// (and across any lock-holding `process::exit` inside the stop order).
#[must_use]
pub fn run<H: HidTransport>(
    prepared: Prepared,
    seams: ProductSeams<H>,
    signals: SignalFlag,
) -> ExitCode {
    let Prepared {
        roots,
        lock,
        socket,
        recovery,
    } = prepared;
    let startup_problems = recovery.problems;
    let SignalFlag {
        runtime,
        mut interrupt,
        mut terminate,
    } = signals;
    let status = runtime.block_on(async move {
        let (stop_tx, stop) = watch::channel(false);
        let closing = Arc::new(AtomicBool::new(false));
        let signal_closing = Arc::clone(&closing); // clone: the signal edge raises the shared crash fence before publishing stop.
        let signal_task = tokio::spawn(async move {
            tokio::select! {
                _ = interrupt.recv() => {}
                _ = terminate.recv() => {}
                () = stop_tx.closed() => return,
            }
            signal_closing.store(true, Ordering::SeqCst);
            stop_tx.send_replace(true);
        });
        let status = coordinate(roots, socket, seams, startup_problems, closing, stop).await;
        signal_task.abort();
        let _joined = signal_task.await;
        status
    });
    runtime.shutdown_timeout(Duration::from_secs(1));
    drop(lock);
    ExitCode::from(status)
}

/// Restore recovery is intentionally a separate pre-serve step so `main`
/// places it visibly between instance-lock acquisition and every store load.
///
#[derive(Debug)]
pub struct StartupRecovery {
    pub completed: usize,
    pub problems: Vec<myxstream_ipc::dto::deck::status::DeckStoreStatus>,
    pub failure: Option<crate::recovery::RecoveryError>,
}

/// Complete restore recovery when safe. A conflict or damaged journal is durable operator
/// state, not a reason to crash-loop: the affected stores stay failed and
/// unarmed while the daemon exposes diagnostics and read-only fallback state.
///
/// # Errors
/// Returns only when a bounded wire status cannot represent the failure.
pub fn complete_startup_recovery(
    roots: &myxstream_core::roots::Roots,
) -> Result<StartupRecovery, String> {
    match crate::recovery::complete_resolved(roots) {
        Ok(completed) => Ok(StartupRecovery {
            completed: completed.journals,
            problems: Vec::new(),
            failure: None,
        }),
        Err(error) => {
            let mut problems = vec![
                crate::engine::catalog::failed_store_status(
                    roots,
                    Store::DeckState,
                    None,
                    error.reason,
                )
                .map_err(|status| status.to_string())?,
            ];
            if let Some(device) = error.device_id.as_ref() {
                problems.push(
                    crate::engine::catalog::failed_store_status(
                        roots,
                        Store::DeviceSettings,
                        Some(device),
                        error.reason,
                    )
                    .map_err(|status| status.to_string())?,
                );
            }
            Ok(StartupRecovery {
                completed: 0,
                problems,
                failure: Some(error),
            })
        }
    }
}

/// The deck's view of the skin: the snapshot the source's
/// change stream last reported (a `watch` a lifecycle task feeds), the deck
/// theme last applied and its digest. The runtime consults it on each
/// theme trigger (`reload(false)`) and forces a fresh read on resume
/// (`reload(true)`).
#[derive(Debug)]
pub(crate) struct ProductTheme {
    source: Arc<dyn SkinSource>,
    /// lock: `RuntimeTheme` is a synchronous `&self` seam the runtime actor
    /// (`reload`) and its RPC projection (`digest`) share, and the receiver
    /// needs `&mut` to mark a change seen. Never held across an await.
    applied: Mutex<AppliedTheme>,
    keys: watch::Sender<myxstream_artwork::KeyPalette>,
}

#[derive(Debug)]
struct AppliedTheme {
    changes: watch::Receiver<Arc<SkinSnapshot>>,
    theme: DeckTheme,
    digest: Digest,
}

/// What [`ProductTheme::new`] hands the lifecycle: the runtime's theme, the
/// first deck theme, the published Deck Key palette, the sender the
/// change-following task feeds, and the plugin protocol hints the plugin
/// host follows, seeded from the same first read.
pub(crate) type ProductThemeParts = (
    Arc<ProductTheme>,
    DeckTheme,
    watch::Receiver<myxstream_artwork::KeyPalette>,
    watch::Sender<Arc<SkinSnapshot>>,
    watch::Sender<ProtocolHints>,
);

impl ProductTheme {
    /// Reads the skin once (blocking: call it off the async threads).
    pub(crate) fn new(source: Arc<dyn SkinSource>) -> ProductThemeParts {
        let snapshot = source.read();
        let theme = DeckTheme::from_snapshot(&snapshot);
        let (keys, receiver) = watch::channel(theme.keys);
        let (hints, _) = watch::channel(snapshot.mapping.deck.protocol);
        let (changes_tx, changes) = watch::channel(snapshot);
        (
            Arc::new(Self {
                source,
                applied: Mutex::new(AppliedTheme {
                    changes,
                    digest: theme.digest(),
                    theme: theme.clone(), // clone: the renderer starts from the same theme.
                }),
                keys,
            }),
            theme,
            receiver,
            changes_tx,
            hints,
        )
    }
}

impl RuntimeTheme for ProductTheme {
    fn digest(&self) -> myxstream_core::values::Digest {
        let applied = self.applied.lock().unwrap_or_else(PoisonError::into_inner);
        // clone: the caller owns its copy of the applied digest.
        applied.digest.clone()
    }

    fn follows_desktop(&self) -> bool {
        self.source.follows_desktop()
    }

    fn reload(&self, force: bool) -> Option<ThemeReload> {
        // A forced refresh reads now, outside the lock; the fresh read
        // supersedes whatever the stream had reported.
        let fresh = force.then(|| {
            self.applied
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .changes
                .mark_unchanged();
            self.source.read()
        });
        let mut applied = self.applied.lock().unwrap_or_else(PoisonError::into_inner);
        let snapshot = if let Some(fresh) = fresh {
            fresh
        } else {
            if !applied.changes.has_changed().unwrap_or(false) {
                return None;
            }
            Arc::clone(&applied.changes.borrow_and_update()) // clone: the reload outlives the watch borrow.
        };
        let theme = DeckTheme::from_snapshot(&snapshot);
        let changed = theme != applied.theme;
        if !changed && !force {
            return None;
        }
        if changed {
            applied.digest = theme.digest();
            applied.theme = theme.clone(); // clone: the applied theme and the renderer's copy.
        }
        self.keys.send_replace(theme.keys);
        Some(ThemeReload { theme, changed })
    }
}

/// Follows the skin source's change stream, the only theme
/// trigger (the desktop sources poll no theme files): each change is
/// published on the theme `watch` and triggers one theme reload, which
/// redraws the deck only when its projection changed; the plugin
/// protocol hints are republished when they changed, so
/// the next Property Inspector open and the next plugin launch carry them.
/// Runs until the lifecycle aborts it.
pub(crate) async fn follow_theme(
    source: Arc<dyn SkinSource>,
    changes_tx: watch::Sender<Arc<SkinSnapshot>>,
    hints: watch::Sender<ProtocolHints>,
    runtime: Arc<dyn DesktopRuntime>,
) {
    let mut changes = source.changes();
    while let Some(snapshot) =
        std::future::poll_fn(|context| changes.as_mut().poll_next(context)).await
    {
        let protocol = snapshot.mapping.deck.protocol;
        hints.send_if_modified(|current| {
            let differs = *current != protocol;
            *current = protocol;
            differs
        });
        changes_tx.send_replace(snapshot);
        runtime.reload_theme(false);
    }
    tracing::warn!("the skin source stopped; deck theme changes are no longer followed");
}

#[derive(Debug)]
struct RuntimeClockCapability {
    clock: Arc<dyn crate::device_runtime::RuntimeClock>,
}

#[async_trait]
impl HostCapability for RuntimeClockCapability {
    async fn invoke(&self, _request: CapabilityRequest) -> Result<serde_json::Value, ActionError> {
        Err(ActionError::Capability {
            capability: "clock",
            message: String::from("Unsupported clock operation"),
        })
    }
}

impl ClockCapability for RuntimeClockCapability {
    fn now_unix_millis(&self) -> i64 {
        let millis = self.clock.now().get().as_datetime().unix_timestamp_nanos() / 1_000_000;
        i64::try_from(millis).unwrap_or_else(|_| {
            if millis.is_negative() {
                i64::MIN
            } else {
                i64::MAX
            }
        })
    }
}

struct ProductCapabilities {
    audio: crate::audio_peer::AudioPeerHandle,
    desktop: DesktopActions,
    runtime: Arc<DeviceRuntimeCapabilities>,
    sound: Arc<dyn SoundCapability>,
    clock: RuntimeClockCapability,
}

impl std::fmt::Debug for ProductCapabilities {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProductCapabilities")
            .finish_non_exhaustive()
    }
}

impl HostCapabilities for ProductCapabilities {
    fn audio(&self) -> &dyn AudioCapability {
        &self.audio
    }
    fn desktop(&self) -> &dyn DesktopCapability {
        &self.desktop
    }
    fn clock(&self) -> &dyn ClockCapability {
        &self.clock
    }
    fn sound(&self) -> &dyn SoundCapability {
        self.sound.as_ref()
    }
    fn navigation(&self) -> &dyn NavigationCapability {
        self.runtime.as_ref()
    }
    fn deck_display(&self) -> &dyn DeckDisplayCapability {
        self.runtime.as_ref()
    }
}

type BuiltinHost = (Arc<BuiltinProvider>, watch::Sender<Arc<HostSnapshot>>);

/// The runtime publishes its device and desktop observations to the
/// same watch the built-in provider reads for live and authoring faces.
pub(crate) fn start_builtin_provider(
    capabilities: Arc<dyn HostCapabilities>,
    controls: watch::Receiver<Arc<ControlRows>>,
    media: watch::Receiver<Arc<MediaSnapshot>>,
    clock: Arc<dyn crate::device_runtime::RuntimeClock>,
) -> Result<BuiltinHost, myxstream_actions_builtin::Error> {
    let (host_tx, host) = watch::channel(Arc::new(HostSnapshot::default()));
    let provider = BuiltinProvider::start(HostServices {
        capabilities,
        controls,
        host,
        media,
        zones: Arc::new(move |zone: &str| clock.has_zone(zone)),
        random: Arc::new(SystemRandom),
    })?;
    Ok((Arc::new(provider), host_tx))
}

#[derive(Debug)]
struct SystemRandom;

impl RandomIndex for SystemRandom {
    fn below(&self, bound: usize) -> usize {
        debug_assert!(bound > 0);
        let bound = bound.max(1);
        let threshold = bound.wrapping_neg() % bound;
        loop {
            let mut bytes = [0_u8; size_of::<usize>()];
            if rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty()).is_err() {
                return 0;
            }
            let value = usize::from_ne_bytes(bytes);
            if value >= threshold {
                return value % bound;
            }
        }
    }
}

fn product_hid_config() -> HidConfig {
    HidConfig::default()
}

#[derive(Debug, Default)]
struct LiveEvents(OnceLock<Hub<DeckTopic>>);

impl LiveEvents {
    fn attach(&self, hub: Hub<DeckTopic>) -> Result<(), &'static str> {
        self.0
            .set(hub)
            .map_err(|_| "plugin event hub already attached")
    }
}

impl PluginEventSink for LiveEvents {
    fn publish(&self, owner: Option<u64>, notification: PluginNotification) {
        if let Some(hub) = self.0.get() {
            crate::plugin_host::publish_background(hub, owner, notification);
        }
    }
}

fn derive_follow_theme(values: impl IntoIterator<Item = Option<bool>>) -> bool {
    let mut values = values.into_iter().peekable();
    values.peek().is_none() || values.any(|value| value == Some(true))
}

pub(crate) fn derive_follow_theme_if_loaded(
    catalog: &myxstream_deck_model::codec::deck_state::Catalog,
    settings: &BTreeMap<
        myxstream_core::values::Id,
        myxstream_deck_model::codec::device_settings::DeviceSettingsDocument,
    >,
    problems: &[myxstream_ipc::dto::deck::status::DeckStoreStatus],
) -> Option<bool> {
    if problems
        .iter()
        .any(|problem| problem.get().store() == StoreName::DeckState)
    {
        return None;
    }
    let visual_ids = catalog
        .state()
        .collections
        .keys()
        .filter(|device_id| {
            catalog
                .state()
                .devices
                .get(*device_id)
                .is_some_and(|device| {
                    device.virtual_device
                        || device
                            .descriptor_id
                            .registry()
                            .is_some_and(|descriptor| descriptor.is_visual)
                })
        })
        .collect::<Vec<_>>();
    if problems.iter().any(|problem| {
        problem.get().store() == StoreName::DeviceSettings
            && problem.get().item_id().is_some_and(|item| {
                visual_ids
                    .iter()
                    .any(|device_id| item.as_str() == device_id.as_str())
            })
    }) {
        return None;
    }
    Some(derive_follow_theme(visual_ids.into_iter().map(|device_id| {
        settings
            .get(device_id)
            .and_then(
                myxstream_deck_model::codec::device_settings::DeviceSettingsDocument::legacy_follow_theme,
            )
    })))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::builtin_hints_feed;
