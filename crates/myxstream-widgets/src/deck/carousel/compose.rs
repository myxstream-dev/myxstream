//! CPU composition of a page face for the carousel's warped planes
//! (the page face, key PNGs + frame, is composed with
//! tiny-skia, then perspective-warped on the CPU).
//!
//! A [`FaceSpec`] is the page as the live face draws it (the `livePage`
//! delegate): a centred column
//! of the key grid and the touch strip. [`compose_page`] paints it into a
//! premultiplied tiny-skia pixmap at the window's scale, with the keys'
//! deckd faces, the empty keys' dashed outlines, and the glyph, title and
//! dial-label lines rasterised from the product font through iced's
//! cosmic-text font system. It also records the semantic nodes
//! for a neighbour face, in page coordinates, which the carousel projects.
//!
//! Composition is CPU rendering, so the app runs it off the async threads
//! whenever a page's content changes; the per-frame work is
//! only the warp ([`super::warp`]).
//!
//! `layout` defines the face inputs and geometry.
//! `surface` draws the face primitives and text into a pixmap.
//! `tests` covers composition and elision.

mod layout;
mod surface;

pub use layout::{FaceInfoBar, FaceKey, FaceLayout, FaceSpec, FaceStrip, FaceZone, PlaneOutlines};
use surface::{Canvas, TextLine};

use std::sync::atomic::{AtomicU64, Ordering};

use iced::advanced::graphics::text::{cosmic_text, font_system};
use iced::{Color, Point, Rectangle, Size};
use myxstream_core::deck_geometry as core_deck_geometry;
use myxstream_core::skin::Tokens;
use tiny_skia::Pixmap;

use super::projection::Homography;
use crate::audio::support::{role_color, round_ties_up_f32};
use crate::deck::DeviceFaceColors;
use crate::deck::device_geometry::{DialGeometry, device_geometry};
use crate::deck::face::FaceImage;
use crate::deck::hero::{DIAL_EDGE_WIDTH, DIAL_LABEL_MIN, DIAL_LABEL_SCALE, DIAL_POINTER_WIDTH};
use crate::deck::key::{KeyGeometry, tile};
use crate::deck::nodes::{image_node, node, text_width};
use crate::deck::strip::{StripGeometry, device};
use crate::deck::style::DashStyle;
use crate::semantics::{Role, SemanticColor, Semantics};
use crate::text::{TextRole, resolve_family, shaper_family};
use crate::theme::{Roles, Skin};

/// A semantic node of a composed face, in page coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceNode {
    pub semantics: Semantics,
    pub bounds: Rectangle,
    pub children: Vec<FaceNode>,
}

impl FaceNode {
    fn leaf(semantics: Semantics, bounds: Rectangle) -> Self {
        Self {
            semantics,
            bounds,
            children: Vec::new(),
        }
    }
}

static NEXT_RASTER: AtomicU64 = AtomicU64::new(1);

/// A composed page (or New page slot) plane.
#[derive(Clone, Debug)]
pub struct FaceRaster {
    id: u64,
    source: RasterSource,
    page: Size,
    scale: f32,
    pixmap: Pixmap,
    /// The same physical front without transition affordances. Drawing this
    /// below the complete raster lets the current authoring front fade its
    /// copy without fading its opaque grounds or decoded faces.
    base: Option<Box<FaceRaster>>,
    key_faces: Vec<Option<FaceImage>>,
    strip_faces: Vec<Option<FaceImage>>,
    info_bar_face: Option<FaceImage>,
    touch_tint: [bool; 2],
    touch_colour: Option<Color>,
    nodes: Vec<FaceNode>,
    outlines: PlaneOutlines,
}

/// The composition which supplied a carousel page raster.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum RasterSource {
    /// The authoring preview is the fallback before a published table exists.
    #[default]
    Authoring,
    /// A held `deck.device.getFrames` table supplied the visible faces.
    Live {
        table: String,
        generation: u64,
        /// Authored slots drawn as their text fallback (a page raster never
        /// loses resolved slots).
        unresolved: u8,
        /// The table's controls per slot, as one value: a raster from
        /// another control set may replace this one regardless.
        controls: u64,
    },
}

impl RasterSource {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Authoring => "authoring",
            Self::Live { .. } => "live",
        }
    }
}

impl FaceRaster {
    fn new(page: Size, scale: f32, nodes: Vec<FaceNode>) -> Option<Self> {
        let pixmap = Pixmap::new(physical(page.width, scale), physical(page.height, scale))?;
        Some(Self {
            id: NEXT_RASTER.fetch_add(1, Ordering::Relaxed),
            source: RasterSource::Authoring,
            page,
            scale,
            pixmap,
            base: None,
            key_faces: Vec::new(),
            strip_faces: Vec::new(),
            info_bar_face: None,
            touch_tint: [false; 2],
            touch_colour: None,
            nodes,
            outlines: PlaneOutlines::default(),
        })
    }

    /// The device face's outlines, which the carousel strokes in screen
    /// space. Empty for a generic specimen face, whose
    /// outlines stay in its pixels.
    #[must_use]
    pub const fn outlines(&self) -> &PlaneOutlines {
        &self.outlines
    }

