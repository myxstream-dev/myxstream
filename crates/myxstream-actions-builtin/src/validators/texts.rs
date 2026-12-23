//! The validator set's text table.
//!
//! Every refusal of the built-in validators, the built-in container policy
//! and the schema layer they run is one fixed text of this table. The raw
//! text is the settings wording, which the CLI prints verbatim; the
//! sentence is what deckd sends as the message:
//! the same text with its first letter capitalised and a final period. Both
//! are `&'static str`, so no handler builds a wire text at run time
//! (`myxstream-ipc` `ValidatorText::new` takes only a static text).
//!
//! Two refusals carry the user's own data in their raw text and so have no
//! row of their own: the schema's `unknown settings: <keys>` and the clock
//! validator's `unknown time zone '<zone>'`. They answer with
//! [`FALLBACK`] and [`UNKNOWN_ZONE`] respectively.

use myxstream_actions::schema::{
    EXECUTABLE_TEXT_LIMIT, SCHEMA_TEXT_INVALID, START_IN_TEXT_LIMIT, URL_TEXT_LIMIT,
    ZONE_TEXT_LIMIT,
};

use crate::{Error, manifests::ActionKind};

/// The sentence of a refusal whose raw text is not a row of the table
/// (the registry's fallback wording).
pub const FALLBACK: &str = "This action's settings are not valid.";

/// The sentence of an unavailable time zone. The raw text names the
/// zone, which a fixed text cannot.
pub const UNKNOWN_ZONE: &str = "Unknown time zone.";

/// The sentence of [`Error::UnknownAction`] (the registry text).
pub const UNSUPPORTED_CONTROLLER: &str = "This controller is not supported.";

