//! [`CoreStyle`]: the style functions of the shared primitives:
//! the button, the one focus-ring specification, the window surface and
//! frame, the scrim, chips (badges, keycaps, swatch boxes, field boxes,
//! tiles), the divider and the display composites.
//!
//! The product skin's values are in its `om/<skin>_core.rs`, the test
//! skin's in `om/test_skin_core.rs`. See [`crate::style`] for the rules.

use iced::border::Radius;
use iced::font::Weight;
use iced::{Color, Padding};

use super::button::ButtonVariant;
use super::display::BadgeStatus;
use crate::style::{Decoration, HoverPaint, RingStyle, Stroke};
use crate::theme::Skin;

/// A control's size scale: the shell default, the 12 px / 28 px workbench
/// (`app`) or the 26 px floating window (`compact`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ControlScale {
    #[default]
    Shell,
    App,
    Compact,
}

/// `OmButton`'s semantic state, everything its look depends on.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the control's visual states are independent"
)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ButtonState {
    pub variant: ButtonVariant,
    pub selected: bool,
    pub enabled: bool,
    pub danger_on_interaction: bool,
    /// Focused and the ring policy shows focus (`focused && ring_visible`).
    pub shows_focus: bool,
    pub scale: ControlScale,
    /// The caption sits at the left edge instead of centred.
    pub block: bool,
    /// A two-line choice card rather than a compact command button.
    pub card: bool,
}

/// `OmButton`'s look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ButtonStyle {
    /// The body fill at rest and under the pointer, and its tween.
    pub fill: HoverPaint,
    /// The body's edge (inside the box).
    pub edge: Stroke,
    pub radius: Radius,
    /// The caption and glyph ink at rest and while interacting (no tween).
    pub ink: HoverPaint,
    /// The caption weight while `selected`.
    pub selected_weight: Weight,
    /// The caption's pixel size and leading.
    pub caption_pixels: u32,
    pub leading: f32,
    /// The content inset, left and right.
    pub padding: Padding,
    pub height: f32,
    /// The leading glyph's pixel size and its gap to the caption.
    pub glyph_pixels: u32,
    pub gap: f32,
    /// The item opacity (the disabled fade).
    pub opacity: f32,
    /// The focus ring, when focus shows.
    pub ring: Option<RingStyle>,
}

impl ButtonStyle {
    /// Applies the shared disabled-button contract after a skin has chosen
    /// the enabled variant look. Disabled commands always use the skin's
    /// neutral Outline roles, so Primary and Danger never retain accent or
    /// destructive tint while unavailable.
    #[must_use]
    pub(crate) fn neutral_disabled(mut self, skin: &Skin, enabled: bool) -> Self {
        if enabled {
            return self;
        }
        let roles = skin.roles();
        self.fill = HoverPaint {
            rest: roles.state_fill,
            hover: roles.state_fill,
            tween_ms: self.fill.tween_ms,
        };
        self.edge.color = roles.state_border;
        self.ink = HoverPaint {
            rest: roles.text_disabled,
            hover: roles.text_disabled,
            tween_ms: 0,
        };
        // `text_disabled` is already the skin's resolved disabled ink.
        // Fading it again made Latte's Primary/Danger labels fall below the
        // round-2b legibility target.
        self.opacity = 1.0;
        self.ring = None;
        self
    }
}

/// Which kind of box a focus ring surrounds (one specification for every
/// call site). The families draw their rings through
/// [`CoreStyle::focus_ring`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RingTarget {
    /// A button or button-like control.
    Control,
    /// A check box or radio box.
    Box,
    /// A text or number field; an invalid field's ring takes the error
    /// colour.
    Field { invalid: bool },
    /// A tab strip's frame.
    Tab,
    /// A switch track.
    Switch,
    /// A slider knob.
    Knob,
    /// A deck rail tab or tile.
    Tile,
}

/// Which dimming layer a scrim is: the two differ in colour and alpha.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ScrimKind {
    /// Under a dialog.
    #[default]
    Dialog,
    /// Under the Audio Desk's inspector drawer.
    Drawer,
}

/// The dimming layer under a dialogue or drawer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrimStyle {
    pub color: Color,
}

/// A full-size surface: the window background.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceStyle {
    pub fill: Color,
    /// The window's outer corner radius, in logical pixels.
    pub radius: f32,
}

/// What an [`OmChip`](super::chip::OmChip) is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ChipKind {
    /// A status badge: an edge in the status tone.
    Badge(BadgeStatus),
    /// One keycap.
    Keycap,
    /// A colour swatch box: the colour is data, the box is the skin's
    /// (`fields/render.rs` colour field, the colour picker's preview).
    Swatch(Color),
    /// The fixed leading colour chip inside an Outline button.
    ColourButtonSwatch(Color),
    /// A tooltip or popup surface.
    Tooltip,
    /// A field's box: the text area, the hotkey value box.
    FieldBox,
    /// An opaque panel presented above or beside another content zone.
    OverlayPanel,
    /// A deck key tile (the selection replaces the edge).
    Tile,
    /// An icon-library grid tile (a fixed edge; hover and selection are
    /// overlays above the preview).
    IconTile,
    /// A drag ghost's body.
    Ghost,
    /// A preview frame around an image (the icon library preview).
    Preview,
    /// A square connection/status dot. `tone` is semantic state supplied by
    /// the caller; like a swatch it is content, not a skin look value.
    StatusDot(Color),
    /// The persistence banner: warning-surface fill and a leading severity
    /// edge.
    Banner(Color),
    /// A warning or danger callout panel (Settings reset/remove warnings).
    Callout(BadgeStatus),
    /// One navigation-rail item; `ChipState::selected` adds the selected
    /// leading edge.
    NavItem,
}

