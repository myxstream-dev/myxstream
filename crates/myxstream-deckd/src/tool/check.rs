//! Read-only deck-store check, with a simulation of recovery.

use std::collections::BTreeSet;
use std::fs;

use myxstream_core::roots::inventory::{Store, is_settings_stem};
use myxstream_core::values::Id;
use myxstream_deck_model::codec::deck_state::DeckState;
use myxstream_ipc::config_tool::{
    BackupState, CheckReport, CheckState, FailureReport, MAX_LISTED_FAILURES, StoreCheck,
    ToolComponent,
};
use myxstream_ipc::types::{Count, StoreItemId, StoreName};
use myxstream_store::atomic::{AtomicConfig, Loaded};
use myxstream_store::locks::{LockSet, PluginSettingsItem, SharedWait};
use myxstream_store::roots::{Roots, trusted_base};
use myxstream_store::tree::{EntryKind, list_directory};
use myxstream_store::{FailureReason, StoreError};

use super::NoReport;
use super::output::{reason_token, report_path};
use crate::recovery::{self, RecoveryError, Simulation};
use crate::stores::{self, Failure};
use crate::wire::store_failure;

pub(crate) fn run(roots: &Roots) -> Result<CheckReport, NoReport> {
    let recovery = recovery::simulate(roots);
    let simulation = recovery.as_ref().ok();
    let recovery_error = recovery.as_ref().err();
    if let Some(error) = recovery_error {
        tracing::warn!(journal = %error.journal.display(), "pending restore journal needs recovery");
    }
    let mut checks = Vec::with_capacity(stores::STORES.len());
    for store in stores::STORES {
        checks.push(check_store(roots, store, simulation, recovery_error)?);
    }
    CheckReport::new(ToolComponent::Deck, checks).map_err(|_| NoReport::Invariant)
}

