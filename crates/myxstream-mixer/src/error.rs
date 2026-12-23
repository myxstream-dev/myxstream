//! Mixer errors.

/// A mixer validation, mutation, or adapter failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// A model limit would be exceeded.
    #[error("{kind} limit of {limit} would be exceeded")]
    Limit { kind: &'static str, limit: usize },
    /// An identifier or referenced object was invalid.
    #[error("invalid {field}: {message}")]
    Invalid {
        field: &'static str,
        message: String,
    },
    /// A requested domain object was absent.
    #[error("unknown {kind}: {id}")]
    Unknown { kind: &'static str, id: String },
    /// A uniqueness rule was violated.
    #[error("{kind} is already assigned: {id}")]
    Conflict { kind: &'static str, id: String },
    /// An adapter failed while carrying out a typed backend operation.
    #[error("audio backend failed: {0}")]
    Backend(String),
    /// The `PipeWire` core connection could not be made or was lost; the daemon
    /// stops cleanly and exits with status 6.
    #[error("PipeWire core unavailable: {0}")]
    CoreUnavailable(String),
}
