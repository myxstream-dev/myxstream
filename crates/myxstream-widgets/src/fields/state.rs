//! The registry's application-owned editing state and its message loop.
//!
//! [`FieldMsg`] is everything a rendered field can publish. The screen
//! feeds each one to [`FieldState::update`], which keeps the field-local
//! state (drafts, editor contents, the open menu, the hotkey recording) and
//! returns the [`FieldOutput`]s the screen acts on: settings edits,
//! commits, title fills, routes, searches, pickers and focus.

use std::collections::BTreeMap;

use iced::Rectangle;
use iced::widget::text_editor::{self, Action, Content, Edit};
use myxstream_actions::schema::{Field, FieldType, Schema, TextCommit};
use myxstream_actions::{Controller, Settings};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

use super::sources::FieldSources;
use super::value::{
    draft_field_text, is_hex_colour, lines_text, parse_lines, parse_timezones, target_choices,
    typed_option,
};
use crate::focus::FocusId;
use crate::icons::BundledIcons;
use crate::om::MenuState;
use crate::pickers::hotkey::{self, Modifier};

/// Which picker a `path` field's `Choose…` opens: its `route`
/// (`fileOrFolder` selects folders too; `executable` is Run Command's).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PickKind {
    File,
    FileOrFolder,
    Folder,
    Sound,
    Executable,
}

impl PickKind {
    /// `route` → kind; an absent or unknown route is a file picker.
    #[must_use]
    pub fn from_route(route: Option<&str>) -> Self {
        match route {
            Some("fileOrFolder") => Self::FileOrFolder,
            Some("folder") => Self::Folder,
            Some("soundFile") => Self::Sound,
            Some("executable") => Self::Executable,
            _ => Self::File,
        }
    }

    /// The button text.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::File | Self::FileOrFolder => "Choose file…",
            Self::Folder => "Choose folder…",
            Self::Sound => "Choose sound file…",
            Self::Executable => "Choose executable…",
        }
    }
}

/// Which menu of a field is open.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MenuPart {
    /// The field's own select (`select`, `presets`, `target`).
    Options,
    /// A presets field's editor-only destination selector.
    PresetTarget,
    /// A `hotkey` field's `Key…` picker.
    HotkeyKeys,
}

/// An open field menu: the field key and which of its selects.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct MenuTarget {
    pub key: String,
    pub part: MenuPart,
}

/// The menu the overlay stack shows for a field.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenMenu {
    pub target: MenuTarget,
    /// The trigger's window bounds (`OmSelect::on_open`).
    pub anchor: Rectangle,
    pub state: MenuState,
}

/// What a rendered field publishes.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldMsg {
    /// A stored value changed; the screen commits it after its 350 ms
    /// debounce.
    Edit(String, Value),
    /// A discrete change, committed at once (`immediate: true`).
    Set(String, Value),
    /// Remove an optional key owned by a multi-key field.
    Remove(String),
    /// Return in a text field: the widget's latest text, committed at once.
    Accept(String, String),
    /// Commit a field now (Return, focus loss).
    Commit(String),
    /// A `button` field's route.
    OpenRoute(String),
    /// A `path` field's `Choose…`.
    PickFile(String, PickKind),
    /// Open the generic sound library for its two owned settings keys.
    OpenSound(String, String, Vec<(String, String)>),
    /// A text draft (time zones or colour) changed.
    Draft(String, String),
    /// A draft finished (Return or focus loss) with the widget's text.
    DraftDone(String, String),
    /// A text area action (`textarea`, `lines`).
    Editor(String, text_editor::Action),
    /// A text area lost focus.
    EditorDone(String),
    MenuOpen(MenuTarget, Rectangle),
    MenuState(MenuState),
    MenuClose,
    /// A menu row was chosen (after `MenuClose`).
    Chosen(MenuTarget, String),
    /// A click gave a control focus.
    Focus(FocusId),
    /// Record / Stop on a hotkey field.
    Record(String),
    /// A hotkey modifier checkbox.
    HotkeyModifier(String, Modifier, bool),
    /// A recorded hotkey.
    Recorded(String, Value),
}

