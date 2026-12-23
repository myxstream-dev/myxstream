//! A path-tracking `serde::Deserializer` over a parsed [`Value`].
//!
//! Members are visited in input order, so the first error serde's derived
//! code meets is the first violation in input order: a bad or unknown member
//! when its value or key is read, a missing member when its enclosing object
//! closes. Each error is located at the deepest path where it arose: every
//! value's seed locates errors its type raises after decoding (a validated
//! newtype's bound check), not only errors the deserializer itself raises.
//!
//! DTO guidance: `#[serde(tag = …)]`, `untagged` and `flatten` make serde
//! buffer the input, which keeps the reason but reports the enclosing
//! object's path. Prefer plain structs and externally visible discriminants
//! that are ordinary members.

use std::fmt::{self, Display};
use std::iter::Enumerate;
use std::slice;

use serde::de::{
    self, DeserializeSeed, Deserializer, EnumAccess, Expected, MapAccess, SeqAccess, Unexpected,
    VariantAccess, Visitor,
};
use serde::forward_to_deserialize_any;

use super::json::{Number, Value};
use super::pointer::JsonPointer;
use crate::error::{Reason, RpcError, ToRpc};

/// A params, result or notification object that does not decode into its
/// DTO: the first violation in input order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodeError {
    reason: Reason,
    path: JsonPointer,
    located: bool,
    pending: Option<Pending>,
}

/// A path segment an error knows before its enclosing value locates it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Pending {
    Missing(&'static str),
    Index(usize),
}

impl DecodeError {
    fn new(reason: Reason) -> Self {
        Self {
            reason,
            path: JsonPointer::root(),
            located: false,
            pending: None,
        }
    }

    /// The `data.reason` of the violation.
    #[must_use]
    pub const fn reason(&self) -> Reason {
        self.reason
    }

    /// The sanitised `data.path` of the violation.
    #[must_use]
    pub const fn path(&self) -> &JsonPointer {
        &self.path
    }

    fn at(mut self, path: &Path<'_>) -> Self {
        if !self.located {
            let mut pointer = path.pointer();
            match self.pending.take() {
                Some(Pending::Missing(field)) => pointer.push_key(field),
                Some(Pending::Index(index)) => pointer.push_index(index),
                None => {}
            }
            self.path = pointer;
            self.located = true;
        }
        self
    }
}

impl Display for DecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} at \"{}\"", self.reason, self.path)
    }
}

impl std::error::Error for DecodeError {}

impl ToRpc for DecodeError {
    fn to_rpc(&self) -> RpcError {
        RpcError::invalid_params(&self.path, self.reason)
    }
}

/// The message protocol between this crate's validated types and
/// [`DecodeError`]'s `custom` constructor: `reason` or `reason@index`.
struct Rejection {
    reason: Reason,
    index: Option<usize>,
}

impl Display for Rejection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.index {
            Some(index) => write!(formatter, "{}@{index}", self.reason),
            None => write!(formatter, "{}", self.reason),
        }
    }
}

/// A deserialization error with `reason` for the value being decoded.
pub(crate) fn reject<E: de::Error>(reason: Reason) -> E {
    E::custom(Rejection {
        reason,
        index: None,
    })
}

/// A deserialization error with `reason` for item `index` of the array
/// being decoded.
pub(crate) fn reject_item<E: de::Error>(reason: Reason, index: usize) -> E {
    E::custom(Rejection {
        reason,
        index: Some(index),
    })
}

impl de::Error for DecodeError {
    fn custom<T: Display>(message: T) -> Self {
        let message = message.to_string();
        let (token, index) = match message.split_once('@') {
            Some((token, index)) => (token, index.parse().ok()),
            None => (message.as_str(), None),
        };
        let mut error = Self::new(Reason::from_token(token).unwrap_or(Reason::BadFormat));
        error.pending = index.map(Pending::Index);
        error
    }

    fn invalid_type(unexpected: Unexpected<'_>, _expected: &dyn Expected) -> Self {
        Self::new(if unexpected == Unexpected::Unit {
            Reason::NullNotAllowed
        } else {
            Reason::WrongType
        })
    }

