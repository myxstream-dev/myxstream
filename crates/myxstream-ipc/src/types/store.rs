//! `StoreStatus` and `StoreName`.

use myxstream_core::roots::inventory::Store;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::fields::nullable;
use super::number::Count;
use super::{ValueError, string_wire_type};
use crate::codec::reject;
use crate::error::Reason;
use crate::limits::MAX_PATH_BYTES;

/// Every persisted store of both daemons.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreName {
    /// `C/mixer.toml` (audiod).
    Mixer,
    /// `C/mixer-profiles.toml` (audiod).
    MixerProfiles,
    /// `C/app.toml`, audiod's keys (audiod).
    AppSettings,
    /// `S/deckd-presentation.json` (deckd).
    DeckdPresentation,
    /// `S/deckd-settings.json` (deckd).
    DeckdSettings,
    /// `C/deck-state.json` (deckd).
    DeckState,
    /// `C/devices/<Id>.toml` (deckd; multi-file).
    DeviceSettings,
    /// `C/plugins/settings/<stem>.json`, the stem being the SHA-256 of the
    /// package id (deckd; multi-file).
    PluginSettings,
    /// `D/assets/index.json` and its blobs (deckd).
    AssetIndex,
    /// `K/index.json` (deckd).
    CacheIndex,
}

impl StoreName {
    /// Whether the store is made of many files and names its first failed
    /// item in `itemId`.
    #[must_use]
    pub const fn is_multi_file(self) -> bool {
        matches!(self, Self::DeviceSettings | Self::PluginSettings)
    }
}

/// The store inventory in `myxstream-core` is the one source of the store
/// list: the wire enum converts both ways.
impl From<Store> for StoreName {
    fn from(store: Store) -> Self {
        match store {
            Store::Mixer => Self::Mixer,
            Store::MixerProfiles => Self::MixerProfiles,
            Store::AppSettings => Self::AppSettings,
            Store::DeckdPresentation => Self::DeckdPresentation,
            Store::DeckdSettings => Self::DeckdSettings,
            Store::DeckState => Self::DeckState,
            Store::DeviceSettings => Self::DeviceSettings,
            Store::PluginSettings => Self::PluginSettings,
            Store::AssetIndex => Self::AssetIndex,
            Store::CacheIndex => Self::CacheIndex,
        }
    }
}

impl From<StoreName> for Store {
    fn from(store: StoreName) -> Self {
        match store {
            StoreName::Mixer => Self::Mixer,
            StoreName::MixerProfiles => Self::MixerProfiles,
            StoreName::AppSettings => Self::AppSettings,
            StoreName::DeckdPresentation => Self::DeckdPresentation,
            StoreName::DeckdSettings => Self::DeckdSettings,
            StoreName::DeckState => Self::DeckState,
            StoreName::DeviceSettings => Self::DeviceSettings,
            StoreName::PluginSettings => Self::PluginSettings,
            StoreName::AssetIndex => Self::AssetIndex,
            StoreName::CacheIndex => Self::CacheIndex,
        }
    }
}

impl StoreName {
    /// The wire token (`mixer`, `device_settings`, …), the core token.
    #[must_use]
    pub fn token(self) -> &'static str {
        Store::from(self).token()
    }

    /// Whether the store keeps a `.bak`.
    #[must_use]
    pub fn keeps_backup(self) -> bool {
        Store::from(self).keeps_backup()
    }
}

/// `StoreStatus.state`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreState {
    /// Loaded or a validated first run; saving.
    Armed,
    /// The load or an owned-key conflict disarmed persistence.
    Failed,
    /// A post-rename durability error; a reread is required.
    DurabilityUncertain,
}

/// `StoreStatus.reason`: why a load or owned-key conflict disarmed
/// persistence.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreFailure {
    /// Invalid TOML or JSON syntax.
    Syntax,
    /// Absent or unsupported `schema_version`.
    Version,
    /// Over the file's byte cap.
    Size,
    /// A value outside its bounds.
    Bounds,
    /// An identity rule is broken.
    Identity,
    /// A dangling reference.
    Reference,
    /// Wrong file permissions.
    Permissions,
    /// Wrong file owner.
    Ownership,
    /// An I/O failure.
    Io,
    /// Writer-owned values changed outside their owner.
    Conflict,
    /// A recovery file needs attention.
    RecoveryNeeded,
}

impl StoreFailure {
    /// The wire spelling of the reason.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Syntax => "syntax",
            Self::Version => "version",
            Self::Size => "size",
            Self::Bounds => "bounds",
            Self::Identity => "identity",
            Self::Reference => "reference",
            Self::Permissions => "permissions",
            Self::Ownership => "ownership",
            Self::Io => "io",
            Self::Conflict => "conflict",
            Self::RecoveryNeeded => "recovery_needed",
        }
    }
}

