//! Frame notifications responsibilities.

use std::io::{self, Write};

use crate::wire::wire_invariant;

use super::{
    Arc, BTreeMap, BTreeSet, BrightnessCoalescer, CommitResult, CommitSink, DeckError, DeckTopic,
    DeviceId, DisplayHook, Hub, MethodName, Mutex, Notification, RestoredDevice, Revision,
    RuntimeView, Snapshot, VecDeque, device, engine, merge_store_health, notifications, publish,
};

#[derive(Clone, Debug)]
pub(super) struct RpcCommitSink {
    pub(super) hub: Hub<DeckTopic>,
}

pub(super) const FRAME_RECOVERY_BUDGET: usize = 192 * 1024;

#[derive(Default)]
struct FrameByteCount(usize);

impl Write for FrameByteCount {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct RpcFrameSink {
    pub(super) hub: Hub<DeckTopic>,
    // Mutex rationale: callbacks are synchronous and never
    // await, while one tiny lock must preserve each connection's recovery
    // cursor between the runtime actor's ticks; a channel would require a
    // second owner task merely to mutate this bounded bookkeeping.
    pub(super) recovery: Mutex<BTreeMap<myxstream_ipc::server::ConnectionId, FrameRecovery>>,
}

/// One connection's declared device for selected scrolling and level frames.
/// Ordinary N7 remains topic-wide; the server drops this slot with the
/// connection.
#[derive(Debug, Default)]
pub(super) struct FrameSelection(pub(super) Mutex<Option<myxstream_core::values::Id>>);

pub(super) fn selected_frame_device(
    connection: &myxstream_ipc::server::ConnectionHandle<DeckTopic>,
) -> Option<myxstream_core::values::Id> {
    connection.slot::<FrameSelection>().and_then(|selection| {
        selection
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone() // clone: the caller owns the selected device after releasing the connection lock.
    })
}

#[derive(Debug, Default)]
pub(super) struct FrameRecovery {
    pub(super) pending: VecDeque<myxstream_core::values::Id>,
    pub(super) cursor: usize,
}

impl RpcFrameSink {
    pub(super) fn new(hub: Hub<DeckTopic>) -> Self {
        Self {
            hub,
            recovery: Mutex::new(BTreeMap::new()),
        }
    }

    pub(super) fn method() -> Option<MethodName> {
        MethodName::new(notifications::DeviceFrame::NAME)
    }

    pub(super) fn frame_bytes(frame: &notifications::FrameParams) -> usize {
        // Allow for the JSON-RPC envelope without retaining a second
        // serialised copy of the frame payload.
        let mut bytes = FrameByteCount::default();
        serde_json::to_writer(&mut bytes, frame)
            .map_or(FRAME_RECOVERY_BUDGET, |()| bytes.0.saturating_add(128))
    }
}

impl crate::device_runtime::FrameSink for RpcFrameSink {
    fn frames_changed(
        &self,
        device: &myxstream_core::values::Id,
        frame: &notifications::FrameParams,
        selected_only: bool,
    ) {
        let Some(method) = Self::method() else {
            tracing::error!(
                method = notifications::DeviceFrame::NAME,
                "invalid frame notification name"
            );
            return;
        };
        if selected_only {
            for connection in self.hub.subscribers(DeckTopic::DeckDeviceFrames) {
                if selected_frame_device(&connection).as_ref() == Some(device) {
                    connection.push_realtime(
                        DeckTopic::DeckDeviceFrames,
                        device.as_str(),
                        &method,
                        frame,
                    );
                }
            }
        } else {
            self.hub
                .publish_realtime(DeckTopic::DeckDeviceFrames, device.as_str(), &method, frame);
        }
    }

    fn contained_faces_changed(&self) {
        let Some(method) = MethodName::new(notifications::ContainedFacesChanged::NAME) else {
            tracing::error!(
                method = notifications::ContainedFacesChanged::NAME,
                "invalid contained-face notification name"
            );
            return;
        };
        self.hub.publish_realtime(
            DeckTopic::DeckAuthoringFaces,
            "faces",
            &method,
            &notifications::ContainedFacesChangedParams {},
        );
    }

