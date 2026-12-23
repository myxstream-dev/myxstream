#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]
//! Plugin packages, stores, protocol transport, sessions, and SDK provider.

/// The SDK support inventory and documentation generator.
pub mod capabilities;
/// Owns package archive admission, manifest projection and the inspection
/// report.
pub mod package;

/// Owns the external plugin protocol and session firewall.
pub(crate) mod protocol;

/// Owns the `sdk` action provider: contexts, command routing, settings,
/// Property Inspector sessions and desktop links.
pub mod sdk_provider;

/// Owns one plugin connection: WebSocket codec, firewall and the
/// ordered outbound queue.
pub mod session;

/// Host-minted registration, context, and inspector tokens.
pub mod tokens;

/// Test support: an in-memory SDK peer.
#[cfg(test)]
mod testkit;

/// Owns the installed plugin and settings stores.
pub mod stores;

/// Direct SDK launch arguments and registered transport.
pub mod launch;