    fn invalid_value(unexpected: Unexpected<'_>, _expected: &dyn Expected) -> Self {
        Self::new(match unexpected {
            Unexpected::Unsigned(_) | Unexpected::Signed(_) | Unexpected::Float(_) => {
                Reason::OutOfRange
            }
            _ => Reason::BadFormat,
        })
    }

    fn invalid_length(_length: usize, _expected: &dyn Expected) -> Self {
        // serde's sequence visitors call this when the input ran out early.
        Self::new(Reason::TooFew)
    }

    fn unknown_variant(_variant: &str, _expected: &'static [&'static str]) -> Self {
        Self::new(Reason::UnknownValue)
    }

    fn unknown_field(_field: &str, _expected: &'static [&'static str]) -> Self {
        Self::new(Reason::UnknownMember)
    }

    fn missing_field(field: &'static str) -> Self {
        let mut error = Self::new(Reason::Missing);
        error.pending = Some(Pending::Missing(field));
        error
    }

    fn duplicate_field(_field: &'static str) -> Self {
        Self::new(Reason::Duplicate)
    }
}

/// The location being decoded, as a borrowed parent chain.
#[derive(Clone, Copy)]
enum Path<'a> {
    Root,
    Key(&'a Path<'a>, &'a str),
    Index(&'a Path<'a>, usize),
}

impl Path<'_> {
    fn pointer(&self) -> JsonPointer {
        let mut segments = Vec::new();
        let mut cursor = self;
        loop {
            match cursor {
                Path::Root => break,
                Path::Key(parent, key) => {
                    segments.push(Segment::Key(key));
                    cursor = parent;
                }
                Path::Index(parent, index) => {
                    segments.push(Segment::Index(*index));
                    cursor = parent;
                }
            }
        }
        let mut pointer = JsonPointer::root();
        for segment in segments.iter().rev() {
            match segment {
                Segment::Key(key) => pointer.push_key(key),
                Segment::Index(index) => pointer.push_index(*index),
            }
        }
        pointer
    }
}

enum Segment<'a> {
    Key(&'a str),
    Index(usize),
}

/// Decodes `value` into `T` with `value` as the pointer root: the request
/// admission. Also used for other typed decodes of JSON
/// values outside request admission.
///
/// # Errors
///
/// The first violation in input order.
pub fn decode<'de, T: de::Deserialize<'de>>(value: &'de Value) -> Result<T, DecodeError> {
    let root = Path::Root;
    T::deserialize(ValueDe { value, path: &root }).map_err(|error| error.at(&root))
}

fn unexpected(value: &Value) -> Unexpected<'_> {
    match value {
        Value::Null => Unexpected::Unit,
        Value::Bool(flag) => Unexpected::Bool(*flag),
        Value::Number(Number::Int(number)) => Unexpected::Signed(*number),
        Value::Number(Number::Float(number)) => Unexpected::Float(*number),
        Value::Number(Number::UnsafeInt) => Unexpected::Other("integer"),
        Value::String(text) => Unexpected::Str(text),
        Value::Array(_) => Unexpected::Seq,
        Value::Object(_) => Unexpected::Map,
    }
}

struct ValueDe<'de, 'p> {
    value: &'de Value,
    path: &'p Path<'p>,
}

impl<'de> ValueDe<'de, '_> {
    /// The error for a value of the wrong JSON type. An integer literal
    /// outside `±(2^53 − 1)` is `out_of_range` for any member.
    fn wrong_type<V: Visitor<'de>>(&self, visitor: &V) -> DecodeError {
        match self.value {
            Value::Number(Number::UnsafeInt) => DecodeError::new(Reason::OutOfRange),
            other => de::Error::invalid_type(unexpected(other), visitor),
        }
    }
}

fn visit_array<'de, V: Visitor<'de>>(
    items: &'de [Value],
    path: &Path<'_>,
    visitor: V,
) -> Result<V::Value, DecodeError> {
    let mut access = SeqDe {
        items: items.iter().enumerate(),
        path,
    };
    let value = visitor.visit_seq(&mut access)?;
    if access.items.next().is_none() {
        Ok(value)
    } else {
        Err(DecodeError::new(Reason::TooMany))
    }
}

