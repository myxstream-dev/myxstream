//! Authoring previews and draft command-path probes.

use serde::{Deserialize, Serialize};

use super::super::common::{DeviceId, SlotIndex, SlotKind};
use super::super::layout::{AppearanceInput, StatePatch};
use super::super::values::{DialImage, KeyImage, View, checked};
use crate::dto::audio::method;
use crate::error::Reason;
use crate::types::{
    BoundedVec, Id, Int, Patch, Revision, StateIndex, Text, ValueError, non_null, nullable, rules,
};

/// A Dial Stack member's position in its bank (`DialBank.members`, at most
/// 16).
pub type MemberIndex = Int<0, 15>;

/// An unsaved form override for one slot (`previewPage.appearance`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SlotAppearance {
    /// The slot kind.
    pub kind: SlotKind,
    /// The slot index.
    pub index: SlotIndex,
    /// The state override; for a `member`, that member's state.
    pub state: StatePatch,
    /// The Dial Stack member the dial previews. Absent: the
    /// member the stack shows on deployment, its first.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub member: Option<MemberIndex>,
}

/// `deck.authoring.previewPage` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreviewPageParams {
    /// The device.
    pub device_id: DeviceId,
    /// The profile.
    pub profile_id: Id,
    /// The page.
    pub page_id: Id,
    /// The view; absent is `draft`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub source: Option<View>,
    /// An unsaved form override for one slot.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub appearance: Option<SlotAppearance>,
    /// Absent: the page's own; `null`: none; an object: an override.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub page_appearance: Patch<AppearanceInput>,
}

/// `deck.authoring.previewPage` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewPageResult {
    /// The stream revision.
    pub revision: Revision,
    /// The device.
    pub device_id: DeviceId,
    /// The deck configuration revision rendered.
    pub catalog_revision: Revision,
    /// The profile.
    pub profile_id: Id,
    /// The page.
    pub page_id: Id,
    /// The view rendered.
    pub source: View,
    /// Key faces (≤ 36); `null` for an empty slot without background.
    pub keys: BoundedVec<Option<KeyImage>, 0, 36>,
    /// Dial segments (≤ 6).
    pub dials: BoundedVec<Option<DialImage>, 0, 6>,
    /// The Neo Infobar slot's face (248 × 58): present on a deck
    /// with a window, `null` when no face can be drawn for its control;
    /// absent on every other deck.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub infobar: Patch<DialImage>,
    /// The Neo touch points as the device would light them on this page:
    /// present where `infobar` is on a deck with touch
    /// points, absent otherwise.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub infobar_touch_points: Option<super::super::live::LiveTouchPoints>,
}

/// The members of [`PreviewContainedParams`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreviewContainedParamsParts {
    /// The device.
    pub device_id: DeviceId,
    /// The profile.
    pub profile_id: Id,
    /// The page.
    pub page_id: Id,
    /// The key or dial slot holding the container.
    pub kind: SlotKind,
    /// The slot index.
    pub index: SlotIndex,
    /// The view; absent is `draft`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub source: Option<View>,
}

fn check_preview_contained_params(parts: &PreviewContainedParamsParts) -> Result<(), ValueError> {
    if matches!(parts.kind, SlotKind::Key | SlotKind::Dial) {
        Ok(())
    } else {
        Err(super::super::values::violation(Reason::UnknownValue))
    }
}

checked! {
    /// `deck.authoring.previewContained` params: the slot is
    /// a key or dial, never the Neo Infobar.
    #[derive(Eq)]
    pub struct PreviewContainedParams(PreviewContainedParamsParts) = check_preview_contained_params;
}

/// `deck.authoring.previewContained` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewContainedResult {
    /// The stream revision.
    pub revision: Revision,
    /// The profile rendered.
    pub profile_id: Id,
    /// The page rendered.
    pub page_id: Id,
    /// The container slot kind.
    pub kind: SlotKind,
    /// The container slot index.
    pub index: SlotIndex,
    /// One face per stored contained action, in stored order.
    pub faces: BoundedVec<Option<DialImage>, 0, 64>,
}

