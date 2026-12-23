//! Exact text spellings of the external `PipeWire` contract.

use std::fmt::Write as _;

/// A quoted JSON string whose only literal characters are printable ASCII:
/// `"` and `\` are written `\"` and `\\`; newline, carriage return, tab,
/// backspace and form feed are written `\n`, `\r`, `\t`, `\b` and `\f`; every
/// other non-printable or non-ASCII character is written `\uXXXX` (lowercase
/// hex, UTF-16 surrogate pairs above the BMP). Used wherever the
/// specification says a value is JSON-quoted (display strings,
/// loopback props).
pub(crate) fn json_quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(character),
            other => {
                let mut units = [0_u16; 2];
                for unit in other.encode_utf16(&mut units) {
                    // Writing to a `String` cannot fail.
                    let _infallible = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests;
