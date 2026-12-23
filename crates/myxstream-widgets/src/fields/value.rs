//! Pure value projections of the registry: option strings, choices and
//! their sources, number scaling, the time-zone and lines text forms, and
//! audio targets.
//!
//! Nothing here builds a widget; the renderers and [`super::FieldState`]
//! share these so a stored value and its on-screen form cannot drift.

use myxstream_actions::schema::{Field, FieldType, MixChoices, Surface, TargetKind};
use serde_json::{Map, Number, Value};

use super::sources::{AudioTarget, FieldSources};
use crate::om::field::format_number_draft;

/// The value shown by a text input when it has no uncommitted draft.
pub(super) fn draft_field_text(kind: FieldType, value: &Value) -> String {
    match kind {
        FieldType::Timezones => timezones_text(value),
        FieldType::Color => value.as_str().unwrap_or("").to_ascii_uppercase(),
        _ => value.as_str().unwrap_or("").to_owned(),
    }
}

/// One offered choice: the string the select reports, its label and the
/// typed value it stores.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub value: String,
    pub label: String,
    pub stored: Value,
}

/// Option comparison uses unchanged strings, shortest round-trip numbers,
/// and the literals `true`, `false` and `null`.
#[must_use]
pub fn option_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.to_owned(),
        Value::Number(number) => number_string(number),
        Value::Bool(flag) => flag.to_string(),
        Value::Null => "null".to_owned(),
        Value::Array(_) | Value::Object(_) => String::new(),
    }
}

fn number_string(number: &Number) -> String {
    if let Some(integer) = number.as_i64() {
        return integer.to_string();
    }
    if let Some(integer) = number.as_u64() {
        return integer.to_string();
    }
    number
        .as_f64()
        .map_or_else(|| number.to_string(), format_number_draft)
}

/// The fixed option's
/// typed value when one matches, else the string itself (a source row).
#[must_use]
pub fn typed_option(field: &Field, chosen: &str) -> Value {
    field
        .options
        .iter()
        .find(|option| option_string(&option.value) == chosen)
        .map_or_else(
            || Value::String(chosen.to_owned()),
            // clone: the result owns its own copy of the borrowed text or value.
            |option| option.value.clone(),
        )
}

/// The fixed options shown
/// on `surface` (separators already dropped by the parser), then the
/// `source` rows.
#[must_use]
pub fn select_choices(
    field: &Field,
    surface: Surface,
    sources: &FieldSources,
    current: Option<&Value>,
) -> Vec<Choice> {
    let mut choices: Vec<Choice> = field
        .options_for(surface, current)
        .into_iter()
        .map(|option| {
            let value = option_string(&option.value);
            let display = option.display_label(sources.neutral_palette);
            let label = if display.is_empty() {
                // clone: the label falls back to the value text (`option.label || option.value`).
                value.clone()
            } else {
                // clone: the result owns its own copy of the borrowed text or value.
                display.to_owned()
            };
            Choice {
                value,
                label,
                // clone: the result owns its own copy of the borrowed text or value.
                stored: option.value.clone(),
            }
        })
        .collect();
    if let Some(source) = field.source.as_deref() {
        for choice in source_choices(source, sources) {
            if !choices
                .iter()
                .any(|existing| existing.value == choice.value)
            {
                choices.push(choice);
            }
        }
    }
    if let Some(value) = current.and_then(Value::as_str)
        && !value.is_empty()
        && !choices.iter().any(|choice| choice.value == value)
    {
        choices.push(Choice {
            value: value.to_owned(),
            label: value.to_owned(),
            stored: Value::String(value.to_owned()),
        });
    }
    choices
}

