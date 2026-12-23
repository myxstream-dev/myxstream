//! `XDeckKey`: one Stream Deck key on the Control Desk canvas.
//!
//! 96 px wide, 56 px compact. A key shows its deckd-rendered face when it
//! has one, else its glyph and title; an empty key shows a "+". Every key,
//! assigned or empty, wears one solid rounded outline outside its face: the
//! skin's frame at rest, its current colour on the one current slot, and
//! nothing else marks a key. An audio key carries a
//! 3 px meter. While a drag is active an empty compatible key takes the
//! candidate wash and the key under the pointer the hot wash and the current
//! outline.
//!
//! Selection, focus, the drag and the drop decision are application state:
//! the key draws them from its inputs and publishes
//! [`DeckKeyEvent`]s. As a drag source it owns only the gesture in flight
//! (see [`canvas`](super::canvas)); as a drop target it reports a
//! [`DropTargetId`] in its semantics so the app can register its bounds.

use iced::advanced::graphics::geometry::Renderer as _;
use iced::advanced::image::{self as image_core, Renderer as _};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::keyboard::{self, key::Named};
use iced::widget::{canvas, space, svg};
use iced::{Color, Element, Event, Length, Point, Rectangle, Size, Vector, window};
use myxstream_core::skin::{IconRef, IconSet};

use super::DeviceFaceColors;
use super::canvas::{CONTROL_DRAG_THRESHOLD, CanvasKey, DragGesture, GestureStep, canvas_key};
use super::face::FaceImage;
use super::nodes::{image_node, node};
use super::style::{KeyTileStyle, paint, paint_opacity};
use crate::audio::support::{rectangle_semantics, role_color, round_ties_up_f32};
use crate::drag::DropTargetId;
use crate::focus::FocusId;
use crate::icons::IconProvider;
use crate::om::KeyPress;
use crate::om::control::faded;
use crate::semantics::{Role, SemanticColor, SemanticWidget, Semantics};
use crate::text::{Align, OmText, TextRole, Wrap};
use crate::theme::{Roles, Skin};

/// The desktop key (`size: 96`).
pub const KEY_SIZE: f32 = 96.0;
/// The minimum displayed size of a compact key.
pub const KEY_SIZE_COMPACT: f32 = 56.0;
/// The margin between a key's bounds and its rendered face
/// (`keyRenderedPreview`, `anchors.margins: 1`).
pub const FACE_MARGIN: f32 = 1.0;

/// The key tile as the device shows it: its resting fill, the meter and the "+". They are
/// frozen face values, drawn from the deck render tokens, and the one source
/// both the live [`XDeckKey`] and the composed neighbour faces
/// ([`compose_page`](super::carousel::compose::compose_page)) read, so the
/// two can never disagree. The outline and the drag washes around the tile
/// are the skin's ([`DeckStyle::key_tile`](crate::style::DeckStyle::key_tile)).
pub(crate) mod tile {
    use iced::Color;

    use crate::theme::Roles;

    /// `keyMeterTrack { height: 3; y: parent.height - 9 }`.
    pub(crate) const METER: f32 = 3.0;
    pub(crate) const METER_BOTTOM: f32 = 9.0;
    /// `color: empty ? "transparent" : bgDeeper`.
    #[must_use]
    pub(crate) fn fill(roles: &Roles, empty: bool) -> Color {
        if empty {
            Color::TRANSPARENT
        } else {
            roles.bg_deeper
        }
    }

    /// The meter's track and level: `bgDeeper` and green.
    #[must_use]
    pub(crate) fn meter(roles: &Roles) -> (Color, Color) {
        (roles.bg_deeper, roles.green)
    }

    /// The empty key's "+".
    #[must_use]
    pub(crate) fn empty_mark(roles: &Roles) -> Color {
        roles.text_secondary
    }
}

/// What a key gesture asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DeckKeyEvent {
    /// The pointer entered or left the key.
    Hovered(bool),
    /// `TapHandler.onTapped`: the key takes pointer focus, is
    /// selected (`selectedByInput`) and activated (`activated`).
    Tapped,
    /// Return, Enter or Space on the focused key.
    Activated,
    /// Right click, Menu, or Shift+F10 asks the app to open the edit menu
    /// at this pointer or keyboard anchor.
    ContextRequested(Rectangle),
    /// A plain arrow on the focused key (`focusMoveRequested`): the app
    /// roves with [`rove`](super::canvas::rove).
    FocusMove { horizontal: i32, vertical: i32 },
    /// Alt+←/→ reached the key (`pageRequested`, the C1 fallback).
    PageRequested(i32),
    /// The press passed the drag distance (`dragStarted`, then the first
    /// `dragMoved`). Positions are window-logical; `copy` is Ctrl held.
    DragStarted {
        origin: Point,
        position: Point,
        copy: bool,
    },
    /// `dragMoved(sceneX, sceneY, copy)`.
    DragMoved { position: Point, copy: bool },
    /// The drag ended (`dragFinished`): released, or the window lost focus.
    DragFinished,
}

