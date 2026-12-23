//! Shared device-runtime state, commands, capabilities, and reporters.

use super::{
    ActionContract, ActionError, Arc, AtomicBool, BTreeMap, BTreeSet, BrightnessCoalescer,
    CapabilityRequest, CatalogRuntimeView, CommitResult, ComposedFrames, Count,
    DeckDisplayCapability, DeckError, DeployedTarget, DeploymentReporter, DialImage, Digest,
    DisplayMode, DisplayPolicy, Duration, FrameCoalescer, FrameParams, FrameSink, HostCapability,
    HostSnapshot, IdentifyState, LruCache, Mutex, NavigationCapability, NonZeroUsize,
    PluginOwnership, Raster, RuntimeClock, RuntimeDiagnostics, RuntimeOutput, SetupSurfaces,
    Timestamp, WireSlotKind, async_trait, device, mpsc, oneshot, status, watch,
};

#[derive(Clone, Debug)]
pub(super) struct IdentifyRecord {
    pub(super) value: IdentifyState,
    pub(super) deadline: Option<Duration>,
    pub(super) owner: Option<u64>,
}

/// The runtime target and the immutable engine snapshot it was deployed
/// from. Commit notifications may therefore exclude a deployment made from
/// that same commit while the actor later announces its settlement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct LandedTarget {
    pub(super) target: DeployedTarget,
    pub(super) snapshot_revision: myxstream_ipc::types::Revision,
    pub(super) published_revision: Option<Count>,
}

type DeviceRasters = BTreeMap<(WireSlotKind, u8), (Digest, Arc<Raster>)>;

#[derive(Debug)]
pub(super) struct OperationalState {
    pub(super) displays: BTreeMap<myxstream_core::values::Id, DisplayPolicy>,
    pub(super) identify: BTreeMap<myxstream_core::values::Id, IdentifyRecord>,
    pub(super) next_identify_token: u64,
    /// Stable deckd-owned colour slots for connected, unprepared decks.
    pub(super) wash_slots: BTreeMap<myxstream_core::values::Id, u8>,
    pub(super) wash_epochs: BTreeMap<myxstream_core::values::Id, Timestamp>,
    pub(super) held: BTreeSet<(myxstream_core::values::Id, WireSlotKind, u8)>,
    pub(super) identify_holds: BTreeSet<(myxstream_core::values::Id, WireSlotKind, u8)>,
    pub(super) frames: BTreeMap<myxstream_core::values::Id, ComposedFrames>,
    /// The last N7 payload per device, for drop recovery. Shared so a
    /// production tick reads it outside the lock without a copy; the actor is
    /// its only writer, so `Arc::make_mut` does not copy in steady state.
    pub(super) published_frames: Arc<BTreeMap<myxstream_core::values::Id, FrameParams>>,
    pub(super) frame_coalescer: FrameCoalescer,
    pub(super) current_rasters: BTreeMap<myxstream_core::values::Id, DeviceRasters>,
    pub(super) pngs: LruCache<Digest, DialImage>,
    pub(super) last_seen: BTreeMap<myxstream_core::values::Id, Timestamp>,
    pub(super) render_errors:
        BTreeMap<myxstream_core::values::Id, myxstream_ipc::dto::deck::device::RenderError>,
    pub(super) desired_brightness: BTreeMap<myxstream_core::values::Id, u8>,
    pub(super) brightness_pending: BTreeSet<myxstream_core::values::Id>,
    pub(super) snapshot_needs: BTreeMap<myxstream_core::values::Id, BTreeSet<String>>,
    pub(super) navigation_history: BTreeMap<
        (myxstream_core::values::Id, myxstream_core::values::Id),
        Vec<myxstream_core::values::Id>,
    >,
    /// The runtime actor is the sole writer. Keeping this per-device map in
    /// session state lets ownership survive USB disconnect/re-enumeration
    /// while synchronous RPC projection can read the same authority.
    pub(super) plugin_ownership: BTreeMap<myxstream_core::values::Id, PluginOwnership>,
    pub(super) deployed_targets: BTreeMap<myxstream_core::values::Id, LandedTarget>,
    pub(super) session_lock: status::SessionLock,
    pub(super) audio_link: status::AudioLinkState,
    pub(super) theme_digest: Digest,
    pub(super) audio_diagnostics:
        Option<myxstream_ipc::dto::audio::diagnostics::SessionDiagnostics>,
}

