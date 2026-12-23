use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use myxstream_core::roots::Roots;
use myxstream_core::roots::inventory::{Store, is_settings_stem, package_settings_stem};
use myxstream_core::values::{Id, PackageId};
use rustix::fs::{FileType, FlockOperation, Mode, OFlags, flock, fstat, ftruncate, openat};

use crate::fs::{MODE_0600, MODE_0700, MODE_0777, parent};
use crate::roots::trusted_base;
use crate::{FailureReason, StoreError};

/// Non-blocking daemon instance lock held by its owned descriptor.
#[derive(Debug)]
pub struct InstanceLock {
    fd: OwnedFd,
}

impl InstanceLock {
    /// Acquires an exclusive non-blocking lock, truncates its regular file,
    /// and writes the exact `<pid>\n` bytes.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::LockContended`] for a live holder and another
    /// [`StoreError`] for an unsafe lock path/type or I/O failure.
    pub fn acquire(path: &Path) -> Result<Self, StoreError> {
        let location = parent(file_directory(path)?, path, true, MODE_0777)?;
        let fd = open_lock(&location.fd, &location.name, MODE_0600)?;
        flock(&fd, FlockOperation::NonBlockingLockExclusive).map_err(|error| {
            if error == rustix::io::Errno::WOULDBLOCK {
                StoreError::LockContended
            } else {
                StoreError::io("acquire instance lock", error)
            }
        })?;
        rustix::fs::fchmod(&fd, MODE_0600)
            .map_err(|error| StoreError::io("set instance lock mode", error))?;
        ftruncate(&fd, 0).map_err(|error| StoreError::io("truncate instance lock", error))?;
        let mut file = File::from(fd);
        file.write_all(format!("{}\n", std::process::id()).as_bytes())
            .map_err(|error| StoreError::io("write instance lock pid", error))?;
        Ok(Self { fd: file.into() })
    }

    /// Reports that the descriptor still owns the lock object.
    #[must_use]
    pub fn is_held(&self) -> bool {
        let _ = &self.fd;
        true
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        let _ = flock(&self.fd, FlockOperation::Unlock);
    }
}

/// One store lock, in the fixed global acquisition order.
///
/// The derived [`Ord`] *is* that order: plugin-policy, plugin settings
/// (sorted by file stem), install, assets, deck-state, device settings
/// (sorted by id), mixer, mixer-profiles, app, cache, deckd-presentation,
/// observations. The
/// per-package plugin-settings locks sort by their digest stem, which names both the file and
/// the lock, so a stem-addressed restore can lock before it reads.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum LockName {
    /// `D/locks/action-resources.lock`: the plugin action-resource index,
    /// its blobs and materialised views. Every index writer and
    /// the startup sweep take it.
    ActionResources,
    /// `C/locks/plugin-settings/<stem>.lock`, the stem being the SHA-256
    /// of the package id.
    PluginSettings(SettingsStem),
    /// `D/locks/assets.lock`: the asset index and its blobs.
    Assets,
    /// `C/locks/deck-state.lock`.
    DeckState,
    /// `C/locks/devices/<Id>.lock`.
    DeviceSettings(Id),
    /// `C/locks/mixer.lock`.
    Mixer,
    /// `C/locks/mixer-profiles.lock`.
    MixerProfiles,
    /// `C/locks/app.lock`.
    App,
    /// `K/locks/index.lock`: the cache index.
    Cache,
    /// `S/locks/deckd-presentation.lock`.
    DeckdPresentation,
    /// `S/locks/deckd-settings.lock`.
    DeckdSettings,
}

