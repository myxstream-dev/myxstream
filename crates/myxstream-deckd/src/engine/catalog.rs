//! Admitted catalogue loading and publish-before-adopt persistence.
//!
//! `persistence` owns atomic catalogue publication and recovery gates.
//! `loading` owns catalogue admission, preparation, and error mapping.
//! `tests` owns catalogue persistence and admission tests.

mod loading;
mod persistence;

pub(crate) use loading::{
    CatalogLoadError, add_startup_problems, failed_store_status, load_catalog_for_serve,
    prepare_catalog_all,
};
pub(super) use loading::{commit_error, prepare_catalog};
use loading::{
    commit_file, journal_id, journal_timestamp, load_catalog_resolved,
    merge_problems_after_restore, problem_status, save_error, store_not_loaded,
};
#[cfg(test)]
pub(crate) use loading::{load_catalog, load_catalog_from_resolved};

use myxstream_core::roots::Roots as ResolvedRoots;
use myxstream_core::roots::inventory::Store;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::sync::Arc;

use myxstream_core::values::Id;
use myxstream_deck_model::codec::deck_state::{Catalog, CommitError, LoadChecks, Prepared};
use myxstream_deck_model::codec::device_settings::DeviceSettingsDocument;
use myxstream_deck_model::codec::{LoadError, LoadReason};
use myxstream_ipc::dto::deck::status::DeckStoreStatus;
use myxstream_ipc::dto::deck::store::BackupStore;
use myxstream_ipc::dto::deck::values::DeckStore;
use myxstream_ipc::types::{
    Count, Revision, StoreFailure, StoreItemId, StoreName, StoreState, StoreStatus,
};
use myxstream_store::StoreError;
use myxstream_store::atomic::{AtomicConfig, Commit, Loaded, PersistAfterLoad};
use myxstream_store::locks::{LockName, LockSet, PluginSettingsItem};
use myxstream_store::restore::RestoreError;
use myxstream_store::roots::Roots as StoreRoots;
use myxstream_store::tree::{EntryKind, list_directory, remove_regular_entries};

use super::actions::ActionContract;
use crate::error::DeckError;
use crate::wire;

/// A persistence target owned by the catalogue actor.
pub(crate) trait CatalogWriter: Send {
    /// Publish one profile-slot transaction.
    fn commit(&mut self, persistence: &Persistence) -> Result<CommitOutcome, DeckError>;

    /// Flush provider fields without rotating the authoring recovery copy.
    fn flush_control_settings(&mut self, bytes: &Arc<Vec<u8>>) -> Result<CommitOutcome, DeckError> {
        self.commit(&Persistence {
            catalog: Some(Arc::clone(bytes)), // clone: the request shares the encoded catalogue.
            settings: None,
        })
    }

    /// Reports a batch that failed before the primary write began.
    fn fail_control_settings_flush(
        &mut self,
        error: DeckError,
    ) -> Result<CommitOutcome, DeckError> {
        Err(error)
    }

    /// Refuse any owner-side restore while the catalogue has an unresolved D7
    /// journal. The default covers test writers with no recovery state.
    fn preflight_owner_restore(&self, _store: BackupStore) -> Result<(), DeckError> {
        Ok(())
    }

    /// Restore one daemon-owned backup under this actor's exclusive writer
    /// boundary and replace its gates with the authoritative reload.
    fn restore_backup(
        &mut self,
        _store: BackupStore,
        _item: Option<&str>,
    ) -> Result<RestoreOutcome, DeckError> {
        Err(DeckError::Internal("backup restore is unavailable"))
    }

    /// Publish the revision-only rewrite that raises a catalogue just
    /// installed from disk, by a restore or an adoption, to its revision
    /// floor. The default covers test writers.
    fn persist_revision_floor(&mut self, bytes: &Arc<Vec<u8>>) -> Result<CommitOutcome, DeckError> {
        self.commit(&Persistence {
            catalog: Some(Arc::clone(bytes)), // clone: the request shares the encoded catalogue.
            settings: None,
        })
    }

