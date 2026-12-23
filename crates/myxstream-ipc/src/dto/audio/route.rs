//! Namespace `route`: Mix Channels.

use serde::{Deserialize, Serialize};

use super::method;
use super::model::{Route, Routes};
use super::values::{Balance, SendLevel, SendPoint};
use crate::types::{AudioId, Revision, non_null};

method!(
    /// `route.list`.
    List,
    "route.list",
    NoParams,
    ListResult
);
method!(
    /// `route.set`: creates an absent route with the defaults.
    Set,
    "route.set",
    SetParams,
    RouteResult
);
method!(
    /// `route.clear`.
    Clear,
    "route.clear",
    RouteKeyParams,
    ClearResult
);

/// `route.list` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ListResult {
    /// The revision the list reflects.
    pub revision: Revision,
    /// Routes, in model order.
    pub routes: Routes,
}

/// `route.set` params: the key and any of the send members.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetParams {
    /// The Input Channel.
    pub channel_id: AudioId,
    /// The Output Channel.
    pub mix_id: AudioId,
    /// A new send level.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub volume: Option<SendLevel>,
    /// A new send mute.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub muted: Option<bool>,
    /// A new balance.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub balance: Option<Balance>,
    /// A new tap point.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub send_point: Option<SendPoint>,
}

/// The `{revision, route}` result of `route.set`, `ducking.set` and
/// `ducking.clear` (also the `route.changed` params).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RouteResult {
    /// The commit's revision.
    pub revision: Revision,
    /// The route after the change.
    pub route: Route,
}

/// `{channelId, mixId}`: `route.clear` and `ducking.clear` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouteKeyParams {
    /// The Input Channel.
    pub channel_id: AudioId,
    /// The Output Channel.
    pub mix_id: AudioId,
}

/// `route.clear` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearResult {
    /// The commit's revision.
    pub revision: Revision,
    /// The Input Channel.
    pub channel_id: AudioId,
    /// The Output Channel.
    pub mix_id: AudioId,
    /// Whether a route existed and was removed.
    pub removed: bool,
}
