//! Typed Stream Deck SDK touch-strip layouts.

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "layout coordinates and opacity are clamped to bounded raster dimensions"
)]

use std::sync::Arc;
use std::sync::Mutex;

use myxstream_artwork::{KeyPalette, Raster, Rgba, SourceFormat, admit_embedded_raster};
use myxstream_core::limits::MAX_DECODED_PIXELS;
use myxstream_core::skin::Color;
use resvg::usvg::{self, ImageKind};

use crate::composition::{
    FaceGround, InkBox, blend_pixel, composite, fill_pill, fill_polygon, pixel_offset, resize,
};
use crate::fonts::{FaceWeight, SVG_FONTS, svg_font};
use crate::{RenderError, Renderer};

const AUTHORED_WIDTH: f64 = 200.0;
const AUTHORED_HEIGHT: f64 = 100.0;
const MAX_TEXT: usize = 256;
/// The layout canvas's black, also the ground a yielding layout's
/// scrims are laid in.
const LAYOUT_CANVAS: Rgba = Rgba::new(0, 0, 0, u8::MAX);

mod svg_limits;

/// A decoded-raster lookup supplied by the plugin host. Decoding remains in
/// `myxstream-artwork`; this seam only resolves already admitted values.
pub trait PixmapResolver: std::fmt::Debug + Send + Sync {
    fn resolve(&self, value: &str, size: (u32, u32)) -> Option<Raster>;
}

/// Maximum SVG source size.
pub const MAX_PLUGIN_SVG_BYTES: usize = 4 * 1_024 * 1_024;

/// Rasterise a bounded plugin SVG without accessing external references.
/// Call from a blocking worker under the daemon's decode gate.
#[must_use]
pub fn rasterize_plugin_svg(source: &[u8], width: u32, height: u32) -> Option<Raster> {
    if source.len() > MAX_PLUGIN_SVG_BYTES || width == 0 || height == 0 {
        return None;
    }
    let source = std::str::from_utf8(source).ok()?;
    let document = svg_limits::parse(source).ok()?;
    if !svg_limits::within_xml_expansion(&document) {
        return None;
    }
    let image_budget = Mutex::new(Some((
        MAX_DECODED_PIXELS,
        svg_limits::MAX_EXPANDED_IMAGE_BYTES,
    )));
    let options = usvg::Options {
        font_family: String::from("sans-serif"),
        fontdb: Arc::clone(&SVG_FONTS), // clone: the immutable font database is shared across pictures.
        font_resolver: usvg::FontResolver {
            select_font: Box::new(svg_font),
            select_fallback: usvg::FontResolver::default_fallback_selector(),
        },
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|mime, data, _| {
                let (format, image): (SourceFormat, fn(_) -> _) = match mime {
                    "image/png" => (SourceFormat::Png, ImageKind::PNG),
                    "image/jpeg" | "image/jpg" => (SourceFormat::Jpeg, ImageKind::JPEG),
                    _ => return None,
                };
                let mut remaining = image_budget.lock().ok()?;
                let (pixels, bytes) = (*remaining)?;
                *remaining = bytes.checked_sub(data.len()).and_then(|bytes| {
                    let (actual, decoded_pixels) = admit_embedded_raster(&data).ok()?;
                    if actual != format {
                        return None;
                    }
                    Some((pixels.checked_sub(decoded_pixels)?, bytes))
                });
                remaining.map(|_| image(data))
            }),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_xmltree(&document, &options).ok()?;
    if (*image_budget.lock().ok()?).is_none() || !svg_limits::within_render_tree(tree.root()) {
        return None;
    }
    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
    let tree_size = tree.size();
    let scale = (width as f32 / tree_size.width()).min(height as f32 / tree_size.height());
    let transform = tiny_skia::Transform::from_scale(scale, scale).post_translate(
        (width as f32 - tree_size.width() * scale) / 2.0,
        (height as f32 - tree_size.height() * scale) / 2.0,
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    let mut rgba = pixmap.take();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if alpha == 0 {
            pixel[..3].fill(0);
        } else if alpha < 255 {
            for channel in &mut pixel[..3] {
                *channel =
                    u8::try_from((u16::from(*channel) * 255 + alpha / 2) / alpha).unwrap_or(255);
            }
        }
    }
    Raster::from_rgba8(width, height, rgba).ok()
}

