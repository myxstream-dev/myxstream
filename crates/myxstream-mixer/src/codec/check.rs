//! The value, identity and reference rules, shared by the load (one
//! record at a time, in document order) and by writes (the whole model
//! first, so a model the codec could not load is never written).
//!
//! A value out of
//! its type or range is `bounds`; a broken uniqueness or exclusivity rule
//! (ids, `(channel_id, mix_id)`, one effect per kind)
//! is `identity`; an unresolved route endpoint
//! or ducking trigger is `reference`. Every record's values are checked
//! before its identity, and every record before any reference.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;

use myxstream_core::toml_doc::{LoadReason, TomlLoadError};
use myxstream_core::values::AudioId;

use super::fields::{
    BALANCE, BOOST_DB, CEILING_DBTP, CHANNEL_ID, CHANNELS, COLOUR, DESIRED_OUTPUT, DUCKING,
    EFFECTS, ICON, ID, KIND, LIMITER, LOUDNESS, MIX_ID, MIXES, MODE, NAME, OUTPUT_DELAY_MS,
    OUTPUT_VOLUME, PARAMETERS, PINS, RELEASE_MS, ROUTES, SOURCE_NODE, TARGET_LUFS, THRESHOLD_DBFS,
    TRIGGER_CHANNEL_ID, VIRTUAL_NAME, VOLUME,
};
use crate::model::{
    Cell, Channel, DuckingConfig, EQ_BAND_TYPES, EffectConfig, EffectKind, LoudnessMode, MAX_CELLS,
    MAX_CHANNELS, MAX_EFFECTS, MAX_MIXES, Mix, MixerModel, SYSTEM_CHANNEL_ID, is_channel_icon,
    is_mix_icon, is_swatch, parameter_specs, rules,
};

/// Most pins one channel stores.
pub(super) const MAX_PINS: usize = 4096;
/// The `Text(4096)` bound of pins, `source_node`, `desired_output` and
/// `virtual_name`.
const LONG_TEXT: usize = 4096;
/// The `Name` bound.
const NAME_TEXT: usize = 256;

/// `prefix.rest`, or `rest` at the root.
pub(super) fn join(prefix: &str, rest: &str) -> String {
    if prefix.is_empty() {
        rest.to_owned()
    } else {
        format!("{prefix}.{rest}")
    }
}

pub(super) fn fail(reason: LoadReason, path: String) -> TomlLoadError {
    TomlLoadError::at_path(reason, path)
}

/// A record's path, built only when one of its rules fails: a model check
/// passes without allocating a path string.
type LazyPath<'a> = &'a dyn Fn() -> String;

fn bounds(path: LazyPath<'_>, key: &str) -> TomlLoadError {
    fail(LoadReason::Bounds, join(&path(), key))
}

/// `Text(max)`: at most `max` scalar values and no NUL; a
/// single-line text also has no CR or LF.
pub(super) fn is_text(value: &str, max: usize, single_line: bool) -> bool {
    value.chars().count() <= max
        && !value
            .chars()
            .any(|c| c == '\0' || (single_line && (c == '\r' || c == '\n')))
}

/// `Name`-like: trimmed, non-empty, single-line `Text(max)`.
pub(super) fn is_name(value: &str, max: usize) -> bool {
    !value.is_empty() && value.trim() == value && is_text(value, max, true)
}

pub(super) fn is_audio_id(value: &str) -> bool {
    AudioId::new(value).is_ok()
}

fn in_range(value: f64, range: &RangeInclusive<f64>) -> bool {
    value.is_finite() && range.contains(&value)
}

