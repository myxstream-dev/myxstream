//! Global settings routed to the package store.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use myxstream_core::roots::Roots;
use myxstream_core::secret::Secret;
use myxstream_core::values::PackageId;
use myxstream_store::atomic::read_regular_file;
use myxstream_store::locks::{LockName, LockSet};
use myxstream_store::private_file::write_private_json;
use myxstream_store::roots::trusted_base;

use crate::stores::PluginStoreError;
use crate::stores::settings::{Settings, SettingsStore};

/// A package's persisted settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StoredSettings {
    /// The global settings.
    pub global: Settings,
}

/// Why a settings operation failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SettingsError {
    /// The store refused or failed.
    #[error(transparent)]
    Store(#[from] PluginStoreError),
    /// The blocking worker did not finish.
    #[error("the settings worker failed")]
    Worker,
    /// The private SDK context key could not be loaded or created.
    #[error("the SDK context key is unavailable")]
    ContextKey,
}

/// Where plugin settings live.
#[async_trait]
pub trait SettingsBackend: Send + Sync + fmt::Debug {
    /// Loads the host's private SDK context key. In-memory backends use an
    /// ephemeral key.
    async fn context_key(&self) -> Result<Secret<[u8; 32]>, SettingsError> {
        new_context_key().map(Secret::new)
    }

    /// Loads a package's settings.
    async fn load(&self, package: &PackageId) -> Result<StoredSettings, SettingsError>;

    /// Persists the package's global settings.
    async fn store_global(
        &self,
        package: &PackageId,
        settings: &Settings,
    ) -> Result<(), SettingsError>;
}

/// The settings store under deckd's roots. Each call takes the
/// package's settings lock exclusively, loads (with `verify_stored`),
/// changes and commits on a blocking worker.
#[derive(Clone, Debug)]
pub struct StoreSettings {
    roots: Arc<Roots>,
}

#[derive(Clone, Copy)]
enum WriteSettings {
    RetainBackup,
    DiscardBackup,
}

impl WriteSettings {
    const fn for_replacement(cleared: bool) -> Self {
        if cleared {
            Self::DiscardBackup
        } else {
            Self::RetainBackup
        }
    }
}

impl StoreSettings {
    /// The store under `roots`.
    #[must_use]
    pub const fn new(roots: Arc<Roots>) -> Self {
        Self { roots }
    }

    async fn with_document<T: Send + 'static>(
        &self,
        package: &PackageId,
        change: impl FnOnce(&mut crate::stores::settings::LoadedSettings) -> Result<T, PluginStoreError>
        + Send
        + 'static,
        commit: impl FnOnce(&T) -> Option<WriteSettings> + Send + 'static,
    ) -> Result<T, SettingsError> {
        // clone: the worker owns its handles on the roots and the id.
        let roots = Arc::clone(&self.roots);
        // clone: the worker owns its copy of the package id.
        let package = package.clone();
        tokio::task::spawn_blocking(move || {
            let store = SettingsStore::for_package(&roots, &package)?;
            let locks = LockSet::exclusive(&roots, [store.lock()])?;
            let mut loaded = store.load(&locks)?;
            let value = change(&mut loaded)?;
            match commit(&value) {
                Some(WriteSettings::RetainBackup) => {
                    store.commit(&locks, &mut loaded)?;
                }
                Some(WriteSettings::DiscardBackup) => {
                    store.commit_clearing(&locks, &mut loaded)?;
                }
                None => {}
            }
            Ok::<_, PluginStoreError>(value)
        })
        .await
        .map_err(|_| SettingsError::Worker)?
        .map_err(SettingsError::Store)
    }
}

#[async_trait]
impl SettingsBackend for StoreSettings {
    async fn context_key(&self) -> Result<Secret<[u8; 32]>, SettingsError> {
        // clone: the blocking worker owns the roots for the duration of I/O.
        let roots = Arc::clone(&self.roots);
        tokio::task::spawn_blocking(move || persistent_context_key(&roots))
            .await
            .map_err(|_| SettingsError::Worker)?
    }

    async fn load(&self, package: &PackageId) -> Result<StoredSettings, SettingsError> {
        self.with_document(
            package,
            |loaded| {
                Ok(StoredSettings {
                    // clone: the provider keeps its own cache of the document.
                    global: loaded.document.global().clone(),
                })
            },
            |_| None,
        )
        .await
    }

    async fn store_global(
        &self,
        package: &PackageId,
        settings: &Settings,
    ) -> Result<(), SettingsError> {
        // clone: the worker owns its copy of the settings.
        let settings = settings.clone();
        self.with_document(
            package,
            move |loaded| {
                let cleared = settings.is_empty() && !loaded.document.global().is_empty();
                loaded.document.set_global(settings);
                Ok(cleared)
            },
            |&cleared| Some(WriteSettings::for_replacement(cleared)),
        )
        .await
        .map(drop)
    }
}

fn new_context_key() -> Result<[u8; 32], SettingsError> {
    let mut key = [0; 32];
    crate::tokens::fill(&mut key).map_err(|_| SettingsError::ContextKey)?;
    Ok(key)
}

const CONTEXT_KEY_FILE: &str = "sdk-context-key.json";

fn persistent_context_key(roots: &Roots) -> Result<Secret<[u8; 32]>, SettingsError> {
    let path = roots.state_dir().join(CONTEXT_KEY_FILE);
    let _lock = LockSet::exclusive(roots, [LockName::DeckdSettings])
        .map_err(|_| SettingsError::ContextKey)?;
    let base = trusted_base(roots, &path).map_err(|_| SettingsError::ContextKey)?;
    let loaded = read_regular_file(&base, &path, 67);
    if let Ok(Some(bytes)) = &loaded
        && let Some(key) = decode_context_key(bytes)
    {
        return Ok(Secret::new(key));
    }

    let key = new_context_key()?;
    let directory =
        std::fs::File::open(roots.state_dir()).map_err(|_| SettingsError::ContextKey)?;
    if !matches!(loaded, Ok(None)) {
        // Rename the entry itself, preserving its permissions and keeping
        // only the most recent rejected key. Never follow a symlink here.
        let metadata = std::fs::symlink_metadata(&path).map_err(|_| SettingsError::ContextKey)?;
        if metadata.is_dir() {
            return Err(SettingsError::ContextKey);
        }
        std::fs::rename(&path, path.with_extension("json.bad"))
            .map_err(|_| SettingsError::ContextKey)?;
        tracing::warn!(
            file = CONTEXT_KEY_FILE,
            "unreadable or malformed SDK context key moved aside"
        );
        directory
            .sync_all()
            .map_err(|_| SettingsError::ContextKey)?;
    }
    let json = format!("\"{}\"", hex::encode(key));
    write_private_json(&path, &json).map_err(|_| SettingsError::ContextKey)?;
    directory
        .sync_all()
        .map_err(|_| SettingsError::ContextKey)?;
    Ok(Secret::new(key))
}

fn decode_context_key(bytes: &[u8]) -> Option<[u8; 32]> {
    let encoded: String = serde_json::from_slice(bytes).ok()?;
    let mut key = [0; 32];
    hex::decode_to_slice(encoded, &mut key).ok()?;
    Some(key)
}
