//! Built-in action discovery in `deck key` and `deck dial` help.
//!
//! Names, ids and controllers come from the provider catalogue, including
//! platform-specific entries. The assignment guidance describes the CLI forms.

use std::fmt::Write;

use myxstream_actions_builtin::Controller::{Encoder, Keypad, Neo};
use myxstream_actions_builtin::{Controller, ids, manifests};
use serde_json::{Map, Number, Value, json};

use super::DesktopText;

const TEXT_COMMAND: &str = "deck key text defaults to --mode type. Use --mode paste to replace the clipboard contents and paste. Add --press-enter to press Enter afterwards in either mode.";

const COLOUR_ROLES: [&str; 12] = [
    "fg_bright",
    "fg_dim",
    "surface_2",
    "key_ground",
    "bg_deep",
    "red",
    "orange",
    "yellow",
    "green",
    "cyan",
    "blue",
    "magenta",
];

const SOUND_EXTENSIONS: &str = ".wav, .flac, .ogg, .oga, .opus, .mp3, .aiff or .aif";

pub(super) fn keys() -> String {
    render(Keypad, "key")
}

pub(super) fn text_command() -> String {
    TEXT_COMMAND.to_owned()
}

pub(super) fn dials() -> String {
    render(Encoder, "dial")
}

fn render(controller: Controller, group: &str) -> String {
    let Ok(catalogue) = manifests::catalog() else {
        return String::from("Built-in action list is unavailable.");
    };
    let mut text = format!("Built-in actions for {group}s\n");
    for action in catalogue
        .manifests
        .iter()
        .flat_map(|manifest| &manifest.actions)
    {
        if action.controllers.contains(&controller) {
            let id = action.uuid.as_str();
            let method = assignment(id, controller);
            let _ = writeln!(text, "  {id} - {} - {method}", action.name);
        }
    }
    let _ = write!(
        text,
        "\nFor set --action, pass the full id shown above. For an audio target, choose\n\
         --target input with --channel-id, --target output with --mix-id, or --target mix with both.\n\
         Read deck {group} set --help for channel ids and options.\n\
         For deck draft edit with control.set, put the id in control.action.uuid and set\n\
         control.action.plugin to {} and control.controller to {controller:?}.\n\
         Search deck action --help by name or id for the built-in settings reference.\n\
         See deck draft edit --help for control members and complete examples.",
        ids::PROVIDER,
    );
    text
}

/// Render the same merged schemas used by the action editor, including fields
/// hidden in the editor that can still be stored.
pub(super) fn settings_reference() -> String {
    let Ok(catalogue) = manifests::catalog() else {
        return String::from("Built-in settings reference is unavailable.");
    };
    let mut actions: Vec<_> = catalogue
        .manifests
        .iter()
        .flat_map(|manifest| &manifest.actions)
        .collect();
    actions.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.uuid.as_str().cmp(b.uuid.as_str()))
    });

    let mut text = settings_reference_heading();
    for action in actions {
        let extension = action.extension.as_ref();
        let schema = extension.and_then(|extension| extension.schema().ok());
        let unconfigured = extension.and_then(|extension| extension.unconfigured_field.as_deref());
        let id = action.uuid.as_str();
        for (controller, label) in [(Keypad, "key"), (Encoder, "dial"), (Neo, "infobar")] {
            if !action.controllers.contains(&controller) {
                continue;
            }
            let _ = writeln!(text, "\n{} ({label}) - {id}", action.name);
            let fields = match &schema {
                Some(schema) => schema.fields(),
                None => &[],
            };
            let mut wrote_field = false;
            for field in fields
                .iter()
                .filter(|field| field.is_stored() && field.applies_to(controller))
            {
                let Some(key) = field.key.as_deref() else {
                    continue;
                };
                wrote_field = true;
                let kind = field
                    .raw
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let page_destination = id == ids::DECK_NAVIGATE && key == "pageId";
                let default = field.default.as_ref().filter(|_| !page_destination);
                let kind_name = value_type(
                    kind,
                    default,
                    field.options.iter().all(|option| option.value.is_string()),
                );
                let requirement = setting_requirement(id, key, kind, unconfigured);
                let _ = write!(text, "  {key}  {kind_name}");
                write_text_bounds(&mut text, kind, field.max_length, field.max_items);
                write_numeric_help(
                    &mut text,
                    field.minimum.as_ref(),
                    field.maximum.as_ref(),
                    field.scale.as_ref(),
                    field.suffix.as_deref(),
                );
                if kind == "target" {
                    write_choices(&mut text, target_kinds(&field.raw));
                } else {
                    write_choices(&mut text, field.options.iter().map(|option| &option.value));
                }
                if let Some(source) = &field.source {
                    let _ = write!(text, "; choices also from {}", source_help(source));
                }
                let _ = write!(text, "; {requirement}");
                write_setting_defaults(&mut text, default, &field.raw);
                if page_destination {
                    text.push_str("; omit otherwise");
                }
                if let Some(file) = &field.file_key {
                    write_sound_alternative(&mut text, file, &field.raw);
                }
                text.push('\n');
            }
            if !wrote_field {
                text.push_str("  No settings.\n");
            }
            write_settings_note(&mut text, id, controller);
            if let Some(extension) = extension {
                for (gesture, choices) in [
                    ("hold", &extension.gestures.hold),
                    ("doublePress", &extension.gestures.double),
                ] {
                    for choice in choices {
                        let _ =
                            writeln!(text, "  {gesture} choice {} - {}", choice.id, choice.label);
                    }
                }
            }
        }
    }
    let _ = write!(text, "\n{}", slotted_examples());
    text.truncate(text.trim_end().len());
    text
}

