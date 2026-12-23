//! Layout DTOs: the wire form of the
//! committed and draft layouts, and the request forms that place controls.
//!
//! Replies are explicit: every known member is sent
//! with its effective value. The optional members (`Appearance`
//! members, `Background.sourceId`/`asset`, `Control.gestures` members) are
//! absent when there is none, never `null`.
//! Requests may omit optional members, which take the stored default.
//!
//! Cross-member rules decoded here: a background's
//! `sourceId` and `asset` exclude each other; a control's `initialState` is
//! one of its states and a dial bank's `selected` one of its members;
//! layout ids are unique. The daemon enforces the manifest's container rules
//! and the provider's action-settings rules.
//!
//! A `control.set` request's `control` is a [`ControlInput`]: at most
//! [`MAX_REQUEST_CONTROL_BYTES`] measured, with every control id counted at
//! [`GENERATED_ID_CHARS`] characters or more.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};

use super::common::{ContainerData, ContainerDataInput, SlotKind, StoredIssue};
use super::tagged::{self, Tagged};
use super::values::{Fit, TouchSource, checked, ensure, violation};
use crate::codec::reject;
use crate::dto::plugin::values::encoded_len;
use crate::error::Reason;
use crate::types::{
    ActionUuid, Asset, BoundedVec, ColorOrTheme, Controller, FaceBackground, Id, Int, JsonObject,
    Name, PackageId, Patch, StateIndex, Text, ValueError, non_null, nullable, rules,
    string_wire_type,
};

/// Page backgrounds accept hex and role forms, but never the empty Theme
/// form used by key and dial state colours.
fn lenient_page_colour<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<ColorOrTheme, D::Error> {
    let colour = ColorOrTheme::deserialize_reply(deserializer)?;
    if colour == ColorOrTheme::Theme {
        Err(D::Error::custom("a page background cannot follow Theme"))
    } else {
        Ok(colour)
    }
}

fn page_colour_input<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ColorOrTheme>, D::Error> {
    let colour = ColorOrTheme::deserialize(deserializer)?;
    if colour == ColorOrTheme::Theme {
        Err(D::Error::custom("a page background cannot follow Theme"))
    } else {
        Ok(Some(colour))
    }
}

/// A control's action: provider and action UUID, exact.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct ActionRef {
    /// The providing package (`PackageId`).
    pub plugin: PackageId,
    /// The action UUID, compared exactly.
    pub uuid: ActionUuid,
}

/// [`ActionRef`] in requests: unknown members refused.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActionRefInput {
    /// The providing package.
    pub plugin: PackageId,
    /// The action UUID.
    pub uuid: ActionUuid,
}

impl From<ActionRef> for ActionRefInput {
    fn from(action: ActionRef) -> Self {
        Self {
            plugin: action.plugin,
            uuid: action.uuid,
        }
    }
}

/// A page key-wall background (`Appearance.keys`): an optional image, its
/// fit and the fill colour. Key walls have no built-in source.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct KeyBackground {
    /// The image, absent when none.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub asset: Option<Asset>,
    /// How the image fits.
    pub fit: Fit,
    /// The fill colour.
    #[serde(deserialize_with = "lenient_page_colour")]
    pub background: ColorOrTheme,
}

/// [`KeyBackground`] in requests: `fit` defaults to `fill` and `background`
/// to black.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KeyBackgroundInput {
    /// The image.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub asset: Option<Asset>,
    /// How the image fits; absent is `fill`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub fit: Option<Fit>,
    /// The fill colour; absent is black.
    #[serde(
        default,
        deserialize_with = "page_colour_input",
        skip_serializing_if = "Option::is_none"
    )]
    pub background: Option<ColorOrTheme>,
}

/// The members of a [`Background`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundParts {
    /// A built-in touch-strip source, absent when none.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub source_id: Option<TouchSource>,
    /// An image, absent when none.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub asset: Option<Asset>,
    /// How the image fits.
    pub fit: Fit,
    /// The fill colour.
    #[serde(deserialize_with = "lenient_page_colour")]
    pub background: ColorOrTheme,
}

fn check_background(parts: &BackgroundParts) -> Result<(), ValueError> {
    ensure(parts.source_id.is_none() || parts.asset.is_none())
}

checked! {
    /// A touch-strip background (`Background`): `sourceId`
    /// **xor** `asset`, or neither; never a path.
    #[derive(Eq)]
    pub struct Background(BackgroundParts) = check_background;
}

/// The members of a [`BackgroundInput`].
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BackgroundInputParts {
    /// A built-in touch-strip source.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub source_id: Option<TouchSource>,
    /// An image.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub asset: Option<Asset>,
    /// How the image fits; absent is `fill`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub fit: Option<Fit>,
    /// The fill colour; absent is black.
    #[serde(
        default,
        deserialize_with = "page_colour_input",
        skip_serializing_if = "Option::is_none"
    )]
    pub background: Option<ColorOrTheme>,
}