    fn selected_frames_wanted(&self, device: &myxstream_core::values::Id) -> bool {
        self.hub
            .subscribers(DeckTopic::DeckDeviceFrames)
            .iter()
            .any(|connection| {
                connection
                    .slot::<FrameSelection>()
                    .is_some_and(|selection| {
                        selection
                            .0
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .as_ref()
                            == Some(device)
                    })
            })
    }

    fn recovery_pending(&self) -> bool {
        if self.hub.has_subscribers(DeckTopic::DeckDeviceFrames) {
            return true;
        }
        self.recovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .any(|state| !state.pending.is_empty())
    }

    fn production_tick(
        &self,
        frames: &BTreeMap<myxstream_core::values::Id, notifications::FrameParams>,
        emitted: &BTreeSet<myxstream_core::values::Id>,
    ) {
        let Some(method) = Self::method() else {
            return;
        };
        let subscribers = self.hub.subscribers(DeckTopic::DeckDeviceFrames);
        let active = subscribers
            .iter()
            .map(myxstream_ipc::server::ConnectionHandle::id)
            .collect::<BTreeSet<_>>();
        let mut recovery = self
            .recovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        recovery.retain(|connection, _| active.contains(connection));
        for connection in subscribers {
            let state = recovery.entry(connection.id()).or_default();
            if connection.take_dropped(DeckTopic::DeckDeviceFrames) {
                let mut devices = frames.keys().cloned().collect::<VecDeque<_>>();
                let length = devices.len();
                if length != 0 {
                    devices.rotate_left(state.cursor % length);
                }
                state.pending = devices;
            }
            let mut budget = FRAME_RECOVERY_BUDGET;
            while let Some(device) = state.pending.pop_front() {
                let Some(frame) = frames.get(&device) else {
                    continue;
                };
                if emitted.contains(&device) {
                    state.cursor = next_frame_cursor(frames, &device);
                    continue;
                }
                let bytes = Self::frame_bytes(frame);
                if bytes > budget {
                    state.pending.push_front(device);
                    break;
                }
                budget = budget.saturating_sub(bytes);
                connection.push_realtime(
                    DeckTopic::DeckDeviceFrames,
                    device.as_str(),
                    &method,
                    frame,
                );
                state.cursor = next_frame_cursor(frames, &device);
            }
        }
    }
}

pub(super) fn next_frame_cursor(
    frames: &BTreeMap<myxstream_core::values::Id, notifications::FrameParams>,
    device: &myxstream_core::values::Id,
) -> usize {
    let length = frames.len();
    if length == 0 {
        return 0;
    }
    frames
        .keys()
        .position(|candidate| candidate == device)
        .map_or(0, |position| position.saturating_add(1) % length)
}

pub(super) fn settled_device(
    runtime: &dyn RuntimeView,
    snapshot: &Snapshot,
    device_id: &myxstream_core::values::Id,
    settlement: Option<&crate::engine::DeploymentSettlement>,
) -> Result<device::DeviceState, DeckError> {
    let device = runtime.device(snapshot, device_id)?;
    let mut parts = device.into_parts();
    let mut deployment = parts.deployment.into_parts();
    if let Some(settlement) = settlement {
        deployment.profile_id.clone_from(&settlement.profile_id);
        deployment.page_id.clone_from(&settlement.page_id);
        deployment
            .published_revision
            .clone_from(&settlement.published_revision);
    } else {
        deployment.profile_id = None;
        deployment.page_id = None;
        deployment.published_revision = None;
    }
    parts.deployment = device::Deployment::new(deployment)
        .map_err(|error| wire_invariant("settled_device", "Deployment", error.reason(), None))?;
    device::DeviceState::new(parts)
        .map_err(|error| wire_invariant("settled_device", "DeviceState", error.reason(), None))
}

#[derive(Clone, Debug)]
pub(super) struct RpcDisplayHook {
    pub(super) hub: Hub<DeckTopic>,
    pub(super) runtime: Arc<dyn RuntimeView>,
    pub(super) brightness: Arc<BrightnessCoalescer>,
}

impl RpcDisplayHook {
    /// The restored document in `after` is the device's settings:
    /// its brightness replaces the runtime's and any unpersisted one.
    pub(super) fn adopt_restored_settings(
        &self,
        after: &Snapshot,
        device_id: &myxstream_core::values::Id,
    ) {
        self.brightness.discard_pending(device_id);
        if let Some(brightness) = after
            .settings
            .get(device_id)
            .and_then(|document| u8::try_from(document.settings().brightness.get()).ok())
        {
            self.runtime.settings_restored(device_id, brightness);
        }
    }

