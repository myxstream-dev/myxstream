//! The single-version installed plugin store.
//! Its caller serialises transactions and owns the process stop/start sequence.

mod recovery;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use myxstream_core::roots::Roots;
use myxstream_core::timestamp::Timestamp;
use myxstream_core::values::{Digest, PackageId};
use myxstream_store::StoreError;
use myxstream_store::atomic::{publish_recovery_copy, read_regular_file, remove_recovery_file};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::package::manifest::parse_manifest;
use crate::package::unpack::{UnpackError, UnpackedPackage, unpack_package_until};

use recovery::{move_folder, remove_path};

/// Maximum number of installed packages.
pub const MAX_PLUGINS: usize = 256;
const INDEX_METADATA_BYTES: u64 = 1024 * 1024;
// Reserve space for fixed table ids even at the original metadata limit.
const INDEX_BYTES: u64 = INDEX_METADATA_BYTES + 128 * 1024;
const USED_CAPABILITIES: &str = "used_unprovided_capabilities";
const ARCHIVE_BYTES: u64 = 1024 * 1024 * 1024;

/// A failed store operation.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The file is not a supported package archive.
    #[error(transparent)]
    Archive(#[from] UnpackError),
    /// Missing or invalid index or package metadata.
    #[error("The installed plugin index or manifest metadata is invalid.")]
    Metadata,
    /// An owned store path has the wrong type.
    #[error("The plugin folder is already occupied.")]
    Occupied,
    /// Admission expired before the index could commit.
    #[error("The plugin package operation timed out.")]
    Expired,
    /// A required manifest field is absent, blank or unusable.
    #[error("The plugin manifest requires {0}.")]
    MissingField(&'static str),
    /// A new id would exceed the index cap.
    #[error("The installed plugin limit has been reached.")]
    Full,
    /// The requested id is not installed.
    #[error("The plugin is not installed.")]
    Absent,
    /// File operation failed.
    #[error("The installed plugin folder could not be updated.")]
    Io(#[from] io::Error),
    /// Index I/O failed.
    #[error("The installed plugin index could not be updated.")]
    Store(#[from] StoreError),
}

/// The machine-owned plugin record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    /// Identity taken from the suffix-free folder name.
    pub id: PackageId,
    /// Manifest display name.
    pub name: String,
    /// Manifest author.
    pub author: String,
    /// Manifest version.
    pub version: String,
    /// Whether to start the plugin at daemon startup.
    pub enabled: bool,
    /// Installation time in UTC.
    pub installed_at: Timestamp,
    /// Basename of the chosen archive.
    pub source_filename: String,
    /// SDK command ids observed for this installed copy.
    pub used_unprovided_capabilities: BTreeSet<&'static str>,
}

impl Entry {
    fn decode(value: &Value) -> Option<Self> {
        let text = |key| value.get(key)?.as_str();
        let id = PackageId::new(text("id")?).ok()?;
        Some(Self {
            id,
            name: text("name")?.to_owned(),
            author: text("author")?.to_owned(),
            version: text("version")?.to_owned(),
            enabled: value.get("enabled")?.as_bool()?,
            installed_at: text("installed_at")?.parse().ok()?,
            source_filename: text("source_filename")?.to_owned(),
            used_unprovided_capabilities: value
                .get(USED_CAPABILITIES)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter_map(crate::capabilities::command_id)
                .collect(),
        })
    }

    fn encode(&self) -> Value {
        let mut row = json!({
            "id": self.id.as_str(),
            "name": self.name,
            "author": self.author,
            "version": self.version,
            "enabled": self.enabled,
            "installed_at": self.installed_at.to_string(),
            "source_filename": self.source_filename,
        });
        if !self.used_unprovided_capabilities.is_empty()
            && let Some(members) = row.as_object_mut()
        {
            members.insert(
                USED_CAPABILITIES.to_owned(),
                json!(self.used_unprovided_capabilities),
            );
        }
        row
    }
}

/// Owns the private staging directory, the staged tree and the archive identity.
#[derive(Debug)]
pub struct Staged {
    directory: Scratch,
    /// Inspection of the exact archive this transaction can publish.
    pub package: UnpackedPackage,
    /// SHA-256 of the private copy consumed by extraction.
    pub sha256: Digest,
}

impl Staged {
    /// Create a record for this exact staged plugin.
    ///
    /// # Errors
    /// Required manifest metadata is missing or invalid.
    pub fn entry(&self, source_filename: String, enabled: bool) -> Result<Entry, Error> {
        let summary = &self.package.summary;
        Ok(Entry {
            id: PackageId::new(summary.id.as_str()).map_err(|_| Error::Metadata)?,
            name: required(summary.name.as_deref(), "Name")?.to_owned(),
            author: required(summary.author.as_deref(), "Author")?.to_owned(),
            version: required(summary.version.as_deref(), "Version")?.to_owned(),
            enabled,
            installed_at: Timestamp::try_from(time::OffsetDateTime::now_utc())
                .map_err(|_| Error::Metadata)?,
            source_filename,
            used_unprovided_capabilities: BTreeSet::new(),
        })
    }
}

fn required<'a>(value: Option<&'a str>, field: &'static str) -> Result<&'a str, Error> {
    value
        .filter(|text| !text.trim().is_empty())
        .ok_or(Error::MissingField(field))
}

#[derive(Debug)]
struct Scratch {
    path: PathBuf,
    needs_recovery: AtomicBool,
}

impl Scratch {
    fn create(data: &Path) -> Result<Self, Error> {
        let name = crate::tokens::nonce().map_err(io::Error::other)?;
        let path = data.join(recovery::scratch_name(&name));
        DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self {
            path,
            needs_recovery: AtomicBool::new(false),
        })
    }

    fn rollback(&self, prior: Option<&Path>, destination: &Path) -> Result<(), Error> {
        if let Some(prior) = prior
            && let Err(error) = move_folder(prior, destination)
        {
            self.needs_recovery.store(true, Ordering::Relaxed);
            return Err(error.into());
        }
        Ok(())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !self.needs_recovery.load(Ordering::Relaxed)
            && let Err(error) = remove_path(&self.path)
        {
            tracing::warn!(kind = ?error.kind(), "plugin staging cleanup failed");
        }
    }
}

/// Owns the in-memory index and its published copy. Methods perform blocking I/O.
#[derive(Debug)]
pub struct Store {
    data: PathBuf,
    directory: PathBuf,
    index: PathBuf,
    entries: BTreeMap<PackageId, Entry>,
    removals: BTreeMap<PackageId, Option<PathBuf>>,
}

impl Store {
    /// Load the index and reconcile it against actual plugin folders.
    ///
    /// # Errors
    /// The index is invalid or the store is inaccessible.
    pub fn open(roots: &Roots) -> Result<Self, Error> {
        let data = roots.data_dir().to_path_buf();
        let directory = roots.installed_plugins_dir();
        let index = roots.installed_plugins_index();
        fs::create_dir_all(&data)?;
        match DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !fs::symlink_metadata(&directory)?.is_dir() {
                    return Err(Error::Occupied);
                }
            }
            Err(error) => return Err(error.into()),
        }
        let mut store = Self {
            data,
            directory,
            index,
            entries: BTreeMap::new(),
            removals: BTreeMap::new(),
        };
        let pending = store.sweep_staging()?;
        store.entries = Self::read_index(roots)?;
        store.recover(pending)?;
        store.recover_removals()?;
        let mut present = BTreeMap::new();
        for (id, entry) in &store.entries {
            match fs::symlink_metadata(store.folder(id)) {
                Ok(meta) if meta.is_dir() => {
                    present.insert(id.to_owned(), entry.to_owned());
                }
                Ok(_) => tracing::warn!(plugin = %id, "indexed plugin is missing its folder"),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    tracing::warn!(plugin = %id, "indexed plugin is missing its folder");
                }
                Err(error) => return Err(error.into()),
            }
        }
        if present.len() != store.entries.len() {
            store.save(present)?;
        }
        store.sweep_orphans()?;
        Ok(store)
    }

    /// Read the published index for a caller that does not own recovery.
    ///
    /// # Errors
    /// The index is invalid or cannot be read safely.
    pub fn read_index(roots: &Roots) -> Result<BTreeMap<PackageId, Entry>, Error> {
        read_regular_file(
            roots.data_dir(),
            &roots.installed_plugins_index(),
            INDEX_BYTES,
        )?
        .map_or_else(|| Ok(BTreeMap::new()), |bytes| Self::decode_index(&bytes))
    }

    fn decode_index(bytes: &[u8]) -> Result<BTreeMap<PackageId, Entry>, Error> {
        let json = serde_json::to_value(parse_manifest(bytes).map_err(|_| Error::Metadata)?)
            .map_err(|_| Error::Metadata)?;
        let plugins = json
            .get("plugins")
            .and_then(Value::as_array)
            .filter(|plugins| plugins.len() <= MAX_PLUGINS)
            .filter(|_| json.get("schema_version").and_then(Value::as_u64) == Some(1))
            .ok_or(Error::Metadata)?;
        let mut entries = BTreeMap::new();
        for value in plugins {
            let entry = Entry::decode(value).ok_or(Error::Metadata)?;
            // clone: the index key is also part of the persisted record.
            if entries.insert(entry.id.clone(), entry).is_some() {
                return Err(Error::Metadata);
            }
        }
        Self::encode_index(&entries)?;
        Ok(entries)
    }

    /// Installed entries in ascending id order.
    #[must_use]
    pub const fn entries(&self) -> &BTreeMap<PackageId, Entry> {
        &self.entries
    }

    /// The installed folder for a validated plugin id.
    #[must_use]
    pub fn folder(&self, id: &PackageId) -> PathBuf {
        self.directory.join(format!("{id}.sdPlugin"))
    }

    /// Snapshot and unpack a chosen file while its caller's admission is live.
    ///
    /// # Errors
    /// The operation expired, or the source, archive or staging is invalid.
    pub fn stage_until(
        data: &Path,
        source: File,
        live: &dyn Fn() -> bool,
    ) -> Result<Staged, Error> {
        let directory = Scratch::create(data)?;
        let path = directory.path.join("source.zip");
        let mut copy = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        let mut source = io::BufReader::new(source.take(ARCHIVE_BYTES.saturating_add(1)));
        let mut hasher = Sha256::new();
        let mut total = 0_u64;
        let mut buffer = vec![0_u8; 64 * 1024];
        loop {
            if !live() {
                return Err(Error::Expired);
            }
            let read = source.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            total = total.saturating_add(u64::try_from(read).map_err(io::Error::other)?);
            if total > ARCHIVE_BYTES {
                return Err(UnpackError::ArchiveSize.into());
            }
            let bytes = buffer
                .get(..read)
                .ok_or_else(|| io::Error::other("invalid read size"))?;
            hasher.update(bytes);
            copy.write_all(bytes)?;
        }
        drop(copy);
        let sha256 = Digest::new(hex::encode(hasher.finalize())).map_err(|_| Error::Metadata)?;
        let package = unpack_package_until(&path, &directory.path, live)?;
        required(package.summary.name.as_deref(), "Name")?;
        required(package.summary.author.as_deref(), "Author")?;
        required(package.summary.version.as_deref(), "Version")?;
        Ok(Staged {
            directory,
            package,
            sha256,
        })
    }

    /// Check the publication preconditions before stopping an existing process.
    ///
    /// # Errors
    /// The store is full, or a destination folder is unsafe or unexpectedly occupied.
    pub fn check_install(&self, id: &PackageId) -> Result<(), Error> {
        if self.entries.contains_key(id) {
            return if fs::symlink_metadata(self.folder(id))?.is_dir() {
                Ok(())
            } else {
                Err(Error::Occupied)
            };
        }
        if self.entries.len() == MAX_PLUGINS {
            return Err(Error::Full);
        }
        Ok(())
    }

    /// Publish a staged plugin, keeping a recoverable copy of any prior tree.
    ///
    /// # Errors
    /// A failed precondition, rename, index publication or expired admission.
    pub fn install_checked(
        &mut self,
        staged: &Staged,
        entry: Entry,
        begin_publication: impl FnOnce() -> bool,
    ) -> Result<(), Error> {
        self.check_install(&entry.id)?;
        if entry.id.as_str() != staged.package.summary.id {
            return Err(Error::Metadata);
        }
        let pending = self
            .removals
            .contains_key(&entry.id)
            // clone: the pending receipt may outlive the moved index entry.
            .then(|| entry.id.clone());
        let destination = self.folder(&entry.id);
        let prior = if let Some(old) = self.entries.get(&entry.id) {
            Some(self.park_previous(&staged.directory.path, &destination, old)?)
        } else {
            remove_path(&destination)?;
            None
        };
        let source = &staged.package.folder;
        if let Err(error) = move_folder(source, &destination) {
            staged.directory.rollback(prior.as_deref(), &destination)?;
            return Err(error.into());
        }
        let saved = if begin_publication() {
            // clone: retain the prior index until publication succeeds.
            let mut entries = self.entries.clone();
            entries.insert(entry.id.clone(), entry); // clone: the key is part of the persisted record.
            self.save(entries)
        } else {
            Err(Error::Expired)
        };
        if saved
            .as_ref()
            .is_err_and(|error| !durability_uncertain(error))
        {
            if let Err(error) = move_folder(&destination, source) {
                staged
                    .directory
                    .needs_recovery
                    .store(true, Ordering::Relaxed);
                return Err(error.into());
            }
            staged.directory.rollback(prior.as_deref(), &destination)?;
        } else if let Some(id) = pending {
            if saved.is_ok() {
                if let Err(error) = self.finish_removal(&id) {
                    tracing::warn!(plugin = %id, %error, "obsolete plugin removal receipt retained");
                }
            } else {
                // An unsynced index may roll back on restart. Keep the
                // on-disk receipt for recovery against the recovered index.
                self.removals.remove(&id);
            }
        }
        saved
    }

    /// Publish the enabled flag for an installed plugin.
    ///
    /// # Errors
    /// The id is absent or the index write failed.
    pub fn set_enabled(&mut self, id: &PackageId, enabled: bool) -> Result<(), Error> {
        // clone: retain the prior index until publication succeeds.
        let mut entries = self.entries.clone();
        let entry = entries.get_mut(id).ok_or(Error::Absent)?;
        if entry.enabled == enabled {
            return Ok(());
        }
        entry.enabled = enabled;
        self.save(entries)
    }

    /// Persist new runtime notices alongside the installed copy's identity.
    ///
    /// # Errors
    /// The installation vanished or its index write failed.
    pub fn record_capability_use(
        &mut self,
        id: &PackageId,
        capabilities: BTreeSet<&'static str>,
    ) -> Result<(), Error> {
        // clone: the existing index remains authoritative until publication.
        let mut entries = self.entries.clone();
        let entry = entries.get_mut(id).ok_or(Error::Absent)?;
        entry.used_unprovided_capabilities.extend(
            capabilities
                .into_iter()
                .filter_map(crate::capabilities::command_id),
        );
        self.save(entries)
    }

    /// Remove a plugin folder and index entry. Leave a durable receipt for
    /// package-owned data until the caller confirms its cleanup.
    ///
    /// # Errors
    /// The id is absent, or a rename or index write failed.
    pub fn remove(&mut self, id: &PackageId) -> Result<(), Error> {
        let entry = self.entries.get(id).ok_or(Error::Absent)?;
        let stage = Scratch::create(&self.data)?;
        sync_directory(&self.data)?;
        let target = self.folder(id);
        let prior = self
            .park_previous(&stage.path, &target, entry)
            .map_err(removal_precommit_error)?;
        let prepared = self.mark_removal(id, &stage.path);
        if let Err(error) = prepared {
            stage.rollback(Some(&prior), &target)?;
            return Err(removal_precommit_error(error));
        }
        // clone: retain the prior index until publication succeeds.
        let mut entries = self.entries.clone();
        entries.remove(id);
        let saved = self.save(entries);
        match saved {
            result @ (Ok(()) | Err(Error::Store(StoreError::DurabilityUncertain { .. }))) => {
                stage.needs_recovery.store(true, Ordering::Relaxed);
                // clone: the store retains the parked tree after the scratch guard drops.
                let parked = stage.path.clone();
                self.removals.insert(id.to_owned(), Some(parked));
                result
            }
            Err(error) => {
                stage.rollback(Some(&prior), &target)?;
                if let Err(cleanup) = remove_recovery_file(&self.data, &self.removal_marker(id)) {
                    tracing::warn!(plugin = %id, %cleanup, "uncommitted plugin removal marker could not be removed");
                }
                Err(error)
            }
        }
    }

    /// Confirm that a removal committed before purging its package-owned data.
    ///
    /// # Errors
    /// The index directory could not be synced.
    pub fn removal_committed(&self, id: &PackageId) -> Result<bool, Error> {
        if !self.removals.contains_key(id) {
            return Ok(false);
        }
        sync_directory(&self.directory)?;
        Ok(true)
    }

    /// Committed removals that still need package-owned data purged.
    pub fn pending_removals(&self) -> impl Iterator<Item = &PackageId> {
        self.removals.keys()
    }

    /// Remove the parked folder after the index has committed.
    ///
    /// # Errors
    /// The folder could not be deleted or its parent synced.
    pub fn remove_parked_folder(&mut self, id: &PackageId) -> Result<(), Error> {
        if let Some(stage) = self.removals.get_mut(id)
            && let Some(path) = stage.as_deref()
        {
            remove_path(path)?;
            sync_directory(&self.data)?;
            *stage = None;
        }
        Ok(())
    }

    /// Retire the receipt after cleanup or when reinstall takes ownership.
    ///
    /// # Errors
    /// Unlink or directory sync failed.
    pub fn finish_removal(&mut self, id: &PackageId) -> Result<(), Error> {
        self.removals.remove(id);
        Ok(remove_recovery_file(&self.data, &self.removal_marker(id))?)
    }

    fn encode_index(entries: &BTreeMap<PackageId, Entry>) -> Result<Vec<u8>, Error> {
        let mut data = json!({
            "schema_version": 1,
            "plugins": entries.values().map(Entry::encode).collect::<Vec<_>>(),
        });
        let mut bytes = serde_json::to_vec_pretty(&data).map_err(|_| Error::Metadata)?;
        bytes.push(b'\n');
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > INDEX_METADATA_BYTES {
            if let Some(rows) = data.get_mut("plugins").and_then(Value::as_array_mut) {
                for row in rows.iter_mut().filter_map(Value::as_object_mut) {
                    row.remove(USED_CAPABILITIES);
                }
            }
            let metadata = serde_json::to_vec_pretty(&data).map_err(|_| Error::Metadata)?;
            // The pretty encoding receives one trailing newline.
            if u64::try_from(metadata.len()).unwrap_or(u64::MAX) >= INDEX_METADATA_BYTES {
                return Err(StoreError::TooLarge.into());
            }
        }
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > INDEX_BYTES {
            return Err(StoreError::TooLarge.into());
        }
        Ok(bytes)
    }

    fn save(&mut self, entries: BTreeMap<PackageId, Entry>) -> Result<(), Error> {
        let bytes = Self::encode_index(&entries)?;
        let result = publish_recovery_copy(&self.data, &self.index, &bytes, INDEX_BYTES);
        if matches!(result, Ok(()) | Err(StoreError::DurabilityUncertain { .. })) {
            self.entries = entries;
        }
        result.map_err(Error::from)
    }
}

fn sync_directory(path: &Path) -> Result<(), StoreError> {
    let file = File::open(path).map_err(|source| StoreError::Io {
        operation: "open plugin directory",
        source,
    })?;
    myxstream_store::sync_recovery_directory(&file)
}

fn removal_precommit_error(error: Error) -> Error {
    if durability_uncertain(&error) {
        Error::Io(io::Error::other(error))
    } else {
        error
    }
}

fn durability_uncertain(error: &Error) -> bool {
    matches!(error, Error::Store(StoreError::DurabilityUncertain { .. }))
}

#[cfg(test)]
mod impl_tests;
