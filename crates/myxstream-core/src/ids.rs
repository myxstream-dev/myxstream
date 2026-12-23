//! Stable identifiers and canonical internal content digests.

#[path = "ids/unicode_nfkd_ascii.rs"]
mod unicode_nfkd_ascii;

use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::Error;

const STABLE_ID_NAMESPACE: Uuid = Uuid::from_bytes([
    0xa4, 0xb6, 0xd8, 0xc4, 0xbf, 0xd3, 0x51, 0x00, 0x9d, 0x3a, 0x0a, 0x19, 0xd1, 0x56, 0x66, 0x70,
]);
const MAX_CANONICAL_DEPTH: usize = 128;

/// Maximum byte length of a desktop entry id.
pub const MAX_DESKTOP_ID_BYTES: usize = 255;

/// The virtual deck serial grammar shared by the catalogue and wire.
/// Accepts a lower-case hyphenated UUID or a `virtual_`-prefixed hex UUID.
#[must_use]
pub fn is_virtual_deck_serial(serial: &str) -> bool {
    let lower_hex = |text: &str| {
        text.bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    if let Some(hex) = serial.strip_prefix("virtual_") {
        return hex.len() == 32 && lower_hex(hex);
    }
    let mut groups = serial.split('-');
    [8, 4, 4, 4, 12].into_iter().all(|length| {
        groups
            .next()
            .is_some_and(|group| group.len() == length && lower_hex(group))
    }) && groups.next().is_none()
}

/// Admit a desktop entry id used by authoring, IPC and the desktop seam.
#[must_use]
pub fn is_desktop_id(id: &str) -> bool {
    id.len() <= MAX_DESKTOP_ID_BYTES
        && id
            .strip_suffix(".desktop")
            .is_some_and(|stem| !stem.is_empty())
        && id.trim() == id
        && !id
            .chars()
            .any(|character| character == '/' || is_forbidden_identifier_char(character))
}

/// The control, bidirectional and line-separator subset of the display-text rule, shared
/// by desktop entry ids and the external display-text rule.
#[must_use]
pub const fn is_forbidden_identifier_char(character: char) -> bool {
    matches!(
        character,
        '\u{0000}'..='\u{001F}'
            | '\u{007F}'..='\u{009F}'
            | '\u{061C}'
            | '\u{200E}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// Exclusions for external text and resource path components.
#[must_use]
pub const fn is_forbidden_external(character: char) -> bool {
    is_forbidden_identifier_char(character)
        || matches!(
            character,
            '\u{200B}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}' | '\u{FFFE}'..='\u{FFFF}'
        )
}

/// Fold a display name to the safe identifier.
///
/// The non-ASCII fold table is generated from a frozen
/// Unicode 16.0.0 database. This deliberately avoids following the host's or a
/// dependency's future Unicode version.
#[must_use]
pub fn sanitise_id(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    let mut whitespace = 0;
    let mut has_alphanumeric = false;
    let mut append = |byte: u8| {
        if is_id_whitespace(byte) {
            whitespace += 1;
            return;
        }
        // Only whitespace between two retained bytes becomes underscores.
        if whitespace != 0 && !cleaned.is_empty() {
            cleaned.extend(std::iter::repeat_n('_', whitespace));
        }
        whitespace = 0;
        match byte.to_ascii_lowercase() {
            lower @ (b'a'..=b'z' | b'0'..=b'9') => {
                has_alphanumeric = true;
                cleaned.push(char::from(lower));
            }
            _ => cleaned.push('_'),
        }
    };
    for character in raw.chars() {
        if let Ok(byte) = u8::try_from(character)
            && byte.is_ascii()
        {
            append(byte);
        } else if let Some(ascii) = unicode_nfkd_ascii::fold(character) {
            for &byte in ascii {
                append(byte);
            }
        }
    }

    if !has_alphanumeric {
        return String::from("unnamed");
    }
    // A short identifier need not hold on to a much larger input buffer.
    if cleaned.capacity() / 2 > cleaned.len() {
        cleaned.shrink_to_fit();
    }
    cleaned
}

/// Derive the stable UUID used by authoring records.
///
/// # Errors
///
/// Returns [`Error::EmptyParts`] when the iterator is empty, or
/// [`Error::Json`] if the internal identity tuple cannot be encoded.
pub fn stable_id<I, S>(parts: I) -> Result<Uuid, Error>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let parts: Vec<String> = parts
        .into_iter()
        .map(|part| part.as_ref().to_owned())
        .collect();
    if parts.is_empty() {
        return Err(Error::EmptyParts);
    }
    let encoded = serde_json::to_vec(&parts)?;

    Ok(Uuid::new_v5(&STABLE_ID_NAMESPACE, &encoded))
}

/// Hash a JSON value after recursively sorting object keys.
///
/// # Errors
///
/// Returns [`Error::NestingTooDeep`] before cloning if the value exceeds the
/// bounded internal nesting depth, or [`Error::Json`] if it cannot be encoded.
pub fn canonical_digest(value: &Value) -> Result<String, Error> {
    check_canonical_depth(value)?;
    // clone: canonical hashing sorts a private copy and never mutates caller data.
    sorted_digest(value.clone())
}

/// [`canonical_digest`] of a value the caller does not need afterwards: the keys are
/// sorted in place instead of in a copy, and the hashed bytes are the same.
///
/// # Errors
///
/// Returns [`Error::NestingTooDeep`] if the value exceeds the bounded
/// internal nesting depth, or [`Error::Json`] if it cannot be encoded.
pub fn canonical_digest_owned(value: Value) -> Result<String, Error> {
    check_canonical_depth(&value)?;
    sorted_digest(value)
}

fn sorted_digest(mut value: Value) -> Result<String, Error> {
    sort_object_keys(&mut value);
    let encoded = serde_json::to_vec(&value)?;
    Ok(hex::encode(Sha256::digest(encoded)))
}

/// Compute the package `treeSha256` from its pure file-inventory value.
///
/// # Errors
///
/// Returns [`Error::NestingTooDeep`] if the inventory exceeds the bounded
/// internal nesting depth, or [`Error::Json`] if it cannot be encoded.
pub fn tree_sha256(files: &Value) -> Result<String, Error> {
    canonical_digest(files)
}

fn sort_object_keys(value: &mut Value) {
    match value {
        Value::Array(values) => {
            for value in values {
                sort_object_keys(value);
            }
        }
        Value::Object(values) => {
            for value in values.values_mut() {
                sort_object_keys(value);
            }
            values.sort_keys();
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn check_canonical_depth(value: &Value) -> Result<(), Error> {
    let mut pending = vec![(value, 0_usize)];
    while let Some((value, depth)) = pending.pop() {
        if depth > MAX_CANONICAL_DEPTH {
            return Err(Error::NestingTooDeep {
                maximum: MAX_CANONICAL_DEPTH,
            });
        }

        match value {
            Value::Array(values) => {
                pending.extend(values.iter().map(|value| (value, depth + 1)));
            }
            Value::Object(values) => {
                pending.extend(values.values().map(|value| (value, depth + 1)));
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }
    Ok(())
}

/// ASCII whitespace and the four ASCII information separators.
const fn is_id_whitespace(byte: u8) -> bool {
    matches!(byte, 0x09..=0x0d | 0x1c..=0x20)
}

#[cfg(test)]
mod tests;