fn check_background_input(parts: &BackgroundInputParts) -> Result<(), ValueError> {
    ensure(parts.source_id.is_none() || parts.asset.is_none())
}

checked! {
    /// [`Background`] in requests: `sourceId` and `asset` together are
    /// `-32602 bad_format` at the background's own path.
    #[derive(Eq)]
    pub struct BackgroundInput(BackgroundInputParts) = check_background_input;
}

/// A page's appearance (`Appearance`): `{}` when none.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Appearance {
    /// The key-wall background.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub keys: Option<KeyBackground>,
    /// The touch-strip background.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub touch_strip: Option<Background>,
}

/// [`Appearance`] in requests (`deck.authoring.previewPage`
/// `pageAppearance`).
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AppearanceInput {
    /// The key-wall background.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub keys: Option<KeyBackgroundInput>,
    /// The touch-strip background.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub touch_strip: Option<BackgroundInput>,
}

/// `State.fontFamily`: `Sans` | `Serif` | `Mono` (the stored spelling).
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum FontFamily {
    /// `Sans`.
    Sans,
    /// `Serif`.
    Serif,
    /// `Mono`.
    Mono,
}

/// `State.alignment`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Alignment {
    /// `top`.
    Top,
    /// `middle`.
    Middle,
    /// `bottom`.
    Bottom,
}

/// `State.image`: `""`, an `Asset`, or a glyph reference
/// `glyph:<id>:<role>[:<style>]` with a `Glyph` id of 1…48 characters and
/// `[a-z0-9_-]{1,64}` role and style tokens; at most 4096 characters. The
/// role and style vocabularies are the renderer's (palette roles are a skin
/// seam).
#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub struct StateImage(String);

impl StateImage {
    /// The image reference, if it has one of the three forms.
    ///
    /// # Errors
    ///
    /// Returns `too_long` or `bad_format`.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueError> {
        let text = text.into();
        if text.chars().nth(4096).is_some() {
            return Err(violation(Reason::TooLong));
        }
        let valid = if text.is_empty() {
            true
        } else if let Some(reference) = text.strip_prefix("glyph:") {
            glyph_reference(reference)
        } else {
            Asset::new(text.as_str()).is_ok()
        };
        if valid {
            Ok(Self(text))
        } else {
            Err(violation(Reason::BadFormat))
        }
    }

    /// The reference.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_wire_type!(StateImage);

/// `<id>:<role>[:<style>]`.
fn glyph_reference(reference: &str) -> bool {
    let token = |part: &str| {
        (1..=64).contains(&part.len())
            && part.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
            })
    };
    let mut parts = reference.split(':');
    let glyph = parts.next().unwrap_or_default();
    let glyph_ok = (1..=48).contains(&glyph.len())
        && glyph
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    let role_ok = parts.next().is_some_and(token);
    let style_ok = parts.next().is_none_or(token);
    glyph_ok && role_ok && style_ok && parts.next().is_none()
}

/// A state's free text, `Text(4096)`.
pub type StateText = Text<4096>;
/// `State.fontSize`, 6…64.
pub type FontSize = Int<6, 64>;
/// `State.imageScale`, 1…200.
pub type ImageScale = Int<1, 200>;
/// `State.imageOffsetX` / `State.imageOffsetY`, -100…100.
pub type ImageOffset = Int<-100, 100>;

/// One control state (`State`): every member always
/// present in replies. `""` colours follow the theme.
#[expect(
    clippy::struct_excessive_bools,
    reason = "a wire DTO: the booleans are the members the wire defines"
)]
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    /// Title (default `""`).
    pub title: StateText,
    /// Text (default `""`).
    pub text: StateText,
    /// Show the title (default true).
    pub show_title: bool,
    /// Show the image (default true).
    pub show_image: bool,
    /// Show the readout (default true).
    pub show_readout: bool,
    /// Title colour (default `""`).
    #[serde(deserialize_with = "ColorOrTheme::deserialize_reply")]
    pub colour: ColorOrTheme,
    /// Background colour (default `""`).
    #[serde(deserialize_with = "FaceBackground::deserialize_reply")]
    pub background_colour: FaceBackground,
    /// Font family (default `Sans`).
    pub font_family: FontFamily,
    /// Font size, 6…64 (default 18).
    pub font_size: FontSize,
    /// Bold (default false).
    pub bold: bool,
    /// Italic (default false).
    pub italic: bool,
    /// Inherit the strip background (default false).
    pub inherit_background: bool,
    /// Title alignment (default `middle`).
    pub alignment: Alignment,
    /// Image reference (default `""`).
    pub image: StateImage,
    /// Image scale, 1…200 (default 100).
    pub image_scale: ImageScale,
    /// Horizontal image offset in percent of the control width (default 0).
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub image_offset_x: Option<ImageOffset>,
    /// Vertical image offset in percent of the control height (default 0).
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub image_offset_y: Option<ImageOffset>,
}

