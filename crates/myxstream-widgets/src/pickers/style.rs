//! [`PickerStyle`]: the style functions of the editor pickers: the
//! colour picker's swatches, the hotkey recorder's value box, the icon library's tiles and pack rows.
//!
//! The product skin's values are in `pickers/<skin>_style.rs`, the test
//! skin's in `pickers/test_skin_style.rs`. See [`crate::style`] for the
//! rules. The pickers' dialogue geometry (sizes, insets, row heights, column
//! counts, gaps between rows of controls) is Tier A layout and stays a
//! cited constant in the picker; only the look moves here.
//! Hairlines are the skin's divider ([`CoreStyle::divider`](crate::style::CoreStyle::divider)).

use iced::border::Radius;

use crate::om::display::Swatch;
use crate::style::{ChipStyle, Decoration, HoverPaint, RingStyle, Stroke};
use crate::theme::Skin;

/// A colour-picker swatch's state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SwatchState {
    /// Its role is the colour the hex field names (`cell.current`).
    pub current: bool,
    /// The grid has focus and this is its focused cell (`cell.focused`).
    pub focused: bool,
    /// Keyboard focus shows (`keyboardFocusVisible`).
    pub focus_visible: bool,
}

/// A colour-picker swatch's look: its side, the gap between swatches, the
/// frame around the role colour and the selection frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwatchTileStyle {
    pub size: f32,
    pub gap: f32,
    /// The swatch's own edge, inside its box.
    pub edge: Stroke,
    pub radius: Radius,
    /// The selection or focus frame, when the swatch is current or focused.
    pub selection: Option<RingStyle>,
}

/// The hotkey recorder's value box state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HotkeyBoxState {
    /// The recorder observes keystrokes.
    pub recording: bool,
    /// A hotkey is assigned and deckd gave its display text.
    pub assigned: bool,
}

/// The hotkey recorder's value box: a chip (box decoration, the text's side
/// inset, the text ink) of a fixed height.
#[derive(Clone, Debug, PartialEq)]
pub struct HotkeyBoxStyle {
    /// The box; its `height` is `None` (the box is [`Self::height`] tall and
    /// the text keeps its frozen top offset rather than being centred).
    pub chip: ChipStyle,
    pub height: f32,
}

/// An icon-library tile's state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TileState {
    pub hovered: bool,
    pub selected: bool,
    /// Selected, in the focused grid, with keyboard focus showing.
    pub focus_shown: bool,
}

/// An icon-library tile's look, painted in this order over the tile's box:
/// the frame, the hover wash, (the preview), the selection edge, the focus
/// frame.
#[derive(Clone, Debug, PartialEq)]
pub struct IconTileStyle {
    pub frame: Decoration,
    pub hover: Option<Decoration>,
    pub selection: Option<Decoration>,
    pub focus: Option<Decoration>,
}

impl IconTileStyle {
    /// How far outside the tile's box any present decoration reaches.
    #[must_use]
    pub fn reach(&self) -> f32 {
        [
            Some(&self.frame),
            self.hover.as_ref(),
            self.selection.as_ref(),
            self.focus.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(|decoration| decoration.outset.max(0.0))
        .fold(0.0, f32::max)
    }
}

/// An icon-library pack row's state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PackRowState {
    /// Keyboard focus shows on the row.
    pub focus_shown: bool,
    /// Keyboard focus shows on the row's Remove link.
    pub remove_focus_shown: bool,
}

/// An icon-library pack row's look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PackRowStyle {
    /// The row's wash, at rest and under the pointer.
    pub fill: HoverPaint,
    /// The row's focus frame, while focus shows on it.
    pub ring: Option<RingStyle>,
    /// The Remove link's focus frame, while focus shows on it.
    pub remove_ring: Option<RingStyle>,
}

/// The style functions of the editor pickers.
pub trait PickerStyle {
    /// One colour-picker swatch.
    fn colour_swatch(&self, skin: &Skin, state: SwatchState) -> SwatchTileStyle;

    /// The hotkey recorder's value box.
    fn hotkey_box(&self, skin: &Skin, state: HotkeyBoxState) -> HotkeyBoxStyle;

    /// One icon-library tile.
    fn icon_tile(&self, skin: &Skin, state: TileState) -> IconTileStyle;

    /// One icon-library pack row.
    fn pack_row(&self, skin: &Skin, state: PackRowState) -> PackRowStyle;
}

/// A hairline across a picker dialog: the skin's divider, reporting no
/// semantic node (the pickers' hairlines are plain `Rectangle`s that the
/// layout dump never listed, unlike `OmDivider`).
pub(crate) fn rule<'a, Message: 'a>(skin: &Skin) -> iced::Element<'a, Message> {
    let divider = skin.style().divider(skin);
    Swatch::new(iced::Length::Fill, divider.thickness, divider.color).into()
}
