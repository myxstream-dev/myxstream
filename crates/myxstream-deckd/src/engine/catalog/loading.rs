//! Catalogue loading, preparation, and error mapping.

use myxstream_ipc::{codec::JsonPointer, error::Reason};

use super::{
    ActionContract, Arc, AtomicCatalog, AtomicConfig, BTreeMap, BackupStore, Catalog, Commit,
    CommitError, Count, DeckError, DeckStore, DeckStoreStatus, DeviceSettingsDocument, EntryKind,
    Id, LoadChecks, LoadError, LoadReason, Loaded, LockName, LockSet, OsString, PersistAfterLoad,
    Prepared, RecoveryState, ResolvedRoots, Revision, Store, StoreError, StoreFailure, StoreItemId,
    StoreName, StoreState, StoreStatus, list_directory, remove_regular_entries, wire,
};
#[cfg(test)]
use myxstream_store::roots::Roots as StoreRoots;
use std::fmt::Write as _;

pub(super) fn merge_problems_after_restore(
    backup_store: BackupStore,
    item: Option<&str>,
    mut loaded: Vec<DeckStoreStatus>,
    prior: Vec<DeckStoreStatus>,
) -> Vec<DeckStoreStatus> {
    let restored_store = backup_store.name();
    let restored_item = item.and_then(|value| StoreItemId::new(value).ok());
    for problem in prior {
        let problem_store = problem.get().store();
        if matches!(
            problem_store,
            StoreName::DeckState | StoreName::DeviceSettings
        ) {
            continue;
        }
        let is_restored = problem_store == restored_store
            && (restored_item.is_none() || problem.get().item_id() == restored_item.as_ref());
        if !is_restored
            && !loaded.iter().any(|loaded_problem| {
                loaded_problem.get().store() == problem_store
                    && loaded_problem.get().item_id() == problem.get().item_id()
            })
        {
            loaded.push(problem);
        }
    }
    loaded.sort_by_key(|problem| {
        (
            problem.get().store(),
            problem.get().item_id().map(|item| item.as_str().to_owned()),
        )
    });
    loaded
}

pub(super) fn save_error(store: Store, item: Option<&Id>, uncertain: bool) -> DeckError {
    let store = if store == Store::DeckState {
        DeckStore::DeckState
    } else {
        DeckStore::DeviceSettings
    };
    let item = item.and_then(wire_item);
    if uncertain {
        DeckError::SaveUnconfirmed { store, item }
    } else {
        DeckError::NotSaved { store, item }
    }
}

pub(super) fn store_not_loaded(store: Store, item: Option<&Id>) -> DeckError {
    DeckError::StoreNotLoaded {
        store: if store == Store::DeckState {
            DeckStore::DeckState
        } else {
            DeckStore::DeviceSettings
        },
        item: item.and_then(wire_item),
    }
}

pub(super) fn commit_file(
    roots: &ResolvedRoots,
    store: Store,
    item: Option<&str>,
    gate: &mut PersistAfterLoad,
    bytes: &[u8],
) -> Result<(), StoreError> {
    match gate.state() {
        myxstream_store::atomic::PersistState::Unarmed => {
            return Err(StoreError::PersistenceNotArmed);
        }
        myxstream_store::atomic::PersistState::RereadRequired => {
            return Err(StoreError::RereadRequired);
        }
        myxstream_store::atomic::PersistState::Armed => {}
    }
    let file = AtomicConfig::for_store(roots, store, item)?;
    // clone: persistence state must remain owned after the current store borrow.
    let locks = LockSet::exclusive(roots, [file.lock().clone()])?;
    match file.commit(&locks, gate, bytes) {
        Ok(Commit::Published | Commit::Unchanged) => Ok(()),
        Err(error) => Err(error),
    }
}

fn wire_item(device: &Id) -> Option<myxstream_ipc::types::StoreItemId> {
    myxstream_ipc::types::StoreItemId::new(device.as_str()).ok()
}

pub(super) fn not_saved() -> DeckError {
    DeckError::NotSaved {
        store: DeckStore::DeckState,
        item: None,
    }
}

