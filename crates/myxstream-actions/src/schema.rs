//! The built-in action settings grammar.
//!
//! - `tests`: Settings grammar and validation tests.
//! - `field_decode`: Raw field decoding and schema grammar admission.

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};

use crate::{Controller, Error, Settings};

/// One fixed validator refusal and its user-facing editor sentence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextRefusal {
    pub raw: &'static str,
    pub sentence: &'static str,
}

/// A control character in a single-line schema field.
pub const SCHEMA_TEXT_INVALID: TextRefusal = TextRefusal {
    raw: "schema text contains control characters",
    sentence: "Text cannot contain control characters.",
};
/// A multiline schema value which exceeds the stored UTF-8 byte bound.
pub const SCHEMA_AREA_BYTES_INVALID: TextRefusal = TextRefusal {
    raw: "schema textarea exceeds 16384 UTF-8 bytes",
    sentence: "Text is not valid.",
};
/// Run Command's executable-path bound.
pub const EXECUTABLE_TEXT_LIMIT: TextRefusal = TextRefusal {
    raw: "executable must be 4096 characters or fewer",
    sentence: "Program is limited to 4096 characters.",
};
/// Run Command's starting-directory bound.
pub const START_IN_TEXT_LIMIT: TextRefusal = TextRefusal {
    raw: "startIn must be 4096 characters or fewer",
    sentence: "Start in is limited to 4096 characters.",
};
/// Website's web-address bound.
pub const URL_TEXT_LIMIT: TextRefusal = TextRefusal {
    raw: "url must be 2048 characters or fewer",
    sentence: "URL is limited to 2048 characters.",
};
/// World Clock's time-zone bound.
pub const ZONE_TEXT_LIMIT: TextRefusal = TextRefusal {
    raw: "zone must be 64 characters or fewer",
    sentence: "Time zone is limited to 64 characters.",
};
/// Text action's multiline character bound.
pub const TEXT_AREA_LIMIT: TextRefusal = TextRefusal {
    raw: "text must be 4096 characters or fewer",
    sentence: "Text is limited to 4096 characters.",
};
const OTHER_TEXT_LIMIT: TextRefusal = TextRefusal {
    raw: "schema text exceeds its declared limit",
    sentence: "Text exceeds its declared character limit.",
};

/// The bounded field's fixed over-length refusal. Built-in rows name their
/// label and exact limit; imported schema rows retain a bounded fallback.
#[must_use]
pub fn text_limit_refusal(key: &str, maximum: usize) -> TextRefusal {
    match (key, maximum) {
        ("executable", 4096) => EXECUTABLE_TEXT_LIMIT,
        ("startIn", 4096) => START_IN_TEXT_LIMIT,
        ("url", 2048) => URL_TEXT_LIMIT,
        ("zone", 64) => ZONE_TEXT_LIMIT,
        ("text", 4096) => TEXT_AREA_LIMIT,
        _ => OTHER_TEXT_LIMIT,
    }
}

const MAX_FIELDS: usize = 64;
const MAX_OPTIONS: usize = 128;
/// The most options an `optionPreview` select may declare: one
/// `deck.authoring.previewOptions` reply carries a preview per option.
pub const MAX_OPTION_PREVIEWS: usize = 16;

/// A validated settings schema together with its exact raw field objects.
#[derive(Clone, Debug, PartialEq)]
pub struct Schema {
    fields: Vec<Field>,
}