/// The choices a `source` supplies.
#[must_use]
pub fn source_choices(source: &str, sources: &FieldSources) -> Vec<Choice> {
    let string_choice = |value: String, label: String| Choice {
        // clone: the stored value is the reported string itself.
        stored: Value::String(value.clone()),
        value,
        label,
    };
    match source {
        "aiAgents" => sources
            .ai_agents
            .iter()
            // clone: each choice owns the record identity supplied by the editor source.
            .map(|row| string_choice(row.id.clone(), row.label().to_owned()))
            .collect(),
        "aiLimits" => sources
            .ai_limits
            .iter()
            // clone: each choice owns the limit identity supplied by the editor source.
            .map(|row| string_choice(row.id.clone(), row.label().to_owned()))
            .collect(),
        "applications" => sources
            .applications
            .iter()
            // clone: the result owns its own copy of the borrowed text or value.
            .map(|row| string_choice(row.id.clone(), row.label().to_owned()))
            .collect(),
        "browsers" => sources
            .browsers
            .iter()
            // clone: the result owns its own copy of the borrowed text or value.
            .map(|row| string_choice(row.id.clone(), row.label().to_owned()))
            .collect(),
        "hotkeyPresets" => sources
            .hotkey_presets
            .iter()
            .enumerate()
            .map(|(index, preset)| string_choice(index.to_string(), preset.menu_label()))
            .collect(),
        "decks" => sources
            .decks
            .iter()
            // clone: the result owns its own copy of the borrowed text or value.
            .map(|row| string_choice(row.id.clone(), row.label().to_owned()))
            .collect(),
        "virtualDecks" => sources
            .virtual_decks
            .iter()
            // clone: each choice owns the borrowed source identifier.
            .map(|row| string_choice(row.id.clone(), row.label().to_owned()))
            .collect(),
        "profiles" => sources
            .profiles
            .iter()
            .map(|row| {
                let label = if row.name.is_empty() {
                    "Unavailable profile".to_owned()
                } else {
                    // clone: the result owns its own copy of the borrowed text or value.
                    row.name.clone()
                };
                // clone: the result owns its own copy of the borrowed text or value.
                string_choice(row.id.clone(), label)
            })
            .collect(),
        "pages" => sources
            .pages
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let name = if row.name.is_empty() {
                    "Page"
                } else {
                    &row.name
                };
                // clone: the result owns its own copy of the borrowed text or value.
                string_choice(row.id.clone(), format!("{} · {name}", index + 1))
            })
            .collect(),
        "inputChannels" => sources
            .targets
            .iter()
            .filter(|row| row.kind == TargetKind::Input)
            .filter_map(|row| {
                let channel = row.channel_id.as_deref()?;
                let label = if row.name.is_empty() {
                    channel
                } else {
                    &row.name
                };
                Some(string_choice(channel.to_owned(), label.to_owned()))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The target choices of a `target` field: audiod's targets filtered by `kinds`, grouped and labelled as
/// Input, Output or Send. Pair choices cover every input × output pair.
#[must_use]
pub fn target_choices(field: &Field, sources: &FieldSources) -> Vec<Choice> {
    let pairs = field.mix_choices == Some(MixChoices::Pairs);
    let mut choices = Vec::new();
    for kind in [TargetKind::Input, TargetKind::Output, TargetKind::Mix] {
        for row in sources.targets.iter().filter(|row| row.kind == kind) {
            if !field.kinds.contains(&row.kind) || (pairs && row.kind == TargetKind::Mix) {
                continue;
            }
            if let Some(choice) = target_choice(row, &row.name) {
                choices.push(choice);
            }
        }
    }
    if pairs && field.kinds.contains(&TargetKind::Mix) {
        let inputs = sources
            .targets
            .iter()
            .filter(|row| row.kind == TargetKind::Input);
        for input in inputs {
            for output in sources
                .targets
                .iter()
                .filter(|row| row.kind == TargetKind::Output)
            {
                let pair = AudioTarget {
                    kind: TargetKind::Mix,
                    // clone: the pair names both ends' identifiers.
                    channel_id: input.channel_id.clone(),
                    // clone: the pair names both ends' identifiers.
                    mix_id: output.mix_id.clone(),
                    name: format!("{} → {}", input.name, output.name),
                };
                if let Some(choice) = target_choice(&pair, &pair.name) {
                    choices.push(choice);
                }
            }
        }
    }
    choices
}

fn target_choice(row: &AudioTarget, name: &str) -> Option<Choice> {
    let stored = row.to_value()?;
    let prefix = match row.kind {
        TargetKind::Input => "Input",
        TargetKind::Output => "Output",
        TargetKind::Mix => "Send",
    };
    Some(Choice {
        value: target_string(&stored)?,
        label: format!("{prefix} · {name}"),
        stored,
    })
}

/// The select string of a stored target: `input:<channelId>`,
/// `output:<mixId>`, `mix:<channelId>:<mixId>` (ids are `[A-Za-z0-9_-]`,
/// so `:` never occurs in them).
#[must_use]
pub fn target_string(value: &Value) -> Option<String> {
    let object = value.as_object()?;
    let text = |key: &str| object.get(key).and_then(Value::as_str);
    match text("kind")? {
        "input" => Some(format!("input:{}", text("channelId")?)),
        "output" => Some(format!("output:{}", text("mixId")?)),
        "mix" => Some(format!("mix:{}:{}", text("channelId")?, text("mixId")?)),
        _ => None,
    }
}

/// Whether a field's stored value counts as integral: `int`, and a
/// `slider` whose default is an integer.
#[must_use]
pub fn is_integral(field: &Field) -> bool {
    field.kind == FieldType::Int
        || (field.kind == FieldType::Slider
            && field
                .default
                .as_ref()
                .and_then(Value::as_number)
                .is_some_and(|number| number.is_i64() || number.is_u64()))
}

/// The display factor (`scale`; Volume steps: 100).
#[must_use]
pub fn scale(field: &Field) -> f64 {
    field
        .scale
        .as_ref()
        .and_then(Number::as_f64)
        .filter(|factor| factor.is_finite() && *factor != 0.0)
        .unwrap_or(1.0)
}

/// A stored number shown in display units. Scaled values are rounded to
/// nine decimals so `0.07 × 100` reads `7`, not `7.000000000000001`.
#[must_use]
pub fn display_number(field: &Field, stored: f64) -> f64 {
    let factor = scale(field);
    if (factor - 1.0).abs() < f64::EPSILON {
        stored
    } else {
        ((stored * factor) * 1e9).round() / 1e9
    }
}

/// The stored JSON number for a committed display value: integers for
/// integral fields (the schema refuses `7.0` there), else the quotient.
#[must_use]
pub fn stored_number(field: &Field, display: f64) -> Option<Value> {
    let stored = display / scale(field);
    if is_integral(field) {
        // Scale first, then round: an `int` with `scale` 10 shown as 40
        // stores 4.
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a clamped, rounded field value well inside i64"
        )]
        let integer = stored.round() as i64;
        return Some(Value::from(integer));
    }
    Number::from_f64(stored).map(Value::Number)
}

