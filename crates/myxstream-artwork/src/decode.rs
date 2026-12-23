//! The single decode point for untrusted images.
//!
//! Asset import, icon packs and plugin data URIs all decode through
//! [`decode_untrusted`]; the GUI's clipboard import alone uses
//! [`decode_untrusted_with_source_limit`], which differs only in check 1.
//! The checks run in the order of the admission rule, each refusal naming
//! its check:
//!
//! 1. at most 8 MiB of input (`image_size`);
//! 2. PNG, JPEG or WebP magic bytes; the decoder is chosen by the magic, so
//!    the decoded format always equals it (`image_format`);
//! 3. the container headers are read and every declared size checked - each
//!    side `1…4096`, at most 8,000,000 pixels, and (WebP) every bitstream
//!    equal to the canvas or animation frame it fills - **before** any
//!    decoder or pixel buffer exists (`image_dimensions`);
//! 4. an animation of more than one frame is refused; a one-frame APNG or
//!    animated WebP is a still image (`image_animated`);
//! 5. the container structure is verified (PNG chunk CRCs through `IEND`,
//!    JPEG markers through `EOI`), then the image is fully decoded under
//!    [`image::Limits`] (`image_decode`).
//!
//! Decoding is pure (bytes in, raster out) and does no I/O.

use std::io::Cursor;

use image::codecs::jpeg::JpegDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::error::LimitErrorKind;
use image::{DynamicImage, ImageDecoder, ImageError, Limits};
use myxstream_core::limits::{MAX_ASSET_BYTES, MAX_DECODED_PIXELS, MAX_DIMENSION};

use crate::raster::{Raster, dimensions_allowed};

mod header;
mod structure;

/// Largest accepted encoded image (`image_size`; at most 8 MiB).
pub const MAX_IMAGE_BYTES: usize = MAX_ASSET_BYTES;

/// The `image::Limits::max_alloc` budget for the decoder output.
///
/// Sized from the 8,000,000-pixel product rule: the widest
/// decoder output these formats produce is 16-bit RGBA (8 bytes per pixel,
/// PNG only), so 64,000,000 bytes, plus 16 MiB of headroom for the WebP and
/// JPEG decoders' own accounting.
pub const MAX_DECODE_ALLOC: u64 = MAX_DECODED_PIXELS * 8 + 16 * 1024 * 1024;

/// The `png` crate's own working budget (decompressed ancillary chunks such
/// as `iCCP`/`zTXt`, row buffers), separate from the output buffer: the
/// `png` crate receives only the `max_alloc` it is constructed with.
pub const PNG_SCRATCH_ALLOC: u64 = 16 * 1024 * 1024;

/// The encoded formats admitted.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SourceFormat {
    Png,
    Jpeg,
    Webp,
}

impl SourceFormat {
    /// The `media_type`.
    #[must_use]
    pub const fn media_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }

    /// Identifies the format from the leading magic bytes.
    #[must_use]
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            Some(Self::Jpeg)
        } else if bytes.get(..4) == Some(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            Some(Self::Webp)
        } else {
            None
        }
    }
}

/// An untrusted image refused by one check.
///
/// The variants carry no input detail: their texts are the fixed texts
/// the daemon maps through [`DecodeError::check_id`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum DecodeError {
    /// `image_format`: not PNG, JPEG or WebP by magic bytes.
    #[error("image is not a PNG, JPEG or WebP file")]
    Format,
    /// `image_size`: more than 8 MiB of input.
    #[error("image exceeds the 8 MiB limit")]
    Size,
    /// `image_animated`: an animated PNG or WebP container.
    #[error("animated images are not supported")]
    Animated,
    /// `image_dimensions`: a side outside `1…4096` or more than 8,000,000
    /// pixels.
    #[error("image dimensions exceed the safe rendering limit")]
    Dimensions,
    /// `image_decode`: malformed, truncated or over the decode budget.
    #[error("image could not be decoded")]
    Decode,
}