pub(super) fn journal_id() -> Result<Id, DeckError> {
    let mut raw = [0_u8; 16];
    let mut rest = &mut raw[..];
    while !rest.is_empty() {
        match rustix::rand::getrandom(&mut *rest, rustix::rand::GetRandomFlags::empty()) {
            Ok(0) => return Err(DeckError::Internal("OS randomness unavailable")),
            Ok(count) => {
                rest = rest
                    .get_mut(count..)
                    .ok_or(DeckError::Internal("OS randomness unavailable"))?;
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return Err(DeckError::Internal("OS randomness unavailable")),
        }
    }
    let mut text = String::with_capacity(32);
    for byte in raw {
        write!(&mut text, "{byte:02x}")
            .map_err(|_| DeckError::Internal("journal id formatting failed"))?;
    }
    Id::new(text).map_err(|_| DeckError::Internal("generated journal id is invalid"))
}

pub(super) fn journal_timestamp() -> Result<myxstream_ipc::types::Timestamp, DeckError> {
    let value = myxstream_core::timestamp::Timestamp::new(time::OffsetDateTime::now_utc())
        .map_err(|_| DeckError::Internal("wall clock is outside timestamp bounds"))?;
    myxstream_ipc::types::Timestamp::new(value)
        .map_err(|_| DeckError::Internal("wall clock is outside timestamp bounds"))
}

/// Startup failure. A caller that retains an unarmed writer may still expose
/// status, but must never pass it to a mutation-capable engine.
#[derive(Debug, thiserror::Error)]
pub(crate) enum CatalogLoadError {
    #[error("deck catalog store failed: {0}")]
    Store(#[from] StoreError),
    #[error("deck catalog validation failed: {0:?}")]
    Invalid(crate::stores::Failure),
    #[error("OS randomness is unavailable")]
    Random,
}

pub(crate) type LoadedCatalog = (
    Catalog,
    BTreeMap<Id, DeviceSettingsDocument>,
    Vec<DeckStoreStatus>,
    AtomicCatalog,
);

/// Load the serve snapshot without turning a damaged store into a restart
/// loop. A refused catalogue is represented by the bounded first-run model and
/// an unarmed writer, so reads and diagnostics remain available while every
/// mutation that would persist the fallback is refused because the store was not loaded.
///
/// A `deck_state` already failed by D7 (`RecoveryState::Needed`) is
/// not loaded at all: loading would arm a writer over a target the pending
/// journal still owns, and the orphan-settings sweep could delete the
/// device file the journal's after-catalog names.
pub(crate) fn load_catalog_for_serve(
    roots: &ResolvedRoots,
    startup_problems: Vec<DeckStoreStatus>,
) -> Result<LoadedCatalog, CatalogLoadError> {
    if startup_problems.iter().any(|problem| {
        problem.get().store() == StoreName::DeckState && problem.get().state() == StoreState::Failed
    }) {
        tracing::error!(
            "deck_state is held by an unrecoverable restore journal; serving an unarmed fallback"
        );
        let mut fallback = unarmed_fallback(roots, merge_problems(startup_problems, Vec::new()))?;
        fallback.3.recovery = RecoveryState::Needed;
        return Ok(fallback);
    }
    match load_catalog_resolved(roots) {
        Ok((catalog, settings, problems, mut writer)) => {
            let problems = merge_problems(problems, startup_problems);
            writer.store_problems.clone_from(&problems);
            Ok((catalog, settings, problems, writer))
        }
        Err(error) => {
            tracing::error!(%error, "deck catalog load failed; serving an unarmed fallback");
            let reason = match &error {
                CatalogLoadError::Store(error) => error.failure_reason(),
                CatalogLoadError::Invalid(failure) => failure.reason,
                CatalogLoadError::Random => myxstream_store::FailureReason::Io,
            };
            let problem = failed_store_status(roots, Store::DeckState, None, reason)?;
            unarmed_fallback(roots, merge_problems(startup_problems, vec![problem]))
        }
    }
}

/// The first-run read model behind an unarmed writer (a failed
/// load never arms persistence).
fn unarmed_fallback(
    roots: &ResolvedRoots,
    problems: Vec<DeckStoreStatus>,
) -> Result<LoadedCatalog, CatalogLoadError> {
    let catalog = Catalog::first_run();
    let bytes = catalog.encode().map_err(|_| {
        CatalogLoadError::Invalid(crate::stores::Failure::reason(
            myxstream_store::FailureReason::Bounds,
        ))
    })?;
    Ok((
        catalog,
        BTreeMap::new(),
        problems.clone(), // clone: the snapshot and unarmed writer expose identical health.
        AtomicCatalog::new(
            roots.clone(), // clone: the fallback writer owns the resolved paths.
            bytes,
            false,
            PersistAfterLoad::default(),
            BTreeMap::new(),
            problems,
        ),
    ))
}

/// Construct one failed-store row using the shared inventory path and wire
/// failure vocabulary.
pub(crate) fn failed_store_status(
    roots: &ResolvedRoots,
    store: Store,
    item: Option<&Id>,
    reason: myxstream_store::FailureReason,
) -> Result<DeckStoreStatus, CatalogLoadError> {
    let path = roots
        .store_path(store, item.map(Id::as_str))
        .to_string_lossy()
        .into_owned();
    problem_status(
        store,
        item,
        1,
        StoreState::Failed,
        Some(crate::wire::store_failure(reason)),
        path,
    )
}

pub(crate) fn add_startup_problems(
    problems: &mut Vec<DeckStoreStatus>,
    writer: &mut AtomicCatalog,
    replacements: Vec<DeckStoreStatus>,
) {
    *problems = merge_problems(std::mem::take(problems), replacements);
    writer.store_problems.clone_from(problems);
}

fn merge_problems(
    mut current: Vec<DeckStoreStatus>,
    replacements: Vec<DeckStoreStatus>,
) -> Vec<DeckStoreStatus> {
    for replacement in replacements {
        let store = replacement.get().store();
        let item = replacement.get().item_id().cloned();
        current.retain(|problem| {
            problem.get().store() != store || problem.get().item_id() != item.as_ref()
        });
        current.push(replacement);
    }
    current.sort_by_key(|problem| {
        (
            problem.get().store(),
            problem.get().item_id().map(|item| item.as_str().to_owned()),
        )
    });
    current
}

#[expect(
    clippy::too_many_lines,
    reason = "one ordered load-and-arm transaction across catalog and item stores"
)]
pub(super) fn load_catalog_resolved(
    roots: &ResolvedRoots,
) -> Result<LoadedCatalog, CatalogLoadError> {
    let file = AtomicConfig::for_store(roots, Store::DeckState, None)?;
    let locks = LockSet::exclusive(roots, [LockName::DeckState])?;
    let loaded = file.load(&locks)?;
    let mut catalog_gate = PersistAfterLoad::default();
    let (catalog, catalog_bytes, catalog_present) = match loaded {
        Loaded::Primary { bytes, snapshot } => {
            let decoded = crate::stores::validate_catalog_file(Store::DeckState, None, &bytes)
                .map_err(CatalogLoadError::Invalid)?;
            let crate::stores::Decoded::DeckState(catalog) = decoded else {
                return Err(CatalogLoadError::Invalid(crate::stores::Failure::reason(
                    myxstream_store::FailureReason::Bounds,
                )));
            };
            catalog_gate.arm(snapshot);
            (catalog, bytes, true)
        }
        Loaded::FirstRun { snapshot } => {
            let catalog = Catalog::first_run();
            wire::check_budgets(catalog.state()).map_err(|error| {
                CatalogLoadError::Invalid(crate::stores::Failure {
                    reason: crate::stores::load_reason(error.reason()),
                    at: error.path().map(str::to_owned),
                })
            })?;
            catalog_gate.arm(snapshot);
            let bytes = catalog.encode().map_err(|_| {
                CatalogLoadError::Invalid(crate::stores::Failure::reason(
                    myxstream_store::FailureReason::Bounds,
                ))
            })?;
            (catalog, bytes, false)
        }
        Loaded::RecoveryNeeded => return Err(StoreError::RecoveryNeeded.into()),
    };
    let mut settings = BTreeMap::new();
    let mut settings_gates = BTreeMap::new();
    let mut failed_settings = Vec::new();
    sweep_orphan_settings(roots, &catalog)?;
    for device in catalog.state().devices.keys() {
        let loaded = (|| {
            let settings_file =
                AtomicConfig::for_store(roots, Store::DeviceSettings, Some(device.as_str()))
                    .map_err(|error| error.failure_reason())?;
            let settings_locks = LockSet::exclusive(roots, [settings_file.lock().clone()]) // clone: the exclusive lock set owns this lock name after the config borrow ends.
                .map_err(|error| error.failure_reason())?;
            let loaded = settings_file
                .load(&settings_locks)
                .map_err(|error| error.failure_reason())?;
            let mut gate = PersistAfterLoad::default();
            let document = match loaded {
                Loaded::Primary { bytes, snapshot } => {
                    let decoded = crate::stores::validate_catalog_file(
                        Store::DeviceSettings,
                        Some(device.as_str()),
                        &bytes,
                    )
                    .map_err(|failure| failure.reason)?;
                    let crate::stores::Decoded::DeviceSettings(document) = decoded else {
                        return Err(myxstream_store::FailureReason::Bounds);
                    };
                    gate.arm(snapshot);
                    document
                }
                Loaded::FirstRun { snapshot } => {
                    gate.arm(snapshot);
                    DeviceSettingsDocument::first_run(device.clone()) // clone: the loaded settings document owns its device identity.
                }
                Loaded::RecoveryNeeded => {
                    return Err(myxstream_store::FailureReason::RecoveryNeeded);
                }
            };
            Ok((document, gate))
        })();
        match loaded {
            Ok((document, gate)) => {
                settings.insert(device.clone(), document); // clone: the loaded settings document owns its device identity.
                settings_gates.insert(device.clone(), gate); // clone: each item gate is moved into the armed writer independently.
            }
            Err(reason) => failed_settings.push((device.clone(), reason)), // clone: status owns the refused item id.
        }
    }
    let mut store_problems = Vec::new();
    for (device, reason) in &failed_settings {
        let path = roots
            .store_path(Store::DeviceSettings, Some(device.as_str()))
            .to_string_lossy()
            .into_owned();
        store_problems.push(problem_status(
            Store::DeviceSettings,
            Some(device),
            1,
            StoreState::Failed,
            Some(crate::wire::store_failure(*reason)),
            path,
        )?);
    }
    Ok((
        catalog,
        settings,
        store_problems.clone(), // clone: snapshot and writer both expose the same store health.
        AtomicCatalog::new(
            roots.clone(), // clone: the armed writer retains resolved roots beyond this load.
            catalog_bytes,
            catalog_present,
            catalog_gate,
            settings_gates,
            store_problems,
        ),
    ))
}

