//! `channel effects …`.

use myxstream_ipc::dto::audio::effect::{self, EffectChain, EffectKind};
use serde_json::{Map, Value, json};

use super::{arg, on, rendered, wire};
use crate::arguments::Parsed;
use crate::connect::Link;
use crate::errors::CliError;
use crate::local::slug::effect_base;
use crate::output::Rendered;

/// The effect parameter flags in help order: (`dest`,
/// parameter name). The flag is `--` plus the dest with `-` for `_`.
const PARAMETER_FLAGS: [(&str, &str); 16] = [
    ("low_frequency", "lowFreqHz"),
    ("low_gain", "lowGainDb"),
    ("low_q", "lowQ"),
    ("mid_frequency", "midFreqHz"),
    ("mid_gain", "midGainDb"),
    ("mid_q", "midQ"),
    ("high_frequency", "highFreqHz"),
    ("high_gain", "highGainDb"),
    ("high_q", "highQ"),
    ("frequency", "frequencyHz"),
    ("q", "q"),
    ("open_threshold", "openThresholdDbfs"),
    ("close_threshold", "closeThresholdDbfs"),
    ("attack", "attackMs"),
    ("hold", "holdMs"),
    ("release", "releaseMs"),
];

/// `channel effects list`: `effect.list {}` without a channel,
/// `effect.list {channelId}` with one. SILENT: rendered only for `--json`.
pub(super) async fn list(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let params = match parsed.str("channel") {
        Some(channel) => json!({ "channelId": channel }),
        None => json!({}),
    };
    rendered(&wire::send::<effect::List>(link, params).await?)
}

/// `channel effects reorder`: `effect.reorder {channelId, effectIds}`
/// alone, the ids in command-line order.
pub(super) async fn reorder(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let params = json!({
        "channelId": arg(parsed, "channel")?,
        "effectIds": parsed.strs("effect_ids"),
    });
    rendered(&wire::send::<effect::Reorder>(link, params).await?)
}

/// `channel effects add|set|bypass|enable|remove`: `effect.list
/// {channelId}`, the local edit of the chain, then `effect.setChain
/// {channelId, effects, expectedRevision}` with the `effectsRevision` read
/// and returns a conflict if the effects changed concurrently.
pub(super) async fn edit(parsed: &Parsed, op: &str, link: &Link) -> Result<Rendered, CliError> {
    let channel = arg(parsed, "channel")?;
    let listed = wire::send::<effect::List>(link, json!({ "channelId": channel })).await?;
    // The daemon refuses an unknown channel as not found. A successful
    // `effect.list` must return exactly one chain for the requested channel.
    // Any other reply shape is invalid.
    let chain = match listed.chains.as_slice() {
        [chain] if chain.channel_id.as_str() == channel => chain,
        _ => return Err(wire::invalid_reply()),
    };
    let effects = match op {
        "add" => add(parsed, chain)?,
        _ => change(parsed, op, chain)?,
    };
    let params = json!({
        "channelId": channel,
        "effects": effects,
        "expectedRevision": chain.effects_revision,
    });
    rendered(&wire::send::<effect::SetChain>(link, params).await?)
}

/// The chain's effects as received (`Effect` objects).
fn current(chain: &EffectChain) -> Result<Vec<Value>, CliError> {
    chain
        .effects
        .as_slice()
        .iter()
        .map(|effect| {
            serde_json::to_value(effect)
                .map_err(|error| CliError::Internal(format!("could not copy an effect: {error}")))
        })
        .collect()
}

