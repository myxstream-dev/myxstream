//! Namespace `store` on deckd: `store.restoreBackup` for
//! deckd's stores that keep a `.bak`.

use serde::{Deserialize, Serialize};

use super::common::DeviceId;
use super::status::DeckStoreStatus;
use super::tagged::{self, Tagged};
use super::values::DeckStore;
use crate::dto::audio::method;
use crate::types::{PackageId, Revision, StoreName};

/// deckd's stores eligible for backup restore.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupStore {
    /// `deckd_presentation`.
    DeckdPresentation,
    /// `deckd_settings`.
    DeckdSettings,
    /// `deck_state`.
    DeckState,
    /// `device_settings` (an `itemId` is required).
    DeviceSettings,
    /// `asset_index`.
    AssetIndex,
    /// `cache_index`.
    CacheIndex,
    /// `plugin_settings` (an `itemId` is required).
    PluginSettings,
}

impl BackupStore {
    /// Every store with a backup.
    pub const ALL: [Self; 7] = [
        Self::DeckdPresentation,
        Self::DeckdSettings,
        Self::DeckState,
        Self::DeviceSettings,
        Self::AssetIndex,
        Self::CacheIndex,
        Self::PluginSettings,
    ];

    /// The deckd store.
    #[must_use]
    pub const fn store(self) -> DeckStore {
        match self {
            Self::DeckdPresentation => DeckStore::DeckdPresentation,
            Self::DeckdSettings => DeckStore::DeckdSettings,
            Self::DeckState => DeckStore::DeckState,
            Self::DeviceSettings => DeckStore::DeviceSettings,
            Self::AssetIndex => DeckStore::AssetIndex,
            Self::CacheIndex => DeckStore::CacheIndex,
            Self::PluginSettings => DeckStore::PluginSettings,
        }
    }

    /// The core store name.
    #[must_use]
    pub const fn name(self) -> StoreName {
        self.store().name()
    }
}

/// A single-file store: no other member.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SingleFile {}

/// `device_settings`: the device whose file is restored.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceItem {
    /// The device id, as `StoreStatus.itemId` names it.
    pub item_id: DeviceId,
}

/// `plugin_settings`: the package whose file is restored.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackageItem {
    /// The package id, as `StoreStatus.itemId` names it.
    pub item_id: PackageId,
}

/// `store.restoreBackup` params: `store`, and `itemId` exactly for the
/// multi-file stores (a missing one is `missing`, an extra one
/// `unknown_member`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "store", rename_all = "snake_case")]
pub enum RestoreParams {
    /// `deckd_presentation`.
    DeckdPresentation(SingleFile),
    /// `deckd_settings`.
    DeckdSettings(SingleFile),
    /// `deck_state`.
    DeckState(SingleFile),
    /// `device_settings` with the device's id.
    DeviceSettings(DeviceItem),
    /// `asset_index`.
    AssetIndex(SingleFile),
    /// `cache_index`.
    CacheIndex(SingleFile),
    /// `plugin_settings` with the package's id.
    PluginSettings(PackageItem),
}

impl RestoreParams {
    /// The store restored.
    #[must_use]
    pub const fn store(&self) -> BackupStore {
        match self {
            Self::DeckdPresentation(_) => BackupStore::DeckdPresentation,
            Self::DeckdSettings(_) => BackupStore::DeckdSettings,
            Self::DeckState(_) => BackupStore::DeckState,
            Self::DeviceSettings(_) => BackupStore::DeviceSettings,
            Self::AssetIndex(_) => BackupStore::AssetIndex,
            Self::CacheIndex(_) => BackupStore::CacheIndex,
            Self::PluginSettings(_) => BackupStore::PluginSettings,
        }
    }
}

impl Tagged for RestoreParams {
    const TAG: &'static str = "store";
    const MEMBERS: &'static [&'static str] = &["itemId"];
    const STRICT: bool = true;
    type Tag = BackupStore;

    fn decode<'de, A: serde::de::MapAccess<'de>>(
        tag: BackupStore,
        rest: A,
    ) -> Result<Self, A::Error> {
        Ok(match tag {
            BackupStore::DeckdPresentation => Self::DeckdPresentation(tagged::variant(rest)?),
            BackupStore::DeckdSettings => Self::DeckdSettings(tagged::variant(rest)?),
            BackupStore::DeckState => Self::DeckState(tagged::variant(rest)?),
            BackupStore::DeviceSettings => Self::DeviceSettings(tagged::variant(rest)?),
            BackupStore::AssetIndex => Self::AssetIndex(tagged::variant(rest)?),
            BackupStore::CacheIndex => Self::CacheIndex(tagged::variant(rest)?),
            BackupStore::PluginSettings => Self::PluginSettings(tagged::variant(rest)?),
        })
    }
}

impl<'de> Deserialize<'de> for RestoreParams {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        tagged::deserialize(deserializer)
    }
}

/// `store.restoreBackup` result: the store's status after the reload.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StatusResult {
    /// The stream revision.
    pub revision: Revision,
    /// The restored store's status.
    pub status: DeckStoreStatus,
}

method!(
    /// `store.restoreBackup` on deckd.
    RestoreBackup,
    "store.restoreBackup",
    RestoreParams,
    StatusResult
);
