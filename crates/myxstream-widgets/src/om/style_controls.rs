//! [`ControlStyle`]: the style functions of Om controls: tabs, switch and
//! switch row, checkbox and radio, slider, select, menu row and the popup
//! surface.
//!
//! The product skin's values are in its `om/<skin>_controls.rs`, the test
//! skin's in `om/test_skin_controls.rs`. See [`crate::style`] for the rules.
//!
//! Two limits every skin keeps, because they are semantics, not look:
//!
//! - **A mark's class.** A [`Mark::Glyph`] is drawn as an `OmText`, a text
//!   node in the semantic tree (the `✓`/`▾` marks are `Text` items); a
//!   [`Mark::Square`], [`Mark::Dot`] or [`Mark::Icon`] is a draw-only leaf.
//!   A skin may change a glyph's size or a shape's form, never turn a glyph
//!   into a shape or back, or the tree changes.
//! - **Geometry that is behaviour.** Placement (popup margins, gap, height
//!   cap), the menu's row heights and list padding (they set the popup's
//!   requested height, pinned by the captured `keyIconMenu` placement), the
//!   select's caption offset and 160 px floor (Tier A vectors), the
//!   slider's 200 × 28 px box, readout width and gap, mapping knob width
//!   and drag threshold stay frozen constants in the widgets; they are not
//!   style values.

use iced::border::Radius;
use iced::font::Weight;
use iced::{Color, Padding, Shadow, Size};

use super::tabs::TabsVariant;
use crate::style::{Decoration, HoverPaint, Mark, RingStyle, Stroke};
use crate::text::TextRole;
use crate::theme::Skin;

/// `OmTabs`' semantic state. `app` and `compact` are separate: the height
/// takes `compact` first, the label size reads only `app`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TabsState {
    pub variant: TabsVariant,
    pub app: bool,
    pub compact: bool,
    /// Focused and the ring policy shows focus (`focused && ring_visible`).
    pub shows_focus: bool,
}

/// `OmTabs`' look.
#[derive(Clone, Debug, PartialEq)]
pub struct TabsStyle {
    /// The strip's height (`rowHeight`).
    pub height: f32,
    /// The strip's frame: its fill and edge, drawn under the
    /// tabs. The focus edge comes from
    /// [`CoreStyle::focus_ring`](crate::style::CoreStyle::focus_ring)
    /// (`RingTarget::Tab`).
    pub frame: Decoration,
    /// Ring drawn around the keyboard-focused segment when a tab list uses
    /// a segment cursor independent of its selected value.
    pub segment_ring: RingStyle,
    /// The row's inset inside the frame (1 when joined, else 0).
    pub frame_inset: f32,
    /// Between tabs (`spacing`).
    pub gap: f32,
    /// The current tab.
    pub current: TabStyle,
    /// Every other tab.
    pub other: TabStyle,
    /// A tab that cannot be chosen (`TabItem::disabled`): its
    /// fill does not answer hover.
    pub disabled: TabStyle,
    /// The rule between joined tabs, drawn as the right edge
    /// of every tab but the last, inside the tab, so the tab keeps its
    /// width.
    pub divider: Option<Stroke>,
    /// A tab's content insets (10 px at the start, and `ceil(label.x +
    /// contentWidth) + 10` for the width).
    pub cell_padding: Padding,
    /// Between the ordinal and the label (`10 + ordinal + 8`).
    pub ordinal_gap: f32,
    /// The ordinal's and label's role and leading.
    pub caption_role: TextRole,
    pub leading: f32,
}

/// One tab's look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabStyle {
    /// The tab fill at rest and hovered, and its tween.
    pub fill: HoverPaint,
    /// The tab's own edge; `None` draws no border.
    pub edge: Option<Stroke>,
    pub radius: Radius,
    /// The label's ink.
    pub ink: Color,
    /// The ordinal's ink.
    pub ordinal_ink: Color,
    /// The label's weight.
    pub weight: Weight,
}

/// `OmSwitch`'s semantic state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SwitchState {
    pub checked: bool,
    /// The processor-header size.
    pub small: bool,
    pub shows_focus: bool,
}

