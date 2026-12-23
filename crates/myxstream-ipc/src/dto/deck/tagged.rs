//! Objects whose discriminant member decides the other members: the edit
//! operation union (`op`), gestures (`kind`), the identify state (`state`)
//! and `store.restoreBackup`'s params (`store`).
//!
//! serde's `#[serde(tag = …)]` buffers the whole object, which keeps the
//! reason but loses `data.path` (`codec::de`). This decoder keeps paths:
//! - When the discriminant is the first member (product encoders always
//!   write it first), the variant's own struct decodes the **live** rest of
//!   the object, so every error is located exactly as in a plain struct.
//! - Member order has no meaning to a receiver, so a
//!   discriminant may also arrive later. Members before it are captured and
//!   replayed into the variant once it is known. A violation inside a
//!   replayed member is reported with its reason at the object's own path:
//!   which member is wrong is only decidable once the discriminant is read
//!   (the `dto::audio::target` precedent).
//! - A member name that no variant declares is `unknown_member` at its own
//!   path in a request, and ignored in a reply, wherever it appears.
//!
//! Encoding uses serde's internally tagged `Serialize` derive, which writes
//! the discriminant first.

use std::fmt;
use std::marker::PhantomData;

use serde::de::value::{MapAccessDeserializer, StringDeserializer};
use serde::de::{
    self, DeserializeSeed, Deserializer, EnumAccess, IgnoredAny, IntoDeserializer, MapAccess,
    SeqAccess, VariantAccess, Visitor,
};
use serde::{Deserialize, forward_to_deserialize_any};

use crate::codec::reject;
use crate::error::Reason;

/// A tagged object type.
pub(crate) trait Tagged: Sized {
    /// The discriminant member's name.
    const TAG: &'static str;
    /// Every member name any variant declares, besides [`Self::TAG`].
    const MEMBERS: &'static [&'static str];
    /// Whether unknown members are refused (a request) or ignored (a reply).
    const STRICT: bool;
    /// The discriminant's value type (a closed enum).
    type Tag: for<'de> Deserialize<'de>;

    /// Decodes the variant `tag` from the rest of the object.
    ///
    /// # Errors
    ///
    /// Returns the first violation of the variant's members.
    fn decode<'de, A: MapAccess<'de>>(tag: Self::Tag, rest: A) -> Result<Self, A::Error>;
}

/// Decodes the variant struct `V` from `rest` (for [`Tagged::decode`]).
///
/// # Errors
///
/// Returns the first violation of `V`'s members.
pub(crate) fn variant<'de, V: Deserialize<'de>, A: MapAccess<'de>>(rest: A) -> Result<V, A::Error> {
    V::deserialize(MapAccessDeserializer::new(rest))
}

/// `Deserialize::deserialize` for a [`Tagged`] type.
///
/// # Errors
///
/// Returns the first violation, located as the module documentation says.
pub(crate) fn deserialize<'de, T: Tagged, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    deserializer.deserialize_map(TaggedVisitor::<T>(PhantomData))
}

struct TaggedVisitor<T>(PhantomData<fn() -> T>);

/// What a member name is to a tagged object.
enum Key {
    Tag,
    Known(String),
    Unknown,
}

struct KeySeed<T>(PhantomData<fn() -> T>);

impl<'de, T: Tagged> DeserializeSeed<'de> for KeySeed<T> {
    type Value = Key;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Key, D::Error> {
        deserializer.deserialize_identifier(self)
    }
}

impl<T: Tagged> Visitor<'_> for KeySeed<T> {
    type Value = Key;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a member name")
    }

    fn visit_str<E: de::Error>(self, name: &str) -> Result<Key, E> {
        if name == T::TAG {
            Ok(Key::Tag)
        } else if T::MEMBERS.contains(&name) {
            Ok(Key::Known(name.to_owned()))
        } else if T::STRICT {
            Err(E::unknown_field(name, T::MEMBERS))
        } else {
            Ok(Key::Unknown)
        }
    }
}

