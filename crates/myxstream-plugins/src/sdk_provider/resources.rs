//! Content-addressed resources installed with bundled profiles.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use myxstream_core::nfc::is_nfc;
use myxstream_core::roots::Roots;
use myxstream_core::values::{Id, PackageId};
use myxstream_ipc::types::contains_general_category_other;
use myxstream_store::blobs::{Blob, BlobKind, BlobOutcome};
use myxstream_store::locks::{LockName, LockSet};
use myxstream_store::roots::trusted_base;
use myxstream_store::tree::{EntryKind, list_directory, remove_regular_entries, remove_tree};
use serde_json::{Map, json};
use sha2::{Digest as _, Sha256};

const MAX_FILE_BYTES: u64 = 8 * 1_024 * 1_024;
const MAX_INSTANCE_BYTES: u64 = 32 * 1_024 * 1_024;
const MAX_TOTAL_BYTES: u64 = 256 * 1_024 * 1_024;
const MAX_FILES: usize = 64;
const MAX_INSTANCES: usize = 512;

/// An action-resource store failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("the action-resource store refused the operation")]
pub struct ResourceError;

/// Persistent, content-addressed resources for bundled profiles.
#[derive(Clone, Debug)]
pub struct ActionResourceStore {
    roots: Roots,
    base: PathBuf,
    io: Arc<Mutex<()>>,
}

/// Objects removed by the startup crash-leftover sweep.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ResourceSweep {
    /// Indexed control instances no longer referenced by the catalog.
    pub instances: usize,
    /// Content-addressed blobs no remaining instance references.
    pub blobs: usize,
}

/// Undo token for a bundled-profile resource publication. The caller keeps
/// it until the catalogue commit is known durable.
#[derive(Debug)]
pub struct ResourceRollback {
    store: ActionResourceStore,
    before_index: Option<Vec<u8>>,
    after_index: Vec<u8>,
    created_blobs: Vec<PathBuf>,
    created_instances: Vec<PathBuf>,
}

impl ResourceRollback {
    /// Restore the exact prior index and remove only objects created by this
    /// transaction.
    ///
    /// # Errors
    ///
    /// Returns [`ResourceError`] if concurrent publication changed the index
    /// or an undo filesystem operation fails.
    pub fn rollback(self) -> Result<(), ResourceError> {
        let _writer = self.store.writer()?;
        self.store.rollback_many_bytes(
            self.before_index.as_deref(),
            &self.after_index,
            &self.created_blobs,
            &self.created_instances,
        )
    }
}

impl ActionResourceStore {
    /// The action-resource root under the explicit XDG roots.
    #[must_use]
    pub fn new(roots: &Roots) -> Self {
        Self {
            roots: roots.clone(), // clone: the auxiliary store lock resolves through the same admitted roots.
            base: roots.deck_plugin_action_resources_dir(),
            io: Arc::new(Mutex::new(())),
        }
    }