impl Schema {
    /// Parses the strict settings grammar while retaining each raw field object.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Schema`] when the grammar, defaults, or references are invalid.
    #[expect(
        clippy::too_many_lines,
        reason = "one pass keeps the strict field grammar and its cross-field references together"
    )]
    pub fn parse(raw: Vec<Value>) -> Result<Self, Error> {
        if raw.len() > MAX_FIELDS {
            return Err(Error::Schema(
                "schema must be a list of at most 64 fields".into(),
            ));
        }
        let fields = raw
            .into_iter()
            .map(parse_field)
            .collect::<Result<Vec<_>, _>>()?;
        if fields.iter().filter(|field| field.step_wait).count() > 1 {
            return Err(Error::Schema(
                "schema must declare at most one stepWait field".into(),
            ));
        }
        let mut rows: HashMap<&str, (&Field, usize)> = HashMap::new();
        for field in &fields {
            let Some(row) = field.row.as_deref() else {
                continue;
            };
            match rows.get_mut(row) {
                Some((first, labels)) => {
                    if first.tab != field.tab || first.zone != field.zone {
                        return Err(Error::Schema(
                            "schema row members must share a tab and zone".into(),
                        ));
                    }
                    if first.kind != field.kind {
                        return Err(Error::Schema(
                            "schema row members must share one supported field kind".into(),
                        ));
                    }
                    *labels += usize::from(field.row_label.is_some());
                    if *labels > 1 {
                        return Err(Error::Schema(
                            "schema row must declare at most one rowLabel".into(),
                        ));
                    }
                }
                None => {
                    rows.insert(row, (field, usize::from(field.row_label.is_some())));
                }
            }
        }
        let mut stored = HashSet::new();
        for field in fields.iter().filter(|field| field.is_stored()) {
            for key in field.stored_keys() {
                let overlaps = fields.iter().any(|other| {
                    !std::ptr::eq(field, other)
                        && other.is_stored()
                        && other.stored_keys().any(|other_key| other_key == key)
                        && (field.controller.is_none()
                            || other.controller.is_none()
                            || field.controller == other.controller)
                });
                if overlaps {
                    return Err(Error::Schema("schema field keys must be unique".into()));
                }
                stored.insert(key);
            }
        }
        for field in &fields {
            let clauses = field
                .visible_when
                .iter()
                .map(|clause| ("visibleWhen", clause))
                .chain(
                    field
                        .effective_defaults
                        .iter()
                        .flat_map(|entry| entry.when.iter())
                        .map(|clause| ("effectiveDefaults", clause)),
                );
            for (member, clause) in clauses {
                if !stored.contains(clause.key.as_str()) {
                    return Err(Error::Schema(format!(
                        "{member} names unknown field {:?}",
                        clause.key
                    )));
                }
            }
            if field
                .writes
                .as_ref()
                .is_some_and(|key| !stored.contains(key.as_str()))
            {
                return Err(Error::Schema(
                    "presets writes names unknown stored field".into(),
                ));
            }
            for target in &field.targets {
                let Some(target_field) = fields
                    .iter()
                    .find(|candidate| candidate.key.as_deref() == Some(target.key.as_str()))
                else {
                    return Err(Error::Schema(
                        "presets targets name unknown stored field".into(),
                    ));
                };
                if target_field.kind != FieldType::Hotkey
                    || target_field.controller != field.controller
                {
                    return Err(Error::Schema(
                        "presets targets must name Hotkey fields for the same controller".into(),
                    ));
                }
            }
        }
        Ok(Self { fields })
    }

    /// Returns the parsed fields in declaration order.
    #[must_use]
    pub fn fields(&self) -> &[Field] {
        &self.fields
    }

    /// Whether this built-in-only schema extension is present.
    #[must_use]
    pub(crate) fn has_builtin_only_options(&self) -> bool {
        self.fields
            .iter()
            .flat_map(|field| &field.options)
            .any(|option| option.neutral_label.is_some() || option.current_value_only)
    }

    /// Returns stored defaults that apply to a controller.
    #[must_use]
    pub fn defaults(&self, controller: Controller) -> Settings {
        self.fields
            .iter()
            .filter(|field| field.is_stored() && field.applies_to(controller))
            .filter_map(|field| {
                field
                    .key
                    .as_ref()
                    .zip(field.default.as_ref())
                    .map(|(key, value)| (key.to_owned(), value.to_owned()))
            })
            .collect()
    }

    /// Validates settings, fills applicable defaults, and refuses unknown keys.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Validation`] when a required value is absent or invalid.
    pub fn validate(&self, controller: Controller, settings: &Settings) -> Result<Settings, Error> {
        self.validate_with_target(controller, settings, true)
    }

    fn validate_with_target(
        &self,
        controller: Controller,
        settings: &Settings,
        require_target: bool,
    ) -> Result<Settings, Error> {
        let applicable: HashMap<&str, &Field> = self
            .fields
            .iter()
            .filter(|field| field.is_stored() && field.applies_to(controller))
            .flat_map(|field| field.stored_keys().map(move |key| (key, field)))
            .collect();
        let mut unknown: Vec<&str> = settings
            .keys()
            .map(String::as_str)
            .filter(|key| !applicable.contains_key(key))
            .collect();
        unknown.sort_unstable();
        if !unknown.is_empty() {
            return Err(Error::Validation(format!(
                "unknown settings: {}",
                unknown.join(", ")
            )));
        }

        let mut canonical = self.defaults(controller);
        if require_target
            && let Some(field) = self.fields.iter().find(|field| {
                field.kind == FieldType::Target
                    && field.applies_to(controller)
                    && field
                        .key
                        .as_ref()
                        .is_some_and(|key| !settings.contains_key(key))
            })
        {
            return field.invalid("target is required");
        }
        for (key, value) in settings {
            let Some(field) = applicable.get(key.as_str()) else {
                return Err(Error::Validation(format!("unknown settings: {key}")));
            };
            canonical.insert(key.to_owned(), field.validate_stored_value(key, value)?);
        }
        let omitted: HashSet<&str> = applicable
            .into_iter()
            .filter(|(_, field)| field.omit_when_hidden && !field.is_visible(&canonical))
            .map(|(key, _)| key)
            .collect();
        if !omitted.is_empty() {
            canonical.retain(|key, _| !omitted.contains(key.as_str()));
        }
        for field in self.fields.iter().filter(|field| {
            field.kind == FieldType::Sound
                && field.applies_to(controller)
                && field.is_visible(&canonical)
        }) {
            let sound = field
                .key
                .as_ref()
                .is_some_and(|key| canonical.contains_key(key));
            let file = field
                .file_key
                .as_ref()
                .and_then(|key| canonical.get(key))
                .and_then(Value::as_str)
                .is_some_and(|file| !file.is_empty());
            if sound && file {
                return field.invalid("choose exactly one of sound and file");
            }
        }
        Ok(canonical)
    }

    /// Returns fields rendered on a controller and surface, preserving order.
    #[must_use]
    pub fn fields_for(&self, controller: Controller, surface: Surface) -> Vec<&Field> {
        self.fields
            .iter()
            .filter(|field| {
                !field.hidden && field.applies_to(controller) && field.show_in.contains(&surface)
            })
            .collect()
    }

    /// Rewrites only explicitly declared retired fixed-option values.
    ///
    /// This is deliberately narrower than validation: it neither fills
    /// defaults nor otherwise changes stored settings.
    pub fn normalise_retired(&self, controller: Controller, settings: &mut Settings) -> bool {
        let mut changed = false;
        for field in self.fields.iter().filter(|field| {
            field.is_stored() && field.applies_to(controller) && !field.retired_options.is_empty()
        }) {
            let Some(key) = field.key.as_ref() else {
                continue;
            };
            let Some(replacement) = settings
                .get(key)
                .and_then(Value::as_str)
                .and_then(|value| field.retired_options.get(value))
                .cloned()
            else {
                continue;
            };
            settings.insert(key.clone(), replacement); // clone: the normalised settings map owns its bounded key.
            changed = true;
        }
        changed
    }
}

