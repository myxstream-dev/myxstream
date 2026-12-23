//! `JsonObject`: opaque provider JSON
//! (control and gesture `settings`, Property Inspector `info` and
//! `actionInfo`, compatibility-vector settings).
//!
//! The content is held on the codec's own value tree, never on
//! `serde_json::Value`, so integer and float literals keep their class
//! and the codec's encoder measures the bound. Conversions to and from
//! `serde_json::Value` exist for the store and plugin hosts.
//!
//! **Rules**, applied by decoding (from the codec or any other
//! deserializer) and by every constructor:
//! - a JSON object with string member names; a repeated name is
//!   `duplicate`; a name starting with `$serde_json::private::` is
//!   `bad_format`, except `serde_json`'s own number form below;
//! - finite numbers only, every integer within `±(2^53 − 1)`
//!   (`out_of_range`);
//! - at most [`MAX_JSON_OBJECT_DEPTH`] levels, counted as the plugin
//!   protocol counts them: the object is level 1 and every
//!   value inside, scalar or container, is one level deeper than its
//!   container; a value past level 32 is `too_deep`, at its path;
//! - at most `MAX_BYTES` bytes of compact UTF-8 as this crate encodes it,
//!   16 KiB unless a DTO declares a tighter bound (`too_long`, reported at
//!   the object's own path). The budget runs while decoding:
//!   once it is spent the rest of the input is skipped, not decoded or
//!   kept.
//!
//! **`serde_json` in this workspace** has `arbitrary_precision`: it hands a
//! float (and an integer outside 64 bits) over as a one-member map
//! `{"$serde_json::private::Number": "<literal>"}`. That exact form is read
//! as a number, checked with the codec's number grammar and the rules
//! above. The codec refuses the key on the wire (`codec::de`), so wire input
//! cannot use it. Note for the plugins host: through `serde_json` or a
//! `serde_json::Value`, a literal `{"$serde_json::private::Number":"5"}`
//! object is read as the number 5, as `serde_json::Value` itself does.
//!
//! **Measuring point.** Every producer admits provider JSON
//! through this type before storing or forwarding it (plugin `setSettings`,
//! the stores, the GUI), so one encoder measures the 16 KiB bound.
//!
//! Requests carry it opaque to `deny_unknown_fields`: member
//! names inside are provider data, never renamed.

use std::cell::Cell;
use std::fmt;

use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize, Serializer};

use super::ValueError;
use crate::codec::{
    Number, SERDE_JSON_NUMBER, SERDE_JSON_PRIVATE, Value, decode, encoded_len, parse, reject,
    to_vec, to_vec_admitting_serde_numbers,
};
use crate::error::Reason;
use crate::limits::MAX_SAFE_INTEGER;

/// The byte bound of a `JsonObject`: 16 KiB of compact UTF-8.
pub const MAX_JSON_OBJECT_BYTES: usize = 16 * 1_024;

/// The nesting bound of a `JsonObject`: 32 levels.
pub const MAX_JSON_OBJECT_DEPTH: usize = 32;

/// `JsonObject`: an opaque JSON object of at most `MAX_BYTES`
/// compact UTF-8 bytes and [`MAX_JSON_OBJECT_DEPTH`] levels, with finite,
/// numbers in the binary64 safe range. Members keep their input order.
#[derive(Clone, Debug, PartialEq)]
pub struct JsonObject<const MAX_BYTES: usize = MAX_JSON_OBJECT_BYTES> {
    /// Always a [`Value::Object`].
    value: Value,
    /// The compact encoding's length in bytes.
    encoded_len: usize,
}

impl<const MAX_BYTES: usize> JsonObject<MAX_BYTES> {
    const BOUND: () = assert!(MAX_BYTES >= 2, "a JsonObject bound must admit `{{}}`");

    /// `{}`, the config default of every `JsonObject` member.
    #[must_use]
    pub fn empty() -> Self {
        let () = Self::BOUND;
        Self {
            value: Value::Object(Vec::new()),
            encoded_len: 2,
        }
    }

