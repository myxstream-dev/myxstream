//! `JsonPointer` for `data.path` (RFC 6901).

use std::fmt;

use serde::{Serialize, Serializer};

use crate::limits::MAX_JSON_POINTER_BYTES;

/// Longest member-name segment written verbatim.
const MAX_VERBATIM_SEGMENT_BYTES: usize = 128;
/// The segment written for anything that is not safe to echo.
const REDACTED: &str = "*";

/// A sanitised JSON Pointer relative to `params` (or to the decoded object);
/// `""` is the object itself.
///
/// A member-name segment is written verbatim only when it is 1–128 bytes of
/// `[A-Za-z0-9._-]`: that covers every declared lowerCamel member name and
/// every admitted identifier (`Id`, `AudioId`, `PackageId`). Anything else is
/// written `*`, so `data.path` never echoes untrusted text. The
/// whole pointer is at most 1024 bytes; a deeper path ends in `/*`.
#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub struct JsonPointer {
    text: String,
    truncated: bool,
}

impl JsonPointer {
    /// The empty pointer, naming the object itself.
    #[must_use]
    pub fn root() -> Self {
        Self::default()
    }

    /// Appends a member-name segment.
    #[must_use]
    pub fn key(mut self, name: &str) -> Self {
        self.push_key(name);
        self
    }

    /// Appends an array-index segment.
    #[must_use]
    pub fn index(mut self, index: usize) -> Self {
        self.push_index(index);
        self
    }

    /// Appends a member-name segment in place.
    pub fn push_key(&mut self, name: &str) {
        if is_verbatim_segment(name) {
            self.push_segment(name);
        } else {
            self.push_segment(REDACTED);
        }
    }

    /// Appends an array-index segment in place.
    pub fn push_index(&mut self, index: usize) {
        self.push_segment(&index.to_string());
    }

    fn push_segment(&mut self, segment: &str) {
        if self.truncated {
            return;
        }
        // Leave room for a final "/*" marker when a later segment is cut.
        let budget = MAX_JSON_POINTER_BYTES.saturating_sub(2);
        let needed = self
            .text
            .len()
            .saturating_add(1)
            .saturating_add(segment.len());
        if needed <= budget {
            self.text.push('/');
            self.text.push_str(segment);
        } else {
            self.text.push('/');
            self.text.push_str(REDACTED);
            self.truncated = true;
        }
    }

    /// The pointer text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

fn is_verbatim_segment(name: &str) -> bool {
    (1..=MAX_VERBATIM_SEGMENT_BYTES).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

impl fmt::Display for JsonPointer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.text)
    }
}

impl Serialize for JsonPointer {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text)
    }
}

#[cfg(test)]
mod tests;
