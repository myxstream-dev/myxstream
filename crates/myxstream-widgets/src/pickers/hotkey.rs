//! `XHotkeyField` and its closed key vocabulary: the recorder for the
//! built-in Hotkey and Hotkey Switch settings.
//!
//! Only tokens of deckd's closed vocabulary are ever produced, so a
//! recorded or picked hotkey always validates.
//!
//! # Recording and the app's shortcuts
//!
//! While recording, every key belongs to the recorder (it accepts every
//! press and release), including
//! Escape, Tab and Alt+letter. The recorder captures each keyboard event it
//! reads, so iced's `keyboard::listen()` subscriptions (which only see
//! ignored events) never receive them. An app that also routes shortcuts
//! from raw events (`event::listen_with`, which sees captured events too)
//! must stand its shortcut table down while
//! [`FieldState::captures_keys`](crate::fields::FieldState::captures_keys)
//! is true: no global shortcut, no Alt+mnemonic, no Escape-to-dismiss. The
//! recorder captures only while the app's focus is on it
//! ([`recorder_focus`]); Record moves focus there. Any other focus (a
//! field message's own focus, an opening menu, or a move the app reports
//! with [`FieldState::focus_changed`](crate::fields::FieldState::focus_changed))
//! ends the recording, so "Observing keystrokes…" never stays up while the
//! keys go elsewhere.

use std::borrow::Cow;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::keyboard::{self, Key, Location, Modifiers, key::Named};
use iced::widget::{column, container, row};
use iced::{Alignment, Element, Event, Length, Padding, Rectangle, Size, Vector};
use serde_json::{Map, Value};

use super::style::HotkeyBoxState;
use crate::focus::FocusId;
use crate::om::{ButtonVariant, OmButton, OmCheckbox, OmChip, OmSelect, SelectOption};
use crate::semantics::{Role, SemanticWidget, Semantics};
use crate::text::{Elide, OmText};
use crate::theme::Skin;

// The recorder always stacks the full-width value box above its centred
// buttons, in the side dock and wide bottom sheet.
// The value box's look is the skin's (`PickerStyle::hotkey_box`).

/// The value text's top in its box, as the captured dump measures it
/// (vertically centred in the 30 px box; vector `hotkey-recording`).
const VALUE_TOP: f32 = 7.0;
/// The column's and the rows' spacing (`spacing: 6`; `spacing: 8`; the
/// modifiers' `spacing: 10`).
const COLUMN_SPACING: f32 = 6.0;
const FIRST_ROW_GAP: f32 = 8.0;
const MODIFIER_GAP: f32 = 10.0;

