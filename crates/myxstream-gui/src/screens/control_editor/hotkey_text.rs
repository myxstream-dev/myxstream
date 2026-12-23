//! How a stored hotkey reads in the recorder (`Ctrl+K`): modifiers in
//! title case joined to the key's label.

use serde_json::Value;

/// The display label of each named key.
const KEY_LABELS: &[(&str, &str)] = &[
    ("RETURN", "Return"),
    ("ESCAPE", "Esc"),
    ("BACKSPACE", "Backspace"),
    ("PAGEUP", "PgUp"),
    ("PAGEDOWN", "PgDown"),
    ("DELETE", "Del"),
    ("INSERT", "Ins"),
    ("SPACE", "Space"),
    ("TAB", "Tab"),
    ("COMMA", ","),
    ("PERIOD", "."),
    ("SLASH", "/"),
    ("SEMICOLON", ";"),
    ("EQUAL", "="),
    ("MINUS", "-"),
    ("APOSTROPHE", "'"),
    ("NUMBERSIGN", "#"),
    ("BRACKETLEFT", "["),
    ("BRACKETRIGHT", "]"),
    ("BACKSLASH", "\\"),
    ("GRAVE", "`"),
];

/// Title case: each run of letters starts upper case, the rest
/// lower case.
fn title(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut in_word = false;
    for character in text.chars() {
        if character.is_alphabetic() {
            if in_word {
                output.extend(character.to_lowercase());
            } else {
                output.extend(character.to_uppercase());
            }
            in_word = true;
        } else {
            output.push(character);
            in_word = false;
        }
    }
    output
}

/// `display(hotkey)`: `""` for no hotkey.
pub fn display(hotkey: &Value) -> String {
    let Some(hotkey) = hotkey.as_object() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for modifier in hotkey
        .get("mods")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let (family, side) = modifier.split_once('_').unwrap_or((modifier, ""));
        let label = match family {
            "CTRL" => "Ctrl".to_owned(),
            "ALT" => "Alt".to_owned(),
            "SHIFT" => "Shift".to_owned(),
            "SUPER" => "Super".to_owned(),
            other => title(other),
        };
        parts.push(match side {
            "" => label,
            "L" => format!("Left {label}"),
            _ => format!("Right {label}"),
        });
    }
    if let Some(key) = hotkey
        .get("key")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty())
    {
        if let Some(number) = key.strip_prefix("NUMPAD_") {
            parts.push(format!("Num {}", title(number)));
        } else if let Some((_, label)) = KEY_LABELS.iter().find(|(token, _)| *token == key) {
            parts.push((*label).to_owned());
        } else if key.chars().count() > 1 {
            parts.push(title(&key.replace('_', " ")));
        } else {
            parts.push(key.to_owned());
        }
    }
    parts.join("+")
}

#[cfg(test)]
mod tests;
