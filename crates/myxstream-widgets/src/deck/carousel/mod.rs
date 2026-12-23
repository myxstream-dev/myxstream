//! `XPageCarousel`: the Control Desk's stable-id page carousel.
//!
//! The current page is the app's live face (keys and strip); its neighbours
//! orbit on the shared cylindrical deck-ring camera. Every plane that is
//! not the settled current face is a CPU raster: the app composes each
//! visible page once ([`compose`]) and the carousel warps it per frame
//! through the plane's perspective matrix ([`warp`]), drawing it as an
//! image, so both renderers show the same pixels with no shader. After the
//! last page a dashed New page slot invites "Return creates · Ctrl + D
//! duplicates"; below, the pager reads ‹ 1 … n [+] › and "Page n of m".
//!
//! State is the app's ([`controller::Carousel`]); the widget publishes
//! [`CarouselEvent`]s through the caller's mapping. The layout dump reports
//! neighbour faces with the projected bounding rectangles of their nodes,
//! computed from the same matrix the warp uses.
//!
//! Module map: `paint` owns raster and projected-plane painting helpers; `widget` owns the Iced widget implementation.
//!
//! `ring_layout` computes projected planes and pager positions.

pub mod compose;
pub mod controller;
mod controls;
pub mod model;
pub mod projection;
pub mod warp;

use std::cell::RefCell;
use std::collections::HashMap;
use std::f32::consts::PI;
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::atomic::{AtomicU64, Ordering};

use iced::advanced::graphics::geometry::Renderer as GeometryRenderer;
use iced::advanced::image::{self as image_core, Renderer as _};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::keyboard::{self, key::Named};
use iced::time::Instant;
use iced::widget::canvas::{self, Frame, LineDash, Path, Stroke as CanvasStroke};
use iced::widget::space;
use iced::{Element, Event, Length, Point, Rectangle, Size, Vector};
use myxstream_core::skin::Tokens;

use self::compose::{
    FaceNode, FaceRaster, PlaneOutlines, compose_ring_identifier, rigid_ring_homography,
};
use self::controller::{Carousel, NEW_PAGE_SLOT_ID, WheelDelta, announcement};
use self::controls::{DELETE_SIZE, PageDelete};
use self::model::{PageSlot, WheelAccumulator};
pub use self::projection::PAGER_HEIGHT;
use self::projection::{CarouselLayout, FRAME_PADDING, Homography};
use self::warp::{WarpedPlane, warp_shaded};
use super::nodes::node;
use super::ring::{
    ROUNDED_CORNER_SEGMENTS, SHADOW_TEXTURE_HEIGHT, SHADOW_TEXTURE_WIDTH, contact_shadow_texture,
    tessellate_circle, tessellate_rounded_rect,
};
use super::style::{CarouselFrameStyle, DashStyle, PagerChipState, paint_ring};
use super::{DeviceFaceColors, DialGeometry, RingCamera, RingShadow};
use crate::audio::support::rectangle_semantics;
use crate::drag::DropTargetId;
use crate::focus::FocusId;
use crate::om::KeyPress;
use crate::om::control::{Click, Control, Decoration, KeyOutcome, Target, mix};
use crate::semantics::{Role, SemanticColor, Semantics};
use crate::text::{Elide, OmText, TextRole};
use crate::theme::{Roles, Skin};

