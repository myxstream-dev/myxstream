//! Key and native dial-segment composition.
//!
//! This module owns the public slot types, caches and composition dispatch.
//! `faces` draws native faces, `ground` resolves the surface and contrast, and
//! `setup_mark` draws status marks. `text` fits and paints authored typography,
//! `title_contrast` prepares its outline, `raster_ops` handles glyphs and
//! compositing, and `shapes` draws shared primitives.

#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "render coordinates and coverage are clamped to bounded pixel surfaces before conversion"
)]

use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

use crate::RenderError;
use crate::cache::{ByteLru, CacheLimits, CacheStats, CompositionKey};
use crate::fonts::{FaceWeight, FontBook, FontFamily, FontLookup};
use myxstream_actions::presentation::{NativeFace, TurnMark};
use myxstream_artwork::{KeyPalette, Raster, Rgba};
use myxstream_core::skin::Color;
use sha2::{Digest as _, Sha256};

mod faces;
mod ground;
mod raster_ops;
mod setup_mark;
mod shapes;
mod text;
pub use faces::{
    FaceTime, InfobarPage, InfobarPalette, infobar_touch_tint, native_title_size,
    role_color as face_role_color,
};
pub use ground::SlotBackground;
use ground::YieldedFace;
pub(crate) use ground::{FaceGround, InkBox};
pub(crate) use raster_ops::{
    GLYPH_BOX_TOP, blend_pixel, composite, face_glyph_from_masks, pixel_offset, resize,
};
#[cfg(test)]
use raster_ops::{center_offset, dilate_raster_horizontal, render_glyph};
use raster_ops::{
    dilate_mask, draw_deck_key_band, draw_deck_key_band_rect, glyph_field, overlay_mask_at,
    percentage_offset, place_image, placement, role_color, shear_mask_expanded,
};
pub(crate) use shapes::{fill_pill, fill_polygon};
pub(crate) use text::{CoverageMask, TextBounds, TextPlan};
use text::{TextLayer, overlay_text_ink};
#[cfg(test)]
use text::{glyph_band, glyph_band_line, over_glyph_ink, overlay_text_color};
#[cfg(test)]
use title_contrast::{outlined_title_mask, title_layer};
const COMPOSED_CACHE_ENTRIES: usize = 256;
const GLYPH_CACHE_ENTRIES: usize = 256;
/// Clock faces over a strip wall: a few segments, a minute of seconds and theme changes.
const YIELDED_CACHE_ENTRIES: usize = 64;
const CLOCK_MEASUREMENT_CACHE_ENTRIES: usize = 128;
pub(super) const READOUT_TITLE_TOP_END: u32 = 24;
pub(super) const READOUT_TITLE_BOTTOM_START: u32 = 74;

/// Rest before and after a scrolling face line moves.
pub const SCROLL_REST: Duration = Duration::from_secs(2);
/// Horizontal speed of a scrolling face line, in segment pixels per second.
pub const SCROLL_PIXELS_PER_SECOND: u128 = 30;

/// The result of composing a dial segment at one scroll phase.
#[derive(Debug)]
pub struct SegmentComposition {
    /// The composed segment pixels.
    pub raster: Raster,
    /// Whether at least one marked line overflows its box.
    pub scrolling: bool,
    /// Identity of every marked overflowing line's complete content and
    /// typography, independent of its elided resting pixels.
    pub scroll_key: Option<ScrollKey>,
}

/// One Action Trigger column.
#[derive(Clone, Copy, Debug)]
pub struct TriggerSlot<'a> {
    /// The child's already-composed key face, absent for an empty slot.
    pub face: Option<&'a Raster>,
    /// The provider-owned caption drawn under the tile.
    pub caption: &'a str,
    /// The turn mark drawn after the caption, never read from its text.
    pub mark: Option<TurnMark>,
    /// Percentage scale around the tile centre.
    pub scale: u16,
    /// Whole-pixel horizontal displacement after scaling.
    pub offset_x: i8,
}

/// The slot a Wheel card or Trigger strip is drawn into:
/// its authored style, whose stored Background colour fills the ground, and
/// the page's touch-strip crop when the slot yields to it. The card's plate
/// stands on that ground exactly as a Multimedia card's plate does.
#[derive(Clone, Copy, Debug)]
pub struct CardSlot<'a> {
    /// The slot's authored style.
    pub style: &'a SlotStyle,
    /// The theme palette.
    pub palette: &'a KeyPalette,
    /// The page's touch-strip crop of the slot's size, when the slot yields.
    pub wall: Option<&'a Raster>,
}

/// Content identity for the overflowing marked lines in one dial segment.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ScrollKey([u8; 32]);

