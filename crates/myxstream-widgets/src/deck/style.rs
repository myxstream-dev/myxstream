//! [`DeckStyle`]: the style functions of the deck widgets.
//! The product skin's values are in `deck/<skin>_style.rs`,
//! the test skin's in `deck/test_skin_style.rs`. See [`crate::style`] for
//! the rules.
//!
//! **Key faces mirror the device**: a deckd face, a key's
//! glyph and title, and every neighbour page face the carousel composes
//! ([`compose_page`](super::carousel::compose::compose_page)) are drawn from
//! the deck render tokens exactly as the hardware shows them. Only what
//! surrounds them is the skin's: the one slot outline (resting or current)
//! and the drag washes, the strip's zone markers, the rails' and lists' rows, the
//! drag ghost, the carousel's frame, pager chips and New page slot, and the
//! carousel's motion ([`Skin::motion`]).
//!
//! # Layout or look, per constant
//!
//! Fixed layout values stay in the widget with a reason in the metrics list.
//! The look comes from this trait or a token.
//!
//! | Value | Kind | Where |
//! |---|---|---|
//! | `KEY_SIZE` 96, `KEY_SIZE_COMPACT` 56, the 8 px key column inset | layout | `key.rs` |
//! | key tile: resting fill, 3 px meter, "+" ink | device mirror (frozen) | [`key::tile`](super::key::tile), shared with `compose.rs` |
//! | slot outline: 2 px, the skin's deck frame at rest (`border_strong` toned to 3:1 against the chassis), the chassis ink when current, outside the face, at the key radius; the side planes' 1 px | look | [`DeckStyle::key_tile`] `frame`, `current`, `plane_width` |
//! | drag washes: candidate `state_fill_hover`, hot `state_fill_selected` | look | `key_tile` `drop_candidate_fill`, `drop_hot_fill` |
//! | dashed outline `[4, 4]`, 1 px (the New page slot only) | look | [`DeckStyle::dashed_outline`] ([`DashStyle`]); the quad algorithm stays in `dashed.rs` |
//! | strip 800 × 100 aspect, `LABEL_HEIGHT` 18, `LABEL_GAP` 6, zone split | layout | `strip.rs` |
//! | strip display fill, resting fallback and label inks | device mirror (frozen) | [`strip::device`](super::strip::device), shared with `compose.rs` |
//! | touch panel outline and dividers (the key's frame), a current segment's run, the drag washes | look | [`DeckStyle::strip_zone`] |
//! | `RAIL_WIDTH` 52, `TAB_LENGTH` 199, `ROW_SPACING` 10 | layout | `rail.rs` |
//! | rail ground, hairline and rules, label ink per hover, count ink, ring | look | [`DeckStyle::rail`], [`DeckStyle::rail_tab`] |
//! | state rail widths, paddings, row inset, 30 px minimum | layout | `state_rail.rs` |
//! | state row fills, focus edge, the "active" word's size and ink (the word is copy), rail divider | look | [`DeckStyle::state_rail`], [`DeckStyle::state_row`] |
//! | gesture rows 44/36 px, header, insets, column gap | layout | `gesture_list.rs` |
//! | gesture row fills, focus edge, rule strokes (their 1 px room is layout, `RULE`), "›" mark, unselectable opacity | look | [`DeckStyle::gesture_list`], [`DeckStyle::gesture_row`] (`alpha.disabled`) |
//! | `ROW_HEIGHT` 28, indents 0/16/32, caret/glyph/meta boxes | layout | `action_tree.rs` |
//! | tree row fills, group rule, focus ring | look | [`DeckStyle::tree_row`] |
//! | ghost tiles 64 × 64 and 80 × 40 | layout | `ghost.rs` |
//! | ghost body fill and 2 px edge, opacity, glyph size, gap, badge inset | look | [`DeckStyle::ghost`] (`alpha.drag_ghost`) |
//! | carousel projection, `FRAME_PADDING` 14, `PAGER_GAP` 12, `PAGER_HEIGHT` 26, `CELL` 26, `CELL_GAP` 4, `COUNT_SPACER` 6, `NUDGE_DISTANCE` 24, `HOLD_DWELL_MS` 500, warp constants | layout / behaviour | `carousel/` |
//! | carousel frame fill and edge, hold accent, slot focus ring | look | [`DeckStyle::carousel_frame`] |
//! | neighbour opacity | look | `alpha.carousel_neighbour` |
//! | pager chip fills, edge, ink, emphasis, ring | look | [`DeckStyle::pager_chip`] |
//! | New page slot ground and dashed frame | look | [`DeckStyle::new_page_slot`] |
//! | move 280 ms, nudge 160 ms, hold accent 120 ms, `cubic-bezier(0.2, 0, 0, 1)` | look (motion) | [`Skin::motion`] |

