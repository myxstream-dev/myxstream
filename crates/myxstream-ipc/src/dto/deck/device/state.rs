//! Device status, deployment, context decisions and diagnostics.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::super::common::{DeviceId, SlotKind, SlotRef};
use super::super::tagged::{self, Tagged};
use super::super::values::{
    DescriptorId, IdentifyToken, ModelName, Percent, Serial, Usb, checked, ensure,
};
use super::{ArtworkClass, DeviceSettings};
use crate::codec::reject;
use crate::error::Reason;
use crate::types::{
    ActionUuid, BoundedVec, Count, ExternalText, Id, Int, Name, Revision, Sentence, Timestamp,
    UniqueVec, ValueError, non_null, nullable,
};

/// `DisplayStatus.state`: the first match in this order.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayState {
    /// Not attached.
    Offline,
    /// Soft-slept.
    Sleeping,
    /// Showing the screensaver.
    Screensaver,
    /// Nothing live.
    Unconfigured,
    /// Showing the live page.
    Awake,
}

/// The members of a [`DisplayStatus`].
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayStatusParts {
    /// The display state.
    pub state: DisplayState,
    /// The brightness applied now: 0 while sleeping; `null` when offline or
    /// non-visual.
    #[serde(deserialize_with = "nullable")]
    pub hardware_brightness: Option<Percent>,
    /// Slept because the desktop locked.
    pub lock_slept: bool,
}

fn check_display(parts: &DisplayStatusParts) -> Result<(), ValueError> {
    let applied = parts.hardware_brightness.map(Percent::get);
    ensure(match parts.state {
        DisplayState::Offline => applied.is_none(),
        DisplayState::Sleeping => matches!(applied, None | Some(0)),
        _ => true,
    })
}

checked! {
    /// A device's display (`DisplayStatus`): no brightness while
    /// offline; 0 (or none on a non-visual deck) while sleeping.
    #[derive(Copy, Eq)]
    pub struct DisplayStatus(DisplayStatusParts) = check_display;
}

/// `Deployment.status`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentStatus {
    /// A display update failed.
    Error,
    /// Waiting for a held control's release.
    Pending,
    /// Nothing live.
    Unconfigured,
    /// The device is offline.
    Offline,
    /// Submitted to the hardware.
    Submitted,
}

/// `Deployment.detail`: one of the listed fixed sentences,
/// each belonging to one status.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DeploymentDetail {
    /// `error`.
    DisplayFailed,
    /// `pending`.
    ReleaseToApply,
    /// `unconfigured`.
    NothingLive,
    /// `offline`.
    SavedOffline,
    /// `submitted`.
    Submitted,
}

impl DeploymentDetail {
    /// Every detail.
    pub const ALL: [Self; 5] = [
        Self::DisplayFailed,
        Self::ReleaseToApply,
        Self::NothingLive,
        Self::SavedOffline,
        Self::Submitted,
    ];

    /// The sentence.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DisplayFailed => "Display update failed; published controls remain selected",
            Self::ReleaseToApply => "Release the changed control to apply this layout",
            Self::NothingLive => "No profile is live on this deck",
            Self::SavedOffline => "Published layout saved; device is offline",
            Self::Submitted => "Published controls active; display updates submitted",
        }
    }

    /// The status the sentence belongs to.
    #[must_use]
    pub const fn status(self) -> DeploymentStatus {
        match self {
            Self::DisplayFailed => DeploymentStatus::Error,
            Self::ReleaseToApply => DeploymentStatus::Pending,
            Self::NothingLive => DeploymentStatus::Unconfigured,
            Self::SavedOffline => DeploymentStatus::Offline,
            Self::Submitted => DeploymentStatus::Submitted,
        }
    }
}

impl Serialize for DeploymentDetail {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for DeploymentDetail {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = Sentence::deserialize(deserializer)?;
        Self::ALL
            .into_iter()
            .find(|detail| detail.as_str() == text.as_str())
            .ok_or_else(|| reject(Reason::UnknownValue))
    }
}

/// Who chose the deployed profile.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionSource {
    /// The durable user selection or a context fallback.
    User,
    /// An Autoswitch rule or the enabled default policy.
    Autoswitch,
    /// A plugin `switchToProfile` override.
    Plugin,
}

/// The members of a [`Deployment`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeploymentParts {
    /// The deployment status.
    pub status: DeploymentStatus,
    /// The status sentence.
    pub detail: DeploymentDetail,
    /// The profile the hardware shows.
    #[serde(deserialize_with = "nullable")]
    pub profile_id: Option<Id>,
    /// The page the hardware shows.
    #[serde(deserialize_with = "nullable")]
    pub page_id: Option<Id>,
    /// The deployed profile's committed revision.
    #[serde(deserialize_with = "nullable")]
    pub published_revision: Option<Revision>,
    /// The profile the policy wants deployed.
    #[serde(deserialize_with = "nullable")]
    pub desired_profile_id: Option<Id>,
    /// The page the policy wants deployed.
    #[serde(deserialize_with = "nullable")]
    pub desired_page_id: Option<Id>,
    /// Who chose it.
    pub selection_source: SelectionSource,
}

