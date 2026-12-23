//! `Timestamp` as stored: RFC 3339, year 0001…9999, at most nine
//! fractional digits, an input offset normalised to UTC, written with `Z`.

use std::fmt;

use myxstream_core::timestamp::Timestamp;
use time::UtcOffset;

/// A stored timestamp, always in UTC.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct StoredTimestamp(Timestamp);

impl StoredTimestamp {
    /// Parses RFC 3339 text; an offset is
    /// normalised to UTC. `None` for anything else, including an offset-free
    /// time, year 0 or more than nine fractional digits.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        if fraction_digits(text) > 9 {
            return None;
        }
        let parsed = Timestamp::parse(text).ok()?;
        Self::from_timestamp(parsed)
    }

    /// The timestamp in UTC, if its UTC year is 0001…9999.
    #[must_use]
    pub fn from_timestamp(value: Timestamp) -> Option<Self> {
        // `checked_to_offset`: `to_offset` panics when the shift leaves the
        // year range `time` supports.
        let utc = value.as_datetime().checked_to_offset(UtcOffset::UTC)?;
        if !(1..=9999).contains(&utc.year()) {
            return None;
        }
        Timestamp::new(utc).ok().map(Self)
    }

    /// The UTC timestamp.
    #[must_use]
    pub const fn get(self) -> Timestamp {
        self.0
    }
}

/// The fractional-second digits of an RFC 3339 text (the digits after the
/// `.` that follows the seconds).
fn fraction_digits(text: &str) -> usize {
    text.split_once('.').map_or(0, |(_, rest)| {
        rest.bytes().take_while(u8::is_ascii_digit).count()
    })
}

impl fmt::Display for StoredTimestamp {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

#[cfg(test)]
mod tests;
