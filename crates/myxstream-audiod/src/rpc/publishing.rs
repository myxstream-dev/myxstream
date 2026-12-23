//! Commit notification ordering and topic publication.

use std::collections::HashMap;
use std::sync::Arc;

use super::{
    AudioId, BTreeSet, BoundedVec, CommitResult, Hub, MethodName, Mix, MixerModel, MutationKind,
    Notification, PinIndex, RpcError, Snapshot, Topic, channel, channel_result, control, defect,
    internal, mix_result, notifications, profiles, route_result, wire,
};

pub(super) fn notify_route_removals(
    hub: &Hub<Topic>,
    result: &CommitResult,
) -> Result<(), RpcError> {
    for old in &result.before.model.cells {
        if !result
            .after
            .model
            .cells
            .iter()
            .any(|item| item.channel_id == old.channel_id && item.mix_id == old.mix_id)
        {
            publish::<notifications::RouteRemoved>(
                hub,
                &notifications::RouteRemovedParams {
                    revision: result.after.revision,
                    channel_id: AudioId::new(&old.channel_id).map_err(|_| internal())?,
                    mix_id: AudioId::new(&old.mix_id).map_err(|_| internal())?,
                },
            );
        }
    }
    Ok(())
}

pub(super) fn notify_route_changes(
    hub: &Hub<Topic>,
    result: &CommitResult,
) -> Result<(), RpcError> {
    for item in &result.after.model.cells {
        if result
            .before
            .model
            .cells
            .iter()
            .find(|old| old.channel_id == item.channel_id && old.mix_id == item.mix_id)
            != Some(item)
        {
            publish::<notifications::RouteChanged>(
                hub,
                &route_result(&result.after, &item.channel_id, &item.mix_id).map_err(defect)?,
            );
        }
    }
    Ok(())
}

pub(super) fn notify_wholesale_profile_change(
    hub: &Hub<Topic>,
    result: &CommitResult,
) -> Result<(), RpcError> {
    let revision = result.after.revision;
    publish::<notifications::MixerInvalidated>(hub, &notifications::RevisionParams { revision });
    publish::<notifications::ControlInvalidated>(hub, &notifications::RevisionParams { revision });
    notify_profiles(hub, &result.after)
}

pub(super) fn notify_profiles(hub: &Hub<Topic>, state: &Snapshot) -> Result<(), RpcError> {
    publish::<notifications::ProfileListChanged>(hub, &profiles(state)?);
    Ok(())
}

pub(super) fn profile_dirty(state: &Snapshot) -> Option<bool> {
    let active = state.profiles.active_profile_id.as_deref()?;
    state
        .profiles
        .profiles
        .iter()
        .find(|profile| profile.id == active)
        .map(|profile| !profile_matches_model(&profile.snapshot, &state.model))
}

/// Profile dirtiness compares durable profile intent, not the currently realised
/// physical loopbacks: the models are equal in every field except each
/// mix's `outputs`. The destructuring is exhaustive, so a new model or mix
/// field fails to compile here until it is compared.
pub(super) fn profile_matches_model(profile: &MixerModel, live: &MixerModel) -> bool {
    let MixerModel {
        channels,
        mixes,
        cells,
    } = profile;
    *channels == live.channels
        && *cells == live.cells
        && mixes.len() == live.mixes.len()
        && mixes
            .iter()
            .zip(&live.mixes)
            .all(|(saved, current)| mix_intent_matches(saved, current))
}

#[expect(
    clippy::float_cmp,
    reason = "the exact equality of the derived PartialEq, which this replaces field by field"
)]
pub(super) fn mix_intent_matches(saved: &Mix, live: &Mix) -> bool {
    let Mix {
        id,
        name,
        icon,
        colour,
        volume,
        muted,
        outputs: _,
        desired_output,
        desired_output_delay_ms,
        virtual_name,
        limiter,
        loudness,
        output_volume,
    } = saved;
    *id == live.id
        && *name == live.name
        && *icon == live.icon
        && *colour == live.colour
        && *volume == live.volume
        && *muted == live.muted
        && *desired_output == live.desired_output
        && *desired_output_delay_ms == live.desired_output_delay_ms
        && *virtual_name == live.virtual_name
        && *limiter == live.limiter
        && *loudness == live.loudness
        && *output_volume == live.output_volume
}