#[cfg(any(test, feature = "test-support"))]
std::thread_local! {
    static TEST_INSTRUMENTATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Limits carousel state and paint-branch semantics to the test which asks
/// for them, so parallel fidelity tests retain the production tree.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug)]
pub struct TestInstrumentationGuard {
    previous: bool,
}

/// Exposes carousel state identity and paint branches on this test thread.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn test_instrumentation() -> TestInstrumentationGuard {
    let previous = TEST_INSTRUMENTATION.replace(true);
    TestInstrumentationGuard { previous }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for TestInstrumentationGuard {
    fn drop(&mut self) {
        TEST_INSTRUMENTATION.set(self.previous);
    }
}

#[cfg(any(test, feature = "test-support"))]
fn test_instrumentation_enabled() -> bool {
    TEST_INSTRUMENTATION.get()
}

/// The pager cell side (`PagerCell { width: 26; height: 26 }`).
const CELL: f32 = 26.0;
/// `Row { spacing: 4 }` and the chip strip's own spacing.
const CELL_GAP: f32 = 4.0;
/// The counter starts 16 px after the centred pager group.
const COUNT_SPACER: f32 = 16.0;
/// The physical ring advances one sixth-turn per page, independently of
/// the number of pages in the logical carousel.
const PAGE_RING_STEP: f32 = PI / 3.0;
/// Exceptionally wide chassis use the uncapped
/// workbench main-column width rather than the standard carousel width.
const WIDE_CHASSIS_ASPECT: f32 = 3.0;

/// Resolve the authoring-plane width without changing carousel projection
/// or paint. `chassis_aspect` is physical width divided by height.
#[must_use]
pub fn plane_width(body_width: f32, standard_width: f32, chassis_aspect: f32) -> f32 {
    if chassis_aspect > WIDE_CHASSIS_ASPECT {
        body_width.max(0.0)
    } else {
        standard_width
    }
}
/// Rigid identifier textures keep the established 22 px line box.
const IDENTIFIER_HEIGHT: f32 = 22.0;
const IDENTIFIER_GAP: f32 = 4.0;
/// The complete drawn page identifier above the chassis: its gap and line.
pub const PAGE_IDENTIFIER_HEIGHT_ABOVE_CHASSIS: f32 = IDENTIFIER_GAP + IDENTIFIER_HEIGHT;
/// Side identifiers remain subordinate.
/// The skin may raise it for legibility (`CarouselFrameStyle`).
pub(crate) const SIDE_IDENTIFIER_ALPHA: f32 = 0.6;
/// Move earlier/later cells remain 26 px high.
const PAGE_CONTROL_CELL: f32 = 26.0;
/// Move labels have seven pixels of horizontal inset.
const PAGE_CONTROL_PAD: f32 = 7.0;
const MOVE_EARLIER_LABEL: &str = "←\u{2009}Move";
const MOVE_LATER_LABEL: &str = "Move\u{2009}→";
/// The delete control starts 8 px after the identifier text.
const PAGE_DELETE_GAP: f32 = 8.0;
/// The controls share the identifier centre, 15 px above the chassis.
const PAGE_CONTROL_CENTRE_OFFSET: f32 = 15.0;
/// Unavailable page controls remain visible at 38 per cent.
const PAGE_CONTROL_DISABLED_ALPHA: f32 = 0.38;
const NEW_PAGE_GHOST_PLUS_WIDTH: f32 = 2.5;

/// Far planes exist to make an orbit continuous while moving, but disappear
/// once they reach the settled rear position. The camera supplies the normal
/// cylindrical alpha inside the nearest-neighbour arc; this caller fade takes
/// it smoothly to zero between 60 and 120 degrees.
fn ring_plane_fade(theta: f32) -> f32 {
    ((2.0 * PAGE_RING_STEP - theta.abs()) / PAGE_RING_STEP).clamp(0.0, 1.0)
}

fn caption_pixels(skin: &Skin) -> f32 {
    f32::from(u16::try_from(skin.typography().caption).unwrap_or(u16::MAX))
}

fn rigid_copy_opacity(theta: f32, front_alpha: f32, side_alpha: f32, chrome_alpha: f32) -> f32 {
    let side_blend = (theta.abs() / PAGE_RING_STEP).min(1.0);
    let alpha = front_alpha + (side_alpha - front_alpha) * side_blend;
    alpha * ring_plane_fade(theta) * chrome_alpha
}

fn rigid_ghost_copy_visible(new_page: bool, live: bool, has_cached: bool, theta: f32) -> bool {
    new_page && !live && (!has_cached || theta.abs() >= PAGE_RING_STEP * 0.25)
}

/// The identifier above a plane: the page's display name, its stored name
/// or "Page N" by position for an unnamed page.
fn ring_identifier(slots: &[PageSlot], page: &str) -> String {
    if page == NEW_PAGE_SLOT_ID {
        return "New page".to_owned();
    }
    slots
        .iter()
        .filter(|slot| !slot.new_page)
        .enumerate()
        .find(|(_, slot)| slot.id == page)
        .map_or_else(
            || "Page".to_owned(),
            |(index, slot)| {
                if slot.name.is_empty() {
                    format!("Page {}", index + 1)
                } else {
                    slot.name.clone() // clone: the label owns the page's stored name.
                }
            },
        )
}

/// The widest identifier the front plate can centre with its delete
/// control beside it and both move controls clear of the pair (a
/// stored name can be long). Every plane uses the same bound (with the
/// side planes' room inside the clip), so a label keeps its text
/// through a flight.
fn identifier_room(front_width: f32, earlier_width: f32, later_width: f32) -> f32 {
    let side = earlier_width.max(later_width) + 2.0 * PAGE_DELETE_GAP + controls::DELETE_SIZE;
    (front_width - 2.0 * side).max(0.0)
}

fn page_move_width(tokens: &Tokens, label: &str) -> f32 {
    let pixels = u16::try_from(TextRole::Body.pixels(tokens)).unwrap_or(u16::MAX);
    (super::nodes::text_width(label, f32::from(pixels)) + 2.0 * PAGE_CONTROL_PAD)
        .max(PAGE_CONTROL_CELL)
}

fn ring_identifier_color(skin: &Skin) -> iced::Color {
    #[cfg(test)]
    if TEST_HIDE_RING_IDENTIFIERS.get() {
        return iced::Color::TRANSPARENT;
    }
    // The projected label is the GUI's heading role, drawn over the page
    // above its plane; at the sides it takes the skin's side identifier
    // opacity (`CarouselFrameStyle::side_identifier_alpha`).
    skin.roles().text_heading
}

/// What a carousel gesture asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum CarouselEvent {
    /// A neighbour face was tapped (`activate("neighbour")`): request it
    /// with [`model::Source::Neighbour`].
    Neighbour(String),
    /// `addPageRequested`: the pager's `[+]`, or a click, Return, Enter or
    /// Space on the current New page slot (create at once, D-F4).
    AddPage,
    /// `duplicatePageRequested`: Ctrl+D on the focused New page slot.
    DuplicatePage,
    /// The pager's ‹ (−1) or › (1): `requestAdjacent(delta, "button")`.
    Adjacent(i32),
    /// A page chip: `requestPage(id, "chip")`.
    Chip(String),
    /// A wheel event over the faces: feed [`Carousel::handle_wheel`].
    Wheel(WheelDelta),
    /// During a drag, the side page under the pointer changed
    /// (`neighbourPageAt`): feed [`Carousel::track_drag_hover`].
    DragHover(Option<String>),
    /// A visible drag crossed the carousel after its source widget was
    /// hidden (for example, closing the action picker mid-drag).
    DragMoved(Point),
    /// Move the settled page one position earlier without flying the ring.
    MoveEarlier,
    /// Open the settled page's removal confirmation.
    DeletePage,
    /// Move the settled page one position later without flying the ring.
    MoveLater,
}

/// The carousel's own focus stops (the faces' keys are the app's).
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum CarouselStop {
    MoveEarlier,
    DeletePage,
    MoveLater,
    Previous,
    /// A page chip, by page id.
    Chip(String),
    /// The pager's `[+]`.
    NewPage,
    Next,
    /// The current New page slot.
    Slot,
}

type Mapper<'a, Message> = Box<dyn Fn(CarouselEvent) -> Message + 'a>;
type Rasters<'a> = &'a dyn Fn(&str) -> Option<&'a FaceRaster>;
type StopIds<'a> = &'a dyn Fn(&CarouselStop) -> FocusId;

enum RasterSource<'a> {
    Borrowed {
        pages: Rasters<'a>,
        slot: Option<&'a FaceRaster>,
    },
    Owned {
        pages: Arc<HashMap<String, Arc<FaceRaster>>>,
        slot: Option<Arc<FaceRaster>>,
    },
}

