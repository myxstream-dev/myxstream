//! The plain value rules and generic row layout.

use std::io::Write as _;

use myxstream_ipc::client::sanitise_for_display;
use serde::{Serialize, Serializer};

/// An ordered JSON value prepared for terminal display.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PlainValue {
    Null,
    Bool(bool),
    Int(i64),
    Unsigned(u64),
    Float(f64),
    Str(String),
    List(Vec<PlainValue>),
    Dict(Vec<(String, PlainValue)>),
}

impl PlainValue {
    /// A daemon-sourced JSON value, with every string
    /// (member names included) sanitised for display.
    pub(crate) fn from_daemon_json(value: &serde_json::Value) -> Self {
        match value {
            serde_json::Value::Null => Self::Null,
            serde_json::Value::Bool(flag) => Self::Bool(*flag),
            serde_json::Value::Number(number) => number_value(number),
            serde_json::Value::String(text) => Self::Str(sanitise_for_display(text).into_owned()),
            serde_json::Value::Array(items) => {
                Self::List(items.iter().map(Self::from_daemon_json).collect())
            }
            serde_json::Value::Object(members) => Self::Dict(
                members
                    .iter()
                    .map(|(key, value)| {
                        (
                            sanitise_for_display(key).into_owned(),
                            Self::from_daemon_json(value),
                        )
                    })
                    .collect(),
            ),
        }
    }

    /// A decoded daemon DTO prepared for plain output.
    ///
    /// # Errors
    ///
    /// When the DTO does not serialize (a bug: decoded DTOs always do).
    pub(crate) fn from_daemon_dto<T: Serialize + ?Sized>(dto: &T) -> Result<Self, String> {
        serde_json::to_value(dto)
            .map(|value| Self::from_daemon_json(&value))
            .map_err(|error| error.to_string())
    }

    /// The member `name` of an object.
    pub(crate) fn get(&self, name: &str) -> Option<&Self> {
        match self {
            Self::Dict(members) => members
                .iter()
                .find_map(|(key, value)| (key == name).then_some(value)),
            _ => None,
        }
    }

    /// Whether a value takes precedence over a named renderer's fallback.
    pub(crate) fn is_truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(flag) => *flag,
            Self::Int(value) => *value != 0,
            Self::Unsigned(value) => *value != 0,
            Self::Float(value) => *value != 0.0,
            Self::Str(text) => !text.is_empty(),
            Self::List(items) => !items.is_empty(),
            Self::Dict(members) => !members.is_empty(),
        }
    }

    /// Format one plain value.
    pub(crate) fn display(&self) -> String {
        let mut output = Vec::new();
        self.write_value(&mut output);
        String::from_utf8(output).unwrap_or_default()
    }

    fn write_value(&self, output: &mut Vec<u8>) {
        match self {
            Self::Null => {}
            Self::Bool(true) => output.extend_from_slice(b"true"),
            Self::Bool(false) => output.extend_from_slice(b"false"),
            Self::Int(value) => {
                let _ = write!(output, "{value}");
            }
            Self::Unsigned(value) => {
                let _ = write!(output, "{value}");
            }
            Self::Float(value) => {
                let _ = write!(output, "{value}");
            }
            Self::Str(text) => output.extend_from_slice(text.as_bytes()),
            Self::List(_) | Self::Dict(_) => {
                let start = output.len();
                let mut json =
                    serde_json::Serializer::with_formatter(&mut *output, DecimalFormatter);
                if self.serialize(&mut json).is_err() {
                    output.truncate(start);
                }
            }
        }
    }
}

impl Serialize for PlainValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(flag) => serializer.serialize_bool(*flag),
            Self::Int(value) => serializer.serialize_i64(*value),
            Self::Unsigned(value) => serializer.serialize_u64(*value),
            Self::Float(value) => serializer.serialize_f64(*value),
            Self::Str(text) => serializer.serialize_str(text),
            Self::List(items) => items.serialize(serializer),
            Self::Dict(members) => {
                serializer.collect_map(members.iter().map(|(key, value)| (key, value)))
            }
        }
    }
}

/// Compact JSON uses the same positional decimals as standalone values.
struct DecimalFormatter;

impl serde_json::ser::Formatter for DecimalFormatter {
    fn write_f64<W: std::io::Write + ?Sized>(
        &mut self,
        writer: &mut W,
        value: f64,
    ) -> std::io::Result<()> {
        write!(writer, "{value}")
    }
}

fn number_value(number: &serde_json::Number) -> PlainValue {
    if let Some(value) = number.as_i64() {
        PlainValue::Int(value)
    } else if let Some(value) = number.as_u64() {
        PlainValue::Unsigned(value)
    } else if let Some(value) = number.as_f64() {
        PlainValue::Float(value)
    } else {
        // Admitted daemon numbers are finite. Retain other literals for display.
        PlainValue::Str(number.to_string())
    }
}

/// - a list: one line per item; an object item becomes `key=value` pairs joined
///   by two spaces, any other item as a value; an empty list is `""`;
/// - an object: one `key: value` line per member;
/// - anything else: a single value.
///
/// Daemon strings
/// were sanitised when the [`PlainValue`] was built.
pub(crate) fn render_generic(value: &PlainValue) -> String {
    let mut output = Vec::new();
    match value {
        PlainValue::List(items) => {
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    output.push(b'\n');
                }
                match item {
                    PlainValue::Dict(members) => write_members(&mut output, members, b"  ", b"="),
                    other => other.write_value(&mut output),
                }
            }
        }
        PlainValue::Dict(members) => write_members(&mut output, members, b"\n", b": "),
        other => other.write_value(&mut output),
    }
    String::from_utf8(output).unwrap_or_default()
}

fn write_members(
    output: &mut Vec<u8>,
    members: &[(String, PlainValue)],
    separator: &[u8],
    assignment: &[u8],
) {
    for (index, (key, value)) in members.iter().enumerate() {
        if index != 0 {
            output.extend_from_slice(separator);
        }
        output.extend_from_slice(key.as_bytes());
        output.extend_from_slice(assignment);
        value.write_value(output);
    }
}

#[cfg(test)]
mod tests;