/// The closed token vocabulary in picker order. Letters, digits and F1–F24
/// come first, then named and numpad keys in ascending key-code order.
/// Duplicate tokens keep their first occurrence.
pub const ALL_TOKENS: [&str; 131] = [
    "A",
    "B",
    "C",
    "D",
    "E",
    "F",
    "G",
    "H",
    "I",
    "J",
    "K",
    "L",
    "M",
    "N",
    "O",
    "P",
    "Q",
    "R",
    "S",
    "T",
    "U",
    "V",
    "W",
    "X",
    "Y",
    "Z",
    "0",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
    "F13",
    "F14",
    "F15",
    "F16",
    "F17",
    "F18",
    "F19",
    "F20",
    "F21",
    "F22",
    "F23",
    "F24",
    "SPACE",
    "NUMBERSIGN",
    "APOSTROPHE",
    "COMMA",
    "MINUS",
    "PERIOD",
    "SLASH",
    "SEMICOLON",
    "EQUAL",
    "BRACKETLEFT",
    "BACKSLASH",
    "BRACKETRIGHT",
    "GRAVE",
    "ESCAPE",
    "TAB",
    "BACKSPACE",
    "RETURN",
    "INSERT",
    "DELETE",
    "PAUSE",
    "PRINT",
    "CLEAR",
    "HOME",
    "END",
    "LEFT",
    "UP",
    "RIGHT",
    "DOWN",
    "PAGEUP",
    "PAGEDOWN",
    "MENU",
    "HELP",
    "BROWSER_BACK",
    "BROWSER_FORWARD",
    "BROWSER_STOP",
    "BROWSER_REFRESH",
    "BROWSER_SEARCH",
    "VOLUME_DOWN",
    "VOLUME_MUTE",
    "VOLUME_UP",
    "MEDIA_PLAY",
    "MEDIA_STOP",
    "MEDIA_PREVIOUS",
    "MEDIA_NEXT",
    "SLEEP",
    "BROWSER_HOME",
    "BROWSER_FAVORITES",
    "LAUNCH_MAIL",
    "LAUNCH_MEDIA",
    "LAUNCH_0",
    "LAUNCH_1",
    "ZOOM",
    "SELECT",
    "EXECUTE",
    "NUMPAD_0",
    "NUMPAD_1",
    "NUMPAD_2",
    "NUMPAD_3",
    "NUMPAD_4",
    "NUMPAD_5",
    "NUMPAD_6",
    "NUMPAD_7",
    "NUMPAD_8",
    "NUMPAD_9",
    "NUMPAD_MULTIPLY",
    "NUMPAD_ADD",
    "NUMPAD_SUBTRACT",
    "NUMPAD_DECIMAL",
    "NUMPAD_DIVIDE",
    "NUMPAD_ENTER",
    "NUMPAD_CLEAR",
];

/// A modifier token, in the canonical order `CTRL, ALT, SHIFT, SUPER`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Modifier {
    Ctrl,
    Alt,
    Shift,
    Super,
}

impl Modifier {
    pub const ALL: [Self; 4] = [Self::Ctrl, Self::Alt, Self::Shift, Self::Super];

    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Ctrl => "CTRL",
            Self::Alt => "ALT",
            Self::Shift => "SHIFT",
            Self::Super => "SUPER",
        }
    }

    /// The checkbox label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ctrl => "Ctrl",
            Self::Alt => "Alt",
            Self::Shift => "Shift",
            Self::Super => "Super",
        }
    }
}

/// The modifier a key is: the Shift, Control,
/// Alt, Meta and `Super_L`/`Super_R` keys; winit reports Meta and Super as
/// `Named::Meta`/`Named::Super`.
#[must_use]
pub fn modifier_for(key: &Key) -> Option<Modifier> {
    match key {
        Key::Named(Named::Shift) => Some(Modifier::Shift),
        Key::Named(Named::Control) => Some(Modifier::Ctrl),
        Key::Named(Named::Alt) => Some(Modifier::Alt),
        Key::Named(Named::Super | Named::Meta) => Some(Modifier::Super),
        _ => None,
    }
}

/// The modifiers of a modifier mask, in the canonical order.
#[must_use]
pub fn modifiers_for(modifiers: Modifiers) -> Vec<Modifier> {
    let mut held = Vec::new();
    if modifiers.control() {
        held.push(Modifier::Ctrl);
    }
    if modifiers.alt() {
        held.push(Modifier::Alt);
    }
    if modifiers.shift() {
        held.push(Modifier::Shift);
    }
    if modifiers.logo() {
        held.push(Modifier::Super);
    }
    held
}

