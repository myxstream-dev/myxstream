//! Namespace `ducking`: a route's ducking record.

use serde::{Deserialize, Serialize};

use super::method;
use super::model::{
    AttenuationDb, Ducking, DuckingAttackMs, DuckingHoldMs, DuckingReleaseMs, ThresholdDbfs,
};
use super::route::{RouteKeyParams, RouteResult};
use super::values::DuckingDbRange;
use crate::types::{AudioId, BoundedVec, Float, Revision, non_null};

method!(
    /// `ducking.list`.
    List,
    "ducking.list",
    NoParams,
    ListResult
);
method!(
    /// `ducking.set`.
    Set,
    "ducking.set",
    SetParams,
    RouteResult
);
method!(
    /// `ducking.clear`.
    Clear,
    "ducking.clear",
    RouteKeyParams,
    RouteResult
);

/// One `ducking.list` row: a route with a ducking record and its live
/// reduction.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuckingRow {
    /// The route's Input Channel.
    pub channel_id: AudioId,
    /// The route's Output Channel.
    pub mix_id: AudioId,
    /// The record.
    pub ducking: Ducking,
    /// The envelope's current reduction, dB (0…36).
    pub gain_reduction_db: Float<DuckingDbRange>,
}

/// `ducking.list` result: one row per route with a record, in route order.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ListResult {
    /// The revision the list reflects.
    pub revision: Revision,
    /// The rows (at most 64).
    pub ducking: BoundedVec<DuckingRow, 0, 64>,
}

/// `ducking.set` params: absent members keep the current record's values,
/// or the defaults for a new record.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetParams {
    /// The route's Input Channel.
    pub channel_id: AudioId,
    /// The route's Output Channel.
    pub mix_id: AudioId,
    /// Whether ducking is active.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub enabled: Option<bool>,
    /// The trigger channel.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub trigger_channel_id: Option<AudioId>,
    /// Detector threshold, dBFS.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub threshold_dbfs: Option<ThresholdDbfs>,
    /// Attenuation, dB.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub attenuation_db: Option<AttenuationDb>,
    /// Attack, ms.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub attack_ms: Option<DuckingAttackMs>,
    /// Hold, ms.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub hold_ms: Option<DuckingHoldMs>,
    /// Release, ms.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub release_ms: Option<DuckingReleaseMs>,
}
