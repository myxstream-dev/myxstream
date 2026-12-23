//! Offline `.bak` restore, with recovery first.

use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::Path;

use myxstream_core::roots::inventory::Store;
use myxstream_deck_model::codec::deck_state::{Catalog, DeckState};
use myxstream_deck_model::codec::values::Revision;
use myxstream_ipc::config_tool::{RestoreOutcome, RestoreReport, ToolComponent};
use myxstream_ipc::dto::deck::errors::{invalid_backup, no_backup, not_saved};
use myxstream_ipc::dto::deck::store::BackupStore;
use myxstream_ipc::error::RpcError;
use myxstream_ipc::types::{StoreItemId, StoreName};
use myxstream_store::atomic::{AtomicConfig, Loaded, PersistAfterLoad};
use myxstream_store::locks::{InstanceLock, LockSet, PluginSettingsItem};
use myxstream_store::restore::{Committed, RestoreError, Restored};
use myxstream_store::roots::Roots;
use myxstream_store::{FailureReason, StoreError};

use super::NoReport;
use super::output::{reason_token, report_path};
use crate::recovery;
use crate::stores::{self, Failure};
use crate::wire::store_failure;

const UNSAFE_DIR_BITS: u32 = 0o022;

pub(super) fn run(
    roots: &Roots,
    store: BackupStore,
    item: Option<&str>,
) -> Result<RestoreReport, NoReport> {
    let core = Store::from(store.name());
    let item_id = checked_item(store, item)?;
    let path = roots.store_path(core, item);
    let report_path = report_path(&path)?;
    let (outcome, error) = restore(roots, store, item);
    log(core, report_path.as_str(), outcome, error.as_ref());
    RestoreReport::new(
        ToolComponent::Deck,
        StoreName::from(core),
        item_id,
        report_path,
        outcome,
        error,
    )
    .map_err(|_| NoReport::Invariant)
}

fn checked_item(store: BackupStore, item: Option<&str>) -> Result<Option<StoreItemId>, NoReport> {
    let takes_item = matches!(
        store,
        BackupStore::DeviceSettings | BackupStore::PluginSettings
    );
    if item.is_some() != takes_item {
        return Err(NoReport::Invariant);
    }
    item.map(StoreItemId::new)
        .transpose()
        .map_err(|_| NoReport::Invariant)
}

fn restore(
    roots: &Roots,
    store: BackupStore,
    item: Option<&str>,
) -> (RestoreOutcome, Option<RpcError>) {
    if !runtime_dir_is_private(roots.runtime_dir()) {
        tracing::warn!(path = %roots.runtime_dir().display(), "the runtime directory is not a private directory of this user");
        return (RestoreOutcome::LockFailed, None);
    }
    let _instance = match InstanceLock::acquire(&roots.deck_lock_path()) {
        Ok(lock) => lock,
        Err(StoreError::LockContended) => return (RestoreOutcome::DaemonRunning, None),
        Err(_) => return (RestoreOutcome::LockFailed, None),
    };
    match recovery::complete(roots) {
        Ok(completed) if completed.journals > 0 => {
            tracing::info!(
                journals = completed.journals,
                "interrupted device restore was completed"
            );
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(journal = %error.journal.display(), "pending restore journal could not be completed");
            return (
                RestoreOutcome::Refused,
                Some(not_saved(
                    myxstream_ipc::dto::deck::values::DeckStore::DeckState,
                    None,
                )),
            );
        }
    }
    match restore_locked(roots, store, item) {
        Ended::Restored => (RestoreOutcome::Restored, None),
        Ended::Unconfirmed => (RestoreOutcome::Unconfirmed, None),
        Ended::Refused(refusal) => (
            RestoreOutcome::Refused,
            Some(refusal.error(store, item.and_then(store_item).as_ref())),
        ),
    }
}

fn store_item(item: &str) -> Option<StoreItemId> {
    StoreItemId::new(item).ok()
}

#[derive(Debug, Eq, PartialEq)]
enum Ended {
    Restored,
    Unconfirmed,
    Refused(Refusal),
}

#[derive(Debug, Eq, PartialEq)]
enum Refusal {
    NoBackup,
    InvalidBackup { reason: FailureReason },
    NotPublished,
}