/// The token of a key: the keypad first
/// (winit's `Location::Numpad`), then letters,
/// digits, F1–F24 and the named keys; `None` for anything outside the
/// vocabulary, which the recorder ignores.
///
/// `key` is the logical key without modifiers (iced's `key`), so
/// Shift+1 reads `1`, not the shifted `!` (which has no token); the
/// recorder therefore records `SHIFT+1` (deviation row, evident intent).
#[must_use]
pub fn token_for(key: &Key, location: Location) -> Option<&'static str> {
    if location == Location::Numpad {
        let keypad = match key {
            Key::Character(text) => match text.as_str() {
                "0" => Some("NUMPAD_0"),
                "1" => Some("NUMPAD_1"),
                "2" => Some("NUMPAD_2"),
                "3" => Some("NUMPAD_3"),
                "4" => Some("NUMPAD_4"),
                "5" => Some("NUMPAD_5"),
                "6" => Some("NUMPAD_6"),
                "7" => Some("NUMPAD_7"),
                "8" => Some("NUMPAD_8"),
                "9" => Some("NUMPAD_9"),
                "*" => Some("NUMPAD_MULTIPLY"),
                "+" => Some("NUMPAD_ADD"),
                "-" => Some("NUMPAD_SUBTRACT"),
                "." | "," => Some("NUMPAD_DECIMAL"),
                "/" => Some("NUMPAD_DIVIDE"),
                _ => None,
            },
            Key::Named(Named::Enter) => Some("NUMPAD_ENTER"),
            Key::Named(Named::Clear) => Some("NUMPAD_CLEAR"),
            _ => None,
        };
        if keypad.is_some() {
            return keypad;
        }
    }
    match key {
        Key::Character(text) => character_token(text),
        Key::Named(named) => named_token(*named),
        Key::Unidentified => None,
    }
}

fn character_token(text: &str) -> Option<&'static str> {
    let mut characters = text.chars();
    let character = characters.next()?;
    if characters.next().is_some() {
        return None;
    }
    let upper = character.to_ascii_uppercase();
    if upper.is_ascii_uppercase() || character.is_ascii_digit() {
        return ALL_TOKENS
            .iter()
            .copied()
            .find(|token| token.len() == 1 && token.starts_with(upper));
    }
    // `NAMED` punctuation by key code.
    match character {
        '#' => Some("NUMBERSIGN"),
        '\'' => Some("APOSTROPHE"),
        ',' => Some("COMMA"),
        '-' => Some("MINUS"),
        '.' => Some("PERIOD"),
        '/' => Some("SLASH"),
        ';' => Some("SEMICOLON"),
        '=' => Some("EQUAL"),
        '[' => Some("BRACKETLEFT"),
        '\\' => Some("BACKSLASH"),
        ']' => Some("BRACKETRIGHT"),
        '`' => Some("GRAVE"),
        _ => None,
    }
}

/// `NAMED` and the F-key range, from winit's
/// names for the same X keysyms.
fn named_token(named: Named) -> Option<&'static str> {
    Some(match named {
        Named::ArrowLeft => "LEFT",
        Named::ArrowRight => "RIGHT",
        Named::ArrowUp => "UP",
        Named::ArrowDown => "DOWN",
        Named::Tab => "TAB",
        Named::Space => "SPACE",
        Named::Escape => "ESCAPE",
        Named::Enter => "RETURN",
        Named::Backspace => "BACKSPACE",
        Named::Home => "HOME",
        Named::End => "END",
        Named::PageUp => "PAGEUP",
        Named::PageDown => "PAGEDOWN",
        Named::Help => "HELP",
        Named::Delete => "DELETE",
        Named::Execute => "EXECUTE",
        Named::Insert => "INSERT",
        Named::PrintScreen => "PRINT",
        Named::Select => "SELECT",
        Named::ContextMenu => "MENU",
        Named::Pause => "PAUSE",
        Named::Clear => "CLEAR",
        Named::BrowserBack => "BROWSER_BACK",
        Named::BrowserForward => "BROWSER_FORWARD",
        Named::BrowserRefresh => "BROWSER_REFRESH",
        Named::BrowserSearch => "BROWSER_SEARCH",
        Named::BrowserFavorites => "BROWSER_FAVORITES",
        Named::BrowserHome => "BROWSER_HOME",
        Named::BrowserStop => "BROWSER_STOP",
        // `LAUNCH_0`/`LAUNCH_1` are XF86MyComputer/XF86Calculator.
        Named::LaunchApplication1 => "LAUNCH_0",
        Named::LaunchApplication2 => "LAUNCH_1",
        Named::LaunchMail => "LAUNCH_MAIL",
        Named::LaunchMediaPlayer => "LAUNCH_MEDIA",
        Named::MediaTrackNext => "MEDIA_NEXT",
        Named::MediaPlay | Named::MediaPlayPause => "MEDIA_PLAY",
        Named::MediaTrackPrevious => "MEDIA_PREVIOUS",
        Named::MediaStop => "MEDIA_STOP",
        Named::AudioVolumeDown => "VOLUME_DOWN",
        Named::AudioVolumeMute => "VOLUME_MUTE",
        Named::AudioVolumeUp => "VOLUME_UP",
        Named::Standby => "SLEEP",
        Named::ZoomToggle => "ZOOM",
        Named::F1 => "F1",
        Named::F2 => "F2",
        Named::F3 => "F3",
        Named::F4 => "F4",
        Named::F5 => "F5",
        Named::F6 => "F6",
        Named::F7 => "F7",
        Named::F8 => "F8",
        Named::F9 => "F9",
        Named::F10 => "F10",
        Named::F11 => "F11",
        Named::F12 => "F12",
        Named::F13 => "F13",
        Named::F14 => "F14",
        Named::F15 => "F15",
        Named::F16 => "F16",
        Named::F17 => "F17",
        Named::F18 => "F18",
        Named::F19 => "F19",
        Named::F20 => "F20",
        Named::F21 => "F21",
        Named::F22 => "F22",
        Named::F23 => "F23",
        Named::F24 => "F24",
        _ => return None,
    })
}

