//! Pixmap drawing and glyph composition for a page face.

use iced::advanced::graphics::text::{cosmic_text, font_system};
use iced::{Color, Point, Rectangle, Size};
use tiny_skia::{FilterQuality, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};

use super::FaceNode;
use crate::deck::dashed::dash_quads;
use crate::deck::face::FaceImage;
use crate::deck::key::{fit, u32_f32};
use crate::deck::nodes::{text_node, text_width};
use crate::deck::ring::tessellate_rounded_rect;
use crate::deck::style::DashStyle;
use crate::text::shaper_family;

/// A painter over one pixmap at one scale.
pub(super) struct Canvas<'p> {
    pub(super) pixmap: &'p mut Pixmap,
    pub(super) scale: f32,
    /// The family the text is shaped in (the skin's product family, or its
    /// fallback when the renderer lacks it) and the
    /// family its nodes report (the requested one).
    pub(super) face: &'static str,
    pub(super) family: &'static str,
}

impl Canvas<'_> {
    fn rect(&self, rectangle: Rectangle) -> Option<tiny_skia::Rect> {
        tiny_skia::Rect::from_xywh(
            rectangle.x * self.scale,
            rectangle.y * self.scale,
            rectangle.width * self.scale,
            rectangle.height * self.scale,
        )
    }

    pub(super) fn fill(&mut self, rectangle: Rectangle, color: Color) {
        let [red, green, blue, alpha] = color.into_rgba8();
        let Some(rect) = self.rect(rectangle).filter(|_| alpha > 0) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color_rgba8(red, green, blue, alpha);
        paint.anti_alias = false;
        self.pixmap
            .fill_rect(rect, &paint, Transform::identity(), None);
    }

    pub(super) fn fill_rounded(&mut self, rectangle: Rectangle, radius: f32, color: Color) {
        let [red, green, blue, alpha] = color.into_rgba8();
        if alpha == 0 {
            return;
        }
        let mut builder = PathBuilder::new();
        let mut points = tessellate_rounded_rect(rectangle, radius).into_iter();
        let Some(first) = points.next() else {
            return;
        };
        builder.move_to(first.x * self.scale, first.y * self.scale);
        for point in points {
            builder.line_to(point.x * self.scale, point.y * self.scale);
        }
        builder.close();
        let Some(path) = builder.finish() else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color_rgba8(red, green, blue, alpha);
        paint.anti_alias = true;
        self.pixmap.fill_path(
            &path,
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    pub(super) fn dashed(&mut self, rectangle: Rectangle, dash: &DashStyle) {
        for quad in dash_quads(rectangle, dash) {
            self.fill(quad, dash.color);
        }
    }

    pub(super) fn circle(&mut self, centre: Point, radius: f32, width: f32, color: Color) {
        let [red, green, blue, alpha] = color.into_rgba8();
        let Some(path) = PathBuilder::from_circle(
            centre.x * self.scale,
            centre.y * self.scale,
            radius * self.scale,
        ) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color_rgba8(red, green, blue, alpha);
        paint.anti_alias = true;
        let stroke = Stroke {
            width: width * self.scale,
            ..Stroke::default()
        };
        self.pixmap
            .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }

    pub(super) fn fill_circle(&mut self, centre: Point, radius: f32, color: Color) {
        let [red, green, blue, alpha] = color.into_rgba8();
        let Some(path) = PathBuilder::from_circle(
            centre.x * self.scale,
            centre.y * self.scale,
            radius * self.scale,
        ) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color_rgba8(red, green, blue, alpha);
        paint.anti_alias = true;
        self.pixmap.fill_path(
            &path,
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    pub(super) fn line(&mut self, from: Point, to: Point, width: f32, color: Color) {
        let [red, green, blue, alpha] = color.into_rgba8();
        let mut builder = PathBuilder::new();
        builder.move_to(from.x * self.scale, from.y * self.scale);
        builder.line_to(to.x * self.scale, to.y * self.scale);
        let Some(path) = builder.finish() else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color_rgba8(red, green, blue, alpha);
        paint.anti_alias = true;
        let stroke = Stroke {
            width: width * self.scale,
            ..Stroke::default()
        };
        self.pixmap
            .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }

    /// Draws `face` into `area` (`fit` keeps the aspect, else stretch).
    pub(super) fn image(&mut self, face: &FaceImage, area: Rectangle, preserve_aspect: bool) {
        let target = if preserve_aspect {
            fit(area, face.width(), face.height())
        } else {
            area
        };
        let Some(mut source) = Pixmap::new(face.width(), face.height()) else {
            return;
        };
        let (rgba, _) = face.rgba().as_chunks::<4>();
        for (pixel, &[red, green, blue, alpha]) in source.pixels_mut().iter_mut().zip(rgba) {
            *pixel = tiny_skia::ColorU8::from_rgba(red, green, blue, alpha).premultiply();
        }
        let scale_x = target.width * self.scale / u32_f32(face.width());
        let scale_y = target.height * self.scale / u32_f32(face.height());
        let transform = Transform::from_row(
            scale_x,
            0.0,
            0.0,
            scale_y,
            target.x * self.scale,
            target.y * self.scale,
        );
        let paint = PixmapPaint {
            quality: FilterQuality::Bilinear,
            ..PixmapPaint::default()
        };
        self.pixmap
            .draw_pixmap(0, 0, source.as_ref(), &paint, transform, None);
    }

    /// One `OmText` line or paragraph: `pixels` at `leading`, laid out from
    /// `area`'s top, centred horizontally when `centre`, word-wrapped to
    /// `area.width` when `wrap`.
    pub(super) fn text(&mut self, line: &TextLine<'_>, area: Rectangle) {
        self.text_with_family(line, area, shaper_family(self.face));
    }

    pub(super) fn text_with_family(
        &mut self,
        line: &TextLine<'_>,
        area: Rectangle,
        family: cosmic_text::Family<'static>,
    ) {
        if line.content.is_empty() || line.pixels <= 0.0 {
            return;
        }
        let Ok(mut fonts) = font_system().write() else {
            return;
        };
        let fonts = fonts.raw();
        let scale = self.scale;
        let metrics =
            cosmic_text::Metrics::new(line.pixels * scale, line.leading * line.pixels * scale);
        let mut buffer = cosmic_text::Buffer::new(fonts, metrics);
        let width = area.width * scale;
        buffer.set_size(fonts, line.wrap.then_some(width), None);
        buffer.set_wrap(
            fonts,
            if line.wrap {
                cosmic_text::Wrap::Word
            } else {
                cosmic_text::Wrap::None
            },
        );
        let weight = if line.bold {
            cosmic_text::Weight::BOLD
        } else {
            cosmic_text::Weight::NORMAL
        };
        let attributes = cosmic_text::Attrs::new().family(family).weight(weight);
        buffer.set_text(
            fonts,
            line.content,
            &attributes,
            cosmic_text::Shaping::Advanced,
            None,
        );
        buffer.shape_until_scroll(fonts, false);
        let mut swash = cosmic_text::SwashCache::new();
        let color = line.color;
        let (origin_x, origin_y) = (area.x * scale, area.y * scale);
        for run in buffer.layout_runs() {
            let offset = if line.centre {
                ((width - run.line_w) / 2.0).max(0.0)
            } else {
                0.0
            };
            for glyph in run.glyphs {
                let physical_glyph = glyph.physical((origin_x + offset, origin_y), 1.0);
                let Some(image) = swash.get_image_uncached(fonts, physical_glyph.cache_key) else {
                    continue;
                };
                let left = physical_glyph.x + image.placement.left;
                let top = physical_glyph.y - image.placement.top + round_i32(run.line_y);
                blend_glyph(self.pixmap, &image, left, top, color);
            }
        }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "a baseline offset in a small plane"
)]
fn round_i32(value: f32) -> i32 {
    value.round() as i32
}

/// Source-over blends one rasterised glyph in `color` at `(left, top)`.
fn blend_glyph(
    pixmap: &mut Pixmap,
    image: &cosmic_text::SwashImage,
    left: i32,
    top: i32,
    color: Color,
) {
    let (width, height) = (pixmap.width(), pixmap.height());
    let placement = image.placement;
    let ink = color.into_rgba8();
    let data = pixmap.data_mut();
    for row in 0..placement.height {
        for column in 0..placement.width {
            let (Ok(x), Ok(y)) = (
                u32::try_from(left + i32::try_from(column).unwrap_or(i32::MAX)),
                u32::try_from(top + i32::try_from(row).unwrap_or(i32::MAX)),
            ) else {
                continue;
            };
            if x >= width || y >= height {
                continue;
            }
            let source_index =
                usize::try_from(row * placement.width + column).unwrap_or(usize::MAX);
            // Coverage and colour of this glyph pixel, straight alpha.
            let (coverage, rgb) = match image.content {
                cosmic_text::SwashContent::Mask => (
                    image.data.get(source_index).copied(),
                    [ink[0], ink[1], ink[2]],
                ),
                cosmic_text::SwashContent::SubpixelMask => {
                    let channel = |offset: usize| {
                        image
                            .data
                            .get(source_index * 4 + offset)
                            .copied()
                            .unwrap_or(0)
                    };
                    let average =
                        (u16::from(channel(0)) + u16::from(channel(1)) + u16::from(channel(2))) / 3;
                    (u8::try_from(average).ok(), [ink[0], ink[1], ink[2]])
                }
                cosmic_text::SwashContent::Color => {
                    let channel = |offset: usize| {
                        image
                            .data
                            .get(source_index * 4 + offset)
                            .copied()
                            .unwrap_or(0)
                    };
                    (Some(channel(3)), [channel(0), channel(1), channel(2)])
                }
            };
            let Some(coverage) = coverage else {
                continue;
            };
            let alpha = u32::from(coverage) * u32::from(ink[3]) / 255;
            if alpha == 0 {
                continue;
            }
            let index = usize::try_from((y * width + x) * 4).unwrap_or(usize::MAX);
            let Some(pixel) = data.get_mut(index..index + 4) else {
                continue;
            };
            let keep = 255 - alpha;
            for (channel, value) in pixel.iter_mut().take(3).zip(rgb) {
                let source = u32::from(value) * alpha / 255;
                *channel =
                    u8::try_from(source + u32::from(*channel) * keep / 255).unwrap_or(u8::MAX);
            }
            if let Some(stored) = pixel.get_mut(3) {
                *stored = u8::try_from(alpha + u32::from(*stored) * keep / 255).unwrap_or(u8::MAX);
            }
        }
    }
}

/// One text run the face paints and reports.
pub(super) struct TextLine<'a> {
    pub(super) content: &'a str,
    pub(super) pixels: f32,
    pub(super) leading: f32,
    pub(super) bold: bool,
    pub(super) color: Color,
    pub(super) centre: bool,
    pub(super) wrap: bool,
}

impl TextLine<'_> {
    pub(super) fn height(&self) -> f32 {
        self.leading * self.pixels
    }

    /// The node box: the run's advance width (capped at `width`) by its
    /// line box, centred in `area` when `centre`.
    pub(super) fn bounds(&self, area: Rectangle) -> Rectangle {
        let width = text_width(self.content, self.pixels).min(area.width.max(0.0));
        let lines = if self.wrap && width > 0.0 {
            (text_width(self.content, self.pixels) / area.width.max(1.0))
                .ceil()
                .max(1.0)
        } else {
            1.0
        };
        let x = if self.centre {
            area.x + (area.width - width) / 2.0
        } else {
            area.x
        };
        Rectangle::new(
            Point::new(x, area.y),
            Size::new(width, lines * self.height()),
        )
    }

    pub(super) fn node(
        &self,
        family: &'static str,
        object_name: Option<&str>,
        area: Rectangle,
    ) -> FaceNode {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "pixel sizes are small"
        )]
        let pixels = self.pixels.round() as u32;
        FaceNode::leaf(
            text_node(
                self.content,
                self.color,
                pixels,
                self.bold,
                object_name,
                family,
            ),
            self.bounds(area),
        )
    }
}
