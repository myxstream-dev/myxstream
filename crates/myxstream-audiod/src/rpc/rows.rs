//! Wire-row projections, settings, device lists, and stream reads.

use super::{
    AudioError, AudioId, BTreeSet, BoundedVec, DeviceKind, HiddenDevice, HiddenDevices, HiddenKind,
    Hub, MAX_DEVICE_ROWS, MixerModel, RpcError, Settings, Snapshot, Streams, ToRpc, Topic,
    WireProfiles, channel, device_sort_key, effect, mix, notifications, profile,
    profile_matches_model, publish, route, wire,
};

#[cfg(feature = "bench")]
use super::{CommitResult, publishing::projected_control_rows};
#[cfg(feature = "bench")]
use myxstream_ipc::dto::audio::control;

#[cfg(feature = "bench")]
pub(crate) fn benchmark_channel_changed(result: &CommitResult) -> Option<Vec<u8>> {
    let id = changed_channel_id(result).ok()?;
    let params = channel_result(&result.after, id).ok()?;
    myxstream_ipc::codec::to_vec(&params).ok()
}

#[cfg(feature = "bench")]
pub(crate) fn benchmark_control_changed(result: &CommitResult) -> Option<Vec<u8>> {
    let before = projected_control_rows(&result.before, false, |_| None).ok()?;
    let after = projected_control_rows(&result.after, false, |_| None).ok()?;
    let control = after
        .into_iter()
        .find(|row| before.iter().find(|old| old.target() == row.target()) != Some(row))?;
    myxstream_ipc::codec::to_vec(&control::ControlResult {
        revision: result.after.revision,
        control,
    })
    .ok()
}

pub(super) fn channel_result(
    state: &Snapshot,
    id: &str,
) -> Result<channel::ChannelResult, wire::FieldError> {
    let item = state
        .model
        .channels
        .iter()
        .find(|item| item.id == id)
        .ok_or(wire::FieldError("id"))?;
    Ok(channel::ChannelResult {
        revision: state.revision,
        channel: wire::entity::channel(item, state.chain_state(id))?,
    })
}

pub(super) fn effect_chain(
    state: &Snapshot,
    id: &str,
) -> Result<effect::EffectChain, wire::FieldError> {
    let channel = state
        .model
        .channels
        .iter()
        .find(|channel| channel.id == id)
        .ok_or(wire::FieldError("channelId"))?;
    let effects = channel
        .effects
        .iter()
        .map(wire::entity::effect)
        .collect::<Result<Vec<_>, _>>()?;
    let history = state.chain_state(id);
    Ok(effect::EffectChain {
        channel_id: AudioId::new(id).map_err(|_| wire::FieldError("channelId"))?,
        effects: effect::EffectList::new(effects).map_err(|_| wire::FieldError("effects"))?,
        effects_revision: myxstream_ipc::types::Revision::new(history.revision)
            .ok_or(wire::FieldError("effectsRevision"))?,
        can_undo: history.can_undo,
        can_redo: history.can_redo,
    })
}

pub(super) fn chain_result(
    state: &Snapshot,
    id: &str,
) -> Result<effect::ChainResult, wire::FieldError> {
    Ok(effect::ChainResult {
        revision: state.revision,
        chain: effect_chain(state, id)?,
    })
}

