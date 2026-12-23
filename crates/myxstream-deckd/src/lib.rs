//! Deck daemon engine, actors, RPC table, desktop seam, lifecycle, wire conversion, and diagnostics.

#[cfg(test)]
#[expect(
    dead_code,
    reason = "the shared hostile ZIP generator exposes more recipes than deckd's DE76 matrix needs"
)]
#[path = "../../myxstream-plugins/tests/support/zipgen.rs"]
mod zipgen;

#[cfg(test)]
#[path = "../../myxstream-ipc/src/fuzz_watchdog.rs"]
mod fuzz_watchdog;

/// Owns the audio-daemon peer client.
pub(crate) mod audio_peer;

/// Collects child output under streaming byte and time bounds.
mod bounded_process;

/// Owns authored image admission and the icon-pack catalogue.
pub(crate) mod assets;
mod bundled_screensavers;
mod bundled_touch;
mod cache_index;
mod deck_settings;
mod online_restore;
mod presentation;

/// Owns the desktop seams and the source actors that drive them.
pub(crate) mod desktop;

/// Normalises text from external systems before DTO admission.
mod external_text;

/// Website GET's separately confined HTTP profile.
pub(crate) mod desktop_http;

/// Product/system facts published to the built-in host snapshot.
pub(crate) mod omarchy_snapshot;

/// XDG desktop entries shared by the snapshot and the desktop actions.
mod omarchy_entries;

/// The one product desktop implementation. Only `main` constructs its
/// system integration.
pub mod omarchy_desktop;

/// Host-owned desktop action executor. Only `system()` is constructed by the
/// serve binary; tests inject the process seam.
pub mod omarchy_actions;

/// Constructs the deck daemon's polled desktop theme source.
pub mod omarchy_theme;

/// Owns bounded soundboard playback processes.
pub mod sound;

/// Owns daemon diagnostics.
pub(crate) mod diagnostics;

/// Owns HID discovery, input gestures, display state and live frame state.
pub(crate) mod device_runtime;

/// The bundled built-in action glyph masks and Deck Key identities.
mod glyphs;

/// Supplies native faces with the same admitted masks as ordinary themed
/// Deck Keys, without exposing the glyph catalogue outside deckd.
#[derive(Debug)]
pub struct BundledFaceGlyphs;

impl myxstream_render::FaceGlyphResolver for BundledFaceGlyphs {
    fn resolve(&self, _id: &str, _pixels: u32) -> Option<myxstream_artwork::Raster> {
        None
    }

    fn resolve_masks(&self, id: &str) -> Option<myxstream_render::GlyphMasks<'static>> {
        glyphs::masks(id)
    }
}

pub use device_runtime::SystemRuntimeClock;

/// Criterion-only offline proxies for deck paths.
#[cfg(feature = "bench")]
pub mod bench_support;

/// Criterion-only fixtures for the audiod peer's row and request paths.
#[cfg(feature = "bench")]
pub use audio_peer::bench as audio_peer_bench;

/// Owns the plugin-management host, its concurrency slots and RPC adapter.
pub(crate) mod plugin_host;

/// Owns the deck mutation actor with its catalogue,
/// authoring sessions and action contract.
pub(crate) mod engine;

/// Owns native profile and complete-device archive workflows.
pub(crate) mod interchange;

/// Domain refusals whose sole wire mapping lives in [`wire`].
pub(crate) mod error;

/// Owns startup, shutdown, wake, theme, and feedback orchestration.
pub mod lifecycle;

/// Isolated real-binary peer/lifecycle harness.
#[cfg(feature = "dev-harness")]
pub mod harness;

#[cfg(any(test, feature = "dev-harness"))]
mod harness_clock;

/// Owns blocking composition, preview rendering and HID write suppression.
pub(crate) mod render_scheduler;

/// Owns the deck RPC method table.
pub(crate) mod rpc;

/// Completes interrupted device-restore transactions before any deck store
/// is loaded.
pub(crate) mod recovery;

/// Deck-owned stores and their common load sequence.
pub(crate) mod stores;

/// The short-lived, offline configuration tool mode.
pub mod tool;

/// Exclusively converts deck domain values to and from wire DTOs.
pub(crate) mod wire;

#[cfg(test)]
mod test_logging;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::short_socket_tempdir;