impl<'de, T: Tagged> Visitor<'de> for TaggedVisitor<T> {
    type Value = T;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "an object with a `{}` member", T::TAG)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<T, A::Error> {
        let mut early: Vec<(String, Raw)> = Vec::new();
        loop {
            match map.next_key_seed(KeySeed::<T>(PhantomData))? {
                None => return Err(de::Error::missing_field(T::TAG)),
                Some(Key::Tag) => {
                    let tag = map.next_value::<T::Tag>()?;
                    let rest = Replay {
                        early: early.into_iter(),
                        value: None,
                        live: map,
                    };
                    return T::decode(tag, rest);
                }
                Some(Key::Known(name)) => {
                    let value = map.next_value::<Raw>()?;
                    early.push((name, value));
                }
                Some(Key::Unknown) => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
    }
}

/// The rest of a tagged object: the captured early members, then the live
/// input.
struct Replay<A> {
    early: std::vec::IntoIter<(String, Raw)>,
    value: Option<Raw>,
    live: A,
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for Replay<A> {
    type Error = A::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, A::Error> {
        if let Some((name, value)) = self.early.next() {
            self.value = Some(value);
            let key: StringDeserializer<A::Error> = name.into_deserializer();
            return seed.deserialize(key).map(Some);
        }
        self.live.next_key_seed(seed)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, A::Error> {
        match self.value.take() {
            Some(value) => seed
                .deserialize(RawDe(&value))
                .map_err(|error| reject(error.0)),
            None => self.live.next_value_seed(seed),
        }
    }
}

/// A captured JSON value, with the integer and float forms kept apart.
#[derive(Debug)]
enum Raw {
    Null,
    Bool(bool),
    Unsigned(u64),
    Signed(i64),
    Float(f64),
    String(String),
    Array(Vec<Raw>),
    Object(Vec<(String, Raw)>),
}

impl<'de> Deserialize<'de> for Raw {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(RawVisitor)
    }
}

struct RawVisitor;

impl<'de> Visitor<'de> for RawVisitor {
    type Value = Raw;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<Raw, E> {
        Ok(Raw::Null)
    }

    fn visit_none<E>(self) -> Result<Raw, E> {
        Ok(Raw::Null)
    }

    fn visit_bool<E>(self, value: bool) -> Result<Raw, E> {
        Ok(Raw::Bool(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Raw, E> {
        Ok(Raw::Unsigned(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Raw, E> {
        Ok(Raw::Signed(value))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Raw, E> {
        Ok(Raw::Float(value))
    }

    fn visit_str<E>(self, value: &str) -> Result<Raw, E> {
        Ok(Raw::String(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<Raw, E> {
        Ok(Raw::String(value))
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut sequence: S) -> Result<Raw, S::Error> {
        let mut items = Vec::new();
        while let Some(item) = sequence.next_element::<Raw>()? {
            items.push(item);
        }
        Ok(Raw::Array(items))
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Raw, M::Error> {
        let mut members = Vec::new();
        while let Some(name) = map.next_key::<String>()? {
            let value = map.next_value::<Raw>()?;
            members.push((name, value));
        }
        Ok(Raw::Object(members))
    }
}

/// A violation inside a replayed member: only its reason survives.
#[derive(Debug)]
struct ReplayError(Reason);

impl fmt::Display for ReplayError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0.as_str())
    }
}

impl std::error::Error for ReplayError {}

impl de::Error for ReplayError {
    fn custom<T: fmt::Display>(message: T) -> Self {
        // The crate's validated types reject with `reason` or
        // `reason@index` (`codec::reject`).
        let message = message.to_string();
        let token = message.split('@').next().unwrap_or_default();
        Self(Reason::from_token(token).unwrap_or(Reason::BadFormat))
    }

    fn invalid_type(unexpected: de::Unexpected<'_>, _: &dyn de::Expected) -> Self {
        Self(if unexpected == de::Unexpected::Unit {
            Reason::NullNotAllowed
        } else {
            Reason::WrongType
        })
    }

    fn invalid_value(unexpected: de::Unexpected<'_>, _: &dyn de::Expected) -> Self {
        Self(match unexpected {
            de::Unexpected::Unsigned(_) | de::Unexpected::Signed(_) | de::Unexpected::Float(_) => {
                Reason::OutOfRange
            }
            _ => Reason::BadFormat,
        })
    }

    fn invalid_length(_: usize, _: &dyn de::Expected) -> Self {
        Self(Reason::TooFew)
    }

    fn unknown_variant(_: &str, _: &'static [&'static str]) -> Self {
        Self(Reason::UnknownValue)
    }

    fn unknown_field(_: &str, _: &'static [&'static str]) -> Self {
        Self(Reason::UnknownMember)
    }

    fn missing_field(_: &'static str) -> Self {
        Self(Reason::Missing)
    }

    fn duplicate_field(_: &'static str) -> Self {
        Self(Reason::Duplicate)
    }
}

/// Replays a [`Raw`] value with the codec's number and presence rules.
struct RawDe<'a>(&'a Raw);

impl<'de> Deserializer<'de> for RawDe<'_> {
    type Error = ReplayError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ReplayError> {
        match self.0 {
            Raw::Null => visitor.visit_unit(),
            Raw::Bool(value) => visitor.visit_bool(*value),
            Raw::Unsigned(value) => visitor.visit_u64(*value),
            Raw::Signed(value) => visitor.visit_i64(*value),
            Raw::Float(value) => visitor.visit_f64(*value),
            Raw::String(value) => visitor.visit_str(value),
            Raw::Array(items) => {
                let mut access = RawSeq(items.iter());
                let value = visitor.visit_seq(&mut access)?;
                if access.0.next().is_some() {
                    return Err(ReplayError(Reason::TooMany));
                }
                Ok(value)
            }
            Raw::Object(members) => visitor.visit_map(RawMap {
                members: members.iter(),
                value: None,
            }),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ReplayError> {
        match self.0 {
            Raw::Null => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, ReplayError> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ReplayError> {
        // Never offer a struct the array form serde's derive also accepts.
        match self.0 {
            Raw::Object(_) => self.deserialize_any(visitor),
            Raw::Null => Err(ReplayError(Reason::NullNotAllowed)),
            _ => Err(ReplayError(Reason::WrongType)),
        }
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ReplayError> {
        match self.0 {
            Raw::String(name) => visitor.visit_enum(RawUnitVariant(name)),
            Raw::Null => Err(ReplayError(Reason::NullNotAllowed)),
            _ => Err(ReplayError(Reason::WrongType)),
        }
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ReplayError> {
        visitor.visit_unit()
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map identifier
    }
}

struct RawSeq<'a>(std::slice::Iter<'a, Raw>);

impl<'de> SeqAccess<'de> for RawSeq<'_> {
    type Error = ReplayError;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, ReplayError> {
        self.0
            .next()
            .map(|item| seed.deserialize(RawDe(item)))
            .transpose()
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.0.len())
    }
}

struct RawMap<'a> {
    members: std::slice::Iter<'a, (String, Raw)>,
    value: Option<&'a Raw>,
}

impl<'de> MapAccess<'de> for RawMap<'_> {
    type Error = ReplayError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, ReplayError> {
        let Some((name, value)) = self.members.next() else {
            return Ok(None);
        };
        self.value = Some(value);
        let key: de::value::StrDeserializer<'_, ReplayError> = name.as_str().into_deserializer();
        seed.deserialize(key).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, ReplayError> {
        let value = self.value.take().ok_or(ReplayError(Reason::BadFormat))?;
        seed.deserialize(RawDe(value))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.members.len())
    }
}

struct RawUnitVariant<'a>(&'a str);

impl<'de> EnumAccess<'de> for RawUnitVariant<'_> {
    type Error = ReplayError;
    type Variant = RawUnitOnly;

    fn variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<(T::Value, RawUnitOnly), ReplayError> {
        let key: de::value::StrDeserializer<'_, ReplayError> = self.0.into_deserializer();
        Ok((seed.deserialize(key)?, RawUnitOnly))
    }
}

struct RawUnitOnly;

impl<'de> VariantAccess<'de> for RawUnitOnly {
    type Error = ReplayError;

    fn unit_variant(self) -> Result<(), ReplayError> {
        Ok(())
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, _: T) -> Result<T::Value, ReplayError> {
        Err(ReplayError(Reason::WrongType))
    }

    fn tuple_variant<V: Visitor<'de>>(self, _: usize, _: V) -> Result<V::Value, ReplayError> {
        Err(ReplayError(Reason::WrongType))
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _: &'static [&'static str],
        _: V,
    ) -> Result<V::Value, ReplayError> {
        Err(ReplayError(Reason::WrongType))
    }
}
