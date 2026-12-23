//! RPC request handlers for the audio service.

use super::{
    AlignDelayMs, AppSettingsDocument, Arc, AudioError, AudioId, AudioService, BTreeSet,
    BoundedMap, BoundedVec, CommitResult, Hub, JsonPointer, MixerLimits, MixerSnapshot,
    MutationKind, Reason, RpcError, ToRpc, Topic, chain_result, channel, channel_result, channels,
    control, control_result, control_rows, defect, device, device_rows_omitted, diagnostics_dto,
    ducking, effect, effect_chain, hidden_devices, hidden_row, input_sources, internal, mix,
    mix_result, mixer, mixes, notifications, notify_channel_changes, notify_channel_removals,
    notify_hidden_row, notify_mix_changes, notify_mix_removals, notify_profiles,
    notify_route_changes, notify_route_removals, notify_stream_changes, notify_visibility,
    notify_wholesale_profile_change, output_devices, output_owner, profile, profile_dirty,
    profile_result, profiles, publish, route, route_result, routes, settings, settings_differ,
    settings_value, store_dto, stream, stream_rows, wire,
};

impl AudioService {
    pub(super) fn device_list_outputs(&self) -> Result<device::OutputsResult, RpcError> {
        let state = self.engine.snapshot();
        let outputs = output_devices(&state)?;
        Ok(device::OutputsResult {
            revision: state.revision,
            outputs,
        })
    }

    pub(super) fn device_list_inputs(&self) -> Result<device::InputsResult, RpcError> {
        let state = self.engine.snapshot();
        let inputs = input_sources(&state)?;
        Ok(device::InputsResult {
            revision: state.revision,
            inputs,
        })
    }