fn settings_reference_heading() -> String {
    format!(
        "Built-in settings reference (keys, dials and Infobar, by action name)\n\
         Use these JSON members inside control.settings with deck draft edit control.set.\n\
         Set control.action.plugin to {} and control.action.uuid to the full id below.\n\
         See deck draft edit --help for control members and complete examples.\n\
         Defaults below are values offered by the editor. Required in params means you must send\n\
         the value explicitly, even when the editor offers a default. Required means the control\n\
         needs the value to work but can be placed before setup. Follow the condition on any row that says applies when.\n\
         Fractions shown as stored values use 0.05 for 5 percentage points when scaled as a percent.\n\n\
         Timer soundFile and Multimedia file use absolute paths ending in {SOUND_EXTENSIONS}.\n\n\
         Colour roles are theme colour names. Shared choices are {}.\n\n\
         Stored hotkeys\n\
           Use exact upper-case names in the mods array and key string. For example, {{\"mods\":[\"CTRL_L\"],\"key\":\"RETURN\"}}.\n\
           Modifiers are CTRL, ALT, SHIFT and SUPER, each also with _L or _R. Use one name per modifier family.\n\
           Use an empty key with one or more modifiers for a modifier-only hotkey.\n\
           Keys include A-Z, 0-9, F1-F24, NUMPAD_0-NUMPAD_9, and NUMPAD_ followed by MULTIPLY, ADD,\n\
           SUBTRACT, DECIMAL, DIVIDE, ENTER or CLEAR. Other stored key names are\n\
           LEFT, RIGHT, UP, DOWN, TAB, SPACE, ESCAPE, RETURN, BACKSPACE, HOME, END, PAGEUP, PAGEDOWN,\n\
           HELP, DELETE, EXECUTE, INSERT, PRINT, SELECT, MENU, PAUSE, CLEAR, NUMBERSIGN, APOSTROPHE,\n\
           COMMA, MINUS, PERIOD, SLASH, SEMICOLON, EQUAL, BRACKETLEFT, BACKSLASH, BRACKETRIGHT, GRAVE,\n\
           BROWSER_BACK, BROWSER_FORWARD, BROWSER_REFRESH, BROWSER_SEARCH, BROWSER_FAVORITES,\n\
           BROWSER_HOME, BROWSER_STOP, LAUNCH_0, LAUNCH_1, LAUNCH_MAIL, LAUNCH_MEDIA, MEDIA_NEXT,\n\
           MEDIA_PLAY, MEDIA_PREVIOUS, MEDIA_STOP, VOLUME_DOWN, VOLUME_MUTE, VOLUME_UP, SLEEP and ZOOM.\n",
        ids::PROVIDER,
        COLOUR_ROLES.join(", ")
    )
}