    /// A process-unique identity: the warp cache's key.
    #[must_use]
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Whether published live pixels or an authoring preview supplied this raster.
    #[must_use]
    pub const fn source(&self) -> &RasterSource {
        &self.source
    }

    /// Attach the composition source after the pixels have been produced.
    #[must_use]
    pub fn with_source(mut self, source: RasterSource) -> Self {
        self.source = source;
        self
    }

    /// The plane's logical size (page = face + frame padding).
    #[must_use]
    pub const fn page(&self) -> Size {
        self.page
    }

    /// Physical pixels per logical pixel.
    #[must_use]
    pub const fn scale(&self) -> f32 {
        self.scale
    }

    /// Premultiplied RGBA8, row-major.
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        self.pixmap.data()
    }

    /// The same front without empty-slot and dial fallback copy.
    #[must_use]
    pub const fn base(&self) -> Option<&Self> {
        match &self.base {
            Some(base) => Some(base),
            None => None,
        }
    }

    /// Decoded key faces carried by this composed front.
    #[must_use]
    pub fn key_faces(&self) -> &[Option<FaceImage>] {
        &self.key_faces
    }

    /// Decoded touch-strip faces carried by this composed front.
    #[must_use]
    pub fn strip_faces(&self) -> &[Option<FaceImage>] {
        &self.strip_faces
    }

    /// Decoded Neo Infobar face carried by this composed front.
    #[must_use]
    pub const fn info_bar_face(&self) -> Option<&FaceImage> {
        self.info_bar_face.as_ref()
    }

    /// Neo touch points carried by this composed front.
    #[must_use]
    pub const fn touch_tint(&self) -> [bool; 2] {
        self.touch_tint
    }

    /// Published Neo touch-point colour carried by this composed front.
    #[must_use]
    pub const fn touch_colour(&self) -> Option<Color> {
        self.touch_colour
    }

    #[must_use]
    pub fn pixel_size(&self) -> (u32, u32) {
        (self.pixmap.width(), self.pixmap.height())
    }

    /// The face's semantic nodes, page coordinates.
    #[must_use]
    pub fn nodes(&self) -> &[FaceNode] {
        &self.nodes
    }

    /// Build a one-logical-pixel-per-source-pixel raster from straight RGBA.
    /// Used by the carousel shadow texture before its projective warp.
    pub(crate) fn from_straight_rgba(page: Size, rgba: &[u8]) -> Option<Self> {
        let mut raster = Self::new(page, 1.0, Vec::new())?;
        if rgba.len() != raster.pixmap.data().len() {
            return None;
        }
        for (target, source) in raster
            .pixmap
            .pixels_mut()
            .iter_mut()
            .zip(rgba.as_chunks::<4>().0)
        {
            *target = tiny_skia::ColorU8::from_rgba(source[0], source[1], source[2], source[3])
                .premultiply();
        }
        Some(raster)
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "plane sizes are small and positive, clamped before the cast"
)]
fn physical(logical: f32, scale: f32) -> u32 {
    (logical * scale).ceil().clamp(1.0, 8192.0) as u32
}

/// A type role's pixel size, as the live face's `OmText` reads it.
fn role_pixels(role: TextRole, tokens: &Tokens) -> f32 {
    f32::from(u16::try_from(role.pixels(tokens)).unwrap_or(u16::MAX))
}

fn rectangle_node(object_name: Option<&str>, color: Color) -> Semantics {
    let mut semantics = Semantics::new("QQuickRectangle", Role::Generic);
    semantics.object_name = object_name.map(str::to_owned);
    semantics.state.color = Some(SemanticColor::from_iced(color));
    semantics.state.radius = Some(0.0);
    semantics
}

fn disabled(mut semantics: Semantics) -> Semantics {
    semantics.state.enabled = false;
    semantics
}

/// Composes one page face at `scale` (the window's device pixel ratio).
/// `None` only when the plane is empty or absurdly large.
#[must_use]
pub fn compose_page(spec: &FaceSpec, tokens: &Tokens, scale: f32) -> Option<FaceRaster> {
    compose_page_layer(spec, tokens, scale, true)
}

/// Composes the current page together with the ground-and-face layer needed
/// while a set-up transition fades its authoring affordances.
#[must_use]
pub fn compose_page_with_base(spec: &FaceSpec, tokens: &Tokens, scale: f32) -> Option<FaceRaster> {
    let mut raster = compose_page(spec, tokens, scale)?;
    raster.base = compose_page_layer(spec, tokens, scale, false).map(Box::new);
    Some(raster)
}