/// The GUI's pre-check before a live write: the one shared settings
/// validator (`presentationInputsValid`).
///
/// The editor's validation pre-check. It applies the same key, type, range,
/// option, length and visibility rules as [`Schema::validate`], while a
/// missing target remains an authorable Unconfigured control.
///
/// # Errors
///
/// Returns [`Error::Validation`] when the settings would be refused.
pub fn validate_form(
    schema: &Schema,
    controller: Controller,
    settings: &Settings,
) -> Result<Settings, Error> {
    schema.validate_with_target(controller, settings, false)
}

/// One schema field.
#[derive(Clone, Debug, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each boolean is one independent bounded schema attribute"
)]
pub struct Field {
    /// Stored settings key, absent for presentation-only rows.
    pub key: Option<String>,
    /// Secondary stored file key for the generic `sound` choice field.
    pub file_key: Option<String>,
    /// Field value/rendering type.
    pub kind: FieldType,
    /// User-visible label.
    pub label: String,
    /// Stored default. Targets and presentation-only fields have no static default.
    pub default: Option<Value>,
    /// Display-only, condition-dependent defaults. Schema loading checks
    /// them, but they never enter stored settings or form validation.
    effective_defaults: Vec<EffectiveDefault>,
    /// Fixed options, excluding visual separators.
    pub options: Vec<OptionItem>,
    /// Retired string options and their canonical fixed-option replacements.
    pub retired_options: Map<String, Value>,
    /// Option indexes that have a visual separator immediately before them.
    pub option_separators: Vec<usize>,
    /// Dynamic option source.
    pub source: Option<String>,
    /// Inclusive minimum in stored units.
    pub minimum: Option<Number>,
    /// Inclusive maximum in stored units.
    pub maximum: Option<Number>,
    /// Increment in stored units.
    pub step: Option<Number>,
    /// Appearance-zone placement. Absence uses the controller's default
    /// zone in the editor.
    pub zone: Option<FieldZone>,
    /// Unit text rendered after a number.
    pub suffix: Option<String>,
    /// Show the stored seconds as a human-readable Timer duration beside
    /// the number field while keeping seconds as the authored unit.
    pub duration_format: bool,
    /// Empty-selection/input placeholder.
    pub placeholder: Option<String>,
    /// Secondary help text.
    pub helper: Option<String>,
    /// Tooltip text.
    pub tooltip: Option<String>,
    /// Maximum Unicode scalar count per value or line.
    pub max_length: usize,
    /// When a text or path field writes its edited value.
    pub commit: TextCommit,
    /// Conditional visibility clauses.
    pub visible_when: Vec<VisibilityClause>,
    /// Optional controller filter.
    pub controller: Option<Controller>,
    /// Section title.
    pub group: Option<String>,
    /// Identifier shared by checkboxes rendered on one captioned line.
    pub row: Option<String>,
    /// Caption for a checkbox row, normally supplied by its first member.
    pub row_label: Option<String>,
    /// Dynamic/presentation text.
    pub text: Option<String>,
    /// Picker kind or button route.
    pub route: Option<String>,
    /// Stored but never rendered.
    pub hidden: bool,
    /// This integer setting contributes its milliseconds to a containing
    /// action's stage delay budget.
    pub step_wait: bool,
    /// Hide this Appearance row while a chosen key image owns the ground.
    pub hide_with_image: bool,
    /// Display scaling factor.
    pub scale: Option<Number>,
    /// Surfaces on which the field is rendered.
    pub show_in: Vec<Surface>,
    /// Omit the key when its visibility expression is false.
    pub omit_when_hidden: bool,
    /// Accepted target kinds.
    pub kinds: Vec<TargetKind>,
    /// How matrix-send choices are produced.
    pub mix_choices: Option<MixChoices>,
    /// Key written by a preset field.
    pub writes: Option<String>,
    /// Editor-selectable keys written by a preset field.
    pub targets: Vec<PresetTarget>,
    /// Whether a selection fills an empty authored title.
    pub fills_title: bool,
    /// How fixed choices are previewed (`optionPreview`, a built-in
    /// `select` only).
    pub option_preview: OptionPreview,
    /// Maximum line count.
    pub max_items: Option<usize>,
    /// The editor tab the field renders on (`tab`; default Action).
    pub tab: FieldTab,
    /// Provider-owned counter presentation data.
    pub counter: Option<Value>,
    /// Exact validated input for catalogue compatibility.
    pub raw: Value,
}