fn write_text_bounds(text: &mut String, kind: &str, max_length: usize, max_items: Option<usize>) {
    if matches!(kind, "text" | "textarea" | "path" | "lines") {
        let unit = if kind == "lines" { " per item" } else { "" };
        let _ = write!(text, ", up to {max_length} characters{unit}");
    }
    if let Some(maximum) = max_items {
        let _ = write!(text, ", up to {maximum} items");
    }
}

fn target_kinds(field: &Value) -> impl Iterator<Item = &Value> {
    field
        .get("kinds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn write_choices<'a>(text: &mut String, values: impl Iterator<Item = &'a Value>) {
    let mut values: Vec<_> = values.filter(|value| value.as_str() != Some("")).collect();
    if let Some(start) = values.windows(COLOUR_ROLES.len()).position(|window| {
        window
            .iter()
            .zip(COLOUR_ROLES)
            .all(|(value, role)| value.as_str() == Some(role))
    }) {
        values.drain(start..start + COLOUR_ROLES.len());
        let _ = write!(text, "; choices: shared colour roles above");
        if !values.is_empty() {
            let extra: Vec<_> = values.iter().map(ToString::to_string).collect();
            let _ = write!(text, ", plus {}", extra.join(", "));
        }
    } else if !values.is_empty() {
        let choices: Vec<_> = values.iter().map(ToString::to_string).collect();
        let _ = write!(text, "; choices: {}", choices.join(", "));
    }
}

fn write_numeric_help(
    text: &mut String,
    minimum: Option<&Number>,
    maximum: Option<&Number>,
    scale: Option<&Number>,
    suffix: Option<&str>,
) {
    if let Some(minimum) = minimum {
        let _ = write!(text, ", min {}", decimal(minimum));
    }
    if let Some(maximum) = maximum {
        let _ = write!(text, ", max {}", decimal(maximum));
    }
    if let Some(suffix) = suffix.map(str::trim) {
        if let Some(scale) = scale {
            let _ = write!(
                text,
                " (stored value × {} gives displayed {suffix})",
                decimal(scale)
            );
        } else {
            let _ = write!(text, " ({suffix})");
        }
    }
}

fn decimal(number: &Number) -> String {
    let literal = number.to_string();
    if literal.contains(['e', 'E'])
        && let Some(decimal) = number.as_f64()
    {
        return decimal.to_string();
    }
    literal
}

fn write_sound_alternative(text: &mut String, file: &str, field: &Value) {
    let _ = write!(
        text,
        "\n  {file}  string, absolute path ending in {SOUND_EXTENSIONS}; one of sound or file required"
    );
    write_setting_defaults(text, None, field);
}

fn write_setting_defaults(text: &mut String, default: Option<&Value>, field: &Value) {
    if let Some(default) = default {
        let literal = default
            .as_number()
            .map_or_else(|| default.to_string(), decimal);
        let _ = write!(text, "; default: {literal}");
    } else {
        text.push_str("; default: none");
    }
    if let Some(defaults) = field.get("effectiveDefaults").and_then(Value::as_array) {
        for entry in defaults {
            let Some(default) = entry.get("value") else {
                continue;
            };
            let _ = write!(text, "; display default {default}");
            if let Some(condition) = entry.get("when").and_then(Value::as_str) {
                let _ = write!(text, " when {condition}");
            } else {
                text.push_str(" otherwise");
            }
        }
    }
    if let Some(condition) = field.get("visibleWhen").and_then(Value::as_str) {
        let _ = write!(text, "; applies when {condition}");
    }
}

fn value_type<'a>(kind: &'a str, default: Option<&Value>, string_choices: bool) -> &'a str {
    match kind {
        "int" => "integer",
        "slider" if default.and_then(Value::as_i64).is_some() => "integer",
        "slider" => "number",
        "checkbox" => "boolean (true or false)",
        "text" | "textarea" | "path" => "string",
        "select" | "radio" | "sound" if string_choices => "string",
        "select" | "radio" | "sound" => "JSON scalar",
        "color" => "string (#RRGGBB)",
        "target" => "object with kind and channelId (input), mixId (output), or both (mix)",
        "hotkey" => "object {mods: [strings], key: string}, or null",
        "timezones" => {
            "array of up to 32 objects {zone: IANA name, name: label}, 64 characters per string"
        }
        "lines" => "array of strings",
        _ => kind,
    }
}

