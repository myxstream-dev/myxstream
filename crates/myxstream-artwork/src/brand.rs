//! The themed wordmark and its shaded X. Placement on a key wall, strip or
//! logo canvas belongs to the renderer or the GUI.

use image::imageops;
use image::{GenericImageView, GrayAlphaImage, LumaA};
use myxstream_core::skin::Color;

use crate::{Raster, Rgba};

/// Luminance of the front stroke's amber in the source artwork.
const FRONT_STROKE_LUMINANCE: u32 = 175;

/// The wordmark source contains no X to isolate.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum BrandError {
    #[error("the wordmark does not contain its canonical X")]
    MissingX,
}

/// The wordmark split into its letter coverage and the X's tone and coverage.
#[derive(Clone, Eq, PartialEq)]
pub struct BrandMark {
    letter_alpha: Vec<u8>,
    x_mask: GrayAlphaImage,
    /// Non-zero bounds of `x_mask` as `(left, top, width, height)`.
    x_bounds: (u32, u32, u32, u32),
}

impl std::fmt::Debug for BrandMark {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BrandMark")
            .field("width", &self.width())
            .field("height", &self.height())
            .finish_non_exhaustive()
    }
}

impl BrandMark {
    /// Isolates visible pixels whose red channel exceeds their blue channel.
    ///
    /// # Errors
    ///
    /// [`BrandError::MissingX`] when no pixel qualifies.
    pub fn from_wordmark(source: &Raster) -> Result<Self, BrandError> {
        let mut letter_alpha = Vec::with_capacity(source.as_rgba8().len() / 4);
        let mut mask = GrayAlphaImage::new(source.width(), source.height());
        for (mask_pixel, pixel) in mask.pixels_mut().zip(source.pixels()) {
            let is_x = pixel.alpha != 0 && pixel.red > pixel.blue;
            if is_x {
                letter_alpha.push(0);
                *mask_pixel = LumaA([tone(pixel), pixel.alpha]);
            } else {
                letter_alpha.push(pixel.alpha);
            }
        }
        let x_bounds = bounding_box(&mask).ok_or(BrandError::MissingX)?;
        Ok(Self {
            letter_alpha,
            x_mask: mask,
            x_bounds,
        })
    }

    /// The whole wordmark: letters in `foreground` and the shaded X in `accent`.
    #[must_use]
    pub fn themed_wordmark(&self, accent: Color, foreground: Color) -> Raster {
        let rgba = self
            .letter_alpha
            .iter()
            .zip(self.x_mask.pixels())
            .flat_map(|(&letter, &LumaA([tone, coverage]))| {
                if coverage == 0 {
                    [foreground.red, foreground.green, foreground.blue, letter]
                } else {
                    tinted(accent, tone, coverage)
                }
            })
            .collect();
        Raster::derived(self.width(), self.height(), rgba)
    }

    /// The complete themed wordmark over the brand presentation's ground.
    ///
    /// Settings uses this compact preview of the same artwork that the deck
    /// renderer places across the key and strip walls.
    #[must_use]
    pub fn themed_preview(&self, accent: Color, foreground: Color, background: Color) -> Raster {
        let wordmark = self.themed_wordmark(accent, foreground);
        let under = [background.red, background.green, background.blue, 255];
        let rgba = wordmark
            .pixels()
            .flat_map(|pixel| {
                alpha_composite([pixel.red, pixel.green, pixel.blue, pixel.alpha], under)
            })
            .collect();
        Raster::derived(self.width(), self.height(), rgba)
    }

    /// The shaded X in `accent`, cropped to its visible bounds.
    #[must_use]
    pub fn themed_x(&self, accent: Color) -> Raster {
        self.cropped_x(|[tone, coverage]| tinted(accent, tone, coverage))
    }

    /// The cropped X with tone in RGB and coverage in alpha, for the bar.
    #[must_use]
    pub fn x_tone_mask(&self) -> Raster {
        self.cropped_x(|[tone, coverage]| [tone, tone, tone, coverage])
    }