/// A chip's state: what its look may follow.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent visual states of one box"
)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChipState {
    pub enabled: bool,
    pub selected: bool,
    pub focused: bool,
    pub hovered: bool,
    pub invalid: bool,
    /// A field-like chip is actively capturing input.
    pub active: bool,
}

impl Default for ChipState {
    fn default() -> Self {
        Self {
            enabled: true,
            selected: false,
            focused: false,
            hovered: false,
            invalid: false,
            active: false,
        }
    }
}

/// The Control Desk cover's bounded progress bar.
#[derive(Clone, Debug, PartialEq)]
pub struct ProgressMarkerStyle {
    pub track: Decoration,
    pub fill: Decoration,
    pub width: f32,
    pub height: f32,
    pub error_size: f32,
}

/// A chip's look: the box decoration, its content inset, optional fixed
/// dimensions and the ink its text takes.
#[derive(Clone, Debug, PartialEq)]
pub struct ChipStyle {
    pub decoration: Decoration,
    pub padding: Padding,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub ink: Color,
}

impl ChipStyle {
    /// A chip of `decoration` with no inset, its natural height and `ink`.
    #[must_use]
    pub fn plain(decoration: Decoration, ink: Color) -> Self {
        Self {
            decoration,
            padding: Padding::ZERO,
            width: None,
            height: None,
            ink,
        }
    }

    /// Makes the chip a skin-owned square, independent of its empty content.
    #[must_use]
    pub fn fixed_size(mut self, size: f32) -> Self {
        self.width = Some(size);
        self.height = Some(size);
        self
    }

    /// Gives natural-size chip content the skin-owned inset supplied by its
    /// style family.
    #[must_use]
    pub fn padding(mut self, padding: Padding) -> Self {
        self.padding = padding;
        self
    }
}

/// A hairline rule (`OmDivider`); a tab divider or a quiet field's
/// underline is the same style as a [`Decoration`] edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DividerStyle {
    pub thickness: f32,
    pub color: Color,
}

/// The keycap composite: the gap between caps and joiners, and the
/// joiner's ink.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeycapStyle {
    pub gap: f32,
    pub joiner_ink: Color,
}

/// `OmKeyValueList`'s spacing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyValueListStyle {
    /// Between the key and the value column.
    pub column_gap: f32,
    /// Between rows.
    pub row_gap: f32,
}

/// The schema form's grid (`fields::view`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FieldsLayout {
    /// Between the two columns (`columnSpacing: 20`), not scaled.
    pub column_gap: f32,
    /// The section header row (`height: 20`).
    pub header_height: f32,
    /// Between a section's rows: `spacing: dense ? 5 : 8` …
    pub row_gap: f32,
    pub row_gap_dense: f32,
    /// … and `rowSpacing` in a two-column grid.
    pub row_gap_two_columns: f32,
    /// Control-editor-only vertical geometry.
    pub editor_label_gap: f32,
    pub editor_section_gap: f32,
    pub editor_rule_heading_gap: f32,
    pub editor_heading_field_gap: f32,
    pub editor_header_body_gap: f32,
    pub editor_panel_padding: f32,
    pub editor_footer_padding: f32,
    pub editor_scrollbar_width: f32,
    pub editor_tooltip_width: f32,
    pub editor_preview_gap: f32,
    pub editor_key_preview_size: f32,
    pub editor_dial_preview_width: f32,
    pub editor_dial_preview_height: f32,
}

/// `OmEmptyState`'s geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EmptyStateStyle {
    pub padding: f32,
    /// Between the glyph, title, description, hints and actions.
    pub gap: f32,
    pub glyph_pixels: u32,
    /// The description's maximum width.
    pub description_width: f32,
    /// Between a hint's keys and its label.
    pub hint_gap: f32,
    /// Between hint rows.
    pub hint_row_gap: f32,
    /// Above the hint list and the action row.
    pub group_top: f32,
    /// Between actions.
    pub action_gap: f32,
}

/// The shared primitives' style functions.
pub trait CoreStyle {
    /// `OmButton` (the worked example).
    fn button(&self, skin: &Skin, state: ButtonState) -> ButtonStyle;

    /// The focus ring around `target` (one specification).
    fn focus_ring(&self, skin: &Skin, target: RingTarget) -> RingStyle;

    /// The dimming layer under a dialogue or the drawer.
    fn scrim(&self, skin: &Skin, kind: ScrimKind) -> ScrimStyle;

    /// The window background.
    fn window_surface(&self, skin: &Skin) -> SurfaceStyle;

    /// The window frame's stroke; a zero width draws
    /// no frame.
    fn window_frame(&self, skin: &Skin) -> Stroke;

    /// A chip of `kind` in `state`.
    fn chip(&self, skin: &Skin, kind: ChipKind, state: ChipState) -> ChipStyle;

    /// The hairline divider.
    fn divider(&self, skin: &Skin) -> DividerStyle;

    /// The keycap composite's spacing and joiner.
    fn keycap(&self, skin: &Skin) -> KeycapStyle;

    /// `OmKeyValueList`'s spacing; `dense` rows sit closer.
    fn key_value_list(&self, skin: &Skin, dense: bool) -> KeyValueListStyle;

    /// `OmEmptyState`'s geometry.
    fn empty_state(&self, skin: &Skin) -> EmptyStateStyle;

    /// The Control Desk cover's bounded progress marker.
    fn progress_marker(&self, skin: &Skin) -> ProgressMarkerStyle;

    /// The schema form's grid geometry.
    fn fields_layout(&self, skin: &Skin) -> FieldsLayout;
}
