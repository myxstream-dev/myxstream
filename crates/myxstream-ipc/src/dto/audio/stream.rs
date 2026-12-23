//! Namespace `stream`: application streams and their assignment.

use serde::{Deserialize, Serialize};

use super::method;
use super::model::Streams;
use super::values::{AppKey, AppKeyInput};
use crate::types::{AudioId, Revision, nullable};

method!(
    /// `stream.list`.
    List,
    "stream.list",
    NoParams,
    ListResult
);
method!(
    /// `stream.assign`.
    Assign,
    "stream.assign",
    AssignParams,
    AssignResult
);

/// `stream.list` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ListResult {
    /// The revision the list reflects.
    pub revision: Revision,
    /// One row per application identity, at most 512.
    pub streams: Streams,
    /// Whether the list hit its cap.
    pub truncated: bool,
}

/// `stream.assign` params: `channelId` is required; `null` unpins
/// everywhere.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssignParams {
    /// The application identity key (normalised on admission).
    pub app: AppKeyInput,
    /// The target channel, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub channel_id: Option<AudioId>,
}

/// `stream.assign` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssignResult {
    /// The commit's revision.
    pub revision: Revision,
    /// The normalised key.
    pub app: AppKey,
    /// The channel it is now pinned to, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub channel_id: Option<AudioId>,
}