/// One key, built from the app's slot state.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the key's boolean states are independent"
)]
pub struct XDeckKey<'a> {
    roles: Roles,
    index: usize,
    size: Size,
    title: String,
    face: Option<&'a FaceImage>,
    pixel_exact: bool,
    device_fill: Option<Color>,
    device_faces: Option<DeviceFaceColors>,
    preview_error: bool,
    empty: bool,
    selected: bool,
    current: bool,
    interactive: bool,
    report_hover: bool,
    drag_enabled: bool,
    focus: Option<FocusId>,
    focused: bool,
    drop_target: Option<DropTargetId>,
    drop_candidate: bool,
    drop_hot: bool,
    copy: bool,
    meter: Option<f32>,
    object_name: Option<String>,
    glyph_text: String,
    glyph_icon: Option<(svg::Handle, String)>,
    drag_source: bool,
    affordances_alpha: f32,
    landing_wash: Option<Color>,
    ink: Color,
    skin: &'a Skin,
}

impl std::fmt::Debug for XDeckKey<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("XDeckKey")
            .field("index", &self.index)
            .field("size", &self.size)
            .field("empty", &self.empty)
            .field("selected", &self.selected)
            .field("focused", &self.focused)
            .finish_non_exhaustive()
    }
}

impl<'a> XDeckKey<'a> {
    /// Key `index` (0-based; names read "Key index + 1"), 96 px, interactive,
    /// assigned and undecorated until told otherwise.
    #[must_use]
    pub fn new(index: usize, skin: &'a Skin) -> Self {
        let tokens = skin.tokens();
        let roles = Roles::from_tokens(tokens);
        Self {
            roles,
            index,
            size: Size::new(KEY_SIZE, KEY_SIZE),
            title: String::new(),
            face: None,
            pixel_exact: false,
            device_fill: None,
            device_faces: None,
            preview_error: false,
            empty: false,
            selected: false,
            current: false,
            interactive: true,
            report_hover: false,
            drag_enabled: true,
            focus: None,
            focused: false,
            drop_target: None,
            drop_candidate: false,
            drop_hot: false,
            copy: false,
            meter: None,
            object_name: None,
            glyph_text: String::new(),
            glyph_icon: None,
            drag_source: false,
            affordances_alpha: 1.0,
            landing_wash: None,
            ink: roles.text_heading,
            skin,
        }
    }

    /// The key's side: [`KEY_SIZE`], [`KEY_SIZE_COMPACT`], or the editor
    /// preview's 80/96.
    #[must_use]
    pub fn size(mut self, size: f32) -> Self {
        self.size = Size::new(size, size);
        self
    }

    /// The key's rendered width and height. Physical decks pass their
    /// measured key aspect here; [`Self::size`] remains the square shortcut.
    #[must_use]
    pub fn dimensions(mut self, width: f32, height: f32) -> Self {
        self.size = Size::new(width, height);
        self
    }

    /// Ground used by the physical device renderer when no face image is
    /// available. It is independent of the desktop surface palette.
    #[must_use]
    pub fn device_fill(mut self, fill: Color) -> Self {
        self.device_fill = Some(fill);
        self
    }

    /// The resolved physical-device palette for every mark painted on the
    /// key as well as its fallback ground.
    #[must_use]
    pub fn device_colors(mut self, colors: DeviceFaceColors) -> Self {
        self.device_fill = Some(colors.key);
        self.device_faces = Some(colors);
        self
    }

    /// The glyph shown when there is no rendered face.
    #[must_use]
    pub fn glyph(mut self, glyph: impl Into<String>) -> Self {
        self.glyph_text = glyph.into();
        self
    }

    /// A stored `glyph:<id>:<role>[:<style>]` reference, resolved through
    /// the bundled icon provider. Other image forms keep the text fallback.
    #[must_use]
    pub fn glyph_reference(mut self, reference: &str, icons: &dyn IconProvider) -> Self {
        let Some(reference) = reference.strip_prefix("glyph:") else {
            return self;
        };
        let mut parts = reference.split(':');
        let (Some(id), Some(role)) = (parts.next(), parts.next()) else {
            return self;
        };
        let tint = super::glyph_color(self.skin, role);
        let source = format!(
            "image://myxicon/glyph/{id}/{:02x}{:02x}{:02x}",
            tint.red, tint.green, tint.blue
        );
        let handle = icons.svg(&IconRef {
            set: IconSet::Glyph,
            id: id.to_owned(),
            tint,
        });
        self.glyph_icon = Some((handle, source));
        self
    }

    /// This occupied slot is the source of the active control drag.
    #[must_use]
    pub fn drag_source(mut self, source: bool) -> Self {
        self.drag_source = source;
        self
    }

    /// Landing-transition alpha for desktop-only empty, selection and focus
    /// marks. The physical face and its resting edge remain fully opaque.
    #[must_use]
    pub fn affordances_alpha(mut self, alpha: f32) -> Self {
        self.affordances_alpha = alpha.clamp(0.0, 1.0);
        self
    }

    /// The set-up deck's wash during the forward landing. While [`Self::affordances_alpha`] is below one the key hands
    /// its outline to the shared landing layer: one solid stroke from the
    /// set-up hero's edge, the slot frame, to its workbench outline (no
    /// dash gap, a constant width; the wash is the hero's fill only).
    #[must_use]
    pub fn landing_wash(mut self, wash: Color) -> Self {
        self.landing_wash = Some(wash);
        self
    }

    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// The design role naming the glyph and title colour (`role`, default
    /// `textHeading`); an unknown name keeps the default.
    #[must_use]
    pub fn role(mut self, role: &str) -> Self {
        self.ink = role_color(&self.roles, role).unwrap_or(self.roles.text_heading);
        self
    }

    /// The decoded deckd face (`previewSource`).
    #[must_use]
    pub fn face(mut self, face: Option<&'a FaceImage>) -> Self {
        self.face = face;
        self
    }