fn check_deployment(parts: &DeploymentParts) -> Result<(), ValueError> {
    ensure(parts.detail.status() == parts.status)
}

checked! {
    /// What a device shows (`Deployment`): `detail` is
    /// one of its status's sentences.
    #[derive(Eq)]
    pub struct Deployment(DeploymentParts) = check_deployment;
}

/// `ContextDecision.mode`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextMode {
    /// The policy is disabled.
    Disabled,
    /// The desktop context is unavailable.
    Unavailable,
    /// myXstream is focused.
    #[serde(rename = "self")]
    SelfFocused,
    /// Equal-priority rules disagree.
    Conflict,
    /// A rule matched.
    Rule,
    /// No rule matched.
    Default,
}

/// Desktop-context text, normalised on admission (`""` when unavailable).
pub type ContextText = ExternalText<256>;

/// The members of a [`ContextTransition`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextTransitionParts {
    /// When it happened.
    pub at: Timestamp,
    /// The mode decided.
    pub mode: ContextMode,
    /// The profile decided.
    #[serde(deserialize_with = "nullable")]
    pub profile_id: Option<Id>,
    /// The rule, with `mode: "rule"`.
    #[serde(deserialize_with = "nullable")]
    pub rule_id: Option<Id>,
    /// The focused class.
    pub application_class: ContextText,
    /// The focused workspace.
    pub workspace: ContextText,
}

fn check_transition(parts: &ContextTransitionParts) -> Result<(), ValueError> {
    ensure((parts.mode == ContextMode::Rule) == parts.rule_id.is_some())
}

checked! {
    /// One recent context decision: `ruleId` exactly with `mode: "rule"`.
    #[derive(Eq)]
    pub struct ContextTransition(ContextTransitionParts) = check_transition;
}

/// Recent focus decisions in the explicit context read, oldest first.
pub type ContextTransitions = crate::types::BoundedVec<ContextTransition, 0, 10>;

/// The members of a [`ContextDecision`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextDecisionParts {
    /// The policy's `enabled`.
    pub enabled: bool,
    /// Whether the desktop context source is readable.
    pub available: bool,
    /// The decision's mode.
    pub mode: ContextMode,
    /// The profile decided.
    #[serde(deserialize_with = "nullable")]
    pub effective_profile_id: Option<Id>,
    /// The rule, with `mode: "rule"`.
    #[serde(deserialize_with = "nullable")]
    pub rule_id: Option<Id>,
    /// The disagreeing rules, with `mode: "conflict"` (≤ 128).
    pub conflict_rule_ids: UniqueVec<Id, 0, 128>,
    /// The focused window's class.
    pub application_class: ContextText,
    /// The focused workspace.
    pub workspace: ContextText,
    /// With self focus, the still-configured rule from the preceding decision.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_rule_id: Option<Id>,
}

fn check_decision(parts: &ContextDecisionParts) -> Result<(), ValueError> {
    ensure(
        (parts.mode == ContextMode::Rule) == parts.rule_id.is_some()
            && (parts.mode == ContextMode::Conflict
                || parts.conflict_rule_ids.as_slice().is_empty())
            && (parts.mode == ContextMode::SelfFocused || parts.last_rule_id.is_none()),
    )
}

checked! {
    /// A device's context decision (`ContextDecision`):
    /// `ruleId` exactly with `mode: "rule"`; conflicting rules only with
    /// `mode: "conflict"`. Clients render the reason from `mode`.
    #[derive(Eq)]
    pub struct ContextDecision(ContextDecisionParts) = check_decision;
}

/// The explicit per-device Autoswitch read.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextResult {
    /// The stream revision of the observation.
    pub revision: Revision,
    /// The observed device.
    pub device_id: DeviceId,
    /// Current decision, with empty focus fields when the policy is disabled.
    pub decision: ContextDecision,
    /// History, empty when the policy is disabled.
    pub transitions: ContextTransitions,
}

/// `{state: "idle"}`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct IdleIdentify {}

/// `{state: "armed", token, expiresAt}`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArmedIdentify {
    /// The daemon-wide token.
    pub token: IdentifyToken,
    /// When it returns to idle.
    pub expires_at: Timestamp,
}

