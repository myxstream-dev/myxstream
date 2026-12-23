//! RPC, desktop, audio-peer, status, and device projections.
//!
//! `observations` covers desktop and audio peer observations applied to the runtime.
//! `projection` covers wire projections for device, backend and context status.

mod observations;
mod projection;

pub(crate) use projection::context_result;
#[cfg(test)]
pub(super) use projection::{artwork_class, descriptor_id, project_context_history};
pub(super) use projection::{count, device_types, invariant, project_device, project_status};

use super::{
    ActionUuid, Arc, ArtworkClass, BTreeMap, BTreeSet, BackendState, BackendStatus, BoundedVec,
    Capabilities, CommitResult, ComposedFrames, ContextDecision, ContextDecisionParts, ContextMode,
    ContextTransition, ContextTransitionParts, ControlTestContext, ControlTestPolicy,
    ControlTestResult, ControlTestResultParts, Count, DeckError, DeckInfo, Deployment,
    DeploymentDetail, DeploymentParts, DesktopRuntime, DesktopSnapshot, DesktopSnapshotNeeds,
    DeviceId, DeviceRuntime, DeviceState, DeviceStateParts, DeviceTypeId, DialImage, Digest,
    DisplayMode, DisplayPolicy, DisplayState, DisplayStatus, DisplayStatusParts, Duration,
    ExternalText, FLASH_BRIGHTNESS, FrameSink, FrameSource, Handle, IdentifyRecord, IdentifyState,
    IdleIdentify, Int, LiveSlot, LiveSlots, Name, OperationalState, RuntimeControl,
    RuntimeDiagnosticsSnapshot, RuntimeSnapshot, RuntimeView, SelectionSource, Sentence,
    SetupSurfaces, SlotRef, Snapshot, TestOutcome, Text, UniqueVec, WireSlotKind, device,
    normalise_external, oneshot, status,
};

use myxstream_deck_model::codec::deck_state::Control as StoredControl;
use myxstream_ipc::error::Reason;

use crate::desktop::AI_USAGE_INTERVAL;
use crate::wire::wire_invariant;

impl DeviceRuntime {
    /// Installs the desktop observation seam used by the editor's bounded
    /// System Information test. Lifecycle calls this once before serving.
    pub(crate) fn install_control_test_desktop(
        &self,
        desktop: Arc<dyn crate::desktop::DesktopIntegration>,
    ) {
        if let Ok(mut installed) = self.control_test_desktop.lock() {
            *installed = Some(desktop);
        }
    }
}

impl RuntimeView for DeviceRuntime {
    fn install_frame_sink(&self, sink: Arc<dyn FrameSink>) {
        self.frame_sink.send_replace(Some(sink));
        if let Ok(mut state) = self.mutable() {
            let devices = state.frames.keys().cloned().collect::<Vec<_>>();
            for device in devices {
                state.frame_coalescer.changed(&device);
            }
        }
        let _queued_or_stopping = self.controls.send(RuntimeControl::FramesChanged);
    }

    fn frame_subscriptions_changed(&self) {
        let _queued_or_stopping = self.controls.send(RuntimeControl::FrameSubscriber);
    }

