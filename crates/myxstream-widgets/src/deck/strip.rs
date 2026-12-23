//! `XTouchStrip`: the deck's touch display as one image plane split into
//! equal dial zones.
//!
//! The Stream Deck + shows one continuous 800×100 screen, not four dial
//! cards; each dial is an equal interaction zone over it, optionally
//! labelled "◌ Dial n" underneath. Other descriptors keep their native
//! aspect and zone count, and a deck without a touch screen has no strip at
//! all ([`StripGeometry::exists`]).
//!
//! The panel is outlined exactly as a key: one
//! rounded box in the skin's frame, the dividers between its segments the
//! same stroke, and the current segment's run of that outline (its top and
//! bottom, its far-end corner, the divider on each side) in the current
//! colour. Nothing else marks a segment, and the physical dials drawn
//! beneath a panel select the dial without carrying a selection mark.
//!
//! Like [`XDeckKey`](super::key::XDeckKey), the strip draws the app's
//! current slot and drag state and publishes [`StripEvent`]s; it owns only
//! the press or drag in flight.
//!
//! `widget` draws the strip and dispatches its input events.

mod widget;

use std::borrow::Cow;

use iced::widget::svg;
use iced::{Color, Element, Point, Rectangle, Size};
use myxstream_core::skin::{IconRef, IconSet};

use super::DeviceFaceColors;
use super::face::FaceImage;
use super::key::u32_f32;
use super::style::{StripZoneState, StripZoneStyle};
use crate::audio::support::{count_f32, round_ties_up_f32};
use crate::drag::DropTargetId;
use crate::focus::FocusId;
use crate::icons::IconProvider;
#[cfg(test)]
use crate::semantics::SemanticColor;
use crate::text::{Align, Elide, OmText, TextRole};
use crate::theme::Skin;
use widget::StripWidget;

/// `labelHeight: 18`.
pub const LABEL_HEIGHT: f32 = 18.0;
/// The gap between the display and the labels (`y: display.height + 6`).
pub const LABEL_GAP: f32 = 6.0;

/// The touch display as the device shows it (extended to the
/// strip): the display's fill and the resting
/// ink of the fallback lines and dial labels. They are frozen face values, drawn from the deck render tokens,
/// and the one source both the live [`XTouchStrip`] and the composed
/// neighbour faces ([`compose_page`](super::carousel::compose::compose_page))
/// read. The panel's outline, its dividers and the drag washes are the
/// skin's ([`DeckStyle::strip_zone`](crate::style::DeckStyle::strip_zone)).
pub(crate) mod device {
    use iced::Color;

    use crate::theme::Roles;

    /// A segment face's inset inside its zone: the face (`anchors.margins:
    /// 1`) plus tiny-skia's one-pixel bilinear
    /// footprint, so a face never reaches the panel outline's inner edge.
    pub(crate) const FACE_INSET: f32 = 2.0;

    /// `color: OmTheme.bgDeeper`.
    #[must_use]
    pub(crate) fn display_fill(roles: &Roles) -> Color {
        roles.bg_deeper
    }

    /// A zone's fallback line, `textSecondary`.
    #[must_use]
    pub(crate) fn fallback_ink(roles: &Roles) -> Color {
        roles.text_secondary
    }

    /// An unselected dial label, `textSecondary`.
    #[must_use]
    pub(crate) fn label_ink(roles: &Roles) -> Color {
        roles.text_secondary
    }
}

/// One dial zone's content.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ZoneSpec<'a> {
    /// `zoneOccupied`: a dial is assigned (a null slot is empty).
    pub occupied: bool,
    /// The fallback line (`slot.title`, else the first state's title):
    /// empty shows "+".
    pub title: Cow<'a, str>,
    /// The zone's rendered segment (`renderedPreviewUrl`), stretched.
    pub face: Option<&'a FaceImage>,
}