impl DecodeError {
    /// The `data.check` id.
    #[must_use]
    pub const fn check_id(self) -> &'static str {
        match self {
            Self::Format => "image_format",
            Self::Size => "image_size",
            Self::Animated => "image_animated",
            Self::Dimensions => "image_dimensions",
            Self::Decode => "image_decode",
        }
    }
}

/// A verified, fully decoded image.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodedImage {
    format: SourceFormat,
    raster: Raster,
}

impl DecodedImage {
    /// The encoded format.
    #[must_use]
    pub const fn format(&self) -> SourceFormat {
        self.format
    }

    /// The decoded RGBA8 pixels.
    #[must_use]
    pub const fn raster(&self) -> &Raster {
        &self.raster
    }

    /// Releases the decoded RGBA8 pixels.
    #[must_use]
    pub fn into_raster(self) -> Raster {
        self.raster
    }
}

/// Verifies and decodes untrusted PNG, JPEG or WebP bytes.
///
/// Every size is checked from the headers before any decoder or pixel
/// buffer exists.
///
/// Memory per call, beyond the caller's input buffer. Ceiling by
/// construction: decoder output ≤ 64,000,000 bytes (16-bit RGBA at the pixel
/// limit) + the RGBA8 result ≤ 32,000,000 bytes + the `png` working budget
/// ([`PNG_SCRATCH_ALLOC`], 16 MiB) or the JPEG decoder's copy of the input
/// (≤ 8 MiB) plus `zune-jpeg`'s component planes - about 113 MB. Measured
/// peak RSS above baseline (release build,
/// `tests/raster/decode.rs` `memory_probe`): 16-bit RGBA PNG at
/// the limit 92 MiB (also Adam7), JPEG at the limit 53 MiB (RGB) and 87 MiB
/// (progressive CMYK: `zune-jpeg`'s component buffers sit outside
/// `image::Limits`), 8-bit PNG and
/// lossless WebP at the limit 31 MiB and 30 MiB, an 80 MB `iCCP` bomb 15 MiB
/// (refused), a 12000 × 12000 frame in a 16 × 16 WebP canvas 0 MiB
/// (refused from the header). deckd bounds concurrent decodes.
///
/// # Errors
///
/// The first failing check, in the order listed in the module docs.
pub fn decode_untrusted(bytes: &[u8]) -> Result<DecodedImage, DecodeError> {
    decode_untrusted_with_source_limit(bytes, MAX_IMAGE_BYTES)
}

/// [`decode_untrusted`] with `max_source` bytes in place of the 8 MiB input
/// cap (check 1). Every other check (format, header dimensions, animation,
/// structure, the pixel, allocation, `iCCP` and PNG working budgets) is the
/// same code.
///
/// Only the GUI's clipboard import uses it, with a 64 MiB source cap:
/// memory safety comes from the pixel and
/// dimension limits, not the source size. The decoded image is re-encoded
/// and held to the 8 MiB asset cap by its caller. Memory per call grows by
/// the JPEG decoder's copy of the larger input (≤ `max_source`).
///
/// # Errors
///
/// As [`decode_untrusted`]; [`DecodeError::Size`] past `max_source`.
pub fn decode_untrusted_with_source_limit(
    bytes: &[u8],
    max_source: usize,
) -> Result<DecodedImage, DecodeError> {
    if bytes.len() > max_source {
        return Err(DecodeError::Size);
    }
    let format = SourceFormat::sniff(bytes).ok_or(DecodeError::Format)?;
    let raster = match format {
        SourceFormat::Png => {
            let header = header::png(bytes).map_err(refusal)?;
            let mut decoder =
                PngDecoder::with_limits(Cursor::new(bytes), limits(PNG_SCRATCH_ALLOC))
                    .map_err(header_error)?;
            check_dimensions(&decoder)?;
            still(header)?;
            if header.has_icc_profile {
                icc_profile_within_limit(&mut decoder)?;
            }
            structure::verify_png(bytes).map_err(|_| DecodeError::Decode)?;
            finish(decoder)?
        }
        SourceFormat::Jpeg => {
            let header = header::jpeg(bytes).map_err(refusal)?;
            let decoder = JpegDecoder::new(Cursor::new(bytes)).map_err(header_error)?;
            check_dimensions(&decoder)?;
            still(header)?;
            structure::verify_jpeg(bytes).map_err(|_| DecodeError::Decode)?;
            finish(decoder)?
        }
        SourceFormat::Webp => {
            let header = header::webp(bytes).map_err(refusal)?;
            let decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(header_error)?;
            check_dimensions(&decoder)?;
            still(header)?;
            finish(decoder)?
        }
    };
    Ok(DecodedImage { format, raster })
}

