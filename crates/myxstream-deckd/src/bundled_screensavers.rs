//! Packaged screensaver posters.
//!
//! The posters are packaged in `myxstream-artwork`
//! ([`myxstream_artwork::screensaver_poster`]), shared with the Settings
//! preview. The palette they were drawn in, stored as an imported poster's
//! `assetThemeId`, is packaged metadata
//! ([`myxstream_artwork::packaged::screensaver_base`]), not a skin choice.

pub(crate) use myxstream_artwork::ScreensaverPoster as Poster;

/// The packaged posters of `source` for `descriptor`'s artwork class; the
/// touch-strip artwork class also has a strip poster.
pub(crate) fn poster(descriptor: &str, source: &str) -> Option<Poster> {
    let descriptor = myxstream_deck_model::device::by_id(descriptor)?;
    let class = artwork_class(descriptor)?;
    myxstream_artwork::screensaver_poster(class, source)
}

/// The packaged-art class shared by live and Settings preview rendering.
#[must_use]
pub(crate) fn artwork_class(
    descriptor: &myxstream_deck_model::device::DeviceDescriptor,
) -> Option<&'static str> {
    match descriptor.id {
        "streamdeck-mini" => Some("mini"),
        "streamdeck-xl" | "streamdeck-studio" => Some("xl"),
        "streamdeck-neo" => Some("neo"),
        "streamdeck-plus" | "streamdeck-plus-xl" => Some("plus"),
        "streamdeck-original" | "streamdeck-mk2" => Some("mk2"),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