    /// Draws the face unsmoothed (nearest filtering, snapped to the pixel
    /// grid): for a key the caller sizes so its face is one image pixel per
    /// display pixel.
    #[must_use]
    pub fn pixel_exact(mut self, exact: bool) -> Self {
        self.pixel_exact = exact;
        self
    }

    /// The artwork reference failed to render: the red "!".
    #[must_use]
    pub fn preview_error(mut self, error: bool) -> Self {
        self.preview_error = error;
        self
    }

    #[must_use]
    pub fn empty(mut self, empty: bool) -> Self {
        self.empty = empty;
        self
    }

    /// The slot is selected: assistive technology reads it. The look is
    /// [`Self::current`]'s.
    #[must_use]
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// The key is the one current slot: its
    /// outline takes the skin's current colour. The app decides which slot
    /// is current (the keyboard focus on the canvas, else the selection).
    #[must_use]
    pub fn current(mut self, current: bool) -> Self {
        self.current = current;
        self
    }

    /// Only the current page's face is interactive (`interactive`).
    #[must_use]
    pub fn interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    /// Publish pointer entry changes for a host-owned hover affordance.
    #[must_use]
    pub fn report_hover(mut self, report_hover: bool) -> Self {
        self.report_hover = report_hover;
        self
    }

    #[must_use]
    pub fn drag_enabled(mut self, enabled: bool) -> Self {
        self.drag_enabled = enabled;
        self
    }

    /// The key's focus identity (the canvas roving stop) and whether the app
    /// has it focused.
    #[must_use]
    pub fn focus(mut self, id: FocusId, focused: bool) -> Self {
        self.focus = Some(id);
        self.focused = focused;
        self
    }

    /// Registers the key as a drop target (`DropArea`, enabled while
    /// interactive): its semantics carry the id for the app's hit test.
    #[must_use]
    pub fn drop_target(mut self, id: DropTargetId) -> Self {
        self.drop_target = Some(id);
        self
    }

    /// `dropCandidate`: an empty, kind-compatible slot during a drag.
    #[must_use]
    pub fn drop_candidate(mut self, candidate: bool) -> Self {
        self.drop_candidate = candidate;
        self
    }

    /// `dropHighlighted` or an acceptable hover: the drop marker is hot.
    #[must_use]
    pub fn drop_hot(mut self, hot: bool) -> Self {
        self.drop_hot = hot;
        self
    }

    /// Whether a drag from this key copies: Ctrl is held. The app feeds it
    /// from its own modifier state (the root sees every
    /// `ModifiersChanged`), so a Ctrl held across a page change, when the
    /// face starts fresh, still copies. The app passes it to
    /// every live key and strip.
    #[must_use]
    pub fn copy(mut self, copy: bool) -> Self {
        self.copy = copy;
        self
    }

    /// An audio key's level, 0..100 (`meter`, −1 = none).
    #[must_use]
    pub fn meter(mut self, meter: Option<f32>) -> Self {
        self.meter = meter;
        self
    }

    #[must_use]
    pub fn object_name(mut self, object_name: impl Into<String>) -> Self {
        self.object_name = Some(object_name.into());
        self
    }

    /// The skin's decorations for this key's state ([`DeckStyle::key_tile`](crate::style::DeckStyle::key_tile)).
    fn tile_style(&self) -> KeyTileStyle {
        self.skin.style().key_tile(self.skin)
    }

    /// The landing morph's outline colour while it runs: the set-up hero's
    /// edge, the slot frame, at `t = 0`, the key's workbench outline (the frame, or the
    /// current outline on the frozen selection) at `t = 1`.
    fn landing_morph_in(&self, style: &KeyTileStyle) -> Option<Color> {
        self.device_faces?;
        let t = self.affordances_alpha;
        if t >= 1.0 {
            return None;
        }
        Some(super::hero::landing_edge(
            style.frame.color,
            self.outline(style).color,
            t,
        ))
    }

    /// The key's workbench outline: the current stroke, the hot drop
    /// target's (it previews the result) or the frame.
    fn outline(&self, style: &KeyTileStyle) -> crate::style::Stroke {
        if self.current || self.drop_hot {
            style.current
        } else {
            style.frame
        }
    }

    /// This key's landing-morph outline at `bounds` in its canvas, while
    /// the morph runs; the canvas strokes every key's outline in one
    /// [`XLandingOutlines`] layer.
    #[must_use]
    pub fn landing_outline(&self, bounds: Rectangle) -> Option<LandingOutline> {
        let style = self.tile_style();
        let color = self.landing_morph_in(&style)?;
        let opacity = if self.drag_source && !self.copy {
            style.source_opacity
        } else {
            1.0
        };
        let width = style.frame.width;
        let (bounds, radius) = super::style::outline_centre(
            bounds,
            width,
            self.skin.style().hero(self.skin).key_radius,
        );
        Some(LandingOutline {
            bounds,
            radius,
            width,
            color: faded(color, opacity),
        })
    }