    pub(super) fn publish_committed(
        &self,
        result: &CommitResult,
        settlement: Option<&crate::engine::DeploymentSettlement>,
    ) {
        let Some(device_id) = result.effects.device_id.as_ref() else {
            return;
        };
        if result.effects.settings_restored {
            self.adopt_restored_settings(&result.after, device_id.id());
        }
        if result.effects.device_removed {
            self.runtime.forget_device(device_id.id());
            self.brightness.prune_idle();
        }
        if result.changed || result.authoring_changed {
            self.runtime.catalog_changed(
                device_id.id().clone(), // clone: the runtime command outlives this callback.
                false,
                true,
            );
        }
        match settled_device(
            self.runtime.as_ref(),
            &result.after,
            device_id.id(),
            settlement,
        ) {
            Ok(device) => publish::<notifications::DeviceChanged>(
                &self.hub,
                &device::DeviceResult {
                    revision: result.notification_revision,
                    device,
                },
            ),
            Err(error) if result.effects.device_removed => {
                publish::<notifications::DeviceRemoved>(
                    &self.hub,
                    &notifications::DeviceRemovedParams {
                        revision: result.notification_revision,
                        // clone: the notification owns its device identifier.
                        device_id: device_id.clone(),
                    },
                );
                tracing::debug!(?error, "removed device no longer has a runtime projection");
            }
            Err(error) => tracing::error!(
                ?error,
                "a committed deck device notification failed conversion"
            ),
        }
    }
}

impl DisplayHook for RpcDisplayHook {
    fn committed(&self, result: &CommitResult) {
        self.publish_committed(result, None);
    }

    fn committed_with_settlement(
        &self,
        result: &CommitResult,
        settlement: Option<&crate::engine::DeploymentSettlement>,
    ) {
        self.publish_committed(result, settlement);
    }

    fn deployment_settled(
        &self,
        snapshot: &Arc<Snapshot>,
        settlement: &crate::engine::DeploymentSettlement,
        revision: Revision,
    ) {
        match settled_device(
            self.runtime.as_ref(),
            snapshot,
            settlement.device_id.id(),
            Some(settlement),
        ) {
            Ok(device) => publish::<notifications::DeviceChanged>(
                &self.hub,
                &device::DeviceResult { revision, device },
            ),
            Err(error) => tracing::error!(
                ?error,
                device_id = settlement.device_id.id().as_str(),
                "a settled deck deployment notification failed conversion"
            ),
        }
    }

    fn revoke_plugin_ownership(&self, result: &CommitResult, notified: bool) {
        if let Some(device_id) = result.effects.device_id.as_ref() {
            if result.effects.device_reset
                && let Err(error) = self
                    .runtime
                    .reset_device_state(&result.after, device_id.id())
            {
                tracing::error!(?error, "committed deck reset runtime cleanup failed");
            }
            self.runtime.catalog_changed(
                device_id.id().clone(), // clone: the runtime command outlives this callback.
                true,
                notified,
            );
        }
    }

    fn status_changed(&self, snapshot: &Arc<Snapshot>) {
        publish_status_changed(&self.hub, self.runtime.as_ref(), snapshot);
    }