/// The value rules of one channel (its effects included, with their
/// identities inside the chain).
fn channel_values(channel: &Channel, path: LazyPath<'_>) -> Result<(), TomlLoadError> {
    if !is_audio_id(&channel.id) {
        return Err(bounds(path, ID));
    }
    if !is_name(&channel.name, NAME_TEXT) {
        return Err(bounds(path, NAME));
    }
    if !is_channel_icon(&channel.icon) {
        return Err(bounds(path, ICON));
    }
    if !is_swatch(&channel.colour) {
        return Err(bounds(path, COLOUR));
    }
    if channel.pins.len() > MAX_PINS {
        return Err(bounds(path, PINS));
    }
    if let Some(index) = channel
        .pins
        .iter()
        .position(|pin| !is_text(pin, LONG_TEXT, true))
    {
        return Err(bounds(path, &format!("{PINS}[{index}]")));
    }
    if !is_text(&channel.source_node, LONG_TEXT, false) {
        return Err(bounds(path, SOURCE_NODE));
    }
    if !channel.source_node.is_empty() && !channel.pins.is_empty() {
        return Err(bounds(path, SOURCE_NODE));
    }
    if !in_range(channel.volume, &rules::VOLUME) {
        return Err(bounds(path, VOLUME));
    }
    if !in_range(channel.boost_db, &rules::BOOST_DB) {
        return Err(bounds(path, BOOST_DB));
    }
    if channel.effects.len() > MAX_EFFECTS {
        return Err(bounds(path, EFFECTS));
    }
    let mut ids = BTreeSet::new();
    let mut kinds = BTreeSet::new();
    for (index, effect) in channel.effects.iter().enumerate() {
        let effect_path = || join(&path(), &format!("{EFFECTS}[{index}]"));
        effect_values(effect, &effect_path)?;
        if !ids.insert(effect.id.as_str()) {
            return Err(fail(LoadReason::Identity, join(&effect_path(), ID)));
        }
        if !kinds.insert(effect.kind) {
            return Err(fail(LoadReason::Identity, join(&effect_path(), KIND)));
        }
    }
    Ok(())
}

/// The rules of one effect: every known parameter present
/// (decoding fills defaults), finite, in range, in its discrete set, and the
/// noise gate's close threshold at or below its open threshold.
fn effect_values(effect: &EffectConfig, path: LazyPath<'_>) -> Result<(), TomlLoadError> {
    if !is_audio_id(&effect.id) {
        return Err(bounds(path, ID));
    }
    let parameters = || join(&path(), PARAMETERS);
    let specs = parameter_specs(effect.kind);
    if effect.parameters.len() != specs.len() {
        return Err(fail(LoadReason::Bounds, parameters()));
    }
    for (name, minimum, maximum, _) in specs {
        let Some(value) = effect.parameters.get(*name).copied() else {
            return Err(bounds(&parameters, name));
        };
        if !in_range(value, &(*minimum..=*maximum)) || !in_discrete_set(effect.kind, name, value) {
            return Err(bounds(&parameters, name));
        }
    }
    if effect.kind == EffectKind::NoiseGate
        && effect.parameters.get("closeThresholdDbfs") > effect.parameters.get("openThresholdDbfs")
    {
        return Err(bounds(&parameters, "closeThresholdDbfs"));
    }
    Ok(())
}

/// The discrete sets (types, band count, filter slope).
fn in_discrete_set(kind: EffectKind, name: &str, value: f64) -> bool {
    let allowed: &[f64] = match (kind, name) {
        (EffectKind::Equalizer, _) if EQ_BAND_TYPES.contains(&name) => &rules::EQ_BAND_TYPE_VALUES,
        (EffectKind::Equalizer, "bandCount") => &rules::EQ_BAND_COUNTS,
        (EffectKind::HighPass | EffectKind::LowPass, "slopeDbOct") => &rules::FILTER_SLOPES,
        _ => return true,
    };
    allowed.contains(&value)
}

