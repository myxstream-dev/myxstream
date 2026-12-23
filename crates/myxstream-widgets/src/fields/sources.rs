//! The host data a form reads: the screen fills a
//! [`FieldSources`] from daemon replies; the registry alone turns it into
//! choices and labels.

use std::collections::BTreeMap;

use iced::Size;
use iced::widget::image::Handle;
use myxstream_actions::schema::TargetKind;
use serde_json::{Map, Value};

use crate::deck::FaceImage;

/// A row with an identity and a display name (`decks`, `profiles`,
/// `pages`, `applications`, `browsers`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NamedRow {
    pub id: String,
    pub name: String,
}

impl NamedRow {
    #[must_use]
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
        }
    }

    /// The label field, or the value field when the label is empty.
    #[must_use]
    pub fn label(&self) -> &str {
        if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        }
    }
}

/// One `hotkeyPresets` row: its group, label and the
/// hotkey it writes.
#[derive(Clone, Debug, PartialEq)]
pub struct HotkeyPreset {
    pub group: String,
    pub label: String,
    pub hotkey: Value,
}

impl HotkeyPreset {
    /// `group · label`, or the label alone.
    #[must_use]
    pub fn menu_label(&self) -> String {
        if self.group.is_empty() {
            // clone: the result owns its own copy of the borrowed text or value.
            self.label.clone()
        } else {
            format!("{} · {}", self.group, self.label)
        }
    }
}

/// One audiod control target, in audiod's
/// order (by kind, then ids).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AudioTarget {
    pub kind: TargetKind,
    pub channel_id: Option<String>,
    pub mix_id: Option<String>,
    pub name: String,
}

impl AudioTarget {
    /// The stored `target` object: exactly the kind's ids.
    #[must_use]
    pub fn to_value(&self) -> Option<Value> {
        let mut object = Map::new();
        let kind = match self.kind {
            TargetKind::Input => "input",
            TargetKind::Output => "output",
            TargetKind::Mix => "mix",
        };
        object.insert("kind".to_owned(), Value::String(kind.to_owned()));
        if matches!(self.kind, TargetKind::Input | TargetKind::Mix) {
            object.insert(
                "channelId".to_owned(),
                // clone: the stored object owns the identifier.
                Value::String(self.channel_id.clone()?),
            );
        }
        if matches!(self.kind, TargetKind::Output | TargetKind::Mix) {
            // clone: the stored object owns the identifier.
            object.insert("mixId".to_owned(), Value::String(self.mix_id.clone()?));
        }
        Some(Value::Object(object))
    }
}

/// The rendered option previews of one `optionPreview` select
/// (`deck.authoring.previewOptions`): the
/// controller's native face size, which sizes the placeholder cells from
/// the moment the menu opens, and the rasters that have arrived, keyed by
/// option value. An option without a raster keeps its placeholder.
#[derive(Clone, Debug, PartialEq)]
pub struct OptionPreviews {
    pub native: Size<u32>,
    faces: BTreeMap<String, PreviewFace>,
}

impl OptionPreviews {
    /// Placeholders only, for a face of `native` size.
    #[must_use]
    pub fn new(native: Size<u32>) -> Self {
        Self {
            native,
            faces: BTreeMap::new(),
        }
    }

    /// The raster of the option whose stored value is `value` (a schema
    /// option's typed value), uploaded once here
    /// ([`FaceImage::whole_handle`]).
    pub fn insert(&mut self, value: &Value, face: &FaceImage) {
        self.faces.insert(
            super::value::option_string(value),
            PreviewFace {
                handle: face.whole_handle(),
                source: face.source().to_owned(),
                size: Size::new(face.width(), face.height()),
            },
        );
    }

    /// The raster of the option whose value reads `value` (the menu row's
    /// value), if it has arrived.
    #[must_use]
    pub fn face(&self, value: &str) -> Option<&PreviewFace> {
        self.faces.get(value)
    }

    /// Whether any raster has arrived.
    #[must_use]
    pub fn any(&self) -> bool {
        !self.faces.is_empty()
    }
}

/// One arrived option preview: its upload, its source and its own size
/// (drawn at its own aspect, whatever the placeholders assumed).
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewFace {
    pub handle: Handle,
    pub source: String,
    pub size: Size<u32>,
}

/// Everything a form's choices come from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FieldSources {
    /// Whether fixed choices use their neutral-palette labels.
    pub neutral_palette: bool,
    /// The edited deck's effective palette for role swatches.
    pub deck_theme: Option<myxstream_artwork::DeckTheme>,
    pub decks: Vec<NamedRow>,
    pub virtual_decks: Vec<NamedRow>,
    pub profiles: Vec<NamedRow>,
    pub pages: Vec<NamedRow>,
    pub applications: Vec<NamedRow>,
    pub browsers: Vec<NamedRow>,
    pub ai_agents: Vec<NamedRow>,
    pub ai_limits: Vec<NamedRow>,
    pub hotkey_presets: Vec<HotkeyPreset>,
    /// audiod's control targets; `inputChannels` and the implicit `targets`
    /// source both read them.
    pub targets: Vec<AudioTarget>,
    /// The hotkey recorder's display text per field key (deckd's
    /// `display(hotkey)`).
    pub hotkey_display: BTreeMap<String, String>,
    /// The option previews of each `optionPreview` select by field key; a
    /// key without an entry draws the plain menu.
    pub option_previews: BTreeMap<String, OptionPreviews>,
}
