//! Request building shared by the deck leaves. One copy for all deck leaves.
//!
//! A leaf writes its request as a JSON object (the member list with
//! the user's values as given) and [`admit`] turns it into the method's
//! typed params DTO with **the daemon's own request decoding**
//! (`myxstream-ipc` `codec::admit`, then `Request::params`). A value the wire refuses (an
//! out-of-range number, an over-long id, an unknown enum member, a path over
//! 4096 bytes …) is therefore not sent: the leaf fails with exactly the
//! error object deckd would answer (`-32602` with `data.path` and
//! `data.reason`; `-32700` for a number literal beyond binary64), rendered
//! as a daemon error, exit 1. Admission runs after connecting, so a daemon that is
//! down still wins (exit 3); domain refusals come only from the daemon.

use myxstream_ipc::client::Method;
use myxstream_ipc::codec::admit as admit_frame;
use myxstream_ipc::error::ToRpc as _;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::Context;
use crate::errors::CliError;
use crate::local::paths::{Access, client_path_text};
use crate::number_syntax::DecimalInteger;

/// `M`'s params DTO for `params`, decoded as the daemon decodes a request.
///
/// # Errors
///
/// The daemon's own error object when the wire refuses a value;
/// `Internal` when the JSON cannot be framed (a bug).
pub(crate) fn admit<M: Method>(params: Map<String, Value>) -> Result<M::Params, CliError>
where
    M::Params: DeserializeOwned,
{
    decode::<M::Params>(M::NAME, params)
}

/// Decodes `params` into `T` as the `params` of a request for `method`, for
/// checks that apply the wire's shape rules to part of a request.
///
/// # Errors
///
/// As [`admit`].
pub(crate) fn decode<T: DeserializeOwned>(
    method: &str,
    params: Map<String, Value>,
) -> Result<T, CliError> {
    let mut frame = Map::new();
    frame.insert(String::from("jsonrpc"), Value::from("2.0"));
    frame.insert(String::from("id"), Value::from(1));
    frame.insert(String::from("method"), Value::from(method));
    frame.insert(String::from("params"), Value::Object(params));
    let bytes = serde_json::to_vec(&frame)
        .map_err(|error| CliError::Internal(format!("request framing: {error}")))?;
    let request = admit_frame(&bytes, |_| true).map_err(|rejection| {
        // The CLI reports the daemon's own answer to this request.
        // clone: the rejection owns the error object and only lends it.
        CliError::Daemon(rejection.error().clone())
    })?;
    request
        .params::<T>()
        .map_err(|error| CliError::Daemon(error.to_rpc()))
}

/// A JSON object of `members`, in order.
pub(crate) fn object<const N: usize>(members: [(&str, Value); N]) -> Map<String, Value> {
    members
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect()
}

/// A decimal integer argument as a JSON number, exactly, even beyond 64 bits
/// (admission then refuses it as the daemon would).
pub(crate) fn int(value: &DecimalInteger) -> Value {
    value
        .as_str()
        .parse::<serde_json::Number>()
        .map_or(Value::Null, Value::Number)
}

/// `raw` resolved to an absolute path, as a JSON string. Canonicalising touches
/// the file system, so it runs off the async thread.
///
/// # Errors
///
/// `myxstream: The path is not valid UTF-8.` for a path that is not UTF-8
/// (nothing is sent); `Internal` when the blocking task fails.
pub(crate) async fn path_value(
    raw: &str,
    access: Access,
    context: &Context<'_>,
) -> Result<Value, CliError> {
    let raw = raw.to_owned();
    // clone: the blocking task owns its inputs.
    let home = context.env.home.clone();
    // clone: likewise.
    let cwd = context.env.cwd.clone();
    // clone: likewise.
    let non_utf8 = context.env.non_utf8_args.clone();
    let resolved = tokio::task::spawn_blocking(move || {
        client_path_text(&raw, access, &home, cwd.as_deref(), &non_utf8)
    })
    .await
    .map_err(|error| CliError::Internal(format!("path resolution: {error}")))??;
    Ok(Value::from(resolved))
}
