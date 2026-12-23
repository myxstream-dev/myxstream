//! The `app.toml` codec: application settings,
//! shared by audiod (`[audio]`, `[bar]`) and the GUI (`[presentation]`).
//!
//! Every writer takes the app lock, **rereads** the file, decodes it with
//! this codec, changes only its own keys and publishes the result before
//! releasing the lock. A document is never reused across lock
//! scopes, and in particular never after a first-run write: the next
//! mutation rereads the file that write published. Unknown members and
//! comments survive; a key whose value does not change is left as
//! it is, absent keys included, so a default is never written into a
//! hand-edited file just because another setting changed.
//!
//! The first write of a missing file writes the complete canonical file,
//! the other writer's keys at their defaults included. This is safe because the other writer rereads
//! under the lock before its own next change.

use myxstream_core::ids::is_forbidden_external;
use myxstream_core::toml_doc::{
    LoadReason, TomlDocument, TomlLoadError, TomlScalar, TomlTable, TomlTableMut, TomlWriteError,
};

/// The `app.toml` byte cap.
pub const APP_SETTINGS_MAX_BYTES: usize = 64 * 1024;

/// The most names `audio.hidden_devices` holds.
pub const MAX_HIDDEN_DEVICES: usize = 256;

/// The share of the 64 KiB `app.toml` cap that `audio.hidden_devices` may
/// take as written, measured as a file holding only the list.
/// The other 4 KiB hold audiod's and the GUI's remaining keys and
/// any comments, so a list within its share always fits.
pub const HIDDEN_DEVICES_MAX_TOML_BYTES: usize = 60 * 1024;

/// The longest `NodeName` in UTF-8 bytes.
const NODE_NAME_MAX_BYTES: usize = 256;

const AUDIO: &str = "audio";
const BAR: &str = "bar";
const PRESENTATION: &str = "presentation";

const FOLLOW_DEFAULT_OUTPUT: &str = "follow_default_output";
const PAUSE_PLAYBACK_ON_DEVICE_REMOVAL: &str = "pause_playback_on_device_removal";
const DEVICE_VOLUME_KEYS: &str = "device_volume_keys";
const HIDDEN_DEVICES: &str = "hidden_devices";
const HIDDEN_NAME: &str = "name";
const HIDDEN_DESCRIPTION: &str = "description";
const HIDDEN_KIND: &str = "kind";
const SHOW_ICON: &str = "show_icon";
const SHOW_MIX_NAME: &str = "show_mix_name";
const SHOW_LEVEL_METER: &str = "show_level_meter";
const DEVELOPER_MODE: &str = "developer_mode";
const REDUCED_MOTION: &str = "reduced_motion";
const ENHANCED_EFFECTS: &str = "enhanced_effects";
const CONFIRM_CONTROL_REMOVAL: &str = "confirm_control_removal";
const ENHANCED_EFFECT: &str = "enhanced_effect";
const LAST_WINDOW_MODE: &str = "last_window_mode";

/// The animated matrix-cell treatment selected in Settings.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EnhancedEffect {
    /// Rising particles.
    Embers,
    /// Slowly moving ribbons.
    #[default]
    Aurora,
    /// A phosphor-persistence trace.
    Scope,
    /// A liquid level edge.
    Tide,
    /// A scrolling dot history.
    Dots,
}

impl EnhancedEffect {
    /// The exact on-disk spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Embers => "embers",
            Self::Aurora => "aurora",
            Self::Scope => "scope",
            Self::Tide => "tide",
            Self::Dots => "dots",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "embers" => Self::Embers,
            "aurora" => Self::Aurora,
            "scope" => Self::Scope,
            "tide" => Self::Tide,
            "dots" => Self::Dots,
            _ => return None,
        })
    }
}

/// `presentation.last_window_mode`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WindowMode {
    /// `tiled`
    Tiled,
    /// `floating`
    Floating,
}

