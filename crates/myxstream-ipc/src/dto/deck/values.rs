//! deckd's local value types and the checked
//! wrapper used for DTOs with cross-member rules.
//!
//! The shared slot and device types are [`super::common`]'s; the shared
//! wire types are [`crate::types`]'s.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::codec::reject;
use crate::error::Reason;
use crate::limits::MAX_SAFE_INTEGER_I64;
use crate::types::{DataUri, Int, StoreName, Text, ValueError, string_wire_type};

/// Defines a reply or request DTO whose members obey a cross-member rule
/// (the `ControlRow` precedent, `dto::audio::model`): the members live in a
/// public `…Parts` struct, the DTO wraps them privately, and both the
/// constructor and decoding run the same check. A decoding violation is
/// reported with the check's reason at the DTO's own path.
macro_rules! checked {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident($parts:ty) = $check:path;
    ) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq)]
        $vis struct $name($parts);

        impl $name {
            /// The value, if its members satisfy the cross-member rules.
            ///
            /// # Errors
            ///
            /// Returns the violated rule's reason.
            pub fn new(parts: $parts) -> Result<Self, $crate::types::ValueError> {
                $check(&parts)?;
                Ok(Self(parts))
            }

            /// The members.
            #[must_use]
            pub const fn parts(&self) -> &$parts {
                &self.0
            }

            /// The members, by value.
            #[must_use]
            pub fn into_parts(self) -> $parts {
                self.0
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                self.0.serialize(serializer)
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let parts = <$parts>::deserialize(deserializer)?;
                Self::new(parts).map_err(|error| $crate::codec::reject(error.reason()))
            }
        }
    };
}

pub(crate) use checked;

/// A failed cross-member rule with `reason`.
pub(crate) const fn violation(reason: Reason) -> ValueError {
    ValueError::new(reason)
}

/// `Ok` when `rule` holds, else `bad_format`.
pub(crate) const fn ensure(rule: bool) -> Result<(), ValueError> {
    if rule {
        Ok(())
    } else {
        Err(violation(Reason::BadFormat))
    }
}

/// `Percent`: integer 0…100.
pub type Percent = Int<0, 100>;

/// The USB ids of a device type, `{vid, pid}`, each 0…65535.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct Usb {
    /// Vendor id.
    pub vid: Int<0, 65_535>,
    /// Product id.
    pub pid: Int<0, 65_535>,
}

/// Defines an integer type admitting a closed set of values; any other
/// integer is `out_of_range`.
macro_rules! preset {
    ($(#[$meta:meta])* $name:ident, [$($value:literal),+ $(,)?]) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub struct $name(u8);

        impl $name {
            /// Every admitted value, ascending.
            pub const ALL: &'static [u8] = &[$($value),+];

            /// The preset, if `minutes` is one of [`Self::ALL`].
            #[must_use]
            pub fn new(minutes: u8) -> Option<Self> {
                Self::ALL.contains(&minutes).then_some(Self(minutes))
            }

            /// The minutes; 0 means never.
            #[must_use]
            pub const fn minutes(self) -> u8 {
                self.0
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_u8(self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let value = i64::deserialize(deserializer)?;
                u8::try_from(value)
                    .ok()
                    .and_then(Self::new)
                    .ok_or_else(|| reject(Reason::OutOfRange))
            }
        }
    };
}

preset!(
    /// `SleepPreset`: minutes ∈ {0, 10, 15, 20, 25, 30, 60};
    /// 0 = never.
    SleepPreset,
    [0, 10, 15, 20, 25, 30, 60]
);

preset!(
    /// `SaverPreset`: minutes ∈ {0, 5, 10, 15, 20, 25, 30};
    /// 0 = never.
    SaverPreset,
    [0, 5, 10, 15, 20, 25, 30]
);

/// `Fit`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    /// `fit`.
    Fit,
    /// `fill`.
    Fill,
    /// `stretch`.
    Stretch,
    /// `tile`.
    Tile,
    /// `center`.
    Center,
}

/// `TouchSource`: a built-in touch-strip
/// background.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TouchSource {
    /// `grid`.
    Grid,
    /// `dither`.
    Dither,
    /// `ramp`.
    Ramp,
    /// `scanlines`.
    Scanlines,
    /// `dotmatrix`.
    Dotmatrix,
    /// `tiles`.
    Tiles,
    /// `hatch`.
    Hatch,
    /// `bricks`.
    Bricks,
    /// `stars`.
    Stars,
    /// `synthgrid`.
    Synthgrid,
    /// `follow`.
    Follow,
}

