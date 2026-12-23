//! Exact SPA-JSON rendering for allow-listed Input Channel effects.

use std::fmt::Write as _;

use indexmap::IndexMap;

use crate::Error;
use crate::gain::db_to_linear;
use crate::model::{EffectConfig, EffectKind};
use crate::spa;

const EQ_LABELS: [&str; 5] = [
    "bq_lowshelf",
    "bq_peaking",
    "bq_highshelf",
    "bq_highpass",
    "bq_lowpass",
];
/// Per EQ band, in band order: its node-name part and its four parameter
/// names, so a lookup builds no name.
const EQ_BANDS: [EqBand; 6] = [
    EqBand::new("low", "lowFreqHz", "lowQ", "lowType", "lowGainDb"),
    EqBand::new("mid", "midFreqHz", "midQ", "midType", "midGainDb"),
    EqBand::new("high", "highFreqHz", "highQ", "highType", "highGainDb"),
    EqBand::new("band4", "band4FreqHz", "band4Q", "band4Type", "band4GainDb"),
    EqBand::new("band5", "band5FreqHz", "band5Q", "band5Type", "band5GainDb"),
    EqBand::new("band6", "band6FreqHz", "band6Q", "band6Type", "band6GainDb"),
];

struct EqBand {
    name: &'static str,
    frequency: &'static str,
    q: &'static str,
    kind: &'static str,
    gain: &'static str,
}

impl EqBand {
    const fn new(
        name: &'static str,
        frequency: &'static str,
        q: &'static str,
        kind: &'static str,
        gain: &'static str,
    ) -> Self {
        Self {
            name,
            frequency,
            q,
            kind,
            gain,
        }
    }
}

/// Render one filter.graph body byte-for-byte for the external `PipeWire` contract.
///
/// # Errors
/// Returns an error when an effect record is invalid or incomplete.
pub fn render_graph(effects: &[EffectConfig], boost_db: f64) -> Result<String, Error> {
    for effect in effects {
        effect.validate()?;
    }
    let boost = db_to_linear(boost_db);
    if effects.is_empty() {
        return Ok(format!(
            "        nodes = [\n          {{ type = builtin name = input_boost label = linear\n             control = {{ \"Mult\" = {} \"Add\" = 0.0 }} }}\n        ]\n        inputs = [ \"input_boost:In\" ]\n        outputs = [ \"input_boost:Out\" ]\n",
            spa::float(boost)
        ));
    }

    let (nodes, links, output) = mono_parts(effects, boost)?;
    Ok(format!(
        "        nodes = [\n          {}\n        ]\n        links = [\n          {}\n        ]\n        inputs = [ \"input_boost:In\" ]\n        outputs = [ \"{output}\" ]\n",
        nodes.join("\n          "),
        links.join("\n          ")
    ))
}

/// The nodes, links and final output port of the non-empty mono graph.
fn mono_parts(
    effects: &[EffectConfig],
    boost: f64,
) -> Result<(Vec<String>, Vec<String>, String), Error> {
    let mut nodes = vec![node(
        "input_boost",
        "linear",
        &[("Mult", boost), ("Add", 0.0)],
        "builtin",
    )];
    let mut links = vec![link("input_boost:Out", "fx0_input:In")];
    let mut previous_output: Option<String> = None;
    for (index, effect) in effects.iter().enumerate() {
        let prefix = format!("fx{index}");
        let input_name = format!("{prefix}_input");
        let bypass_name = format!("{prefix}_bypass");
        nodes.push(node(&input_name, "copy", &[], "builtin"));
        if let Some(previous) = &previous_output {
            links.push(link(previous, &format!("{input_name}:In")));
        }
        let wet_output = match effect.kind {
            EffectKind::Equalizer => {
                render_equalizer(&prefix, &input_name, effect, &mut nodes, &mut links)?
            }
            EffectKind::HighPass | EffectKind::LowPass => {
                render_filter(&prefix, &input_name, effect, &mut nodes, &mut links)?
            }
            EffectKind::NoiseGate => {
                render_gate(&prefix, &input_name, effect, &mut nodes, &mut links)?
            }
            EffectKind::Compressor => {
                render_compressor(&prefix, &input_name, effect, &mut nodes, &mut links)?
            }
            EffectKind::DeEsser => {
                render_deesser(&prefix, &input_name, effect, &mut nodes, &mut links)?
            }
        };
        let wet = if effect.enabled { 1.0 } else { 0.0 };
        let dry = if effect.enabled { 0.0 } else { 1.0 };
        let controls = [
            ("Gain 1", wet),
            ("Gain 2", dry),
            ("Gain 3", 0.0),
            ("Gain 4", 0.0),
            ("Gain 5", 0.0),
            ("Gain 6", 0.0),
            ("Gain 7", 0.0),
            ("Gain 8", 0.0),
        ];
        nodes.push(node(&bypass_name, "mixer", &controls, "builtin"));
        links.push(link(&wet_output, &format!("{bypass_name}:In 1")));
        links.push(link(
            &format!("{input_name}:Out"),
            &format!("{bypass_name}:In 2"),
        ));
        previous_output = Some(format!("{bypass_name}:Out"));
    }
    Ok((nodes, links, previous_output.unwrap_or_default()))
}

