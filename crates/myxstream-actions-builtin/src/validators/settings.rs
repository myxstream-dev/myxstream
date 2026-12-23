//! Settings validation and normalisation.
//!
//! - `tests`: Run Command and Website validation tests.
//! - `settings_admission_tests`: CLI settings admission and form validation tests.
//! - `paths`: URL authority admission and path normalisation.

use std::{path::Path, sync::Arc};

use myxstream_actions::{ActionUuid, Controller, Settings, manifest::Catalogue};
use myxstream_core::ids::is_desktop_id;
use serde_json::{Map, Number, Value};

use crate::{
    Error,
    manifests::{self, ActionKind},
};

/// Caller-supplied IANA time-zone availability.
pub trait TimeZoneCatalog {
    /// Returns whether a zone name is available.
    fn contains(&self, zone: &str) -> bool;
}

impl<F> TimeZoneCatalog for F
where
    F: Fn(&str) -> bool,
{
    fn contains(&self, zone: &str) -> bool {
        self(zone)
    }
}

/// A decoded built-in catalogue with pure provider-owned validation.
#[derive(Debug)]
pub struct Validators {
    catalog: Catalogue,
    pub(crate) authored_forms: Arc<Catalogue>,
}

impl Validators {
    /// Loads and validates the embedded built-in catalog.
    ///
    /// # Errors
    ///
    /// Returns `Error::Manifest` when embedded data is invalid.
    pub fn new() -> Result<Self, Error> {
        Ok(Self {
            catalog: manifests::validation_manifests()?,
            authored_forms: Arc::new(manifests::catalog()?),
        })
    }

    /// Validates and canonicalises one built-in action's settings.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown action/controller, rejected settings,
    /// or a time zone absent from the caller-supplied catalogue.
    pub fn validate(
        &self,
        action: &ActionUuid,
        controller: Controller,
        settings: &Settings,
        zones: &dyn TimeZoneCatalog,
    ) -> Result<Settings, Error> {
        let kind = manifests::classify(action).ok_or(Error::UnknownAction)?;
        let canonical = self.validate_compatible(action, controller, settings, zones);
        if matches!(&canonical, Err(error) if !matches!(error, Error::Unconfigured(_))) {
            return canonical;
        }
        if matches!(kind, ActionKind::SystemInfo | ActionKind::AiUsage)
            || (kind == ActionKind::AudioVolume && controller == Controller::Encoder)
        {
            let schema = self.authored_schema(action)?;
            let dial = kind == ActionKind::AudioVolume && controller == Controller::Encoder;
            for field in schema.fields() {
                let Some(key) = field.key.as_deref() else {
                    continue;
                };
                let fixed = field.source.is_none() && !field.options.is_empty();
                if field
                    .controller
                    .is_none_or(|declared| declared == controller)
                    && (fixed || (dial && matches!(key, "step" | "fineStep")))
                    && let Some(value) = settings.get(key)
                {
                    field
                        .validate_value(value)
                        .map_err(|error| schema_error(kind, &error))?;
                }
            }
        }
        canonical
    }

    fn authored_schema(
        &self,
        action: &ActionUuid,
    ) -> Result<myxstream_actions::schema::Schema, Error> {
        manifests::find_action(&self.authored_forms, action)
            .and_then(|action| action.extension.as_ref())
            .ok_or_else(|| Error::Manifest("action settings schema is missing".into()))?
            .schema()
            .map_err(Error::from)
    }

    pub(crate) fn validate_compatible(
        &self,
        action: &ActionUuid,
        controller: Controller,
        settings: &Settings,
        zones: &dyn TimeZoneCatalog,
    ) -> Result<Settings, Error> {
        let kind = manifests::classify(action).ok_or(Error::UnknownAction)?;
        let descriptor =
            manifests::find_action(&self.catalog, action).ok_or(Error::UnknownAction)?;
        if !descriptor.controllers.contains(&controller) {
            return Err(Error::UnknownAction);
        }
        let normalised = normalise(kind, settings)?;
        let canonical = if descriptor
            .extension
            .as_ref()
            .is_some_and(|extension| !extension.settings.is_empty())
        {
            descriptor
                .extension
                .as_ref()
                .ok_or_else(|| Error::Manifest("action extension is missing".into()))?
                .schema()?
                .validate(controller, &normalised)
                .map_err(|error| schema_error(kind, &error))?
        } else {
            normalised
        };
        validate_owned(kind, controller, canonical, zones).map_err(|error| {
            if let Error::Validation(ref raw) = error
                && let Some(sentence) = system_schema_sentence(kind, raw)
            {
                return Error::ValidationSentence(raw.clone(), sentence); // clone: the owned error retains the validator detail.
            }
            error
        })
    }