fn visit_object<'de, V: Visitor<'de>>(
    members: &'de [(String, Value)],
    path: &Path<'_>,
    visitor: V,
) -> Result<V::Value, DecodeError> {
    let mut access = MapDe {
        members: members.iter(),
        pending: None,
        path,
    };
    let value = visitor.visit_map(&mut access)?;
    if access.members.next().is_none() {
        Ok(value)
    } else {
        Err(DecodeError::new(Reason::TooMany))
    }
}

impl<'de> Deserializer<'de> for ValueDe<'de, '_> {
    type Error = DecodeError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, DecodeError> {
        let path = self.path;
        match self.value {
            Value::Null => visitor.visit_unit(),
            Value::Bool(flag) => visitor.visit_bool(*flag),
            Value::Number(Number::Int(number)) => match u64::try_from(*number) {
                Ok(unsigned) => visitor.visit_u64(unsigned),
                Err(_) => visitor.visit_i64(*number),
            },
            Value::Number(Number::UnsafeInt) => Err(DecodeError::new(Reason::OutOfRange)),
            Value::Number(Number::Float(number)) => visitor.visit_f64(*number),
            Value::String(text) => visitor.visit_borrowed_str(text),
            Value::Array(items) => visit_array(items, path, visitor),
            Value::Object(members) => visit_object(members, path, visitor),
        }
        .map_err(|error| error.at(path))
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, DecodeError> {
        let path = self.path;
        match self.value {
            Value::Null => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
        .map_err(|error| error.at(path))
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        let path = self.path;
        visitor
            .visit_newtype_struct(self)
            .map_err(|error| error.at(path))
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, DecodeError> {
        match self.value {
            Value::Array(items) => visit_array(items, self.path, visitor),
            _ => Err(self.wrong_type(&visitor)),
        }
        .map_err(|error| error.at(self.path))
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        _length: usize,
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _length: usize,
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, DecodeError> {
        match self.value {
            Value::Object(members) => visit_object(members, self.path, visitor),
            _ => Err(self.wrong_type(&visitor)),
        }
        .map_err(|error| error.at(self.path))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        // Never offer a struct the array form serde's derive also accepts.
        self.deserialize_map(visitor)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        let path = self.path;
        match self.value {
            Value::String(key) => visitor.visit_enum(UnitVariant { key, path }),
            Value::Object(members) => match members.as_slice() {
                [(key, value)] => visitor.visit_enum(TaggedVariant { key, value, path }),
                _ => Err(self.wrong_type(&visitor)),
            },
            _ => Err(self.wrong_type(&visitor)),
        }
        .map_err(|error| error.at(path))
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, DecodeError> {
        visitor.visit_unit()
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct identifier
    }
}

struct SeqDe<'de, 'p> {
    items: Enumerate<slice::Iter<'de, Value>>,
    path: &'p Path<'p>,
}

impl<'de> SeqAccess<'de> for SeqDe<'de, '_> {
    type Error = DecodeError;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, DecodeError> {
        let Some((index, value)) = self.items.next() else {
            return Ok(None);
        };
        let path = Path::Index(self.path, index);
        seed.deserialize(ValueDe { value, path: &path })
            .map(Some)
            .map_err(|error| error.at(&path))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.items.len())
    }
}

struct MapDe<'de, 'p> {
    members: slice::Iter<'de, (String, Value)>,
    pending: Option<&'de (String, Value)>,
    path: &'p Path<'p>,
}

impl<'de> MapAccess<'de> for MapDe<'de, '_> {
    type Error = DecodeError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, DecodeError> {
        let Some(entry) = self.members.next() else {
            return Ok(None);
        };
        self.pending = Some(entry);
        let path = Path::Key(self.path, &entry.0);
        if entry.0.starts_with(super::encode::SERDE_JSON_PRIVATE) {
            // `serde_json::Value` would turn `{"$serde_json::private::Number":
            // "1e999"}` into an unchecked number.
            return Err(DecodeError::new(Reason::BadFormat).at(&path));
        }
        seed.deserialize(KeyDe {
            key: &entry.0,
            path: &path,
        })
        .map(Some)
        .map_err(|error| error.at(&path))
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, DecodeError> {
        let Some((key, value)) = self.pending.take() else {
            // serde never asks for a value before its key.
            return Err(DecodeError::new(Reason::BadFormat).at(self.path));
        };
        let path = Path::Key(self.path, key);
        seed.deserialize(ValueDe { value, path: &path })
            .map_err(|error| error.at(&path))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.members.len())
    }
}

/// Deserializes an object key (a member name, map key or enum tag).
struct KeyDe<'de, 'p> {
    key: &'de str,
    path: &'p Path<'p>,
}

impl<'de> Deserializer<'de> for KeyDe<'de, '_> {
    type Error = DecodeError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, DecodeError> {
        visitor
            .visit_borrowed_str::<DecodeError>(self.key)
            .map_err(|error| error.at(self.path))
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        let path = self.path;
        visitor
            .visit_newtype_struct(self)
            .map_err(|error| error.at(path))
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        let path = self.path;
        visitor
            .visit_enum(UnitVariant {
                key: self.key,
                path,
            })
            .map_err(|error| error.at(path))
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf option unit unit_struct seq tuple tuple_struct map struct
        identifier ignored_any
    }
}

/// An enum written as a bare string: only unit variants.
struct UnitVariant<'de, 'p> {
    key: &'de str,
    path: &'p Path<'p>,
}

impl<'de> EnumAccess<'de> for UnitVariant<'de, '_> {
    type Error = DecodeError;
    type Variant = UnitOnly;

    fn variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<(T::Value, UnitOnly), DecodeError> {
        let variant = seed.deserialize(KeyDe {
            key: self.key,
            path: self.path,
        })?;
        Ok((variant, UnitOnly))
    }
}

struct UnitOnly;

impl<'de> VariantAccess<'de> for UnitOnly {
    type Error = DecodeError;

    fn unit_variant(self) -> Result<(), DecodeError> {
        Ok(())
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        _seed: T,
    ) -> Result<T::Value, DecodeError> {
        Err(de::Error::invalid_type(
            Unexpected::UnitVariant,
            &"a tagged object",
        ))
    }

    fn tuple_variant<V: Visitor<'de>>(
        self,
        _length: usize,
        _visitor: V,
    ) -> Result<V::Value, DecodeError> {
        Err(de::Error::invalid_type(
            Unexpected::UnitVariant,
            &"a tagged object",
        ))
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _fields: &'static [&'static str],
        _visitor: V,
    ) -> Result<V::Value, DecodeError> {
        Err(de::Error::invalid_type(
            Unexpected::UnitVariant,
            &"a tagged object",
        ))
    }
}

/// An enum written as a one-member object `{"variant": content}`.
struct TaggedVariant<'de, 'p> {
    key: &'de str,
    value: &'de Value,
    path: &'p Path<'p>,
}

impl<'de> EnumAccess<'de> for TaggedVariant<'de, '_> {
    type Error = DecodeError;
    type Variant = Self;

    fn variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<(T::Value, Self), DecodeError> {
        let variant = seed.deserialize(KeyDe {
            key: self.key,
            path: self.path,
        })?;
        Ok((variant, self))
    }
}

impl<'de> VariantAccess<'de> for TaggedVariant<'de, '_> {
    type Error = DecodeError;

    fn unit_variant(self) -> Result<(), DecodeError> {
        // A unit variant is only ever its bare string; the object form is
        // for newtype and struct variants.
        Err(de::Error::invalid_type(Unexpected::Map, &"a string"))
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<T::Value, DecodeError> {
        let path = Path::Key(self.path, self.key);
        seed.deserialize(ValueDe {
            value: self.value,
            path: &path,
        })
        .map_err(|error| error.at(&path))
    }

    fn tuple_variant<V: Visitor<'de>>(
        self,
        _length: usize,
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        let path = Path::Key(self.path, self.key);
        ValueDe {
            value: self.value,
            path: &path,
        }
        .deserialize_seq(visitor)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        let path = Path::Key(self.path, self.key);
        ValueDe {
            value: self.value,
            path: &path,
        }
        .deserialize_map(visitor)
    }
}