/// `deck.authoring.previewKey` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreviewKeyParams {
    /// The device.
    pub device_id: DeviceId,
    /// The profile.
    pub profile_id: Id,
    /// The page.
    pub page_id: Id,
    /// The key index.
    pub index: SlotIndex,
    /// The `StateIndex` must fit the control's states.
    pub state_index: StateIndex,
    /// An unsaved state override.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub appearance: Option<StatePatch>,
    /// The view; absent is `draft`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub source: Option<View>,
}

/// `deck.authoring.previewKey` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewKeyResult {
    /// The stream revision.
    pub revision: Revision,
    /// The device.
    pub device_id: DeviceId,
    /// The deck configuration revision rendered.
    pub catalog_revision: Revision,
    /// The profile.
    pub profile_id: Id,
    /// The page.
    pub page_id: Id,
    /// The key index.
    pub index: SlotIndex,
    /// The state rendered.
    pub state_index: StateIndex,
    /// The face, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub image: Option<KeyImage>,
    /// The native face's own title size at this device geometry. `null`
    /// means the face has no title or ordinary free-title rules apply.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub title_size_limit: Option<Int<1, 64>>,
}

/// The `key` of `deck.authoring.previewOptions`: single-line, non-empty
/// text of at most 48 characters, the length of a schema settings key.
/// Admission checks only that; whether it names an
/// `optionPreview` select of the control's action (and so has the key
/// grammar) is deckd's check, answered `-32602 unknown_value` at `/key`.
pub type SettingKey = Text<48, { rules::SINGLE_LINE | rules::NON_EMPTY }>;

/// The most option previews one reply carries: the schema's own
/// `optionPreview` bound, one constant for both.
pub const MAX_OPTION_PREVIEWS: usize = myxstream_actions::schema::MAX_OPTION_PREVIEWS;

/// `deck.authoring.previewOptions` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreviewOptionsParams {
    /// The device.
    pub device_id: DeviceId,
    /// The profile.
    pub profile_id: Id,
    /// The page.
    pub page_id: Id,
    /// The slot kind.
    pub kind: SlotKind,
    /// The slot index.
    pub index: SlotIndex,
    /// The direct contained action to preview; absent previews the slot's
    /// top-level control. Its face still uses the parent slot's geometry.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub child_id: Option<Id>,
    /// The `optionPreview` select whose options are previewed.
    pub key: SettingKey,
    /// The view; absent is `draft`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub source: Option<View>,
}

/// `deck.authoring.previewOptions` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewOptionsResult {
    /// The stream revision.
    pub revision: Revision,
    /// The select previewed.
    pub key: SettingKey,
    /// One face per declared option, in option order: the face the control
    /// would present with that option chosen, or `null` where its provider
    /// describes none.
    pub previews: BoundedVec<Option<DialImage>, 0, MAX_OPTION_PREVIEWS>,
}

/// One daemon-side Run Command path classification. These are advisory
/// authoring facts; the action validator remains the save authority.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CommandPathStatus {
    Empty,
    Invalid,
    Missing,
    NotExecutable,
    Directory,
    NotDirectory,
    Ready,
}

/// `deck.authoring.probeCommandPaths` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProbeCommandPathsParams {
    /// The executable path as currently shown in the draft field.
    pub executable: Text<4096, 0, 16_384>,
    /// The optional working folder as currently shown in the draft field.
    pub start_in: Text<4096, 0, 16_384>,
}

/// `deck.authoring.probeCommandPaths` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeCommandPathsResult {
    pub executable: CommandPathStatus,
    pub start_in: CommandPathStatus,
}

method!(
    /// `deck.authoring.previewPage`.
    PreviewPage,
    "deck.authoring.previewPage",
    PreviewPageParams,
    PreviewPageResult
);
method!(
    /// `deck.authoring.previewKey`.
    PreviewKey,
    "deck.authoring.previewKey",
    PreviewKeyParams,
    PreviewKeyResult
);
method!(
    /// `deck.authoring.previewOptions`.
    PreviewOptions,
    "deck.authoring.previewOptions",
    PreviewOptionsParams,
    PreviewOptionsResult
);
method!(
    /// `deck.authoring.previewContained`.
    PreviewContained,
    "deck.authoring.previewContained",
    PreviewContainedParams,
    PreviewContainedResult
);
method!(
    /// `deck.authoring.probeCommandPaths`.
    ProbeCommandPaths,
    "deck.authoring.probeCommandPaths",
    ProbeCommandPathsParams,
    ProbeCommandPathsResult
);