#[derive(Clone, Copy)]
enum RasterRef<'a> {
    Borrowed(&'a FaceRaster),
    Shared(&'a Arc<FaceRaster>),
}

impl<'a> RasterRef<'a> {
    fn raster(self) -> &'a FaceRaster {
        match self {
            Self::Borrowed(raster) => raster,
            Self::Shared(raster) => raster,
        }
    }

    fn retain(self) -> Arc<FaceRaster> {
        match self {
            // clone: the warm cache must own pixels supplied by a borrowed provider.
            Self::Borrowed(raster) => Arc::new(raster.clone()),
            // clone: the warm cache shares the provider's existing pixels.
            Self::Shared(raster) => Arc::clone(raster),
        }
    }
}

impl RasterSource<'_> {
    fn page(&self, id: &str) -> Option<RasterRef<'_>> {
        match self {
            Self::Borrowed { pages, .. } => pages(id).map(RasterRef::Borrowed),
            Self::Owned { pages, .. } => pages.get(id).map(RasterRef::Shared),
        }
    }

    fn slot(&self) -> Option<RasterRef<'_>> {
        match self {
            Self::Borrowed { slot, .. } => slot.map(RasterRef::Borrowed),
            Self::Owned { slot, .. } => slot.as_ref().map(RasterRef::Shared),
        }
    }
}

/// The carousel, built from the app's [`Carousel`] each frame.
#[expect(
    clippy::struct_excessive_bools,
    reason = "orthogonal focus, gesture, chassis and landing-transition paint policies"
)]
pub struct XPageCarousel<'a, Message> {
    carousel: &'a Carousel,
    slots: &'a [PageSlot],
    skin: &'a Skin,
    tokens: &'a Tokens,
    face: Size,
    front: Option<Rectangle>,
    current: Option<Element<'a, Message>>,
    rasters: Option<RasterSource<'a>>,
    face_ready: bool,
    current_outline: Option<CurrentOutline>,
    drop_affordances: Vec<RasterDropAffordance>,
    landing_morph: bool,
    chassis_corner_radius: f32,
    now: Instant,
    scale: f32,
    focused: Option<CarouselStop>,
    ids: Option<StopIds<'a>>,
    ring_visible: bool,
    drag_active: bool,
    drag_continuation: bool,
    device_ring: bool,
    side_pages: bool,
    page_chrome: bool,
    pager_in_label_row: bool,
    paint_beyond: bool,
    side_clip: Option<Rectangle>,
    front_hidden: bool,
    external_front_edges: bool,
    chrome_alpha: f32,
    side_alpha: f32,
    affordances_alpha: f32,
    page_controls_alpha: f32,
    page_controls: bool,
    page_controls_ready: bool,
    device_faces: Option<DeviceFaceColors>,
    fallback_dials: Vec<DialGeometry>,
    profile: &'a str,
    on_event: Mapper<'a, Message>,
}

/// The current control decoration over a settled raster plane.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CurrentOutline {
    Key(usize),
    Dial(usize),
    Infobar,
    TouchStrip,
}

/// One drag affordance that must remain visible while the settled page is
/// represented by its composed raster instead of the mounted live child.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RasterDropAffordance {
    pub control: CurrentOutline,
    pub hot: bool,
}

impl<Message> std::fmt::Debug for XPageCarousel<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("XPageCarousel")
            .field("state", self.carousel.state())
            .field("face", &self.face)
            .field("focused", &self.focused)
            .finish_non_exhaustive()
    }
}

impl<Message> XPageCarousel<'_, Message> {
    fn id(&self, stop: &CarouselStop) -> Option<FocusId> {
        self.ids.map(|ids| ids(stop))
    }

    fn shows_focus(&self, stop: &CarouselStop) -> bool {
        self.ring_visible && self.focused.as_ref() == Some(stop)
    }
}

impl<Message> XPageCarousel<'_, Message> {
    /// The chrome alpha of a plane at `theta`: a neighbour's also carries
    /// the side alpha.
    fn plane_alpha(&self, theta: f32) -> f32 {
        if theta.abs() > f32::EPSILON {
            self.chrome_alpha * self.side_alpha
        } else {
            self.chrome_alpha
        }
    }
}

