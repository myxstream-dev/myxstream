//! The shared value types used by configuration and the wire.
//!
//! Each type is a validated newtype: every constructor and `Deserialize`
//! applies exactly the type's grammar, so a value of the type is always
//! in bounds. Config (TOML/JSON) and `myxstream-ipc` share these one
//! definitions.

use std::fmt;

use serde::de::{DeserializeSeed, Error as _, IgnoredAny, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::skin;

/// Why a value is outside its type. `Display` is exactly the matching
/// wire `data.reason` token, so the wire decoder reports the
/// right reason for an error raised here.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ValueFault {
    /// Shorter than the type allows (including empty).
    #[error("too_short")]
    TooShort,
    /// Longer than the type allows.
    #[error("too_long")]
    TooLong,
    /// Breaks the type's grammar.
    #[error("bad_format")]
    BadFormat,
}

fn check_length(text: &str, min: usize, max: usize) -> Result<(), ValueFault> {
    if text.len() < min {
        Err(ValueFault::TooShort)
    } else if text.len() > max {
        Err(ValueFault::TooLong)
    } else {
        Ok(())
    }
}

/// Serialize as a string, deserialize a string through `new`, display as the
/// text.
macro_rules! string_value {
    ($name:ident) => {
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                Self::new(text).map_err(D::Error::custom)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(self.as_str())
            }
        }
    };
}

/// `Id`: ASCII `[A-Za-z0-9_-]{1,128}`, an opaque internal identifier.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Id(String);

impl Id {
    /// The id, if it matches the grammar.
    ///
    /// # Errors
    ///
    /// Returns `TooShort`, `TooLong` or `BadFormat`.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueFault> {
        let text = text.into();
        check_length(&text, 1, 128)?;
        if text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            Ok(Self(text))
        } else {
            Err(ValueFault::BadFormat)
        }
    }

    /// The id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_value!(Id);

/// `AudioId`: `[a-z0-9_]{1,64}` with at least one alphanumeric character.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct AudioId(String);

impl AudioId {
    /// The id, if it matches the grammar.
    ///
    /// # Errors
    ///
    /// Returns `TooShort`, `TooLong` or `BadFormat`.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueFault> {
        let text = text.into();
        check_length(&text, 1, 64)?;
        let charset = text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
        if charset && text.bytes().any(|byte| byte != b'_') {
            Ok(Self(text))
        } else {
            Err(ValueFault::BadFormat)
        }
    }

    /// The id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_value!(AudioId);

/// `PackageId`: `[A-Za-z0-9][A-Za-z0-9._-]{0,254}` without `..`; an
/// external manifest identity, compared case-sensitively.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PackageId(String);

impl PackageId {
    /// The id, if it matches the grammar.
    ///
    /// # Errors
    ///
    /// Returns `TooShort`, `TooLong` or `BadFormat`.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueFault> {
        let text = text.into();
        check_length(&text, 1, 255)?;
        let first_ok = text
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric());
        let rest_ok = text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
        if first_ok && rest_ok && !text.contains("..") {
            Ok(Self(text))
        } else {
            Err(ValueFault::BadFormat)
        }
    }

    /// The id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_value!(PackageId);

/// `Digest`: exactly 64 lowercase hexadecimal SHA-256 characters.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Digest(String);

impl Digest {
    /// The digest, if it is 64 lowercase hex characters.
    ///
    /// # Errors
    ///
    /// Returns `TooShort`, `TooLong` or `BadFormat` (including uppercase).
    pub fn new(text: impl Into<String>) -> Result<Self, ValueFault> {
        let text = text.into();
        check_length(&text, 64, 64)?;
        if text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
        {
            Ok(Self(text))
        } else {
            Err(ValueFault::BadFormat)
        }
    }

    /// The digest of `bytes`.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        use sha2::Digest as _;
        Self(hex::encode(sha2::Sha256::digest(bytes)))
    }

    /// The hex text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_value!(Digest);

const ASSET_PREFIX: &str = "asset:";

/// `Asset`: `asset:` followed by a [`Digest`]; never a filesystem path.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Asset {
    text: String,
}