/// One Action Trigger tile's answer frame inside a dial, in the device's
/// own units.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TriggerTileFeedback {
    /// Left, press or right as 0, 1 or 2.
    pub slot: u8,
    /// The device's scale percentage around the tile centre (100 at rest).
    pub scale: u16,
    /// The device's horizontal displacement in device pixels.
    pub offset_x: i8,
}

// Half a pixel of sampling headroom keeps the rasterised displacement at
// the specified three logical pixels instead of rounding it back to two.
const TRIGGER_MIRROR_MINIMUM: f32 = 3.5;
/// The smallest change of the mirrored tile's side for a grow sample the
/// device draws at another size, so no drawn change rounds to nothing.
const TRIGGER_GROW_MINIMUM: f32 = 1.0;
/// A Trigger card's column centres, tile side and tile top, in device pixels
/// of its 200 × 100 segment.
const TRIGGER_COLUMN_CENTRES: [f32; 3] = [40.0, 100.0, 160.0];
const TRIGGER_TILE_SIDE: f32 = 40.0;
const TRIGGER_TILE_TOP: f32 = 18.0;
/// The column's 56 px caption box: the mirror moves the tile only
/// inside its own column.
const TRIGGER_COLUMN_WIDTH: f32 = 56.0;
/// Device pixels above and below the tile that the moving band covers: room
/// for the 1.12 grow, clear of the captions and status line at y = 74.
const TRIGGER_BAND_MARGIN: f32 = 6.0;

fn trigger_mirror_correction(offset_x: i8, native_width: f32, logical_width: f32) -> f32 {
    if offset_x == 0 {
        return 0.0;
    }
    let scaled = if native_width > 0.0 {
        f32::from(offset_x) * logical_width / native_width
    } else {
        0.0
    };
    scaled.signum() * scaled.abs().max(TRIGGER_MIRROR_MINIMUM)
}

/// The factor the mirror scales a Trigger tile by: the device's own rounded
/// tile side over its rest side, so a sample the device draws at rest size
/// draws at rest here too. A sample the device draws at another size
/// changes the mirrored side by at least [`TRIGGER_GROW_MINIMUM`].
fn trigger_mirror_scale(scale: u16, logical_tile: f32) -> f32 {
    // The renderer's rounding: side = (40 × clamp(scale, 80, 120) + 50) / 100.
    let side = (40 * u32::from(scale.clamp(80, 120)) + 50) / 100;
    let side = f32::from(u16::try_from(side).unwrap_or(40));
    let factor = side / TRIGGER_TILE_SIDE;
    if logical_tile <= 0.0 || (factor - 1.0).abs() < f32::EPSILON {
        return factor;
    }
    let change = logical_tile * (factor - 1.0);
    if change.abs() >= TRIGGER_GROW_MINIMUM {
        factor
    } else {
        1.0 + change.signum() * TRIGGER_GROW_MINIMUM / logical_tile
    }
}

/// The face's bounds drawn so that its Trigger tile in `slot` shows the
/// device's `feedback` frame: scaled around the tile centre, then moved.
fn trigger_feedback_bounds(
    face_bounds: Rectangle,
    native: (f32, f32),
    feedback: TriggerTileFeedback,
) -> Option<Rectangle> {
    let centre = *TRIGGER_COLUMN_CENTRES.get(usize::from(feedback.slot))?;
    if native.0 <= 0.0 || native.1 <= 0.0 {
        return None;
    }
    let (sx, sy) = (face_bounds.width / native.0, face_bounds.height / native.1);
    let factor = trigger_mirror_scale(feedback.scale, TRIGGER_TILE_SIDE * sx);
    let dx = trigger_mirror_correction(feedback.offset_x, native.0, face_bounds.width);
    let pivot = Point::new(
        face_bounds.x + centre * sx,
        face_bounds.y + (TRIGGER_TILE_TOP + TRIGGER_TILE_SIDE / 2.0) * sy,
    );
    Some(Rectangle::new(
        Point::new(
            pivot.x - (pivot.x - face_bounds.x) * factor + dx,
            pivot.y - (pivot.y - face_bounds.y) * factor,
        ),
        Size::new(face_bounds.width * factor, face_bounds.height * factor),
    ))
}