/// `add`: the first free id from `sanitise_id(--id or kind)`, the kind's
/// defaults in table order overwritten by the flags, appended enabled.
fn add(parsed: &Parsed, chain: &EffectChain) -> Result<Vec<Value>, CliError> {
    let kind_name = arg(parsed, "kind")?;
    let kind = kind_of(kind_name)?;
    let mut effects = current(chain)?;
    let base = effect_base(parsed.str("id"), kind_name);
    let used: Vec<&str> = chain
        .effects
        .as_slice()
        .iter()
        .map(|effect| effect.id().as_str())
        .collect();
    let mut effect_id = base.clone(); // clone: the base also names the suffixed candidates.
    let mut suffix: u32 = 2;
    while used.contains(&effect_id.as_str()) {
        effect_id = format!("{base}_{suffix}");
        suffix = suffix.saturating_add(1);
    }
    let changes = parameter_changes(parsed, kind, kind_name)?;
    let mut parameters = Map::new();
    for spec in kind.parameters() {
        let value = changes
            .iter()
            .find_map(|(name, value)| (*name == spec.name).then_some(*value))
            .unwrap_or(spec.default);
        parameters.insert(spec.name.to_owned(), json!(value));
    }
    effects.push(json!({
        "id": effect_id,
        "kind": kind_name,
        "enabled": true,
        "parameters": parameters,
    }));
    Ok(effects)
}

/// `set`, `bypass`, `enable`, `remove`: find the effect and change it.
fn change(parsed: &Parsed, op: &str, chain: &EffectChain) -> Result<Vec<Value>, CliError> {
    let wanted = arg(parsed, "effect")?;
    let channel = chain.channel_id.as_str();
    let (index, effect) = chain
        .effects
        .as_slice()
        .iter()
        .enumerate()
        .find(|(_, effect)| effect.id().as_str() == wanted)
        .ok_or_else(|| CliError::MissingEffect {
            id: wanted.to_owned(),
            channel: channel.to_owned(),
        })?;
    let mut effects = current(chain)?;
    let kind = effect.kind();
    match op {
        "remove" => {
            effects.remove(index);
        }
        "bypass" | "enable" => set_member(&mut effects, index, "enabled", json!(op == "enable")),
        _ => {
            let changes = parameter_changes(parsed, kind, name_of(kind))?;
            let enabled = parsed.str("enabled");
            if changes.is_empty() && enabled.is_none() {
                return Err(CliError::Local(String::from(
                    "provide at least one effect setting",
                )));
            }
            if let Some(enabled) = enabled {
                set_member(&mut effects, index, "enabled", json!(on(enabled)));
            }
            if let Some(parameters) = effects
                .get_mut(index)
                .and_then(|effect| effect.get_mut("parameters"))
                .and_then(Value::as_object_mut)
            {
                // Existing keys keep their place; a new key is appended.
                for (name, value) in changes {
                    parameters.insert(name.to_owned(), json!(value));
                }
            }
        }
    }
    Ok(effects)
}

fn set_member(effects: &mut [Value], index: usize, name: &str, value: Value) {
    if let Some(effect) = effects.get_mut(index).and_then(Value::as_object_mut) {
        effect.insert(name.to_owned(), value);
    }
}

/// The parameter flags given, checked in table order against `kind`:
/// `--<flag> does not apply to <kind>` for a parameter outside the kind,
/// `--<flag> must be finite` for `inf`/`nan`. Ranges are audiod's to check.
fn parameter_changes(
    parsed: &Parsed,
    kind: EffectKind,
    kind_name: &str,
) -> Result<Vec<(&'static str, f64)>, CliError> {
    let mut changes = Vec::new();
    for (dest, name) in PARAMETER_FLAGS {
        let Some(value) = parsed.float(dest) else {
            continue;
        };
        let flag = dest.replace('_', "-");
        if !kind.parameters().iter().any(|spec| spec.name == name) {
            return Err(CliError::Local(format!(
                "--{flag} does not apply to {kind_name}"
            )));
        }
        if !value.is_finite() {
            return Err(CliError::InvalidValue(format!("--{flag} must be finite")));
        }
        changes.push((name, value));
    }
    Ok(changes)
}

/// The kind named by the `kind` positional (its choices are the six
/// kinds).
fn kind_of(name: &str) -> Result<EffectKind, CliError> {
    EffectKind::ALL
        .into_iter()
        .find(|kind| name_of(*kind) == name)
        .ok_or_else(|| CliError::Internal(format!("`{name}` is not an effect kind")))
}

/// The wire spelling of `kind`.
const fn name_of(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::Equalizer => "equalizer",
        EffectKind::HighPass => "high_pass",
        EffectKind::LowPass => "low_pass",
        EffectKind::NoiseGate => "noise_gate",
        EffectKind::Compressor => "compressor",
        EffectKind::DeEsser => "de_esser",
    }
}