impl ScrollKey {
    /// Constructs an already-computed scroll identity.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

#[derive(Debug, Default)]
pub(super) struct ScrollRender {
    enabled: bool,
    elapsed: Duration,
    overflow: bool,
    line_keys: Vec<[u8; 32]>,
}

impl ScrollRender {
    fn at(elapsed: Duration) -> Self {
        Self {
            enabled: true,
            elapsed,
            overflow: false,
            line_keys: Vec::new(),
        }
    }

    fn record_line(
        &mut self,
        text: &str,
        size: u16,
        weight: FaceWeight,
        box_width: u32,
        box_height: u32,
    ) {
        let mut digest = Sha256::new();
        digest.update(b"myxstream-scroll-line-v1\0");
        digest.update(size.to_le_bytes());
        digest.update(box_width.to_le_bytes());
        digest.update(box_height.to_le_bytes());
        digest.update([match weight {
            FaceWeight::Regular => 0,
            FaceWeight::SemiBold => 1,
            FaceWeight::Bold => 2,
        }]);
        digest.update(text.len().to_le_bytes());
        digest.update(text.as_bytes());
        let key = digest.finalize().into();
        if !self.line_keys.contains(&key) {
            self.line_keys.push(key);
        }
        self.overflow = true;
    }

    fn scroll_key(&self) -> Option<ScrollKey> {
        if self.line_keys.is_empty() {
            return None;
        }
        let mut digest = Sha256::new();
        digest.update(b"myxstream-scroll-segment-v1\0");
        for key in &self.line_keys {
            digest.update(key);
        }
        Some(ScrollKey(digest.finalize().into()))
    }
}

/// Returns the leftward pixel offset for an overflowing marked line.
/// `None` means the line fits and must remain unchanged.
#[must_use]
pub fn scrolling_line_offset(text_width: u32, box_width: u32, elapsed: Duration) -> Option<u32> {
    let distance = text_width.checked_sub(box_width)?;
    if distance == 0 {
        return None;
    }
    let rest = SCROLL_REST.as_nanos();
    let travel = u128::from(distance)
        .saturating_mul(1_000_000_000)
        .div_ceil(SCROLL_PIXELS_PER_SECOND);
    let cycle = rest.saturating_mul(2).saturating_add(travel).max(1);
    let within = elapsed.as_nanos() % cycle;
    let offset = if within <= rest {
        0
    } else if within < rest.saturating_add(travel) {
        (within - rest).saturating_mul(SCROLL_PIXELS_PER_SECOND) / 1_000_000_000
    } else {
        u128::from(distance)
    };
    Some(u32::try_from(offset).unwrap_or(distance).min(distance))
}

/// Vertical placement of title/readout text.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Alignment {
    Top,
    #[default]
    Middle,
    Bottom,
}

fn native_face_has_readout(image: SlotImage<'_>) -> bool {
    match image {
        SlotImage::NativeFace(
            NativeFace::Clock(_) | NativeFace::WorldClock(_) | NativeFace::TimerKey(_),
        ) => true,
        SlotImage::NativeFace(NativeFace::Text { role, fill, .. }) => role == "nav" || !fill,
        SlotImage::None
        | SlotImage::Raster(_)
        | SlotImage::Glyph(_)
        | SlotImage::NativeFace(
            NativeFace::GlyphKey { .. }
            | NativeFace::GaugeKey(_)
            | NativeFace::VolumeDial(_)
            | NativeFace::LevelDial(_)
            | NativeFace::Multimedia(_)
            | NativeFace::MuteKey { .. }
            | NativeFace::MutePreview { .. }
            | NativeFace::VolumeKey { .. }
            | NativeFace::SoundKey { .. }
            | NativeFace::Infobar(_),
        ) => false,
    }
}

#[cfg(test)]
mod native_face_readout_tests;

pub(super) fn effective_title_position(input: &ComposeInput<'_>) -> Alignment {
    if native_face_has_readout(input.image) && input.style.alignment == Alignment::Middle {
        Alignment::Bottom
    } else {
        input.style.alignment
    }
}

/// A Deck-Key category role.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GlyphRole {
    Red,
    Green,
    Blue,
    Cyan,
    Magenta,
    Yellow,
    Orange,
    Nav,
}

impl GlyphRole {
    /// The role a `glyph:` reference or a face names; an unknown name is
    /// the Audio group's blue.
    #[must_use]
    pub fn named(name: &str) -> Self {
        match name {
            "red" => Self::Red,
            "green" => Self::Green,
            "cyan" => Self::Cyan,
            "magenta" => Self::Magenta,
            "yellow" => Self::Yellow,
            "orange" => Self::Orange,
            "nav" => Self::Nav,
            _ => Self::Blue,
        }
    }
}

