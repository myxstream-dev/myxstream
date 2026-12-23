//! Member presence and collection helpers.
//!
//! | Member kind | Field type and attributes |
//! |---|---|
//! | required | `T` |
//! | optional, not nullable (request) | `#[serde(default, deserialize_with = "non_null", skip_serializing_if = "Option::is_none")] Option<T>` |
//! | optional and nullable (request update) | `#[serde(default, skip_serializing_if = "Patch::is_absent")] Patch<T>` |
//! | nullable, always present (reply) | `#[serde(deserialize_with = "nullable")] Option<T>` |
//!
//! A bare `Option<T>` field is optional *and* nullable under serde's derive,
//! which the wire never wants; use one of the rows above.

use std::fmt;
use std::marker::PhantomData;

use serde::de::{IgnoredAny, SeqAccess, Visitor};
use serde::ser::SerializeSeq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::ValueError;
use crate::codec::{reject, reject_item};
use crate::error::Reason;

/// An optional, nullable request member: absent ("not supplied"), `null`
/// ("clear") or a value.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum Patch<T> {
    /// The member is absent.
    #[default]
    Absent,
    /// The member is `null`.
    Clear,
    /// The member has a value.
    Set(T),
}

impl<T> Patch<T> {
    /// Whether the member is absent (for `skip_serializing_if`).
    #[must_use]
    pub const fn is_absent(&self) -> bool {
        matches!(self, Self::Absent)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Patch<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Option::<T>::deserialize(deserializer)?.map_or(Self::Clear, Self::Set))
    }
}

impl<T: Serialize> Serialize for Patch<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Absent => Err(serde::ser::Error::custom(
                "an absent Patch member must be skipped, not serialized",
            )),
            Self::Clear => serializer.serialize_none(),
            Self::Set(value) => serializer.serialize_some(value),
        }
    }
}

/// `deserialize_with` for an optional member that is **not** nullable:
/// `null` is `null_not_allowed`. Combine with
/// `#[serde(default)]`.
///
/// # Errors
///
/// Returns the value's decoding error, `null_not_allowed` for `null`.
pub fn non_null<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// `deserialize_with` for a nullable member that must be present (every
/// reply and notification member): absence is `missing`.
///
/// # Errors
///
/// Returns the value's decoding error.
pub fn nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

/// An array of `MIN…MAX` items. The `(MAX+1)`th item
/// is `too_many` when it is reached; fewer than `MIN` is `too_few` when the
/// array closes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BoundedVec<T, const MIN: usize, const MAX: usize>(Vec<T>);

impl<T, const MIN: usize, const MAX: usize> BoundedVec<T, MIN, MAX> {
    /// The items, if their count is within `MIN…MAX`.
    ///
    /// # Errors
    ///
    /// Returns `too_few` or `too_many`.
    pub fn new(items: Vec<T>) -> Result<Self, ValueError> {
        check_count(items.len(), MIN, MAX)?;
        Ok(Self(items))
    }

    /// The items.
    #[must_use]
    pub fn as_slice(&self) -> &[T] {
        &self.0
    }

    /// Edit existing items without changing the bounded length.
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        &mut self.0
    }

    /// The items, by value.
    #[must_use]
    pub fn into_vec(self) -> Vec<T> {
        self.0
    }

    /// Whether there are no items.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// An array that may be empty starts empty.
impl<T, const MAX: usize> Default for BoundedVec<T, 0, MAX> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

/// An array of `MIN…MAX` unique items. A repeat is `duplicate` at the
/// repeated item's index, in input order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UniqueVec<T, const MIN: usize, const MAX: usize>(Vec<T>);

impl<T: Ord, const MIN: usize, const MAX: usize> UniqueVec<T, MIN, MAX> {
    /// The items, if their count is within `MIN…MAX` and none repeats.
    ///
    /// # Errors
    ///
    /// Returns `too_few`, `too_many` or `duplicate`.
    pub fn new(items: Vec<T>) -> Result<Self, ValueError> {
        check_count(items.len(), MIN, MAX)?;
        let mut sorted: Vec<&T> = items.iter().collect();
        sorted.sort_unstable();
        if sorted
            .windows(2)
            .any(|pair| matches!(pair, [first, second] if first == second))
        {
            return Err(ValueError::new(Reason::Duplicate));
        }
        Ok(Self(items))
    }
}

