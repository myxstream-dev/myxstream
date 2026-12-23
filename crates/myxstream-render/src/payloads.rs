//! Native JPEG/BMP payloads and RGBA fingerprints.

#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "thumbnail dimensions are rounded and clamped to positive u16 descriptor bounds"
)]

use std::borrow::Cow;

use image::imageops::FilterType;
use image::{ImageBuffer, Rgba as ImageRgba};
use myxstream_artwork::{Raster, RasterError};
use sha2::{Digest as _, Sha256};
use turbojpeg::{Compressor, Image, PixelFormat, Subsamp};

use crate::RenderError;

/// A device payload encoding.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ImageEncoding {
    Jpeg,
    Bmp,
}

/// A JPEG payload's chroma sampling, a fact of each device
/// target. A BMP payload ignores it.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum JpegChroma {
    /// 4:2:0 subsampling (`Y` sampling factor `0x22`).
    Subsampled420,
    /// 4:4:4, no chroma subsampling (`Y` sampling factor `0x11`).
    Full444,
}

/// Value-only copy of the HID library's public image descriptor. Keeping
/// this crate free of HID types preserves the adapter boundary; deckd maps
/// `myxstream_deck_hid::ImageSpec` into this at orchestration time.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct NativeImageSpec {
    pub width: u16,
    pub height: u16,
    pub encoding: ImageEncoding,
    /// The chroma sampling of a JPEG payload.
    pub chroma: JpegChroma,
    pub flip_horizontal: bool,
    pub flip_vertical: bool,
    /// Counter-clockwise rotation, before flips.
    pub rotation: u16,
}

/// Precomputed per-channel lookup tables for the display transform.
/// Construct once when settings change; encoding performs only table lookups.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ColourTrim {
    tables: [[u8; 256]; 3],
    values: [u8; 4],
    identity: bool,
}

impl ColourTrim {
    /// Builds the three 256-entry tables from whole-percent gains and gamma
    /// hundredths. Callers validate the ranges at their boundary.
    #[must_use]
    pub fn new(red: u8, green: u8, blue: u8, gamma: u8) -> Self {
        let mut tables = [[0; 256]; 3];
        let exponent = 100.0 / f64::from(gamma);
        for (table, gain) in tables.iter_mut().zip([red, green, blue]) {
            let gain = f64::from(gain) / 100.0;
            for (input, output) in table.iter_mut().enumerate() {
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "the lookup-table input is exactly 0 through 255"
                )]
                let normal = input as f64 / 255.0;
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "the formula is rounded and clamped to one byte"
                )]
                let value = (255.0 * gain * normal.powf(exponent))
                    .round()
                    .clamp(0.0, 255.0) as u8;
                *output = value;
            }
        }
        Self {
            tables,
            values: [red, green, blue, gamma],
            identity: red == 100 && green == 100 && blue == 100 && gamma == 100,
        }
    }

    #[must_use]
    pub const fn is_identity(&self) -> bool {
        self.identity
    }

    #[must_use]
    pub const fn cache_key(&self) -> [u8; 4] {
        self.values
    }

    fn apply_in_place(&self, raster: &mut Raster) {
        for pixel in raster.as_rgba8_mut().as_chunks_mut::<4>().0 {
            self.apply_pixel(pixel);
        }
    }

    fn apply_pixel(&self, pixel: &mut [u8; 4]) {
        let [red, green, blue] = &self.tables;
        pixel[0] = red.get(usize::from(pixel[0])).copied().unwrap_or(pixel[0]);
        pixel[1] = green
            .get(usize::from(pixel[1]))
            .copied()
            .unwrap_or(pixel[1]);
        pixel[2] = blue.get(usize::from(pixel[2])).copied().unwrap_or(pixel[2]);
    }
}

/// SHA-256 of `width || height || rgba`, with dimensions as big-endian u32.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Lowercase wire spelling used by deck frame DTOs.
    #[must_use]
    pub fn to_hex(self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut text = String::with_capacity(64);
        for byte in self.0 {
            for nibble in [byte >> 4, byte & 0x0f] {
                if let Some(digit) = HEX.get(usize::from(nibble)) {
                    text.push(char::from(*digit));
                }
            }
        }
        text
    }
}

/// Fingerprints composed RGBA, including its dimensions.
/// Encoding choices therefore cannot change write suppression.
#[must_use]
pub fn fingerprint(raster: &Raster) -> Fingerprint {
    let mut digest = Sha256::new();
    digest.update(raster.width().to_be_bytes());
    digest.update(raster.height().to_be_bytes());
    digest.update(raster.as_rgba8());
    Fingerprint(digest.finalize().into())
}

