//! The deck art seam: the live deck art palette and the
//! skin's `follow` choice, so the Control Desk's Touch Strip previews are
//! drawn from exactly what deckd renders to the hardware. Both come from the one skin source through the
//! skin's deck projection ([`DeckTheme::from_snapshot`]), the projection
//! deckd applies to the same snapshot.

use std::sync::Arc;

use myxstream_artwork::{ArtworkPalette, DeckTheme, FollowArt};
use myxstream_core::skin::source::SkinSource;

/// The inputs of a touch-strip preview.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewArt {
    /// The live deck art palette (the retint target).
    pub palette: ArtworkPalette,
    /// The `follow` wall the active theme selects.
    pub follow: FollowArt,
}

impl PreviewArt {
    /// The preview inputs of a deck projection.
    #[must_use]
    pub fn of(theme: &DeckTheme) -> Self {
        Self {
            palette: theme.art_palette.clone(), // clone: the preview task owns its palette.
            follow: theme.art.follow,
        }
    }
}

/// Reads [`PreviewArt`]. Blocking (the skin source reads its inputs): call
/// it from a blocking task.
pub trait DeckArtSource: std::fmt::Debug + Send + Sync {
    /// The current inputs; missing or invalid theme inputs take the skin's
    /// defaults, so reading never fails.
    fn read(&self) -> PreviewArt;

    /// The Touch Strip picker's `follow` row label (the skin names its own
    /// theme source, `XTouchStripOptions.js`).
    fn follow_label(&self) -> &'static str;

    /// The theme source's short display name for picker copy.
    fn theme_display_name(&self) -> &'static str;
}

/// The product implementation: the skin source's current snapshot, through
/// the skin's deck projection.
#[derive(Debug)]
pub struct SkinDeckArt {
    skin: Arc<dyn SkinSource>,
    follow_label: &'static str,
    theme_display_name: &'static str,
}

impl SkinDeckArt {
    /// Reads `skin`; the platform names the `follow` row.
    #[must_use]
    pub fn new(
        skin: Arc<dyn SkinSource>,
        follow_label: &'static str,
        theme_display_name: &'static str,
    ) -> Self {
        Self {
            skin,
            follow_label,
            theme_display_name,
        }
    }
}

impl DeckArtSource for SkinDeckArt {
    fn read(&self) -> PreviewArt {
        PreviewArt::of(&DeckTheme::from_snapshot(&self.skin.read()))
    }

    fn follow_label(&self) -> &'static str {
        self.follow_label
    }

    fn theme_display_name(&self) -> &'static str {
        self.theme_display_name
    }
}
