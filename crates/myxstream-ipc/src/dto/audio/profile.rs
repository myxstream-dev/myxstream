//! Namespace `profile`: mixer profiles.

use serde::{Deserialize, Serialize};

use super::channel::RemoveParams;
use super::method;
use super::model::{ProfileSummary, Profiles};
use super::values::{ProfileName, Trimmed};
use crate::types::{AudioId, Revision, nullable};

method!(
    /// `profile.list`.
    List,
    "profile.list",
    NoParams,
    ListResult
);
method!(
    /// `profile.save`.
    Save,
    "profile.save",
    NameParams,
    ProfileResult
);
method!(
    /// `profile.load`.
    Load,
    "profile.load",
    IdParams,
    ProfileResult
);
method!(
    /// `profile.rename`.
    Rename,
    "profile.rename",
    NameParams,
    ProfileResult
);
method!(
    /// `profile.remove`.
    Remove,
    "profile.remove",
    RemoveParams,
    RemoveResult
);

/// `profile.list` result (also the `profile.listChanged` params).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListResult {
    /// The revision the list reflects.
    pub revision: Revision,
    /// The active profile, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub active_profile_id: Option<AudioId>,
    /// Summaries, in creation order.
    pub profiles: Profiles,
}

/// `{id, name}`: `profile.save` and `profile.rename` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NameParams {
    /// The profile.
    pub id: AudioId,
    /// Its name (trimmed on admission).
    pub name: Trimmed<ProfileName>,
}

/// `{id}`: `profile.load` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IdParams {
    /// The profile.
    pub id: AudioId,
}

/// The `{revision, profile}` result of save, load and rename.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ProfileResult {
    /// The commit's revision.
    pub revision: Revision,
    /// The profile's summary.
    pub profile: ProfileSummary,
}

/// `profile.remove` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveResult {
    /// The commit's revision.
    pub revision: Revision,
    /// The removed profile.
    pub id: AudioId,
    /// The active profile afterwards, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub active_profile_id: Option<AudioId>,
}