/// Themed glyphs use the live key palette. Brand glyphs preserve manifest
/// colours supplied by the provider.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GlyphStyle {
    Themed,
    Fixed { field: Color, ink: Color },
}

/// Trusted bundled glyph used to compose one Deck-Key.
#[derive(Clone, Copy, Debug)]
pub struct GlyphRequest<'a> {
    pub id: &'a str,
    pub source: GlyphSource<'a>,
    pub role: GlyphRole,
    pub style: GlyphStyle,
}

/// One frozen bundled greyscale glyph mask PNG at its native size.
#[derive(Clone, Copy, Debug)]
pub struct GlyphMask<'a> {
    pub size: u32,
    pub bytes: &'a [u8],
}

/// Frozen bundled greyscale glyph masks at every native key and face size.
#[derive(Clone, Copy, Debug)]
pub struct GlyphMasks<'a> {
    pub key: &'a [GlyphMask<'a>],
    pub face: &'a [GlyphMask<'a>],
}

/// Counted resize fallbacks for one renderer's bundled full-key and face-box masks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GlyphFallbackCounts {
    pub key: u64,
    pub face: u64,
}

/// A trusted source: ordinary callers may supply SVG, while deckd supplies
/// the reviewed bundled mask catalogue.
#[derive(Clone, Copy, Debug)]
pub enum GlyphSource<'a> {
    Svg(&'a str),
    Masks(GlyphMasks<'a>),
    /// A valid stored glyph whose bundled mask is no longer present.
    LetterDisc,
}

/// Resolves a trusted bundled face glyph to an RGBA mask-sized raster.
///
/// Deckd supplies this from its admitted artwork catalogue. The renderer
/// never reads or decodes image files; tests use an in-memory fake.
pub trait FaceGlyphResolver: std::fmt::Debug + Send + Sync {
    fn resolve(&self, id: &str, pixels: u32) -> Option<Raster>;

    /// Resolve one of deckd's reviewed bundled masks. Native faces use this
    /// path when they need the exact Deck Keys field, band and ink pipeline.
    fn resolve_masks(&self, _id: &str) -> Option<GlyphMasks<'static>> {
        None
    }
}

#[derive(Debug)]
struct NoFaceGlyphs;

impl FaceGlyphResolver for NoFaceGlyphs {
    fn resolve(&self, _id: &str, _pixels: u32) -> Option<Raster> {
        None
    }
}

/// The image portion of a slot. Native faces remain typed through composition.
#[derive(Clone, Copy, Debug, Default)]
pub enum SlotImage<'a> {
    #[default]
    None,
    Raster(&'a Raster),
    Glyph(GlyphRequest<'a>),
    NativeFace(&'a NativeFace),
}

/// Authored appearance fields after deckd has selected a state.
#[derive(Clone, Copy, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "these independent booleans are the frozen authored presentation fields from the wire model"
)]
pub struct SlotStyle {
    pub show_image: bool,
    pub show_title: bool,
    pub show_readout: bool,
    /// Whether a native provider classified the readout as resting or live.
    /// Unclassified and chosen-image paths retain the ordinary joined line.
    pub readout_classified: bool,
    /// A live readout replaces a Bottom Deck-Key glyph's resting title.
    pub readout_live: bool,
    /// The shown image is the action's own seeded default, compared by its
    /// complete stored reference. Only that glyph owns the lower title bar.
    pub default_icon: bool,
    /// Draw the provider-neutral incomplete-control warning above all face layers.
    pub needs_setup: bool,
    /// Apply contrast to this authored glyph or raster image. The
    /// caller leaves this false for native faces and provider runtime images.
    pub free_title_contrast: bool,
    pub text_color: Option<Color>,
    pub background_color: Option<Color>,
    pub face_background: SlotBackground,
    pub font_family: FontFamily,
    pub font_size: u16,
    pub bold: bool,
    pub italic: bool,
    pub inherit_background: bool,
    /// Extend the Deck-Key dither and band across a rectangular face.
    /// Deckd sets this for shown built-in glyph dials and empty dial containers.
    pub full_deck_key_band: bool,
    /// Give a bounded failure result the band while keeping the face drawing.
    pub failure_band: bool,
    pub alignment: Alignment,
    pub image_scale: u16,
    pub image_offset_x: i16,
    pub image_offset_y: i16,
}

