//! The per-frame CPU warp of a composed page plane.
//!
//! Every output pixel of the plane's projected bounding box is mapped back
//! through the inverse of the plane's homography into the composed face and
//! sampled bilinearly (in premultiplied space, so edges blend correctly;
//! outside the face is transparent). The frame's 1 px border is painted
//! here, in face coordinates, so a hold target's accent needs no
//! recomposition. The result is straight-alpha RGBA for an iced image
//! handle: the same pixels on both renderers, with no shader.

use iced::advanced::image;
use iced::{Color, Point, Rectangle, Size};

use super::compose::FaceRaster;
use super::projection::Homography;
use crate::deck::face::RGBA_BAND_TARGET_BYTES;

/// The largest warped side, in physical pixels (a plane is a few hundred).
const MAX_SIDE: f32 = 4096.0;
/// Carousel uploads stay strictly below one MiB even though
/// iced itself permits synchronous uploads below two MiB.
const MAX_WARP_HANDLE_BYTES: usize = 1024 * 1024;

/// One warped plane, ready to draw at `bounds`.
#[derive(Clone, Debug)]
pub struct WarpedPlane {
    /// Carousel-logical position and size of the image.
    pub bounds: Rectangle,
    pub width: u32,
    pub height: u32,
    /// The original byte-identical path when the complete plane is safe.
    pub handle: Option<image::Handle>,
    /// Renderer-safe bands when the complete plane would be async-only.
    pub tiles: Vec<WarpedTile>,
    /// The highest alpha any warped pixel reaches: how fully the warp keeps
    /// thin marks, such as a side label's glyphs.
    pub peak_alpha: u8,
}

/// One renderer-safe horizontal band of a warped plane.
#[derive(Clone, Debug)]
pub struct WarpedTile {
    /// Carousel-logical position and size of this band.
    pub bounds: Rectangle,
    pub width: u32,
    pub height: u32,
    pub handle: image::Handle,
}

/// Warps `raster` through `homography` (plane → carousel coordinates) at
/// `scale` physical pixels per logical pixel. `border` is the frame edge's
/// width (logical) and colour. `None` when the plane is degenerate or
/// behind the eye.
#[must_use]
pub fn warp(
    raster: &FaceRaster,
    homography: &Homography,
    border: Option<(f32, Color)>,
    scale: f32,
) -> Option<WarpedPlane> {
    warp_shaded(raster, homography, border, None, None, scale)
}

