//! `check-config`.
//!
//! One store at a time, in `StoreName` order:
//!
//! 1. Take the store's lock set shared, all-or-nothing, on existing lock
//!    files only, within the bounded wait; otherwise the store is `busy`.
//!    audiod's stores read no other store for reference checks, so each set
//!    is the store's own lock.
//! 2. Read the primary ([`stores::read`]) and the sibling `.bak` under it,
//!    then release it.
//! 3. Decode ([`stores::decode`]): the startup load's own steps. A failure
//!    judges the backup exactly as a restore would, without writing.
//!
//! Nothing is created or written: no lock file, directory or store file.

use myxstream_core::roots::Roots;
use myxstream_core::roots::inventory::Store;
use myxstream_ipc::config_tool::{
    BackupState, CheckReport, CheckState, FailureReport, ReportPath, StoreCheck, ToolComponent,
};
use myxstream_ipc::types::{Count, StoreName};
use myxstream_store::atomic::{AtomicConfig, Loaded};
use myxstream_store::locks::{LockSet, SharedWait};
use myxstream_store::{FailureReason, StoreError};

use super::NoReport;
use super::output::report_path;
use crate::stores::{self, Failure};
use crate::wire::state::store_failure;

/// Checks every audiod store and builds the report.
pub(super) fn run(roots: &Roots, wait: SharedWait) -> Result<CheckReport, NoReport> {
    let mut checks = Vec::with_capacity(stores::STORES.len());
    for store in stores::STORES {
        checks.push(check_store(roots, store, wait)?);
    }
    CheckReport::new(ToolComponent::Audio, checks).map_err(|_| NoReport::Invariant)
}

/// What a check found for one single-file store.
#[derive(Debug)]
enum Verdict {
    /// The load would arm the file.
    Valid,
    /// Neither a primary nor a backup exists.
    FirstRun,
    /// The load fails; the backup as a restore would judge it.
    Failed { failure: Failure, backup: Backup },
    /// The lock set was not obtained in time.
    Busy,
}

/// The sibling `.bak` of a failed store.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Backup {
    Valid,
    Invalid(FailureReason),
    Absent,
}

fn check_store(roots: &Roots, store: Store, wait: SharedWait) -> Result<StoreCheck, NoReport> {
    let path = report_path(&roots.store_path(store, None))?;
    let verdict = judge(roots, store, wait);
    log(store, &path, &verdict);
    Ok(store_check(store, path, verdict))
}

fn judge(roots: &Roots, store: Store, wait: SharedWait) -> Verdict {
    let file = match AtomicConfig::for_store(roots, store, None) {
        Ok(file) => file,
        Err(error) => return unreadable(&error),
    };
    // clone: the lock set takes its names by value; the file keeps its own.
    let locks = match LockSet::shared_existing(roots, [file.lock().clone()], wait) {
        Ok(locks) => locks,
        Err(StoreError::Busy) => return Verdict::Busy,
        Err(error) => return unreadable(&error),
    };
    let primary = stores::read(&file, &locks);
    let backup = file.read_backup(&locks);
    // Every byte is read: release the set before validating.
    drop(locks);
    let failure = match primary {
        Ok(Loaded::FirstRun { .. }) => return Verdict::FirstRun,
        Ok(Loaded::Primary { bytes, .. }) => match stores::decode(store, &bytes) {
            Ok(_) => return Verdict::Valid,
            Err(failure) => failure,
        },
        Ok(Loaded::RecoveryNeeded) => Failure::reason(FailureReason::RecoveryNeeded),
        Err(reason) => Failure::reason(reason),
    };
    let backup = match backup {
        Ok(None) => Backup::Absent,
        Ok(Some(bytes)) => match stores::decode(store, &bytes) {
            Ok(_) => Backup::Valid,
            Err(failure) => Backup::Invalid(failure.reason),
        },
        Err(error) => Backup::Invalid(error.failure_reason()),
    };
    Verdict::Failed { failure, backup }
}

/// The store's file or lock cannot be reached safely (a symlinked or
/// non-regular lock file, an unsafe parent): the load fails the same way,
/// and so would a restore, so the backup is judged invalid for that reason.
fn unreadable(error: &StoreError) -> Verdict {
    let reason = error.failure_reason();
    Verdict::Failed {
        failure: Failure::reason(reason),
        backup: Backup::Invalid(reason),
    }
}

fn store_check(store: Store, path: ReportPath, verdict: Verdict) -> StoreCheck {
    let (state, items, failures) = match verdict {
        Verdict::Valid => (CheckState::Valid, 1, Vec::new()),
        Verdict::FirstRun => (CheckState::FirstRun, 0, Vec::new()),
        Verdict::Busy => (CheckState::Busy, 0, Vec::new()),
        Verdict::Failed { failure, backup } => {
            let (backup, backup_reason) = match backup {
                Backup::Valid => (BackupState::Valid, None),
                Backup::Invalid(reason) => (BackupState::Invalid, Some(store_failure(reason))),
                Backup::Absent => (BackupState::Absent, None),
            };
            let failure = FailureReport {
                item_id: None,
                // clone: the store's path names both the store and its one failure.
                path: path.clone(),
                reason: store_failure(failure.reason),
                backup,
                backup_reason,
            };
            (CheckState::Failed, 1, vec![failure])
        }
    };
    let failed = failures.len();
    StoreCheck {
        store: StoreName::from(store),
        path,
        state,
        items: count(items),
        failed_count: count(failed),
        failures,
        warnings: myxstream_ipc::dto::deck::common::StoredIssues::default(),
        more_warnings: Count::ZERO,
    }
}

/// A small count (0 or 1 here) as a wire `Count`.
fn count(value: usize) -> Count {
    u64::try_from(value)
        .ok()
        .and_then(Count::new)
        .unwrap_or(Count::MAX)
}

fn log(store: Store, path: &ReportPath, verdict: &Verdict) {
    let store = store.token();
    let path = path.as_str();
    match verdict {
        Verdict::Valid => tracing::debug!(store, path, "valid"),
        Verdict::FirstRun => tracing::debug!(store, path, "not created yet"),
        Verdict::Busy => tracing::warn!(
            store,
            path,
            "store locks not obtained within 5 s; not checked"
        ),
        Verdict::Failed { failure, backup } => {
            let backup_state = match backup {
                Backup::Valid => "valid",
                Backup::Invalid(_) => "invalid",
                Backup::Absent => "absent",
            };
            let backup_reason = match backup {
                Backup::Invalid(reason) => stores::reason_token(*reason),
                Backup::Valid | Backup::Absent => "",
            };
            tracing::warn!(
                store,
                path,
                reason = stores::reason_token(failure.reason),
                at = failure.at.as_deref().unwrap_or(""),
                backup = backup_state,
                backup_reason,
                "store fails its load"
            );
        }
    }
}