/// A stored hotkey value: `{mods, key}`.
#[must_use]
pub fn hotkey_value(mods: &[&str], key: &str) -> Value {
    let mut object = Map::new();
    object.insert(
        "mods".to_owned(),
        Value::Array(
            mods.iter()
                .map(|token| Value::String((*token).to_owned()))
                .collect(),
        ),
    );
    object.insert("key".to_owned(), Value::String(key.to_owned()));
    Value::Object(object)
}

/// The modifier tokens of a stored hotkey (`hotkey.mods`).
#[must_use]
pub fn hotkey_mods(value: &Value) -> Vec<String> {
    value
        .get("mods")
        .and_then(Value::as_array)
        .map(|mods| {
            mods.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The key token of a stored hotkey (`hotkey.key`, `""` for modifier-only).
#[must_use]
pub fn hotkey_key(value: &Value) -> &str {
    value.get("key").and_then(Value::as_str).unwrap_or("")
}

/// Adds (at the end) or removes one modifier; with no modifier and no key left the hotkey is
/// cleared (`null`).
#[must_use]
pub fn toggle_modifier(value: &Value, modifier: Modifier, on: bool) -> Value {
    let mut mods = hotkey_mods(value);
    let token = modifier.token();
    let at = mods.iter().position(|held| held == token);
    match (on, at) {
        (true, None) => mods.push(token.to_owned()),
        (false, Some(index)) => {
            mods.remove(index);
        }
        _ => {}
    }
    let key = hotkey_key(value);
    if mods.is_empty() && key.is_empty() {
        Value::Null
    } else {
        let mods: Vec<&str> = mods.iter().map(String::as_str).collect();
        hotkey_value(&mods, key)
    }
}

/// The key picker's choice: the current
/// modifiers with the chosen key.
#[must_use]
pub fn with_key(value: &Value, key: &str) -> Value {
    let mods = hotkey_mods(value);
    let mods: Vec<&str> = mods.iter().map(String::as_str).collect();
    hotkey_value(&mods, key)
}

/// The keystrokes of one recording: modifiers held so far and whether a
/// key has been seen (`held`, `keySeen`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RecorderKeys {
    held: Vec<Modifier>,
    key_seen: bool,
}

impl RecorderKeys {
    /// A key press while recording: a
    /// modifier is held; a vocabulary key completes the hotkey with the
    /// modifiers of the event; any other key is ignored.
    pub fn press(&mut self, key: &Key, location: Location, modifiers: Modifiers) -> Option<Value> {
        if let Some(modifier) = modifier_for(key) {
            if !self.held.contains(&modifier) {
                self.held.push(modifier);
            }
            return None;
        }
        let token = token_for(key, location)?;
        let mods: Vec<&str> = modifiers_for(modifiers)
            .into_iter()
            .map(Modifier::token)
            .collect();
        *self = Self::default();
        Some(hotkey_value(&mods, token))
    }

    /// A key release: a modifier released before any key
    /// is a modifier-only hotkey of every modifier held, in canonical order.
    pub fn release(&mut self, key: &Key) -> Option<Value> {
        if modifier_for(key).is_none() || self.key_seen || self.held.is_empty() {
            return None;
        }
        let mods: Vec<&str> = Modifier::ALL
            .iter()
            .filter(|modifier| self.held.contains(modifier))
            .map(|modifier| modifier.token())
            .collect();
        *self = Self::default();
        Some(hotkey_value(&mods, ""))
    }
}

/// The recorder's focus identity for a field key: where Record moves the
/// app's focus (`catcher.forceActiveFocus()`).
#[must_use]
pub fn recorder_focus(key: &str) -> FocusId {
    FocusId(format!("field.{key}.recorder"))
}

/// What the field asks of its owner.
#[derive(Clone, Debug, PartialEq)]
pub enum HotkeyEvent {
    /// Record / Stop.
    Record,
    /// Clear: store `null`.
    Clear,
    /// A modifier checkbox.
    Modifier(Modifier, bool),
    /// The `Key…` select opens its menu at this anchor, or closes it.
    OpenKeys(Rectangle),
    CloseKeys,
    /// A click gave one of the field's controls focus.
    Focus(FocusId),
    /// A recorded combination (`emitHotkey`).
    Recorded(Value),
}

/// The recorder field. The owner holds the stored value, the display text
/// deckd gives it, whether this field is recording (and its session), the
/// focus and whether the key menu is open.
#[expect(
    clippy::struct_excessive_bools,
    reason = "enabled, focus, ring and editor scale are independent presentation states"
)]
pub struct XHotkeyField<'a> {
    key: &'a str,
    value: &'a Value,
    display: Cow<'a, str>,
    skin: &'a Skin,
    accessible_name: String,
    enabled_action: bool,
    recording: Option<u64>,
    focused: Option<FocusId>,
    ring_visible: bool,
    keys_open: bool,
    app: bool,
}

