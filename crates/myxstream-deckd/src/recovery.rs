//! Recovery of interrupted device-restore journals.
//!
//! Online publication and startup completion both delegate to
//! [`AtomicConfig`], preserving its conflict checks, `.bak` rotation and
//! durability barriers.
//!
//! `tests` owns recovery transaction tests.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use myxstream_core::roots::Roots as ResolvedRoots;
use myxstream_core::roots::inventory::Store;
use myxstream_core::values::{Digest, Id};
#[cfg(test)]
use myxstream_deck_model::codec::deck_state::Catalog;
use myxstream_deck_model::codec::parse_member;
use myxstream_ipc::types::Timestamp;
use myxstream_store::atomic::{
    AtomicConfig, Loaded, PersistAfterLoad, is_staging_name, publish_recovery_copy,
    read_regular_file, replace_regular_file_preserving_staging,
};
use myxstream_store::inventory::byte_cap;
use myxstream_store::locks::LockSet;
use myxstream_store::recovery::WriteOnce;
use myxstream_store::roots::{Roots, trusted_base};
use myxstream_store::tree::{
    EntryKind, ensure_directory, list_directory, remove_empty_directory, remove_regular_entries,
};
use myxstream_store::{FailureReason, StoreError};
use serde::{Deserialize, Serialize};

const MANIFEST: &str = "manifest.json";
const MANIFEST_MAX_BYTES: u64 = 64 * 1024;
const COPIES: [&str; 4] = [
    "before-device.toml",
    "before-catalog.json",
    "after-device.toml",
    "after-catalog.json",
];

/// A read-only recovery simulation for `check-config`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Simulation {
    /// Target path → after-document bytes for a prepared journal that the
    /// next start can complete. Check-config validates these instead of the
    /// current target bytes.
    pub overlays: BTreeMap<PathBuf, Vec<u8>>,
    /// Targets that a prepared device-removal journal will delete.
    pub removed: std::collections::BTreeSet<PathBuf>,
}

/// Completion count from startup/tool recovery.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Completed {
    /// Prepared journals rolled forward.
    pub journals: usize,
}

/// A journal that recovery cannot safely complete.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("restore recovery is required at `{journal}` ({reason:?})")]
pub struct RecoveryError {
    /// The journal directory.
    pub journal: PathBuf,
    /// The store-facing failure class.
    pub reason: FailureReason,
    /// The target device when a valid manifest supplied it.
    pub device_id: Option<Id>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Prepared,
    Committed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Entry {
    path: String,
    sha256: Option<Digest>,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Manifest {
    schema_version: u8,
    id: Id,
    target_device_id: Id,
    created_at: Timestamp,
    state: State,
    before: Vec<Entry>,
    after: Vec<Entry>,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug)]
struct Journal {
    roots: ResolvedRoots,
    directory: PathBuf,
    manifest: Manifest,
    device: AtomicConfig,
    catalog: AtomicConfig,
}

/// Exact before/after bytes for one online two-document transaction.
pub(crate) struct Transaction<'a> {
    /// Fresh 32-character journal id.
    pub(crate) id: &'a Id,
    /// Device-settings target.
    pub(crate) target: &'a Id,
    /// Whether the journal carries a device-settings record. A removal of a
    /// device that never had a settings file is catalog-only.
    pub(crate) include_device: bool,
    /// Missing for a newly created device.
    pub(crate) before_device: Option<&'a [u8]>,
    /// Loaded catalogue identity. `None` is a fresh install whose first-run
    /// catalogue has never been published; recovery must preserve that absent
    /// filesystem state rather than inventing an encoded default identity.
    pub(crate) before_catalog: Option<&'a [u8]>,
    /// Validated target settings bytes, or absent for device removal.
    pub(crate) after_device: Option<&'a [u8]>,
    /// Validated catalogue bytes.
    pub(crate) after_catalog: &'a [u8],
    /// Manifest wall-clock timestamp.
    pub(crate) created_at: Timestamp,
}

