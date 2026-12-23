//! Platform and desktop seams.
//!
//! Product code depends only on the seam traits gathered in [`Platform`]:
//! [`SkinSource`](myxstream_core::skin::source::SkinSource),
//! [`placement::WindowPlacement`],
//! [`clipboard::ImageClipboard`], [`files::FileDialogs`] and
//! [`url_open::UrlOpener`]. The desktop-specific implementations live in
//! modules named after the desktop. Those modules also define `Platform::system()`.
//! [`prefs`] (`app.toml [presentation]`) is a product file, not a desktop
//! seam. [`a11y`] exports the
//! semantic tree to AT-SPI; it is desktop-neutral.

pub mod a11y;
pub mod clipboard;
pub mod deck_art;
pub mod files;
pub mod inspector;
mod omarchy;
mod omarchy_files;
pub mod omarchy_placement;
mod omarchy_workspaces;
pub mod placement;
pub mod prefs;
pub mod skin;
pub(crate) mod touchstrip_artwork;
pub mod url_open;
pub mod virtual_deck;

use std::sync::Arc;

/// The seam implementations the application uses. Shared immutable trait
/// objects: tasks on `spawn_blocking` and futures take their own `Arc`.
#[derive(Clone, Debug)]
pub struct Platform {
    /// The one skin source.
    pub skin: Arc<dyn myxstream_core::skin::source::SkinSource>,
    /// Builds the [`Skin`](myxstream_widgets::theme::Skin) the app draws
    /// with from the skin source's tokens and the reduced-motion preference:
    /// the skin's own constructor.
    pub build_skin: fn(
        Arc<myxstream_core::skin::Tokens>,
        bool,
        myxstream_artwork::KeyPalette,
    ) -> myxstream_widgets::theme::Skin,
    pub placement: Arc<dyn placement::WindowPlacement>,
    pub clipboard: Arc<dyn clipboard::ImageClipboard>,
    pub files: Arc<dyn files::FileDialogs>,
    pub urls: Arc<dyn url_open::UrlOpener>,
    /// The deck art the touch-strip previews mirror.
    pub deck_art: Arc<dyn deck_art::DeckArtSource>,
    pub inspector: Arc<dyn inspector::HelperLauncher>,
    /// Desktop-owned bind copy and surface lifecycle.
    pub virtual_deck: Arc<dyn virtual_deck::VirtualDeckDesktop>,
}
