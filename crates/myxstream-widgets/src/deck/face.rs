//! Deck face images: daemon-rendered PNGs shown on keys, zones and page
//! faces.
//!
//! A face arrives as a `DataUri` (`myxstream-ipc`) whose PNG
//! bytes the app hands here. They are untrusted, so they are decoded only by
//! [`myxstream_artwork::decode_untrusted`] (with its limits) and
//! shown as tiled RGBA [`image::Handle`]s: never by `image`'s own decoders and
//! never as an SVG handle. Decoding is CPU work, so the app runs
//! [`FaceImage::decode`] off the async threads (`spawn_blocking`) and keeps the result in its model.

use std::sync::Arc;

use iced::advanced::{graphics::core::Bytes, image};
use myxstream_artwork::{DecodeError, Raster, decode_untrusted};

/// Why a face could not be shown.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum FaceError {
    #[error("face image refused: {0}")]
    Decode(#[from] DecodeError),
}

/// `iced_wgpu` 0.14 defers first-frame uploads at or above this size
/// (`image/cache.rs::MAX_SYNC_SIZE`). Every handle we submit stays below it.
pub(crate) const ICED_WGPU_MAX_SYNC_UPLOAD_BYTES: usize = 2 * 1024 * 1024;

/// Keeping bands at half iced's cutoff leaves room for future row widths and
/// makes the invariant obvious in diagnostics.
pub(crate) const RGBA_BAND_TARGET_BYTES: usize = 1024 * 1024;

/// One horizontal, row-aligned piece of a larger RGBA image.
#[derive(Clone, Debug)]
pub(crate) struct RgbaBand {
    pub(crate) first_row: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) handle: image::Handle,
}

impl RgbaBand {
    pub(crate) fn byte_len(&self) -> usize {
        usize::try_from(u64::from(self.width) * u64::from(self.height) * 4).unwrap_or(usize::MAX)
    }
}

/// Splits complete RGBA rows into renderer-safe handles without changing a
/// pixel. Carousel warps render directly into bands with the same size target.
fn rgba_bands(width: u32, height: u32, rgba: &Bytes) -> Arc<[RgbaBand]> {
    let Some(row_bytes) = usize::try_from(u64::from(width) * 4)
        .ok()
        .filter(|bytes| *bytes > 0)
    else {
        return Arc::default();
    };
    let Some(expected) = usize::try_from(height)
        .ok()
        .and_then(|height| row_bytes.checked_mul(height))
    else {
        return Arc::default();
    };
    if rgba.len() != expected {
        return Arc::default();
    }
    let rows_per_band = (RGBA_BAND_TARGET_BYTES / row_bytes).max(1);
    let band_bytes = row_bytes * rows_per_band;
    let bands: Arc<[_]> = rgba
        .chunks(band_bytes)
        .enumerate()
        .map(|(index, pixels)| {
            let first_row = u32::try_from(index * rows_per_band).unwrap_or(u32::MAX);
            let band_height = u32::try_from(pixels.len() / row_bytes).unwrap_or(u32::MAX);
            let start = index * band_bytes;
            let handle = image::Handle::from_rgba(
                width,
                band_height,
                rgba.slice(start..start + pixels.len()),
            );
            RgbaBand {
                first_row,
                width,
                height: band_height,
                handle,
            }
        })
        .collect();
    debug_assert!(
        bands
            .iter()
            .all(|band| band.byte_len() < ICED_WGPU_MAX_SYNC_UPLOAD_BYTES)
    );
    bands
}

/// One decoded face: renderer-safe horizontal bands, its RGBA8 pixels (for the CPU
/// page-face composition), and the `source` string the layout dump reports
/// (a `data:image/png;base64,…` URL).
#[derive(Clone, Debug)]
pub struct FaceImage {
    width: u32,
    height: u32,
    rgba: Bytes,
    bands: Arc<[RgbaBand]>,
    source: Arc<String>,
}

impl PartialEq for FaceImage {
    fn eq(&self, other: &Self) -> bool {
        self.width == other.width
            && self.height == other.height
            && self.source == other.source
            && self.rgba() == other.rgba()
    }
}

impl FaceImage {
    /// Verifies and decodes `png` (untrusted daemon bytes).
    ///
    /// # Errors
    ///
    /// The artwork decoder's refusal: wrong format, oversized, animated,
    /// out-of-range dimensions or a malformed file.
    pub fn decode(png: &[u8], source: impl Into<String>) -> Result<Self, FaceError> {
        Ok(Self::from_raster(
            decode_untrusted(png)?.into_raster(),
            source,
        ))
    }

    /// Prepares a verified artwork raster for display, retaining its pixels and source.
    #[must_use]
    pub fn from_raster(raster: Raster, source: impl Into<String>) -> Self {
        let (width, height) = (raster.width(), raster.height());
        Self::from_rgba(width, height, raster.into_rgba8(), source)
    }

    /// Already-verified RGBA8 pixels (`width × height × 4` bytes), such as a
    /// raster the CPU compositor produced.
    #[must_use]
    pub(crate) fn from_rgba(
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        source: impl Into<String>,
    ) -> Self {
        let rgba = Bytes::from(rgba);
        let bands = rgba_bands(width, height, &rgba);
        Self {
            width,
            height,
            rgba,
            bands,
            source: Arc::new(source.into()),
        }
    }

    #[must_use]
    pub(crate) fn bands(&self) -> &[RgbaBand] {
        &self.bands
    }

    /// The URL the dump reports as the preview `Image`'s `source`.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Straight-alpha RGBA8, row-major.
    #[must_use]
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// One renderer handle for the whole face: its single band's upload, or
    /// a new upload of every pixel when the face spans several bands. Take
    /// it once per arriving face, never per view: a new upload is a new
    /// texture (option previews, which round their corners).
    #[must_use]
    pub fn whole_handle(&self) -> image::Handle {
        match self.bands.as_ref() {
            // clone: the handle shares the band's upload.
            [band] => band.handle.clone(),
            // clone: the new upload shares the face's pixel storage.
            _ => image::Handle::from_rgba(self.width, self.height, self.rgba.clone()),
        }
    }
}

#[cfg(test)]
pub(crate) mod test_png;

#[cfg(test)]
mod tests;