/// Hot-settable controls for one expanded effect slot.
///
/// # Errors
/// Returns an error when the effect record is invalid or incomplete.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    reason = "validated effect enum parameters are exact small integral float values"
)]
fn pipewire_controls(index: usize, effect: &EffectConfig) -> Result<IndexMap<String, f64>, Error> {
    effect.validate()?;
    let prefix = format!("fx{index}");
    let p = &effect.parameters;
    let mut values = IndexMap::new();
    match effect.kind {
        EffectKind::Equalizer => {
            for band in EQ_BANDS.iter().take(param(p, "bandCount")? as usize) {
                let name = band.name;
                values.insert(format!("{prefix}_{name}:Freq"), param(p, band.frequency)?);
                values.insert(format!("{prefix}_{name}:Q"), param(p, band.q)?);
                if param(p, band.kind)? < 3.0 {
                    values.insert(format!("{prefix}_{name}:Gain"), param(p, band.gain)?);
                }
            }
        }
        EffectKind::HighPass | EffectKind::LowPass => {
            let frequency = param(p, "frequencyHz")?;
            let slope = param(p, "slopeDbOct")?;
            for (suffix, value) in [
                ("pole6:Cutoff Frequency (Hz)", frequency),
                ("pole12:Freq", frequency),
                ("pole12:Q", param(p, "q")?),
                ("pole24a:Freq", frequency),
                ("pole24b:Freq", frequency),
                ("slope:Gain 1", f64::from(slope == 6.0)),
                ("slope:Gain 2", f64::from(slope == 12.0)),
                ("slope:Gain 3", f64::from(slope == 24.0)),
            ] {
                values.insert(format!("{prefix}_{suffix}"), value);
            }
        }
        EffectKind::NoiseGate => {
            for (name, value) in [
                (
                    "Open Threshold",
                    db_to_linear(param(p, "openThresholdDbfs")?),
                ),
                (
                    "Close Threshold",
                    db_to_linear(param(p, "closeThresholdDbfs")?),
                ),
                ("Attack (s)", param(p, "attackMs")? / 1000.0),
                ("Hold (s)", param(p, "holdMs")? / 1000.0),
                ("Release (s)", param(p, "releaseMs")? / 1000.0),
            ] {
                values.insert(format!("{prefix}_gate:{name}"), value);
            }
        }
        EffectKind::Compressor => {
            for (name, value) in [
                ("al", db_to_linear(param(p, "thresholdDbfs")?)),
                ("cr", param(p, "ratio")?),
                ("kn", lsp_knee(param(p, "kneeDb")?)),
                ("at", param(p, "attackMs")?),
                ("rt", param(p, "releaseMs")?),
                ("mk", db_to_linear(param(p, "makeupDb")?)),
            ] {
                values.insert(format!("{prefix}_compressor:{name}"), value);
            }
        }
        EffectKind::DeEsser => {
            for (name, value) in [
                ("split", param(p, "splitHz")?),
                ("pk1_f", param(p, "focusHz")?),
                ("thresh", db_to_linear(param(p, "thresholdDbfs")?)),
                ("ratio", param(p, "ratio")?),
                ("att", param(p, "attackMs")?),
                ("rel", param(p, "releaseMs")?),
            ] {
                values.insert(format!("{prefix}_deesser:{name}"), value);
            }
        }
    }
    values.insert(
        format!("{prefix}_bypass:Gain 1"),
        if effect.enabled { 1.0 } else { 0.0 },
    );
    values.insert(
        format!("{prefix}_bypass:Gain 2"),
        if effect.enabled { 0.0 } else { 1.0 },
    );
    Ok(values)
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "validated EQ band count and type parameters are exact small integral float values"
)]
fn render_equalizer(
    prefix: &str,
    input: &str,
    effect: &EffectConfig,
    nodes: &mut Vec<String>,
    links: &mut Vec<String>,
) -> Result<String, Error> {
    let mut previous = format!("{input}:Out");
    for band in EQ_BANDS
        .iter()
        .take(param(&effect.parameters, "bandCount")? as usize)
    {
        let name = format!("{prefix}_{}", band.name);
        let kind = param(&effect.parameters, band.kind)? as usize;
        let mut controls = vec![
            ("Freq", param(&effect.parameters, band.frequency)?),
            ("Q", param(&effect.parameters, band.q)?),
        ];
        if kind < 3 {
            controls.push(("Gain", param(&effect.parameters, band.gain)?));
        }
        nodes.push(node(
            &name,
            EQ_LABELS.get(kind).copied().unwrap_or("bq_peaking"),
            &controls,
            "builtin",
        ));
        links.push(link(&previous, &format!("{name}:In")));
        previous = format!("{name}:Out");
    }
    Ok(previous)
}