impl LockName {
    /// The lock that guards `store`. `item` is required for
    /// `device_settings` (an `Id`) and `plugin_settings` (a `PackageId` or
    /// its digest stem),
    /// whose items each have their own lock, and refused for every other
    /// store, whose lock covers the whole store.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::InvalidItem`] for a missing, refused or
    /// ill-formed item.
    pub fn for_store(store: Store, item: Option<&str>) -> Result<Self, StoreError> {
        match (store, item) {
            (Store::DeviceSettings, Some(item)) => Id::new(item)
                .map(Self::DeviceSettings)
                .map_err(|_| StoreError::InvalidItem),
            // A plugin-settings item must say whether it is a package's own
            // id or a user-named stem: use [`LockName::plugin_settings`].
            (Store::PluginSettings, _) | (Store::DeviceSettings, None) | (_, Some(_)) => {
                Err(StoreError::InvalidItem)
            }
            (Store::Mixer, None) => Ok(Self::Mixer),
            (Store::MixerProfiles, None) => Ok(Self::MixerProfiles),
            (Store::AppSettings, None) => Ok(Self::App),
            (Store::DeckState, None) => Ok(Self::DeckState),
            (Store::AssetIndex, None) => Ok(Self::Assets),
            (Store::CacheIndex, None) => Ok(Self::Cache),
            (Store::DeckdPresentation, None) => Ok(Self::DeckdPresentation),
            (Store::DeckdSettings, None) => Ok(Self::DeckdSettings),
        }
    }

    /// The lock of one plugin-settings item, named by its stem.
    #[must_use]
    pub fn plugin_settings(item: &PluginSettingsItem) -> Self {
        Self::PluginSettings(item.stem())
    }

    /// The lock file's path under `roots`.
    #[must_use]
    pub fn path(&self, roots: &Roots) -> PathBuf {
        let config = roots.config_dir().join("locks");
        let data = roots.data_dir().join("locks");
        match self {
            Self::ActionResources => data.join("action-resources.lock"),
            Self::PluginSettings(stem) => config
                .join("plugin-settings")
                .join(format!("{}.lock", stem.as_str())),
            Self::Assets => data.join("assets.lock"),
            Self::DeckState => config.join("deck-state.lock"),
            Self::DeviceSettings(id) => config.join("devices").join(format!("{id}.lock")),
            Self::Mixer => config.join("mixer.lock"),
            Self::MixerProfiles => config.join("mixer-profiles.lock"),
            Self::App => config.join("app.lock"),
            Self::Cache => roots.cache_dir().join("locks").join("index.lock"),
            Self::DeckdPresentation => roots
                .state_dir()
                .join("locks")
                .join("deckd-presentation.lock"),
            Self::DeckdSettings => roots.state_dir().join("locks").join("deckd-settings.lock"),
        }
    }
}

/// The file stem that names a `plugin_settings` item's file and lock: the
/// lowercase hex SHA-256 of its package id.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SettingsStem(String);

impl SettingsStem {
    /// The stem of a package's own settings: always the hash of its id,
    /// even when the id is itself 64 hex characters.
    #[must_use]
    pub fn for_package(package: &PackageId) -> Self {
        Self(package_settings_stem(package))
    }

    /// The 64 lowercase hex characters.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// How a `plugin_settings` item is addressed.
///
/// The two forms are distinct types so a package id is never mistaken for
/// a stem: a package whose id is 64 hex characters still hashes, and a
/// package whose id equals another package's stem gets its own file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PluginSettingsItem {
    /// A package's own settings, by its id: always hashed to the stem. Every
    /// daemon path (loading, saving, removal) uses this form.
    Package(PackageId),
    /// A user-named file stem, the digest form. Accepted only where a user
    /// names an item: the CLI resolver, a daemon tool's restore argument and
    /// `store.restoreBackup`'s `itemId` ([`PluginSettingsItem::from_user`]).
    Stem(SettingsStem),
}

impl PluginSettingsItem {
    /// A user-facing item: 64 lowercase hex characters are the digest form;
    /// anything else must be a `PackageId`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::InvalidItem`] for an item that is neither.
    pub fn from_user(item: &str) -> Result<Self, StoreError> {
        if is_settings_stem(item) {
            return Ok(Self::Stem(SettingsStem(item.to_owned())));
        }
        PackageId::new(item)
            .map(Self::Package)
            .map_err(|_| StoreError::InvalidItem)
    }

    /// The stem that names the file and its lock.
    #[must_use]
    pub fn stem(&self) -> SettingsStem {
        match self {
            Self::Package(package) => SettingsStem::for_package(package),
            // clone: the stem is returned by value for both forms.
            Self::Stem(stem) => stem.clone(),
        }
    }

