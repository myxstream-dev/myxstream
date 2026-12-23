//! Request DTOs → domain values, with the request defaults the DTOs leave
//! to the daemon (`myxstream-ipc` `dto::audio` "Defaults").
//!
//! Admission already decoded every member into its bounded type, so these
//! conversions are total. State rules (existence,
//! limits, exclusivity, pins on a device source, loudness without a limiter)
//! are the engine's; the one exception is the missing ducking trigger, which
//! only the conversion of a new ducking record can see.

use myxstream_ipc::dto::audio::channel::{AddParams, UpdateParams as ChannelUpdate};
use myxstream_ipc::dto::audio::control::AdjustParams;
use myxstream_ipc::dto::audio::ducking::SetParams as DuckingSet;
use myxstream_ipc::dto::audio::effect::{Effect, EffectInput, EffectList};
use myxstream_ipc::dto::audio::mix::{CreateParams, UpdateParams as MixUpdate};
use myxstream_ipc::dto::audio::model::{LimiterInput, LoudnessInput};
use myxstream_ipc::dto::audio::route::SetParams as RouteSet;
use myxstream_ipc::dto::audio::settings::UpdateParams as SettingsUpdate;
use myxstream_ipc::dto::audio::values::{ChannelIcon, DeviceIcon, PinsInput};
use myxstream_ipc::types::Float;
use myxstream_mixer::model::{
    Cell, Channel, DuckingConfig, EffectConfig, LimiterConfig, LoudnessConfig, Mix,
};
use myxstream_store::app_settings::{AudioSettings, BarSettings};

use super::entity::{
    channel_icon_name, device_icon_name, model_kind, model_mode, model_point, swatch_name,
};
use crate::error::AudioError;

fn pins(pins: &PinsInput) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    pins.get()
        .as_slice()
        .iter()
        .filter(|pin| seen.insert(pin.as_str()))
        .map(|pin| pin.as_str().to_owned())
        .collect()
}

/// `channel.add`: `icon` defaults to `letter`, `pins`
/// to `[]`; volume 1, boost 0, unmuted, no source, no effects. `colour` is
/// the swatch the engine picked (`least_used_colour`).
pub(crate) fn new_channel(params: &AddParams, colour: &str) -> Channel {
    let mut channel = Channel::new(params.id.as_str(), params.name.0.as_str());
    channel_icon_name(params.icon.unwrap_or(ChannelIcon::Letter)).clone_into(&mut channel.icon);
    colour.clone_into(&mut channel.colour);
    channel.pins = params.pins.as_ref().map(pins).unwrap_or_default();
    channel
}

/// `channel.update`: every given member replaces
/// the current value (`pins` replaces the list); absent members keep it.
pub(crate) fn updated_channel(current: &Channel, params: &ChannelUpdate) -> Channel {
    // clone: the update builds the candidate value; the engine keeps the
    // current one until the commit.
    let mut channel = current.to_owned();
    if let Some(name) = &params.name {
        name.0.as_str().clone_into(&mut channel.name);
    }
    if let Some(icon) = params.icon {
        channel_icon_name(icon).clone_into(&mut channel.icon);
    }
    if let Some(colour) = params.colour {
        swatch_name(colour).clone_into(&mut channel.colour);
    }
    if let Some(volume) = params.volume {
        channel.volume = volume.get();
    }
    if let Some(boost) = params.boost_db {
        channel.boost_db = boost.get();
    }
    if let Some(muted) = params.muted {
        channel.muted = muted;
    }
    if let Some(source) = &params.source_node {
        source.as_str().clone_into(&mut channel.source_node);
    }
    if let Some(list) = &params.pins {
        channel.pins = pins(list);
    }
    channel
}

/// A `channel.update` that carries `muted` but no `volume`
/// writes only the mute stage (`SetChannelMute`). A `name` does not change
/// this: a changed name rebuilds the channel (`ApplyChannel`, which writes
/// every stage and plans no stage write), and a same-value name is a no-op.
pub(crate) fn channel_update_is_mute_only(params: &ChannelUpdate) -> bool {
    params.muted.is_some() && params.volume.is_none()
}