/// What the screen does in response to a [`FieldMsg`].
#[derive(Clone, Debug, PartialEq)]
pub enum FieldOutput {
    /// Store this value (and mark the form edited).
    Edit(String, Value),
    Remove(String),
    /// Commit the form now (`markEdited(true)`).
    Commit(String),
    /// Name an untitled control after a choice (`fillsTitle`, presets):
    /// apply only when the title is empty.
    FillTitle(String),
    OpenRoute(String),
    PickFile(String, PickKind),
    OpenSound(String, String, String, Vec<(String, String)>),
    /// Move the app's focus here.
    Focus(FocusId),
}

/// One field's text area.
#[derive(Debug, Default)]
struct EditorSlot {
    content: Content,
}

/// A refused text area draft and the stored value it was edited against.
#[derive(Debug)]
struct EditorError {
    sentence: String,
    stored: Value,
}

/// The form's field-local editing state, owned by the screen.
#[derive(Debug, Default)]
pub struct FieldState {
    drafts: BTreeMap<String, String>,
    draft_errors: BTreeMap<String, &'static str>,
    editor_errors: BTreeMap<String, EditorError>,
    validation_errors: BTreeMap<String, String>,
    notes: BTreeMap<String, String>,
    editors: BTreeMap<String, EditorSlot>,
    menu: Option<OpenMenu>,
    preset_targets: BTreeMap<String, String>,
    recording: Option<(String, u64)>,
    session: u64,
    icons: BundledIcons,
}

impl FieldState {
    /// Edited draft text which has not yet been accepted by Return or focus
    /// loss. The owner uses this to finish the old form before replacing it.
    #[must_use]
    pub fn pending_drafts(&self) -> Vec<(String, String)> {
        self.drafts
            .iter()
            .map(|(key, text)| {
                // clone: the form owner finishes these after releasing this borrow.
                (key.clone(), text.clone())
            })
            .collect()
    }