impl Asset {
    /// The asset reference, if it is `asset:<Digest>`.
    ///
    /// # Errors
    ///
    /// Returns `BadFormat` without the prefix, else the digest's fault.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueFault> {
        let text = text.into();
        let digest = text
            .strip_prefix(ASSET_PREFIX)
            .ok_or(ValueFault::BadFormat)?;
        Digest::new(digest)?;
        Ok(Self { text })
    }

    /// The reference to the blob with `digest`.
    #[must_use]
    pub fn from_digest(digest: &Digest) -> Self {
        Self {
            text: format!("{ASSET_PREFIX}{}", digest.as_str()),
        }
    }

    /// The blob's digest.
    #[must_use]
    pub fn digest(&self) -> &str {
        self.text.strip_prefix(ASSET_PREFIX).unwrap_or_default()
    }

    /// The reference text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

string_value!(Asset);

/// `HexColor`, the store `Color`: `#` and six hex digits; either case is
/// accepted, lowercase is written. The channels are the skin's RGB [`skin::Color`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct HexColor(skin::Color);

impl HexColor {
    /// The colour, if `text` is `#` and six hex digits.
    ///
    /// # Errors
    ///
    /// Returns `BadFormat`.
    pub fn parse(text: &str) -> Result<Self, ValueFault> {
        let hex = text.strip_prefix('#').ok_or(ValueFault::BadFormat)?;
        if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ValueFault::BadFormat);
        }
        let channel = |range: std::ops::Range<usize>| {
            hex.get(range)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                .ok_or(ValueFault::BadFormat)
        };
        Ok(Self(skin::Color::from_channels(
            channel(0..2)?,
            channel(2..4)?,
            channel(4..6)?,
        )))
    }

    /// The colour with these channels.
    #[must_use]
    pub const fn from_skin(rgb: skin::Color) -> Self {
        Self(rgb)
    }

    /// A grey colour whose three channels have the same value.
    #[must_use]
    pub const fn from_grey(channel: u8) -> Self {
        Self(skin::Color::from_channels(channel, channel, channel))
    }

    /// The RGB channels.
    #[must_use]
    pub const fn rgb(self) -> skin::Color {
        self.0
    }
}

impl fmt::Display for HexColor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "#{:02x}{:02x}{:02x}",
            self.0.red, self.0.green, self.0.blue
        )
    }
}

impl Serialize for HexColor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for HexColor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(D::Error::custom)
    }
}

/// One of the twelve deck colour roles, in display order.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DeckColourRole {
    Foreground,
    DimForeground,
    Surface,
    KeyGround,
    DeepGround,
    Red,
    Orange,
    Yellow,
    Green,
    Cyan,
    Blue,
    Magenta,
}

impl DeckColourRole {
    /// Every role in the one canonical order.
    pub const ALL: [Self; 12] = [
        Self::Foreground,
        Self::DimForeground,
        Self::Surface,
        Self::KeyGround,
        Self::DeepGround,
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Cyan,
        Self::Blue,
        Self::Magenta,
    ];

    /// The stored and wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Foreground => "fg_bright",
            Self::DimForeground => "fg_dim",
            Self::Surface => "surface_2",
            Self::KeyGround => "key_ground",
            Self::DeepGround => "bg_deep",
            Self::Red => "red",
            Self::Orange => "orange",
            Self::Yellow => "yellow",
            Self::Green => "green",
            Self::Cyan => "cyan",
            Self::Blue => "blue",
            Self::Magenta => "magenta",
        }
    }

    /// The label used while the edited deck follows the theme.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Foreground => "Foreground",
            Self::DimForeground => "Dim foreground",
            Self::Surface => "Surface",
            Self::KeyGround => "Key ground",
            Self::DeepGround => "Deep ground",
            Self::Red => "Theme Colour 1",
            Self::Orange => "Theme Colour 2",
            Self::Yellow => "Theme Colour 3",
            Self::Green => "Theme Colour 4",
            Self::Cyan => "Theme Colour 5",
            Self::Blue => "Theme Colour 6",
            Self::Magenta => "Theme Colour 7",
        }
    }

    /// The label used with the neutral deck palette.
    #[must_use]
    pub const fn neutral_label(self) -> &'static str {
        match self {
            Self::Red => "Red",
            Self::Orange => "Orange",
            Self::Yellow => "Yellow",
            Self::Green => "Green",
            Self::Cyan => "Cyan",
            Self::Blue => "Blue",
            Self::Magenta => "Magenta",
            role => role.label(),
        }
    }

    /// Parses an exact stored role spelling.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.as_str() == text)
    }
}

impl Serialize for DeckColourRole {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for DeckColourRole {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| D::Error::custom(ValueFault::BadFormat))
    }
}