#[expect(
    clippy::float_cmp,
    reason = "validated filter slope is one of the exact discrete values 6, 12, or 24"
)]
fn render_filter(
    prefix: &str,
    input: &str,
    effect: &EffectConfig,
    nodes: &mut Vec<String>,
    links: &mut Vec<String>,
) -> Result<String, Error> {
    let high = effect.kind == EffectKind::HighPass;
    let label = if high { "bq_highpass" } else { "bq_lowpass" };
    let pole = if high { "hpf" } else { "lpf" };
    let frequency = param(&effect.parameters, "frequencyHz")?;
    let slope = param(&effect.parameters, "slopeDbOct")?;
    nodes.push(format!("{{ type = ladspa name = {prefix}_pole6 plugin = cmt label = {pole} control = {{ \"Cutoff Frequency (Hz)\" = {} }} }}", spa::float(frequency)));
    nodes.push(node(
        &format!("{prefix}_pole12"),
        label,
        &[("Freq", frequency), ("Q", param(&effect.parameters, "q")?)],
        "builtin",
    ));
    nodes.push(node(
        &format!("{prefix}_pole24a"),
        label,
        &[("Freq", frequency), ("Q", 0.541_196_1)],
        "builtin",
    ));
    nodes.push(node(
        &format!("{prefix}_pole24b"),
        label,
        &[("Freq", frequency), ("Q", 1.306_563)],
        "builtin",
    ));
    let controls = [
        ("Gain 1", f64::from(slope == 6.0)),
        ("Gain 2", f64::from(slope == 12.0)),
        ("Gain 3", f64::from(slope == 24.0)),
        ("Gain 4", 0.0),
        ("Gain 5", 0.0),
        ("Gain 6", 0.0),
        ("Gain 7", 0.0),
        ("Gain 8", 0.0),
    ];
    nodes.push(node(
        &format!("{prefix}_slope"),
        "mixer",
        &controls,
        "builtin",
    ));
    for port in [
        format!("{prefix}_pole6:Input"),
        format!("{prefix}_pole12:In"),
        format!("{prefix}_pole24a:In"),
    ] {
        links.push(link(&format!("{input}:Out"), &port));
    }
    links.push(link(
        &format!("{prefix}_pole6:Output"),
        &format!("{prefix}_slope:In 1"),
    ));
    links.push(link(
        &format!("{prefix}_pole12:Out"),
        &format!("{prefix}_slope:In 2"),
    ));
    links.push(link(
        &format!("{prefix}_pole24a:Out"),
        &format!("{prefix}_pole24b:In"),
    ));
    links.push(link(
        &format!("{prefix}_pole24b:Out"),
        &format!("{prefix}_slope:In 3"),
    ));
    Ok(format!("{prefix}_slope:Out"))
}