#[expect(
    clippy::too_many_lines,
    reason = "one composition pass keeps its raster, semantics and screen-space outlines in step"
)]
fn compose_page_layer(
    spec: &FaceSpec,
    tokens: &Tokens,
    scale: f32,
    affordances: bool,
) -> Option<FaceRaster> {
    let roles = &Roles::from_tokens(tokens);
    let layout = FaceLayout::new(spec);
    let page_id = spec.page_id.as_str();
    let mut raster = FaceRaster::new(layout.page, scale, Vec::new())?;
    raster.key_faces = spec
        .keys
        .iter()
        .map(|key| key.face.clone()) // clone: the composed front retains decoded faces for a later hand-over.
        .collect();
    raster.strip_faces = spec.strip.as_ref().map_or_else(Vec::new, |strip| {
        strip
            .zones
            .iter()
            .map(|zone| zone.face.clone()) // clone: the composed front retains decoded strip faces for a later hand-over.
            .collect()
    });
    if let Some(bar) = &spec.info_bar {
        raster.info_bar_face.clone_from(&bar.face);
        raster.touch_tint = bar.touch_tint;
        raster.touch_colour = bar.touch_colour;
    }
    let mut canvas = Canvas {
        pixmap: &mut raster.pixmap,
        scale,
        face: resolve_family(&tokens.typography),
        family: tokens.typography.family,
    };
    // `pageFrame`: the plane's ground; its 1 px border is the warp's, so a
    // hold can turn it accent without recomposing.
    if spec.model.is_none() && spec.geometry.is_none() {
        canvas.fill(Rectangle::with_size(layout.page), roles.bg);
    } else if let Some(device) = spec.device_faces {
        let radius = spec
            .geometry
            .as_ref()
            .map(|geometry| geometry.chassis_corner_radius)
            .or_else(|| {
                spec.model
                    .and_then(|model| device_geometry(model, spec.face.width))
                    .map(|geometry| geometry.chassis_corner_radius)
            })
            .unwrap_or(0.0);
        canvas.fill_rounded(layout.face, radius, device.chassis);
    }
    // A face's pixels carry grounds and faces
    // only; a device face's outlines are recorded for the screen-space
    // pass. Generic specimen faces (no device colours) carry none.
    let mut outlines = PlaneOutlines::default();
    let keys = paint_keys(
        &mut canvas,
        spec,
        &layout,
        roles,
        tokens,
        affordances,
        &mut outlines,
    );
    let strip = spec
        .strip
        .as_ref()
        .zip(layout.strip.as_ref())
        .map(|(strip, geometry)| {
            outlines.strip = Some((
                geometry.display,
                geometry.zones.iter().skip(1).map(|zone| zone.x).collect(),
            ));
            paint_strip(
                &mut canvas,
                strip,
                geometry,
                roles,
                tokens,
                &StripPaintOptions {
                    page_id,
                    device_faces: spec.device_faces,
                    show_labels: spec.model.is_none() && spec.geometry.is_none(),
                    affordances,
                },
            )
        });
    let info_bar = compose_info_bar(&mut canvas, spec, tokens, &mut outlines);
    paint_dials(
        &mut canvas,
        &layout.dials,
        roles,
        spec.device_faces,
        affordances,
    );
    outlines.dials.extend(layout.dials.iter().map(|dial| {
        Rectangle::new(
            Point::new(dial.centre.x - dial.radius, dial.centre.y - dial.radius),
            Size::new(dial.radius * 2.0, dial.radius * 2.0),
        )
    }));
    let grid = FaceNode {
        semantics: disabled(node(
            "QQuickGrid",
            Some(&format!("previewKeyGrid_{page_id}")),
        )),
        bounds: layout.grid,
        children: keys,
    };
    let mut column_children = vec![grid];
    column_children.extend(strip);
    column_children.extend(info_bar);
    let column = FaceNode {
        semantics: disabled(node("QQuickColumn", None)),
        bounds: layout.column,
        children: column_children,
    };
    let delegate = FaceNode {
        semantics: disabled(node("QQuickItem", None)),
        bounds: layout.face,
        children: vec![column],
    };
    raster.nodes = vec![FaceNode {
        semantics: disabled(node("QQuickLoader", Some(&format!("pageFace_{page_id}")))),
        bounds: layout.face,
        children: vec![delegate],
    }];
    if spec.device_faces.is_some() {
        raster.outlines = outlines;
    }
    Some(raster)
}

/// Every key of the face, recording each key's box for the screen-space
/// outline pass.
fn paint_keys(
    canvas: &mut Canvas<'_>,
    spec: &FaceSpec,
    layout: &FaceLayout,
    roles: &Roles,
    tokens: &Tokens,
    affordances: bool,
    outlines: &mut PlaneOutlines,
) -> Vec<FaceNode> {
    let page_id = spec.page_id.as_str();
    let mut keys = Vec::with_capacity(spec.keys.len());
    for (index, (key, bounds)) in spec.keys.iter().zip(&layout.keys).enumerate() {
        keys.push(paint_key(
            canvas,
            key,
            *bounds,
            roles,
            spec.device_faces,
            tokens,
            affordances,
            &format!("previewKey_{page_id}_{index}"),
        ));
        outlines.keys.push(*bounds);
    }
    keys
}

/// Neo's bar on a face with a window and no strip, recording its box
/// and its touch points' for the screen-space pass (only the window is
/// stroked).
fn compose_info_bar(
    canvas: &mut Canvas<'_>,
    spec: &FaceSpec,
    tokens: &Tokens,
    outlines: &mut PlaneOutlines,
) -> Option<FaceNode> {
    let bar = spec.info_bar.as_ref().filter(|_| spec.strip.is_none())?;
    let geometry = spec.geometry.as_ref()?;
    let display = geometry.display?;
    let device = spec.device_faces?;
    let outline = spec.model.and_then(|model| {
        core_deck_geometry::geometry(model).display.map(|native| {
            Rectangle::new(
                display.position(),
                Size::new(
                    display.width,
                    round_ties_up_f32(
                        display.width * f32::from(native.size.height)
                            / f32::from(native.size.width.max(1)),
                    ),
                ),
            )
        })
    });
    outlines.info_bar = Some(outline.unwrap_or(display));
    outlines.touch_points.clone_from(&geometry.sensor_displays);
    Some(paint_info_bar(
        canvas,
        bar,
        display,
        &geometry.sensor_displays,
        device,
        tokens,
    ))
}

