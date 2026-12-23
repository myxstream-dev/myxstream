//! The Stream Deck SDK and OpenAction API protocol: the WebSocket
//! codec over the plugin's pipe pair, the bounded JSON parser, typed
//! inbound commands and outbound events, and the per-session firewall.
//!
//! Host policy uses wire-transparent verdicts. Only a failed
//! registration or a connection-level frame error ends a session.
//!
//! Ordinary strings and keys are capped at 32 Ki characters. SDK picture
//! fields may carry up to 8 MiB of picture data within the message ceiling.

pub(crate) mod firewall;
pub(crate) mod inbound;
pub(crate) mod info_colors;
pub(crate) mod json;
pub(crate) mod limits;
pub(crate) mod outbound;
pub(crate) mod ws;

#[cfg(test)]
pub(crate) mod tests;
