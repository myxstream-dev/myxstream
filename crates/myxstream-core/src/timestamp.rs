//! Offset-aware RFC 3339 timestamps.

use std::str::FromStr;

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::Error;

/// An offset-aware timestamp that can be represented as RFC 3339.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Timestamp(OffsetDateTime);

impl Timestamp {
    /// A guaranteed RFC 3339 timestamp for defensive fallbacks at system
    /// clock boundaries.
    pub const UNIX_EPOCH: Self = Self(OffsetDateTime::UNIX_EPOCH);

    /// Construct a timestamp after verifying its year and offset are valid
    /// RFC 3339 values. Nanosecond precision is retained.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TimestampFormat`] when `value` has a year outside the
    /// RFC 3339 range or an offset with non-minute precision.
    pub fn new(value: OffsetDateTime) -> Result<Self, Error> {
        value.format(&Rfc3339).map_err(Error::TimestampFormat)?;
        Ok(Self(value))
    }

    /// Parse an offset-aware RFC 3339 timestamp.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TimestampParse`] for malformed or offset-free text.
    pub fn parse(value: &str) -> Result<Self, Error> {
        OffsetDateTime::parse(value, &Rfc3339)
            .map_err(Error::TimestampParse)
            .and_then(Self::new)
    }

    /// Return the wrapped `time` value.
    #[must_use]
    pub const fn as_datetime(self) -> OffsetDateTime {
        self.0
    }

    /// Format this value as RFC 3339 using `time`'s standard formatter.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TimestampFormat`] if the stored value cannot be
    /// represented. Construction enforces the same constraint, so this also
    /// provides an explicit fallible boundary for callers.
    pub fn format_rfc3339(self) -> Result<String, Error> {
        self.0.format(&Rfc3339).map_err(Error::TimestampFormat)
    }
}

impl TryFrom<OffsetDateTime> for Timestamp {
    type Error = Error;

    fn try_from(value: OffsetDateTime) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<Timestamp> for OffsetDateTime {
    fn from(value: Timestamp) -> Self {
        value.0
    }
}

impl FromStr for Timestamp {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

impl std::fmt::Display for Timestamp {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let value = self.format_rfc3339().map_err(|_| std::fmt::Error)?;
        formatter.write_str(&value)
    }
}