    /// The first fixed refusal for a pending draft, for guarded navigation.
    #[must_use]
    pub fn pending_draft_error(&self) -> Option<&'static str> {
        self.draft_errors.values().next().copied()
    }

    /// The first refusal held by a multiline editor.
    #[must_use]
    pub fn editor_error(&self, key: &str) -> Option<&str> {
        self.editor_errors
            .get(key)
            .map(|error| error.sentence.as_str())
    }

    /// The complete visible text held by a multiline editor, including
    /// any draft refused by validation.
    #[must_use]
    pub fn editor_text(&self, key: &str) -> Option<String> {
        self.editors.get(key).map(|slot| slot.content.text())
    }

    /// Whether a multiline editor contains a refused draft.
    #[must_use]
    pub fn has_editor_error(&self) -> bool {
        !self.editor_errors.is_empty()
    }

    /// A refusal returned for a field's committed candidate.
    #[must_use]
    pub fn pending_validation_error(&self) -> Option<&str> {
        self.validation_errors.values().next().map(String::as_str)
    }

    /// The first multiline refusal, for guarded navigation.
    #[must_use]
    pub fn pending_editor_error(&self) -> Option<&str> {
        self.editor_errors
            .values()
            .next()
            .map(|error| error.sentence.as_str())
    }

    /// The daemon validator's refusal for one field.
    #[must_use]
    pub fn validation_error(&self, key: &str) -> Option<&str> {
        self.validation_errors.get(key).map(String::as_str)
    }

    /// The first invalid field, used to restore its tab and focus.
    #[must_use]
    pub fn first_error_field(&self) -> Option<&str> {
        self.validation_errors
            .keys()
            .next()
            .or_else(|| self.draft_errors.keys().next())
            .or_else(|| self.editor_errors.keys().next())
            .map(String::as_str)
    }

    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets everything (another control or action is being edited).
    pub fn reset(&mut self) {
        self.drafts.clear();
        self.draft_errors.clear();
        self.editor_errors.clear();
        self.validation_errors.clear();
        self.notes.clear();
        self.editors.clear();
        self.menu = None;
        self.preset_targets.clear();
        self.recording = None;
    }

    /// Advisory sentences shown beneath fields without affecting validation.
    #[must_use]
    pub fn notes(&self) -> &BTreeMap<String, String> {
        &self.notes
    }

    /// The transient destination selected for a presets field, defaulting
    /// to its first declared destination on every editor open.
    #[must_use]
    pub fn preset_target<'a>(&'a self, field: &'a Field) -> Option<&'a str> {
        self.preset_targets
            .get(field.key.as_deref()?)
            .map(String::as_str)
            .or_else(|| field.targets.first().map(|target| target.key.as_str()))
    }

    /// Replaces the current advisory sentences after an asynchronous probe.
    pub fn set_notes(&mut self, notes: BTreeMap<String, String>) {
        self.notes = notes;
    }

    /// Takes the notes so a reload can retain those for unchanged fields.
    pub fn take_notes(&mut self) -> BTreeMap<String, String> {
        std::mem::take(&mut self.notes)
    }

    /// Mark one field invalid from the daemon's whole-profile validator.
    pub fn set_validation_error(&mut self, key: String, error: String) {
        self.validation_errors.insert(key, error);
    }

    /// A value change or accepted commit clears that field's daemon refusal.
    pub fn remove_validation_error(&mut self, key: &str) {
        self.validation_errors.remove(key);
    }

    /// Clear one advisory or validator sentence while retaining the rest.
    pub fn remove_note(&mut self, key: &str) {
        self.notes.remove(key);
    }

    /// Clears advisory sentences when the form or action changes.
    pub fn clear_notes(&mut self) {
        self.notes.clear();
    }

    /// Keeps the text areas in step with the stored settings: one per
    /// visible `textarea`/`lines` field, re-filled when the stored value
    /// changed underneath (a daemon echo, a reload). A refused draft stays
    /// while its backing value is unchanged.
    pub fn sync(&mut self, schema: &Schema, controller: Controller, settings: &Settings) {
        let mut keep = Vec::new();
        for field in schema.fields() {
            if !field.applies_to(controller)
                || !matches!(field.kind, FieldType::Textarea | FieldType::Lines)
            {
                continue;
            }
            let Some(key) = field.key.as_deref() else {
                continue;
            };
            keep.push(key.to_owned());
            let stored = settings.get(key).unwrap_or(&Value::Null);
            if self
                .editor_errors
                .get(key)
                .is_some_and(|error| &error.stored == stored)
            {
                continue;
            }
            self.editor_errors.remove(key);
            let slot = self.editors.entry(key.to_owned()).or_default();
            let current = slot.content.text();
            let same = match field.kind {
                FieldType::Lines => parse_lines(&current) == *stored,
                _ => stored.as_str().unwrap_or("") == current.as_str(),
            };
            if !same {
                self.notes.remove(key);
                let text = match field.kind {
                    FieldType::Lines => lines_text(stored),
                    _ => stored.as_str().unwrap_or("").to_owned(),
                };
                slot.content = Content::with_text(&text);
            }
        }
        self.editors.retain(|key, _| keep.contains(key));
        self.editor_errors.retain(|key, _| keep.contains(key));
        self.validation_errors.retain(|key, _| {
            schema
                .fields()
                .iter()
                .any(|field| field.key.as_deref() == Some(key.as_str()))
        });
    }

    /// The text area content of a field, once [`Self::sync`] created it.
    #[must_use]
    pub fn editor(&self, key: &str) -> Option<&Content> {
        self.editors.get(key).map(|slot| &slot.content)
    }

    #[must_use]
    pub fn draft(&self, key: &str) -> Option<&str> {
        self.drafts.get(key).map(String::as_str)
    }

    /// Whether the field's input differs from its accepted text. Escape
    /// can restore the accepted text through the ordinary draft event.
    #[must_use]
    pub fn has_changed_draft(&self, key: &str, schema: &Schema, settings: &Settings) -> bool {
        self.draft(key).is_some_and(|draft| {
            field(schema, key).is_some_and(|field| {
                draft_field_text(field.kind, settings.get(key).unwrap_or(&Value::Null)) != draft
            })
        })
    }

    /// Whether an input event repeats the text the field already shows.
    #[must_use]
    pub fn draft_matches(
        &self,
        schema: &Schema,
        settings: &Settings,
        key: &str,
        text: &str,
    ) -> bool {
        self.draft(key).map_or_else(
            || {
                field(schema, key).is_some_and(|field| {
                    draft_field_text(field.kind, settings.get(key).unwrap_or(&Value::Null)) == text
                })
            },
            |draft| draft == text,
        )
    }

    #[must_use]
    pub fn menu(&self) -> Option<&OpenMenu> {
        self.menu.as_ref()
    }

    #[must_use]
    pub(crate) fn icons(&self) -> &BundledIcons {
        &self.icons
    }

    /// Whether this field's `part` menu is open.
    #[must_use]
    pub fn menu_open(&self, key: &str, part: MenuPart) -> bool {
        self.menu
            .as_ref()
            .is_some_and(|menu| menu.target.key == key && menu.target.part == part)
    }

    /// The field recording a hotkey and its session.
    #[must_use]
    pub fn recording(&self) -> Option<(&str, u64)> {
        self.recording
            .as_ref()
            .map(|(key, session)| (key.as_str(), *session))
    }

    /// Whether the hotkey recorder owns the keyboard now: the app's
    /// shortcut table stands down entirely while this holds (see
    /// [`crate::pickers::hotkey`]).
    #[must_use]
    pub fn captures_keys(&self, focused: Option<&FocusId>) -> bool {
        self.recording
            .as_ref()
            .is_some_and(|(key, _)| focused == Some(&hotkey::recorder_focus(key)))
    }

    /// The app's focus moved (a click, Tab, a dialogue): any focus other than
    /// the recorder's own ends the recording, so the field never keeps
    /// reading "Observing keystrokes…" while the keys go elsewhere. Field messages call this for the
    /// focus they publish; the app calls it for the moves it makes itself.
    pub fn focus_changed(&mut self, focused: Option<&FocusId>) {
        if let Some((key, _)) = &self.recording
            && focused != Some(&hotkey::recorder_focus(key))
        {
            self.recording = None;
        }
    }

    /// Applies one field message and returns what the screen must do.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per field message keeps the registry's effects in one place"
    )]
    pub fn update(
        &mut self,
        message: FieldMsg,
        schema: &Schema,
        settings: &Settings,
        sources: &FieldSources,
    ) -> Vec<FieldOutput> {
        match message {
            FieldMsg::Edit(key, value) => vec![FieldOutput::Edit(key, value)],
            FieldMsg::Set(key, value) => edit_and_commit(key, value),
            FieldMsg::Remove(key) => {
                vec![FieldOutput::Remove(key), FieldOutput::Commit(String::new())]
            }
            FieldMsg::Accept(key, text) => {
                let Some(field) = field(schema, &key) else {
                    return edit_and_commit(key, Value::String(text));
                };
                let text = text_value(field, &text);
                if let Some(error) = field.text_refusal(text) {
                    // clone: the error map takes the key after the draft map.
                    self.drafts.insert(key.clone(), text.to_owned());
                    self.draft_errors.insert(key, error.sentence);
                    return Vec::new();
                }
                self.drafts.remove(&key);
                self.draft_errors.remove(&key);
                edit_and_commit(key, Value::String(text.to_owned()))
            }
            FieldMsg::Commit(key) => vec![FieldOutput::Commit(key)],
            FieldMsg::OpenRoute(route) => vec![FieldOutput::OpenRoute(route)],
            FieldMsg::PickFile(key, kind) => vec![FieldOutput::PickFile(key, kind)],
            FieldMsg::OpenSound(sound, file, options) => {
                vec![FieldOutput::OpenSound(
                    sound_context(schema, settings, &sound),
                    sound,
                    file,
                    options,
                )]
            }
            FieldMsg::Draft(key, text) => {
                let Some(field) = field(schema, &key) else {
                    self.drafts.insert(key, text);
                    return Vec::new();
                };
                let value = text_value(field, &text).to_owned();
                if matches!(field.kind, FieldType::Text | FieldType::Path) {
                    if let Some(error) = field.text_refusal(&value) {
                        // clone: the error map takes the key after the draft map.
                        self.drafts.insert(key.clone(), text);
                        self.draft_errors.insert(key, error.sentence);
                        return Vec::new();
                    }
                    self.draft_errors.remove(&key);
                    if field.commit != TextCommit::Draft {
                        self.drafts.remove(&key);
                        return vec![FieldOutput::Edit(key, Value::String(value))];
                    }
                }
                self.drafts.insert(key, text);
                Vec::new()
            }
            FieldMsg::DraftDone(key, text) => self.finish_draft(key, &text, schema),
            FieldMsg::Editor(key, action) => {
                let Some(field) = field(schema, &key) else {
                    return Vec::new();
                };
                let Some(slot) = self.editors.get_mut(&key) else {
                    return Vec::new();
                };
                if !action.is_edit() {
                    slot.content.perform(action);
                    return Vec::new();
                }
                self.notes.remove(&key);
                let text = if field.kind == FieldType::Textarea {
                    let (changed, cut) =
                        edit_bounded_area(&mut slot.content, action, field.max_length);
                    if cut {
                        self.notes.insert(
                            // clone: the note and the edit each name their field.
                            key.clone(),
                            format!("Inserted text was cut to {} characters", field.max_length),
                        );
                    }
                    let Some(text) = changed else {
                        return Vec::new();
                    };
                    // External data may already exceed the schema limit.
                    // It still goes through the existing validation on edit.
                    let refusal = if text.chars().count() > field.max_length {
                        Some(myxstream_actions::schema::text_limit_refusal(
                            field.key.as_deref().unwrap_or("field"),
                            field.max_length,
                        ))
                    } else if text.len() > 16_384 {
                        Some(myxstream_actions::schema::SCHEMA_AREA_BYTES_INVALID)
                    } else {
                        None
                    };
                    self.validation_errors.remove(&key);
                    if let Some(refusal) = refusal {
                        let stored = settings.get(&key).cloned().unwrap_or(Value::Null);
                        self.editor_errors.insert(
                            key,
                            EditorError {
                                sentence: refusal.sentence.to_owned(),
                                stored,
                            },
                        );
                        return Vec::new();
                    }
                    text
                } else {
                    self.validation_errors.remove(&key);
                    slot.content.perform(action);
                    slot.content.text()
                };
                self.editor_errors.remove(&key);
                let Some(value) = editor_value(schema, &key, &text) else {
                    return Vec::new();
                };
                vec![FieldOutput::Edit(key, value)]
            }
            FieldMsg::EditorDone(key) => {
                if self.editor_errors.contains_key(&key) {
                    return Vec::new();
                }
                let Some(slot) = self.editors.get(&key) else {
                    return Vec::new();
                };
                // The committed text is the editor's own state, never the
                // text the view was built with.
                match editor_value(schema, &key, &slot.content.text()) {
                    Some(value) => edit_and_commit(key, value),
                    None => Vec::new(),
                }
            }
            FieldMsg::MenuOpen(target, anchor) => {
                // A menu opening takes the keyboard from the recorder.
                self.recording = None;
                self.menu = Some(OpenMenu {
                    target,
                    anchor,
                    state: MenuState::default(),
                });
                Vec::new()
            }
            FieldMsg::MenuState(state) => {
                if let Some(menu) = &mut self.menu {
                    menu.state = state;
                }
                Vec::new()
            }
            FieldMsg::MenuClose => {
                self.menu = None;
                Vec::new()
            }
            FieldMsg::Chosen(target, chosen) => {
                self.menu = None;
                if target.part == MenuPart::PresetTarget {
                    let Some(field) = field(schema, &target.key) else {
                        return Vec::new();
                    };
                    if field.targets.iter().any(|item| item.key == chosen) {
                        self.preset_targets.insert(target.key, chosen);
                    }
                    return Vec::new();
                }
                let selected_target = self.preset_targets.get(&target.key).map(String::as_str);
                choose(&target, &chosen, selected_target, schema, settings, sources)
            }
            FieldMsg::Focus(id) => {
                self.focus_changed(Some(&id));
                vec![FieldOutput::Focus(id)]
            }
            FieldMsg::Record(key) => {
                if self
                    .recording
                    .as_ref()
                    .is_some_and(|(recording, _)| *recording == key)
                {
                    self.recording = None;
                    Vec::new()
                } else {
                    self.session = self.session.wrapping_add(1);
                    let focus = hotkey::recorder_focus(&key);
                    self.recording = Some((key, self.session));
                    vec![FieldOutput::Focus(focus)]
                }
            }
            FieldMsg::HotkeyModifier(key, modifier, on) => {
                let current = settings.get(&key).unwrap_or(&Value::Null);
                let next = hotkey::toggle_modifier(current, modifier, on);
                edit_and_commit(key, next)
            }
            FieldMsg::Recorded(key, value) => {
                self.recording = None;
                edit_and_commit(key, value)
            }
        }
    }

    /// Return or focus loss in a draft field: parse, store, commit.
    fn finish_draft(&mut self, key: String, text: &str, schema: &Schema) -> Vec<FieldOutput> {
        let Some(field) = field(schema, &key) else {
            self.drafts.remove(&key);
            return Vec::new();
        };
        match field.kind {
            // Only an edited field commits: a focus pass through an
            // unedited field, or a stale `DraftDone` after `reset()`, has no
            // draft and changes nothing.
            FieldType::Timezones => {
                if self.drafts.remove(&key).is_none() {
                    return Vec::new();
                }
                self.draft_errors.remove(&key);
                edit_and_commit(key, parse_timezones(text))
            }
            FieldType::Color => {
                if self.drafts.remove(&key).is_none() {
                    return Vec::new();
                }
                let trimmed = text.trim();
                if is_hex_colour(trimmed) {
                    self.draft_errors.remove(&key);
                    edit_and_commit(key, Value::String(trimmed.to_ascii_lowercase()))
                } else {
                    // An invalid colour stays a draft, shown invalid.
                    // clone: the draft remains addressable by the finishing key.
                    self.drafts.insert(key.clone(), text.to_owned());
                    Vec::new()
                }
            }
            FieldType::Text if field.commit == TextCommit::Draft => {
                if self.drafts.remove(&key).is_none() {
                    return Vec::new();
                }
                if let Some(error) = field.text_refusal(text) {
                    // clone: the error map takes the key after the draft map.
                    self.drafts.insert(key.clone(), text.to_owned());
                    self.draft_errors.insert(key, error.sentence);
                    return Vec::new();
                }
                self.draft_errors.remove(&key);
                edit_and_commit(key, Value::String(text.to_owned()))
            }
            FieldType::Path if field.commit == TextCommit::Draft => {
                if self.drafts.remove(&key).is_none() {
                    return Vec::new();
                }
                let text = text.trim();
                if let Some(error) = field.text_refusal(text) {
                    // clone: the error map takes the key after the draft map.
                    self.drafts.insert(key.clone(), text.to_owned());
                    self.draft_errors.insert(key, error.sentence);
                    return Vec::new();
                }
                self.draft_errors.remove(&key);
                edit_and_commit(key, Value::String(text.to_owned()))
            }
            _ => Vec::new(),
        }
    }
}