impl Default for SlotStyle {
    fn default() -> Self {
        Self {
            show_image: true,
            show_title: true,
            show_readout: true,
            readout_classified: false,
            readout_live: false,
            default_icon: false,
            needs_setup: false,
            free_title_contrast: false,
            text_color: None,
            background_color: None,
            face_background: SlotBackground::Legacy,
            font_family: FontFamily::Sans,
            font_size: 18,
            bold: false,
            italic: false,
            inherit_background: false,
            full_deck_key_band: false,
            failure_band: false,
            alignment: Alignment::Middle,
            image_scale: 100,
            image_offset_x: 0,
            image_offset_y: 0,
        }
    }
}

/// An immutable rendering snapshot. `title` and `readout` are already the
/// selections made by deckd; `NativeFace` remains typed.
#[derive(Clone, Copy, Debug)]
pub struct ComposeInput<'a> {
    pub title: &'a str,
    pub readout: &'a str,
    pub image: SlotImage<'a>,
    /// The presented state's chosen image (a glyph or a raster) while
    /// `image` is a native key face that yields to chosen images: the key is
    /// then drawn as an ordinary key, with the face's live status as the
    /// readout.
    /// [`SlotImage::None`], a state at its default, draws the native face;
    /// every other image ignores it.
    pub state_image: SlotImage<'a>,
    pub style: SlotStyle,
    pub palette: &'a KeyPalette,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct GlyphCacheKey([u8; 32]);

/// Thread-safe synchronous renderer. Callers may run distinct calls in
/// parallel blocking workers; only bounded cache access is locked.
pub struct Renderer {
    fonts: FontBook,
    face_glyphs: Box<dyn FaceGlyphResolver>,
    // Mutex rationale: short synchronous LRU mutations are
    // shared by parallel CPU workers; a channel would serialize rendering.
    composed: Mutex<ByteLru<CompositionKey, Arc<Raster>>>,
    // Mutex rationale: as above, for immutable themed glyph rasters.
    glyphs: Mutex<ByteLru<GlyphCacheKey, Arc<Raster>>>,
    // Mutex rationale: as above, for clock faces drawn over a strip wall
    // keyed by the face and the wall beneath it.
    yielded: Mutex<ByteLru<GlyphCacheKey, Arc<YieldedFace>>>,
    key_glyph_fallbacks: AtomicU64,
    face_glyph_fallbacks: AtomicU64,
    // Mutex rationale: short access to stable clock-text measurements shared
    // by the same parallel workers. Values are tiny, so an entry bound is
    // sufficient and avoids charging them to the raster byte limits.
    clock_measurements: Mutex<VecDeque<(GlyphCacheKey, u32)>>,
    // Mutex rationale: a test-only record of the face text lines drawn
    // through `&self`, read back by the test that rendered them.
    #[cfg(test)]
    pub(crate) face_text: Mutex<Vec<faces::DrawnText>>,
    #[cfg(test)]
    pub(crate) world_fit_probes: Mutex<usize>,
    #[cfg(test)]
    pub(crate) caption_reserve_probes: Mutex<usize>,
    #[cfg(test)]
    pub(crate) dot_fit_probes: Mutex<usize>,
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Renderer").finish_non_exhaustive()
    }
}

impl Renderer {
    /// Creates a renderer with an injected font lookup seam.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::Font`] if the bundled font is invalid.
    pub fn new(lookup: Box<dyn FontLookup>, limits: CacheLimits) -> Result<Self, RenderError> {
        Self::new_with_face_glyphs(lookup, limits, Box::new(NoFaceGlyphs))
    }

    /// Creates a renderer with font and bundled face-glyph seams.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::Font`] if the bundled font is invalid.
    pub fn new_with_face_glyphs(
        lookup: Box<dyn FontLookup>,
        limits: CacheLimits,
        face_glyphs: Box<dyn FaceGlyphResolver>,
    ) -> Result<Self, RenderError> {
        Ok(Self {
            fonts: FontBook::new(lookup)?,
            face_glyphs,
            composed: Mutex::new(ByteLru::new(limits.composed_bytes, COMPOSED_CACHE_ENTRIES)),
            glyphs: Mutex::new(ByteLru::new(limits.glyph_bytes, GLYPH_CACHE_ENTRIES)),
            yielded: Mutex::new(ByteLru::new(limits.glyph_bytes, YIELDED_CACHE_ENTRIES)),
            key_glyph_fallbacks: AtomicU64::new(0),
            face_glyph_fallbacks: AtomicU64::new(0),
            clock_measurements: Mutex::new(VecDeque::new()),
            #[cfg(test)]
            face_text: Mutex::new(Vec::new()),
            #[cfg(test)]
            world_fit_probes: Mutex::new(0),
            #[cfg(test)]
            caption_reserve_probes: Mutex::new(0),
            #[cfg(test)]
            dot_fit_probes: Mutex::new(0),
        })
    }