impl<'a, Message: Clone + 'a> XPageCarousel<'a, Message> {
    /// `slots` are the pages plus the New page slot
    /// ([`controller::with_new_page_slot`]); `face` is 426 × 304 wide,
    /// 248 × 178 compact; `now` is the frame time the app ticked to.
    #[must_use]
    pub fn new(
        carousel: &'a Carousel,
        slots: &'a [PageSlot],
        face: Size,
        now: Instant,
        skin: &'a Skin,
        on_event: impl Fn(CarouselEvent) -> Message + 'a,
    ) -> Self {
        Self {
            carousel,
            slots,
            skin,
            tokens: skin.tokens(),
            face,
            front: None,
            current: None,
            rasters: None,
            face_ready: true,
            current_outline: None,
            drop_affordances: Vec::new(),
            landing_morph: false,
            chassis_corner_radius: 0.0,
            now,
            scale: 1.0,
            focused: None,
            ids: None,
            ring_visible: false,
            drag_active: false,
            drag_continuation: false,
            device_ring: false,
            side_pages: true,
            page_chrome: true,
            pager_in_label_row: false,
            paint_beyond: false,
            side_clip: None,
            front_hidden: false,
            external_front_edges: false,
            chrome_alpha: 1.0,
            side_alpha: 1.0,
            affordances_alpha: 1.0,
            page_controls_alpha: 1.0,
            page_controls: false,
            page_controls_ready: false,
            device_faces: None,
            fallback_dials: Vec::new(),
            profile: "",
            on_event: Box::new(on_event),
        }
    }

    /// The settled page's live face (the `pageDelegate`), face-sized.
    #[must_use]
    pub fn current_face(mut self, face: impl Into<Element<'a, Message>>) -> Self {
        self.current = Some(face.into());
        self
    }

    /// Whether the settled page's live child holds the frames for that page.
    /// Until it does, the last composed raster remains painted at identity.
    #[must_use]
    pub fn face_ready(mut self, ready: bool) -> Self {
        self.face_ready = ready;
        self
    }

    /// The current control whose screen-space outline remains above a
    /// composed current-page raster while the live child is withheld.
    #[must_use]
    pub fn current_outline(mut self, current: Option<CurrentOutline>) -> Self {
        self.current_outline = current;
        self
    }

    /// Drag washes and hot outlines for the settled raster plane.
    #[must_use]
    pub fn drop_affordances(mut self, affordances: Vec<RasterDropAffordance>) -> Self {
        self.drop_affordances = affordances;
        self
    }

    /// Whether the ready-to-workbench landing edge morph is active.
    #[must_use]
    pub fn landing_morph(mut self, active: bool) -> Self {
        self.landing_morph = active;
        self
    }

    /// The physical chassis radius in plane-local logical pixels.
    #[must_use]
    pub fn chassis_corner_radius(mut self, radius: f32) -> Self {
        self.chassis_corner_radius = radius.max(0.0);
        self
    }

    /// The caller-owned front chassis rectangle, in carousel coordinates.
    /// It is the same rectangle used by the ready/workbench glide.
    #[must_use]
    pub fn front_rect(mut self, front: Rectangle) -> Self {
        self.front = Some(front);
        self
    }

    /// The composed rasters by page id, and the New page slot's.
    #[must_use]
    pub fn rasters(mut self, pages: Rasters<'a>, slot: Option<&'a FaceRaster>) -> Self {
        self.rasters = Some(RasterSource::Borrowed { pages, slot });
        self
    }

    /// Owns the page and New-page rasters through the returned element.
    /// Screen models may pass their cached map without manufacturing a
    /// callback whose borrow must outlive the widget.
    #[must_use]
    pub fn owned_rasters(
        mut self,
        pages: Arc<HashMap<String, Arc<FaceRaster>>>,
        slot: Option<Arc<FaceRaster>>,
    ) -> Self {
        self.rasters = Some(RasterSource::Owned { pages, slot });
        self
    }

    /// The window's scale factor: warps are made at physical resolution.
    #[must_use]
    pub fn scale(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }

    /// The focused carousel stop, the stops' ids, and the ring policy.
    #[must_use]
    pub fn focus(
        mut self,
        focused: Option<CarouselStop>,
        ids: StopIds<'a>,
        ring_visible: bool,
    ) -> Self {
        self.focused = focused;
        self.ids = Some(ids);
        self.ring_visible = ring_visible;
        self
    }

    /// A drag is active: the carousel reports the side page it is over.
    #[must_use]
    pub fn drag_active(mut self, active: bool) -> Self {
        self.drag_active = active;
        self
    }

    /// The original drag-source widget is hidden, so the carousel forwards
    /// pointer movement to the screen's active drag controller.
    #[must_use]
    pub fn drag_continuation(mut self, active: bool) -> Self {
        self.drag_continuation = active;
        self
    }

    /// A physical workbench ring: the chassis is the page object, without
    /// the rectangular page frame around it.
    #[must_use]
    pub fn device_ring(mut self, enabled: bool) -> Self {
        self.device_ring = enabled;
        self
    }

    /// Whether settled neighbouring page planes are drawn. Container trays
    /// keep only the current deck face.
    #[must_use]
    pub fn side_pages(mut self, visible: bool) -> Self {
        self.side_pages = visible;
        self
    }

    /// Whether the pager controls are drawn, interactive and exposed to
    /// semantics. The page identifier remains visible independently.
    #[must_use]
    pub fn page_chrome(mut self, visible: bool) -> Self {
        self.page_chrome = visible;
        self
    }

    /// Places the pager beside the front page identifier when the caller
    /// has scaled the physical deck below its natural size.
    #[must_use]
    pub fn pager_in_label_row(mut self, enabled: bool) -> Self {
        self.pager_in_label_row = enabled;
        self
    }

    /// Paints up to the caller's viewport instead of clipping to the
    /// carousel's own bounds, so a front gliding out of the main column
    /// draws whole. Hit-testing stays inside the bounds.
    #[must_use]
    pub fn paint_beyond(mut self, beyond: bool) -> Self {
        self.paint_beyond = beyond;
        self
    }

    /// Restricts neighbouring planes and their labels to a caller-owned
    /// canvas rectangle while allowing a gliding front to paint beyond the
    /// carousel's own bounds.
    #[must_use]
    pub fn side_clip(mut self, clip: Rectangle) -> Self {
        self.side_clip = Some(clip);
        self
    }

    /// Omits the settled front face while a setup hero occupies the same
    /// chassis rectangle during the ready-to-workbench glide.
    #[must_use]
    pub fn front_hidden(mut self, hidden: bool) -> Self {
        self.front_hidden = hidden;
        self
    }

    /// The reverse-glide hero owns the settled raster's physical edges.
    #[must_use]
    pub fn external_front_edges(mut self, external: bool) -> Self {
        self.external_front_edges = external;
        self
    }

    /// Landing-transition alpha for neighbours, identifiers and pager
    /// chrome. The screen owns the clock; the carousel owns its paint.
    #[must_use]
    pub fn chrome_alpha(mut self, alpha: f32) -> Self {
        self.chrome_alpha = alpha.clamp(0.0, 1.0);
        self
    }

    /// Alpha for the neighbouring pages, their identifiers and the pager,
    /// on top of [`Self::chrome_alpha`]; the front page and its identifier
    /// keep theirs. A closing container tray fades them in with the deck's
    /// return.
    #[must_use]
    pub fn side_alpha(mut self, alpha: f32) -> Self {
        self.side_alpha = alpha.clamp(0.0, 1.0);
        self
    }

    /// Landing-transition alpha for front-face affordances.
    #[must_use]
    pub fn affordances_alpha(mut self, alpha: f32) -> Self {
        self.affordances_alpha = alpha.clamp(0.0, 1.0);
        self
    }

    /// Page-navigation transition alpha for the three page controls.
    #[must_use]
    pub fn page_controls_alpha(mut self, alpha: f32) -> Self {
        self.page_controls_alpha = alpha.clamp(0.0, 1.0);
        self
    }

    /// Mounts the page controls for a real projected page. `ready`
    /// disables all actions while a live edit is in flight without moving
    /// the row.
    #[must_use]
    pub fn page_controls(mut self, ready: bool) -> Self {
        self.page_controls = true;
        self.page_controls_ready = ready;
        self
    }

    /// Keeps the controls' widget children mounted while expressing whether
    /// a projected page exists and whether its actions are ready as data.
    #[must_use]
    pub fn page_controls_if(mut self, visible: bool, ready: bool) -> Self {
        self.page_controls = visible;
        self.page_controls_ready = ready;
        self
    }

    /// The physical-device palette shared by the live chassis, projected
    /// side slots and the New-page ghost.
    #[must_use]
    pub fn device_colors(mut self, colors: DeviceFaceColors) -> Self {
        self.device_faces = Some(colors);
        self
    }

    /// Physical knob bodies retained by a chassis-only front while page
    /// pixels are unavailable.
    #[must_use]
    pub fn fallback_dials(mut self, dials: Vec<DialGeometry>) -> Self {
        self.fallback_dials = dials;
        self
    }

    /// The profile name for `Accessible.name` ("Pages for …").
    #[must_use]
    pub fn profile(mut self, name: &'a str) -> Self {
        self.profile = name;
        self
    }

    /// One `PagerCell`.
    #[expect(
        clippy::too_many_arguments,
        reason = "one pager cell takes separate state, identity and input properties"
    )]
    fn cell(
        &self,
        stop: &CarouselStop,
        label: &str,
        accessible: String,
        object_name: String,
        available: bool,
        selected: bool,
        boxed: bool,
        event: CarouselEvent,
    ) -> Element<'a, Message> {
        self.described_cell(
            stop,
            label,
            accessible,
            object_name,
            available,
            available,
            String::new(),
            selected,
            boxed,
            self.chrome_alpha * self.side_alpha,
            event,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        clippy::fn_params_excessive_bools,
        reason = "one semantic pager-style control"
    )]
    fn described_cell(
        &self,
        stop: &CarouselStop,
        label: &str,
        accessible: String,
        object_name: String,
        available: bool,
        interactive: bool,
        description: String,
        selected: bool,
        boxed: bool,
        opacity: f32,
        event: CarouselEvent,
    ) -> Element<'a, Message> {
        let shows_focus = self.shows_focus(stop);
        let skin = self.skin;
        let style = skin.style().pager_chip(
            skin,
            PagerChipState {
                selected,
                available,
                boxed,
                shows_focus,
            },
        );
        let control_opacity = opacity
            * if available {
                1.0
            } else {
                PAGE_CONTROL_DISABLED_ALPHA
            };
        let text = OmText::new(label.to_owned(), skin)
            .role(TextRole::Body)
            .color(style.ink)
            .transition_opacity(control_opacity)
            .weight(style.weight);
        let width = match stop {
            CarouselStop::MoveEarlier | CarouselStop::MoveLater => {
                page_move_width(self.tokens, label)
            }
            _ => CELL,
        };
        let content = iced::widget::container(text)
            .center_x(width)
            .center_y(PAGE_CONTROL_CELL);
        let mut semantics = Semantics::new(
            "PagerCell",
            if matches!(stop, CarouselStop::Chip(_)) {
                Role::Tab
            } else {
                Role::Button
            },
        );
        semantics.object_name = Some(object_name);
        semantics.name = Some(accessible);
        semantics.description = (!description.is_empty()).then_some(description);
        semantics.state.label = Some(label.to_owned());
        semantics.state.radius = Some(0.0);
        semantics.state.active_focus = self.focused.as_ref() == Some(stop);
        semantics.state.opacity = f64::from(control_opacity);
        semantics.state.enabled = available;
        semantics.actions.press = available && interactive;
        semantics.actions.focus = available;
        semantics.accessible.disabled = (!available).then_some(true);
        semantics.focus = self.id(stop);
        if self.drag_active {
            semantics.drop_target = match stop {
                CarouselStop::Previous => Some(DropTargetId("carousel-adjacent:-1".to_owned())),
                CarouselStop::Next => Some(DropTargetId("carousel-adjacent:1".to_owned())),
                CarouselStop::MoveEarlier
                | CarouselStop::DeletePage
                | CarouselStop::MoveLater
                | CarouselStop::Chip(_)
                | CarouselStop::NewPage
                | CarouselStop::Slot => None,
            };
        }
        semantics.accessible.selected = matches!(stop, CarouselStop::Chip(_)).then_some(selected);
        let message = (self.on_event)(event);
        let focused = self.focused.as_ref() == Some(stop);
        let mut control = Control::new(semantics, content)
            .semantic_fill()
            .decoration(style.decoration)
            .interactive(interactive)
            .focused(focused)
            .opacity(control_opacity)
            .on_click(available.then_some(Click::Message(message)))
            .on_key(|press| press.is_activation().then_some(KeyOutcome::Click));
        if shows_focus {
            control = control.ring(Decoration::ring_styled(Target::Whole, &style.ring));
        }
        control.into()
    }

    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "the composite carousel builder creates one ordered child list for layout and event indices"
    )]
    pub fn into_element(mut self) -> Element<'a, Message> {
        let roles = Roles::from_tokens(self.tokens);
        let carousel = self.carousel;
        let slots = self.slots;
        let pages: Vec<&PageSlot> = slots.iter().filter(|slot| !slot.new_page).collect();
        let target = carousel.pager_page();
        let new_current = target == controller::NEW_PAGE_SLOT_ID;
        let ring_available = model::page_ids(slots).len() > 1;
        let page_count = pages.len();
        let current_index = pages.iter().position(|page| page.id == target);
        let controls_ready = self.page_controls_ready && current_index.is_some();
        let one_page_description = "Add another page first.";
        let earlier_available = controls_ready && current_index.is_some_and(|index| index > 0);
        let later_available =
            controls_ready && current_index.is_some_and(|index| index + 1 < page_count);
        let delete_available = controls_ready && current_index.is_some_and(|index| index > 0);
        let earlier_description = if page_count <= 1 {
            one_page_description
        } else if current_index == Some(0) {
            "Already the first page."
        } else {
            ""
        };
        let later_description = if page_count <= 1 {
            one_page_description
        } else if current_index.is_some_and(|index| index + 1 == page_count) {
            "Already the last page."
        } else {
            ""
        };
        let delete_description = if current_index == Some(0) {
            "Page 1 cannot be removed."
        } else {
            ""
        };
        let controls_interactive = !self.drag_active;
        let mut children: Vec<Element<'a, Message>> = Vec::with_capacity(8 + pages.len());
        children.push(self.current.take().unwrap_or_else(|| space().into()));
        children.push(self.described_cell(
            &CarouselStop::MoveEarlier,
            MOVE_EARLIER_LABEL,
            "Move page earlier".to_owned(),
            "pageMoveEarlier".to_owned(),
            earlier_available,
            earlier_available && controls_interactive,
            earlier_description.to_owned(),
            false,
            false,
            self.page_controls_alpha,
            CarouselEvent::MoveEarlier,
        ));
        children.push(
            PageDelete::new(
                self.skin,
                (self.on_event)(CarouselEvent::DeletePage),
                self.id(&CarouselStop::DeletePage),
                self.focused == Some(CarouselStop::DeletePage),
                self.shows_focus(&CarouselStop::DeletePage),
                delete_available,
                delete_available && controls_interactive,
                delete_description.to_owned(),
                self.page_controls_alpha,
            )
            .into(),
        );
        children.push(self.described_cell(
            &CarouselStop::MoveLater,
            MOVE_LATER_LABEL,
            "Move page later".to_owned(),
            "pageMoveLater".to_owned(),
            later_available,
            later_available && controls_interactive,
            later_description.to_owned(),
            false,
            false,
            self.page_controls_alpha,
            CarouselEvent::MoveLater,
        ));
        children.push(self.cell(
            &CarouselStop::Previous,
            "‹",
            "Previous page".to_owned(),
            "pagePrevious".to_owned(),
            ring_available,
            false,
            false,
            CarouselEvent::Adjacent(-1),
        ));
        children.push(self.cell(
            &CarouselStop::NewPage,
            "+",
            "New page".to_owned(),
            "pagerNewPage".to_owned(),
            true,
            new_current,
            true,
            CarouselEvent::AddPage,
        ));
        children.push(self.cell(
            &CarouselStop::Next,
            "›",
            "Next page".to_owned(),
            "pageNext".to_owned(),
            ring_available,
            false,
            false,
            CarouselEvent::Adjacent(1),
        ));
        children.push(
            OmText::new(carousel.count_text(slots), self.skin)
                .role(TextRole::BodySmall)
                .color(roles.text_secondary)
                .elide(Elide::Right)
                .transition_opacity(self.chrome_alpha * self.side_alpha)
                .object_name("pageCount")
                .into(),
        );
        for (index, page) in pages.iter().enumerate() {
            children.push(self.cell(
                // clone: the focus stop owns its page id.
                &CarouselStop::Chip(page.id.clone()),
                &(index + 1).to_string(),
                announcement(slots, &page.id),
                format!("pageChip_{}", page.id),
                true,
                page.id == target,
                false,
                // clone: the event owns its page id.
                CarouselEvent::Chip(page.id.clone()),
            ));
        }
        let mut frame = self.skin.style().carousel_frame(self.skin);
        let slot = self.skin.style().new_page_slot(self.skin);
        let hero = self.skin.style().hero(self.skin);
        if let Some(device) = self.device_faces {
            frame.fill = device.chassis;
            frame.hold_edge = device.accent;
            frame.slot_ring.color = device.accent;
        }
        Element::new(CarouselWidget {
            frame,
            slot_ground: slot.ground,
            slot_frame: slot.frame.with_color(roles.border_strong),
            slot_plus_color: roles.text_heading,
            shade_color: hero.carousel_shade,
            shadow_color: hero.carousel_shadow,
            spec: self,
            children,
        })
    }
}