// `myxstream-render` `presentation::render_info_bar`: text from 2.5 % to
// 97.5 % of the bar's width, centred between 8 % insets.
const INFO_BAR_INSET_X: f32 = 0.025;
const ELLIPSIS: char = '\u{2026}';
const ELLIPSIS_STR: &str = "\u{2026}";

/// Neo's information bar on a composed face: the strip ground, the page name
/// left and elided, "N of M" right, and the two touch points' tints. Its box
/// and the touch points' edges are screen-space outlines.
fn paint_info_bar(
    canvas: &mut Canvas<'_>,
    bar: &FaceInfoBar,
    display: Rectangle,
    sensors: &[Rectangle],
    device: DeviceFaceColors,
    tokens: &Tokens,
) -> FaceNode {
    canvas.fill(display, device.strip);
    for (index, sensor) in sensors.iter().enumerate() {
        let lit = bar.touch_tint.get(index).copied().unwrap_or(false);
        let tint = if lit { device.accent } else { device.strip };
        canvas.fill(*sensor, bar.touch_colour.unwrap_or(tint));
    }
    if bar.face.is_none() && bar.empty {
        // An empty slot is a blank window, as the device shows it.
        let mut semantics = disabled(Semantics::new("NeoInfoBar", Role::Group));
        semantics.object_name = Some("neoInfoBar".to_owned());
        return FaceNode {
            semantics,
            bounds: display,
            children: Vec::new(),
        };
    }
    if let Some(face) = &bar.face {
        // The slot's live face fills the window, as a dial's face
        // fills its segment.
        canvas.image(face, display, false);
        let mut semantics = disabled(Semantics::new("NeoInfoBar", Role::Group));
        semantics.object_name = Some("neoInfoBar".to_owned());
        semantics.state.source = Some(face.source().to_owned());
        return FaceNode {
            semantics,
            bounds: display,
            children: Vec::new(),
        };
    }
    let pixels = role_pixels(TextRole::Body, tokens);
    let inset = round_ties_up_f32(display.width * INFO_BAR_INSET_X);
    let top = display.y + (display.height - pixels * 1.2) / 2.0;
    let mut children = Vec::new();
    let count_width = if let Some((number, count)) = bar.position {
        let label = format!("{number} of {count}");
        let width = text_width(&label, pixels);
        let area = Rectangle::new(
            Point::new(display.x + display.width - inset - width, top),
            Size::new(width, pixels * 1.2),
        );
        let text = info_bar_line(&label, pixels, device.ink);
        canvas.text(&text, area);
        children.push(text.node(canvas.family, Some("neoInfoBarPageCount"), area));
        width + inset
    } else {
        0.0
    };
    let available = (display.width - 2.0 * inset - count_width).max(0.0);
    let name = elide_to(&bar.name, pixels, available);
    let area = Rectangle::new(
        Point::new(display.x + inset, top),
        Size::new(available, pixels * 1.2),
    );
    let text = info_bar_line(&name, pixels, device.ink);
    canvas.text(&text, area);
    children.insert(
        0,
        text.node(canvas.family, Some("neoInfoBarPageName"), area),
    );
    let mut semantics = disabled(Semantics::new("NeoInfoBar", Role::Group));
    semantics.object_name = Some("neoInfoBar".to_owned());
    FaceNode {
        semantics,
        bounds: display,
        children,
    }
}

/// One line of Neo's bar: the renderer's 600 weight, left-aligned.
fn info_bar_line(content: &str, pixels: f32, ink: Color) -> TextLine<'_> {
    TextLine {
        content,
        pixels,
        leading: 1.2,
        bold: true,
        color: ink,
        centre: false,
        wrap: false,
    }
}

/// `text` cut at a grapheme boundary with a trailing ellipsis so it fits
/// `width` at `pixels`, in one pass (the carousel elides its identifiers
/// on every frame).
pub(super) fn elide_to(text: &str, pixels: f32, width: f32) -> String {
    use unicode_segmentation::UnicodeSegmentation as _;
    if text_width(text, pixels) <= width {
        return text.to_owned();
    }
    let room = width - text_width(ELLIPSIS_STR, pixels);
    if room < 0.0 {
        return String::new();
    }
    let mut used = 0.0;
    let mut end = 0;
    for (index, grapheme) in text.grapheme_indices(true) {
        used += text_width(grapheme, pixels);
        if used > room {
            break;
        }
        end = index + grapheme.len();
    }
    format!("{}{ELLIPSIS}", text.get(..end).unwrap_or_default())
}

