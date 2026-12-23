//! The installed plugin and package-scoped settings stores.

pub(crate) mod doc;
pub mod installed;
pub mod settings;

use myxstream_store::locks::{LockMode, LockName, LockSet};
use myxstream_store::{FailureReason, StoreError};

/// A count bound a mutation would pass.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Limit {}

/// Why a plugin store operation failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PluginStoreError {
    /// A stored document failed its load, with its reason; the
    /// store stays unarmed and fails closed.
    #[error("a plugin store document is invalid ({0:?})")]
    Invalid(FailureReason),
    /// The store layer failed (see [`StoreError::failure_reason`]).
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The caller's lock set does not hold the store's lock in the needed
    /// mode.
    #[error("the required store lock is not held")]
    LockNotHeld,
    /// A count bound would be passed.
    #[error("a plugin store limit would be exceeded")]
    Limit(Limit),
    /// The addressed settings file does not exist.
    #[error("the plugin settings file was not found")]
    NotFound,
}

impl From<FailureReason> for PluginStoreError {
    fn from(reason: FailureReason) -> Self {
        Self::Invalid(reason)
    }
}

impl PluginStoreError {
    /// The reason a load failure reports (`StoreStatus.reason`).
    #[must_use]
    pub fn failure_reason(&self) -> Option<FailureReason> {
        match self {
            Self::Invalid(reason) => Some(*reason),
            Self::Store(error) => Some(error.failure_reason()),
            _ => None,
        }
    }
}

/// Requires `name` in `locks`, exclusively when `exclusive`.
pub(crate) fn require_lock(
    locks: &LockSet,
    name: &LockName,
    exclusive: bool,
) -> Result<(), PluginStoreError> {
    let held = locks.names().any(|held| held == name);
    if held && (!exclusive || locks.mode() == LockMode::Exclusive) {
        Ok(())
    } else {
        Err(PluginStoreError::LockNotHeld)
    }
}
