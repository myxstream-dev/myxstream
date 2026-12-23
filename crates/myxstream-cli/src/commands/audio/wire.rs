//! Request params for the audio leaves (requests are admitted locally by the
//! same typed DTOs; admission is decoding).
//!
//! A leaf states the members its request names, in that order, as a
//! JSON object ([`serde_json::Value`]). [`send`] admits them through the
//! shared [`crate::commands::wire::admit`] (the daemon's own request
//! decoding) and calls the method with the typed params DTO. A value the
//! wire refuses is not sent: the leaf fails with the `-32602` audiod would
//! answer, exit 1. Admitted values go out canonical (trimmed names, a
//! normalised application key). Domain refusals come only from
//! audiod.

use myxstream_ipc::client::{Daemon, Method, Reason as Unavailable};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::commands::wire::admit;
use crate::connect::Link;
use crate::errors::CliError;

/// Admits the params `raw` (a JSON object), sends `M` and waits for its
/// decoded result.
///
/// # Errors
///
/// The local `-32602` of a refused value, or the error class of the call's
/// failure ([`Link::call`]).
pub(super) async fn send<M: Method>(link: &Link, raw: Value) -> Result<M::Result, CliError>
where
    M::Params: DeserializeOwned,
{
    let Value::Object(members) = raw else {
        return Err(CliError::Internal(format!(
            "{} params are not an object",
            M::NAME
        )));
    };
    let params = admit::<M>(members)?;
    link.call::<M>(&params).await
}

/// `DaemonUnavailable(InvalidReply)` on the audio link: a reply that decoded
/// but breaks its method's invariants.
pub(super) const fn invalid_reply() -> CliError {
    CliError::Unavailable {
        daemon: Daemon::Audio,
        reason: Unavailable::InvalidReply,
    }
}

/// Rounds a finite float half to even to the JSON integer it encodes to.
/// The integer is unbounded, so a huge value keeps all its digits, and
/// admission refuses it (`out_of_range`).
///
/// # Errors
///
/// Only for a non-finite input, which `to_float` already refuses.
pub(super) fn round_to_json_integer(value: f64) -> Result<Value, CliError> {
    let rounded = crate::number_syntax::round_half_even(value);
    // JSON integers encode either sign of zero as `0`.
    let rounded = if rounded == 0.0 { 0.0 } else { rounded };
    serde_json::from_str(&format!("{rounded:.0}"))
        .map_err(|error| CliError::Internal(format!("could not round {value}: {error}")))
}

#[cfg(test)]
mod tests;
