//! The display rule for daemon strings.

use std::borrow::Cow;

/// Replaces every C0 control (U+0000–U+001F), DEL (U+007F), C1 control
/// (U+0080–U+009F) and bidirectional control with U+FFFD, for showing a
/// daemon string (an error `message`, a string rendered from `data`) to a
/// person. The bidirectional controls are those of the
/// `ExternalText` exclusion list: U+061C, U+200E–U+200F,
/// U+202A–U+202E and U+2066–U+2069. `--json` output does not use this.
#[must_use]
pub fn sanitise_for_display(text: &str) -> Cow<'_, str> {
    if text.chars().any(is_replaced) {
        Cow::Owned(
            text.chars()
                .map(|character| {
                    if is_replaced(character) {
                        char::REPLACEMENT_CHARACTER
                    } else {
                        character
                    }
                })
                .collect(),
        )
    } else {
        Cow::Borrowed(text)
    }
}

/// A path inside a suggested shell command, as every product surface
/// shows it (the command line and the GUI store banner): sanitised for display, then wrapped in
/// POSIX single quotes, each `'` written as `'\''`, when it holds any
/// character outside `[A-Za-z0-9_./-]`; otherwise as is.
#[must_use]
pub fn quote_path_for_command(path: &str) -> String {
    let text = sanitise_for_display(path);
    let plain = !text.is_empty()
        && text.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '.' | '/' | '-')
        });
    if plain {
        text.into_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

const fn is_replaced(character: char) -> bool {
    matches!(
        character,
        '\u{0000}'..='\u{001F}'
            | '\u{007F}'..='\u{009F}'
            | '\u{061C}'
            | '\u{200E}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
    )
}

#[cfg(test)]
mod tests;