    fn set_reduced_motion(&self, reduced: bool) -> crate::rpc::RenderFuture<'_, ()> {
        Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            self.controls
                .send(RuntimeControl::SetReducedMotion { reduced, reply })
                .map_err(|_| DeckError::Disconnected)?;
            answer.await.map_err(|_| DeckError::Disconnected)
        })
    }

    fn set_follow_theme(&self, follow_theme: bool) -> crate::rpc::RenderFuture<'_, ()> {
        Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            self.controls
                .send(RuntimeControl::SetFollowTheme {
                    follow_theme,
                    reply,
                })
                .map_err(|_| DeckError::Disconnected)?;
            answer.await.map_err(|_| DeckError::Disconnected)
        })
    }

    fn snapshot(&self, snapshot: &Snapshot) -> Result<RuntimeSnapshot, DeckError> {
        let mut result = self.projection.snapshot(snapshot)?;
        let mut state = self.mutable()?;
        let mut status_parts = result.status.into_parts();
        status_parts.session_lock = state.session_lock;
        status_parts.audio.link = state.audio_link;
        status_parts.theme_digest = state.theme_digest.clone(); // clone: the status snapshot owns the current immutable digest.
        status_parts.desktop_theme = self.desktop_theme;
        status_parts.follow_theme = self.follow_theme.load(std::sync::atomic::Ordering::Acquire);
        result.status = status::DeckStatus::new(status_parts)
            .map_err(|error| wire_invariant("snapshot", "DeckStatus", error.reason(), None))?;
        let devices = result
            .devices
            .into_vec()
            .into_iter()
            .map(|device| self.decorate(snapshot, device, &mut state))
            .collect::<Result<Vec<_>, _>>()?;
        result.devices = BoundedVec::new(devices).map_err(|_| DeckError::TooManyDevices)?;
        Ok(result)
    }

    fn device(
        &self,
        snapshot: &Snapshot,
        device_id: &myxstream_core::values::Id,
    ) -> Result<DeviceState, DeckError> {
        let value = self.projection.device(snapshot, device_id)?;
        let mut state = self.mutable()?;
        self.decorate(snapshot, value, &mut state)
    }

    fn connected(&self, device_id: &myxstream_core::values::Id) -> bool {
        self.projection.connected(device_id)
    }

    fn connection_closed(&self, owner: u64) {
        let _queued_or_stopping = self
            .controls
            .send(RuntimeControl::ConnectionClosed { owner });
    }

    fn virtual_input_owned(
        &self,
        owner: u64,
        _state: Arc<Snapshot>,
        params: device::VirtualInputParams,
    ) -> crate::rpc::RenderFuture<'_, device::VirtualInputResult> {
        Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            self.controls
                .send(RuntimeControl::VirtualInput {
                    owner,
                    params,
                    reply,
                })
                .map_err(|_| DeckError::Disconnected)?;
            answer.await.map_err(|_| DeckError::Disconnected)?
        })
    }

    fn runtime_diagnostics(&self) -> RuntimeDiagnosticsSnapshot {
        self.diagnostics.snapshot()
    }

    fn display_queue(&self) -> Option<[usize; 3]> {
        self.output.display_queue()
    }

    fn audio_diagnostics(
        &self,
    ) -> Option<myxstream_ipc::dto::audio::diagnostics::SessionDiagnostics> {
        self.mutable()
            .ok()
            .and_then(|state| state.audio_diagnostics.clone()) // clone: diagnostics replies own a stable snapshot outside the runtime lock.
    }

    fn unit_information(&self, serial: &str) -> Option<Vec<u8>> {
        self.projection.unit_information(serial)
    }

    fn catalog_changed(
        &self,
        device_id: myxstream_core::values::Id,
        revoke_plugin_ownership: bool,
        notified: bool,
    ) {
        // Plugin overrides are cleared synchronously, before the
        // notification is built: the actor command is only the repaint and
        // possible follow-up notification after this mutation.
        let ownership_revoked =
            revoke_plugin_ownership && self.revoke_plugin_ownership(&device_id).unwrap_or(false);
        let _queued_or_stopping = self.controls.send(RuntimeControl::CatalogChanged {
            device_id,
            ownership_revoked,
            notified,
        });
    }

    fn settings_restored(&self, device_id: &myxstream_core::values::Id, brightness: u8) {
        // The restored document is the brightness now: it replaces
        // the value the last brightness action left, which every projection
        // reads before the stored one.
        if let Ok(mut state) = self.mutable() {
            let key = device_id.clone(); // clone: the brightness map owns its device key.
            state.desired_brightness.insert(key, brightness);
            state.brightness_pending.remove(device_id);
        }
        let _queued_or_stopping = self.controls.send(RuntimeControl::BrightnessRestored {
            device_id: device_id.clone(), // clone: the actor command owns the device id.
            brightness,
        });
    }

    fn forget_device(&self, device_id: &myxstream_core::values::Id) {
        // A deliberately removed deck loses its plugin selection, navigation
        // history and deployed state.
        let _forgotten_or_stopping = self.forget_device_state(device_id);
    }

    fn reset_device_state(
        &self,
        snapshot: &Snapshot,
        device_id: &myxstream_core::values::Id,
    ) -> Result<(), DeckError> {
        self.forget_device_state(device_id)?;
        {
            let mut state = self.mutable()?;
            state.identify.remove(device_id);
            state
                .identify_holds
                .retain(|(device, _, _)| device != device_id);
            state.displays.remove(device_id);
            state.desired_brightness.remove(device_id);
            state.brightness_pending.remove(device_id);
        }
        let _slot = self.ensure_wash_slot(device_id)?;
        let serial = Self::serial(snapshot, device_id)?;
        let _hardware = self.output.set_brightness(&serial, FLASH_BRIGHTNESS)?;
        Ok(())
    }

    #[cfg(test)]
    fn plugin_override(
        &self,
        device_id: myxstream_core::values::Id,
    ) -> crate::rpc::RenderFuture<
        '_,
        Option<(myxstream_core::values::Id, myxstream_core::values::Id)>,
    > {
        Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            self.controls
                .send(RuntimeControl::PluginOverride { device_id, reply })
                .map_err(|_| DeckError::Disconnected)?;
            tokio::time::timeout(Duration::from_secs(5), answer)
                .await
                .map_err(|_| DeckError::EngineRequestTimeout)?
                .map_err(|_| DeckError::Disconnected)
        })
    }

    fn navigate_profile<'a>(
        &'a self,
        _engine: &'a Handle,
        params: myxstream_ipc::dto::deck::profile::NavigateParams,
    ) -> crate::rpc::RenderFuture<'a, CommitResult> {
        Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            self.controls
                .send(RuntimeControl::NavigateProfile { params, reply })
                .map_err(|_| DeckError::Disconnected)?;
            tokio::time::timeout(Duration::from_secs(5), answer)
                .await
                .map_err(|_| DeckError::EngineMutationTimeout)?
                .map_err(|_| DeckError::Disconnected)?
        })
    }

    fn settings_updated(
        &self,
        device_id: myxstream_core::values::Id,
    ) -> crate::rpc::RenderFuture<'_, ()> {
        Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            if self
                .controls
                .send(RuntimeControl::SettingsUpdated { device_id, reply })
                .is_err()
            {
                // The settings commit is already durable. During service
                // teardown (and for projection-only test runtimes) there is
                // no live display actor to reschedule; the next actor starts
                // from the committed settings.
                return Ok(());
            }
            // The settings transaction has already committed durably. Actor
            // teardown, timeout, or a best-effort repaint failure must not
            // turn that successful mutation into an RPC error.
            match tokio::time::timeout(Duration::from_secs(5), answer).await {
                Ok(Ok(Ok(()))) => {}
                Ok(Ok(Err(error))) => tracing::warn!(?error, "committed settings repaint failed"),
                Ok(Err(_)) => tracing::debug!("runtime stopped after settings commit"),
                Err(_) => tracing::warn!("runtime timed out after settings commit"),
            }
            Ok(())
        })
    }

    fn controls_held(&self, device_id: &myxstream_core::values::Id) -> bool {
        self.mutable().map_or(true, |state| {
            state
                .held
                .iter()
                .any(|(held_device, _, _)| held_device == device_id)
        })
    }

    fn set_brightness(
        &self,
        snapshot: Arc<Snapshot>,
        params: device::BrightnessParams,
        ticket: crate::rpc::BrightnessTicket,
    ) -> crate::rpc::RenderFuture<'_, device::BrightnessResult> {
        Box::pin(async move {
            let current = self.device(&snapshot, params.device_id.id())?;
            require_visual_connected(&current)?;
            let percent = u8::try_from(params.percent.get()).map_err(|_| {
                wire_invariant("set_brightness", "percent", Reason::OutOfRange, None)
            })?;
            let serial = Self::serial(&snapshot, params.device_id.id())?;
            let (woke, defer_for_wake) = {
                let mut state = self.mutable()?;
                let display = state
                    .displays
                    .entry(params.device_id.id().clone()) // clone: display policy owns the stable device id.
                    .or_insert_with(DisplayPolicy::new);
                let before = display.mode();
                let _consumed = display.physical_activity();
                (
                    before == DisplayMode::Sleeping && display.mode() == DisplayMode::Awake,
                    display.wake_pending(),
                )
            };
            // A restore since the store has the deck: the
            // reply still reports the write submitted, the restore's own.
            let applied = self.apply_stored_brightness(
                params.device_id.id(),
                &serial,
                percent,
                current.parts().wash_slot.is_some(),
                defer_for_wake,
                &ticket,
            )?;
            let hardware = applied.unwrap_or(device::HardwareWrite::Submitted);
            if applied.is_some() {
                self.publish_host_brightness(params.device_id.id(), percent);
            }
            // A skipped apply still counts as user activity (wake, idle
            // re-arm, repaint): the user did send it.
            let _queued_or_stopping = self.controls.send(RuntimeControl::Repaint {
                // clone: the repaint command owns the device id after the RPC returns.
                device_id: params.device_id.id().clone(),
                rearm_idle: true,
                arm_brightness_retry: !defer_for_wake && hardware == device::HardwareWrite::Pending,
                display_transition: woke.then_some(DisplayMode::Awake),
                applied_brightness: None,
            });
            Ok(device::BrightnessResult {
                revision: snapshot.revision,
                device_id: params.device_id,
                percent: params.percent,
                hardware,
            })
        })
    }

    fn set_display_power(
        &self,
        snapshot: Arc<Snapshot>,
        params: device::DisplayPowerParams,
    ) -> crate::rpc::RenderFuture<'_, device::DeviceResult> {
        Box::pin(async move {
            let current = self.device(&snapshot, params.device_id.id())?;
            require_visual_connected(&current)?;
            let mut display = self
                .mutable()?
                .displays
                .get(params.device_id.id())
                .copied()
                .unwrap_or_else(DisplayPolicy::new);
            let before = display.mode();
            let percent = match params.state {
                device::PowerState::Awake => {
                    let _ = display.physical_activity();
                    u8::try_from(current.parts().settings.parts().brightness.get()).map_err(
                        |_| {
                            wire_invariant(
                                "set_display_power",
                                "settings.brightness",
                                Reason::OutOfRange,
                                None,
                            )
                        },
                    )?
                }
                device::PowerState::Sleeping => {
                    display.sleep(false);
                    0
                }
            };
            let defer_for_wake = display.wake_pending();
            let serial = Self::serial(&snapshot, params.device_id.id())?;
            let hardware = if current.parts().wash_slot.is_some() {
                device::HardwareWrite::Submitted
            } else if defer_for_wake {
                device::HardwareWrite::Pending
            } else {
                self.output.set_brightness(&serial, percent)?
            };
            let desired =
                u8::try_from(current.parts().settings.parts().brightness.get()).map_err(|_| {
                    wire_invariant(
                        "set_display_power",
                        "settings.brightness",
                        Reason::OutOfRange,
                        None,
                    )
                })?;
            if defer_for_wake {
                self.record_deferred_brightness(params.device_id.id(), desired)?;
            } else {
                self.record_brightness(params.device_id.id(), desired, hardware)?;
            }
            self.mutable()?
                .displays
                // clone: the display policy map owns its stable device key.
                .insert(params.device_id.id().clone(), display);
            if before != display.mode() && display.mode() == DisplayMode::Awake {
                self.diagnostics.display_woke();
            }
            let _queued_or_stopping = self.controls.send(RuntimeControl::Repaint {
                // clone: the repaint command owns the device id after the RPC returns.
                device_id: params.device_id.id().clone(),
                rearm_idle: true,
                arm_brightness_retry: !defer_for_wake && hardware == device::HardwareWrite::Pending,
                display_transition: (before != display.mode()).then_some(display.mode()),
                applied_brightness: (before != display.mode()
                    && display.mode() == DisplayMode::Sleeping)
                    .then_some(hardware),
            });
            Ok(device::DeviceResult {
                revision: snapshot.revision,
                device: self.device(&snapshot, params.device_id.id())?,
            })
        })
    }

    fn arm_identify(
        &self,
        snapshot: Arc<Snapshot>,
        params: device::ArmIdentifyParams,
    ) -> crate::rpc::RenderFuture<'_, device::IdentifyResult> {
        Box::pin(async move {
            let current = self.projection.device(&snapshot, params.device_id.id())?;
            require_connected(&current)?;
            let seconds = u8::try_from(params.seconds.map_or(10, Int::get))
                .map_err(|_| wire_invariant("arm_identify", "seconds", Reason::OutOfRange, None))?;
            let mut state = self.mutable()?;
            if state
                .held
                .iter()
                .any(|(device, _, _)| device == params.device_id.id())
            {
                return Err(DeckError::ControlsHeldIdentify);
            }
            state.next_identify_token = state
                .next_identify_token
                .checked_add(1)
                .ok_or(DeckError::RevisionExhausted)?;
            let token = i64::try_from(state.next_identify_token)
                .ok()
                .and_then(Int::new)
                .ok_or(DeckError::RevisionExhausted)?;
            let identify = IdentifyState::Armed(device::ArmedIdentify {
                token,
                expires_at: self.clock.after(seconds),
            });
            state.identify.insert(
                // clone: the identify registry owns its stable device key.
                params.device_id.id().clone(),
                IdentifyRecord {
                    // clone: the reply and registry each own the checked identify state.
                    value: identify.clone(),
                    deadline: Some(
                        self.clock.monotonic() + Duration::from_secs(u64::from(seconds)),
                    ),
                    owner: None,
                },
            );
            Ok(device::IdentifyResult {
                revision: snapshot.revision,
                device_id: params.device_id,
                identify,
            })
        })
    }

    fn arm_identify_set_owned(
        &self,
        owner: u64,
        snapshot: Arc<Snapshot>,
        params: device::ArmIdentifySetParams,
    ) -> crate::rpc::RenderFuture<'_, device::IdentifySetResult> {
        Box::pin(async move {
            for device_id in params.device_ids.as_slice() {
                let current = self.projection.device(&snapshot, device_id.id())?;
                require_connected(&current)?;
            }
            let seconds = u8::try_from(params.seconds.map_or(10, Int::get)).map_err(|_| {
                wire_invariant(
                    "arm_identify_set_owned",
                    "seconds",
                    Reason::OutOfRange,
                    None,
                )
            })?;
            let expires_at = self.clock.after(seconds);
            let deadline = self.clock.monotonic() + Duration::from_secs(u64::from(seconds));
            let token =
                {
                    let mut state = self.mutable()?;
                    if params.device_ids.as_slice().iter().any(|device_id| {
                        state.held.iter().any(|(held, _, _)| held == device_id.id())
                    }) {
                        return Err(DeckError::ControlsHeldIdentify);
                    }
                    state.next_identify_token = state
                        .next_identify_token
                        .checked_add(1)
                        .ok_or(DeckError::RevisionExhausted)?;
                    let token = i64::try_from(state.next_identify_token)
                        .ok()
                        .and_then(Int::new)
                        .ok_or(DeckError::RevisionExhausted)?;
                    for device_id in params.device_ids.as_slice() {
                        state.identify.insert(
                            // clone: the identify registry owns its stable device key.
                            device_id.id().clone(),
                            IdentifyRecord {
                                value: IdentifyState::Armed(device::ArmedIdentify {
                                    token,
                                    expires_at,
                                }),
                                deadline: Some(deadline),
                                owner: Some(owner),
                            },
                        );
                    }
                    token
                };
            Ok(device::IdentifySetResult {
                revision: snapshot.revision,
                token,
                expires_at,
                device_ids: params.device_ids,
            })
        })
    }

    fn setup_preview_set_owned(
        &self,
        owner: u64,
        snapshot: Arc<Snapshot>,
        params: device::SetupPreviewSetParams,
    ) -> crate::rpc::RenderFuture<'_, device::SetupPreviewResult> {
        Box::pin(async move {
            let current = self.device(&snapshot, params.device_id.id())?;
            require_preview_connected(&current)?;
            if current.parts().prepared {
                return Err(DeckError::AlreadyPrepared);
            }
            if current.parts().wash_slot.is_none() {
                return Err(DeckError::Disconnected);
            }
            let mut keys = Vec::with_capacity(params.keys.as_slice().len());
            for key in params.keys.as_slice() {
                let index = u8::try_from(key.index.get()).map_err(|_| {
                    wire_invariant(
                        "setup_preview_set_owned",
                        "keys[].index",
                        Reason::OutOfRange,
                        None,
                    )
                })?;
                if u64::from(index) >= current.parts().capabilities.key_count.get() {
                    return Err(DeckError::OutsideGeometry);
                }
                keys.push((index, key.rgb.rgb()));
            }
            if params.strip.is_some() && !current.parts().capabilities.touch_strip {
                return Err(DeckError::NoTouchStrip);
            }
            let dial_count = current.parts().capabilities.dial_count.get();
            let strip = params
                .strip
                .map(|segments| {
                    segments
                        .as_slice()
                        .iter()
                        .map(|segment| {
                            let index = u8::try_from(segment.index.get()).map_err(|_| {
                                wire_invariant(
                                    "setup_preview_set_owned",
                                    "strip[].index",
                                    Reason::OutOfRange,
                                    None,
                                )
                            })?;
                            if u64::from(index) >= dial_count {
                                return Err(DeckError::OutsideGeometry);
                            }
                            Ok((index, segment.rgb.rgb()))
                        })
                        .collect::<Result<Vec<_>, _>>()
                })
                .transpose()?;
            let surfaces = SetupSurfaces {
                strip,
                window: match params.window {
                    myxstream_ipc::types::Patch::Set(colour) => Some(colour.rgb()),
                    myxstream_ipc::types::Patch::Absent | myxstream_ipc::types::Patch::Clear => {
                        None
                    }
                },
            };
            let device_id = params.device_id;
            let (reply, answer) = oneshot::channel();
            self.controls
                .send(RuntimeControl::SetupPreviewSet {
                    owner,
                    // clone: the runtime actor owns the id after this request returns.
                    device_id: device_id.id().clone(),
                    keys,
                    surfaces,
                    reply,
                })
                .map_err(|_| DeckError::Disconnected)?;
            tokio::time::timeout(Duration::from_secs(5), answer)
                .await
                .map_err(|_| DeckError::EngineMutationTimeout)?
                .map_err(|_| DeckError::Disconnected)??;
            Ok(device::SetupPreviewResult {
                revision: snapshot.revision,
                device_id,
            })
        })
    }

    fn setup_preview_clear_owned(
        &self,
        owner: u64,
        snapshot: Arc<Snapshot>,
        params: device::DeviceParams,
    ) -> crate::rpc::RenderFuture<'_, device::SetupPreviewResult> {
        Box::pin(async move {
            let device_id = params.device_id;
            let (reply, answer) = oneshot::channel();
            self.controls
                .send(RuntimeControl::SetupPreviewClear {
                    owner,
                    // clone: the runtime actor owns the id after this request returns.
                    device_id: device_id.id().clone(),
                    reply,
                })
                .map_err(|_| DeckError::Disconnected)?;
            tokio::time::timeout(Duration::from_secs(5), answer)
                .await
                .map_err(|_| DeckError::EngineMutationTimeout)?
                .map_err(|_| DeckError::Disconnected)??;
            Ok(device::SetupPreviewResult {
                revision: snapshot.revision,
                device_id,
            })
        })
    }

    fn cancel_identify(
        &self,
        snapshot: Arc<Snapshot>,
        params: device::DeviceParams,
    ) -> crate::rpc::RenderFuture<'_, device::IdentifyResult> {
        Box::pin(async move {
            if !snapshot
                .catalog
                .state()
                .devices
                .contains_key(params.device_id.id())
            {
                // clone: the error owns the rejected request identifier.
                return Err(DeckError::UnknownDeck(params.device_id.clone()));
            }
            let identify = IdentifyState::Idle(IdleIdentify {});
            self.mutable()?.identify.insert(
                // clone: the identify registry owns its stable device key.
                params.device_id.id().clone(),
                IdentifyRecord {
                    // clone: the reply and registry each own the idle state.
                    value: identify.clone(),
                    deadline: None,
                    owner: None,
                },
            );
            Ok(device::IdentifyResult {
                revision: snapshot.revision,
                device_id: params.device_id,
                identify,
            })
        })
    }

    fn cancel_identify_set(
        &self,
        snapshot: Arc<Snapshot>,
        params: device::CancelIdentifySetParams,
    ) -> crate::rpc::RenderFuture<'_, device::CancelIdentifySetResult> {
        Box::pin(async move {
            let changed = {
                let mut state = self.mutable()?;
                let mut changed = Vec::new();
                for (device_id, record) in &mut state.identify {
                    let matches = match &record.value {
                        IdentifyState::Armed(value) => value.token == params.token,
                        IdentifyState::Captured(value) => value.token == params.token,
                        IdentifyState::Idle(_) => false,
                    };
                    if matches {
                        record.value = IdentifyState::Idle(IdleIdentify {});
                        record.deadline = None;
                        record.owner = None;
                        // clone: the reply owns each changed id after registry iteration.
                        changed.push(DeviceId::new(device_id.clone()));
                    }
                }
                changed
            };
            Ok(device::CancelIdentifySetResult {
                revision: snapshot.revision,
                token: params.token,
                device_ids: UniqueVec::new(changed).map_err(|error| {
                    wire_invariant("cancel_identify_set", "deviceIds", error.reason(), None)
                })?,
            })
        })
    }

    fn flash(
        &self,
        snapshot: Arc<Snapshot>,
        params: device::DeviceParams,
    ) -> crate::rpc::RenderFuture<'_, device::FlashResult> {
        Box::pin(async move {
            let current = self.projection.device(&snapshot, params.device_id.id())?;
            require_visual_connected(&current)?;
            let (reply, answer) = oneshot::channel();
            self.controls
                .send(RuntimeControl::Flash {
                    // clone: the actor command owns the id after the request future returns.
                    device_id: params.device_id.id().clone(),
                    revision: snapshot.revision,
                    reply,
                })
                .map_err(|_| DeckError::Disconnected)?;
            tokio::time::timeout(Duration::from_secs(5), answer)
                .await
                .map_err(|_| DeckError::EngineMutationTimeout)?
                .map_err(|_| DeckError::Disconnected)?
        })
    }

    fn test_control(
        &self,
        snapshot: Arc<Snapshot>,
        params: device::TestControlParams,
    ) -> crate::rpc::RenderFuture<'_, device::ControlTestResult> {
        Box::pin(async move {
            let needs = self.control_test_snapshot_needs(&snapshot, &params)?;
            let sampled_status = if needs.disk_mounts.is_empty() {
                None
            } else {
                let mount = needs.disk_mounts.iter().next().cloned().unwrap_or_default();
                let sampled = self.control_test_sample(needs).await;
                Some(sampled.system.disks.get(&mount).map_or_else(
                    || String::from("Unavailable"),
                    |reading| format!("{}%", reading.percent),
                ))
            };
            let (control, policy) =
                self.prepare_control_test(&snapshot, &params, sampled_status)?;
            let (outcome, summary, changed_external_state) = match policy {
                ControlTestPolicy::ConfirmAudio | ControlTestPolicy::ConfirmDesktop => {
                    if params.confirmed != Some(true) {
                        return Err(if policy == ControlTestPolicy::ConfirmAudio {
                            DeckError::AudioConfirmation
                        } else {
                            DeckError::DesktopConfirmation
                        });
                    }
                    let direction = if params.direction == Some(device::Direction::Down) {
                        -1
                    } else {
                        1
                    };
                    let test = self
                        .actions
                        .run_confirmed_control_test(control, direction)
                        .await?;
                    (
                        TestOutcome::Confirmed,
                        test.summary,
                        test.changed_external_state,
                    )
                }
                other => (
                    TestOutcome::Simulated,
                    Self::simulation_summary(other)?,
                    false,
                ),
            };
            self.control_test_result(
                &snapshot,
                params,
                control,
                outcome,
                summary,
                changed_external_state,
            )
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one frame-table read owns cache lookup, lazy PNG encoding and exact composition identity"
    )]
    fn frames(
        &self,
        snapshot: Arc<Snapshot>,
        params: device::GetFramesParams,
    ) -> crate::rpc::RenderFuture<'_, device::FramesResult> {
        Box::pin(async move {
            let current = self.device(&snapshot, params.device_id.id())?;
            let (frame, mut parts, encode) = {
                let mut state = self.mutable()?;
                let OperationalState {
                    frames,
                    current_rasters,
                    pngs,
                    theme_digest,
                    ..
                } = &mut *state;
                let frame = match frames.get(params.device_id.id()) {
                    // clone: the reply owns one complete composition after the lock is released.
                    Some(frame) => frame.clone(),
                    None => ComposedFrames {
                        generation: current.parts().generation,
                        profile_id: None,
                        page_id: None,
                        source: FrameSource::None,
                        composed_revision: myxstream_ipc::types::Revision::ZERO,
                        // clone: the uncomposed reply owns the current palette identity.
                        theme_digest: theme_digest.clone(),
                        slots: super::presentation::empty_slots()?,
                    },
                };
                let rasters = current_rasters.get(params.device_id.id());
                let mut encode = BTreeMap::new();
                let ComposedFrames { slots, .. } = frame;
                let parts = slots
                    .into_parts()
                    .into_vec()
                    .into_iter()
                    .map(|slot| {
                        let mut parts = slot.into_parts();
                        let wanted = parts.fingerprint.as_ref().filter(|fingerprint| {
                            params.include_images != Some(false)
                                && params
                                    .known_fingerprints
                                    .as_ref()
                                    .is_none_or(|known| !known.as_slice().contains(fingerprint))
                        });
                        if let Some(fingerprint) = wanted {
                            if let Some(image) = pngs.get(fingerprint) {
                                parts.image = Some(image.clone()); // clone: the response owns its cached PNG bytes.
                            } else if let Some((current, raster)) = rasters.and_then(|table| {
                                let index = u8::try_from(parts.index.get()).unwrap_or(u8::MAX);
                                table.get(&(parts.kind, index))
                            }) && current == fingerprint
                                && !encode.contains_key(fingerprint)
                            {
                                encode.insert(
                                    fingerprint.clone(), // clone: the encoding job owns its cache key.
                                    Arc::clone(raster), // clone: the job retains pixels after releasing runtime state.
                                );
                            }
                        } else {
                            parts.image = None;
                        }
                        parts
                    })
                    .collect::<Vec<_>>();
                (
                    (
                        frame.generation,
                        frame.profile_id,
                        frame.page_id,
                        frame.source,
                        frame.composed_revision,
                        frame.theme_digest,
                    ),
                    parts,
                    encode,
                )
            };
            if !encode.is_empty() {
                let encoded = tokio::task::spawn_blocking(move || {
                    encode
                        .into_iter()
                        .map(|(fingerprint, raster)| {
                            let png = myxstream_render::encode_preview_png(raster.as_ref())
                                .map_err(|_| DeckError::PreviewTooLarge)?;
                            let image =
                                DialImage::from_png(png).map_err(|_| DeckError::PreviewTooLarge)?;
                            Ok((fingerprint, image))
                        })
                        .collect::<Result<Vec<_>, DeckError>>()
                })
                .await
                .map_err(|_| DeckError::Internal("frame PNG encoder failed"))??;
                let encoded_fingerprints = encoded
                    .iter()
                    .map(|(fingerprint, _)| fingerprint.clone()) // clone: the refill allow-list owns its digests after encoding is consumed.
                    .collect::<BTreeSet<_>>();
                let mut state = self.mutable()?;
                for (fingerprint, image) in encoded {
                    state.pngs.put(fingerprint, image);
                }
                for part in &mut parts {
                    if part.image.is_none()
                        && let Some(fingerprint) = part.fingerprint.as_ref()
                        && encoded_fingerprints.contains(fingerprint)
                        && let Some(image) = state.pngs.get(fingerprint)
                    {
                        part.image = Some(image.clone()); // clone: the response owns its PNG bytes.
                    }
                }
            }
            let slots = parts
                .into_iter()
                .map(|parts| {
                    LiveSlot::new(parts)
                        .map_err(|error| wire_invariant("frames", "LiveSlot", error.reason(), None))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let slots = LiveSlots::new(
                BoundedVec::new(slots)
                    .map_err(|error| wire_invariant("frames", "slots", error.reason(), None))?,
            )
            .map_err(|error| wire_invariant("frames", "LiveSlots", error.reason(), None))?;
            let (generation, profile_id, page_id, source, composed_revision, theme_digest) = frame;
            Ok(device::FramesResult {
                revision: snapshot.revision,
                device_id: params.device_id,
                generation,
                profile_id,
                page_id,
                source,
                composed_revision,
                theme_digest,
                slots,
            })
        })
    }
}