    /// Checks the `package_uuid` a codec read from the file against this
    /// item. For a package's own settings the stored id must
    /// **equal** the package id; for a user-named stem it must hash to the
    /// stem, and the stored id then names the package.
    ///
    /// # Errors
    ///
    /// Returns [`FailureReason::Identity`] on a mismatch.
    pub fn verify_stored(&self, stored: &PackageId) -> Result<(), FailureReason> {
        let matches = match self {
            Self::Package(package) => package == stored,
            Self::Stem(stem) => &SettingsStem::for_package(stored) == stem,
        };
        if matches {
            Ok(())
        } else {
            Err(FailureReason::Identity)
        }
    }
}

/// How a [`LockSet`] holds its locks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LockMode {
    /// `LOCK_SH` on existing lock files only: the offline check.
    Shared,
    /// `LOCK_EX`, creating lock files as needed: commits and restores.
    Exclusive,
}

/// The bounded, all-or-nothing wait of a shared lock set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SharedWait {
    /// Back-off between rounds after contention.
    pub step: Duration,
    /// Total time after which the set is reported busy.
    pub limit: Duration,
}

impl SharedWait {
    /// A 50 ms back-off, within 5 s in total.
    pub const STANDARD: Self = Self {
        step: Duration::from_millis(50),
        limit: Duration::from_secs(5),
    };
}

impl Default for SharedWait {
    fn default() -> Self {
        Self::STANDARD
    }
}

#[derive(Debug)]
struct HeldLock {
    name: LockName,
    /// The root-qualified lock file path, the identity a proof is checked
    /// against.
    path: PathBuf,
    /// `None` for a shared lock whose file did not exist: nothing to lock.
    fd: Option<OwnedFd>,
}

/// A set of store locks held together, taken in the fixed global
/// order and released when dropped. Lock files are never
/// unlinked.
///
/// Store operations take a `&LockSet` as proof that the lock covering their
/// file is held in the mode they need.
#[derive(Debug)]
pub struct LockSet {
    mode: LockMode,
    held: Vec<HeldLock>,
}

impl LockSet {
    /// Takes every named lock exclusively, blocking, in the fixed global
    /// order (holding earlier locks while waiting for later ones, which the
    /// shared order makes deadlock-free). Missing lock directories are
    /// created `0700` and lock files `0600`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] for an unsafe lock path (a symlink or
    /// non-regular lock file, a symlinked parent) or an I/O failure. No lock
    /// is held on error.
    pub fn exclusive(
        roots: &Roots,
        names: impl IntoIterator<Item = LockName>,
    ) -> Result<Self, StoreError> {
        let mut set = Self {
            mode: LockMode::Exclusive,
            held: Vec::new(),
        };
        for name in ordered(names) {
            let path = name.path(roots);
            let fd = open_exclusive_lock(roots, &path)?;
            loop {
                match flock(&fd, FlockOperation::LockExclusive) {
                    Ok(()) => break,
                    Err(rustix::io::Errno::INTR) => {}
                    Err(error) => return Err(StoreError::io("acquire store lock", error)),
                }
            }
            set.held.push(HeldLock {
                name,
                path,
                fd: Some(fd),
            });
        }
        Ok(set)
    }