/// `DeviceTypeId`: the registry ids, verbatim.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub enum DeviceTypeId {
    /// `streamdeck-original`.
    #[serde(rename = "streamdeck-original")]
    Original,
    /// `streamdeck-mk2`.
    #[serde(rename = "streamdeck-mk2")]
    Mk2,
    /// `streamdeck-mini`.
    #[serde(rename = "streamdeck-mini")]
    Mini,
    /// `streamdeck-xl`.
    #[serde(rename = "streamdeck-xl")]
    Xl,
    /// `streamdeck-plus`.
    #[serde(rename = "streamdeck-plus")]
    Plus,
    /// `streamdeck-neo`.
    #[serde(rename = "streamdeck-neo")]
    Neo,
    /// `streamdeck-pedal`.
    #[serde(rename = "streamdeck-pedal")]
    Pedal,
    /// `streamdeck-plus-xl`.
    #[serde(rename = "streamdeck-plus-xl")]
    PlusXl,
    /// `streamdeck-studio`.
    #[serde(rename = "streamdeck-studio")]
    Studio,
}

/// `DescriptorId`: `Text(128)`, a registry id or
/// `unsupported-<vid4hex>-<pid4hex>`.
pub type DescriptorId = Text<128>;

/// A device or descriptor model name, `Text(128)`.
pub type ModelName = Text<128>;

/// `Serial`: ASCII `[A-Za-z0-9_-]{1,256}`; reported, never an
/// address. A virtual deck's serial is a lower-case hyphenated UUID equal to
/// its device id; a stored record may instead hold `virtual_` and
/// 32 lowercase hex digits.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Serial(String);

impl Serial {
    /// The serial, if it matches the grammar.
    ///
    /// # Errors
    ///
    /// Returns `too_short`, `too_long` or `bad_format`.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueError> {
        let text = text.into();
        if text.is_empty() {
            return Err(violation(Reason::TooShort));
        }
        if text.len() > 256 {
            return Err(violation(Reason::TooLong));
        }
        if !text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(violation(Reason::BadFormat));
        }
        Ok(Self(text))
    }

    /// Whether this is a virtual deck's serial: a lower-case hyphenated
    /// UUID, or the older `virtual_` and 32 lowercase hex digits.
    #[must_use]
    pub fn is_virtual(&self) -> bool {
        myxstream_core::ids::is_virtual_deck_serial(&self.0)
    }

    /// The serial.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_wire_type!(Serial);

/// A screensaver theme or poster token, `[a-z0-9-]{1,64}`
/// (`source_id`, `theme_id`, `asset_theme_id`).
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ThemeToken(String);

impl ThemeToken {
    /// The token, if it matches the grammar.
    ///
    /// # Errors
    ///
    /// Returns `too_short`, `too_long` or `bad_format`.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueError> {
        let text = text.into();
        if text.is_empty() {
            return Err(violation(Reason::TooShort));
        }
        if text.len() > 64 {
            return Err(violation(Reason::TooLong));
        }
        if !text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return Err(violation(Reason::BadFormat));
        }
        Ok(Self(text))
    }

    /// The token.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_wire_type!(ThemeToken);

/// The undo or redo stack of a [`HistoryId`].
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum HistoryStack {
    /// `undo`.
    Undo,
    /// `redo`.
    Redo,
}

/// `HistoryId`: `"undo:N"` | `"redo:N"`, N 0…49 in canonical
/// decimal.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct HistoryId {
    stack: HistoryStack,
    index: u8,
}

impl HistoryId {
    /// The most entries per stack.
    pub const MAX_ENTRIES: u8 = 50;

    /// The id, if `index` is 0…49.
    #[must_use]
    pub const fn new(stack: HistoryStack, index: u8) -> Option<Self> {
        if index < Self::MAX_ENTRIES {
            Some(Self { stack, index })
        } else {
            None
        }
    }