fn mix_values(mix: &Mix, path: LazyPath<'_>) -> Result<(), TomlLoadError> {
    if !is_audio_id(&mix.id) {
        return Err(bounds(path, ID));
    }
    if !is_name(&mix.name, NAME_TEXT) {
        return Err(bounds(path, NAME));
    }
    if !is_mix_icon(&mix.icon) {
        return Err(bounds(path, ICON));
    }
    if !is_swatch(&mix.colour) {
        return Err(bounds(path, COLOUR));
    }
    if !in_range(mix.volume, &rules::VOLUME) {
        return Err(bounds(path, VOLUME));
    }
    if !is_text(&mix.desired_output, LONG_TEXT, false) {
        return Err(bounds(path, DESIRED_OUTPUT));
    }
    if !in_range(mix.output_volume, &rules::VOLUME) {
        return Err(bounds(path, OUTPUT_VOLUME));
    }
    if !rules::OUTPUT_DELAY_MS.contains(&mix.desired_output_delay_ms) {
        return Err(bounds(path, OUTPUT_DELAY_MS));
    }
    // `virtualName` is non-empty and stored
    // trimmed, and the codec and the DTO bounds are the same bounds.
    if !is_text(&mix.virtual_name, LONG_TEXT, false)
        || mix.virtual_name.is_empty()
        || mix.virtual_name.trim() != mix.virtual_name
    {
        return Err(bounds(path, VIRTUAL_NAME));
    }
    if let Some(limiter) = &mix.limiter {
        let limiter_path = || join(&path(), LIMITER);
        if !in_range(limiter.ceiling_dbtp, &rules::LIMITER_CEILING_DBTP) {
            return Err(bounds(&limiter_path, CEILING_DBTP));
        }
        if !in_range(limiter.release_ms, &rules::LIMITER_RELEASE_MS) {
            return Err(bounds(&limiter_path, RELEASE_MS));
        }
    }
    if let Some(loudness) = &mix.loudness {
        let loudness_path = || join(&path(), LOUDNESS);
        if !in_range(loudness.target_lufs, &rules::LOUDNESS_TARGET_LUFS) {
            return Err(bounds(&loudness_path, TARGET_LUFS));
        }
        // A non-off mode needs an enabled limiter; in a file that
        // is a validation error, never repaired.
        if loudness.mode != LoudnessMode::Off
            && mix.limiter.as_ref().is_none_or(|limiter| !limiter.enabled)
        {
            return Err(bounds(&loudness_path, MODE));
        }
    }
    Ok(())
}

fn route_values(route: &Cell, path: LazyPath<'_>) -> Result<(), TomlLoadError> {
    if !is_audio_id(&route.channel_id) {
        return Err(bounds(path, CHANNEL_ID));
    }
    if !is_audio_id(&route.mix_id) {
        return Err(bounds(path, MIX_ID));
    }
    if !in_range(route.volume, &rules::SEND_VOLUME) {
        return Err(bounds(path, VOLUME));
    }
    if !rules::BALANCE.contains(&route.balance) {
        return Err(bounds(path, BALANCE));
    }
    if let Some(ducking) = &route.ducking {
        ducking_values(ducking, &|| join(&path(), DUCKING))?;
    }
    Ok(())
}

fn ducking_values(ducking: &DuckingConfig, path: LazyPath<'_>) -> Result<(), TomlLoadError> {
    use super::fields::{ATTACK_MS, ATTENUATION_DB, HOLD_MS};
    if !is_audio_id(&ducking.trigger_channel_id) {
        return Err(bounds(path, TRIGGER_CHANNEL_ID));
    }
    if !in_range(ducking.threshold_dbfs, &rules::DUCKING_THRESHOLD_DBFS) {
        return Err(bounds(path, THRESHOLD_DBFS));
    }
    if !in_range(ducking.attenuation_db, &rules::DUCKING_ATTENUATION_DB) {
        return Err(bounds(path, ATTENUATION_DB));
    }
    if !rules::DUCKING_ATTACK_MS.contains(&ducking.attack_ms) {
        return Err(bounds(path, ATTACK_MS));
    }
    if !rules::DUCKING_HOLD_MS.contains(&ducking.hold_ms) {
        return Err(bounds(path, HOLD_MS));
    }
    if !rules::DUCKING_RELEASE_MS.contains(&ducking.release_ms) {
        return Err(bounds(path, RELEASE_MS));
    }
    Ok(())
}