/// Check the format, dimensions and still-image requirement before the
/// bounded SVG renderer receives embedded PNG or JPEG data.
///
/// # Errors
///
/// A source-size, format, dimension, animation or malformed header refusal.
pub fn admit_embedded_raster(bytes: &[u8]) -> Result<(SourceFormat, u64), DecodeError> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(DecodeError::Size);
    }
    let format = SourceFormat::sniff(bytes).ok_or(DecodeError::Format)?;
    let header = match format {
        SourceFormat::Png => header::png(bytes),
        SourceFormat::Jpeg => header::jpeg(bytes),
        SourceFormat::Webp => return Err(DecodeError::Format),
    }
    .map_err(refusal)?;
    still(header)?;
    Ok((format, header.pixels))
}

fn refusal(refusal: header::Refusal) -> DecodeError {
    match refusal {
        header::Refusal::Dimensions => DecodeError::Dimensions,
        header::Refusal::Malformed => DecodeError::Decode,
    }
}

/// Maximum decoded size of an embedded `iCCP` profile.
const MAX_ICC_PROFILE_BYTES: usize = 1024 * 1024;

/// Refuses an embedded profile if it cannot be decoded within the PNG
/// scratch allocation or exceeds 1 MiB after decoding.
fn icc_profile_within_limit(decoder: &mut impl ImageDecoder) -> Result<(), DecodeError> {
    match decoder.icc_profile() {
        Ok(Some(profile)) if profile.len() <= MAX_ICC_PROFILE_BYTES => Ok(()),
        _ => Err(DecodeError::Decode),
    }
}

/// Refuses an image whose frame count is not one.
fn still(header: header::Header) -> Result<(), DecodeError> {
    if header.frames == 1 {
        Ok(())
    } else {
        Err(DecodeError::Animated)
    }
}

fn limits(max_alloc: u64) -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(max_alloc);
    limits
}

/// A header error: a strict dimension limit is `image_dimensions`, anything
/// else is undecodable.
fn header_error(error: ImageError) -> DecodeError {
    match error {
        ImageError::Limits(limit) if matches!(limit.kind(), LimitErrorKind::DimensionError) => {
            DecodeError::Dimensions
        }
        _ => DecodeError::Decode,
    }
}

fn check_dimensions(decoder: &impl ImageDecoder) -> Result<(), DecodeError> {
    let (width, height) = decoder.dimensions();
    if dimensions_allowed(width, height) {
        Ok(())
    } else {
        Err(DecodeError::Dimensions)
    }
}

/// Decodes the pixels under the allocation budget and converts to RGBA8.
fn finish(decoder: impl ImageDecoder) -> Result<Raster, DecodeError> {
    let mut decoder = decoder;
    let mut limits = limits(MAX_DECODE_ALLOC);
    limits
        .reserve(decoder.total_bytes())
        .map_err(|_| DecodeError::Decode)?;
    decoder.set_limits(limits).map_err(header_error)?;
    let image = DynamicImage::from_decoder(decoder).map_err(|_| DecodeError::Decode)?;
    let rgba = image.into_rgba8();
    let (width, height) = rgba.dimensions();
    Raster::from_rgba8(width, height, rgba.into_raw()).map_err(|_| DecodeError::Dimensions)
}