impl DeviceRuntime {
    async fn control_test_sample(&self, needs: DesktopSnapshotNeeds) -> DesktopSnapshot {
        if needs.disk_mounts.is_empty() {
            return DesktopSnapshot::default();
        }
        let desktop = self
            .control_test_desktop
            .lock()
            .ok()
            .and_then(|installed| installed.clone()); // clone: the sampler handle must outlive the mutex guard.
        let Some(desktop) = desktop else {
            return DesktopSnapshot::default();
        };
        tokio::time::timeout(
            Duration::from_secs(3),
            desktop.control_test_snapshot(&needs),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
    }

    fn control_test_snapshot_needs(
        &self,
        snapshot: &Snapshot,
        params: &device::TestControlParams,
    ) -> Result<DesktopSnapshotNeeds, DeckError> {
        let control = control_test_control(snapshot, params)?;
        let tokens = self.actions.control_test_snapshot_needs(control);
        Ok(DesktopSnapshotNeeds {
            system_metrics: tokens
                .iter()
                .filter(|need| *need == "system" || need.starts_with("system:"))
                .cloned()
                .collect(),
            disk_mounts: tokens
                .iter()
                .filter_map(|need| need.strip_prefix("system:disk:").map(str::to_owned))
                .collect(),
            ..DesktopSnapshotNeeds::default()
        })
    }

    fn prepare_control_test<'a>(
        &self,
        snapshot: &'a Snapshot,
        params: &device::TestControlParams,
        sampled_status: Option<String>,
    ) -> Result<(&'a StoredControl, ControlTestPolicy), DeckError> {
        let device_id = params.slot.device_id.id();
        let collection = snapshot
            .catalog
            .state()
            .collections
            .get(device_id)
            .ok_or(DeckError::NotPrepared)?;
        let profile = collection
            .profiles
            .get(&params.profile_id)
            // clone: the error owns the rejected request identifier.
            .ok_or_else(|| DeckError::UnknownProfile(params.profile_id.clone()))?;
        let layout = snapshot
            .sessions
            .get(device_id)
            .and_then(|sessions| sessions.get(&params.profile_id))
            .and_then(|session| session.draft.as_ref())
            .unwrap_or(&profile.layout);
        let page = layout
            .page(&params.page_id)
            // clone: the error owns the rejected request identifier.
            .ok_or_else(|| DeckError::UnknownPage(params.page_id.clone()))?;
        let index =
            usize::try_from(params.slot.index.get()).map_err(|_| DeckError::OutsideGeometry)?;
        let control = match params.slot.kind {
            WireSlotKind::Key => page.keys.get(index),
            WireSlotKind::Dial => page.dials.get(index),
            WireSlotKind::Infobar => (index == 0).then_some(&page.infobar),
        }
        .and_then(Option::as_deref)
        .ok_or(DeckError::EmptySlot)?;
        let test_context = ControlTestContext {
            children: control.children.len(),
            dial_members: control
                .dial_bank
                .as_ref()
                .map_or(0, |bank| bank.members.len()),
            current_page: params.page_id.as_str().to_owned(),
            pages: layout
                .pages
                .iter()
                .enumerate()
                .map(|(position, page)| (page.id.as_str().to_owned(), page.display_name(position)))
                .collect(),
            sampled_status,
        };
        let policy = self.actions.control_test(control, &test_context)?;
        Ok((control, policy))
    }