#[derive(Clone, Debug)]
struct Failed {
    item: Option<String>,
    path: std::path::PathBuf,
    failure: Failure,
    backup: Backup,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Backup {
    Valid,
    Invalid(FailureReason),
    Absent,
    NotKept,
}

enum Verdict {
    Valid(usize),
    Usable(usize, Vec<myxstream_ipc::dto::deck::common::StoredIssue>),
    FirstRun,
    Busy,
    Failed { items: usize, failures: Vec<Failed> },
}

fn check_store(
    roots: &Roots,
    store: Store,
    simulation: Option<&Simulation>,
    recovery_error: Option<&RecoveryError>,
) -> Result<StoreCheck, NoReport> {
    let path = roots.store_path(store, None);
    let report = report_path(&path)?;
    let verdict = match store {
        Store::DeckdPresentation
        | Store::DeckdSettings
        | Store::DeckState
        | Store::AssetIndex
        | Store::CacheIndex => judge_atomic(roots, store, None, simulation),
        Store::DeviceSettings => judge_device_settings(roots, simulation),
        Store::PluginSettings => judge_atomic_items(roots, store, simulation),
        _ => Verdict::Failed {
            items: 0,
            failures: vec![Failed {
                item: None,
                path,
                failure: Failure::reason(FailureReason::Bounds),
                backup: Backup::NotKept,
            }],
        },
    };
    let verdict = apply_recovery_failure(store, roots, verdict, recovery_error);
    log(store, &verdict);
    build(store, report, verdict)
}

fn judge_atomic(
    roots: &Roots,
    store: Store,
    item: Option<&str>,
    simulation: Option<&Simulation>,
) -> Verdict {
    let file = match config(roots, store, item) {
        Ok(file) => file,
        Err(error) => return store_level(roots, store, error.failure_reason()),
    };
    // clone: the lock set holds the store lock independently of the file.
    let locks = match LockSet::shared_existing(roots, [file.lock().clone()], SharedWait::STANDARD) {
        Ok(locks) => locks,
        Err(StoreError::Busy) => return Verdict::Busy,
        Err(error) => return store_level(roots, store, error.failure_reason()),
    };
    judge_atomic_locked(roots, &file, store, item, simulation, &locks)
}

fn judge_atomic_locked(
    roots: &Roots,
    file: &AtomicConfig,
    store: Store,
    item: Option<&str>,
    simulation: Option<&Simulation>,
    locks: &LockSet,
) -> Verdict {
    if simulation.is_some_and(|simulation| simulation.removed.contains(file.path())) {
        return Verdict::FirstRun;
    }
    let overlay = simulation.and_then(|simulation| simulation.overlays.get(file.path()));
    let primary = overlay.map_or_else(
        || stores::read(file, locks),
        |bytes| {
            Ok(Loaded::Primary {
                // clone: the simulated primary owns recovery's projected bytes.
                bytes: bytes.clone(),
                // The synthetic snapshot is never persisted; obtain a real one
                // only to satisfy the variant, then replace its bytes below.
                snapshot: match file.load(locks) {
                    Ok(Loaded::Primary { snapshot, .. } | Loaded::FirstRun { snapshot }) => {
                        snapshot
                    }
                    _ => return Err(FailureReason::RecoveryNeeded),
                },
            })
        },
    );
    let backup = file.read_backup(locks);
    let failure = match primary {
        Ok(Loaded::FirstRun { .. }) => return Verdict::FirstRun,
        Ok(Loaded::Primary { bytes, .. }) => {
            match stores::validate(roots, store, item, &bytes, locks) {
                Ok(stores::Decoded::DeckState(catalog)) => {
                    let issues: Vec<_> = catalog
                        .state()
                        .collections
                        .values()
                        .flat_map(|collection| crate::wire::stored_collection_issues(collection))
                        .chain(
                            catalog
                                .state()
                                .devices
                                .values()
                                .filter_map(crate::wire::stored_device_issue),
                        )
                        .collect();
                    return if issues.is_empty() {
                        Verdict::Valid(1)
                    } else {
                        Verdict::Usable(1, issues)
                    };
                }
                Ok(_) => return Verdict::Valid(1),
                Err(failure) => failure,
            }
        }
        Ok(Loaded::RecoveryNeeded) => Failure::reason(FailureReason::RecoveryNeeded),
        Err(reason) => Failure::reason(reason),
    };
    let backup = match backup {
        Ok(None) => Backup::Absent,
        Ok(Some(bytes)) => match stores::validate(roots, store, item, &bytes, locks) {
            Ok(_) => Backup::Valid,
            Err(failure) => Backup::Invalid(failure.reason),
        },
        Err(error) => Backup::Invalid(error.failure_reason()),
    };
    Verdict::Failed {
        items: 1,
        failures: vec![Failed {
            item: item.map(str::to_owned),
            path: file.path().to_path_buf(),
            failure,
            backup,
        }],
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

fn judge_device_settings(roots: &Roots, simulation: Option<&Simulation>) -> Verdict {
    let directory = roots.store_path(Store::DeviceSettings, None);
    let items = match item_names(roots, Store::DeviceSettings, simulation) {
        Ok(items) => items,
        Err(reason) => return store_level(roots, Store::DeviceSettings, reason),
    };
    let catalog = match config(roots, Store::DeckState, None) {
        Ok(file) => file,
        Err(error) => return store_level(roots, Store::DeviceSettings, error.failure_reason()),
    };
    let mut files = Vec::with_capacity(items.len());
    for item in items {
        match config(roots, Store::DeviceSettings, Some(&item)) {
            Ok(file) => files.push((item, file)),
            Err(error) => {
                return store_level(roots, Store::DeviceSettings, error.failure_reason());
            }
        }
    }
    let mut names = Vec::with_capacity(files.len().saturating_add(1));
    // clone: the combined reference-check lock set owns the deck-state name.
    names.push(catalog.lock().clone());
    for (_, file) in &files {
        // clone: the combined reference-check lock set owns every item name.
        names.push(file.lock().clone());
    }
    let locks = match LockSet::shared_existing(roots, names, SharedWait::STANDARD) {
        Ok(locks) => locks,
        Err(StoreError::Busy) => return Verdict::Busy,
        Err(error) => return store_level(roots, Store::DeviceSettings, error.failure_reason()),
    };
    let known = catalog_device_ids(&catalog, &locks, simulation);
    let mut failures = Vec::new();
    let mut count = 0_usize;
    for (item, file) in files {
        let Ok(id) = Id::new(&item) else { continue };
        if matches!(&known, CatalogDevices::Known(devices) if !devices.contains(&id)) {
            continue;
        }
        count = count.saturating_add(1);
        match judge_atomic_locked(
            roots,
            &file,
            Store::DeviceSettings,
            Some(&item),
            simulation,
            &locks,
        ) {
            Verdict::Valid(_) | Verdict::Usable(..) | Verdict::FirstRun => {}
            Verdict::Busy => return Verdict::Busy,
            Verdict::Failed {
                failures: found, ..
            } => failures.extend(found),
        }
    }
    let contained = failures.iter().all(|failure| {
        matches!(
            failure.failure.reason,
            FailureReason::Syntax
                | FailureReason::Version
                | FailureReason::Identity
                | FailureReason::Bounds
                | FailureReason::Reference
                | FailureReason::Size
        )
    });
    if !failures.is_empty() && contained && matches!(known, CatalogDevices::Known(_)) {
        let warnings: Vec<_> = failures
            .iter()
            .filter_map(|failure| {
                Some(myxstream_ipc::dto::deck::common::StoredIssue {
                    level: myxstream_ipc::dto::deck::common::StoredIssueLevel::Device,
                    reason: store_failure(failure.failure.reason),
                    path: myxstream_ipc::dto::deck::common::StoredIssuePath::shortened(&format!(
                        "device_settings.{}",
                        failure.item.as_deref()?
                    )),
                })
            })
            .collect();
        Verdict::Usable(count, warnings)
    } else if !failures.is_empty() {
        Verdict::Failed {
            items: count,
            failures,
        }
    } else if count == 0 && fs::symlink_metadata(directory).is_err() {
        Verdict::FirstRun
    } else {
        Verdict::Valid(count)
    }
}

enum CatalogDevices {
    Known(BTreeSet<Id>),
    Unknown,
}

fn catalog_device_ids(
    catalog: &AtomicConfig,
    locks: &LockSet,
    simulation: Option<&Simulation>,
) -> CatalogDevices {
    let overlay = simulation.and_then(|simulation| simulation.overlays.get(catalog.path()));
    let bytes = match overlay {
        Some(bytes) => Some(bytes.as_slice()),
        None => match catalog.load(locks) {
            Ok(Loaded::Primary { ref bytes, .. }) => return decoded_device_ids(bytes),
            Ok(Loaded::FirstRun { .. }) => {
                return CatalogDevices::Known(BTreeSet::new());
            }
            Ok(Loaded::RecoveryNeeded) | Err(_) => None,
        },
    };
    bytes.map_or(CatalogDevices::Unknown, decoded_device_ids)
}

fn decoded_device_ids(bytes: &[u8]) -> CatalogDevices {
    DeckState::decode_stored(bytes, myxstream_deck_model::codec::DECK_STATE_PARSE_BUDGET)
        .map_or(CatalogDevices::Unknown, |decoded| {
            CatalogDevices::Known(decoded.state().devices.keys().cloned().collect())
        })
}

fn judge_atomic_items(roots: &Roots, store: Store, simulation: Option<&Simulation>) -> Verdict {
    let path = roots.store_path(store, None);
    let items = match item_names(roots, store, simulation) {
        Ok(items) => items,
        Err(reason) => return store_level(roots, store, reason),
    };
    if items.is_empty() && fs::symlink_metadata(&path).is_err() {
        return Verdict::FirstRun;
    }
    let mut failures = Vec::new();
    let count = items.len();
    for item in items {
        match judge_atomic(roots, store, Some(&item), simulation) {
            Verdict::Valid(_) | Verdict::Usable(..) | Verdict::FirstRun => {}
            Verdict::Busy => return Verdict::Busy,
            Verdict::Failed {
                failures: found, ..
            } => failures.extend(found),
        }
    }
    if failures.is_empty() {
        Verdict::Valid(count)
    } else {
        Verdict::Failed {
            items: count,
            failures,
        }
    }
}

fn item_names(
    roots: &Roots,
    store: Store,
    simulation: Option<&Simulation>,
) -> Result<Vec<String>, FailureReason> {
    let directory = roots.store_path(store, None);
    let base = trusted_base(roots, &directory).map_err(|error| error.failure_reason())?;
    let entries = list_directory(&base, &directory)
        .map_err(|error| error.failure_reason())?
        .unwrap_or_default();
    let (extension, valid): (&str, fn(&str) -> bool) = match store {
        Store::DeviceSettings => (".toml", |text| Id::new(text).is_ok()),
        Store::PluginSettings => (".json", is_settings_stem),
        _ => return Err(FailureReason::Bounds),
    };
    let mut items = BTreeSet::new();
    for (name, kind) in entries {
        if kind != EntryKind::File {
            continue;
        }
        let Some(name) = name.to_str() else { continue };
        let primary = name.strip_suffix(extension);
        let backup_suffix = format!("{extension}.bak");
        let backup = name.strip_suffix(&backup_suffix);
        if let Some(stem) = primary.or(backup)
            && valid(stem)
        {
            items.insert(stem.to_owned());
        }
        // Atomic staging, preserved failures and unrelated files are not
        // load candidates; the check ignores what startup ignores.
    }
    if store == Store::DeviceSettings
        && let Some(simulation) = simulation
    {
        for target in &simulation.removed {
            let Some(stem) = target
                .parent()
                .filter(|parent| *parent == directory)
                .and_then(|_| target.file_stem())
                .and_then(|stem| stem.to_str())
            else {
                continue;
            };
            items.remove(stem);
        }
        for target in simulation.overlays.keys() {
            let Some(name) = target
                .parent()
                .filter(|parent| *parent == directory)
                .and_then(|_| target.file_name())
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".toml"))
                .filter(|stem| Id::new(*stem).is_ok())
            else {
                continue;
            };
            items.insert(name.to_owned());
        }
    }
    Ok(items.into_iter().collect())
}

fn store_level(roots: &Roots, store: Store, reason: FailureReason) -> Verdict {
    Verdict::Failed {
        items: 0,
        failures: vec![Failed {
            item: None,
            path: roots.store_path(store, None),
            failure: Failure::reason(reason),
            backup: Backup::NotKept,
        }],
    }
}

fn apply_recovery_failure(
    store: Store,
    roots: &Roots,
    mut verdict: Verdict,
    recovery: Option<&RecoveryError>,
) -> Verdict {
    let applies = store == Store::DeckState
        || (store == Store::DeviceSettings
            && recovery
                .and_then(|error| error.device_id.as_ref())
                .is_some());
    if !applies {
        return verdict;
    }
    let Some(recovery) = recovery else {
        return verdict;
    };
    let item = (store == Store::DeviceSettings)
        .then(|| recovery.device_id.as_ref().map(|id| id.as_str().to_owned()))
        .flatten();
    let path = roots.store_path(store, item.as_deref());
    let failed = Failed {
        item,
        path,
        failure: Failure::reason(FailureReason::RecoveryNeeded),
        backup: if store.keeps_backup() {
            Backup::Invalid(FailureReason::RecoveryNeeded)
        } else {
            Backup::NotKept
        },
    };
    match &mut verdict {
        Verdict::Failed { items, failures } => {
            *items = (*items).max(1);
            if let Some(existing) = failures
                .iter_mut()
                .find(|existing| existing.item == failed.item)
            {
                *existing = failed;
            } else {
                failures.push(failed);
            }
            failures.sort_by(|left, right| left.item.cmp(&right.item));
        }
        _ => {
            verdict = Verdict::Failed {
                items: 1,
                failures: vec![failed],
            };
        }
    }
    verdict
}

fn build(
    store: Store,
    path: myxstream_ipc::config_tool::ReportPath,
    verdict: Verdict,
) -> Result<StoreCheck, NoReport> {
    let (state, items, failures, warnings) = match verdict {
        Verdict::Valid(items) => (CheckState::Valid, items, Vec::new(), Vec::new()),
        Verdict::Usable(items, warnings) => (CheckState::Valid, items, Vec::new(), warnings),
        Verdict::FirstRun => (CheckState::FirstRun, 0, Vec::new(), Vec::new()),
        Verdict::Busy => (CheckState::Busy, 0, Vec::new(), Vec::new()),
        Verdict::Failed { items, failures } => (CheckState::Failed, items, failures, Vec::new()),
    };
    let (warnings, more_warnings) = myxstream_ipc::dto::deck::common::cap_stored_issues(warnings);
    let failed_count = failures.len();
    let failures = failures
        .into_iter()
        .take(MAX_LISTED_FAILURES)
        .map(|failure| {
            let item_id = failure
                .item
                .map(StoreItemId::new)
                .transpose()
                .map_err(|_| NoReport::Invariant)?;
            let (backup, backup_reason) = match failure.backup {
                Backup::Valid => (BackupState::Valid, None),
                Backup::Invalid(reason) => (BackupState::Invalid, Some(store_failure(reason))),
                Backup::Absent => (BackupState::Absent, None),
                Backup::NotKept => (BackupState::NotKept, None),
            };
            Ok(FailureReport {
                item_id,
                path: report_path(&failure.path)?,
                reason: store_failure(failure.failure.reason),
                backup,
                backup_reason,
            })
        })
        .collect::<Result<Vec<_>, NoReport>>()?;
    Ok(StoreCheck {
        store: StoreName::from(store),
        path,
        state,
        items: count(items),
        failed_count: count(failed_count),
        failures,
        warnings,
        more_warnings,
    })
}

fn count(value: usize) -> Count {
    u64::try_from(value)
        .ok()
        .and_then(Count::new)
        .unwrap_or(Count::MAX)
}

fn log(store: Store, verdict: &Verdict) {
    match verdict {
        Verdict::Failed { failures, .. } => {
            let reason = failures
                .first()
                .map_or("io", |failure| reason_token(failure.failure.reason));
            tracing::warn!(store = store.token(), reason, "store fails its load");
        }
        Verdict::Busy => tracing::warn!(store = store.token(), "store is busy"),
        Verdict::Usable(_, issues) => tracing::warn!(
            store = store.token(),
            count = issues.len(),
            "store loaded with invalid records"
        ),
        Verdict::Valid(_) | Verdict::FirstRun => {}
    }
}

#[cfg(test)]
mod tests;