    /// Takes a single exclusive store lock before the caller's deadline.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Busy`] when the deadline expires or a store
    /// error for an unsafe lock path or I/O failure.
    pub fn exclusive_before(
        roots: &Roots,
        name: LockName,
        deadline: Instant,
    ) -> Result<Self, StoreError> {
        if Instant::now() >= deadline {
            return Err(StoreError::Busy);
        }
        let path = name.path(roots);
        let fd = open_exclusive_lock(roots, &path)?;
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            match flock(&fd, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => {
                    return Ok(Self {
                        mode: LockMode::Exclusive,
                        held: vec![HeldLock {
                            path,
                            name,
                            fd: Some(fd),
                        }],
                    });
                }
                Err(rustix::io::Errno::WOULDBLOCK | rustix::io::Errno::INTR) => {
                    std::thread::sleep(remaining.min(SharedWait::STANDARD.step));
                }
                Err(error) => return Err(StoreError::io("acquire store lock", error)),
            }
        }
        Err(StoreError::Busy)
    }

    /// Takes every named lock shared, never creating a lock file or
    /// directory. A lock file that does not exist is skipped.
    ///
    /// Acquisition is all-or-nothing: each round tries every lock with
    /// `LOCK_SH|LOCK_NB` in the fixed global order; on contention it
    /// releases every lock already taken, waits `wait.step` and retries,
    /// so no partial set is held while waiting.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Busy`] when the set is not obtained within
    /// `wait.limit`, and another [`StoreError`] for an unsafe lock path or an
    /// I/O failure.
    pub fn shared_existing(
        roots: &Roots,
        names: impl IntoIterator<Item = LockName>,
        wait: SharedWait,
    ) -> Result<Self, StoreError> {
        let names = ordered(names);
        let started = Instant::now();
        loop {
            if let Some(fds) = try_shared_round(roots, &names)? {
                return Ok(Self {
                    mode: LockMode::Shared,
                    held: names
                        .into_iter()
                        .zip(fds)
                        .map(|(name, fd)| HeldLock {
                            path: name.path(roots),
                            name,
                            fd,
                        })
                        .collect(),
                });
            }
            let elapsed = started.elapsed();
            if elapsed >= wait.limit {
                return Err(StoreError::Busy);
            }
            std::thread::sleep(wait.step.min(wait.limit.saturating_sub(elapsed)));
        }
    }

    /// The mode every lock of the set is held in.
    #[must_use]
    pub fn mode(&self) -> LockMode {
        self.mode
    }

    /// The locks of the set, in acquisition order.
    pub fn names(&self) -> impl Iterator<Item = &LockName> {
        self.held.iter().map(|held| &held.name)
    }

    /// Whether the lock file at `path` (root-qualified) is held, and
    /// exclusively when `exclusive` is needed.
    pub(crate) fn require(&self, path: &Path, exclusive: bool) -> Result<(), StoreError> {
        let held = self.held.iter().any(|held| held.path == path);
        if held && (!exclusive || self.mode == LockMode::Exclusive) {
            Ok(())
        } else {
            Err(StoreError::LockNotHeld)
        }
    }
}

impl Drop for LockSet {
    fn drop(&mut self) {
        for held in self.held.iter().rev() {
            if let Some(fd) = &held.fd {
                let _ = flock(fd, FlockOperation::Unlock);
            }
        }
    }
}

fn ordered(names: impl IntoIterator<Item = LockName>) -> Vec<LockName> {
    let mut names: Vec<LockName> = names.into_iter().collect();
    names.sort();
    names.dedup();
    names
}

/// One all-or-nothing round: one descriptor per name (`None` for an absent
/// lock file), each holding `LOCK_SH`. `Ok(None)` means contention; every
/// lock taken in this round has then been released by closing its
/// descriptor.
fn try_shared_round(
    roots: &Roots,
    names: &[LockName],
) -> Result<Option<Vec<Option<OwnedFd>>>, StoreError> {
    let mut fds = Vec::with_capacity(names.len());
    for name in names {
        let fd = open_existing_lock(roots, &name.path(roots))?;
        if let Some(fd) = &fd {
            match flock(fd, FlockOperation::NonBlockingLockShared) {
                Ok(()) => {}
                Err(rustix::io::Errno::WOULDBLOCK | rustix::io::Errno::INTR) => return Ok(None),
                Err(error) => return Err(StoreError::io("acquire shared store lock", error)),
            }
        }
        fds.push(fd);
    }
    Ok(Some(fds))
}

fn open_exclusive_lock(roots: &Roots, path: &Path) -> Result<OwnedFd, StoreError> {
    let location = parent(&trusted_base(roots, path)?, path, true, MODE_0700)?;
    let fd = openat(
        &location.fd,
        &location.name,
        OFlags::RDWR | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        MODE_0600,
    )
    .map_err(|error| refusal_or_io("open store lock", error))?;
    let stat = fstat(&fd).map_err(|error| StoreError::io("inspect store lock", error))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(StoreError::NotRegularFile);
    }
    if stat.st_mode & 0o7777 != 0o600 {
        rustix::fs::fchmod(&fd, MODE_0600)
            .map_err(|error| StoreError::io("set store lock mode", error))?;
    }
    Ok(fd)
}