    /// Validates a persisted binding while preserving the compatibility
    /// allowances for Timer durations authored before the one-hour limit and
    /// sound files authored before the suffix policy.
    /// Authoring continues to use [`Self::validate`] and remains strict.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::validate`] for every value except
    /// a duration above one hour or an unsupported suffix on an existing
    /// absolute Timer sound path.
    pub fn validate_stored(
        &self,
        action: &ActionUuid,
        controller: Controller,
        settings: &Settings,
        zones: &dyn TimeZoneCatalog,
    ) -> Result<Settings, Error> {
        let kind = manifests::classify(action);
        let is_timer = kind == Some(ActionKind::Timer);
        let duration = settings
            .get("duration")
            .and_then(Value::as_u64)
            .filter(|duration| is_timer && *duration > 3600);
        let file = settings
            .get("soundFile")
            .and_then(Value::as_str)
            .filter(|_| is_timer)
            .filter(|_| settings.get("sound").and_then(Value::as_str) == Some("custom"))
            .filter(|file| !file.is_empty() && absolute_path(file))
            .filter(|file| validate_sound_file_type(file).is_err());
        let gauge = matches!(kind, Some(ActionKind::SystemInfo | ActionKind::AiUsage));
        let background = settings
            .get("background")
            .filter(|value| gauge && !valid_gauge_background(value))
            .cloned();
        let plate_colour = settings
            .get("plateColour")
            .filter(|value| gauge && !valid_plate_colour(value))
            .cloned();
        if duration.is_none() && file.is_none() && background.is_none() && plate_colour.is_none() {
            return self.validate_compatible(action, controller, settings, zones);
        }
        let mut compatible = settings.clone(); // clone: compatibility validation must preserve persisted values.
        if duration.is_some() {
            compatible.insert("duration".into(), Value::from(3600));
        }
        if file.is_some() {
            compatible.insert(
                "soundFile".into(),
                Value::String(String::from("/stored.wav")),
            );
        }
        if background.is_some() {
            compatible.insert("background".into(), Value::String("transparent".into()));
        }
        if plate_colour.is_some() {
            compatible.insert("plateColour".into(), Value::String("cyan".into()));
        }
        let mut canonical = self.validate_compatible(action, controller, &compatible, zones)?;
        if let Some(duration) = duration {
            canonical.insert("duration".into(), Value::from(duration));
        }
        if let Some(file) = file {
            canonical.insert("soundFile".into(), Value::String(file.to_owned()));
        }
        if let Some(background) = background {
            canonical.insert("background".into(), background);
        }
        if let Some(plate_colour) = plate_colour {
            canonical.insert("plateColour".into(), plate_colour);
        }
        Ok(canonical)
    }
}

fn schema_error(kind: ActionKind, error: &myxstream_actions::Error) -> Error {
    let text = error.to_string();
    let raw = text
        .strip_prefix("invalid settings: ")
        .unwrap_or(&text)
        .to_owned();
    match system_schema_sentence(kind, &raw) {
        Some(sentence) => Error::ValidationSentence(raw, sentence),
        None => Error::Validation(raw),
    }
}

/// Authoring names the action's visible field instead of exposing a shared
/// storage key. The fixed table supplies the common wording; this table owns
/// labels whose meaning differs between actions.
fn system_schema_sentence(kind: ActionKind, raw: &str) -> Option<&'static str> {
    use ActionKind as K;
    match (kind, raw) {
        (K::AudioVolume, "action: not one of the options") => {
            Some("Volume must increase, decrease or set.")
        }
        (K::Media, "action: not one of the options") => {
            Some("Use previous, play, next, stop or sound.")
        }
        (K::Application, "bringToFront: must be true or false") => {
            Some("Bring to front must be on or off.")
        }
        (K::Timer, "channel: must be a scalar") => Some("Choose a channel to play through."),
        (K::Media | K::Clock | K::WorldClock, "channel: must be a scalar") => {
            Some("Choose an available output.")
        }
        (K::Application | K::Close, "desktopId: must be a scalar") => Some("Choose an app."),
        (K::Timer, "duration: must be a number") => Some("Duration must be a number."),
        (K::Timer, "duration: out of range") => Some("Duration is out of range."),
        (K::Close, "force: must be true or false") => Some("Force quit must be on or off."),
        (K::HotkeySwitch, "hotkey1: hotkey is invalid") => Some("Hotkey 1 is not a valid hotkey."),
        (K::HotkeySwitch, "hotkey2: hotkey is invalid") => Some("Hotkey 2 is not a valid hotkey."),
        (K::Shortcut, "hotkey: hotkey is invalid") => Some("Hotkey is not valid."),
        (K::Text, "mode: not one of the options") => Some("Text mode has an invalid choice."),
        (K::Url, "openWith: must be a scalar") => Some("Open with has an invalid value."),
        (K::Url, "method: not one of the options") => Some("Method has an invalid choice."),
        (K::Url, "contentType: not one of the options") => {
            Some("Content type has an invalid choice.")
        }
        (K::Url, "body: text is invalid") => Some("Body is not valid."),
        (K::DesktopIntegration, "operation: not one of the options") => {
            Some("Choose a valid operation.")
        }
        (K::SystemInfo | K::AiUsage, "background: not one of the options") => {
            Some("Background has an invalid choice.")
        }
        (K::SystemInfo | K::AiUsage, "plateColour: not one of the options") => {
            Some("Plate colour has an invalid choice.")
        }
        (K::Shortcut, "press: hotkey is invalid") => Some("Press or touch is not a valid hotkey."),
        (K::Text, "pressEnter: must be true or false") => Some("Press Enter must be on or off."),
        (K::Shortcut, "rotateCcw: hotkey is invalid") => Some("Turn left is not a valid hotkey."),
        (K::Shortcut, "rotateCw: hotkey is invalid") => Some("Turn right is not a valid hotkey."),
        (K::Timer, "sound: not one of the options") => Some("Sound has an invalid choice."),
        (K::Text, "text: text is invalid") => Some("Text is not valid."),
        _ => None,
    }
}