    #[must_use]
    pub fn into_element(self) -> Element<'a, DeckKeyEvent> {
        let skin = self.skin;
        let column_width = (self.size.width - 8.0).max(0.0);
        let content_side = self.size.width.min(self.size.height);
        // Scale the glyph from 26 px on a 96 px key.
        let glyph_pixels = round_ties_up_f32(content_side * 26.0 / 96.0).max(1.0);
        let content_ink = self.device_faces.map_or(self.ink, |device| device.ink);
        let glyph_ink = self
            .device_faces
            .map_or_else(|| tile::empty_mark(&self.roles), |device| device.ink);
        let glyph_text = if self.empty {
            "+".to_owned()
        } else {
            // clone: the glyph text widget owns its copy.
            self.glyph_text.clone()
        };
        let opacity = if self.drag_source && !self.copy {
            self.tile_style().source_opacity
        } else {
            1.0
        };
        let content_opacity = opacity
            * if self.empty {
                self.affordances_alpha
            } else {
                1.0
            };
        let glyph: Element<'a, DeckKeyEvent> = if !self.empty
            && let Some((handle, source)) = self.glyph_icon.as_ref()
        {
            SemanticWidget::new(
                image_node(Some("keyGlyph"), source),
                // clone: the SVG widget owns the cached catalogue handle.
                svg(handle.clone())
                    .width(Length::Fixed(glyph_pixels))
                    .height(Length::Fixed(glyph_pixels))
                    .opacity(content_opacity),
            )
            .into()
        } else {
            OmText::new(glyph_text, skin)
                .pixels(pixels_u32(glyph_pixels))
                .leading(1.0)
                .color(glyph_ink)
                .opacity(content_opacity)
                .object_name("keyGlyph")
                .into()
        };
        let title: Element<'a, DeckKeyEvent> = if self.title.is_empty() {
            space().into()
        } else {
            // clone: the title text widget owns its copy; the key keeps the title for its name.
            OmText::new(self.title.clone(), skin)
                .role(TextRole::BodySmall)
                .leading(1.2)
                .wrap(Wrap::Word)
                .align(Align::Center)
                .width(column_width)
                .color(content_ink)
                .opacity(content_opacity)
                .object_name("keyTitle")
                .into()
        };
        let error: Element<'a, DeckKeyEvent> = OmText::new("!", skin)
            .color(self.roles.red)
            .object_name("keyPreviewError")
            .into();
        let style = self.tile_style();
        Element::new(KeyWidget {
            key: self,
            style,
            children: [glyph, title, error],
        })
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "pixel sizes are small positive whole numbers"
)]
fn pixels_u32(pixels: f32) -> u32 {
    pixels.clamp(1.0, 512.0) as u32
}

/// The key's paint geometry for one box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyGeometry {
    pub bounds: Rectangle,
    /// `keyRenderedPreview`: `anchors.margins: 1`.
    pub preview: Rectangle,
    /// `keyMeterTrack`: x 8, width − 16, 3 tall, 9 from the bottom.
    pub meter_track: Rectangle,
    /// `keyFocusRing`: `anchors.margins: 3`.
    pub ring: Rectangle,
}

impl KeyGeometry {
    /// The key geometry, which the live key and a composed
    /// neighbour face share (the meter is the device's, [`tile`]).
    #[must_use]
    pub fn new(bounds: Rectangle) -> Self {
        Self {
            bounds,
            preview: bounds.shrink(FACE_MARGIN),
            meter_track: Rectangle {
                x: bounds.x + 8.0,
                y: bounds.y + bounds.height - tile::METER_BOTTOM,
                width: (bounds.width - 16.0).max(0.0),
                height: tile::METER,
            },
            ring: bounds.shrink(3.0),
        }
    }

    /// The rounded meter fill width for a level clamped to 0–100%.
    #[must_use]
    pub fn meter(&self, level: f32) -> Rectangle {
        let level = if level.is_finite() {
            level.clamp(0.0, 100.0)
        } else {
            0.0
        };
        Rectangle {
            width: round_ties_up_f32(self.meter_track.width * level / 100.0),
            ..self.meter_track
        }
    }
}

/// `fillMode: Image.PreserveAspectFit`: `width × height` scaled to fit
/// `area`, centred.
#[must_use]
pub fn fit(area: Rectangle, width: u32, height: u32) -> Rectangle {
    let (width, height) = (u32_f32(width), u32_f32(height));
    if width <= 0.0 || height <= 0.0 || area.width <= 0.0 || area.height <= 0.0 {
        return Rectangle::new(area.center(), Size::ZERO);
    }
    let scale = (area.width / width).min(area.height / height);
    let size = Size::new(width * scale, height * scale);
    Rectangle::new(
        Point::new(
            area.x + (area.width - size.width) / 2.0,
            area.y + (area.height - size.height) / 2.0,
        ),
        size,
    )
}

/// A face dimension as a coordinate (faces are at most 4096 px a side).
pub(crate) fn u32_f32(value: u32) -> f32 {
    u16::try_from(value).map_or(f32::from(u16::MAX), f32::from)
}

/// Draws `face` into `bounds` with a fill mode (`fit` true = preserve
/// aspect, false = stretch), optionally faded.
pub(crate) fn draw_face(
    renderer: &mut iced::Renderer,
    face: &FaceImage,
    bounds: Rectangle,
    preserve_aspect: bool,
    opacity: f32,
    pixel_exact: bool,
) {
    let target = if preserve_aspect {
        fit(bounds, face.width(), face.height())
    } else {
        bounds
    };
    let source_height = u32_f32(face.height());
    for band in face.bands() {
        let y = target.y + u32_f32(band.first_row) / source_height * target.height;
        let height = u32_f32(band.height) / source_height * target.height;
        let band_target = Rectangle::new(Point::new(target.x, y), Size::new(target.width, height));
        // clone: an image handle is a reference-counted view of one safe upload band.
        let image = image_core::Image::new(band.handle.clone()).opacity(opacity);
        let image = if pixel_exact {
            image
                .filter_method(image_core::FilterMethod::Nearest)
                .snap(true)
        } else {
            image
        };
        renderer.draw_image(image, band_target, bounds);
    }
}