/// An online transaction failure classified around the durable prepared
/// manifest commit point.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct TransactionError {
    after_commit_point: bool,
    reason: FailureReason,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PublishStep {
    Copy(&'static str),
    Prepared,
    Device,
    Catalog,
    TargetsSynced,
    Committed,
}

impl TransactionError {
    /// Whether the manifest may be durable and startup recovery must be the
    /// only actor that continues the transaction.
    #[must_use]
    pub(crate) const fn after_commit_point(self) -> bool {
        self.after_commit_point
    }

    /// Store-facing reason for diagnostics.
    #[must_use]
    pub(crate) const fn reason(self) -> FailureReason {
        self.reason
    }
}

/// Whether an online restore must refuse because a validly named, prepared
/// journal is present. This probe is deliberately read-only: callers outside
/// the engine slot may race an in-flight publisher whose copies exist before
/// its manifest commit point. Invalid names and abandoned pre-commit
/// directories are ignored exactly as startup recovery ignores them.
pub(crate) fn pending(roots: &ResolvedRoots) -> Result<bool, TransactionError> {
    let directories =
        journal_directories(roots).map_err(|error| transaction_error(false, error.reason))?;
    for directory in directories {
        match fs::symlink_metadata(directory.join(MANIFEST)) {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(transaction_error(
                    false,
                    StoreError::Io {
                        operation: "inspect restore manifest",
                        source: error,
                    }
                    .failure_reason(),
                ));
            }
        }
    }
    Ok(false)
}

/// Publish one online catalog/device transaction through the
/// restore journal. The two loaded identities are compared under both target locks
/// before the first journal byte is written.
pub(crate) fn publish(
    roots: &ResolvedRoots,
    transaction: &Transaction<'_>,
) -> Result<(), TransactionError> {
    publish_with_checkpoint(roots, transaction, |step| {
        #[cfg(test)]
        if test_publish_failure::fires(step) {
            return Err(transaction_error(true, FailureReason::Io));
        }
        #[cfg(not(test))]
        let _ = step;
        Ok(())
    })
}

#[cfg(test)]
mod test_publish_failure;