/// `{state: "captured", token, kind, index, profileId, pageId, capturedAt}`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturedIdentify {
    /// The token that captured.
    pub token: IdentifyToken,
    /// The captured slot kind.
    pub kind: SlotKind,
    /// The captured slot index.
    pub index: Count,
    /// The profile deployed then.
    #[serde(deserialize_with = "nullable")]
    pub profile_id: Option<Id>,
    /// The page deployed then.
    #[serde(deserialize_with = "nullable")]
    pub page_id: Option<Id>,
    /// When it was captured.
    pub captured_at: Timestamp,
}

/// A device's identify state (`IdentifyState`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum IdentifyState {
    /// Nothing armed.
    Idle(IdleIdentify),
    /// Armed until `expiresAt`.
    Armed(ArmedIdentify),
    /// Captured until cancelled or re-armed.
    Captured(CapturedIdentify),
}

/// The `state` of an [`IdentifyState`].
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum IdentifyStateName {
    /// `idle`.
    Idle,
    /// `armed`.
    Armed,
    /// `captured`.
    Captured,
}

impl Tagged for IdentifyState {
    const TAG: &'static str = "state";
    const MEMBERS: &'static [&'static str] = &[
        "token",
        "expiresAt",
        "kind",
        "index",
        "profileId",
        "pageId",
        "capturedAt",
    ];
    const STRICT: bool = false;
    type Tag = IdentifyStateName;

    fn decode<'de, A: serde::de::MapAccess<'de>>(
        tag: IdentifyStateName,
        rest: A,
    ) -> Result<Self, A::Error> {
        match tag {
            IdentifyStateName::Idle => tagged::variant(rest).map(Self::Idle),
            IdentifyStateName::Armed => tagged::variant(rest).map(Self::Armed),
            IdentifyStateName::Captured => tagged::variant(rest).map(Self::Captured),
        }
    }
}

impl<'de> Deserialize<'de> for IdentifyState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        tagged::deserialize(deserializer)
    }
}

/// A device's geometry and display capabilities, from the registry.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// Key columns.
    pub key_columns: Count,
    /// Key rows.
    pub key_rows: Count,
    /// Keys.
    pub key_count: Count,
    /// Key face width in pixels.
    pub key_width: Count,
    /// Key face height in pixels.
    pub key_height: Count,
    /// Dials.
    pub dial_count: Count,
    /// Whether it has a touch strip.
    pub touch_strip: bool,
    /// Whether it has a display.
    pub visual: bool,
    /// The artwork class.
    pub artwork_class: ArtworkClass,
}

/// `DeviceState.renderError`: one of the two listed sentences.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RenderError {
    /// A device update failed.
    UpdateFailed,
    /// The display queue is busy.
    QueueBusy,
}

impl RenderError {
    /// Both sentences.
    pub const ALL: [Self; 2] = [Self::UpdateFailed, Self::QueueBusy];

    /// The sentence.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UpdateFailed => "Device update failed; reload the profile or reconnect",
            Self::QueueBusy => "Display queue busy; reload the profile or reconnect",
        }
    }
}

impl Serialize for RenderError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for RenderError {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = Sentence::deserialize(deserializer)?;
        Self::ALL
            .into_iter()
            .find(|error| error.as_str() == text.as_str())
            .ok_or_else(|| reject(Reason::UnknownValue))
    }
}

/// The firmware string read at open, normalised on admission.
pub type Firmware = ExternalText<64>;

/// Stable wash palette slot assigned by deckd while a deck is unconfigured.
pub type WashSlot = Int<0, 3>;

/// Inputs to the shared unconfigured-wash admission rule.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the shared predicate names the four independent wire facts it must validate"
)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UnconfiguredWashEligibility {
    /// Whether the device has an active transport.
    pub connected: bool,
    /// Whether deckd recognises the descriptor.
    pub supported: bool,
    /// Whether this is a synthetic rather than physical device.
    pub is_virtual: bool,
    /// Whether a collection has prepared the device.
    pub prepared: bool,
}

impl UnconfiguredWashEligibility {
    /// Whether a device inventory row may carry the unconfigured wash fields.
    /// Deckd uses this same predicate before allocating a slot.
    #[must_use]
    pub const fn accepts(self) -> bool {
        self.connected && self.supported && !self.prepared
    }
}

