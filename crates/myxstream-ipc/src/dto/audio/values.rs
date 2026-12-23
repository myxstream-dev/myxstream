//! The audio scalar vocabulary and the small containers the audiod DTOs
//! share.
//!
//! Every bound is part of a type here, so a DTO built from them needs no
//! validator.

use std::fmt;
use std::marker::PhantomData;

use serde::de::{MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use myxstream_core::limits::SEND_LEVEL_MAX;

use crate::codec::reject;
use crate::error::Reason;
use crate::types::{
    AudioId, BoundedVec, ExternalText, Float, FloatRange, Int, Text, ValueError, rules,
};

/// Defines a [`FloatRange`] marker type.
macro_rules! float_range {
    ($(#[$meta:meta])* $name:ident, $min:expr, $max:expr) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub struct $name;

        impl FloatRange for $name {
            const MIN: f64 = $min;
            const MAX: f64 = $max;
        }
    };
}

float_range!(
    /// `0…1`: a fader position or a normalised meter value.
    UnitRange,
    0.0,
    1.0
);
float_range!(
    /// `−1…1`: a signed sample of a `meter.scope` slice.
    SignedUnitRange,
    -1.0,
    1.0
);
float_range!(
    /// `0…1`: a send fader position.
    SendLevelRange,
    0.0,
    SEND_LEVEL_MAX
);
float_range!(
    /// `−2…2`: a relative `control.adjust` step.
    DeltaRange,
    -2.0,
    2.0
);
float_range!(
    /// `0…12` dB: the pre-effects input boost.
    BoostDbRange,
    0.0,
    12.0
);
float_range!(
    /// `−6…0` dBTP: the limiter ceiling.
    CeilingDbtpRange,
    -6.0,
    0.0
);
float_range!(
    /// `1…1000` ms: the limiter release.
    LimiterReleaseMsRange,
    1.0,
    1000.0
);
float_range!(
    /// `−30…−10` LUFS: the loudness target.
    TargetLufsRange,
    -30.0,
    -10.0
);
float_range!(
    /// `−60…0` dBFS: the ducking threshold.
    ThresholdDbfsRange,
    -60.0,
    0.0
);
float_range!(
    /// `0…36` dB: ducking attenuation and its live reduction.
    DuckingDbRange,
    0.0,
    36.0
);
float_range!(
    /// `0…60` dB: effect gain reduction telemetry.
    GainReductionDbRange,
    0.0,
    60.0
);
float_range!(
    /// `−9…9` dB: the loudness controller's normalisation gain.
    NormalizationGainDbRange,
    -9.0,
    9.0
);
float_range!(
    /// `0…2000` ms: a reported playback latency.
    LatencyMsRange,
    0.0,
    2000.0
);
float_range!(
    /// Any finite number `≥ 0`.
    NonNegativeRange,
    0.0,
    f64::MAX
);

/// `Unit`: `Float(0…1)`, a fader position or a device volume.
pub type Unit = Float<UnitRange>;
/// `SendLevel`: `Float(0…1)`, a send fader position.
pub type SendLevel = Float<SendLevelRange>;
/// `Delta`: `Float(−2…2)`, a relative step for `control.adjust`.
pub type Delta = Float<DeltaRange>;
/// `boostDb`: finite `0…12` dB.
pub type BoostDb = Float<BoostDbRange>;
/// `Balance`: `Int(−100…100)`.
pub type Balance = Int<-100, 100>;
/// Lower wire bound for [`Balance`].
pub const BALANCE_MIN: i64 = -100;
/// Upper wire bound for [`Balance`].
pub const BALANCE_MAX: i64 = 100;
/// `DelayMs`: `Int(0…1000)`, an output delay in milliseconds.
pub type DelayMs = Int<0, 1000>;
/// Lower wire bound for [`DelayMs`].
pub const DELAY_MS_MIN: i64 = 0;
/// Upper wire bound for [`DelayMs`].
pub const DELAY_MS_MAX: i64 = 1000;
/// A `mix.alignOutputs` delay: `Int(0…500)` ms.
pub type AlignDelayMs = Int<0, 500>;
/// `ObservedText`: `ExternalText(256)`, at most 256 UTF-8 bytes; a display
/// text `PipeWire` reports. Ingest truncation is the daemon's.
pub type ObservedText = ExternalText<256, 256>;
/// One pinned application identity key: single-line `Text(4096)`.
pub type Pin = Text<4096, { rules::SINGLE_LINE }>;
/// `pins`: at most 4096 [`Pin`]s.
pub type Pins = BoundedVec<Pin, 0, 4096>;
/// The most bytes the encoded `pins` array of a request may take: the
/// entity budget, so a request never carries more pins than a channel can
/// hold.
pub const MAX_REQUEST_PINS_BYTES: usize = 61_440;

/// The `pins` of a `channel.add` or `channel.update` request: [`Pins`] whose
/// compact JSON encoding is at most [`MAX_REQUEST_PINS_BYTES`]; more is
/// `-32602 too_long` at `/pins`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct PinsInput(Pins);

impl PinsInput {
    /// The pins, if their encoding fits the budget.
    ///
    /// # Errors
    ///
    /// Returns a value error when a pin or the array exceeds its bounds.
    pub fn new(pins: Pins) -> Result<Self, ValueError> {
        if encoded_array_len(pins.as_slice()) > MAX_REQUEST_PINS_BYTES {
            return Err(ValueError::new(Reason::TooLong));
        }
        let canonical = pins
            .into_vec()
            .into_iter()
            .map(|pin| normalised_pin(&pin))
            .collect::<Result<Vec<_>, _>>()?;
        if encoded_array_len(&canonical) > MAX_REQUEST_PINS_BYTES {
            return Err(ValueError::new(Reason::TooLong));
        }
        BoundedVec::new(canonical).map(Self)
    }

    /// The pins, trimmed and lower-cased.
    #[must_use]
    pub const fn get(&self) -> &Pins {
        &self.0
    }

    /// The pins, by value.
    #[must_use]
    pub fn into_inner(self) -> Pins {
        self.0
    }
}

impl<'de> Deserialize<'de> for PinsInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let pins = BoundedVec::<InputPin, 0, 4096>::deserialize(deserializer)?;
        let pins = BoundedVec::new(pins.into_vec().into_iter().map(|pin| pin.0).collect())
            .map_err(|error| reject(error.reason()))?;
        Self::new(pins).map_err(|error| reject(error.reason()))
    }
}