/// One visible plane this frame.
#[derive(Clone, Debug, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "orthogonal paint, interaction and animation properties of one projected slot"
)]
struct Plane {
    page: String,
    /// The identifier text, elided to the front plate's room.
    label: String,
    new_page: bool,
    position: i32,
    theta: f32,
    projected: Rectangle,
    local_size: Size,
    corners: [Point; 4],
    identifier: Rectangle,
    identifier_size: Size,
    identifier_homography: Homography,
    ghost_plus_size: Size,
    ghost_plus_homography: Homography,
    plus: [[Point; 2]; 2],
    homography: Homography,
    /// The settled current face, drawn live (identity transform).
    live: bool,
    /// The live child is painted only after its page's decoded frames land.
    painted_live: bool,
    /// `neighbourFace`: a settled side page, tappable.
    neighbour: bool,
    depth: f32,
    /// Front/incoming/nearest neighbours carry their composed page pixels;
    /// the two rear page positions are silhouettes;
    /// New-page ghosts stay detailed so their stage-ground occlusion and
    /// dashed outline are projected together.
    detailed: bool,
    shade: f32,
    shadow: RingShadow,
    accent: f32,
    /// The plane's opacity under the skin's neighbour opacity.
    opacity: f64,
}

struct RigidCopyGeometry {
    identifier: Rectangle,
    identifier_size: Size,
    identifier_homography: Homography,
    ghost_plus_size: Size,
    ghost_plus_homography: Homography,
}

