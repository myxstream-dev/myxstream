//! The `AtomicConfig` commit policy, which every TOML (`AtomicConfig`)
//! and JSON (`AtomicJson`) store uses: both receive validated
//! bytes from a pure codec and publish them the same way.
//!
//! - **Load** ([`AtomicConfig::load`]) under the store's lock: the primary,
//!   or a distinguishable first run, or recovery-needed when only a backup
//!   exists. Staging files and `<file>.failed-<Id>` copies are never load
//!   candidates.
//! - **Arm** ([`PersistAfterLoad`]) only after the caller's codec accepted
//!   the load. A failed load never arms persistence.
//! - **Commit** ([`AtomicConfig::commit`]) under the exclusive lock: reread
//!   and compare with the loaded content (a hand edit is a conflict, never
//!   silently overwritten); skip no-op updates; stage `0600` and fsync;
//!   preserve the verified previous primary as `.bak` through its own fsynced
//!   staging file; rename; fsync the directory. A failed directory fsync is
//!   **durability uncertain** and forces a reread; nothing is rolled back.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use myxstream_core::roots::Roots;
use myxstream_core::roots::inventory::Store;
use rustix::fs::{AtFlags, FileType, fchmod, renameat, statat, unlinkat};
use sha2::{Digest, Sha256};

use crate::StoreError;
use crate::fs::{
    MODE_0600, MODE_0700, Parent, entry_exists, fault_point, open_new, parent, random_hex,
    read_regular_at, read_regular_at_with, regular_entry, remove_if_present, sync_file,
    sync_published_directory,
};
use crate::inventory::byte_cap;
use crate::locks::{LockName, LockSet, PluginSettingsItem};
use crate::roots::trusted_base;

/// The content identity of a primary file as loaded: its SHA-256, or its
/// absence. A commit compares it with the file on disk under the lock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Snapshot(Option<[u8; 32]>);

impl Snapshot {
    pub(crate) fn of(bytes: Option<&[u8]>) -> Self {
        Self(bytes.map(|bytes| Sha256::digest(bytes).into()))
    }

    /// The snapshot of an absent primary. Only a [`Loaded::FirstRun`] hands
    /// it out, so a recovery-needed load cannot be armed through it.
    pub(crate) const fn absent() -> Self {
        Self(None)
    }
}

/// What a load found.
#[derive(Debug, Eq, PartialEq)]
pub enum Loaded {
    /// The primary file's exact bytes.
    Primary {
        /// The bytes, at most the store's byte cap.
        bytes: Vec<u8>,
        /// Their identity, to arm persistence with once the codec accepts them.
        snapshot: Snapshot,
    },
    /// Neither a primary nor a backup exists: a first run, armed only after
    /// the caller validated its defaults. Nothing is created on disk.
    FirstRun {
        /// The absent primary's identity.
        snapshot: Snapshot,
    },
    /// The primary is missing but something exists at the backup name. This
    /// is a failed load: persistence stays unarmed until an explicit restore
    /// or an external repair.
    RecoveryNeeded,
}

/// The persistence gate's state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PersistState {
    /// No successful load yet, or the load failed: nothing may be written.
    Unarmed,
    /// Loaded and validated; commits may proceed.
    Armed,
    /// A conflict or an uncertain publication: reread and revalidate first.
    RereadRequired,
}

/// Explicit persistence gate for one store file.
///
/// It is armed with the [`Snapshot`] of a load the caller's codec accepted,
/// so a commit can detect a file that changed on disk since.
#[derive(Debug, Default)]
pub struct PersistAfterLoad {
    gate: Gate,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Gate {
    #[default]
    Unarmed,
    Armed(Snapshot),
    RereadRequired,
}

impl PersistAfterLoad {
    /// Arms persistence after the caller's codec accepted the load that
    /// produced `snapshot` (or validated first-run defaults).
    pub fn arm(&mut self, snapshot: Snapshot) {
        self.gate = Gate::Armed(snapshot);
    }