#[expect(
    clippy::too_many_lines,
    reason = "the journal commit point and ordered durability barriers are audited as one transaction"
)]
fn publish_with_checkpoint(
    roots: &ResolvedRoots,
    transaction: &Transaction<'_>,
    mut checkpoint: impl FnMut(PublishStep) -> Result<(), TransactionError>,
) -> Result<(), TransactionError> {
    if transaction.include_device
        && transaction.after_device.is_none()
        && transaction.before_device.is_none()
    {
        return Err(transaction_error(false, FailureReason::Bounds));
    }
    if pending(roots)? {
        return Err(transaction_error(false, FailureReason::RecoveryNeeded));
    }
    let device = AtomicConfig::for_store(
        roots,
        Store::DeviceSettings,
        Some(transaction.target.as_str()),
    )
    .map_err(|error| transaction_store(false, &error))?;
    let catalog = AtomicConfig::for_store(roots, Store::DeckState, None)
        .map_err(|error| transaction_store(false, &error))?;
    let locks = LockSet::exclusive(
        roots,
        [catalog.lock().clone(), device.lock().clone()], // clone: the lock set owns both names beyond these targets.
    )
    .map_err(|error| transaction_store(false, &error))?;
    let loaded_device = device
        .load(&locks)
        .map_err(|error| transaction_store(false, &error))?;
    let (current_device, device_snapshot) = match loaded_device {
        Loaded::Primary {
            bytes, snapshot, ..
        } => (Some(bytes), snapshot),
        Loaded::FirstRun { snapshot } => (None, snapshot),
        Loaded::RecoveryNeeded => {
            return Err(transaction_error(false, FailureReason::RecoveryNeeded));
        }
    };
    if transaction.include_device && current_device.as_deref() != transaction.before_device {
        return Err(transaction_error(false, FailureReason::Identity));
    }
    let loaded_catalog = catalog
        .load(&locks)
        .map_err(|error| transaction_store(false, &error))?;
    let (current_catalog, catalog_snapshot) = match loaded_catalog {
        Loaded::Primary {
            bytes, snapshot, ..
        } => (Some(bytes), snapshot),
        Loaded::FirstRun { snapshot } => (None, snapshot),
        Loaded::RecoveryNeeded => {
            return Err(transaction_error(false, FailureReason::RecoveryNeeded));
        }
    };
    if current_catalog.as_deref() != transaction.before_catalog {
        return Err(transaction_error(false, FailureReason::Identity));
    }

    let restore = roots.state_dir().join("restore");
    let directory = restore.join(transaction.id.as_str());
    let base = trusted_base(roots, &directory).map_err(|error| transaction_store(false, &error))?;
    ensure_directory(&base, &directory).map_err(|error| transaction_store(false, &error))?;
    let manifest = prepared_manifest(transaction);
    let before = [
        ("before-device.toml", transaction.before_device),
        ("before-catalog.json", transaction.before_catalog),
        ("after-device.toml", transaction.after_device),
        ("after-catalog.json", Some(transaction.after_catalog)),
    ];
    for (name, bytes) in before {
        if let Some(bytes) = bytes {
            match WriteOnce::new(&base, directory.join(name)).write(bytes) {
                Ok(true) => {}
                Ok(false) => {
                    cleanup_precommit(&directory);
                    return Err(transaction_error(false, FailureReason::Identity));
                }
                Err(error) => {
                    cleanup_precommit(&directory);
                    return Err(transaction_store(false, &error));
                }
            }
        }
        if bytes.is_some()
            && let Err(error) = checkpoint(PublishStep::Copy(name))
        {
            cleanup_precommit(&directory);
            return Err(error);
        }
    }
    let mut manifest_bytes = serde_json::to_vec(&manifest)
        .map_err(|_| transaction_error(false, FailureReason::Bounds))?;
    manifest_bytes.push(b'\n');
    let manifest_path = directory.join(MANIFEST);
    match WriteOnce::new(&base, &manifest_path).write(&manifest_bytes) {
        Ok(true) => {}
        Ok(false) => {
            cleanup_precommit(&directory);
            return Err(transaction_error(false, FailureReason::Identity));
        }
        Err(error @ StoreError::DurabilityUncertain { .. }) => {
            return Err(transaction_store(true, &error));
        }
        Err(error) => {
            cleanup_precommit(&directory);
            return Err(transaction_store(false, &error));
        }
    }
    let restore_directory = File::open(&restore).map_err(|error| {
        transaction_store(
            true,
            &StoreError::Io {
                operation: "open restore journal root",
                source: error,
            },
        )
    })?;
    myxstream_store::sync_recovery_directory(&restore_directory)
        .map_err(|error| transaction_store(true, &error))?;
    checkpoint(PublishStep::Prepared)?;

    let mut device_gate = PersistAfterLoad::default();
    device_gate.arm(device_snapshot);
    if transaction.include_device {
        if let Some(after_device) = transaction.after_device {
            device
                .commit(&locks, &mut device_gate, after_device)
                .map_err(|error| transaction_store(true, &error))?;
        } else {
            let before = transaction
                .before_device
                .ok_or_else(|| transaction_error(false, FailureReason::Bounds))?;
            publish_backup_copy(roots, &device, before)
                .map_err(|error| transaction_store(true, &error))?;
            remove_target(roots, device.path()).map_err(|error| transaction_store(true, &error))?;
        }
        checkpoint(PublishStep::Device)?;
    }
    let mut catalog_gate = PersistAfterLoad::default();
    catalog_gate.arm(catalog_snapshot);
    catalog
        .commit(&locks, &mut catalog_gate, transaction.after_catalog)
        .map_err(|error| transaction_store(true, &error))?;
    checkpoint(PublishStep::Catalog)?;
    if transaction.include_device {
        sync_target_state(device.path(), transaction.after_device.is_some())
            .map_err(|error| transaction_store(true, &error))?;
    }
    sync_target(catalog.path()).map_err(|error| transaction_store(true, &error))?;
    checkpoint(PublishStep::TargetsSynced)?;
    let journal = Journal {
        roots: roots.clone(), // clone: cleanup and any recovery operation retain resolved safe roots.
        directory,
        manifest,
        device,
        catalog,
    };
    write_committed(&journal).map_err(|error| transaction_error(true, error.reason))?;
    checkpoint(PublishStep::Committed)?;
    finalize(&journal).map_err(|error| transaction_error(true, error.reason))?;
    cleanup(&journal.directory).map_err(|error| transaction_error(true, error.failure_reason()))?;
    Ok(())
}