/// [`warp`] with the shared ring camera's colour shade composited over the
/// non-transparent chassis pixels. `silhouette` replaces the sampled colour
/// while preserving the projected alpha mask for the ring's rear slivers.
#[must_use]
pub fn warp_shaded(
    raster: &FaceRaster,
    homography: &Homography,
    border: Option<(f32, Color)>,
    silhouette: Option<Color>,
    shade: Option<(Color, f32)>,
    scale: f32,
) -> Option<WarpedPlane> {
    let warp = PixelWarp::new(raster, homography, border, scale)?;
    let (width, height, bounds) = (warp.width, warp.height, warp.bounds);
    let mut peak_alpha = 0;
    let mut band_pixels = |first_row, rows| {
        let mut rgba = warp.rgba(first_row, rows)?;
        colour_pixels(&mut rgba, silhouette, shade);
        peak_alpha = peak_alpha.max(
            rgba.as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| pixel[3])
                .max()
                .unwrap_or(0),
        );
        Some(rgba)
    };
    let row_bytes = usize::try_from(width).ok()? * 4;
    let (handle, tiles) = if row_bytes * usize::try_from(height).ok()? < MAX_WARP_HANDLE_BYTES {
        (
            Some(image::Handle::from_rgba(
                width,
                height,
                band_pixels(0, height)?,
            )),
            Vec::new(),
        )
    } else {
        // Whole rows go into their own upload buffers so there is no full-plane copy.
        let rows_per_band = (RGBA_BAND_TARGET_BYTES / row_bytes).max(1);
        let tiles = (0..height)
            .step_by(rows_per_band)
            .map(|first_row| {
                let rows = (height - first_row).min(u32::try_from(rows_per_band).ok()?);
                let handle = image::Handle::from_rgba(width, rows, band_pixels(first_row, rows)?);
                let band_bounds = if first_row == 0 && rows == height {
                    bounds
                } else {
                    Rectangle::new(
                        Point::new(bounds.x, bounds.y + as_f32(first_row) / scale),
                        Size::new(bounds.width, as_f32(rows) / scale),
                    )
                };
                Some(WarpedTile {
                    bounds: band_bounds,
                    width,
                    height: rows,
                    handle,
                })
            })
            .collect::<Option<_>>()?;
        (None, tiles)
    };
    Some(WarpedPlane {
        bounds,
        width,
        height,
        handle,
        tiles,
        peak_alpha,
    })
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the blended channel is rounded and clamped to the u8 range"
)]
fn colour_pixels(rgba: &mut [u8], silhouette: Option<Color>, shade: Option<(Color, f32)>) {
    if let Some(color) = silhouette {
        apply_silhouette(rgba, color);
    }
    if let Some((color, amount)) = shade {
        let amount = amount.clamp(0.0, 1.0);
        let [shade_red, shade_green, shade_blue, _shade_alpha] = color.into_rgba8();
        for [red, green, blue, alpha] in rgba.as_chunks_mut::<4>().0 {
            if *alpha > 0 {
                for (channel, shade_channel) in
                    [(red, shade_red), (green, shade_green), (blue, shade_blue)]
                {
                    *channel = (f32::from(*channel) * (1.0 - amount)
                        + f32::from(shade_channel) * amount)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
}

fn apply_silhouette(rgba: &mut [u8], color: Color) {
    let [red, green, blue, _] = color.into_rgba8();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        if pixel[3] > 0 {
            pixel[0] = red;
            pixel[1] = green;
            pixel[2] = blue;
        }
    }
}

/// The projection shared by every upload band of a plane.
struct PixelWarp<'a> {
    source: Source<'a>,
    source_scale: f32,
    page: Size,
    inverse: Homography,
    border: Option<(f32, Sample)>,
    step: f64,
    width: u32,
    height: u32,
    bounds: Rectangle,
}

impl<'a> PixelWarp<'a> {
    fn new(
        raster: &'a FaceRaster,
        homography: &Homography,
        border: Option<(f32, Color)>,
        scale: f32,
    ) -> Option<Self> {
        let page = raster.page();
        let projected = homography.map_rect(Rectangle::with_size(page))?;
        let inverse = homography.inverse()?;
        let scale = scale.max(0.01);
        let width = side(projected.width * scale)?;
        let height = side(projected.height * scale)?;
        let bounds = Rectangle::new(
            projected.position(),
            Size::new(as_f32(width) / scale, as_f32(height) / scale),
        );
        let source = Source {
            pixels: raster.pixels(),
            width: i32::try_from(raster.pixel_size().0).ok()?,
            height: i32::try_from(raster.pixel_size().1).ok()?,
        };
        Some(Self {
            source,
            source_scale: raster.scale(),
            page,
            inverse,
            border: border.map(|(width, color)| (width, premultiplied(color))),
            step: 1.0 / f64::from(scale),
            width,
            height,
            bounds,
        })
    }

    /// The inverse map is stepped linearly along each row before its divide.
    /// Sampling uses fixed-point bilinear weights in premultiplied space.
    fn rgba(&self, first_row: u32, rows: u32) -> Option<Vec<u8>> {
        let row_bytes = usize::try_from(self.width).ok()? * 4;
        let first_row = usize::try_from(first_row).ok()?;
        let mut output = vec![0; row_bytes * usize::try_from(rows).ok()?];
        let Self {
            source,
            source_scale,
            page,
            inverse,
            border,
            step,
            bounds,
            ..
        } = self;
        let step = *step;
        let source_scale = *source_scale;
        let border = *border;
        let (page_width, page_height) = (page.width, page.height);
        let m = inverse.0;
        for (row, line) in output.chunks_exact_mut(row_bytes).enumerate() {
            let (line, _) = line.as_chunks_mut::<4>();
            let y = f64::from(bounds.y) + (as_f64(first_row + row) + 0.5) * step;
            // The inverse map is linear in x before the divide: step it.
            let x0 = f64::from(bounds.x) + 0.5 * step;
            let mut numerator_x = narrow(m[0][0] * x0 + m[0][1] * y + m[0][2]);
            let mut numerator_y = narrow(m[1][0] * x0 + m[1][1] * y + m[1][2]);
            let mut denominator = narrow(m[2][0] * x0 + m[2][1] * y + m[2][2]);
            let (dx, dy, dw) = (
                narrow(m[0][0] * step),
                narrow(m[1][0] * step),
                narrow(m[2][0] * step),
            );
            for pixel in line {
                if denominator > f32::EPSILON {
                    let reciprocal = 1.0 / denominator;
                    let (u, v) = (numerator_x * reciprocal, numerator_y * reciprocal);
                    if u >= 0.0 && v >= 0.0 && u <= page_width && v <= page_height {
                        let sample = match border {
                            Some((width, color))
                                if u < width
                                    || v < width
                                    || u > page_width - width
                                    || v > page_height - width =>
                            {
                                color
                            }
                            _ => source.bilinear(u * source_scale - 0.5, v * source_scale - 0.5),
                        };
                        store_straight(pixel, sample);
                    }
                }
                numerator_x += dx;
                numerator_y += dy;
                denominator += dw;
            }
        }
        Some(output)
    }
}

fn side(physical: f32) -> Option<u32> {
    let side = physical.ceil();
    if !(1.0..=MAX_SIDE).contains(&side) {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "checked to 1..=4096"
    )]
    Some(side as u32)
}

fn as_f32(value: u32) -> f32 {
    u16::try_from(value).map_or(f32::from(u16::MAX), f32::from)
}

#[expect(clippy::cast_precision_loss, reason = "row indices are far below 2^52")]
fn as_f64(value: usize) -> f64 {
    value as f64
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "plane coordinates are window-sized; f32 is ample per pixel"
)]
fn narrow(value: f64) -> f32 {
    value as f32
}