pub(super) fn notify_channel_removals(
    hub: &Hub<Topic>,
    result: &CommitResult,
) -> Result<(), RpcError> {
    for old in &result.before.model.channels {
        if !result
            .after
            .model
            .channels
            .iter()
            .any(|item| item.id == old.id)
        {
            publish::<notifications::ChannelRemoved>(
                hub,
                &channel::RemovedResult {
                    revision: result.after.revision,
                    id: AudioId::new(&old.id).map_err(|_| internal())?,
                },
            );
        }
    }
    Ok(())
}

pub(super) fn notify_mix_removals(hub: &Hub<Topic>, result: &CommitResult) -> Result<(), RpcError> {
    for old in &result.before.model.mixes {
        if !result
            .after
            .model
            .mixes
            .iter()
            .any(|item| item.id == old.id)
        {
            publish::<notifications::MixRemoved>(
                hub,
                &channel::RemovedResult {
                    revision: result.after.revision,
                    id: AudioId::new(&old.id).map_err(|_| internal())?,
                },
            );
        }
    }
    Ok(())
}

pub(super) fn notify_channel_changes(
    hub: &Hub<Topic>,
    result: &CommitResult,
) -> Result<(), RpcError> {
    for item in &result.after.model.channels {
        if result
            .before
            .model
            .channels
            .iter()
            .find(|old| old.id == item.id)
            != Some(item)
        {
            publish::<notifications::ChannelChanged>(
                hub,
                &channel_result(&result.after, &item.id).map_err(defect)?,
            );
        }
    }
    Ok(())
}

/// When `target_last` is set, cleared monitored peers follow model order and
/// the explicitly updated mix is emitted last.
pub(super) fn notify_mix_changes(
    hub: &Hub<Topic>,
    result: &CommitResult,
    target_last: Option<&str>,
) -> Result<(), RpcError> {
    for item in &result.after.model.mixes {
        if target_last == Some(item.id.as_str()) {
            continue;
        }
        if result
            .before
            .model
            .mixes
            .iter()
            .find(|old| old.id == item.id)
            != Some(item)
        {
            publish::<notifications::MixChanged>(
                hub,
                &mix_result(&result.after, &item.id).map_err(defect)?,
            );
        }
    }
    if let Some(target) = target_last
        && result
            .after
            .model
            .mixes
            .iter()
            .find(|item| item.id == target)
            != result
                .before
                .model
                .mixes
                .iter()
                .find(|item| item.id == target)
    {
        publish::<notifications::MixChanged>(
            hub,
            &mix_result(&result.after, target).map_err(defect)?,
        );
    }
    Ok(())
}

pub(super) fn notify_stream_changes(
    hub: &Hub<Topic>,
    result: &CommitResult,
) -> Result<(), RpcError> {
    if result.kind == MutationKind::StreamsChanged {
        for row in result.after.observed_streams.iter() {
            if result
                .before
                .observed_streams
                .iter()
                .find(|before| before.app == row.app)
                != Some(row)
                && let Some(stream) =
                    wire::observed::stream(&row.app, Some(&row.name), row.channel_id.as_deref())
                        .map_err(defect)?
            {
                publish::<notifications::StreamChanged>(
                    hub,
                    &notifications::StreamChangedParams {
                        revision: result.after.revision,
                        stream,
                    },
                );
            }
        }
        for old in result.before.observed_streams.iter() {
            if !result
                .after
                .observed_streams
                .iter()
                .any(|row| row.app == old.app)
            {
                let app = myxstream_ipc::dto::audio::values::StreamApp::new(
                    old.app.clone(), // clone: the removal notification owns its canonical identity.
                )
                .map_err(|_| internal())?;
                publish::<notifications::StreamRemoved>(
                    hub,
                    &notifications::StreamRemovedParams {
                        revision: result.after.revision,
                        app,
                    },
                );
            }
        }
        return Ok(());
    }
    if result.streams.is_empty() {
        return Ok(());
    }
    let before_pins = PinIndex::new(&result.before.model);
    let after_pins = PinIndex::new(&result.after.model);
    let mut notified = BTreeSet::new();
    for item in &result.streams {
        let before = before_pins.stream_channel(&item.keys);
        let after = after_pins.stream_channel(&item.keys);
        if before != after
            && notified.insert(item.app.clone()) // clone: one notification is emitted for each canonical app identity.
            && let Some(row) =
                wire::observed::stream(&item.app, Some(&item.name), after).map_err(defect)?
        {
            publish::<notifications::StreamChanged>(
                hub,
                &notifications::StreamChangedParams {
                    revision: result.after.revision,
                    stream: row,
                },
            );
        }
    }
    Ok(())
}