/// A state in requests: every member optional. In a `ControlSpec` an absent
/// member takes the stored default; as a
/// [`StatePatch`] it means "keep this one".
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StateInput {
    /// Title.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub title: Option<StateText>,
    /// Text.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub text: Option<StateText>,
    /// Show the title.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub show_title: Option<bool>,
    /// Show the image.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub show_image: Option<bool>,
    /// Show the readout.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub show_readout: Option<bool>,
    /// Title colour.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub colour: Option<ColorOrTheme>,
    /// Background colour.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub background_colour: Option<FaceBackground>,
    /// Font family.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub font_family: Option<FontFamily>,
    /// Font size.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub font_size: Option<FontSize>,
    /// Bold.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub bold: Option<bool>,
    /// Italic.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub italic: Option<bool>,
    /// Inherit the strip background.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub inherit_background: Option<bool>,
    /// Title alignment.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub alignment: Option<Alignment>,
    /// Image reference.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub image: Option<StateImage>,
    /// Image scale.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub image_scale: Option<ImageScale>,
    /// Horizontal image offset in percent of the control width.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub image_offset_x: Option<ImageOffset>,
    /// Vertical image offset in percent of the control height.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub image_offset_y: Option<ImageOffset>,
}

/// `StatePatch`: a state whose members all override.
pub type StatePatch = StateInput;

impl From<State> for StateInput {
    fn from(state: State) -> Self {
        Self {
            title: Some(state.title),
            text: Some(state.text),
            show_title: Some(state.show_title),
            show_image: Some(state.show_image),
            show_readout: Some(state.show_readout),
            colour: Some(state.colour),
            background_colour: Some(state.background_colour),
            font_family: Some(state.font_family),
            font_size: Some(state.font_size),
            bold: Some(state.bold),
            italic: Some(state.italic),
            inherit_background: Some(state.inherit_background),
            alignment: Some(state.alignment),
            image: Some(state.image),
            image_scale: Some(state.image_scale),
            image_offset_x: state.image_offset_x,
            image_offset_y: state.image_offset_y,
        }
    }
}

/// A gesture choice's name, `Text(128)`.
pub type ChoiceName = Text<128>;

/// A choice gesture (`kind: "choice"`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct GestureChoice {
    /// The provider's declared gesture choice.
    pub choice: ChoiceName,
    /// Its opaque settings.
    pub settings: JsonObject,
}

/// An action gesture (`kind: "action"`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct GestureAction {
    /// The control the gesture runs.
    pub control: Box<Control>,
}

/// A double-press or hold gesture (`Gesture`).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Gesture {
    /// `{kind: "choice", choice, settings}`.
    Choice(GestureChoice),
    /// `{kind: "action", control}`.
    Action(GestureAction),
}

/// The `kind` of a gesture.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum GestureKind {
    /// `choice`.
    Choice,
    /// `action`.
    Action,
}

impl Tagged for Gesture {
    const TAG: &'static str = "kind";
    const MEMBERS: &'static [&'static str] = &["choice", "settings", "control"];
    const STRICT: bool = false;
    type Tag = GestureKind;

    fn decode<'de, A: serde::de::MapAccess<'de>>(
        tag: GestureKind,
        rest: A,
    ) -> Result<Self, A::Error> {
        match tag {
            GestureKind::Choice => tagged::variant(rest).map(Self::Choice),
            GestureKind::Action => tagged::variant(rest).map(Self::Action),
        }
    }
}

impl<'de> Deserialize<'de> for Gesture {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        tagged::deserialize(deserializer)
    }
}

/// A control's gestures, `{}` when none.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gestures {
    /// Double press.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub double_press: Option<Gesture>,
    /// Hold.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub hold: Option<Gesture>,
}

/// The members of a [`DialBank`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct DialBankParts {
    /// Dial Stack members (Encoder actions), 0…16.
    pub members: BoundedVec<Control, 0, 16>,
    /// The selected member.
    pub selected: StateIndex,
}

fn check_dial_bank(parts: &DialBankParts) -> Result<(), ValueError> {
    let selected = usize::from(parts.selected.get());
    let count = parts.members.as_slice().len();
    if (count == 0 && selected == 0) || selected < count {
        Ok(())
    } else {
        Err(violation(Reason::OutOfRange))
    }
}