/// The stored number as an `f64` (`Number(value || 0)`).
#[must_use]
pub fn number_of(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0)
}

/// `timezones` as the text field shows it: `zone` or `zone=name`, joined by
/// `, `.
#[must_use]
pub fn timezones_text(value: &Value) -> String {
    value
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let zone = row.get("zone").and_then(Value::as_str)?;
                    let name = row.get("name").and_then(Value::as_str).unwrap_or("");
                    Some(if name.is_empty() {
                        zone.to_owned()
                    } else {
                        format!("{zone}={name}")
                    })
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

/// Parses the time-zone text back: comma
/// parts, trimmed, empties dropped, at most 32, `zone[=name]`.
#[must_use]
pub fn parse_timezones(text: &str) -> Value {
    Value::Array(
        text.split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .take(32)
            .map(|part| {
                let (zone, name) = part
                    .split_once('=')
                    .map_or((part, ""), |(zone, name)| (zone.trim(), name.trim()));
                let mut row = Map::new();
                row.insert("zone".to_owned(), Value::String(zone.to_owned()));
                row.insert("name".to_owned(), Value::String(name.to_owned()));
                Value::Object(row)
            })
            .collect(),
    )
}

/// `lines` as the editor shows them: one item per line.
#[must_use]
pub fn lines_text(value: &Value) -> String {
    value
        .as_array()
        .map(|lines| {
            lines
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// The editor text as `lines`: split on `\n`, empty lines dropped.
#[must_use]
pub fn parse_lines(text: &str) -> Value {
    Value::Array(
        text.split('\n')
            .filter(|line| !line.is_empty())
            .map(|line| Value::String(line.to_owned()))
            .collect(),
    )
}

/// `^#[0-9A-Fa-f]{6}$`.
#[must_use]
pub fn is_hex_colour(text: &str) -> bool {
    text.len() == 7
        && text.starts_with('#')
        && text.bytes().skip(1).all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod choice_source_tests;
