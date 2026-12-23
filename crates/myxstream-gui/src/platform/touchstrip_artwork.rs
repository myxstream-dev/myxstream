//! The Touch Strip picker's previews (8:1 rows),
//! built from the same packaged walls, retint and palette deckd sends to
//! the hardware (`myxstream_artwork::touch_strip`).

use std::collections::BTreeMap;

use myxstream_artwork::touch_strip::{TouchPattern, TouchStripArt, touch_strip_wall};
use myxstream_core::values::Digest;
use myxstream_widgets::deck::FaceImage;

use crate::platform::deck_art::PreviewArt;

/// The picker value of a pattern (`TouchSource` wire spelling).
#[must_use]
pub const fn pattern_value(pattern: TouchPattern) -> &'static str {
    match pattern {
        TouchPattern::Grid => "grid",
        TouchPattern::Dither => "dither",
        TouchPattern::Ramp => "ramp",
        TouchPattern::Scanlines => "scanlines",
        TouchPattern::Dotmatrix => "dotmatrix",
        TouchPattern::Tiles => "tiles",
        TouchPattern::Hatch => "hatch",
        TouchPattern::Bricks => "bricks",
        TouchPattern::Stars => "stars",
        TouchPattern::Synthgrid => "synthgrid",
    }
}

/// The identity of a preview set: the live palette and the follow art.
/// Equal keys give identical previews.
#[must_use]
pub fn preview_key(art: &PreviewArt) -> String {
    format!("{}:{:?}", art.palette.digest().as_str(), art.follow)
}

/// One preview per picker value (`follow` and every pattern), each the
/// 800×100 wall the deck would show. Blocking: decode and retint the packaged wall.
#[must_use]
pub fn touch_previews(art: &PreviewArt) -> BTreeMap<String, FaceImage> {
    std::iter::once(("follow", TouchStripArt::Follow(art.follow)))
        .chain(
            TouchPattern::ALL
                .into_iter()
                .map(|pattern| (pattern_value(pattern), TouchStripArt::Pattern(pattern))),
        )
        .filter_map(|(value, strip)| {
            let raster = touch_strip_wall(strip, &art.palette).ok()?;
            let source = format!("bundled:{value}:{}", Digest::of(raster.as_rgba8()).as_str());
            // clone: the face owns its pixels while the wall cache keeps the verified raster.
            let face = FaceImage::from_raster(raster.as_ref().clone(), source);
            Some((value.to_owned(), face))
        })
        .collect()
}

#[cfg(test)]
#[path = "touchstrip_artwork_tests.rs"]
mod tests;