/// One editor-selectable destination for a presets field.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PresetTarget {
    pub key: String,
    pub label: String,
}

impl Field {
    /// The shared bounded single-line text/path rule used by validation and
    /// the editor's inline and navigation refusals.
    #[must_use]
    pub fn text_refusal(&self, text: &str) -> Option<TextRefusal> {
        if text.chars().count() > self.max_length {
            return Some(text_limit_refusal(
                self.key.as_deref().unwrap_or("field"),
                self.max_length,
            ));
        }
        text.chars()
            .any(char::is_control)
            .then_some(SCHEMA_TEXT_INVALID)
    }

    /// The first display-only default whose condition holds.
    #[must_use]
    pub fn effective_default<'a>(&'a self, settings: &Settings) -> Option<&'a Value> {
        self.effective_defaults
            .iter()
            .find(|entry| clauses_hold(&entry.when, settings))
            .map(|entry| &entry.value)
    }
}

#[derive(Clone, Debug, PartialEq)]
struct EffectiveDefault {
    when: Vec<VisibilityClause>,
    value: Value,
}

impl Field {
    /// Whether this field stores a settings key.
    #[must_use]
    pub fn is_stored(&self) -> bool {
        self.kind.is_stored()
    }

    /// Every settings key owned by this one rendered field.
    pub fn stored_keys(&self) -> impl Iterator<Item = &str> {
        self.key
            .iter()
            .chain(self.file_key.iter())
            .map(String::as_str)
    }

    /// Whether this field applies to a controller.
    #[must_use]
    pub fn applies_to(&self, controller: Controller) -> bool {
        self.controller
            .is_none_or(|expected| expected == controller)
    }

    /// Evaluates the live `visibleWhen` conditions.
    #[must_use]
    pub fn is_visible(&self, settings: &Settings) -> bool {
        self.visible_when
            .iter()
            .all(|clause| clause.evaluate(settings))
    }

    /// Returns fixed choices rendered on a surface without changing validation.
    #[must_use]
    pub fn options_for(&self, surface: Surface, current: Option<&Value>) -> Vec<&OptionItem> {
        self.options
            .iter()
            .filter(|option| {
                option.applies_to(surface)
                    && (!option.current_value_only
                        || current.is_some_and(|value| json_strict_eq(value, &option.value)))
            })
            .collect()
    }

    /// Checks an explicitly supplied value against this field's declared rules.
    ///
    /// # Errors
    ///
    /// Returns an error when the member has the wrong type or violates its bounds.
    pub fn validate_value(&self, value: &Value) -> Result<Value, Error> {
        self.validate_stored_value(self.key.as_deref().unwrap_or("field"), value)
    }