checked! {
    /// A Dial Stack bank (`DialBank`): `selected` is one of the
    /// members.
    pub struct DialBank(DialBankParts) = check_dial_bank;
}

/// The members of a [`Control`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlParts {
    /// The persisted instance identity, unique in the layout.
    pub id: Id,
    /// Provider and action UUID.
    pub action: ActionRef,
    /// The controller; equals the slot's for a placed control.
    pub controller: Controller,
    /// Opaque provider settings.
    pub settings: JsonObject,
    /// Package-relative resource references. An empty object clears them.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub resources: Option<JsonObject>,
    /// The states, 1…16.
    pub states: BoundedVec<State, 1, 16>,
    /// The initial state: one of `states`.
    pub initial_state: StateIndex,
    /// Container children (≤ 64).
    pub children: BoundedVec<Control, 0, 64>,
    /// Gestures.
    pub gestures: Gestures,
    /// A Dial Stack bank, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub dial_bank: Option<DialBank>,
    /// What the parent container owns about this child, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub container: Option<ContainerData>,
    /// Present only when this stored control is invalid. Requests cannot set it.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub invalid: Option<StoredIssue>,
}

fn check_control(parts: &ControlParts) -> Result<(), ValueError> {
    if let Some(resources) = &parts.resources {
        let value = resources.to_serde_value();
        let valid = value.as_object().is_some_and(|paths| {
            paths.len() <= 64
                && paths.values().all(|value| {
                    value
                        .as_str()
                        .is_some_and(myxstream_core::values::control_resource_path)
                })
        });
        if !valid {
            return Err(violation(Reason::BadFormat));
        }
        if !resources.is_empty()
            && parts
                .settings
                .encoded_len()
                .saturating_add(resources.encoded_len())
                > 16 * 1024
        {
            return Err(violation(Reason::TooLong));
        }
    }
    if usize::from(parts.initial_state.get()) < parts.states.as_slice().len() {
        Ok(())
    } else {
        Err(violation(Reason::OutOfRange))
    }
}

checked! {
    /// A placed, unplaced, child, gesture or bank control
    /// (`Control`).
    pub struct Control(ControlParts) = check_control;
}

impl Control {
    /// Every control id in this control's tree: itself, its children, its
    /// gesture controls and its bank members.
    fn ids<'a>(&'a self, out: &mut Vec<&'a Id>) {
        let parts = self.parts();
        out.push(&parts.id);
        for child in parts.children.as_slice() {
            child.ids(out);
        }
        for gesture in [&parts.gestures.double_press, &parts.gestures.hold]
            .into_iter()
            .flatten()
        {
            if let Gesture::Action(action) = gesture {
                action.control.ids(out);
            }
        }
        if let Some(bank) = &parts.dial_bank {
            for member in bank.parts().members.as_slice() {
                member.ids(out);
            }
        }
    }
}

/// `Unplaced.reason`: non-empty `Text(256)` (deckd writes
/// `outside-device-geometry`).
pub type UnplacedReason = Text<256, { rules::NON_EMPTY }>;

/// A control reflow could not place (`Unplaced`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unplaced {
    /// The page it came from (an existing page).
    pub page_id: Id,
    /// Its slot kind.
    pub kind: SlotKind,
    /// Its former index, 0…65535.
    pub index: Int<0, 65_535>,
    /// Why it is unplaced.
    pub reason: UnplacedReason,
    /// The control.
    pub control: Control,
}

/// The most key slots of any registry device (Plus XL).
pub const MAX_PAGE_KEYS: usize = myxstream_core::deck_geometry::MAX_PAGE_KEYS;
/// The most dial slots of any registry device (Plus XL).
pub const MAX_PAGE_DIALS: usize = 6;

/// A page (`Page`): slot arrays as long as the device geometry,
/// `null` for an empty slot.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Page {
    /// The failed check for an unavailable stored page.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub invalid: Option<StoredIssue>,
    /// Unique in the layout.
    pub id: Id,
    /// The page name (need not be unique), or `null` for a page the user
    /// has not renamed: clients show it as "Page N" by its position.
    #[serde(deserialize_with = "nullable")]
    pub name: Option<Name>,
    /// Key slots, by index.
    pub keys: BoundedVec<Option<Control>, 0, MAX_PAGE_KEYS>,
    /// Dial slots, by index.
    pub dials: BoundedVec<Option<Control>, 0, MAX_PAGE_DIALS>,
    /// The Neo Infobar slot: present on a deck with a window,
    /// `null` for an empty slot, a blank window; absent
    /// on every other deck.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub infobar: Patch<Control>,
    /// Its appearance.
    pub appearance: Appearance,
}

