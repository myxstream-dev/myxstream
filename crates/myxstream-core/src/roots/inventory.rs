//! The store inventory, shared by the CLI and the daemons' offline
//! tool modes.
//!
//! - [`Store`]: the persisted stores in `StoreName` order, with
//!   their owner, whether they are made of many files and whether they keep
//!   a `.bak`.
//! - [`Roots::store_path`]: the inventory path of a store or of one item.
//! - [`home_dir`]: the one home rule both processes apply.
//! - [`Roots::absolute`] and [`normalise`]: relative XDG values made absolute
//!   against the shared working directory, normalised lexically.
//! - [`resolve_name`] and [`resolve_path`]: the pure part of
//!   `config restore-backup` resolution (no file-system access; the
//!   CLI adds the canonicalisation).

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use super::Roots;
use crate::values::{Id, PackageId};

/// One persisted store, in `StoreName` order.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Store {
    /// `C/mixer.toml`.
    Mixer,
    /// `C/mixer-profiles.toml`.
    MixerProfiles,
    /// `C/app.toml`, the whole document.
    AppSettings,
    /// `S/deckd-presentation.json`.
    DeckdPresentation,
    /// `S/deckd-settings.json`.
    DeckdSettings,
    /// `C/deck-state.json`.
    DeckState,
    /// `C/devices/<Id>.toml`.
    DeviceSettings,
    /// `C/plugins/settings/<PackageId>.json`.
    PluginSettings,
    /// `D/assets/index.json`.
    AssetIndex,
    /// `K/index.json`.
    CacheIndex,
}

/// The daemon program that owns a store.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Owner {
    /// `myxstream-audiod`.
    Audio,
    /// `myxstream-deckd`.
    Deck,
}

impl Store {
    /// Every store, in `StoreName` order (the report order).
    pub const ALL: [Self; 10] = [
        Self::Mixer,
        Self::MixerProfiles,
        Self::AppSettings,
        Self::DeckdPresentation,
        Self::DeckdSettings,
        Self::DeckState,
        Self::DeviceSettings,
        Self::PluginSettings,
        Self::AssetIndex,
        Self::CacheIndex,
    ];

    /// The `StoreName` token.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Mixer => "mixer",
            Self::MixerProfiles => "mixer_profiles",
            Self::AppSettings => "app_settings",
            Self::DeckdPresentation => "deckd_presentation",
            Self::DeckdSettings => "deckd_settings",
            Self::DeckState => "deck_state",
            Self::DeviceSettings => "device_settings",
            Self::PluginSettings => "plugin_settings",
            Self::AssetIndex => "asset_index",
            Self::CacheIndex => "cache_index",
        }
    }

    /// The store whose token is `token`.
    #[must_use]
    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|store| store.token() == token)
    }

    /// The owning program.
    #[must_use]
    pub const fn owner(self) -> Owner {
        match self {
            Self::Mixer | Self::MixerProfiles | Self::AppSettings => Owner::Audio,
            _ => Owner::Deck,
        }
    }

    /// Whether the store is made of many files (items).
    #[must_use]
    pub const fn is_multi_file(self) -> bool {
        matches!(self, Self::DeviceSettings | Self::PluginSettings)
    }

    /// Whether the store keeps a `.bak`. All inventory stores do.
    #[must_use]
    pub const fn keeps_backup(self) -> bool {
        true
    }

    /// Whether a restore names an item (`device_settings`,
    /// `plugin_settings`).
    #[must_use]
    pub const fn takes_item(self) -> bool {
        matches!(self, Self::DeviceSettings | Self::PluginSettings)
    }

    /// A single-file store's unique file name;
    /// `index.json` is shared by two stores and is not unique.
    const fn unique_file_name(self) -> Option<&'static str> {
        match self {
            Self::Mixer => Some("mixer.toml"),
            Self::MixerProfiles => Some("mixer-profiles.toml"),
            Self::AppSettings => Some("app.toml"),
            Self::DeckdPresentation => Some("deckd-presentation.json"),
            Self::DeckdSettings => Some("deckd-settings.json"),
            Self::DeckState => Some("deck-state.json"),
            _ => None,
        }
    }
}

/// A store, or one item of a multi-file store.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettingsFile {
    /// The store.
    pub store: Store,
    /// The item id, exactly for `device_settings` and `plugin_settings`.
    pub item: Option<String>,
}

/// Why a token or path names no settings file that `config restore-backup`
/// can restore. The CLI owns the texts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// `device_settings` or `plugin_settings` without `:<id>`.
    NeedsItem,
    /// An item id that fails its grammar.
    InvalidItem,
    /// `<single-file store>:…`.
    NoItem,
    /// `index.json`, shared by two stores.
    AmbiguousName,
    /// A backup (`….bak`) instead of the settings file.
    Backup,
    /// Anything else.
    NotSettingsFile,
}