    fn validate_stored_value(&self, key: &str, value: &Value) -> Result<Value, Error> {
        let value = value
            .as_str()
            .and_then(|value| self.retired_options.get(value))
            .unwrap_or(value);
        match self.kind {
            FieldType::Text | FieldType::Path => {
                let text = value
                    .as_str()
                    .ok_or_else(|| Error::Validation(SCHEMA_TEXT_INVALID.raw.into()))?;
                if let Some(error) = self.text_refusal(text) {
                    return Err(Error::Validation(error.raw.into()));
                }
                Ok(Value::String(text.to_owned()))
            }
            FieldType::Textarea => {
                let Some(text) = value.as_str() else {
                    return self.invalid("text is invalid");
                };
                if text.chars().count() > self.max_length
                    || text
                        .chars()
                        .any(|c| c.is_control() && c != '\n' && c != '\t')
                {
                    return self.invalid("text is invalid");
                }
                Ok(Value::String(text.to_owned()))
            }
            FieldType::Checkbox => {
                if value.is_boolean() {
                    Ok(value.to_owned())
                } else {
                    self.invalid("must be true or false")
                }
            }
            FieldType::Int | FieldType::Number | FieldType::Slider => self.validate_number(value),
            FieldType::Sound if self.file_key.as_deref() == Some(key) => {
                let text = valid_text_value(value, self.max_length, true)
                    .ok_or_else(|| Error::Validation(format!("{key}: sound file is invalid")))?;
                Ok(Value::String(text.to_owned()))
            }
            FieldType::Select | FieldType::Radio | FieldType::Sound => self.validate_choice(value),
            FieldType::Color => {
                let Some(text) = value.as_str() else {
                    return self.invalid("must be #rrggbb");
                };
                if !is_colour(text) {
                    return self.invalid("must be #rrggbb");
                }
                Ok(Value::String(text.to_ascii_lowercase()))
            }
            FieldType::Hotkey => self.validate_hotkey(value),
            FieldType::Timezones => self.validate_timezones(value),
            FieldType::Target => self.validate_target(value),
            FieldType::Lines => self.validate_lines(value),
            FieldType::Presets | FieldType::Helper | FieldType::Button | FieldType::Readonly => {
                self.invalid("presentation field stores no value")
            }
        }
    }

    fn invalid<T>(&self, message: &str) -> Result<T, Error> {
        let key = self.key.as_deref().unwrap_or("field");
        Err(Error::Validation(format!("{key}: {message}")))
    }

    fn validate_number(&self, value: &Value) -> Result<Value, Error> {
        let Some(number) = value.as_number() else {
            return self.invalid("must be a number");
        };
        let integral = self.kind == FieldType::Int
            || (self.kind == FieldType::Slider && self.default.as_ref().is_some_and(is_integer));
        if integral && !is_integer(value) {
            return self.invalid("must be a number");
        }
        if self
            .minimum
            .as_ref()
            .is_some_and(|min| number_less(number, min))
            || self
                .maximum
                .as_ref()
                .is_some_and(|max| number_less(max, number))
        {
            return self.invalid("out of range");
        }
        Ok(value.to_owned())
    }

    fn validate_choice(&self, value: &Value) -> Result<Value, Error> {
        if !self.options.is_empty() && self.source.is_none() {
            if self
                .options
                .iter()
                .any(|option| json_strict_eq(&option.value, value))
            {
                return Ok(value.to_owned());
            }
            return self.invalid("not one of the options");
        }
        if let Some(text) = value.as_str() {
            if valid_text(text, 255, true) {
                return Ok(value.to_owned());
            }
            return Err(Error::Validation(SCHEMA_TEXT_INVALID.raw.into()));
        }
        if is_scalar(value) {
            Ok(value.to_owned())
        } else {
            self.invalid("must be a scalar")
        }
    }

    fn validate_hotkey(&self, value: &Value) -> Result<Value, Error> {
        if value.is_null() {
            return Ok(Value::Null);
        }
        let Some(object) = exact_object(value, &["mods", "key"]) else {
            return self.invalid("hotkey is invalid");
        };
        let (Some(mods), Some(key)) = (
            object.get("mods").and_then(Value::as_array),
            object.get("key").and_then(Value::as_str),
        ) else {
            return self.invalid("hotkey is invalid");
        };
        if mods.len() > 8
            || mods.iter().any(|modifier| {
                modifier
                    .as_str()
                    .is_none_or(|text| text.is_empty() || text.chars().count() > 16)
            })
            || key.chars().count() > 32
        {
            return self.invalid("hotkey is invalid");
        }
        Ok(value.to_owned())
    }

    fn validate_timezones(&self, value: &Value) -> Result<Value, Error> {
        let Some(rows) = value.as_array() else {
            return self.invalid("time zones are invalid");
        };
        if rows.len() > 32
            || rows.iter().any(|row| {
                let Some(object) = exact_object(row, &["zone", "name"]) else {
                    return true;
                };
                let zone = object.get("zone").and_then(Value::as_str);
                let name = object.get("name").and_then(Value::as_str);
                zone.is_none_or(|text| text.is_empty() || text.chars().count() > 64)
                    || name.is_none_or(|text| text.chars().count() > 64)
            })
        {
            return self.invalid("time zones are invalid");
        }
        Ok(value.to_owned())
    }

