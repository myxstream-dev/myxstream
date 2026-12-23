//! JSON store documents: strict UTF-8 JSON without a BOM, an
//! object root with `schema_version = 1`, typed reads of known members, and
//! unknown members retained by value on every read-modify-write (writers
//! change known members in the loaded document, never rebuild it).
//!
//! Every type or value error is a failed load with a reason; nothing
//! is coerced or defaulted except an absent optional member.

use myxstream_core::values::PackageId;
use myxstream_ipc::codec::{Number, Value, encode_pretty, parse};
use myxstream_store::FailureReason;

/// An object's members, in document order.
pub(crate) type Members = Vec<(String, Value)>;

/// Parses strict JSON whose object root carries the specified schema version.
pub(crate) fn parse_version(bytes: &[u8], version: i64) -> Result<Members, FailureReason> {
    if bytes.starts_with(b"\xEF\xBB\xBF") {
        return Err(FailureReason::Syntax);
    }
    let Ok(Value::Object(members)) = parse(bytes) else {
        return Err(FailureReason::Syntax);
    };
    match get(&members, "schema_version") {
        Some(Value::Number(Number::Int(actual))) if *actual == version => Ok(members),
        _ => Err(FailureReason::Version),
    }
}

/// Encodes a document deterministically: two-space pretty JSON and a final
/// newline.
pub(crate) fn encode(members: &Members) -> Result<Vec<u8>, FailureReason> {
    // clone: the encoder takes a value tree; the document is kept.
    let text = encode_pretty(&Value::Object(members.clone())).map_err(|_| FailureReason::Bounds)?;
    let mut bytes = text.into_bytes();
    bytes.push(b'\n');
    Ok(bytes)
}

/// The member `name`.
pub(crate) fn get<'a>(members: &'a Members, name: &str) -> Option<&'a Value> {
    members
        .iter()
        .find_map(|(key, value)| (key == name).then_some(value))
}

/// Sets `name` in place (keeping its position), or appends it.
pub(crate) fn set(members: &mut Members, name: &str, value: Value) {
    if let Some(slot) = members.iter_mut().find(|(key, _)| key == name) {
        slot.1 = value;
    } else {
        members.push((name.to_owned(), value));
    }
}

/// A JSON string value.
pub(crate) fn string(text: impl Into<String>) -> Value {
    Value::String(text.into())
}

/// A JSON integer value (callers keep values within ±(2^53 − 1)).
pub(crate) fn integer(value: u64) -> Value {
    Value::Number(Number::Int(i64::try_from(value).unwrap_or(i64::MAX)))
}

/// Typed reads of one object's members; every failure is `bounds`.
pub(crate) struct Fields<'a> {
    members: &'a Members,
}

impl<'a> Fields<'a> {
    pub(crate) const fn new(members: &'a Members) -> Self {
        Self { members }
    }

    fn present(&self, name: &str) -> Option<&'a Value> {
        get(self.members, name).filter(|value| !matches!(value, Value::Null))
    }

    pub(crate) fn required(&self, name: &str) -> Result<&'a Value, FailureReason> {
        self.present(name).ok_or(FailureReason::Bounds)
    }

    pub(crate) fn string(&self, name: &str) -> Result<&'a str, FailureReason> {
        match self.required(name)? {
            Value::String(text) => Ok(text),
            _ => Err(FailureReason::Bounds),
        }
    }

    pub(crate) fn package_id(&self, name: &str) -> Result<PackageId, FailureReason> {
        PackageId::new(self.string(name)?).map_err(|_| FailureReason::Bounds)
    }
}

#[cfg(test)]
mod tests;