impl std::fmt::Debug for XHotkeyField<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("XHotkeyField")
            .field("key", &self.key)
            .field("value", &self.value)
            .field("recording", &self.recording)
            .finish_non_exhaustive()
    }
}

impl<'a> XHotkeyField<'a> {
    #[must_use]
    pub fn new(key: &'a str, value: &'a Value, skin: &'a Skin) -> Self {
        Self {
            key,
            value,
            display: Cow::Borrowed(""),
            skin,
            accessible_name: "Hotkey".to_owned(),
            enabled_action: true,
            recording: None,
            focused: None,
            ring_visible: false,
            keys_open: false,
            app: false,
        }
    }

    /// deckd's display text for the value (`field.display`).
    #[must_use]
    pub fn display(mut self, display: impl Into<Cow<'a, str>>) -> Self {
        self.display = display.into();
        self
    }

    #[must_use]
    pub fn accessible_name(mut self, name: impl Into<String>) -> Self {
        self.accessible_name = name.into();
        self
    }

    #[must_use]
    pub fn enabled_action(mut self, enabled: bool) -> Self {
        self.enabled_action = enabled;
        self
    }

    /// Recording, in the app's recording session `session`.
    #[must_use]
    pub fn recording(mut self, session: Option<u64>) -> Self {
        self.recording = session;
        self
    }

    #[must_use]
    pub fn focused(mut self, focused: Option<&FocusId>, ring_visible: bool) -> Self {
        self.focused = focused.cloned();
        self.ring_visible = ring_visible;
        self
    }