impl WindowMode {
    /// The on-disk spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tiled => "tiled",
            Self::Floating => "floating",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "tiled" => Some(Self::Tiled),
            "floating" => Some(Self::Floating),
            _ => None,
        }
    }
}

/// `[audio]`, written by audiod's settings owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioSettings {
    /// `follow_default_output`, default `true`.
    pub follow_default_output: bool,
    /// `pause_playback_on_device_removal`, default `false`.
    pub pause_playback_on_device_removal: bool,
    /// `device_volume_keys`, default `true`.
    pub device_volume_keys: bool,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            follow_default_output: true,
            pause_playback_on_device_removal: false,
            device_volume_keys: true,
        }
    }
}

/// `[bar]`, written by audiod's settings owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BarSettings {
    /// `show_icon`, default `true`.
    pub show_icon: bool,
    /// `show_mix_name`, default `true`.
    pub show_mix_name: bool,
    /// `show_level_meter`, default `true`.
    pub show_level_meter: bool,
}

impl Default for BarSettings {
    fn default() -> Self {
        Self {
            show_icon: true,
            show_mix_name: true,
            show_level_meter: true,
        }
    }
}

/// `[presentation]`, written by the GUI (`last_window_mode` by its window
/// adapter).
#[expect(
    clippy::struct_excessive_bools,
    reason = "the independent booleans mirror the persisted presentation keys"
)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PresentationSettings {
    /// `developer_mode`, default `false`.
    pub developer_mode: bool,
    /// `reduced_motion`, default `false`.
    pub reduced_motion: bool,
    /// `enhanced_effects`, default `true`.
    pub enhanced_effects: bool,
    /// `confirm_control_removal`, default `true`.
    pub confirm_control_removal: bool,
    /// `enhanced_effect`, default [`EnhancedEffect::Aurora`].
    pub enhanced_effect: EnhancedEffect,
    /// `last_window_mode`, absent by default.
    pub last_window_mode: Option<WindowMode>,
}

impl Default for PresentationSettings {
    fn default() -> Self {
        Self {
            developer_mode: false,
            reduced_motion: false,
            enhanced_effects: true,
            confirm_control_removal: true,
            enhanced_effect: EnhancedEffect::Aurora,
            last_window_mode: None,
        }
    }
}

/// The whole `app_settings` store.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AppSettings {
    /// `[audio]`
    pub audio: AudioSettings,
    /// `[bar]`
    pub bar: BarSettings,
    /// `[presentation]`
    pub presentation: PresentationSettings,
}

/// Whether a hidden device was last seen as a sink or a capture source
/// (`audio.hidden_devices` `kind`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HiddenKind {
    /// An unmanaged sink (`"output"`).
    Output,
    /// A hardware capture source (`"input"`).
    Input,
}

impl HiddenKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Output => "output",
            Self::Input => "input",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "output" => Some(Self::Output),
            "input" => Some(Self::Input),
            _ => None,
        }
    }
}

/// What audiod last saw of a hidden device while it was connected.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SeenDevice {
    /// Its `node.description` (an `ObservedText`).
    pub description: String,
    /// Sink or capture source.
    pub kind: HiddenKind,
}

/// One `audio.hidden_devices` entry: a device the user switched
/// off, with what audiod last saw of it, if anything.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HiddenEntry {
    /// The device's `node.name`.
    pub name: String,
    /// `None` for a plain name not seen since.
    pub seen: Option<SeenDevice>,
}

/// `app.toml` as loaded (or as a first run), with its typed settings.
///
/// `audio.hidden_devices` is kept beside the copyable
/// [`AppSettings`] rather than inside [`AudioSettings`]: it is a list, and
/// the boolean groups are passed by value throughout both daemons.
#[derive(Clone, Debug)]
pub struct AppSettingsDocument {
    /// `None` until a missing file is first written.
    doc: Option<TomlDocument>,
    settings: AppSettings,
    /// The names of `hidden_entries`, in order.
    hidden_devices: Vec<String>,
    hidden_entries: Vec<HiddenEntry>,
}