fn prepared_manifest(transaction: &Transaction<'_>) -> Manifest {
    let device_path = format!("devices/{}.toml", transaction.target.as_str());
    let mut before = Vec::with_capacity(2);
    let mut after = Vec::with_capacity(2);
    if transaction.include_device {
        before.push(Entry {
            path: device_path.clone(), // clone: before and after entries name the same target.
            sha256: transaction.before_device.map(Digest::of),
            extra: serde_json::Map::new(),
        });
        after.push(Entry {
            path: device_path,
            sha256: transaction.after_device.map(Digest::of),
            extra: serde_json::Map::new(),
        });
    }
    before.push(Entry {
        path: String::from("deck-state.json"),
        sha256: transaction.before_catalog.map(Digest::of),
        extra: serde_json::Map::new(),
    });
    after.push(Entry {
        path: String::from("deck-state.json"),
        sha256: Some(Digest::of(transaction.after_catalog)),
        extra: serde_json::Map::new(),
    });
    Manifest {
        schema_version: 1,
        id: transaction.id.clone(), // clone: the journal document owns the allocated identity.
        target_device_id: transaction.target.clone(), // clone: journal and target config retain the same safe id.
        created_at: transaction.created_at,
        state: State::Prepared,
        before,
        after,
        extra: serde_json::Map::new(),
    }
}

const fn transaction_error(after_commit_point: bool, reason: FailureReason) -> TransactionError {
    TransactionError {
        after_commit_point,
        reason,
    }
}

fn transaction_store(after_commit_point: bool, error: &StoreError) -> TransactionError {
    transaction_error(after_commit_point, error.failure_reason())
}

/// Completes every valid journal in byte order. The caller must already
/// hold deckd's instance lock; this function takes each journal's two store
/// locks in global order.
///
/// # Errors
///
/// Invalid/conflicting journals are untouched and return
/// `recovery_needed`; an I/O/durability failure returns its store class.
pub fn complete(roots: &Roots) -> Result<Completed, RecoveryError> {
    complete_resolved(roots)
}

pub(crate) fn complete_resolved(roots: &ResolvedRoots) -> Result<Completed, RecoveryError> {
    let mut completed = Completed::default();
    for directory in journal_directories(roots)? {
        sweep_staging(&directory)?;
        let manifest_path = directory.join(MANIFEST);
        match fs::symlink_metadata(&manifest_path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                cleanup_abandoned(&directory);
                continue;
            }
            Err(error) => return Err(io_failure(&directory, None, error)),
            Ok(_) => {}
        }
        let journal = read_journal(roots, &directory)?;
        let locks = LockSet::exclusive(
            roots,
            [
                // clone: the lock set owns both journal target lock names.
                journal.catalog.lock().clone(),
                // clone: the lock set owns both journal target lock names.
                journal.device.lock().clone(),
            ],
        )
        .map_err(|error| failure(&directory, Some(&journal.manifest), &error))?;
        match journal.manifest.state {
            State::Committed => {
                finalize(&journal)?;
                cleanup(&directory)
                    .map_err(|error| failure(&directory, Some(&journal.manifest), &error))?;
            }
            State::Prepared => {
                roll_forward(&journal, &locks)?;
                write_committed(&journal)?;
                finalize(&journal)?;
                cleanup(&directory)
                    .map_err(|error| failure(&directory, Some(&journal.manifest), &error))?;
                completed.journals = completed.journals.saturating_add(1);
            }
        }
    }
    Ok(completed)
}

/// Simulates recovery without creating or changing anything. Prepared
/// after-documents are returned only when both targets can roll forward.
///
/// # Errors
///
/// Returns the first journal, lock, target-position or copy-validation
/// failure that would prevent startup recovery.
pub fn simulate(roots: &Roots) -> Result<Simulation, RecoveryError> {
    let mut simulation = Simulation::default();
    for directory in journal_directories(roots)? {
        let manifest_path = directory.join(MANIFEST);
        match fs::symlink_metadata(&manifest_path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(io_failure(&directory, None, error)),
            Ok(_) => {}
        }
        let journal = read_journal(roots, &directory)?;
        if journal.manifest.state == State::Committed {
            continue;
        }
        let locks = LockSet::shared_existing(
            roots,
            [
                // clone: the lock set owns both simulated target lock names.
                journal.catalog.lock().clone(),
                // clone: the lock set owns both simulated target lock names.
                journal.device.lock().clone(),
            ],
            myxstream_store::locks::SharedWait::STANDARD,
        )
        .map_err(|error| failure(&directory, Some(&journal.manifest), &error))?;
        for target in targets(&journal) {
            match position(target.config, &locks, &journal.manifest, target.index)? {
                Position::After | Position::Before => {
                    if journal
                        .manifest
                        .after
                        .get(target.index)
                        .and_then(|entry| entry.sha256.as_ref())
                        .is_some()
                    {
                        let bytes = after_bytes(&journal, target.index)?;
                        simulation
                            .overlays
                            .insert(target.config.path().to_path_buf(), bytes);
                    } else {
                        simulation
                            .removed
                            .insert(target.config.path().to_path_buf());
                    }
                }
            }
        }
    }
    Ok(simulation)
}