    /// Parses one strict JSON text (no duplicate member
    /// names, no `NaN`) and admits it under the rules above.
    ///
    /// # Errors
    ///
    /// Returns `bad_format` for text that is not strict JSON, `wrong_type`
    /// for a JSON value that is not an object, and otherwise the reason
    /// decoding would report.
    pub fn parse(text: &str) -> Result<Self, ValueError> {
        let value = parse(text.as_bytes()).map_err(|_| ValueError::new(Reason::BadFormat))?;
        decode::<Self>(&value).map_err(|error| ValueError::new(error.reason()))
    }

    /// Encodes `value` with this crate's encoder and admits the result, for
    /// a daemon's `wire.rs` building provider JSON from typed data. A
    /// `serde_json::Value` inside is accepted: its numbers are checked like
    /// any other.
    ///
    /// # Errors
    ///
    /// Returns `bad_format` when `value` does not encode as JSON under the
    /// wire rules (a non-finite float, an unsafe integer, another
    /// `serde_json` private token), and otherwise as [`JsonObject::parse`].
    pub fn from_serialize<T: Serialize + ?Sized>(value: &T) -> Result<Self, ValueError> {
        let encoded = to_vec_admitting_serde_numbers(value)
            .map_err(|_| ValueError::new(Reason::BadFormat))?;
        let text = std::str::from_utf8(&encoded).map_err(|_| ValueError::new(Reason::BadFormat))?;
        Self::parse(text)
    }

    /// The compact JSON text, exactly as this crate encodes it.
    #[must_use]
    pub fn to_json(&self) -> String {
        to_vec(&self.value)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            // Unreachable: an admitted tree always encodes.
            .unwrap_or_else(|| String::from("{}"))
    }

    /// The admitted, ordered codec value for embedding in another envelope.
    #[must_use]
    pub const fn as_value(&self) -> &Value {
        &self.value
    }

    /// Moves the admitted, ordered codec value into another envelope.
    #[must_use]
    pub fn into_value(self) -> Value {
        self.value
    }

    /// The object as a `serde_json::Value` (members in order; integers stay
    /// integers).
    #[must_use]
    pub fn to_serde_value(&self) -> serde_json::Value {
        to_serde(&self.value)
    }

    /// The length of the compact encoding in bytes.
    #[must_use]
    pub const fn encoded_len(&self) -> usize {
        self.encoded_len
    }

    /// Whether the object has no members.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        matches!(&self.value, Value::Object(members) if members.is_empty())
    }
}

impl<const MAX_BYTES: usize> Default for JsonObject<MAX_BYTES> {
    fn default() -> Self {
        Self::empty()
    }
}

impl<const MAX_BYTES: usize> TryFrom<&serde_json::Value> for JsonObject<MAX_BYTES> {
    type Error = ValueError;

    /// Admits a `serde_json::Value` under the rules above.
    fn try_from(value: &serde_json::Value) -> Result<Self, ValueError> {
        if !value.is_object() {
            return Err(ValueError::new(Reason::WrongType));
        }
        Self::deserialize(value).map_err(|error| {
            let message = error.to_string();
            let token = message.split('@').next().unwrap_or_default();
            ValueError::new(Reason::from_token(token).unwrap_or(Reason::BadFormat))
        })
    }
}

/// The `serde_json` form of an admitted tree.
fn to_serde(value: &Value) -> serde_json::Value {
    match value {
        // Admitted floats are finite and an unsafe integer is never
        // admitted, so the `Null` fallbacks are unreachable.
        Value::Null | Value::Number(Number::UnsafeInt) => serde_json::Value::Null,
        Value::Bool(flag) => serde_json::Value::Bool(*flag),
        Value::Number(Number::Int(number)) => serde_json::Value::from(*number),
        Value::Number(Number::Float(number)) => serde_json::Number::from_f64(*number)
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        Value::String(text) => serde_json::Value::String(text.to_owned()),
        Value::Array(items) => serde_json::Value::Array(items.iter().map(to_serde).collect()),
        Value::Object(members) => serde_json::Value::Object(
            members
                .iter()
                .map(|(key, item)| (key.to_owned(), to_serde(item)))
                .collect(),
        ),
    }
}