    fn simulation_summary(policy: ControlTestPolicy) -> Result<String, DeckError> {
        match policy {
            ControlTestPolicy::Simulated(summary) => Ok(summary),
            ControlTestPolicy::NotTestable => Err(DeckError::NoBoundedTest),
            ControlTestPolicy::ImportedAction => Err(DeckError::PluginAction),
            ControlTestPolicy::ConfirmAudio => Err(DeckError::AudioConfirmation),
            ControlTestPolicy::ConfirmDesktop => Err(DeckError::DesktopConfirmation),
        }
    }

    fn control_test_result(
        &self,
        snapshot: &Snapshot,
        params: device::TestControlParams,
        control: &StoredControl,
        outcome: TestOutcome,
        summary: String,
        changed_external_state: bool,
    ) -> Result<ControlTestResult, DeckError> {
        const SITE: &str = "control_test_result";
        let bytes = summary.len();
        let summary = Sentence::new(summary)
            .map_err(|error| wire_invariant(SITE, "summary", error.reason(), Some(bytes)))?;
        let uuid = control.action.uuid.as_str();
        let action_uuid = ActionUuid::new(uuid).map_err(|error| {
            wire_invariant(SITE, "actionUuid", error.reason(), Some(uuid.len()))
        })?;
        ControlTestResult::new(ControlTestResultParts {
            revision: snapshot.revision,
            slot: SlotRef::from(params.slot),
            profile_id: params.profile_id,
            page_id: params.page_id,
            catalog_revision: crate::engine::authoring::catalog_revision(&snapshot.catalog)?,
            action_uuid,
            outcome,
            changed_external_state,
            summary,
            completed_at: self.clock.now(),
        })
        .map_err(|error| wire_invariant(SITE, "ControlTestResult", error.reason(), None))
    }
}