impl Refusal {
    fn error(&self, store: BackupStore, item: Option<&StoreItemId>) -> RpcError {
        match self {
            Self::NoBackup => no_backup(store, item),
            Self::InvalidBackup { reason } => invalid_backup(store, item, store_failure(*reason)),
            Self::NotPublished => not_saved(store.store(), item),
        }
    }
}

fn restore_locked(roots: &Roots, store: BackupStore, item: Option<&str>) -> Ended {
    let core = Store::from(store.name());
    let file = match config(roots, core, item) {
        Ok(file) => file,
        Err(error) => {
            tracing::warn!(
                reason = reason_token(error.failure_reason()),
                "store cannot be addressed"
            );
            return Ended::Refused(Refusal::NotPublished);
        }
    };
    // clone: the lock set owns the addressed store's lock name.
    let locks = match LockSet::exclusive(roots, [file.lock().clone()]) {
        Ok(locks) => locks,
        Err(error) => {
            tracing::warn!(
                reason = reason_token(error.failure_reason()),
                "store lock failed"
            );
            return Ended::Refused(Refusal::NotPublished);
        }
    };
    let mut gate = PersistAfterLoad::default();
    let mut rejected: Option<Failure> = None;
    // The primary's revision, read under the same locks before it is
    // replaced. `None` when it is not even strict JSON (the
    // documented limit).
    let primary = (core == Store::DeckState)
        .then(|| replaced_primary(roots, &file, &locks))
        .flatten();
    let mut published: Option<Catalog> = None;
    let restored = file.restore_backup(&locks, &mut gate, |bytes| {
        stores::validate(roots, core, item, bytes, &locks)
            .map(|decoded| {
                if let stores::Decoded::DeckState(catalog) = decoded {
                    published = Some(catalog);
                }
            })
            .map_err(|failure| {
                let reason = failure.reason;
                rejected = Some(failure);
                reason
            })
    });
    let outcome = ended(restored, rejected.as_ref());
    match (outcome, primary, published) {
        (Ended::Restored, Some(primary), Some(published)) => {
            raise_restored_revision(&file, &locks, &mut gate, &primary, &published)
        }
        (outcome, ..) => outcome,
    }
}

/// What the restore replaces: the root revision of a primary that is
/// strict JSON, and the catalogue itself when it also passes deckd's load.
#[derive(Debug)]
struct Replaced {
    revision: Revision,
    catalog: Option<Catalog>,
}

/// The primary's floor, or `None` when it is absent, unsafe, over its cap
/// or not strict JSON. A primary that fails validation still gives its root
/// revision: reading it can only raise the restored one.
fn replaced_primary(roots: &Roots, file: &AtomicConfig, locks: &LockSet) -> Option<Replaced> {
    let Ok(Loaded::Primary { bytes, .. }) = file.load(locks) else {
        return None;
    };
    let revision = DeckState::stored_revision(&bytes)?;
    let catalog = match stores::validate(roots, Store::DeckState, None, &bytes, locks) {
        Ok(stores::Decoded::DeckState(catalog)) => Some(catalog),
        _ => None,
    };
    Some(Replaced { revision, catalog })
}

/// A restored `deck_state` that differs from
/// the readable primary it replaced takes max(primary + 1, its own)
/// revision, written by a revision-only commit, so deckd's next start
/// never reuses a revision the replaced file had reached. The `.bak` keeps
/// its bytes. If that commit fails, the backup is restored at its own
/// revision and the report says `unconfirmed`.
fn raise_restored_revision(
    file: &AtomicConfig,
    locks: &LockSet,
    gate: &mut PersistAfterLoad,
    primary: &Replaced,
    published: &Catalog,
) -> Ended {
    if primary.catalog.as_ref() == Some(published) {
        return Ended::Restored;
    }
    let Some(floor) = primary.revision.next() else {
        return Ended::Restored;
    };
    let bytes = match published.prepare_revision_floor(floor) {
        Ok(Some((_, bytes))) => bytes,
        Ok(None) => return Ended::Restored,
        Err(_) => {
            tracing::warn!("the restored catalogue revision could not be raised");
            return Ended::Unconfirmed;
        }
    };
    match file.commit(locks, gate, &bytes) {
        Ok(_) => {
            tracing::info!(
                revision = floor.get(),
                "raised the restored catalogue revision above the replaced file's"
            );
            Ended::Restored
        }
        Err(error) => {
            tracing::warn!(
                reason = reason_token(error.failure_reason()),
                "the restored catalogue revision could not be raised"
            );
            Ended::Unconfirmed
        }
    }
}