impl<const MAX_BYTES: usize> Serialize for JsonObject<MAX_BYTES> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.value.serialize(serializer)
    }
}

impl<'de, const MAX_BYTES: usize> Deserialize<'de> for JsonObject<MAX_BYTES> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let () = Self::BOUND;
        let budget = Budget {
            used: Cell::new(0),
            max: MAX_BYTES,
        };
        let value = deserializer.deserialize_map(Node {
            depth: 1,
            budget: &budget,
        })?;
        if budget.exhausted() {
            // Raised here, so the codec reports it at this object's own path,
            // not at the member where the budget ran out.
            return Err(reject(Reason::TooLong));
        }
        if !matches!(value, Value::Object(_)) {
            // serde_json's number form at the top level.
            return Err(reject(Reason::WrongType));
        }
        Ok(Self {
            value,
            encoded_len: budget.used.get(),
        })
    }
}

/// The running compact-encoding size of the value being decoded. Once it
/// passes the bound, every container skips the rest of its input without
/// decoding or keeping it, and the object is refused `too_long` at its own
/// path; so an oversized input costs neither memory nor per-member work.
struct Budget {
    used: Cell<usize>,
    max: usize,
}

impl Budget {
    fn spend(&self, bytes: usize) {
        self.used.set(self.used.get().saturating_add(bytes));
    }

    fn exhausted(&self) -> bool {
        self.used.get() > self.max
    }
}

/// The compact encoding length of a string: quotes, and `serde_json`'s
/// escapes (`\"`, `\\`, the short control escapes, `\u00XX` for the rest
/// of C0). A test checks it against the encoder.
fn encoded_str_len(text: &str) -> usize {
    text.chars().fold(2_usize, |total, character| {
        let width = match character {
            '"' | '\\' | '\u{8}' | '\u{c}' | '\n' | '\r' | '\t' => 2,
            '\u{0}'..='\u{1f}' => 6,
            other => other.len_utf8(),
        };
        total.saturating_add(width)
    })
}

/// The compact encoding length of an admitted number.
fn encoded_number_len(number: Number) -> usize {
    match number {
        Number::Int(value) => {
            let digits = value.unsigned_abs().checked_ilog10().map_or(1, |log| {
                usize::try_from(log).map_or(usize::MAX, |log| log.saturating_add(1))
            });
            digits.saturating_add(usize::from(value < 0))
        }
        Number::Float(value) => encoded_len(&value).unwrap_or(usize::MAX),
        Number::UnsafeInt => usize::MAX,
    }
}

/// Decodes one value at nesting `depth` (the object is level 1), spending
/// its encoded bytes from the shared budget.
#[derive(Clone, Copy)]
struct Node<'b> {
    depth: usize,
    budget: &'b Budget,
}

impl Node<'_> {
    const fn child(self) -> Self {
        Self {
            depth: self.depth.saturating_add(1),
            budget: self.budget,
        }
    }

    /// Admits a value at this level (scalars count too).
    fn enter<E: de::Error>(self) -> Result<(), E> {
        if self.depth > MAX_JSON_OBJECT_DEPTH {
            Err(reject(Reason::TooDeep))
        } else {
            Ok(())
        }
    }

    fn scalar<E: de::Error>(self, value: Value, bytes: usize) -> Result<Value, E> {
        self.enter()?;
        self.budget.spend(bytes);
        Ok(value)
    }

    fn number<E: de::Error>(self, number: Number) -> Result<Value, E> {
        if matches!(number, Number::UnsafeInt) {
            return Err(reject(Reason::OutOfRange));
        }
        self.scalar(Value::Number(number), encoded_number_len(number))
    }

    /// `serde_json`'s `arbitrary_precision` number form: its literal, read
    /// with the codec's number grammar.
    fn serde_number<'de, A: MapAccess<'de>>(self, map: &mut A) -> Result<Value, A::Error> {
        let literal: String = map.next_value()?;
        if map.next_key::<IgnoredAny>()?.is_some() {
            return Err(reject(Reason::BadFormat));
        }
        match parse(literal.trim().as_bytes()) {
            Ok(Value::Number(number)) if literal.trim() == literal => self.number(number),
            Err(crate::codec::ParseError::NumberOverflow) => Err(reject(Reason::OutOfRange)),
            _ => Err(reject(Reason::BadFormat)),
        }
    }
}