fn journal_directories(roots: &ResolvedRoots) -> Result<Vec<PathBuf>, RecoveryError> {
    let restore = roots.state_dir().join("restore");
    let base = trusted_base(roots, &restore).map_err(|error| failure(&restore, None, &error))?;
    let entries = list_directory(&base, &restore)
        .map_err(|error| failure(&restore, None, &error))?
        .unwrap_or_default();
    let mut directories = Vec::new();
    let mut ignored = false;
    for (name, kind) in entries {
        let valid = name
            .to_str()
            .is_some_and(|text| text.len() == 32 && Id::new(text).is_ok());
        if valid && kind == EntryKind::Directory {
            directories.push(restore.join(name));
        } else {
            ignored = true;
        }
    }
    if ignored {
        tracing::warn!(path = %restore.display(), "ignored non-journal restore entries");
    }
    Ok(directories)
}

fn read_journal(roots: &ResolvedRoots, directory: &Path) -> Result<Journal, RecoveryError> {
    let name = directory.file_name().and_then(|name| name.to_str());
    let manifest_path = directory.join(MANIFEST);
    let base =
        trusted_base(roots, &manifest_path).map_err(|error| failure(directory, None, &error))?;
    let bytes = read_regular_file(&base, &manifest_path, MANIFEST_MAX_BYTES)
        .map_err(|error| failure(directory, None, &error))?
        .ok_or_else(|| invalid(directory, None))?;
    let value = parse_member(
        &bytes,
        usize::try_from(MANIFEST_MAX_BYTES).unwrap_or(65_536),
    )
    .map_err(|_| invalid(directory, None))?;
    let manifest: Manifest = serde_json::from_value(value).map_err(|_| invalid(directory, None))?;
    validate_manifest(&manifest, name).map_err(|()| invalid(directory, Some(&manifest)))?;
    let device = AtomicConfig::for_store(
        roots,
        Store::DeviceSettings,
        Some(manifest.target_device_id.as_str()),
    )
    .map_err(|error| failure(directory, Some(&manifest), &error))?;
    let catalog = AtomicConfig::for_store(roots, Store::DeckState, None)
        .map_err(|error| failure(directory, Some(&manifest), &error))?;
    Ok(Journal {
        roots: roots.clone(), // clone: target removal needs the same resolved safe root.
        directory: directory.to_path_buf(),
        manifest,
        device,
        catalog,
    })
}

fn validate_manifest(manifest: &Manifest, directory_name: Option<&str>) -> Result<(), ()> {
    let device_path = format!("devices/{}.toml", manifest.target_device_id.as_str());
    let with_device = manifest.before.len() == 2 && manifest.after.len() == 2;
    let catalog_only = manifest.before.len() == 1 && manifest.after.len() == 1;
    let catalog_index = usize::from(with_device);
    let catalog_before = manifest.before.get(catalog_index);
    let first_create = with_device
        && manifest
            .before
            .first()
            .is_some_and(|entry| entry.sha256.is_none())
        && manifest
            .after
            .first()
            .is_some_and(|entry| entry.sha256.is_some());
    let shapes = manifest.schema_version == 1
        && directory_name == Some(manifest.id.as_str())
        && (with_device || catalog_only)
        && catalog_before.is_some_and(|entry| {
            entry.path == "deck-state.json" && (entry.sha256.is_some() || first_create)
        })
        && manifest
            .after
            .get(catalog_index)
            .is_some_and(|entry| entry.path == "deck-state.json" && entry.sha256.is_some())
        && (!with_device
            || (manifest
                .before
                .first()
                .is_some_and(|entry| entry.path == device_path)
                && manifest
                    .after
                    .first()
                    .is_some_and(|entry| entry.path == device_path)
                && (manifest
                    .after
                    .first()
                    .is_some_and(|entry| entry.sha256.is_some())
                    || manifest
                        .before
                        .first()
                        .is_some_and(|entry| entry.sha256.is_some()))));
    shapes.then_some(()).ok_or(())
}

