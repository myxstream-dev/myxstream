//! Pure deck authoring, context, device, gesture, and external-interchange models.

/// Unicode default case folding on frozen Unicode 16.0.0 data (shared
/// with the plugin package admission's case-fold collision check).
pub mod casefold;
mod error;

pub use error::{ContainerViolation, Error};

/// Pure draft authoring operations.
pub mod authoring;
/// Pure codecs of deckd's stores.
pub mod codec;

/// Container, gesture, and dial-bank validation.
pub mod containers;
/// Context rule evaluation.
pub mod context;
/// Device descriptor registry.
pub mod device;
/// Generated ids: exactly 32 characters.
pub mod ids;
/// Interchange member layouts as pure data.
pub mod interchange;