    #[must_use]
    pub fn keys_open(mut self, open: bool) -> Self {
        self.keys_open = open;
        self
    }

    #[must_use]
    pub fn app(mut self, app: bool) -> Self {
        self.app = app;
        self
    }

    fn id(&self, part: &str) -> FocusId {
        FocusId(format!("field.{}.{part}", self.key))
    }

    fn is_focused(&self, id: &FocusId) -> bool {
        self.focused.as_ref() == Some(id)
    }

    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "one composition keeps the hotkey picker's rows together"
    )]
    pub fn into_element(self) -> Element<'a, HotkeyEvent> {
        let skin = self.skin;
        let recording = self.recording.is_some();
        let has_value = !self.value.is_null();
        let assigned = !self.display.is_empty() && has_value;
        let shown = if recording {
            "Observing keystrokes…".to_owned()
        } else if assigned {
            self.display.to_string()
        } else {
            "Click Record to assign".to_owned()
        };
        let look = skin.style().hotkey_box(
            skin,
            HotkeyBoxState {
                recording,
                assigned,
            },
        );
        let ink = look.chip.ink;
        let value_box = SemanticWidget::new(
            {
                let mut semantics = Semantics::new("Rectangle", Role::Text);
                semantics.object_name = Some("hotkeyValue".to_owned());
                // clone: the semantics and the label each own the shown text.
                semantics.name = Some(shown.clone());
                semantics
            },
            // The text sits `VALUE_TOP` down the box, as the captured
            // dump measures it; the box and the text's side inset are the
            // skin's.
            OmChip::with_style(
                container(
                    OmText::new(shown, skin)
                        .color(ink)
                        .elide(Elide::Right)
                        .width(Length::Fill),
                )
                .padding(Padding::ZERO.top(VALUE_TOP))
                .height(if self.app {
                    skin.controls().height_app
                } else {
                    look.height
                })
                .width(Length::Fill),
                look.chip,
            ),
        );
        let record_id = self.id("record");
        let record = OmButton::new(if recording { "Stop" } else { "Record" }, skin)
            .app(self.app)
            .compact(!self.app)
            .variant(ButtonVariant::Outline)
            .enabled_action(self.enabled_action)
            .object_name("hotkeyRecord")
            // clone: the focus identity is both reported and compared.
            .focus(record_id.clone(), self.is_focused(&record_id))
            .ring_visible(self.ring_visible)
            .on_press(HotkeyEvent::Record);
        let clear_id = self.id("clear");
        let clear = OmButton::new("Clear", skin)
            .app(self.app)
            .compact(!self.app)
            .variant(ButtonVariant::Outline)
            .enabled_action(self.enabled_action && has_value)
            .object_name("hotkeyClear")
            // clone: the focus identity is both reported and compared.
            .focus(clear_id.clone(), self.is_focused(&clear_id))
            .ring_visible(self.ring_visible)
            .on_press(HotkeyEvent::Clear);
        let controls = row![record, clear]
            .spacing(FIRST_ROW_GAP)
            .align_y(Alignment::Center);
        let first = column![
            value_box,
            container(controls)
                .center_x(Length::Fill)
                .width(Length::Fill)
        ]
        .spacing(FIRST_ROW_GAP)
        .width(Length::Fill);
        let mods = hotkey_mods(self.value);
        let mut modifiers = row![].spacing(MODIFIER_GAP);
        for modifier in Modifier::ALL {
            let id = self.id(&format!("mod.{}", modifier.token()));
            let checked = mods.iter().any(|held| held == modifier.token());
            modifiers = modifiers.push(
                OmCheckbox::new(modifier.label(), skin)
                    .checked(checked)
                    .enabled_action(self.enabled_action)
                    .object_name(format!("hotkeyMod_{}", modifier.token()))
                    // clone: the focus identity is both reported and compared.
                    .focus(id.clone(), self.is_focused(&id))
                    .ring_visible(self.ring_visible)
                    .on_toggle(move |on| HotkeyEvent::Modifier(modifier, on)),
            );
        }
        let picker_id = self.id("keys");
        let current = hotkey_key(self.value).to_owned();
        let picker = OmSelect::new(
            ALL_TOKENS
                .iter()
                .map(|token| SelectOption::new(*token, token.replace('_', " "))),
            current,
            skin,
        )
        .placeholder("Key…")
        .app(true)
        .width(Length::Fill)
        .open(self.keys_open)
        .enabled_action(self.enabled_action)
        .object_name("hotkeyKeyPicker")
        // clone: the focus identity is reported, compared and published.
        .focus(picker_id.clone(), self.is_focused(&picker_id))
        .ring_visible(self.ring_visible)
        .on_open(HotkeyEvent::OpenKeys)
        .on_close(HotkeyEvent::CloseKeys)
        .on_focus(HotkeyEvent::Focus(picker_id));
        let content = column![first, modifiers, picker]
            .spacing(COLUMN_SPACING)
            .width(Length::Fill);
        let mut semantics = Semantics::new("XHotkeyField", Role::Group);
        semantics.object_name = Some(format!("inspectorHotkey_setting:{}", self.key));
        semantics.name = Some(self.accessible_name);
        let recorder_id = recorder_focus(self.key);
        let capturing = recording && self.focused.as_ref() == Some(&recorder_id);
        semantics.focus = Some(recorder_id);
        semantics.state.active_focus = capturing;
        Element::new(Recorder {
            content: SemanticWidget::new(semantics, content).into(),
            session: self.recording.filter(|_| capturing),
        })
    }
}

