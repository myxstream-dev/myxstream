//! Request admission for the `deck package` leaves.
//!
//! A leaf writes its request as a JSON object, the member list with
//! the user's accepted values, and [`admit`] turns it into the method's
//! `myxstream-ipc` params DTO with **the daemon's own request decoding**
//! (`codec::admit` and `Request::params`). A value the wire
//! refuses (a malformed digest, an over-long id, a path over 4096 bytes …)
//! is therefore not sent: the leaf fails with exactly the `-32602
//! invalid_params` error deckd would have answered, `data.path` and
//! `data.reason` included, rendered as a daemon error, exit 1. Admission runs after
//! connecting, so a daemon that is down still wins (exit 3). Domain refusals
//! come only from deckd. The confirmations are literal `true` (the grammar
//! requires their flags), so destructive leaves require explicit confirmation.
//!
//! The helper itself is shared with the other deck units
//! (`commands/wire.rs`).

// One shared copy for every deck unit (`commands/wire.rs`).
pub(super) use crate::commands::wire::{admit, object};

#[cfg(test)]
mod tests;