/// A [`HexColor`], a [`DeckColourRole`], or `""` (follow the theme), for
/// the fields that allow it.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ColorOrTheme {
    /// `""`: follow the theme.
    #[default]
    Theme,
    /// An explicit colour.
    Hex(HexColor),
    /// A role resolved through the deck's effective palette.
    Role(DeckColourRole),
}

impl ColorOrTheme {
    /// `""` or a colour.
    ///
    /// # Errors
    ///
    /// Returns `BadFormat`.
    pub fn parse(text: &str) -> Result<Self, ValueFault> {
        if text.is_empty() {
            Ok(Self::Theme)
        } else {
            HexColor::parse(text).map(Self::Hex)
        }
    }

    /// Read a reply, allowing future members in the role object.
    ///
    /// # Errors
    ///
    /// Returns a decoding error for a missing or malformed colour.
    pub fn deserialize_reply<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ReplyColour::deserialize(deserializer).map(|colour| colour.0)
    }
}

struct ReplyColour(ColorOrTheme);

impl<'de> Deserialize<'de> for ReplyColour {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ColourVisitor;

        impl<'de> Visitor<'de> for ColourVisitor {
            type Value = ReplyColour;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an empty string, #rrggbb, or {\"role\":\"name\"}")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                ColorOrTheme::parse(value)
                    .map(ReplyColour)
                    .map_err(E::custom)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut role = None;
                while let Some(key) = map.next_key::<String>()? {
                    if key == "role" {
                        if role.is_some() {
                            return Err(A::Error::duplicate_field("role"));
                        }
                        role = Some(map.next_value::<DeckColourRole>()?);
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                role.map(|role| ReplyColour(ColorOrTheme::Role(role)))
                    .ok_or_else(|| A::Error::missing_field("role"))
            }
        }

        deserializer.deserialize_any(ColourVisitor)
    }
}

impl Serialize for ColorOrTheme {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Theme => serializer.serialize_str(""),
            Self::Hex(color) => color.serialize(serializer),
            Self::Role(role) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("role", role)?;
                map.end()
            }
        }
    }
}

/// The colour a newly selected face plate draws.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PlateColour {
    Custom(HexColor),
    Role(DeckColourRole),
}

impl From<PlateColour> for ColorOrTheme {
    fn from(value: PlateColour) -> Self {
        match value {
            PlateColour::Custom(colour) => Self::Hex(colour),
            PlateColour::Role(role) => Self::Role(role),
        }
    }
}

impl TryFrom<ColorOrTheme> for PlateColour {
    type Error = ValueFault;

    fn try_from(value: ColorOrTheme) -> Result<Self, Self::Error> {
        match value {
            ColorOrTheme::Theme => Err(ValueFault::BadFormat),
            ColorOrTheme::Hex(colour) => Ok(Self::Custom(colour)),
            ColorOrTheme::Role(role) => Ok(Self::Role(role)),
        }
    }
}

/// Key and dial background, with the original colour forms kept for
/// byte-identical rendering of existing bindings.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FaceBackground {
    /// A state colour, including the empty settings-fallback value.
    Legacy(ColorOrTheme),
    /// Explicit Themed, independent of the settings fallback.
    Themed,
    Plate(PlateColour),
    Transparent,
}

impl Default for FaceBackground {
    fn default() -> Self {
        Self::Legacy(ColorOrTheme::Theme)
    }
}

impl From<ColorOrTheme> for FaceBackground {
    fn from(value: ColorOrTheme) -> Self {
        Self::Legacy(value)
    }
}

impl Serialize for FaceBackground {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Legacy(colour) => colour.serialize(serializer),
            Self::Themed => serializer.serialize_str("themed"),
            Self::Transparent => serializer.serialize_str("transparent"),
            Self::Plate(colour) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("plate", &ColorOrTheme::from(*colour))?;
                map.end()
            }
        }
    }
}

impl FaceBackground {
    /// Read a reply, allowing future members alongside the recognised colour.
    ///
    /// # Errors
    ///
    /// Returns a decoding error for a missing, malformed or ambiguous value.
    pub fn deserialize_reply<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(FaceBackgroundVisitor { reply: true })
    }
}

impl<'de> Deserialize<'de> for FaceBackground {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(FaceBackgroundVisitor { reply: false })
    }
}

struct FaceBackgroundVisitor {
    reply: bool,
}

struct FaceBackgroundMember {
    reply: bool,
}

enum BackgroundField {
    Role,
    Plate,
    Other,
}

impl<'de> DeserializeSeed<'de> for FaceBackgroundMember {
    type Value = BackgroundField;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_identifier(self)
    }
}