impl AppSettingsDocument {
    /// Decodes `app.toml`, validating every table (`[presentation]`
    /// included, so audiod's load and `config check` judge the whole file).
    ///
    /// # Errors
    ///
    /// [`TomlLoadError`] for a file over 64 KiB, invalid TOML 1.0, a missing
    /// or unsupported `schema_version`, nesting over 128, or a known member
    /// of the wrong type or value. The caller leaves persistence unarmed.
    pub fn parse(bytes: &[u8]) -> Result<Self, TomlLoadError> {
        let doc = TomlDocument::parse(bytes, APP_SETTINGS_MAX_BYTES)?;
        let settings = decode(&doc.root())?;
        let hidden_entries = decode_hidden_devices(&doc.root())?;
        Ok(Self {
            doc: Some(doc),
            settings,
            hidden_devices: names_of(&hidden_entries),
            hidden_entries,
        })
    }

    /// The valid first-run state of a missing `app.toml`: every default, and
    /// nothing on disk until a setting changes.
    #[must_use]
    pub fn first_run() -> Self {
        Self {
            doc: None,
            settings: AppSettings::default(),
            hidden_devices: Vec::new(),
            hidden_entries: Vec::new(),
        }
    }

    /// The decoded settings.
    #[must_use]
    pub fn settings(&self) -> &AppSettings {
        &self.settings
    }

    /// `audio.hidden_devices`: the `node.name`s of the physical devices the
    /// user switched off, in stored order.
    #[must_use]
    pub fn hidden_devices(&self) -> &[String] {
        &self.hidden_devices
    }

    /// `audio.hidden_devices` with what audiod last saw of each device, in
    /// stored order.
    #[must_use]
    pub fn hidden_entries(&self) -> &[HiddenEntry] {
        &self.hidden_entries
    }

    /// The bytes `entries` take in `app.toml` as this codec writes them, in
    /// a file holding only the list: the plain list
    /// when nothing is remembered, else `[[audio.hidden_devices]]` tables.
    ///
    /// # Errors
    ///
    /// [`TomlWriteError::TooLarge`] when the rendering is over
    /// [`HIDDEN_DEVICES_MAX_TOML_BYTES`]; any other write error of the
    /// list itself.
    pub fn hidden_entries_toml_len(entries: &[HiddenEntry]) -> Result<usize, TomlWriteError> {
        let mut doc = TomlDocument::new(HIDDEN_DEVICES_MAX_TOML_BYTES);
        doc.edit(|root| write_hidden(&mut root.table_or_insert(AUDIO)?, &[], entries))?;
        doc.to_bytes().map(|bytes| bytes.len())
    }

    /// The bytes `names` take in `app.toml` as this codec writes them: an
    /// `app.toml` holding only the list (`schema_version`, the `[audio]`
    /// header and the `hidden_devices` line).
    ///
    /// # Errors
    ///
    /// [`TomlWriteError::TooLarge`] when the rendering is over
    /// [`HIDDEN_DEVICES_MAX_TOML_BYTES`]; any other write error of the
    /// list itself.
    pub fn hidden_devices_toml_len(names: &[String]) -> Result<usize, TomlWriteError> {
        let mut doc = TomlDocument::new(HIDDEN_DEVICES_MAX_TOML_BYTES);
        doc.edit(|root| {
            root.table_or_insert(AUDIO)?
                .set_strings(HIDDEN_DEVICES, names)
                .map(|_| ())
        })?;
        doc.to_bytes().map(|bytes| bytes.len())
    }