/// Rasterise one off-chassis page identifier before the ring places it.
/// The transparent raster keeps its front-slot glyph size; the ring rigidly
/// rotates it to the projected top edge without foreshortening it. `bold`
/// draws the heavier weight a light skin asks for, so the small turned
/// glyphs keep their coverage on a light page.
#[must_use]
pub fn compose_ring_identifier(
    label: &str,
    size: Size,
    tokens: &Tokens,
    color: Color,
    scale: f32,
    bold: bool,
) -> Option<FaceRaster> {
    let mut raster = FaceRaster::new(size, scale, Vec::new())?;
    let mut canvas = Canvas {
        pixmap: &mut raster.pixmap,
        scale,
        face: resolve_family(&tokens.typography),
        family: tokens.typography.family,
    };
    let pixels = f32::from(u16::try_from(tokens.typography.caption).unwrap_or(u16::MAX));
    // A stored page name can hold glyphs wider than the 0.6 em the layout
    // reserves (CJK, emoji): the shaped line is elided to the raster rather
    // than clipped at its edge.
    let shown = shaped_elision(label, pixels, size.width, canvas.face, bold);
    canvas.text(
        &TextLine {
            content: &shown,
            pixels,
            leading: 2.0,
            bold,
            color,
            centre: true,
            wrap: false,
        },
        Rectangle::with_size(size),
    );
    Some(raster)
}

/// `label` as shaped in `face` at `pixels` (in the bold weight when `bold`,
/// as it is drawn), or its longest grapheme prefix plus "…" whose shaped
/// width fits `width`.
fn shaped_elision(label: &str, pixels: f32, width: f32, face: &'static str, bold: bool) -> String {
    use unicode_segmentation::UnicodeSegmentation as _;
    if shaped_width(label, pixels, face, bold) <= width {
        return label.to_owned();
    }
    let ends: Vec<usize> = label
        .grapheme_indices(true)
        .map(|(index, grapheme)| index + grapheme.len())
        .collect();
    let candidate = |count: usize| {
        let end = count
            .checked_sub(1)
            .and_then(|last| ends.get(last))
            .copied()
            .unwrap_or(0);
        format!("{}{ELLIPSIS}", label.get(..end).unwrap_or_default())
    };
    // The widest prefix that fits, by bisection over grapheme counts.
    let (mut fits, mut over) = (0, ends.len());
    while over - fits > 1 {
        let middle = fits + (over - fits) / 2;
        if shaped_width(&candidate(middle), pixels, face, bold) <= width {
            fits = middle;
        } else {
            over = middle;
        }
    }
    if fits == 0 && shaped_width(ELLIPSIS_STR, pixels, face, bold) > width {
        return String::new();
    }
    candidate(fits)
}

/// The width of `text` as one unwrapped line shaped in `face` at `pixels`,
/// in the bold weight when `bold`.
fn shaped_width(text: &str, pixels: f32, face: &'static str, bold: bool) -> f32 {
    let Ok(mut fonts) = font_system().write() else {
        return f32::INFINITY;
    };
    let fonts = fonts.raw();
    let metrics = cosmic_text::Metrics::new(pixels, pixels);
    let mut buffer = cosmic_text::Buffer::new(fonts, metrics);
    buffer.set_size(fonts, None, None);
    buffer.set_wrap(fonts, cosmic_text::Wrap::None);
    let weight = if bold {
        cosmic_text::Weight::BOLD
    } else {
        cosmic_text::Weight::NORMAL
    };
    let attributes = cosmic_text::Attrs::new()
        .family(shaper_family(face))
        .weight(weight);
    buffer.set_text(
        fonts,
        text,
        &attributes,
        cosmic_text::Shaping::Advanced,
        None,
    );
    buffer.shape_until_scroll(fonts, false);
    buffer
        .layout_runs()
        .map(|run| run.line_w)
        .fold(0.0, f32::max)
}

/// Map an upright texture rigidly along a projected plane edge.
///
/// Perspective chooses the anchor and rotation, but never scales or
/// foreshortens the texture. `normal_offset` is measured away from the
/// chassis, so an identifier uses half its height plus the identifier gap.
pub(super) fn rigid_ring_homography(
    size: Size,
    anchor: Point,
    edge: [Point; 2],
    normal_offset: f32,
) -> Option<Homography> {
    let direction = edge[1] - edge[0];
    let length = direction.x.hypot(direction.y);
    if length <= f32::EPSILON || size.width <= 0.0 || size.height <= 0.0 {
        return None;
    }
    let mut tangent = direction / length;
    if tangent.x < 0.0 {
        tangent = -tangent;
    }
    let normal = iced::Vector::new(tangent.y, -tangent.x);
    let centre = anchor + normal * normal_offset;
    let half_width = tangent * (size.width * 0.5);
    let half_height = normal * (size.height * 0.5);
    Homography::from_corners(
        Rectangle::with_size(size),
        [
            centre - half_width + half_height,
            centre + half_width + half_height,
            centre + half_width - half_height,
            centre - half_width - half_height,
        ],
    )
}