/// Removes item files whose device id is absent from the admitted catalog.
/// Each item lock covers both its primary and `.bak`; startup is the sole
/// catalogue owner, but offline tools may still contend on an individual file.
fn sweep_orphan_settings(roots: &ResolvedRoots, catalog: &Catalog) -> Result<(), CatalogLoadError> {
    let directory = roots.store_path(Store::DeviceSettings, None);
    let base = myxstream_store::roots::trusted_base(roots, &directory)?;
    let Some(entries) = list_directory(&base, &directory)? else {
        return Ok(());
    };
    let mut orphan_ids = std::collections::BTreeSet::new();
    for (name, kind) in entries {
        if kind != EntryKind::File {
            continue;
        }
        let Some(text) = name.to_str() else { continue };
        let primary = text.strip_suffix(".toml");
        let backup = text.strip_suffix(".toml.bak");
        let Some(stem) = primary.or(backup) else {
            continue;
        };
        let Ok(id) = Id::new(stem) else { continue };
        if !catalog.state().devices.contains_key(&id)
            && !catalog.state().collections.contains_key(&id)
        {
            orphan_ids.insert(id);
        }
    }
    for id in orphan_ids {
        let file = AtomicConfig::for_store(roots, Store::DeviceSettings, Some(id.as_str()))?;
        let _locks = LockSet::exclusive(roots, [file.lock().clone()])?; // clone: the lock set owns the descriptor through both removals.
        let primary = file
            .path()
            .file_name()
            .map(OsString::from)
            .ok_or(StoreError::InvalidItem)?;
        let mut backup = primary.clone(); // clone: primary and backup names are removed independently.
        backup.push(".bak");
        remove_regular_entries(&base, &directory, &[primary, backup])?;
    }
    Ok(())
}