    /// Writes audiod's `audio.hidden_devices`. Returns whether anything
    /// changed. An unchanged list leaves the file alone, an absent key
    /// included.
    ///
    /// # Errors
    ///
    /// [`TomlWriteError::InvalidPlan`] if the list breaks the
    /// rules (more than 256 names, a repeat, or a name that is not a
    /// `NodeName`), so a write never produces a file its own load refuses;
    /// otherwise as [`Self::set_audio`]. The document and settings are then
    /// as they were before the call.
    pub fn set_hidden_devices(&mut self, names: &[String]) -> Result<bool, TomlWriteError> {
        let entries: Vec<HiddenEntry> = names
            .iter()
            .map(|name| HiddenEntry {
                // clone: each entry owns its name.
                name: name.clone(),
                seen: None,
            })
            .collect();
        self.set_hidden_entries(&entries)
    }

    /// Writes audiod's `audio.hidden_devices` with what it last saw of each
    /// device. Returns whether anything changed. With
    /// nothing remembered the list is written as plain names;
    /// otherwise as `[[audio.hidden_devices]]` tables, an entry that
    /// stays keeping its comments.
    ///
    /// # Errors
    ///
    /// [`TomlWriteError::InvalidPlan`] if the entries break the
    /// rules (more than 256, a repeated name, a name that is not a
    /// `NodeName` or a description that is not an `ObservedText`);
    /// otherwise as [`Self::set_audio`]. The document is then as it was.
    pub fn set_hidden_entries(&mut self, entries: &[HiddenEntry]) -> Result<bool, TomlWriteError> {
        if !valid_hidden_entries(entries) {
            return Err(TomlWriteError::InvalidPlan);
        }
        if self.hidden_entries == entries {
            return Ok(false);
        }
        let old = std::mem::take(&mut self.hidden_entries);
        let written = self.edit(|doc| {
            doc.edit(|root| write_hidden(&mut root.table_or_insert(AUDIO)?, &old, entries))
        });
        self.hidden_entries = old;
        written?;
        entries.clone_into(&mut self.hidden_entries);
        self.hidden_devices = names_of(entries);
        Ok(true)
    }

    /// Writes audiod's `[audio]` keys. Returns whether anything changed.
    ///
    /// # Errors
    ///
    /// [`TomlWriteError`] if the document cannot take the change; the
    /// document and settings are then as they were before the call.
    pub fn set_audio(&mut self, audio: AudioSettings) -> Result<bool, TomlWriteError> {
        let old = self.settings.audio;
        let changes = [
            (
                FOLLOW_DEFAULT_OUTPUT,
                old.follow_default_output,
                audio.follow_default_output,
            ),
            (
                PAUSE_PLAYBACK_ON_DEVICE_REMOVAL,
                old.pause_playback_on_device_removal,
                audio.pause_playback_on_device_removal,
            ),
            (
                DEVICE_VOLUME_KEYS,
                old.device_volume_keys,
                audio.device_volume_keys,
            ),
        ];
        self.edit(|doc| write_bools(doc, AUDIO, &changes))?;
        self.settings.audio = audio;
        Ok(any_changed(&changes))
    }

    /// Writes audiod's `[bar]` keys. Returns whether anything changed.
    ///
    /// # Errors
    ///
    /// As [`Self::set_audio`].
    pub fn set_bar(&mut self, bar: BarSettings) -> Result<bool, TomlWriteError> {
        let old = self.settings.bar;
        let changes = [
            (SHOW_ICON, old.show_icon, bar.show_icon),
            (SHOW_MIX_NAME, old.show_mix_name, bar.show_mix_name),
            (SHOW_LEVEL_METER, old.show_level_meter, bar.show_level_meter),
        ];
        self.edit(|doc| write_bools(doc, BAR, &changes))?;
        self.settings.bar = bar;
        Ok(any_changed(&changes))
    }

