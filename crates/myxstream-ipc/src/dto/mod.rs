//! Typed request, reply and notification DTOs (admission is decoding).
//!
//! One module per owner: [`system`] holds the core DTOs
//! every daemon and client shares (the `system.*` built-ins, the topic
//! allow-list contract, `IpcCounters`); [`audio`] holds audiod's; [`deck`]
//! holds deckd's core and the deckd topic allow-list;
//! [`plugin`] holds deckd's plugin wire;
//! [`inspector_channel`] holds the GUI ↔ inspector helper channel's message
//! set, which is not a daemon wire. Clients
//! and daemons use the same types with the same bounds; each daemon's
//! `wire.rs` converts between these and its domain types.

pub mod audio;
pub mod deck;
pub mod inspector_channel;
pub mod plugin;
pub mod system;

#[cfg(test)]
mod scan;
#[cfg(test)]
mod test_support;