fn normalise(kind: ActionKind, settings: &Settings) -> Result<Settings, Error> {
    let mut result = settings.to_owned();
    match kind {
        ActionKind::Profile if exact_keys(settings, &["profileId"]) => {
            result.insert("device".into(), Value::String("current".into()));
            result.insert("page".into(), Value::from(1));
        }
        ActionKind::Brightness => normalise_brightness(settings, &mut result)?,
        ActionKind::Display if exact_keys(settings, &["operation"]) => {
            result.insert("device".into(), Value::String("this".into()));
        }
        ActionKind::Shortcut if exact_keys(settings, &["modifiers", "key"]) => {
            let mods = member(settings, "modifiers")?.to_owned();
            let key = member(settings, "key")?.to_owned();
            result = Map::from_iter([(
                "hotkey".into(),
                Value::Object(Map::from_iter([("mods".into(), mods), ("key".into(), key)])),
            )]);
        }
        ActionKind::Text if exact_keys(settings, &["text"]) => {
            result.insert("mode".into(), Value::String("type".into()));
            result.insert("pressEnter".into(), Value::Bool(false));
        }
        ActionKind::Url if exact_keys(settings, &["url"]) => {
            result.insert("openWith".into(), Value::String("default".into()));
        }
        ActionKind::Application => {
            result.remove("longPress");
        }
        ActionKind::Command if exact_keys(settings, &["executable", "arguments"]) => {
            // Stored Run Command settings predate Start in. Empty retains its
            // declared Home-folder behaviour without rewriting the stored
            // executable spelling.
            result.insert("startIn".into(), Value::String(String::new()));
            return validate_command(result);
        }
        ActionKind::Command if exact_keys(settings, &["executable", "startIn", "arguments"]) => {
            return validate_command(result);
        }
        ActionKind::Command
            if !settings.is_empty()
                && !exact_keys(settings, &["executable", "startIn", "arguments"]) =>
        {
            return Err(validation(
                "command settings require only executable and arguments",
            ));
        }
        ActionKind::Media if settings.contains_key("operation") => {
            normalise_media(settings, &mut result);
        }
        ActionKind::SystemInfo
            if !matches!(
                settings.get("metric").and_then(Value::as_str),
                Some("cpu" | "memory" | "swap" | "disk" | "temperature" | "battery")
            ) =>
        {
            result.insert("metric".into(), Value::String("cpu".into()));
        }
        _ => {}
    }
    Ok(result)
}

fn normalise_brightness(settings: &Settings, result: &mut Settings) -> Result<(), Error> {
    if exact_keys(settings, &["operation", "percent"])
        && settings.get("operation").and_then(Value::as_str) == Some("set")
    {
        *result = Map::from_iter([
            ("action".into(), Value::String("level".into())),
            ("percent".into(), member(settings, "percent")?.to_owned()),
            ("step".into(), Value::from(10)),
        ]);
    } else if exact_keys(settings, &["operation", "delta"])
        && settings.get("operation").and_then(Value::as_str) == Some("adjust")
        && settings
            .get("delta")
            .is_some_and(|value| is_strict_integer(value) && value.as_i64() != Some(0))
    {
        let delta = settings
            .get("delta")
            .and_then(Value::as_i64)
            .ok_or_else(|| validation("brightness settings are invalid"))?;
        *result = Map::from_iter([
            (
                "action".into(),
                Value::String(if delta > 0 { "brighter" } else { "darker" }.into()),
            ),
            ("percent".into(), Value::from(50)),
            ("step".into(), Value::from(delta.unsigned_abs())),
        ]);
    }
    Ok(())
}

fn normalise_media(settings: &Settings, result: &mut Settings) {
    if settings
        .keys()
        .all(|key| matches!(key.as_str(), "operation" | "player"))
    {
        let action = match settings.get("operation").and_then(Value::as_str) {
            Some("play-pause") => "playPause",
            Some("next") => "next",
            Some("previous") => "previous",
            Some("stop") => "stop",
            Some(other) => other,
            None => "",
        };
        *result = Map::from_iter([("action".into(), Value::String(action.into()))]);
    }
}