use iced::font::Weight;
use iced::{Color, Padding};

use super::ghost::GhostKind;
use crate::om::control::{Decoration, paint_decoration};
use crate::style::{HoverPaint, Mark, RingStyle, Stroke};
use crate::theme::Skin;

/// A dashed stroke along a box's inside edge: `on` px drawn, `off` px
/// skipped, `width` px thick, in `color`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DashStyle {
    pub on: f32,
    pub off: f32,
    pub width: f32,
    pub color: Color,
}

impl DashStyle {
    /// The same pattern in another colour (an outline's user picks it).
    #[must_use]
    pub const fn with_color(self, color: Color) -> Self {
        Self { color, ..self }
    }
}

/// The skinnable decorations around a key tile: one solid outline, the resting `frame` or the
/// `current` slot's, drawn outside the face, plus the two drag washes. The
/// tile itself (resting fill, the meter, the "+") mirrors the device and is
/// [`key::tile`](super::key::tile)'s, shared with the composed faces.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyTileStyle {
    /// Every slot's resting outline, assigned or empty.
    pub frame: Stroke,
    /// The current slot's outline: the frame's stroke in another colour.
    pub current: Stroke,
    /// A projected side plane's outline width: a constant screen-space
    /// stroke, thinner than [`Self::frame`] on its foreshortened keys.
    pub plane_width: f32,
    /// An empty, compatible key's wash during a drag.
    pub drop_candidate_fill: Color,
    /// The wash of the key a drag may drop on (it also wears `current`).
    pub drop_hot_fill: Color,
    /// A moving drag source's opacity. Copy sources remain opaque.
    pub source_opacity: f32,
}

/// What a dial zone's decorations depend on.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StripZoneState {
    /// The zone is the current slot.
    pub current: bool,
    /// A drag is over the zone and may drop on it.
    pub hot: bool,
}

/// One touch segment's look: the panel's outline
/// and dividers are the key's `frame`; a current or hot segment's own run of
/// them is `current`; the drag washes are the key's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StripZoneStyle {
    /// The panel outline and the dividers.
    pub frame: Stroke,
    /// The current (or hot) segment's run of the panel outline, which lies
    /// on the chassis and so wears the key slots' current stroke.
    pub current: Stroke,
    /// The current (or hot) segment's dividers, which lie inside the display
    /// and so wear the display's ink.
    pub current_divider: Color,
    /// The wash under the zone: the hot fill, else transparent.
    pub wash: Color,
    /// An empty, compatible zone's wash during a drag.
    pub drop_candidate_fill: Color,
    /// A moving drag source's opacity. Copy sources remain opaque.
    pub source_opacity: f32,
}

/// The closed actions rail.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RailStyle {
    pub ground: Color,
    /// The left hairline.
    pub edge: Stroke,
    /// The rule under each tab.
    pub rule: Stroke,
}

/// One rail tab.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RailTabStyle {
    pub label_ink: HoverPaint,
    pub count_ink: Color,
    pub ring: RingStyle,
}

/// The key editor's state rail.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StateRailStyle {
    /// The rail's right hairline.
    pub divider: Stroke,
}