fn text_value<'a>(field: &Field, text: &'a str) -> &'a str {
    if field.kind == FieldType::Path {
        text.trim()
    } else {
        text
    }
}

/// Store and commit at once (`immediate: true`).
fn edit_and_commit(key: String, value: Value) -> Vec<FieldOutput> {
    // clone: the edit and the commit both name the field.
    vec![
        // clone: the edit and the commit both name the field.
        FieldOutput::Edit(key.clone(), value),
        FieldOutput::Commit(key),
    ]
}

fn field<'s>(schema: &'s Schema, key: &str) -> Option<&'s Field> {
    schema
        .fields()
        .iter()
        .find(|field| field.key.as_deref() == Some(key))
}

fn sound_context(schema: &Schema, settings: &Settings, sound_key: &str) -> String {
    let Some(sound) = field(schema, sound_key) else {
        return String::new();
    };
    sound
        .visible_when
        .iter()
        .find_map(|clause| {
            let selected = settings.get(&clause.key)?;
            field(schema, &clause.key)?
                .options
                .iter()
                .find(|option| option.value == *selected)
                // clone: the picker context outlives the schema projection.
                .map(|option| option.label.clone())
        })
        // clone: an unconditional sound field falls back to its schema label.
        .unwrap_or_else(|| sound.label.clone())
}