/// Applies the library's shrink-only transform, rotation and flips, then
/// writes quality-100 baseline JPEG at the target's chroma sampling, or
/// deterministic 24-bit BMP.
///
/// # Errors
///
/// Returns an error for invalid dimensions or rotation, oversized buffers,
/// raster conversion failures, or a JPEG encoder failure.
pub fn encode_native(spec: NativeImageSpec, raster: &Raster) -> Result<Vec<u8>, RenderError> {
    let transformed = transform(spec, raster)?;
    match spec.encoding {
        ImageEncoding::Jpeg => encode_jpeg(&transformed, spec.chroma),
        ImageEncoding::Bmp => encode_bmp(&transformed),
    }
}

/// Applies a physical deck's trim immediately before the existing native
/// orientation and encoding. Identity callers use [`encode_native`] so its
/// byte stream remains exactly unchanged.
///
/// # Errors
///
/// Returns an error for invalid dimensions or rotation, oversized buffers,
/// raster conversion failures, or a JPEG encoder failure.
pub fn encode_native_trimmed(
    spec: NativeImageSpec,
    raster: &Raster,
    trim: &ColourTrim,
) -> Result<Vec<u8>, RenderError> {
    if spec.width == 0 || spec.height == 0 {
        return Err(RenderError::Raster(RasterError::Dimensions));
    }
    let thumbnail = thumbnail(raster, u32::from(spec.width), u32::from(spec.height))?;
    let transformed = orient(
        thumbnail,
        spec.rotation,
        spec.flip_horizontal,
        spec.flip_vertical,
        Some(trim),
    )?;
    match spec.encoding {
        ImageEncoding::Jpeg => encode_jpeg(&transformed, spec.chroma),
        ImageEncoding::Bmp => encode_bmp(&transformed),
    }
}

/// Applies trim through a caller-owned RGBA buffer, retaining its capacity
/// for the next frame on that device. This removes the native-size key and
/// strip path's per-frame raster allocation after its first encode.
///
/// # Errors
///
/// Returns the same errors as [`encode_native_trimmed`].
pub fn encode_native_trimmed_reusing(
    spec: NativeImageSpec,
    raster: &Raster,
    trim: &ColourTrim,
    scratch: &mut Vec<u8>,
) -> Result<Vec<u8>, RenderError> {
    if spec.width == 0 || spec.height == 0 {
        return Err(RenderError::Raster(RasterError::Dimensions));
    }
    scratch.clear();
    scratch.extend_from_slice(raster.as_rgba8());
    let bytes = std::mem::take(scratch);
    let mut trimmed = Raster::from_rgba8(raster.width(), raster.height(), bytes)?;
    trim.apply_in_place(&mut trimmed);
    let result = encode_native(spec, &trimmed);
    *scratch = trimmed.into_rgba8();
    result
}

/// Shrinks, rotates and flips without copying when every step is the
/// identity, so an already native-sized, unrotated raster is encoded
/// straight from the caller's buffer.
fn transform(spec: NativeImageSpec, raster: &Raster) -> Result<Cow<'_, Raster>, RenderError> {
    if spec.width == 0 || spec.height == 0 {
        return Err(RenderError::Raster(RasterError::Dimensions));
    }
    let thumbnail = thumbnail(raster, u32::from(spec.width), u32::from(spec.height))?;
    orient(
        thumbnail,
        spec.rotation,
        spec.flip_horizontal,
        spec.flip_vertical,
        None,
    )
}

/// The shrink-only step: a raster that already fits is used as is.
fn thumbnail(
    raster: &Raster,
    max_width: u32,
    max_height: u32,
) -> Result<Cow<'_, Raster>, RenderError> {
    if raster.width() <= max_width && raster.height() <= max_height {
        return Ok(Cow::Borrowed(raster));
    }
    let scale = (f64::from(max_width) / f64::from(raster.width()))
        .min(f64::from(max_height) / f64::from(raster.height()));
    let width = (f64::from(raster.width()) * scale)
        .round()
        .clamp(1.0, f64::from(max_width)) as u32;
    let height = (f64::from(raster.height()) * scale)
        .round()
        .clamp(1.0, f64::from(max_height)) as u32;
    let image = ImageBuffer::<ImageRgba<u8>, &[u8]>::from_raw(
        raster.width(),
        raster.height(),
        raster.as_rgba8(),
    )
    .ok_or(RenderError::Raster(RasterError::BufferLength))?;
    let resized = image::imageops::resize(&image, width, height, FilterType::Lanczos3);
    Ok(Cow::Owned(Raster::from_rgba8(
        width,
        height,
        resized.into_raw(),
    )?))
}

