//! Typed audiod method table over the engine surface.

//!
//! Child modules:
//! - `handlers`: RPC request handlers.
//! - `publishing`: commit notifications and topic ordering.
//! - `rows`: wire-row and device projections.
//! - `tests`: subject-grouped tests and shared fixtures.
use std::collections::BTreeSet;
use std::sync::Arc;

use myxstream_ipc::client::Method;
use myxstream_ipc::codec::{JsonPointer, MethodName, NoParams};
use myxstream_ipc::dto::audio::channel;
use myxstream_ipc::dto::audio::control;
use myxstream_ipc::dto::audio::device;
use myxstream_ipc::dto::audio::diagnostics as diagnostics_dto;
use myxstream_ipc::dto::audio::ducking;
use myxstream_ipc::dto::audio::effect;
use myxstream_ipc::dto::audio::meter as meter_dto;
use myxstream_ipc::dto::audio::mix;
use myxstream_ipc::dto::audio::mixer;
use myxstream_ipc::dto::audio::model::{
    DeviceKind, HiddenDevice, HiddenDevices, MAX_DEVICE_ROWS, MixerLimits, MixerSnapshot,
    Persistence, Profiles as WireProfiles, Settings, Streams, device_sort_key,
};
use myxstream_ipc::dto::audio::notifications;
use myxstream_ipc::dto::audio::profile;
use myxstream_ipc::dto::audio::route;
use myxstream_ipc::dto::audio::settings;
use myxstream_ipc::dto::audio::store as store_dto;
use myxstream_ipc::dto::audio::stream;
use myxstream_ipc::dto::audio::values::AtLeastOne;
use myxstream_ipc::dto::audio::values::{AlignDelayMs, BoundedMap};
use myxstream_ipc::dto::audio::{Notification, Topic};
use myxstream_ipc::error::{Reason, RpcError, ToRpc};
use myxstream_ipc::server::{ConnectionId, Hub, Methods, RegistryError, Service, TopicSet};
use myxstream_ipc::types::{AudioId, BoundedVec};
use myxstream_mixer::model::{Mix, MixerModel};
use myxstream_store::app_settings::{AppSettingsDocument, HiddenKind};

use crate::engine::{CommitResult, CommitSink, Handle, MutationKind, PinIndex, Snapshot};
use crate::error::AudioError;
use crate::wire;

mod handlers;
mod publishing;
mod rows;
#[cfg(feature = "bench")]
pub(crate) use rows::{benchmark_channel_changed, benchmark_control_changed};

use publishing::{
    channels, control_result, control_rows, mixes, notify_channel_changes, notify_channel_removals,
    notify_controls, notify_mix_changes, notify_mix_removals, notify_profiles,
    notify_route_changes, notify_route_removals, notify_stream_changes,
    notify_wholesale_profile_change, profile_dirty, profile_matches_model, publish, routes,
};
use rows::{
    chain_result, channel_result, defect, device_rows_omitted, effect_chain, hidden_devices,
    hidden_row, input_sources, internal, mix_result, notify_hidden_row, notify_visibility,
    output_devices, output_owner, profile_result, profiles, route_result, settings_differ,
    settings_value, stream_rows,
};

/// State shared by every IPC connection. The hub is retained here so a
/// handler can queue structural notifications before it returns its reply
/// to the server.
#[derive(Debug)]
pub(crate) struct AudioService {
    engine: Handle,
    hub: Hub<Topic>,
    diagnostics: crate::diagnostics::Diagnostics,
    meter: crate::meter::MeterSurface,
}

impl AudioService {
    pub(crate) fn new(engine: Handle, hub: Hub<Topic>, persistence: Persistence) -> Self {
        let diagnostics = crate::diagnostics::Diagnostics::new(engine.metrics(), engine.realtime());
        let meter = crate::meter::MeterSurface::new(
            hub.clone(), // clone: the meter task and service retain hub handles.
            &engine,
        );
        engine.install_commit_sink(Arc::new(RpcCommitSink {
            hub: hub.clone(),     // clone: the commit sink and diagnostics share the daemon hub.
            meter: meter.clone(), // clone: commits trigger watch-set reconciliation.
        }));
        if engine.persistence().is_none() {
            engine.install_persistence(persistence);
        }
        Self {
            engine,
            hub,
            diagnostics,
            meter,
        }
    }