    /// Removes resource instances absent from the admitted catalogue and then
    /// removes blobs absent from the resulting index, holding the store lock
    /// throughout. Startup calls this after the catalogue is admitted.
    ///
    /// # Errors
    ///
    /// Returns [`ResourceError`] for an invalid index or any failed durable
    /// index publication/removal.
    pub fn sweep_orphans(
        &self,
        referenced: &BTreeMap<PackageId, BTreeSet<Id>>,
    ) -> Result<ResourceSweep, ResourceError> {
        let _writer = self.writer()?;
        let mut index = self.load_index()?;
        let before = instance_count(&index)?;
        let packages = object_member_mut(&mut index, "packages")?;
        packages.retain(|package, instances| {
            let Ok(package_id) = PackageId::new(package) else {
                return false;
            };
            let Some(wanted) = referenced.get(&package_id) else {
                return false;
            };
            let Some(instances) = instances.as_object_mut() else {
                return false;
            };
            instances.retain(|instance, _| {
                Id::new(instance).is_ok_and(|instance| wanted.contains(&instance))
            });
            !instances.is_empty()
        });
        validate_index(&index)?;
        let after = instance_count(&index)?;
        if before != after {
            self.write_index(&index)?;
        }

        // Materialisations are derived cache beneath the same private root;
        // removing all of them avoids retaining a crash-created directory.
        // Bundled-profile installation materialises its own new instances.
        let base = trusted_base(&self.roots, &self.base).map_err(|_| ResourceError)?;
        let _removed = remove_tree(&base, &self.exposed()).map_err(|_| ResourceError)?;

        let mut referenced_blobs = BTreeSet::new();
        for instances in object_member(&index, "packages")?.values() {
            for resources in instances.as_object().ok_or(ResourceError)?.values() {
                for row in resources.as_object().ok_or(ResourceError)?.values() {
                    referenced_blobs.insert(
                        row.get("sha256")
                            .and_then(serde_json::Value::as_str)
                            .ok_or(ResourceError)?
                            .to_owned(),
                    );
                }
            }
        }
        let blobs = self.blobs();
        let remove = list_directory(&base, &blobs)
            .map_err(|_| ResourceError)?
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(name, kind)| {
                let retained = name
                    .to_str()
                    .and_then(|name| name.strip_suffix(".blob"))
                    .is_some_and(|digest| referenced_blobs.contains(digest));
                (!retained && kind == EntryKind::File).then_some(name)
            })
            .collect::<Vec<_>>();
        let removed_blobs =
            remove_regular_entries(&base, &blobs, &remove).map_err(|_| ResourceError)?;
        Ok(ResourceSweep {
            instances: before.saturating_sub(after),
            blobs: removed_blobs,
        })
    }

    /// Atomically add the raw resources embedded in an admitted bundled
    /// profile. The caller supplies final control instance ids after the
    /// deck engine's id remap; no archive path is retained.
    ///
    /// # Errors
    ///
    /// Returns [`ResourceError`] before the index commit when any key,
    /// basename, instance or aggregate bound is invalid.
    pub fn validate_many_bytes(
        &self,
        package: &PackageId,
        resources: &BTreeMap<Id, BTreeMap<String, (String, Vec<u8>)>>,
    ) -> Result<(), ResourceError> {
        let _io = self.io.lock().unwrap_or_else(PoisonError::into_inner);
        let mut index = self.load_index()?;
        let _ = prepare_many_bytes(&mut index, package, resources)?;
        Ok(())
    }

    /// Publish a bundled-profile resource batch and return an exact undo
    /// token which remains valid until another resource transaction runs.
    ///
    /// # Errors
    ///
    /// Returns [`ResourceError`] after restoring any partial publication.
    pub fn put_many_bytes_transactional(
        &self,
        package: &PackageId,
        resources: &BTreeMap<Id, BTreeMap<String, (String, Vec<u8>)>>,
    ) -> Result<ResourceRollback, ResourceError> {
        let _writer = self.writer()?;
        let before_index = self.read_index_bytes()?;
        let mut index = self.load_index()?;
        let blobs = prepare_many_bytes(&mut index, package, resources)?;
        let after_index = serde_json::to_vec(&index).map_err(|_| ResourceError)?;
        let created_instances = resources
            .keys()
            .map(|instance| self.package_root(package).join(instance.as_str()))
            .collect::<Vec<_>>();
        if created_instances.iter().any(|path| path.exists()) {
            return Err(ResourceError);
        }
        self.ensure()?;
        let mut created_blobs = Vec::new();
        let published: Result<(), ResourceError> = (|| {
            for (digest, bytes) in blobs {
                if self.store_blob(&digest, &bytes)? {
                    created_blobs.push(self.blobs().join(format!("{digest}.blob")));
                }
            }
            self.write_index_bytes(&after_index)?;
            for instance in resources.keys() {
                let resources = instance_resources(&index, package, instance)?;
                self.materialize(package, instance, resources)?;
            }
            Ok(())
        })();
        if published.is_err() {
            let _ = self.rollback_many_bytes(
                before_index.as_deref(),
                &after_index,
                &created_blobs,
                &created_instances,
            );
            return Err(ResourceError);
        }
        Ok(ResourceRollback {
            store: self.clone(), // clone: the undo token owns the same serialized store seam.
            before_index,
            after_index,
            created_blobs,
            created_instances,
        })
    }

    /// Serialises one index mutation: the in-process mutex orders this
    /// daemon's writers, and the store lock (`D/locks/action-resources.lock`)
    /// makes the same transition exclusive against any other process.
    fn writer(&self) -> Result<(MutexGuard<'_, ()>, LockSet), ResourceError> {
        let io = self.io.lock().unwrap_or_else(PoisonError::into_inner);
        let locks = LockSet::exclusive(&self.roots, [LockName::ActionResources])
            .map_err(|_| ResourceError)?;
        Ok((io, locks))
    }

    fn blobs(&self) -> PathBuf {
        self.base.join("blobs")
    }

    fn exposed(&self) -> PathBuf {
        self.base.join("exposed")
    }

    fn index(&self) -> PathBuf {
        self.base.join("index.json")
    }

    fn ensure(&self) -> Result<(), ResourceError> {
        for path in [&self.base, &self.blobs(), &self.exposed()] {
            fs::create_dir_all(path).map_err(|_| ResourceError)?;
            let metadata = fs::symlink_metadata(path).map_err(|_| ResourceError)?;
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                return Err(ResourceError);
            }
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))
                .map_err(|_| ResourceError)?;
        }
        Ok(())
    }

    fn load_index(&self) -> Result<serde_json::Value, ResourceError> {
        let Some(bytes) = self.read_index_bytes()? else {
            return Ok(json!({"schemaVersion": 1, "packages": {}}));
        };
        let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| ResourceError)?;
        validate_index(&value)?;
        Ok(value)
    }

    fn read_index_bytes(&self) -> Result<Option<Vec<u8>>, ResourceError> {
        let mut file = match OpenOptions::new()
            .read(true)
            .custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK)
                    .bits()
                    .cast_signed(),
            )
            .open(self.index())
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(ResourceError),
        };
        let before = file.metadata().map_err(|_| ResourceError)?;
        if !before.is_file() {
            return Err(ResourceError);
        }
        let capacity = usize::try_from(before.len()).map_err(|_| ResourceError)?;
        let mut bytes = Vec::with_capacity(capacity);
        file.read_to_end(&mut bytes).map_err(|_| ResourceError)?;
        let after = file.metadata().map_err(|_| ResourceError)?;
        if before.len() != after.len() || before.modified().ok() != after.modified().ok() {
            return Err(ResourceError);
        }
        Ok(Some(bytes))
    }

    fn write_index(&self, value: &serde_json::Value) -> Result<(), ResourceError> {
        let bytes = serde_json::to_vec(value).map_err(|_| ResourceError)?;
        self.write_index_bytes(&bytes)
    }

    fn write_index_bytes(&self, bytes: &[u8]) -> Result<(), ResourceError> {
        self.ensure()?;
        let temporary = self
            .base
            .join(format!(".action-resources-{}.tmp", fresh_suffix()?));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
            .map_err(|_| ResourceError)?;
        let outcome = (|| {
            file.write_all(bytes)?;
            file.sync_all()?;
            fs::rename(&temporary, self.index())?;
            File::open(&self.base)?.sync_all()
        })();
        if outcome.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        outcome.map_err(|_| ResourceError)
    }

    fn rollback_many_bytes(
        &self,
        before_index: Option<&[u8]>,
        after_index: &[u8],
        created_blobs: &[PathBuf],
        created_instances: &[PathBuf],
    ) -> Result<(), ResourceError> {
        let current = self.read_index_bytes()?;
        if current.as_deref() != Some(after_index) && current.as_deref() != before_index {
            return Err(ResourceError);
        }
        if current.as_deref() == Some(after_index) {
            if let Some(before) = before_index {
                self.write_index_bytes(before)?;
            } else {
                fs::remove_file(self.index()).map_err(|_| ResourceError)?;
            }
        }
        for path in created_instances.iter().rev() {
            match fs::remove_dir_all(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(ResourceError),
            }
            if let Some(parent) = path.parent() {
                let _ = fs::remove_dir(parent);
            }
        }
        for path in created_blobs.iter().rev() {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(ResourceError),
            }
        }
        let _ = fs::remove_dir(self.blobs());
        let _ = fs::remove_dir(self.exposed());
        let _ = fs::remove_dir(&self.base);
        Ok(())
    }

    fn package_root(&self, package: &PackageId) -> PathBuf {
        self.exposed()
            .join(hex::encode(Sha256::digest(package.as_str())))
    }

    fn store_blob(&self, digest: &str, raw: &[u8]) -> Result<bool, ResourceError> {
        let blob = Blob::new(
            self.roots.data_dir(),
            self.blobs(),
            BlobKind::ActionResource,
        );
        blob.put(digest, raw)
            .map(|outcome| matches!(outcome, BlobOutcome::Created))
            .map_err(|_| ResourceError)
    }

    fn materialize(
        &self,
        package: &PackageId,
        instance: &Id,
        resources: &Map<String, serde_json::Value>,
    ) -> Result<(), ResourceError> {
        let package_root = self.package_root(package);
        fs::create_dir_all(&package_root).map_err(|_| ResourceError)?;
        fs::set_permissions(&package_root, fs::Permissions::from_mode(0o700))
            .map_err(|_| ResourceError)?;
        let staging = package_root.join(format!(".{}-{}", instance.as_str(), fresh_suffix()?));
        fs::create_dir(&staging).map_err(|_| ResourceError)?;
        let outcome = (|| {
            let index = self.load_index()?;
            let rows = instance_resources(&index, package, instance)?;
            for (key, proposed) in resources {
                let digest = rows
                    .get(key)
                    .and_then(|row| row.get("sha256"))
                    .and_then(serde_json::Value::as_str)
                    .ok_or(ResourceError)?;
                let basename = proposed
                    .get("basename")
                    .and_then(serde_json::Value::as_str)
                    .filter(|name| valid_stored_basename(name))
                    .ok_or(ResourceError)?;
                let directory = staging.join(key_token(key));
                fs::create_dir(&directory).map_err(|_| ResourceError)?;
                fs::hard_link(
                    self.blobs().join(format!("{digest}.blob")),
                    directory.join(basename),
                )
                .map_err(|_| ResourceError)?;
            }
            let target = package_root.join(instance.as_str());
            let backup = package_root.join(format!(".{}.old", instance.as_str()));
            if backup.exists() {
                fs::remove_dir_all(&backup).map_err(|_| ResourceError)?;
            }
            if target.exists() {
                fs::rename(&target, &backup).map_err(|_| ResourceError)?;
            }
            fs::rename(&staging, &target).map_err(|_| ResourceError)?;
            if backup.exists() {
                fs::remove_dir_all(backup).map_err(|_| ResourceError)?;
            }
            Ok(())
        })();
        if outcome.is_err() {
            let _ = fs::remove_dir_all(&staging);
        }
        outcome
    }
}