#[derive(Clone, Copy)]
struct Target<'a> {
    index: usize,
    config: &'a AtomicConfig,
}

fn targets(journal: &Journal) -> Vec<Target<'_>> {
    let mut targets = Vec::with_capacity(2);
    if journal.manifest.after.len() == 2 {
        targets.push(Target {
            index: 0,
            config: &journal.device,
        });
    }
    targets.push(Target {
        index: journal.manifest.after.len().saturating_sub(1),
        config: &journal.catalog,
    });
    targets
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Position {
    Before,
    After,
}

fn position(
    config: &AtomicConfig,
    locks: &LockSet,
    manifest: &Manifest,
    index: usize,
) -> Result<Position, RecoveryError> {
    let current = config
        .read_primary_for_recovery(locks)
        .map_err(|error| failure(config.path(), Some(manifest), &error))?;
    let current = current.as_deref().map(Digest::of);
    let before = manifest
        .before
        .get(index)
        .and_then(|entry| entry.sha256.as_ref());
    let after = manifest
        .after
        .get(index)
        .and_then(|entry| entry.sha256.as_ref());
    if current.as_ref() == after {
        Ok(Position::After)
    } else if current.as_ref() == before {
        Ok(Position::Before)
    } else {
        Err(invalid(config.path(), Some(manifest)))
    }
}

fn journal_copy(journal: &Journal, index: usize, after: bool) -> Result<Vec<u8>, RecoveryError> {
    let entries = if after {
        &journal.manifest.after
    } else {
        &journal.manifest.before
    };
    let device = entries
        .get(index)
        .is_some_and(|entry| entry.path.starts_with("devices/"));
    let name = if (device, after) == (true, true) {
        "after-device.toml"
    } else if device {
        "before-device.toml"
    } else if after {
        "after-catalog.json"
    } else {
        "before-catalog.json"
    };
    let store = if device {
        Store::DeviceSettings
    } else {
        Store::DeckState
    };
    let path = journal.directory.join(name);
    let base = trusted_base_for(&journal.directory, &path)?;
    let bytes = read_regular_file(&base, &path, byte_cap(store))
        .map_err(|error| failure(&journal.directory, Some(&journal.manifest), &error))?
        .ok_or_else(|| invalid(&journal.directory, Some(&journal.manifest)))?;
    let expected = entries
        .get(index)
        .and_then(|entry| entry.sha256.as_ref())
        .ok_or_else(|| invalid(&journal.directory, Some(&journal.manifest)))?;
    if &Digest::of(&bytes) != expected {
        return Err(invalid(&journal.directory, Some(&journal.manifest)));
    }
    Ok(bytes)
}

fn after_bytes(journal: &Journal, index: usize) -> Result<Vec<u8>, RecoveryError> {
    journal_copy(journal, index, true)
}

fn publish_backup_copy(
    roots: &ResolvedRoots,
    config: &AtomicConfig,
    bytes: &[u8],
) -> Result<(), StoreError> {
    let backup = config.backup_path();
    let base = trusted_base(roots, &backup)?;
    publish_recovery_copy(&base, &backup, bytes, config.byte_cap())
}

fn ensure_before_backup(journal: &Journal, target: Target<'_>) -> Result<(), RecoveryError> {
    if journal
        .manifest
        .before
        .get(target.index)
        .and_then(|entry| entry.sha256.as_ref())
        .is_some()
    {
        let bytes = journal_copy(journal, target.index, false)?;
        publish_backup_copy(&journal.roots, target.config, &bytes)
            .map_err(|error| failure(&journal.directory, Some(&journal.manifest), &error))?;
    }
    Ok(())
}

// A journal path and all copies are already below the state root. The
// directory's parent is a sufficient descriptor boundary for these reads.
fn trusted_base_for(directory: &Path, path: &Path) -> Result<PathBuf, RecoveryError> {
    directory
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .filter(|base| path.starts_with(base))
        .ok_or_else(|| invalid(directory, None))
}

