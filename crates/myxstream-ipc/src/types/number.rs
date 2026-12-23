//! Number types: `Int`, `Float`, `Count`, `StateIndex`.
//!
//! Integer types accept only JSON integer literals (`5.0` is `wrong_type`);
//! float types accept any finite literal, including integers. Every integer is
//! within `±(2^53 − 1)`, which the parser and encoder also enforce.

use std::fmt;
use std::marker::PhantomData;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::codec::reject;
use crate::error::Reason;
use crate::limits::{MAX_SAFE_INTEGER, MAX_SAFE_INTEGER_I64};

/// `Int(MIN…MAX)`: an integer in an inclusive range within `±(2^53 − 1)`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Int<const MIN: i64, const MAX: i64>(i64);

impl<const MIN: i64, const MAX: i64> Int<MIN, MAX> {
    const BOUNDS: () = assert!(
        -MAX_SAFE_INTEGER_I64 <= MIN && MIN <= MAX && MAX <= MAX_SAFE_INTEGER_I64,
        "Int bounds must be ordered and within ±(2^53−1)"
    );

    /// The value, if it is within `MIN…MAX`.
    #[must_use]
    pub const fn new(value: i64) -> Option<Self> {
        let () = Self::BOUNDS;
        if MIN <= value && value <= MAX {
            Some(Self(value))
        } else {
            None
        }
    }

    /// The value.
    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }
}

impl<const MIN: i64, const MAX: i64> Serialize for Int<MIN, MAX> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i64(self.0)
    }
}

impl<'de, const MIN: i64, const MAX: i64> Deserialize<'de> for Int<MIN, MAX> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = i64::deserialize(deserializer)?;
        Self::new(value).ok_or_else(|| reject(Reason::OutOfRange))
    }
}

/// The inclusive bounds of a [`Float`] member. Const generics cannot carry
/// `f64` on stable Rust, so a DTO names its range with a marker type.
pub trait FloatRange {
    /// The smallest admitted value.
    const MIN: f64;
    /// The largest admitted value.
    const MAX: f64;
}

/// `Float(R::MIN…R::MAX)`: a finite number in an inclusive range.
pub struct Float<R: FloatRange>(f64, PhantomData<fn() -> R>);

impl<R: FloatRange> Float<R> {
    /// The value, if it is finite and within the range.
    #[must_use]
    pub fn new(value: f64) -> Option<Self> {
        (value.is_finite() && R::MIN <= value && value <= R::MAX)
            .then_some(Self(value, PhantomData))
    }

    /// The value.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl<R: FloatRange> Clone for Float<R> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<R: FloatRange> Copy for Float<R> {}

impl<R: FloatRange> fmt::Debug for Float<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("Float").field(&self.0).finish()
    }
}

impl<R: FloatRange> PartialEq for Float<R> {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits() || self.0 == other.0
    }
}

// `Float::new` and `Deserialize` reject NaN, so every admitted value has a
// reflexive equality relation and can safely participate in Eq DTOs.
impl<R: FloatRange> Eq for Float<R> {}

impl<R: FloatRange> Serialize for Float<R> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(self.0)
    }
}

impl<'de, R: FloatRange> Deserialize<'de> for Float<R> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = f64::deserialize(deserializer)?;
        Self::new(value).ok_or_else(|| reject(Reason::OutOfRange))
    }
}

/// Any finite number, for members whose range is stated
/// elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct Finite(f64);

impl Finite {
    /// The value, if it is finite.
    #[must_use]
    pub fn new(value: f64) -> Option<Self> {
        value.is_finite().then_some(Self(value))
    }

    /// The value.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl Serialize for Finite {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(self.0)
    }
}

impl<'de> Deserialize<'de> for Finite {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = f64::deserialize(deserializer)?;
        Self::new(value).ok_or_else(|| reject(Reason::OutOfRange))
    }
}

/// `Count`: an integer `0…2^53−1`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Count(u64);

/// `Revision`: the stream or CAS revision, bounded like [`Count`].
pub type Revision = Count;

impl Count {
    /// Whether this count is zero.
    #[must_use]
    pub const fn is_zero(&self) -> bool {
        self.0 == 0
    }

    /// Zero.
    pub const ZERO: Self = Self(0);
    /// The largest wire count, `2^53 − 1`.
    pub const MAX: Self = Self(MAX_SAFE_INTEGER);

    /// The value, if it is at most `2^53 − 1`.
    #[must_use]
    pub const fn new(value: u64) -> Option<Self> {
        if value <= MAX_SAFE_INTEGER {
            Some(Self(value))
        } else {
            None
        }
    }

    /// The value.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// `self + amount`, or `None` past `2^53 − 1`, where a mutation is
    /// refused `limit_exceeded`.
    #[must_use]
    pub const fn checked_add(self, amount: u64) -> Option<Self> {
        match self.0.checked_add(amount) {
            Some(sum) => Self::new(sum),
            None => None,
        }
    }
}

impl Serialize for Count {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for Count {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = u64::deserialize(deserializer)?;
        Self::new(value).ok_or_else(|| reject(Reason::OutOfRange))
    }
}

/// `StateIndex`: `Int(0…15)`, the index of a control state.
/// Strict on the wire: outside `0…15` is `out_of_range` at admission.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct StateIndex(u8);

impl StateIndex {
    /// The largest index.
    pub const MAX: Self = Self(15);

    /// The index, if it is at most 15.
    #[must_use]
    pub const fn new(value: u8) -> Option<Self> {
        if value <= Self::MAX.0 {
            Some(Self(value))
        } else {
            None
        }
    }

    /// The index.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl Serialize for StateIndex {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(self.0)
    }
}

impl<'de> Deserialize<'de> for StateIndex {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = u8::deserialize(deserializer)?;
        Self::new(value).ok_or_else(|| reject(Reason::OutOfRange))
    }
}