fn render_gate(
    prefix: &str,
    input: &str,
    effect: &EffectConfig,
    nodes: &mut Vec<String>,
    links: &mut Vec<String>,
) -> Result<String, Error> {
    let p = &effect.parameters;
    nodes.push(node(
        &format!("{prefix}_detector"),
        "ebur128",
        &[],
        "ebur128",
    ));
    nodes.push(node(
        &format!("{prefix}_gate"),
        "noisegate",
        &[
            (
                "Open Threshold",
                db_to_linear(param(p, "openThresholdDbfs")?),
            ),
            (
                "Close Threshold",
                db_to_linear(param(p, "closeThresholdDbfs")?),
            ),
            ("Attack (s)", param(p, "attackMs")? / 1000.0),
            ("Hold (s)", param(p, "holdMs")? / 1000.0),
            ("Release (s)", param(p, "releaseMs")? / 1000.0),
        ],
        "builtin",
    ));
    links.push(link(
        &format!("{input}:Out"),
        &format!("{prefix}_detector:In FL"),
    ));
    links.push(link(
        &format!("{prefix}_detector:Out FL"),
        &format!("{prefix}_gate:In"),
    ));
    links.push(link(
        &format!("{prefix}_detector:Peak"),
        &format!("{prefix}_gate:Level"),
    ));
    Ok(format!("{prefix}_gate:Out"))
}

fn render_compressor(
    prefix: &str,
    input: &str,
    effect: &EffectConfig,
    nodes: &mut Vec<String>,
    links: &mut Vec<String>,
) -> Result<String, Error> {
    let p = &effect.parameters;
    nodes.push(format!("{{ type = lv2 name = {prefix}_compressor plugin = \"http://lsp-plug.in/plugins/lv2/compressor_mono\" control = {{ \"enabled\" = 1.0 \"al\" = {} \"cr\" = {} \"kn\" = {} \"at\" = {} \"rt\" = {} \"mk\" = {} }} }}",spa::float(db_to_linear(param(p,"thresholdDbfs")?)),spa::float(param(p,"ratio")?),spa::float(lsp_knee(param(p,"kneeDb")?)),spa::float(param(p,"attackMs")?),spa::float(param(p,"releaseMs")?),spa::float(db_to_linear(param(p,"makeupDb")?))));
    links.push(link(
        &format!("{input}:Out"),
        &format!("{prefix}_compressor:in"),
    ));
    Ok(format!("{prefix}_compressor:out"))
}

fn render_deesser(
    prefix: &str,
    input: &str,
    effect: &EffectConfig,
    nodes: &mut Vec<String>,
    links: &mut Vec<String>,
) -> Result<String, Error> {
    let p = &effect.parameters;
    nodes.push(format!("{{ type = lv2 name = {prefix}_deesser plugin = \"http://lsp-plug.in/plugins/lv2/deesser_mono\" control = {{ \"enabled\" = 1.0 \"xsplit\" = 2.0 \"slope\" = 1.0 \"sct\" = 0.0 \"pk1_on\" = 1.0 \"split\" = {} \"pk1_f\" = {} \"thresh\" = {} \"ratio\" = {} \"att\" = {} \"rel\" = {} }} }}",spa::float(param(p,"splitHz")?),spa::float(param(p,"focusHz")?),spa::float(db_to_linear(param(p,"thresholdDbfs")?)),spa::float(param(p,"ratio")?),spa::float(param(p,"attackMs")?),spa::float(param(p,"releaseMs")?)));
    links.push(link(
        &format!("{input}:Out"),
        &format!("{prefix}_deesser:in"),
    ));
    Ok(format!("{prefix}_deesser:out"))
}