/// One validated SDK colour, including protocol alpha.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayoutColor {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub alpha: u8,
}

/// One SDK gradient stop at a clamped 0…1 position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    pub offset: f64,
    pub color: LayoutColor,
}

/// A solid or positioned left-to-right SDK fill.
#[derive(Clone, Debug, PartialEq)]
pub enum LayoutFill {
    Solid(LayoutColor),
    Gradient(Vec<GradientStop>),
}

impl LayoutColor {
    // The SDK layout definition supplies these colours. They do not come
    // from the deck theme.
    const B2_TRACK: [(f64, Self); 4] = [
        (0.0, Self::new(255, 0, 0, 255)),
        (0.33, Self::new(166, 212, 236, 255)),
        (0.66, Self::new(244, 182, 117, 255)),
        (1.0, Self::new(0, 255, 0, 255)),
    ];
    // The SDK's $B1 and $B2 use this rim at border_w: 0.
    const GROOVE_RIM: Self = Self::new(21, 21, 21, 255);

    #[must_use]
    pub const fn new(red: u8, green: u8, blue: u8, alpha: u8) -> Self {
        Self {
            red,
            green,
            blue,
            alpha,
        }
    }

    const fn white() -> Self {
        Self::new(255, 255, 255, 255)
    }

    const fn track() -> Self {
        Self::new(128, 128, 128, 255)
    }

    fn rgba(self) -> Rgba {
        Rgba::new(self.red, self.green, self.blue, self.alpha)
    }

    fn color(self) -> Color {
        Color::from_channels(self.red, self.green, self.blue)
    }
}

