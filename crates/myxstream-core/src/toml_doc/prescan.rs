//! A linear lexical pre-scan that bounds the size of the document tree
//! before `toml_edit` builds it (the item budget).
//!
//! `toml_edit` holds every key, value, array, inline table and table in a
//! node of a few hundred bytes, whatever its length in the file, so a file
//! of tiny items costs far more memory than its byte cap suggests. The scan
//! counts **items**: every `[` and `{` outside strings and comments, and
//! every token (a quoted string, or a run of characters other than
//! whitespace and ``=,.[]{}#"'``). Every node of a parsed document starts at
//! one of these, so the count is never below the number of nodes; a float
//! such as `0.707` or a fractional time counts twice. Comments and
//! whitespace count nothing. The scan allocates nothing and reads each byte
//! at most once; on text that is not valid TOML it still terminates, and
//! the parser rejects the text afterwards.

/// The number of items in `text`, as defined in the module documentation.
#[must_use]
pub fn count_items(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut count = 0_usize;
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        at = match byte {
            b'#' => skip_line(bytes, at),
            b'[' | b'{' => {
                count = count.saturating_add(1);
                at + 1
            }
            b'"' => {
                count = count.saturating_add(1);
                skip_string(bytes, at, b'"', true)
            }
            b'\'' => {
                count = count.saturating_add(1);
                skip_string(bytes, at, b'\'', false)
            }
            _ if is_separator(byte) => at + 1,
            _ => {
                count = count.saturating_add(1);
                skip_token(bytes, at)
            }
        };
    }
    count
}

fn is_separator(byte: u8) -> bool {
    matches!(
        byte,
        b' ' | b'\t' | b'\r' | b'\n' | b'=' | b',' | b'.' | b']' | b'}'
    )
}

fn skip_line(bytes: &[u8], from: usize) -> usize {
    bytes
        .iter()
        .skip(from)
        .position(|byte| *byte == b'\n')
        .map_or(bytes.len(), |offset| from + offset + 1)
}

fn skip_token(bytes: &[u8], from: usize) -> usize {
    bytes
        .iter()
        .skip(from)
        .position(|byte| is_separator(*byte) || matches!(byte, b'#' | b'[' | b'{' | b'"' | b'\''))
        .map_or(bytes.len(), |offset| from + offset)
}

/// Skips a string starting at `from` (its opening quote) and returns the
/// index after it. A tripled quote opens a multi-line string that ends at
/// the next tripled quote (plus up to two more quotes, which belong to the
/// content); a single quote ends at the next quote or at the line's end.
/// Basic strings (`escapes`) skip the character after a backslash.
fn skip_string(bytes: &[u8], from: usize, quote: u8, escapes: bool) -> usize {
    let tripled = bytes.get(from + 1) == Some(&quote) && bytes.get(from + 2) == Some(&quote);
    let mut at = if tripled { from + 3 } else { from + 1 };
    while let Some(&byte) = bytes.get(at) {
        if escapes && byte == b'\\' {
            at += 2;
            continue;
        }
        if !tripled && byte == b'\n' {
            return at;
        }
        if byte == quote {
            if !tripled {
                return at + 1;
            }
            if bytes.get(at + 1) == Some(&quote) && bytes.get(at + 2) == Some(&quote) {
                let mut end = at + 3;
                for _ in 0..2 {
                    if bytes.get(end) == Some(&quote) {
                        end += 1;
                    }
                }
                return end;
            }
        }
        at += 1;
    }
    bytes.len()
}