fn control_test_control<'a>(
    snapshot: &'a Snapshot,
    params: &device::TestControlParams,
) -> Result<&'a myxstream_deck_model::codec::deck_state::Control, DeckError> {
    let device_id = params.slot.device_id.id();
    let collection = snapshot
        .catalog
        .state()
        .collections
        .get(device_id)
        .ok_or(DeckError::NotPrepared)?;
    let profile = collection
        .profiles
        .get(&params.profile_id)
        .ok_or_else(|| DeckError::UnknownProfile(params.profile_id.clone()))?; // clone: the owned error retains the requested id.
    let layout = snapshot
        .sessions
        .get(device_id)
        .and_then(|sessions| sessions.get(&params.profile_id))
        .and_then(|session| session.draft.as_ref())
        .unwrap_or(&profile.layout);
    let page = layout
        .page(&params.page_id)
        .ok_or_else(|| DeckError::UnknownPage(params.page_id.clone()))?; // clone: the owned error retains the requested id.
    let index = usize::try_from(params.slot.index.get()).map_err(|_| DeckError::OutsideGeometry)?;
    let control = match params.slot.kind {
        WireSlotKind::Key => page.keys.get(index),
        WireSlotKind::Dial => page.dials.get(index),
        WireSlotKind::Infobar => (index == 0).then_some(&page.infobar),
    }
    .and_then(Option::as_deref)
    .ok_or(DeckError::EmptySlot)?;
    if control.invalid_in_tree().is_some() {
        return Err(DeckError::TargetUnavailable);
    }
    Ok(control)
}