// Check each item during decoding so a refusal names its array index.
struct InputPin(Pin);

impl<'de> Deserialize<'de> for InputPin {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let pin = Pin::deserialize(deserializer)?;
        normalised_pin(&pin).map_err(|error| reject(error.reason()))?;
        Ok(Self(pin))
    }
}

fn normalised_pin(pin: &Pin) -> Result<Pin, ValueError> {
    let canonical = normalised_app_key(pin.as_str());
    if canonical.is_empty() {
        return Err(ValueError::new(Reason::TooShort));
    }
    Pin::new(canonical)
}

fn normalised_app_key(text: &str) -> String {
    text.trim().to_lowercase()
}

/// The compact JSON length of a string array, as the encoder writes it.
fn encoded_array_len(items: &[Pin]) -> usize {
    let commas = items.len().saturating_sub(1);
    items
        .iter()
        .map(|item| encoded_string_len(item.as_str()))
        .fold(2_usize.saturating_add(commas), usize::saturating_add)
}

/// The compact JSON length of a string with only the mandatory escapes:
/// `"` and `\` and the short control escapes take 2 bytes,
/// other C0 controls 6 (`\u00XX`), everything else its UTF-8 length.
pub(crate) fn encoded_string_len(text: &str) -> usize {
    text.chars()
        .map(|character| match character {
            '"' | '\\' | '\u{8}' | '\u{c}' | '\n' | '\r' | '\t' => 2,
            '\u{0}'..='\u{1f}' => 6,
            other => other.len_utf8(),
        })
        .fold(2, usize::saturating_add)
}

/// `sourceNode`, `desiredOutput`: `Text(4096)`.
pub type NodeText = Text<4096>;
/// `virtualName`: `Text(4096)`, non-empty after trim (stored trimmed).
pub type VirtualName = Text<4096, { rules::NON_EMPTY | rules::TRIMMED }>;
/// A mixer profile name: `Text(80)`, trimmed, non-empty, single-line.
pub type ProfileName = Text<80, { rules::SINGLE_LINE | rules::NON_EMPTY | rules::TRIMMED }>;
/// `ControlRow.name`: single-line `Text(515)`.
pub type ControlName = Text<515, { rules::SINGLE_LINE }>;