/// `(raw, sentence)` for every fixed refusal text, provider rules first,
/// then the schema layer's `<key>: <rule>` texts for every stored field of
/// the built-in manifests.
const TABLE: &[(&str, &str)] = &[
    // Audio Desk.
    (
        "native mute settings may contain only target, step and behaviour",
        "Mute has unsupported fields.",
    ),
    (
        "native monitor settings may contain only target",
        "Monitor has unsupported fields.",
    ),
    (
        "native volume settings may contain only target, step, fineStep, face, background and plateColour",
        "Volume dial has unsupported fields.",
    ),
    (
        "native volume settings may contain only target, action, shows, step and level",
        "Volume key has unsupported fields.",
    ),
    (
        "shows must be current or action",
        "Shows must be current or action.",
    ),
    ("Choose a channel", "Choose a channel."),
    (
        "native action requires a target object",
        "Choose a channel.",
    ),
    (
        "target kind must be input, output or mix",
        "Choose a valid channel type.",
    ),
    (
        "monitor target must be an Output Channel",
        "Choose an output channel.",
    ),
    (
        "target must contain only its kind and required IDs",
        "Channel has unsupported fields.",
    ),
    (
        "channelId must be a non-empty channel ID",
        "Choose a channel.",
    ),
    ("mixId must be a non-empty channel ID", "Choose a mix."),
    (
        "channelId contains invalid characters",
        "Channel has invalid characters.",
    ),
    (
        "mixId contains invalid characters",
        "Mix has invalid characters.",
    ),
    (
        "step must be a finite number",
        "Step must be a finite number.",
    ),
    (
        "step must be greater than zero and at most 1",
        "Step must be above 0 and at most 1.",
    ),
    (
        "step must be at least 0.01 and at most 1",
        "Step must be from 0.01 to 1.",
    ),
    (
        "behaviour must be toggle or momentary",
        "Behaviour must be toggle or momentary.",
    ),
    (
        "fineStep must be a number between 0 and 1",
        "Fine step must be from 0 to 1.",
    ),
    (
        "volume action must be increase, decrease or set",
        "Volume must increase, decrease or set.",
    ),
    (
        "level must be a number between 0 and 1",
        "Level must be from 0 to 1.",
    ),
    // Multi Action family.
    (
        "sequence settings contain unknown fields",
        "Sequence has unsupported fields.",
    ),
    (
        "sequence failurePolicy must be stop or continue",
        "Choose stop or continue on failure.",
    ),
    (
        "sequence stepTimeoutMs must be 100 to 10000",
        "Step timeout must be 100 to 10000 ms.",
    ),
    (
        "sequence secondPress must be ignore or cancel",
        "Choose ignore or cancel on second press.",
    ),
    ("invalid native sequence", "This Multi Action is not valid."),
    (
        "composition settings must be empty",
        "Composition settings must be empty.",
    ),
    ("invalid built-in action", "This action is not valid."),
    ("invalid built-in container", "This container is not valid."),
    // Navigation.
    ("device is invalid", "Choose a device."),
    ("profileId is invalid", "Choose a profile."),
    ("Choose a page", "Choose a page."),
    ("pageId is invalid", "Choose a page."),
    (
        "page indicator settings must be empty",
        "Page indicator has unsupported fields.",
    ),
    (
        "Invalid navigation destination",
        "Invalid navigation destination.",
    ),
    (
        "Invalid navigation settings",
        "Invalid navigation settings.",
    ),
    (
        "Invalid navigation identity",
        "Invalid navigation identity.",
    ),
    // Sound playback and Device Control.
    ("Choose a sound file", "Choose a sound file."),
    (
        "sound file must be an absolute path",
        "Sound file must be an absolute path.",
    ),
    (
        "unsupported sound file type",
        "Unsupported sound file type.",
    ),
    (
        "brightness settings are invalid",
        "Brightness settings are invalid.",
    ),
    ("virtual deck device is invalid", "Choose a virtual deck."),
    // System.
    (
        "URL must be an HTTP(S) address without credentials",
        "Enter an HTTP(S) URL without a login.",
    ),
    ("URL is invalid", "Enter a valid URL."),
    (
        "Website JSON body is invalid",
        "Body must contain valid JSON.",
    ),
    ("desktopId is invalid", "Choose an app."),
    ("Assign a hotkey", "Set a hotkey."),
    (
        "a hotkey needs mods and key",
        "The hotkey needs modifiers and a key.",
    ),
    (
        "hotkey modifiers are invalid",
        "The hotkey modifiers are not valid.",
    ),
    (
        "a modifier is given both generically and by side",
        "Do not mix sided and general modifiers.",
    ),
    ("hotkey key is invalid", "The hotkey key is not valid."),
    (
        "a hotkey needs a key or a modifier",
        "The hotkey needs a key or modifier.",
    ),
    (
        "path must be an absolute local path",
        "Choose an absolute local path.",
    ),
    (
        "Use a full path, or one starting with ~/",
        "Use a full path, or start with ~/.",
    ),
    (
        "Close Application takes an application or a path, not both",
        "Choose an app or a program, not both.",
    ),
    (
        "Choose an application or a program",
        "Choose an application or a program.",
    ),
    ("text-entry text is invalid", "Text is not valid."),
    (
        "Simulate typing is limited to 4096 characters",
        "Text is limited to 4096 characters.",
    ),
    ("media player is invalid", "Media player is invalid."),
    (
        "command settings require only executable and arguments",
        "Run Command contains unsupported fields.",
    ),
    (
        "command executable must be an absolute path",
        "Program must use a full path or ~/.",
    ),
    (
        "command start folder must be empty or a local path",
        "Start in must use a full path or ~/.",
    ),
    ("command arguments are invalid", "Arguments are not valid."),
    (
        ActionKind::desktop_integration_error(),
        ActionKind::desktop_integration_sentence(),
    ),
    (
        "system information settings are invalid",
        "System info has unsupported fields.",
    ),
    (
        "system information mount point must be absolute",
        "Mount point must be an absolute path.",
    ),
    // Registry and number fallbacks.
    (
        "native action settings are invalid",
        "This action's settings are not valid.",
    ),
    ("number is not finite", "Number is not finite."),
    // Schema layer: texts without a key prefix.
    (SCHEMA_TEXT_INVALID.raw, SCHEMA_TEXT_INVALID.sentence),
    (EXECUTABLE_TEXT_LIMIT.raw, EXECUTABLE_TEXT_LIMIT.sentence),
    (START_IN_TEXT_LIMIT.raw, START_IN_TEXT_LIMIT.sentence),
    (URL_TEXT_LIMIT.raw, URL_TEXT_LIMIT.sentence),
    (ZONE_TEXT_LIMIT.raw, ZONE_TEXT_LIMIT.sentence),
    // Schema layer: `<key>: <rule>` for every stored built-in field.
    (
        "action: not one of the options",
        "Choose an available action.",
    ),
    (
        "background: not one of the options",
        "Background has an invalid choice.",
    ),
    ("body: text is invalid", "Body is not valid."),
    (
        "bringToFront: must be true or false",
        "Bring to front must be on or off.",
    ),
    ("channel: must be a scalar", "Choose an available channel."),
    (
        "contentType: not one of the options",
        "Content type has an invalid choice.",
    ),
    (
        "dateColour: not one of the options",
        "Date colour has an invalid choice.",
    ),
    ("desktopId: must be a scalar", "Choose an app."),
    ("device: must be a scalar", "Choose a device."),
    ("duration: must be a number", "Duration must be a number."),
    ("duration: out of range", "Duration is out of range."),
    (
        "face: not one of the options",
        "Face has an invalid choice.",
    ),
    (
        "faceColour: not one of the options",
        "Face colour has an invalid choice.",
    ),
    (
        "fade: not one of the options",
        "Fade has an invalid choice.",
    ),
    (
        "fadeSeconds: must be a number",
        "Fade duration must be a number.",
    ),
    (
        "fadeSeconds: out of range",
        "Fade duration is out of range.",
    ),
    (
        "flashColons: must be true or false",
        "Flashing colons must be on or off.",
    ),
    (
        "force: must be true or false",
        "Force quit must be on or off.",
    ),
    ("hotkey1: hotkey is invalid", "Hotkey 1 is not valid."),
    ("hotkey2: hotkey is invalid", "Hotkey 2 is not valid."),
    ("hotkey: hotkey is invalid", "Hotkey is not valid."),
    (
        "hour12: must be true or false",
        "Twelve-hour time must be on or off.",
    ),
    (
        "iconColour: not one of the options",
        "Icon colour has an invalid choice.",
    ),
    (
        "levelColour: not one of the options",
        "Level colour has an invalid choice.",
    ),
    (
        "longTime: must be true or false",
        "Show seconds must be on or off.",
    ),
    (
        "method: not one of the options",
        "Method has an invalid choice.",
    ),
    (
        "mode: not one of the options",
        "Mode has an invalid choice.",
    ),
    (
        "openWith: must be a scalar",
        "Open with has an invalid value.",
    ),
    (
        "operation: not one of the options",
        "Operation has an invalid choice.",
    ),
    ("page: must be a number", "Page must be a number."),
    ("page: must be a scalar", "Choose a page."),
    ("page: out of range", "Page is out of range."),
    (
        "pageIndicator: not one of the options",
        "Page indicator has an invalid choice.",
    ),
    ("percent: must be a number", "Percent must be a number."),
    ("percent: out of range", "Percent is out of range."),
    (
        "plateColour: not one of the options",
        "Plate colour has an invalid choice.",
    ),
    (
        "press: hotkey is invalid",
        "Press or touch hotkey is not valid.",
    ),
    (
        "pressEnter: must be true or false",
        "Press Enter must be on or off.",
    ),
    ("profileId: must be a scalar", "Choose a profile."),
    (
        "rotateCcw: hotkey is invalid",
        "Turn left hotkey is not valid.",
    ),
    (
        "rotateCw: hotkey is invalid",
        "Turn right hotkey is not valid.",
    ),
    (
        "showDate: must be true or false",
        "Show date must be on or off.",
    ),
    (
        "showFace: must be true or false",
        "Show face must be on or off.",
    ),
    (
        "showPageName: must be true or false",
        "Show page name must be on or off.",
    ),
    (
        "showSeconds: must be true or false",
        "Show seconds must be on or off.",
    ),
    (
        "showTicks: must be true or false",
        "Show ticks must be on or off.",
    ),
    (
        "showTime: must be true or false",
        "Show time must be on or off.",
    ),
    (
        "showWeekday: must be true or false",
        "Show weekday must be on or off.",
    ),
    (
        "sound: not one of the options",
        "Sound has an invalid choice.",
    ),
    ("fineStep: must be a number", "Fine step must be a number."),
    ("fineStep: out of range", "Fine step is out of range."),
    (
        "metric: not one of the options",
        "Metric has an invalid choice.",
    ),
    (
        "stat: not one of the options",
        "Statistic has an invalid choice.",
    ),
    ("step: must be a number", "Step must be a number."),
    ("step: out of range", "Step is out of range."),
    (
        "stripColons: must be true or false",
        "Strip colons must be on or off.",
    ),
    (
        "style: not one of the options",
        "Style has an invalid choice.",
    ),
    ("text: text is invalid", "Text is not valid."),
    (
        "timeColour: not one of the options",
        "Time colour has an invalid choice.",
    ),
    (
        "touchTint: not one of the options",
        "Touch tint has an invalid choice.",
    ),
    (
        "useTimer: must be true or false",
        "Use timer must be on or off.",
    ),
    ("volume: must be a number", "Volume must be a number."),
    ("volume: out of range", "Volume is out of range."),
    ("zones: time zones are invalid", "Locations are not valid."),
];

/// Every `(raw, sentence)` row, in table order.
#[must_use]
pub fn table() -> &'static [(&'static str, &'static str)] {
    TABLE
}

/// The sentence of one raw validator text, or [`FALLBACK`] for a text
/// that is not a row (one carrying user data).
#[must_use]
pub fn sentence(raw: &str) -> &'static str {
    TABLE
        .iter()
        .find(|(candidate, _)| *candidate == raw)
        .map_or(FALLBACK, |(_, sentence)| sentence)
}

/// The sentence of a validator refusal.
///
/// [`Error::Manifest`] is a build defect, not a refusal of the user's
/// settings; it answers [`FALLBACK`] so the caller still has a fixed text.
#[must_use]
pub fn sentence_for(error: &Error) -> &'static str {
    match error {
        Error::UnknownAction => UNSUPPORTED_CONTROLLER,
        Error::Validation(raw) | Error::Unconfigured(raw) => sentence(raw),
        Error::ValidationSentence(_, sentence) => sentence,
        Error::Availability(_) => UNKNOWN_ZONE,
        Error::Manifest(_) | Error::Runtime => FALLBACK,
    }
}