    /// Records a failed load: persistence stays unarmed, including on
    /// shutdown and debounce paths.
    pub fn disarm(&mut self) {
        self.gate = Gate::Unarmed;
    }

    /// The gate's state.
    #[must_use]
    pub fn state(&self) -> PersistState {
        match self.gate {
            Gate::Unarmed => PersistState::Unarmed,
            Gate::Armed(_) => PersistState::Armed,
            Gate::RereadRequired => PersistState::RereadRequired,
        }
    }

    /// Whether a commit may proceed.
    #[must_use]
    pub fn is_armed(&self) -> bool {
        matches!(self.gate, Gate::Armed(_))
    }

    pub(crate) fn require_reread(&mut self) {
        self.gate = Gate::RereadRequired;
    }

    fn expected(&self) -> Result<Snapshot, StoreError> {
        match self.gate {
            Gate::Armed(snapshot) => Ok(snapshot),
            Gate::Unarmed => Err(StoreError::PersistenceNotArmed),
            Gate::RereadRequired => Err(StoreError::RereadRequired),
        }
    }
}

/// The outcome of a commit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Commit {
    /// The bytes equal the file on disk: nothing was written, no backup was
    /// rotated.
    Unchanged,
    /// The bytes were published durably.
    Published,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum BackupPolicy {
    Rotate,
    Clear,
    Preserve,
}

/// One `AtomicConfig` / `AtomicJson` store file.
#[derive(Debug)]
pub struct AtomicConfig {
    path: PathBuf,
    /// The trusted directory above the myXstream root.
    base: PathBuf,
    lock: LockName,
    /// The root-qualified lock file a [`LockSet`] proof must hold.
    lock_path: PathBuf,
    cap: u64,
}

impl AtomicConfig {
    /// The file of `store` (and `item` for `device_settings`) under `roots`,
    /// its lock and its byte cap. `plugin_settings` files use
    /// [`AtomicConfig::plugin_settings`], whose item is typed.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::InvalidItem`] for `plugin_settings` or for a
    /// missing, refused or ill-formed item.
    pub fn for_store(roots: &Roots, store: Store, item: Option<&str>) -> Result<Self, StoreError> {
        // The lock validates the item grammar before it becomes a path.
        let lock = LockName::for_store(store, item)?;
        let path = roots.store_path(store, item);
        Self::new(roots, store, path, lock)
    }

    /// One `plugin_settings` file: `C/plugins/settings/<stem>.json`.
    /// A daemon addresses a package's own settings with
    /// [`PluginSettingsItem::Package`], which always hashes.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnsafePath`] for roots whose config root has no
    /// trusted base.
    pub fn plugin_settings(roots: &Roots, item: &PluginSettingsItem) -> Result<Self, StoreError> {
        let lock = LockName::plugin_settings(item);
        let path = roots
            .store_path(Store::PluginSettings, None)
            .join(format!("{}.json", item.stem().as_str()));
        Self::new(roots, Store::PluginSettings, path, lock)
    }

    fn new(roots: &Roots, store: Store, path: PathBuf, lock: LockName) -> Result<Self, StoreError> {
        Ok(Self {
            base: trusted_base(roots, &path)?,
            lock_path: lock.path(roots),
            path,
            lock,
            cap: byte_cap(store),
        })
    }

    /// The primary file's path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The lock that covers this file.
    #[must_use]
    pub fn lock(&self) -> &LockName {
        &self.lock
    }

    /// The root-qualified lock file a proof is checked against.
    pub(crate) fn lock_path(&self) -> &Path {
        &self.lock_path
    }

    /// The byte cap of this file, its backup and its preserved
    /// copies.
    #[must_use]
    pub fn byte_cap(&self) -> u64 {
        self.cap
    }

    /// The sibling backup's path, `<file>.bak`.
    #[must_use]
    pub fn backup_path(&self) -> PathBuf {
        PathBuf::from(backup_name(self.path.as_os_str()))
    }

