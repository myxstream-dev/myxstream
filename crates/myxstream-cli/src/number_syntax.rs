//! CLI number syntax and negative-number token detection.
//!
//! Both parsers map Unicode decimal digits and non-ASCII whitespace to their
//! ASCII equivalents. They trim surrounding ASCII whitespace and accept `_`
//! only between digits.

use crate::unicode_classes::{DECIMAL_ZEROS, SPACES};

/// The value of a Unicode decimal digit.
pub(crate) fn decimal_value(character: char) -> Option<u8> {
    let code = u32::from(character);
    let index = DECIMAL_ZEROS.partition_point(|zero| *zero <= code);
    let zero = DECIMAL_ZEROS.get(index.checked_sub(1)?)?;
    let offset = code.checked_sub(*zero)?;
    u8::try_from(offset).ok().filter(|value| *value <= 9)
}

/// Whether the character belongs to the CLI whitespace class.
pub(crate) fn is_space(character: char) -> bool {
    SPACES.binary_search(&u32::from(character)).is_ok()
}

/// A negative-number token starts with `-`, an optional `.`, and a Unicode
/// decimal digit. The rest of the token does not affect classification.
pub(crate) fn looks_like_negative_number(token: &str) -> bool {
    let mut chars = token.chars();
    if chars.next() != Some('-') {
        return false;
    }
    match chars.next() {
        Some('.') => chars
            .next()
            .is_some_and(|next| decimal_value(next).is_some()),
        Some(next) => decimal_value(next).is_some(),
        None => false,
    }
}

/// An integer has canonical decimal text of arbitrary length and an `i64`
/// value when it fits.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DecimalInteger {
    text: String,
    value: Option<i64>,
}

impl DecimalInteger {
    /// The value, when it fits an `i64`.
    pub(crate) const fn as_i64(&self) -> Option<i64> {
        self.value
    }

    /// Canonical decimal text without leading zeroes or a leading plus sign.
    pub(crate) fn as_str(&self) -> &str {
        &self.text
    }

    pub(crate) fn from_i64(value: i64) -> Self {
        Self {
            text: value.to_string(),
            value: Some(value),
        }
    }
}

/// Map non-ASCII decimals to ASCII digits and non-ASCII whitespace to spaces.
/// Preserve other characters for validation. U+001C through U+001F belong to
/// the whitespace class but are outside the numeric grammar.
fn transform(raw: &str) -> String {
    raw.chars()
        .map(|character| {
            if u32::from(character) < 127 {
                character
            } else if is_space(character) {
                ' '
            } else if let Some(value) = decimal_value(character) {
                char::from(b'0' + value)
            } else {
                character
            }
        })
        .collect()
}

/// Whitespace accepted at the edges of a normalised number.
const fn is_ascii_space(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

/// Remove `_` separators and reject any outside a pair of digits.
fn strip_underscores(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    for (index, character) in chars.iter().enumerate() {
        if *character == '_' {
            let before = index
                .checked_sub(1)
                .and_then(|previous| chars.get(previous));
            let after = chars.get(index + 1);
            let between =
                before.is_some_and(char::is_ascii_digit) && after.is_some_and(char::is_ascii_digit);
            if !between {
                return None;
            }
        } else {
            out.push(*character);
        }
    }
    Some(out)
}

/// Parse a signed decimal integer and canonicalise all spellings of zero to `0`.
pub(crate) fn parse_int(raw: &str) -> Option<DecimalInteger> {
    let transformed = transform(raw);
    let text = transformed.trim_matches(is_ascii_space);
    let (negative, body) = match text.as_bytes().first() {
        Some(b'-') => (true, text.get(1..)?),
        Some(b'+') => (false, text.get(1..)?),
        _ => (false, text),
    };
    if body.is_empty()
        || !body
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'_')
    {
        return None;
    }
    let digits = strip_underscores(body)?;
    let trimmed = digits.trim_start_matches('0');
    let magnitude = if trimmed.is_empty() { "0" } else { trimmed };
    let text = if negative && magnitude != "0" {
        format!("-{magnitude}")
    } else {
        magnitude.to_owned()
    };
    let value = text.parse::<i64>().ok();
    Some(DecimalInteger { text, value })
}

/// Parse a signed floating-point value. Overflow yields signed infinity.
/// Accept `inf`, `infinity` and `nan` in any case, with an optional sign.
pub(crate) fn parse_float(raw: &str) -> Option<f64> {
    let transformed = transform(raw);
    let text = transformed.trim_matches(is_ascii_space);
    let text = strip_underscores(text)?;
    let unsigned = text
        .strip_prefix('+')
        .or_else(|| text.strip_prefix('-'))
        .unwrap_or(&text);
    let lower = unsigned.to_ascii_lowercase();
    if matches!(lower.as_str(), "inf" | "infinity" | "nan") {
        let value = if lower == "nan" {
            f64::NAN
        } else {
            f64::INFINITY
        };
        return Some(if text.starts_with('-') { -value } else { value });
    }
    if !is_decimal_literal(unsigned) {
        return None;
    }
    text.parse::<f64>().ok()
}

/// An unsigned mantissa needs at least one digit and allows a decimal point.
/// An optional `e` or `E` exponent allows a sign and requires digits.
fn is_decimal_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut mantissa_digits = 0;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
        mantissa_digits += 1;
    }
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
            mantissa_digits += 1;
        }
    }
    if mantissa_digits == 0 {
        return false;
    }
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'+' | b'-')) {
            index += 1;
        }
        let start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == start {
            return false;
        }
    }
    index == bytes.len()
}

/// Round a finite value to the nearest integer, breaking ties towards even.
pub(crate) fn round_half_even(value: f64) -> f64 {
    value.round_ties_even()
}

#[cfg(test)]
mod tests;