    /// Resize fallbacks performed by this renderer's bundled glyph paths.
    #[must_use]
    pub fn glyph_fallback_counts(&self) -> GlyphFallbackCounts {
        GlyphFallbackCounts {
            key: self.key_glyph_fallbacks.load(Ordering::Relaxed),
            face: self.face_glyph_fallbacks.load(Ordering::Relaxed),
        }
    }

    /// Composes a square key at a descriptor-provided size.
    ///
    /// # Errors
    ///
    /// Returns an error if an image, glyph, font, or raster operation fails.
    pub fn compose_key(&self, side: u32, input: &ComposeInput<'_>) -> Result<Raster, RenderError> {
        self.compose_key_rect(side, side, input)
    }

    /// Composes a key at its descriptor-provided rectangular size.
    ///
    /// # Errors
    ///
    /// Returns an error if an image, glyph, font, or raster operation fails.
    pub fn compose_key_rect(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
    ) -> Result<Raster, RenderError> {
        self.compose(width, height, input, None)
    }

    /// Composes a rectangular key at the elapsed phase of its marked lines
    /// and reports whether any such line overflows.
    ///
    /// # Errors
    ///
    /// Returns an error if an image, glyph, font, or raster operation fails.
    pub fn compose_key_rect_scrolled(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
        elapsed: Duration,
    ) -> Result<SegmentComposition, RenderError> {
        self.compose_segment_on(width, height, input, None, FaceGround::solid(), elapsed)
    }

    /// Composes a square key with an explicitly supplied local wall time.
    /// The caller is responsible for applying the face's selected time zone.
    ///
    /// # Errors
    ///
    /// Returns an error if an image, glyph, font, or raster operation fails.
    pub fn compose_key_at(
        &self,
        side: u32,
        input: &ComposeInput<'_>,
        time: FaceTime,
    ) -> Result<Raster, RenderError> {
        self.compose_key_rect_at(side, side, input, time)
    }

    /// Composes a rectangular key with an explicitly supplied local wall
    /// time. The caller is responsible for applying the face's time zone.
    ///
    /// # Errors
    ///
    /// Returns an error if an image, glyph, font, or raster operation fails.
    pub fn compose_key_rect_at(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
        time: FaceTime,
    ) -> Result<Raster, RenderError> {
        self.compose(width, height, input, Some(time))
    }

    /// [`Self::compose_key_rect_at`] at the elapsed phase of marked lines.
    ///
    /// # Errors
    ///
    /// Returns an error if an image, glyph, font, or raster operation fails.
    pub fn compose_key_rect_at_scrolled(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
        time: FaceTime,
        elapsed: Duration,
    ) -> Result<SegmentComposition, RenderError> {
        self.compose_segment_on(
            width,
            height,
            input,
            Some(time),
            FaceGround::solid(),
            elapsed,
        )
    }

    /// Composes a native dial/touch-strip segment (normally 200×100).
    ///
    /// # Errors
    ///
    /// Returns an error if an image, glyph, font, or raster operation fails.
    pub fn compose_segment(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
    ) -> Result<Raster, RenderError> {
        self.compose_on(
            width,
            height,
            input,
            None,
            FaceGround::strip(),
            Duration::ZERO,
        )
    }

    /// Composes a dial segment at the elapsed phase of its marked lines and
    /// reports whether any such line overflows.
    ///
    /// # Errors
    ///
    /// Returns an error if an image, glyph, font, or raster operation fails.
    pub fn compose_segment_scrolled(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
        elapsed: Duration,
    ) -> Result<SegmentComposition, RenderError> {
        self.compose_segment_on(width, height, input, None, FaceGround::strip(), elapsed)
    }

    /// Composes a dial segment with an explicitly supplied local wall time.
    ///
    /// # Errors
    ///
    /// Returns an error if an image, glyph, font, or raster operation fails.
    pub fn compose_segment_at(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
        time: FaceTime,
    ) -> Result<Raster, RenderError> {
        self.compose_on(
            width,
            height,
            input,
            Some(time),
            FaceGround::strip(),
            Duration::ZERO,
        )
    }

    /// [`Self::compose_segment_at`] at the elapsed phase of marked lines.
    ///
    /// # Errors
    ///
    /// Returns an error if an image, glyph, font, or raster operation fails.
    pub fn compose_segment_at_scrolled(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
        time: FaceTime,
        elapsed: Duration,
    ) -> Result<SegmentComposition, RenderError> {
        self.compose_segment_on(
            width,
            height,
            input,
            Some(time),
            FaceGround::strip(),
            elapsed,
        )
    }