/// `StoreStatus.itemId`: ASCII `[A-Za-z0-9._-]{1,255}` (an `Id` or a
/// `PackageId`).
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct StoreItemId(String);

impl StoreItemId {
    /// The id, if it matches the grammar.
    ///
    /// # Errors
    ///
    /// Returns `too_short`, `too_long` or `bad_format`.
    pub fn new(id: impl Into<String>) -> Result<Self, ValueError> {
        let id = id.into();
        if id.is_empty() {
            return Err(ValueError::new(Reason::TooShort));
        }
        if id.len() > 255 {
            return Err(ValueError::new(Reason::TooLong));
        }
        if !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        {
            return Err(ValueError::new(Reason::BadFormat));
        }
        Ok(Self(id))
    }

    /// The id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_wire_type!(StoreItemId);

/// `StoreStatus.path`: an absolute path of at most 4096 UTF-8 bytes, no NUL.
#[derive(Clone, Debug, Eq, PartialEq)]
struct StorePath(String);

impl StorePath {
    fn new(path: impl Into<String>) -> Result<Self, ValueError> {
        let path = path.into();
        if path.len() > MAX_PATH_BYTES {
            return Err(ValueError::new(Reason::TooLong));
        }
        if !path.starts_with('/') || path.contains('\0') {
            return Err(ValueError::new(Reason::BadFormat));
        }
        Ok(Self(path))
    }

    fn as_str(&self) -> &str {
        &self.0
    }
}

string_wire_type!(StorePath);

/// A persisted store's health: exactly one per store, never
/// one per item. Every member is always present.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreStatus {
    store: StoreName,
    item_id: Option<StoreItemId>,
    failed_count: Count,
    state: StoreState,
    path: StorePath,
    reason: Option<StoreFailure>,
}

impl StoreStatus {
    /// A status, if its members are consistent:
    /// - `armed`: `failedCount` 0, no `itemId`, no `reason`;
    /// - otherwise `failedCount` ≥ 1 (exactly 1 for a single-file store), an
    ///   `itemId` only for a failed item in a multi-file store (a
    ///   store-level multi-file failure has no item);
    /// - `reason` exactly when `failed`.
    ///
    /// # Errors
    ///
    /// Returns `bad_format` for an inconsistent status, or the path's reason.
    pub fn new(
        store: StoreName,
        item_id: Option<StoreItemId>,
        failed_count: Count,
        state: StoreState,
        path: impl Into<String>,
        reason: Option<StoreFailure>,
    ) -> Result<Self, ValueError> {
        let path = StorePath::new(path)?;
        let count = failed_count.get();
        let consistent = match state {
            StoreState::Armed => count == 0 && item_id.is_none(),
            StoreState::Failed | StoreState::DurabilityUncertain => {
                count >= 1
                    && (store.is_multi_file() || count == 1)
                    && (store.is_multi_file() || item_id.is_none())
            }
        } && reason.is_some() == (state == StoreState::Failed);
        if !consistent {
            return Err(ValueError::new(Reason::BadFormat));
        }
        Ok(Self {
            store,
            item_id,
            failed_count,
            state,
            path,
            reason,
        })
    }

    /// Which store.
    #[must_use]
    pub const fn store(&self) -> StoreName {
        self.store
    }

    /// The first failed item of a multi-file store.
    #[must_use]
    pub const fn item_id(&self) -> Option<&StoreItemId> {
        self.item_id.as_ref()
    }

    /// How many items failed.
    #[must_use]
    pub const fn failed_count(&self) -> Count {
        self.failed_count
    }

    /// The store's state.
    #[must_use]
    pub const fn state(&self) -> StoreState {
        self.state
    }

    /// The resolved file (stripped from diagnostics).
    #[must_use]
    pub fn path(&self) -> &str {
        self.path.as_str()
    }

    /// Why the load failed.
    #[must_use]
    pub const fn reason(&self) -> Option<StoreFailure> {
        self.reason
    }
}

impl Serialize for StoreStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_struct("StoreStatus", 6)?;
        object.serialize_field("store", &self.store)?;
        object.serialize_field("itemId", &self.item_id)?;
        object.serialize_field("failedCount", &self.failed_count)?;
        object.serialize_field("state", &self.state)?;
        object.serialize_field("path", &self.path)?;
        object.serialize_field("reason", &self.reason)?;
        object.end()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoreStatusWire {
    store: StoreName,
    #[serde(deserialize_with = "nullable")]
    item_id: Option<StoreItemId>,
    failed_count: Count,
    state: StoreState,
    path: StorePath,
    #[serde(deserialize_with = "nullable")]
    reason: Option<StoreFailure>,
}

impl<'de> Deserialize<'de> for StoreStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = StoreStatusWire::deserialize(deserializer)?;
        Self::new(
            wire.store,
            wire.item_id,
            wire.failed_count,
            wire.state,
            wire.path.0,
            wire.reason,
        )
        .map_err(|error| reject(error.reason()))
    }
}