/// Opens an existing lock file read-only without creating it or any parent.
/// `Ok(None)` when the file or one of its parents does not exist.
fn open_existing_lock(roots: &Roots, path: &Path) -> Result<Option<OwnedFd>, StoreError> {
    let location = match parent(&trusted_base(roots, path)?, path, false, MODE_0700) {
        Ok(location) => location,
        Err(StoreError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let fd = match openat(
        &location.fd,
        &location.name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(error) => return Err(refusal_or_io("open existing store lock", error)),
    };
    let stat = fstat(&fd).map_err(|error| StoreError::io("inspect store lock", error))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(StoreError::NotRegularFile);
    }
    Ok(Some(fd))
}

/// The directory holding a runtime file: the trusted base for files that
/// live directly in `R`.
fn file_directory(path: &Path) -> Result<&Path, StoreError> {
    path.parent().ok_or(StoreError::UnsafePath)
}

/// `O_NOFOLLOW` on a symlink fails with `ELOOP`: report it as the refusal
/// it is.
fn refusal_or_io(operation: &'static str, error: rustix::io::Errno) -> StoreError {
    if error == rustix::io::Errno::LOOP {
        StoreError::NotRegularFile
    } else {
        StoreError::io(operation, error)
    }
}

/// Fails closed while probing whether another process owns an instance lock.
#[must_use]
pub fn foreign_holder(path: &Path) -> bool {
    probe_foreign_holder(path).unwrap_or(true)
}

fn probe_foreign_holder(path: &Path) -> Result<bool, StoreError> {
    Ok(match probe_instance(path)? {
        InstanceHolder::Free => false,
        InstanceHolder::Held(pid) => pid != Some(std::process::id()),
    })
}

/// What one non-blocking probe of an [`InstanceLock`] path found.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstanceHolder {
    /// No process holds the lock.
    Free,
    /// A process holds the lock: the pid recorded in the file, when the
    /// holder has written one (`None` between its lock and its write).
    Held(Option<u32>),
}

/// Probes an instance lock without keeping it: a momentary non-blocking
/// exclusive `flock` on a second descriptor, released at once when it is
/// granted. Unlike [`foreign_holder`] it reports a failed probe instead of
/// failing closed, and it names the recorded pid.
///
/// # Errors
///
/// Returns a [`StoreError`] for an absent parent, an unsafe lock path or
/// type, or an I/O failure.
pub fn probe_instance(path: &Path) -> Result<InstanceHolder, StoreError> {
    let location = parent(file_directory(path)?, path, false, MODE_0777)?;
    let fd = open_lock(&location.fd, &location.name, MODE_0600)?;
    match flock(&fd, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {
            flock(&fd, FlockOperation::Unlock)
                .map_err(|error| StoreError::io("release lock probe", error))?;
            Ok(InstanceHolder::Free)
        }
        Err(error) if error == rustix::io::Errno::WOULDBLOCK => {
            let mut file = File::from(fd);
            file.seek(SeekFrom::Start(0))
                .map_err(|source| StoreError::io("seek lock pid", source))?;
            let mut text = String::new();
            file.take(64)
                .read_to_string(&mut text)
                .map_err(|source| StoreError::io("read lock pid", source))?;
            Ok(InstanceHolder::Held(text.trim().parse::<u32>().ok()))
        }
        Err(error) => Err(StoreError::io("probe instance lock", error)),
    }
}

fn open_lock(parent: &OwnedFd, name: &std::ffi::OsStr, mode: Mode) -> Result<OwnedFd, StoreError> {
    let fd = openat(
        parent,
        name,
        OFlags::RDWR | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        mode,
    )
    .map_err(|error| StoreError::io("open lock file", error))?;
    let stat = fstat(&fd).map_err(|error| StoreError::io("inspect lock file", error))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(StoreError::NotRegularFile);
    }
    Ok(fd)
}