    /// Writes the GUI's `[presentation]` keys. Returns whether anything
    /// changed. `last_window_mode = None` removes the key.
    ///
    /// # Errors
    ///
    /// As [`Self::set_audio`].
    pub fn set_presentation(
        &mut self,
        presentation: PresentationSettings,
    ) -> Result<bool, TomlWriteError> {
        let old = self.settings.presentation;
        let changes = [
            (
                DEVELOPER_MODE,
                old.developer_mode,
                presentation.developer_mode,
            ),
            (
                REDUCED_MOTION,
                old.reduced_motion,
                presentation.reduced_motion,
            ),
            (
                ENHANCED_EFFECTS,
                old.enhanced_effects,
                presentation.enhanced_effects,
            ),
            (
                CONFIRM_CONTROL_REMOVAL,
                old.confirm_control_removal,
                presentation.confirm_control_removal,
            ),
        ];
        let effect_changed = old.enhanced_effect != presentation.enhanced_effect;
        let mode_changed = old.last_window_mode != presentation.last_window_mode;
        self.edit(|doc| {
            write_bools(doc, PRESENTATION, &changes)?;
            if effect_changed {
                doc.set(
                    &[PRESENTATION],
                    ENHANCED_EFFECT,
                    TomlScalar::String(presentation.enhanced_effect.as_str()),
                )?;
            }
            if mode_changed {
                match presentation.last_window_mode {
                    Some(mode) => doc.set(
                        &[PRESENTATION],
                        LAST_WINDOW_MODE,
                        TomlScalar::String(mode.as_str()),
                    )?,
                    None => doc.remove(&[PRESENTATION], LAST_WINDOW_MODE)?,
                };
            }
            Ok(())
        })?;
        self.settings.presentation = presentation;
        Ok(effect_changed || mode_changed || any_changed(&changes))
    }

    /// Serialises the document. A first-run document becomes the complete
    /// canonical file: every table and default in a fixed order, so new
    /// files are deterministic.
    ///
    /// # Errors
    ///
    /// [`TomlWriteError`]; the caller writes nothing.
    pub fn to_bytes(&self) -> Result<Vec<u8>, TomlWriteError> {
        match &self.doc {
            Some(doc) => doc.to_bytes(),
            None => canonical(self.settings, &self.hidden_entries)?.to_bytes(),
        }
    }

    /// Applies `change` to a copy of a loaded document and keeps the copy
    /// only if every step succeeds, so a failed write leaves the loaded
    /// document whole. A first-run document has nothing to edit: it is
    /// rendered from the settings by [`Self::to_bytes`].
    fn edit(
        &mut self,
        change: impl FnOnce(&mut TomlDocument) -> Result<(), TomlWriteError>,
    ) -> Result<(), TomlWriteError> {
        if let Some(doc) = &mut self.doc {
            // clone: the staged copy is discarded if any step of the change fails.
            let mut staged = doc.clone();
            change(&mut staged)?;
            *doc = staged;
        }
        Ok(())
    }
}

fn any_changed(changes: &[(&str, bool, bool)]) -> bool {
    changes.iter().any(|(_, old, new)| old != new)
}

/// Sets each changed key; unchanged keys (absent ones included) are left
/// exactly as they are.
fn write_bools(
    doc: &mut TomlDocument,
    table: &str,
    changes: &[(&str, bool, bool)],
) -> Result<(), TomlWriteError> {
    for &(key, old, new) in changes {
        if old != new {
            doc.set(&[table], key, TomlScalar::Bool(new))?;
        }
    }
    Ok(())
}