/// The members of a [`Layout`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct LayoutParts {
    /// The pages, 1…256 (flat; there are no folders).
    pub pages: BoundedVec<Page, 1, 256>,
    /// Controls reflow could not place (≤ 4096; reflow never truncates).
    pub unplaced: BoundedVec<Unplaced, 0, 4096>,
}

fn check_layout(parts: &LayoutParts) -> Result<(), ValueError> {
    let mut pages: Vec<&Id> = parts.pages.as_slice().iter().map(|page| &page.id).collect();
    pages.sort_unstable();
    let unique_pages = pages.windows(2).all(|pair| pair.first() != pair.last());
    let placed = parts
        .unplaced
        .as_slice()
        .iter()
        .all(|row| pages.binary_search(&&row.page_id).is_ok());
    let mut controls = Vec::new();
    for page in parts.pages.as_slice() {
        for control in page
            .keys
            .as_slice()
            .iter()
            .chain(page.dials.as_slice())
            .flatten()
            .chain(match &page.infobar {
                Patch::Set(control) => Some(control),
                Patch::Absent | Patch::Clear => None,
            })
        {
            control.ids(&mut controls);
        }
    }
    for row in parts.unplaced.as_slice() {
        row.control.ids(&mut controls);
    }
    controls.sort_unstable();
    let unique_controls = controls.windows(2).all(|pair| pair.first() != pair.last());
    ensure(unique_pages && placed && unique_controls)
}

checked! {
    /// A layout (`Layout`): page ids unique; every unplaced row
    /// names an existing page; control ids unique across the layout,
    /// including unplaced rows, children, gesture and bank controls.
    pub struct Layout(LayoutParts) = check_layout;
}

// ---------------------------------------------------------------- requests

/// A choice gesture in requests.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GestureChoiceSpec {
    /// The provider's declared gesture choice.
    pub choice: ChoiceName,
    /// Its opaque settings; absent is `{}`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub settings: Option<JsonObject>,
}

/// An action gesture in requests.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GestureActionSpec {
    /// The control the gesture runs (its `id` is optional).
    pub control: Box<NestedControlSpec>,
}

/// [`Gesture`] in requests.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GestureSpec {
    /// `{kind: "choice", choice, settings?}`.
    Choice(GestureChoiceSpec),
    /// `{kind: "action", control}`.
    Action(GestureActionSpec),
}

impl Tagged for GestureSpec {
    const TAG: &'static str = "kind";
    const MEMBERS: &'static [&'static str] = &["choice", "settings", "control"];
    const STRICT: bool = true;
    type Tag = GestureKind;

    fn decode<'de, A: serde::de::MapAccess<'de>>(
        tag: GestureKind,
        rest: A,
    ) -> Result<Self, A::Error> {
        match tag {
            GestureKind::Choice => tagged::variant(rest).map(Self::Choice),
            GestureKind::Action => tagged::variant(rest).map(Self::Action),
        }
    }
}

impl<'de> Deserialize<'de> for GestureSpec {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        tagged::deserialize(deserializer)
    }
}

/// [`Gestures`] in requests.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GesturesSpec {
    /// Double press.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub double_press: Option<GestureSpec>,
    /// Hold.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub hold: Option<GestureSpec>,
}

/// The members of a [`DialBankSpec`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DialBankSpecParts {
    /// Dial Stack members, 0…16 (their `id`s are optional).
    pub members: BoundedVec<NestedControlSpec, 0, 16>,
    /// The selected member; absent is 0.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub selected: Option<StateIndex>,
}

fn check_dial_bank_spec(parts: &DialBankSpecParts) -> Result<(), ValueError> {
    let selected = parts.selected.map_or(0, StateIndex::get);
    let selected = usize::from(selected);
    let count = parts.members.as_slice().len();
    if (count == 0 && selected == 0) || selected < count {
        Ok(())
    } else {
        Err(violation(Reason::OutOfRange))
    }
}

checked! {
    /// [`DialBank`] in requests: a `selected` beyond the members is
    /// `-32602 out_of_range` at the bank's own path.
    pub struct DialBankSpec(DialBankSpecParts) = check_dial_bank_spec;
}

impl DialBankSpec {
    /// Edit member fields without changing the bank length or selection.
    pub fn members_mut(&mut self) -> &mut [NestedControlSpec] {
        self.0.members.as_mut_slice()
    }
}