/// The band of the face a Trigger tile moves in: its own column, from just
/// above to just below the tile.
fn trigger_feedback_band(
    face_bounds: Rectangle,
    native: (f32, f32),
    slot: u8,
) -> Option<Rectangle> {
    let centre = *TRIGGER_COLUMN_CENTRES.get(usize::from(slot))?;
    if native.0 <= 0.0 || native.1 <= 0.0 {
        return None;
    }
    let (sx, sy) = (face_bounds.width / native.0, face_bounds.height / native.1);
    Rectangle::new(
        Point::new(
            face_bounds.x + (centre - TRIGGER_COLUMN_WIDTH / 2.0) * sx,
            face_bounds.y + (TRIGGER_TILE_TOP - TRIGGER_BAND_MARGIN) * sy,
        ),
        Size::new(
            TRIGGER_COLUMN_WIDTH * sx,
            (TRIGGER_TILE_SIDE + 2.0 * TRIGGER_BAND_MARGIN) * sy,
        ),
    )
    .intersection(&face_bounds)
}

/// What a strip gesture asks for; indices are 0-based dial numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StripEvent {
    /// The pointer entered a zone, or left every zone.
    Hovered(Option<usize>),
    /// `onTapped`: focus, select and activate the zone.
    Tapped(usize),
    /// Return, Enter or Space on the focused zone.
    Activated(usize),
    /// Contextual edit menu for one physical dial.
    ContextRequested {
        index: usize,
        anchor: Rectangle,
    },
    /// Touch-display background picker at a pointer or keyboard anchor.
    BackgroundRequested(Rectangle),
    /// Where the touch display lies in the window, published by a strip
    /// with a background stop whenever that changes, so an activation the
    /// host routes itself (assistive technology) can anchor the background
    /// picker there.
    DisplayPlaced(Rectangle),
    /// A plain arrow on the focused zone (`focusMoveRequested`).
    FocusMove {
        index: usize,
        horizontal: i32,
        vertical: i32,
    },
    /// Alt+←/→ reached the zone (the C1 fallback).
    PageRequested(i32),
    /// A drag of an assigned zone started; window-logical positions.
    DragStarted {
        index: usize,
        origin: Point,
        position: Point,
        copy: bool,
    },
    DragMoved {
        position: Point,
        copy: bool,
    },
    DragFinished,
}

/// The strip's geometry for one display width.
#[derive(Clone, Debug, PartialEq)]
pub struct StripGeometry {
    pub display: Rectangle,
    pub zones: Vec<Rectangle>,
    pub labels: Vec<Rectangle>,
    /// The whole strip: display, gap and labels.
    pub size: Size,
}

impl StripGeometry {
    /// Whether a descriptor has a strip (`visible`).
    #[must_use]
    pub const fn exists(native_width: u32, native_height: u32, zones: usize) -> bool {
        native_width > 0 && native_height > 0 && zones > 0
    }

    /// The geometry at `origin` for `zones` zones over `display_width`.
    #[must_use]
    pub fn new(
        origin: Point,
        display_width: f32,
        native_width: u32,
        native_height: u32,
        zones: usize,
    ) -> Self {
        let display_height = if native_width > 0 && native_height > 0 {
            // Preserve the native aspect ratio, with a one-pixel minimum height.
            round_ties_up_f32(display_width * u32_f32(native_height) / u32_f32(native_width))
                .max(1.0)
        } else {
            0.0
        };
        let display = Rectangle::new(origin, Size::new(display_width, display_height));
        let zone_width = display_width / count_f32(zones.max(1));
        let mut zone_boxes = Vec::with_capacity(zones);
        let mut labels = Vec::with_capacity(zones);
        for index in 0..zones {
            let start = round_ties_up_f32(count_f32(index) * zone_width);
            let end = if index + 1 == zones {
                display_width
            } else {
                round_ties_up_f32(count_f32(index + 1) * zone_width)
            };
            zone_boxes.push(Rectangle::new(
                Point::new(origin.x + start, origin.y),
                Size::new(end - start, display_height),
            ));
            labels.push(Rectangle::new(
                Point::new(
                    origin.x + count_f32(index) * zone_width,
                    origin.y + display_height + LABEL_GAP,
                ),
                Size::new(zone_width, LABEL_HEIGHT),
            ));
        }
        let height = display_height
            + if zones > 0 {
                LABEL_GAP + LABEL_HEIGHT
            } else {
                0.0
            };
        Self {
            display,
            zones: zone_boxes,
            labels,
            size: Size::new(display_width, height),
        }
    }
}

