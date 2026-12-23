//! The diagnostics DTO gate shared by `myxstream diagnostics show|export`
//! and the GUI's **Export diagnostics…**: one gate, never copied.

use serde::Serialize;
use serde_json::Value;

const PROHIBITED: &[&str] = &[
    "argv",
    "commandline",
    "image",
    "payload",
    "serial",
    "settings",
    "token",
    "windowtitle",
];

/// Why a daemon's diagnostics DTO failed the gate.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum GateError {
    /// Not a schema-1 envelope of the expected component with an object
    /// `state`.
    #[error("invalid diagnostics response")]
    Invalid,
    /// A member name contains a prohibited fragment, or a number is not
    /// finite.
    #[error("unsafe diagnostics response")]
    Unsafe,
}

/// Serializes and validates one daemon diagnostics DTO. The envelope must
/// be schema 1 for `expected_component`, contain an object `state`, use only
/// JSON data with finite numbers, and contain no forbidden member-name
/// fragment at any depth.
///
/// # Errors
///
/// [`GateError::Invalid`] for a wrong envelope, [`GateError::Unsafe`] for a
/// prohibited member name or a non-finite number.
pub fn gate<T: Serialize>(dto: &T, expected_component: &str) -> Result<Value, GateError> {
    let value = serde_json::to_value(dto).map_err(|_| GateError::Invalid)?;
    let object = value.as_object().ok_or(GateError::Invalid)?;
    if object.get("schemaVersion").and_then(Value::as_u64) != Some(1)
        || object.get("component").and_then(Value::as_str) != Some(expected_component)
        || !object.get("state").is_some_and(Value::is_object)
    {
        return Err(GateError::Invalid);
    }
    if unsafe_value(&value) {
        return Err(GateError::Unsafe);
    }
    Ok(value)
}

fn unsafe_value(value: &Value) -> bool {
    match value {
        Value::Object(members) => members.iter().any(|(key, child)| {
            let folded = key.to_lowercase();
            PROHIBITED.iter().any(|fragment| folded.contains(fragment)) || unsafe_value(child)
        }),
        Value::Array(items) => items.iter().any(unsafe_value),
        Value::Number(number) => number.as_f64().is_none_or(|value| !value.is_finite()),
        Value::Null | Value::Bool(_) | Value::String(_) => false,
    }
}

#[cfg(test)]
mod tests;