/// The canonical file. An empty `hidden_devices` is its default and is not
/// written: the canonical file predates the key, and an absent list loads
/// as empty.
fn canonical(
    settings: AppSettings,
    hidden: &[HiddenEntry],
) -> Result<TomlDocument, TomlWriteError> {
    let mut doc = TomlDocument::new(APP_SETTINGS_MAX_BYTES);
    let AppSettings {
        audio,
        bar,
        presentation,
    } = settings;
    let bools = [
        (AUDIO, FOLLOW_DEFAULT_OUTPUT, audio.follow_default_output),
        (
            AUDIO,
            PAUSE_PLAYBACK_ON_DEVICE_REMOVAL,
            audio.pause_playback_on_device_removal,
        ),
        (AUDIO, DEVICE_VOLUME_KEYS, audio.device_volume_keys),
        (BAR, SHOW_ICON, bar.show_icon),
        (BAR, SHOW_MIX_NAME, bar.show_mix_name),
        (BAR, SHOW_LEVEL_METER, bar.show_level_meter),
        (PRESENTATION, DEVELOPER_MODE, presentation.developer_mode),
        (PRESENTATION, REDUCED_MOTION, presentation.reduced_motion),
        (
            PRESENTATION,
            ENHANCED_EFFECTS,
            presentation.enhanced_effects,
        ),
        (
            PRESENTATION,
            CONFIRM_CONTROL_REMOVAL,
            presentation.confirm_control_removal,
        ),
    ];
    for (table, key, value) in bools {
        doc.set(&[table], key, TomlScalar::Bool(value))?;
    }
    // An empty list is the default and stays implicit, so a first-run file
    // omits it.
    if !hidden.is_empty() {
        doc.edit(|root| write_hidden(&mut root.table_or_insert(AUDIO)?, &[], hidden))?;
    }
    doc.set(
        &[PRESENTATION],
        ENHANCED_EFFECT,
        TomlScalar::String(presentation.enhanced_effect.as_str()),
    )?;
    if let Some(mode) = presentation.last_window_mode {
        doc.set(
            &[PRESENTATION],
            LAST_WINDOW_MODE,
            TomlScalar::String(mode.as_str()),
        )?;
    }
    if !hidden.is_empty() {
        doc.edit(|root| write_hidden(&mut root.table_or_insert(AUDIO)?, &[], hidden))?;
    }
    Ok(doc)
}

fn names_of(entries: &[HiddenEntry]) -> Vec<String> {
    // clone: the name list is the entries' names, kept for the plain name-list API.
    entries.iter().map(|entry| entry.name.clone()).collect()
}

/// Writes `entries` as `audio.hidden_devices`,
/// replacing `old`, which the document holds now. With nothing
/// remembered it is the plain list of names; otherwise `[[…]]` tables, an
/// old entry of the same name keeping its table and comments. A member in
/// the other form is replaced.
fn write_hidden(
    audio: &mut TomlTableMut<'_>,
    old: &[HiddenEntry],
    entries: &[HiddenEntry],
) -> Result<(), TomlWriteError> {
    if entries.iter().all(|entry| entry.seen.is_none()) {
        let names = names_of(entries);
        return match audio.set_strings(HIDDEN_DEVICES, &names) {
            Err(TomlWriteError::TypeConflict) => {
                audio.remove(HIDDEN_DEVICES)?;
                audio.set_strings(HIDDEN_DEVICES, &names).map(|_| ())
            }
            other => other.map(|_| ()),
        };
    }
    let plan: Vec<Option<usize>> = entries
        .iter()
        .map(|entry| old.iter().position(|old| old.name == entry.name))
        .collect();
    let mut tables = match audio.tables(HIDDEN_DEVICES, &plan) {
        Ok(tables) => tables,
        Err(TomlWriteError::TypeConflict | TomlWriteError::InvalidPlan) => {
            audio.remove(HIDDEN_DEVICES)?;
            audio.tables(HIDDEN_DEVICES, &vec![None; entries.len()])?
        }
        Err(error) => return Err(error),
    };
    for (index, entry) in entries.iter().enumerate() {
        let Some(mut table) = tables.get(index) else {
            return Err(TomlWriteError::InvalidPlan);
        };
        table.set(HIDDEN_NAME, TomlScalar::String(&entry.name))?;
        if let Some(seen) = &entry.seen {
            table.set(HIDDEN_DESCRIPTION, TomlScalar::String(&seen.description))?;
            table.set(HIDDEN_KIND, TomlScalar::String(seen.kind.as_str()))?;
        } else {
            table.remove(HIDDEN_DESCRIPTION)?;
            table.remove(HIDDEN_KIND)?;
        }
    }
    Ok(())
}