/// `mix.create`: `icon` defaults to `letter`;
/// virtual-only, `virtualName` the default for its name. `colour` is the
/// swatch the engine picked.
pub(crate) fn new_mix(params: &CreateParams, colour: &str) -> Mix {
    let mut mix = Mix::new(params.id.as_str(), params.name.0.as_str());
    device_icon_name(params.icon.unwrap_or(DeviceIcon::Letter)).clone_into(&mut mix.icon);
    colour.clone_into(&mut mix.colour);
    mix
}

/// `mix.update`: given members replace the current
/// values; an explicit `virtualName` passes through unchanged. The
/// rename rule (a still-default `virtualName` follows a rename) belongs to
/// the mixer model (`Operation::SetMix`).
pub(crate) fn updated_mix(current: &Mix, params: &MixUpdate) -> Mix {
    // clone: the update builds the candidate value; the engine keeps the
    // current one until the commit.
    let mut mix = current.to_owned();
    if let Some(name) = &params.name {
        name.0.as_str().clone_into(&mut mix.name);
    }
    if let Some(icon) = params.icon {
        device_icon_name(icon).clone_into(&mut mix.icon);
    }
    if let Some(colour) = params.colour {
        swatch_name(colour).clone_into(&mut mix.colour);
    }
    if let Some(volume) = params.volume {
        mix.volume = volume.get();
    }
    if let Some(muted) = params.muted {
        mix.muted = muted;
    }
    if let Some(virtual_name) = &params.virtual_name {
        virtual_name.0.as_str().clone_into(&mut mix.virtual_name);
    }
    mix
}

/// `mix.setLimiter`'s `limiter`: `null` removes it;
/// absent members take the defaults (−1.0 dBTP, 60 ms, true peak, enabled),
/// not the current values.
pub(crate) fn limiter(input: Option<&LimiterInput>) -> Option<LimiterConfig> {
    input.map(|input| {
        let defaults = LimiterConfig::default();
        LimiterConfig {
            ceiling_dbtp: input.ceiling_dbtp.map_or(defaults.ceiling_dbtp, Float::get),
            release_ms: input.release_ms.map_or(defaults.release_ms, Float::get),
            true_peak: input.true_peak.unwrap_or(defaults.true_peak),
            enabled: input.enabled.unwrap_or(defaults.enabled),
        }
    })
}

/// `mix.setLoudness`'s `loudness`: absent members take
/// the defaults (−16 LUFS, `off`).
pub(crate) fn loudness(input: &LoudnessInput) -> LoudnessConfig {
    let defaults = LoudnessConfig::default();
    LoudnessConfig {
        target_lufs: input.target_lufs.map_or(defaults.target_lufs, Float::get),
        mode: input.mode.map_or(defaults.mode, model_mode),
    }
}

/// `route.set`: the given members applied to the
/// current route, or to a new one with the defaults (volume 1.0, unmuted,
/// balance 0, `post`, no ducking).
pub(crate) fn route_set(current: Option<&Cell>, params: &RouteSet) -> Cell {
    // clone: as for `updated_channel`, a candidate beside the current route.
    let mut cell = current.map_or_else(
        || Cell::new(params.channel_id.as_str(), params.mix_id.as_str()),
        ToOwned::to_owned,
    );
    if let Some(volume) = params.volume {
        cell.volume = volume.get();
    }
    if let Some(muted) = params.muted {
        cell.muted = muted;
    }
    if let Some(balance) = params.balance {
        cell.balance = balance.get();
    }
    if let Some(point) = params.send_point {
        cell.send_point = model_point(point);
    }
    cell
}

