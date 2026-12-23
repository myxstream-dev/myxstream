//! Exact built-in action manifests and pure provider-owned validators.

mod error;

pub mod manifests;
pub use manifests::policy;
pub mod validators;

/// The `builtin` action provider: the async handlers (feature `host`).
#[cfg(feature = "host")]
pub mod host;

pub use error::Error;

// Client re-exports: the CLI may depend on this crate but not on
// `myxstream-actions`, so the action types and the
// identities they author are named through here.
pub use manifests::ids;
pub use myxstream_actions::{ActionUuid, Controller, Settings};
