//! Crate-boundary failures for action contracts.

/// An action manifest, schema, provider, or host capability operation failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// A manifest is structurally invalid.
    #[error("invalid action manifest: {0}")]
    Manifest(String),
    /// A settings schema is structurally invalid.
    #[error("invalid settings schema: {0}")]
    Schema(String),
    /// Stored settings do not satisfy their schema.
    #[error("invalid settings: {0}")]
    Validation(String),
    /// Stored settings do not satisfy their schema and the provider supplies
    /// a fixed authoring sentence which deliberately differs from the raw
    /// CLI-compatible rule.
    #[error("invalid settings: {raw}")]
    ValidationSentence {
        /// The stable raw validator rule.
        raw: String,
        /// The fixed authoring sentence.
        sentence: &'static str,
    },
    /// A schema value is well-formed but unavailable from the host.
    #[error("unavailable setting value: {0}")]
    Availability(String),
    /// Stored settings are valid but still need required user input.
    #[error("unconfigured settings: {0}")]
    Unconfigured(String),
    /// An action provider refused or could not process an operation.
    #[error("action provider failed: {0}")]
    Provider(String),
    /// A named host capability refused or could not process an operation.
    #[error("host capability {capability} failed: {message}")]
    Capability {
        /// The capability service name.
        capability: &'static str,
        /// Provider-safe context without credentials.
        message: String,
    },
}