fn node(name: &str, label: &str, controls: &[(&str, f64)], node_type: &str) -> String {
    let mut output = format!("{{ type = {node_type} name = {name} label = {label}");
    if !controls.is_empty() {
        output.push_str(" control = { ");
        for (index, (key, value)) in controls.iter().enumerate() {
            if index > 0 {
                output.push(' ');
            }
            let _ = write!(output, "\"{key}\" = {}", spa::float(*value));
        }
        output.push_str(" }");
    }
    output.push_str(" }");
    output
}
fn link(output: &str, input: &str) -> String {
    format!("{{ output = \"{output}\" input = \"{input}\" }}")
}
fn param(parameters: &IndexMap<String, f64>, name: &str) -> Result<f64, Error> {
    parameters.get(name).copied().ok_or_else(|| Error::Invalid {
        field: "effect parameters",
        message: format!("missing {name}"),
    })
}
fn lsp_knee(value: f64) -> f64 {
    db_to_linear(-value).max(0.0631)
}

/// Effect slots that expose LSP gain-reduction telemetry.
#[must_use]
pub fn telemetry_effect_indices(effects: &[EffectConfig]) -> Vec<usize> {
    effects
        .iter()
        .enumerate()
        .filter_map(|(index, effect)| {
            matches!(effect.kind, EffectKind::Compressor | EffectKind::DeEsser).then_some(index)
        })
        .collect()
}

/// The channel positions of a telemetry layout, in `GStreamer`'s canonical
/// bit order.
const TELEMETRY_POSITIONS: [&str; 18] = [
    "FL", "FR", "FC", "LFE", "RL", "RR", "FLC", "FRC", "RC", "LFE2", "SL", "SR", "TFL", "TFR",
    "TFC", "TC", "TRL", "TRR",
];

/// The `audio.position` of `myxstream_pre_<ch>`: `FL FR` with
/// no telemetry slot, `FL FR RL RR` with one, else the first `2 + 2k` of
/// [`TELEMETRY_POSITIONS`].
#[must_use]
pub fn telemetry_positions(effects: &[EffectConfig]) -> Vec<&'static str> {
    match telemetry_effect_indices(effects).len() {
        0 => vec!["FL", "FR"],
        1 => vec!["FL", "FR", "RL", "RR"],
        count => TELEMETRY_POSITIONS
            .iter()
            .take(count.saturating_mul(2).saturating_add(2))
            .copied()
            .collect(),
    }
}

/// Prefix every graph node name (`input_boost` or `fx<i>_<word>`) in `text`
/// with `<side>_`, exactly as the substitution `\b(input_boost|fx\d+_\w+)\b`
/// would over the trusted text [`render_graph`] emits.
fn stereo_side(text: &str, side: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    // Whether the character before `rest` is a word character (`\b`).
    let mut after_word = false;
    while let Some(next) = rest.chars().next() {
        if let Some(length) = (!after_word).then(|| name_length(rest)).flatten()
            && let (Some(name), Some(tail)) = (rest.get(..length), rest.get(length..))
        {
            out.push_str(side);
            out.push('_');
            out.push_str(name);
            rest = tail;
            after_word = true;
            continue;
        }
        out.push(next);
        rest = rest.get(next.len_utf8()..).unwrap_or_default();
        after_word = next.is_alphanumeric() || next == '_';
    }
    out
}

/// A `\w` byte for the ASCII names this module emits.
fn word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The length of a graph node name at the start of `text`, if one starts there.
fn name_length(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let run = bytes.iter().take_while(|byte| word(**byte)).count();
    // `\b` after the name: the next character must not be a word character.
    let ends = text
        .get(run..)
        .and_then(|tail| tail.chars().next())
        .is_none_or(|next| !(next.is_alphanumeric() || next == '_'));
    if !ends {
        return None;
    }
    if text.starts_with("input_boost") && run == "input_boost".len() {
        return Some(run);
    }
    let digits = bytes.get(2..).map_or(0, |tail| {
        tail.iter().take_while(|b| b.is_ascii_digit()).count()
    });
    let after = 2 + digits;
    (text.starts_with("fx") && digits > 0 && bytes.get(after) == Some(&b'_') && run > after + 1)
        .then_some(run)
}

