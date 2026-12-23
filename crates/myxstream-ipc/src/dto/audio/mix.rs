//! Namespace `mix`: Output Channels and their physical output.

use serde::{Deserialize, Serialize};

use super::channel::{RemoveParams, RemovedResult};
use super::method;
use super::model::{LatencyReport, LimiterInput, LoudnessInput, Mix, Mixes, OutputDevice};
use super::values::{
    AlignDelayMs, AnyMember, AtLeastOne, BoundedMap, DelayMs, DeviceIcon, NodeName, Swatch,
    Trimmed, Unit, VirtualName,
};
use crate::types::{AudioId, Name, Revision, non_null, nullable};

method!(
    /// `mix.list`.
    List,
    "mix.list",
    NoParams,
    ListResult
);
method!(
    /// `mix.create`.
    Create,
    "mix.create",
    CreateParams,
    MixResult
);
method!(
    /// `mix.update`.
    Update,
    "mix.update",
    AtLeastOne<UpdateParams>,
    MixResult
);
method!(
    /// `mix.remove`.
    Remove,
    "mix.remove",
    RemoveParams,
    RemovedResult
);
method!(
    /// `mix.setLimiter`.
    SetLimiter,
    "mix.setLimiter",
    SetLimiterParams,
    MixResult
);
method!(
    /// `mix.setLoudness`.
    SetLoudness,
    "mix.setLoudness",
    SetLoudnessParams,
    MixResult
);
method!(
    /// `mix.resetLoudness` (no commit, so no revision).
    ResetLoudness,
    "mix.resetLoudness",
    MixIdParams,
    MixIdResult
);
method!(
    /// `mix.setOutput`.
    SetOutput,
    "mix.setOutput",
    SetOutputParams,
    MixResult
);
method!(
    /// `mix.setOutputVolume`.
    SetOutputVolume,
    "mix.setOutputVolume",
    SetOutputVolumeParams,
    OutputVolumeResult
);
method!(
    /// `mix.setOutputMuted`.
    SetOutputMuted,
    "mix.setOutputMuted",
    SetOutputMutedParams,
    OutputMutedResult
);
method!(
    /// `mix.setOutputDelay`.
    SetOutputDelay,
    "mix.setOutputDelay",
    SetOutputDelayParams,
    MixResult
);
method!(
    /// `mix.alignOutputs`.
    AlignOutputs,
    "mix.alignOutputs",
    NoParams,
    AlignResult
);
method!(
    /// `mix.playTestClick` (no commit, so no revision).
    PlayTestClick,
    "mix.playTestClick",
    MixIdParams,
    TestClickResult
);

/// `mix.list` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ListResult {
    /// The revision the list reflects.
    pub revision: Revision,
    /// Output Channels, in display order.
    pub mixes: Mixes,
}

/// `mix.create` params.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreateParams {
    /// The new mix's id.
    pub id: AudioId,
    /// Its name (trimmed on admission).
    pub name: Trimmed<Name>,
    /// Its icon; absent means `letter`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub icon: Option<DeviceIcon>,
}

/// The `{revision, mix}` result (also the `mix.changed` params).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct MixResult {
    /// The commit's revision.
    pub revision: Revision,
    /// The mix after the change.
    pub mix: Mix,
}

/// `mix.update` params: `id` and at least one other member (decoded as
/// [`AtLeastOne<UpdateParams>`]).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateParams {
    /// The mix.
    pub id: AudioId,
    /// A new name (trimmed on admission).
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<Trimmed<Name>>,
    /// A new icon.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub icon: Option<DeviceIcon>,
    /// A new colour.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub colour: Option<Swatch>,
    /// A new master level.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub volume: Option<Unit>,
    /// A new master mute.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub muted: Option<bool>,
    /// A new capture-source name (trimmed on admission, non-empty).
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub virtual_name: Option<Trimmed<VirtualName>>,
}

impl AnyMember for UpdateParams {
    fn has_any(&self) -> bool {
        self.name.is_some()
            || self.icon.is_some()
            || self.colour.is_some()
            || self.volume.is_some()
            || self.muted.is_some()
            || self.virtual_name.is_some()
    }
}

/// `mix.setLimiter` params: `limiter` is required; `null` removes it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetLimiterParams {
    /// The mix.
    pub mix_id: AudioId,
    /// The limiter (absent members take the defaults), or `null`.
    #[serde(deserialize_with = "nullable")]
    pub limiter: Option<LimiterInput>,
}

/// `mix.setLoudness` params: `loudness` is required; `null` removes it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetLoudnessParams {
    /// The mix.
    pub mix_id: AudioId,
    /// The loudness record (absent members take the defaults), or `null`.
    #[serde(deserialize_with = "nullable")]
    pub loudness: Option<LoudnessInput>,
}

/// `{mixId}`: `mix.resetLoudness` and `mix.playTestClick` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MixIdParams {
    /// The mix.
    pub mix_id: AudioId,
}

/// `mix.resetLoudness` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MixIdResult {
    /// The mix.
    pub mix_id: AudioId,
}

/// `mix.setOutput` params: `device` is required; `null` unbinds.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetOutputParams {
    /// The mix.
    pub mix_id: AudioId,
    /// The sink to bind, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub device: Option<NodeName>,
}

/// `mix.setOutputVolume` params.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetOutputVolumeParams {
    /// The mix (must be attached).
    pub mix_id: AudioId,
    /// The device volume.
    pub volume: Unit,
}

/// `mix.setOutputVolume` result; `device.volume` is the read-back value.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct OutputVolumeResult {
    /// The commit's revision.
    pub revision: Revision,
    /// The mix.
    pub mix: Mix,
    /// The attached sink after the write.
    pub device: OutputDevice,
}

/// `mix.setOutputMuted` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetOutputMutedParams {
    /// The mix.
    pub mix_id: AudioId,
    /// The mute.
    pub muted: bool,
}

/// `mix.setOutputMuted` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct OutputMutedResult {
    /// The commit's revision.
    pub revision: Revision,
    /// The mix.
    pub mix: Mix,
    /// The attached sink after the write, or `null` for a virtual or
    /// detached mix.
    #[serde(deserialize_with = "nullable")]
    pub device: Option<OutputDevice>,
}

/// `mix.setOutputDelay` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetOutputDelayParams {
    /// The mix (must be attached).
    pub mix_id: AudioId,
    /// The delay, integer ms (the CLI rounds half-even locally).
    pub delay_ms: DelayMs,
}

/// `mix.alignOutputs` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AlignResult {
    /// The commit's revision.
    pub revision: Revision,
    /// The delay of every attached mix, ms (0…500).
    pub delays_ms: BoundedMap<AudioId, AlignDelayMs, 16>,
    /// The latency report of every attached sink.
    pub reports: BoundedMap<NodeName, LatencyReport, 16>,
}

/// `mix.playTestClick` result, after the click has finished.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestClickResult {
    /// The mix.
    pub mix_id: AudioId,
    /// The sink that played the click.
    pub device: NodeName,
}
