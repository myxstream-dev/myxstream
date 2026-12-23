//! `C/plugins/settings/<stem>.json`: a package's
//! global settings, a JSON object of at most 16 KiB and depth 32.
//!
//! **Naming.** Product paths always address a package's own file by
//! its typed `PackageId` ([`SettingsStore::for_package`]), which is always
//! hashed to the stem; the digest form is only for a user-named item
//! ([`SettingsStore::for_user_item`]). **Every load** checks the stored
//! `package_uuid` with `PluginSettingsItem::verify_stored`, so a package can never load another's settings.
//!
//! A failed load blocks writes and reports the failure; persisted settings
//! are never silently destroyed.

use std::collections::BTreeSet;

use myxstream_core::roots::Roots;
use myxstream_core::roots::inventory::Store;
use myxstream_core::values::PackageId;
use myxstream_ipc::codec::{Value, to_vec};
use myxstream_ipc::types::JsonObject;
use myxstream_store::FailureReason;
use myxstream_store::atomic::{AtomicConfig, Commit, Loaded, PersistAfterLoad};
use myxstream_store::locks::{LockName, LockSet, PluginSettingsItem};
use myxstream_store::roots::trusted_base;
use myxstream_store::tree::list_directory;

use super::doc::{self, Fields, Members};
use super::{PluginStoreError, require_lock};

/// One settings object's compact byte bound.
pub const MAX_SETTINGS_BYTES: usize = 16 * 1024;

/// A validated settings object.
pub type Settings = JsonObject<MAX_SETTINGS_BYTES>;

/// Admits one stored settings value through the single measuring point,
/// `JsonObject`.
fn admit(value: &Value) -> Result<Settings, FailureReason> {
    if !matches!(value, Value::Object(_)) {
        return Err(FailureReason::Bounds);
    }
    let encoded = to_vec(value).map_err(|_| FailureReason::Bounds)?;
    let text = std::str::from_utf8(&encoded).map_err(|_| FailureReason::Bounds)?;
    Settings::parse(text).map_err(|_| FailureReason::Bounds)
}

fn settings_value(settings: &Settings) -> Result<Value, FailureReason> {
    myxstream_ipc::codec::parse(settings.to_json().as_bytes()).map_err(|_| FailureReason::Bounds)
}

/// A package's settings document.
#[derive(Clone, Debug)]
pub struct SettingsDocument {
    members: Members,
    package: PackageId,
    global: Settings,
}

impl SettingsDocument {
    /// The first-run document of `package`: empty global settings.
    #[must_use]
    pub fn first_run(package: &PackageId) -> Self {
        Self {
            members: vec![
                ("schema_version".to_owned(), doc::integer(2)),
                ("package_uuid".to_owned(), doc::string(package.as_str())),
                ("global".to_owned(), Value::Object(Vec::new())),
            ],
            // clone: the document owns its package id.
            package: package.clone(),
            global: Settings::empty(),
        }
    }

    /// Decodes a settings file and checks its identity against `item`.
    ///
    /// # Errors
    ///
    /// `identity` when the stored `package_uuid` is not `item`'s;
    /// `bounds` for a settings object outside `JsonObject`; `version` for a schema other than 2.
    pub fn decode(bytes: &[u8], item: &PluginSettingsItem) -> Result<Self, FailureReason> {
        let members = doc::parse_version(bytes, 2)?;
        let fields = Fields::new(&members);
        let package = fields.package_id("package_uuid")?;
        item.verify_stored(&package)?;
        let global = match doc::get(&members, "global") {
            None | Some(Value::Null) => Settings::empty(),
            Some(value) => admit(value)?,
        };
        Ok(Self {
            members,
            package,
            global,
        })
    }

    /// The document's bytes; unknown host-envelope members are kept.
    ///
    /// # Errors
    ///
    /// `bounds` if a value cannot be encoded.
    pub fn encode(&self) -> Result<Vec<u8>, FailureReason> {
        // clone: encoding assembles a document from the retained members.
        let mut members = self.members.clone();
        doc::set(&mut members, "global", settings_value(&self.global)?);
        doc::encode(&members)
    }

    /// The package these settings belong to.
    #[must_use]
    pub fn package(&self) -> &PackageId {
        &self.package
    }

    /// The global settings.
    #[must_use]
    pub fn global(&self) -> &Settings {
        &self.global
    }

    /// Replaces the global settings.
    pub fn set_global(&mut self, settings: Settings) {
        self.global = settings;
    }
}

/// One package's settings file.
#[derive(Debug)]
pub struct SettingsStore {
    config: AtomicConfig,
    item: PluginSettingsItem,
}

/// A loaded, armed settings document.
#[derive(Debug)]
pub struct LoadedSettings {
    /// The document.
    pub document: SettingsDocument,
    gate: PersistAfterLoad,
}

impl SettingsStore {
    /// A package's own settings: the product path, always hashed.
    ///
    /// # Errors
    ///
    /// [`PluginStoreError::Store`] when the config root has no trusted base.
    pub fn for_package(roots: &Roots, package: &PackageId) -> Result<Self, PluginStoreError> {
        // clone: the item owns the package id.
        let item = PluginSettingsItem::Package(package.clone());
        Ok(Self {
            config: AtomicConfig::plugin_settings(roots, &item)?,
            item,
        })
    }