/// One descriptor's touch strip, built from the app's page state.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the strip's boolean states are independent"
)]
pub struct XTouchStrip<'a> {
    skin: &'a Skin,
    zones: Vec<ZoneSpec<'a>>,
    trigger_feedback: Vec<Option<TriggerTileFeedback>>,
    native: (u32, u32),
    display_width: f32,
    display_only: bool,
    display_visible: bool,
    device_fill: Option<Color>,
    device_faces: Option<DeviceFaceColors>,
    /// Physical dial hit boxes, relative to the display origin. When set,
    /// interaction decorations and semantics move from strip segments to
    /// these circles and the caption row is absent.
    dial_targets: Option<Vec<Rectangle>>,
    /// Knobs that join their touch segments as primary pointer targets.
    interactive_knobs: Vec<bool>,
    selected: Option<usize>,
    current: Option<usize>,
    captions: bool,
    roving: usize,
    focus: Option<FocusId>,
    zone_ids: Option<&'a dyn Fn(usize) -> FocusId>,
    focused: bool,
    background_focus: Option<FocusId>,
    background_focused: bool,
    interactive: bool,
    report_hover: bool,
    drag_enabled: bool,
    drop_candidates: Vec<bool>,
    drop_hot: Option<usize>,
    drag_source: Option<usize>,
    drop_prefix: Option<String>,
    exact_drop_target: Option<DropTargetId>,
    drop_kind: &'static str,
    object_name: Option<String>,
    display_glyph: Option<(svg::Handle, String, String)>,
    display_glyph_size: f32,
    zone_prefix: &'static str,
    copy: bool,
    affordances_alpha: f32,
    landing_wash: Option<Color>,
}

impl std::fmt::Debug for XTouchStrip<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("XTouchStrip")
            .field("zones", &self.zones.len())
            .field("native", &self.native)
            .field("selected", &self.selected)
            .field("roving", &self.roving)
            .finish_non_exhaustive()
    }
}

impl<'a> XTouchStrip<'a> {
    /// A strip of `zones` over a `native_width × native_height` touch
    /// display (the descriptor's `touchSize`), 426 px wide, not interactive.
    #[must_use]
    pub fn new(
        zones: Vec<ZoneSpec<'a>>,
        native_width: u32,
        native_height: u32,
        skin: &'a Skin,
    ) -> Self {
        Self {
            skin,
            zones,
            trigger_feedback: Vec::new(),
            native: (native_width, native_height),
            display_width: 426.0,
            display_only: false,
            display_visible: true,
            device_fill: None,
            device_faces: None,
            dial_targets: None,
            interactive_knobs: Vec::new(),
            selected: None,
            current: None,
            captions: true,
            roving: 0,
            focus: None,
            zone_ids: None,
            focused: false,
            background_focus: None,
            background_focused: false,
            interactive: false,
            report_hover: false,
            drag_enabled: true,
            drop_candidates: Vec::new(),
            drop_hot: None,
            drag_source: None,
            drop_prefix: None,
            exact_drop_target: None,
            drop_kind: "dial",
            object_name: None,
            display_glyph: None,
            display_glyph_size: skin.metrics().space(14.0),
            zone_prefix: "neighbourTouchZone_",
            copy: false,
            affordances_alpha: 1.0,
            landing_wash: None,
        }
    }

