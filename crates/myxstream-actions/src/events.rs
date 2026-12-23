//! Provider lifecycle/input events and runtime output commands.

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ActionId, ContextId, Controller, DeviceId, Settings, presentation::MemberState};

/// A physical control location on a device.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlPosition {
    pub column: u16,
    pub row: u16,
}

/// A deployed control's stored location.
///
/// Providers that retain background work use this identity to distinguish a
/// hidden control from a moved or replaced one. Authoring previews have no
/// deployment identity.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeploymentIdentity {
    pub profile: String,
    pub page: String,
    pub kind: String,
    pub index: u16,
    /// The provider session that owns this deployment, when applicable.
    #[serde(skip)]
    pub provider_generation: Option<u64>,
    /// The installed package version for an SDK dial deployment.
    #[serde(skip)]
    pub package_version: Option<String>,
    /// The dial layout deckd has already restored for this appearance.
    #[serde(skip)]
    pub retained_feedback: Option<RetainedFeedbackLayout>,
}

/// The stored identity captured by a provider when a control appears.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlSettingsTarget {
    pub device: DeviceId,
    pub profile: String,
    pub control: ContextId,
    pub action: ActionId,
}

/// A retained dial layout and its admitted package document, if custom.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetainedFeedbackLayout {
    pub reference: String,
    pub document: Option<String>,
    pub package_version: Option<String>,
}

/// Device facts needed by a provider when a device becomes available.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub id: DeviceId,
    /// The device's serial for providers that expose it on their wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    pub name: String,
    pub columns: u16,
    pub rows: u16,
    pub kind: DeviceType,
    /// Width in pixels of one physical touch-strip segment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub touch_segment_width: Option<u16>,
}

/// Provider-facing device family; adapters own protocol-specific numbers.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceType {
    Original,
    Mini,
    Xl,
    Pedal,
    Plus,
    Neo,
    Studio,
    PlusXl,
    /// An on-screen key grid.
    Virtual,
    Unknown,
}

/// The immutable identity and initial mutable state bound to a context.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextBinding {
    /// Persisted package/action identity.
    pub action: ActionId,
    /// Physical control family.
    pub controller: Controller,
    /// Device hosting the context.
    pub device: DeviceId,
    /// Physical control coordinates.
    pub position: ControlPosition,
    /// Stored profile, page and slot identity for a live deployment.
    /// Runtime-only: it is deliberately absent from the provider wire form.
    #[serde(skip)]
    pub deployment: Option<Box<DeploymentIdentity>>,
    /// Initial provider-owned settings.
    pub settings: Settings,
    /// Initial action resources, when the provider has a resource store.
    pub resources: Settings,
    /// Presented key state; absent for controllers without discrete states.
    pub state: Option<u16>,
    /// Whether the context is currently executing inside a multi-action.
    pub is_in_multi_action: bool,
    /// The provider-owned controls the context's control holds:
    /// container children, gesture actions and dial-bank members. Empty for
    /// a plain control and for every SDK context (a plugin action has none).
    /// Boxed: it is empty for almost every context.
    #[serde(default)]
    pub composition: Box<Composition>,
}

/// The controls a context's control holds, in their
/// stored order. Only a provider that declares containers reads them (the
/// built-in provider); the runtime passes them through unchanged.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Composition {
    /// Container children (`children`).
    #[serde(default)]
    pub children: Vec<ChildBinding>,
    /// The Double press gesture's action control (`gestures.double_press`,
    /// `kind: action`); a choice gesture is already applied to `settings`.
    #[serde(default)]
    pub double_press: Option<ChildBinding>,
    /// The Hold gesture's action control (`gestures.hold`, `kind: action`).
    #[serde(default)]
    pub hold: Option<ChildBinding>,
    /// Dial-bank members (`dial_bank.members`). The selection is runtime
    /// only and starts at the first member on a fresh deployment.
    #[serde(default)]
    pub bank: Vec<ChildBinding>,
}

/// One control held by a context's control.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildBinding {
    /// The child's persisted control id.
    pub id: String,
    /// Persisted package/action identity.
    pub action: ActionId,
    /// Whether the provider registry currently admits this child action.
    /// A false foreign child is retained as an unavailable stored step.
    #[serde(default)]
    pub available: bool,
    /// The child's controller.
    pub controller: Controller,
    /// The child's provider-owned settings.
    pub settings: Settings,
    /// What the parent owns about the child (`container`, stored form);
    /// empty when absent.
    #[serde(default)]
    pub container: Settings,
    /// The child's first-state title; empty when untitled.
    #[serde(default)]
    pub title: String,
    /// The child's authored states. Dial Stack selects the same state it
    /// uses for the member's native face.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<MemberState>,
}

/// One point on a touch-strip surface.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TouchPoint {
    pub x: u16,
    pub y: u16,
}