/// `OmSwitch`'s look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwitchStyle {
    /// The track's size.
    pub track: Size,
    /// The thumb's side.
    pub thumb: f32,
    /// The thumb's gap to the track's ends.
    pub inset: f32,
    pub track_radius: Radius,
    pub thumb_radius: Radius,
    /// The track fill.
    pub track_fill: Color,
    /// The thumb fill.
    pub thumb_color: Color,
    /// The track edge; focus from `RingTarget::Switch`.
    pub edge: Option<Stroke>,
    /// The track colour's tween and the thumb's.
    pub track_ms: u64,
    pub thumb_ms: u64,
}

/// `OmSwitchRow`'s look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwitchRowStyle {
    /// Around the body and the switch (24 px of height, 16 px at each side).
    pub padding: Padding,
    /// Between the body and the switch (14 px).
    pub body_gap: f32,
    /// Between the title and the description (2 px).
    pub title_gap: f32,
    /// The row's fill.
    pub fill: Color,
    /// The row's edge; accent while the switch shows focus.
    pub edge: Stroke,
    pub radius: Radius,
    /// The title and description.
    pub title_ink: Color,
    pub title_weight: Weight,
    pub description_ink: Color,
    pub description_role: TextRole,
}

/// Which square control a [`ToggleState`] describes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ToggleKind {
    #[default]
    Checkbox,
    Radio,
}

/// `OmCheckbox`'s or `OmRadio`'s semantic state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ToggleState {
    pub kind: ToggleKind,
    pub checked: bool,
    pub enabled: bool,
    pub shows_focus: bool,
}

/// `OmCheckbox`'s and `OmRadio`'s look.
#[derive(Clone, Debug, PartialEq)]
pub struct ToggleStyle {
    /// The box's side (16 px).
    pub box_size: f32,
    pub radius: Radius,
    /// The box fill at rest and hovered; no tween.
    pub fill: HoverPaint,
    /// The box edge.
    pub edge: Stroke,
    /// The mark centred on the box (checkbox: `✓` at 14 px; radio: an 8 px
    /// square); `None` draws nothing.
    pub mark: Option<Mark>,
    pub mark_ink: Color,
    /// Between the box and the label.
    pub label_gap: f32,
    /// The item opacity.
    pub opacity: f32,
    /// The focus ring, when focus shows (`RingTarget::Box`).
    pub ring: Option<RingStyle>,
}

/// `OmSlider`'s look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SliderStyle {
    /// The groove (`height: 4`, `color: borderStrong`).
    pub track_thickness: f32,
    pub track_radius: Radius,
    pub track_color: Color,
    /// A fill from the lane's start to the knob's centre (the product skin
    /// draws none).
    pub filled: Option<Color>,
    /// The knob as drawn, centred on the frozen 16 px
    /// `MAPPING_KNOB` position (`slider.rs`). The value mapping and the hit
    /// area never depend on it.
    pub knob: Size,
    pub knob_radius: Radius,
    /// Body ink at rest, heading ink hovered or dragged.
    pub knob_fill: HoverPaint,
    /// The standard control focus ring around the complete slider. This is
    /// deliberately stronger than a faint knob edge.
    pub ring: Option<RingStyle>,
}

/// `OmSelect`'s semantic state.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the control's visual states are independent"
)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SelectState {
    /// The menu is open.
    pub open: bool,
    pub shows_focus: bool,
    pub invalid: bool,
    pub enabled: bool,
    /// The 14 px workbench scale.
    pub app: bool,
    /// The 28 px dense trigger.
    pub dense: bool,
}