    /// Unlinks the primary, backup and their atomic staging siblings under
    /// an exclusive lock. Missing entries are harmless.
    ///
    /// # Errors
    ///
    /// The lock, path, unlink or directory sync failed.
    pub fn remove_with_backup(&self, locks: &LockSet) -> Result<(), StoreError> {
        locks.require(&self.lock_path, true)?;
        let Some(location) = self.existing_parent()? else {
            return Ok(());
        };
        remove_files(&location, Some(&backup_name(&location.name)))
    }

    /// Loads the primary under the store's lock (shared or exclusive).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::LockNotHeld`] without the lock, and another
    /// [`StoreError`] (see [`StoreError::failure_reason`]) for a symlink,
    /// non-regular, oversized or foreign-owned primary, an unsafe parent, or
    /// an I/O failure.
    pub fn load(&self, locks: &LockSet) -> Result<Loaded, StoreError> {
        locks.require(&self.lock_path, false)?;
        let Some(location) = self.existing_parent()? else {
            return Ok(Loaded::FirstRun {
                snapshot: Snapshot::absent(),
            });
        };
        if let Some(bytes) = read_owned(&location.fd, &location.name, self.cap)? {
            return Ok(Loaded::Primary {
                snapshot: Snapshot::of(Some(&bytes)),
                bytes,
            });
        }
        if entry_exists(&location.fd, &backup_name(&location.name))? {
            Ok(Loaded::RecoveryNeeded)
        } else {
            Ok(Loaded::FirstRun {
                snapshot: Snapshot::absent(),
            })
        }
    }

    /// Reads the sibling `.bak` under the store's lock, for a check or a
    /// restore to validate. `None` when there is none.
    ///
    /// # Errors
    ///
    /// As [`AtomicConfig::load`], for the backup.
    pub fn read_backup(&self, locks: &LockSet) -> Result<Option<Vec<u8>>, StoreError> {
        locks.require(&self.lock_path, false)?;
        let Some(location) = self.existing_parent()? else {
            return Ok(None);
        };
        read_owned(&location.fd, &backup_name(&location.name), self.cap)
    }

    /// Reads the primary independently of whether a sibling backup exists.
    ///
    /// This is the narrow recovery-journal view: an intentionally removed
    /// primary beside its preserved before-copy is a valid transaction
    /// position, while [`Self::load`] must continue to classify that shape
    /// as ordinary-store recovery needed.
    ///
    /// # Errors
    ///
    /// As [`Self::read_backup`], for the primary.
    pub fn read_primary_for_recovery(
        &self,
        locks: &LockSet,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        locks.require(&self.lock_path, false)?;
        let Some(location) = self.existing_parent()? else {
            return Ok(None);
        };
        read_owned(&location.fd, &location.name, self.cap)
    }

    /// Commits `bytes` under the exclusive lock.
    ///
    /// # Errors
    ///
    /// - [`StoreError::LockNotHeld`], [`StoreError::PersistenceNotArmed`],
    ///   [`StoreError::RereadRequired`] or [`StoreError::TooLarge`]: nothing
    ///   was read or written.
    /// - [`StoreError::Conflict`]: the primary changed since it was loaded;
    ///   nothing was written and the gate now requires a reread.
    /// - [`StoreError::DurabilityUncertain`]: the new primary is published
    ///   but its directory fsync failed; the gate requires a reread.
    /// - Any other [`StoreError`]: the primary is unchanged (the `.bak` may
    ///   already hold the verified previous primary).
    pub fn commit(
        &self,
        locks: &LockSet,
        gate: &mut PersistAfterLoad,
        bytes: &[u8],
    ) -> Result<Commit, StoreError> {
        self.commit_inner(locks, gate, bytes, BackupPolicy::Rotate)
    }

    /// Commits an explicit data clear without keeping a copy of the
    /// preceding contents. The old backup is unlinked before the new
    /// primary becomes visible, under the same exclusive lock.
    ///
    /// # Errors
    ///
    /// As for [`Self::commit`], including failure to unlink the old backup.
    pub fn commit_without_backup(
        &self,
        locks: &LockSet,
        gate: &mut PersistAfterLoad,
        bytes: &[u8],
    ) -> Result<Commit, StoreError> {
        self.commit_inner(locks, gate, bytes, BackupPolicy::Clear)
    }

