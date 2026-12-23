//! Icon handles behind the skin seam.
//!
//! An icon is a closed id in a set, tinted
//! by replacing every `currentColor` in the bundled SVG text with the role
//! colour, then rasterised by the renderer at
//! physical size. `svg::Style { color }` is used only by [`sound_mask`]:
//! those shared deck mask sources are deliberately single-colour literal
//! white, while it would flatten every other multi-tone glyph.
//!
//! Two seams: an [`IconSource`] supplies the SVG text of an id (the
//! bundled tables, [`BundledSvg`], are the one implementation), and
//! [`BundledIcons`] turns that text into tinted, cached renderer handles at
//! the workspace's single handle-building site. Which ids a skin may
//! replace:
//!
//! - **Chrome** ([`IconSet::Channel`], [`IconSet::Device`]): the Audio Desk's
//!   own iconography. A skin may supply its own artwork for these ids.
//! - **Deck content** ([`IconSet::Glyph`], [`IconSet::Action`]): the glyphs
//!   a user puts on a key are user data that must look the same on the
//!   device and in every skin. They are never skinned.

mod bundled;

use std::cell::RefCell;
use std::num::NonZeroUsize;

use iced::widget::svg;
use lru::LruCache;
use myxstream_artwork::tint_current_color;
use myxstream_core::skin::{Color, IconRef, IconSet};

/// A request that cannot be served renders transparent.
const TRANSPARENT_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"/>"#;
/// The Multimedia action glyphs, whose SVG sources the GUI shares with
/// deckd's `assets/glyph-svg`.
pub const MEDIA_GLYPH_IDS: [&str; 6] = [
    "media-dial-player",
    "media-dial-volume",
    "media-next",
    "media-play-pause",
    "media-prev",
    "media-stop",
];

/// Picker-visible sound ids, in catalogue order.
pub const SOUND_GLYPH_IDS: [&str; 12] = [
    "airhorn",
    "slow-clap",
    "cymbal-crash",
    "drum-roll",
    "boing",
    "laser",
    "coin",
    "power-up",
    "ding",
    "pop",
    "crickets",
    "tada",
];
/// Every bundled icon in every tint the GUI shows at once fits comfortably.
const DEFAULT_CACHE_CAPACITY: NonZeroUsize = match NonZeroUsize::new(512) {
    Some(capacity) => capacity,
    None => NonZeroUsize::MIN,
};

/// Resolves an [`IconRef`] to a renderer handle.
pub trait IconProvider {
    fn svg(&self, icon: &IconRef) -> svg::Handle;
}

/// The SVG text of an icon id.
///
/// `'static` text only: icon artwork is compiled into the product, never
/// read at run time, so nothing untrusted reaches the SVG renderer
/// (the single handle-building site below).
///
/// It is asked only for the chrome sets ([`IconSet::Channel`],
/// [`IconSet::Device`]): deck content ([`IconSet::Glyph`], [`IconSet::Action`])
/// always comes from the bundled tables, whatever the source.
pub trait IconSource {
    /// The SVG text of `id` in the chrome `set`, `None` when the set has no
    /// such id.
    fn svg_text(&self, set: IconSet, id: &str) -> Option<&'static str>;
}

/// The bundled icon tables: the one [`IconSource`].
#[derive(Clone, Copy, Debug, Default)]
pub struct BundledSvg;

impl IconSource for BundledSvg {
    fn svg_text(&self, set: IconSet, id: &str) -> Option<&'static str> {
        source(set, id)
    }
}

/// The themed icon set over an [`IconSource`], the one `IconProvider`.
///
/// Views receive `&self`, so the cache uses interior mutability; the GUI
/// renders on one thread, so a `RefCell` (not a lock) is enough.
#[derive(Debug)]
pub struct BundledIcons<S = BundledSvg> {
    source: S,
    cache: RefCell<LruCache<IconRef, svg::Handle>>,
}

impl Default for BundledIcons {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_CACHE_CAPACITY)
    }
}