/// `ControlSpec`: a [`Control`] for a request, without its
/// top-level `id` (deckd keeps or allocates it). Omitted `states` are
/// filled from the action's manifest (the default-state copy). The daemon
/// rejects `initialState` outside the control's states, even within 0…15.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControlSpec {
    /// Provider and action UUID.
    pub action: ActionRefInput,
    /// The controller.
    pub controller: Controller,
    /// Opaque provider settings; absent is `{}`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub settings: Option<JsonObject>,
    /// Package-relative resource references. An empty object clears them.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub resources: Option<JsonObject>,
    /// The states (1…16); absent fills the manifest defaults.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub states: Option<BoundedVec<StateInput, 1, 16>>,
    /// The initial state; absent is 0.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub initial_state: Option<StateIndex>,
    /// Container children (≤ 64); absent is `[]`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub children: Option<BoundedVec<NestedControlSpec, 0, 64>>,
    /// Gestures; absent is `{}`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub gestures: Option<GesturesSpec>,
    /// A Dial Stack bank; absent or `null` is none.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub dial_bank: Patch<DialBankSpec>,
    /// Container child data; absent or `null` is none.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub container: Patch<ContainerDataInput>,
}

/// A control nested in a [`ControlSpec`] (a child, a gesture's control or a
/// bank member): the same members plus an optional `id`, kept when it stays
/// unique in the resulting layout.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NestedControlSpec {
    /// The instance identity to keep, if any.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub id: Option<Id>,
    /// Provider and action UUID.
    pub action: ActionRefInput,
    /// The controller.
    pub controller: Controller,
    /// Opaque provider settings; absent is `{}`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub settings: Option<JsonObject>,
    /// Package-relative resource references. An empty object clears them.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub resources: Option<JsonObject>,
    /// The states (1…16); absent fills the manifest defaults.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub states: Option<BoundedVec<StateInput, 1, 16>>,
    /// The initial state; absent is 0.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub initial_state: Option<StateIndex>,
    /// Container children (≤ 64); absent is `[]`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub children: Option<BoundedVec<NestedControlSpec, 0, 64>>,
    /// Gestures; absent is `{}`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub gestures: Option<GesturesSpec>,
    /// A Dial Stack bank; absent or `null` is none.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub dial_bank: Patch<DialBankSpec>,
    /// Container child data; absent or `null` is none.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub container: Patch<ContainerDataInput>,
}

// --------------------------------------------------------- reply → request

/// The request members a received control echoes back unchanged.
struct Echo {
    id: Id,
    action: ActionRefInput,
    controller: Controller,
    settings: Option<JsonObject>,
    resources: Option<JsonObject>,
    states: Option<BoundedVec<StateInput, 1, 16>>,
    initial_state: Option<StateIndex>,
    children: Option<BoundedVec<NestedControlSpec, 0, 64>>,
    gestures: Option<GesturesSpec>,
    dial_bank: Patch<DialBankSpec>,
    container: Patch<ContainerDataInput>,
}

/// Converts every item of a list. The count is unchanged, so the source's
/// bound holds; an item that fails to convert is an error, never dropped.
fn rebound<T, U, const MIN: usize, const MAX: usize>(
    items: BoundedVec<T, MIN, MAX>,
    convert: impl FnMut(T) -> Result<U, ValueError>,
) -> Result<BoundedVec<U, MIN, MAX>, ValueError> {
    let items = items
        .into_vec()
        .into_iter()
        .map(convert)
        .collect::<Result<Vec<U>, ValueError>>()?;
    BoundedVec::new(items)
}

impl TryFrom<Control> for Echo {
    type Error = ValueError;

    fn try_from(control: Control) -> Result<Self, ValueError> {
        let parts = control.into_parts();
        let gesture = |gesture: Gesture| -> Result<GestureSpec, ValueError> {
            Ok(match gesture {
                Gesture::Choice(choice) => GestureSpec::Choice(GestureChoiceSpec {
                    choice: choice.choice,
                    settings: Some(choice.settings),
                }),
                Gesture::Action(action) => GestureSpec::Action(GestureActionSpec {
                    control: Box::new(NestedControlSpec::try_from(*action.control)?),
                }),
            })
        };
        let dial_bank = match parts.dial_bank {
            None => Patch::Clear,
            Some(bank) => {
                let bank = bank.into_parts();
                Patch::Set(DialBankSpec::new(DialBankSpecParts {
                    members: rebound(bank.members, NestedControlSpec::try_from)?,
                    selected: Some(bank.selected),
                })?)
            }
        };
        Ok(Self {
            id: parts.id,
            action: parts.action.into(),
            controller: parts.controller,
            settings: Some(parts.settings),
            resources: parts.resources,
            states: Some(rebound(parts.states, |state| Ok(StateInput::from(state)))?),
            initial_state: Some(parts.initial_state),
            children: Some(rebound(parts.children, NestedControlSpec::try_from)?),
            gestures: Some(GesturesSpec {
                double_press: parts.gestures.double_press.map(gesture).transpose()?,
                hold: parts.gestures.hold.map(gesture).transpose()?,
            }),
            dial_bank,
            container: parts
                .container
                .map_or(Patch::Clear, |data| Patch::Set(data.into())),
        })
    }
}