fn prepare_many_bytes(
    index: &mut serde_json::Value,
    package: &PackageId,
    resources: &BTreeMap<Id, BTreeMap<String, (String, Vec<u8>)>>,
) -> Result<BTreeMap<String, Vec<u8>>, ResourceError> {
    let existing_count = instance_count(index)?;
    let packages = object_member_mut(index, "packages")?;
    let instances = packages
        .entry(package.as_str().to_owned())
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or(ResourceError)?;
    let added = resources
        .keys()
        .filter(|instance| !instances.contains_key(instance.as_str()))
        .count();
    if existing_count.checked_add(added).ok_or(ResourceError)? > MAX_INSTANCES {
        return Err(ResourceError);
    }
    let mut blobs = BTreeMap::<String, Vec<u8>>::new();
    for (instance, rows) in resources {
        if rows.len() > MAX_FILES {
            return Err(ResourceError);
        }
        let mut prepared = Map::new();
        let mut instance_bytes = 0_u64;
        for (key, (basename, bytes)) in rows {
            valid_key(key)?;
            if !valid_basename(basename) {
                return Err(ResourceError);
            }
            let size = u64::try_from(bytes.len()).map_err(|_| ResourceError)?;
            if size > MAX_FILE_BYTES {
                return Err(ResourceError);
            }
            instance_bytes = instance_bytes.checked_add(size).ok_or(ResourceError)?;
            if instance_bytes > MAX_INSTANCE_BYTES {
                return Err(ResourceError);
            }
            let digest = hex::encode(Sha256::digest(bytes));
            prepared.insert(
                // clone: the prepared index owns its key while the input stays borrowed.
                key.clone(),
                json!({"basename":basename,"bytes":size,"sha256":digest}),
            );
            // clone: the in-memory blob transaction owns admitted resource bytes.
            blobs.insert(digest, bytes.clone());
        }
        instances.insert(
            instance.as_str().to_owned(),
            serde_json::Value::Object(prepared),
        );
    }
    validate_index(index)?;
    if referenced_bytes(index)? > MAX_TOTAL_BYTES {
        return Err(ResourceError);
    }
    Ok(blobs)
}

