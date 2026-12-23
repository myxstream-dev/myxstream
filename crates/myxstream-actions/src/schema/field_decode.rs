//! Raw field decoding and schema grammar admission.

use serde::Deserialize;
use serde_json::{Map, Number, Value};

use super::{
    Controller, EffectiveDefault, Error, Field, FieldTab, FieldType, FieldZone,
    MAX_OPTION_PREVIEWS, MAX_OPTIONS, MixChoices, OptionItem, OptionPreview, PresetTarget, Surface,
    TargetKind, TextCommit, exact_number_member, has_duplicates, is_field_key, is_scalar,
    json_strict_eq, parse_visible_when, valid_text,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the strict raw grammar mirrors Field's independent boolean attributes"
)]
struct RawField {
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    file_key: Option<String>,
    #[serde(rename = "type")]
    kind: FieldType,
    #[serde(default)]
    label: String,
    #[serde(default, rename = "default")]
    _default: Value,
    #[serde(default)]
    effective_defaults: Vec<RawEffectiveDefault>,
    #[serde(default, deserialize_with = "decode_fixed_options")]
    options: Vec<RawOption>,
    #[serde(default)]
    retired_options: Map<String, Value>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default, rename = "min")]
    _minimum: Option<Number>,
    #[serde(default, rename = "max")]
    _maximum: Option<Number>,
    #[serde(default, rename = "step")]
    _step: Option<Number>,
    #[serde(default)]
    suffix: Option<String>,
    #[serde(default)]
    duration_format: bool,
    #[serde(default)]
    placeholder: Option<String>,
    #[serde(default)]
    helper: Option<String>,
    #[serde(default)]
    tooltip: Option<String>,
    #[serde(default = "default_max_length")]
    max_length: usize,
    #[serde(default)]
    commit: TextCommit,
    #[serde(default)]
    visible_when: Option<String>,
    #[serde(default)]
    controller: Option<Controller>,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    row: Option<String>,
    #[serde(default)]
    row_label: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    route: Option<String>,
    #[serde(default)]
    counter: Option<Value>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    step_wait: bool,
    #[serde(default)]
    hide_with_image: bool,
    #[serde(default, rename = "scale")]
    _scale: Option<Number>,
    #[serde(default)]
    show_in: Option<Vec<Surface>>,
    #[serde(default)]
    omit_when_hidden: bool,
    #[serde(default)]
    kinds: Vec<TargetKind>,
    #[serde(default)]
    mix_choices: Option<MixChoices>,
    #[serde(default)]
    writes: Option<String>,
    targets: Option<Vec<PresetTarget>>,
    #[serde(default)]
    fills_title: bool,
    #[serde(default)]
    option_preview: RawOptionPreview,
    #[serde(default)]
    max_items: Option<usize>,
    #[serde(default)]
    tab: FieldTab,
    #[serde(default)]
    zone: Option<FieldZone>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RawEffectiveDefault {
    #[serde(default)]
    when: Option<String>,
    value: Value,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawOption {
    Separator(String),
    Item(OptionItem),
}

fn decode_fixed_options<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<RawOption>, D::Error> {
    use myxstream_core::values::DeckColourRole;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    enum OptionSource {
        DeckPalette,
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Options {
        Fixed(Vec<RawOption>),
        Source(OptionSource),
    }

    match Options::deserialize(deserializer)? {
        Options::Fixed(options) => Ok(options),
        Options::Source(OptionSource::DeckPalette) => Ok(DeckColourRole::ALL
            .into_iter()
            .map(|role| {
                RawOption::Item(OptionItem {
                    value: Value::from(role.as_str()),
                    label: role.label().to_owned(),
                    neutral_label: (role.neutral_label() != role.label())
                        .then(|| role.neutral_label().to_owned()),
                    current_value_only: false,
                    group: None,
                    show_in: None,
                })
            })
            .collect()),
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(untagged)]
enum RawOptionPreview {
    Bool(bool),
    Kind(OptionPreviewKind),
}

impl Default for RawOptionPreview {
    fn default() -> Self {
        Self::Bool(false)
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum OptionPreviewKind {
    Swatch,
}

impl RawOptionPreview {
    const fn parsed(self) -> OptionPreview {
        match self {
            Self::Bool(false) => OptionPreview::None,
            Self::Bool(true) => OptionPreview::Face,
            Self::Kind(OptionPreviewKind::Swatch) => OptionPreview::Swatch,
        }
    }
}

fn default_max_length() -> usize {
    4096
}

#[expect(
    clippy::too_many_lines,
    reason = "keeping the complete bounded field grammar in one parser makes cross-field checks auditable"
)]
pub(super) fn parse_field(raw_value: Value) -> Result<Field, Error> {
    // clone: typed deserialisation consumes a copy while the field keeps its exact input.
    let raw: RawField = serde_json::from_value(raw_value.clone())
        .map_err(|error| Error::Schema(format!("schema field is invalid: {error}")))?;
    let stored = raw.kind.is_stored();
    let targets_declared = raw.targets.is_some();
    let targets = raw.targets.as_deref().unwrap_or_default();
    let has_default = raw_value
        .as_object()
        .is_some_and(|object| object.contains_key("default"));
    if stored && raw.key.as_deref().is_none_or(|key| !is_field_key(key)) {
        return Err(Error::Schema("schema field key is invalid".into()));
    }
    if raw.kind == FieldType::Sound {
        if raw.file_key.as_deref().is_none_or(|key| !is_field_key(key)) {
            return Err(Error::Schema("sound field fileKey is invalid".into()));
        }
    } else if raw.file_key.is_some() {
        return Err(Error::Schema(
            "fileKey is only valid on a sound field".into(),
        ));
    }
    if !stored
        && raw
            .key
            .as_deref()
            .is_some_and(|key| !key.is_empty() && !is_field_key(key))
    {
        return Err(Error::Schema("schema field key is invalid".into()));
    }
    if !valid_text(&raw.label, 128, true)
        || raw
            .source
            .as_deref()
            .is_some_and(|text| !valid_text(text, 64, false))
        || raw.max_length == 0
        || raw.max_length > 65_536
        || raw.options.len() > MAX_OPTIONS
        || raw
            .text
            .as_deref()
            .is_some_and(|text| !valid_text(text, 1024, true))
    {
        return Err(Error::Schema("schema field is invalid".into()));
    }
    let options = raw
        .options
        .into_iter()
        .filter_map(|option| match option {
            RawOption::Separator(separator) if separator == "--" => None,
            RawOption::Item(item)
                if is_scalar(&item.value)
                    && valid_text(&item.label, 128, true)
                    && item.neutral_label.as_deref().is_none_or(|label| {
                        valid_text(label, 128, false) && !item.label.is_empty()
                    })
                    && item
                        .show_in
                        .as_ref()
                        .is_none_or(|surfaces| !has_duplicates(surfaces)) =>
            {
                Some(Ok(item))
            }
            RawOption::Separator(_) | RawOption::Item(_) => {
                Some(Err(Error::Schema("option is invalid".into())))
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    // Separators are positions in the validated option list, not in the raw
    // mixed list. Recompute them without exposing the raw separator tokens as
    // choices.
    let mut option_separators = Vec::new();
    let mut option_index = 0;
    if let Some(raw_options) = raw_value.get("options").and_then(Value::as_array) {
        for option in raw_options {
            if option.as_str() == Some("--") {
                option_separators.push(option_index);
            } else {
                option_index += 1;
            }
        }
    }
    let visible_when = raw
        .visible_when
        .as_deref()
        .map(parse_visible_when)
        .transpose()?
        .unwrap_or_default();
    let effective_defaults = raw
        .effective_defaults
        .into_iter()
        .map(|entry| {
            Ok(EffectiveDefault {
                when: entry
                    .when
                    .as_deref()
                    .map(parse_visible_when)
                    .transpose()?
                    .unwrap_or_default(),
                value: entry.value,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    if has_default && !effective_defaults.is_empty() {
        return Err(Error::Schema(
            "a field has either a default or effectiveDefaults, never both".into(),
        ));
    }
    let show_in = raw
        .show_in
        .unwrap_or_else(|| vec![Surface::Editor, Surface::Child]);
    if has_duplicates(&show_in)
        || has_duplicates(&raw.kinds)
        || raw.kind == FieldType::Target && raw.kinds.is_empty()
        || raw.kind != FieldType::Target && (!raw.kinds.is_empty() || raw.mix_choices.is_some())
        || raw.mix_choices.is_some() && !raw.kinds.contains(&TargetKind::Mix)
        || raw.kind != FieldType::Lines && raw.max_items.is_some()
        || raw.commit != TextCommit::Debounce
            && !matches!(raw.kind, FieldType::Text | FieldType::Path)
        || raw.kind == FieldType::Sound
            && (has_default || raw.source.is_some() || options.is_empty())
        || raw.kind != FieldType::Presets && (raw.writes.is_some() || targets_declared)
        || raw.kind == FieldType::Presets && targets_declared && targets.is_empty()
        || raw.writes.is_some() && targets_declared
        || raw.writes.as_deref().is_some_and(|key| !is_field_key(key))
        || targets.len() > 8
        || targets
            .iter()
            .any(|target| !is_field_key(&target.key) || !valid_text(&target.label, 128, false))
        || has_duplicates(&targets.iter().map(|target| &target.key).collect::<Vec<_>>())
        || raw.fills_title && raw.kind != FieldType::Select
        || raw.option_preview.parsed() != OptionPreview::None
            && (raw.kind != FieldType::Select
                || raw.source.is_some()
                || options.is_empty()
                || options.len() > MAX_OPTION_PREVIEWS)
        || (raw.source.is_some() || raw.kind != FieldType::Select)
            && options
                .iter()
                .any(|option| option.neutral_label.is_some() || option.current_value_only)
        || raw
            .counter
            .as_ref()
            .is_some_and(|counter| !counter.is_object())
        || raw.tab == FieldTab::Appearance
            && (!stored
                || raw.hidden
                    && !(raw.kind == FieldType::Select
                        && raw.zone == Some(FieldZone::Face)
                        && matches!(raw.key.as_deref(), Some("background" | "plateColour"))))
        || raw.step_wait && raw.kind != FieldType::Int
        || raw.duration_format && raw.kind != FieldType::Int
        || raw.row.is_some()
            && !(raw.kind == FieldType::Checkbox
                || raw.kind == FieldType::Select
                    && raw.option_preview.parsed() == OptionPreview::Swatch)
        || raw.row_label.is_some() && raw.row.is_none()
        || raw
            .row
            .as_deref()
            .is_some_and(|row| !valid_text(row, 64, false))
        || raw
            .row_label
            .as_deref()
            .is_some_and(|label| !valid_text(label, 128, false))
        || raw.zone.is_some() && raw.tab != FieldTab::Appearance
        || raw.zone == Some(FieldZone::Icon) && raw.controller != Some(Controller::Keypad)
        || raw.hide_with_image
            && (raw.tab != FieldTab::Appearance || raw.zone != Some(FieldZone::Face))
        || !raw.retired_options.is_empty()
            && (!matches!(raw.kind, FieldType::Select | FieldType::Radio)
                || raw.source.is_some()
                || options.is_empty()
                || raw.retired_options.len() > 16
                || raw.retired_options.iter().any(|(retired, replacement)| {
                    !valid_text(retired, 255, false)
                        || options
                            .iter()
                            .any(|option| option.value.as_str() == Some(retired.as_str()))
                        || !options
                            .iter()
                            .any(|option| json_strict_eq(&option.value, replacement))
                }))
    {
        return Err(Error::Schema("schema field attributes are invalid".into()));
    }
    let writes = if raw.kind == FieldType::Presets && !targets_declared {
        Some(raw.writes.unwrap_or_else(|| "hotkey".into()))
    } else {
        None
    };
    let field = Field {
        key: raw.key,
        file_key: raw.file_key,
        kind: raw.kind,
        label: raw.label,
        default: if stored
            && !matches!(raw.kind, FieldType::Target | FieldType::Sound)
            && (has_default || effective_defaults.is_empty())
        {
            Some(raw_value.get("default").cloned().unwrap_or(Value::Null))
        } else {
            None
        },
        effective_defaults,
        options,
        retired_options: raw.retired_options,
        option_separators,
        source: raw.source,
        minimum: exact_number_member(&raw_value, "min"),
        maximum: exact_number_member(&raw_value, "max"),
        step: exact_number_member(&raw_value, "step"),
        zone: raw.zone,
        suffix: raw.suffix,
        duration_format: raw.duration_format,
        placeholder: raw.placeholder,
        helper: raw.helper,
        tooltip: raw.tooltip,
        max_length: raw.max_length,
        commit: raw.commit,
        visible_when,
        controller: raw.controller,
        group: raw.group,
        row: raw.row,
        row_label: raw.row_label,
        text: raw.text,
        route: raw.route,
        hidden: raw.hidden,
        step_wait: raw.step_wait,
        hide_with_image: raw.hide_with_image,
        scale: exact_number_member(&raw_value, "scale"),
        show_in,
        omit_when_hidden: raw.omit_when_hidden,
        kinds: raw.kinds,
        mix_choices: raw.mix_choices,
        writes,
        targets: raw.targets.unwrap_or_default(),
        fills_title: raw.fills_title,
        option_preview: raw.option_preview.parsed(),
        max_items: raw.max_items,
        tab: raw.tab,
        counter: raw.counter,
        raw: raw_value,
    };
    if field.is_stored() {
        if matches!(field.kind, FieldType::Target | FieldType::Sound) {
            if has_default {
                return Err(Error::Schema(
                    "target and sound fields must not declare a static default".into(),
                ));
            }
        } else if let Some(default) = field.default.as_ref() {
            field.validate_value(default).map_err(|_| {
                Error::Schema(format!(
                    "{}: default does not validate",
                    field.key.as_deref().unwrap_or("field")
                ))
            })?;
        }
        for entry in &field.effective_defaults {
            field.validate_value(&entry.value).map_err(|_| {
                Error::Schema(format!(
                    "{}: effective default does not validate",
                    field.key.as_deref().unwrap_or("field")
                ))
            })?;
        }
    }
    Ok(field)
}