impl Default for OperationalState {
    fn default() -> Self {
        Self {
            displays: BTreeMap::new(),
            identify: BTreeMap::new(),
            next_identify_token: 0,
            wash_slots: BTreeMap::new(),
            wash_epochs: BTreeMap::new(),
            held: BTreeSet::new(),
            identify_holds: BTreeSet::new(),
            frames: BTreeMap::new(),
            published_frames: Arc::new(BTreeMap::new()),
            frame_coalescer: FrameCoalescer::default(),
            current_rasters: BTreeMap::new(),
            pngs: LruCache::new(NonZeroUsize::new(256).unwrap_or(NonZeroUsize::MIN)),
            last_seen: BTreeMap::new(),
            render_errors: BTreeMap::new(),
            desired_brightness: BTreeMap::new(),
            brightness_pending: BTreeSet::new(),
            snapshot_needs: BTreeMap::new(),
            navigation_history: BTreeMap::new(),
            plugin_ownership: BTreeMap::new(),
            deployed_targets: BTreeMap::new(),
            session_lock: status::SessionLock {
                available: false,
                locked: None,
                reason: status::LockReason::NotConfigured,
            },
            audio_link: status::AudioLinkState::Unavailable,
            theme_digest: Digest::of(&[]),
            audio_diagnostics: None,
        }
    }
}

/// Mutable runtime RPC state. The mutex covers bounded in-memory map edits,
/// no I/O, and is never held across `.await`; HID submission happens only
/// after the guard is released.
#[derive(Debug)]
pub(crate) struct DeviceRuntime {
    pub(super) projection: CatalogRuntimeView,
    pub(super) output: Arc<dyn RuntimeOutput>,
    pub(super) clock: Arc<dyn RuntimeClock>,
    pub(super) actions: Arc<dyn ActionContract>,
    pub(super) desktop_theme: bool,
    pub(super) ignored: Arc<Mutex<BTreeSet<String>>>,
    pub(super) mutable: Mutex<OperationalState>,
    pub(super) frame_sink: watch::Sender<Option<Arc<dyn FrameSink>>>,
    // Unbounded mailbox rationale: all producers are finite internal actors
    // (desktop watch edges, RPC calls and provider capabilities), so a
    // bounded `try_send` could lose a lock/wake edge without providing useful
    // ingress backpressure. RPC/provider inputs are bounded upstream.
    pub(super) controls: mpsc::UnboundedSender<RuntimeControl>,
    pub(super) reduced_motion: AtomicBool,
    pub(super) follow_theme: AtomicBool,
    pub(super) presentation: Option<Arc<crate::presentation::PresentationStore>>,
    pub(super) presentation_writes: Option<watch::Sender<Option<bool>>>,
    pub(super) plugin_keys: super::PluginKeys,
    pub(super) deployment_reporter: Option<DeploymentReporter>,
    pub(super) host: Option<watch::Sender<Arc<HostSnapshot>>>,
    pub(super) control_test_desktop: Mutex<Option<Arc<dyn crate::desktop::DesktopIntegration>>>,
    pub(super) diagnostics: RuntimeDiagnostics,
    #[cfg(test)]
    pub(super) block_settlement_target: Mutex<Option<DeployedTarget>>,
    #[cfg(test)]
    pub(super) settlement_entered: tokio::sync::Notify,
    #[cfg(test)]
    pub(super) release_settlement: tokio::sync::Notify,
    /// Presentations joined into each first render request after a wake.
    #[cfg(test)]
    pub(super) wake_requests: Mutex<Vec<BTreeMap<String, Option<String>>>>,
}

#[derive(Default)]
pub(super) struct RuntimeReporters {
    pub(super) deployment: Option<DeploymentReporter>,
    pub(super) host: Option<watch::Sender<Arc<HostSnapshot>>>,
    pub(super) presentation: Option<Arc<crate::presentation::PresentationStore>>,
    pub(super) presentation_writes: Option<watch::Sender<Option<bool>>>,
    pub(super) plugin_keys: super::PluginKeys,
}

#[derive(Debug, Default)]
pub(crate) struct RuntimeJoin {
    pub(crate) host: Option<watch::Sender<Arc<HostSnapshot>>>,
    pub(crate) commands: Option<RuntimeCommandReceiver>,
    pub(crate) brightness: Option<Arc<BrightnessCoalescer>>,
    pub(crate) theme: Option<Arc<dyn RuntimeTheme>>,
    pub(crate) presentation: Option<Arc<crate::presentation::PresentationStore>>,
    pub(crate) plugin_keys: super::PluginKeys,
}

/// Product theme refresh seam. The lifecycle owns the platform source and
/// tracker; the runtime owns cache invalidation and repaint ordering.
pub(crate) trait RuntimeTheme: Send + Sync + std::fmt::Debug {
    fn digest(&self) -> Digest;

    fn follows_desktop(&self) -> bool;

    fn reload(&self, force: bool) -> Option<ThemeReload>;
}

#[derive(Debug)]
pub(crate) struct ThemeReload {
    pub(crate) theme: myxstream_artwork::DeckTheme,
    pub(crate) changed: bool,
}

