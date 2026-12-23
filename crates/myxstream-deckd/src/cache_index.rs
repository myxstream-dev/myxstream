//! In-memory owner of the optional render-cache index.

use std::sync::Mutex;

use myxstream_core::roots::Roots;
use myxstream_core::roots::inventory::Store;
use myxstream_deck_model::codec::cache::CacheIndex;
use myxstream_ipc::dto::deck::store::BackupStore;
use myxstream_ipc::dto::deck::values::DeckStore;
use myxstream_store::FailureReason;
use myxstream_store::atomic::{AtomicConfig, Loaded, PersistAfterLoad};
use myxstream_store::locks::{LockName, LockSet};
use myxstream_store::restore::RestoreError;

use crate::error::DeckError;

#[derive(Debug)]
struct State {
    index: CacheIndex,
    gate: PersistAfterLoad,
}

/// The cache index is non-authoritative, but this object remains its reload
/// and health owner even before any renderer consumes the decoded index. A
/// failed load therefore stays unarmed and visible until an explicit restore
/// succeeds.
#[derive(Debug)]
pub(crate) struct CacheIndexOwner {
    roots: Roots,
    // Mutex rationale: restore is blocking file I/O and the
    // owner is entered through `spawn_blocking`; this short synchronous lock
    // guards only the decoded index and its persistence gate and is never
    // held across an async suspension point.
    state: Mutex<State>,
}

impl CacheIndexOwner {
    pub(crate) fn load(roots: Roots) -> (Self, Option<FailureReason>) {
        let mut gate = PersistAfterLoad::default();
        let loaded = AtomicConfig::for_store(&roots, Store::CacheIndex, None).and_then(|file| {
            let locks = LockSet::exclusive(&roots, [LockName::Cache])?;
            file.load(&locks)
        });
        let (index, failure) = match loaded {
            Ok(Loaded::Primary { bytes, snapshot }) => match CacheIndex::decode(&bytes) {
                Ok(index) => {
                    gate.arm(snapshot);
                    (index, None)
                }
                Err(error) => (
                    CacheIndex::default(),
                    Some(crate::stores::load_reason(error.reason())),
                ),
            },
            Ok(Loaded::FirstRun { snapshot }) => {
                gate.arm(snapshot);
                (CacheIndex::default(), None)
            }
            Ok(Loaded::RecoveryNeeded) => {
                (CacheIndex::default(), Some(FailureReason::RecoveryNeeded))
            }
            Err(error) => (CacheIndex::default(), Some(error.failure_reason())),
        };
        (
            Self {
                roots,
                state: Mutex::new(State { index, gate }),
            },
            failure,
        )
    }

    pub(crate) fn restore_backup(&self) -> Result<(), DeckError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| DeckError::Internal("cache index owner lock poisoned"))?;
        let file = AtomicConfig::for_store(&self.roots, Store::CacheIndex, None)
            .map_err(|_| not_saved())?;
        let locks = LockSet::exclusive(&self.roots, [LockName::Cache]).map_err(|_| not_saved())?;
        let mut candidate = None;
        file.restore_backup(&locks, &mut state.gate, |bytes| {
            CacheIndex::decode(bytes)
                .map(|index| candidate = Some(index))
                .map_err(|error| crate::stores::load_reason(error.reason()))
        })
        .map_err(|error| map_restore_error(&error))?;
        state.index =
            candidate.ok_or(DeckError::Internal("restored cache index was not decoded"))?;
        Ok(())
    }
}

fn not_saved() -> DeckError {
    DeckError::NotSaved {
        store: DeckStore::CacheIndex,
        item: None,
    }
}

fn map_restore_error(error: &RestoreError) -> DeckError {
    match error {
        RestoreError::NoBackup => DeckError::NoBackup {
            store: BackupStore::CacheIndex,
            item: None,
        },
        RestoreError::InvalidBackup { reason } => DeckError::InvalidBackup {
            store: BackupStore::CacheIndex,
            item: None,
            reason: *reason,
        },
        RestoreError::DurabilityUncertain { .. }
        | RestoreError::ReloadFailed { .. }
        | RestoreError::MovedAsideNotPublished { .. } => DeckError::SaveUnconfirmed {
            store: DeckStore::CacheIndex,
            item: None,
        },
        _ => not_saved(),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;