pub(super) fn publish<N: Notification>(hub: &Hub<Topic>, params: &N::Params) {
    if let Some(method) = MethodName::new(N::NAME) {
        hub.publish(N::TOPIC, &method, params);
    } else {
        tracing::error!(method = N::NAME, "invalid built-in notification name");
    }
}

pub(super) fn channels(
    state: &Snapshot,
) -> Result<myxstream_ipc::dto::audio::model::Channels, RpcError> {
    let model = wire::entity::mixer_state(&state.model, |id| state.chain_state(id))
        .map_err(|_| internal())?;
    Ok(model.channels)
}

pub(super) fn mixes(state: &Snapshot) -> Result<myxstream_ipc::dto::audio::model::Mixes, RpcError> {
    let model = wire::entity::mixer_state(&state.model, |id| state.chain_state(id))
        .map_err(|_| internal())?;
    Ok(model.mixes)
}

pub(super) fn routes(
    state: &Snapshot,
) -> Result<myxstream_ipc::dto::audio::model::Routes, RpcError> {
    let model = wire::entity::mixer_state(&state.model, |id| state.chain_state(id))
        .map_err(|_| internal())?;
    Ok(model.routes)
}

pub(super) fn control_rows(
    state: &Snapshot,
) -> Result<BoundedVec<myxstream_ipc::dto::audio::model::ControlRow, 0, 96>, RpcError> {
    let rows = projected_control_rows(state, false, |name| snapshot_device(state, name))
        .map_err(defect)?;
    BoundedVec::new(rows).map_err(|_| internal())
}

pub(super) fn snapshot_device(
    state: &Snapshot,
    name: &str,
) -> Option<myxstream_mixer::backend::DeviceState> {
    state
        .observed_devices
        .iter()
        .find(|device| device.name == name)
        .and_then(|device| device.state)
}

pub(super) fn projected_control_rows(
    state: &Snapshot,
    outputs_only: bool,
    mut device: impl FnMut(&str) -> Option<myxstream_mixer::backend::DeviceState>,
) -> Result<Vec<myxstream_ipc::dto::audio::model::ControlRow>, wire::FieldError> {
    let capacity = if outputs_only {
        state.model.mixes.len()
    } else {
        state.model.channels.len() + state.model.mixes.len() + state.model.cells.len()
    };
    let mut rows = Vec::with_capacity(capacity);
    if !outputs_only {
        for channel in &state.model.channels {
            rows.push(wire::control::input_row(channel)?);
        }
    }
    for mix in &state.model.mixes {
        let reading = mix
            .outputs
            .first()
            .and_then(|output| device(&output.node_name));
        let monitored = mix
            .outputs
            .first()
            .is_some_and(|output| state.default_sink.as_deref() == Some(output.node_name.as_str()));
        rows.push(wire::control::output_row(mix, reading.as_ref(), monitored)?);
    }
    if outputs_only {
        return Ok(rows);
    }
    for cell in &state.model.cells {
        let channel = state
            .model
            .channels
            .iter()
            .find(|channel| channel.id == cell.channel_id)
            .ok_or(wire::FieldError("channelId"))?;
        let mix = state
            .model
            .mixes
            .iter()
            .find(|mix| mix.id == cell.mix_id)
            .ok_or(wire::FieldError("mixId"))?;
        rows.push(wire::control::route_row(channel, mix, Some(cell))?);
    }
    Ok(rows)
}