fn config(roots: &Roots, store: Store, item: Option<&str>) -> Result<AtomicConfig, StoreError> {
    if store == Store::PluginSettings {
        let item = PluginSettingsItem::from_user(item.ok_or(StoreError::InvalidItem)?)?;
        AtomicConfig::plugin_settings(roots, &item)
    } else {
        AtomicConfig::for_store(roots, store, item)
    }
}

fn ended(restored: Result<Restored, RestoreError>, rejected: Option<&Failure>) -> Ended {
    let error = match restored {
        Ok(restored) => {
            if let Some(preserved) = restored.preserved {
                tracing::info!(path = %preserved.display(), "previous primary preserved");
            }
            return Ended::Restored;
        }
        Err(error) => error,
    };
    match error {
        RestoreError::NoBackup => {
            tracing::warn!(reason = "no_backup", "there is no backup to restore");
            Ended::Refused(Refusal::NoBackup)
        }
        RestoreError::InvalidBackup { reason } => {
            let reason = rejected.map_or(reason, |failure| failure.reason);
            tracing::warn!(
                reason = reason_token(reason),
                at = rejected
                    .and_then(|failure| failure.at.as_deref())
                    .unwrap_or(""),
                "the backup fails its load"
            );
            Ended::Refused(Refusal::InvalidBackup { reason })
        }
        RestoreError::NotRestored { source } => {
            tracing::warn!(
                reason = reason_token(source.failure_reason()),
                "the backup was not published; nothing was changed"
            );
            Ended::Refused(Refusal::NotPublished)
        }
        RestoreError::MovedAsideNotPublished { preserved, source } => {
            tracing::warn!(
                reason = reason_token(source.failure_reason()),
                preserved = %preserved.display(),
                "the primary was moved aside, but the backup was not published"
            );
            Ended::Refused(Refusal::NotPublished)
        }
        RestoreError::DurabilityUncertain { source } => {
            tracing::warn!(
                reason = reason_token(source.failure_reason()),
                "the backup is published, but its durability is uncertain"
            );
            Ended::Unconfirmed
        }
        RestoreError::ReloadFailed { reason } => {
            tracing::warn!(
                reason = reason_token(reason),
                "the backup is published, but it did not reload"
            );
            Ended::Unconfirmed
        }
        other => {
            tracing::warn!(committed = ?other.committed(), "the restore did not complete");
            if other.committed() == Committed::BackupPublished {
                Ended::Unconfirmed
            } else {
                Ended::Refused(Refusal::NotPublished)
            }
        }
    }
}

fn log(store: Store, path: &str, outcome: RestoreOutcome, error: Option<&RpcError>) {
    let store = store.token();
    match outcome {
        RestoreOutcome::Restored => tracing::info!(store, path, "restored the backup"),
        RestoreOutcome::Unconfirmed => tracing::warn!(
            store,
            path,
            "the backup was restored, but it could not be confirmed on disk"
        ),
        RestoreOutcome::Refused => tracing::warn!(
            store,
            path,
            error = error.map_or("", RpcError::message_text),
            "restore refused"
        ),
        RestoreOutcome::DaemonRunning => tracing::warn!(
            store,
            path,
            "the instance lock is held by the daemon or another restore; nothing was changed"
        ),
        RestoreOutcome::LockFailed => tracing::warn!(
            store,
            path,
            "the instance lock could not be taken; nothing was changed"
        ),
    }
}

fn runtime_dir_is_private(runtime_dir: &Path) -> bool {
    let metadata = match fs::symlink_metadata(runtime_dir) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if DirBuilder::new().mode(0o700).create(runtime_dir).is_err() {
                return false;
            }
            match fs::symlink_metadata(runtime_dir) {
                Ok(metadata) => metadata,
                Err(_) => return false,
            }
        }
        Err(_) => return false,
    };
    metadata.file_type().is_dir()
        && metadata.uid() == rustix::process::geteuid().as_raw()
        && metadata.mode() & UNSAFE_DIR_BITS == 0
}

#[cfg(test)]
mod tests;