pub(super) fn profiles(state: &Snapshot) -> Result<profile::ListResult, RpcError> {
    let active = state.profiles.active_profile_id.as_deref();
    let rows = state
        .profiles
        .profiles
        .iter()
        .map(|item| {
            let is_active = active == Some(item.id.as_str());
            wire::state::profile_summary(
                item,
                is_active,
                is_active && !profile_matches_model(&item.snapshot, &state.model),
            )
            .map_err(defect)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(profile::ListResult {
        revision: state.revision,
        active_profile_id: active
            .map(AudioId::new)
            .transpose()
            .map_err(|_| internal())?,
        profiles: WireProfiles::new(rows).map_err(|_| internal())?,
    })
}

pub(super) fn profile_result(
    state: &Snapshot,
    id: &str,
) -> Result<profile::ProfileResult, RpcError> {
    let item = state
        .profiles
        .profiles
        .iter()
        .find(|item| item.id == id)
        .ok_or_else(internal)?;
    let active = state.profiles.active_profile_id.as_deref() == Some(id);
    Ok(profile::ProfileResult {
        revision: state.revision,
        profile: wire::state::profile_summary(
            item,
            active,
            active && !profile_matches_model(&item.snapshot, &state.model),
        )
        .map_err(defect)?,
    })
}

pub(super) fn mix_result(state: &Snapshot, id: &str) -> Result<mix::MixResult, wire::FieldError> {
    let item = state
        .model
        .mixes
        .iter()
        .find(|item| item.id == id)
        .ok_or(wire::FieldError("id"))?;
    Ok(mix::MixResult {
        revision: state.revision,
        mix: wire::entity::mix(item)?,
    })
}

pub(super) fn route_result(
    state: &Snapshot,
    channel_id: &str,
    mix_id: &str,
) -> Result<route::RouteResult, wire::FieldError> {
    let item = state
        .model
        .cells
        .iter()
        .find(|item| item.channel_id == channel_id && item.mix_id == mix_id)
        .ok_or(wire::FieldError("id"))?;
    Ok(route::RouteResult {
        revision: state.revision,
        route: wire::entity::route(item)?,
    })
}

#[cfg(feature = "bench")]
fn changed_channel_id(result: &CommitResult) -> Result<&str, RpcError> {
    result
        .after
        .model
        .channels
        .iter()
        .find(|item| {
            result
                .before
                .model
                .channels
                .iter()
                .find(|old| old.id == item.id)
                != Some(*item)
        })
        .map(|item| item.id.as_str())
        .ok_or_else(internal)
}

/// audiod's settings on the wire, hidden devices included.
pub(super) fn settings_value(state: &Snapshot) -> Result<Settings, RpcError> {
    wire::state::settings(state.audio, state.bar, &state.hidden_devices).map_err(defect)
}

/// Whether a commit changed anything `settings.changed` carries.
pub(super) fn settings_differ(before: &Snapshot, after: &Snapshot) -> bool {
    before.audio != after.audio
        || before.bar != after.bar
        || before.hidden_devices != after.hidden_devices
}

/// The row of the hidden device `name`: while it
/// is connected, its sink, else its capture source; otherwise what audiod
/// remembers of it, `connected: false`; else none.
pub(super) fn hidden_row(state: &Snapshot, name: &str) -> Option<HiddenDevice> {
    if let Some(device) = state
        .observed_devices
        .iter()
        .find(|device| device.name == name)
    {
        return wire::observed::hidden_device(
            name,
            Some(&device.description),
            DeviceKind::Output,
            true,
        );
    }
    if let Some(source) = state
        .observed_inputs
        .iter()
        .find(|source| source.name == name)
    {
        return wire::observed::hidden_device(
            name,
            Some(&source.description),
            DeviceKind::Input,
            true,
        );
    }
    let seen = state.hidden_seen.get(name)?;
    let kind = match seen.kind {
        HiddenKind::Output => DeviceKind::Output,
        HiddenKind::Input => DeviceKind::Input,
    };
    wire::observed::hidden_device(name, Some(&seen.description), kind, false)
}

/// `MixerSnapshot.hiddenDevices`: the hidden devices that are connected or
/// remembered, in the order of `settings.audio.hiddenDevices`.
pub(super) fn hidden_devices(state: &Snapshot) -> Result<HiddenDevices, RpcError> {
    let rows = state
        .hidden_devices
        .iter()
        .filter_map(|name| hidden_row(state, name))
        .collect();
    BoundedVec::new(rows).map_err(|_| internal())
}

/// `device.hiddenChanged` while the hidden device `name` has a row in
/// `state`, else `device.hiddenRemoved`.
pub(super) fn notify_hidden_row(hub: &Hub<Topic>, state: &Snapshot, name: &str) {
    let revision = state.revision;
    if let Some(device) = hidden_row(state, name) {
        publish::<notifications::DeviceHiddenChanged>(
            hub,
            &notifications::HiddenChangedParams { revision, device },
        );
    } else if let Some(name) = wire::observed::node_name(name) {
        publish::<notifications::DeviceHiddenRemoved>(
            hub,
            &notifications::NameRemovedParams { revision, name },
        );
    }
}

/// The `devices` notifications of a change to `audio.hiddenDevices`:
/// a newly hidden connected device leaves
/// `outputs` or `inputs` and gains its hidden row; a newly unhidden one
/// that had a row, connected or not, loses it and, if connected,
/// rejoins its list. Returns the
/// names whose hidden row this commit has already published.
pub(super) fn notify_visibility<'a>(
    hub: &Hub<Topic>,
    before: &Snapshot,
    after: &'a Snapshot,
) -> Result<BTreeSet<&'a str>, RpcError> {
    let mut published = BTreeSet::new();
    if before.hidden_devices == after.hidden_devices {
        return Ok(published);
    }
    let revision = after.revision;
    for name in after.hidden_devices.iter() {
        if before.is_hidden(name) {
            continue;
        }
        if let Some(node) = wire::observed::node_name(name) {
            let params = notifications::NameRemovedParams {
                revision,
                name: node,
            };
            if after
                .observed_devices
                .iter()
                .any(|device| device.name == *name)
            {
                publish::<notifications::DeviceOutputRemoved>(hub, &params);
            } else if after
                .observed_inputs
                .iter()
                .any(|source| source.name == *name)
            {
                publish::<notifications::DeviceInputRemoved>(hub, &params);
            }
        }
        if hidden_row(after, name).is_some() {
            notify_hidden_row(hub, after, name);
        }
        published.insert(name.as_str());
    }
    for name in before.hidden_devices.iter() {
        if after.is_hidden(name) || hidden_row(before, name).is_none() {
            continue;
        }
        if let Some(node) = wire::observed::node_name(name) {
            publish::<notifications::DeviceHiddenRemoved>(
                hub,
                &notifications::NameRemovedParams {
                    revision,
                    name: node,
                },
            );
        }
        if let Some(device) = after
            .observed_devices
            .iter()
            .find(|device| device.name == *name)
        {
            if let Some(device) = output_row(after, device)? {
                publish::<notifications::DeviceOutputChanged>(
                    hub,
                    &notifications::OutputChangedParams { revision, device },
                );
            }
        } else if let Some(source) = after
            .observed_inputs
            .iter()
            .find(|source| source.name == *name)
            .and_then(|source| wire::observed::input_source(name, Some(&source.description)))
        {
            publish::<notifications::DeviceInputChanged>(
                hub,
                &notifications::InputChangedParams { revision, source },
            );
        }
    }
    Ok(published)
}