/// The ring camera the planes are projected through.
fn ring_camera(layout: &CarouselLayout) -> RingCamera {
    let origin = Point::new(
        layout.front.center_x() - layout.face.width,
        layout.front.center_y() - 0.8 * layout.face.height - 8.0,
    );
    RingCamera::page(origin, layout.face.width, layout.face.height)
}

/// The widest identifier that, centred at `centre_x` and turned with the
/// plane's `top_edge`, stays inside `clip` horizontally: its box is the
/// bounding box of a `width × IDENTIFIER_HEIGHT` rectangle turned by the
/// edge's angle, so its half-width is `width / 2 × |cos| + height / 2 ×
/// |sin|`.
/// How the planes' labels fit: their size, the room each may take and the
/// visuals that clip them.
#[derive(Clone, Copy, Debug)]
struct LabelFit {
    pixels: f32,
    room: f32,
    clip: Rectangle,
}

impl LabelFit {
    /// The label a plane `distance` from the front draws: its name elided to
    /// the room. A side page whose label would centre outside the visuals
    /// cannot be read there, so it draws none (and does not bound the
    /// others' room, `identifier_room`).
    fn label(self, name: &str, distance: f64, top_edge: [Point; 2]) -> String {
        let hidden = distance.abs() > f64::EPSILON
            && label_centre(top_edge, self.pixels)
                .is_none_or(|centre| !label_in_clip(centre, self.clip));
        if hidden {
            String::new()
        } else {
            compose::elide_to(name, self.pixels, self.room)
        }
    }
}

