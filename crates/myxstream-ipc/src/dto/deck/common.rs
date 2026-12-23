//! deckd value types and DTOs that both the deck core and the plugin wire
//! use.
//!
//! | Item | Used by |
//! |---|---|
//! | [`DeviceId`], [`SlotKind`], [`SlotIndex`], [`SlotRef`], [`SlotRefInput`] | deck core everywhere; plugins `InspectorSession.slot`, `plugin.inspector.open`, `BundledProfile.installed`, `installProfile` |
//! | [`AuthoringHead`], [`ProfileDigest`] | deck core snapshot, `deck.authoring.changed`, `AuthoringResult`; plugins `plugin.package.installProfile` result |
//! | [`TriggerDescriptions`] | `LiveSlot.dial.triggers`; `PluginAction.encoder.triggerDescription` ("the same type") |
//! | [`SdkDeviceType`] | `BundleSource.deviceType`; `PackageReport.profiles[].deviceType` |
//! | [`BundledProfileName`], [`NonEmptyExternalText`] | `BundleSource.profileName`; `PackageReport.profiles[].name`; plugin "non-empty" `ExternalText` members |
//! | [`ContainerData`], [`ContainerDataInput`], [`Delays`], [`DelaysInput`], [`ContainerSlot`] | the `Control.container` wire form (deck core) |
//!
//! Requests refuse unknown members (`…Input` types); replies ignore them.
//! Reply members are always present.

use serde::{Deserialize, Serialize};

use crate::error::Reason;
use crate::types::{
    BoundedVec, Count, Digest, ExternalText, Id, Int, Patch, Revision, StoreFailure, ValueError,
    non_null, nullable, string_wire_type,
};

/// Profiles per collection.
pub const MAX_PROFILES: usize = 10;

/// A stored deck record that could not be admitted for use.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StoredIssue {
    /// The level at which the failure was contained.
    pub level: StoredIssueLevel,
    /// The failed check's reason token.
    pub reason: StoreFailure,
    /// Safe member names, ids and indexes locating the failure.
    pub path: StoredIssuePath,
}

/// A safe diagnostic path (at most 256 ASCII characters).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredIssuePath(String);

impl StoredIssuePath {
    /// Admits a path made of member names, ids and array indexes.
    ///
    /// # Errors
    ///
    /// A path exceeds the limit or contains an unsafe character.
    pub fn new(path: impl Into<String>) -> Result<Self, ValueError> {
        let path = path.into();
        if path.len() > 256 {
            return Err(ValueError::new(Reason::TooLong));
        }
        if path.is_empty()
            || !path
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-[]".contains(&byte))
        {
            return Err(ValueError::new(Reason::BadFormat));
        }
        Ok(Self(path))
    }

    /// The bounded path.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Fit a daemon-generated check path without omitting its diagnostic.
    #[must_use]
    pub fn shortened(path: &str) -> Self {
        let path: String = path
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || "._-[]".contains(ch) {
                    ch
                } else {
                    '_'
                }
            })
            .take(257)
            .collect();
        if path.len() > 256 {
            let prefix: String = path.chars().take(253).collect();
            return Self(format!("{prefix}..."));
        }
        if path.is_empty() {
            Self(String::from("unknown"))
        } else {
            Self(path)
        }
    }
}

string_wire_type!(StoredIssuePath);

/// Maximum number of detailed issues in one device row or store report.
pub const MAX_STORED_ISSUES: usize = 64;

/// Bounded diagnostics shared by status and configuration checks.
pub type StoredIssues = BoundedVec<StoredIssue, 0, MAX_STORED_ISSUES>;

/// Split the reported issues from the count of omitted details.
#[must_use]
pub fn cap_stored_issues(mut issues: Vec<StoredIssue>) -> (StoredIssues, Count) {
    let more = issues.len().saturating_sub(MAX_STORED_ISSUES);
    issues.truncate(MAX_STORED_ISSUES);
    (
        StoredIssues::new(issues).unwrap_or_default(),
        u64::try_from(more)
            .ok()
            .and_then(Count::new)
            .unwrap_or(Count::MAX),
    )
}