impl Roots {
    /// The writable installed plugin folders.
    #[must_use]
    pub fn installed_plugins_dir(&self) -> PathBuf {
        self.data.join("plugins")
    }

    /// The machine-owned installed plugin index.
    #[must_use]
    pub fn installed_plugins_index(&self) -> PathBuf {
        self.installed_plugins_dir().join("plugins.json")
    }

    /// The directory of a multi-file store, or the file of a single-file
    /// store. Item files of a multi-file store are
    /// [`Roots::store_path`] with an item.
    fn store_location(&self, store: Store) -> PathBuf {
        let config = &self.config;
        match store {
            Store::Mixer => config.join("mixer.toml"),
            Store::MixerProfiles => config.join("mixer-profiles.toml"),
            Store::AppSettings => config.join("app.toml"),
            Store::DeckdPresentation => self.state.join("deckd-presentation.json"),
            Store::DeckdSettings => self.state.join("deckd-settings.json"),
            Store::DeckState => config.join("deck-state.json"),
            Store::DeviceSettings => config.join("devices"),
            Store::PluginSettings => config.join("plugins").join("settings"),
            Store::AssetIndex => self.data.join("assets").join("index.json"),
            Store::CacheIndex => self.cache.join("index.json"),
        }
    }

    /// The inventory path of `store`: a single-file store's file;
    /// a multi-file store's directory when `item` is `None`; otherwise the
    /// item's file. A
    /// `plugin_settings` item here is a **user-facing** item, a package id
    /// or the digest form, naming `<stem>.json` ([`user_settings_stem`]).
    /// Daemons never address their own package's settings through this
    /// function: they use `myxstream-store`'s typed item, which always
    /// hashes the package id.
    #[must_use]
    pub fn store_path(&self, store: Store, item: Option<&str>) -> PathBuf {
        let location = self.store_location(store);
        match (store, item) {
            (Store::DeviceSettings, Some(item)) => location.join(format!("{item}.toml")),
            (Store::PluginSettings, Some(item)) => {
                // An invalid item has no stem; it is refused by every caller
                // before it reaches a path.
                let stem = user_settings_stem(item).unwrap_or_else(|| item.to_owned());
                location.join(format!("{stem}.json"))
            }
            _ => location,
        }
    }

    /// These roots with every relative root made absolute against `cwd` and
    /// all of them normalised lexically.
    #[must_use]
    pub fn absolute(&self, cwd: &Path) -> Self {
        Self {
            config: normalise(&self.config, cwd),
            data: normalise(&self.data, cwd),
            state: normalise(&self.state, cwd),
            cache: normalise(&self.cache, cwd),
            runtime: normalise(&self.runtime, cwd),
            pipewire_config: normalise(&self.pipewire_config, cwd),
        }
    }
}

/// The home directory by the one shared rule: `HOME` when set
/// (an empty value means `/`), otherwise the account database's answer.
#[must_use]
pub fn home_dir(
    env_home: Option<&OsStr>,
    account_home: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    match env_home {
        Some(home) if home.is_empty() => Some(PathBuf::from("/")),
        Some(home) => Some(PathBuf::from(home)),
        None => account_home(),
    }
}

/// The working directory both processes resolve against: the readable one,
/// or `/` when it cannot be read.
#[must_use]
pub fn working_dir(cwd: Option<&Path>) -> &Path {
    cwd.unwrap_or_else(|| Path::new("/"))
}