fn validate_owned(
    kind: ActionKind,
    controller: Controller,
    settings: Settings,
    zones: &dyn TimeZoneCatalog,
) -> Result<Settings, Error> {
    match kind {
        ActionKind::AudioMute => validate_audio(settings, AudioRule::Mute),
        ActionKind::AudioVolume => validate_audio(
            settings,
            if controller == Controller::Keypad {
                AudioRule::VolumeKey
            } else {
                AudioRule::VolumeDial
            },
        ),
        ActionKind::Sequence => validate_sequence_settings(&settings),
        ActionKind::Switch
        | ActionKind::Random
        | ActionKind::KeyLogic
        | ActionKind::DialBank
        | ActionKind::DialSelector
        | ActionKind::DialTrigger => require_empty(settings, "composition settings must be empty"),
        ActionKind::Wait => validate_wait(settings),
        ActionKind::Condition => validate_condition(settings),
        ActionKind::Profile => validate_profile(settings),
        ActionKind::PagePrevious | ActionKind::PageNext => Ok(settings),
        ActionKind::Brightness | ActionKind::BrightnessDial => validate_device_target(settings),
        ActionKind::AiUsage => validate_system_gauge(settings),
        ActionKind::PageGoto => validate_page_goto(settings),
        ActionKind::PageIndicator => {
            require_empty(settings, "page indicator settings must be empty")
        }
        ActionKind::Navigate => validate_navigation(settings),
        ActionKind::Timer => validate_timer(settings),
        ActionKind::Display => validate_display(settings),
        ActionKind::VirtualToggle => {
            let device = text_member(&settings, "device")?;
            if device.len() > 64 || !device.is_ascii() {
                Err(validation("virtual deck device is invalid"))
            } else {
                Ok(settings)
            }
        }
        ActionKind::Url => validate_url(settings),
        ActionKind::HotkeySwitch => validate_hotkeys(&settings, &["hotkey1", "hotkey2"]),
        ActionKind::Shortcut => {
            let keys: Vec<String> = settings.keys().map(ToOwned::to_owned).collect();
            let borrowed: Vec<&str> = keys.iter().map(String::as_str).collect();
            validate_hotkeys(&settings, &borrowed)
        }
        ActionKind::File => validate_open_path(settings),
        ActionKind::Application => validate_application(settings),
        ActionKind::Close => validate_close(settings),
        ActionKind::Text => validate_text(settings),
        ActionKind::Media => validate_media(settings),
        ActionKind::Command => validate_command(settings),
        ActionKind::DesktopIntegration => validate_enum_exact(
            settings,
            "operation",
            &[
                "menu",
                "terminal",
                "browser",
                "lock",
                "nightlight",
                "stay-awake",
            ],
            ActionKind::desktop_integration_error(),
        ),
        ActionKind::SystemInfo => {
            if settings.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "metric" | "mount" | "background" | "plateColour"
                )
            }) {
                Err(validation("system information settings are invalid"))
            } else if settings.get("metric").and_then(Value::as_str) == Some("disk")
                && !settings
                    .get("mount")
                    .and_then(Value::as_str)
                    .is_some_and(|mount| Path::new(mount).is_absolute())
            {
                Err(validation(
                    "system information mount point must be absolute",
                ))
            } else {
                validate_system_gauge(settings)
            }
        }
        ActionKind::Clock | ActionKind::WorldClock => validate_zones(settings, zones),
        ActionKind::InfobarClock => validate_zone(settings, zones),
    }
}

pub(super) fn valid_gauge_background(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|value| matches!(value, "plate" | "transparent"))
}

pub(super) fn valid_plate_colour(value: &Value) -> bool {
    value
        .as_str()
        .and_then(myxstream_core::values::DeckColourRole::parse)
        .is_some()
}

fn validate_system_gauge(settings: Settings) -> Result<Settings, Error> {
    if settings
        .get("background")
        .is_some_and(|value| !valid_gauge_background(value))
    {
        return Err(validation("background: not one of the options"));
    }
    if settings
        .get("plateColour")
        .is_some_and(|value| !valid_plate_colour(value))
    {
        return Err(validation("plateColour: not one of the options"));
    }
    Ok(settings)
}

#[derive(Clone, Copy)]
enum AudioRule {
    Mute,
    VolumeKey,
    VolumeDial,
}

fn validate_audio(mut settings: Settings, rule: AudioRule) -> Result<Settings, Error> {
    let (allowed, unknown_text) = match rule {
        AudioRule::Mute => (
            &["target", "step", "behaviour"][..],
            "native mute settings may contain only target, step and behaviour",
        ),
        AudioRule::VolumeDial => (
            &[
                "target",
                "step",
                "fineStep",
                "face",
                "background",
                "plateColour",
            ][..],
            "native volume settings may contain only target, step, fineStep, face, background and plateColour",
        ),
        AudioRule::VolumeKey => (
            &["target", "action", "shows", "step", "level"][..],
            "native volume settings may contain only target, action, shows, step and level",
        ),
    };
    if settings.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(validation(unknown_text));
    }
    let target = settings
        .get("target")
        .ok_or_else(|| unconfigured("Choose a channel"))?;
    validate_target(target)?;
    match rule {
        AudioRule::Mute => {
            validate_step(&mut settings, 0.01)?;
            let behaviour = match settings.get("behaviour") {
                Some(value) => value
                    .as_str()
                    .ok_or_else(|| validation("behaviour must be toggle or momentary"))?,
                None => "toggle",
            };
            if !matches!(behaviour, "toggle" | "momentary") {
                return Err(validation("behaviour must be toggle or momentary"));
            }
            settings.insert("behaviour".into(), Value::String(behaviour.into()));
        }
        AudioRule::VolumeDial => {
            validate_step(&mut settings, 0.01)?;
            let fine = numeric(settings.get("fineStep").unwrap_or(&Value::from(0.01)))
                .filter(|value| 0.0 < *value && *value <= 1.0)
                .ok_or_else(|| validation("fineStep must be a number between 0 and 1"))?;
            settings.insert("fineStep".into(), float_value(fine)?);
        }
        AudioRule::VolumeKey => {
            let action = settings
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("increase")
                .to_owned();
            if !matches!(action.as_str(), "increase" | "decrease" | "set") {
                return Err(validation(
                    "volume action must be increase, decrease or set",
                ));
            }
            if let Some(shows) = settings.get("shows")
                && !matches!(shows.as_str(), Some("current" | "action"))
            {
                return Err(validation("shows must be current or action"));
            }
            let is_set = action == "set";
            settings.insert("action".into(), Value::String(action));
            if is_set {
                settings.remove("step");
                let level = numeric(settings.get("level").unwrap_or(&Value::from(0.5)))
                    .filter(|value| (0.0..=1.0).contains(value))
                    .ok_or_else(|| validation("level must be a number between 0 and 1"))?;
                settings.insert("level".into(), float_value(level)?);
            } else {
                settings.remove("level");
                validate_step(&mut settings, 0.05)?;
                if settings
                    .get("step")
                    .and_then(Value::as_f64)
                    .is_some_and(|step| step < 0.01)
                {
                    return Err(validation("step must be at least 0.01 and at most 1"));
                }
            }
        }
    }
    Ok(settings)
}