    pub(super) async fn device_latencies(&self) -> Result<device::LatenciesResult, RpcError> {
        let state = self.engine.snapshot();
        let names: BTreeSet<String> = state
            .model
            .mixes
            .iter()
            .filter_map(|mix| {
                mix.outputs.first().map(|output| {
                    // clone: the latency reader owns its requested node-name set.
                    output.node_name.clone()
                })
            })
            .collect();
        let reports = self
            .engine
            .reader()
            .reported_sink_latencies(&names)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|report| names.contains(&report.node_name))
            .filter_map(|report| {
                Some((
                    wire::observed::node_name(&report.node_name)?,
                    wire::observed::latency_report(report.minimum_ms, report.maximum_ms)?,
                ))
            })
            .collect();
        Ok(device::LatenciesResult {
            reports: BoundedMap::new(reports).map_err(|_| internal())?,
        })
    }

    pub(super) async fn store_restore(
        &self,
        params: store_dto::RestoreParams,
    ) -> Result<store_dto::StatusResult, RpcError> {
        let result = self
            .engine
            .restore_backup(params.store)
            .await
            .map_err(|error| error.to_rpc())?;
        let persistence = self.engine.persistence().ok_or_else(internal)?;
        let status = persistence
            .as_slice()
            .iter()
            .find(|status| status.store() == params.store)
            .cloned() // clone: response owns the selected status row.
            .ok_or_else(internal)?;
        Ok(store_dto::StatusResult {
            revision: result.after.revision,
            status,
        })
    }

    pub(super) fn diagnostics_get(&self) -> Result<diagnostics_dto::AudioDiagnostics, RpcError> {
        let state = self.engine.snapshot();
        let persistence = self.engine.persistence().ok_or_else(internal)?;
        let device_rows_omitted = device_rows_omitted(&state)?;
        self.diagnostics
            .snapshot(
                &state,
                &persistence,
                self.hub.counters(),
                device_rows_omitted,
                self.meter.watch_count(),
                self.meter.monitor_failures(),
                self.meter.scope_taps(),
            )
            .map_err(|error| error.to_rpc())
    }

    pub(super) fn control_list(&self) -> Result<control::ListResult, RpcError> {
        let state = self.engine.snapshot();
        Ok(control::ListResult {
            revision: state.revision,
            controls: control_rows(&state)?,
        })
    }

    pub(super) async fn device_key_action(
        &self,
        params: device::KeyActionParams,
    ) -> Result<device::KeyActionResult, RpcError> {
        let outcome = self
            .engine
            .device_key_action(params)
            .await
            .map_err(|error| error.to_rpc())?;
        let (volume, muted) = match outcome.state {
            Some(state) => (
                Some(
                    myxstream_ipc::dto::audio::values::Unit::new(state.volume)
                        .ok_or_else(internal)?,
                ),
                Some(state.muted),
            ),
            None => (None, None),
        };
        Ok(device::KeyActionResult {
            revision: self.engine.snapshot().revision,
            device: myxstream_ipc::dto::audio::values::NodeName::new(outcome.device)
                .map_err(|_| internal())?,
            output: myxstream_ipc::dto::audio::values::NodeName::new(outcome.sink)
                .map_err(|_| internal())?,
            applied: outcome.applied,
            volume,
            muted,
        })
    }

    pub(super) async fn control_adjust(
        &self,
        params: control::AdjustParams,
    ) -> Result<control::ControlResult, RpcError> {
        let target = params.target.0.clone(); // clone: reply lookup retains the strict request target after actor admission.
        let result = self
            .engine
            .control_adjust(params)
            .await
            .map_err(|error| error.to_rpc())?;
        control_result(&result, &target).map_err(defect)
    }

    pub(super) async fn control_set_volume(
        &self,
        params: control::SetVolumeParams,
    ) -> Result<control::ControlResult, RpcError> {
        let target = params.target.0.clone(); // clone: reply lookup retains the strict request target after actor admission.
        let result = self
            .engine
            .control_set_volume(params)
            .await
            .map_err(|error| error.to_rpc())?;
        control_result(&result, &target).map_err(defect)
    }

    pub(super) async fn control_toggle_mute(
        &self,
        params: control::TargetParams,
    ) -> Result<control::ControlResult, RpcError> {
        let target = params.target.0.clone(); // clone: reply lookup retains the request target.
        let result = self
            .engine
            .control_toggle_mute(params)
            .await
            .map_err(|error| error.to_rpc())?;
        control_result(&result, &target).map_err(defect)
    }

    pub(super) async fn control_set_mute(
        &self,
        params: control::SetMuteParams,
    ) -> Result<control::SetMuteResult, RpcError> {
        let target = params.target.0.clone(); // clone: reply lookup retains the request target.
        let result = self
            .engine
            .control_set_mute(params)
            .await
            .map_err(|error| error.to_rpc())?;
        let row = control_result(&result, &target).map_err(defect)?;
        Ok(control::SetMuteResult {
            revision: row.revision,
            control: row.control,
            previous_muted: result.previous_muted.ok_or_else(internal)?,
        })
    }

    pub(super) async fn control_toggle_route(
        &self,
        params: control::ToggleRouteParams,
    ) -> Result<control::ControlResult, RpcError> {
        let target = myxstream_ipc::dto::audio::target::ControlTarget::from(
            params.target.clone(), // clone: reply lookup retains the request target.
        );
        let result = self
            .engine
            .control_toggle_route(params)
            .await
            .map_err(|error| error.to_rpc())?;
        control_result(&result, &target).map_err(defect)
    }

    pub(super) fn channel_list(&self) -> Result<channel::ListResult, RpcError> {
        let state = self.engine.snapshot();
        Ok(channel::ListResult {
            revision: state.revision,
            channels: channels(&state)?,
        })
    }

    pub(super) fn mix_list(&self) -> Result<mix::ListResult, RpcError> {
        let state = self.engine.snapshot();
        Ok(mix::ListResult {
            revision: state.revision,
            mixes: mixes(&state)?,
        })
    }

    pub(super) fn route_list(&self) -> Result<route::ListResult, RpcError> {
        let state = self.engine.snapshot();
        Ok(route::ListResult {
            revision: state.revision,
            routes: routes(&state)?,
        })
    }

    pub(super) fn settings_get(&self) -> Result<settings::SettingsResult, RpcError> {
        let state = self.engine.snapshot();
        Ok(settings::SettingsResult {
            revision: state.revision,
            settings: settings_value(&state)?,
        })
    }

    pub(super) fn status(&self) -> Result<mixer::StatusResult, RpcError> {
        let state = self.engine.snapshot();
        Ok(mixer::StatusResult {
            revision: state.revision,
            channels: wire::entity::len(state.model.channels.len(), "channels").map_err(defect)?,
            mixes: wire::entity::len(state.model.mixes.len(), "mixes").map_err(defect)?,
            routes: wire::entity::len(state.model.cells.len(), "routes").map_err(defect)?,
            backend: mixer::AudioBackend::Pipewire,
            realtime: wire::state::realtime(self.engine.realtime()),
            limits: MixerLimits,
        })
    }

    pub(super) async fn snapshot(&self) -> Result<MixerSnapshot, RpcError> {
        let state = self.engine.snapshot();
        let reader = self.engine.reader();
        let outputs = output_devices(&state)?;
        let inputs = input_sources(&state)?;
        let hidden_devices = hidden_devices(&state)?;
        let (streams, streams_truncated) = stream_rows(&*reader, &state).await?;
        let profile::ListResult {
            active_profile_id,
            profiles,
            ..
        } = profiles(&state)?;
        let model = wire::entity::mixer_state(&state.model, |id| state.chain_state(id))
            .map_err(|_| internal())?;
        Ok(MixerSnapshot {
            revision: state.revision,
            channels: model.channels,
            mixes: model.mixes,
            routes: model.routes,
            settings: settings_value(&state)?,
            outputs,
            inputs,
            hidden_devices,
            streams,
            streams_truncated,
            active_profile_id,
            profiles,
            persistence: self.engine.persistence().ok_or_else(internal)?,
            limits: MixerLimits,
        })
    }

    pub(super) async fn channel_add(
        &self,
        params: channel::AddParams,
    ) -> Result<channel::ChannelResult, RpcError> {
        let id = params.id.as_str().to_owned();
        let result = self
            .engine
            .add_channel(params)
            .await
            .map_err(|error| error.to_rpc())?;
        channel_result(&result.after, &id).map_err(defect)
    }

    pub(super) async fn channel_update(
        &self,
        params: channel::UpdateParams,
    ) -> Result<channel::ChannelResult, RpcError> {
        let id = params.id.as_str().to_owned();
        let result = self
            .engine
            .update_channel(params)
            .await
            .map_err(|error| error.to_rpc())?;
        channel_result(&result.after, &id).map_err(defect)
    }

    pub(super) async fn channel_remove(
        &self,
        params: channel::RemoveParams,
    ) -> Result<channel::RemovedResult, RpcError> {
        let id = params.id.clone(); // clone: the reply retains the id after the request enters the actor.
        let result = self
            .engine
            .remove_channel(params)
            .await
            .map_err(|error| error.to_rpc())?;
        Ok(channel::RemovedResult {
            revision: result.after.revision,
            id,
        })
    }

    pub(super) async fn mix_create(
        &self,
        params: mix::CreateParams,
    ) -> Result<mix::MixResult, RpcError> {
        let id = params.id.as_str().to_owned();
        let result = self
            .engine
            .create_mix(params)
            .await
            .map_err(|error| error.to_rpc())?;
        mix_result(&result.after, &id).map_err(defect)
    }

    pub(super) async fn mix_update(
        &self,
        params: mix::UpdateParams,
    ) -> Result<mix::MixResult, RpcError> {
        let id = params.id.as_str().to_owned();
        let result = self
            .engine
            .update_mix(params)
            .await
            .map_err(|error| error.to_rpc())?;
        mix_result(&result.after, &id).map_err(defect)
    }

    pub(super) async fn mix_remove(
        &self,
        params: channel::RemoveParams,
    ) -> Result<channel::RemovedResult, RpcError> {
        let id = params.id.clone(); // clone: the reply retains the id after the request enters the actor.
        let result = self
            .engine
            .remove_mix(params)
            .await
            .map_err(|error| error.to_rpc())?;
        Ok(channel::RemovedResult {
            revision: result.after.revision,
            id,
        })
    }

    pub(super) async fn mix_set_limiter(
        &self,
        params: mix::SetLimiterParams,
    ) -> Result<mix::MixResult, RpcError> {
        let id = params.mix_id.as_str().to_owned();
        let result = self
            .engine
            .set_limiter(params)
            .await
            .map_err(|error| error.to_rpc())?;
        mix_result(&result.after, &id).map_err(defect)
    }

    pub(super) async fn mix_set_loudness(
        &self,
        params: mix::SetLoudnessParams,
    ) -> Result<mix::MixResult, RpcError> {
        let id = params.mix_id.as_str().to_owned();
        let result = self
            .engine
            .set_loudness(params)
            .await
            .map_err(|error| error.to_rpc())?;
        mix_result(&result.after, &id).map_err(defect)
    }

    pub(super) async fn mix_reset_loudness(
        &self,
        params: mix::MixIdParams,
    ) -> Result<mix::MixIdResult, RpcError> {
        self.engine
            .reset_loudness(params.mix_id.as_str())
            .await
            .map_err(|error| error.to_rpc())?;
        Ok(mix::MixIdResult {
            mix_id: params.mix_id,
        })
    }

    pub(super) async fn mix_set_output(
        &self,
        params: mix::SetOutputParams,
    ) -> Result<mix::MixResult, RpcError> {
        let id = params.mix_id.as_str().to_owned();
        let result = self
            .engine
            .set_output(params)
            .await
            .map_err(|error| error.to_rpc())?;
        mix_result(&result.after, &id).map_err(defect)
    }

    pub(super) async fn mix_set_output_delay(
        &self,
        params: mix::SetOutputDelayParams,
    ) -> Result<mix::MixResult, RpcError> {
        let id = params.mix_id.as_str().to_owned();
        let result = self
            .engine
            .set_output_delay(params)
            .await
            .map_err(|error| error.to_rpc())?;
        mix_result(&result.after, &id).map_err(defect)
    }

    pub(super) async fn mix_set_output_volume(
        &self,
        params: mix::SetOutputVolumeParams,
    ) -> Result<mix::OutputVolumeResult, RpcError> {
        let id = params.mix_id.as_str().to_owned();
        let result = self
            .engine
            .set_output_volume(params)
            .await
            .map_err(|error| error.to_rpc())?;
        let mix = mix_result(&result.after, &id).map_err(defect)?.mix;
        let device = result.device.as_ref().ok_or_else(internal)?;
        let device = wire::observed::output_device(
            &device.name,
            Some(&device.description),
            Some(device.state.volume),
            Some(device.state.muted),
            Some(&id),
        )
        .map_err(defect)?
        .ok_or_else(internal)?;
        Ok(mix::OutputVolumeResult {
            revision: result.after.revision,
            mix,
            device,
        })
    }

    pub(super) async fn mix_set_output_muted(
        &self,
        params: mix::SetOutputMutedParams,
    ) -> Result<mix::OutputMutedResult, RpcError> {
        let id = params.mix_id.as_str().to_owned();
        let result = self
            .engine
            .set_output_muted(params)
            .await
            .map_err(|error| error.to_rpc())?;
        let mix = mix_result(&result.after, &id).map_err(defect)?.mix;
        let device = result
            .device
            .as_ref()
            .map(|device| {
                wire::observed::output_device(
                    &device.name,
                    Some(&device.description),
                    Some(device.state.volume),
                    Some(device.state.muted),
                    Some(&id),
                )
                .map_err(defect)
                .and_then(|value| value.ok_or_else(internal))
            })
            .transpose()?;
        Ok(mix::OutputMutedResult {
            revision: result.after.revision,
            mix,
            device,
        })
    }

    pub(super) async fn mix_play_test_click(
        &self,
        params: mix::MixIdParams,
    ) -> Result<mix::TestClickResult, RpcError> {
        let device = self
            .engine
            .play_test_click(params.mix_id.as_str())
            .await
            .map_err(|error| error.to_rpc())?;
        let device = wire::observed::node_name(&device).ok_or_else(internal)?;
        Ok(mix::TestClickResult {
            mix_id: params.mix_id,
            device,
        })
    }

    pub(super) async fn mix_align(&self) -> Result<mix::AlignResult, RpcError> {
        let result = self
            .engine
            .align_outputs()
            .await
            .map_err(|error| error.to_rpc())?;
        let observation = result.alignment.as_ref().ok_or_else(internal)?;
        let delays = observation
            .delays
            .iter()
            .map(|(id, delay)| {
                Ok((
                    AudioId::new(id).map_err(|_| internal())?,
                    AlignDelayMs::new(*delay).ok_or_else(internal)?,
                ))
            })
            .collect::<Result<Vec<_>, RpcError>>()?;
        let names: std::collections::BTreeSet<&str> = observation
            .delays
            .iter()
            .filter_map(|(id, _)| {
                result
                    .after
                    .model
                    .mixes
                    .iter()
                    .find(|mix| mix.id == *id)
                    .and_then(|mix| mix.outputs.first())
                    .map(|output| output.node_name.as_str())
            })
            .collect();
        let reports = observation
            .reports
            .iter()
            .filter(|report| names.contains(report.node_name.as_str()))
            .map(|report| {
                Ok((
                    wire::observed::node_name(&report.node_name).ok_or_else(internal)?,
                    wire::observed::latency_report(report.minimum_ms, report.maximum_ms)
                        .ok_or_else(internal)?,
                ))
            })
            .collect::<Result<Vec<_>, RpcError>>()?;
        Ok(mix::AlignResult {
            revision: result.after.revision,
            delays_ms: BoundedMap::new(delays).map_err(|_| internal())?,
            reports: BoundedMap::new(reports).map_err(|_| internal())?,
        })
    }

    pub(super) async fn route_set(
        &self,
        params: route::SetParams,
    ) -> Result<route::RouteResult, RpcError> {
        let channel_id = params.channel_id.as_str().to_owned();
        let mix_id = params.mix_id.as_str().to_owned();
        let result = self
            .engine
            .set_route(params)
            .await
            .map_err(|error| error.to_rpc())?;
        route_result(&result.after, &channel_id, &mix_id).map_err(defect)
    }

    pub(super) async fn route_clear(
        &self,
        params: route::RouteKeyParams,
    ) -> Result<route::ClearResult, RpcError> {
        let channel_id = params.channel_id.clone(); // clone: the reply owns both keys after actor admission.
        let mix_id = params.mix_id.clone(); // clone: the reply owns both keys after actor admission.
        let result = self
            .engine
            .clear_route(params)
            .await
            .map_err(|error| error.to_rpc())?;
        let removed = result.before.model.cells.len() != result.after.model.cells.len();
        Ok(route::ClearResult {
            revision: result.after.revision,
            channel_id,
            mix_id,
            removed,
        })
    }

    pub(super) fn ducking_list(&self) -> Result<ducking::ListResult, RpcError> {
        let state = self.engine.snapshot();
        let rows = state
            .model
            .cells
            .iter()
            .filter_map(|cell| cell.ducking.as_ref().map(|record| (cell, record)))
            .map(|(cell, record)| {
                Ok(ducking::DuckingRow {
                    channel_id: AudioId::new(&cell.channel_id).map_err(|_| internal())?,
                    mix_id: AudioId::new(&cell.mix_id).map_err(|_| internal())?,
                    ducking: wire::entity::ducking(record).map_err(defect)?,
                    gain_reduction_db: myxstream_ipc::types::Float::new(
                        self.engine
                            .ducking_reduction(&cell.channel_id, &cell.mix_id),
                    )
                    .ok_or_else(internal)?,
                })
            })
            .collect::<Result<Vec<_>, RpcError>>()?;
        Ok(ducking::ListResult {
            revision: state.revision,
            ducking: BoundedVec::new(rows).map_err(|_| internal())?,
        })
    }

    pub(super) async fn ducking_set(
        &self,
        params: ducking::SetParams,
    ) -> Result<route::RouteResult, RpcError> {
        let channel_id = params.channel_id.as_str().to_owned();
        let mix_id = params.mix_id.as_str().to_owned();
        let result = self
            .engine
            .set_ducking(params)
            .await
            .map_err(|error| error.to_rpc())?;
        route_result(&result.after, &channel_id, &mix_id).map_err(defect)
    }

    pub(super) async fn ducking_clear(
        &self,
        params: route::RouteKeyParams,
    ) -> Result<route::RouteResult, RpcError> {
        let channel_id = params.channel_id.as_str().to_owned();
        let mix_id = params.mix_id.as_str().to_owned();
        let result = self
            .engine
            .clear_ducking(params)
            .await
            .map_err(|error| error.to_rpc())?;
        route_result(&result.after, &channel_id, &mix_id).map_err(defect)
    }

    pub(super) fn effect_list(
        &self,
        params: &effect::ListParams,
    ) -> Result<effect::ListResult, RpcError> {
        let state = self.engine.snapshot();
        if let Some(id) = params.channel_id.as_ref()
            && !state
                .model
                .channels
                .iter()
                .any(|channel| channel.id == id.as_str())
        {
            return Err(AudioError::NoSuchChannel {
                id: id.as_str().to_owned(),
            }
            .to_rpc());
        }
        let chains = state
            .model
            .channels
            .iter()
            .filter(|channel| {
                params
                    .channel_id
                    .as_ref()
                    .is_none_or(|id| id.as_str() == channel.id)
            })
            .map(|channel| effect_chain(&state, &channel.id).map_err(defect))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(effect::ListResult {
            revision: state.revision,
            chains: BoundedVec::new(chains).map_err(|_| internal())?,
        })
    }

    pub(super) async fn effect_set_chain(
        &self,
        params: effect::SetChainParams,
    ) -> Result<effect::ChainResult, RpcError> {
        let id = params.channel_id.as_str().to_owned();
        let result = self
            .engine
            .set_effect_chain(params)
            .await
            .map_err(|error| error.to_rpc())?;
        chain_result(&result.after, &id).map_err(defect)
    }

    pub(super) async fn effect_reorder(
        &self,
        params: effect::ReorderParams,
    ) -> Result<effect::ChainResult, RpcError> {
        let id = params.channel_id.as_str().to_owned();
        let result = self
            .engine
            .reorder_effects(params)
            .await
            .map_err(|error| error.to_rpc())?;
        chain_result(&result.after, &id).map_err(defect)
    }

    pub(super) async fn effect_undo(
        &self,
        params: effect::HistoryParams,
    ) -> Result<effect::ChainResult, RpcError> {
        let id = params.channel_id.as_str().to_owned();
        let result = self
            .engine
            .undo_effects(params)
            .await
            .map_err(|error| error.to_rpc())?;
        chain_result(&result.after, &id).map_err(defect)
    }

    pub(super) async fn effect_redo(
        &self,
        params: effect::HistoryParams,
    ) -> Result<effect::ChainResult, RpcError> {
        let id = params.channel_id.as_str().to_owned();
        let result = self
            .engine
            .redo_effects(params)
            .await
            .map_err(|error| error.to_rpc())?;
        chain_result(&result.after, &id).map_err(defect)
    }

    pub(super) fn profile_list(&self) -> Result<profile::ListResult, RpcError> {
        profiles(&self.engine.snapshot())
    }

    pub(super) async fn profile_save(
        &self,
        params: profile::NameParams,
    ) -> Result<profile::ProfileResult, RpcError> {
        let id = params.id.as_str().to_owned();
        let timestamp = myxstream_core::timestamp::Timestamp::new(time::OffsetDateTime::now_utc())
            .and_then(myxstream_core::timestamp::Timestamp::format_rfc3339)
            .map_err(|_| internal())?;
        let result = self
            .engine
            .save_profile(params, timestamp)
            .await
            .map_err(|error| error.to_rpc())?;
        profile_result(&result.after, &id)
    }

    pub(super) async fn profile_load(
        &self,
        params: profile::IdParams,
    ) -> Result<profile::ProfileResult, RpcError> {
        let id = params.id.as_str().to_owned();
        let result = self
            .engine
            .load_profile(params)
            .await
            .map_err(|error| error.to_rpc())?;
        profile_result(&result.after, &id)
    }

    pub(super) async fn profile_rename(
        &self,
        params: profile::NameParams,
    ) -> Result<profile::ProfileResult, RpcError> {
        let id = params.id.as_str().to_owned();
        let result = self
            .engine
            .rename_profile(params)
            .await
            .map_err(|error| error.to_rpc())?;
        profile_result(&result.after, &id)
    }

    pub(super) async fn profile_remove(
        &self,
        params: channel::RemoveParams,
    ) -> Result<profile::RemoveResult, RpcError> {
        let id = params.id.clone(); // clone: the reply keeps the id consumed by the engine request.
        let result = self
            .engine
            .remove_profile(params)
            .await
            .map_err(|error| error.to_rpc())?;
        Ok(profile::RemoveResult {
            revision: result.after.revision,
            id,
            active_profile_id: result
                .after
                .profiles
                .active_profile_id
                .as_deref()
                .map(AudioId::new)
                .transpose()
                .map_err(|_| internal())?,
        })
    }

    pub(super) async fn stream_list(&self) -> Result<stream::ListResult, RpcError> {
        let state = self.engine.snapshot();
        let (streams, truncated) = stream_rows(&*self.engine.reader(), &state).await?;
        Ok(stream::ListResult {
            revision: state.revision,
            streams,
            truncated,
        })
    }

    pub(super) async fn stream_assign(
        &self,
        mut params: stream::AssignParams,
    ) -> Result<stream::AssignResult, RpcError> {
        // The System channel holds no pins, so assigning to `system`
        // is the unpin; the result carries the normalised `null`.
        params.channel_id = params.channel_id.filter(|id| id.as_str() != "system");
        let app = params.app.0.clone(); // clone: the result echoes the key after actor admission.
        let channel_id = params.channel_id.clone(); // clone: the result echoes the optional target.
        let result = self
            .engine
            .assign_stream(params)
            .await
            .map_err(|error| error.to_rpc())?;
        Ok(stream::AssignResult {
            revision: result.after.revision,
            app,
            channel_id,
        })
    }

    pub(super) async fn settings_update(
        &self,
        params: settings::UpdateParams,
    ) -> Result<settings::SettingsResult, RpcError> {
        // A hidden list that would not fit its
        // share of `app.toml` is refused before anything changes.
        if let Some(names) = params
            .audio
            .as_ref()
            .and_then(|audio| audio.get().hidden_devices.as_ref())
        {
            let names: Vec<String> = names
                .as_slice()
                .iter()
                .map(|name| name.as_str().to_owned())
                .collect();
            if AppSettingsDocument::hidden_devices_toml_len(&names).is_err() {
                return Err(RpcError::invalid_params(
                    &JsonPointer::root().key("audio").key("hiddenDevices"),
                    Reason::TooLong,
                ));
            }
        }
        let result = self
            .engine
            .update_settings(params)
            .await
            .map_err(|error| error.to_rpc())?;
        Ok(settings::SettingsResult {
            revision: result.after.revision,
            settings: settings_value(&result.after)?,
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the exhaustive method-class ordering table is clearest in one dispatcher"
    )]
    pub(super) fn notify_commit(hub: &Hub<Topic>, result: &CommitResult) -> Result<(), RpcError> {
        let revision = result.after.revision;
        match &result.kind {
            MutationKind::ChannelRemove => {
                notify_route_removals(hub, result)?;
                notify_route_changes(hub, result)?;
                notify_channel_removals(hub, result)?;
            }
            MutationKind::MixCreate => {
                notify_mix_changes(hub, result, None)?;
                notify_route_changes(hub, result)?;
            }
            MutationKind::MixUpdate { target } => {
                notify_mix_changes(hub, result, Some(target))?;
            }
            MutationKind::MixRemove => {
                notify_route_removals(hub, result)?;
                notify_mix_removals(hub, result)?;
            }
            MutationKind::RouteClear => notify_route_removals(hub, result)?,
            MutationKind::RouteSet => notify_route_changes(hub, result)?,
            MutationKind::ChannelAdd | MutationKind::ChannelUpdate | MutationKind::StreamAssign => {
                notify_channel_changes(hub, result)?;
            }
            MutationKind::MixSetOutput
            | MutationKind::MixSetOutputDelay
            | MutationKind::MixSetOutputMuted
            | MutationKind::MixSetLimiter
            | MutationKind::MixSetLoudness
            | MutationKind::OutputPolicy
            | MutationKind::AlignOutputs => notify_mix_changes(hub, result, None)?,
            MutationKind::DuckingSet | MutationKind::DuckingClear => {
                notify_route_changes(hub, result)?;
            }
            MutationKind::EffectChange => notify_channel_changes(hub, result)?,
            MutationKind::ProfileLoad => notify_wholesale_profile_change(hub, result)?,
            MutationKind::ProfileRemove if result.fallback_profiles.is_some() => {
                let revision = result.after.revision;
                publish::<notifications::MixerInvalidated>(
                    hub,
                    &notifications::RevisionParams { revision },
                );
                publish::<notifications::ControlInvalidated>(
                    hub,
                    &notifications::RevisionParams { revision },
                );
                if let Some(fallback_profiles) = &result.fallback_profiles {
                    let mut fallback = result.after.as_ref().clone(); // clone: the fallback-loaded view is exposed before deletion.
                    fallback.profiles = Arc::clone(fallback_profiles); // clone: the intermediate notification shares the fallback-loaded collection.
                    notify_profiles(hub, &fallback)?;
                }
            }
            MutationKind::ProfileSave
            | MutationKind::ProfileRename
            | MutationKind::ProfileRemove => notify_profiles(hub, &result.after)?,
            MutationKind::DeviceWrite
            | MutationKind::DevicesChanged
            | MutationKind::StreamsChanged
            | MutationKind::SettingsUpdate
            | MutationKind::None => {}
            MutationKind::StoreRestore(event) => match event.store {
                myxstream_core::roots::inventory::Store::Mixer => {
                    publish::<notifications::MixerInvalidated>(
                        hub,
                        &notifications::RevisionParams { revision },
                    );
                }
                myxstream_core::roots::inventory::Store::MixerProfiles => {
                    publish::<notifications::ProfileListChanged>(hub, &profiles(&result.after)?);
                }
                myxstream_core::roots::inventory::Store::AppSettings => {}
                _ => return Err(internal()),
            },
        }
        if settings_differ(&result.before, &result.after) {
            publish::<notifications::SettingsChanged>(
                hub,
                &settings::SettingsResult {
                    revision,
                    settings: settings_value(&result.after)?,
                },
            );
        }
        if !matches!(
            result.kind,
            MutationKind::ProfileSave
                | MutationKind::ProfileLoad
                | MutationKind::ProfileRename
                | MutationKind::ProfileRemove
        ) && profile_dirty(&result.before) != profile_dirty(&result.after)
        {
            notify_profiles(hub, &result.after)?;
        }
        let mut hidden_published = notify_visibility(hub, &result.before, &result.after)?;
        for observed in &result.device_changes {
            // A hidden device gets only its `device.hidden*` row, and only
            // when the row itself changes: it connects, disconnects or is
            // renamed, never for its attached mix or volume.
            if result.after.is_hidden(&observed.name) {
                if hidden_row(&result.before, &observed.name)
                    != hidden_row(&result.after, &observed.name)
                    && hidden_published.insert(observed.name.as_str())
                {
                    notify_hidden_row(hub, &result.after, &observed.name);
                }
                continue;
            }
            if observed.removed {
                if let Some(name) = wire::observed::node_name(&observed.name) {
                    if observed.input {
                        publish::<notifications::DeviceInputRemoved>(
                            hub,
                            &notifications::NameRemovedParams { revision, name },
                        );
                    } else {
                        publish::<notifications::DeviceOutputRemoved>(
                            hub,
                            &notifications::NameRemovedParams { revision, name },
                        );
                    }
                }
                continue;
            }
            if observed.input {
                if let Some(source) =
                    wire::observed::input_source(&observed.name, observed.description.as_deref())
                {
                    publish::<notifications::DeviceInputChanged>(
                        hub,
                        &notifications::InputChangedParams { revision, source },
                    );
                }
                continue;
            }
            if let Some(device) = wire::observed::output_device(
                &observed.name,
                observed.description.as_deref(),
                observed.state.map(|state| state.volume),
                observed.state.map(|state| state.muted),
                output_owner(&result.after.model, &observed.name),
            )
            .map_err(defect)?
            {
                publish::<notifications::DeviceOutputChanged>(
                    hub,
                    &notifications::OutputChangedParams { revision, device },
                );
            }
        }
        if let Some(observed) = &result.device
            && !result.after.is_hidden(&observed.name)
            && let Some(device) = wire::observed::output_device(
                &observed.name,
                Some(&observed.description),
                Some(observed.state.volume),
                Some(observed.state.muted),
                output_owner(&result.after.model, &observed.name),
            )
            .map_err(defect)?
        {
            publish::<notifications::DeviceOutputChanged>(
                hub,
                &notifications::OutputChangedParams { revision, device },
            );
        }
        notify_stream_changes(hub, result)?;
        if result.kind == MutationKind::ProfileRemove && result.fallback_profiles.is_some() {
            notify_profiles(hub, &result.after)?;
        }
        Ok(())
    }
}