/// `path` made absolute against `cwd` when relative, then normalised
/// lexically: empty and `.` segments are removed and `..` removes the
/// segment before it (never above the root).
#[must_use]
pub fn normalise(path: &Path, cwd: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let mut out = PathBuf::from("/");
    for component in joined.components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::ParentDir => {
                out.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    out
}

/// A token without `/` (a **name**).
///
/// # Errors
///
/// The [`Refusal`] the table gives for the token.
pub fn resolve_name(token: &str) -> Result<SettingsFile, Refusal> {
    let single = |store: Store| Ok(SettingsFile { store, item: None });
    if let Some(store) = Store::from_token(token) {
        return if store.takes_item() {
            Err(Refusal::NeedsItem)
        } else {
            single(store)
        };
    }
    if let Some(store) = Store::ALL
        .into_iter()
        .find(|store| store.unique_file_name() == Some(token))
    {
        return single(store);
    }
    if token == "index.json" {
        return Err(Refusal::AmbiguousName);
    }
    if let Some(name) = token.strip_suffix(".bak")
        && (name == "index.json"
            || Store::ALL
                .into_iter()
                .any(|store| store.unique_file_name() == Some(name)))
    {
        return Err(Refusal::Backup);
    }
    if let Some((prefix, item)) = token.split_once(':')
        && let Some(store) = Store::from_token(prefix)
    {
        return match store {
            Store::DeviceSettings => Id::new(item)
                .map(|id| SettingsFile {
                    store,
                    item: Some(id.as_str().to_owned()),
                })
                .map_err(|_| Refusal::InvalidItem),
            Store::PluginSettings => PackageId::new(item)
                .map(|id| SettingsFile {
                    store,
                    item: Some(id.as_str().to_owned()),
                })
                .map_err(|_| Refusal::InvalidItem),
            _ => Err(Refusal::NoItem),
        };
    }
    Err(Refusal::NotSettingsFile)
}

/// Compares an absolute, normalised `path`
/// byte for byte with the inventory paths of `roots` (which must already be
/// [`Roots::absolute`]).
///
/// # Errors
///
/// [`Refusal::Backup`] for an inventory path with `.bak` appended,
/// and
/// [`Refusal::NotSettingsFile`] otherwise.
pub fn resolve_path(path: &Path, roots: &Roots) -> Result<SettingsFile, Refusal> {
    for store in Store::ALL {
        if store.is_multi_file() {
            continue;
        }
        let file = roots.store_path(store, None);
        if path == file {
            return Ok(SettingsFile { store, item: None });
        }
        if path.as_os_str() == with_bak(&file).as_os_str() {
            return Err(Refusal::Backup);
        }
    }
    let name = path.file_name().and_then(OsStr::to_str);
    let parent = path.parent();
    for (store, suffix) in [
        (Store::DeviceSettings, ".toml"),
        (Store::PluginSettings, ".json"),
    ] {
        let Some(name) = name else { break };
        if parent != Some(roots.store_path(store, None).as_path()) {
            continue;
        }
        let (stem, backup) = match name.strip_suffix(".bak") {
            Some(primary) => (primary.strip_suffix(suffix), true),
            None => (name.strip_suffix(suffix), false),
        };
        let Some(stem) = stem.filter(|stem| item_is_valid(store, stem)) else {
            continue;
        };
        if backup {
            return Err(Refusal::Backup);
        }
        return Ok(SettingsFile {
            store,
            item: Some(stem.to_owned()),
        });
    }
    Err(Refusal::NotSettingsFile)
}

/// The directories that hold inventory files, for step 1c.4's (canonical
/// parent, final name) match: the parents of the single-file stores, the
/// item directories of `device_settings` and `plugin_settings`.
#[must_use]
pub fn inventory_directories(roots: &Roots) -> Vec<PathBuf> {
    let mut directories: Vec<PathBuf> = Vec::new();
    for store in Store::ALL {
        let location = roots.store_path(store, None);
        let directory = if store.is_multi_file() {
            Some(location)
        } else {
            location.parent().map(Path::to_path_buf)
        };
        if let Some(directory) = directory
            && !directories.contains(&directory)
        {
            directories.push(directory);
        }
    }
    directories
}

fn with_bak(path: &Path) -> PathBuf {
    let mut text = path.as_os_str().to_os_string();
    text.push(".bak");
    PathBuf::from(text)
}

/// Whether `stem` names an item file of `store`: an `Id` for
/// `device_settings`, a digest stem for `plugin_settings`.
fn item_is_valid(store: Store, stem: &str) -> bool {
    match store {
        Store::DeviceSettings => Id::new(stem).is_ok(),
        Store::PluginSettings => is_settings_stem(stem),
        _ => false,
    }
}

/// The file stem of a package's settings: the lowercase hex SHA-256 of the package id's UTF-8 bytes. A
/// package's own settings are **always** addressed this way, even when its
/// id is itself 64 hex characters, which keeps every name far below
/// `NAME_MAX` and never lets one package's id name another's file.
#[must_use]
pub fn package_settings_stem(package: &PackageId) -> String {
    hex::encode(Sha256::digest(package.as_str().as_bytes()))
}

/// The file stem of a **user-facing** `plugin_settings` item: what the CLI
/// resolver, a daemon tool's restore argument or a `store.restoreBackup`
/// `itemId` carries. A 64-lowercase-hex item is the
/// **digest form**, the stem itself (what a path to the file and
/// `StoreStatus.itemId` carry); any other item is a `PackageId`, hashed with
/// [`package_settings_stem`]. `None` for an item that is neither.
///
/// Never use this for a package's own settings: a package whose id is 64
/// hex characters would be taken as a stem.
#[must_use]
pub fn user_settings_stem(item: &str) -> Option<String> {
    if is_settings_stem(item) {
        Some(item.to_owned())
    } else {
        PackageId::new(item)
            .ok()
            .map(|id| package_settings_stem(&id))
    }
}

/// Whether `text` is a digest-form `plugin_settings` stem: exactly 64
/// lowercase hex characters.
#[must_use]
pub fn is_settings_stem(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests;