pub(super) fn problem_status(
    store: Store,
    item: Option<&Id>,
    failed_count: usize,
    state: StoreState,
    reason: Option<StoreFailure>,
    path: String,
) -> Result<DeckStoreStatus, CatalogLoadError> {
    let failed_count = u64::try_from(failed_count)
        .ok()
        .and_then(Count::new)
        .ok_or_else(|| {
            CatalogLoadError::Invalid(crate::stores::Failure::reason(
                myxstream_store::FailureReason::Bounds,
            ))
        })?;
    let item = item.and_then(|id| StoreItemId::new(id.as_str()).ok());
    let status = StoreStatus::new(
        StoreName::from(store),
        item,
        failed_count,
        state,
        path,
        reason,
    )
    .map_err(|_| {
        CatalogLoadError::Invalid(crate::stores::Failure::reason(
            myxstream_store::FailureReason::Bounds,
        ))
    })?;
    DeckStoreStatus::new(status).map_err(|_| {
        CatalogLoadError::Invalid(crate::stores::Failure::reason(
            myxstream_store::FailureReason::Bounds,
        ))
    })
}

pub(super) struct Checks<'a> {
    actions: &'a dyn ActionContract,
    current: &'a myxstream_deck_model::codec::deck_state::DeckState,
    stored: crate::stores::StoredControlPolicy,
    authoring_size: std::cell::Cell<Option<usize>>,
}