#[derive(Debug)]
pub(crate) struct RuntimeCommandReceiver {
    pub(super) sender: mpsc::UnboundedSender<RuntimeControl>,
    pub(super) receiver: mpsc::UnboundedReceiver<RuntimeControl>,
}

#[derive(Clone, Debug)]
pub(crate) struct DeviceRuntimeCapabilities {
    pub(super) sender: mpsc::UnboundedSender<RuntimeControl>,
}

impl DeviceRuntimeCapabilities {
    #[must_use]
    pub(crate) fn channel() -> (Arc<Self>, RuntimeCommandReceiver) {
        let (sender, receiver) = mpsc::unbounded_channel();
        (
            Arc::new(Self {
                // clone: each capability façade retains a sender for its own async requests.
                sender: sender.clone(),
            }),
            RuntimeCommandReceiver { sender, receiver },
        )
    }
}

#[async_trait]
impl HostCapability for DeviceRuntimeCapabilities {
    async fn invoke(&self, request: CapabilityRequest) -> Result<serde_json::Value, ActionError> {
        let (reply, answer) = oneshot::channel();
        self.sender
            .send(RuntimeControl::Capability { request, reply })
            .map_err(|_| ActionError::Capability {
                capability: "deck-runtime",
                message: "device runtime stopped".to_owned(),
            })?;
        tokio::time::timeout(Duration::from_secs(5), answer)
            .await
            .map_err(|_| ActionError::Capability {
                capability: "deck-runtime",
                message: "device runtime timed out".to_owned(),
            })?
            .map_err(|_| ActionError::Capability {
                capability: "deck-runtime",
                message: "device runtime stopped".to_owned(),
            })?
    }
}

impl NavigationCapability for DeviceRuntimeCapabilities {}
impl DeckDisplayCapability for DeviceRuntimeCapabilities {}

#[derive(Debug)]
pub(super) enum RuntimeControl {
    SetFollowTheme {
        follow_theme: bool,
        reply: oneshot::Sender<()>,
    },
    SetReducedMotion {
        reduced: bool,
        reply: oneshot::Sender<()>,
    },
    Repaint {
        device_id: myxstream_core::values::Id,
        rearm_idle: bool,
        arm_brightness_retry: bool,
        display_transition: Option<DisplayMode>,
        applied_brightness: Option<device::HardwareWrite>,
    },
    SessionLock(status::SessionLock),
    SleepOnLock,
    WakeOnUnlock,
    DesktopChanged(BTreeSet<String>),
    CatalogChanged {
        device_id: myxstream_core::values::Id,
        ownership_revoked: bool,
        notified: bool,
    },
    FramesChanged,
    FrameSubscriber,
    #[cfg(test)]
    PluginOverride {
        device_id: myxstream_core::values::Id,
        reply: oneshot::Sender<Option<(myxstream_core::values::Id, myxstream_core::values::Id)>>,
    },
    #[cfg(test)]
    TestIdleBarrier {
        reply: oneshot::Sender<TestIdleState>,
    },
    #[cfg(test)]
    TestParkPass {
        entered: oneshot::Sender<()>,
        release: oneshot::Receiver<()>,
    },
    NavigateProfile {
        params: myxstream_ipc::dto::deck::profile::NavigateParams,
        reply: oneshot::Sender<Result<CommitResult, DeckError>>,
    },
    ReloadTheme(bool),
    SystemWake,
    SettingsUpdated {
        device_id: myxstream_core::values::Id,
        reply: oneshot::Sender<Result<(), DeckError>>,
    },
    /// A restore made `brightness` the device's brightness
    /// ([`RuntimeView::settings_restored`]).
    BrightnessRestored {
        device_id: myxstream_core::values::Id,
        brightness: u8,
    },
    Flash {
        device_id: myxstream_core::values::Id,
        revision: myxstream_ipc::types::Revision,
        reply: oneshot::Sender<Result<device::FlashResult, DeckError>>,
    },
    SetupPreviewSet {
        owner: u64,
        device_id: myxstream_core::values::Id,
        keys: Vec<(u8, myxstream_core::skin::Color)>,
        surfaces: SetupSurfaces,
        reply: oneshot::Sender<Result<(), DeckError>>,
    },
    SetupPreviewClear {
        owner: u64,
        device_id: myxstream_core::values::Id,
        reply: oneshot::Sender<Result<(), DeckError>>,
    },
    ConnectionClosed {
        owner: u64,
    },
    VirtualInput {
        owner: u64,
        params: device::VirtualInputParams,
        reply: oneshot::Sender<Result<device::VirtualInputResult, DeckError>>,
    },
    Capability {
        request: CapabilityRequest,
        reply: oneshot::Sender<Result<serde_json::Value, ActionError>>,
    },
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(super) use fixture_tests::{TestIdleState, TestRenderState};