/// Covers the square image corners outside the key's rounded silhouette.
/// The face itself cannot be rounded by iced's image primitive, so this is
/// painted in the decoration layer above it.
fn paint_face_corner_mask(
    renderer: &mut iced::Renderer,
    bounds: Rectangle,
    radius: f32,
    color: Color,
) {
    let mut frame = canvas::Frame::new(renderer, bounds.size());
    let mask = canvas::Path::new(|path| {
        path.rectangle(Point::ORIGIN, bounds.size());
        path.rounded_rectangle(
            Point::ORIGIN,
            bounds.size(),
            iced::border::Radius::from(radius),
        );
    });
    frame.fill(
        &mask,
        canvas::Fill {
            style: canvas::Style::Solid(color),
            rule: canvas::fill::Rule::EvenOdd,
        },
    );
    let mask = frame.into_geometry();
    renderer.with_translation(Vector::new(bounds.x, bounds.y), |renderer| {
        renderer.draw_geometry(mask);
    });
}

/// One key's landing-morph outline, in the coordinates of the canvas that
/// places the keys: the rectangle and corner radius of its centre line, its
/// stroke width and colour (opacity applied).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LandingOutline {
    pub bounds: Rectangle,
    pub radius: f32,
    pub width: f32,
    pub color: Color,
}

/// Every key's landing-morph outline in one layer:
/// the keys suppress their own edges while the morph runs, and the canvas
/// stacks this above them instead of each key opening a layer of its own.
/// Each outline is stroked exactly as the set-up hero strokes its keys, so
/// the landing's first live frame matches the overlay's last.
#[derive(Clone, Debug, PartialEq)]
pub struct XLandingOutlines {
    outlines: Vec<LandingOutline>,
    size: Size,
}

impl XLandingOutlines {
    /// `outlines` in a canvas of `size`.
    #[must_use]
    pub const fn new(outlines: Vec<LandingOutline>, size: Size) -> Self {
        Self { outlines, size }
    }

    #[must_use]
    pub fn into_element<'a, Message: 'a>(self) -> Element<'a, Message> {
        Element::new(self)
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for XLandingOutlines {
    fn size(&self) -> Size<Length> {
        Size::new(
            Length::Fixed(self.size.width),
            Length::Fixed(self.size.height),
        )
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::Node::new(limits.resolve(
            Length::Fixed(self.size.width),
            Length::Fixed(self.size.height),
            self.size,
        ))
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if self.outlines.iter().all(|outline| outline.color.a <= 0.0) {
            return;
        }
        // The hero strokes fractional paths inside a whole-pixel canvas
        // translation; do the same so both rasterise identically. The frame
        // clips to its size, so it keeps a margin for the widest stroke's
        // outer half.
        let spill = super::style::outline_spill(
            self.outlines
                .iter()
                .map(|outline| outline.width)
                .fold(0.0, f32::max),
        );
        let origin = Point::new(bounds.x.floor() - spill, bounds.y.floor() - spill);
        // Both spills plus the whole pixel the frame's clip may snap away.
        let margin = 2.0 * spill + 1.0;
        let mut frame = canvas::Frame::new(renderer, bounds.size() + Size::new(margin, margin));
        for outline in self.outlines.iter().filter(|outline| outline.color.a > 0.0) {
            let path = canvas::Path::rounded_rectangle(
                Point::new(
                    bounds.x + outline.bounds.x - origin.x,
                    bounds.y + outline.bounds.y - origin.y,
                ),
                outline.bounds.size(),
                iced::border::Radius::from(outline.radius.max(0.0)),
            );
            frame.stroke(
                &path,
                canvas::Stroke::default()
                    .with_width(outline.width)
                    .with_color(outline.color),
            );
        }
        let geometry = frame.into_geometry();
        let Some(layer) = bounds.expand(spill).intersection(viewport) else {
            return;
        };
        renderer.with_layer(layer, |renderer| {
            renderer.with_translation(Vector::new(origin.x, origin.y), |renderer| {
                renderer.draw_geometry(geometry);
            });
        });
    }
}

#[derive(Debug, Default)]
struct KeyState {
    gesture: DragGesture,
    hovered: bool,
    /// The scroll translation iced last passed to `overlay`: widget
    /// coordinates plus this are window-logical.
    translation: Vector,
}

struct KeyWidget<'a> {
    key: XDeckKey<'a>,
    /// The skin's decorations for the key's state.
    style: KeyTileStyle,
    /// Glyph, title (or a placeholder) and the preview error, in that order.
    children: [Element<'a, DeckKeyEvent>; 3],
}

impl KeyWidget<'_> {
    /// The tile's fill (`color`), as the dump reports it.
    fn fill(&self) -> Color {
        if self.key.empty {
            self.key
                .device_faces
                .map_or_else(|| tile::fill(&self.key.roles, true), |device| device.key)
        } else {
            self.key
                .device_fill
                .unwrap_or_else(|| tile::fill(&self.key.roles, false))
        }
    }

    /// The tile's rounded ground: the device's fill.
    fn ground(&self) -> crate::om::control::Decoration {
        crate::om::control::Decoration::empty(crate::om::control::Target::Whole)
            .paint(Some(crate::om::control::Paint::Fixed(self.fill())))
            .radius(self.radius())
    }