/// Where an invalid stored record was isolated.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StoredIssueLevel {
    /// An individual assignment, including a contained action.
    Control,
    /// An automatic profile rule.
    ContextRule,
    /// The automatic profile default.
    ContextDefault,
    /// One page of a profile.
    Page,
    /// One profile.
    Profile,
    /// One device record or settings file.
    Device,
    /// One deck's collection.
    Collection,
}

impl StoredIssueLevel {
    /// The level's plain display name.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Control => "control",
            Self::ContextRule => "context rule",
            Self::ContextDefault => "context default",
            Self::Page => "page",
            Self::Profile => "profile",
            Self::Device => "device",
            Self::Collection => "collection",
        }
    }
}

/// `DeviceId`: an `Id`, in practice the hyphenated lowercase
/// UUID `stable_id(["device", serial])` (`myxstream_core::ids::stable_id`).
/// Every device-addressed member uses it; nothing is addressed by serial.
/// Admission checks the `Id` grammar only: an id that names no
/// device is reported as not found by the daemon after decoding.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct DeviceId(Id);

impl DeviceId {
    /// The device id `id`.
    #[must_use]
    pub const fn new(id: Id) -> Self {
        Self(id)
    }

    /// The id, if `text` is an `Id`.
    ///
    /// # Errors
    ///
    /// Returns `too_short`, `too_long` or `bad_format`.
    pub fn parse(text: impl Into<String>) -> Result<Self, ValueError> {
        Id::new(text).map(Self).map_err(|fault| {
            ValueError::new(Reason::from_token(&fault.to_string()).unwrap_or(Reason::BadFormat))
        })
    }

    /// The id.
    #[must_use]
    pub const fn id(&self) -> &Id {
        &self.0
    }

    /// The id text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl std::fmt::Display for DeviceId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// `SlotKind`: `"key"` | `"dial"` |
/// `"infobar"`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotKind {
    /// A key (`Keypad` controller).
    Key,
    /// A dial (`Encoder` controller).
    Dial,
    /// The Neo Infobar (`Neo` controller), index 0, only on a deck whose
    /// descriptor has a window.
    Infobar,
}

/// `SlotIndex`: integer 0…255. The daemon refuses an index outside the
/// device geometry.
pub type SlotIndex = Int<0, 255>;

/// `SlotRef` in replies: the shared slot address
/// `{deviceId, kind, index}` (`ControlTestResult.slot`,
/// `InspectorSession.slot`).
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotRef {
    /// The device.
    pub device_id: DeviceId,
    /// Key or dial.
    pub kind: SlotKind,
    /// The slot index.
    pub index: SlotIndex,
}

/// `SlotRef` in requests (`deck.device.testControl`,
/// `plugin.inspector.open`): the same members, unknown members refused.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SlotRefInput {
    /// The device.
    pub device_id: DeviceId,
    /// Key or dial.
    pub kind: SlotKind,
    /// The slot index.
    pub index: SlotIndex,
}

impl From<SlotRefInput> for SlotRef {
    fn from(input: SlotRefInput) -> Self {
        Self {
            device_id: input.device_id,
            kind: input.kind,
            index: input.index,
        }
    }
}

impl From<SlotRef> for SlotRefInput {
    fn from(slot: SlotRef) -> Self {
        Self {
            device_id: slot.device_id,
            kind: slot.kind,
            index: slot.index,
        }
    }
}

/// The Elgato SDK device type of a bundled profile, `Int(0…13)`
/// (`BundleSource.deviceType`).
pub type SdkDeviceType = Int<0, 13>;

/// `ExternalText(N)` that is also non-empty (the "non-empty" members of
/// `BundleSource.profileName`).
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct NonEmptyExternalText<const N: usize>(ExternalText<N>);