/// `ducking.set`: the given
/// members applied to the route's current record, or to a new record with
/// the defaults (enabled, −40 dBFS, 12 dB, 100/750/750 ms).
///
/// `Ok(None)` is the documented no-op: no stored record, no
/// `triggerChannelId`, and `enabled: false` (`route ducking off` on a route
/// without ducking). Nothing changes and the route is returned as it is,
/// whatever other members were given.
///
/// # Errors
///
/// `DuckingTriggerRequired` when there is no stored record, no `triggerChannelId`, and
/// `enabled` is not `false`.
pub(crate) fn ducking_set(
    current: Option<&DuckingConfig>,
    params: &DuckingSet,
) -> Result<Option<DuckingConfig>, AudioError> {
    let mut record = match (current, &params.trigger_channel_id) {
        // clone: a candidate beside the current record.
        (Some(record), _) => record.to_owned(),
        (None, Some(trigger)) => DuckingConfig::new(trigger.as_str()),
        (None, None) if params.enabled == Some(false) => return Ok(None),
        (None, None) => return Err(AudioError::DuckingTriggerRequired),
    };
    if let Some(trigger) = &params.trigger_channel_id {
        trigger.as_str().clone_into(&mut record.trigger_channel_id);
    }
    if let Some(enabled) = params.enabled {
        record.enabled = enabled;
    }
    if let Some(threshold) = params.threshold_dbfs {
        record.threshold_dbfs = threshold.get();
    }
    if let Some(attenuation) = params.attenuation_db {
        record.attenuation_db = attenuation.get();
    }
    if let Some(attack) = params.attack_ms {
        record.attack_ms = attack.get();
    }
    if let Some(hold) = params.hold_ms {
        record.hold_ms = hold.get();
    }
    if let Some(release) = params.release_ms {
        record.release_ms = release.get();
    }
    Ok(Some(record))
}

/// A complete wire effect as a model effect, parameters in table order.
pub(crate) fn effect(effect: &Effect) -> EffectConfig {
    EffectConfig {
        id: effect.id().as_str().to_owned(),
        kind: model_kind(effect.kind()),
        enabled: effect.enabled(),
        parameters: effect
            .parameters()
            .iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    }
}

/// `effect.setChain`'s `effects`: `enabled` defaults to
/// `true` and every absent parameter to its default.
pub(crate) fn effect_chain(effects: &EffectList<EffectInput>) -> Vec<EffectConfig> {
    effects
        .as_slice()
        .iter()
        .map(|input| effect(&input.resolve()))
        .collect()
}

/// `settings.update`: the given members
/// replace the current `[audio]` and `[bar]` values. The third value is the
/// replacement `audio.hiddenDevices` list, when one was given.
pub(crate) fn settings_update(
    mut audio: AudioSettings,
    mut bar: BarSettings,
    params: &SettingsUpdate,
) -> (AudioSettings, BarSettings, Option<Vec<String>>) {
    let mut hidden = None;
    if let Some(patch) = &params.audio {
        let patch = patch.get();
        if let Some(names) = &patch.hidden_devices {
            hidden = Some(
                names
                    .as_slice()
                    .iter()
                    .map(|name| name.as_str().to_owned())
                    .collect(),
            );
        }
        if let Some(value) = patch.follow_default_output {
            audio.follow_default_output = value;
        }
        if let Some(value) = patch.pause_playback_on_device_removal {
            audio.pause_playback_on_device_removal = value;
        }
        if let Some(value) = patch.device_volume_keys {
            audio.device_volume_keys = value;
        }
    }
    if let Some(patch) = &params.bar {
        let patch = patch.get();
        if let Some(value) = patch.show_icon {
            bar.show_icon = value;
        }
        if let Some(value) = patch.show_mix_name {
            bar.show_mix_name = value;
        }
        if let Some(value) = patch.show_level_meter {
            bar.show_level_meter = value;
        }
    }
    (audio, bar, hidden)
}

/// `control.adjust`'s `requirePhysical` (default `false`).
pub(crate) fn require_physical(params: &AdjustParams) -> bool {
    params.require_physical.unwrap_or(false)
}