/// Captures the keyboard while the field records.
struct Recorder<'a> {
    content: Element<'a, HotkeyEvent>,
    /// The recording session, only while the recorder has the app's focus.
    session: Option<u64>,
}

#[derive(Debug, Default)]
struct RecorderState {
    session: Option<u64>,
    keys: RecorderKeys,
}

impl Widget<HotkeyEvent, iced::Theme, iced::Renderer> for Recorder<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<RecorderState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(RecorderState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        match tree.children.first_mut() {
            Some(child) => self.content.as_widget_mut().layout(child, renderer, limits),
            None => layout::Node::new(Size::ZERO),
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(child) = tree.children.first_mut() {
            self.content
                .as_widget_mut()
                .operate(child, layout, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, HotkeyEvent>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<RecorderState>();
        if state.session != self.session {
            // A new recording (or none): forget the keys of the last one.
            state.session = self.session;
            state.keys = RecorderKeys::default();
        }
        if self.session.is_some()
            && let Event::Keyboard(keyboard_event) = event
        {
            // Every key belongs to the recorder while it records: nothing
            // reaches the controls, the dialogue or the app's shortcuts.
            shell.capture_event();
            let recorded = match keyboard_event {
                keyboard::Event::KeyPressed {
                    key,
                    location,
                    modifiers,
                    ..
                } => state.keys.press(key, *location, *modifiers),
                keyboard::Event::KeyReleased { key, .. } => state.keys.release(key),
                keyboard::Event::ModifiersChanged(_) => None,
            };
            if let Some(value) = recorded {
                shell.publish(HotkeyEvent::Recorded(value));
            }
            return;
        }
        if let Some(child) = tree.children.first_mut() {
            self.content.as_widget_mut().update(
                child, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if let Some(child) = tree.children.first() {
            self.content
                .as_widget()
                .draw(child, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        tree.children
            .first()
            .map_or(mouse::Interaction::None, |child| {
                self.content
                    .as_widget()
                    .mouse_interaction(child, layout, cursor, viewport, renderer)
            })
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, HotkeyEvent, iced::Theme, iced::Renderer>> {
        // The `Key…` select records its window translation here, which
        // anchors the menu it opens.
        let child = tree.children.first_mut()?;
        self.content
            .as_widget_mut()
            .overlay(child, layout, renderer, viewport, translation)
    }
}
