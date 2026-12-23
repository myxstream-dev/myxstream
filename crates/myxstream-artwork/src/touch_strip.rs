//! Packaged touch-strip walls, shared by deckd and the
//! GUI so the Control Desk previews are what the hardware shows.
//!
//! deckd retints them and the GUI preview provider applies the same rule.
//! Every pattern, and the default `follow` wall, is recoloured from the palette
//! it was drawn in to the live art palette; a theme's own wall is shown as
//! drawn. Which theme wall the active theme selects is skin matching:
//! the skin's deck projection hands this module a
//! [`FollowArt`] (`DeckTheme::art`), never a theme name, and the palette
//! the art was drawn in is packaged metadata
//! ([`crate::packaged::touch_strip_source`]). The assets are described in
//! `assets/touchstrip/README.md`.

use std::num::NonZeroUsize;
use std::sync::{Arc, LazyLock, Mutex};

use lru::LruCache;
use myxstream_core::values::Digest;

use crate::retint::retint_raster_in_place;
use crate::theme::{FollowArt, ThemeWall};
use crate::{ArtworkPalette, Raster};

/// A packaged touch-strip pattern (`assets/touchstrip/patterns/`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TouchPattern {
    Grid,
    Dither,
    Ramp,
    Scanlines,
    Dotmatrix,
    Tiles,
    Hatch,
    Bricks,
    Stars,
    Synthgrid,
}

impl TouchPattern {
    /// Every pattern, in the picker's order (`manifest.json` `patterns`).
    pub const ALL: [Self; 10] = [
        Self::Grid,
        Self::Dither,
        Self::Ramp,
        Self::Scanlines,
        Self::Dotmatrix,
        Self::Tiles,
        Self::Hatch,
        Self::Bricks,
        Self::Stars,
        Self::Synthgrid,
    ];

    const fn bytes(self) -> &'static [u8] {
        match self {
            Self::Grid => include_bytes!("../assets/touchstrip/patterns/grid.png"),
            Self::Dither => include_bytes!("../assets/touchstrip/patterns/dither.png"),
            Self::Ramp => include_bytes!("../assets/touchstrip/patterns/ramp.png"),
            Self::Scanlines => include_bytes!("../assets/touchstrip/patterns/scanlines.png"),
            Self::Dotmatrix => include_bytes!("../assets/touchstrip/patterns/dotmatrix.png"),
            Self::Tiles => include_bytes!("../assets/touchstrip/patterns/tiles.png"),
            Self::Hatch => include_bytes!("../assets/touchstrip/patterns/hatch.png"),
            Self::Bricks => include_bytes!("../assets/touchstrip/patterns/bricks.png"),
            Self::Stars => include_bytes!("../assets/touchstrip/patterns/stars.png"),
            Self::Synthgrid => include_bytes!("../assets/touchstrip/patterns/synthgrid.png"),
        }
    }
}

/// A theme's own `follow` wall (`assets/touchstrip/themes/`).
const fn theme_wall_bytes(wall: ThemeWall) -> &'static [u8] {
    match wall {
        ThemeWall::CatppuccinLatte => {
            include_bytes!("../assets/touchstrip/themes/catppuccin-latte.png")
        }
        ThemeWall::Catppuccin => include_bytes!("../assets/touchstrip/themes/catppuccin.png"),
        ThemeWall::Ethereal => include_bytes!("../assets/touchstrip/themes/ethereal.png"),
        ThemeWall::Everforest => include_bytes!("../assets/touchstrip/themes/everforest.png"),
        ThemeWall::FlexokiLight => {
            include_bytes!("../assets/touchstrip/themes/flexoki-light.png")
        }
        ThemeWall::Gruvbox => include_bytes!("../assets/touchstrip/themes/gruvbox.png"),
        ThemeWall::Hackerman => include_bytes!("../assets/touchstrip/themes/hackerman.png"),
        ThemeWall::Kanagawa => include_bytes!("../assets/touchstrip/themes/kanagawa.png"),
        ThemeWall::Lumon => include_bytes!("../assets/touchstrip/themes/lumon.png"),
        ThemeWall::MatteBlack => include_bytes!("../assets/touchstrip/themes/matte-black.png"),
        ThemeWall::Miasma => include_bytes!("../assets/touchstrip/themes/miasma.png"),
        ThemeWall::Nord => include_bytes!("../assets/touchstrip/themes/nord.png"),
        ThemeWall::OsakaJade => include_bytes!("../assets/touchstrip/themes/osaka-jade.png"),
        ThemeWall::Retro82 => include_bytes!("../assets/touchstrip/themes/retro-82.png"),
        ThemeWall::Ristretto => include_bytes!("../assets/touchstrip/themes/ristretto.png"),
        ThemeWall::RosePine => include_bytes!("../assets/touchstrip/themes/rose-pine.png"),
        ThemeWall::TokyoNight => include_bytes!("../assets/touchstrip/themes/tokyo-night.png"),
        ThemeWall::Vantablack => include_bytes!("../assets/touchstrip/themes/vantablack.png"),
        ThemeWall::White => include_bytes!("../assets/touchstrip/themes/white.png"),
    }
}

