//! The built-in sound catalogue and its embedded audio assets.

/// PCM sample rate shared by every built-in sound.
pub const SAMPLE_RATE: u32 = 48_000;
/// Cache identity for the current embedded assets.
///
/// Bump this whenever any asset's bytes change.
pub const ASSET_VERSION: u32 = 2;

/// One built-in sound offered by the product.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Sound {
    /// Stable request id.
    pub id: &'static str,
    /// User-facing name.
    pub name: &'static str,
    /// Whether the Multimedia sound picker offers this entry.
    pub picker_visible: bool,
}

const fn sound(id: &'static str, name: &'static str, picker_visible: bool) -> Sound {
    Sound {
        id,
        name,
        picker_visible,
    }
}

#[derive(Clone, Copy, Debug)]
struct Asset {
    id: &'static str,
    wav: &'static [u8],
}

macro_rules! catalogue {
    ($(($id:literal, $name:literal, $picker_visible:literal)),+ $(,)?) => {
        /// The single source of built-in sound ids, names and picker visibility.
        pub static CATALOGUE: [Sound; 16] = [
            $(sound($id, $name, $picker_visible)),+
        ];

        static ASSETS: [Asset; 16] = [
            $(Asset {
                id: $id,
                wav: include_bytes!(concat!("../assets/", $id, ".wav")),
            }),+
        ];
    };
}

catalogue![
    ("airhorn", "Airhorn", true),
    ("slow-clap", "Slow clap", true),
    ("cymbal-crash", "Cymbal crash", true),
    ("drum-roll", "Drum roll", true),
    ("boing", "Boing", true),
    ("laser", "Laser", true),
    ("coin", "Coin", true),
    ("power-up", "Power-up", true),
    ("ding", "Ding", true),
    ("pop", "Pop", true),
    ("crickets", "Crickets", true),
    ("tada", "Tada", true),
    ("connect", "Connect", false),
    ("connection-lost", "Connection Lost", false),
    ("disconnect", "Disconnect", false),
    ("find", "Find", false),
];

/// A built-in sound lookup failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The id is not in [`CATALOGUE`].
    #[error("unknown built-in sound '{0}'")]
    UnknownSound(String),
}

/// Finds a catalogue row by stable id.
#[must_use]
pub fn find(id: &str) -> Option<&'static Sound> {
    CATALOGUE.iter().find(|entry| entry.id == id)
}

/// Returns one catalogue sound's embedded WAV bytes.
///
/// # Errors
/// Returns [`Error::UnknownSound`] when `id` is not in [`CATALOGUE`].
pub fn wav(id: &str) -> Result<&'static [u8], Error> {
    ASSETS
        .iter()
        .find(|asset| asset.id == id)
        .map(|asset| asset.wav)
        .ok_or_else(|| Error::UnknownSound(id.to_owned()))
}

#[cfg(test)]
mod tests;
