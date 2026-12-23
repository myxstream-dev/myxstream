//! Pure XDG root resolution over caller-supplied process inputs.
//!
//! [`inventory`] adds the store inventory, the shared home rule and
//! the settings-file resolution that the CLI and the daemons' offline tool
//! modes share (`config restore-backup`).

pub mod inventory;

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};

/// Read-only access to the environment values needed by [`Roots`].
///
/// Callers choose when and how to read their process environment. Keeping the
/// map explicit makes root derivation deterministic and keeps this crate pure.
pub trait EnvMap {
    /// Returns the value associated with `key`, including an explicitly empty
    /// value. An absent value returns `None`.
    fn value(&self, key: &str) -> Option<&OsStr>;
}

macro_rules! impl_env_map {
    ($map:ident, $value:ty $(, $hasher:ident)?) => {
        impl$(<$hasher: BuildHasher>)? EnvMap for $map<String, $value $(, $hasher)?> {
            fn value(&self, key: &str) -> Option<&OsStr> {
                self.get(key).map(AsRef::as_ref)
            }
        }
    };
}

impl_env_map!(HashMap, String, S);
impl_env_map!(HashMap, OsString, S);
impl_env_map!(BTreeMap, String);
impl_env_map!(BTreeMap, OsString);

impl EnvMap for [(String, String)] {
    fn value(&self, key: &str) -> Option<&OsStr> {
        self.iter()
            .find_map(|(candidate, value)| (candidate == key).then_some(value.as_ref()))
    }
}

impl<const N: usize> EnvMap for [(String, String); N] {
    fn value(&self, key: &str) -> Option<&OsStr> {
        self.as_slice().value(key)
    }
}

/// All shared XDG roots for one user and the paths derived from them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Roots {
    config: PathBuf,
    data: PathBuf,
    state: PathBuf,
    cache: PathBuf,
    runtime: PathBuf,
    pipewire_config: PathBuf,
}

impl Roots {
    /// Resolves roots from an explicit environment map, home directory and uid.
    ///
    /// An absent or empty XDG variable uses its documented fallback. Relative
    /// non-empty values remain relative.
    #[must_use]
    pub fn from_env(env: &impl EnvMap, home: &Path, uid: u32) -> Self {
        let config_home =
            nonempty_path(env, "XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        let data_home = nonempty_path(env, "XDG_DATA_HOME")
            .unwrap_or_else(|| home.join(".local").join("share"));
        let state_home = nonempty_path(env, "XDG_STATE_HOME")
            .unwrap_or_else(|| home.join(".local").join("state"));
        let cache_home =
            nonempty_path(env, "XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache"));
        let runtime_dir = nonempty_path(env, "XDG_RUNTIME_DIR")
            .unwrap_or_else(|| PathBuf::from("/run/user").join(uid.to_string()));

        Self {
            config: config_home.join("myxstream"),
            data: data_home.join("myxstream"),
            state: state_home.join("myxstream"),
            cache: cache_home.join("myxstream"),
            runtime: runtime_dir,
            pipewire_config: config_home.join("pipewire"),
        }
    }

    /// Root for user-authored configuration.
    #[must_use]
    pub fn config_dir(&self) -> &Path {
        &self.config
    }

    /// Root for installed or content-addressed user data.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data
    }

    /// Root for generated state.
    #[must_use]
    pub fn state_dir(&self) -> &Path {
        &self.state
    }

    /// Root for regenerable caches (`K`).
    #[must_use]
    pub fn cache_dir(&self) -> &Path {
        &self.cache
    }

    /// Root for sockets, locks, and hand-off files.
    #[must_use]
    pub fn runtime_dir(&self) -> &Path {
        &self.runtime
    }

    /// Root for generated `PipeWire` client configuration.
    #[must_use]
    pub fn pipewire_config_dir(&self) -> &Path {
        &self.pipewire_config
    }

    #[must_use]
    pub fn deck_plugin_settings_dir(&self) -> PathBuf {
        self.config.join("deck").join("plugin-settings")
    }

    #[must_use]
    pub fn deck_plugin_action_resources_dir(&self) -> PathBuf {
        self.data.join("deck").join("action-resources")
    }

    #[must_use]
    pub fn audio_socket_path(&self) -> PathBuf {
        self.runtime.join("myxstream-audio.sock")
    }

    #[must_use]
    pub fn deck_socket_path(&self) -> PathBuf {
        self.runtime.join("myxstream-deck.sock")
    }

    /// The GUI's themed wordmark, `R/myxstream-theme-logo.png`.
    #[must_use]
    pub fn theme_logo_path(&self) -> PathBuf {
        self.runtime.join("myxstream-theme-logo.png")
    }

    /// The GUI process `pid`'s private scratch directory
    /// `R/myxstream-scratch-gui-<pid>/`: bytes the
    /// GUI holds but did not pick as a file (a clipboard image) are staged
    /// here and sent by path. The pid is passed in because this crate reads
    /// no process state.
    #[must_use]
    pub fn gui_scratch_dir(&self, pid: u32) -> PathBuf {
        self.runtime.join(format!("myxstream-scratch-gui-{pid}"))
    }

    #[must_use]
    pub fn audio_lock_path(&self) -> PathBuf {
        self.runtime.join("myxstream-audiod.lock")
    }

    #[must_use]
    pub fn deck_lock_path(&self) -> PathBuf {
        self.runtime.join("myxstream-deckd.lock")
    }
}

fn nonempty_path(env: &impl EnvMap, key: &str) -> Option<PathBuf> {
    env.value(key)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}
