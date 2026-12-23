//! The Omarchy skin's style functions: the only
//! place that builds the Omarchy [`Skin`]. Desktop names stay in the skin implementation.
//!
//! The tokens come from `myxstream_core::skin::omarchy::OmarchySkin`
//! (through the GUI's skin source); the style functions are implemented
//! per family in the sibling `omarchy_*.rs` files
//! (`om/omarchy_core.rs`, `om/omarchy_controls.rs`, `om/omarchy_fields.rs`,
//! `om/omarchy_overlays.rs`, `pickers/omarchy_style.rs`,
//! `audio/omarchy_style.rs`, `deck/omarchy_style.rs`) and reproduce today's
//! Tier A look exactly.

use std::sync::Arc;

use myxstream_artwork::KeyPalette;
use myxstream_core::skin::Tokens;

use crate::theme::Skin;

/// The Omarchy skin's style functions.
#[derive(Clone, Copy, Debug, Default)]
pub struct OmarchyStyle;

static OMARCHY: OmarchyStyle = OmarchyStyle;

/// The Omarchy [`Skin`] over `tokens`, under the app's reduced-motion
/// preference.
#[must_use]
pub fn skin(tokens: Arc<Tokens>, reduced_motion: bool, key_palette: KeyPalette) -> Skin {
    Skin::new(tokens, reduced_motion, &OMARCHY, key_palette)
}

#[cfg(test)]
mod tests;