impl<const N: usize> NonEmptyExternalText<N> {
    /// The text, if it is non-empty `ExternalText(N)`.
    ///
    /// # Errors
    ///
    /// Returns `too_short` for `""`, otherwise `ExternalText`'s reason.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueError> {
        let text = ExternalText::new(text)?;
        if text.as_str().is_empty() {
            return Err(ValueError::new(Reason::TooShort));
        }
        Ok(Self(text))
    }

    /// The text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

string_wire_type!(NonEmptyExternalText<const N: usize>);

/// A bundled profile's name as the package declares it: non-empty
/// `ExternalText(512)` (`BundleSource.profileName`,
/// `profiles[].name`).
pub type BundledProfileName = NonEmptyExternalText<512>;

/// Plugin trigger descriptions, `{rotate?, push?, touch?, longTouch?:
/// ExternalText(256)}` (`LiveSlot.dial.triggers`;
/// `PluginAction.encoder.triggerDescription`). Each member is
/// optional: absent when the plugin gave none (or, for a live slot, when the
/// value failed normalisation); never `null`.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerDescriptions {
    /// What rotating does.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub rotate: Option<ExternalText<256>>,
    /// What pushing does.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub push: Option<ExternalText<256>>,
    /// What touching does.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub touch: Option<ExternalText<256>>,
    /// What a long touch does.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub long_touch: Option<ExternalText<256>>,
}

/// One profile of an [`AuthoringHead`]: its id and the `canonical_digest`
/// of its complete `ProfileState`, session included.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct ProfileDigest {
    /// The profile.
    pub id: Id,
    /// The digest of its `ProfileState`.
    pub digest: Digest,
}

/// `AuthoringHead`: the structural entity of topic
/// `deck.authoring`, also returned by `AuthoringResult.head` and
/// `plugin.package.installProfile`. A client fetches the
/// profiles whose digest changed with `deck.authoring.get`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoringHead {
    /// The key.
    pub device_id: DeviceId,
    /// The deck configuration CAS revision.
    pub catalog_revision: Revision,
    /// Whether a collection exists.
    pub prepared: bool,
    /// The selected profile.
    #[serde(deserialize_with = "nullable")]
    pub selected_profile_id: Option<Id>,
    /// The live profile.
    #[serde(deserialize_with = "nullable")]
    pub live_profile_id: Option<Id>,
    /// The live page of the live profile.
    #[serde(deserialize_with = "nullable")]
    pub live_page_id: Option<Id>,
    /// `canonical_digest` of the `ContextPolicy`; null when not prepared.
    #[serde(deserialize_with = "nullable")]
    pub context_digest: Option<Digest>,
    /// Every profile, in `profileOrder` (≤ 10).
    pub profiles: BoundedVec<ProfileDigest, 0, MAX_PROFILES>,
}

/// A step delay in milliseconds, `Int(0…1000)`.
pub type DelayMs = Int<0, 1000>;

/// The delay a container step runs with when `delays` is not set, and the
/// default of an omitted inner `delays` member.
pub const DEFAULT_DELAY_MS: i64 = 100;

/// A Multi Action Switch branch, `0 | 1` ("First press", "Second press").
pub type SwitchList = Int<0, 1>;
/// A contained action's set-state index; absence means Toggle.
pub type SetState = Int<0, 15>;

/// The container slot a Key Logic or Action Trigger child fills
/// (`snake_case`).
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerSlot {
    /// Key Logic single press.
    Single,
    /// Key Logic double press.
    Double,
    /// Key Logic hold.
    Hold,
    /// Action Trigger counter-clockwise rotation.
    RotateCcw,
    /// Action Trigger press.
    Press,
    /// Action Trigger clockwise rotation.
    RotateCw,
}

/// `delays` in replies: both members present.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Delays {
    /// Press to release, in milliseconds.
    pub press_release_ms: DelayMs,
    /// After the step, in milliseconds.
    pub after_ms: DelayMs,
}

/// `delays` in requests: each member optional (default 100), no other
/// member.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DelaysInput {
    /// Press to release, in milliseconds; absent is 100.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub press_release_ms: Option<DelayMs>,
    /// After the step, in milliseconds; absent is 100.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub after_ms: Option<DelayMs>,
}