    fn radius(&self) -> f32 {
        self.key.skin.style().hero(self.key.skin).key_radius
    }

    /// The key's one outline, outside its face,
    /// while no landing morph strokes it in the shared layer.
    fn outline(&self, bounds: Rectangle) -> Option<(Rectangle, crate::om::control::Decoration)> {
        if self.landing_morph().is_some() {
            return None;
        }
        let mut stroke = self.key.outline(&self.style);
        stroke.color = faded(stroke.color, self.key.affordances_alpha);
        Some(super::style::outline_quad(bounds, stroke, self.radius()))
    }

    /// Above a device key's face: the corner mask that rounds the face.
    fn paint_face_mask(&self, renderer: &mut iced::Renderer, bounds: Rectangle, opacity: f32) {
        if self.key.face.is_some()
            && let Some(device) = self.key.device_faces
        {
            paint_face_corner_mask(
                renderer,
                bounds,
                self.radius(),
                faded(device.chassis, opacity),
            );
        }
    }

    fn geometry(bounds: Rectangle) -> KeyGeometry {
        KeyGeometry::new(bounds)
    }

    fn landing_morph(&self) -> Option<Color> {
        self.key.landing_morph_in(&self.style)
    }

    fn column_visible(&self) -> bool {
        self.key.face.is_none()
    }

    fn error_visible(&self) -> bool {
        self.key.preview_error && self.key.face.is_none()
    }

    fn can_drag(&self) -> bool {
        self.key.interactive && self.key.drag_enabled && !self.key.empty
    }

    fn accessible_name(&self) -> String {
        let number = self.key.index + 1;
        if self.key.empty {
            format!("Empty key {number}")
        } else if self.key.title.is_empty() {
            format!("Key {number}")
        } else {
            // clone: the semantic node owns its name.
            self.key.title.clone()
        }
    }
}

