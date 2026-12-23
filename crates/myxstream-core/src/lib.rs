//! Pure shared rules, identifiers, limits, secrets, skin tokens, and timestamps.

mod error;

pub use error::Error;

/// Owns physical front-face geometry for every supported deck model.
pub mod deck_geometry;

/// Owns identifier validation and normalisation.
pub mod ids;

/// Owns the configurable strict JSON parser and ordered value tree.
pub mod json;

/// Owns product-wide pure limits.
pub mod limits;

/// Owns the pure launch-shim proof protocol state machine.
pub mod launch_protocol;

/// Owns the product abort-on-panic hook.
pub mod panic;

/// Owns the shared diagnostics envelope/redaction gate.
pub mod diagnostics;

/// Owns the frozen Unicode 16.0.0 Normalization Form C check.
pub mod nfc;

/// Owns distribution prerequisite table types.
pub mod prereqs;

/// Owns the deckd/GUI unconfigured-wash timing contract.
pub mod pulse;

/// Owns redacted secret value types.
pub mod secret;

/// Owns skin tokens and their pure mapping seam.
pub mod skin;

/// Owns the RFC 3339 timestamp value type.
pub mod timestamp;

/// Owns bounded, syntax-preserving TOML store documents.
pub mod toml_doc;

/// Owns the shared value types (ids, digests, assets, colours).
pub mod values;

/// Owns pure XDG root rules over explicit environment, home, and uid inputs.
pub mod roots;

/// Owns build-time installation path constants.
pub mod install_paths;
