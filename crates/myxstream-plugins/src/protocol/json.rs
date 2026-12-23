//! Plugin-protocol preset for the shared Tier 0 strict JSON parser.
//!
//! The preset counts depth as follows: the root is level
//! one, every child value (including a scalar) is one level deeper, and
//! level 33 is refused. It also limits a message to
//! at most 2,048 containers and 32K-character strings, with 8 MiB allowed
//! for picture data URLs. The top-level value must be an object.

use myxstream_core::json::{
    DepthRule, Limits, NumberPolicy, ParseError, RootRule, UnsafeIntegerPolicy, parse_with,
};
use myxstream_ipc::codec::{Number, Value};

use super::limits::{
    MAX_IMAGE_DATA_URI_BYTES, MAX_JSON_CONTAINERS, MAX_JSON_DEPTH, MAX_JSON_STRING_CHARS,
};

const LIMITS: Limits = Limits {
    // The WebSocket layer bounds the envelope. This preset also measures
    // picture strings independently of envelope overhead.
    max_bytes: usize::MAX,
    max_depth: MAX_JSON_DEPTH,
    depth_rule: DepthRule::Values,
    max_containers: MAX_JSON_CONTAINERS,
    max_string_chars: MAX_JSON_STRING_CHARS,
    max_data_string_bytes: Some(MAX_IMAGE_DATA_URI_BYTES),
    root: RootRule::Object,
    numbers: NumberPolicy {
        // Arbitrary-size integers are accepted and flagged. The firewall later drops
        // values outside the encoder's safe integer range.
        unsafe_integers: UnsafeIntegerPolicy::Flag,
    },
    // Depth, container, and string bounds already cap retained parser heap;
    // the transport applies the message cap before production calls.
    max_heap_bytes: usize::MAX,
};

/// Why a message is not admissible JSON. Every variant is a dropped,
/// counted message, never fatal.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum JsonError {
    /// Not one strict JSON text (including a BOM, trailing data, invalid
    /// UTF-8 and invalid escapes).
    #[error("not strict JSON")]
    Syntax,
    /// An object repeats a member name.
    #[error("duplicate member name")]
    DuplicateMember,
    /// A `\u` escape is an unpaired UTF-16 surrogate.
    #[error("unpaired surrogate escape")]
    UnpairedSurrogate,
    /// A number literal overflows binary64.
    #[error("non-finite number")]
    NonFinite,
    /// A value deeper than [`MAX_JSON_DEPTH`].
    #[error("nesting limit exceeded")]
    TooDeep,
    /// More than [`MAX_JSON_CONTAINERS`] objects and arrays.
    #[error("container limit exceeded")]
    TooManyContainers,
    /// A member name or string value over its limit.
    #[error("string limit exceeded")]
    StringTooLong,
    /// The top-level value is not an object.
    #[error("top-level value is not an object")]
    NotAnObject,
}

impl From<ParseError> for JsonError {
    fn from(error: ParseError) -> Self {
        match error {
            ParseError::DuplicateMember => Self::DuplicateMember,
            ParseError::UnpairedSurrogate => Self::UnpairedSurrogate,
            ParseError::NumberOverflow => Self::NonFinite,
            ParseError::TooDeep => Self::TooDeep,
            ParseError::TooManyContainers => Self::TooManyContainers,
            ParseError::StringTooLong => Self::StringTooLong,
            ParseError::NotAnObject => Self::NotAnObject,
            _ => Self::Syntax,
        }
    }
}

/// Parses one plugin or Property Inspector message under [`LIMITS`].
///
/// # Errors
///
/// Returns the first limit or grammar rule the text breaks.
pub(crate) fn parse_message(text: &str) -> Result<Value, JsonError> {
    let value = parse_with(text.as_bytes(), LIMITS).map_err(JsonError::from)?;
    let Value::Object(fields) = &value else {
        return Err(JsonError::NotAnObject);
    };
    let member = super::inbound::member;
    let event = match member(fields, "event") {
        Some(Value::String(event)) => event.as_str(),
        _ => "",
    };
    for (key, item) in fields {
        if key == "payload"
            && let Value::Object(payload) = item
        {
            for (key, item) in payload {
                match (event, key.as_str(), item) {
                    ("setImage", "image", _) | ("setFeedback", _, Value::String(_)) => {
                        check_string(item, true)?;
                    }
                    ("setFeedback", _, Value::Object(fields)) => {
                        for (key, item) in fields {
                            check_string(item, key == "value")?;
                        }
                    }
                    _ => check_string(item, false)?,
                }
            }
        } else {
            check_string(item, false)?;
        }
    }
    Ok(value)
}

fn check_string(value: &Value, picture: bool) -> Result<(), JsonError> {
    match value {
        Value::String(text) if text.len() > MAX_JSON_STRING_CHARS => {
            if !(picture && crate::sdk_provider::display::is_image_data_uri(text))
                && text.chars().count() > MAX_JSON_STRING_CHARS
            {
                return Err(JsonError::StringTooLong);
            }
        }
        Value::Array(items) => {
            for item in items {
                check_string(item, false)?;
            }
        }
        Value::Object(fields) => {
            for (_, item) in fields {
                check_string(item, false)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Whether `text` is a data URI (case-insensitive scheme, RFC 2397).
pub(crate) fn is_data_uri(text: &str) -> bool {
    text.get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
}

/// The member-name prefix `myxstream-ipc`'s encoder refuses.
const SERDE_JSON_PRIVATE: &str = "$serde_json::private::";

/// Whether the host's encoder cannot write `value`: an integer literal
/// outside `±(2^53 − 1)` (W4) or a `serde_json` private member name anywhere.
pub(crate) fn is_unencodable(value: &Value) -> bool {
    match value {
        Value::Number(Number::UnsafeInt) => true,
        Value::Array(items) => items.iter().any(is_unencodable),
        Value::Object(members) => has_unencodable_members(members),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => false,
    }
}

pub(crate) fn has_unencodable_members(members: &[(String, Value)]) -> bool {
    members
        .iter()
        .any(|(name, item)| name.starts_with(SERDE_JSON_PRIVATE) || is_unencodable(item))
}

#[cfg(test)]
mod tests;
