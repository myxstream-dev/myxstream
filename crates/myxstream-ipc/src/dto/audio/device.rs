//! Namespace `device`: physical sinks and capture sources.

use serde::{Deserialize, Serialize};

use super::method;
use super::model::{InputSources, LatencyReport, OutputDevices};
use super::values::{BoundedMap, NodeName, Unit};
use crate::types::{Revision, nullable};

method!(
    /// `device.listOutputs`.
    ListOutputs,
    "device.listOutputs",
    NoParams,
    OutputsResult
);
method!(
    /// `device.listInputs`.
    ListInputs,
    "device.listInputs",
    NoParams,
    InputsResult
);
method!(
    /// `device.latencies` (a backend read; no revision).
    Latencies,
    "device.latencies",
    NoParams,
    LatenciesResult
);
method!(
    /// `device.keyAction`: narrow compositor-volume-key ingress.
    KeyAction,
    "device.keyAction",
    KeyActionParams,
    KeyActionResult
);

/// One action emitted by the generated compositor bindings.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeKeyAction {
    /// Add five percentage points.
    Raise,
    /// Subtract five percentage points.
    Lower,
    /// Add one percentage point.
    RaisePrecise,
    /// Subtract one percentage point.
    LowerPrecise,
    /// Toggle sink mute.
    MuteToggle,
}

/// `device.keyAction` params. `device` is a compositor device name, never a
/// filesystem path; audiod admits it only while it is in the discovered pair set.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KeyActionParams {
    /// The compositor-normalised input device name.
    pub device: NodeName,
    /// The requested step or toggle.
    pub action: VolumeKeyAction,
}

/// Result of `device.keyAction`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct KeyActionResult {
    /// The revision after an applied action; unchanged for a debounced mute.
    pub revision: Revision,
    /// The admitted compositor device name.
    pub device: NodeName,
    /// The paired `PipeWire` output node.
    pub output: NodeName,
    /// `false` only for a mute press inside the 250 ms debounce window.
    pub applied: bool,
    /// Confirmed sink volume, or `null` for a debounced mute press.
    #[serde(deserialize_with = "nullable")]
    pub volume: Option<Unit>,
    /// Confirmed sink mute, or `null` for a debounced mute press.
    #[serde(deserialize_with = "nullable")]
    pub muted: Option<bool>,
}

/// `device.listOutputs` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct OutputsResult {
    /// The revision the list reflects.
    pub revision: Revision,
    /// Unmanaged sinks, in registry order.
    pub outputs: OutputDevices,
}

/// `device.listInputs` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct InputsResult {
    /// The revision the list reflects.
    pub revision: Revision,
    /// Hardware capture sources.
    pub inputs: InputSources,
}

/// `device.latencies` result: complete reports of attached sinks only.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct LatenciesResult {
    /// One report per attached sink (at most 16).
    pub reports: BoundedMap<NodeName, LatencyReport, 16>,
}
