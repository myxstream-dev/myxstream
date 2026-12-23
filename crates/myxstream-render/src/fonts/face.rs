//! One font face drawn through autohinted outlines.
//!
//! `skrifa` reads the outlines, TrueType or CFF alike, and grid-fits them
//! with its automatic hinter at the normal smooth target; `zeno` turns each
//! hinted outline into an alpha coverage mask. A glyph is always drawn from
//! a whole-pixel origin, so a mask is independent of where it lands and is
//! cached per face, pixel size and glyph.

#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "pixel sizes and pen positions are small bounded values on bounded surfaces"
)]

use std::borrow::Cow;
use std::sync::{Arc, Mutex, OnceLock};

use lru::LruCache;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::SmoothMode;
use skrifa::outline::{
    DrawSettings, Engine, GlyphStyles, HintingInstance, HintingOptions, OutlinePen, Target,
};
use skrifa::{FontRef, GlyphId, MetadataProvider as _};
use zeno::{Command, Format, Mask, Origin, PathBuilder as _, Vector};

use crate::cache::ByteLru;
use crate::error::RenderError;

/// Hinting instances kept per face: one per pixel size in use.
const HINTING_ENTRIES: usize = 32;
/// Glyph masks kept per face, by bytes and by count.
const GLYPH_CACHE_BYTES: usize = 2 * 1024 * 1024;
const GLYPH_CACHE_ENTRIES: usize = 2_048;
/// The widest and tallest coverage mask one glyph may produce. A larger
/// outline from an installed face draws no ink: it never allocates without
/// bound, and its coordinates never reach the rasteriser's fixed-point
/// conversion, which is unchecked far below `u32::MAX` pixels.
const MAX_GLYPH_SIDE: u32 = 4_096;

/// One glyph's hinted coverage at one pixel size.
#[derive(Debug)]
pub(crate) struct HintedGlyph {
    /// The hinted advance in pixels (whole pixels whenever hinting applies).
    pub(crate) advance: f32,
    /// The mask's left column relative to the glyph origin.
    pub(crate) left: i32,
    /// The mask's top row relative to the baseline, y down.
    pub(crate) top: i32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) mask: Vec<u8>,
}

impl HintedGlyph {
    /// Coverage at mask column `x`, row `y`.
    pub(crate) fn coverage(&self, x: u32, y: u32) -> u8 {
        usize::try_from(u64::from(y) * u64::from(self.width) + u64::from(x))
            .ok()
            .and_then(|index| self.mask.get(index).copied())
            .unwrap_or(0)
    }
}

/// Vertical line metrics at one pixel size.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LineMetrics {
    pub(crate) ascent: f32,
    /// Negative below the baseline, as the font records it.
    pub(crate) descent: f32,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct GlyphKey {
    ppem: u32,
    glyph: u32,
}

struct FaceCaches {
    hinting: LruCache<u32, Option<Arc<HintingInstance>>>,
    glyphs: ByteLru<GlyphKey, Arc<HintedGlyph>>,
}

/// An immutable font face plus its bounded hinting and glyph caches.
pub(crate) struct Face {
    bytes: Cow<'static, [u8]>,
    index: u32,
    /// The autohinter's per-glyph script styles. They depend only on the
    /// face, so they are computed once and shared by every pixel size.
    styles: OnceLock<GlyphStyles>,
    // Mutex rationale: synchronous spawn_blocking renderers
    // share one face's immutable hinting instances and glyph masks; an
    // actor/channel would serialise CPU-bound rasterisation.
    caches: Mutex<FaceCaches>,
}

impl std::fmt::Debug for Face {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Face")
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

impl Face {
    /// Parses a bundled or installed face; `None` when the bytes are not a
    /// readable font with that face index.
    pub(crate) fn parse(bytes: Cow<'static, [u8]>, index: u32) -> Option<Self> {
        FontRef::from_index(&bytes, index).ok()?;
        let capacity = std::num::NonZeroUsize::new(HINTING_ENTRIES)?;
        Some(Self {
            bytes,
            index,
            styles: OnceLock::new(),
            caches: Mutex::new(FaceCaches {
                hinting: LruCache::new(capacity),
                glyphs: ByteLru::new(GLYPH_CACHE_BYTES, GLYPH_CACHE_ENTRIES),
            }),
        })
    }

    fn font(&self) -> Result<FontRef<'_>, RenderError> {
        FontRef::from_index(&self.bytes, self.index).map_err(|_| RenderError::Font)
    }

    /// The glyph for `character`, if the face maps it to a real glyph.
    pub(crate) fn glyph_id(&self, character: char) -> Option<GlyphId> {
        let font = self.font().ok()?;
        font.charmap()
            .map(character)
            .filter(|glyph| *glyph != GlyphId::NOTDEF)
    }

    /// Ascent and descent at `ppem` pixels per em.
    pub(crate) fn line_metrics(&self, ppem: u32) -> Result<LineMetrics, RenderError> {
        let metrics = self
            .font()?
            .metrics(Size::new(ppem as f32), LocationRef::default());
        Ok(LineMetrics {
            ascent: metrics.ascent,
            descent: metrics.descent,
        })
    }

    /// The glyph for `character` hinted at `ppem`; an unmapped character
    /// draws the face's `.notdef` glyph.
    pub(crate) fn hinted_char(
        &self,
        character: char,
        ppem: u32,
    ) -> Result<Arc<HintedGlyph>, RenderError> {
        let glyph = self.glyph_id(character).unwrap_or(GlyphId::NOTDEF);
        self.hinted(glyph, ppem)
    }

