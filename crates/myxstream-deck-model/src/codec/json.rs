//! Machine-store preset for [`myxstream_core::json`] and canonical writing.
//!
//! The shared parser builds `serde_json::Value` directly for this preset so
//! arbitrary-precision number spelling remains stable (`1e2` → `1e+2`) and
//! the parse charge covers the actual retained tree. The typed decode keeps
//! using the same [`Budget`].

use std::cmp::Ordering;

pub(crate) use myxstream_core::json::Budget;
use myxstream_core::json::{
    DepthRule, Limits, NumberPolicy, ParseError, RootRule, UnsafeIntegerPolicy,
    parse_preserving_charged,
};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::Value;

/// Maximum structured nesting of a store document, unknown members
/// included.
pub(crate) const MAX_NESTING: usize = 128;

const LIMITS: Limits = Limits {
    max_bytes: usize::MAX,
    max_depth: MAX_NESTING,
    depth_rule: DepthRule::Values,
    max_containers: usize::MAX,
    max_string_chars: usize::MAX,
    max_data_string_bytes: None,
    root: RootRule::Any,
    numbers: NumberPolicy {
        unsafe_integers: UnsafeIntegerPolicy::Preserve,
    },
    max_heap_bytes: usize::MAX,
};

/// Why bytes are not an admissible JSON store document.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum JsonFault {
    /// Not one strict JSON text (`syntax`).
    Syntax,
    /// A value deeper than [`MAX_NESTING`] (`bounds`).
    Depth,
    /// The parse would pass its heap budget (`size`).
    Budget,
}

fn fault(error: ParseError) -> JsonFault {
    match error {
        ParseError::TooDeep => JsonFault::Depth,
        ParseError::Budget => JsonFault::Budget,
        _ => JsonFault::Syntax,
    }
}

/// Parses one strict JSON text within a heap budget of `limit` bytes.
pub(crate) fn parse(bytes: &[u8], limit: usize) -> Result<Value, JsonFault> {
    parse_charged(bytes, &mut Budget::new(limit))
}

/// [`parse`], also returning the peak charge.
pub(crate) fn parse_measured(bytes: &[u8], limit: usize) -> Result<(Value, usize), JsonFault> {
    let mut budget = Budget::new(limit);
    let value = parse_charged(bytes, &mut budget)?;
    Ok((value, budget.peak()))
}

/// Parses one strict JSON text while retaining the charge for typed decode.
pub(crate) fn parse_charged(bytes: &[u8], budget: &mut Budget) -> Result<Value, JsonFault> {
    parse_preserving_charged(bytes, LIMITS, budget).map_err(fault)
}

/// Whether `value`, placed at `level`, keeps every value within `limit`
/// levels and every number finite.
pub(crate) fn admissible(value: &Value, level: usize, limit: usize) -> bool {
    let mut pending = vec![(value, level)];
    while let Some((value, level)) = pending.pop() {
        if level > limit {
            return false;
        }
        match value {
            Value::Number(number) if number.as_f64().is_none() => return false,
            Value::Array(items) => pending.extend(items.iter().map(|item| (item, level + 1))),
            Value::Object(members) => {
                pending.extend(members.values().map(|member| (member, level + 1)));
            }
            _ => {}
        }
    }
    true
}

/// Serialises a value with every object's members sorted by name.
pub(crate) struct Canonical<'a>(pub(crate) &'a Value);

impl Serialize for Canonical<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Object(members) => {
                let mut sorted: Vec<(&String, &Value)> = members.iter().collect();
                sorted.sort_unstable_by(|left, right| compare_names(left.0, right.0));
                let mut map = serializer.serialize_map(Some(sorted.len()))?;
                for (name, member) in sorted {
                    map.serialize_entry(name, &Canonical(member))?;
                }
                map.end()
            }
            Value::Array(items) => {
                let mut sequence = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    sequence.serialize_element(&Canonical(item))?;
                }
                sequence.end()
            }
            other => other.serialize(serializer),
        }
    }
}

fn compare_names(left: &str, right: &str) -> Ordering {
    left.as_bytes().cmp(right.as_bytes())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::to_vec;