impl Visitor<'_> for FaceBackgroundMember {
    type Value = BackgroundField;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("role or plate")
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
        match value {
            "role" => Ok(BackgroundField::Role),
            "plate" => Ok(BackgroundField::Plate),
            _ if self.reply => Ok(BackgroundField::Other),
            _ => Err(E::unknown_field(value, &["role", "plate"])),
        }
    }
}

impl<'de> Visitor<'de> for FaceBackgroundVisitor {
    type Value = FaceBackground;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a key or dial background")
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
        match value {
            "themed" => Ok(FaceBackground::Themed),
            "transparent" => Ok(FaceBackground::Transparent),
            _ => ColorOrTheme::parse(value)
                .map(FaceBackground::from)
                .map_err(E::custom),
        }
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut value = None;
        while let Some(field) = map.next_key_seed(FaceBackgroundMember { reply: self.reply })? {
            let member = match field {
                BackgroundField::Role => {
                    if matches!(value, Some(FaceBackground::Legacy(_))) {
                        return Err(A::Error::duplicate_field("role"));
                    }
                    ColorOrTheme::Role(map.next_value()?).into()
                }
                BackgroundField::Plate => {
                    if matches!(value, Some(FaceBackground::Plate(_))) {
                        return Err(A::Error::duplicate_field("plate"));
                    }
                    let colour = if self.reply {
                        map.next_value::<ReplyColour>()?.0
                    } else {
                        map.next_value::<ColorOrTheme>()?
                    };
                    FaceBackground::Plate(PlateColour::try_from(colour).map_err(A::Error::custom)?)
                }
                BackgroundField::Other => {
                    map.next_value::<IgnoredAny>()?;
                    continue;
                }
            };
            if value.replace(member).is_some() {
                return Err(A::Error::custom(ValueFault::BadFormat));
            }
        }
        value.ok_or_else(|| A::Error::missing_field("role"))
    }
}

impl<'de> Deserialize<'de> for ColorOrTheme {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ColorVisitor;

        impl<'de> Visitor<'de> for ColorVisitor {
            type Value = ColorOrTheme;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an empty string, #rrggbb, or {\"role\":\"name\"}")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                ColorOrTheme::parse(value).map_err(E::custom)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                enum Field {
                    Role,
                }

                impl<'de> Deserialize<'de> for Field {
                    fn deserialize<D: Deserializer<'de>>(
                        deserializer: D,
                    ) -> Result<Self, D::Error> {
                        struct FieldVisitor;

                        impl Visitor<'_> for FieldVisitor {
                            type Value = Field;

                            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                                formatter.write_str("role")
                            }

                            fn visit_str<E: serde::de::Error>(
                                self,
                                value: &str,
                            ) -> Result<Self::Value, E> {
                                match value {
                                    "role" => Ok(Field::Role),
                                    _ => Err(E::unknown_field(value, &["role"])),
                                }
                            }
                        }

                        deserializer.deserialize_identifier(FieldVisitor)
                    }
                }

                let mut role = None;
                while let Some(field) = map.next_key::<Field>()? {
                    match field {
                        Field::Role if role.is_some() => {
                            return Err(A::Error::duplicate_field("role"));
                        }
                        Field::Role => role = Some(map.next_value::<DeckColourRole>()?),
                    }
                }
                role.map(ColorOrTheme::Role)
                    .ok_or_else(|| A::Error::missing_field("role"))
            }
        }

        deserializer.deserialize_any(ColorVisitor)
    }
}

/// Return a safe package-relative path with dot segments removed.
#[must_use]
pub fn normalise_control_resource_path(path: &str) -> Option<std::borrow::Cow<'_, str>> {
    if !(path.len() <= 4096
        && path.split('/').all(|part| !matches!(part, "" | ".."))
        && !path.contains('\\')
        && !path.chars().any(crate::ids::is_forbidden_external)
        && crate::nfc::is_nfc(path))
    {
        return None;
    }
    let parts = || path.split('/').filter(|part| *part != ".");
    if parts().next()?.contains(':') {
        return None;
    }
    if path.split('/').any(|part| part == ".") {
        Some(std::borrow::Cow::Owned(
            parts().collect::<Vec<_>>().join("/"),
        ))
    } else {
        Some(std::borrow::Cow::Borrowed(path))
    }
}

/// Whether a resource path can be admitted to a control.
#[must_use]
pub fn control_resource_path(path: &str) -> bool {
    normalise_control_resource_path(path).is_some()
}