/// What a state row's look depends on.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StateRowState {
    /// The state being edited, on the Appearance tab.
    pub chosen: bool,
    /// The Appearance tab (rows choose); the Action tab's rows are inert.
    pub choosable: bool,
    /// The list has focus and the ring policy shows it.
    pub shows_focus: bool,
}

/// One state row.
#[derive(Clone, Debug, PartialEq)]
pub struct StateRowStyle {
    /// The row's fill (following the pointer) and its focus edge.
    pub decoration: Decoration,
    pub index_ink: Color,
    pub name_ink: Color,
    pub when_ink: Color,
    /// The "active" marker's pixel size and ink (its word is copy, not the
    /// skin's).
    pub active_pixels: u32,
    pub active_ink: Color,
    /// The width of a row's state thumbnail; its height follows the key's
    /// aspect.
    pub thumbnail: f32,
}

/// The gesture list's own rules.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GestureListStyle {
    /// The sheet's closing rule under the rows.
    pub rule: Stroke,
}

/// What a gesture row's look depends on.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the row's visual states are independent"
)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GestureRowState {
    pub chosen: bool,
    pub selectable: bool,
    /// The rows have focus and the ring policy shows it.
    pub shows_focus: bool,
    /// No action to name: "Add action…" or the reason it is unavailable.
    pub quiet: bool,
}

/// One gesture row.
#[derive(Clone, Debug, PartialEq)]
pub struct GestureRowStyle {
    pub decoration: Decoration,
    /// The rule along the row's top.
    pub rule: Stroke,
    pub label_ink: Color,
    pub action_ink: Color,
    pub meta_ink: Color,
    /// The chosen row's marker.
    pub marker: Mark,
    pub marker_ink: Color,
    pub marker_weight: Weight,
    /// The row's opacity (an unselectable row is dimmed).
    pub opacity: f32,
}

/// What an action tree row's look depends on.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the row's visual states are independent"
)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TreeRowState {
    pub selected: bool,
    pub hovered: bool,
    pub shows_focus: bool,
    /// A plugin group (it carries the bottom rule).
    pub group: bool,
}

/// One action tree row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreeRowStyle {
    pub fill: Color,
    /// The rule along a group row's bottom.
    pub group_rule: Option<Stroke>,
    pub ring: RingStyle,
    /// The line a drag shows where a dropped row or action would land.
    pub insertion: Stroke,
}

/// The mark a container tray drag shows where the action will land:
/// a bar along the face's height, with a round head
/// on its top end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InsertionMarkStyle {
    /// The bar's width; its ends are rounded.
    pub width: f32,
    /// How far the bar reaches past the face's top and its bottom.
    pub overhang: f32,
    /// The head's diameter, centred on the bar's top end.
    pub head: f32,
    pub color: Color,
}

/// The drag ghost's tile.
#[derive(Clone, Debug, PartialEq)]
pub struct GhostStyle {
    /// The tile's body, already faded by `opacity`.
    pub body: Decoration,
    /// The ghost's opacity, through its texts.
    pub opacity: f32,
    pub glyph_pixels: u32,
    /// Between the glyph and the label.
    pub gap: f32,
    /// The copy badge's inset from the tile's top-right corner.
    pub badge_inset: Padding,
    /// The status badge's theme-dependent edge.
    pub badge_edge: Stroke,
    /// The status badge mark's vector stroke.
    pub badge_mark_width: f32,
    pub glyph_ink: Color,
    pub label_ink: Color,
    pub badge_ink: Color,
}

/// A carousel page's frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CarouselFrameStyle {
    /// The page's ground (the live face's and the slot's).
    pub fill: Color,
    /// The frame edge's width, at rest and fully accented by a hold.
    pub edge_width: f32,
    pub edge: Color,
    pub hold_edge: Color,
    /// The current New page slot's focus frame.
    pub slot_ring: RingStyle,
    /// The side planes' page identifiers' opacity at rest: subordinate to
    /// the front identifier, and readable against the page.
    pub side_identifier_alpha: f32,
    /// The page identifiers draw the heavier weight (a light skin: small,
    /// turned dark glyphs lose coverage on a light page).
    pub identifier_bold: bool,
}

