//! The GUI's presentation preferences: `C/app.toml [presentation]`.
//!
//! Keys: `developer_mode`, `reduced_motion`, `enhanced_effects`,
//! `confirm_control_removal`, `enhanced_effect` and `last_window_mode`. The writer
//! rules are:
//! - every write takes `C/locks/app.lock`, **rereads** the file under it and
//!   changes only its own keys, so audiod's `[audio]`/`[bar]` and unknown
//!   members and comments survive;
//! - the first write of a missing file writes the complete canonical file;
//! - a write whose value is already on disk writes nothing;
//! - **never write after a failed load**: when the
//!   startup load failed, the GUI keeps its preferences in memory for the
//!   session and writes nothing; a write whose reread fails is refused too.
//!
//! All of this is blocking file I/O and runs on `spawn_blocking`.

use std::path::PathBuf;

use myxstream_core::roots::Roots;
use myxstream_core::roots::inventory::Store;
use myxstream_core::toml_doc::{LoadReason, TomlLoadError, TomlWriteError};
use myxstream_store::app_settings::{
    AppSettingsDocument, EnhancedEffect, PresentationSettings, WindowMode,
};
use myxstream_store::atomic::{AtomicConfig, Commit, Loaded, PersistAfterLoad};
use myxstream_store::locks::{LockName, LockSet};
use myxstream_store::{FailureReason, StoreError};

/// One preference the GUI changes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresentationChange {
    /// Settings → Advanced → Enable Developer Mode.
    DeveloperMode(bool),
    /// Settings → Advanced → Reduce motion.
    ReducedMotion(bool),
    /// Settings → Audio Controls → Enhanced effects.
    EnhancedEffects(bool),
    /// Settings → General → Confirm before removing a key or dial.
    ConfirmControlRemoval(bool),
    /// Settings → Audio Controls → selected visual.
    EnhancedEffect(EnhancedEffect),
    /// The window adapter's remembered tiled/floating mode.
    LastWindowMode(WindowMode),
}

impl PresentationChange {
    /// Applies the change; returns whether the value changed.
    pub fn apply(self, settings: &mut PresentationSettings) -> bool {
        match self {
            Self::DeveloperMode(enabled) => {
                std::mem::replace(&mut settings.developer_mode, enabled) != enabled
            }
            Self::ReducedMotion(enabled) => {
                std::mem::replace(&mut settings.reduced_motion, enabled) != enabled
            }
            Self::EnhancedEffects(enabled) => {
                std::mem::replace(&mut settings.enhanced_effects, enabled) != enabled
            }
            Self::ConfirmControlRemoval(enabled) => {
                std::mem::replace(&mut settings.confirm_control_removal, enabled) != enabled
            }
            Self::EnhancedEffect(effect) => {
                std::mem::replace(&mut settings.enhanced_effect, effect) != effect
            }
            Self::LastWindowMode(mode) => settings.last_window_mode.replace(mode) != Some(mode),
        }
    }
}

