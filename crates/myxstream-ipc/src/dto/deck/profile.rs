//! Namespace `deck.profile`: profiles, selection, navigation
//! and context rules, and the `RemovalPreview`.
//!
//! Every mutation replies with [`AuthoringResult`] and requires a prepared
//! collection. Unless stated otherwise, the daemon checks `expectedRevision` first.

use serde::{Deserialize, Deserializer, Serialize};

use super::authoring::{AuthoringResult, ContextRuleInput, ContextRuleSpec};
use super::common::DeviceId;
use super::values::{checked, ensure};
use crate::codec::reject_item;
use crate::dto::audio::method;
use crate::dto::audio::target::ControlTargetInput;
use crate::error::Reason;
use crate::types::{
    BoundedVec, Count, Digest, Id, Int, Name, Revision, UniqueVec, ValueError, non_null, nullable,
};

/// `deck.profile.create` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// The new profile's name must be unique.
    pub name: Name,
    /// Make it live and selected; absent is false (the first profile always
    /// goes live).
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub activate: Option<bool>,
}

/// One audio-starter target: a display name and its `ControlTarget`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StarterTarget {
    /// The name the key and dial show.
    pub name: Name,
    /// The audio target (`ControlTarget`).
    pub target: ControlTargetInput,
}

/// The targets of `deck.profile.createAudioStarter`: 1…64, with unique
/// targets (a repeated target is `duplicate` at its index).
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct StarterTargets(BoundedVec<StarterTarget, 1, 64>);

impl StarterTargets {
    /// The targets, if none repeats.
    ///
    /// # Errors
    ///
    /// Returns `too_few`, `too_many` or `duplicate`.
    pub fn new(targets: Vec<StarterTarget>) -> Result<Self, ValueError> {
        let targets = BoundedVec::new(targets)?;
        match first_repeat(targets.as_slice()) {
            Some(_) => Err(super::values::violation(Reason::Duplicate)),
            None => Ok(Self(targets)),
        }
    }

    /// The targets.
    #[must_use]
    pub fn as_slice(&self) -> &[StarterTarget] {
        self.0.as_slice()
    }
}

fn first_repeat(targets: &[StarterTarget]) -> Option<usize> {
    let mut seen: Vec<&ControlTargetInput> = Vec::with_capacity(targets.len());
    for (index, entry) in targets.iter().enumerate() {
        match seen.binary_search(&&entry.target) {
            Ok(_) => return Some(index),
            Err(position) => seen.insert(position, &entry.target),
        }
    }
    None
}

impl<'de> Deserialize<'de> for StarterTargets {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let targets = BoundedVec::<StarterTarget, 1, 64>::deserialize(deserializer)?;
        match first_repeat(targets.as_slice()) {
            Some(index) => Err(reject_item(Reason::Duplicate, index)),
            None => Ok(Self(targets)),
        }
    }
}

/// The relative volume step of the starter's dials, 1…10.
pub type StarterStep = Int<1, 10>;

/// `deck.profile.createAudioStarter` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AudioStarterParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// The new profile's name.
    pub name: Name,
    /// The audio targets (1…64, unique).
    pub targets: StarterTargets,
    /// The dial step, 1…10.
    pub step: StarterStep,
}

/// `deck.profile.duplicate` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DuplicateParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// The source profile.
    pub profile_id: Id,
    /// The copy's name.
    pub name: Name,
    /// Save As: the copy goes live; absent is false.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub activate: Option<bool>,
}

/// `deck.profile.rename` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RenameParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// The profile.
    pub profile_id: Id,
    /// The new name.
    pub name: Name,
}

/// `deck.profile.move` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MoveParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// The profile.
    pub profile_id: Id,
    /// The new position must be below the profile count.
    pub index: Count,
}

/// `deck.profile.activate` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActivateParams {
    /// The device.
    pub device_id: DeviceId,
    /// The profile.
    pub profile_id: Id,
    /// The live page; absent keeps the live page or takes the first.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub page_id: Option<Id>,
    /// Checked only when present.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_revision: Option<Revision>,
}

/// `deck.profile.navigate` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NavigateParams {
    /// The device.
    pub device_id: DeviceId,
    /// The page.
    pub page_id: Id,
    /// Checked only when present.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_revision: Option<Revision>,
}

/// `{deviceId, expectedRevision, profileId}` (`deck.profile.setDefault`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProfileParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// The profile.
    pub profile_id: Id,
}

/// `deck.profile.previewDelete` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreviewDeleteParams {
    /// The device.
    pub device_id: DeviceId,
    /// The profile.
    pub profile_id: Id,
}

/// `deck.profile.delete` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeleteParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// The profile.
    pub profile_id: Id,
    /// The preview's `impactToken`. Changed impact requires a new confirmation.
    pub impact_token: Digest,
    /// Must be true to confirm the operation.
    pub confirm: bool,
}

/// `deck.profile.setContextEnabled` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContextEnabledParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// Automatic profiles on or off.
    pub enabled: bool,
}

/// `deck.profile.addContextRule` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AddRuleParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// The new rule.
    pub rule: ContextRuleSpec,
}

/// `deck.profile.updateContextRule` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateRuleParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// The rule, replacing the one with its `id`.
    pub rule: ContextRuleInput,
}

/// `deck.profile.removeContextRule` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoveRuleParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// The rule.
    pub rule_id: Id,
}