/// The counter-clockwise rotation and then the flips, in one pass.
///
/// A half turn equals both flips, and a three-quarter turn equals a quarter
/// turn followed by both flips, so every transform reduces to an optional
/// quarter turn plus a row-order and a pixel-order reversal.
fn orient<'a>(
    mut raster: Cow<'a, Raster>,
    degrees: u16,
    horizontal: bool,
    vertical: bool,
    trim: Option<&ColourTrim>,
) -> Result<Cow<'a, Raster>, RenderError> {
    let (quarter, half) = match degrees % 360 {
        0 => (false, false),
        90 => (true, false),
        180 => (false, true),
        270 => (true, true),
        _ => return Err(RenderError::Rotation),
    };
    let (horizontal, vertical) = (horizontal != half, vertical != half);
    if !quarter && !horizontal && !vertical {
        if let Some(trim) = trim.filter(|trim| !trim.is_identity()) {
            trim.apply_in_place(raster.to_mut());
        }
        return Ok(raster);
    }
    let source = raster.as_ref();
    let (width, height) = (source.width(), source.height());
    let (out_width, out_height) = if quarter {
        (height, width)
    } else {
        (width, height)
    };
    let mut bytes = vec![0; rgba_len(out_width, out_height)?];
    let out_rows = bytes.chunks_exact_mut(rgba_len(out_width, 1)?);
    if quarter {
        // A quarter turn makes output row `y` the source column
        // `width - 1 - y`, read top to bottom.
        let pixels = source.as_rgba8().as_chunks::<4>().0;
        let source_width = usize::try_from(width).map_err(|_| RenderError::ImageTooLarge)?;
        let out_height = usize::try_from(out_height).map_err(|_| RenderError::ImageTooLarge)?;
        for (y, out_row) in out_rows.enumerate() {
            let flipped_y = if vertical { out_height - 1 - y } else { y };
            let column = pixels
                .get(source_width - 1 - flipped_y..)
                .unwrap_or_default()
                .iter()
                .step_by(source_width);
            let targets = out_row.as_chunks_mut::<4>().0.iter_mut();
            if horizontal {
                targets.zip(column.rev()).for_each(|(to, from)| {
                    *to = *from;
                    if let Some(trim) = trim {
                        trim.apply_pixel(to);
                    }
                });
            } else {
                targets.zip(column).for_each(|(to, from)| {
                    *to = *from;
                    if let Some(trim) = trim {
                        trim.apply_pixel(to);
                    }
                });
            }
        }
    } else {
        let source_rows = source.as_rgba8().chunks_exact(rgba_len(width, 1)?);
        if vertical {
            out_rows
                .zip(source_rows.rev())
                .for_each(|(to, from)| copy_row(to, from, horizontal, trim));
        } else {
            out_rows
                .zip(source_rows)
                .for_each(|(to, from)| copy_row(to, from, horizontal, trim));
        }
    }
    Ok(Cow::Owned(Raster::from_rgba8(
        out_width, out_height, bytes,
    )?))
}

/// Copies one RGBA row, reversing its pixel order for a horizontal flip.
fn copy_row(target: &mut [u8], source: &[u8], reverse: bool, trim: Option<&ColourTrim>) {
    if reverse {
        let sources = source.as_chunks::<4>().0.iter().rev();
        for (to, from) in target.as_chunks_mut::<4>().0.iter_mut().zip(sources) {
            *to = *from;
            if let Some(trim) = trim {
                trim.apply_pixel(to);
            }
        }
    } else {
        target.copy_from_slice(source);
        if let Some(trim) = trim {
            for pixel in target.as_chunks_mut::<4>().0 {
                trim.apply_pixel(pixel);
            }
        }
    }
}

fn rgba_len(width: u32, height: u32) -> Result<usize, RenderError> {
    usize::try_from(u64::from(width) * u64::from(height) * 4)
        .map_err(|_| RenderError::ImageTooLarge)
}

