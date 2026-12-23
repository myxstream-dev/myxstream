//! `restore-backup`.
//!
//! 1. Check (or create `0700`) the runtime directory `R`.
//! 2. Without blocking, the instance lock, so the service
//!    cannot start mid-restore. Contended → `daemon_running`; any other
//!    failure of steps 1–2 → `lock_failed`. Never exit 4.
//! 3. The store's exclusive lock, then `AtomicConfig::restore_backup` with
//!    [`stores::decode`] as the validator: the same procedure and the same
//!    refusals as `store.restoreBackup` (no backup, invalid backup, not
//!    published, and the entity or state budget refusal for a backup over the
//!    wire budgets). A published backup whose
//!    durability or reload is unconfirmed is the outcome `unconfirmed`.
//!
//! Nothing is applied live: nothing is running. The next start loads the
//! restored file.

use std::convert::Infallible;

use myxstream_core::roots::Roots;
use myxstream_core::roots::inventory::Store;
use myxstream_ipc::config_tool::{RestoreOutcome, RestoreReport, ToolComponent};
use myxstream_ipc::dto::audio::errors::{backup_not_published, invalid_backup, no_backup};
use myxstream_ipc::dto::audio::model::AudioStore;
use myxstream_ipc::error::{RpcError, ToRpc};
use myxstream_ipc::server::check_runtime_dir;
use myxstream_ipc::types::StoreName;
use myxstream_store::locks::InstanceLock;
use myxstream_store::restore::Committed;
use myxstream_store::{FailureReason, StoreError};

use super::NoReport;
use super::output::report_path;
use crate::wire::budget::BudgetExcess;
use crate::wire::state::store_failure;

/// Restores `store`'s backup and builds the report.
pub(super) fn run(roots: &Roots, store: AudioStore) -> Result<RestoreReport, NoReport> {
    let name = StoreName::from(store);
    let core = Store::from(name);
    let path = report_path(&roots.store_path(core, None))?;
    let (outcome, error) = restore(roots, store, core);
    log(core, path.as_str(), outcome, error.as_ref());
    RestoreReport::new(ToolComponent::Audio, name, None, path, outcome, error)
        .map_err(|_| NoReport::Invariant)
}

fn restore(roots: &Roots, store: AudioStore, core: Store) -> (RestoreOutcome, Option<RpcError>) {
    if check_runtime_dir::<Infallible>(roots.runtime_dir()).is_err() {
        tracing::warn!(
            path = %roots.runtime_dir().display(),
            "the runtime directory is not a private directory of this user"
        );
        return (RestoreOutcome::LockFailed, None);
    }
    // Held for the whole restore: the service cannot start meanwhile.
    let _instance = match InstanceLock::acquire(&roots.audio_lock_path()) {
        Ok(lock) => lock,
        Err(StoreError::LockContended) => return (RestoreOutcome::DaemonRunning, None),
        Err(_) => return (RestoreOutcome::LockFailed, None),
    };
    match restore_locked(roots, core) {
        Ended::Restored => (RestoreOutcome::Restored, None),
        Ended::Unconfirmed => (RestoreOutcome::Unconfirmed, None),
        Ended::Refused(refusal) => (RestoreOutcome::Refused, Some(refusal.error(store))),
    }
}

/// How a restore under the instance lock ended.
#[derive(Debug, Eq, PartialEq)]
enum Ended {
    /// Published, reloaded and validated.
    Restored,
    /// The backup's bytes are published, but their durability or the reload
    /// could not be confirmed (outcome `unconfirmed`).
    Unconfirmed,
    /// Refused with a fixed error.
    Refused(Refusal),
}

/// Why a restore was refused, before its `ErrorObject` is built.
#[derive(Debug, Eq, PartialEq)]
enum Refusal {
    NoBackup,
    InvalidBackup(FailureReason),
    /// The backup is over a wire budget (the first over-budget entity's kind,
    /// or the whole state).
    OverBudget(BudgetExcess),
    /// The store's lock or the publication failed (nothing was
    /// published; the primary may have been moved aside).
    NotPublished,
}

impl Refusal {
    /// The `ErrorObject` `store.restoreBackup` returns for the same
    /// condition, from the one fixed-text table.
    fn error(&self, store: AudioStore) -> RpcError {
        match self {
            Self::NoBackup => no_backup(store),
            Self::InvalidBackup(reason) => invalid_backup(store, store_failure(*reason)),
            Self::OverBudget(excess) => excess.refusal().to_rpc(),
            Self::NotPublished => backup_not_published(store),
        }
    }
}

fn restore_locked(roots: &Roots, store: Store) -> Ended {
    ended(crate::restore::restore_store(roots, store))
}

fn ended(result: Result<crate::restore::RestoredStore, crate::restore::RestoreFailure>) -> Ended {
    match result {
        Ok(_) => Ended::Restored,
        Err(failure) if failure.committed == Committed::BackupPublished => Ended::Unconfirmed,
        Err(failure) => Ended::Refused(match failure.error {
            crate::error::AudioError::NoBackup { .. } => Refusal::NoBackup,
            crate::error::AudioError::InvalidBackup { reason, .. } => {
                Refusal::InvalidBackup(reason)
            }
            crate::error::AudioError::ItemTooLarge(_) => {
                Refusal::OverBudget(failure.budget.unwrap_or(BudgetExcess::Model))
            }
            crate::error::AudioError::MixerStateTooLarge => {
                Refusal::OverBudget(BudgetExcess::Model)
            }
            _ => Refusal::NotPublished,
        }),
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

#[cfg(test)]
mod tests;