impl Widget<DeckKeyEvent, iced::Theme, iced::Renderer> for KeyWidget<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<KeyState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(KeyState::default())
    }

    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&self.children);
    }

    fn size(&self) -> Size<Length> {
        Size::new(
            Length::Fixed(self.key.size.width),
            Length::Fixed(self.key.size.height),
        )
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        _limits: &layout::Limits,
    ) -> layout::Node {
        let size = self.key.size;
        let column_width = (size.width - 8.0).max(0.0);
        let limits = layout::Limits::new(Size::ZERO, Size::new(column_width, size.height));
        let [glyph_tree, title_tree, error_tree] = tree.children.as_mut_slice() else {
            return layout::Node::new(size);
        };
        let [glyph, title, error] = &mut self.children;
        let glyph = glyph.as_widget_mut().layout(glyph_tree, renderer, &limits);
        let title = title.as_widget_mut().layout(title_tree, renderer, &limits);
        let error = error.as_widget_mut().layout(error_tree, renderer, &limits);
        // `Column { anchors.centerIn: parent; width: parent.width - 8;
        // spacing: 6 }`; an empty title is not laid out.
        let titled = !self.key.title.is_empty();
        let column_height = glyph.size().height
            + if titled {
                6.0 + title.size().height
            } else {
                0.0
            };
        let top = (size.height - column_height) / 2.0;
        let glyph_x = 4.0 + (column_width - glyph.size().width) / 2.0;
        let title_y = top + glyph.size().height + 6.0;
        let error_size = error.size();
        layout::Node::with_children(
            size,
            vec![
                glyph.move_to(Point::new(glyph_x, top)),
                title.move_to(Point::new(4.0, title_y)),
                error.move_to(Point::new(
                    (size.width - error_size.width) / 2.0,
                    (size.height - error_size.height) / 2.0,
                )),
            ],
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one reducer keeps the key's pointer, drag, hover and keyboard gestures coherent"
    )]
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, DeckKeyEvent>,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let can_drag = self.can_drag();
        let state = tree.state.downcast_mut::<KeyState>();
        let copy = self.key.copy;
        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. })
                if self.key.report_hover && !state.gesture.is_pressed() =>
            {
                let hovered = cursor.is_over(bounds);
                if state.hovered != hovered {
                    state.hovered = hovered;
                    shell.publish(DeckKeyEvent::Hovered(hovered));
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right))
                if self.key.interactive && !shell.is_event_captured() =>
            {
                if let Some(position) = cursor.position_over(bounds) {
                    shell.publish(DeckKeyEvent::ContextRequested(Rectangle::new(
                        position + state.translation,
                        Size::ZERO,
                    )));
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if self.key.interactive && !shell.is_event_captured() =>
            {
                if let Some(position) = cursor.position_over(bounds) {
                    state.gesture.press(position);
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.gesture.is_pressed() => {
                let Some(position) = cursor.land().position() else {
                    return;
                };
                match state.gesture.moved(
                    position,
                    CONTROL_DRAG_THRESHOLD,
                    can_drag,
                    state.translation,
                ) {
                    GestureStep::Started { origin, position } => {
                        shell.publish(DeckKeyEvent::DragStarted {
                            origin,
                            position,
                            copy,
                        });
                        // The activation point counts: a hold may follow it.
                        shell.publish(DeckKeyEvent::DragMoved { position, copy });
                    }
                    GestureStep::Moved(position) => {
                        shell.publish(DeckKeyEvent::DragMoved { position, copy });
                    }
                    GestureStep::Nothing | GestureStep::Tap | GestureStep::Finished => {}
                }
                if state.gesture.is_dragging() {
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.gesture.is_pressed() =>
            {
                match state.gesture.release(cursor.is_over(bounds)) {
                    GestureStep::Finished => shell.publish(DeckKeyEvent::DragFinished),
                    GestureStep::Tap => shell.publish(DeckKeyEvent::Tapped),
                    GestureStep::Nothing | GestureStep::Started { .. } | GestureStep::Moved(_) => {}
                }
                shell.capture_event();
            }
            // The pointer leaving the window leaves the key too.
            Event::Mouse(mouse::Event::CursorLeft) => {
                if self.key.report_hover && std::mem::take(&mut state.hovered) {
                    shell.publish(DeckKeyEvent::Hovered(false));
                }
            }
            Event::Window(window::Event::Unfocused) => {
                if self.key.report_hover && std::mem::take(&mut state.hovered) {
                    shell.publish(DeckKeyEvent::Hovered(false));
                }
                if state.gesture.cancel() == GestureStep::Finished {
                    shell.publish(DeckKeyEvent::DragFinished);
                }
            }
            Event::Keyboard(keyboard::Event::KeyPressed { .. })
                if self.key.focused && self.key.interactive && !shell.is_event_captured() =>
            {
                let Some(press) = KeyPress::from_event(event) else {
                    return;
                };
                if press.named() == Some(Named::ContextMenu)
                    || press.named() == Some(Named::F10) && press.modifiers.shift()
                {
                    shell.publish(DeckKeyEvent::ContextRequested(bounds + state.translation));
                    shell.capture_event();
                    return;
                }
                // Modified arrows belong to the Control Desk's container
                // tray shortcuts; leave them for the root key listener.
                if press.modifiers.shift()
                    && self
                        .key
                        .focus
                        .as_ref()
                        .is_some_and(|id| id.0.starts_with("containerTray"))
                {
                    return;
                }
                let Some(intent) = KeyPress::from_event(event).and_then(canvas_key) else {
                    return;
                };
                shell.publish(match intent {
                    CanvasKey::Activate => DeckKeyEvent::Activated,
                    CanvasKey::Page(delta) => DeckKeyEvent::PageRequested(delta),
                    CanvasKey::Move {
                        horizontal,
                        vertical,
                    } => DeckKeyEvent::FocusMove {
                        horizontal,
                        vertical,
                    },
                });
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let geometry = Self::geometry(bounds);
        let look = &self.style;
        let roles = &self.key.roles;
        let (track, level_ink) = self
            .key
            .device_faces
            .map_or_else(|| tile::meter(roles), |device| (device.key, device.accent));
        let opacity = if self.key.drag_source && !self.key.copy {
            look.source_opacity
        } else {
            1.0
        };
        paint_opacity(renderer, bounds, &self.ground(), opacity);
        let visible = bounds.intersection(viewport);
        if let (Some(face), Some(layer)) = (self.key.face, visible) {
            renderer.with_layer(layer, |renderer| {
                draw_face(
                    renderer,
                    face,
                    geometry.preview,
                    true,
                    opacity,
                    self.key.pixel_exact,
                );
            });
        }
        // iced batches primitives by kind inside a layer. Keep every
        // decoration in a later layer so images can never cover the corner
        // mask, the drag washes or the error.
        if let Some(layer) = visible {
            renderer.with_layer(layer, |renderer| {
                self.paint_face_mask(renderer, bounds, opacity);
                // The drag washes sit under the
                // glyph, inside the one outline.
                let wash = if self.key.drop_hot {
                    Some(look.drop_hot_fill)
                } else if self.key.drop_candidate {
                    Some(look.drop_candidate_fill)
                } else {
                    None
                };
                if let Some(wash) = wash {
                    paint(
                        renderer,
                        bounds,
                        &crate::om::control::Decoration::fill(
                            crate::om::control::Target::Whole,
                            crate::om::control::Paint::Fixed(wash),
                        )
                        .radius(self.radius()),
                    );
                }
                let mut children = layout.children().zip(&tree.children).zip(&self.children);
                if self.column_visible() {
                    for ((child_layout, child_tree), child) in children.by_ref().take(2) {
                        child.as_widget().draw(
                            child_tree,
                            renderer,
                            theme,
                            style,
                            child_layout,
                            cursor,
                            viewport,
                        );
                    }
                }
                if let Some(level) = self.key.meter.filter(|level| *level >= 0.0) {
                    fill_bar(renderer, geometry.meter_track, faded(track, opacity));
                    fill_bar(renderer, geometry.meter(level), faded(level_ink, opacity));
                }
                if self.error_visible()
                    && let (Some(child_layout), Some(child_tree), Some(child)) = (
                        layout.children().nth(2),
                        tree.children.get(2),
                        self.children.get(2),
                    )
                {
                    child.as_widget().draw(
                        child_tree,
                        renderer,
                        theme,
                        style,
                        child_layout,
                        cursor,
                        viewport,
                    );
                }
            });
        }
        // The outline lies outside the face and partly outside the key, so
        // it has a layer of its own that reaches past the key as far as its
        // stroke does, but never past the visible viewport.
        if let Some((outline_box, outline)) = self.outline(bounds) {
            let spill = super::style::outline_spill(self.key.outline(&self.style).width);
            if let Some(layer) = bounds.expand(spill).intersection(viewport) {
                renderer.with_layer(layer, |renderer| {
                    paint_opacity(renderer, outline_box, &outline, opacity);
                });
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "key children are reported in display order"
    )]
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let bounds = layout.bounds();
        let geometry = Self::geometry(bounds);
        let (meter_track, meter_level) = tile::meter(&self.key.roles);
        let hot_fill = if self.key.drop_hot {
            self.style.drop_hot_fill
        } else {
            Color::TRANSPARENT
        };
        let outline_stroke = self.key.outline(&self.style);
        let (outline_box, _) = super::style::outline_quad(bounds, outline_stroke, self.radius());
        let outline_radius = self.radius() + outline_stroke.width;
        let current = self.key.current || self.key.drop_hot;
        let column = self.column_visible();
        let error_visible = self.error_visible();
        let titled = !self.key.title.is_empty();
        let mut semantics = Semantics::new("XDeckKey", Role::Button);
        semantics.object_name.clone_from(&self.key.object_name);
        semantics.name = Some(self.accessible_name());
        if titled {
            // The `XDeckKey` dump includes `title` even
            // when a rendered face suppresses the separate title child.
            // clone: the semantic snapshot owns its title independently of the key model.
            semantics.state.title = Some(self.key.title.clone());
        }
        semantics.state.color = Some(SemanticColor::from_iced(self.fill()));
        semantics.state.radius = Some(0.0);
        semantics.state.clip = true;
        semantics.state.active_focus = self.key.focused;
        semantics.state.enabled = self.key.interactive;
        semantics.state.opacity = f64::from(if self.key.drag_source && !self.key.copy {
            self.style.source_opacity
        } else {
            1.0
        });
        semantics.actions.press = self.key.interactive;
        semantics.actions.focus = self.key.interactive;
        semantics.focus.clone_from(&self.key.focus);
        if self.key.interactive {
            semantics.drop_target.clone_from(&self.key.drop_target);
        }
        semantics.accessible.selected = Some(self.key.selected);
        let (face_source, meter) = (
            self.key.face.map(|face| face.source().to_owned()),
            self.key.meter.filter(|level| *level >= 0.0),
        );
        let layouts: Vec<Layout<'_>> = layout.children().collect();
        let (
            [glyph_tree, title_tree, error_tree],
            [glyph, title, error],
            [glyph_layout, title_layout, error_layout],
        ) = (
            tree.children.as_mut_slice(),
            &mut self.children,
            layouts.as_slice(),
        )
        else {
            operation.custom(None, bounds, &mut semantics);
            return;
        };
        operation.custom(None, bounds, &mut semantics);
        operation.traverse(&mut |operation| {
            if let Some(source) = &face_source {
                let mut image = Semantics::new("QQuickImage", Role::Image);
                image.object_name = Some("keyRenderedPreview".to_owned());
                // clone: the semantic node owns its copy of the URL.
                image.state.source = Some(source.clone());
                operation.custom(None, geometry.preview, &mut image);
            }
            if column {
                let top = glyph_layout.bounds().y;
                let last = if titled { title_layout } else { glyph_layout };
                let bottom = last.bounds().y + last.bounds().height;
                let column_bounds = Rectangle::new(
                    Point::new(bounds.x + 4.0, top),
                    Size::new((bounds.width - 8.0).max(0.0), bottom - top),
                );
                operation.custom(None, column_bounds, &mut node("QQuickColumn", None));
                operation.traverse(&mut |operation| {
                    glyph
                        .as_widget_mut()
                        .operate(glyph_tree, *glyph_layout, renderer, operation);
                    if titled {
                        title.as_widget_mut().operate(
                            title_tree,
                            *title_layout,
                            renderer,
                            operation,
                        );
                    }
                });
            }
            if let Some(level) = meter {
                let mut track = rectangle_semantics(Some("keyMeterTrack"), meter_track);
                operation.custom(None, geometry.meter_track, &mut track);
                operation.traverse(&mut |operation| {
                    let mut bar = rectangle_semantics(Some("keyMeter"), meter_level);
                    operation.custom(None, geometry.meter(level), &mut bar);
                });
            }
            operation.custom(
                None,
                bounds,
                &mut rectangle_semantics(Some("keyDropMarker"), hot_fill),
            );
            // The one outline, its colour and whether it is the
            // current slot's.
            let mut outline = rectangle_semantics(Some("keyOutline"), outline_stroke.color);
            outline.state.highlighted = Some(current);
            outline.state.radius = Some(f64::from(outline_radius));
            operation.custom(None, outline_box, &mut outline);
            if error_visible {
                error
                    .as_widget_mut()
                    .operate(error_tree, *error_layout, renderer, operation);
            }
        });
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if self.key.interactive && cursor.is_over(layout.bounds()) {
            mouse::Interaction::Idle
        } else {
            mouse::Interaction::None
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        _layout: Layout<'b>,
        _renderer: &iced::Renderer,
        _viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, DeckKeyEvent, iced::Theme, iced::Renderer>> {
        tree.state.downcast_mut::<KeyState>().translation = translation;
        None
    }
}

/// A borderless bar (the meter's track and level).
fn fill_bar(renderer: &mut iced::Renderer, bounds: Rectangle, color: Color) {
    paint(
        renderer,
        bounds,
        &crate::om::control::Decoration::empty(crate::om::control::Target::Whole)
            .paint(Some(crate::om::control::Paint::Fixed(color))),
    );
}

#[cfg(test)]
#[path = "key_tests.rs"]
mod tests;
