//! Native on-screen virtual deck.

pub mod link;
pub mod model;
pub mod paint;
pub mod wayland;

use myxstream_artwork::{DecodeError, decode_untrusted};
use tiny_skia::{ColorU8, IntSize, Pixmap};

use model::Rgba;
pub use wayland::run;

/// A premultiplied face and the straight-alpha colour used by set-up tiles.
#[derive(Debug)]
pub struct VirtualFace {
    pixmap: Pixmap,
    centre: Rgba,
}

impl VirtualFace {
    fn decode(png: &[u8]) -> Result<Self, DecodeError> {
        let raster = decode_untrusted(png)?.into_raster();
        let (width, height) = (raster.width(), raster.height());
        let size = IntSize::from_wh(width, height).ok_or(DecodeError::Dimensions)?;
        // The decoder bounds the dimensions and the pixel count.
        let centre_index = ((height / 2) * width + width / 2) as usize;
        let mut rgba = raster.into_rgba8();
        let (pixels, _) = rgba.as_chunks_mut::<4>();
        let &[red, green, blue, alpha] = pixels.get(centre_index).ok_or(DecodeError::Decode)?;
        let centre = Rgba {
            red,
            green,
            blue,
            alpha,
        };
        for pixel in pixels {
            let [red, green, blue, alpha] = *pixel;
            let colour = ColorU8::from_rgba(red, green, blue, alpha).premultiply();
            *pixel = [colour.red(), colour.green(), colour.blue(), colour.alpha()];
        }
        let pixmap = Pixmap::from_vec(rgba, size).ok_or(DecodeError::Decode)?;
        Ok(Self { pixmap, centre })
    }
}