/// Apply the scalar limit used by schema validation and the counter.
/// A paste and an IME commit both arrive as `Edit::Paste` from iced.
fn edit_bounded_area(
    content: &mut Content,
    action: Action,
    limit: usize,
) -> (Option<String>, bool) {
    let before = content.text();
    let count = before.chars().count();
    let cursor = content.cursor();
    let room = || limit.saturating_sub(count.saturating_sub(selected_scalars(content)));
    let mut cut = false;
    let action = match action {
        Action::Edit(Edit::Paste(text)) => {
            let mut remaining = room();
            let mut end = 0;
            for (start, grapheme) in text.grapheme_indices(true) {
                let Some(room) = remaining.checked_sub(grapheme.chars().count()) else {
                    break;
                };
                remaining = room;
                end = start + grapheme.len();
            }
            cut = end < text.len();
            if cut {
                let Some(prefix) = text.get(..end).filter(|prefix| !prefix.is_empty()) else {
                    return (None, true);
                };
                Action::Edit(Edit::Paste(prefix.to_owned().into()))
            } else {
                Action::Edit(Edit::Paste(text))
            }
        }
        Action::Edit(Edit::Insert(_) | Edit::Enter) if room() == 0 => return (None, false),
        action => action,
    };
    content.perform(action);
    let after = content.text();
    // Indentation can add text on several lines without replacing the
    // selection. Preserve the original edit site if it exceeds the cap.
    if after.chars().count() > limit.max(count) {
        *content = Content::with_text(&before);
        content.move_to(cursor);
        return (None, cut);
    }
    ((before != after).then_some(after), cut)
}

