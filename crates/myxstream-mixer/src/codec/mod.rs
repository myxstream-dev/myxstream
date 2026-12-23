//! The mixer store codecs: `mixer.toml` and
//! `mixer-profiles.toml`, on the bounded, syntax-preserving TOML
//! layer [`myxstream_core::toml_doc`].
//!
//! Pure: bytes in, model out, and back. Locks, rereads under the lock,
//! staging and publication belong to `myxstream-store` and audiod; every
//! writer rereads and re-decodes its file under the store lock before it
//! writes, so a document is never reused across lock scopes.
//!
//! The load runs in this order: syntax, version,
//! then each record in document order (types, bounds, closed enums, counts:
//! `bounds`; uniqueness and exclusivity: `identity`; a profile snapshot over
//! 2 MiB: `size`), then references (`reference`). The wire budgets
//! are audiod's, measured on the wire DTOs, not here.
//! A failed load returns an error and never a partial model.

mod check;
mod decode;
mod fields;
mod measure;
mod mixer_file;
mod profiles_file;
mod unknown;
mod write;

pub use measure::{SNAPSHOT_MAX_JSON_BYTES, snapshot_json_size};
pub use mixer_file::{MIXER_MAX_BYTES, MIXER_MAX_ITEMS, MixerDocument};
pub use profiles_file::{PROFILES_MAX_BYTES, PROFILES_MAX_ITEMS, ProfilesDocument};

use myxstream_core::toml_doc::{TomlLoadError, TomlWriteError};

/// A write a codec refused. The file on disk is untouched; the caller
/// reports the failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CodecWriteError {
    /// The model breaks a rule its load would enforce, named by the reason
    /// and path the load would report (a profile snapshot over 2 MiB is
    /// `size` at `profiles[i].snapshot`). Nothing changed.
    #[error("the model would fail its load: {0}")]
    Invalid(TomlLoadError),
    /// The document layer refused the edit or the serialisation.
    #[error(transparent)]
    Toml(#[from] TomlWriteError),
    /// An earlier write failed part-way through its in-place edit, so the
    /// document no longer matches any state; reread the file.
    #[error("an earlier write failed part-way; reread the file")]
    Poisoned,
}