    /// Installs the live meter plane once lifecycle has started the second
    /// `PipeWire` context.
    pub(crate) async fn install_meter_plane(
        &self,
        plane: Box<dyn myxstream_pw::MeterPlane>,
    ) -> bool {
        self.meter.install(plane).await
    }

    /// Lifecycle calls this before stopping the engine so the second
    /// `PipeWire` context is stopped and its owned task is joined.
    pub(crate) async fn stop_meters(&self) {
        self.meter.stop().await;
    }

    /// Applies a meter command from the lifecycle loop without waiting.
    pub(crate) fn apply_meter_command(&self, command: crate::engine::MeterCommand) {
        match command {
            crate::engine::MeterCommand::ResetLoudness { mix_id } => {
                self.meter.reset_loudness(mix_id);
            }
        }
    }
}

#[derive(Debug)]
struct RpcCommitSink {
    hub: Hub<Topic>,
    meter: crate::meter::MeterSurface,
}

impl CommitSink for RpcCommitSink {
    fn publish(&self, result: &CommitResult) {
        tracing::trace!(
            revision = result.after.revision.get(),
            changes = result.changes.len(),
            "publishing committed audio change"
        );
        if let Err(error) = AudioService::notify_commit(&self.hub, result) {
            tracing::error!(?error, "a committed audio notification failed conversion");
        }
        self.meter.reconcile();
    }

    fn publish_controls(&self, result: &CommitResult) {
        if let Err(error) = notify_controls(&self.hub, result) {
            tracing::error!(?error, "a committed control notification failed conversion");
        }
    }

    fn store_changed(
        &self,
        event: &crate::engine::persist::StoreEvent,
        revision: myxstream_ipc::types::Revision,
    ) {
        match wire::state::store_status(event.store, &event.path, event.health) {
            Ok(status) => publish::<notifications::StoreChanged>(
                &self.hub,
                &store_dto::StatusResult { revision, status },
            ),
            Err(error) => tracing::error!(?error, "a store status failed wire conversion"),
        }
    }
}

impl Service for AudioService {
    type Topic = Topic;

    fn subscriptions_changed(&self, connection: ConnectionId, topics: TopicSet<Topic>) {
        self.engine.device_demand(
            connection,
            topics.contains(Topic::Devices) || topics.contains(Topic::Controls),
        );
        self.meter
            .subscriptions_changed(connection, topics.contains(Topic::SelectedLevels));
    }

    fn connection_closed(&self, connection: ConnectionId) {
        self.engine.device_demand(connection, false);
        self.meter.connection_closed();
    }
}

/// Registers one method whose handler is a single `AudioService` call. The
/// closure's parameter type is what the server decodes, so it must agree
/// with the marker's `Params`. The shapes: no params, called synchronously
/// or awaited (`.await`); `AtLeastOne` params, unwrapped and awaited; any
/// other params, awaited.
macro_rules! register {
    ($methods:ident, $marker:ty, NoParams => $handler:ident()) => {
        $methods.register(
            <$marker as Method>::NAME,
            |service: Arc<AudioService>, _, NoParams {}| async move { service.$handler() },
        )?
    };
    ($methods:ident, $marker:ty, NoParams => $handler:ident().await) => {
        $methods.register(
            <$marker as Method>::NAME,
            |service: Arc<AudioService>, _, NoParams {}| async move { service.$handler().await },
        )?
    };
    ($methods:ident, $marker:ty, AtLeastOne<$params:ty> => $handler:ident) => {
        $methods.register(
            <$marker as Method>::NAME,
            |service: Arc<AudioService>, _, params: AtLeastOne<$params>| async move {
                service.$handler(params.into_inner()).await
            },
        )?
    };
    ($methods:ident, $marker:ty, $params:ty => $handler:ident) => {
        $methods.register(
            <$marker as Method>::NAME,
            |service: Arc<AudioService>, _, params: $params| async move {
                service.$handler(params).await
            },
        )?
    };
}