/// `NodeName`: a `PipeWire` `node.name`, `ExternalText(256)`,
/// non-empty, at most 256 UTF-8 bytes. An identifier: never truncated.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct NodeName(ExternalText<256, 256>);

impl NodeName {
    /// The name, if it belongs to the type.
    ///
    /// # Errors
    ///
    /// Returns `too_short`, `too_long` or `bad_format`.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueError> {
        let text = ExternalText::new(text)?;
        if text.as_str().is_empty() {
            return Err(ValueError::new(Reason::TooShort));
        }
        Ok(Self(text))
    }

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

crate::types::string_wire_type!(NodeName);

/// `TargetId`: ASCII `[A-Za-z0-9_-]{1,64}`, an id inside a
/// control target or level source (the stored grammar).
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TargetId(String);

impl TargetId {
    /// The id, if it matches the grammar.
    ///
    /// # Errors
    ///
    /// Returns `too_short`, `too_long` or `bad_format`.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueError> {
        let text = text.into();
        if text.is_empty() {
            return Err(ValueError::new(Reason::TooShort));
        }
        if text.len() > 64 {
            return Err(ValueError::new(Reason::TooLong));
        }
        if !text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(ValueError::new(Reason::BadFormat));
        }
        Ok(Self(text))
    }

    /// The id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

crate::types::string_wire_type!(TargetId);

/// Every `AudioId` (`[a-z0-9_]{1,64}`) is a `TargetId`.
impl From<&AudioId> for TargetId {
    fn from(id: &AudioId) -> Self {
        Self(id.as_str().to_owned())
    }
}

/// `Stream.app`: an application identity key,
/// `ExternalText(256)`, at most 256 UTF-8 bytes, non-empty, lowercase.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct StreamApp(ExternalText<256, 256>);

impl StreamApp {
    /// The key, if it belongs to the type.
    ///
    /// # Errors
    ///
    /// Returns `too_short`, `too_long` or `bad_format` (including a key that
    /// is not lowercase).
    pub fn new(text: impl Into<String>) -> Result<Self, ValueError> {
        let text = ExternalText::new(text)?;
        if text.as_str().is_empty() {
            return Err(ValueError::new(Reason::TooShort));
        }
        if text.as_str().to_lowercase() != text.as_str() {
            return Err(ValueError::new(Reason::BadFormat));
        }
        Ok(Self(text))
    }

    /// The key.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

crate::types::string_wire_type!(StreamApp);

type AppKeyText = Text<512, { rules::SINGLE_LINE | rules::NON_EMPTY | rules::TRIMMED }>;

/// The `app` of `stream.assign`: `Text(512)`,
/// non-empty after trim, normalised (trimmed and lower-cased).
///
/// The key becomes a pin, so it is also single-line (a pin is a single-line
/// `Text(4096)`).
///
/// In a request it is normalised on admission ([`AppKey::normalise`] is what
/// the decoder applies). A reply carries it normalised; a reply value that
/// is not is refused.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct AppKey(AppKeyText);

impl AppKey {
    /// The key, if it is already normalised and belongs to the type.
    ///
    /// # Errors
    ///
    /// Returns `too_short`, `too_long` or `bad_format`.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueError> {
        let text = AppKeyText::new(text)?;
        if text.as_str().to_lowercase() != text.as_str() {
            return Err(ValueError::new(Reason::BadFormat));
        }
        Ok(Self(text))
    }

    /// Trims and lower-cases `text`, then checks the type. The
    /// 512-character bound applies to `text` as received and to
    /// the normalised key, which Unicode lower-casing can lengthen.
    ///
    /// # Errors
    ///
    /// Returns `too_short`, `too_long` or `bad_format`.
    pub fn normalise(text: &str) -> Result<Self, ValueError> {
        if text.chars().nth(512).is_some() {
            return Err(ValueError::new(Reason::TooLong));
        }
        Self::new(normalised_app_key(text))
    }

    /// The key.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

crate::types::string_wire_type!(AppKey);

/// A request `app` that is normalised on admission.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct AppKeyInput(pub AppKey);

impl<'de> Deserialize<'de> for AppKeyInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        AppKey::normalise(&text)
            .map(Self)
            .map_err(|error| reject(error.reason()))
    }
}