    fn validate_target(&self, value: &Value) -> Result<Value, Error> {
        let Some(object) = value.as_object() else {
            return self.invalid("target is invalid");
        };
        let Some(kind_text) = object.get("kind").and_then(Value::as_str) else {
            return self.invalid("target is invalid");
        };
        let expected = match kind_text {
            "input" => (TargetKind::Input, &["kind", "channelId"][..]),
            "output" => (TargetKind::Output, &["kind", "mixId"][..]),
            "mix" => (TargetKind::Mix, &["kind", "channelId", "mixId"][..]),
            _ => return self.invalid("target is invalid"),
        };
        if !self.kinds.contains(&expected.0)
            || exact_object(value, expected.1).is_none()
            || expected.1.iter().skip(1).any(|key| {
                object
                    .get(*key)
                    .and_then(Value::as_str)
                    .is_none_or(|identifier| !is_safe_id(identifier))
            })
        {
            return self.invalid("target is invalid");
        }
        Ok(value.to_owned())
    }

    fn validate_lines(&self, value: &Value) -> Result<Value, Error> {
        let Some(lines) = value.as_array() else {
            return self.invalid("lines are invalid");
        };
        if self.max_items.is_some_and(|maximum| lines.len() > maximum)
            || lines.iter().any(|line| {
                line.as_str().is_none_or(|text| {
                    text.chars().count() > self.max_length
                        || text.len() > 16_384
                        || text.chars().any(|character| u32::from(character) < 0x20)
                })
            })
        {
            return self.invalid("lines are invalid");
        }
        Ok(value.to_owned())
    }
}

/// A schema field's stored/rendered type.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldType {
    Text,
    Textarea,
    Path,
    Int,
    Number,
    Slider,
    Select,
    Radio,
    Checkbox,
    Hotkey,
    Timezones,
    Presets,
    Helper,
    Button,
    Readonly,
    Color,
    Target,
    Lines,
    Sound,
}

/// When an editable single-line text field writes its value.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TextCommit {
    /// Write after the editor's ordinary 350 ms debounce, or on Return.
    #[default]
    Debounce,
    /// Keep typing as a local draft and write only on Return or focus loss.
    Draft,
}

impl FieldType {
    const fn is_stored(self) -> bool {
        !matches!(
            self,
            Self::Presets | Self::Helper | Self::Button | Self::Readonly
        )
    }
}

/// A fixed select/radio option.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct OptionItem {
    /// Stored scalar value.
    pub value: Value,
    /// User-visible text.
    pub label: String,
    /// Alternative text while the edited deck uses the neutral palette.
    /// Built-in fixed selects only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub neutral_label: Option<String>,
    /// Show this compatibility option only while it is the stored value.
    /// Built-in fixed selects only.
    #[serde(default, skip_serializing_if = "is_false")]
    pub current_value_only: bool,
    /// Optional visual option group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Optional surface restriction; absence inherits the field's surfaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_in: Option<Vec<Surface>>,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a shared-reference predicate"
)]
const fn is_false(value: &bool) -> bool {
    !*value
}

impl OptionItem {
    /// The text shown for this palette choice.
    #[must_use]
    pub fn display_label(&self, neutral: bool) -> &str {
        if neutral {
            self.neutral_label.as_deref().unwrap_or(&self.label)
        } else {
            &self.label
        }
    }

    /// Whether this choice is rendered on a surface.
    ///
    /// Validation always accepts every declared fixed choice, including a
    /// choice hidden from the current editor surface.
    #[must_use]
    pub fn applies_to(&self, surface: Surface) -> bool {
        self.show_in
            .as_ref()
            .is_none_or(|surfaces| surfaces.contains(&surface))
    }
}

/// The control editor tab a schema field renders on (`tab`).
/// The field's key, type, default and validation do
/// not depend on it.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldTab {
    /// The Action tab's form.
    #[default]
    Action,
    /// The Appearance tab, under Title.
    Appearance,
}

/// A fixed select's option-preview presentation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OptionPreview {
    /// Plain option rows.
    #[default]
    None,
    /// Provider-rendered face previews (`true`).
    Face,
    /// Theme-role colour chips (`"swatch"`).
    Swatch,
}

impl OptionPreview {
    /// Whether opening this select requires provider-rendered faces.
    #[must_use]
    pub const fn is_face(self) -> bool {
        matches!(self, Self::Face)
    }

    /// Whether this select uses role-colour chips.
    #[must_use]
    pub const fn is_swatch(self) -> bool {
        matches!(self, Self::Swatch)
    }
}

/// A framed zone in the control editor's Appearance tab.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldZone {
    Text,
    Icon,
    Face,
}

/// A surface on which a schema field or option can be rendered.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Surface {
    Editor,
    Child,
    Parent,
}

/// An audio target kind accepted by a target field.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TargetKind {
    Input,
    Output,
    Mix,
}

/// The source used to enumerate matrix-send choices.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MixChoices {
    Pairs,
    Cells,
}

/// One parsed `visibleWhen` clause.
#[derive(Clone, Debug, PartialEq)]
pub struct VisibilityClause {
    /// Settings key read by the expression.
    pub key: String,
    /// Comparison operation.
    pub operator: VisibilityOperator,
    /// Scalar or scalar array literal.
    pub literal: Value,
}

