//! `Timestamp` on the wire.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::ValueError;
use crate::codec::reject;
use crate::error::Reason;

/// `Timestamp`: an RFC 3339 date-time, year 0001…9999, at most 9 fractional
/// digits. Replies always use UTC `Z`; a request's numeric offset is
/// normalised to UTC on admission. The value held is always UTC,
/// so it re-encodes byte-identically.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Timestamp(myxstream_core::timestamp::Timestamp);

impl Timestamp {
    /// A guaranteed in-range UTC timestamp for defensive system-clock
    /// fallbacks.
    pub const UNIX_EPOCH: Self = Self(myxstream_core::timestamp::Timestamp::UNIX_EPOCH);

    /// `value` normalised to UTC, if it is within the wire type.
    ///
    /// # Errors
    ///
    /// Returns `bad_format` outside year 0001…9999.
    pub fn new(value: myxstream_core::timestamp::Timestamp) -> Result<Self, ValueError> {
        let utc = value
            .as_datetime()
            .checked_to_utc()
            .ok_or(ValueError::new(Reason::BadFormat))?;
        let utc = myxstream_core::timestamp::Timestamp::new(utc.into())
            .map_err(|_| ValueError::new(Reason::BadFormat))?;
        if !(1..=9999).contains(&utc.as_datetime().year()) {
            return Err(ValueError::new(Reason::BadFormat));
        }
        Ok(Self(utc))
    }

    /// Parses an RFC 3339 date-time and normalises it to UTC.
    ///
    /// # Errors
    ///
    /// Returns `too_long` beyond 64 bytes, `bad_format` for anything else
    /// outside the type.
    pub fn parse(text: &str) -> Result<Self, ValueError> {
        if text.len() > 64 {
            return Err(ValueError::new(Reason::TooLong));
        }
        if fraction_digits(text) > 9 {
            return Err(ValueError::new(Reason::BadFormat));
        }
        let value = myxstream_core::timestamp::Timestamp::parse(text)
            .map_err(|_| ValueError::new(Reason::BadFormat))?;
        Self::new(value)
    }

    /// The UTC value.
    #[must_use]
    pub const fn get(self) -> myxstream_core::timestamp::Timestamp {
        self.0
    }
}

/// The number of fractional-second digits in an RFC 3339 text.
fn fraction_digits(text: &str) -> usize {
    text.split_once('.').map_or(0, |(_, rest)| {
        rest.bytes().take_while(u8::is_ascii_digit).count()
    })
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let text = self
            .0
            .format_rfc3339()
            .map_err(|_| serde::ser::Error::custom("timestamp out of range"))?;
        serializer.serialize_str(&text)
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(|error| reject(error.reason()))
    }
}
