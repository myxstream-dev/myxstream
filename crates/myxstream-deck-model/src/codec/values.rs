//! Bounded value types of the deck store records (text classes whose
//! stored bounds equal the wire's).
//!
//! Each type checks its rule in its constructor, so a record built from
//! these types holds its per-value bounds by construction; the codecs check
//! only counts, cross-member rules, identities and references on top.

use std::fmt;

use myxstream_core::ids::is_forbidden_external;

/// Extra rules a [`Text`] class can add, combined with `|`.
pub mod rules {
    /// Rejects CR and LF.
    pub const SINGLE_LINE: u8 = 1;
    /// Rejects `""`.
    pub const NON_EMPTY: u8 = 2;
    /// Rejects leading or trailing whitespace (Rust's Unicode `trim`).
    pub const TRIMMED: u8 = 4;
}

/// `Text(n)`: at most `MAX_CHARS` Unicode scalar values, no NUL,
/// plus the [`rules`] in `RULES`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Text<const MAX_CHARS: usize, const RULES: u8 = 0>(String);

/// `Name`: trimmed, non-empty, single-line `Text(256)`.
pub type Name = Text<256, { rules::SINGLE_LINE | rules::NON_EMPTY | rules::TRIMMED }>;

/// `ActionUuid` (`action.uuid`): non-empty,
/// single-line `Text(255)`, compared exactly.
pub type ActionUuid = Text<255, { rules::SINGLE_LINE | rules::NON_EMPTY }>;

impl<const MAX_CHARS: usize, const RULES: u8> Text<MAX_CHARS, RULES> {
    /// The text, if it belongs to the class.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        valid_text(&text, MAX_CHARS, RULES).then_some(Self(text))
    }

    /// `""`, for the classes that admit it.
    #[must_use]
    pub const fn empty() -> Self {
        const {
            assert!(
                RULES & rules::NON_EMPTY == 0,
                "a non-empty text class has no empty value"
            );
        }
        Self(String::new())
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

impl<const MAX_CHARS: usize, const RULES: u8> fmt::Display for Text<MAX_CHARS, RULES> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

fn exceeds(text: &str, max_chars: usize) -> bool {
    text.chars().nth(max_chars).is_some()
}

fn valid_text(text: &str, max_chars: usize, rules: u8) -> bool {
    !exceeds(text, max_chars)
        && (rules & rules::NON_EMPTY == 0 || !text.is_empty())
        && !text.contains('\0')
        && (rules & rules::SINGLE_LINE == 0 || !text.contains(['\r', '\n']))
        && (rules & rules::TRIMMED == 0 || text.trim() == text)
}

/// `ExternalText(n)`: single-line, trimmed, at most `MAX_CHARS`
/// scalar values, without control, hidden or bidirectional-override
/// characters. Strings that come from an external archive (icon packs).
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ExternalText<const MAX_CHARS: usize>(String);

impl<const MAX_CHARS: usize> ExternalText<MAX_CHARS> {
    /// The text, if it belongs to the class.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        let valid = !exceeds(&text, MAX_CHARS)
            && !text.chars().any(is_forbidden_external)
            && text.trim() == text;
        valid.then_some(Self(text))
    }

    /// The text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// An integer in `MIN…MAX` (inclusive).
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Int<const MIN: i64, const MAX: i64>(i64);

impl<const MIN: i64, const MAX: i64> Int<MIN, MAX> {
    /// The value, if it is in range.
    #[must_use]
    pub const fn new(value: i64) -> Option<Self> {
        if value >= MIN && value <= MAX {
            Some(Self(value))
        } else {
            None
        }
    }

    /// `value` clamped into range, for constant defaults.
    #[must_use]
    pub const fn clamped(value: i64) -> Self {
        if value < MIN {
            Self(MIN)
        } else if value > MAX {
            Self(MAX)
        } else {
            Self(value)
        }
    }

    /// The value.
    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }

    /// The value as an index or count (every range used here is
    /// non-negative where this is called; a negative value reads as 0).
    #[must_use]
    pub fn as_usize(self) -> usize {
        usize::try_from(self.0).unwrap_or(0)
    }
}

impl<const MIN: i64, const MAX: i64> fmt::Display for Int<MIN, MAX> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// The largest `Count`/`Revision`: 2^53 − 1.
pub const MAX_REVISION: i64 = (1_i64 << 53) - 1;

/// `Revision`: 0…2^53 − 1.
pub type Revision = Int<0, MAX_REVISION>;

impl Revision {
    /// Revision 0, the default.
    pub const ZERO: Self = Self::clamped(0);

    /// The next revision, or `None` when the bound is exhausted (a mutation
    /// that would pass it is refused, `limit_exceeded` on the wire).
    #[must_use]
    pub const fn next(self) -> Option<Self> {
        Self::new(self.0 + 1)
    }
}

impl Default for Revision {
    fn default() -> Self {
        Self::ZERO
    }
}

/// Defines a closed string enum with its exact stored spellings.
macro_rules! string_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident { $($(#[$vmeta:meta])* $variant:ident = $text:literal,)+ }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub enum $name {
            $($(#[$vmeta])* $variant,)+
        }

        impl $name {
            /// Every value, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)+];

            /// The stored spelling.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }

            /// The value with this exact spelling.
            #[must_use]
            pub fn parse(text: &str) -> Option<Self> {
                match text {
                    $($text => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl crate::codec::fields::StringEnum for $name {
            fn parse_str(text: &str) -> Option<Self> {
                Self::parse(text)
            }

            fn spelling(self) -> &'static str {
                self.as_str()
            }
        }
    };
}

pub(crate) use string_enum;

string_enum! {
    /// How an image fills its area.
    pub enum Fit {
        /// `fit`
        Fit = "fit",
        /// `fill`
        Fill = "fill",
        /// `stretch`
        Stretch = "stretch",
        /// `tile`
        Tile = "tile",
        /// `center`
        Center = "center",
    }
}

/// `[a-z0-9-]{1,64}`: a screensaver theme, source or poster id.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ThemeToken(String);

impl ThemeToken {
    /// The token, if it matches the grammar.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        let valid = (1..=64).contains(&text.len())
            && text
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
        valid.then_some(Self(text))
    }

    /// The token.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests;