/// Whether every clause of a parsed `visibleWhen` expression holds for
/// `settings` (an empty expression always holds).
#[must_use]
pub fn clauses_hold(clauses: &[VisibilityClause], settings: &Settings) -> bool {
    clauses.iter().all(|clause| clause.evaluate(settings))
}

impl VisibilityClause {
    fn evaluate(&self, settings: &Settings) -> bool {
        let value = settings.get(&self.key);
        match self.operator {
            VisibilityOperator::Equal => {
                value.is_some_and(|value| display_value_eq(value, &self.literal))
            }
            VisibilityOperator::NotEqual => {
                value.is_none_or(|value| !display_value_eq(value, &self.literal))
            }
            VisibilityOperator::In => value.is_some_and(|value| {
                self.literal
                    .as_array()
                    .is_some_and(|items| items.iter().any(|item| display_value_eq(value, item)))
            }),
        }
    }
}

/// A `visibleWhen` comparison operator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VisibilityOperator {
    Equal,
    NotEqual,
    In,
}

/// Parses the action-free visibility grammar used by the live GUI.
///
/// # Errors
///
/// Returns [`Error::Schema`] for an unsupported clause or JSON literal.
pub fn parse_visible_when(expression: &str) -> Result<Vec<VisibilityClause>, Error> {
    if expression.chars().count() > 512 {
        return Err(Error::Schema("visibleWhen expression is too long".into()));
    }
    expression
        .split("&&")
        .map(|part| {
            let part = part.trim();
            let Some((key, operator, literal)) = split_visibility_clause(part) else {
                return Err(Error::Schema(format!(
                    "visibleWhen clause is invalid: {part:?}"
                )));
            };
            let value: Value = serde_json::from_str(literal).map_err(|_| {
                Error::Schema(format!("visibleWhen literal is invalid: {literal:?}"))
            })?;
            match operator {
                VisibilityOperator::In
                    if value
                        .as_array()
                        .is_none_or(|items| items.iter().any(|item| !is_scalar(item))) =>
                {
                    return Err(Error::Schema(
                        "visibleWhen 'in' needs a list of literals".into(),
                    ));
                }
                VisibilityOperator::Equal | VisibilityOperator::NotEqual if !is_scalar(&value) => {
                    return Err(Error::Schema("visibleWhen literal must be a scalar".into()));
                }
                _ => {}
            }
            Ok(VisibilityClause {
                key: key.to_owned(),
                operator,
                literal: value,
            })
        })
        .collect()
}

fn split_visibility_clause(part: &str) -> Option<(&str, VisibilityOperator, &str)> {
    for (token, operator) in [
        ("==", VisibilityOperator::Equal),
        ("!=", VisibilityOperator::NotEqual),
        ("in", VisibilityOperator::In),
    ] {
        let indices: Vec<usize> = part.match_indices(token).map(|(index, _)| index).collect();
        for index in indices.into_iter().rev() {
            let key = part.get(..index)?.trim();
            let literal = part.get(index + token.len()..)?.trim();
            if is_visibility_key(key) && !literal.is_empty() {
                return Some((key, operator, literal));
            }
        }
    }
    None
}

fn is_field_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 48
        && value
            .bytes()
            .enumerate()
            .all(|(index, byte)| byte.is_ascii_alphabetic() || index > 0 && byte.is_ascii_digit())
}

fn is_visibility_key(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .enumerate()
            .all(|(index, byte)| byte.is_ascii_alphabetic() || index > 0 && byte.is_ascii_digit())
}

fn valid_text(value: &str, maximum: usize, empty: bool) -> bool {
    (empty || !value.is_empty())
        && value.chars().count() <= maximum
        && !value.chars().any(char::is_control)
}

fn valid_text_value(value: &Value, maximum: usize, empty: bool) -> Option<&str> {
    value
        .as_str()
        .filter(|text| valid_text(text, maximum, empty))
}

fn is_scalar(value: &Value) -> bool {
    value.is_null() || value.is_string() || value.is_boolean() || value.is_number()
}

fn exact_number_member(value: &Value, key: &str) -> Option<Number> {
    value.get(key).and_then(Value::as_number).cloned()
}

fn is_integer(value: &Value) -> bool {
    value.as_number().is_some_and(|number| {
        let text = number.to_string();
        !text.bytes().any(|byte| matches!(byte, b'.' | b'e' | b'E'))
    })
}

fn number_less(left: &Number, right: &Number) -> bool {
    compare_json_numbers(left, right) == Ordering::Less
}

fn json_strict_eq(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => {
            number_is_integer(left) == number_is_integer(right)
                && compare_json_numbers(left, right) == Ordering::Equal
        }
        _ => left == right,
    }
}

fn display_value_eq(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => {
            compare_display_numbers(left, right) == Ordering::Equal
        }
        _ => left == right,
    }
}