fn source_help(source: &str) -> &str {
    match source {
        "inputChannels" => "channels[].id in channel list --json",
        "decks" => "devices[].deviceId in deck device list --json",
        "virtualDecks" => "deviceId in deck device virtual list --json",
        "profiles" => "profiles[].id in deck profile list --json",
        "pages" => "page ids in deck authoring show --json",
        "applications" | "browsers" => {
            "installed desktop entry ids (see deck key application --help)"
        }
        "aiAgents" => "the AI Usage action editor's agent list",
        "aiLimits" => {
            "the chosen agent's limits in the action editor (use an empty string for the first limit)"
        }
        _ => source,
    }
}

/// Request rules beyond the merged editor schema.
/// The help test admits the documented minimum, defaults and conditional cases.
fn setting_requirement(
    id: &str,
    key: &str,
    kind: &str,
    unconfigured: Option<&str>,
) -> &'static str {
    match (id, key) {
        (ids::WORKFLOW_SEQUENCE, "failurePolicy")
        | (ids::WORKFLOW_WAIT, "milliseconds")
        | (ids::DECK_NAVIGATE, "destination" | "pageId")
        | (ids::DESKTOP_COMMAND, "executable" | "arguments")
        | (ids::SYSTEM_INFO, "mount")
        | (DesktopText::DESKTOP_MENU_ACTION, "operation") => "required in params",
        (_, "predicate" | "target")
            if id.strip_prefix(ids::PROVIDER) == Some(".workflow.condition") =>
        {
            "required in params"
        }
        (ids::DESKTOP_MEDIA, "sound") => "one of sound or file required",
        (ids::DECK_TIMER, "soundFile") | (ids::DECK_VIRTUAL_TOGGLE, "device") | (_, "hotkey") => {
            "required"
        }
        _ if kind == "target" || unconfigured == Some(key) => "required",
        _ => "optional",
    }
}

/// Additional requirements enforced by the built-in validators and runtime.
fn write_settings_note(text: &mut String, id: &str, controller: Controller) {
    let note = match id {
        ids::AUDIO_VOLUME if controller == Keypad => {
            "Read the target ids from channel list or mix list --json. With audio target options, deck key set defaults to 1 percentage point. The editor and JSON settings default to 5 points (step 0.05) for Increase or Decrease. For Set, level defaults to 0.5."
        }
        ids::AUDIO_VOLUME => {
            "Read the target ids from channel list or mix list --json. The editor and deck dial set with audio target options default to 1 percentage point. In JSON settings, step defaults to 0.01 (1 point) and fineStep also defaults to 0.01."
        }
        ids::AUDIO_MUTE => {
            "Read channelId from channels[].id in channel list --json and mixId from mixes[].id in mix list --json."
        }
        ids::DESKTOP_SHORTCUT | ids::SYSTEM_HOTKEY_SWITCH => {
            "Supply at least one non-null hotkey. Use the stored names above."
        }
        ids::SYSTEM_CLOSE => "Supply exactly one non-empty desktopId or absolute executable path.",
        ids::DESKTOP_COMMAND => {
            "Use an absolute or ~/ path for executable. Use [] for no arguments. Omit startIn or use an empty string for the home folder."
        }
        ids::DECK_TIMER => "Set duration in seconds.",
        ids::WORKFLOW_SEQUENCE => {
            "Any page-changing step must be last, including Next Page, Previous Page, Go To Page and Change page. See deck key sequence --help for a --steps-json example."
        }
        ids::SYSTEM_INFO => "Use an absolute mount path for the disk metric.",
        ids::DESKTOP_TEXT => {
            text.push_str("  Sending only text types it. JSON settings use mode and pressEnter.\n");
            TEXT_COMMAND
        }
        ids::DESKTOP_URL => {
            "Use a full http:// or https:// URL. For a JSON POST, body is a string containing a JSON document."
        }
        ids::DESKTOP_FILE => "Use an absolute path, ~ for home, or a path starting with ~/.",
        _ => return,
    };
    let _ = writeln!(text, "  {note}");
}

