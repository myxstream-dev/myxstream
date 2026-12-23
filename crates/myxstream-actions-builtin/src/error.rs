//! Built-in manifest and validation failures.

/// A built-in action data or settings failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Embedded manifest data could not be decoded or does not satisfy the contract.
    #[error("invalid built-in manifest data: {0}")]
    Manifest(String),
    /// The selected action or controller is not part of the built-in catalogue.
    #[error("unknown built-in action or controller")]
    UnknownAction,
    /// Settings failed the built-in action's provider-owned rules.
    #[error("{0}")]
    Validation(String),
    /// Settings failed a shared schema rule for which this action has a
    /// clearer fixed authoring sentence. Display remains the raw CLI text.
    #[error("{0}")]
    ValidationSentence(String, &'static str),
    /// Settings are structurally valid but still need their required user input.
    #[error("{0}")]
    Unconfigured(String),
    /// A validator needs a caller-supplied catalogue decision.
    #[error("unknown time zone '{0}'")]
    Availability(String),
    /// The built-in provider was started outside a tokio runtime.
    #[error("the built-in provider needs a tokio runtime")]
    Runtime,
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Manifest(error.to_string())
    }
}

impl From<myxstream_actions::Error> for Error {
    fn from(error: myxstream_actions::Error) -> Self {
        Self::Manifest(error.to_string())
    }
}