impl<'de> DeserializeSeed<'de> for Node<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Node<'_> {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        self.scalar(Value::Null, 4)
    }

    fn visit_none<E: de::Error>(self) -> Result<Value, E> {
        self.scalar(Value::Null, 4)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Value, E> {
        self.scalar(Value::Bool(value), if value { 4 } else { 5 })
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Value, E> {
        if value.unsigned_abs() <= MAX_SAFE_INTEGER {
            self.number(Number::Int(value))
        } else {
            Err(reject(Reason::OutOfRange))
        }
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Value, E> {
        match i64::try_from(value) {
            Ok(value) => self.visit_i64(value),
            Err(_) => Err(reject(Reason::OutOfRange)),
        }
    }

    fn visit_i128<E: de::Error>(self, value: i128) -> Result<Value, E> {
        i64::try_from(value).map_or_else(
            |_| Err(reject(Reason::OutOfRange)),
            |value| self.visit_i64(value),
        )
    }

    fn visit_u128<E: de::Error>(self, value: u128) -> Result<Value, E> {
        u64::try_from(value).map_or_else(
            |_| Err(reject(Reason::OutOfRange)),
            |value| self.visit_u64(value),
        )
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Value, E> {
        if value.is_finite() {
            self.number(Number::Float(value))
        } else {
            Err(reject(Reason::OutOfRange))
        }
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Value, E> {
        self.enter()?;
        self.budget.spend(encoded_str_len(value));
        Ok(Value::String(value.to_owned()))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Value, E> {
        self.enter()?;
        self.budget.spend(encoded_str_len(&value));
        Ok(Value::String(value))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Value, A::Error> {
        self.enter()?;
        self.budget.spend(2);
        let mut items = Vec::new();
        loop {
            if self.budget.exhausted() {
                while sequence.next_element::<IgnoredAny>()?.is_some() {}
                return Ok(Value::Null);
            }
            let Some(item) = sequence.next_element_seed(self.child())? else {
                break;
            };
            if !items.is_empty() {
                self.budget.spend(1);
            }
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        self.enter()?;
        let mut members: Vec<(String, Value)> = Vec::new();
        loop {
            if self.budget.exhausted() {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                return Ok(Value::Null);
            }
            let Some(key) = map.next_key::<String>()? else {
                break;
            };
            if key.starts_with(SERDE_JSON_PRIVATE) {
                if members.is_empty() && key == SERDE_JSON_NUMBER {
                    return self.serde_number(&mut map);
                }
                return Err(reject(Reason::BadFormat));
            }
            // `{` on the first member, `,` after; then `"key":`.
            let punctuation = if members.is_empty() { 2 } else { 1 };
            self.budget.spend(punctuation + encoded_str_len(&key) + 1);
            if self.budget.exhausted() {
                map.next_value::<IgnoredAny>()?;
                continue;
            }
            let value = map.next_value_seed(self.child())?;
            members.push((key, value));
        }
        if members.is_empty() {
            self.budget.spend(2);
        }
        if has_duplicate_key(&members) {
            return Err(reject(Reason::Duplicate));
        }
        Ok(Value::Object(members))
    }
}

/// Whether two members share a name, in `n log n`.
fn has_duplicate_key(members: &[(String, Value)]) -> bool {
    let mut keys: Vec<&str> = members.iter().map(|(key, _)| key.as_str()).collect();
    keys.sort_unstable();
    keys.windows(2)
        .any(|pair| matches!(pair, [first, second] if first == second))
}

#[cfg(test)]
mod tests;
