//! Synchronous CPU rendering for Stream Deck keys and native dial segments.
//!
//! The crate has no runtime or device transport. Callers snapshot state, run
//! rendering on their blocking worker, then hand the encoded bytes to the HID
//! adapter.

mod cache;
mod composition;
mod error;
mod fonts;
mod layouts;
mod payloads;
mod presentation;
mod review;

pub use cache::{CacheLimits, CacheStats, CompositionKey};
pub use composition::{
    Alignment, CardSlot, ComposeInput, FaceGlyphResolver, FaceTime, GlyphFallbackCounts, GlyphMask,
    GlyphMasks, GlyphRequest, GlyphRole, GlyphSource, GlyphStyle, InfobarPage, InfobarPalette,
    Renderer, SCROLL_PIXELS_PER_SECOND, SCROLL_REST, ScrollKey, SegmentComposition, SlotBackground,
    SlotImage, SlotStyle, TriggerSlot, face_role_color, infobar_touch_tint, native_title_size,
    scrolling_line_offset,
};
pub use error::RenderError;
pub use fonts::{
    FontFamily, FontLookup, FontLookupError, FontMatch, FontRequest, NoFontLookup, SystemFontLookup,
};
pub use layouts::{
    BarItem, BarKind, BuiltinLayout, GradientStop, Layout, LayoutColor, LayoutContent, LayoutFill,
    LayoutItem, LayoutRect, MAX_PLUGIN_SVG_BYTES, PixmapItem, PixmapResolver, TextAlignment,
    TextItem, TextOverflow, rasterize_plugin_svg,
};
pub use payloads::{
    ColourTrim, Fingerprint, ImageEncoding, JpegChroma, NativeImageSpec, encode_native,
    encode_native_trimmed, encode_native_trimmed_reusing, fingerprint,
};
pub use presentation::{
    FitMode, PageBackgroundFrame, PageSurface, PresentationFrame, PresentationGeometry,
    ScreensaverPoster, composite_page_face, render_brand_presentation, render_offline_presentation,
    render_page_backgrounds, render_pixel_clock, render_screensaver_presentation, render_surface,
};
pub use review::encode_preview_png;