/// The Output Channel whose physical output is the sink `name`, if any.
pub(super) fn output_owner<'a>(model: &'a MixerModel, name: &str) -> Option<&'a str> {
    model
        .mixes
        .iter()
        .find(|mix| {
            mix.outputs
                .first()
                .is_some_and(|output| output.node_name == name)
        })
        .map(|mix| mix.id.as_str())
}

/// One observed sink's `OutputDevice` row in `state`, with its attached
/// Output Channel.
pub(super) fn output_row(
    state: &Snapshot,
    observed: &crate::engine::PublishedDevice,
) -> Result<Option<myxstream_ipc::dto::audio::model::OutputDevice>, RpcError> {
    wire::observed::output_device(
        &observed.name,
        Some(&observed.description),
        observed.state.map(|value| value.volume),
        observed.state.map(|value| value.muted),
        output_owner(&state.model, &observed.name),
    )
    .map_err(defect)
}

pub(super) fn output_devices(
    state: &Snapshot,
) -> Result<myxstream_ipc::dto::audio::model::OutputDevices, RpcError> {
    output_device_rows(state).map(|(rows, _)| rows)
}

/// Visible, valid outputs in the GUI's total display order, truncated only
/// after sorting. The count is how many otherwise valid rows were omitted.
pub(super) fn output_device_rows(
    state: &Snapshot,
) -> Result<(myxstream_ipc::dto::audio::model::OutputDevices, usize), RpcError> {
    let mut values = Vec::new();
    for observed in state
        .observed_devices
        .iter()
        .filter(|device| !state.is_hidden(&device.name))
    {
        if let Some(device) = output_row(state, observed)? {
            values.push(device);
        }
    }
    values.sort_by_cached_key(|row| {
        (
            device_sort_key(row.description.as_str()),
            row.description.as_str().to_owned(),
            row.name.as_str().to_owned(),
        )
    });
    let omitted = values.len().saturating_sub(MAX_DEVICE_ROWS);
    values.truncate(MAX_DEVICE_ROWS);
    values.sort_by(|left, right| left.name.as_str().cmp(right.name.as_str()));
    BoundedVec::new(values)
        .map(|rows| (rows, omitted))
        .map_err(|_| internal())
}

