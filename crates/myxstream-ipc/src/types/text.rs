//! Text classes and the shared identifier-like strings (`ActionUuid`,
//! `Glyph`).

pub use myxstream_core::ids::is_forbidden_external;
use serde::{Deserialize, Serialize};

use super::{ValueError, string_wire_type};
use crate::error::Reason;

/// Extra rules a [`Text`] class can add, combined with `|`.
pub mod rules {
    /// Rejects CR and LF.
    pub const SINGLE_LINE: u8 = 1;
    /// Rejects `""`.
    pub const NON_EMPTY: u8 = 2;
    /// Rejects leading or trailing whitespace (Rust's Unicode `trim`).
    pub const TRIMMED: u8 = 4;
}

/// `Text(n)`: at most `MAX_CHARS` Unicode scalar values,
/// no NUL, plus the [`rules`] in `RULES`. `MAX_BYTES` adds the UTF-8 byte
/// bound of `Text(n, ≤ b bytes)`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Text<
    const MAX_CHARS: usize,
    const RULES: u8 = 0,
    const MAX_BYTES: usize = { usize::MAX },
>(String);

/// A single-line `Text(n)`.
pub type Line<const MAX_CHARS: usize> = Text<MAX_CHARS, { rules::SINGLE_LINE }>;

/// `Name`: trimmed, non-empty, single-line `Text(256)`.
pub type Name = Text<256, { rules::SINGLE_LINE | rules::NON_EMPTY | rules::TRIMMED }>;

/// `Sentence`: a daemon-generated display sentence; trimmed,
/// non-empty, single-line `Text(1024)`. Never carries plugin text.
pub type Sentence = Text<1024, { rules::SINGLE_LINE | rules::NON_EMPTY | rules::TRIMMED }>;

impl<const MAX_CHARS: usize, const RULES: u8, const MAX_BYTES: usize>
    Text<MAX_CHARS, RULES, MAX_BYTES>
{
    /// The text, if it belongs to the class.
    ///
    /// # Errors
    ///
    /// Returns `too_long`, `too_short` or `bad_format`.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueError> {
        let text = text.into();
        check_text(&text, MAX_CHARS, RULES, MAX_BYTES).map_err(ValueError::new)?;
        Ok(Self(text))
    }

    /// The text, by value.
    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }

    /// A member a doc trims before validating: the bounds apply
    /// to `raw` as received, then the trimmed text must belong to the class.
    ///
    /// # Errors
    ///
    /// Returns `too_long` when `raw` itself is over the bounds, otherwise
    /// the trimmed text's reason.
    pub fn trimmed(raw: &str) -> Result<Self, ValueError> {
        if exceeds(raw, MAX_CHARS, MAX_BYTES) {
            return Err(ValueError::new(Reason::TooLong));
        }
        Self::new(raw.trim())
    }

    /// The text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<const MAX_CHARS: usize, const RULES: u8, const MAX_BYTES: usize> AsRef<str>
    for Text<MAX_CHARS, RULES, MAX_BYTES>
{
    fn as_ref(&self) -> &str {
        &self.0
    }
}

string_wire_type!(Text<const MAX_CHARS: usize, const RULES: u8, const MAX_BYTES: usize>);

/// A request member that the daemon trims before validating:
/// decoding applies [`Text::trimmed`], so the bounds hold for the value as
/// received and the value kept is trimmed (it re-encodes byte-identically).
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct Trimmed<T>(pub T);

impl<'de, const MAX_CHARS: usize, const RULES: u8, const MAX_BYTES: usize> Deserialize<'de>
    for Trimmed<Text<MAX_CHARS, RULES, MAX_BYTES>>
{
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Text::trimmed(&raw)
            .map(Self)
            .map_err(|error| crate::codec::reject(error.reason()))
    }
}

fn exceeds(text: &str, max_chars: usize, max_bytes: usize) -> bool {
    text.len() > max_bytes || text.chars().nth(max_chars).is_some()
}

fn check_text(text: &str, max_chars: usize, rules: u8, max_bytes: usize) -> Result<(), Reason> {
    if exceeds(text, max_chars, max_bytes) {
        return Err(Reason::TooLong);
    }
    if rules & rules::NON_EMPTY != 0 && text.is_empty() {
        return Err(Reason::TooShort);
    }
    let multi_line = rules & rules::SINGLE_LINE == 0;
    if text.contains('\0') || (!multi_line && text.contains(['\r', '\n'])) {
        return Err(Reason::BadFormat);
    }
    if rules & rules::TRIMMED != 0 && text.trim() != text {
        return Err(Reason::BadFormat);
    }
    Ok(())
}

/// `ExternalText(n)`: a string that originates outside
/// myXstream and is shown in a trust, library or editor UI. Single-line,
/// trimmed, at most `MAX_CHARS` scalar values (and `MAX_BYTES` UTF-8 bytes),
/// without control, hidden or bidirectional-override characters.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ExternalText<const MAX_CHARS: usize, const MAX_BYTES: usize = { usize::MAX }>(String);

impl<const MAX_CHARS: usize, const MAX_BYTES: usize> ExternalText<MAX_CHARS, MAX_BYTES> {
    /// The text, if it belongs to the class.
    ///
    /// # Errors
    ///
    /// Returns `too_long` or `bad_format`.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueError> {
        let text = text.into();
        if exceeds(&text, MAX_CHARS, MAX_BYTES) {
            return Err(ValueError::new(Reason::TooLong));
        }
        if text.chars().any(is_forbidden_external) || text.trim() != text {
            return Err(ValueError::new(Reason::BadFormat));
        }
        Ok(Self(text))
    }

    /// The text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The text, by value.
    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }
}

string_wire_type!(ExternalText<const MAX_CHARS: usize, const MAX_BYTES: usize>);

type ActionUuidText = Text<255, { rules::SINGLE_LINE | rules::NON_EMPTY }>;

/// `ActionUuid`: an action identity from a manifest, non-empty,
/// single-line `Text(255)`, compared exactly and never case-folded.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct ActionUuid(ActionUuidText);

impl ActionUuid {
    /// The identity, if it is valid.
    ///
    /// # Errors
    ///
    /// Returns `too_long`, `too_short` or `bad_format`.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueError> {
        ActionUuidText::new(text).map(Self)
    }

    /// The identity.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

/// `Glyph`: an icon-set glyph name, `[a-z0-9-]{0,48}`.
#[derive(Clone, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Glyph(String);

impl Glyph {
    /// The glyph name, if it matches the grammar.
    ///
    /// # Errors
    ///
    /// Returns `too_long` or `bad_format`.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueError> {
        let text = text.into();
        if text.len() > 48 {
            return Err(ValueError::new(Reason::TooLong));
        }
        if !text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return Err(ValueError::new(Reason::BadFormat));
        }
        Ok(Self(text))
    }

    /// The glyph name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_wire_type!(Glyph);
