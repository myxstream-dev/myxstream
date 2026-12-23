//! Crate-boundary failures from pure core rules.

/// A pure core operation failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// A stable identity was requested without any parts.
    #[error("invalid identity")]
    EmptyParts,
    /// An internal JSON value could not be encoded.
    #[error("internal JSON encoding failed: {0}")]
    Json(#[from] serde_json::Error),
    /// An internal JSON value exceeds the supported nesting bound.
    #[error("JSON nesting exceeds maximum depth {maximum}")]
    NestingTooDeep {
        /// Greatest accepted child depth, where the root is depth zero.
        maximum: usize,
    },
    /// Timestamp text was not accepted as RFC 3339.
    #[error("invalid timestamp: {0}")]
    TimestampParse(#[source] time::error::Parse),
    /// A timestamp value cannot be represented as RFC 3339.
    #[error("timestamp cannot be formatted as RFC 3339: {0}")]
    TimestampFormat(#[source] time::error::Format),
}