pub(super) fn key_set_examples() -> String {
    format!(
        "Examples:\n  myxstream deck key set DECK1 0 --action {} --target input --channel-id music --step 5\n  \
         myxstream deck key set DECK1 1 --action {} --target input --channel-id music\n  \
         myxstream deck key set DECK1 0 --plugin com.example.plugin --action example.toggle",
        ids::AUDIO_VOLUME,
        ids::AUDIO_MUTE,
    )
}

pub(super) fn dial_set_examples() -> String {
    format!(
        "Examples:\n  myxstream deck dial set DECK1 0 --action {} --target input --channel-id music --step 5\n  \
         myxstream deck dial set DECK1 0 --plugin com.example.plugin --action example.adjust",
        ids::AUDIO_VOLUME,
    )
}

fn example_control(uuid: &str, controller: &str, settings: Value) -> Map<String, Value> {
    Map::from_iter([
        (
            "action".to_owned(),
            json!({"plugin": ids::PROVIDER, "uuid": uuid}),
        ),
        ("controller".to_owned(), Value::from(controller)),
        ("settings".to_owned(), settings),
    ])
}

pub(super) fn sequence_example() -> String {
    let steps = json!([
        example_control(ids::WORKFLOW_WAIT, "Keypad", json!({"milliseconds": 500})),
        example_control(ids::DECK_NAVIGATE, "Keypad", json!({"destination": "next"})),
    ]);
    format!(
        "Example with --steps-json\n  myxstream deck key sequence DECK1 PROFILE_ID PAGE_ID 0 'Wait then change page' --steps-json '{steps}' --revision 42"
    )
}

fn container_examples() -> String {
    let target = json!({"kind": "input", "channelId": "music"});
    let mut sequence = example_control(
        ids::WORKFLOW_SEQUENCE,
        "Keypad",
        json!({"failurePolicy": "stop"}),
    );
    sequence.insert(
        "children".to_owned(),
        json!([
            example_control(
                ids::AUDIO_MUTE,
                "Keypad",
                json!({"target": target, "behaviour": "toggle"})
            ),
            example_control(ids::WORKFLOW_WAIT, "Keypad", json!({"milliseconds": 500})),
        ]),
    );
    let mut bank = example_control(ids::DIAL_BANK, "Encoder", json!({}));
    bank.insert(
        "dialBank".to_owned(),
        json!({"members": [
        example_control(ids::AUDIO_VOLUME, "Encoder", json!({"target": target, "step": 0.05})),
        example_control(ids::DECK_BRIGHTNESS_DIAL, "Encoder", json!({})),
    ], "selected": 0}),
    );
    let mut gesture = example_control(
        ids::AUDIO_MUTE,
        "Keypad",
        json!({"target": target, "behaviour": "momentary"}),
    );
    gesture.insert(
        "gestures".to_owned(),
        json!({"hold": {
            "kind": "choice", "choice": "momentary", "settings": {"behaviour": "momentary"},
        }}),
    );

    let mut text = String::from("Container and gesture parameter examples\n");
    for (label, kind, control) in [
        ("Multi Action with two children", "key", sequence),
        ("Dial Stack with two members", "dial", bank),
        ("Mute with a Hold gesture", "key", gesture),
    ] {
        let params = json!({
            "profileId": "PROFILE_ID", "pageId": "PAGE_ID", "kind": kind,
            "index": 0, "control": control,
        });
        let _ = writeln!(text, "{label}\n  control.set --params '{params}'");
    }
    text
}

