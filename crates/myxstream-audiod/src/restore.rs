//! One store-locked restore implementation for RPC and offline tool mode.

use std::path::PathBuf;

use myxstream_core::roots::Roots;
use myxstream_core::roots::inventory::Store;
use myxstream_store::atomic::{AtomicConfig, PersistAfterLoad};
use myxstream_store::locks::LockSet;
use myxstream_store::restore::{Committed, RestoreError};

use crate::error::AudioError;
use crate::stores::{self, Decoded, Failure};
use crate::wire::budget::BudgetExcess;

#[derive(Debug)]
pub(crate) struct RestoredStore {
    pub(crate) path: PathBuf,
    pub(crate) decoded: Decoded,
    pub(crate) gate: PersistAfterLoad,
}

#[derive(Debug)]
pub(crate) struct RestoreFailure {
    pub(crate) error: AudioError,
    pub(crate) committed: Committed,
    pub(crate) budget: Option<BudgetExcess>,
}

pub(crate) fn restore_store(roots: &Roots, store: Store) -> Result<RestoredStore, RestoreFailure> {
    let path = roots.store_path(store, None);
    let file = AtomicConfig::for_store(roots, store, None)
        .map_err(|error| setup_failure(store, &path, &error))?;
    let locks = LockSet::exclusive(
        roots,
        [file.lock().clone()], // clone: the lock set owns the selected store lock name.
    )
    .map_err(|error| setup_failure(store, &path, &error))?;
    let mut gate = PersistAfterLoad::default();
    let mut decoded = None;
    let mut rejected: Option<Failure> = None;
    let restored = file.restore_backup(&locks, &mut gate, |bytes| {
        stores::decode(store, bytes)
            .map(|value| decoded = Some(value))
            .map_err(|failure| {
                let reason = failure.reason;
                rejected = Some(failure);
                reason
            })
    });
    match restored {
        Ok(restored) => decoded
            .map(|decoded| {
                if let Some(preserved) = &restored.preserved {
                    tracing::info!(
                        store = store.token(),
                        path = %restored.path.display(),
                        preserved = %preserved.display(),
                        "restored the backup after preserving the previous primary"
                    );
                }
                RestoredStore {
                    path: restored.path,
                    decoded,
                    gate,
                }
            })
            .ok_or(RestoreFailure {
                error: AudioError::Internal("restored bytes were not decoded"),
                committed: Committed::BackupPublished,
                budget: None,
            }),
        Err(error) => Err(map_failure(store, file.path(), &error, rejected.as_ref())),
    }
}

fn setup_failure(
    store: Store,
    path: &std::path::Path,
    error: &myxstream_store::StoreError,
) -> RestoreFailure {
    tracing::warn!(
        store = store.token(),
        path = %path.display(),
        reason = stores::reason_token(error.failure_reason()),
        "the restore store or lock could not be opened"
    );
    RestoreFailure {
        error: AudioError::BackupNotPublished { store },
        committed: Committed::Unchanged,
        budget: None,
    }
}

/// Product mapping shared by RPC and tool mode. Keeping the log and
/// committed-state decision here makes the regression tests exercise the
/// path that handles real restores, not a test-only copy.
pub(crate) fn map_failure(
    store: Store,
    path: &std::path::Path,
    error: &RestoreError,
    rejected: Option<&Failure>,
) -> RestoreFailure {
    let committed = error.committed();
    let budget = rejected.and_then(|failure| failure.budget);
    let audio = match error {
        RestoreError::NoBackup => {
            tracing::warn!(store = store.token(), path = %path.display(), reason = "no_backup", "there is no backup to restore");
            AudioError::NoBackup { store }
        }
        RestoreError::InvalidBackup { reason } => {
            tracing::warn!(
                store = store.token(),
                path = %path.display(),
                reason = stores::reason_token(*reason),
                at = rejected.and_then(|failure| failure.at.as_deref()).unwrap_or(""),
                "the backup fails its load"
            );
            budget.map_or(
                AudioError::InvalidBackup {
                    store,
                    reason: *reason,
                },
                BudgetExcess::refusal,
            )
        }
        RestoreError::NotRestored { source } => {
            tracing::warn!(
                store = store.token(),
                path = %path.display(),
                reason = stores::reason_token(source.failure_reason()),
                "the backup was not published; nothing was changed"
            );
            AudioError::BackupNotPublished { store }
        }
        RestoreError::MovedAsideNotPublished { preserved, source } => {
            tracing::warn!(
                store = store.token(),
                path = %path.display(),
                reason = stores::reason_token(source.failure_reason()),
                preserved = %preserved.display(),
                "the primary was moved aside, but the backup was not published"
            );
            AudioError::BackupNotPublished { store }
        }
        RestoreError::DurabilityUncertain { source } => {
            tracing::warn!(
                store = store.token(),
                path = %path.display(),
                reason = stores::reason_token(source.failure_reason()),
                "the backup is published, but its durability is uncertain"
            );
            AudioError::BackupNotPublished { store }
        }
        RestoreError::ReloadFailed { reason } => {
            tracing::warn!(
                store = store.token(),
                path = %path.display(),
                reason = stores::reason_token(*reason),
                "the backup is published, but it did not reload"
            );
            AudioError::BackupNotPublished { store }
        }
        _ => {
            tracing::warn!(store = store.token(), path = %path.display(), ?committed, "the restore did not complete");
            AudioError::BackupNotPublished { store }
        }
    };
    RestoreFailure {
        error: audio,
        committed,
        budget,
    }
}

#[cfg(test)]
mod tests;