fn fresh_suffix() -> Result<String, ResourceError> {
    let mut bytes = [0_u8; 16];
    rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty())
        .map_err(|_| ResourceError)?;
    Ok(hex::encode(bytes))
}

fn object_member<'a>(
    value: &'a serde_json::Value,
    name: &str,
) -> Result<&'a Map<String, serde_json::Value>, ResourceError> {
    value
        .get(name)
        .and_then(serde_json::Value::as_object)
        .ok_or(ResourceError)
}

fn object_member_mut<'a>(
    value: &'a mut serde_json::Value,
    name: &str,
) -> Result<&'a mut Map<String, serde_json::Value>, ResourceError> {
    value
        .get_mut(name)
        .and_then(serde_json::Value::as_object_mut)
        .ok_or(ResourceError)
}

fn validate_index(value: &serde_json::Value) -> Result<(), ResourceError> {
    let root = value.as_object().ok_or(ResourceError)?;
    if root.len() != 2 || root.get("schemaVersion") != Some(&json!(1)) {
        return Err(ResourceError);
    }
    let packages = object_member(value, "packages")?;
    if instance_count(value)? > MAX_INSTANCES || referenced_bytes(value)? > MAX_TOTAL_BYTES {
        return Err(ResourceError);
    }
    for (package, instances) in packages {
        PackageId::new(package).map_err(|_| ResourceError)?;
        for (instance, resources) in instances.as_object().ok_or(ResourceError)? {
            Id::new(instance).map_err(|_| ResourceError)?;
            let resources = resources.as_object().ok_or(ResourceError)?;
            if resources.len() > MAX_FILES {
                return Err(ResourceError);
            }
            let mut bytes = 0_u64;
            for (key, row) in resources {
                valid_stored_key(key)?;
                let row = row.as_object().ok_or(ResourceError)?;
                if row.len() != 3 {
                    return Err(ResourceError);
                }
                let basename = row
                    .get("basename")
                    .and_then(serde_json::Value::as_str)
                    .ok_or(ResourceError)?;
                let digest = row
                    .get("sha256")
                    .and_then(serde_json::Value::as_str)
                    .ok_or(ResourceError)?;
                let size = row
                    .get("bytes")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or(ResourceError)?;
                if !valid_stored_basename(basename)
                    || digest.len() != 64
                    || !digest
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                    || size > MAX_FILE_BYTES
                {
                    return Err(ResourceError);
                }
                bytes = bytes.checked_add(size).ok_or(ResourceError)?;
            }
            if bytes > MAX_INSTANCE_BYTES {
                return Err(ResourceError);
            }
        }
    }
    Ok(())
}