/// Registers every audiod method, the limiter, loudness and
/// controller methods included. The `system.*` built-ins are the server's.
pub(crate) fn methods() -> Result<Methods<AudioService>, RegistryError> {
    let mut methods = Methods::new();
    register!(methods, mixer::Snapshot, NoParams => snapshot().await);
    register!(methods, mixer::Status, NoParams => status());
    register!(methods, channel::List, NoParams => channel_list());
    register!(methods, channel::Add, channel::AddParams => channel_add);
    register!(methods, channel::Update, AtLeastOne<channel::UpdateParams> => channel_update);
    register!(methods, channel::Remove, channel::RemoveParams => channel_remove);
    register!(methods, mix::List, NoParams => mix_list());
    register!(methods, mix::Create, mix::CreateParams => mix_create);
    register!(methods, mix::Update, AtLeastOne<mix::UpdateParams> => mix_update);
    register!(methods, mix::Remove, channel::RemoveParams => mix_remove);
    register!(methods, mix::SetLimiter, mix::SetLimiterParams => mix_set_limiter);
    register!(methods, mix::SetLoudness, mix::SetLoudnessParams => mix_set_loudness);
    register!(methods, mix::ResetLoudness, mix::MixIdParams => mix_reset_loudness);
    register!(methods, mix::SetOutput, mix::SetOutputParams => mix_set_output);
    register!(methods, mix::SetOutputVolume, mix::SetOutputVolumeParams => mix_set_output_volume);
    register!(methods, mix::SetOutputMuted, mix::SetOutputMutedParams => mix_set_output_muted);
    register!(methods, mix::SetOutputDelay, mix::SetOutputDelayParams => mix_set_output_delay);
    register!(methods, mix::AlignOutputs, NoParams => mix_align().await);
    register!(methods, mix::PlayTestClick, mix::MixIdParams => mix_play_test_click);
    register!(methods, route::List, NoParams => route_list());
    register!(methods, route::Set, route::SetParams => route_set);
    register!(methods, route::Clear, route::RouteKeyParams => route_clear);
    register!(methods, ducking::List, NoParams => ducking_list());
    register!(methods, ducking::Set, ducking::SetParams => ducking_set);
    register!(methods, ducking::Clear, route::RouteKeyParams => ducking_clear);
    methods.register(
        <effect::List as Method>::NAME,
        |service: Arc<AudioService>, _, params: effect::ListParams| async move {
            service.effect_list(&params)
        },
    )?;
    register!(methods, effect::SetChain, effect::SetChainParams => effect_set_chain);
    register!(methods, effect::Reorder, effect::ReorderParams => effect_reorder);
    register!(methods, effect::Undo, effect::HistoryParams => effect_undo);
    register!(methods, effect::Redo, effect::HistoryParams => effect_redo);
    register!(methods, profile::List, NoParams => profile_list());
    register!(methods, profile::Save, profile::NameParams => profile_save);
    register!(methods, profile::Load, profile::IdParams => profile_load);
    register!(methods, profile::Rename, profile::NameParams => profile_rename);
    register!(methods, profile::Remove, channel::RemoveParams => profile_remove);
    register!(methods, stream::List, NoParams => stream_list().await);
    register!(methods, stream::Assign, stream::AssignParams => stream_assign);
    register!(methods, device::ListOutputs, NoParams => device_list_outputs());
    register!(methods, device::ListInputs, NoParams => device_list_inputs());
    register!(methods, device::Latencies, NoParams => device_latencies().await);
    register!(methods, device::KeyAction, device::KeyActionParams => device_key_action);
    register!(methods, settings::Get, NoParams => settings_get());
    register!(methods, settings::Update, AtLeastOne<settings::UpdateParams> => settings_update);
    register!(methods, control::List, NoParams => control_list());
    register!(methods, control::Adjust, control::AdjustParams => control_adjust);
    register!(methods, control::SetVolume, control::SetVolumeParams => control_set_volume);
    register!(methods, control::ToggleMute, control::TargetParams => control_toggle_mute);
    register!(methods, control::SetMute, control::SetMuteParams => control_set_mute);
    register!(methods, control::ToggleRoute, control::ToggleRouteParams => control_toggle_route);
    register!(methods, diagnostics_dto::Get, NoParams => diagnostics_get());
    methods.register(
        <meter_dto::Select as Method>::NAME,
        |service: Arc<AudioService>, connection, params: meter_dto::SelectParams| async move {
            service
                .meter
                .select(&connection, params)
                .await
                .map_err(|_| internal())
        },
    )?;
    // The documented 45 s is an admitted-work sizing guarantee, not
    // cancellation. The reply must describe the actor's real commit.
    register!(methods, store_dto::RestoreBackup, store_dto::RestoreParams => store_restore);
    Ok(methods)
}

#[cfg(test)]
mod tests;