/// Builds the reusable contact-shadow texture used by the page-ring warp.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "the fixed 128 by 32 texture dimensions are exactly represented by f32"
)]
pub fn compose_contact_shadow_texture(color: Color) -> Option<FaceRaster> {
    let size = Size::new(
        super::super::ring::SHADOW_TEXTURE_WIDTH as f32,
        super::super::ring::SHADOW_TEXTURE_HEIGHT as f32,
    );
    FaceRaster::from_straight_rgba(size, &super::super::ring::contact_shadow_texture(color))
}

fn paint_dials(
    canvas: &mut Canvas<'_>,
    dials: &[DialGeometry],
    roles: &Roles,
    device_faces: Option<DeviceFaceColors>,
    affordances: bool,
) {
    for (index, dial) in dials.iter().enumerate() {
        let accent = device_faces.map_or(roles.accent, |device| device.dial_accent);
        let ink = device_faces.map_or(roles.text_heading, |device| device.dial_ink);
        if let Some(device) = device_faces {
            canvas.fill_circle(dial.centre, dial.radius, device.dial_fill);
        }
        canvas.circle(dial.centre, dial.radius, DIAL_EDGE_WIDTH, accent);
        canvas.line(
            Point::new(dial.centre.x, dial.centre.y - dial.radius * 0.40),
            Point::new(dial.centre.x, dial.centre.y - dial.radius * 0.85),
            DIAL_POINTER_WIDTH,
            ink,
        );
        if !affordances {
            continue;
        }
        let label = format!("Dial {}", index + 1);
        let line = TextLine {
            content: &label,
            pixels: (dial.radius * DIAL_LABEL_SCALE).max(DIAL_LABEL_MIN),
            leading: 1.0,
            bold: false,
            color: ink,
            centre: true,
            wrap: false,
        };
        // The live DeckPlate uses iced's default proportional face here;
        // only product copy elsewhere on the composed plane uses the skin font.
        canvas.text_with_family(
            &line,
            Rectangle::new(
                Point::new(
                    dial.centre.x - dial.radius,
                    dial.centre.y + dial.radius * 0.30 - line.height() * 0.5,
                ),
                Size::new(dial.radius * 2.0, line.height()),
            ),
            cosmic_text::Family::SansSerif,
        );
    }
}

/// A neighbour key's tile ground, the device's and shared with the live
/// key (`key::tile`). Returns the fill the dump reports.
fn paint_tile_ground(
    canvas: &mut Canvas<'_>,
    key: &FaceKey,
    bounds: Rectangle,
    roles: &Roles,
) -> Color {
    let fill = tile::fill(roles, key.empty);
    canvas.fill(bounds, fill);
    fill
}

fn key_glyph_pixels(bounds: Rectangle) -> f32 {
    round_ties_up_f32(bounds.width.min(bounds.height) * 26.0 / 96.0).max(1.0)
}

fn paint_key_content(
    canvas: &mut Canvas<'_>,
    key: &FaceKey,
    bounds: Rectangle,
    geometry: &KeyGeometry,
    ink: Color,
    tokens: &Tokens,
    affordances: bool,
) -> FaceNode {
    if let Some(face) = &key.face {
        canvas.image(face, geometry.preview, true);
        return FaceNode::leaf(
            disabled(image_node(Some("keyRenderedPreview"), face.source())),
            geometry.preview,
        );
    }

    if key.empty && !affordances {
        return FaceNode::leaf(disabled(node("QQuickItem", None)), bounds);
    }

    let glyph = TextLine {
        content: if key.empty { "+" } else { &key.glyph },
        pixels: key_glyph_pixels(bounds),
        leading: 1.0,
        bold: false,
        color: ink,
        centre: true,
        wrap: false,
    };
    let title = TextLine {
        content: &key.title,
        pixels: role_pixels(TextRole::BodySmall, tokens),
        leading: 1.2,
        bold: false,
        color: ink,
        centre: true,
        wrap: true,
    };
    let column_width = (bounds.width - 8.0).max(0.0);
    let title_height = if title.content.is_empty() {
        0.0
    } else {
        6.0 + title
            .bounds(Rectangle::new(Point::ORIGIN, Size::new(column_width, 0.0)))
            .height
    };
    let top = bounds.y + (bounds.height - glyph.height() - title_height) / 2.0;
    let glyph_area = Rectangle::new(
        Point::new(bounds.x + 4.0, top),
        Size::new(column_width, glyph.height()),
    );
    canvas.text(&glyph, glyph_area);
    let mut column = vec![glyph.node(canvas.family, Some("keyGlyph"), glyph_area)];
    if !title.content.is_empty() {
        let title_area = Rectangle::new(
            Point::new(bounds.x + 4.0, top + glyph.height() + 6.0),
            Size::new(column_width, title_height - 6.0),
        );
        canvas.text(&title, title_area);
        column.push(title.node(canvas.family, Some("keyTitle"), title_area));
    }
    FaceNode {
        semantics: disabled(node("QQuickColumn", None)),
        bounds: Rectangle::new(
            Point::new(bounds.x + 4.0, top),
            Size::new(column_width, glyph.height() + title_height),
        ),
        children: column,
    }
}