fn instance_count(value: &serde_json::Value) -> Result<usize, ResourceError> {
    object_member(value, "packages")?
        .values()
        .try_fold(0_usize, |total, value| {
            total
                .checked_add(value.as_object().ok_or(ResourceError)?.len())
                .ok_or(ResourceError)
        })
}

fn referenced_bytes(value: &serde_json::Value) -> Result<u64, ResourceError> {
    let mut unique = BTreeMap::<&str, u64>::new();
    for instances in object_member(value, "packages")?.values() {
        for resources in instances.as_object().ok_or(ResourceError)?.values() {
            for row in resources.as_object().ok_or(ResourceError)?.values() {
                let row = row.as_object().ok_or(ResourceError)?;
                unique.insert(
                    row.get("sha256")
                        .and_then(serde_json::Value::as_str)
                        .ok_or(ResourceError)?,
                    row.get("bytes")
                        .and_then(serde_json::Value::as_u64)
                        .ok_or(ResourceError)?,
                );
            }
        }
    }
    unique.values().try_fold(0_u64, |total, value| {
        total.checked_add(*value).ok_or(ResourceError)
    })
}

fn instance_resources<'a>(
    index: &'a serde_json::Value,
    package: &PackageId,
    instance: &Id,
) -> Result<&'a Map<String, serde_json::Value>, ResourceError> {
    object_member(index, "packages")?
        .get(package.as_str())
        .and_then(|instances| instances.get(instance.as_str()))
        .and_then(serde_json::Value::as_object)
        .ok_or(ResourceError)
}

fn key_token(key: &str) -> String {
    hex::encode(Sha256::digest(key)).chars().take(24).collect()
}

fn valid_key(key: &str) -> Result<(), ResourceError> {
    (is_nfc(key) && !contains_general_category_other(key))
        .then_some(())
        .ok_or(ResourceError)?;
    valid_stored_key(key)
}

fn valid_stored_key(key: &str) -> Result<(), ResourceError> {
    (!key.is_empty() && key.chars().nth(128).is_none() && !key.chars().any(char::is_control))
        .then_some(())
        .ok_or(ResourceError)
}

fn valid_basename(name: &str) -> bool {
    is_nfc(name) && valid_stored_basename(name)
}

fn valid_stored_basename(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= 255
        && !name.contains(['/', '\\', '\0'])
        && !name.chars().any(char::is_control)
}

#[cfg(test)]
mod store_tests;
