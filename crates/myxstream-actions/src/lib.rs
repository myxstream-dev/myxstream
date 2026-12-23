//! Pure action-provider contracts, manifests, settings schemas, events, and capabilities.

mod error;
mod ids;

pub use error::Error;
pub use ids::{
    ActionId, ActionUuid, ContextId, Controller, DeviceId, PluginUuid, ProviderId, Settings,
};

/// Host capability contracts.
pub mod capabilities;

/// Provider input events and output commands.
pub mod events;

/// Action manifest value types.
pub mod manifest;

/// The transport-neutral action provider contract.
pub mod provider;

/// Typed presentation commands of native providers.
pub mod presentation;

/// Settings schema grammar, validation, filtering, and visibility.
pub mod schema;