    /// One glyph hinted and rasterised at `ppem`, from the cache when it
    /// was drawn before.
    pub(crate) fn hinted(
        &self,
        glyph: GlyphId,
        ppem: u32,
    ) -> Result<Arc<HintedGlyph>, RenderError> {
        let ppem = ppem.max(1);
        let key = GlyphKey {
            ppem,
            glyph: glyph.to_u32(),
        };
        let instance = {
            let mut caches = self.caches.lock().map_err(|_| RenderError::Cache)?;
            if let Some(cached) = caches.glyphs.get(&key) {
                // clone: the caller and the cache share one immutable mask.
                return Ok(Arc::clone(cached));
            }
            caches
                .hinting
                .get(&ppem)
                .map(Option::as_ref)
                .map(|instance| instance.map(Arc::clone))
        };
        let font = self.font()?;
        let outlines = font.outline_glyphs();
        let size = Size::new(ppem as f32);
        let instance = match instance {
            Some(instance) => instance,
            None => self.new_hinting(&outlines, ppem)?,
        };
        let linear = font
            .glyph_metrics(size, LocationRef::default())
            .advance_width(glyph)
            .unwrap_or(0.0);
        let mut pen = ZenoPen::default();
        let mut advance = linear;
        if let Some(outline) = outlines.get(glyph) {
            let hinted = instance.as_deref().and_then(|instance| {
                outline
                    .draw(DrawSettings::hinted(instance, false), &mut pen)
                    .ok()
            });
            if let Some(metrics) = hinted {
                advance = metrics.advance_width.unwrap_or(linear);
            } else {
                // A glyph the hinter refuses is drawn from its plain outline
                // rather than dropped.
                pen.commands.clear();
                if outline
                    .draw(
                        DrawSettings::unhinted(size, LocationRef::default()),
                        &mut pen,
                    )
                    .is_err()
                {
                    pen.commands.clear();
                }
            }
        }
        let rendered = Arc::new(rasterise(&pen.commands, advance));
        let bytes = rendered.mask.len().saturating_add(64);
        let mut caches = self.caches.lock().map_err(|_| RenderError::Cache)?;
        // clone: the cache and the caller share one immutable mask.
        caches.glyphs.put(key, Arc::clone(&rendered), bytes);
        Ok(rendered)
    }
}

impl Face {
    /// The autohinting instance for `ppem`, kept for later draws at that
    /// size; `None` when the hinter cannot be set up for this face, which
    /// then draws plain outlines.
    fn new_hinting(
        &self,
        outlines: &skrifa::OutlineGlyphCollection<'_>,
        ppem: u32,
    ) -> Result<Option<Arc<HintingInstance>>, RenderError> {
        let styles = self
            .styles
            .get_or_init(|| GlyphStyles::new(outlines))
            // clone: the styles are an Arc shared by every instance.
            .clone();
        let created = HintingInstance::new(
            outlines,
            Size::new(ppem as f32),
            LocationRef::default(),
            HintingOptions {
                engine: Engine::Auto(Some(styles)),
                target: Target::Smooth {
                    mode: SmoothMode::Normal,
                    symmetric_rendering: true,
                    preserve_linear_metrics: false,
                },
            },
        )
        .ok()
        .map(Arc::new);
        let mut caches = self.caches.lock().map_err(|_| RenderError::Cache)?;
        // clone: the hinting cache and this draw share the instance.
        caches.hinting.put(ppem, created.as_ref().map(Arc::clone));
        Ok(created)
    }
}

/// The coverage mask of a y-down path whose origin is the glyph origin.
fn rasterise(commands: &[Command], advance: f32) -> HintedGlyph {
    let empty = HintedGlyph {
        advance,
        left: 0,
        top: 0,
        width: 0,
        height: 0,
        mask: Vec::new(),
    };
    if commands.is_empty() {
        return empty;
    }
    let mut mask = Mask::new(commands);
    mask.origin(Origin::TopLeft).format(Format::Alpha);
    let mut size = (0, 0);
    mask.inspect(|_, width, height| size = (width, height));
    if size.0 == 0 || size.1 == 0 || size.0 > MAX_GLYPH_SIDE || size.1 > MAX_GLYPH_SIDE {
        return empty;
    }
    let (coverage, placement) = mask.render();
    HintedGlyph {
        advance,
        left: placement.left,
        top: placement.top,
        width: placement.width,
        height: placement.height,
        mask: coverage,
    }
}

/// Collects outline commands with y flipped, so the path is y down.
#[derive(Default)]
struct ZenoPen {
    commands: Vec<Command>,
}

impl OutlinePen for ZenoPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.commands.move_to(Vector::new(x, -y));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.commands.line_to(Vector::new(x, -y));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.commands
            .quad_to(Vector::new(cx0, -cy0), Vector::new(x, -y));
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.commands.curve_to(
            Vector::new(cx0, -cy0),
            Vector::new(cx1, -cy1),
            Vector::new(x, -y),
        );
    }

    fn close(&mut self) {
        self.commands.close();
    }
}

/// Whole-pixel origin after the preceding glyphs' fractional advances.
pub(crate) fn pen_origin(x0: i64, advance: f64) -> i64 {
    x0 + advance.round() as i64
}

/// The measured width of a run whose advances total `total`: the distance
/// from its whole-pixel start to its rounded end.
pub(crate) fn run_width(total: f64) -> u32 {
    total.round().max(0.0) as u32
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;