/// The centre of a label laid along `top_edge`; it does not depend on the
/// label's text.
fn label_centre(top_edge: [Point; 2], pixels: f32) -> Option<f32> {
    rigid_copy_geometry("M", pixels, top_edge, top_edge[0]).map(|probe| probe.identifier.center_x())
}

/// Whether a label centred at `centre_x` sits inside `clip`.
fn label_in_clip(centre_x: f32, clip: Rectangle) -> bool {
    centre_x >= clip.x && centre_x <= clip.x + clip.width
}

fn clip_room(centre_x: f32, top_edge: [Point; 2], clip: Rectangle) -> f32 {
    let (dx, dy) = (top_edge[1].x - top_edge[0].x, top_edge[1].y - top_edge[0].y);
    let length = dx.hypot(dy);
    if length <= f32::EPSILON {
        return f32::INFINITY;
    }
    let (cos, sin) = ((dx / length).abs(), (dy / length).abs());
    let half = (centre_x - clip.x).min(clip.x + clip.width - centre_x);
    (2.0 * (half - IDENTIFIER_HEIGHT * 0.5 * sin) / cos.max(f32::EPSILON)).max(0.0)
}

fn rigid_copy_geometry(
    label: &str,
    pixels: f32,
    top_edge: [Point; 2],
    ghost_anchor: Point,
) -> Option<RigidCopyGeometry> {
    let identifier_size = Size::new(
        super::nodes::text_width(label, pixels).ceil().max(1.0),
        IDENTIFIER_HEIGHT,
    );
    let top_anchor = Point::new(
        top_edge[0].x.midpoint(top_edge[1].x),
        top_edge[0].y.midpoint(top_edge[1].y),
    );
    let identifier_homography = rigid_ring_homography(
        identifier_size,
        top_anchor,
        top_edge,
        IDENTIFIER_GAP + IDENTIFIER_HEIGHT * 0.5,
    )?;
    let identifier = identifier_homography.map_rect(Rectangle::with_size(identifier_size))?;
    let ghost_plus_size = Size::new(
        super::nodes::text_width("+", pixels).ceil().max(1.0),
        IDENTIFIER_HEIGHT,
    );
    let ghost_plus_homography =
        rigid_ring_homography(ghost_plus_size, ghost_anchor, top_edge, 0.0)?;
    Some(RigidCopyGeometry {
        identifier,
        identifier_size,
        identifier_homography,
        ghost_plus_size,
        ghost_plus_homography,
    })
}

#[derive(Clone, Debug, PartialEq)]
struct OutlineSignature {
    opacity: u32,
    look: [u32; 24],
    current: Option<CurrentOutline>,
    affordances_alpha: u32,
    landing_morph: bool,
    drops: Vec<RasterDropAffordance>,
}

/// A warp kept between frames, keyed by everything that changes its pixels.
#[derive(Debug)]
struct CachedWarp {
    key: (u64, [u32; 15]),
    plane: WarpedPlane,
    base_plane: Option<WarpedPlane>,
    /// The last complete page raster remains available while the app swaps
    /// an asynchronous replacement batch.
    raster: Arc<FaceRaster>,
    /// The plane's screen-space outline geometry.
    /// It lives and dies with the warp, so it is keyed on the same raster
    /// id and plane pose; `outlines_look` adds the opacity and outline look
    /// it was stroked with, and a change clears it.
    outlines: canvas::Cache<iced::Renderer>,
    outlines_look: RefCell<Option<OutlineSignature>>,
}

impl CachedWarp {
    fn new(
        key: (u64, [u32; 15]),
        plane: WarpedPlane,
        base_plane: Option<WarpedPlane>,
        raster: Arc<FaceRaster>,
    ) -> Self {
        Self {
            key,
            plane,
            base_plane,
            raster,
            outlines: canvas::Cache::new(),
            outlines_look: RefCell::new(None),
        }
    }

    /// The plane's outline geometry at `opacity` in `look`, stroked once
    /// per warp and look and reused on every later frame.
    #[expect(
        clippy::too_many_arguments,
        reason = "the cached geometry key includes every live overlay input"
    )]
    fn outline_geometry(
        &self,
        renderer: &iced::Renderer,
        size: Size,
        plane: &Plane,
        opacity: f32,
        look: OutlineLook,
        current: Option<CurrentOutline>,
        affordances_alpha: f32,
        landing_morph: bool,
        drops: &[RasterDropAffordance],
    ) -> canvas::Geometry {
        let signature = OutlineSignature {
            opacity: opacity.to_bits(),
            look: look.bits(),
            current,
            affordances_alpha: affordances_alpha.to_bits(),
            landing_morph,
            drops: drops.to_vec(),
        };
        let outline_look_changed = self.outlines_look.borrow().as_ref() != Some(&signature);
        self.outlines_look.replace(Some(signature));
        if outline_look_changed {
            self.outlines.clear();
        }
        self.outlines.draw(renderer, size, |frame| {
            #[cfg(test)]
            TEST_OUTLINE_STROKES.set(TEST_OUTLINE_STROKES.get() + 1);
            paint_plane_outlines(
                frame,
                plane,
                self.raster.outlines(),
                self.raster.page(),
                opacity,
                look,
                current,
                affordances_alpha,
                landing_morph,
                drops,
            );
        })
    }
}

#[derive(Clone, Debug)]
struct CachedProjectedTexture {
    key: (u64, [u64; 10]),
    plane: WarpedPlane,
}

fn draw_warped_plane(
    renderer: &mut iced::Renderer,
    plane: &WarpedPlane,
    offset: Vector,
    clip: Rectangle,
    opacity: f32,
) {
    if let Some(handle) = &plane.handle {
        // clone: the renderer owns the safe complete plane handle.
        let image = image_core::Image::new(handle.clone()).opacity(opacity);
        renderer.draw_image(image, plane.bounds + offset, clip);
    } else {
        for tile in &plane.tiles {
            // clone: the renderer owns one safe plane upload band.
            let image = image_core::Image::new(tile.handle.clone()).opacity(opacity);
            renderer.draw_image(image, tile.bounds + offset, clip);
        }
    }
}

