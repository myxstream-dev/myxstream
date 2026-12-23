//! Preview PNG encoding.

use image::ImageEncoder as _;
use myxstream_artwork::Raster;

use crate::RenderError;

/// Encodes one RGBA preview as PNG. This is lazy caller-requested work and
/// is never part of fingerprinting or HID payload generation.
///
/// # Errors
///
/// Returns an image error if PNG encoding fails.
pub fn encode_preview_png(raster: &Raster) -> Result<Vec<u8>, RenderError> {
    let mut output = Vec::new();
    image::codecs::png::PngEncoder::new(&mut output).write_image(
        raster.as_rgba8(),
        raster.width(),
        raster.height(),
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(output)
}
