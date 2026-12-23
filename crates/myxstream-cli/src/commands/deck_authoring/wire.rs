//! Request building for the deck authoring leaves.
//!
//! A leaf writes its request as a JSON object (the method's member list, with
//! the user's values as given) and [`admit`] turns it into the method's typed
//! params DTO with **the daemon's own decoder** (`myxstream-ipc` admission,
//! params decoding). A value the wire refuses (a sleep of 7 minutes, an
//! unknown `op`, a path over 4096 bytes …) therefore fails with exactly the
//! `-32602 invalid_params` error deckd would answer, `data.path` and
//! `data.reason` included, rendered as a daemon error and exit 1; nothing is
//! sent. Requests are admitted locally by the same typed DTOs.

use serde_json::Value;

use super::Context;
use crate::errors::CliError;
use crate::local::paths::Access;

// The admission helpers are shared by every deck unit (`commands/wire.rs`).
pub(super) use crate::commands::wire::{admit, int, object, path_value};

/// The required `int` option or positional `dest` of the parsed leaf.
///
/// # Errors
///
/// `Internal` when the grammar did not provide it (a tree defect).
pub(super) fn required_int(context: &Context<'_>, dest: &str) -> Result<Value, CliError> {
    context
        .parsed
        .int(dest)
        .map(int)
        .ok_or_else(|| CliError::Internal(format!("missing argument {dest}")))
}

/// The required `str` positional or option `dest` of the parsed leaf.
///
/// # Errors
///
/// `Internal` when the grammar did not provide it (a tree defect).
pub(super) fn required_str<'a>(context: &'a Context<'_>, dest: &str) -> Result<&'a str, CliError> {
    context
        .parsed
        .str(dest)
        .ok_or_else(|| CliError::Internal(format!("missing argument {dest}")))
}

/// The path argument `dest` as the `ClientPath` text the CLI sends.
///
/// # Errors
///
/// As [`required_str`] and [`path_value`].
pub(super) async fn path(
    context: &Context<'_>,
    dest: &str,
    access: Access,
) -> Result<Value, CliError> {
    let raw = required_str(context, dest)?;
    path_value(raw, access, context).await
}
