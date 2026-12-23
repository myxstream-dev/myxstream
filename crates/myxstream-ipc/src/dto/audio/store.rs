//! Namespace `store`: audiod's persisted files (`store.restoreBackup`).

use serde::{Deserialize, Serialize};

use super::method;
use super::model::{AudioStore, AudioStoreStatus};
use crate::types::Revision;

method!(
    /// `store.restoreBackup`.
    RestoreBackup,
    "store.restoreBackup",
    RestoreParams,
    StatusResult
);

/// `store.restoreBackup` params.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreParams {
    /// The store to restore.
    pub store: AudioStore,
}

/// `{revision, status}`: the `store.restoreBackup` result (also the
/// `store.changed` params).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StatusResult {
    /// The commit's revision.
    pub revision: Revision,
    /// The store's status after the change (one of audiod's stores).
    pub status: AudioStoreStatus,
}