impl<T, const MIN: usize, const MAX: usize> UniqueVec<T, MIN, MAX> {
    /// The items, in input order.
    #[must_use]
    pub fn as_slice(&self) -> &[T] {
        &self.0
    }

    /// The items, by value.
    #[must_use]
    pub fn into_vec(self) -> Vec<T> {
        self.0
    }
}

fn check_count(count: usize, min: usize, max: usize) -> Result<(), ValueError> {
    if count > max {
        Err(ValueError::new(Reason::TooMany))
    } else if count < min {
        Err(ValueError::new(Reason::TooFew))
    } else {
        Ok(())
    }
}

/// Reads up to `max` items, then fails `too_many` if another one follows.
/// `on_item` sees each item with its index before it is kept.
fn read_bounded<'de, A, T>(
    mut sequence: A,
    min: usize,
    max: usize,
    mut on_item: impl FnMut(&[T], &T, usize) -> Result<(), A::Error>,
) -> Result<Vec<T>, A::Error>
where
    A: SeqAccess<'de>,
    T: Deserialize<'de>,
{
    let mut items = Vec::with_capacity(sequence.size_hint().unwrap_or(0).min(max));
    while items.len() < max {
        let Some(item) = sequence.next_element::<T>()? else {
            break;
        };
        on_item(&items, &item, items.len())?;
        items.push(item);
    }
    if items.len() == max && sequence.next_element::<IgnoredAny>()?.is_some() {
        return Err(reject(Reason::TooMany));
    }
    if items.len() < min {
        return Err(reject(Reason::TooFew));
    }
    Ok(items)
}

struct BoundedVisitor<T, const MIN: usize, const MAX: usize, const UNIQUE: bool>(
    PhantomData<fn() -> T>,
);

impl<'de, T, const MIN: usize, const MAX: usize> Visitor<'de> for BoundedVisitor<T, MIN, MAX, false>
where
    T: Deserialize<'de>,
{
    type Value = Vec<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "an array of {MIN} to {MAX} items")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, sequence: A) -> Result<Vec<T>, A::Error> {
        read_bounded(sequence, MIN, MAX, |_, _, _| Ok(()))
    }
}

impl<'de, T, const MIN: usize, const MAX: usize> Visitor<'de> for BoundedVisitor<T, MIN, MAX, true>
where
    T: Deserialize<'de> + Ord,
{
    type Value = Vec<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "an array of {MIN} to {MAX} unique items")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, sequence: A) -> Result<Vec<T>, A::Error> {
        // Indices of the items read so far, sorted by item value.
        let mut order: Vec<usize> = Vec::new();
        read_bounded(sequence, MIN, MAX, |items: &[T], item: &T, index| {
            let slot = order.binary_search_by(|&seen| items.get(seen).cmp(&Some(item)));
            match slot {
                Ok(_) => Err(reject_item(Reason::Duplicate, index)),
                Err(position) => {
                    order.insert(position, index);
                    Ok(())
                }
            }
        })
    }
}

impl<'de, T: Deserialize<'de>, const MIN: usize, const MAX: usize> Deserialize<'de>
    for BoundedVec<T, MIN, MAX>
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer
            .deserialize_seq(BoundedVisitor::<T, MIN, MAX, false>(PhantomData))
            .map(Self)
    }
}

impl<'de, T: Deserialize<'de> + Ord, const MIN: usize, const MAX: usize> Deserialize<'de>
    for UniqueVec<T, MIN, MAX>
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer
            .deserialize_seq(BoundedVisitor::<T, MIN, MAX, true>(PhantomData))
            .map(Self)
    }
}

fn serialize_items<S: Serializer, T: Serialize>(
    items: &[T],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut sequence = serializer.serialize_seq(Some(items.len()))?;
    for item in items {
        sequence.serialize_element(item)?;
    }
    sequence.end()
}

impl<T: Serialize, const MIN: usize, const MAX: usize> Serialize for BoundedVec<T, MIN, MAX> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_items(&self.0, serializer)
    }
}

impl<T: Serialize, const MIN: usize, const MAX: usize> Serialize for UniqueVec<T, MIN, MAX> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_items(&self.0, serializer)
    }
}