/// Why a profile cannot be deleted (`ProtectedReason`).
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtectedReasonKind {
    /// "Keep at least one profile for this device."
    LastProfile,
    /// "Default profile cannot be deleted. …"
    DefaultProfile,
    /// "Read-only bundled profile cannot be deleted."
    ReadOnly,
    /// "A read-only profile reference cannot be redirected."
    ReadOnlyReference,
}

impl ProtectedReasonKind {
    /// The `snake_case` token used in `protectedReasons`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LastProfile => "last_profile",
            Self::DefaultProfile => "default_profile",
            Self::ReadOnly => "read_only",
            Self::ReadOnlyReference => "read_only_reference",
        }
    }
}

/// `ProtectedReason`: `{reason}`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct ProtectedReason {
    /// The reason.
    pub reason: ProtectedReasonKind,
}

/// Where a Switch Profile reference lives.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceLocation {
    /// A committed layout.
    Committed,
    /// A session draft.
    Draft,
    /// Undo or redo history.
    History,
}

/// A Switch Profile control retargeted to the default or cleared.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileReference {
    /// The profile holding the reference.
    pub profile_id: Id,
    /// The affected control.
    pub control_id: Id,
    /// Where it lives.
    pub location: ReferenceLocation,
}

/// Maximum number of reference rows carried in a removal preview.
pub const MAX_PROFILE_REMOVAL_REFERENCES: usize = 4096;

/// The members of a [`RemovalPreview`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovalPreviewParts {
    /// The stream revision.
    pub revision: Revision,
    /// The device.
    pub device_id: DeviceId,
    /// The `catalogRevision` the token binds.
    pub catalog_revision: Revision,
    /// The profile.
    pub profile_id: Id,
    /// Its name.
    pub profile_name: Name,
    /// The default profile, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub default_profile_id: Option<Id>,
    /// The default profile's name, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub default_profile_name: Option<Name>,
    /// Whether it is live.
    pub live: bool,
    /// Committed pages.
    pub page_count: Count,
    /// Committed controls.
    pub control_count: Count,
    /// Rules removed with it (≤ 128).
    pub rule_ids: UniqueVec<Id, 0, 128>,
    /// Total references retargeted to the default or cleared.
    pub reference_count: Count,
    /// First reference rows in location order (≤ 4096).
    pub references: BoundedVec<ProfileReference, 0, MAX_PROFILE_REMOVAL_REFERENCES>,
    /// Why it cannot be deleted (each reason at most once).
    pub protected_reasons: UniqueVec<ProtectedReason, 0, 4>,
    /// Whether it can be deleted.
    pub can_delete: bool,
    /// `canonical_digest` of the impact.
    pub impact_token: Digest,
}

fn check_preview(parts: &RemovalPreviewParts) -> Result<(), ValueError> {
    ensure(parts.default_profile_id.is_some() == parts.default_profile_name.is_some())?;
    ensure(
        parts.references.as_slice().len() as u64
            == parts
                .reference_count
                .get()
                .min(MAX_PROFILE_REMOVAL_REFERENCES as u64),
    )
}

checked! {
    /// `deck.profile.previewDelete` result (`RemovalPreview`):
    /// the default's id and name are both null or both set.
    #[derive(Eq)]
    pub struct RemovalPreview(RemovalPreviewParts) = check_preview;
}

method!(
    /// `deck.profile.create`.
    Create,
    "deck.profile.create",
    CreateParams,
    AuthoringResult
);
method!(
    /// `deck.profile.createAudioStarter`.
    CreateAudioStarter,
    "deck.profile.createAudioStarter",
    AudioStarterParams,
    AuthoringResult
);
method!(
    /// `deck.profile.duplicate`.
    Duplicate,
    "deck.profile.duplicate",
    DuplicateParams,
    AuthoringResult
);
method!(
    /// `deck.profile.rename`.
    Rename,
    "deck.profile.rename",
    RenameParams,
    AuthoringResult
);
method!(
    /// `deck.profile.move`.
    Move,
    "deck.profile.move",
    MoveParams,
    AuthoringResult
);
method!(
    /// `deck.profile.activate`.
    Activate,
    "deck.profile.activate",
    ActivateParams,
    AuthoringResult
);
method!(
    /// `deck.profile.navigate`.
    Navigate,
    "deck.profile.navigate",
    NavigateParams,
    AuthoringResult
);
method!(
    /// `deck.profile.setDefault`.
    SetDefault,
    "deck.profile.setDefault",
    ProfileParams,
    AuthoringResult
);
method!(
    /// `deck.profile.previewDelete`.
    PreviewDelete,
    "deck.profile.previewDelete",
    PreviewDeleteParams,
    RemovalPreview
);
method!(
    /// `deck.profile.delete`.
    Delete,
    "deck.profile.delete",
    DeleteParams,
    AuthoringResult
);
method!(
    /// `deck.profile.setContextEnabled`.
    SetContextEnabled,
    "deck.profile.setContextEnabled",
    ContextEnabledParams,
    AuthoringResult
);
method!(
    /// `deck.profile.addContextRule`.
    AddContextRule,
    "deck.profile.addContextRule",
    AddRuleParams,
    AuthoringResult
);
method!(
    /// `deck.profile.updateContextRule`.
    UpdateContextRule,
    "deck.profile.updateContextRule",
    UpdateRuleParams,
    AuthoringResult
);
method!(
    /// `deck.profile.removeContextRule`.
    RemoveContextRule,
    "deck.profile.removeContextRule",
    RemoveRuleParams,
    AuthoringResult
);