    /// `displayWidth`: 426 wide, 248 compact.
    #[must_use]
    pub fn display_width(mut self, width: f32) -> Self {
        self.display_width = width;
        self
    }

    /// Draw only the native touch display, without the dial-label row.
    /// Picker previews use this so their clipped 30 px rows contain the
    /// complete 128 px strip rather than the device's authoring captions.
    #[must_use]
    pub fn display_only(mut self, display_only: bool) -> Self {
        self.display_only = display_only;
        self
    }

    /// Centres one catalogue glyph over the display. Picker swatches use
    /// this for their image-choice cell while retaining the strip frame.
    #[must_use]
    pub fn display_glyph(
        mut self,
        id: &str,
        object_name: impl Into<String>,
        icons: &dyn IconProvider,
    ) -> Self {
        let tint = self.skin.tokens().design.text_secondary;
        let source = format!(
            "image://myxicon/glyph/{id}/{:02x}{:02x}{:02x}",
            tint.red, tint.green, tint.blue
        );
        let handle = icons.svg(&IconRef {
            set: IconSet::Glyph,
            id: id.to_owned(),
            tint,
        });
        self.display_glyph = Some((handle, source, object_name.into()));
        self
    }

    /// Use only the physical dial targets, without inventing a touch display.
    /// Studio uses this path because its encoders are assignable but it has
    /// no strip.
    #[must_use]
    pub fn dials_only(mut self) -> Self {
        self.display_visible = false;
        self.zone_prefix = "dialSlot_";
        self
    }

    /// Ground used by the device renderer while a segment image is absent.
    #[must_use]
    pub fn device_fill(mut self, fill: Color) -> Self {
        self.device_fill = Some(fill);
        self
    }

    /// The resolved physical-device palette for the display ground, its
    /// fallback text and every dial selection/focus decoration.
    #[must_use]
    pub fn device_colors(mut self, colors: DeviceFaceColors) -> Self {
        self.device_fill = Some(colors.strip);
        self.device_faces = Some(colors);
        self
    }

    /// Adds the physical dial circles to each zone's primary-press target.
    /// Boxes are relative to the display's top-left; the display zones
    /// remain drop and primary-press targets. With no display
    /// ([`Self::dials_only`], the Studio) a circle is the dial's slot and
    /// wears its outline; under a display it is never decorated.
    #[must_use]
    pub fn dial_targets(mut self, targets: Vec<Rectangle>) -> Self {
        self.dial_targets = Some(targets);
        self
    }

    /// Gives selected physical knobs their dial's context menu as well as
    /// primary interaction. Container dials use this.
    #[must_use]
    pub fn interactive_knobs(mut self, targets: Vec<bool>) -> Self {
        self.interactive_knobs = targets;
        self
    }