/// `audio.hidden_devices`: at most 256 entries, unique by name.
/// An entry is a plain `NodeName` (the plain form) or a table with
/// `name` and, both or neither, `description` and `kind`; an inline array may mix the two. A wrong type or a bad value is
/// `bounds`, at the element or its member; a repeated name is `identity`.
fn decode_hidden_devices(root: &TomlTable<'_>) -> Result<Vec<HiddenEntry>, TomlLoadError> {
    let Some(audio) = root.get_table(AUDIO)? else {
        return Ok(Vec::new());
    };
    let mut decoded: Vec<HiddenEntry> = Vec::new();
    match audio.get_strings(HIDDEN_DEVICES) {
        Ok(None) => return Ok(Vec::new()),
        Ok(Some(strings)) => {
            // An inline array: each element a name or an inline table.
            if strings.len() > MAX_HIDDEN_DEVICES {
                return Err(audio.invalid(HIDDEN_DEVICES));
            }
            let tables = audio.get_tables(HIDDEN_DEVICES)?;
            for index in 0..strings.len() {
                let entry = match strings.get(index) {
                    None => break,
                    Some(Ok(name)) => {
                        if !is_node_name(name) {
                            let element = format!("{HIDDEN_DEVICES}[{index}]");
                            return Err(audio.fault(LoadReason::Bounds, &element));
                        }
                        HiddenEntry {
                            name: name.to_owned(),
                            seen: None,
                        }
                    }
                    Some(Err(not_a_name)) => {
                        match tables.as_ref().and_then(|tables| tables.get(index)) {
                            Some(Ok(table)) => hidden_entry(&table)?,
                            _ => return Err(not_a_name),
                        }
                    }
                };
                push_hidden(&audio, &mut decoded, entry, index)?;
            }
        }
        Err(not_inline) => {
            // `[[audio.hidden_devices]]` tables, else the original error.
            let Some(tables) = audio.get_tables(HIDDEN_DEVICES).map_err(|_| not_inline)? else {
                return Ok(Vec::new());
            };
            if tables.len() > MAX_HIDDEN_DEVICES {
                return Err(audio.invalid(HIDDEN_DEVICES));
            }
            for index in 0..tables.len() {
                let Some(table) = tables.get(index) else {
                    break;
                };
                let entry = hidden_entry(&table?)?;
                push_hidden(&audio, &mut decoded, entry, index)?;
            }
        }
    }
    Ok(decoded)
}

/// One table entry of `audio.hidden_devices`.
fn hidden_entry(table: &TomlTable<'_>) -> Result<HiddenEntry, TomlLoadError> {
    let name = match table.get_str(HIDDEN_NAME)? {
        Some(name) if is_node_name(name) => name.to_owned(),
        _ => return Err(table.fault(LoadReason::Bounds, HIDDEN_NAME)),
    };
    let seen = match (
        table.get_str(HIDDEN_DESCRIPTION)?,
        table.get_str(HIDDEN_KIND)?,
    ) {
        (None, None) => None,
        (Some(description), Some(kind)) => {
            if !is_node_name(description) {
                return Err(table.fault(LoadReason::Bounds, HIDDEN_DESCRIPTION));
            }
            let Some(kind) = HiddenKind::parse(kind) else {
                return Err(table.fault(LoadReason::Bounds, HIDDEN_KIND));
            };
            Some(SeenDevice {
                description: description.to_owned(),
                kind,
            })
        }
        (Some(_), None) => return Err(table.fault(LoadReason::Bounds, HIDDEN_KIND)),
        (None, Some(_)) => return Err(table.fault(LoadReason::Bounds, HIDDEN_DESCRIPTION)),
    };
    Ok(HiddenEntry { name, seen })
}

