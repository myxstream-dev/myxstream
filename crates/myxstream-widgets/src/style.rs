//! The style-function framework.
//!
//! A skin supplies two layers: tokens (`myxstream_core::skin::Tokens`, read
//! through [`Skin`](crate::theme::Skin)) and **style functions**, one per
//! primitive, that decide shape and decoration. A style function takes the
//! primitive's semantic state (variant, enabled, selected, focus shown,
//! scale, …) plus the [`Skin`](crate::theme::Skin) and returns a style value
//! the primitive draws: fills and edges per part, corner radii, strokes,
//! sizes, paddings, marks and the focus ring.
//!
//! A primitive gets radii, strokes, padding and sizes from its style
//! function. Drag thresholds, timers, dwell and breakpoints are fixed
//! behaviour shared by skins.
//!
//! The [`Style`] trait combines one sub-trait per widget family. A skin
//! implements each sub-trait in a sibling file named after the skin.
//!
//! | Sub-trait | Trait | Product skin | Test skin |
//! |---|---|---|---|
//! | [`CoreStyle`] | `om/style_core.rs` | `om/<skin>_core.rs` | `om/test_skin_core.rs` |
//! | [`ControlStyle`] | `om/style_controls.rs` | `om/<skin>_controls.rs` | `om/test_skin_controls.rs` |
//! | [`FieldStyle`] | `om/style_fields.rs` | `om/<skin>_fields.rs` | `om/test_skin_fields.rs` |
//! | [`OverlayStyle`] | `om/style_overlays.rs` | `om/<skin>_overlays.rs` | `om/test_skin_overlays.rs` |
//! | [`PickerStyle`] | `pickers/style.rs` | `pickers/<skin>_style.rs` | `pickers/test_skin_style.rs` |
//! | [`AudioStyle`] | `audio/style.rs` | `audio/<skin>_style.rs` | `audio/test_skin_style.rs` |
//! | [`DeckStyle`] | `deck/style.rs` | `deck/<skin>_style.rs` | `deck/test_skin_style.rs` |
//!
//! Each method returns a per-primitive struct (for example
//! [`ButtonStyle`]) built from the shared value types below and from
//! [`Decoration`]s; a family extends its own structs. Metric literals are
//! confined to the skin's style files. Colours come from
//! [`Roles`](crate::theme::Roles) and the alpha roles.
//!
//! The worked example is `OmButton` with [`CoreStyle::button`] and
//! [`CoreStyle::focus_ring`]: the widget turns the semantic state into a
//! [`ButtonState`], asks `skin.style().button(skin, state)`, and draws the
//! returned [`ButtonStyle`] without a numeric literal of its own.

use std::fmt::Debug;

use iced::Color;
use iced::border::Radius;
use myxstream_core::skin::IconRef;

pub use crate::audio::style::AudioStyle;
pub use crate::deck::style::DeckStyle;
pub use crate::om::control::Decoration;
pub use crate::om::style_controls::{
    ControlStyle, MenuItemState, MenuItemStyle, MenuPreviewStyle, PopupSurfaceStyle, SelectState,
    SelectStyle, SliderStyle, SwitchRowStyle, SwitchState, SwitchStyle, TabStyle, TabsState,
    TabsStyle, ToggleKind, ToggleState, ToggleStyle,
};
pub use crate::om::style_core::{
    ButtonState, ButtonStyle, ChipKind, ChipState, ChipStyle, ControlScale, CoreStyle,
    DividerStyle, EmptyStateStyle, FieldsLayout, KeyValueListStyle, KeycapStyle,
    ProgressMarkerStyle, RingTarget, ScrimKind, ScrimStyle, SurfaceStyle,
};
// The Om fields' and overlays' style types.
pub use crate::om::style_fields::{
    FieldState, FieldStyle, NumberFieldStyle, TextAreaStyle, TextFieldStyle,
};
pub use crate::om::style_overlays::{DialogStyle, OverlayStyle, ScrollBarStyle, ToastStyle};
pub use crate::pickers::style::PickerStyle;

// The picker style values (`pickers/style.rs`).
pub use crate::pickers::style::{
    HotkeyBoxState, HotkeyBoxStyle, IconTileStyle, PackRowState, PackRowStyle, SwatchState,
    SwatchTileStyle, TileState,
};

/// A skin's complete set of style functions. Implemented automatically for
/// any type that implements every family's sub-trait.
pub trait Style:
    CoreStyle
    + ControlStyle
    + FieldStyle
    + OverlayStyle
    + PickerStyle
    + AudioStyle
    + DeckStyle
    + Send
    + Sync
    + Debug
{
}

impl<T> Style for T where
    T: CoreStyle
        + ControlStyle
        + FieldStyle
        + OverlayStyle
        + PickerStyle
        + AudioStyle
        + DeckStyle
        + Send
        + Sync
        + Debug
{
}

/// One stroke: a line width and its colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    pub width: f32,
    pub color: Color,
}

impl Stroke {
    pub const NONE: Self = Self {
        width: 0.0,
        color: Color::TRANSPARENT,
    };

    #[must_use]
    pub const fn new(width: f32, color: Color) -> Self {
        Self { width, color }
    }
}

/// Edge-only strokes drawn inside a box, per side (a tab underline, a quiet
/// field's bottom rule, a divider as a decoration). An iced quad has one
/// uniform border, so each present edge is drawn as its own quad.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Edges {
    pub top: Option<Stroke>,
    pub right: Option<Stroke>,
    pub bottom: Option<Stroke>,
    pub left: Option<Stroke>,
}

impl Edges {
    /// No edge strokes.
    pub const NONE: Self = Self {
        top: None,
        right: None,
        bottom: None,
        left: None,
    };

    /// Whether no side has a stroke.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.top.is_none() && self.right.is_none() && self.bottom.is_none() && self.left.is_none()
    }
}

/// The focus indication: a stroke drawn `outset` outside the target box (a
/// negative outset draws inside it), with its own corner radii.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RingStyle {
    pub width: f32,
    pub outset: f32,
    pub color: Color,
    pub radius: Radius,
}

/// A colour that follows the pointer, with the duration of its
/// `Behavior on color` (0 = no animation).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HoverPaint {
    pub rest: Color,
    pub hover: Color,
    pub tween_ms: u64,
}

/// An indicator mark: a font glyph at a pixel size,
/// a filled square or dot of a side length, or a bundled icon. The
/// accessible name stays with the widget, whatever mark the skin draws.
#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    Glyph(&'static str, u32),
    Square(f32),
    Dot(f32),
    Icon(IconRef),
}
