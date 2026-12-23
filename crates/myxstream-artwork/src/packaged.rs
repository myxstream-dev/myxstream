//! Packaged art metadata: the palettes the bundled art was drawn in.
//!
//! Screensaver posters and touch-strip patterns are sealed to a reference
//! palette and recoloured from it to the live deck palette. Which
//! palette an asset was drawn in is a property of the asset, not of the
//! active skin, so a skin never supplies or matches it. The values are
//! bundled data, `assets/packaged-palettes.json`; this module is the one
//! reader. Its ids are stored asset metadata (`assetThemeId`), not
//! theme matching: the active theme is matched only by the skin's deck
//! projection.

use std::sync::LazyLock;

use myxstream_core::json::{Value, parse};

use crate::{ArtworkPalette, ArtworkRole};

/// The bundled metadata, parsed once.
static MANIFEST: LazyLock<Option<Manifest>> =
    LazyLock::new(|| Manifest::parse(include_bytes!("../assets/packaged-palettes.json")));

/// The palette roles in the manifest's spelling and their artwork role.
const ROLES: [(&str, ArtworkRole); 11] = [
    ("bg", ArtworkRole::Background),
    ("bgd", ArtworkRole::BackgroundDeeper),
    ("fg", ArtworkRole::Foreground),
    ("fgb", ArtworkRole::ForegroundBright),
    ("accent", ArtworkRole::Accent),
    ("dim", ArtworkRole::Dim),
    ("red", ArtworkRole::Red),
    ("orange", ArtworkRole::Orange),
    ("yellow", ArtworkRole::Yellow),
    ("cyan", ArtworkRole::Cyan),
    ("hot", ArtworkRole::Hot),
];

#[derive(Debug)]
struct Manifest {
    touch_strip_base: String,
    screensaver_base: String,
    palettes: Vec<(String, ArtworkPalette)>,
}

impl Manifest {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let document = parse(bytes).ok()?;
        let text = |name: &str| match document.member(name)? {
            Value::String(text) => Some(text.clone()), // clone: the manifest outlives the parsed tree.
            _ => None,
        };
        let Some(Value::Object(palettes)) = document.member("palettes") else {
            return None;
        };
        let palettes = palettes
            .iter()
            .map(|(id, palette)| Some((id.clone(), palette_of(palette)?))) // clone: as above.
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            touch_strip_base: text("touchStripBase")?,
            screensaver_base: text("screensaverBase")?,
            palettes,
        })
    }

    fn palette(&self, id: &str) -> Option<&ArtworkPalette> {
        self.palettes
            .iter()
            .find_map(|(candidate, palette)| (candidate == id).then_some(palette))
    }
}

fn palette_of(value: &Value) -> Option<ArtworkPalette> {
    let roles = ROLES
        .iter()
        .map(|(name, role)| match value.member(name)? {
            Value::String(hex) => Some((*role, hex.as_str())),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    let Some(Value::Array(ramp)) = value.member("ramp") else {
        return None;
    };
    let ramp = ramp
        .iter()
        .map(|step| match step {
            Value::String(hex) => Some(hex.as_str()),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    let palette = ArtworkPalette::from_hex(roles, ramp);
    // Every role and step is a valid colour: a malformed entry is a build
    // defect, refused rather than retinted from a partial palette.
    let complete = ROLES.iter().all(|(_, role)| palette.color(*role).is_some())
        && palette.ramp_colors().iter().all(Option::is_some);
    complete.then_some(palette)
}

/// The packaged palette `id` names (an `assetThemeId`), or `None` for an
/// id no packaged art was drawn in.
#[must_use]
pub fn palette(id: &str) -> Option<ArtworkPalette> {
    MANIFEST.as_ref()?.palette(id).cloned() // clone: callers own their palette.
}

/// The palette the touch-strip patterns and the default `follow` wall were
/// drawn in: the retint source of [`crate::FollowArt::Default`].
#[must_use]
pub fn touch_strip_source() -> Option<ArtworkPalette> {
    let manifest = MANIFEST.as_ref()?;
    manifest.palette(&manifest.touch_strip_base).cloned() // clone: as above.
}

/// The id of the palette the bundled screensaver posters were drawn in,
/// stored as a poster's `assetThemeId` when it is imported.
#[must_use]
pub fn screensaver_base() -> Option<&'static str> {
    MANIFEST
        .as_ref()
        .map(|manifest| manifest.screensaver_base.as_str())
}

#[cfg(test)]
mod tests;