/// A premultiplied RGBA8 pixel packed little-endian (`r | g << 8 | b << 16
/// | a << 24`), so a lerp moves two channels per multiply.
type Sample = u32;

/// The red/blue (or, shifted, green/alpha) lanes of a packed pixel.
const LANES: u32 = 0x00FF_00FF;

fn premultiplied(color: Color) -> Sample {
    let [red, green, blue, alpha] = color.into_rgba8();
    let scale = |channel: u8| {
        u8::try_from((u32::from(channel) * u32::from(alpha) + 127) / 255).unwrap_or(u8::MAX)
    };
    u32::from_le_bytes([scale(red), scale(green), scale(blue), alpha])
}

/// `a + (b − a) × weight / 256` on every channel; `weight` is 0..=256.
/// Each 16-bit lane holds at most 255 × 256, so no lane carries into the
/// next.
fn lerp(a: Sample, b: Sample, weight: u32) -> Sample {
    let inverse = 256 - weight;
    let red_blue = (((a & LANES) * inverse + (b & LANES) * weight) >> 8) & LANES;
    let green_alpha = ((((a >> 8) & LANES) * inverse + ((b >> 8) & LANES) * weight) >> 8) & LANES;
    red_blue | (green_alpha << 8)
}

/// The composed face: premultiplied RGBA8 rows.
struct Source<'a> {
    pixels: &'a [u8],
    width: i32,
    height: i32,
}

impl Source<'_> {
    /// The pixel at `(x, y)`, transparent outside the image.
    fn at(&self, x: i32, y: i32) -> Sample {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return 0;
        }
        let index = usize::try_from((y * self.width + x) * 4).unwrap_or(usize::MAX);
        match self.pixels.get(index..index + 4) {
            Some(&[red, green, blue, alpha]) => u32::from_le_bytes([red, green, blue, alpha]),
            _ => 0,
        }
    }

    /// The 2 × 2 block at `(x, y)`, when it lies inside the image.
    fn block(&self, x: i32, y: i32) -> Option<[Sample; 4]> {
        if x < 0 || y < 0 || x + 1 >= self.width || y + 1 >= self.height {
            return None;
        }
        let stride = usize::try_from(self.width).ok()? * 4;
        let index = usize::try_from((y * self.width + x) * 4).ok()?;
        let upper: [u8; 8] = self.pixels.get(index..index + 8)?.try_into().ok()?;
        let lower: [u8; 8] = self
            .pixels
            .get(index + stride..index + stride + 8)?
            .try_into()
            .ok()?;
        let [r0, g0, b0, a0, r1, g1, b1, a1] = upper;
        let [r2, g2, b2, a2, r3, g3, b3, a3] = lower;
        Some([
            u32::from_le_bytes([r0, g0, b0, a0]),
            u32::from_le_bytes([r1, g1, b1, a1]),
            u32::from_le_bytes([r2, g2, b2, a2]),
            u32::from_le_bytes([r3, g3, b3, a3]),
        ])
    }

    /// Bilinear sample at pixel-centre coordinates `(x, y)`, 8-bit weights;
    /// outside the image is transparent.
    fn bilinear(&self, x: f32, y: f32) -> Sample {
        let (left, top) = (x.floor(), y.floor());
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "fractions in 0..1 scaled to 0..=256; coordinates are small"
        )]
        let (along, down, column, row) = (
            ((x - left) * 256.0) as u32,
            ((y - top) * 256.0) as u32,
            left as i32,
            top as i32,
        );
        let (along, down) = (along.min(256), down.min(256));
        let [top_left, top_right, bottom_left, bottom_right] =
            self.block(column, row).unwrap_or_else(|| {
                // An edge: each neighbour alone, transparent outside.
                [
                    self.at(column, row),
                    self.at(column + 1, row),
                    self.at(column, row + 1),
                    self.at(column + 1, row + 1),
                ]
            });
        lerp(
            lerp(top_left, top_right, along),
            lerp(bottom_left, bottom_right, along),
            down,
        )
    }
}

/// Stores a premultiplied sample as straight RGBA8.
fn store_straight(pixel: &mut [u8; 4], sample: Sample) {
    let [red, green, blue, alpha] = sample.to_le_bytes();
    if alpha == 0 {
        return;
    }
    *pixel = if alpha == 255 {
        [red, green, blue, 255]
    } else {
        let straight = |channel: u8| {
            let value = (u32::from(channel) * 255 + u32::from(alpha) / 2) / u32::from(alpha);
            u8::try_from(value.min(255)).unwrap_or(u8::MAX)
        };
        [straight(red), straight(green), straight(blue), alpha]
    };
}

/// The carousel point of a plane-local `point`, for tests and hit tests.
#[must_use]
pub fn project(homography: &Homography, point: Point) -> Option<Point> {
    homography
        .map(f64::from(point.x), f64::from(point.y))
        .map(|(x, y)| {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "window coordinates fit an f32"
            )]
            Point::new(x as f32, y as f32)
        })
}

#[cfg(test)]
mod banding_tests;

#[cfg(test)]
mod tests;