    /// A user-named item (a package id or the 64-hex digest form): only for
    /// `config check`, `restore-backup` and `store.restoreBackup`.
    ///
    /// # Errors
    ///
    /// [`PluginStoreError::Store`] for an item that is neither form.
    pub fn for_user_item(roots: &Roots, item: &str) -> Result<Self, PluginStoreError> {
        let item = PluginSettingsItem::from_user(item)?;
        Ok(Self {
            config: AtomicConfig::plugin_settings(roots, &item)?,
            item,
        })
    }

    /// This file's lock.
    #[must_use]
    pub fn lock(&self) -> LockName {
        LockName::plugin_settings(&self.item)
    }

    /// Deletes a known package's settings under the store's exclusive lock.
    ///
    /// # Errors
    ///
    /// The root, lock or any removal failed.
    pub fn remove_package(roots: &Roots, package: &PackageId) -> Result<(), PluginStoreError> {
        let store = Self::for_package(roots, package)?;
        let locks = LockSet::exclusive(roots, [store.lock()])?;
        Ok(store.config.remove_with_backup(&locks)?)
    }

    /// Retire settings whose verified package identity the caller has no
    /// reason to retain. Leave unreadable or corrupt items in place.
    ///
    /// # Errors
    ///
    /// The settings root could not be enumerated safely. Failures for a
    /// single settings item are logged and the sweep continues.
    pub fn sweep_unreferenced(
        roots: &Roots,
        retain: impl Fn(&PackageId) -> bool,
    ) -> Result<(), PluginStoreError> {
        let directory = roots.store_path(Store::PluginSettings, None);
        let base = trusted_base(roots, &directory)?;
        let names = list_directory(&base, &directory)?.unwrap_or_default();
        let stems: BTreeSet<_> = names
            .iter()
            .filter_map(|(name, _)| {
                let text = name.to_str()?;
                let stem = text
                    .strip_suffix(".json")
                    .or_else(|| text.strip_suffix(".json.bak"))?;
                match PluginSettingsItem::from_user(stem).ok()? {
                    PluginSettingsItem::Stem(_) => Some(stem),
                    PluginSettingsItem::Package(_) => None,
                }
            })
            .collect();
        for stem in stems {
            if let Err(error) = Self::sweep_item(roots, stem, &retain) {
                tracing::warn!(stem, %error, "plugin settings sweep left the item in place");
            }
        }
        Ok(())
    }

    fn sweep_item(
        roots: &Roots,
        stem: &str,
        retain: &impl Fn(&PackageId) -> bool,
    ) -> Result<(), PluginStoreError> {
        let store = Self::for_user_item(roots, stem)?;
        let locks = LockSet::exclusive(roots, [store.lock()])?;
        let bytes = match store.config.read_primary_for_recovery(&locks)? {
            Some(bytes) => bytes,
            None => match store.config.read_backup(&locks)? {
                Some(bytes) => bytes,
                None => return Ok(()),
            },
        };
        let document = SettingsDocument::decode(&bytes, &store.item)?;
        if !retain(document.package()) {
            store.config.remove_with_backup(&locks)?;
        }
        Ok(())
    }

    /// Loads the file; a missing file is the empty first-run document (only
    /// for a package's own item, whose id is known).
    ///
    /// # Errors
    ///
    /// The load failure; every load runs `verify_stored` (`identity`).
    pub fn load(&self, locks: &LockSet) -> Result<LoadedSettings, PluginStoreError> {
        require_lock(locks, &self.lock(), false)?;
        let mut gate = PersistAfterLoad::default();
        let document = match self.config.load(locks)? {
            Loaded::Primary { bytes, snapshot } => {
                let document = SettingsDocument::decode(&bytes, &self.item)?;
                gate.arm(snapshot);
                document
            }
            Loaded::FirstRun { snapshot } => match &self.item {
                PluginSettingsItem::Package(package) => {
                    gate.arm(snapshot);
                    SettingsDocument::first_run(package)
                }
                PluginSettingsItem::Stem(_) => return Err(PluginStoreError::NotFound),
            },
            Loaded::RecoveryNeeded => {
                return Err(PluginStoreError::Invalid(FailureReason::RecoveryNeeded));
            }
        };
        Ok(LoadedSettings { document, gate })
    }

    /// Commits `loaded` (no-op updates write nothing).
    ///
    /// # Errors
    ///
    /// [`PluginStoreError::Store`]: unarmed, a conflict, or uncertain
    /// durability.
    pub fn commit(
        &self,
        locks: &LockSet,
        loaded: &mut LoadedSettings,
    ) -> Result<Commit, PluginStoreError> {
        let bytes = loaded.document.encode()?;
        Ok(self.config.commit(locks, &mut loaded.gate, &bytes)?)
    }

    /// Commits an explicit SDK clear without retaining the previous data.
    pub(crate) fn commit_clearing(
        &self,
        locks: &LockSet,
        loaded: &mut LoadedSettings,
    ) -> Result<Commit, PluginStoreError> {
        let bytes = loaded.document.encode()?;
        Ok(self
            .config
            .commit_without_backup(locks, &mut loaded.gate, &bytes)?)
    }
}
