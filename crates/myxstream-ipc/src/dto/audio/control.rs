//! Namespace `control`: the control-surface view.

use serde::{Deserialize, Serialize};

use super::method;
use super::model::ControlRow;
use super::target::{ControlTargetInput, RouteTarget};
use super::values::{Delta, Unit};
use crate::types::{BoundedVec, Revision, non_null};

method!(
    /// `control.list`.
    List,
    "control.list",
    NoParams,
    ListResult
);
method!(
    /// `control.adjust`.
    Adjust,
    "control.adjust",
    AdjustParams,
    ControlResult
);
method!(
    /// `control.setVolume`.
    SetVolume,
    "control.setVolume",
    SetVolumeParams,
    ControlResult
);
method!(
    /// `control.toggleMute`.
    ToggleMute,
    "control.toggleMute",
    TargetParams,
    ControlResult
);
method!(
    /// `control.setMute`.
    SetMute,
    "control.setMute",
    SetMuteParams,
    SetMuteResult
);
method!(
    /// `control.toggleRoute`: a `mix` target only.
    ToggleRoute,
    "control.toggleRoute",
    ToggleRouteParams,
    ControlResult
);

/// `control.list` result: inputs, then outputs, then routed mixes.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ListResult {
    /// The revision the list reflects.
    pub revision: Revision,
    /// The rows (at most 96).
    pub controls: BoundedVec<ControlRow, 0, 96>,
}

/// `control.adjust` params.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdjustParams {
    /// The target.
    pub target: ControlTargetInput,
    /// The relative step, in the target's units (−2…2).
    pub delta: Delta,
    /// Only with an `output` target. Other targets refuse this member even
    /// when set to `false`. Absent means `false`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub require_physical: Option<bool>,
}

/// `control.setVolume` params.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SetVolumeParams {
    /// The target.
    pub target: ControlTargetInput,
    /// The absolute fader position.
    pub volume: Unit,
}

/// `{target}`: `control.toggleMute` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TargetParams {
    /// The target.
    pub target: ControlTargetInput,
}

/// `control.setMute` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SetMuteParams {
    /// The target.
    pub target: ControlTargetInput,
    /// The mute to set.
    pub muted: bool,
}

/// `control.toggleRoute` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToggleRouteParams {
    /// A `mix` target.
    pub target: RouteTarget,
}

/// The `{revision, control}` result of the `control.*` mutations (also the
/// `control.changed` params).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ControlResult {
    /// The commit's revision.
    pub revision: Revision,
    /// The row after the change; `target` deep-equals the request's.
    pub control: ControlRow,
}

/// `control.setMute` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetMuteResult {
    /// The commit's revision.
    pub revision: Revision,
    /// The row after the change.
    pub control: ControlRow,
    /// The mute read in the slot immediately before the write.
    pub previous_muted: bool,
}
