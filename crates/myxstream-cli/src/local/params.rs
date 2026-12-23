//! Draft parameter input for `deck draft edit` and `deck live
//! edit` (`--params TEXT` / `--params-file PATH`).

use std::fs::{File, OpenOptions};
use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;

use serde_json::{Map, Value};

use crate::errors::CliError;

/// The 1 MiB bound of the parameter text or file.
pub(crate) const MAX_PARAMS_BYTES: usize = 1024 * 1024;
/// The largest integer the wire carries.
const MAX_SAFE_INTEGER: i128 = 9_007_199_254_740_991;

const TOO_LARGE: &str = "draft parameters exceed the 1 MiB limit";
const NOT_AN_OBJECT: &str = "draft parameters must be one valid UTF-8 JSON object";
const BAD_FILE: &str = "draft parameter file must be a readable regular non-symlink file";
const UNREADABLE: &str = "draft parameter file could not be read";

fn local(text: &str) -> CliError {
    CliError::Local(text.to_owned())
}

/// The parameter object from `--params TEXT`.
///
/// # Errors
///
/// The fixed texts (`myxstream: …`, exit 1).
pub(crate) fn from_text(text: &str) -> Result<Map<String, Value>, CliError> {
    if text.len() > MAX_PARAMS_BYTES {
        return Err(local(TOO_LARGE));
    }
    parse_object(text.as_bytes())
}

/// The parameter object from `--params-file PATH`: opened without following
/// a final symlink and without blocking, must be a regular file of at most
/// 1 MiB. The path is not `~`-expanded.
///
/// # Errors
///
/// The fixed texts (`myxstream: …`, exit 1).
pub(crate) fn from_file(path: &str) -> Result<Map<String, Value>, CliError> {
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let file: File = OpenOptions::new()
        .read(true)
        .custom_flags(i32::try_from(flags.bits()).unwrap_or(0))
        .open(path)
        .map_err(|_| local(BAD_FILE))?;
    let meta = file.metadata().map_err(|_| local(BAD_FILE))?;
    if !meta.is_file() {
        return Err(local(BAD_FILE));
    }
    if usize::try_from(meta.len()).map_or(true, |size| size > MAX_PARAMS_BYTES) {
        return Err(local(TOO_LARGE));
    }
    let mut bytes = Vec::new();
    file.take(u64::try_from(MAX_PARAMS_BYTES + 1).unwrap_or(u64::MAX))
        .read_to_end(&mut bytes)
        .map_err(|_| local(UNREADABLE))?;
    if bytes.len() > MAX_PARAMS_BYTES {
        return Err(local(TOO_LARGE));
    }
    parse_object(&bytes)
}

/// One UTF-8 JSON object, duplicate members keeping the last value (as
/// `json.loads`); `NaN`/`Infinity`, numbers that overflow to a non-finite
/// value and integers outside ±(2^53−1) are refused.
fn parse_object(bytes: &[u8]) -> Result<Map<String, Value>, CliError> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| CliError::InvalidValue(NOT_AN_OBJECT.to_owned()))?;
    let value: Value =
        serde_json::from_str(text).map_err(|_| CliError::InvalidValue(NOT_AN_OBJECT.to_owned()))?;
    if !numbers_are_wire_safe(&value) {
        return Err(CliError::InvalidValue(NOT_AN_OBJECT.to_owned()));
    }
    match value {
        Value::Object(members) => Ok(members),
        _ => Err(CliError::InvalidValue(NOT_AN_OBJECT.to_owned())),
    }
}

/// Whether every number is finite, and every integer literal within the
/// wire's safe range.
fn numbers_are_wire_safe(value: &Value) -> bool {
    match value {
        Value::Number(number) => {
            let literal = number.to_string();
            if literal.contains(['.', 'e', 'E']) {
                literal.parse::<f64>().is_ok_and(f64::is_finite)
            } else {
                literal
                    .parse::<i128>()
                    .is_ok_and(|integer| integer.abs() <= MAX_SAFE_INTEGER)
            }
        }
        Value::Array(items) => items.iter().all(numbers_are_wire_safe),
        Value::Object(members) => members.values().all(numbers_are_wire_safe),
        Value::Null | Value::Bool(_) | Value::String(_) => true,
    }
}

#[cfg(test)]
mod tests;