impl LoadChecks for Checks<'_> {
    fn normalise_control(
        &self,
        _site: &myxstream_deck_model::codec::deck_state::ControlSite<'_>,
        control: &mut myxstream_deck_model::codec::deck_state::Control,
    ) {
        self.actions.normalise_retired(control);
    }

    fn check_control(
        &self,
        site: &myxstream_deck_model::codec::deck_state::ControlSite<'_>,
        control: &myxstream_deck_model::codec::deck_state::Control,
    ) -> bool {
        self.stored
            .accepts_at(site.device_id, site.profile_id, control)
            && (current_control(self.current, site).is_some_and(|current| current == control)
                || self.actions.accepts(site, control))
    }

    fn check_budgets(
        &self,
        state: &myxstream_deck_model::codec::deck_state::DeckState,
    ) -> Result<(), LoadError> {
        let measured = wire::measure_budgets(state)?;
        self.authoring_size
            .set(measured.first().map(|(_, size)| *size));
        Ok(())
    }
}

fn current_control<'a>(
    state: &'a myxstream_deck_model::codec::deck_state::DeckState,
    site: &myxstream_deck_model::codec::deck_state::ControlSite<'_>,
) -> Option<&'a myxstream_deck_model::codec::deck_state::Control> {
    let layout = &state
        .collections
        .get(site.device_id)?
        .profiles
        .get(site.profile_id)?
        .layout;
    if site.unplaced {
        return layout
            .unplaced
            .iter()
            .find(|row| {
                row.page_id == *site.page_id
                    && row.kind == site.kind
                    && row.index.as_usize() == site.index
            })
            .map(|row| &row.control);
    }
    let page = layout.page(site.page_id)?;
    match site.kind {
        myxstream_deck_model::codec::deck_state::SlotKind::Key => {
            page.keys.get(site.index)?.as_deref()
        }
        myxstream_deck_model::codec::deck_state::SlotKind::Dial => {
            page.dials.get(site.index)?.as_deref()
        }
        myxstream_deck_model::codec::deck_state::SlotKind::Infobar => {
            (site.index == 0).then_some(page.infobar.as_deref())?
        }
    }
}

type PreparedDeviceCatalog = (Catalog, Arc<Vec<u8>>, Option<usize>);

pub(in crate::engine) fn prepare_catalog(
    current: &Catalog,
    expected: i64,
    touched: &Id,
    edited: myxstream_deck_model::codec::deck_state::DeckState,
    actions: &dyn ActionContract,
) -> Result<PreparedDeviceCatalog, DeckError> {
    let checks = Checks {
        actions,
        current: current.state(),
        stored: stored_commit_policy(&edited, Some(touched))?,
        authoring_size: std::cell::Cell::new(None),
    };
    let prepared = current
        .prepare_device_commit(expected, touched, edited, &checks)
        .map_err(commit_error)?;
    match prepared {
        Prepared::Unchanged => current
            .encode_shared()
            .map(|bytes| (current.clone(), bytes, None)) // clone: persistence state must remain owned after the current store borrow.
            .map_err(|_| not_saved()),
        Prepared::Changed { catalog, bytes } => Ok((catalog, bytes, checks.authoring_size.get())),
    }
}

fn stored_commit_policy(
    state: &myxstream_deck_model::codec::deck_state::DeckState,
    touched: Option<&Id>,
) -> Result<crate::stores::StoredControlPolicy, DeckError> {
    crate::stores::StoredControlPolicy::for_commit(state, touched)
        .map_err(|_| DeckError::Internal("catalog precommit validation failed"))
}