/// Why `app.toml` could not be read or written.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PrefsError {
    /// The startup load failed; nothing is written this session.
    #[error("presentation preferences are not saved this session")]
    Blocked,
    /// A store-level failure (lock, path, I/O, conflict).
    #[error("the application settings store failed")]
    Store(#[source] StoreError),
    /// The file does not decode.
    #[error("the application settings file does not load")]
    Load(#[source] TomlLoadError),
    /// The primary is missing beside a backup.
    #[error("the application settings file needs recovery")]
    RecoveryNeeded,
    /// The edited document could not be serialised.
    #[error("the application settings file could not be written")]
    Write(#[source] TomlWriteError),
}

impl PrefsError {
    /// The failure class for the store-health report (the banner).
    #[must_use]
    pub fn failure_reason(&self) -> FailureReason {
        match self {
            Self::Blocked | Self::Write(_) => FailureReason::Bounds,
            Self::Store(error) => error.failure_reason(),
            Self::Load(error) => load_reason(error.reason()),
            Self::RecoveryNeeded => FailureReason::RecoveryNeeded,
        }
    }
}

impl From<StoreError> for PrefsError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

fn load_reason(reason: LoadReason) -> FailureReason {
    match reason {
        LoadReason::Syntax => FailureReason::Syntax,
        LoadReason::Version => FailureReason::Version,
        LoadReason::Size => FailureReason::Size,
        LoadReason::Identity => FailureReason::Identity,
        LoadReason::Reference => FailureReason::Reference,
        // `Bounds`, and any class a newer codec adds.
        _ => FailureReason::Bounds,
    }
}

/// The session's preferences.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Prefs {
    settings: PresentationSettings,
    /// The failed startup load, if any: nothing is written this session.
    load_failure: Option<(PathBuf, FailureReason)>,
}

impl Prefs {
    /// Loads `app.toml` under its lock. A failed load keeps the defaults in
    /// memory and blocks every write.
    #[must_use]
    pub fn load(roots: &Roots) -> Self {
        let path = roots.store_path(Store::AppSettings, None);
        match read(roots) {
            Ok(document) => Self {
                settings: document.settings().presentation,
                load_failure: None,
            },
            Err(error) => {
                tracing::warn!(
                    reason = ?error.failure_reason(),
                    path = %path.display(),
                    "presentation preferences did not load; they are kept in memory this session"
                );
                Self {
                    settings: PresentationSettings::default(),
                    load_failure: Some((path, error.failure_reason())),
                }
            }
        }
    }

    /// Preferences with the given values and no store behind them (tests).
    #[must_use]
    pub fn in_memory(settings: PresentationSettings) -> Self {
        Self {
            settings,
            load_failure: None,
        }
    }

    #[must_use]
    pub const fn settings(&self) -> &PresentationSettings {
        &self.settings
    }

    /// The failed startup load (`path`, reason), for the store banner.
    #[must_use]
    pub fn load_failure(&self) -> Option<&(PathBuf, FailureReason)> {
        self.load_failure.as_ref()
    }

    /// Whether writes go to disk this session.
    #[must_use]
    pub const fn writable(&self) -> bool {
        self.load_failure.is_none()
    }

    /// Applies `change` in memory; returns whether it should be written
    /// (it changed and the session may write).
    pub fn apply(&mut self, change: PresentationChange) -> bool {
        change.apply(&mut self.settings) && self.writable()
    }
}

/// Reads and decodes `app.toml` under the app lock: the document, or a
/// first-run document when the file is missing.
fn read(roots: &Roots) -> Result<AppSettingsDocument, PrefsError> {
    let file = AtomicConfig::for_store(roots, Store::AppSettings, None)?;
    let locks = LockSet::exclusive(roots, [LockName::App])?;
    let (document, _gate) = reread(&file, &locks)?;
    Ok(document)
}

fn reread(
    file: &AtomicConfig,
    locks: &LockSet,
) -> Result<(AppSettingsDocument, PersistAfterLoad), PrefsError> {
    let mut gate = PersistAfterLoad::default();
    let document = match file.load(locks)? {
        Loaded::Primary { bytes, snapshot } => {
            let document = AppSettingsDocument::parse(&bytes).map_err(PrefsError::Load)?;
            gate.arm(snapshot);
            document
        }
        Loaded::FirstRun { snapshot } => {
            gate.arm(snapshot);
            AppSettingsDocument::first_run()
        }
        Loaded::RecoveryNeeded => return Err(PrefsError::RecoveryNeeded),
    };
    Ok((document, gate))
}

/// Writes one preference: lock, reread, change only this key,
/// publish. Returns whether anything was written.
///
/// # Errors
///
/// [`PrefsError`] for a lock, read, decode or commit failure; the file is
/// left as it was.
pub fn write(roots: &Roots, change: PresentationChange) -> Result<Commit, PrefsError> {
    let file = AtomicConfig::for_store(roots, Store::AppSettings, None)?;
    let locks = LockSet::exclusive(roots, [LockName::App])?;
    let (mut document, mut gate) = reread(&file, &locks)?;
    let mut presentation = document.settings().presentation;
    if !change.apply(&mut presentation) {
        return Ok(Commit::Unchanged);
    }
    document
        .set_presentation(presentation)
        .map_err(PrefsError::Write)?;
    let bytes = document.to_bytes().map_err(PrefsError::Write)?;
    Ok(file.commit(&locks, &mut gate, &bytes)?)
}

#[cfg(test)]
mod tests;