    fn restored_devices(
        &self,
        before: &Snapshot,
        after: &Snapshot,
        settlements: &BTreeMap<myxstream_core::values::Id, crate::engine::DeploymentSettlement>,
    ) -> Vec<RestoredDevice> {
        let restored = &after.catalog.state().devices;
        let ids: BTreeSet<&myxstream_core::values::Id> = before
            .catalog
            .state()
            .devices
            .keys()
            .chain(restored.keys())
            .collect();
        // What clients hold, projected before the runtime adopts the reload.
        let previous = ids
            .iter()
            .filter_map(|id| {
                Some((
                    *id,
                    settled_device(self.runtime.as_ref(), before, id, settlements.get(id)).ok()?,
                ))
            })
            .collect::<BTreeMap<_, _>>();
        for (device_id, document) in &after.settings {
            if before
                .settings
                .get(device_id)
                .is_none_or(|earlier| earlier.settings() != document.settings())
            {
                self.adopt_restored_settings(after, device_id);
            }
        }
        ids.into_iter()
            .filter_map(|id| {
                if !restored.contains_key(id) {
                    // clone: the notification owns its device identifier.
                    return Some(RestoredDevice::Removed(DeviceId::new(id.clone())));
                }
                match settled_device(self.runtime.as_ref(), after, id, settlements.get(id)) {
                    Ok(device) => (previous.get(id) != Some(&device))
                        .then(|| RestoredDevice::Changed(Box::new(device))),
                    Err(error) => {
                        // No revision is reserved for a device that cannot
                        // be announced, so every revision is still notified.
                        tracing::error!(?error, "a restored deck device failed conversion");
                        None
                    }
                }
            })
            .collect()
    }

    fn restored(&self, device: RestoredDevice, revision: Revision) {
        match device {
            RestoredDevice::Changed(device) => publish::<notifications::DeviceChanged>(
                &self.hub,
                &device::DeviceResult {
                    revision,
                    device: *device,
                },
            ),
            RestoredDevice::Removed(device_id) => {
                self.runtime.forget_device(device_id.id());
                self.brightness.prune_idle();
                publish::<notifications::DeviceRemoved>(
                    &self.hub,
                    &notifications::DeviceRemovedParams {
                        revision,
                        device_id,
                    },
                );
            }
        }
    }
}

/// `deck.changed` for `snapshot`, at its revision, with the runtime status
/// and the catalogue's store health merged.
pub(super) fn publish_status_changed(
    hub: &Hub<DeckTopic>,
    runtime: &dyn RuntimeView,
    snapshot: &Snapshot,
) {
    match runtime
        .snapshot(snapshot)
        .and_then(|runtime| merge_store_health(runtime.status, snapshot))
    {
        Ok(status) => publish::<notifications::DeckChanged>(
            hub,
            &notifications::StatusChangedParams {
                revision: snapshot.revision,
                status,
            },
        ),
        Err(error) => tracing::error!(?error, "a deck status notification failed conversion"),
    }
}

impl CommitSink for RpcCommitSink {
    fn control_settings_changed(
        &self,
        target: &myxstream_actions::events::ControlSettingsTarget,
        snapshot: &engine::Snapshot,
    ) {
        use myxstream_core::values::Id;
        use myxstream_ipc::types::JsonObject;
        let (Ok(device), Ok(profile), Ok(control)) = (
            Id::new(target.device.as_str()),
            Id::new(&target.profile),
            Id::new(target.control.as_str()),
        ) else {
            return;
        };
        let Some(value) = snapshot.provider_control(&device, &profile, &control) else {
            return;
        };
        let (Ok(settings), Ok(resources)) = (
            JsonObject::from_serialize(&value.settings),
            JsonObject::from_serialize(&value.resources),
        ) else {
            return;
        };
        let key = format!("{}/{}", device.as_str(), control.as_str());
        let Some(method) = MethodName::new(notifications::ControlSettingsChanged::NAME) else {
            return;
        };
        self.hub.publish_realtime(
            DeckTopic::DeckControlSettings,
            &key,
            &method,
            &notifications::ControlSettingsChangedParams {
                device_id: myxstream_ipc::dto::deck::common::DeviceId::new(device),
                profile_id: profile,
                control_id: control,
                settings,
                resources,
            },
        );
    }

    fn publish(&self, result: &CommitResult) {
        let Some(device) = result.effects.device_id.as_ref() else {
            return;
        };
        match engine::authoring::head(&result.after, device.id()) {
            Ok(authoring) => publish::<notifications::AuthoringChanged>(
                &self.hub,
                &notifications::AuthoringChangedParams {
                    revision: result.notification_revision,
                    authoring,
                },
            ),
            Err(error) => tracing::error!(
                ?error,
                "a committed deck authoring notification failed conversion"
            ),
        }
    }
}