fn roll_forward(journal: &Journal, locks: &LockSet) -> Result<(), RecoveryError> {
    // Check both positions and every copy needed before publishing either
    // target. A catalogue conflict must not leave a formerly absent device
    // file published on its own (the conflict case fails closed).
    let mut checked = Vec::with_capacity(2);
    for target in targets(journal) {
        let at = position(target.config, locks, &journal.manifest, target.index)?;
        let after_present = journal
            .manifest
            .after
            .get(target.index)
            .and_then(|entry| entry.sha256.as_ref())
            .is_some();
        let bytes = (at == Position::Before && after_present)
            .then(|| after_bytes(journal, target.index))
            .transpose()?;
        checked.push((target, bytes, at == Position::Before && !after_present, at));
    }
    for (target, bytes, remove, at) in checked {
        if at == Position::After || remove {
            ensure_before_backup(journal, target)?;
        }
        if let Some(bytes) = bytes {
            let loaded = target
                .config
                .load(locks)
                .map_err(|error| failure(&journal.directory, Some(&journal.manifest), &error))?;
            let snapshot = match loaded {
                Loaded::Primary { snapshot, .. } | Loaded::FirstRun { snapshot } => snapshot,
                Loaded::RecoveryNeeded => {
                    return Err(invalid(&journal.directory, Some(&journal.manifest)));
                }
            };
            let mut gate = PersistAfterLoad::default();
            gate.arm(snapshot);
            target
                .config
                .commit(locks, &mut gate, &bytes)
                .map_err(|error| failure(&journal.directory, Some(&journal.manifest), &error))?;
        } else if remove {
            remove_target(&journal.roots, target.config.path())
                .map_err(|error| failure(&journal.directory, Some(&journal.manifest), &error))?;
        }
    }
    for target in targets(journal) {
        let present = journal
            .manifest
            .after
            .get(target.index)
            .and_then(|entry| entry.sha256.as_ref())
            .is_some();
        sync_target_state(target.config.path(), present)
            .map_err(|error| failure(&journal.directory, Some(&journal.manifest), &error))?;
    }
    Ok(())
}

/// A removed device has no ordinary-store backup once the two-document
/// transaction is durably committed. The journal's before copy is the only
/// recovery source while publication is in flight; leaving an orphan `.bak`
/// would make a later recreation of the same device look recovery-needed.
fn finalize(journal: &Journal) -> Result<(), RecoveryError> {
    let removes_device = journal.manifest.after.len() == 2
        && journal
            .manifest
            .after
            .first()
            .is_some_and(|entry| entry.sha256.is_none());
    if removes_device {
        remove_target(&journal.roots, &journal.device.backup_path())
            .map_err(|error| failure(&journal.directory, Some(&journal.manifest), &error))?;
        sync_target_state(journal.device.path(), false)
            .map_err(|error| failure(&journal.directory, Some(&journal.manifest), &error))?;
    }
    Ok(())
}

fn sync_target(path: &Path) -> Result<(), StoreError> {
    sync_target_state(path, true)
}

fn sync_target_state(path: &Path, present: bool) -> Result<(), StoreError> {
    if present {
        let file = File::open(path).map_err(|error| StoreError::Io {
            operation: "open recovery target",
            source: error,
        })?;
        myxstream_store::sync_recovery_file(&file, "sync recovery target")?;
    }
    if let Some(parent) = path.parent() {
        let directory = File::open(parent).map_err(|error| StoreError::Io {
            operation: "open recovery target directory",
            source: error,
        })?;
        myxstream_store::sync_recovery_directory(&directory)?;
    }
    Ok(())
}

fn remove_target(roots: &ResolvedRoots, path: &Path) -> Result<(), StoreError> {
    let directory = path.parent().ok_or(StoreError::UnsafePath)?;
    let name = path
        .file_name()
        .map(OsString::from)
        .ok_or(StoreError::UnsafePath)?;
    let base = trusted_base(roots, path)?;
    remove_regular_entries(&base, directory, &[name]).map(|_| ())
}

fn write_committed(journal: &Journal) -> Result<(), RecoveryError> {
    // clone: the committed journal is encoded without mutating the loaded proof.
    let mut manifest = journal.manifest.clone();
    manifest.state = State::Committed;
    let mut bytes = serde_json::to_vec(&manifest)
        .map_err(|_| invalid(&journal.directory, Some(&journal.manifest)))?;
    bytes.push(b'\n');
    if u64::try_from(bytes.len()).map_or(true, |size| size > MANIFEST_MAX_BYTES) {
        return Err(invalid(&journal.directory, Some(&journal.manifest)));
    }
    let path = journal.directory.join(MANIFEST);
    let base = trusted_base_for(&journal.directory, &path)?;
    replace_regular_file_preserving_staging(&base, &path, &bytes, MANIFEST_MAX_BYTES)
        .map_err(|error| failure(&journal.directory, Some(&journal.manifest), &error))
}