fn validate_step(settings: &mut Settings, default: f64) -> Result<(), Error> {
    let step = numeric(settings.get("step").unwrap_or(&Value::from(default)))
        .ok_or_else(|| validation("step must be a finite number"))?;
    if !(0.0 < step && step <= 1.0) {
        return Err(validation("step must be greater than zero and at most 1"));
    }
    settings.insert("step".into(), float_value(step)?);
    Ok(())
}

fn validate_target(value: &Value) -> Result<(), Error> {
    let object = value
        .as_object()
        .ok_or_else(|| validation("native action requires a target object"))?;
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| validation("target kind must be input, output or mix"))?;
    let fields: &[&str] = match kind {
        "input" => &["channelId"],
        "output" => &["mixId"],
        "mix" => &["channelId", "mixId"],
        _ => return Err(validation("target kind must be input, output or mix")),
    };
    if object.len() != fields.len() + 1
        || !object.contains_key("kind")
        || fields.iter().any(|field| !object.contains_key(*field))
    {
        return Err(validation(
            "target must contain only its kind and required IDs",
        ));
    }
    for field in fields {
        // Fixed texts per member, so every refusal is a row of the text
        // table (`texts.rs`).
        let (empty, invalid) = if *field == "channelId" {
            (
                "channelId must be a non-empty channel ID",
                "channelId contains invalid characters",
            )
        } else {
            (
                "mixId must be a non-empty channel ID",
                "mixId contains invalid characters",
            )
        };
        let identifier = object
            .get(*field)
            .and_then(Value::as_str)
            .ok_or_else(|| validation(empty))?;
        if identifier.is_empty() || identifier.len() > 64 {
            return Err(validation(empty));
        }
        if !safe_id(identifier, 64) {
            return Err(validation(invalid));
        }
    }
    Ok(())
}

fn validate_sequence_settings(settings: &Settings) -> Result<Settings, Error> {
    if settings.keys().any(|key| {
        !matches!(
            key.as_str(),
            "failurePolicy" | "stepTimeoutMs" | "secondPress"
        )
    }) {
        return Err(validation("sequence settings contain unknown fields"));
    }
    let failure = settings.get("failurePolicy").and_then(Value::as_str);
    if !matches!(failure, Some("stop" | "continue")) {
        return Err(validation(
            "sequence failurePolicy must be stop or continue",
        ));
    }
    let timeout = settings
        .get("stepTimeoutMs")
        .cloned()
        .unwrap_or_else(|| Value::from(5000));
    if !is_strict_integer(&timeout)
        || timeout
            .as_i64()
            .is_none_or(|value| !(100..=10_000).contains(&value))
    {
        return Err(validation("sequence stepTimeoutMs must be 100 to 10000"));
    }
    let second = match settings.get("secondPress") {
        Some(value) => value
            .as_str()
            .ok_or_else(|| validation("sequence secondPress must be ignore or cancel"))?,
        None => "ignore",
    };
    if !matches!(second, "ignore" | "cancel") {
        return Err(validation("sequence secondPress must be ignore or cancel"));
    }
    Ok(Map::from_iter([
        (
            "failurePolicy".into(),
            Value::String(failure.unwrap_or_default().into()),
        ),
        ("stepTimeoutMs".into(), timeout),
        ("secondPress".into(), Value::String(second.into())),
    ]))
}

fn validate_wait(settings: Settings) -> Result<Settings, Error> {
    let valid = exact_keys(&settings, &["milliseconds"])
        && settings.get("milliseconds").is_some_and(|value| {
            is_strict_integer(value)
                && value
                    .as_i64()
                    .is_some_and(|number| (100..=10_000).contains(&number))
        });
    if valid {
        Ok(settings)
    } else {
        Err(validation("invalid native sequence"))
    }
}

fn validate_condition(settings: Settings) -> Result<Settings, Error> {
    if !exact_keys(&settings, &["target", "predicate"]) {
        return Err(validation("invalid native sequence"));
    }
    let valid_target = settings
        .get("target")
        .is_some_and(|target| validate_target(target).is_ok());
    let valid_predicate = matches!(
        settings.get("predicate").and_then(Value::as_str),
        Some("available" | "muted" | "unmuted")
    );
    if valid_target && valid_predicate {
        Ok(settings)
    } else {
        Err(validation("invalid native sequence"))
    }
}

fn validate_profile(settings: Settings) -> Result<Settings, Error> {
    let device = text_member(&settings, "device")?;
    if device != "current" && !safe_id(device, 128) {
        return Err(validation("device is invalid"));
    }
    let profile = text_member(&settings, "profileId")?;
    if profile.is_empty() {
        return Err(unconfigured("Choose a profile."));
    }
    if profile != "next" && !safe_id(profile, 128) {
        return Err(validation("profileId is invalid"));
    }
    Ok(settings)
}