/// The default as a typed value; in range by the compile-time check below.
const DEFAULT_DELAY: Option<DelayMs> = DelayMs::new(DEFAULT_DELAY_MS);
const _: () = assert!(DEFAULT_DELAY.is_some(), "the default delay is in range");

impl DelaysInput {
    /// The delays with the defaults applied (always `Some`).
    fn resolve(self) -> Option<Delays> {
        let press_release_ms = self.press_release_ms.or(DEFAULT_DELAY)?;
        let after_ms = self.after_ms.or(DEFAULT_DELAY)?;
        Some(Delays {
            press_release_ms,
            after_ms,
        })
    }
}

impl From<Delays> for DelaysInput {
    fn from(delays: Delays) -> Self {
        Self {
            press_release_ms: Some(delays.press_release_ms),
            after_ms: Some(delays.after_ms),
        }
    }
}

/// `ContainerData` in replies: what the parent container
/// owns about a container child. Sent as `null` on a control that is not a
/// container child and on a child whose parent owns nothing; otherwise all
/// three members are present, each `null` when the parent does not own it
/// (or, for `delays`, when not set). The daemon checks whether a control is
/// a valid container child and validates its action settings.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerData {
    /// Multi Action and Multi Action Switch step delays; null when not set.
    #[serde(deserialize_with = "nullable")]
    pub delays: Option<Delays>,
    /// The Multi Action Switch branch; null elsewhere.
    #[serde(deserialize_with = "nullable")]
    pub list: Option<SwitchList>,
    /// The Key Logic or Action Trigger slot; null elsewhere.
    #[serde(deserialize_with = "nullable")]
    pub slot: Option<ContainerSlot>,
    /// The named state the child is run to; null means Toggle.
    #[serde(deserialize_with = "nullable")]
    pub state: Option<SetState>,
}

/// `ContainerData` in requests (`ControlSpec`): every member
/// accepts `null` or absence, both meaning "not owned / not set"; unknown
/// members are refused. A received reply value echoed back is admissible
/// (`From<ContainerData>`).
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContainerDataInput {
    /// Step delays.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub delays: Patch<DelaysInput>,
    /// The Multi Action Switch branch.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub list: Patch<SwitchList>,
    /// The Key Logic or Action Trigger slot.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub slot: Patch<ContainerSlot>,
    /// The named state the child is run to; null or absence means Toggle.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub state: Patch<SetState>,
}

/// `null` and absence mean the same here.
fn set<T: Copy>(patch: &Patch<T>) -> Option<T> {
    match patch {
        Patch::Set(value) => Some(*value),
        Patch::Absent | Patch::Clear => None,
    }
}

impl ContainerDataInput {
    /// `delays` with the defaults applied, or `None` when not set.
    #[must_use]
    pub fn delays(&self) -> Option<Delays> {
        set(&self.delays).and_then(DelaysInput::resolve)
    }

    /// `list`, or `None` when not given.
    #[must_use]
    pub fn list(&self) -> Option<SwitchList> {
        set(&self.list)
    }

    /// `slot`, or `None` when omitted (`container_required` where the
    /// parent requires one).
    #[must_use]
    pub fn slot(&self) -> Option<ContainerSlot> {
        set(&self.slot)
    }

    /// `state`, or `None` for Toggle.
    #[must_use]
    pub fn state(&self) -> Option<SetState> {
        set(&self.state)
    }
}

fn patch<T>(value: Option<T>) -> Patch<T> {
    value.map_or(Patch::Clear, Patch::Set)
}

impl From<ContainerData> for ContainerDataInput {
    fn from(data: ContainerData) -> Self {
        Self {
            delays: patch(data.delays.map(DelaysInput::from)),
            list: patch(data.list),
            slot: patch(data.slot),
            state: patch(data.state),
        }
    }
}

#[cfg(test)]
mod tests;