/// What a pager chip's look depends on.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent PagerCell properties the look reads"
)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PagerChipState {
    pub selected: bool,
    /// An end arrow with no page that way is not available.
    pub available: bool,
    /// The `[+]` cell is boxed.
    pub boxed: bool,
    pub shows_focus: bool,
}

/// One pager cell.
#[derive(Clone, Debug, PartialEq)]
pub struct PagerChipStyle {
    pub decoration: Decoration,
    pub ink: Color,
    pub weight: Weight,
    pub ring: RingStyle,
}

/// The New page slot's plane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NewPageSlotStyle {
    pub ground: Color,
    pub frame: DashStyle,
}

/// The physical device drawing used by Control Desk set-up. The chassis is
/// deliberately theme-independent; keys, strips, windows and their ink come
/// from [`DeviceFaceColors`](crate::deck::DeviceFaceColors), never from the
/// desktop theme. Edge, shade, shadow and ripple stay
/// skin roles: they sit on or outside the chassis edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeroStyle {
    pub chassis: Color,
    pub chassis_edge: Color,
    pub carousel_shade: Color,
    pub carousel_shadow: Color,
    pub ripple: Color,
    pub chassis_radius: f32,
    pub chassis_edge_width: f32,
    pub carousel_edge_width: f32,
    /// Every slot outline's radius at its inner edge: keys, the touch
    /// panel's far ends and the Neo window.
    pub key_radius: f32,
    pub ripple_width: f32,
}

/// Semantic presentation used by the set-up transition veil and failure box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SetupStyle {
    pub veil: Color,
    pub error_edge: Stroke,
    pub error_padding: f32,
    pub step_mark_width: f32,
    pub step_height: f32,
}

impl SetupStyle {
    /// The skinned cross-fade veil at the screen-owned visible fraction.
    #[must_use]
    pub fn veil_container(self, visible: f32) -> iced::widget::container::Style {
        iced::widget::container::Style {
            background: Some(iced::Background::Color(Color {
                a: 1.0 - visible.clamp(0.0, 1.0),
                ..self.veil
            })),
            ..iced::widget::container::Style::default()
        }
    }

    /// The skinned failure-box edge.
    #[must_use]
    pub fn error_container(self) -> iced::widget::container::Style {
        iced::widget::container::Style {
            border: iced::Border {
                color: self.error_edge.color,
                width: self.error_edge.width,
                ..iced::Border::default()
            },
            ..iced::widget::container::Style::default()
        }
    }
}

/// The style functions of the deck widgets.
pub trait DeckStyle {
    /// The drawn physical-device body for this desktop theme.
    fn device_chassis(&self, tokens: &myxstream_core::skin::Tokens) -> myxstream_core::skin::Color;

    /// The animated physical-deck hero used by the first-run chooser.
    fn hero(&self, skin: &Skin) -> HeroStyle;

    /// Set-up flow chrome kept out of widget code.
    fn setup(&self, skin: &Skin) -> SetupStyle;

    /// `XDashedOutline`, in its default
    /// colour; a user picks its own with [`DashStyle::with_color`].
    fn dashed_outline(&self, skin: &Skin) -> DashStyle;

    /// `XInsertionMark`: where a container tray drag will insert.
    fn insertion_mark(&self, skin: &Skin) -> InsertionMarkStyle;

    /// Maximum width for the shared tray caption column.
    fn tray_caption_width_cap(&self, tile_width: f32) -> f32;

    /// A key tile's skinnable decorations.
    fn key_tile(&self, skin: &Skin) -> KeyTileStyle;

    /// One dial zone.
    fn strip_zone(&self, skin: &Skin, state: StripZoneState) -> StripZoneStyle;

    /// The actions rail.
    fn rail(&self, skin: &Skin) -> RailStyle;

    /// One rail tab.
    fn rail_tab(&self, skin: &Skin) -> RailTabStyle;

