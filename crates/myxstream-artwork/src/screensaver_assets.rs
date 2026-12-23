//! Packaged screensaver posters shared by deckd and the GUI preview.
//!
//! The palette they were drawn in is packaged metadata
//! ([`crate::packaged::screensaver_base`]); a preview or a deck retints
//! them from it to the live deck palette.

/// Canonical wordmark PNG used by deck rendering and the Settings preview.
#[must_use]
pub const fn screensaver_branding() -> &'static [u8] {
    include_bytes!("../assets/screensavers/myxstream-branding.png")
}

/// One packaged poster pair. Stream Deck + has an additional strip image.
#[derive(Clone, Copy, Debug)]
pub struct ScreensaverPoster {
    pub keys: &'static [u8],
    pub strip: Option<&'static [u8]>,
}

macro_rules! key_poster {
    ($class:literal, $source:literal) => {
        include_bytes!(concat!(
            "../assets/screensavers/tokyo-night/",
            $class,
            "/",
            $source,
            ".png"
        )) as &'static [u8]
    };
}

macro_rules! posters {
    ($class:literal, $source:expr) => {
        match $source {
            "decrypt" => key_poster!($class, "decrypt"),
            "rain" => key_poster!($class, "rain"),
            "beams" => key_poster!($class, "beams"),
            "synthgrid" => key_poster!($class, "synthgrid"),
            "waves" => key_poster!($class, "waves"),
            "burn" => key_poster!($class, "burn"),
            "matrix" => key_poster!($class, "matrix"),
            "blackhole" => key_poster!($class, "blackhole"),
            "spotlights" => key_poster!($class, "spotlights"),
            "vhstape" => key_poster!($class, "vhstape"),
            _ => return None,
        }
    };
}

macro_rules! strip_poster {
    ($source:literal) => {
        include_bytes!(concat!(
            "../assets/screensavers/tokyo-night/plus/",
            $source,
            "-strip.png"
        )) as &'static [u8]
    };
}

fn plus_strip(source: &str) -> Option<&'static [u8]> {
    Some(match source {
        "decrypt" => strip_poster!("decrypt"),
        "rain" => strip_poster!("rain"),
        "beams" => strip_poster!("beams"),
        "synthgrid" => strip_poster!("synthgrid"),
        "waves" => strip_poster!("waves"),
        "burn" => strip_poster!("burn"),
        "matrix" => strip_poster!("matrix"),
        "blackhole" => strip_poster!("blackhole"),
        "spotlights" => strip_poster!("spotlights"),
        "vhstape" => strip_poster!("vhstape"),
        _ => return None,
    })
}

/// Returns the packaged PNG bytes for a deck artwork class and source id.
///
/// The class names are the wire values (`mini`, `mk2`, `neo`, `xl`,
/// `plus`). Unknown combinations are intentionally absent.
#[must_use]
pub fn screensaver_poster(class: &str, source: &str) -> Option<ScreensaverPoster> {
    let (keys, strip) = match class {
        "mini" => (posters!("mini", source), None),
        "mk2" => (posters!("mk2", source), None),
        "neo" => (posters!("neo", source), None),
        "xl" => (posters!("xl", source), None),
        "plus" => (posters!("plus", source), plus_strip(source)),
        _ => return None,
    };
    Some(ScreensaverPoster { keys, strip })
}

#[cfg(test)]
mod tests;