/// Events delivered by the action runtime to a provider.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "type", content = "payload", rename_all = "camelCase")]
pub enum InputEvent {
    WillAppear(ContextBinding),
    /// The binding is still stored but is no longer shown. Providers may
    /// retain only state covered by their declared context-memory scope.
    WillHide,
    WillDisappear,
    /// Complete set of still-stored bindings for one provider's retained
    /// contexts. An absent or changed binding has been edited, moved,
    /// replaced or deleted and must be fenced.
    StoredContextsChanged(Vec<StoredContextBinding>),
    KeyDown,
    KeyUp,
    /// A contained two-state key press with an explicit desired state.
    KeyDownSetState {
        state: u16,
    },
    /// A contained two-state key release with an explicit desired state.
    KeyUpSetState {
        state: u16,
    },
    KeyHold,
    KeyDoublePress,
    DialDown,
    DialUp,
    DialRotate {
        ticks: i16,
        pressed: bool,
    },
    TouchTap {
        position: TouchPoint,
    },
    TouchLong {
        position: TouchPoint,
    },
    TitleParametersChanged(Value),
    SettingsChanged(Settings),
    /// Result of an ordered provider write for this deployment.
    ControlSettingsStored {
        write_id: u64,
        stored: bool,
    },
    GlobalSettingsReceived(Settings),
    ResourcesReceived {
        resources: Settings,
        request_id: Option<String>,
    },
    PropertyInspectorAppeared,
    PropertyInspectorDisappeared,
    FromPropertyInspector(Value),
    DeviceConnected(DeviceInfo),
    DeviceDisconnected {
        device: DeviceId,
    },
    ContextChanged(Value),
    SystemWake,
}

/// One still-stored context whose provider requested retained background
/// memory.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredContextBinding {
    pub context: crate::ContextId,
    pub binding: ContextBinding,
}

/// Destination of a provider's title or image update.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DisplayTarget {
    #[default]
    Both,
    Hardware,
    Software,
}

/// Commands emitted by either an in-process or SDK provider.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "type", content = "payload", rename_all = "camelCase")]
pub enum OutputCommand {
    SetImage {
        image: Option<String>,
        state: Option<u16>,
        #[serde(default)]
        target: DisplayTarget,
        /// Installed package content root for a package-relative image. This is
        /// internal provider/runtime metadata, never plugin-controlled wire.
        package_root: PathBuf,
    },
    SetTitle {
        title: Option<String>,
        state: Option<u16>,
        #[serde(default)]
        target: DisplayTarget,
    },
    SetState(u16),
    SetFeedback {
        values: Settings,
        /// Installed package content root for pixmap values.
        package_root: PathBuf,
    },
    SetFeedbackLayout {
        reference: String,
        /// A validated custom layout document; built-ins carry `None`.
        document: Option<String>,
        /// Whether the SDK is establishing the manifest default on appearance.
        initial: bool,
        /// Installed package content root for pixmap values.
        package_root: PathBuf,
    },
    ShowOk,
    ShowAlert,
    SetSettings {
        target: ControlSettingsTarget,
        write_id: u64,
        settings: Settings,
    },
    GetSettings,
    SetGlobalSettings(Settings),
    GetGlobalSettings,
    SetResources {
        target: ControlSettingsTarget,
        write_id: u64,
        resources: Settings,
    },
    GetResources {
        request_id: Option<String>,
    },
    OpenUrl(String),
    Navigate(NavigationTarget),
    SwitchProfile {
        /// Installation that owns the bundled profile and transient stack.
        installation: String,
        device: Option<DeviceId>,
        profile: Option<String>,
        page: Option<u32>,
    },
    SetTriggerDescription {
        trigger: Trigger,
        description: String,
    },
    ToPropertyInspector(Value),
    Log(String),
    /// A native provider's whole slot presentation. Native transport only:
    /// no SDK message maps to it.
    Present(Box<crate::presentation::NativePresentation>),
}

/// A provider command addressed to one appeared context.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCommand {
    pub context: ContextId,
    pub command: OutputCommand,
    /// Keeps the SDK session's picture bytes charged through deferred decoding.
    #[serde(skip)]
    pub picture_budget: PictureBudget,
}

/// Transport bookkeeping for a picture command. Clones share the same charge.
#[derive(Clone, Default)]
pub struct PictureBudget(Option<Arc<dyn Send + Sync>>);

impl PictureBudget {
    /// Release the charge when the final command or decoder releases it.
    pub fn hold(permit: impl Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(permit)))
    }
}

impl std::fmt::Debug for PictureBudget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("PictureBudget")
            .field(&self.0.is_some())
            .finish()
    }
}

impl PartialEq for PictureBudget {
    fn eq(&self, _other: &Self) -> bool {
        // Accounting does not change the meaning or wire value of a command.
        true
    }
}

/// Provider-requested navigation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum NavigationTarget {
    PreviousPage,
    NextPage,
    Page(String),
    Back,
}

/// A dial/touch trigger whose display description may be changed.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Trigger {
    Rotate,
    Push,
    Touch,
    LongTouch,
}