fn slotted_examples() -> String {
    let Ok(catalogue) = manifests::catalog() else {
        return String::new();
    };
    let actions = catalogue
        .manifests
        .iter()
        .flat_map(|manifest| &manifest.actions);
    let mut text = String::from(
        "Key Logic and Action Trigger children\n\
Each Key Logic child needs a container object with slot single (single press),\n\
double (double press) or hold (long press). Each Action Trigger child needs\n\
slot rotate_ccw (turn left), press (dial press) or rotate_cw (turn right).\n\
Use Keypad children and each slot at most once per parent.\n",
    );
    for (name, kind, controller, slot) in [
        ("Key Logic", "key", "Keypad", "single"),
        ("Action Trigger", "dial", "Encoder", "press"),
    ] {
        // clone: each example searches the entire catalogue.
        let Some(action) = actions.clone().find(|action| action.name == name) else {
            continue;
        };
        let mut parent = example_control(action.uuid.as_str(), controller, json!({}));
        let mut child = example_control(
            ids::AUDIO_MUTE,
            "Keypad",
            json!({
                "target": {"kind": "input", "channelId": "music"}, "behaviour": "toggle",
            }),
        );
        child.insert("container".to_owned(), json!({"slot": slot}));
        parent.insert("children".to_owned(), json!([child]));
        let params = json!({
            "profileId": "PROFILE_ID", "pageId": "PAGE_ID", "kind": kind,
            "index": 0, "control": parent,
        });
        let _ = writeln!(text, "{name}\n  control.set --params '{params}'");
    }
    text
}

pub(super) fn draft_edit_examples() -> String {
    let containers = container_examples();
    let slotted = slotted_examples();
    format!(
        r#"{containers}
{slotted}
Examples:
  myxstream deck draft edit DECK1 control.set --revision 42 --params '{{"profileId":"PROFILE_ID","pageId":"PAGE_ID","kind":"key","index":0,"control":{{"action":{{"plugin":"{}","uuid":"{}"}},"controller":"Keypad","settings":{{"target":{{"kind":"input","channelId":"music"}},"behaviour":"toggle"}}}}}}' --json
  myxstream deck draft edit DECK1 control.set --revision 42 --params '{{"profileId":"PROFILE_ID","pageId":"PAGE_ID","kind":"dial","index":0,"control":{{"action":{{"plugin":"{}","uuid":"{}"}},"controller":"Encoder","settings":{{"target":{{"kind":"input","channelId":"music"}},"step":0.05}}}}}}' --json
  myxstream deck draft edit DECK1 page.remove --revision 42 --params '{{"profileId":"PROFILE_ID","pageId":"PAGE_ID","confirm":true}}' --json"#,
        ids::PROVIDER,
        ids::AUDIO_MUTE,
        ids::PROVIDER,
        ids::AUDIO_VOLUME,
    )
}

fn assignment(id: &str, controller: Controller) -> &'static str {
    match (controller, id) {
        (Keypad, ids::AUDIO_VOLUME) => {
            "deck key set --action with an audio target and optional --step"
        }
        (Encoder, ids::AUDIO_VOLUME) => {
            "deck dial set --action with an audio target and optional --step"
        }
        (Keypad, ids::AUDIO_MUTE) => "deck key set --action with an audio target",
        (Keypad, ids::DECK_BRIGHTNESS | ids::DECK_PAGE_NEXT | ids::DECK_PAGE_PREVIOUS) => {
            "deck key set --action. No extra options required"
        }
        (Encoder, ids::DECK_BRIGHTNESS_DIAL) => "deck dial set --action. No extra options required",
        (Keypad, ids::DESKTOP_MEDIA) => "deck key media",
        (Keypad, ids::DECK_PROFILE) => "deck key profile",
        (Keypad, ids::DESKTOP_APPLICATION) => "deck key application",
        (Keypad, ids::SYSTEM_INFO) => "deck key info",
        (Keypad, ids::DESKTOP_URL) => "deck key url",
        (Keypad, ids::DESKTOP_FILE) => "deck key file",
        (Keypad, ids::DESKTOP_SHORTCUT) => "deck key shortcut",
        (Keypad, ids::DESKTOP_TEXT) => TEXT_COMMAND,
        (Keypad, ids::DESKTOP_COMMAND) => "deck key command",
        (Keypad, ids::WORKFLOW_SEQUENCE) => "deck key sequence",
        (Keypad, ids::WORKFLOW_WAIT) => {
            "deck key sequence --step wait:MILLISECONDS (child action only)"
        }
        // The condition is a child-only action in the built-in provider manifest.
        (Keypad, id) if id.strip_prefix(ids::PROVIDER) == Some(".workflow.condition") => {
            "deck draft edit control.set as a child of Multi Action or Multi Action Switch"
        }
        _ => "deck draft edit control.set",
    }
}