/// One neighbour key (`interactive: false`): fill,
/// face or glyph and title, meter. Its outline is the plane's.
#[expect(
    clippy::too_many_arguments,
    reason = "the composed key receives its source, resolved palette, type and transition layer"
)]
fn paint_key(
    canvas: &mut Canvas<'_>,
    key: &FaceKey,
    bounds: Rectangle,
    roles: &Roles,
    device_faces: Option<DeviceFaceColors>,
    tokens: &Tokens,
    affordances: bool,
    name: &str,
) -> FaceNode {
    let geometry = KeyGeometry::new(bounds);
    let ink = device_faces.map_or_else(
        || {
            if key.empty {
                tile::empty_mark(roles)
            } else {
                role_color(roles, &key.role).unwrap_or(roles.text_heading)
            }
        },
        |device| device.ink,
    );
    let fill = if key.empty {
        if let Some(device) = device_faces {
            let fill = device.key;
            canvas.fill(bounds, fill);
            fill
        } else {
            paint_tile_ground(canvas, key, bounds, roles)
        }
    } else if let Some(device) = device_faces {
        canvas.fill(bounds, device.key);
        device.key
    } else {
        paint_tile_ground(canvas, key, bounds, roles)
    };
    let content = paint_key_content(canvas, key, bounds, &geometry, ink, tokens, affordances);
    let mut children = vec![content];
    if let Some(level) = key.meter.filter(|level| *level >= 0.0) {
        let (track, level_ink) =
            device_faces.map_or_else(|| tile::meter(roles), |device| (device.key, device.accent));
        canvas.fill(geometry.meter_track, track);
        canvas.fill(geometry.meter(level), level_ink);
        children.push(FaceNode {
            semantics: disabled(rectangle_node(Some("keyMeterTrack"), track)),
            bounds: geometry.meter_track,
            children: vec![FaceNode::leaf(
                disabled(rectangle_node(Some("keyMeter"), level_ink)),
                geometry.meter(level),
            )],
        });
    }
    let mut semantics = disabled(Semantics::new("XDeckKey", Role::Button));
    semantics.object_name = Some(name.to_owned());
    // clone: the dump's `title` belongs to the composed tree.
    semantics.state.title = (!key.title.is_empty()).then(|| key.title.clone());
    semantics.state.color = Some(SemanticColor::from_iced(fill));
    semantics.state.radius = Some(0.0);
    semantics.state.clip = true;
    FaceNode {
        semantics,
        bounds,
        children,
    }
}

/// A neighbour strip (`interactive: false`).
struct StripPaintOptions<'a> {
    page_id: &'a str,
    device_faces: Option<DeviceFaceColors>,
    show_labels: bool,
    affordances: bool,
}

#[expect(
    clippy::too_many_lines,
    reason = "the strip's display, zones and labels are painted and reported in order"
)]
fn paint_strip(
    canvas: &mut Canvas<'_>,
    strip: &FaceStrip,
    geometry: &StripGeometry,
    roles: &Roles,
    tokens: &Tokens,
    options: &StripPaintOptions<'_>,
) -> FaceNode {
    // The display is the device's, shared with the live strip
    // (`strip::device`); its outline and dividers are the plane's.
    let display_fill = options
        .device_faces
        .map_or_else(|| device::display_fill(roles), |face| face.strip);
    canvas.fill(geometry.display, display_fill);
    let mut zones = Vec::with_capacity(strip.zones.len());
    for (index, (zone, bounds)) in strip.zones.iter().zip(&geometry.zones).enumerate() {
        let mut children = Vec::new();
        if let Some(face) = &zone.face {
            canvas.image(face, *bounds, false);
            children.push(FaceNode::leaf(
                disabled(image_node(
                    Some(&format!("touchZonePreview_{index}")),
                    face.source(),
                )),
                *bounds,
            ));
        } else if options.affordances && (zone.occupied || zone.selected) {
            let line = TextLine {
                content: if zone.title.is_empty() {
                    "+"
                } else {
                    &zone.title
                },
                pixels: role_pixels(TextRole::Caption, tokens),
                leading: 1.5,
                bold: false,
                color: options
                    .device_faces
                    .map_or_else(|| device::fallback_ink(roles), |face| face.ink),
                centre: true,
                wrap: false,
            };
            let area = Rectangle::new(
                Point::new(
                    bounds.x + 4.0,
                    bounds.y + (bounds.height - line.height()) / 2.0,
                ),
                Size::new((bounds.width - 8.0).max(0.0), line.height()),
            );
            canvas.text(&line, area);
            children.push(line.node(canvas.family, None, area));
        }
        let mut item = disabled(node(
            "QQuickItem",
            Some(&format!("neighbourTouchZone_{index}")),
        ));
        item.state.clip = true;
        zones.push(FaceNode {
            semantics: item,
            bounds: *bounds,
            children,
        });
    }
    let mut labels = Vec::with_capacity(geometry.labels.len());
    for (index, label) in geometry
        .labels
        .iter()
        .enumerate()
        .filter(|_| options.show_labels && options.affordances)
    {
        let content = format!("◌ Dial {}", index + 1);
        let line = TextLine {
            content: &content,
            pixels: role_pixels(TextRole::BodySmall, tokens),
            leading: 1.5,
            bold: false,
            color: options
                .device_faces
                .map_or_else(|| device::label_ink(roles), |face| face.ink),
            centre: true,
            wrap: false,
        };
        let area = Rectangle::new(
            Point::new(label.x, label.y + (label.height - line.height()) / 2.0),
            Size::new(label.width, line.height()),
        );
        canvas.text(&line, area);
        labels.push(FaceNode {
            semantics: disabled(node("QQuickItem", None)),
            bounds: *label,
            children: vec![line.node(canvas.family, None, area)],
        });
    }
    let mut display = disabled(rectangle_node(Some("touchDisplay"), display_fill));
    display.state.clip = true;
    let labels_row = Rectangle::new(
        Point::new(
            geometry.display.x,
            geometry.display.y + geometry.display.height + crate::deck::strip::LABEL_GAP,
        ),
        Size::new(geometry.display.width, crate::deck::strip::LABEL_HEIGHT),
    );
    let mut semantics = disabled(Semantics::new("XTouchStrip", Role::Group));
    semantics.object_name = Some(format!("previewTouchStrip_{}", options.page_id));
    semantics.state.color = Some(SemanticColor::from_iced(Color::TRANSPARENT));
    semantics.state.radius = Some(0.0);
    let mut children = vec![FaceNode {
        semantics: display,
        bounds: geometry.display,
        children: zones,
    }];
    if options.show_labels {
        children.push(FaceNode {
            semantics: disabled(node("QQuickRow", Some("touchDialLabels"))),
            bounds: labels_row,
            children: labels,
        });
    }
    FaceNode {
        semantics,
        bounds: if options.show_labels {
            Rectangle::new(geometry.display.position(), geometry.size)
        } else {
            geometry.display
        },
        children,
    }
}

