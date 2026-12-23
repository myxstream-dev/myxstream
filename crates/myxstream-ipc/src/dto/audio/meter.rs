//! Meter readings (level, meter and ducking readings) for the realtime
//! topics.
//!
//! Every member is always present; a member that does not apply to the
//! source kind is `null`. Meter values are rounded to 4
//! decimal places (`meter.frame`, `meter.levels`, `meter.scope`) or 2
//! (`meter.selected`).

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::target::{BarSource, LevelSource, SelectableSource, SelectableSourceInput, kinds};
use super::values::{
    DuckingDbRange, GainReductionDbRange, MeterValue, NonNegativeRange, NormalizationGainDbRange,
    ScopeValue, SelectedValue,
};
use crate::codec::reject;
use crate::error::Reason;
use crate::types::{AudioId, BoundedVec, Finite, Float, UniqueVec, ValueError, nullable};

/// `LevelReading` (`meter.levels`): one bar source's levels.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LevelReading {
    /// An `input`, `output`, `device` or `mix` source.
    pub source: BarSource,
    /// Peak (meter value).
    pub peak: MeterValue,
    /// RMS (meter value).
    pub rms: MeterValue,
    /// Peak held 1 s, falling 24 dB/s.
    pub held_peak: MeterValue,
}

/// `SelectedLevel` (`meter.selected`): one selected source, quantised to
/// 0.01.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectedLevel {
    /// An `input`, `output` or `mix` source.
    pub source: SelectableSource,
    /// Peak.
    pub peak: SelectedValue,
    /// RMS.
    pub rms: SelectedValue,
}

/// One `meter.scope` slice: the minimum and the
/// maximum signed sample of one sixtieth of a second, on the wire as the
/// two-element array `[min, max]` with `min ≤ max`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScopeSlice {
    min: ScopeValue,
    max: ScopeValue,
}

impl ScopeSlice {
    /// The slice `[min, max]`.
    ///
    /// # Errors
    ///
    /// Returns `bad_format` when `min` is above `max`.
    pub fn new(min: ScopeValue, max: ScopeValue) -> Result<Self, ValueError> {
        if min.get() <= max.get() {
            Ok(Self { min, max })
        } else {
            Err(ValueError::new(Reason::BadFormat))
        }
    }

    /// The smallest sample.
    #[must_use]
    pub const fn min(self) -> ScopeValue {
        self.min
    }

    /// The largest sample.
    #[must_use]
    pub const fn max(self) -> ScopeValue {
        self.max
    }
}

impl Serialize for ScopeSlice {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (self.min, self.max).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ScopeSlice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (min, max) = <(ScopeValue, ScopeValue)>::deserialize(deserializer)?;
        Self::new(min, max).map_err(|error| reject(error.reason()))
    }
}

/// `ScopeReading` (`meter.scope`): the slices one selected source closed
/// since the connection's previous frame, oldest first (at least 1, at most
/// the newest 6).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeReading {
    /// An `input`, `output` or `mix` source.
    pub source: SelectableSource,
    /// `[min, max]` per slice, in time order.
    pub slices: BoundedVec<ScopeSlice, 1, 6>,
}

/// `LoudnessReading`: the loudness controller's state for an `output`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoudnessReading {
    /// The controller's current gain, dB (−9…9).
    pub normalization_gain_db: Float<NormalizationGainDbRange>,
    /// Momentary loudness, LUFS, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub momentary_lufs: Option<Finite>,
    /// Short-term loudness, LUFS, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub short_term_lufs: Option<Finite>,
    /// Integrated loudness, LUFS, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub integrated_lufs: Option<Finite>,
    /// Loudness range, LU, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub range_lu: Option<Finite>,
    /// True peak as linear amplitude ≥ 0, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub true_peak: Option<Float<NonNegativeRange>>,
}

/// An effect's gain reduction, dB (0…60).
pub type GainReductionDb = Float<GainReductionDbRange>;

/// `MeterReading` (`meter.frame`): one watched source. Level members are
/// `null` for `effect` sources; `gainReductionDb` and `available` are `null`
/// unless the source is `effect`; `loudness` is `null` unless the source is
/// `output`.
#[derive(Clone, Debug, PartialEq)]
pub struct MeterReading {
    source: LevelSource,
    levels: Option<(MeterValue, MeterValue, MeterValue)>,
    loudness: Option<LoudnessReading>,
    effect: Option<(GainReductionDb, bool)>,
}

impl MeterReading {
    /// A level reading of a non-`effect` source; `loudness` only for an
    /// `output` source.
    ///
    /// # Errors
    ///
    /// Returns `bad_format` for an `effect` source, or for loudness on a
    /// source that is not `output`.
    pub fn level(
        source: LevelSource,
        peak: MeterValue,
        rms: MeterValue,
        held_peak: MeterValue,
        loudness: Option<LoudnessReading>,
    ) -> Result<Self, ValueError> {
        Self::check(Self {
            source,
            levels: Some((peak, rms, held_peak)),
            loudness,
            effect: None,
        })
    }