impl BundledIcons {
    /// The bundled tables with a cache of `capacity` handles.
    #[must_use]
    pub fn with_capacity(capacity: NonZeroUsize) -> Self {
        Self::with_source(BundledSvg, capacity)
    }

    /// Whether `id` is in the closed bundled set.
    #[must_use]
    pub fn contains(set: IconSet, id: &str) -> bool {
        source(set, id).is_some()
    }
}

impl<S: IconSource> BundledIcons<S> {
    /// The icons of `source` with a cache of `capacity` handles.
    #[must_use]
    pub fn with_source(source: S, capacity: NonZeroUsize) -> Self {
        Self {
            source,
            cache: RefCell::new(LruCache::new(capacity)),
        }
    }
}

impl<S: IconSource> IconProvider for BundledIcons<S> {
    fn svg(&self, icon: &IconRef) -> svg::Handle {
        if let Some(handle) = self.cache.borrow_mut().get(icon) {
            // clone: an svg handle is a cheap shared reference to its bytes.
            return handle.clone();
        }
        let handle = bundled_handle(&self.source, icon);
        // clone: the cache keeps one handle and the caller receives another.
        let cached = handle.clone();
        // clone: the cache owns its key; the caller keeps its reference.
        self.cache.borrow_mut().put(icon.clone(), cached);
        handle
    }
}

/// Draws one shared deck sound mask in the active theme's text colour.
///
/// The SVG source stays byte-identical to deckd's literal-white mask. Iced's
/// symbolic SVG filter supplies the GUI colour without changing that source.
#[must_use]
pub fn sound_mask(handle: svg::Handle, tint: Color) -> svg::Svg<'static> {
    let color = crate::theme::iced_color(tint);
    svg(handle).style(move |_theme, _status| svg::Style { color: Some(color) })
}

/// Constructs an SVG handle from bundled bytes.
///
/// The bytes are always a bundled `include_str!` SVG (or the transparent
/// placeholder) with `currentColor` replaced by a skin colour: nothing
/// untrusted reaches resvg. Untrusted SVG (asset store, plugin icons,
/// `setImage` data URIs) becomes pixels only through `myxstream-artwork`,
/// with its limits, and is shown as an image handle. [`IconSource`] text is
/// `'static`: compiled in, never read at run time.
fn bundled_handle(chrome: &impl IconSource, icon: &IconRef) -> svg::Handle {
    let text = match icon.set {
        IconSet::Channel | IconSet::Device => chrome.svg_text(icon.set, &icon.id),
        // User data on keys: never skinned.
        IconSet::Glyph | IconSet::Action => source(icon.set, &icon.id),
    };
    let tinted = text.map_or_else(
        || {
            tracing::debug!(set = ?icon.set, id = %icon.id, "unknown icon artwork id");
            TRANSPARENT_SVG.to_owned()
        },
        |svg| tint_current_color(svg, icon.tint).into_owned(),
    );
    svg::Handle::from_memory(tinted.into_bytes())
}

/// The bundled SVG text for one id.
///
/// `glyph` is the union of the supplied Deck Key glyphs and the authored
/// action glyphs: the Deck Key glyphs win for the same id. `Action` names the authored action glyphs
/// alone.
fn source(set: IconSet, id: &str) -> Option<&'static str> {
    let find = |table: &[(&'static str, &'static str)]| {
        table
            .iter()
            .find(|(name, _)| *name == id)
            .map(|(_, svg)| *svg)
    };
    match set {
        IconSet::Channel => find(&bundled::CHANNEL),
        IconSet::Device => find(&bundled::DEVICE),
        IconSet::Glyph => find(&bundled::KEY_GLYPH)
            .or_else(|| find(&bundled::ACTION_GLYPH))
            .or_else(|| find(&bundled::SOUND_GLYPH)),
        IconSet::Action => find(&bundled::ACTION_GLYPH),
    }
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn bundled_svg_text(set: IconSet, id: &str) -> Option<&'static str> {
    source(set, id)
}

#[cfg(test)]
mod tests;