/// Trimmed request texts: the shared rule of `types`.
pub use crate::types::Trimmed;

/// A request object that must carry at least one optional member
/// (`channel.update`, `mix.update`, `settings.update` and its groups).
pub trait AnyMember {
    /// Whether at least one counted member is present.
    fn has_any(&self) -> bool;
}

/// A request object with at least one counted member ([`AnyMember`]). An
/// object without one is `-32602 too_few` at the object's own path.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct AtLeastOne<T>(T);

impl<T: AnyMember> AtLeastOne<T> {
    /// The object, if it has at least one counted member.
    ///
    /// # Errors
    ///
    /// Returns `too_few` otherwise.
    pub fn new(value: T) -> Result<Self, ValueError> {
        if value.has_any() {
            Ok(Self(value))
        } else {
            Err(ValueError::new(Reason::TooFew))
        }
    }
}

impl<T> AtLeastOne<T> {
    /// The object.
    #[must_use]
    pub const fn get(&self) -> &T {
        &self.0
    }

    /// The object, by value.
    #[must_use]
    pub fn into_inner(self) -> T {
        self.0
    }
}

impl<'de, T: Deserialize<'de> + AnyMember> Deserialize<'de> for AtLeastOne<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = T::deserialize(deserializer)?;
        Self::new(value).map_err(|error| reject(error.reason()))
    }
}

/// A channel or mix colour. `""` follows the icon or theme
/// default.
#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Swatch {
    /// `""`: the icon or theme default.
    #[default]
    #[serde(rename = "")]
    Default,
    /// `red`.
    Red,
    /// `yellow`.
    Yellow,
    /// `green`.
    Green,
    /// `cyan`.
    Cyan,
    /// `blue`.
    Blue,
    /// `magenta`.
    Magenta,
}

/// An Input Channel icon.
#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ChannelIcon {
    /// `music`.
    Music,
    /// `voice`.
    Voice,
    /// `chat`.
    Chat,
    /// `game`.
    Game,
    /// `system`.
    System,
    /// `browser`.
    Browser,
    /// `media`.
    Media,
    /// `call`.
    Call,
    /// `stream`.
    Stream,
    /// `sfx`.
    Sfx,
    /// `alerts`.
    Alerts,
    /// `general`.
    General,
    /// `letter`: the `channel.add` default.
    #[default]
    Letter,
}

/// An Output Channel icon. `speakers-stereo` keeps its stored spelling.
#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum DeviceIcon {
    /// `speaker`.
    Speaker,
    /// `speakers-stereo`.
    #[serde(rename = "speakers-stereo")]
    SpeakersStereo,
    /// `headphones`.
    Headphones,
    /// `headset`.
    Headset,
    /// `microphone`.
    Microphone,
    /// `earbuds`.
    Earbuds,
    /// `interface`.
    Interface,
    /// `display`.
    Display,
    /// `bluetooth`.
    Bluetooth,
    /// `webcam`.
    Webcam,
    /// `phone`.
    Phone,
    /// `line`.
    Line,
    /// `capture`.
    Capture,
    /// `virtual`.
    Virtual,
    /// `letter`: the `mix.create` default.
    #[default]
    Letter,
}

/// A route's tap point.
#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SendPoint {
    /// Before the channel fader.
    Pre,
    /// After the channel fader.
    #[default]
    Post,
}

/// The loudness controller mode.
#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum LoudnessMode {
    /// No normalisation.
    #[default]
    Off,
    /// Gentle normalisation.
    Gentle,
    /// Strict normalisation.
    Strict,
}

/// A `Float` in range `R` that is exactly its rounding to `PLACES` decimal
/// places (meter values and latency reports).
pub struct Quantised<R: FloatRange, const PLACES: i32>(f64, PhantomData<fn() -> R>);

impl<R: FloatRange, const PLACES: i32> Quantised<R, PLACES> {
    /// `value` rounded to `PLACES` decimals, if the result is in range.
    #[must_use]
    pub fn round(value: f64) -> Option<Self> {
        let scale = 10_f64.powi(PLACES);
        Self::new((value * scale).round() / scale)
    }