#[derive(Debug, Default)]
struct CarouselState {
    #[cfg(any(test, feature = "test-support"))]
    generation: u64,
    /// Page identity, never transient ring position, owns warm plane state.
    warps: HashMap<String, CachedWarp>,
    identifier_rasters: HashMap<String, FaceRaster>,
    /// The New page ghost's plus is not a page identifier: a page may be
    /// named "+" and uses its own typography, colour and projected size.
    ghost_plus_raster: Option<FaceRaster>,
    /// `(ring position, ghost plus)` keeps the identifier and optional plus
    /// as separately rigid screen-space textures owned by the same plane.
    identifier_warps: HashMap<(i32, bool), CachedProjectedTexture>,
    identifier_signature: Option<(u32, u32, u32, &'static str, bool)>,
    shadow_raster: Option<(u32, FaceRaster)>,
    shadow_warps: HashMap<i32, CachedProjectedTexture>,
    drag_active: bool,
    pressed: Option<i32>,
    layout: Option<CarouselLayout>,
    /// The settled page the live face's widget state belongs to: when it
    /// changes, the face subtree starts fresh, so no press passes from one
    /// page's key to another's.
    face_page: String,
    /// The settled page changed while the app showed a drag: the reset
    /// waits for the first rebuild with no drag, so a hold-to-page drag
    /// keeps its gesture (the key in the same slot reports its moves and
    /// its end).
    reset_pending: bool,
    /// The wheel accumulator, synced from the app's on every rebuild and
    /// advanced per event, so capture inside one event batch agrees with
    /// the paging the app will do.
    wheel: WheelAccumulator,
}

#[cfg(any(test, feature = "instrument", feature = "test-support"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PaintBranch {
    Live,
    Hold,
    Warp,
    Ghost,
    Chassis,
    None,
}

#[cfg(any(test, feature = "instrument", feature = "test-support"))]
impl PaintBranch {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Hold => "hold",
            Self::Warp => "warp",
            Self::Ghost => "ghost",
            Self::Chassis => "chassis",
            Self::None => "none",
        }
    }
}

#[cfg(any(test, feature = "instrument", feature = "test-support"))]
fn paint_branch(plane: &Plane, state: &CarouselState) -> PaintBranch {
    if plane.painted_live && !plane.new_page {
        PaintBranch::Live
    } else if plane.live && !plane.new_page && state.warps.contains_key(&plane.page) {
        PaintBranch::Hold
    } else if state.warps.contains_key(&plane.page) {
        PaintBranch::Warp
    } else if plane.new_page {
        PaintBranch::Ghost
    } else if plane.theta.abs() < PI * 0.5 && plane.opacity > 0.0 {
        PaintBranch::Chassis
    } else {
        PaintBranch::None
    }
}

#[cfg(any(test, feature = "instrument", feature = "test-support"))]
fn raster_source(plane: &Plane, state: &CarouselState) -> &'static str {
    state
        .warps
        .get(&plane.page)
        .map_or("none", |cached| cached.raster.source().as_str())
}

/// The warped raster's text-fallback slot count.
#[cfg(feature = "instrument")]
fn raster_unresolved(plane: &Plane, state: &CarouselState) -> u8 {
    state
        .warps
        .get(&plane.page)
        .and_then(|cached| match cached.raster.source() {
            compose::RasterSource::Live { unresolved, .. } => Some(*unresolved),
            compose::RasterSource::Authoring => None,
        })
        .unwrap_or_default()
}

struct CarouselWidget<'a, Message> {
    /// The skin's page frame and New page slot ground.
    frame: CarouselFrameStyle,
    slot_ground: iced::Color,
    slot_frame: DashStyle,
    slot_plus_color: iced::Color,
    shade_color: iced::Color,
    shadow_color: iced::Color,
    spec: XPageCarousel<'a, Message>,
    /// Face, page controls, ‹, [+], ›, count, then one chip per page.
    children: Vec<Element<'a, Message>>,
}

const FACE: usize = 0;
const MOVE_EARLIER: usize = 1;
const MOVE_LATER: usize = 3;
const PREVIOUS: usize = 4;
const NEW_PAGE: usize = 5;
const NEXT: usize = 6;
const COUNT: usize = 7;
const FIRST_CHIP: usize = 8;

mod paint;
mod ring_layout;
mod widget;
use paint::{
    OutlineLook, map_point, paint_front_affordances, paint_new_page_ghost, paint_plane_chassis,
    paint_plane_dial_fills, paint_plane_outlines, projected_texture_key, warp_key,
};
#[cfg(test)]
use paint::{current_outline_color, current_outline_geometry, tessellate_current_rect};

/// Reports a composed face's nodes with their projected bounding boxes.
fn project_nodes(
    operation: &mut dyn Operation,
    nodes: &[FaceNode],
    homography: &Homography,
    offset: Vector,
) {
    for face_node in nodes {
        let bounds = homography
            .map_rect(face_node.bounds)
            .unwrap_or(face_node.bounds)
            + offset;
        // clone: the operation reads a node the raster keeps.
        let mut semantics = face_node.semantics.clone();
        operation.custom(None, bounds, &mut semantics);
        if !face_node.children.is_empty() {
            operation.traverse(&mut |operation| {
                project_nodes(operation, &face_node.children, homography, offset);
            });
        }
    }
}

#[expect(clippy::cast_possible_truncation, reason = "opacity in 0..1")]
fn narrow(value: f64) -> f32 {
    value as f32
}

impl<'a, Message: Clone + 'a> From<XPageCarousel<'a, Message>> for Element<'a, Message> {
    fn from(carousel: XPageCarousel<'a, Message>) -> Self {
        carousel.into_element()
    }
}

#[cfg(test)]
#[path = "carousel_tests.rs"]
mod tests;

#[cfg(test)]
mod impl_tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
use fixture_tests::{
    HideRingIdentifiersGuard, TEST_HIDE_RING_IDENTIFIERS, TEST_OUTLINE_STROKES, TEST_PLUS_RASTERS,
};
#[cfg(test)]
use fixture_tests::{hide_ring_identifiers, test_plus_rasters};
