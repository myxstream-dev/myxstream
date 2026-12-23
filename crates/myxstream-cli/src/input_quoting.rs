//! Input quoting for grammar and local errors.

use std::fmt::Write as _;

use crate::unicode_classes::NON_PRINTABLE;

/// Quote input with single quotes unless the text contains `'`
/// and no `"`; `\\`, the quote, `\t`, `\n`, `\r` escaped; other
/// non-printable characters as `\xhh`, `\uhhhh` or `\Uhhhhhhhh`.
pub(crate) fn str_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ if character == quote => {
                out.push('\\');
                out.push(character);
            }
            _ if !is_printable(character) => {
                let code = u32::from(character);
                let _ = if code <= 0xFF {
                    write!(out, "\\x{code:02x}")
                } else if code <= 0xFFFF {
                    write!(out, "\\u{code:04x}")
                } else {
                    write!(out, "\\U{code:08x}")
                };
            }
            _ => out.push(character),
        }
    }
    out.push(quote);
    out
}

/// Whether the character can be printed without a numeric escape.
fn is_printable(character: char) -> bool {
    let code = u32::from(character);
    let index = NON_PRINTABLE.partition_point(|(start, _)| *start <= code);
    index
        .checked_sub(1)
        .and_then(|found| NON_PRINTABLE.get(found))
        .is_none_or(|(_, end)| code > *end)
}

#[cfg(test)]
mod tests;