    /// An `effect` source's gain-reduction telemetry.
    ///
    /// # Errors
    ///
    /// Returns `bad_format` when the source is not `effect`.
    pub fn effect(
        source: LevelSource,
        gain_reduction_db: GainReductionDb,
        available: bool,
    ) -> Result<Self, ValueError> {
        Self::check(Self {
            source,
            levels: None,
            loudness: None,
            effect: Some((gain_reduction_db, available)),
        })
    }

    fn check(self) -> Result<Self, ValueError> {
        let is_effect = self.source.is_in(kinds::EFFECT);
        let consistent = self.levels.is_some() != is_effect
            && self.effect.is_some() == is_effect
            && (self.loudness.is_none() || self.source.is_in(kinds::OUTPUT));
        if consistent {
            Ok(self)
        } else {
            Err(ValueError::new(Reason::BadFormat))
        }
    }

    /// The source.
    #[must_use]
    pub const fn source(&self) -> &LevelSource {
        &self.source
    }

    /// `(peak, rms, heldPeak)`, absent for an `effect` source.
    #[must_use]
    pub const fn levels(&self) -> Option<(MeterValue, MeterValue, MeterValue)> {
        self.levels
    }

    /// The loudness reading of an `output` source, if one exists.
    #[must_use]
    pub const fn loudness(&self) -> Option<&LoudnessReading> {
        self.loudness.as_ref()
    }

    /// `(gainReductionDb, available)` of an `effect` source.
    #[must_use]
    pub const fn effect_telemetry(&self) -> Option<(GainReductionDb, bool)> {
        self.effect
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MeterReadingWire {
    source: LevelSource,
    #[serde(deserialize_with = "nullable")]
    peak: Option<MeterValue>,
    #[serde(deserialize_with = "nullable")]
    rms: Option<MeterValue>,
    #[serde(deserialize_with = "nullable")]
    held_peak: Option<MeterValue>,
    #[serde(deserialize_with = "nullable")]
    loudness: Option<LoudnessReading>,
    #[serde(deserialize_with = "nullable")]
    gain_reduction_db: Option<GainReductionDb>,
    #[serde(deserialize_with = "nullable")]
    available: Option<bool>,
}

/// The wire form of a [`MeterReading`], borrowed for encoding.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MeterReadingOut<'a> {
    source: &'a LevelSource,
    peak: Option<MeterValue>,
    rms: Option<MeterValue>,
    held_peak: Option<MeterValue>,
    loudness: Option<&'a LoudnessReading>,
    gain_reduction_db: Option<GainReductionDb>,
    available: Option<bool>,
}

impl Serialize for MeterReading {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        MeterReadingOut {
            source: &self.source,
            peak: self.levels.map(|levels| levels.0),
            rms: self.levels.map(|levels| levels.1),
            held_peak: self.levels.map(|levels| levels.2),
            loudness: self.loudness.as_ref(),
            gain_reduction_db: self.effect.map(|effect| effect.0),
            available: self.effect.map(|effect| effect.1),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for MeterReading {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = MeterReadingWire::deserialize(deserializer)?;
        let levels = match (wire.peak, wire.rms, wire.held_peak) {
            (Some(peak), Some(rms), Some(held)) => Some((peak, rms, held)),
            (None, None, None) => None,
            _ => return Err(reject(Reason::BadFormat)),
        };
        let effect = match (wire.gain_reduction_db, wire.available) {
            (Some(reduction), Some(available)) => Some((reduction, available)),
            (None, None) => None,
            _ => return Err(reject(Reason::BadFormat)),
        };
        Self::check(Self {
            source: wire.source,
            levels,
            loudness: wire.loudness,
            effect,
        })
        .map_err(|error| reject(error.reason()))
    }
}

/// `DuckingReading`: a route's current envelope reduction.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuckingReading {
    /// The route's Input Channel.
    pub channel_id: AudioId,
    /// The route's Output Channel.
    pub mix_id: AudioId,
    /// The envelope's current reduction, dB (0…36).
    pub gain_reduction_db: Float<DuckingDbRange>,
}

crate::dto::audio::method!(
    /// `meter.select`: this connection's level
    /// selection (connection-scoped).
    Select,
    "meter.select",
    SelectParams,
    SelectResult
);

/// `meter.select` params: at most `maxLevelSelection` (64) unique sources of
/// kind `input`, `output` or `mix`; `[]` clears.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SelectParams {
    /// The selection.
    pub sources: UniqueVec<SelectableSourceInput, 0, 64>,
}

/// `meter.select` result: the stored selection.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SelectResult {
    /// The selection, as stored.
    pub sources: BoundedVec<SelectableSource, 0, 64>,
}