/// One packaged strip: a pattern or the `follow` art.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TouchStripArt {
    Pattern(TouchPattern),
    Follow(FollowArt),
}

impl TouchStripArt {
    /// The packaged bytes and whether they are recoloured from the palette
    /// they were drawn in: every pattern and the default `follow` wall are
    /// (the default wall is the base theme's); a theme's own wall is shown
    /// as drawn.
    #[must_use]
    pub const fn packaged(self) -> (&'static [u8], bool) {
        match self {
            Self::Pattern(pattern) => (pattern.bytes(), true),
            Self::Follow(FollowArt::Default) => (theme_wall_bytes(ThemeWall::TokyoNight), true),
            Self::Follow(FollowArt::Theme(wall)) => (theme_wall_bytes(wall), false),
        }
    }
}

/// A packaged touch-strip wall could not be produced.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum TouchStripError {
    #[error("the touch-strip artwork cache is unavailable")]
    Cache,
    #[error("packaged touch-strip artwork is unavailable")]
    Artwork,
}

/// The packaged walls' native size (`manifest.json` `size`).
pub const TOUCH_STRIP_SIZE: (u32, u32) = (800, 100);

type CacheKey = (TouchStripArt, Digest);

// Mutex rationale: blocking render workers (deckd) and the GUI's blocking
// preview task share at most 64 immutable walls; each miss decodes outside
// the lock, and a channel cannot serve synchronous composition without
// making it actor-dependent.
static CACHE: LazyLock<Mutex<LruCache<CacheKey, Arc<Raster>>>> = LazyLock::new(|| {
    Mutex::new(LruCache::new(
        NonZeroUsize::new(64).unwrap_or(NonZeroUsize::MIN),
    ))
});

/// The packaged wall for `art`: decoded through the untrusted-image path
/// and, where it is recoloured, retinted from the palette the art was
/// drawn in ([`crate::packaged::touch_strip_source`]) to `target` (the live
/// deck art palette). Cached by art and the target's digest.
///
/// # Errors
///
/// [`TouchStripError::Artwork`] when a packaged asset is not an 800×100
/// image or the packaged palette is missing (build defects),
/// [`TouchStripError::Cache`] when the shared cache is poisoned.
pub fn touch_strip_wall(
    art: TouchStripArt,
    target: &ArtworkPalette,
) -> Result<Arc<Raster>, TouchStripError> {
    let key = (art, target.digest());
    if let Some(cached) = CACHE.lock().map_err(|_| TouchStripError::Cache)?.get(&key) {
        return Ok(Arc::clone(cached)); // clone: callers share one immutable cached wall.
    }
    let (bytes, recolour) = art.packaged();
    let mut raster = crate::decode_untrusted(bytes)
        .map_err(|_| TouchStripError::Artwork)?
        .into_raster();
    if (raster.width(), raster.height()) != TOUCH_STRIP_SIZE {
        return Err(TouchStripError::Artwork);
    }
    if recolour {
        let base = crate::packaged::touch_strip_source().ok_or(TouchStripError::Artwork)?;
        retint_raster_in_place(&mut raster, &base, target);
    }
    let raster = Arc::new(raster);
    CACHE
        .lock()
        .map_err(|_| TouchStripError::Cache)?
        .put(key, Arc::clone(&raster)); // clone: cache and this caller share immutable pixels.
    Ok(raster)
}

#[cfg(test)]
#[path = "touch_strip_tests.rs"]
mod tests;