    /// Composes a dial segment that yields its ground to `wall`, the page's
    /// touch-strip crop of the segment's size: the result is the
    /// crop, any scrims, then the face. `time` is required by clock faces.
    ///
    /// # Errors
    ///
    /// Returns an error if an image, glyph, font, or raster operation fails,
    /// or [`RenderError::ImageTooLarge`] if `wall` is not `width × height`.
    pub fn compose_segment_over(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
        wall: &Raster,
        time: Option<FaceTime>,
    ) -> Result<Raster, RenderError> {
        if wall.width() != width || wall.height() != height {
            return Err(RenderError::ImageTooLarge);
        }
        self.compose_on(
            width,
            height,
            input,
            time,
            FaceGround::over(wall),
            Duration::ZERO,
        )
    }

    /// [`Self::compose_segment_over`] at the elapsed phase of marked lines.
    ///
    /// # Errors
    ///
    /// Returns an error if an image, glyph, font, or raster operation fails,
    /// or [`RenderError::ImageTooLarge`] if `wall` is not `width × height`.
    pub fn compose_segment_over_scrolled(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
        wall: &Raster,
        time: Option<FaceTime>,
        elapsed: Duration,
    ) -> Result<SegmentComposition, RenderError> {
        if wall.width() != width || wall.height() != height {
            return Err(RenderError::ImageTooLarge);
        }
        self.compose_segment_on(width, height, input, time, FaceGround::over(wall), elapsed)
    }

    /// Returns a cached immutable composition, computing it on a miss. The
    /// key belongs to deckd's immutable snapshot/version vocabulary.
    ///
    /// # Errors
    ///
    /// Returns an error if composition fails or a cache mutex is poisoned.
    pub fn compose_key_cached(
        &self,
        key: CompositionKey,
        side: u32,
        input: &ComposeInput<'_>,
    ) -> Result<Arc<Raster>, RenderError> {
        {
            let mut cache = self.composed.lock().map_err(|_| RenderError::Cache)?;
            if let Some(raster) = cache.get(&key) {
                // clone: the caller keeps the cached raster after the cache lock is released.
                return Ok(Arc::clone(raster));
            }
        }
        let raster = Arc::new(self.compose(side, side, input, None)?);
        let bytes = raster.as_rgba8().len();
        let mut cache = self.composed.lock().map_err(|_| RenderError::Cache)?;
        // clone: cache and caller share one immutable composition.
        cache.put(key, Arc::clone(&raster), bytes);
        Ok(raster)
    }

    /// Clears theme-sensitive composed and glyph caches.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::Cache`] if either cache mutex is poisoned.
    pub fn clear_caches(&self) -> Result<(), RenderError> {
        self.composed
            .lock()
            .map_err(|_| RenderError::Cache)?
            .clear();
        self.glyphs.lock().map_err(|_| RenderError::Cache)?.clear();
        self.yielded.lock().map_err(|_| RenderError::Cache)?.clear();
        self.clock_measurements
            .lock()
            .map_err(|_| RenderError::Cache)?
            .clear();
        Ok(())
    }

    /// Current composed and glyph cache accounting.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::Cache`] if either cache mutex is poisoned.
    pub fn cache_stats(&self) -> Result<(CacheStats, CacheStats), RenderError> {
        let composed = self
            .composed
            .lock()
            .map_err(|_| RenderError::Cache)?
            .stats();
        let glyphs = self.glyphs.lock().map_err(|_| RenderError::Cache)?.stats();
        Ok((composed, glyphs))
    }

    /// A key: a face that follows the theme stands on the key surface.
    fn compose(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
        time: Option<FaceTime>,
    ) -> Result<Raster, RenderError> {
        self.compose_on(
            width,
            height,
            input,
            time,
            FaceGround::solid(),
            Duration::ZERO,
        )
    }

    fn compose_segment_on(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
        time: Option<FaceTime>,
        ground: FaceGround<'_>,
        elapsed: Duration,
    ) -> Result<SegmentComposition, RenderError> {
        let mut scroll = ScrollRender::at(elapsed);
        let raster =
            self.compose_on_with_scroll(width, height, input, time, ground, &mut scroll)?;
        Ok(SegmentComposition {
            raster,
            scrolling: scroll.overflow,
            scroll_key: scroll.scroll_key(),
        })
    }

    fn compose_on(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
        time: Option<FaceTime>,
        ground: FaceGround<'_>,
        elapsed: Duration,
    ) -> Result<Raster, RenderError> {
        let mut scroll = ScrollRender {
            enabled: false,
            elapsed,
            overflow: false,
            line_keys: Vec::new(),
        };
        self.compose_on_with_scroll(width, height, input, time, ground, &mut scroll)
    }