/// Checks records one at a time, in document order: each record's values,
/// then its identity against the records before it.
#[derive(Debug, Default)]
pub(super) struct Checker {
    channels: BTreeSet<String>,
    mixes: BTreeSet<String>,
    routes: BTreeSet<(String, String)>,
}

impl Checker {
    pub(super) fn channel(
        &mut self,
        channel: &Channel,
        path: LazyPath<'_>,
    ) -> Result<(), TomlLoadError> {
        channel_values(channel, path)?;
        if !self.channels.insert(String::from(channel.id.as_str())) {
            return Err(fail(LoadReason::Identity, join(&path(), ID)));
        }
        Ok(())
    }

    pub(super) fn mix(&mut self, mix: &Mix, path: LazyPath<'_>) -> Result<(), TomlLoadError> {
        mix_values(mix, path)?;
        if !self.mixes.insert(String::from(mix.id.as_str())) {
            return Err(fail(LoadReason::Identity, join(&path(), ID)));
        }
        // Two mixes may desire one device: only attached outputs are
        // exclusive, and they are runtime state.
        Ok(())
    }

    pub(super) fn route(&mut self, route: &Cell, path: LazyPath<'_>) -> Result<(), TomlLoadError> {
        route_values(route, path)?;
        let pair = (
            String::from(route.channel_id.as_str()),
            String::from(route.mix_id.as_str()),
        );
        if !self.routes.insert(pair) {
            return Err(fail(LoadReason::Identity, path()));
        }
        Ok(())
    }
}

/// Route endpoints and ducking triggers resolve, and
/// a route never ducks from its own channel.
pub(super) fn check_references(model: &MixerModel, prefix: &str) -> Result<(), TomlLoadError> {
    let channel = |id: &str| model.channels.iter().any(|item| item.id == id);
    for (index, route) in model.cells.iter().enumerate() {
        let path = || join(prefix, &format!("{ROUTES}[{index}]"));
        if !channel(&route.channel_id) {
            return Err(fail(LoadReason::Reference, join(&path(), CHANNEL_ID)));
        }
        if !model.mixes.iter().any(|item| item.id == route.mix_id) {
            return Err(fail(LoadReason::Reference, join(&path(), MIX_ID)));
        }
        if let Some(ducking) = &route.ducking
            && (ducking.trigger_channel_id == route.channel_id
                || !channel(&ducking.trigger_channel_id))
        {
            return Err(fail(
                LoadReason::Reference,
                join(&join(&path(), DUCKING), TRIGGER_CHANNEL_ID),
            ));
        }
    }
    Ok(())
}

/// Every rule over a whole model, in load order: counts, records,
/// references. Writers run it before they touch the document.
pub(super) fn check_model(model: &MixerModel, prefix: &str) -> Result<(), TomlLoadError> {
    let mut checker = Checker::default();
    if model.channels.len() > MAX_CHANNELS {
        return Err(fail(LoadReason::Bounds, join(prefix, CHANNELS)));
    }
    for (index, channel) in model.channels.iter().enumerate() {
        checker.channel(channel, &|| join(prefix, &format!("{CHANNELS}[{index}]")))?;
        // The System channel holds no pins, so no write stores any
        // (a load drops them before this rule could see them).
        if channel.id == SYSTEM_CHANNEL_ID && !channel.pins.is_empty() {
            return Err(fail(
                LoadReason::Bounds,
                join(prefix, &format!("{CHANNELS}[{index}].{PINS}")),
            ));
        }
    }
    if model.mixes.len() > MAX_MIXES {
        return Err(fail(LoadReason::Bounds, join(prefix, MIXES)));
    }
    for (index, mix) in model.mixes.iter().enumerate() {
        checker.mix(mix, &|| join(prefix, &format!("{MIXES}[{index}]")))?;
    }
    if model.cells.len() > MAX_CELLS {
        return Err(fail(LoadReason::Bounds, join(prefix, ROUTES)));
    }
    for (index, route) in model.cells.iter().enumerate() {
        checker.route(route, &|| join(prefix, &format!("{ROUTES}[{index}]")))?;
    }
    check_references(model, prefix)
}