fn validate_page_goto(settings: Settings) -> Result<Settings, Error> {
    let page = text_member(&settings, "page")?;
    if page.is_empty() {
        Err(unconfigured("Choose a page"))
    } else if !safe_id(page, 128) {
        Err(validation("pageId is invalid"))
    } else {
        Ok(settings)
    }
}

fn validate_navigation(settings: Settings) -> Result<Settings, Error> {
    let destination = settings.get("destination").and_then(Value::as_str);
    if !matches!(
        destination,
        Some("next" | "previous" | "home" | "back" | "page")
    ) {
        return Err(validation("Invalid navigation destination"));
    }
    if destination == Some("page") {
        if !exact_keys(&settings, &["destination", "pageId"]) {
            return Err(validation("Invalid navigation settings"));
        }
        if settings
            .get("pageId")
            .and_then(Value::as_str)
            .is_none_or(|value| !safe_id(value, 128))
        {
            return Err(validation("Invalid navigation identity"));
        }
    } else if !exact_keys(&settings, &["destination"]) {
        return Err(validation("Invalid navigation settings"));
    }
    Ok(settings)
}

fn validate_sound(settings: Settings) -> Result<Settings, Error> {
    let sound = settings.get("sound").and_then(Value::as_str);
    let file = settings
        .get("file")
        .and_then(Value::as_str)
        .filter(|file| !file.is_empty());
    if sound.is_some() == file.is_some() {
        return if sound.is_none() {
            Err(unconfigured("Choose a sound"))
        } else {
            Err(validation("choose exactly one of sound and file"))
        };
    }
    if let Some(sound) = sound {
        if myxstream_sounds::find(sound).is_none_or(|entry| !entry.picker_visible) {
            return Err(validation("unknown built-in sound"));
        }
        return Ok(settings);
    }
    let Some(file) = file else {
        return Err(unconfigured("Choose a sound"));
    };
    if !absolute_path(file) || file.chars().count() > 4096 {
        return Err(validation("sound file must be an absolute path"));
    }
    validate_sound_file_type(file)?;
    Ok(settings)
}

fn validate_sound_file_type(file: &str) -> Result<(), Error> {
    let suffix = file
        .rsplit_once('.')
        .map(|(_, suffix)| suffix.to_ascii_lowercase());
    if suffix.as_deref().is_none_or(|suffix| {
        !matches!(
            suffix,
            "wav" | "flac" | "ogg" | "oga" | "opus" | "mp3" | "aiff" | "aif"
        )
    }) {
        return Err(validation("unsupported sound file type"));
    }
    Ok(())
}

fn validate_timer(settings: Settings) -> Result<Settings, Error> {
    if settings.get("sound").and_then(Value::as_str) == Some("custom") {
        let path = text_member(&settings, "soundFile")?;
        if path.is_empty() {
            return Err(unconfigured("Choose a sound file"));
        }
        if !absolute_path(path) {
            return Err(validation("sound file must be an absolute path"));
        }
        validate_sound_file_type(path)?;
    }
    Ok(settings)
}

fn validate_display(settings: Settings) -> Result<Settings, Error> {
    validate_device_target(settings)
}

fn validate_device_target(settings: Settings) -> Result<Settings, Error> {
    let device = text_member(&settings, "device")?;
    if !matches!(device, "this" | "all")
        && (device.is_empty() || device.len() > 64 || !device.is_ascii())
    {
        return Err(validation("device is invalid"));
    }
    Ok(settings)
}

fn validate_url(mut settings: Settings) -> Result<Settings, Error> {
    let url = text_member(&settings, "url")?.trim().to_owned();
    if !url.is_empty() {
        validate_web_address(&url)?;
    }
    let open_with = text_member(&settings, "openWith")?;
    if !matches!(open_with, "default" | "get") && !is_desktop_id(open_with) {
        return Err(validation("desktopId is invalid"));
    }
    if open_with == "get"
        && settings.get("method").and_then(Value::as_str) == Some("post")
        && settings.get("contentType").and_then(Value::as_str) == Some("json")
        && let Some(body) = settings.get("body").and_then(Value::as_str)
        && !body.is_empty()
        && myxstream_core::json::parse(body.as_bytes()).is_err()
    {
        return Err(validation("Website JSON body is invalid"));
    }
    if url.is_empty() {
        return Err(unconfigured("URL is invalid"));
    }
    settings.insert("url".into(), Value::String(url));
    Ok(settings)
}

fn validate_hotkeys(settings: &Settings, keys: &[&str]) -> Result<Settings, Error> {
    let mut any = false;
    let mut canonical = Settings::new();
    for key in keys {
        let value = settings.get(*key).unwrap_or(&Value::Null);
        if value.is_null() {
            canonical.insert((*key).into(), Value::Null);
        } else {
            canonical.insert((*key).into(), validate_hotkey(value)?);
            any = true;
        }
    }
    if any {
        Ok(canonical)
    } else {
        Err(unconfigured("Assign a hotkey"))
    }
}