    fn compose_on_with_scroll(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
        time: Option<FaceTime>,
        mut ground: FaceGround<'_>,
        scroll: &mut ScrollRender,
    ) -> Result<Raster, RenderError> {
        let mut canvas =
            self.compose_face_scrolled(width, height, input, time, &mut ground, scroll)?;
        // The face is drawn again while its wall panel takes a
        // higher opacity, or once with its scrims
        // settled over whole boxes, so every colour resolves
        // against what it is finally drawn on.
        while ground.settle() {
            canvas = self.compose_face_scrolled(width, height, input, time, &mut ground, scroll)?;
        }
        ground.finish(canvas)
    }

    /// The state glyph a provider's glyph key stands for: the
    /// bundled masks of `glyph` in `role` (the Audio group's blue by
    /// default), or no image when no mask of that id is bundled.
    pub(super) fn glyph_key_image<'a>(&self, glyph: &'a str, role: Option<&str>) -> SlotImage<'a> {
        self.face_glyphs
            .resolve_masks(glyph)
            .map_or(SlotImage::None, |masks| {
                SlotImage::Glyph(GlyphRequest {
                    id: glyph,
                    source: GlyphSource::Masks(masks),
                    role: role.map_or(GlyphRole::Blue, GlyphRole::named),
                    style: GlyphStyle::Themed,
                })
            })
    }

    /// The slot's ground: its background colour, transparent where the slot
    /// inherits the page background or yields to a wall.
    fn face_canvas(
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
        ground: &FaceGround<'_>,
    ) -> Result<Raster, RenderError> {
        let background = input.style.field_colour(ground.theme_colour(input.palette));
        let opaque = !input.style.inherit_background && !ground.yields();
        let alpha = u8::from(opaque) * u8::MAX;
        Ok(Raster::filled(
            width,
            height,
            Rgba::new(background.red, background.green, background.blue, alpha),
        )?)
    }

    /// The face alone, on its ground or (yielding) on a transparent canvas.
    fn compose_face_scrolled(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
        time: Option<FaceTime>,
        ground: &mut FaceGround<'_>,
        scroll: &mut ScrollRender,
    ) -> Result<Raster, RenderError> {
        self.compose_face_scrolled_with_text_state(
            width, height, input, time, ground, scroll, false,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "chosen Clock keys carry readout colon visibility beside the ordinary face inputs"
    )]
    fn compose_face_scrolled_with_text_state(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
        time: Option<FaceTime>,
        ground: &mut FaceGround<'_>,
        scroll: &mut ScrollRender,
        hide_readout_colons: bool,
    ) -> Result<Raster, RenderError> {
        // A native key face whose state has a chosen image is drawn as an
        // ordinary key.
        if let SlotImage::NativeFace(face) = input.image
            && !matches!(input.state_image, SlotImage::None)
            && faces::supports_chosen_key_image(face)
        {
            return self.compose_chosen_key(width, height, input, face, time, ground, scroll);
        }
        // A provider-chosen glyph key is drawn as the state glyph it stands
        // for, with that glyph's text band.
        let glyph_key;
        let input =
            if let SlotImage::NativeFace(NativeFace::GlyphKey { glyph, role, .. }) = input.image {
                glyph_key = ComposeInput {
                    image: self.glyph_key_image(glyph, role.as_deref()),
                    ..*input
                };
                &glyph_key
            } else {
                input
            };
        let mut canvas = Self::face_canvas(width, height, input, ground)?;
        ground.background = input.style.face_background;
        if input.style.full_deck_key_band
            && input.style.show_image
            && width > height
            && !input.style.inherit_background
            && !matches!(input.style.face_background, SlotBackground::Transparent(_))
        {
            // The field stays whole for every glyph dial. A chosen glyph's
            // offset moves its icon layer only, never this dithered band.
            let tile_scale = match input.image {
                SlotImage::Glyph(_) if input.style.show_image => {
                    input.style.image_scale.clamp(1, 200)
                }
                _ => 100,
            };
            draw_deck_key_band_rect(&mut canvas, tile_scale)?;
        }

        let default_owned_face = matches!(
            (input.image, input.state_image),
            (
                SlotImage::NativeFace(
                    NativeFace::TimerKey(_)
                        | NativeFace::GaugeKey(_)
                        | NativeFace::Clock(_)
                        | NativeFace::WorldClock(_)
                        | NativeFace::MuteKey { .. }
                        | NativeFace::MutePreview { .. }
                        | NativeFace::VolumeKey { .. }
                        | NativeFace::SoundKey { .. }
                ),
                SlotImage::None
            )
        );
        if input.style.show_image || default_owned_face {
            let scale = input.style.image_scale.clamp(1, 200);
            match input.image {
                SlotImage::None => {}
                SlotImage::Raster(image) => place_image(
                    &mut canvas,
                    image,
                    scale,
                    input.style.image_offset_x,
                    input.style.image_offset_y,
                )?,
                SlotImage::Glyph(request) => {
                    let mask = ground.mask_ink(input, request, &canvas);
                    FaceGround::draw_plate_band(input.style, &mut canvas)?;
                    let glyph = self.glyph(
                        request,
                        width.min(height),
                        input.palette,
                        input.style.background_color,
                        mask,
                    )?;
                    place_image(
                        &mut canvas,
                        &glyph,
                        scale,
                        input.style.image_offset_x,
                        input.style.image_offset_y,
                    )?;
                }
                SlotImage::NativeFace(face) => {
                    // Native key faces use the shorter side as their
                    // square design canvas, then follow the same centred
                    // placement as an authored image on a rectangular slot.
                    // Other native faces retain their rectangular layouts.
                    let square_key = matches!(
                        face,
                        NativeFace::MuteKey { .. }
                            | NativeFace::MutePreview { .. }
                            | NativeFace::VolumeKey { .. }
                            | NativeFace::SoundKey { .. }
                    ) || (width == height
                        && matches!(face, NativeFace::Clock(_) | NativeFace::WorldClock(_)));
                    let face_width = if square_key { width.min(height) } else { width };
                    let face_height = if square_key {
                        width.min(height)
                    } else {
                        height
                    };
                    // Default native key faces ignore `imageScale`.
                    let scale = if default_owned_face { 100 } else { scale };
                    let (x0, y0, factor) = placement(width, height, face_width, face_height, scale);
                    let face = ground.placed(x0, y0, factor, |ground| {
                        self.render_native_face(
                            face_width,
                            face_height,
                            face,
                            input,
                            time,
                            ground,
                            scroll,
                        )
                    })?;
                    place_image(&mut canvas, &face, scale, 0, 0)?;
                }
            }
        }

        // These faces own title/readout placement. The result band can
        // temporarily take the place of their ordinary lower-band content.
        let native_face_owns_overlay = matches!(
            input.image,
            SlotImage::NativeFace(
                NativeFace::VolumeDial(_)
                    | NativeFace::LevelDial(_)
                    | NativeFace::Multimedia(_)
                    | NativeFace::GaugeKey(_)
                    | NativeFace::Clock(_)
                    | NativeFace::WorldClock(_)
                    | NativeFace::MuteKey { .. }
                    | NativeFace::MutePreview { .. }
                    | NativeFace::VolumeKey { .. }
                    | NativeFace::SoundKey { .. }
            )
        );
        let nav_owns_readout = matches!(
            input.image,
            SlotImage::NativeFace(NativeFace::Text { role, .. })
                if role == "nav" && !input.readout.is_empty()
        );
        if !native_face_owns_overlay || input.style.failure_band {
            self.draw_text(
                &mut canvas,
                input,
                true,
                !nav_owns_readout,
                ground,
                hide_readout_colons,
            )?;
        }
        if input.style.needs_setup {
            self.draw_needs_setup_mark(&mut canvas, input.palette)?;
        }
        Ok(canvas)
    }

    /// A native key state with a chosen image uses the ordinary L1 image and
    /// title controls, retaining only the face's live status in the key band.
    #[expect(
        clippy::too_many_arguments,
        reason = "ordinary-key recursion keeps the face, time, ground and scroll state explicit"
    )]
    fn compose_chosen_key(
        &self,
        width: u32,
        height: u32,
        input: &ComposeInput<'_>,
        face: &NativeFace,
        time: Option<FaceTime>,
        ground: &mut FaceGround<'_>,
        scroll: &mut ScrollRender,
    ) -> Result<Raster, RenderError> {
        let title = faces::chosen_key_title(face, input.title);
        let status = if input.style.failure_band {
            faces::ChosenKeyStatus {
                text: Cow::Borrowed(input.readout),
                hide_colons: false,
            }
        } else if input.style.show_readout {
            faces::chosen_key_status(face, input.readout, time)?
        } else {
            faces::ChosenKeyStatus {
                text: Cow::Borrowed(""),
                hide_colons: false,
            }
        };
        let key = ComposeInput {
            image: input.state_image,
            state_image: SlotImage::None,
            readout: &status.text,
            title: &title,
            ..*input
        };
        self.compose_face_scrolled_with_text_state(
            width,
            height,
            &key,
            None,
            ground,
            scroll,
            status.hide_colons,
        )
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod yield_tests;

#[cfg(test)]
mod row_dilation_tests;

#[cfg(test)]
mod key_band_tests;

mod title_contrast;

#[cfg(test)]
mod impl_tests;
