//! Namespace `deck.sound`: bounded, default-output sound previews used by
//! the action editor. These methods are deliberately separate from the
//! runtime soundboard capability.

use serde::{Deserialize, Deserializer, Serialize};

use crate::dto::audio::method;
use crate::types::{Text, non_null, rules};

/// A picker-visible built-in sound id.
pub type SoundId = Text<64, { rules::SINGLE_LINE | rules::NON_EMPTY }>;
/// A local audio file path. Filesystem admission remains deckd-owned.
pub type SoundFile = Text<4096, { rules::SINGLE_LINE | rules::NON_EMPTY }>;

/// `deck.sound.preview` params: exactly one source.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(untagged)]
pub enum PreviewParams {
    /// A built-in picker sound.
    Sound(SoundParams),
    /// A local file.
    File(FileParams),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PreviewFields {
    #[serde(default, deserialize_with = "non_null")]
    sound: Option<SoundId>,
    #[serde(default, deserialize_with = "non_null")]
    file: Option<SoundFile>,
}

impl<'de> Deserialize<'de> for PreviewParams {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let fields = PreviewFields::deserialize(deserializer)?;
        match (fields.sound, fields.file) {
            (Some(sound), None) => Ok(Self::Sound(SoundParams { sound })),
            (None, Some(file)) => Ok(Self::File(FileParams { file })),
            _ => Err(serde::de::Error::custom(
                "exactly one sound source is required",
            )),
        }
    }
}

/// Empty successful preview result. Reply additions are ignored.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct PreviewResult {}

/// Result of the best-effort application System-channel cue.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct SystemCueResult {
    /// Whether deckd started the cue. An absent System channel is `false`.
    pub played: bool,
}

/// Connection-scoped Trigger motion preference.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReducedMotionParams {
    pub reduced: bool,
}

/// The built-in form of [`PreviewParams`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SoundParams {
    /// Picker-visible catalogue id.
    pub sound: SoundId,
}

/// The file form of [`PreviewParams`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FileParams {
    /// Absolute local audio path.
    pub file: SoundFile,
}

method!(
    /// `deck.sound.preview`.
    Preview,
    "deck.sound.preview",
    PreviewParams,
    PreviewResult
);
method!(
    /// `deck.presentation.setReducedMotion`.
    SetReducedMotion,
    "deck.presentation.setReducedMotion",
    ReducedMotionParams,
    PreviewResult
);
method!(
    /// `deck.sound.systemCue`.
    SystemCue,
    "deck.sound.systemCue",
    SoundParams,
    SystemCueResult
);
method!(
    /// `deck.sound.stopPreview`.
    StopPreview,
    "deck.sound.stopPreview",
    NoParams,
    PreviewResult
);