    /// The value, if it is in range and already rounded.
    #[must_use]
    pub fn new(value: f64) -> Option<Self> {
        let scale = 10_f64.powi(PLACES);
        let rounded = (value * scale).round() / scale;
        let exact = rounded.to_bits() == value.to_bits();
        Float::<R>::new(value)
            .filter(|_| exact)
            .map(|_| Self(value, PhantomData))
    }

    /// The value.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl<R: FloatRange, const PLACES: i32> Clone for Quantised<R, PLACES> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<R: FloatRange, const PLACES: i32> Copy for Quantised<R, PLACES> {}

impl<R: FloatRange, const PLACES: i32> fmt::Debug for Quantised<R, PLACES> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("Quantised").field(&self.0).finish()
    }
}

impl<R: FloatRange, const PLACES: i32> PartialEq for Quantised<R, PLACES> {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits() || self.0 == other.0
    }
}

impl<R: FloatRange, const PLACES: i32> Serialize for Quantised<R, PLACES> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(self.0)
    }
}

impl<'de, R: FloatRange, const PLACES: i32> Deserialize<'de> for Quantised<R, PLACES> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = f64::deserialize(deserializer)?;
        Self::new(value).ok_or_else(|| reject(Reason::OutOfRange))
    }
}

/// A meter value (`peak`, `rms`, `heldPeak`) of `meter.frame` and
/// `meter.levels`: a `Unit` rounded to 4 decimal places.
pub type MeterValue = Quantised<UnitRange, 4>;
/// A `meter.selected` value: a `Unit` quantised to 0.01.
pub type SelectedValue = Quantised<UnitRange, 2>;
/// A `meter.scope` slice bound: a signed sample `−1…1` rounded to 4 decimal
/// places.
pub type ScopeValue = Quantised<SignedUnitRange, 4>;
/// A `LatencyReport` value: `0…2000` ms with one decimal.
pub type LatencyMs = Quantised<LatencyMsRange, 1>;

/// `Map<K, V>(≤ MAX)`: a JSON object whose keys are `K` and whose
/// values are `V`, in insertion order. Keys are unique (the strict parser
/// already refuses a repeated member name).
#[derive(Clone, Debug, PartialEq)]
pub struct BoundedMap<K, V, const MAX: usize>(Vec<(K, V)>);

impl<K: PartialEq, V, const MAX: usize> BoundedMap<K, V, MAX> {
    /// The entries, if there are at most `MAX` and no key repeats.
    ///
    /// # Errors
    ///
    /// Returns `too_many` or `duplicate`.
    pub fn new(entries: Vec<(K, V)>) -> Result<Self, ValueError> {
        if entries.len() > MAX {
            return Err(ValueError::new(Reason::TooMany));
        }
        let repeated = entries.iter().enumerate().any(|(index, (key, _))| {
            entries
                .iter()
                .take(index)
                .any(|(earlier, _)| earlier == key)
        });
        if repeated {
            return Err(ValueError::new(Reason::Duplicate));
        }
        Ok(Self(entries))
    }
}

impl<K, V, const MAX: usize> BoundedMap<K, V, MAX> {
    /// The entries, in order.
    #[must_use]
    pub fn as_slice(&self) -> &[(K, V)] {
        &self.0
    }

    /// The entries, by value.
    #[must_use]
    pub fn into_vec(self) -> Vec<(K, V)> {
        self.0
    }
}

impl<K: Serialize, V: Serialize, const MAX: usize> Serialize for BoundedMap<K, V, MAX> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

struct MapVisitor<K, V, const MAX: usize>(PhantomData<fn() -> (K, V)>);

impl<'de, K: Deserialize<'de>, V: Deserialize<'de>, const MAX: usize> Visitor<'de>
    for MapVisitor<K, V, MAX>
{
    type Value = Vec<(K, V)>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "an object of at most {MAX} entries")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut entries = Vec::with_capacity(map.size_hint().unwrap_or(0).min(MAX));
        while let Some(key) = map.next_key::<K>()? {
            if entries.len() == MAX {
                return Err(reject(Reason::TooMany));
            }
            let value = map.next_value::<V>()?;
            entries.push((key, value));
        }
        Ok(entries)
    }
}

impl<'de, K: Deserialize<'de>, V: Deserialize<'de>, const MAX: usize> Deserialize<'de>
    for BoundedMap<K, V, MAX>
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer
            .deserialize_map(MapVisitor::<K, V, MAX>(PhantomData))
            .map(Self)
    }
}
