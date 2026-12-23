//! `TopicName` and `FeatureToken`.

use super::{ValueError, string_wire_type};
use crate::error::Reason;

/// Maximum UTF-8 length of a topic name.
const MAX_TOPIC_BYTES: usize = 64;
/// Maximum length of a feature token: one leading letter plus 63.
const MAX_FEATURE_BYTES: usize = 64;

/// A topic name: lowerCamel segments
/// `[a-z][a-zA-Z0-9]*` joined by `.`, at most 64 bytes. Whether the daemon
/// serves the topic is its allow-list's business, not this type's.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TopicName(String);

impl TopicName {
    /// The name, if it matches the topic grammar.
    ///
    /// # Errors
    ///
    /// Returns `too_long` past 64 bytes and `bad_format` for any other
    /// grammar violation.
    pub fn new(name: impl Into<String>) -> Result<Self, ValueError> {
        let name = name.into();
        if name.len() > MAX_TOPIC_BYTES {
            return Err(ValueError::new(Reason::TooLong));
        }
        if name.split('.').all(is_lower_camel_segment) {
            Ok(Self(name))
        } else {
            Err(ValueError::new(Reason::BadFormat))
        }
    }

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_wire_type!(TopicName);

/// A `system.hello` feature token: `^[a-z][a-zA-Z0-9.]{0,63}$`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FeatureToken(String);

impl FeatureToken {
    /// The token, if it matches the feature grammar.
    ///
    /// # Errors
    ///
    /// Returns `too_long` past 64 bytes and `bad_format` for any other
    /// grammar violation (including the empty string).
    pub fn new(token: impl Into<String>) -> Result<Self, ValueError> {
        let token = token.into();
        if token.len() > MAX_FEATURE_BYTES {
            return Err(ValueError::new(Reason::TooLong));
        }
        let mut bytes = token.bytes();
        let valid = bytes.next().is_some_and(|first| first.is_ascii_lowercase())
            && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'.');
        if valid {
            Ok(Self(token))
        } else {
            Err(ValueError::new(Reason::BadFormat))
        }
    }

    /// The token.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_wire_type!(FeatureToken);

fn is_lower_camel_segment(segment: &str) -> bool {
    let mut bytes = segment.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests;