/// A validated rectangle on the SDK's 200×100 authored canvas.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayoutRect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl LayoutRect {
    #[must_use]
    pub const fn new(x: u16, y: u16, width: u16, height: u16) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// The clipped device-region dimensions occupied by this item.
    #[must_use]
    pub fn target_size(self, width: u32, height: u32) -> Option<(u32, u32)> {
        scaled_rect(self, width, height).map(|(_, _, width, height)| (width, height))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TextAlignment {
    Left,
    #[default]
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TextOverflow {
    Clip,
    #[default]
    Ellipsis,
    /// Accepted, but drawn as clip.
    Fade,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextItem {
    pub value: String,
    pub size: u16,
    pub weight: u16,
    pub alignment: TextAlignment,
    pub overflow: TextOverflow,
    pub color: LayoutColor,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PixmapItem {
    pub value: String,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BarKind {
    #[default]
    Bar,
    GradientBar,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BarItem {
    pub kind: BarKind,
    pub value: f64,
    pub minimum: f64,
    pub maximum: f64,
    pub subtype: u8,
    pub border_width: u16,
    pub bar_height: u16,
    pub track: LayoutFill,
    pub fill: LayoutFill,
    pub border: LayoutColor,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LayoutContent {
    Text(TextItem),
    Pixmap(PixmapItem),
    Bar(BarItem),
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayoutItem {
    pub key: String,
    pub rect: LayoutRect,
    pub z_order: i16,
    pub enabled: bool,
    pub opacity: f64,
    pub background: Option<LayoutFill>,
    pub content: LayoutContent,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub id: String,
    pub items: Vec<LayoutItem>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuiltinLayout {
    X1,
    A0,
    A1,
    B1,
    B2,
    C1,
}

impl BuiltinLayout {
    pub const ALL: [Self; 6] = [Self::X1, Self::A0, Self::A1, Self::B1, Self::B2, Self::C1];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::X1 => "$X1",
            Self::A0 => "$A0",
            Self::A1 => "$A1",
            Self::B1 => "$B1",
            Self::B2 => "$B2",
            Self::C1 => "$C1",
        }
    }

    #[must_use]
    pub fn layout(self) -> Layout {
        let title = || text_item("title", rect(16, 10, 136, 24), 16, 600, TextAlignment::Left);
        let icon = |key: &str, value: &str, rectangle| pixmap_item(key, rectangle, value);
        let mut items = match self {
            Self::X1 => vec![title(), icon("icon", "icon", rect(76, 40, 48, 48))],
            Self::A0 => {
                let mut title = title();
                title.z_order = 1;
                let mut canvas = icon("canvas", "canvas", rect(16, 34, 136, 54));
                canvas.z_order = 1;
                vec![
                    icon("full-canvas", "full-canvas", rect(0, 0, 200, 100)),
                    title,
                    canvas,
                ]
            }
            Self::A1 => vec![
                title(),
                icon("icon", "icon", rect(16, 40, 48, 48)),
                text_item(
                    "value",
                    rect(76, 40, 108, 32),
                    24,
                    600,
                    TextAlignment::Right,
                ),
            ],
            Self::B1 => vec![
                title(),
                icon("icon", "icon", rect(16, 40, 48, 48)),
                text_item(
                    "value",
                    rect(76, 40, 108, 32),
                    24,
                    600,
                    TextAlignment::Right,
                ),
                bar_item("indicator", rect(76, 74, 108, 12), BarKind::Bar, 12),
            ],
            Self::B2 => vec![
                title(),
                icon("icon", "icon", rect(16, 40, 48, 48)),
                text_item(
                    "value",
                    rect(76, 40, 108, 32),
                    24,
                    600,
                    TextAlignment::Right,
                ),
                gradient_indicator(),
            ],
            Self::C1 => vec![
                title(),
                icon("icon1", "icon1", rect(16, 40, 24, 24)),
                icon("icon2", "icon2", rect(16, 68, 24, 24)),
                bar_item("indicator1", rect(48, 46, 136, 12), BarKind::Bar, 12),
                bar_item("indicator2", rect(48, 74, 136, 12), BarKind::Bar, 12),
            ],
        };
        // Built-ins are definitions. Feedback overlays replace these values
        // before the renderer is called; readable placeholders let a
        // rendered preview exercise every item without a protocol host.
        for item in &mut items {
            if let LayoutContent::Text(text) = &mut item.content {
                // clone: the item owns its review/default value.
                text.value.clone_from(&item.key);
            }
            if let LayoutContent::Bar(bar) = &mut item.content {
                bar.value = 50.0;
            }
        }
        Layout {
            id: String::from(self.id()),
            items,
        }
    }
}

impl Renderer {
    /// Draws one already validated SDK layout at the device segment size.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid output dimensions or raster operations.
    pub fn render_layout(
        &self,
        width: u32,
        height: u32,
        layout: &Layout,
        pixmaps: &dyn PixmapResolver,
        _palette: &KeyPalette,
        inherit_background: bool,
    ) -> Result<Raster, RenderError> {
        let ground = FaceGround::solid();
        self.render_layout_on(width, height, layout, pixmaps, inherit_background, ground)
    }

    /// Draws one SDK layout that yields its black canvas to `wall`, the
    /// page's touch-strip crop of the segment's size: the result
    /// is the crop, any scrims, then the items. A text item without its own
    /// item background keeps its authored colour, with a scrim under it
    /// where that colour fails against what lies beneath.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid output dimensions or raster operations,
    /// or [`RenderError::ImageTooLarge`] if `wall` is not `width × height`.
    pub fn render_layout_over(
        &self,
        width: u32,
        height: u32,
        layout: &Layout,
        pixmaps: &dyn PixmapResolver,
        wall: &Raster,
    ) -> Result<Raster, RenderError> {
        if wall.width() != width || wall.height() != height {
            return Err(RenderError::ImageTooLarge);
        }
        self.render_layout_on(width, height, layout, pixmaps, true, FaceGround::over(wall))
    }

    fn render_layout_on(
        &self,
        width: u32,
        height: u32,
        layout: &Layout,
        pixmaps: &dyn PixmapResolver,
        inherit_background: bool,
        mut ground: FaceGround<'_>,
    ) -> Result<Raster, RenderError> {
        let mut canvas = Raster::filled(
            width,
            height,
            Rgba::new(
                LAYOUT_CANVAS.red,
                LAYOUT_CANVAS.green,
                LAYOUT_CANVAS.blue,
                if inherit_background { 0 } else { 255 },
            ),
        )?;
        let mut ordered = layout.items.iter().enumerate().collect::<Vec<_>>();
        ordered.sort_by_key(|(index, item)| (item.z_order.clamp(0, 700), *index));
        for (_, item) in ordered {
            if !item.enabled {
                continue;
            }
            let opacity = finite(item.opacity, 1.0).clamp(0.0, 1.0);
            if opacity <= 0.0 {
                continue;
            }
            let Some((left, top, item_width, item_height)) = scaled_rect(item.rect, width, height)
            else {
                continue;
            };
            let mut cell = Raster::filled(item_width, item_height, Rgba::new(0, 0, 0, 0))?;
            if let Some(background) = &item.background {
                paint_fill(&mut cell, 0, 0, item_width, item_height, background, None)?;
            }
            match &item.content {
                LayoutContent::Text(text) => {
                    let requested = text.color.color();
                    let colour = if item.background.is_some() {
                        requested
                    } else {
                        // An authored plugin colour stays exactly, with a
                        // scrim where it fails.
                        ground
                            .authored(
                                requested,
                                Color::from_channels(
                                    LAYOUT_CANVAS.red,
                                    LAYOUT_CANVAS.green,
                                    LAYOUT_CANVAS.blue,
                                ),
                                InkBox::new(
                                    f64::from(left),
                                    f64::from(top),
                                    f64::from(item_width),
                                    f64::from(item_height),
                                ),
                                Some(&canvas),
                            )
                            .unwrap_or(requested)
                    };
                    self.draw_layout_text(&mut cell, text, colour)?;
                }
                LayoutContent::Pixmap(pixmap) => {
                    if !pixmap.value.is_empty()
                        && let Some(source) =
                            pixmaps.resolve(&pixmap.value, (item_width, item_height))
                    {
                        let factor = (f64::from(item_width) / f64::from(source.width()))
                            .min(f64::from(item_height) / f64::from(source.height()));
                        let fitted_width = (f64::from(source.width()) * factor)
                            .round_ties_even()
                            .max(1.0) as u32;
                        let fitted_height = (f64::from(source.height()) * factor)
                            .round_ties_even()
                            .max(1.0) as u32;
                        let source = resize(&source, fitted_width, fitted_height)?;
                        composite(
                            &mut cell,
                            &source,
                            i64::from(item_width.saturating_sub(fitted_width) / 2),
                            i64::from(item_height.saturating_sub(fitted_height) / 2),
                        )?;
                    }
                }
                LayoutContent::Bar(bar) => draw_bar(&mut cell, bar)?,
            }
            apply_opacity(&mut cell, opacity);
            composite(&mut canvas, &cell, i64::from(left), i64::from(top))?;
        }
        // The scrims settle over whole boxes. A
        // layout's text keeps its authored colour whatever lies beneath, so
        // no second pass is needed.
        let _settled = ground.settle();
        ground.finish(canvas)
    }

    fn draw_layout_text(
        &self,
        cell: &mut Raster,
        text: &TextItem,
        colour: Color,
    ) -> Result<(), RenderError> {
        let value = text
            .value
            .chars()
            .take(MAX_TEXT)
            .map(|character| {
                if character.is_control() {
                    ' '
                } else {
                    character
                }
            })
            .collect::<String>();
        if value.trim().is_empty() {
            return Ok(());
        }
        // paint_text's Alignment is vertical. Horizontal alignment is applied
        // by placing a fitted one-line layer below.
        let font_size = text.size.clamp(6, 64);
        let draw = |ellipsise, width| {
            self.render_layout_text(
                &value,
                font_size,
                colour,
                // Weight >= 600 keeps the plugin-layout stroke on Regular.
                FaceWeight::Regular,
                text.weight.clamp(100, 1000) >= 600,
                ellipsise,
                width,
                cell.height(),
            )
        };
        // Keep the glyph crossing the clip edge and its overhang so the
        // ink in that glyph determines overflow, before applying alignment.
        let width = cell.width();
        let mut layer = draw(false, width.saturating_add(u32::from(font_size) * 2))?;
        let mut bounds = non_transparent_bounds(&layer);
        let overflows = bounds.is_some_and(|(start, _, end, _)| end - start >= width);
        if overflows && text.overflow == TextOverflow::Ellipsis {
            layer = draw(true, width)?;
            bounds = non_transparent_bounds(&layer);
        }
        let left = bounds.map_or(0, |(ink_left, _, ink_right, _)| {
            let ink_width = ink_right.saturating_sub(ink_left).saturating_add(1);
            if overflows || ink_width >= width || text.alignment == TextAlignment::Left {
                -i64::from(ink_left)
            } else if text.alignment == TextAlignment::Right {
                i64::from(cell.width().saturating_sub(ink_width)) - i64::from(ink_left)
            } else {
                (i64::from(cell.width()) - i64::from(ink_width)).div_euclid(2) - i64::from(ink_left)
            }
        });
        let top = bounds.map_or(0, |(_, ink_top, _, ink_bottom)| {
            let ink_height = ink_bottom.saturating_sub(ink_top).saturating_add(1);
            (i64::from(cell.height()) - i64::from(ink_height)).div_euclid(2) - i64::from(ink_top)
        });
        if overflows && text.overflow == TextOverflow::Fade {
            fade_layout_text(&mut layer, left, width, u32::from(font_size));
        }
        composite(cell, &layer, left, top)
    }
}

fn fade_layout_text(layer: &mut Raster, left: i64, width: u32, fade_width: u32) {
    let columns = (0..layer.width()).cycle();
    let fade_width = i64::from(fade_width.min(width));
    let width = i64::from(width);
    for (pixel, column) in layer
        .as_rgba8_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(columns)
    {
        let x = i64::from(column) + left;
        let remaining = (width - x - 1).clamp(0, fade_width);
        pixel[3] = (i64::from(pixel[3]) * remaining / fade_width) as u8;
    }
}

fn rect(x: u16, y: u16, width: u16, height: u16) -> LayoutRect {
    LayoutRect::new(x, y, width, height)
}

fn base_item(key: &str, rectangle: LayoutRect, content: LayoutContent) -> LayoutItem {
    LayoutItem {
        key: String::from(key),
        rect: rectangle,
        z_order: 0,
        enabled: true,
        opacity: 1.0,
        background: None,
        content,
    }
}

fn text_item(
    key: &str,
    rectangle: LayoutRect,
    size: u16,
    weight: u16,
    alignment: TextAlignment,
) -> LayoutItem {
    base_item(
        key,
        rectangle,
        LayoutContent::Text(TextItem {
            value: String::new(),
            size,
            weight,
            alignment,
            overflow: TextOverflow::Clip,
            color: LayoutColor::white(),
        }),
    )
}

fn pixmap_item(key: &str, rectangle: LayoutRect, value: &str) -> LayoutItem {
    base_item(
        key,
        rectangle,
        LayoutContent::Pixmap(PixmapItem {
            value: String::from(value),
        }),
    )
}

fn bar_item(key: &str, rectangle: LayoutRect, kind: BarKind, height: u16) -> LayoutItem {
    base_item(
        key,
        rectangle,
        LayoutContent::Bar(BarItem {
            kind,
            value: 0.0,
            minimum: 0.0,
            maximum: 100.0,
            subtype: 4,
            border_width: 0,
            bar_height: height,
            track: LayoutFill::Solid(LayoutColor::track()),
            fill: LayoutFill::Solid(LayoutColor::white()),
            border: LayoutColor::white(),
        }),
    )
}

fn gradient_indicator() -> LayoutItem {
    let mut item = bar_item("indicator", rect(76, 74, 108, 20), BarKind::GradientBar, 12);
    if let LayoutContent::Bar(bar) = &mut item.content {
        bar.track = LayoutFill::Gradient(
            LayoutColor::B2_TRACK
                .into_iter()
                .map(|(offset, color)| GradientStop { offset, color })
                .collect(),
        );
    }
    item
}

fn finite(value: f64, fallback: f64) -> f64 {
    if value.is_finite() { value } else { fallback }
}

fn scaled_rect(rect: LayoutRect, width: u32, height: u32) -> Option<(u32, u32, u32, u32)> {
    let scale_x = f64::from(width) / AUTHORED_WIDTH;
    let scale_y = f64::from(height) / AUTHORED_HEIGHT;
    let left = (f64::from(rect.x) * scale_x)
        .round_ties_even()
        .clamp(0.0, f64::from(width)) as u32;
    let top = (f64::from(rect.y) * scale_y)
        .round_ties_even()
        .clamp(0.0, f64::from(height)) as u32;
    let right = (f64::from(rect.x.saturating_add(rect.width)) * scale_x)
        .round_ties_even()
        .clamp(f64::from(left), f64::from(width)) as u32;
    let bottom = (f64::from(rect.y.saturating_add(rect.height)) * scale_y)
        .round_ties_even()
        .clamp(f64::from(top), f64::from(height)) as u32;
    (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
}

fn paint_rect(
    raster: &mut Raster,
    left: u32,
    top: u32,
    width: u32,
    height: u32,
    color: LayoutColor,
) -> Result<(), RenderError> {
    let (raster_width, raster_height) = (raster.width(), raster.height());
    let bytes = raster.as_rgba8_mut();
    for y in top..top.saturating_add(height).min(raster_height) {
        for x in left..left.saturating_add(width).min(raster_width) {
            let index = pixel_offset(raster_width, x, y)?;
            let target = bytes
                .get_mut(index..index + 4)
                .ok_or(RenderError::ImageTooLarge)?;
            blend_pixel(target, [color.red, color.green, color.blue, color.alpha]);
        }
    }
    Ok(())
}

fn draw_bar(cell: &mut Raster, bar: &BarItem) -> Result<(), RenderError> {
    let minimum = finite(bar.minimum, 0.0);
    let maximum = finite(bar.maximum, 100.0);
    let fraction = if maximum <= minimum {
        0.0
    } else {
        ((finite(bar.value, 0.0) - minimum) / (maximum - minimum)).clamp(0.0, 1.0)
    };
    let border = u32::from(bar.border_width.min(20));
    let subtype = bar.subtype.min(4);
    if bar.kind == BarKind::GradientBar {
        let track_height = (cell.height() / 2 + 2).min(cell.height());
        if subtype == 4 {
            draw_groove(cell, bar, border, track_height, None)?;
        } else {
            let mask = matches!(subtype, 2 | 3).then_some(subtype);
            paint_fill(cell, 0, 0, cell.width(), track_height, &bar.track, mask)?;
            outline(cell, 0, 0, cell.width(), track_height, bar.border, border)?;
        }
        return gradient_pointer(cell, bar, fraction);
    }
    if subtype == 4 {
        return draw_groove(cell, bar, border, cell.height(), Some(fraction));
    }
    let mask = matches!(subtype, 2 | 3).then_some(subtype);
    paint_fill(cell, 0, 0, cell.width(), cell.height(), &bar.track, mask)?;
    let fill_width = (fraction * f64::from(cell.width())).round_ties_even() as u32;
    let (left, width) = if matches!(subtype, 1 | 3) {
        let centre = cell.width() / 2;
        if fill_width >= centre {
            (centre, fill_width - centre)
        } else {
            (fill_width, centre - fill_width)
        }
    } else {
        (0, fill_width)
    };
    paint_fill(cell, left, 0, width, cell.height(), &bar.fill, mask)?;
    outline(cell, 0, 0, cell.width(), cell.height(), bar.border, border)
}

fn draw_groove(
    cell: &mut Raster,
    bar: &BarItem,
    border: u32,
    height: u32,
    progress: Option<f64>,
) -> Result<(), RenderError> {
    let width = cell.width();
    let rim = if border == 0 {
        LayoutColor::GROOVE_RIM
    } else {
        bar.border
    };
    let inset = if rim.alpha == 0 { 0 } else { border.max(2) };
    fill_pill(cell, 0, 0, width, height, rim.rgba())?;
    let inner_width = width.saturating_sub(inset * 2);
    let inner_height = height.saturating_sub(inset * 2);
    paint_pill(cell, inset, inner_width, inner_height, &bar.track)?;
    if let Some(progress) = progress {
        let filled_width = (progress * f64::from(inner_width)).round_ties_even() as u32;
        paint_pill(cell, inset, filled_width, inner_height, &bar.fill)?;
    }
    Ok(())
}

fn paint_pill(
    cell: &mut Raster,
    inset: u32,
    width: u32,
    height: u32,
    fill: &LayoutFill,
) -> Result<(), RenderError> {
    if width == 0 || height == 0 {
        return Ok(());
    }
    if let LayoutFill::Solid(color) = fill {
        return fill_pill(cell, inset, inset, width, height, color.rgba());
    }
    let mut layer = Raster::filled(width, height, Rgba::new(0, 0, 0, 0))?;
    fill_pill(&mut layer, 0, 0, width, height, LayoutColor::white().rgba())?;
    let stops = (0..width)
        .map(|x| {
            fill_color(
                fill,
                f64::from(x) / f64::from(width.saturating_sub(1).max(1)),
            )
        })
        .cycle();
    for (pixel, colour) in layer
        .as_rgba8_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(stops)
    {
        let alpha = (u16::from(pixel[3]) * u16::from(colour.alpha) + 127) / 255;
        *pixel = [colour.red, colour.green, colour.blue, alpha as u8];
    }
    composite(cell, &layer, i64::from(inset), i64::from(inset))
}

/// `bar_h` is the pointer height. The tip overlaps the track and
/// the base is below it, within the item's rectangle.
fn gradient_pointer(cell: &mut Raster, bar: &BarItem, fraction: f64) -> Result<(), RenderError> {
    let height = f64::from(u32::from(bar.bar_height).min(cell.height()));
    let width = f64::from(cell.width());
    let half_width = (height * 0.75).min(width / 2.0);
    let middle = half_width + (width - 2.0 * half_width) * fraction;
    let bottom = (f64::from(cell.height()) - 2.0).max(height);
    let top = bottom - height;
    let triangle = |inset| {
        [
            (middle, top + inset * 2.0),
            (middle + half_width - inset, bottom - inset),
            (middle - half_width + inset, bottom - inset),
        ]
    };
    fill_polygon(cell, &triangle(0.0), LayoutColor::GROOVE_RIM.rgba())?;
    let inset = 2.0_f64.min(half_width / 2.0).min(height / 4.0);
    fill_polygon(
        cell,
        &triangle(inset),
        fill_color(&bar.fill, fraction).rgba(),
    )
}

fn fill_color(fill: &LayoutFill, fraction: f64) -> LayoutColor {
    let stops = match fill {
        LayoutFill::Solid(color) => return *color,
        LayoutFill::Gradient(stops) => stops,
    };
    let Some(first) = stops.first().copied() else {
        return LayoutColor::white();
    };
    if stops.len() == 1 {
        return first.color;
    }
    let fraction = fraction.clamp(0.0, 1.0);
    let right = stops
        .iter()
        .position(|stop| stop.offset.clamp(0.0, 1.0) >= fraction)
        .unwrap_or(stops.len() - 1);
    let left = right.saturating_sub(1);
    let left_stop = stops.get(left).copied().unwrap_or(first);
    let right_stop = stops.get(right).copied().unwrap_or(left_stop);
    let span = (right_stop.offset - left_stop.offset).max(f64::EPSILON);
    let mix = ((fraction - left_stop.offset) / span).clamp(0.0, 1.0);
    let left_color = left_stop.color;
    let right_color = right_stop.color;
    let channel = |left: u8, right: u8| {
        (f64::from(left) + (f64::from(right) - f64::from(left)) * mix)
            .round_ties_even()
            .clamp(0.0, 255.0) as u8
    };
    LayoutColor::new(
        channel(left_color.red, right_color.red),
        channel(left_color.green, right_color.green),
        channel(left_color.blue, right_color.blue),
        channel(left_color.alpha, right_color.alpha),
    )
}

fn paint_fill(
    raster: &mut Raster,
    left: u32,
    top: u32,
    width: u32,
    height: u32,
    fill: &LayoutFill,
    mask: Option<u8>,
) -> Result<(), RenderError> {
    let (raster_width, raster_height) = (raster.width(), raster.height());
    let slope_height = u64::from(height.saturating_sub(1));
    let full_width = raster_width.max(1);
    let bytes = raster.as_rgba8_mut();
    for y in top..top.saturating_add(height).min(raster_height) {
        for x in left..left.saturating_add(width).min(raster_width) {
            let inside = match mask {
                Some(2) => {
                    u64::from(y) * u64::from(full_width.saturating_sub(1))
                        >= slope_height * u64::from(full_width.saturating_sub(1).saturating_sub(x))
                }
                Some(3) if x < full_width / 2 => {
                    u64::from(y) * u64::from(full_width / 2) >= slope_height * u64::from(x)
                }
                Some(3) => {
                    u64::from(y) * u64::from(full_width / 2)
                        >= slope_height * u64::from(full_width.saturating_sub(1).saturating_sub(x))
                }
                _ => true,
            };
            if !inside {
                continue;
            }
            let fraction = f64::from(x) / f64::from(full_width.saturating_sub(1).max(1));
            let color = fill_color(fill, fraction);
            let index = pixel_offset(raster_width, x, y)?;
            let target = bytes
                .get_mut(index..index + 4)
                .ok_or(RenderError::ImageTooLarge)?;
            blend_pixel(target, [color.red, color.green, color.blue, color.alpha]);
        }
    }
    Ok(())
}

fn outline(
    cell: &mut Raster,
    left: u32,
    top: u32,
    width: u32,
    height: u32,
    color: LayoutColor,
    border: u32,
) -> Result<(), RenderError> {
    if border == 0 || color.alpha == 0 {
        return Ok(());
    }
    let border = border.min(width).min(height);
    paint_rect(cell, left, top, width, border, color)?;
    paint_rect(
        cell,
        left,
        top.saturating_add(height.saturating_sub(border)),
        width,
        border,
        color,
    )?;
    paint_rect(cell, left, top, border, height, color)?;
    paint_rect(
        cell,
        left.saturating_add(width.saturating_sub(border)),
        top,
        border,
        height,
        color,
    )
}

fn apply_opacity(raster: &mut Raster, opacity: f64) {
    for pixel in raster.as_rgba8_mut().as_chunks_mut::<4>().0 {
        pixel[3] = (f64::from(pixel[3]) * opacity).floor().clamp(0.0, 255.0) as u8;
    }
}

fn non_transparent_bounds(raster: &Raster) -> Option<(u32, u32, u32, u32)> {
    let mut result: Option<(u32, u32, u32, u32)> = None;
    for y in 0..raster.height() {
        for x in 0..raster.width() {
            if raster.pixel(x, y).is_some_and(|pixel| pixel.alpha != 0) {
                result = Some(match result {
                    None => (x, y, x, y),
                    Some((left, top, right, bottom)) => {
                        (left.min(x), top.min(y), right.max(x), bottom.max(y))
                    }
                });
            }
        }
    }
    result
}

#[cfg(test)]
mod tests;