    /// Record that a raised catalogue revision is held in memory only (its
    /// rewrite never landed, for example because the file kept changing),
    /// and return the health to adopt. `None` leaves health unchanged; the
    /// default covers test writers.
    fn revision_floor_unsaved(
        &mut self,
        _reason: myxstream_store::FailureReason,
    ) -> Option<Vec<DeckStoreStatus>> {
        None
    }

    /// After an `Applied` commit: the reset whose first-run write did not
    /// land, with the file then on disk. The engine records it on the
    /// adopted first-run document. The default covers test writers.
    fn take_unwritten_reset(&mut self) -> Option<UnwrittenReset> {
        None
    }
}

/// A committed reset whose first-run write failed after the
/// catalogue commit: the deck stays first run, and `on_disk` is the file the
/// writer re-read afterwards (`None` for no file), its true before-document.
#[derive(Debug)]
pub(crate) struct UnwrittenReset {
    pub(crate) device: Id,
    pub(crate) on_disk: Option<Vec<u8>>,
}

#[derive(Debug)]
pub(crate) struct RestoreOutcome {
    pub(crate) catalog: Catalog,
    pub(crate) settings: BTreeMap<Id, DeviceSettingsDocument>,
    pub(crate) store_problems: Vec<DeckStoreStatus>,
    pub(crate) status: DeckStoreStatus,
}

/// Result of persistence after the writer has repaired any reread-required
/// gate.  A reconciliation is authoritative disk state and must be adopted
/// before the request error is returned.
#[derive(Debug)]
pub(crate) enum CommitOutcome {
    Applied {
        store_problems: Vec<DeckStoreStatus>,
    },
    Reconciled {
        catalog: Catalog,
        settings: BTreeMap<Id, DeviceSettingsDocument>,
        store_problems: Vec<DeckStoreStatus>,
        error: DeckError,
    },
    Failed {
        store_problems: Vec<DeckStoreStatus>,
        error: DeckError,
    },
}

/// A device-settings change admitted together with the candidate snapshot.
#[derive(Clone, Debug)]
pub(crate) enum SettingsChange {
    Put {
        device: Id,
        before: Option<Vec<u8>>,
        bytes: Vec<u8>,
    },
    Remove {
        device: Id,
        previous: Option<Vec<u8>>,
        removes_device: bool,
    },
    /// Replace a retained device's settings only after its catalogue reset
    /// has been published. This deliberately remains outside the restore
    /// journal: reset gets the same catalogue-first boundary as
    /// removal, while the replacement bytes make the device immediately
    /// usable as a first plug.
    Reset {
        device: Id,
        previous: Option<Vec<u8>>,
        bytes: Vec<u8>,
    },
}

/// Bytes to publish before the actor adopts a candidate.
#[derive(Clone, Debug, Default)]
pub(crate) struct Persistence {
    pub(crate) catalog: Option<Arc<Vec<u8>>>,
    pub(crate) settings: Option<SettingsChange>,
}

#[derive(Debug, Default, Eq, PartialEq)]
enum RecoveryState {
    #[default]
    Ready,
    Needed,
}

/// The real `deck-state.json` target, armed only by a successful load.
#[derive(Debug)]
pub(crate) struct AtomicCatalog {
    roots: ResolvedRoots,
    catalog_bytes: Arc<Vec<u8>>,
    catalog_present: bool,
    catalog_gate: PersistAfterLoad,
    settings_gates: BTreeMap<Id, PersistAfterLoad>,
    store_problems: Vec<DeckStoreStatus>,
    /// A durable prepared journal exists and startup recovery is now the
    /// sole writer allowed to complete it.
    pending_journal: Option<Id>,
    /// D7 found a journal that startup could not complete. Unlike an
    /// in-process uncertain commit, the fallback has no admitted device id,
    /// but online restore must still refuse until recovery succeeds.
    recovery: RecoveryState,
    /// This writer added the failed deck-state row after a pre-commit journal
    /// failure. Load-time failures are never cleared by a later save.
    catalog_failure_owned: bool,
    /// The last commit's reset whose first-run write did not land.
    unwritten_reset: Option<UnwrittenReset>,
    #[cfg(test)]
    faults: TestFaults,
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
use fixture_tests::TestFaults;
