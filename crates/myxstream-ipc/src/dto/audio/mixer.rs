//! Namespace `mixer`: `mixer.snapshot` and `mixer.status`.

use serde::{Deserialize, Serialize};

use super::method;
use super::model::{MixerLimits, MixerSnapshot};
use crate::types::{Count, Revision};

method!(
    /// `mixer.snapshot`: the single initial-state call.
    Snapshot,
    "mixer.snapshot",
    NoParams,
    MixerSnapshot
);
method!(
    /// `mixer.status`: counts, backend and limits.
    Status,
    "mixer.status",
    NoParams,
    StatusResult
);

/// The audio backend token (`backend`, `meter`): always `pipewire`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioBackend {
    /// `PipeWire`.
    #[default]
    Pipewire,
}

/// How audiod's own managed `PipeWire` children are scheduled:
/// `realtime` in `mixer.status` and in the `diagnostics.get` `state` section.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RealtimePath {
    /// The myXstream-private client tree that selects `RTKit` is in use.
    Scoped,
    /// Degraded: the private no-realtime tree is in use; children run
    /// without realtime scheduling.
    Disabled,
    /// Degraded: no private tree could be built, so managed `pw-loopback`
    /// children are refused rather than started unprotected.
    Unavailable,
}

/// `mixer.status` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusResult {
    /// The current revision.
    pub revision: Revision,
    /// Input Channels.
    pub channels: Count,
    /// Output Channels.
    pub mixes: Count,
    /// Routes.
    pub routes: Count,
    /// Always `pipewire`.
    pub backend: AudioBackend,
    /// The realtime path of the managed children.
    pub realtime: RealtimePath,
    /// The model limits.
    pub limits: MixerLimits,
}