/// The members of a [`DeviceState`].
#[expect(
    clippy::struct_excessive_bools,
    reason = "a wire DTO: the booleans are the members the wire defines"
)]
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceStateParts {
    /// Invalid stored records belonging to this deck.
    #[serde(default, skip_serializing_if = "BoundedVec::is_empty")]
    pub stored_issues: super::super::common::StoredIssues,
    /// Additional issues beyond the displayed limit.
    #[serde(default, skip_serializing_if = "Count::is_zero")]
    pub more_stored_issues: Count,
    /// A retained collection without a matching hardware record.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub orphaned_collection: bool,
    /// The device.
    pub device_id: DeviceId,
    /// Its serial (reported, never an address).
    pub serial: Serial,
    /// Its registry descriptor.
    pub descriptor_id: DescriptorId,
    /// False for unsupported hardware (zero geometry, no authoring).
    pub supported: bool,
    /// A virtual preview.
    #[serde(rename = "virtual")]
    pub is_virtual: bool,
    /// Attached now.
    pub connected: bool,
    /// The connection generation.
    pub generation: Count,
    /// When this session last saw it attached.
    #[serde(deserialize_with = "nullable")]
    pub last_seen_at: Option<Timestamp>,
    /// The descriptor name, or "Unsupported Stream Deck".
    pub model: ModelName,
    /// USB ids; `null` for virtual previews.
    #[serde(deserialize_with = "nullable")]
    pub usb: Option<Usb>,
    /// The firmware string, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub firmware: Option<Firmware>,
    /// The effective name.
    pub name: Name,
    /// Geometry and display capabilities.
    pub capabilities: Capabilities,
    /// The device's settings.
    pub settings: DeviceSettings,
    /// The display.
    pub display: DisplayStatus,
    /// Whether a collection exists.
    pub prepared: bool,
    /// The deckd-owned unconfigured wash slot, or `null` otherwise.
    #[serde(deserialize_with = "nullable")]
    pub wash_slot: Option<WashSlot>,
    /// The deckd-owned wall-clock epoch used to phase-lock wash surfaces.
    #[serde(deserialize_with = "nullable")]
    pub wash_epoch: Option<Timestamp>,
    /// The live profile.
    #[serde(deserialize_with = "nullable")]
    pub live_profile_id: Option<Id>,
    /// The live page.
    #[serde(deserialize_with = "nullable")]
    pub live_page_id: Option<Id>,
    /// What the hardware shows.
    pub deployment: Deployment,
    /// The context decision.
    pub context: ContextDecision,
    /// The identify state.
    pub identify: IdentifyState,
    /// A rendering failure, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub render_error: Option<RenderError>,
}

fn check_device(parts: &DeviceStateParts) -> Result<(), ValueError> {
    ensure(
        (parts.more_stored_issues.is_zero()
            || parts.stored_issues.as_slice().len() == super::super::common::MAX_STORED_ISSUES)
            && (!parts.orphaned_collection
                || (!parts.prepared && !parts.connected && !parts.supported))
            && parts.live_profile_id.is_some() == parts.live_page_id.is_some()
            && (parts.prepared || parts.live_profile_id.is_none())
            && (!parts.is_virtual || (parts.usb.is_none() && parts.serial.is_virtual()))
            && (parts.wash_slot.is_some() == parts.wash_epoch.is_some())
            && parts.wash_slot.is_none_or(|_| {
                UnconfiguredWashEligibility {
                    connected: parts.connected,
                    supported: parts.supported,
                    is_virtual: parts.is_virtual,
                    prepared: parts.prepared,
                }
                .accepts()
            }),
    )
}

checked! {
    /// One known device (`DeviceState`; ≤ 52,155 B): the live
    /// profile and page are both null or both set, only on a prepared
    /// device; a virtual deck has no USB ids and a virtual serial (a UUID,
    /// or `virtual_` and 32 hex digits).
    #[derive(Eq)]
    pub struct DeviceState(DeviceStateParts) = check_device;
}

/// The outcome of a control test.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TestOutcome {
    /// The effect happened and was confirmed.
    Confirmed,
    /// The action was simulated.
    Simulated,
}

/// The members of a [`ControlTestResult`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlTestResultParts {
    /// The stream revision.
    pub revision: Revision,
    /// The tested slot.
    pub slot: SlotRef,
    /// Its profile.
    pub profile_id: Id,
    /// Its page.
    pub page_id: Id,
    /// The `catalogRevision` tested.
    pub catalog_revision: Revision,
    /// The tested action.
    pub action_uuid: ActionUuid,
    /// Confirmed or simulated.
    pub outcome: TestOutcome,
    /// Whether live audio or the desktop changed.
    pub changed_external_state: bool,
    /// The test sentence.
    pub summary: Sentence,
    /// When the test finished.
    pub completed_at: Timestamp,
}

fn check_test_result(parts: &ControlTestResultParts) -> Result<(), ValueError> {
    ensure(parts.outcome == TestOutcome::Confirmed || !parts.changed_external_state)
}

checked! {
    /// `deck.device.testControl` result (`ControlTestResult`): a
    /// simulated test changes no external state.
    #[derive(Eq)]
    pub struct ControlTestResult(ControlTestResultParts) = check_test_result;
}