pub(super) fn control_result(
    result: &CommitResult,
    target: &myxstream_ipc::dto::audio::target::ControlTarget,
) -> Result<control::ControlResult, wire::FieldError> {
    let control = match target {
        myxstream_ipc::dto::audio::target::ControlTarget::Input { channel_id } => {
            let channel = result
                .after
                .model
                .channels
                .iter()
                .find(|channel| channel.id == channel_id.as_str())
                .ok_or(wire::FieldError("target"))?;
            wire::control::input_row(channel)?
        }
        myxstream_ipc::dto::audio::target::ControlTarget::Output { mix_id } => {
            let mix = result
                .after
                .model
                .mixes
                .iter()
                .find(|mix| mix.id == mix_id.as_str())
                .ok_or(wire::FieldError("target"))?;
            let device = result
                .device
                .as_ref()
                .filter(|device| {
                    mix.outputs
                        .first()
                        .is_some_and(|output| output.node_name == device.name)
                })
                .map(|device| device.state)
                .or_else(|| {
                    mix.outputs
                        .first()
                        .and_then(|output| snapshot_device(&result.after, &output.node_name))
                });
            let monitored = mix.outputs.first().is_some_and(|output| {
                result.after.default_sink.as_deref() == Some(output.node_name.as_str())
            });
            wire::control::output_row(mix, device.as_ref(), monitored)?
        }
        myxstream_ipc::dto::audio::target::ControlTarget::Mix { channel_id, mix_id } => {
            let channel = result
                .after
                .model
                .channels
                .iter()
                .find(|channel| channel.id == channel_id.as_str())
                .ok_or(wire::FieldError("target"))?;
            let mix = result
                .after
                .model
                .mixes
                .iter()
                .find(|mix| mix.id == mix_id.as_str())
                .ok_or(wire::FieldError("target"))?;
            let cell = result.after.model.cells.iter().find(|cell| {
                cell.channel_id == channel_id.as_str() && cell.mix_id == mix_id.as_str()
            });
            wire::control::route_row(channel, mix, cell)?
        }
    };
    Ok(control::ControlResult {
        revision: result.after.revision,
        control,
    })
}

pub(super) fn notify_controls(hub: &Hub<Topic>, result: &CommitResult) -> Result<(), RpcError> {
    if matches!(
        &result.kind,
        MutationKind::StoreRestore(event)
            if event.store == myxstream_core::roots::inventory::Store::Mixer
    ) {
        publish::<notifications::ControlInvalidated>(
            hub,
            &notifications::RevisionParams {
                revision: result.after.revision,
            },
        );
        return Ok(());
    }
    if result.kind == MutationKind::ProfileLoad
        || (result.kind == MutationKind::ProfileRemove && result.fallback_profiles.is_some())
    {
        return Ok(());
    }
    let observed = |name: &str| {
        result
            .device
            .as_ref()
            .filter(|device| device.name == name)
            .map(|device| device.state)
            .or_else(|| {
                result
                    .device_changes
                    .iter()
                    .find(|device| !device.input && device.name == name)
                    .and_then(|device| device.state)
            })
    };
    // Only output rows depend on device observations or the default sink.
    let outputs_only = Arc::ptr_eq(&result.before.model, &result.after.model);
    let before = projected_control_rows(&result.before, outputs_only, |name| {
        result
            .device
            .as_ref()
            .filter(|device| device.name == name)
            .map(|device| device.previous)
            .or_else(|| snapshot_device(&result.before, name))
    })
    .map_err(defect)?;
    let after = projected_control_rows(&result.after, outputs_only, |name| {
        observed(name).or_else(|| snapshot_device(&result.after, name))
    })
    .map_err(defect)?;
    let mut previous: HashMap<_, _> = before.iter().map(|row| (row.target(), row)).collect();
    for row in after {
        if previous.remove(row.target()) != Some(&row) {
            publish::<notifications::ControlChanged>(
                hub,
                &control::ControlResult {
                    revision: result.after.revision,
                    control: row,
                },
            );
        }
    }
    for row in &before {
        if previous.contains_key(row.target()) {
            publish::<notifications::ControlRemoved>(
                hub,
                &notifications::ControlRemovedParams {
                    revision: result.after.revision,
                    target: row.target().clone(), // clone: removal owns the vanished target.
                },
            );
        }
    }
    Ok(())
}
