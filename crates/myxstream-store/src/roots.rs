use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::ops::Deref;
use std::path::{Path, PathBuf};

use myxstream_core::roots::{self, inventory};

use crate::StoreError;

/// XDG roots resolved once from the real process environment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Roots(roots::Roots);

impl Roots {
    /// Reads the process environment once and resolves the roots with the
    /// same `myxstream-core::roots` code the CLI uses: the one
    /// home rule ([`inventory::home_dir`]), the XDG fallbacks, and every
    /// relative root made absolute against the working directory
    /// ([`inventory::working_dir`], `/` when unreadable) and normalised
    /// lexically, so no later I/O depends on the current directory.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::MissingHome`] only when neither `HOME` nor the
    /// platform account database yields a home directory; the store never
    /// falls back to the current directory.
    pub fn from_env() -> Result<Self, StoreError> {
        let home = inventory::home_dir(env::var_os("HOME").as_deref(), env::home_dir)
            .ok_or(StoreError::MissingHome)?;
        let mut values = BTreeMap::<String, OsString>::new();
        for key in [
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
            "XDG_RUNTIME_DIR",
        ] {
            if let Some(value) = env::var_os(key) {
                values.insert(key.to_owned(), value);
            }
        }
        let uid = rustix::process::getuid().as_raw();
        let cwd = env::current_dir().ok();
        let cwd = inventory::working_dir(cwd.as_deref());
        Ok(Self(
            roots::Roots::from_env(&values, &home, uid).absolute(cwd),
        ))
    }

    /// Borrows the pure resolved roots used by all path derivation.
    #[must_use]
    pub fn resolved(&self) -> &roots::Roots {
        &self.0
    }

    /// Test-support constructor for callers proving offline-tool agreement
    /// against an isolated resolved root set.
    #[doc(hidden)]
    #[must_use]
    pub fn from_resolved(resolved: roots::Roots) -> Self {
        Self(resolved)
    }
}

impl Deref for Roots {
    type Target = roots::Roots;

    fn deref(&self) -> &Self::Target {
        self.resolved()
    }
}

/// The trusted directory for I/O on `path` under the symlink rule:
/// symlinks are refused at and below each myXstream
/// root (`C`, `D`, `S`, `K`), whose containing XDG directory and its
/// ancestors are resolved normally. For a file directly in the runtime
/// directory `R`, the trusted directory is `R` itself.
///
/// # Errors
///
/// Returns [`StoreError::UnsafePath`] for a path outside every root.
pub fn trusted_base(roots: &roots::Roots, path: &Path) -> Result<PathBuf, StoreError> {
    for root in [
        roots.config_dir(),
        roots.data_dir(),
        roots.state_dir(),
        roots.cache_dir(),
    ] {
        if path.starts_with(root) {
            return Ok(root.parent().unwrap_or(root).to_path_buf());
        }
    }
    if path.starts_with(roots.runtime_dir()) {
        return Ok(roots.runtime_dir().to_path_buf());
    }
    Err(StoreError::UnsafePath)
}
