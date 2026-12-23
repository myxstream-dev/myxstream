//! Shared deck and GUI artwork: palettes, retint (pixels and rasters), SVG
//! tint, the themed brand raster, the single decode point for untrusted
//! images, the theme-input seam and the skin source.
//!
//! Composition (placing art on keys, walls and strips) belongs to
//! `myxstream-render`.

mod brand;
mod decode;
mod icons;
pub mod omarchy;
pub mod packaged;
mod palette;
mod raster;
mod retint;
mod screensaver_assets;
mod theme;
pub mod touch_strip;

pub use brand::{BrandError, BrandMark};
pub use decode::{
    DecodeError, DecodedImage, MAX_DECODE_ALLOC, MAX_IMAGE_BYTES, PNG_SCRATCH_ALLOC, SourceFormat,
    admit_embedded_raster, decode_untrusted, decode_untrusted_with_source_limit,
};
pub use icons::tint_current_color;
pub use palette::{
    ArtworkPalette, ArtworkRole, KeyPalette, deck_colour, minimum_contrast, relative_luminance,
};
pub use raster::{Raster, RasterError};
pub use retint::{Rgba, retint, retint_raster};
pub use screensaver_assets::{ScreensaverPoster, screensaver_branding, screensaver_poster};
pub use theme::{
    DeckArt, DeckTheme, FileProbe, FileStamp, FixedSkinSource, FollowArt, FsProbe, ThemeWall,
};