impl TryFrom<Control> for NestedControlSpec {
    type Error = ValueError;

    /// The received control echoed back unchanged (ids kept), which is
    /// admissible.
    ///
    /// # Errors
    ///
    /// None for a decoded or checked [`Control`]: every list keeps its
    /// count and every cross-member rule is the reply's own. A failure is
    /// reported, never a member silently dropped.
    fn try_from(control: Control) -> Result<Self, ValueError> {
        let echo = Echo::try_from(control)?;
        Ok(Self {
            id: Some(echo.id),
            action: echo.action,
            controller: echo.controller,
            settings: echo.settings,
            resources: echo.resources,
            states: echo.states,
            initial_state: echo.initial_state,
            children: echo.children,
            gestures: echo.gestures,
            dial_bank: echo.dial_bank,
            container: echo.container,
        })
    }
}

impl TryFrom<Control> for ControlSpec {
    type Error = ValueError;

    /// The received control echoed back without its top-level id (deckd
    /// keeps the slot's id for the same action).
    ///
    /// # Errors
    ///
    /// As [`NestedControlSpec::try_from`].
    fn try_from(control: Control) -> Result<Self, ValueError> {
        let echo = Echo::try_from(control)?;
        Ok(Self {
            action: echo.action,
            controller: echo.controller,
            settings: echo.settings,
            resources: echo.resources,
            states: echo.states,
            initial_state: echo.initial_state,
            children: echo.children,
            gestures: echo.gestures,
            dial_bank: echo.dial_bank,
            container: echo.container,
        })
    }
}

/// The most bytes the encoded `control` of a `control.set` request may take:
/// 1.75 MiB, so the whole request fits deckd's 2 MiB `maxRequestBytes` with room for the envelope.
pub const MAX_REQUEST_CONTROL_BYTES: usize = 1_835_008;

/// The length of every id deckd generates. The control measure counts each control id at
/// `max(len, GENERATED_ID_CHARS)` characters, so giving a control fresh ids
/// (copy, duplicate, import) never grows it past the cap.
pub const GENERATED_ID_CHARS: usize = 32;

/// The bytes a present control id adds when counted at
/// [`GENERATED_ID_CHARS`]: `max(0, 32 − len)`. Ids are ASCII, so bytes are
/// characters.
fn id_padding(id: Option<&Id>) -> usize {
    id.map_or(0, |id| GENERATED_ID_CHARS.saturating_sub(id.as_str().len()))
}

/// The id padding of every control nested in `children`, `gestures` and
/// `dial_bank`, recursively.
fn nested_padding(
    children: Option<&BoundedVec<NestedControlSpec, 0, 64>>,
    gestures: Option<&GesturesSpec>,
    dial_bank: &Patch<DialBankSpec>,
) -> usize {
    let children = children.map_or(&[][..], BoundedVec::as_slice);
    let gesture_controls = gestures
        .into_iter()
        .flat_map(|gestures| [gestures.double_press.as_ref(), gestures.hold.as_ref()])
        .flatten()
        .filter_map(|gesture| match gesture {
            GestureSpec::Action(action) => Some(&*action.control),
            GestureSpec::Choice(_) => None,
        });
    let members = match dial_bank {
        Patch::Set(bank) => bank.parts().members.as_slice(),
        Patch::Absent | Patch::Clear => &[],
    };
    children
        .iter()
        .chain(gesture_controls)
        .chain(members)
        .fold(0, |total, control| {
            total.saturating_add(control_padding(control))
        })
}

/// The id padding of one nested control and everything inside it.
fn control_padding(control: &NestedControlSpec) -> usize {
    id_padding(control.id.as_ref()).saturating_add(nested_padding(
        control.children.as_ref(),
        control.gestures.as_ref(),
        &control.dial_bank,
    ))
}

/// The measured size of a `control.set` control: its compact encoding plus, for every control id in the
/// tree, `max(0, 32 − len)` bytes. Exact otherwise. The top-level control
/// carries no id in this form.
fn measured_len(control: &ControlSpec) -> Result<usize, ValueError> {
    let encoded = encoded_len(control).map_err(ValueError::new)?;
    Ok(encoded.saturating_add(nested_padding(
        control.children.as_ref(),
        control.gestures.as_ref(),
        &control.dial_bank,
    )))
}

impl ControlSpec {
    /// The exact `control.set` measure, including generated-width
    /// padding for every nested control id and excluding the top-level id.
    ///
    /// # Errors
    ///
    /// Returns an encoding failure as a value error.
    pub fn measured_len(&self) -> Result<usize, ValueError> {
        measured_len(self)
    }
}