fn validate_hotkey(value: &Value) -> Result<Value, Error> {
    let object = value
        .as_object()
        .filter(|object| exact_keys(object, &["mods", "key"]))
        .ok_or_else(|| validation("a hotkey needs mods and key"))?;
    let mods = object
        .get("mods")
        .and_then(Value::as_array)
        .ok_or_else(|| validation("hotkey modifiers are invalid"))?;
    let mut names = Vec::with_capacity(mods.len());
    for modifier in mods {
        let name = modifier
            .as_str()
            .filter(|name| MODIFIERS.contains(name))
            .ok_or_else(|| validation("hotkey modifiers are invalid"))?;
        if names.contains(&name) {
            return Err(validation("hotkey modifiers are invalid"));
        }
        names.push(name);
    }
    let mut families = Vec::with_capacity(names.len());
    for name in &names {
        let family = name.split('_').next().unwrap_or(name);
        if families.contains(&family) {
            return Err(validation(
                "a modifier is given both generically and by side",
            ));
        }
        families.push(family);
    }
    let key = object
        .get("key")
        .and_then(Value::as_str)
        .ok_or_else(|| validation("hotkey key is invalid"))?;
    if !key.is_empty() && !valid_hotkey_key(key) {
        return Err(validation("hotkey key is invalid"));
    }
    if key.is_empty() && names.is_empty() {
        return Err(validation("a hotkey needs a key or a modifier"));
    }
    let ordered = MODIFIERS
        .iter()
        .filter(|candidate| names.contains(candidate))
        .map(|name| Value::String((*name).into()))
        .collect();
    Ok(Value::Object(Map::from_iter([
        ("mods".into(), Value::Array(ordered)),
        ("key".into(), Value::String(key.into())),
    ])))
}

const MODIFIERS: [&str; 12] = [
    "CTRL", "CTRL_L", "CTRL_R", "ALT", "ALT_L", "ALT_R", "SHIFT", "SHIFT_L", "SHIFT_R", "SUPER",
    "SUPER_L", "SUPER_R",
];