/// `OmSelect`'s look.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectStyle {
    /// The trigger's height (`triggerHeight`).
    pub height: f32,
    /// The trigger's fill (hover, open or focus shown) and edge (red when
    /// invalid).
    pub trigger: Decoration,
    /// The side insets (12 at the workbench scale, else 10).
    pub inset: f32,
    /// The icon cell's width and its gap to the caption.
    pub icon_width: f32,
    pub icon_gap: f32,
    /// Between the caption and the chevron (8 px).
    pub chevron_gap: f32,
    /// The disclosure mark (`▾` at 12 px).
    pub chevron: Mark,
    pub chevron_ink: Color,
    /// The caption's role and ink.
    pub caption_role: TextRole,
    pub caption_ink: Color,
    /// The error line: its height (text plus 16 px), its
    /// gap below the trigger, role and ink.
    pub error_height: f32,
    pub error_gap: f32,
    pub error_role: TextRole,
    pub error_ink: Color,
    /// The item opacity.
    pub opacity: f32,
    /// The standard control focus ring around the trigger.
    pub ring: Option<RingStyle>,
}

/// One `OmMenuItem` row's semantic state.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the control's visual states are independent"
)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MenuItemState {
    /// Selected or checked: the row shows its mark.
    pub marked: bool,
    pub keyboard_current: bool,
    pub destructive: bool,
    pub enabled: bool,
}

/// One `OmMenuItem` row's look.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuItemStyle {
    /// The row fill at rest and hovered; no tween.
    pub fill: HoverPaint,
    pub radius: Radius,
    /// The mark a marked row shows (`✓`).
    pub mark: Mark,
    pub mark_ink: Color,
    /// The mark's left inset.
    pub mark_inset: f32,
    /// The mark's and icon's cell width.
    pub cell_width: f32,
    /// Between the mark and the icon.
    pub icon_gap: f32,
    /// Around the text column (6 px at the start, 8 px at the end).
    pub text_padding: Padding,
    /// Bare menu ground above and below a section divider, so a highlighted
    /// row never touches the rule.
    pub divider_gap: f32,
    /// The label's ink.
    pub ink: Color,
    /// The description's role and ink.
    pub description_role: TextRole,
    pub description_ink: Color,
    /// The item opacity.
    pub opacity: f32,
}

/// The preview cell of a menu whose rows carry rendered previews: it
/// replaces the icon cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuPreviewStyle {
    /// The box a preview is contained in, aspect kept, never above 1:1.
    pub cell: Size,
    /// A preview row's height, replacing the 30/34 px text rows.
    pub row_height: f32,
    pub radius: Radius,
    /// The hairline that stands a dark face off the menu ground.
    pub edge: Stroke,
    /// A placeholder cell's fill while its raster is absent.
    pub placeholder: Color,
}

/// `OmPopupSurface`'s look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PopupSurfaceStyle {
    /// The frame's fill and edge.
    pub fill: Color,
    pub edge: Stroke,
    pub radius: Radius,
    pub shadow: Option<Shadow>,
    /// The content's inset inside the frame (1 px).
    pub inset: f32,
}

/// The Om controls' style functions.
pub trait ControlStyle {
    /// `OmTabs`.
    fn tabs(&self, skin: &Skin, state: TabsState) -> TabsStyle;

    /// `OmSwitch`.
    fn switch(&self, skin: &Skin, state: SwitchState) -> SwitchStyle;

    /// `OmSwitchRow`'s box around its switch; `shows_focus` is the
    /// switch's.
    fn switch_row(&self, skin: &Skin, shows_focus: bool) -> SwitchRowStyle;

    /// `OmCheckbox` and `OmRadio`.
    fn toggle(&self, skin: &Skin, state: ToggleState) -> ToggleStyle;

    /// `OmSlider`.
    fn slider(&self, skin: &Skin, shows_focus: bool) -> SliderStyle;

    /// `OmSelect`'s trigger, error line and tooltip.
    fn select(&self, skin: &Skin, state: SelectState) -> SelectStyle;

    /// One `OmMenu` row.
    fn menu_item(&self, skin: &Skin, state: MenuItemState) -> MenuItemStyle;

    /// The preview cell of an `OmMenu` whose rows carry previews.
    fn menu_preview(&self, skin: &Skin) -> MenuPreviewStyle;

    /// The popup surface menus and selects open in.
    fn popup_surface(&self, skin: &Skin) -> PopupSurfaceStyle;
}