/// The telemetry graph: the complete mono chain twice (`left_`,
/// `right_`), then per compressor or de-esser slot and side a DC source and
/// an encoder fed by the processor's `rlm` port, whose outputs follow the two
/// acoustic outputs.
///
/// # Errors
/// Returns an error when an effect record is invalid, or when no effect
/// carries telemetry.
pub fn render_telemetry_graph(effects: &[EffectConfig], boost_db: f64) -> Result<String, Error> {
    for effect in effects {
        effect.validate()?;
    }
    let indices = telemetry_effect_indices(effects);
    if indices.is_empty() {
        return Err(Error::Invalid {
            field: "effects",
            message: String::from("telemetry graph needs a compressor or de-esser"),
        });
    }
    let (mono_nodes, mono_links, output) = mono_parts(effects, db_to_linear(boost_db))?;
    let mono_nodes = mono_nodes.join("\n          ");
    let mono_links = mono_links.join("\n          ");
    let sides = ["left", "right"];
    let mut nodes: Vec<String> = sides
        .iter()
        .map(|side| stereo_side(&mono_nodes, side))
        .collect();
    let mut links: Vec<String> = sides
        .iter()
        .map(|side| stereo_side(&mono_links, side))
        .collect();
    let inputs: Vec<String> = sides
        .iter()
        .map(|side| stereo_side("\"input_boost:In\"", side))
        .collect();
    let mut outputs: Vec<String> = sides
        .iter()
        .map(|side| stereo_side(&format!("\"{output}\""), side))
        .collect();
    for index in indices {
        let kind = match effects.get(index).map(|effect| effect.kind) {
            Some(EffectKind::DeEsser) => "deesser",
            _ => "compressor",
        };
        for side in sides {
            let dc = format!("notify_dc_{index}_{side}");
            let encoder = format!("notify_encode_{index}_{side}");
            nodes.push(node(
                &dc,
                "sine",
                &[("Freq", 0.0), ("Ampl", 0.0), ("Offset", 1.0)],
                "builtin",
            ));
            nodes.push(node(
                &encoder,
                "linear",
                &[("Mult", 1.0), ("Add", 0.0)],
                "builtin",
            ));
            links.push(link(&format!("{dc}:Out"), &format!("{encoder}:In")));
            links.push(link(
                &format!("{side}_fx{index}_{kind}:rlm"),
                &format!("{encoder}:Mult"),
            ));
            outputs.push(format!("\"{encoder}:Out\""));
        }
    }
    Ok(format!(
        "        nodes = [\n          {}\n        ]\n        links = [\n          {}\n        ]\n        inputs = [ {} ]\n        outputs = [ {} ]\n",
        nodes.join("\n          "),
        links.join("\n          "),
        inputs.join(" "),
        outputs.join(" ")
    ))
}

/// The live-control set of one Input Channel:
/// `input_boost:Mult` then every effect's controls, merged in order (a later
/// key overwrites an earlier one in place). In the telemetry variant
/// every key is doubled per item, in this order:
/// `left_input_boost:Mult`, `right_input_boost:Mult`, then for each effect
/// in turn its `left_` keys followed by its `right_` keys. Do not regroup
/// them into all `left_` keys then all `right_` keys.
///
/// # Errors
/// Returns an error when an effect record is invalid or incomplete.
pub fn channel_controls(
    effects: &[EffectConfig],
    boost_db: f64,
) -> Result<IndexMap<String, f64>, Error> {
    let boost = db_to_linear(boost_db);
    let telemetry = !telemetry_effect_indices(effects).is_empty();
    let mut controls = IndexMap::new();
    if telemetry {
        controls.insert(String::from("left_input_boost:Mult"), boost);
        controls.insert(String::from("right_input_boost:Mult"), boost);
    } else {
        controls.insert(String::from("input_boost:Mult"), boost);
    }
    for (index, effect) in effects.iter().enumerate() {
        let values = pipewire_controls(index, effect)?;
        if telemetry {
            for side in ["left", "right"] {
                for (key, value) in &values {
                    controls.insert(format!("{side}_{key}"), *value);
                }
            }
        } else {
            controls.extend(values);
        }
    }
    Ok(controls)
}

#[cfg(test)]
mod render_oracle;

#[cfg(test)]
mod channel_controls_tests;