    /// Parses the wire text.
    ///
    /// # Errors
    ///
    /// Returns `bad_format` or `out_of_range`.
    pub fn parse(text: &str) -> Result<Self, ValueError> {
        let (stack, number) = match text.split_once(':') {
            Some(("undo", number)) => (HistoryStack::Undo, number),
            Some(("redo", number)) => (HistoryStack::Redo, number),
            _ => return Err(violation(Reason::BadFormat)),
        };
        let canonical = !number.is_empty()
            && number.len() <= 2
            && number.bytes().all(|byte| byte.is_ascii_digit())
            && (number == "0" || !number.starts_with('0'));
        if !canonical {
            return Err(violation(Reason::BadFormat));
        }
        let index: u8 = number.parse().map_err(|_| violation(Reason::BadFormat))?;
        Self::new(stack, index).ok_or(violation(Reason::OutOfRange))
    }

    /// The stack.
    #[must_use]
    pub const fn stack(self) -> HistoryStack {
        self.stack
    }

    /// The position, newest first.
    #[must_use]
    pub const fn index(self) -> u8 {
        self.index
    }
}

impl fmt::Display for HistoryId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let stack = match self.stack {
            HistoryStack::Undo => "undo",
            HistoryStack::Redo => "redo",
        };
        write!(formatter, "{stack}:{}", self.index)
    }
}

impl Serialize for HistoryId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for HistoryId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(|error| reject(error.reason()))
    }
}

/// A count of a history entry, `Int(0…2^31−1)`.
pub type HistoryCount = Int<0, 2_147_483_647>;

/// An identify token, a `Count` ≥ 1.
pub type IdentifyToken = Int<1, MAX_SAFE_INTEGER_I64>;

/// The view a preview or export reads:
/// `draft` is the editing view (the session draft when dirty, else the
/// committed layout).
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    /// The editing view.
    Draft,
    /// The committed layout.
    Committed,
}

/// The literal `true` of a reply member that is always `true` (`removed`,
/// `restored`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct True;

impl Serialize for True {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(true)
    }
}

impl<'de> Deserialize<'de> for True {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if bool::deserialize(deserializer)? {
            Ok(Self)
        } else {
            Err(reject(Reason::BadFormat))
        }
    }
}

/// A key face (at most 144 × 120 in the registry): `DataUri(64 KiB, 512)`.
pub type KeyImage = DataUri<65_536, 512>;
/// A dial or touch-strip segment (200 × 100): `DataUri(96 KiB, 800)`.
pub type DialImage = DataUri<98_304, 800>;
/// An icon preview (72 × 72): `DataUri(24 KiB, 256)`.
pub type IconPreview = DataUri<24_576, 256>;

/// deckd's stores: the stores it owns and reports.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeckStore {
    /// `S/deckd-presentation.json`.
    DeckdPresentation,
    /// `S/deckd-settings.json`.
    DeckdSettings,
    /// `C/deck-state.json`.
    DeckState,
    /// `C/devices/<Id>.toml` (multi-file).
    DeviceSettings,
    /// `D/assets/index.json`.
    AssetIndex,
    /// `K/index.json`.
    CacheIndex,
    /// `C/plugins/settings/<stem>.json`, the stem being the SHA-256 of the
    /// package id (multi-file).
    PluginSettings,
}

impl DeckStore {
    /// Every deckd store.
    pub const ALL: [Self; 7] = [
        Self::DeckdPresentation,
        Self::DeckdSettings,
        Self::DeckState,
        Self::DeviceSettings,
        Self::AssetIndex,
        Self::CacheIndex,
        Self::PluginSettings,
    ];

    /// The `snake_case` token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DeckdPresentation => "deckd_presentation",
            Self::DeckdSettings => "deckd_settings",
            Self::DeckState => "deck_state",
            Self::DeviceSettings => "device_settings",
            Self::AssetIndex => "asset_index",
            Self::CacheIndex => "cache_index",
            Self::PluginSettings => "plugin_settings",
        }
    }

    /// The core store name.
    #[must_use]
    pub const fn name(self) -> StoreName {
        match self {
            Self::DeckdPresentation => StoreName::DeckdPresentation,
            Self::DeckdSettings => StoreName::DeckdSettings,
            Self::DeckState => StoreName::DeckState,
            Self::DeviceSettings => StoreName::DeviceSettings,
            Self::AssetIndex => StoreName::AssetIndex,
            Self::CacheIndex => StoreName::CacheIndex,
            Self::PluginSettings => StoreName::PluginSettings,
        }
    }

    /// The deckd store named `name`, if deckd owns it.
    #[must_use]
    pub fn of(name: StoreName) -> Option<Self> {
        Self::ALL.into_iter().find(|store| store.name() == name)
    }
}
