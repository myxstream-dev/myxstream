//! Compact-JSON byte counts of TOML values, for deterministic logical size
//! rules such as the 2 MiB `mixer-profiles.toml` snapshot cap.
//!
//! The count is the length of the value's compact JSON encoding (no spaces):
//! strings escape `"`, `\`, and control characters as JSON requires (`\n`,
//! `\t`, `\r`, `\b`, `\f` as two bytes, other C0 characters as `\u00XX`),
//! everything else is counted as its UTF-8 bytes; numbers use Rust's
//! shortest round-trip spelling (`{:?}` for floats, so `1.0`, `0.707`,
//! `1e20`); a non-finite float counts as `null`, as JSON cannot hold it; a
//! TOML date-time counts as a string of its TOML text. Nothing is
//! allocated in proportion to the value, and nested values are walked with
//! an explicit stack, never recursion on document-controlled depth.

use std::fmt;

use toml_edit::{Item, Value};

/// The compact JSON size of `text` as a JSON string, quotes included.
#[must_use]
pub fn json_string_size(text: &str) -> usize {
    // UTF-8 bytes already have their wire width. Only ASCII escapes add bytes.
    text.bytes()
        .fold(text.len().saturating_add(2), |size, byte| match byte {
            b'"' | b'\\' | b'\n' | b'\t' | b'\r' | 0x08 | 0x0c => size.saturating_add(1),
            0x00..=0x1f => size.saturating_add(5),
            _ => size,
        })
}

/// The compact JSON size of `value`: its shortest round-trip spelling, or
/// `null` (4 bytes) when it is not finite.
#[must_use]
pub fn json_f64_size(value: f64) -> usize {
    if value.is_finite() {
        display_len(format_args!("{value:?}"))
    } else {
        4
    }
}

/// The compact JSON size of `value` in decimal.
#[must_use]
pub fn json_i64_size(value: i64) -> usize {
    display_len(format_args!("{value}"))
}

/// The compact JSON size of an item: a table is an object, an array of
/// tables an array of objects.
pub(super) fn item_size(item: &Item) -> usize {
    let mut total = 0_usize;
    let mut stack: Vec<Node<'_>> = vec![Node::Item(item)];
    while let Some(node) = stack.pop() {
        let own = match node {
            Node::Item(Item::None) => 0,
            Node::Item(Item::Value(value)) | Node::Value(value) => match value {
                Value::String(text) => json_string_size(text.value()),
                Value::Integer(integer) => json_i64_size(*integer.value()),
                Value::Float(float) => json_f64_size(*float.value()),
                Value::Boolean(boolean) => {
                    if *boolean.value() {
                        4
                    } else {
                        5
                    }
                }
                Value::Datetime(datetime) => {
                    display_len(format_args!("{}", datetime.value())).saturating_add(2)
                }
                Value::Array(array) => {
                    stack.extend(array.iter().map(Node::Value));
                    container(array.len())
                }
                Value::InlineTable(table) => {
                    let mut keys = 0_usize;
                    for (name, member) in table {
                        keys = keys.saturating_add(json_string_size(name).saturating_add(1));
                        stack.push(Node::Value(member));
                    }
                    container(table.len()).saturating_add(keys)
                }
            },
            Node::Item(Item::Table(table)) => {
                let mut keys = 0_usize;
                for (name, member) in table {
                    keys = keys.saturating_add(json_string_size(name).saturating_add(1));
                    stack.push(Node::Item(member));
                }
                container(table.len()).saturating_add(keys)
            }
            Node::Item(Item::ArrayOfTables(array)) => {
                for table in array {
                    let mut keys = 0_usize;
                    for (name, member) in table {
                        keys = keys.saturating_add(json_string_size(name).saturating_add(1));
                        stack.push(Node::Item(member));
                    }
                    total = total
                        .saturating_add(container(table.len()))
                        .saturating_add(keys);
                }
                container(array.len())
            }
        };
        total = total.saturating_add(own);
    }
    total
}

/// A JSON array or object's brackets and the commas between its `len`
/// members.
fn container(len: usize) -> usize {
    2_usize.saturating_add(len.saturating_sub(1))
}

#[derive(Clone, Copy)]
enum Node<'a> {
    Item(&'a Item),
    Value(&'a Value),
}

/// The length of a formatted value, without allocating it.
fn display_len(arguments: fmt::Arguments<'_>) -> usize {
    struct Counter(usize);
    impl fmt::Write for Counter {
        fn write_str(&mut self, part: &str) -> fmt::Result {
            self.0 = self.0.saturating_add(part.len());
            Ok(())
        }
    }
    let mut counter = Counter(0);
    // Writing to a counter cannot fail; a formatting error would only
    // shorten the count, which no caller relies on being an upper bound.
    let _ignored = fmt::Write::write_fmt(&mut counter, arguments);
    counter.0
}