    /// Tints stand-alone X artwork, retaining its original canvas and coverage.
    #[must_use]
    pub fn themed_icon(source: &Raster, accent: Color) -> Raster {
        let rgba = source
            .pixels()
            .flat_map(|pixel| tinted(accent, tone(pixel), pixel.alpha))
            .collect();
        Raster::derived(source.width(), source.height(), rgba)
    }

    /// Wordmark width in pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.x_mask.width()
    }

    /// Wordmark height in pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.x_mask.height()
    }

    fn cropped_x(&self, pixel: impl Fn([u8; 2]) -> [u8; 4]) -> Raster {
        let (left, top, width, height) = self.x_bounds;
        let rgba = imageops::crop_imm(&self.x_mask, left, top, width, height)
            .pixels()
            .flat_map(|(_, _, LumaA(channels))| pixel(channels))
            .collect();
        Raster::derived(width, height, rgba)
    }
}

fn tone(pixel: Rgba) -> u8 {
    let luminance = (299 * u32::from(pixel.red)
        + 587 * u32::from(pixel.green)
        + 114 * u32::from(pixel.blue)
        + 500)
        / 1000;
    low_byte((luminance * 255 + 87) / FRONT_STROKE_LUMINANCE)
}

fn tinted(colour: Color, tone: u8, alpha: u8) -> [u8; 4] {
    let scale = |channel| low_byte((u32::from(channel) * u32::from(tone) + 127) / 255);
    [
        scale(colour.red),
        scale(colour.green),
        scale(colour.blue),
        alpha,
    ]
}

/// Bounds of the visible pixels as `(left, top, width, height)`.
fn bounding_box(mask: &GrayAlphaImage) -> Option<(u32, u32, u32, u32)> {
    let mut bounds: Option<(u32, u32, u32, u32)> = None;
    for (x, y, LumaA([_, alpha])) in mask.enumerate_pixels() {
        if *alpha == 0 {
            continue;
        }
        bounds = Some(match bounds {
            None => (x, y, x, y),
            Some((left, top, right, bottom)) => {
                (left.min(x), top.min(y), right.max(x), bottom.max(y))
            }
        });
    }
    bounds.map(|(left, top, right, bottom)| (left, top, right - left + 1, bottom - top + 1))
}

/// Blends `over` onto `under`, both unpremultiplied RGBA, using seven
/// fractional bits and rounded division by 255.
fn alpha_composite(over: [u8; 4], under: [u8; 4]) -> [u8; 4] {
    const PRECISION_BITS: u32 = 7;
    let [over_red, over_green, over_blue, over_alpha] = over.map(u32::from);
    let [under_red, under_green, under_blue, under_alpha] = under.map(u32::from);
    if over_alpha == 0 {
        return under;
    }
    let shift_for_div255 = |value: u32| ((value >> 8) + value) >> 8;
    let blend = under_alpha * (255 - over_alpha);
    let out_alpha_255 = over_alpha * 255 + blend;
    let coefficient_over = over_alpha * 255 * 255 * (1 << PRECISION_BITS) / out_alpha_255;
    let coefficient_under = 255 * (1 << PRECISION_BITS) - coefficient_over;
    let channel = |over: u32, under: u32| {
        let value = over * coefficient_over + under * coefficient_under;
        low_byte(shift_for_div255(value + (0x80 << PRECISION_BITS)) >> PRECISION_BITS)
    };
    [
        channel(over_red, under_red),
        channel(over_green, under_green),
        channel(over_blue, under_blue),
        low_byte(shift_for_div255(out_alpha_255 + 0x80)),
    ]
}

/// Converts channel values to bytes, clamping tone above the front stroke.
fn low_byte(value: u32) -> u8 {
    u8::try_from(value).unwrap_or(u8::MAX)
}

#[cfg(test)]
mod tests;