fn exact_object<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Settings> {
    value.as_object().filter(|object| {
        object.len() == keys.len() && keys.iter().all(|key| object.contains_key(*key))
    })
}

fn is_colour(value: &str) -> bool {
    value.len() == 7
        && value.starts_with('#')
        && value.as_bytes().iter().skip(1).all(u8::is_ascii_hexdigit)
}

fn is_safe_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn has_duplicates<T: Eq + std::hash::Hash + Copy>(values: &[T]) -> bool {
    let mut seen = HashSet::new();
    values.iter().any(|value| !seen.insert(*value))
}

fn number_is_integer(number: &Number) -> bool {
    !number
        .to_string()
        .bytes()
        .any(|byte| matches!(byte, b'.' | b'e' | b'E'))
}

fn compare_json_numbers(left: &Number, right: &Number) -> Ordering {
    match (number_is_integer(left), number_is_integer(right)) {
        (true, true) => {
            Decimal::parse(&left.to_string()).compare(&Decimal::parse(&right.to_string()))
        }
        (false, false) => compare_floats(left, right),
        (true, false) => compare_integer_float(left, right),
        (false, true) => compare_integer_float(right, left).reverse(),
    }
}

fn compare_display_numbers(left: &Number, right: &Number) -> Ordering {
    compare_floats(left, right)
}

fn compare_floats(left: &Number, right: &Number) -> Ordering {
    let left = left.to_string().parse::<f64>();
    let right = right.to_string().parse::<f64>();
    match (left, right) {
        (Ok(left), Ok(right)) => left.partial_cmp(&right).unwrap_or(Ordering::Equal),
        _ => Ordering::Equal,
    }
}

fn compare_integer_float(integer: &Number, float: &Number) -> Ordering {
    let integer = Decimal::parse(&integer.to_string());
    let Ok(float) = float.to_string().parse::<f64>() else {
        return Ordering::Equal;
    };
    if float == f64::INFINITY {
        return Ordering::Less;
    }
    if float == f64::NEG_INFINITY {
        return Ordering::Greater;
    }
    let truncated = Decimal::parse(&format!("{:.0}", float.trunc()));
    let whole_comparison = integer.compare(&truncated);
    if whole_comparison != Ordering::Equal {
        return whole_comparison;
    }
    if float.fract() > 0.0 {
        Ordering::Less
    } else if float.fract() < 0.0 {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

struct Decimal {
    negative: bool,
    digits: Vec<u8>,
    point: i128,
}

impl Decimal {
    fn parse(text: &str) -> Self {
        let (negative, unsigned) = text
            .strip_prefix('-')
            .map_or((false, text), |rest| (true, rest));
        let (mantissa, exponent) = unsigned
            .split_once(['e', 'E'])
            .map_or((unsigned, 0), |(mantissa, exponent)| {
                (mantissa, parse_exponent(exponent))
            });
        let decimal_index = mantissa.find('.').unwrap_or(mantissa.len());
        let mut digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
        let leading = digits.iter().take_while(|digit| **digit == b'0').count();
        if leading == digits.len() {
            return Self {
                negative: false,
                digits: vec![b'0'],
                point: 1,
            };
        }
        digits.drain(..leading);
        while digits.last() == Some(&b'0') {
            digits.pop();
        }
        Self {
            negative,
            digits,
            point: (decimal_index as i128)
                .saturating_add(exponent)
                .saturating_sub(leading as i128),
        }
    }

    fn compare(&self, other: &Self) -> Ordering {
        if self.negative != other.negative {
            return if self.negative {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        let magnitude = self
            .point
            .cmp(&other.point)
            .then_with(|| compare_digit_sequences(&self.digits, &other.digits));
        if self.negative {
            magnitude.reverse()
        } else {
            magnitude
        }
    }
}

fn parse_exponent(text: &str) -> i128 {
    let (negative, digits) = text.strip_prefix('-').map_or_else(
        || (false, text.strip_prefix('+').unwrap_or(text)),
        |rest| (true, rest),
    );
    let value = digits.bytes().fold(0_i128, |value, digit| {
        value
            .saturating_mul(10)
            .saturating_add(i128::from(digit.saturating_sub(b'0')))
    });
    if negative {
        value.saturating_neg()
    } else {
        value
    }
}

fn compare_digit_sequences(left: &[u8], right: &[u8]) -> Ordering {
    let maximum = left.len().max(right.len());
    (0..maximum)
        .map(|index| {
            let left = left.get(index).copied().unwrap_or(b'0');
            let right = right.get(index).copied().unwrap_or(b'0');
            left.cmp(&right)
        })
        .find(|ordering| *ordering != Ordering::Equal)
        .unwrap_or(Ordering::Equal)
}

#[cfg(test)]
mod tests;

mod field_decode;
use field_decode::parse_field;