    /// Publishes a new primary and preserves the existing backup.
    ///
    /// # Errors
    ///
    /// As for [`Self::commit`].
    pub fn commit_primary_only(
        &self,
        locks: &LockSet,
        gate: &mut PersistAfterLoad,
        bytes: &[u8],
    ) -> Result<Commit, StoreError> {
        self.commit_inner(locks, gate, bytes, BackupPolicy::Preserve)
    }

    fn commit_inner(
        &self,
        locks: &LockSet,
        gate: &mut PersistAfterLoad,
        bytes: &[u8],
        backup_policy: BackupPolicy,
    ) -> Result<Commit, StoreError> {
        locks.require(&self.lock_path, true)?;
        let expected = gate.expected()?;
        if u64::try_from(bytes.len()).map_or(true, |length| length > self.cap) {
            return Err(StoreError::TooLarge);
        }
        let location = parent(&self.base, &self.path, true, MODE_0700)?;
        let backup = backup_name(&location.name);
        let current = match read_owned(&location.fd, &location.name, self.cap) {
            Ok(current) => current,
            Err(error) => {
                gate.require_reread();
                return Err(error);
            }
        };
        if let Err(error) = check_current(&location, &backup, current.as_deref(), expected) {
            gate.require_reread();
            return Err(error);
        }
        if current.as_deref() == Some(bytes) {
            return Ok(Commit::Unchanged);
        }
        // A symlink, FIFO or directory at the backup name is refused before
        // anything is written.
        regular_entry(&location.fd, &backup)?;
        sweep_staging(&location)?;

        // Stage both files first; the fsyncs are the slow part.
        let staged = stage(&location, bytes)?;
        let staged_backup = match current
            .as_deref()
            .filter(|_| backup_policy == BackupPolicy::Rotate)
            .map(|previous| stage(&location, previous))
        {
            None => None,
            Some(Ok(name)) => Some(name),
            Some(Err(error)) => {
                let _ = remove_if_present(&location.fd, &staged);
                return Err(error);
            }
        };
        // Then reread and compare immediately before the renames, so a hand
        // edit saved during the fsyncs is a conflict, not a silent loss. A
        // writer that ignores the lock can still land in the few syscalls
        // between this reread and the primary rename; that window is
        // inherent to rename-based publication.
        let published = match unchanged_since(&location, &backup, self.cap, expected, true) {
            Ok(()) => {
                let cleared = if backup_policy == BackupPolicy::Clear {
                    remove_if_present(&location.fd, &backup)
                } else {
                    Ok(())
                };
                cleared.and_then(|()| {
                    publish_staged(&location, &staged, staged_backup.as_deref(), &backup)
                })
            }
            Err(error) => {
                gate.require_reread();
                Err(error)
            }
        };
        if let Err(error) = published {
            let _ = remove_if_present(&location.fd, &staged);
            if let Some(staged_backup) = &staged_backup {
                let _ = remove_if_present(&location.fd, staged_backup);
            }
            return Err(error);
        }
        fault_point!(PrimaryPublished);
        if let Err(error) = sync_published_directory(&location.fd, "publishing store file") {
            gate.require_reread();
            return Err(error);
        }
        gate.arm(Snapshot::of(Some(bytes)));
        Ok(Commit::Published)
    }