pub(super) fn input_sources(
    state: &Snapshot,
) -> Result<myxstream_ipc::dto::audio::model::InputSources, RpcError> {
    input_source_rows(state).map(|(rows, _)| rows)
}

/// Visible, valid inputs in the same total display order and with the same
/// omitted-row accounting as [`output_device_rows`].
pub(super) fn input_source_rows(
    state: &Snapshot,
) -> Result<(myxstream_ipc::dto::audio::model::InputSources, usize), RpcError> {
    let mut values: Vec<_> = state
        .observed_inputs
        .iter()
        .filter(|source| !state.is_hidden(&source.name))
        .filter_map(|source| wire::observed::input_source(&source.name, Some(&source.description)))
        .collect();
    values.sort_by_cached_key(|row| {
        (
            device_sort_key(row.description.as_str()),
            row.description.as_str().to_owned(),
            row.name.as_str().to_owned(),
        )
    });
    let omitted = values.len().saturating_sub(MAX_DEVICE_ROWS);
    values.truncate(MAX_DEVICE_ROWS);
    values.sort_by(|left, right| left.name.as_str().cmp(right.name.as_str()));
    BoundedVec::new(values)
        .map(|rows| (rows, omitted))
        .map_err(|_| internal())
}

pub(super) fn device_rows_omitted(state: &Snapshot) -> Result<usize, RpcError> {
    let (_, outputs) = output_device_rows(state)?;
    let (_, inputs) = input_source_rows(state)?;
    outputs.checked_add(inputs).ok_or_else(internal)
}

pub(super) async fn stream_rows(
    reader: &dyn myxstream_mixer::backend::AudioReader,
    state: &Snapshot,
) -> Result<(Streams, bool), RpcError> {
    let raw = reader.streams().await.unwrap_or_default();
    let (canonical, truncated) = crate::engine::canonical_stream_rows(&state.model, &raw);
    let rows = canonical
        .into_iter()
        .map(|row| wire::observed::stream(&row.app, Some(&row.name), row.channel_id.as_deref()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(defect)?
        .into_iter()
        .flatten()
        .collect();
    Ok((BoundedVec::new(rows).map_err(|_| internal())?, truncated))
}

pub(super) fn defect(_error: wire::FieldError) -> RpcError {
    internal()
}

pub(super) fn internal() -> RpcError {
    AudioError::Internal("a committed value failed its wire conversion").to_rpc()
}