/// The `control` of a `control.set` operation (`deck.authoring.edit` and
/// `deck.authoring.liveEdit`): a [`ControlSpec`] whose measured size (its
/// compact encoding with every control id counted at
/// [`GENERATED_ID_CHARS`] characters or more) is at most
/// [`MAX_REQUEST_CONTROL_BYTES`]; more is `-32602 too_long` at the member
/// (`/op/control`).
///
/// The member bounds alone admit 64 children, 16 bank members and two
/// gesture controls per control, recursively. The control is decoded, then
/// measured exactly, as `PinsInput` is. The request frame (≤ 2 MiB, parsed
/// whole before any DTO decodes) bounds the decoding work.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
pub struct ControlInput(Box<ControlSpec>);

impl ControlInput {
    /// The control, if its measured size (ids counted at
    /// [`GENERATED_ID_CHARS`] or more) fits [`MAX_REQUEST_CONTROL_BYTES`].
    ///
    /// # Errors
    ///
    /// Returns `too_long` otherwise.
    pub fn new(control: ControlSpec) -> Result<Self, ValueError> {
        if measured_len(&control)? > MAX_REQUEST_CONTROL_BYTES {
            return Err(ValueError::new(Reason::TooLong));
        }
        Ok(Self(Box::new(control)))
    }

    /// The control.
    #[must_use]
    pub fn get(&self) -> &ControlSpec {
        &self.0
    }

    /// The control, by value.
    #[must_use]
    pub fn into_inner(self) -> ControlSpec {
        *self.0
    }
}

impl<'de> Deserialize<'de> for ControlInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let control = ControlSpec::deserialize(deserializer)?;
        Self::new(control).map_err(|error| reject(error.reason()))
    }
}

impl Control {
    /// The control with this identity in this tree.
    #[must_use]
    pub fn find(&self, id: &Id) -> Option<&Self> {
        let parts = self.parts();
        if &parts.id == id {
            return Some(self);
        }
        let nested = [&parts.gestures.double_press, &parts.gestures.hold]
            .into_iter()
            .flatten()
            .filter_map(|gesture| match gesture {
                Gesture::Action(action) => Some(action.control.as_ref()),
                Gesture::Choice(_) => None,
            });
        parts
            .children
            .as_slice()
            .iter()
            .chain(nested)
            .chain(
                parts
                    .dial_bank
                    .iter()
                    .flat_map(|bank| bank.parts().members.as_slice()),
            )
            .find_map(|child| child.find(id))
    }

    fn find_mut(&mut self, id: &Id) -> Option<&mut Self> {
        if &self.0.id == id {
            return Some(self);
        }
        let parts = &mut self.0;
        let nested = [&mut parts.gestures.double_press, &mut parts.gestures.hold]
            .into_iter()
            .flatten()
            .filter_map(|gesture| match gesture {
                Gesture::Action(action) => Some(action.control.as_mut()),
                Gesture::Choice(_) => None,
            });
        parts
            .children
            .as_mut_slice()
            .iter_mut()
            .chain(nested)
            .chain(
                parts
                    .dial_bank
                    .iter_mut()
                    .flat_map(|bank| bank.0.members.as_mut_slice()),
            )
            .find_map(|child| child.find_mut(id))
    }

    /// Apply a provider-written settings change to the addressed control,
    /// preserving the DTO's bounds.
    pub fn apply_provider_settings(
        &mut self,
        change: &super::notifications::ControlSettingsChangedParams,
    ) -> bool {
        self.find_mut(&change.control_id)
            .is_some_and(|control| control.replace_settings(change))
    }

    pub(super) fn replace_settings(
        &mut self,
        change: &super::notifications::ControlSettingsChangedParams,
    ) -> bool {
        // clone: the reply owns values also used to update the draft and editor.
        let before = std::mem::replace(&mut self.0.settings, change.settings.clone());
        let resources = (!change.resources.is_empty()).then(|| change.resources.clone()); // clone: the admitted record owns its resource object.
        let before_resources = std::mem::replace(&mut self.0.resources, resources);
        if check_control(&self.0).is_ok() {
            true
        } else {
            self.0.settings = before;
            self.0.resources = before_resources;
            false
        }
    }
}

impl Layout {
    pub(super) fn provider_control_mut(&mut self, id: &Id) -> Option<&mut Control> {
        self.0
            .pages
            .as_mut_slice()
            .iter_mut()
            .flat_map(|page| {
                page.keys
                    .as_mut_slice()
                    .iter_mut()
                    .chain(page.dials.as_mut_slice())
                    .flatten()
                    .chain(if let Patch::Set(control) = &mut page.infobar {
                        Some(control)
                    } else {
                        None
                    })
            })
            .chain(
                self.0
                    .unplaced
                    .as_mut_slice()
                    .iter_mut()
                    .map(|row| &mut row.control),
            )
            .find_map(|control| control.find_mut(id))
    }
}