fn valid_hotkey_key(key: &str) -> bool {
    (key.len() == 1
        && key
            .as_bytes()
            .first()
            .is_some_and(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit()))
        || key.strip_prefix('F').is_some_and(|suffix| {
            suffix
                .parse::<u8>()
                .is_ok_and(|number| (1..=24).contains(&number))
                && !suffix.starts_with('0')
                && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
        || key.strip_prefix("NUMPAD_").is_some_and(|suffix| {
            suffix.len() == 1 && suffix.as_bytes().first().is_some_and(u8::is_ascii_digit)
                || matches!(
                    suffix,
                    "MULTIPLY" | "ADD" | "SUBTRACT" | "DECIMAL" | "DIVIDE" | "ENTER" | "CLEAR"
                )
        })
        || matches!(
            key,
            "LEFT"
                | "RIGHT"
                | "UP"
                | "DOWN"
                | "TAB"
                | "SPACE"
                | "ESCAPE"
                | "RETURN"
                | "BACKSPACE"
                | "HOME"
                | "END"
                | "PAGEUP"
                | "PAGEDOWN"
                | "HELP"
                | "DELETE"
                | "EXECUTE"
                | "INSERT"
                | "PRINT"
                | "SELECT"
                | "MENU"
                | "PAUSE"
                | "CLEAR"
                | "NUMBERSIGN"
                | "APOSTROPHE"
                | "COMMA"
                | "MINUS"
                | "PERIOD"
                | "SLASH"
                | "SEMICOLON"
                | "EQUAL"
                | "BRACKETLEFT"
                | "BACKSLASH"
                | "BRACKETRIGHT"
                | "GRAVE"
                | "BROWSER_BACK"
                | "BROWSER_FORWARD"
                | "BROWSER_REFRESH"
                | "BROWSER_SEARCH"
                | "BROWSER_FAVORITES"
                | "BROWSER_HOME"
                | "BROWSER_STOP"
                | "LAUNCH_0"
                | "LAUNCH_1"
                | "LAUNCH_MAIL"
                | "LAUNCH_MEDIA"
                | "MEDIA_NEXT"
                | "MEDIA_PLAY"
                | "MEDIA_PREVIOUS"
                | "MEDIA_STOP"
                | "VOLUME_DOWN"
                | "VOLUME_MUTE"
                | "VOLUME_UP"
                | "SLEEP"
                | "ZOOM"
        )
}

fn validate_open_path(mut settings: Settings) -> Result<Settings, Error> {
    let path = text_member(&settings, "path")?;
    if path.is_empty() {
        return Err(unconfigured("path must be an absolute local path"));
    }
    let Some(canonical) = normalise_open_path(path) else {
        return Err(validation("Use a full path, or one starting with ~/"));
    };
    settings.insert("path".into(), Value::String(canonical));
    Ok(settings)
}

fn validate_application(settings: Settings) -> Result<Settings, Error> {
    let id = text_member(&settings, "desktopId")?;
    if id.is_empty() {
        Err(unconfigured("desktopId is invalid"))
    } else if !is_desktop_id(id) {
        Err(validation("desktopId is invalid"))
    } else {
        Ok(settings)
    }
}

fn validate_close(settings: Settings) -> Result<Settings, Error> {
    let id = text_member(&settings, "desktopId")?;
    if !id.is_empty() && !is_desktop_id(id) {
        return Err(validation("desktopId is invalid"));
    }
    let path = text_member(&settings, "path")?;
    if !path.is_empty() && (!absolute_path(path) || path.contains('\0')) {
        return Err(validation("path must be an absolute local path"));
    }
    if !id.is_empty() && !path.is_empty() {
        return Err(validation(
            "Close Application takes an application or a path, not both",
        ));
    }
    if id.is_empty() && path.is_empty() {
        return Err(unconfigured("Choose an application or a program"));
    }
    Ok(settings)
}

fn validate_text(settings: Settings) -> Result<Settings, Error> {
    let text = text_member(&settings, "text")?;
    if text.is_empty() {
        return Err(unconfigured("text-entry text is invalid"));
    }
    if text.len() > 16_384 {
        return Err(validation("text-entry text is invalid"));
    }
    if settings.get("mode").and_then(Value::as_str) == Some("type") && text.chars().count() > 4096 {
        return Err(validation("Simulate typing is limited to 4096 characters"));
    }
    Ok(settings)
}

fn validate_media(settings: Settings) -> Result<Settings, Error> {
    if settings.get("action").and_then(Value::as_str) == Some("sound") {
        return validate_sound(settings);
    }
    Ok(settings)
}

fn validate_command(mut settings: Settings) -> Result<Settings, Error> {
    if !exact_keys(&settings, &["executable", "startIn", "arguments"]) {
        return Err(validation(
            "command settings require only executable and arguments",
        ));
    }
    let executable = text_member(&settings, "executable")?;
    let arguments_are_valid = settings
        .get("arguments")
        .and_then(Value::as_array)
        .is_some_and(|arguments| {
            arguments.len() <= 32
                && arguments.iter().all(|argument| {
                    argument.as_str().is_some_and(|text| {
                        text.chars().count() <= 4096
                            && text.len() <= 16_384
                            && !text.contains(['\0', '\n', '\r'])
                    })
                })
        });
    if executable.is_empty() && arguments_are_valid {
        return Err(unconfigured("command executable must be an absolute path"));
    }
    let Some(executable) = normalise_open_path(executable) else {
        return Err(validation("command executable must be an absolute path"));
    };
    if executable.chars().count() > 4096 {
        return Err(validation("command executable must be an absolute path"));
    }
    if !arguments_are_valid {
        return Err(validation("command arguments are invalid"));
    }
    let start_in = text_member(&settings, "startIn")?;
    let start_in = if start_in.is_empty() {
        String::new()
    } else {
        normalise_open_path(start_in)
            .filter(|path| path.chars().count() <= 4096)
            .ok_or_else(|| validation("command start folder must be empty or a local path"))?
    };
    settings.insert("executable".into(), Value::String(executable));
    settings.insert("startIn".into(), Value::String(start_in));
    Ok(settings)
}

fn validate_enum_exact(
    settings: Settings,
    key: &str,
    accepted: &[&str],
    message: &'static str,
) -> Result<Settings, Error> {
    if !exact_keys(&settings, &[key])
        || settings
            .get(key)
            .and_then(Value::as_str)
            .is_none_or(|value| !accepted.contains(&value))
    {
        Err(validation(message))
    } else {
        Ok(settings)
    }
}

fn validate_zones(settings: Settings, zones: &dyn TimeZoneCatalog) -> Result<Settings, Error> {
    let rows = settings
        .get("zones")
        .and_then(Value::as_array)
        .ok_or_else(|| validation("zones: time zones are invalid"))?;
    for row in rows {
        let zone = row
            .get("zone")
            .and_then(Value::as_str)
            .ok_or_else(|| validation("zones: time zones are invalid"))?;
        if !zones.contains(zone) {
            return Err(Error::Availability(zone.to_owned()));
        }
    }
    Ok(settings)
}

/// The Infobar's one zone: empty for this
/// computer's, else an available IANA zone, as each of the key Clock's.
fn validate_zone(settings: Settings, zones: &dyn TimeZoneCatalog) -> Result<Settings, Error> {
    let zone = settings
        .get("zone")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !zone.is_empty() && !zones.contains(zone) {
        return Err(Error::Availability(zone.to_owned()));
    }
    Ok(settings)
}

fn require_empty(settings: Settings, message: &'static str) -> Result<Settings, Error> {
    if settings.is_empty() {
        Ok(settings)
    } else {
        Err(validation(message))
    }
}

fn exact_keys(settings: &Settings, expected: &[&str]) -> bool {
    settings.len() == expected.len() && expected.iter().all(|key| settings.contains_key(*key))
}

fn member<'a>(settings: &'a Settings, key: &str) -> Result<&'a Value, Error> {
    settings
        .get(key)
        .ok_or_else(|| validation("native action settings are invalid"))
}

fn text_member<'a>(settings: &'a Settings, key: &str) -> Result<&'a str, Error> {
    settings
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| validation("native action settings are invalid"))
}

fn numeric(value: &Value) -> Option<f64> {
    value.as_f64().filter(|number| number.is_finite())
}

fn float_value(value: f64) -> Result<Value, Error> {
    Number::from_f64(value)
        .map(Value::Number)
        .ok_or_else(|| validation("number is not finite"))
}

fn is_strict_integer(value: &Value) -> bool {
    value.as_number().is_some_and(|number| {
        !number
            .to_string()
            .bytes()
            .any(|byte| matches!(byte, b'.' | b'e' | b'E'))
    })
}

fn safe_id(value: &str, maximum: usize) -> bool {
    !value.is_empty()
        && value.len() <= maximum
        && value.is_ascii()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn validation(message: impl Into<String>) -> Error {
    Error::Validation(message.into())
}

fn unconfigured(message: impl Into<String>) -> Error {
    Error::Unconfigured(message.into())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod settings_admission_tests;

mod paths;
use paths::{absolute_path, normalise_open_path, validate_web_address};