/// The New page slot plane: a stage-ground projected ghost with
/// the dashed frame. The ground occludes rear planes; all of its copy is
/// warped with the slot.
#[must_use]
pub fn compose_new_page_slot(page: Size, skin: &Skin, scale: f32) -> Option<FaceRaster> {
    let tokens = skin.tokens();
    let roles = skin.roles();
    let style = skin.style().new_page_slot(skin);
    let mut raster = FaceRaster::new(page, scale, Vec::new())?;
    let bounds = Rectangle::with_size(page);
    let mut canvas = Canvas {
        pixmap: &mut raster.pixmap,
        scale,
        face: resolve_family(&tokens.typography),
        family: tokens.typography.family,
    };
    canvas.fill(bounds, style.ground);
    // A one-pixel source edge can collapse below one screen pixel when the
    // side plane is foreshortened. Keep two source pixels so all four warped
    // edges remain legible at the required 60-degree neighbour angle.
    let projected_frame = DashStyle {
        width: style.frame.width.max(2.0),
        ..style.frame.with_color(roles.border_strong)
    };
    canvas.dashed(bounds, &projected_frame);
    let nodes = new_page_slot_lines(page, roles, tokens)
        .into_iter()
        .map(|(line, area, name)| {
            canvas.text(&line, area);
            line.node(canvas.family, Some(name), area)
        })
        .collect::<Vec<_>>();
    let column_bounds = nodes
        .iter()
        .map(|node| node.bounds)
        .reduce(|a, b| a.union(&b))
        .unwrap_or(bounds);
    raster.nodes = vec![FaceNode {
        semantics: node("QQuickLoader", Some("newPageSlotLoader")),
        bounds,
        children: vec![FaceNode {
            semantics: node("QQuickItem", None),
            bounds,
            children: vec![
                FaceNode::leaf(node("XDashedOutline", Some("newPageSlotFrame")), bounds),
                FaceNode {
                    semantics: node("QQuickColumn", Some("newPageSlotContent")),
                    bounds: column_bounds,
                    children: nodes,
                },
            ],
        }],
    }];
    Some(raster)
}

/// The slot's three centred lines, spacing 8.
fn new_page_slot_lines(
    page: Size,
    roles: &Roles,
    tokens: &Tokens,
) -> Vec<(TextLine<'static>, Rectangle, &'static str)> {
    let pixels = |value: u32| f32::from(u16::try_from(value).unwrap_or(u16::MAX));
    let lines = [
        (
            TextLine {
                content: "+",
                pixels: 32.0,
                leading: 1.0,
                bold: false,
                color: roles.text_secondary,
                centre: true,
                wrap: false,
            },
            "newPageSlotPlus",
        ),
        (
            TextLine {
                content: "New page",
                pixels: pixels(tokens.metrics.subtitle),
                leading: 1.5,
                bold: false,
                color: roles.text_secondary,
                centre: true,
                wrap: false,
            },
            "newPageSlotTitle",
        ),
        (
            TextLine {
                content: "Return creates · Ctrl + D duplicates",
                pixels: pixels(tokens.metrics.body_small),
                leading: 1.5,
                bold: false,
                color: roles.text_secondary,
                centre: true,
                wrap: false,
            },
            "newPageSlotHint",
        ),
    ];
    let total = lines.iter().map(|(line, _)| line.height()).sum::<f32>() + 16.0;
    let mut top = (page.height - total) / 2.0;
    lines
        .into_iter()
        .map(|(line, name)| {
            let area = Rectangle::new(Point::new(0.0, top), Size::new(page.width, line.height()));
            top += line.height() + 8.0;
            (line, area, name)
        })
        .collect()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;