fn sweep_staging(directory: &Path) -> Result<(), RecoveryError> {
    let manifest_path = directory.join(MANIFEST);
    let base = trusted_base_for(directory, &manifest_path)?;
    let entries = list_directory(&base, directory)
        .map_err(|error| failure(directory, None, &error))?
        .unwrap_or_default();
    let known = COPIES.into_iter().chain([MANIFEST]);
    let mut candidates = Vec::new();
    let mut ignored = false;
    for (name, kind) in entries {
        let Some(name) = name.to_str() else {
            ignored = true;
            continue;
        };
        // clone: each directory row needs a fresh traversal of the tiny name set.
        let write_once = known.clone().any(|target| name == format!("{target}.temp"));
        let atomic = is_staging_name(OsStr::new(MANIFEST), OsStr::new(name));
        if (write_once || atomic) && kind == EntryKind::File {
            candidates.push(OsString::from(name));
        } else if !COPIES.contains(&name) && name != MANIFEST {
            ignored = true;
        }
    }
    if ignored {
        tracing::warn!(journal = %directory.display(), "ignored unknown restore-journal entries");
    }
    if candidates.len() > 16 {
        tracing::warn!(journal = %directory.display(), candidates = candidates.len(), "too many restore staging files; none removed");
        return Ok(());
    }
    candidates.sort();
    remove_regular_entries(&base, directory, &candidates)
        .map_err(|error| failure(directory, None, &error))?;
    Ok(())
}

fn cleanup_abandoned(directory: &Path) {
    if let Err(error) = cleanup_known(directory, false) {
        tracing::warn!(journal = %directory.display(), reason = ?error.failure_reason(), "abandoned restore-journal cleanup failed");
    }
}

fn cleanup_precommit(directory: &Path) {
    if let Err(error) = sweep_staging(directory) {
        tracing::warn!(journal = %directory.display(), reason = ?error.reason, "restore-journal staging cleanup failed");
    }
    cleanup_abandoned(directory);
}

fn cleanup(directory: &Path) -> Result<(), StoreError> {
    cleanup_known(directory, true)
}

fn cleanup_known(directory: &Path, manifest: bool) -> Result<(), StoreError> {
    let manifest_path = directory.join(MANIFEST);
    let Ok(base) = trusted_base_for(directory, &manifest_path) else {
        return Ok(());
    };
    let mut names: Vec<OsString> = COPIES.into_iter().map(OsString::from).collect();
    if manifest {
        names.push(OsString::from(MANIFEST));
    }
    if let Err(error) = remove_regular_entries(&base, directory, &names) {
        tracing::warn!(journal = %directory.display(), reason = ?error.failure_reason(), "restore-journal cleanup failed");
        return Err(error);
    }
    remove_empty_directory(&base, directory).map(drop)
}

fn invalid(path: &Path, manifest: Option<&Manifest>) -> RecoveryError {
    RecoveryError {
        journal: path.to_path_buf(),
        reason: FailureReason::RecoveryNeeded,
        // clone: the error owns the safe device identity beyond the manifest borrow.
        device_id: manifest.map(|manifest| manifest.target_device_id.clone()),
    }
}

fn failure(path: &Path, manifest: Option<&Manifest>, error: &StoreError) -> RecoveryError {
    RecoveryError {
        journal: path.to_path_buf(),
        reason: error.failure_reason(),
        // clone: the error owns the safe device identity beyond the manifest borrow.
        device_id: manifest.map(|manifest| manifest.target_device_id.clone()),
    }
}

fn io_failure(path: &Path, manifest: Option<&Manifest>, _error: io::Error) -> RecoveryError {
    RecoveryError {
        journal: path.to_path_buf(),
        reason: FailureReason::Io,
        // clone: the error owns the safe device identity beyond the manifest borrow.
        device_id: manifest.map(|manifest| manifest.target_device_id.clone()),
    }
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    reason = "the fixture asserts known JSON members and fails loudly"
)]
mod tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::fail_publish_after_device;
