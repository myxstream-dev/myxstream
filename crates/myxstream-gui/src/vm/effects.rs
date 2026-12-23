//! Pure Audio Desk effect-editor projection and mutations.
//!
//! Bounds and defaults are owned by `myxstream-mixer`; this module adds only
//! the labels, units and interaction steps.

use std::collections::BTreeMap;

use myxstream_ipc::dto::audio::effect::EffectKind as WireKind;
use myxstream_mixer::model::{EffectConfig, EffectKind, parameter_specs};
use myxstream_widgets::audio::{GraphKind, GraphValues};

/// Kinds in the order shown by the add select.
pub const KINDS: [EffectKind; 6] = [
    EffectKind::Equalizer,
    EffectKind::HighPass,
    EffectKind::LowPass,
    EffectKind::NoiseGate,
    EffectKind::Compressor,
    EffectKind::DeEsser,
];

/// A complete optimistic insert owned by the screen.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectRow {
    pub id: String,
    pub kind: EffectKind,
    pub enabled: bool,
    pub parameters: BTreeMap<String, f64>,
}

impl EffectRow {
    /// Builds a new insert from the model authority, rather than repeating
    /// defaults in the GUI.
    #[must_use]
    pub fn with_defaults(id: impl Into<String>, kind: EffectKind) -> Self {
        let model = EffectConfig::with_defaults(id, kind);
        Self {
            id: model.id,
            kind: model.kind,
            enabled: model.enabled,
            parameters: model.parameters.into_iter().collect(),
        }
    }

    #[must_use]
    pub fn parameter(&self, name: &str) -> Option<f64> {
        self.parameters.get(name).copied()
    }

    /// The graph projection for this insert, taken directly from the effect
    /// parameter map.
    #[must_use]
    pub fn graph_values(&self) -> GraphValues {
        GraphValues::from_parameters(graph_kind(self.kind), |name| self.parameter(name))
    }

    /// The card header's live one-line parameter summary. It remains visible
    /// while the editor is expanded.
    #[must_use]
    pub fn summary(&self) -> String {
        let value = |name, fallback| self.parameter(name).unwrap_or(fallback);
        match self.kind {
            EffectKind::Equalizer => format!(
                "{} · {} · {} dB",
                value("lowGainDb", 0.0),
                value("midGainDb", 0.0),
                value("highGainDb", 0.0)
            ),
            EffectKind::HighPass | EffectKind::LowPass => format!(
                "{:.0} Hz · {:.0} dB/oct",
                value("frequencyHz", 80.0),
                value("slopeDbOct", 12.0)
            ),
            EffectKind::NoiseGate => format!(
                "Open {:.0} dBFS · Release {:.0} ms",
                value("openThresholdDbfs", -36.0),
                value("releaseMs", 250.0)
            ),
            EffectKind::Compressor => format!(
                "{:.0} dBFS · {:.1}:1",
                value("thresholdDbfs", -18.0),
                value("ratio", 4.0)
            ),
            EffectKind::DeEsser => format!(
                "{:.0} Hz split · {:.0} dBFS",
                value("splitHz", 5_000.0),
                value("thresholdDbfs", -24.0)
            ),
        }
    }
}

/// The shared graph widget's vocabulary for a mixer effect kind.
#[must_use]
pub const fn graph_kind(kind: EffectKind) -> GraphKind {
    match kind {
        EffectKind::Equalizer => GraphKind::Equalizer,
        EffectKind::HighPass => GraphKind::HighPass,
        EffectKind::LowPass => GraphKind::LowPass,
        EffectKind::NoiseGate => GraphKind::NoiseGate,
        EffectKind::Compressor => GraphKind::Compressor,
        EffectKind::DeEsser => GraphKind::DeEsser,
    }
}

#[must_use]
pub fn kind_from_str(value: &str) -> Option<EffectKind> {
    KINDS.into_iter().find(|kind| kind.as_str() == value)
}

/// One generated editor field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FieldSpec {
    pub name: &'static str,
    pub label: &'static str,
    pub unit: &'static str,
    pub minimum: f64,
    pub maximum: f64,
    pub default: f64,
    pub step: f64,
}