pub(super) fn require_visual_connected(value: &DeviceState) -> Result<(), DeckError> {
    require_hardware_connected(value)?;
    if value.parts().capabilities.visual {
        Ok(())
    } else {
        Err(DeckError::NoDisplay)
    }
}

pub(super) fn require_preview_connected(value: &DeviceState) -> Result<(), DeckError> {
    if value.parts().is_virtual {
        require_connected(value)?;
        if value.parts().capabilities.visual {
            Ok(())
        } else {
            Err(DeckError::NoDisplay)
        }
    } else {
        require_visual_connected(value)
    }
}

pub(super) fn require_hardware_connected(value: &DeviceState) -> Result<(), DeckError> {
    if value.parts().is_virtual {
        Err(DeckError::VirtualDevice)
    } else if !value.parts().connected {
        Err(DeckError::Disconnected)
    } else {
        Ok(())
    }
}

pub(super) fn require_connected(value: &DeviceState) -> Result<(), DeckError> {
    if value.parts().connected {
        Ok(())
    } else {
        Err(DeckError::Disconnected)
    }
}

pub(super) fn runtime_display(
    device: &DeviceStateParts,
    display: DisplayPolicy,
) -> Result<DisplayStatus, DeckError> {
    let (state, hardware_brightness) = match display.mode() {
        DisplayMode::Awake => (
            if device.live_profile_id.is_some() {
                DisplayState::Awake
            } else {
                DisplayState::Unconfigured
            },
            Some(device.settings.parts().brightness),
        ),
        DisplayMode::Screensaver => (
            DisplayState::Screensaver,
            Some(device.settings.parts().brightness),
        ),
        DisplayMode::Sleeping => (
            DisplayState::Sleeping,
            Some(Int::new(0).ok_or_else(invariant)?),
        ),
    };
    // `hardwareBrightness` is null for non-visual hardware (the
    // Pedal) in every display mode; its state still follows the policy.
    let hardware_brightness = hardware_brightness.filter(|_| device.capabilities.visual);
    DisplayStatus::new(DisplayStatusParts {
        state,
        hardware_brightness,
        lock_slept: display.lock_slept,
    })
    .map_err(|error| wire_invariant("runtime_display", "DisplayStatus", error.reason(), None))
}

#[cfg(test)]
mod impl_tests;