fn push_hidden(
    audio: &TomlTable<'_>,
    decoded: &mut Vec<HiddenEntry>,
    entry: HiddenEntry,
    index: usize,
) -> Result<(), TomlLoadError> {
    if decoded.iter().any(|seen| seen.name == entry.name) {
        let element = format!("{HIDDEN_DEVICES}[{index}]");
        return Err(audio.fault(LoadReason::Identity, &element));
    }
    decoded.push(entry);
    Ok(())
}

fn valid_hidden_entries(entries: &[HiddenEntry]) -> bool {
    entries.len() <= MAX_HIDDEN_DEVICES
        && entries.iter().all(|entry| {
            is_node_name(&entry.name)
                && entry
                    .seen
                    .as_ref()
                    .is_none_or(|seen| is_node_name(&seen.description))
        })
        && entries.iter().enumerate().all(|(index, entry)| {
            !entries
                .iter()
                .take(index)
                .any(|seen| seen.name == entry.name)
        })
}

/// `NodeName`: `ExternalText(256)`, non-empty, at most 256
/// UTF-8 bytes, trimmed, without an excluded character.
#[must_use]
pub fn is_node_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= NODE_NAME_MAX_BYTES
        && name.trim() == name
        && !name.chars().any(is_forbidden_external)
}

fn decode(root: &TomlTable<'_>) -> Result<AppSettings, TomlLoadError> {
    let defaults = AppSettings::default();
    let audio = match root.get_table(AUDIO)? {
        None => defaults.audio,
        Some(table) => AudioSettings {
            follow_default_output: bool_or(
                &table,
                FOLLOW_DEFAULT_OUTPUT,
                defaults.audio.follow_default_output,
            )?,
            pause_playback_on_device_removal: bool_or(
                &table,
                PAUSE_PLAYBACK_ON_DEVICE_REMOVAL,
                defaults.audio.pause_playback_on_device_removal,
            )?,
            device_volume_keys: bool_or(
                &table,
                DEVICE_VOLUME_KEYS,
                defaults.audio.device_volume_keys,
            )?,
        },
    };
    let bar = match root.get_table(BAR)? {
        None => defaults.bar,
        Some(table) => BarSettings {
            show_icon: bool_or(&table, SHOW_ICON, defaults.bar.show_icon)?,
            show_mix_name: bool_or(&table, SHOW_MIX_NAME, defaults.bar.show_mix_name)?,
            show_level_meter: bool_or(&table, SHOW_LEVEL_METER, defaults.bar.show_level_meter)?,
        },
    };
    let presentation = match root.get_table(PRESENTATION)? {
        None => defaults.presentation,
        Some(table) => PresentationSettings {
            developer_mode: bool_or(&table, DEVELOPER_MODE, defaults.presentation.developer_mode)?,
            reduced_motion: bool_or(&table, REDUCED_MOTION, defaults.presentation.reduced_motion)?,
            enhanced_effects: bool_or(
                &table,
                ENHANCED_EFFECTS,
                defaults.presentation.enhanced_effects,
            )?,
            confirm_control_removal: bool_or(
                &table,
                CONFIRM_CONTROL_REMOVAL,
                defaults.presentation.confirm_control_removal,
            )?,
            enhanced_effect: match table.get_str(ENHANCED_EFFECT)? {
                Some(text) => EnhancedEffect::parse(text).unwrap_or_else(|| {
                    tracing::warn!(
                        value = text,
                        "unknown presentation.enhanced_effect; using aurora"
                    );
                    defaults.presentation.enhanced_effect
                }),
                None => defaults.presentation.enhanced_effect,
            },
            last_window_mode: table
                .get_str(LAST_WINDOW_MODE)?
                .map(|text| WindowMode::parse(text).ok_or_else(|| table.invalid(LAST_WINDOW_MODE)))
                .transpose()?,
        },
    };
    Ok(AppSettings {
        audio,
        bar,
        presentation,
    })
}

fn bool_or(table: &TomlTable<'_>, key: &str, default: bool) -> Result<bool, TomlLoadError> {
    Ok(table.get_bool(key)?.unwrap_or(default))
}