/// The label and unit of each parameter.
#[must_use]
pub fn label(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "lowFreqHz" => ("Low frequency", "Hz"),
        "lowGainDb" => ("Low gain", "dB"),
        "lowQ" => ("Low Q", ""),
        "midFreqHz" => ("Mid frequency", "Hz"),
        "midGainDb" => ("Mid gain", "dB"),
        "midQ" => ("Mid Q", ""),
        "highFreqHz" => ("High frequency", "Hz"),
        "highGainDb" => ("High gain", "dB"),
        "highQ" => ("High Q", ""),
        "frequencyHz" => ("Frequency", "Hz"),
        "q" => ("Q", ""),
        "slopeDbOct" => ("Slope", "dB/oct"),
        "splitHz" => ("Split", "Hz"),
        "focusHz" => ("Sibilance focus", "Hz"),
        "openThresholdDbfs" => ("Open threshold", "dBFS"),
        "closeThresholdDbfs" => ("Close threshold", "dBFS"),
        "attackMs" => ("Attack", "ms"),
        "holdMs" => ("Hold", "ms"),
        "releaseMs" => ("Release", "ms"),
        "thresholdDbfs" => ("Threshold", "dBFS"),
        "ratio" => ("Ratio", ":1"),
        "kneeDb" => ("Knee", "dB"),
        "makeupDb" => ("Makeup", "dB"),
        _ => return None,
    })
}

/// The interaction steps. These are deliberately independent of bounds.
#[must_use]
#[expect(
    clippy::match_same_arms,
    reason = "the repeated values preserve the normative per-kind parameter table"
)]
pub fn step(kind: EffectKind, name: &str) -> f64 {
    match (kind, name) {
        (
            EffectKind::Equalizer,
            "bandCount" | "lowType" | "midType" | "highType" | "band4Type" | "band5Type"
            | "band6Type",
        ) => 1.0,
        (EffectKind::Equalizer, name) if ends_with(name, "FreqHz") => 100.0,
        (EffectKind::Equalizer, name) if ends_with(name, "GainDb") => 0.5,
        (EffectKind::Equalizer, name) if ends_with(name, "Q") => 0.1,
        (EffectKind::HighPass | EffectKind::LowPass, "frequencyHz") => 100.0,
        (EffectKind::HighPass | EffectKind::LowPass, "q") => 0.1,
        (EffectKind::HighPass | EffectKind::LowPass, "slopeDbOct") => 6.0,
        (EffectKind::NoiseGate, "openThresholdDbfs" | "closeThresholdDbfs") => 10.0,
        (EffectKind::NoiseGate, "attackMs") => 10.0,
        (EffectKind::NoiseGate, "holdMs" | "releaseMs") => 100.0,
        (EffectKind::Compressor, "thresholdDbfs") => 10.0,
        (EffectKind::Compressor, "ratio" | "kneeDb" | "makeupDb") => 0.5,
        (EffectKind::Compressor, "attackMs") => 10.0,
        (EffectKind::Compressor, "releaseMs") => 100.0,
        (EffectKind::DeEsser, "splitHz" | "focusHz") => 100.0,
        (EffectKind::DeEsser, "thresholdDbfs") => 10.0,
        (EffectKind::DeEsser, "ratio") => 0.5,
        (EffectKind::DeEsser, "attackMs" | "releaseMs") => 10.0,
        _ => 1.0,
    }
}

fn ends_with(value: &str, suffix: &str) -> bool {
    value.ends_with(suffix)
}

/// Every visible number field, in the engine's deterministic order.
///
/// The complete parameter map remains on [`EffectRow`]. Presentation hides
/// parameters that are internal or represented with a specialised control.
#[must_use]
pub fn fields(kind: EffectKind) -> Vec<FieldSpec> {
    parameter_specs(kind)
        .iter()
        .filter_map(|(name, minimum, maximum, default)| {
            if !visible_number_field(kind, name) {
                return None;
            }
            let (label, unit) = label(name)?;
            Some(FieldSpec {
                name,
                label,
                unit,
                minimum: *minimum,
                maximum: *maximum,
                default: *default,
                step: step(kind, name),
            })
        })
        .collect()
}

/// Whether an engine parameter is exposed as a generated number field.
///
/// The three fixed EQ bands are the visible three-band form. Band type and
/// count are owned by the band controls, and optional-band values stay in the
/// model until their band is selected. Filter Q is graph-only and slope uses
/// the segmented selector.
fn visible_number_field(kind: EffectKind, name: &str) -> bool {
    match kind {
        EffectKind::Equalizer => matches!(
            name,
            "lowFreqHz"
                | "lowGainDb"
                | "lowQ"
                | "midFreqHz"
                | "midGainDb"
                | "midQ"
                | "highFreqHz"
                | "highGainDb"
                | "highQ"
        ),
        EffectKind::HighPass | EffectKind::LowPass => matches!(name, "frequencyHz"),
        EffectKind::NoiseGate | EffectKind::Compressor | EffectKind::DeEsser => true,
    }
}

/// Equalizer band-count limits/default from the mixer authority.
#[must_use]
pub fn eq_band_count_spec() -> (f64, f64, f64) {
    parameter_specs(EffectKind::Equalizer)
        .iter()
        .find_map(|(name, minimum, maximum, default)| {
            (*name == "bandCount").then_some((*minimum, *maximum, *default))
        })
        .unwrap_or_default()
}

