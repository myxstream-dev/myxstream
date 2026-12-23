//! Bounded, unpremultiplied RGBA8 rasters shared by decoding, brand art and
//! retinting.

use myxstream_core::limits::{MAX_DECODED_PIXELS, MAX_DIMENSION};

use crate::Rgba;

/// Bytes per RGBA8 pixel.
const CHANNELS: usize = 4;

/// A raster rejected by the surface size guard or a buffer mismatch.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum RasterError {
    /// A side is zero, a side exceeds 4096 px, or the area exceeds
    /// 8,000,000 px.
    #[error("raster dimensions exceed the safe rendering limit")]
    Dimensions,
    /// The pixel buffer is not exactly `width × height × 4` bytes.
    #[error("raster buffer length does not match its dimensions")]
    BufferLength,
}

/// A row-major, unpremultiplied RGBA8 image within the product size guard.
///
/// Invariants (checked by every constructor): `1 ≤ width, height ≤ 4096`,
/// `width × height ≤ 8,000,000`, and the buffer holds exactly four bytes per
/// pixel. The largest raster therefore owns 32,000,000 bytes.
#[derive(Clone, Eq, PartialEq)]
pub struct Raster {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl std::fmt::Debug for Raster {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Pixel bytes are bulk data; dimensions identify the raster.
        formatter
            .debug_struct("Raster")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

impl Raster {
    /// Creates a raster filled with one colour.
    ///
    /// # Errors
    ///
    /// [`RasterError::Dimensions`] outside the size guard.
    pub fn filled(width: u32, height: u32, fill: Rgba) -> Result<Self, RasterError> {
        let pixels = pixel_count(width, height)?;
        let rgba = [fill.red, fill.green, fill.blue, fill.alpha].repeat(pixels);
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    /// Wraps row-major RGBA8 bytes without copying them.
    ///
    /// # Errors
    ///
    /// [`RasterError::Dimensions`] outside the size guard, or
    /// [`RasterError::BufferLength`] when `rgba` is not `width × height × 4`
    /// bytes long.
    pub fn from_rgba8(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, RasterError> {
        let pixels = pixel_count(width, height)?;
        if pixels.checked_mul(CHANNELS) != Some(rgba.len()) {
            return Err(RasterError::BufferLength);
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    /// Wraps bytes whose dimensions were derived from an existing raster
    /// (equal or smaller sides), so the size guard already holds.
    pub(crate) fn derived(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        debug_assert!(
            pixel_count(width, height)
                .is_ok_and(|pixels| pixels.checked_mul(CHANNELS) == Some(rgba.len()))
        );
        Self {
            width,
            height,
            rgba,
        }
    }

    /// Width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// The row-major RGBA8 bytes.
    #[must_use]
    pub fn as_rgba8(&self) -> &[u8] {
        &self.rgba
    }

    /// The row-major RGBA8 bytes, for drawing in place. A slice cannot
    /// change its length, so the size invariants keep holding.
    #[must_use]
    pub fn as_rgba8_mut(&mut self) -> &mut [u8] {
        &mut self.rgba
    }

    /// Releases the row-major RGBA8 bytes.
    #[must_use]
    pub fn into_rgba8(self) -> Vec<u8> {
        self.rgba
    }

    /// The pixel at `(x, y)`, or `None` outside the raster.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> Option<Rgba> {
        let index = self.index(x, y)?;
        let [red, green, blue, alpha] = *self.rgba.as_chunks::<CHANNELS>().0.get(index)?;
        Some(Rgba::new(red, green, blue, alpha))
    }

    /// Every pixel in row-major order.
    #[must_use = "the iterator is lazy"]
    pub fn pixels(&self) -> impl ExactSizeIterator<Item = Rgba> + '_ {
        self.rgba
            .as_chunks::<CHANNELS>()
            .0
            .iter()
            .map(|&[red, green, blue, alpha]| Rgba::new(red, green, blue, alpha))
    }

    pub(crate) fn pixels_mut(&mut self) -> &mut [[u8; CHANNELS]] {
        self.rgba.as_chunks_mut::<CHANNELS>().0
    }

    fn index(&self, x: u32, y: u32) -> Option<usize> {
        if x >= self.width || y >= self.height {
            return None;
        }
        usize::try_from(u64::from(y) * u64::from(self.width) + u64::from(x)).ok()
    }
}

/// Checks the size guard and returns the pixel count.
pub(crate) fn pixel_count(width: u32, height: u32) -> Result<usize, RasterError> {
    if !dimensions_allowed(width, height) {
        return Err(RasterError::Dimensions);
    }
    usize::try_from(u64::from(width) * u64::from(height)).map_err(|_| RasterError::Dimensions)
}

/// The `image_dimensions` rule: each side `1…4096`, at most
/// 8,000,000 pixels.
#[must_use]
pub(crate) fn dimensions_allowed(width: u32, height: u32) -> bool {
    (1..=MAX_DIMENSION).contains(&width)
        && (1..=MAX_DIMENSION).contains(&height)
        && u64::from(width) * u64::from(height) <= MAX_DECODED_PIXELS
}
