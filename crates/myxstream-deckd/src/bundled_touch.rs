//! Frozen package-owned touch-strip art.
//!
//! A built-in `sourceId` names one packaged 800×100 wall; patterns are
//! retinted from their sealed base palette, and the wall is cropped into
//! dial segments.
//!
//! Which `follow` wall the active theme selects is the skin's matching
//! ([`FollowArt`]); the palette the art was drawn in is packaged
//! metadata ([`myxstream_artwork::packaged`]). The walls, their bytes, the
//! recolour and the cache live in [`myxstream_artwork::touch_strip`], shared
//! with the GUI's Touch Strip previews so the preview is what the hardware
//! shows. This module only maps deckd's `sourceId` and the
//! skin's choice to that art identity.

use std::sync::Arc;

use myxstream_artwork::touch_strip::{
    TouchPattern, TouchStripArt, TouchStripError, touch_strip_wall,
};
use myxstream_artwork::{ArtworkPalette, FollowArt, Raster};
use myxstream_deck_model::codec::deck_state::TouchSource;

use crate::error::DeckError;

/// Resolves one built-in `sourceId` to the exact packaged wall, retinted to
/// `target` where the art is retintable. `follow` is the skin's choice for
/// [`TouchSource::Follow`]; the patterns ignore it.
pub(crate) fn wall(
    source: TouchSource,
    follow: FollowArt,
    target: &ArtworkPalette,
) -> Result<Arc<Raster>, DeckError> {
    touch_strip_wall(art(source, follow), target).map_err(deck_error)
}

/// The art identity of a built-in `sourceId` under the skin's `follow`
/// choice.
const fn art(source: TouchSource, follow: FollowArt) -> TouchStripArt {
    TouchStripArt::Pattern(match source {
        TouchSource::Follow => return TouchStripArt::Follow(follow),
        TouchSource::Grid => TouchPattern::Grid,
        TouchSource::Dither => TouchPattern::Dither,
        TouchSource::Ramp => TouchPattern::Ramp,
        TouchSource::Scanlines => TouchPattern::Scanlines,
        TouchSource::Dotmatrix => TouchPattern::Dotmatrix,
        TouchSource::Tiles => TouchPattern::Tiles,
        TouchSource::Hatch => TouchPattern::Hatch,
        TouchSource::Bricks => TouchPattern::Bricks,
        TouchSource::Stars => TouchPattern::Stars,
        TouchSource::Synthgrid => TouchPattern::Synthgrid,
    })
}

fn deck_error(error: TouchStripError) -> DeckError {
    match error {
        TouchStripError::Cache => DeckError::Internal("touch-strip art cache lock poisoned"),
        _ => DeckError::ArtworkUnavailable,
    }
}

#[cfg(test)]
mod tests;