    /// The current page's strip: interactive, its zones named
    /// `touchZone_i`.
    #[must_use]
    pub fn interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self.zone_prefix = if interactive {
            "touchZone_"
        } else {
            "neighbourTouchZone_"
        };
        self
    }

    /// Publish pointer-zone changes for host-owned hover affordances.
    #[must_use]
    pub fn report_hover(mut self, report_hover: bool) -> Self {
        self.report_hover = report_hover;
        self
    }

    /// The selected zone: assistive technology reads it. The look is
    /// [`Self::current`]'s.
    #[must_use]
    pub fn selected(mut self, selected: Option<usize>) -> Self {
        self.selected = selected;
        self
    }

    /// The zone that is the one current slot:
    /// its run of the panel outline takes the skin's current colour.
    #[must_use]
    pub fn current(mut self, current: Option<usize>) -> Self {
        self.current = current;
        self
    }

    /// Whether the "◌ Dial n" caption row is laid out under the display
    /// (default on). A deck plate draws its physical dials there instead.
    #[must_use]
    pub fn captions(mut self, captions: bool) -> Self {
        self.captions = captions;
        self
    }

    /// The strip's one Tab stop (`rovingIndex`, clamped) and its focus.
    #[must_use]
    pub fn roving(mut self, index: usize, id: FocusId, focused: bool) -> Self {
        self.roving = index;
        self.focus = Some(id);
        self.focused = focused;
        self
    }

    /// Landing-transition alpha for desktop-only separators, labels,
    /// selection and focus marks. Device faces and the display edge stay
    /// fully opaque.
    #[must_use]
    pub fn affordances_alpha(mut self, alpha: f32) -> Self {
        self.affordances_alpha = alpha.clamp(0.0, 1.0);
        self
    }

    /// Per-dial Action Trigger animation metadata. The face already carries
    /// the native movement; this supplies only the missing logical-pixel
    /// displacement when scaling would make a failure shake too subtle.
    #[must_use]
    pub fn trigger_feedback(mut self, feedback: Vec<Option<TriggerTileFeedback>>) -> Self {
        self.trigger_feedback = feedback;
        self
    }

    /// The set-up deck's wash during the forward landing: while
    /// [`Self::affordances_alpha`] is below one, the display
    /// box and zone dividers are one outline in the slot frame, drawn as the
    /// set-up hero draws them (its edge is the frame too).
    #[must_use]
    pub fn landing_wash(mut self, wash: Color) -> Self {
        self.landing_wash = Some(wash);
        self
    }

    /// Makes the touch display itself a keyboard focus stop. While it has
    /// focus the whole panel outline takes the current colour (the
    /// one outline marks the focused stop). The dial zones retain their
    /// independent roving stop below it.
    #[must_use]
    pub fn background_focus(mut self, id: FocusId, focused: bool) -> Self {
        self.background_focus = Some(id);
        self.background_focused = focused;
        self
    }

    /// Every interactive zone's id, so assistive technology can press a
    /// zone that is not the roving stop (`Accessible.onPressAction` on each
    /// zone). The roving
    /// zone keeps the [`roving`](Self::roving) id and stays the strip's one
    /// focus stop: the other zones' ids anchor the press only (no `focus`
    /// action), and the app answers `Activate(id)` with the zone's
    /// [`StripEvent::Activated`].
    #[must_use]
    pub fn zone_ids(mut self, ids: &'a dyn Fn(usize) -> FocusId) -> Self {
        self.zone_ids = Some(ids);
        self
    }

    #[must_use]
    pub fn drag_enabled(mut self, enabled: bool) -> Self {
        self.drag_enabled = enabled;
        self
    }

    /// Per-zone drop candidates for the active drag.
    #[must_use]
    pub fn drop_candidates(mut self, candidates: Vec<bool>) -> Self {
        self.drop_candidates = candidates;
        self
    }

    /// Whether a zone drag copies: Ctrl is held, from the app's own
    /// modifier state (see [`XDeckKey::copy`](super::key::XDeckKey::copy)).
    #[must_use]
    pub fn copy(mut self, copy: bool) -> Self {
        self.copy = copy;
        self
    }

    /// The zone the drag is over and may drop on (`dropHighlightKey`).
    #[must_use]
    pub fn drop_hot(mut self, zone: Option<usize>) -> Self {
        self.drop_hot = zone;
        self
    }

    /// The occupied dial zone that is the source of the active drag.
    #[must_use]
    pub fn drag_source(mut self, zone: Option<usize>) -> Self {
        self.drag_source = zone;
        self
    }

    /// Registers every zone as a drop target `"<prefix>:dial:<index>"`
    /// (`stableKey`).
    #[must_use]
    pub fn drop_targets(mut self, prefix: impl Into<String>) -> Self {
        self.drop_prefix = Some(prefix.into());
        self
    }

    /// Registers each zone with one exact target id. This is used by a
    /// one-zone container tile whose destination is an insertion position,
    /// rather than a page dial address.
    #[must_use]
    pub fn drop_target(mut self, target: DropTargetId) -> Self {
        self.exact_drop_target = Some(target);
        self.drop_prefix = Some(String::new());
        self
    }

    /// The slot kind the drop targets name, `dial` unless the strip stands
    /// for another slot (the Neo Infobar).
    #[must_use]
    pub fn drop_kind(mut self, kind: &'static str) -> Self {
        self.drop_kind = kind;
        self
    }

    /// `deckTouchStrip` or `previewTouchStrip_<page>`.
    #[must_use]
    pub fn object_name(mut self, object_name: impl Into<String>) -> Self {
        self.object_name = Some(object_name.into());
        self
    }

    fn roving_index(&self) -> usize {
        self.roving.min(self.zones.len().saturating_sub(1))
    }

    fn exists(&self) -> bool {
        self.native.0 > 0 && self.native.1 > 0 && (self.display_only || !self.zones.is_empty())
    }

    /// The skin's look of zone `index`.
    fn zone_style(&self, index: usize) -> StripZoneStyle {
        self.skin.style().strip_zone(
            self.skin,
            StripZoneState {
                current: self.current == Some(index),
                hot: self.drop_hot == Some(index),
            },
        )
    }

    /// Whether the caption row is laid out.
    fn shows_captions(&self) -> bool {
        self.dial_targets.is_none() && !self.display_only && self.captions
    }

    #[must_use]
    pub fn into_element(self) -> Element<'a, StripEvent> {
        let skin = self.skin;
        let geometry = StripGeometry::new(
            Point::ORIGIN,
            self.display_width,
            self.native.0,
            self.native.1,
            self.zones.len(),
        );
        let roles = skin.roles();
        let zone_styles: Vec<StripZoneStyle> = (0..self.zones.len())
            .map(|index| self.zone_style(index))
            .collect();
        let mut children: Vec<Element<'a, StripEvent>> = Vec::with_capacity(2 * self.zones.len());
        for (index, ((zone, bounds), zone_style)) in self
            .zones
            .iter()
            .zip(&geometry.zones)
            .zip(&zone_styles)
            .enumerate()
        {
            let text = if zone.title.is_empty() {
                if self.selected == Some(index) {
                    Cow::Borrowed("+")
                } else {
                    Cow::Borrowed("")
                }
            } else {
                // clone: the text element owns the zone title for this view tree.
                zone.title.clone()
            };
            children.push(
                OmText::new(text, skin)
                    .role(TextRole::Caption)
                    .color(
                        self.device_faces
                            .map_or_else(|| device::fallback_ink(roles), |device| device.ink),
                    )
                    .elide(Elide::Right)
                    .align(Align::Center)
                    .width((bounds.width - 8.0).max(0.0))
                    .opacity(
                        (if self.drag_source == Some(index) && !self.copy {
                            zone_style.source_opacity
                        } else {
                            1.0
                        }) * self.affordances_alpha,
                    )
                    .into(),
            );
        }
        // The caption is the device's at every state: nothing but the
        // outline marks the current segment.
        let caption_ink = self
            .device_faces
            .map_or_else(|| device::label_ink(roles), |device| device.ink);
        for index in (0..self.zones.len()).filter(|_| self.shows_captions()) {
            let label = OmText::new(format!("◌ Dial {}", index + 1), skin)
                .role(TextRole::BodySmall)
                .color(caption_ink)
                .opacity(self.affordances_alpha);
            children.push(label.into());
        }
        Element::new(StripWidget {
            strip: self,
            zones: zone_styles,
            children,
        })
    }
}

/// A zone face's bounds, in the live strip and the set-up hero alike.
/// tiny-skia's bilinear image sampling reaches one pixel beyond the nominal
/// target, so the face keeps that footprint inside the 1 px screen edge as
/// well as the target itself.
pub(crate) fn zone_face_bounds(zone: Rectangle) -> Rectangle {
    #[cfg(test)]
    if TEST_FULL_BLEED_FACES.get() {
        return zone;
    }
    zone.shrink(device::FACE_INSET)
}

#[cfg(test)]
#[path = "strip_tests.rs"]
mod tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
use fixture_tests::TEST_FULL_BLEED_FACES;