fn encode_jpeg(raster: &Raster, chroma: JpegChroma) -> Result<Vec<u8>, RenderError> {
    let width = usize::try_from(raster.width()).map_err(|_| RenderError::ImageTooLarge)?;
    let height = usize::try_from(raster.height()).map_err(|_| RenderError::ImageTooLarge)?;
    let pitch = width.checked_mul(4).ok_or(RenderError::ImageTooLarge)?;
    let mut compressor = Compressor::new()?;
    compressor.set_quality(100)?;
    compressor.set_subsamp(match chroma {
        JpegChroma::Subsampled420 => Subsamp::Sub2x2,
        JpegChroma::Full444 => Subsamp::None,
    })?;
    compressor.set_optimize(false)?;
    compressor.set_progressive(false)?;
    compressor.set_arithmetic(false)?;
    compressor
        .compress_to_vec(Image {
            pixels: raster.as_rgba8(),
            width,
            pitch,
            height,
            format: PixelFormat::RGBA,
        })
        .map_err(RenderError::from)
}

fn encode_bmp(raster: &Raster) -> Result<Vec<u8>, RenderError> {
    const HEADER: usize = 54;
    let width = usize::try_from(raster.width()).map_err(|_| RenderError::ImageTooLarge)?;
    let height = usize::try_from(raster.height()).map_err(|_| RenderError::ImageTooLarge)?;
    let row_data = width.checked_mul(3).ok_or(RenderError::ImageTooLarge)?;
    let row_len = row_data
        .checked_add(3)
        .map(|value| value & !3)
        .ok_or(RenderError::ImageTooLarge)?;
    let pixel_bytes = row_len
        .checked_mul(height)
        .ok_or(RenderError::ImageTooLarge)?;
    let file_len = HEADER
        .checked_add(pixel_bytes)
        .ok_or(RenderError::ImageTooLarge)?;
    let file_len_u32 = u32::try_from(file_len).map_err(|_| RenderError::ImageTooLarge)?;
    let pixel_bytes_u32 = u32::try_from(pixel_bytes).map_err(|_| RenderError::ImageTooLarge)?;
    let width_i32 = i32::try_from(width).map_err(|_| RenderError::ImageTooLarge)?;
    let height_i32 = i32::try_from(height).map_err(|_| RenderError::ImageTooLarge)?;

    let mut output = vec![0; file_len];
    output
        .get_mut(0..2)
        .ok_or(RenderError::ImageTooLarge)?
        .copy_from_slice(b"BM");
    put_u32(&mut output, 2, file_len_u32)?;
    put_u32(&mut output, 10, 54)?;
    put_u32(&mut output, 14, 40)?;
    put_i32(&mut output, 18, width_i32)?;
    put_i32(&mut output, 22, height_i32)?;
    put_u16(&mut output, 26, 1)?;
    put_u16(&mut output, 28, 24)?;
    put_u32(&mut output, 34, pixel_bytes_u32)?;
    put_i32(&mut output, 38, 3780)?;
    put_i32(&mut output, 42, 3780)?;

    // Bottom-up rows of BGR pixels; each row's zero padding stays in place.
    let source_row_len = width.checked_mul(4).ok_or(RenderError::ImageTooLarge)?;
    let source_rows = raster.as_rgba8().chunks_exact(source_row_len).rev();
    let target_rows = output
        .get_mut(HEADER..)
        .ok_or(RenderError::ImageTooLarge)?
        .chunks_exact_mut(row_len);
    for (target, source) in target_rows.zip(source_rows) {
        let targets = target
            .get_mut(..row_data)
            .ok_or(RenderError::ImageTooLarge)?
            .as_chunks_mut::<3>()
            .0;
        for (to, &[red, green, blue, _alpha]) in targets.iter_mut().zip(source.as_chunks::<4>().0) {
            *to = [blue, green, red];
        }
    }
    Ok(output)
}

fn put_u16(output: &mut [u8], offset: usize, value: u16) -> Result<(), RenderError> {
    output
        .get_mut(offset..offset + 2)
        .ok_or(RenderError::ImageTooLarge)?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn put_u32(output: &mut [u8], offset: usize, value: u32) -> Result<(), RenderError> {
    output
        .get_mut(offset..offset + 4)
        .ok_or(RenderError::ImageTooLarge)?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn put_i32(output: &mut [u8], offset: usize, value: i32) -> Result<(), RenderError> {
    output
        .get_mut(offset..offset + 4)
        .ok_or(RenderError::ImageTooLarge)?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

#[cfg(test)]
mod tests;