fn selected_scalars(content: &Content) -> usize {
    let cursor = content.cursor();
    let Some((anchor, text)) = cursor.selection.zip(content.selection()) else {
        return 0;
    };
    // iced normalises copied line endings to LF. Removing a selection
    // also removes the second scalar of each underlying CRLF or LFCR.
    let first = anchor.line.min(cursor.position.line);
    let last = anchor.line.max(cursor.position.line);
    let extra_scalars: usize = (first..last)
        .filter_map(|line| content.line(line))
        .map(|line| line.ending.as_str().len().saturating_sub(1))
        .sum();
    text.chars().count() + extra_scalars
}

fn editor_value(schema: &Schema, key: &str, text: &str) -> Option<Value> {
    let field = field(schema, key)?;
    Some(match field.kind {
        FieldType::Lines => parse_lines(text),
        _ => Value::String(text.to_owned()),
    })
}

/// A menu row chosen: the stored value and its side effects.
fn choose(
    target: &MenuTarget,
    chosen: &str,
    selected_target: Option<&str>,
    schema: &Schema,
    settings: &Settings,
    sources: &FieldSources,
) -> Vec<FieldOutput> {
    let Some(field) = field(schema, &target.key) else {
        return Vec::new();
    };
    // clone: every output names the field.
    let key = target.key.clone();
    match target.part {
        MenuPart::PresetTarget => Vec::new(),
        MenuPart::HotkeyKeys => {
            let current = settings.get(&key).unwrap_or(&Value::Null);
            let value = hotkey::with_key(current, chosen);
            edit_and_commit(key, value)
        }
        MenuPart::Options => match field.kind {
            FieldType::Presets => {
                // Choosing preset i stores `writes = presets[i].hotkey` and
                // names an untitled key after the preset.
                let Some(preset) = chosen
                    .parse::<usize>()
                    .ok()
                    .and_then(|index| sources.hotkey_presets.get(index))
                else {
                    return Vec::new();
                };
                // clone: the outputs own the written key.
                let Some(writes) = selected_target
                    .or(field.writes.as_deref())
                    .or_else(|| field.targets.first().map(|target| target.key.as_str()))
                    .map(str::to_owned)
                else {
                    return Vec::new();
                };
                vec![
                    // clone: the edit and the commit both name the written field.
                    FieldOutput::Edit(writes.clone(), preset.hotkey.clone()),
                    FieldOutput::Commit(writes),
                    // clone: the result owns its own copy of the borrowed text or value.
                    FieldOutput::FillTitle(preset.label.clone()),
                ]
            }
            FieldType::Target => {
                let Some(choice) = target_choices(field, sources)
                    .into_iter()
                    .find(|choice| choice.value == chosen)
                else {
                    return Vec::new();
                };
                edit_and_commit(key, choice.stored)
            }
            _ => {
                let label = choice_label(field, chosen, sources);
                let mut outputs = edit_and_commit(key, typed_option(field, chosen));
                if field.fills_title
                    && let Some(label) = label
                {
                    outputs.push(FieldOutput::FillTitle(label));
                }
                outputs
            }
        },
    }
}

/// The label of a chosen value among every declared option (whatever its
/// surface) and the source rows.
fn choice_label(field: &Field, chosen: &str, sources: &FieldSources) -> Option<String> {
    field
        .options
        .iter()
        .find(|option| super::value::option_string(&option.value) == chosen)
        // clone: the result owns its own copy of the borrowed text or value.
        .map(|option| option.display_label(sources.neutral_palette).to_owned())
        .or_else(|| {
            let source = field.source.as_deref()?;
            super::value::source_choices(source, sources)
                .into_iter()
                .find(|choice| choice.value == chosen)
                .map(|choice| choice.label)
        })
}