    /// The state rail.
    fn state_rail(&self, skin: &Skin) -> StateRailStyle;

    /// One state row.
    fn state_row(&self, skin: &Skin, state: StateRowState) -> StateRowStyle;

    /// The gesture list.
    fn gesture_list(&self, skin: &Skin) -> GestureListStyle;

    /// One gesture row.
    fn gesture_row(&self, skin: &Skin, state: GestureRowState) -> GestureRowStyle;

    /// One action tree row.
    fn tree_row(&self, skin: &Skin, state: TreeRowState) -> TreeRowStyle;

    /// The drag ghost's tile of `kind`.
    fn ghost(&self, skin: &Skin, kind: GhostKind) -> GhostStyle;

    /// A carousel page's frame.
    fn carousel_frame(&self, skin: &Skin) -> CarouselFrameStyle;

    /// One pager cell.
    fn pager_chip(&self, skin: &Skin, state: PagerChipState) -> PagerChipStyle;

    /// The New page slot.
    fn new_page_slot(&self, skin: &Skin) -> NewPageSlotStyle;
}

/// A face's inset inside its tile (`keyRenderedPreview`, `anchors.margins:
/// 1`): the slot outline's inner edge lies here.
pub(crate) const FACE_INSET: f32 = 1.0;

/// The slot outline around a tile at `bounds`:
/// a quad whose inside `stroke` has its inner edge on the face's edge
/// ([`FACE_INSET`] inside the tile), so no face pixel is covered, and
/// whose inner corner radius is `radius`. Returns the quad and its
/// decoration.
#[must_use]
pub(crate) fn outline_quad(
    bounds: iced::Rectangle,
    stroke: Stroke,
    radius: f32,
) -> (iced::Rectangle, Decoration) {
    (
        bounds.expand(stroke.width - FACE_INSET),
        Decoration::empty(crate::om::control::Target::Whole)
            .border(stroke.width, stroke.color)
            .radius(radius + stroke.width),
    )
}

/// How far a slot outline of `width` reaches outside its tile, plus the
/// whole pixel a renderer clip may lose when it snaps a fractional edge
/// inwards: the outline's layers are the tile grown by this, so a skin's
/// wider stroke is never clipped.
#[must_use]
pub(crate) fn outline_spill(width: f32) -> f32 {
    (width - FACE_INSET).max(0.0) + 1.0
}

/// The same outline as a centred canvas stroke of `width`: the rectangle
/// and corner radius of its centre line (the set-up hero and the landing
/// morph stroke paths).
#[must_use]
pub(crate) fn outline_centre(
    bounds: iced::Rectangle,
    width: f32,
    radius: f32,
) -> (iced::Rectangle, f32) {
    (
        bounds.expand(width / 2.0 - FACE_INSET),
        radius + width / 2.0,
    )
}

/// Paints a style function's [`Decoration`] over `bounds` at rest (no
/// pointer state), the deck's raw-quad sites.
pub(crate) fn paint(
    renderer: &mut iced::Renderer,
    bounds: iced::Rectangle,
    decoration: &Decoration,
) {
    let fill = decoration.fill.map(|paint| paint.color(false));
    paint_decoration(renderer, bounds, decoration, fill, 1.0);
}

/// Paints a style function's decoration with the whole result faded.
pub(crate) fn paint_opacity(
    renderer: &mut iced::Renderer,
    bounds: iced::Rectangle,
    decoration: &Decoration,
    opacity: f32,
) {
    let fill = decoration.fill.map(|paint| paint.color(false));
    paint_decoration(renderer, bounds, decoration, fill, opacity);
}

/// Paints `ring` around `bounds` (its outset grows or shrinks the box).
pub(crate) fn paint_ring(renderer: &mut iced::Renderer, bounds: iced::Rectangle, ring: &RingStyle) {
    paint(
        renderer,
        bounds,
        &Decoration::ring_styled(crate::om::control::Target::Whole, ring),
    );
}