#[must_use]
pub const fn name(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::Equalizer => "Three-band equalizer",
        EffectKind::HighPass => "High-pass filter",
        EffectKind::LowPass => "Low-pass filter",
        EffectKind::NoiseGate => "Noise gate",
        EffectKind::Compressor => "Compressor",
        EffectKind::DeEsser => "De-esser",
    }
}

#[must_use]
pub const fn chip(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::Equalizer => "EQ",
        EffectKind::HighPass => "HP",
        EffectKind::LowPass => "LP",
        EffectKind::NoiseGate => "Gate",
        EffectKind::Compressor => "Comp",
        EffectKind::DeEsser => "DeEss",
    }
}

#[must_use]
pub const fn to_wire(kind: EffectKind) -> WireKind {
    match kind {
        EffectKind::Equalizer => WireKind::Equalizer,
        EffectKind::HighPass => WireKind::HighPass,
        EffectKind::LowPass => WireKind::LowPass,
        EffectKind::NoiseGate => WireKind::NoiseGate,
        EffectKind::Compressor => WireKind::Compressor,
        EffectKind::DeEsser => WireKind::DeEsser,
    }
}

#[must_use]
pub const fn from_wire(kind: WireKind) -> EffectKind {
    match kind {
        WireKind::Equalizer => EffectKind::Equalizer,
        WireKind::HighPass => EffectKind::HighPass,
        WireKind::LowPass => EffectKind::LowPass,
        WireKind::NoiseGate => EffectKind::NoiseGate,
        WireKind::Compressor => EffectKind::Compressor,
        WireKind::DeEsser => EffectKind::DeEsser,
    }
}

/// Generates the effect id (`kind_1`, `kind_2`, …).
#[must_use]
pub fn new_id(rows: &[EffectRow], kind: EffectKind) -> Option<String> {
    (1..1000)
        .map(|number| format!("{}_{}", kind.as_str(), number))
        .find(|candidate| rows.iter().all(|row| row.id != *candidate))
}

/// The two exact compressor presets.
#[must_use]
pub fn compressor_preset(id: &str) -> Option<BTreeMap<String, f64>> {
    let values = match id {
        "voice_gentle" => [-18.0, 4.0, 6.0, 15.0, 120.0, 0.0],
        "stream_punch" => [-12.0, 6.0, 3.0, 8.0, 80.0, 2.0],
        _ => return None,
    };
    Some(
        [
            "thresholdDbfs",
            "ratio",
            "kneeDb",
            "attackMs",
            "releaseMs",
            "makeupDb",
        ]
        .into_iter()
        .zip(values)
        .map(|(name, value)| (name.to_owned(), value))
        .collect(),
    )
}

/// Changes one parameter only when it belongs to this kind and is in bounds.
pub fn set_parameter(row: &mut EffectRow, name: &str, value: f64) -> bool {
    let Some((_, minimum, maximum, _)) = parameter_specs(row.kind)
        .iter()
        .find(|(candidate, ..)| *candidate == name)
    else {
        return false;
    };
    if !value.is_finite() || value < *minimum || value > *maximum {
        return false;
    }
    let changed = row
        .parameter(name)
        .is_none_or(|old| old.to_bits() != value.to_bits());
    if changed {
        row.parameters.insert(name.to_owned(), value);
    }
    changed
}

/// Resets the complete parameter set from the mixer authority.
pub fn reset(row: &mut EffectRow) {
    let defaults = EffectRow::with_defaults(row.id.as_str(), row.kind);
    row.parameters = defaults.parameters;
}

/// Removes optional EQ band `selected` (zero based), shifting higher bands
/// down and resetting the vacated last band.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "bandCount is mixer-bounded to the small integral range 3..=6"
)]
pub fn remove_eq_band(row: &mut EffectRow, selected: usize) -> bool {
    if row.kind != EffectKind::Equalizer {
        return false;
    }
    let (minimum, _, default) = eq_band_count_spec();
    let count = row.parameter("bandCount").unwrap_or(default).round() as usize;
    if !((minimum.round() as usize)..count).contains(&selected) {
        return false;
    }
    for band in selected..count.saturating_sub(1) {
        for suffix in ["FreqHz", "GainDb", "Q", "Type"] {
            let destination = format!("band{}{suffix}", band + 1);
            let source = format!("band{}{suffix}", band + 2);
            if let Some(value) = row.parameter(&source) {
                row.parameters.insert(destination, value);
            }
        }
    }
    let removed = format!("band{count}");
    for (name, _, _, default) in parameter_specs(EffectKind::Equalizer) {
        if name.starts_with(&removed) {
            row.parameters.insert((*name).to_owned(), *default);
        }
    }
    row.parameters
        .insert("bandCount".to_owned(), (count - 1) as f64);
    true
}

#[cfg(test)]
mod tests;
