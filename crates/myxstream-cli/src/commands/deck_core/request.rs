//! Building deck requests from command-line values.
//!
//! The leaves describe each request as a JSON object
//! and turn it into the method's typed params DTO with [`params`]: the object
//! is admitted exactly as deckd admits it (`myxstream-ipc` `admit`, then the
//! DTO decode; admission is decoding). Values the CLI passes through unchecked (an out-of-range
//! `percent`, a malformed id, a negative `--revision`, an integer beyond
//! ±(2^53−1)) therefore fail with the very `-32602` error object deckd would
//! answer, without a request the wire could not carry.

use serde_json::Value;

use crate::errors::CliError;
use crate::local::device::device_id;

// The admission helpers are shared by every deck unit (`commands/wire.rs`).
pub(super) use crate::commands::wire::{admit as params, decode, int, object};

/// The `deviceId` of `serial` as a JSON string.
///
/// # Errors
///
/// Only on a defect (see [`device_id`]).
pub(super) fn device(serial: &str) -> Result<Value, CliError> {
    Ok(Value::from(device_id(serial)?.as_str()))
}

/// A required `int` argument of the parse, as JSON.
///
/// # Errors
///
/// `Internal` when the argument is missing (the grammar requires it).
pub(super) fn int_arg(parsed: &crate::arguments::Parsed, dest: &str) -> Result<Value, CliError> {
    parsed
        .int(dest)
        .map(int)
        .ok_or_else(|| CliError::Internal(format!("missing argument {dest}")))
}

/// A required `str` argument of the parse.
///
/// # Errors
///
/// `Internal` when the argument is missing (the grammar requires it).
pub(super) fn str_arg<'a>(
    parsed: &'a crate::arguments::Parsed,
    dest: &str,
) -> Result<&'a str, CliError> {
    parsed
        .str(dest)
        .ok_or_else(|| CliError::Internal(format!("missing argument {dest}")))
}

#[cfg(test)]
mod tests;