type PreparedCatalogAll = (Catalog, Arc<Vec<u8>>, BTreeMap<Id, usize>);

pub(crate) fn prepare_catalog_all(
    current: &Catalog,
    expected: i64,
    edited: myxstream_deck_model::codec::deck_state::DeckState,
    actions: &dyn ActionContract,
) -> Result<PreparedCatalogAll, DeckError> {
    struct AllChecks<'a> {
        actions: &'a dyn ActionContract,
        current: &'a myxstream_deck_model::codec::deck_state::DeckState,
        stored: crate::stores::StoredControlPolicy,
        authoring_sizes: std::cell::RefCell<Vec<(String, usize)>>,
    }

    impl LoadChecks for AllChecks<'_> {
        fn normalise_control(
            &self,
            _site: &myxstream_deck_model::codec::deck_state::ControlSite<'_>,
            control: &mut myxstream_deck_model::codec::deck_state::Control,
        ) {
            self.actions.normalise_retired(control);
        }

        fn check_control(
            &self,
            site: &myxstream_deck_model::codec::deck_state::ControlSite<'_>,
            control: &myxstream_deck_model::codec::deck_state::Control,
        ) -> bool {
            self.stored
                .accepts_at(site.device_id, site.profile_id, control)
                && (current_control(self.current, site).is_some_and(|current| current == control)
                    || self.actions.accepts(site, control))
        }

        fn check_budgets(
            &self,
            state: &myxstream_deck_model::codec::deck_state::DeckState,
        ) -> Result<(), LoadError> {
            *self.authoring_sizes.borrow_mut() = wire::measure_budgets(state)?;
            Ok(())
        }
    }

    let checks = AllChecks {
        actions,
        current: current.state(),
        stored: stored_commit_policy(&edited, None)?,
        authoring_sizes: std::cell::RefCell::new(Vec::new()),
    };
    let prepared = current
        .prepare_commit(expected, edited, &checks)
        .map_err(commit_error)?;
    match prepared {
        Prepared::Unchanged => current
            .encode_shared()
            // clone: an unchanged commit returns the existing catalogue alongside its bytes.
            .map(|bytes| (current.clone(), bytes, BTreeMap::new()))
            .map_err(|_| not_saved()),
        Prepared::Changed { catalog, bytes } => {
            let measured = checks.authoring_sizes.into_inner();
            let sizes = catalog
                .state()
                .collections
                .keys()
                .filter_map(|device| {
                    measured
                        .iter()
                        .find(|(candidate, _)| candidate == device.as_str())
                        // clone: the size map owns catalogue device identifiers.
                        .map(|(_, size)| (device.clone(), *size))
                })
                .collect();
            Ok((catalog, bytes, sizes))
        }
    }
}

pub(in crate::engine) fn commit_error(error: CommitError) -> DeckError {
    match error {
        CommitError::Conflict { current, .. } => {
            let current = u64::try_from(current)
                .ok()
                .and_then(Revision::new)
                .unwrap_or(Revision::MAX);
            DeckError::ConfigurationChanged(current)
        }
        CommitError::Exhausted => DeckError::RevisionExhausted,
        CommitError::Invalid(error) if error.reason() == LoadReason::Size => {
            if error
                .path()
                .is_some_and(|path| path.starts_with("authoring."))
            {
                DeckError::AuthoringTooLarge
            } else if error
                .path()
                .is_some_and(|path| path.starts_with("collections."))
            {
                DeckError::CollectionTooLarge
            } else {
                DeckError::FileTooLarge(Count::new(64 * 1024 * 1024).unwrap_or(Count::MAX))
            }
        }
        CommitError::Invalid(error) => {
            let path = error
                .path()
                .unwrap_or_default()
                .split(['.', '[', ']'])
                .filter(|part| !part.is_empty())
                .fold(JsonPointer::root(), JsonPointer::key);
            let reason = match error.reason() {
                LoadReason::Identity => Reason::Duplicate,
                LoadReason::Reference | LoadReason::Version => Reason::UnknownValue,
                _ => Reason::BadFormat,
            };
            DeckError::InvalidParameter { path, reason }
        }
        _ => not_saved(),
    }
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::{load_catalog, load_catalog_from_resolved};