    /// The parent directory without creating it; `None` when a component is
    /// missing.
    pub(crate) fn existing_parent(&self) -> Result<Option<Parent>, StoreError> {
        match parent(&self.base, &self.path, false, MODE_0700) {
            Ok(location) => Ok(Some(location)),
            Err(StoreError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

/// Checks the primary as reread under the lock against the loaded
/// `expected` snapshot: a change is a [`StoreError::Conflict`],
/// and a missing primary beside anything at the backup name is
/// [`StoreError::RecoveryNeeded`], however the gate was armed.
fn check_current(
    location: &Parent,
    backup: &OsStr,
    current: Option<&[u8]>,
    expected: Snapshot,
) -> Result<(), StoreError> {
    if Snapshot::of(current) != expected {
        return Err(StoreError::Conflict);
    }
    if current.is_none() && entry_exists(&location.fd, backup)? {
        return Err(StoreError::RecoveryNeeded);
    }
    Ok(())
}

/// The final reread and compare before publication: the primary must still
/// match `expected`; with `refuse_recovery`, a missing primary beside a
/// backup is refused too.
pub(crate) fn unchanged_since(
    location: &Parent,
    backup: &OsStr,
    cap: u64,
    expected: Snapshot,
    refuse_recovery: bool,
) -> Result<(), StoreError> {
    fault_point!(Staged);
    let digest = read_regular_at_with(&location.fd, &location.name, cap, |source, _| {
        hash_contents(source)
    })?;
    let now = Snapshot(owned_contents(digest)?);
    if now != expected {
        return Err(StoreError::Conflict);
    }
    if refuse_recovery && now == Snapshot::absent() && entry_exists(&location.fd, backup)? {
        return Err(StoreError::RecoveryNeeded);
    }
    Ok(())
}

/// Renames the staged verified previous primary (if any) to `.bak`, then
/// the staged new primary into place.
fn publish_staged(
    location: &Parent,
    staged: &OsStr,
    staged_backup: Option<&OsStr>,
    backup: &OsStr,
) -> Result<(), StoreError> {
    if let Some(staged_backup) = staged_backup {
        fault_point!(BackupStaged);
        renameat(&location.fd, staged_backup, &location.fd, backup)
            .map_err(|error| StoreError::io("publish backup", error))?;
        fault_point!(EntryRenamed);
        fault_point!(BackupPublished);
    }
    renameat(&location.fd, staged, &location.fd, &location.name)
        .map_err(|error| StoreError::io("publish store file", error))?;
    fault_point!(EntryRenamed);
    Ok(())
}

/// Reads a bounded regular file owned by the current user, without
/// following a symlink or blocking on a FIFO. `None` when absent.
pub(crate) fn read_owned(
    parent: &OwnedFd,
    name: &OsStr,
    maximum: u64,
) -> Result<Option<Vec<u8>>, StoreError> {
    owned_contents(read_regular_at(parent, name, maximum)?)
}

fn owned_contents<T>(contents: Option<(T, rustix::fs::Stat)>) -> Result<Option<T>, StoreError> {
    let Some((contents, stat)) = contents else {
        return Ok(None);
    };
    if stat.st_uid != rustix::process::getuid().as_raw() {
        return Err(StoreError::WrongOwner);
    }
    Ok(Some(contents))
}

/// Hashes the file with the bounded scratch space of the streaming copy.
fn hash_contents(source: &mut impl Read) -> io::Result<[u8; 32]> {
    let mut sink = DigestWriter(Sha256::new());
    io::copy(source, &mut sink)?;
    Ok(sink.0.finalize().into())
}

struct DigestWriter(Sha256);

impl Write for DigestWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Writes `bytes` to a fresh `0600` staging file in the destination
/// directory and fsyncs it. The staging file is removed on failure.
pub(crate) fn stage(location: &Parent, bytes: &[u8]) -> Result<OsString, StoreError> {
    let name = staging_name(&location.name, &random_hex()?);
    let written = (|| {
        let mut file = File::from(open_new(&location.fd, &name, MODE_0600)?);
        file.write_all(bytes)
            .map_err(|error| StoreError::io("write staging file", error))?;
        fault_point!(StageWritten);
        fchmod(&file, MODE_0600).map_err(|error| StoreError::io("set staging mode", error))?;
        sync_file(&file, "sync staging file")?;
        fault_point!(StageSynced);
        Ok(())
    })();
    match written {
        Ok(()) => Ok(name),
        Err(error) => {
            let _ = remove_if_present(&location.fd, &name);
            Err(error)
        }
    }
}

/// Atomically replaces one bounded regular file below `base`, using a fresh
/// descriptor-relative no-follow staging name and a directory durability
/// barrier. This is for non-store recovery metadata whose caller already
/// owns the transaction lock; normal stores use [`AtomicConfig::commit`].
///
/// # Errors
///
/// Returns a store error for an absent/non-regular target, unsafe traversal,
/// an oversized replacement, or a failed write, rename, or barrier.
pub fn replace_regular_file(
    base: &Path,
    path: &Path,
    bytes: &[u8],
    maximum: u64,
) -> Result<(), StoreError> {
    replace_regular_file_inner(base, path, bytes, maximum, true)
}

/// Replaces recovery metadata after its caller has already applied the
/// transaction's bounded staging sweep. Unlike [`replace_regular_file`],
/// this leaves every remaining store-pattern staging file untouched.
///
/// # Errors
///
/// As [`replace_regular_file`].
pub fn replace_regular_file_preserving_staging(
    base: &Path,
    path: &Path,
    bytes: &[u8],
    maximum: u64,
) -> Result<(), StoreError> {
    replace_regular_file_inner(base, path, bytes, maximum, false)
}

/// Publishes a trusted recovery copy at `path`, creating or replacing its
/// regular final component through the ordinary fsynced staging protocol.
/// The caller owns the corresponding store lock and has already validated
/// the transaction identity. This is used to reconstruct an atomic store's
/// `.bak` after a power loss may have retained the new primary but dropped
/// the unsynced backup rename.
///
/// # Errors
///
/// Returns a store error for unsafe traversal, a non-regular existing
/// object, an oversized copy, or a failed write, rename or barrier.
pub fn publish_recovery_copy(
    base: &Path,
    path: &Path,
    bytes: &[u8],
    maximum: u64,
) -> Result<(), StoreError> {
    if u64::try_from(bytes.len()).map_or(true, |length| length > maximum) {
        return Err(StoreError::TooLarge);
    }
    let location = parent(base, path, true, MODE_0700)?;
    regular_entry(&location.fd, &location.name)?;
    sweep_staging(&location)?;
    let staged = stage(&location, bytes)?;
    let published = renameat(&location.fd, &staged, &location.fd, &location.name)
        .map_err(|error| StoreError::io("publish recovery copy", error))
        .and_then(|()| {
            fault_point!(EntryRenamed);
            sync_published_directory(&location.fd, "publishing recovery copy")
        });
    if published.is_err() {
        let _ = remove_if_present(&location.fd, &staged);
    }
    published
}

fn replace_regular_file_inner(
    base: &Path,
    path: &Path,
    bytes: &[u8],
    maximum: u64,
    sweep: bool,
) -> Result<(), StoreError> {
    if u64::try_from(bytes.len()).map_or(true, |length| length > maximum) {
        return Err(StoreError::TooLarge);
    }
    let location = parent(base, path, false, MODE_0700)?;
    if !regular_entry(&location.fd, &location.name)? {
        return Err(StoreError::RecoveryNeeded);
    }
    if sweep {
        sweep_staging(&location)?;
    }
    let staged = stage(&location, bytes)?;
    let published = renameat(&location.fd, &staged, &location.fd, &location.name)
        .map_err(|error| StoreError::io("publish recovery metadata", error))
        .and_then(|()| {
            fault_point!(EntryRenamed);
            sync_published_directory(&location.fd, "publishing recovery metadata")
        });
    if published.is_err() {
        let _ = remove_if_present(&location.fd, &staged);
    }
    published
}

/// `.<file>.<32 lowercase hex>.tmp`: a staging name that no store item can
/// take (items never start with `.`) and that names its target exactly.
pub(crate) fn staging_name(target: &OsStr, token: &str) -> OsString {
    let mut name = OsString::from(".");
    name.push(target);
    name.push(".");
    name.push(token);
    name.push(".tmp");
    name
}

/// Whether `candidate` is a staging name of exactly `target`.
#[must_use]
pub fn is_staging_name(target: &OsStr, candidate: &OsStr) -> bool {
    let candidate = candidate.as_bytes();
    let target = target.as_bytes();
    let Some(rest) = candidate.strip_prefix(b".") else {
        return false;
    };
    let Some(rest) = rest.strip_prefix(target) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix(b".") else {
        return false;
    };
    let Some(token) = rest.strip_suffix(b".tmp") else {
        return false;
    };
    token.len() == 32
        && token
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
}

/// Removes this file's stale staging files, left by an interrupted commit or
/// restore. Only the exclusive lock holder stages for this file, so every
/// match is stale. Non-regular matches are left alone.
pub(crate) fn sweep_staging(location: &Parent) -> Result<(), StoreError> {
    let entries = rustix::fs::Dir::read_from(&location.fd)
        .map_err(|error| StoreError::io("list store directory", error))?;
    for entry in entries {
        let entry = entry.map_err(|error| StoreError::io("list store directory", error))?;
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if !is_staging_name(&location.name, name) {
            continue;
        }
        match statat(&location.fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile => {
                match unlinkat(&location.fd, name, AtFlags::empty()) {
                    Ok(()) => {
                        fault_point!(EntryUnlinked);
                    }
                    Err(rustix::io::Errno::NOENT) => {}
                    Err(error) => return Err(StoreError::io("remove stale staging file", error)),
                }
            }
            Ok(_) | Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(StoreError::io("inspect staging file", error)),
        }
    }
    Ok(())
}

pub(crate) fn appended(name: &OsStr, suffix: &str) -> OsString {
    let mut result = name.to_os_string();
    result.push(suffix);
    result
}

pub(crate) fn backup_name(name: &OsStr) -> OsString {
    appended(name, ".bak")
}

/// Unlinks an atomic recovery file and its staging siblings. The caller
/// owns the file's transaction lock.
///
/// # Errors
///
/// Traversal, unlink or directory sync failed.
pub fn remove_recovery_file(base: &Path, path: &Path) -> Result<(), StoreError> {
    match parent(base, path, false, MODE_0700) {
        Ok(location) => remove_files(&location, None),
        Err(StoreError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn remove_files(location: &Parent, backup: Option<&OsStr>) -> Result<(), StoreError> {
    // Attempt staging and backup unlinks first, then attempt the primary
    // even after an unlink failure. Startup can identify a surviving backup.
    let sweep = || {
        let mut result = Ok(());
        for entry in rustix::fs::Dir::read_from(&location.fd)
            .map_err(|error| StoreError::io("list store directory", error))?
        {
            let entry = entry.map_err(|error| StoreError::io("list store directory", error))?;
            let name = OsStr::from_bytes(entry.file_name().to_bytes());
            if is_staging_name(&location.name, name)
                || backup.is_some_and(|backup| is_staging_name(backup, name))
            {
                let removed = remove_if_present(&location.fd, name);
                if result.is_ok() {
                    result = removed;
                }
            }
        }
        result
    };
    let staging = sweep();
    let backup = backup.map_or(Ok(()), |name| remove_if_present(&location.fd, name));
    let primary = remove_if_present(&location.fd, &location.name);
    staging
        .and(backup)
        .and(primary)
        .and(sync_published_directory(
            &location.fd,
            "removing store files",
        ))
}

/// Reads one bounded regular file without following a symlink at or below
/// `base` (the symlink rule) or blocking on a FIFO. Missing files return
/// `None`.
///
/// # Errors
///
/// Returns [`StoreError`] for a path outside `base`, unsafe traversal, a
/// non-regular or oversized file, or an I/O failure.
pub fn read_regular_file(
    base: &Path,
    path: &Path,
    maximum: u64,
) -> Result<Option<Vec<u8>>, StoreError> {
    let location = match parent(base, path, false, MODE_0700) {
        Ok(location) => location,
        Err(StoreError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    read_regular_at(&location.fd, &location.name, maximum)
        .map(|value| value.map(|(bytes, _)| bytes))
}

#[cfg(test)]
pub(crate) mod tests;
