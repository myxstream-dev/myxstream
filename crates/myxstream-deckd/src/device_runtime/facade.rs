//! Device-runtime construction, front-door operations, and task handles.
//!
//! `tasks` covers runtime construction, presentation writer ownership and task handles.
//! `providers` covers provider lookup and profile state policy.

mod providers;
mod tasks;

pub(super) use providers::ProviderIndex;
pub(super) use tasks::PluginInvalidations;
pub(crate) use tasks::{DeviceRuntimeHandle, PluginProviderRefresh};

use crate::wire::wire_invariant;

use super::{
    ActionAvailability, ActionContract, ActionDeviceId, ActionProvider, Arc, AtomicBool, BTreeMap,
    BTreeSet, BrightnessCoalescer, CapturedIdentify, CatalogRuntimeView, ComposedFrames,
    Controller, Count, DeckError, DeployedTarget, Deployment, DeviceId, DeviceRuntime, DeviceSet,
    DeviceSnapshot, DeviceState, Digest, DisplayMode, DisplayPolicy, Duration, FLASH_BRIGHTNESS,
    FrameCadence, FramePublication, FrameSource, Handle, HidBridge, HidLanes, IdentifyState,
    IdleIdentify, IdleSchedule, Int, JoinHandle, LIFECYCLE_TIMEOUT, LiveFrameScheduler, LiveSlots,
    Mutex, MutexGuard, OperationalState, Ordering, PhysicalActivity, PluginOwnership, Raster,
    RenderScheduler, RuntimeClock, RuntimeControl, RuntimeDiagnostics, RuntimeJoin, RuntimeOutput,
    RuntimeReporters, SelectionSource, Serial, Snapshot, StateMemoryScope, WireSlotKind,
    action_controller, controller_key, count, desired_target, device, device_settings,
    forget_profile_switches, invariant, mpsc, oneshot, runtime_actor, runtime_display, watch,
};

#[cfg(test)]
use super::HostSnapshot;

impl DeviceRuntime {
    /// Dev-harness display ownership for one physical serial. Identify owns
    /// the pulse face; a live plugin profile owns the preview/plugin face.
    #[cfg(feature = "dev-harness")]
    pub(crate) fn harness_display_owners(&self, serial: &str) -> (bool, bool) {
        let Ok(stable) = myxstream_core::ids::stable_id(["device", serial]) else {
            return (false, false);
        };
        let Ok(device_id) = myxstream_core::values::Id::new(stable.to_string()) else {
            return (false, false);
        };
        self.mutable().map_or((false, false), |state| {
            let pulse = state.identify.get(&device_id).is_some_and(|record| {
                matches!(
                    &record.value,
                    IdentifyState::Armed(_) | IdentifyState::Captured(_)
                )
            });
            let preview = state
                .plugin_ownership
                .get(&device_id)
                .is_some_and(|ownership| ownership.profile.is_some());
            (pulse, preview)
        })
    }

    pub(super) fn mutable(&self) -> Result<MutexGuard<'_, OperationalState>, DeckError> {
        self.mutable
            .lock()
            .map_err(|_| DeckError::Internal("device runtime state lock poisoned"))
    }

    pub(super) fn set_theme_digest(&self, digest: Digest) -> Result<(), DeckError> {
        self.mutable()?.theme_digest = digest;
        Ok(())
    }

    pub(super) fn ensure_wash_slot(
        &self,
        device_id: &myxstream_core::values::Id,
    ) -> Result<u8, DeckError> {
        let mut state = self.mutable()?;
        if let Some(slot) = state.wash_slots.get(device_id) {
            return Ok(*slot);
        }
        let slot = (0_u8..4)
            .find(|candidate| !state.wash_slots.values().any(|slot| slot == candidate))
            .unwrap_or_else(|| u8::try_from(state.wash_slots.len() % 4).unwrap_or(0));
        state.wash_slots.insert(device_id.clone(), slot); // clone: the slot map owns its device id.
        state
            .wash_epochs
            .insert(device_id.clone(), self.clock.now()); // clone: the epoch map owns its device id.
        Ok(slot)
    }

    pub(super) fn release_wash_slot(
        &self,
        device_id: &myxstream_core::values::Id,
    ) -> Result<(), DeckError> {
        let mut state = self.mutable()?;
        state.wash_slots.remove(device_id);
        state.wash_epochs.remove(device_id);
        Ok(())
    }

    pub(super) fn wash_elapsed(
        &self,
        device_id: &myxstream_core::values::Id,
    ) -> Result<Duration, DeckError> {
        let epoch = self.mutable()?.wash_epochs.get(device_id).copied();
        let Some(epoch) = epoch else {
            return Ok(Duration::ZERO);
        };
        let now = self.clock.now().get().as_datetime().unix_timestamp_nanos();
        let epoch = epoch.get().as_datetime().unix_timestamp_nanos();
        let nanos = u64::try_from(now.saturating_sub(epoch)).unwrap_or_default();
        Ok(Duration::from_nanos(nanos))
    }

    pub(super) fn plugin_override_for(
        &self,
        device_id: &myxstream_core::values::Id,
    ) -> Result<Option<(myxstream_core::values::Id, myxstream_core::values::Id)>, DeckError> {
        Ok(self
            .mutable()?
            .plugin_ownership
            .get(device_id)
            .and_then(PluginOwnership::plugin_override))
    }

    pub(super) fn selected_target_for(
        &self,
        snapshot: &Snapshot,
        device_id: &myxstream_core::values::Id,
    ) -> Result<Option<DeployedTarget>, DeckError> {
        let state = self.mutable()?;
        Ok(state.plugin_ownership.get(device_id).map_or_else(
            || desired_target(snapshot, device_id, None),
            |ownership| ownership.selected_target(snapshot, device_id),
        ))
    }

    pub(super) fn with_plugin_ownership<R>(
        &self,
        device_id: &myxstream_core::values::Id,
        operation: impl FnOnce(&mut PluginOwnership) -> R,
    ) -> Result<R, DeckError> {
        let mut state = self.mutable()?;
        Ok(operation(
            state
                .plugin_ownership
                .entry(device_id.clone()) // clone: per-device ownership survives connection replacement.
                .or_default(),
        ))
    }

    pub(super) fn revoke_plugin_ownership(
        &self,
        device_id: &myxstream_core::values::Id,
    ) -> Result<bool, DeckError> {
        self.with_plugin_ownership(device_id, PluginOwnership::revoke)
    }

    /// Drops the device's deployment and runtime state. Every caller must
    /// queue a display refresh afterwards: a refresh that was waiting on
    /// superseded writes finds no deployment, draws nothing and leaves the
    /// draw to that queued refresh.
    pub(super) fn forget_device_state(
        &self,
        device_id: &myxstream_core::values::Id,
    ) -> Result<(), DeckError> {
        let mut state = self.mutable()?;
        state.plugin_ownership.remove(device_id);
        state
            .navigation_history
            .retain(|(device, _), _| device != device_id);
        state.deployed_targets.remove(device_id);
        Ok(())
    }

    pub(super) fn forget_plugin_installations(
        &self,
        installations: &BTreeSet<String>,
    ) -> Result<Vec<myxstream_core::values::Id>, DeckError> {
        let mut state = self.mutable()?;
        let mut changed = Vec::new();
        for (device_id, ownership) in &mut state.plugin_ownership {
            // clone: compare before and after removing every revoked installation.
            let before = ownership.profile.clone();
            for installation in installations {
                forget_profile_switches(ownership, installation);
            }
            if ownership.profile != before {
                changed.push(device_id.clone()); // clone: notifications outlive the runtime-state lock.
            }
        }
        Ok(changed)
    }

    pub(super) fn record_deployment(
        &self,
        device_id: &myxstream_core::values::Id,
        previous_profile: Option<&myxstream_core::values::Id>,
        previous_page: Option<&myxstream_core::values::Id>,
        target: Option<&DeployedTarget>,
    ) -> Result<(), DeckError> {
        let (Some(previous_profile), Some(previous_page), Some(target)) =
            (previous_profile, previous_page, target)
        else {
            return Ok(());
        };
        if previous_profile != &target.profile_id || previous_page == &target.page_id {
            return Ok(());
        }
        let mut state = self.mutable()?;
        let history = state
            .navigation_history
            .entry((device_id.clone(), target.profile_id.clone())) // clone: runtime history survives the connection and owns both stable ids.
            .or_default();
        if history.last() == Some(&target.page_id) {
            history.pop();
        } else {
            history.push(previous_page.clone()); // clone: history retains the previous deployed page.
            if history.len() > 32 {
                history.remove(0);
            }
        }
        Ok(())
    }

    pub(super) fn history_destination(
        &self,
        device_id: &myxstream_core::values::Id,
        profile_id: &myxstream_core::values::Id,
        profile: &myxstream_deck_model::codec::deck_state::Profile,
    ) -> Result<Option<myxstream_core::values::Id>, DeckError> {
        let state = self.mutable()?;
        Ok(state
            .navigation_history
            // clone: the history map owns its compound identity key.
            .get(&(device_id.clone(), profile_id.clone()))
            .and_then(|history| {
                history
                    .iter()
                    .rev()
                    .find(|page| profile.layout.page(page).is_some())
                    .cloned()
            }))
    }

    pub(super) fn note_ignored(&self, serial: &myxstream_deck_hid::Serial) {
        if let Ok(mut ignored) = self.ignored.lock()
            && ignored.insert(serial.as_str().to_owned())
        {
            tracing::warn!(serial = %serial, "ignoring Stream Deck beyond the 64-device session limit");
        }
    }

    pub(super) fn note_seen(
        &self,
        device_id: &myxstream_core::values::Id,
    ) -> Result<(), DeckError> {
        self.mutable()?
            .last_seen
            .insert(device_id.clone(), self.clock.now()); // clone: session history survives disconnection of this catalog device.
        Ok(())
    }

    pub(super) fn physical_activity(
        &self,
        device_id: &myxstream_core::values::Id,
    ) -> Result<PhysicalActivity, DeckError> {
        let mut state = self.mutable()?;
        let display = state
            .displays
            .entry(device_id.clone()) // clone: volatile display state owns the stable device id.
            .or_insert_with(DisplayPolicy::new);
        let before = display.mode();
        let consumed = display.physical_activity();
        Ok(PhysicalActivity {
            consumed,
            woke: before != display.mode(),
        })
    }

    pub(super) fn apply_idle(
        &self,
        device_id: &myxstream_core::values::Id,
        schedule: IdleSchedule,
    ) -> Result<Option<(DisplayMode, DisplayMode)>, DeckError> {
        let mut state = self.mutable()?;
        let display = state
            .displays
            .entry(device_id.clone()) // clone: volatile display state owns the stable device id.
            .or_insert_with(DisplayPolicy::new);
        let before = display.mode();
        schedule.apply(self.clock.monotonic(), display);
        let after = display.mode();
        Ok((before != after).then_some((before, after)))
    }

    pub(super) fn display_mode(
        &self,
        device_id: &myxstream_core::values::Id,
    ) -> Result<DisplayMode, DeckError> {
        Ok(self
            .mutable()?
            .displays
            .get(device_id)
            .copied()
            .map_or(DisplayMode::Awake, DisplayPolicy::mode))
    }

    pub(super) fn wake_pending(
        &self,
        device_id: &myxstream_core::values::Id,
    ) -> Result<bool, DeckError> {
        Ok(self
            .mutable()?
            .displays
            .get(device_id)
            .copied()
            .is_some_and(DisplayPolicy::wake_pending))
    }

    pub(super) fn wake_completed(
        &self,
        device_id: &myxstream_core::values::Id,
    ) -> Result<(), DeckError> {
        if let Some(display) = self.mutable()?.displays.get_mut(device_id) {
            display.wake_completed();
        }
        Ok(())
    }

    /// Whether any identify has a deadline for the face tick to expire.
    pub(super) fn identify_armed(&self) -> bool {
        self.mutable().is_ok_and(|state| {
            state
                .identify
                .values()
                .any(|record| record.deadline.is_some())
        })
    }

    pub(super) fn expire_identify_actor(
        &self,
    ) -> Result<Vec<myxstream_core::values::Id>, DeckError> {
        let now = self.clock.monotonic();
        let mut state = self.mutable()?;
        let mut expired = Vec::new();
        for (device, record) in &mut state.identify {
            if record.deadline.is_some_and(|deadline| now >= deadline) {
                record.value = IdentifyState::Idle(IdleIdentify {});
                record.deadline = None;
                record.owner = None;
                expired.push(device.clone()); // clone: notification work outlives the runtime-state guard.
            }
        }
        Ok(expired)
    }

    pub(super) fn decorate(
        &self,
        snapshot: &Snapshot,
        value: DeviceState,
        state: &mut OperationalState,
    ) -> Result<DeviceState, DeckError> {
        let mut parts = value.into_parts();
        if parts.connected {
            let seen = *state
                .last_seen
                .entry(parts.device_id.id().clone()) // clone: the session cache owns a stable device identifier.
                .or_insert_with(|| self.clock.now());
            parts.last_seen_at = Some(seen);
        } else if let Some(seen) = state.last_seen.get(parts.device_id.id()) {
            parts.last_seen_at = Some(*seen);
        }
        if !parts.is_virtual
            && let Some(brightness) = state.desired_brightness.get(parts.device_id.id()).copied()
        {
            // clone: wire decoration changes brightness without mutating stored settings.
            let mut settings = parts.settings.clone().into_parts();
            settings.brightness = Int::new(i64::from(brightness)).ok_or_else(invariant)?;
            parts.settings = device::DeviceSettings::new(settings).map_err(|error| {
                wire_invariant("decorate", "DeviceSettings", error.reason(), None)
            })?;
        }
        if !parts.is_virtual
            && let Some(display) = state.displays.get(parts.device_id.id())
        {
            parts.display = runtime_display(&parts, *display)?;
        }
        if let Some(identify) = state.identify.get(parts.device_id.id()) {
            // clone: the projected DTO owns the current identify state.
            parts.identify = identify.value.clone();
        }
        parts.wash_slot = if (device::UnconfiguredWashEligibility {
            connected: parts.connected,
            supported: parts.supported,
            is_virtual: parts.is_virtual,
            prepared: parts.prepared,
        })
        .accepts()
        {
            state
                .wash_slots
                .get(parts.device_id.id())
                .copied()
                .and_then(|slot| Int::new(i64::from(slot)))
        } else {
            None
        };
        parts.wash_epoch = parts
            .wash_slot
            .and_then(|_| state.wash_epochs.get(parts.device_id.id()).copied());
        if parts.wash_slot.is_some() && !parts.is_virtual && parts.capabilities.visual {
            let mut display = parts.display.into_parts();
            display.hardware_brightness = Int::new(i64::from(FLASH_BRIGHTNESS));
            parts.display = device::DisplayStatus::new(display).map_err(|error| {
                wire_invariant("decorate", "DisplayStatus", error.reason(), None)
            })?;
        }
        let device_id = parts.device_id.id();
        let ownership = state.plugin_ownership.get(device_id);
        let desired = ownership.map_or_else(
            || desired_target(snapshot, device_id, None),
            |ownership| ownership.selected_target(snapshot, device_id),
        );
        let deployed = state.deployed_targets.get(device_id);
        let mut deployment = parts.deployment.into_parts();
        // clone: the projection owns identifiers borrowed from persistent runtime state.
        deployment.profile_id = deployed.map(|target| target.target.profile_id.clone());
        // clone: the projection owns identifiers borrowed from persistent runtime state.
        deployment.page_id = deployed.map(|target| target.target.page_id.clone());
        // clone: the projection owns identifiers borrowed from the selected target.
        deployment.desired_profile_id = desired.as_ref().map(|target| target.profile_id.clone());
        // clone: the projection owns identifiers borrowed from the selected target.
        deployment.desired_page_id = desired.as_ref().map(|target| target.page_id.clone());
        deployment.selection_source = if ownership
            .and_then(|value| value.profile.as_ref())
            .zip(desired.as_ref())
            .is_some_and(|(plugin, target)| {
                plugin.profile_id == target.profile_id && plugin.page_id == target.page_id
            }) {
            SelectionSource::Plugin
        } else if snapshot
            .context_decisions
            .get(device_id)
            .zip(desired.as_ref())
            .is_some_and(|(decision, target)| {
                matches!(decision.mode.as_str(), "rule" | "default")
                    && decision.effective_profile_id.as_deref() == Some(target.profile_id.as_str())
            })
        {
            SelectionSource::Autoswitch
        } else {
            SelectionSource::User
        };
        deployment.published_revision = deployed.and_then(|target| target.published_revision);
        parts.deployment = Deployment::new(deployment)
            .map_err(|error| wire_invariant("decorate", "Deployment", error.reason(), None))?;
        parts.render_error = state.render_errors.get(parts.device_id.id()).copied();
        DeviceState::new(parts)
            .map_err(|error| wire_invariant("decorate", "DeviceState", error.reason(), None))
    }

    pub(super) fn serial(
        snapshot: &Snapshot,
        device_id: &myxstream_core::values::Id,
    ) -> Result<myxstream_deck_hid::Serial, DeckError> {
        snapshot
            .catalog
            .state()
            .devices
            .get(device_id)
            .map(|record| myxstream_deck_hid::Serial::new(record.serial.as_str()))
            // clone: the error owns the rejected catalogue identifier.
            .ok_or_else(|| DeckError::UnknownDeck(DeviceId::new(device_id.clone())))
    }

    /// Replace the deployed-page cache with a table nothing composed (the
    /// Pedal, a page that cannot be composed): its `source` is `none`.
    /// The checked DTO enforces key-then-dial ordering and
    /// all geometry limits before data becomes visible to IPC readers.
    pub(crate) fn publish_frames(
        &self,
        device_id: &myxstream_core::values::Id,
        generation: u64,
        selection: Option<(myxstream_core::values::Id, myxstream_core::values::Id)>,
        composed_revision: myxstream_ipc::types::Revision,
        theme_digest: Digest,
        slots: LiveSlots,
    ) -> Result<(), DeckError> {
        let (profile_id, page_id) = selection.unzip();
        let frames = ComposedFrames {
            generation: Count::new(generation).unwrap_or(Count::MAX),
            profile_id,
            page_id,
            source: FrameSource::None,
            composed_revision,
            theme_digest,
            slots,
        };
        let changed = {
            let mut state = self.mutable()?;
            state.current_rasters.remove(device_id);
            if state.frames.get(device_id) == Some(&frames) {
                false
            } else {
                state.frames.insert(device_id.clone(), frames); // clone: the cache owns the borrowed device identity.
                state.frame_coalescer.changed(device_id);
                true
            }
        };
        if changed {
            let _queued_or_stopping = self.controls.send(RuntimeControl::FramesChanged);
        }
        Ok(())
    }

    /// Replace the deployed-page cache and its servable rasters with one
    /// completed composition, stamped with what it shows (`source`) and the
    /// revision it was composed from.
    #[expect(
        clippy::too_many_arguments,
        reason = "one atomic publication: identity, source, revision, table and servable rasters"
    )]
    pub(crate) fn publish_composed_frames(
        &self,
        device_id: &myxstream_core::values::Id,
        generation: u64,
        selection: Option<(myxstream_core::values::Id, myxstream_core::values::Id)>,
        source: FrameSource,
        composed_revision: myxstream_ipc::types::Revision,
        theme_digest: Digest,
        slots: LiveSlots,
        rasters: Vec<(WireSlotKind, u8, Digest, Arc<Raster>)>,
    ) -> Result<(), DeckError> {
        self.publish_composed_frames_at_theme(
            device_id,
            generation,
            selection,
            source,
            composed_revision,
            theme_digest,
            slots,
            rasters,
            FramePublication::Ordinary,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one atomic publication: identity, source, revision, palette, table and servable rasters"
    )]
    pub(super) fn publish_composed_frames_at_theme(
        &self,
        device_id: &myxstream_core::values::Id,
        generation: u64,
        selection: Option<(myxstream_core::values::Id, myxstream_core::values::Id)>,
        source: FrameSource,
        composed_revision: myxstream_ipc::types::Revision,
        theme_digest: Digest,
        slots: LiveSlots,
        rasters: Vec<(WireSlotKind, u8, Digest, Arc<Raster>)>,
        publication: FramePublication,
    ) -> Result<(), DeckError> {
        let (profile_id, page_id) = selection.unzip();
        let frames = ComposedFrames {
            generation: Count::new(generation).unwrap_or(Count::MAX),
            profile_id,
            page_id,
            source,
            composed_revision,
            theme_digest,
            slots,
        };
        let sink = self.frame_sink.borrow().clone(); // clone: the subscription query releases the watch borrow before calling the sink.
        let requested_ordinary = matches!(
            publication,
            FramePublication::Ordinary | FramePublication::OrdinaryAndSelected
        );
        let selected = matches!(
            publication,
            FramePublication::Selected | FramePublication::OrdinaryAndSelected
        ) && sink
            .as_ref()
            .is_some_and(|sink| sink.selected_frames_wanted(device_id));
        let rasters = rasters
            .into_iter()
            .map(|(kind, index, fingerprint, raster)| ((kind, index), (fingerprint, raster)))
            .collect();
        let mut state = self.mutable()?;
        let selected_identity_change = publication == FramePublication::Selected
            && state.frames.get(device_id).is_some_and(|previous| {
                previous.page_id != frames.page_id
                    || previous.composed_revision != frames.composed_revision
            });
        let ordinary = requested_ordinary || selected_identity_change;
        let notify = ordinary || selected;
        let changed = state.frames.get(device_id) != Some(&frames);
        state.frames.insert(device_id.clone(), frames); // clone: the composed frame owns its device key.
        let previous_rasters = state.current_rasters.insert(device_id.clone(), rasters); // clone: the raster table owns its device key.
        if changed && notify {
            if ordinary {
                state.frame_coalescer.changed(device_id);
            }
            if selected {
                state.frame_coalescer.changed_selected(device_id);
            }
        }
        drop(state);
        drop(previous_rasters);
        if changed && notify {
            let _queued_or_stopping = self.controls.send(RuntimeControl::FramesChanged);
        }
        Ok(())
    }

    pub(super) fn selected_frames_wanted(&self, device_id: &myxstream_core::values::Id) -> bool {
        let sink = self.frame_sink.borrow().clone(); // clone: release the watch borrow before querying the RPC sink.
        sink.as_ref()
            .is_some_and(|sink| sink.selected_frames_wanted(device_id))
    }

    pub(super) fn publish_due_frames(
        &self,
    ) -> Result<BTreeSet<myxstream_core::values::Id>, DeckError> {
        let sink = self.frame_sink.borrow().clone(); // clone: emission releases the watch borrow before calling external code.
        let Some(sink) = sink else {
            return Ok(BTreeSet::new());
        };
        let now = self.clock.monotonic();
        let due = self.mutable()?.frame_coalescer.take_due(now);
        let mut emitted = BTreeSet::new();
        for (device_id, cadence) in due {
            // The payload is built from the borrowed composition (its one
            // copy of the slot table) and moved into the recovery table; the
            // sink is called after the guard is released, with a reference
            // into the shared table.
            let published = {
                let mut state = self.mutable()?;
                state
                    .frames
                    .get(&device_id)
                    .ok_or(DeckError::NothingLive)
                    .and_then(|frames| frames.params(&device_id))
                    .map(|frame| {
                        Arc::make_mut(&mut state.published_frames).insert(
                            device_id.clone(), // clone: recovery retains the device key beside the frame payload.
                            frame,
                        );
                        Arc::clone(&state.published_frames) // clone: the sink call reads the payload outside the state lock.
                    })
            };
            match published {
                Ok(published) => {
                    if let Some(frame) = published.get(&device_id) {
                        sink.frames_changed(&device_id, frame, cadence == FrameCadence::Selected);
                    }
                    if cadence == FrameCadence::Ordinary {
                        emitted.insert(device_id);
                    }
                }
                Err(error) => {
                    tracing::warn!(?error, device = %device_id, "deck frame publication failed");
                    self.mutable()?.frame_coalescer.changed(&device_id);
                }
            }
        }
        Ok(emitted)
    }

    pub(super) fn frame_recovery_pending(&self) -> bool {
        let sink = self.frame_sink.borrow().clone(); // clone: the recovery query releases the watch borrow before calling the sink.
        sink.is_some_and(|sink| sink.recovery_pending())
    }

    pub(super) fn frame_tick(&self) -> Result<(), DeckError> {
        let emitted = self.publish_due_frames()?;
        let sink = self.frame_sink.borrow().clone(); // clone: the tick calls the sink without retaining a watch borrow.
        if let Some(sink) = sink
            && sink.recovery_pending()
        {
            let frames = Arc::clone(&self.mutable()?.published_frames); // clone: recovery callbacks read the table outside the runtime lock.
            sink.production_tick(&frames, &emitted);
        }
        Ok(())
    }

    pub(super) fn next_frame_delay(&self) -> Option<Duration> {
        self.frame_sink.borrow().as_ref().and_then(|_| {
            self.mutable()
                .ok()?
                .frame_coalescer
                .next_delay(self.clock.monotonic())
        })
    }

    /// Track physical holds independently from gesture dispatch. Identify
    /// cannot be armed while any control is held.
    pub(crate) fn set_held(
        &self,
        device_id: &myxstream_core::values::Id,
        kind: WireSlotKind,
        index: u8,
        pressed: bool,
    ) -> Result<(), DeckError> {
        // clone: the volatile hold set owns its catalogue key.
        let key = (device_id.clone(), kind, index);
        let mut state = self.mutable()?;
        if pressed {
            state.held.insert(key);
        } else {
            state.held.remove(&key);
        }
        Ok(())
    }

    /// Whether a physical press of this control went down while the deck
    /// was live and its release has not arrived yet. This covers presses
    /// that identify capture or a Neo touch key consumed before gesture
    /// dispatch, which the gesture trackers never see.
    pub(super) fn is_held(
        &self,
        device_id: &myxstream_core::values::Id,
        kind: WireSlotKind,
        index: u8,
    ) -> Result<bool, DeckError> {
        // clone: the temporary lookup tuple owns its catalogue key.
        let key = (device_id.clone(), kind, index);
        Ok(self.mutable()?.held.contains(&key))
    }

    /// Capture the next key press or dial rotation while identify is armed.
    /// A captured key owns its matching release even after cancellation.
    pub(crate) fn capture_identify(
        &self,
        device_id: &myxstream_core::values::Id,
        kind: WireSlotKind,
        index: u8,
        profile_id: Option<myxstream_core::values::Id>,
        page_id: Option<myxstream_core::values::Id>,
    ) -> Result<Vec<myxstream_core::values::Id>, DeckError> {
        let mut state = self.mutable()?;
        let Some(IdentifyState::Armed(armed)) = state.identify.get(device_id).map(|row| &row.value)
        else {
            return Ok(Vec::new());
        };
        let token = armed.token;
        let record = state
            .identify
            .get_mut(device_id)
            .ok_or(DeckError::Internal("identify record disappeared"))?;
        record.value = IdentifyState::Captured(CapturedIdentify {
            token,
            kind,
            index: count(index)?,
            profile_id,
            page_id,
            captured_at: self.clock.now(),
        });
        record.deadline = None;
        record.owner = None;
        if kind == WireSlotKind::Key {
            state
                .identify_holds
                // clone: captured-release ownership outlives this borrowed event.
                .insert((device_id.clone(), kind, index));
        }
        // clone: the notification list owns the captured device id after this borrow ends.
        let mut changed = vec![device_id.clone()];
        for (peer, record) in &mut state.identify {
            if peer != device_id
                && matches!(&record.value, IdentifyState::Armed(value) if value.token == token)
            {
                record.value = IdentifyState::Idle(IdleIdentify {});
                record.deadline = None;
                record.owner = None;
                // clone: the notification list owns each peer id after registry iteration.
                changed.push(peer.clone());
            }
        }
        Ok(changed)
    }

    /// Return true exactly once for a release captured by identify.
    pub(crate) fn swallow_identify_release(
        &self,
        device_id: &myxstream_core::values::Id,
        kind: WireSlotKind,
        index: u8,
    ) -> Result<bool, DeckError> {
        Ok(self
            .mutable()?
            .identify_holds
            // clone: the temporary lookup tuple owns its catalogue key.
            .remove(&(device_id.clone(), kind, index)))
    }

    /// A removed/replaced connection owns no volatile display, identify or
    /// frame state. Captured releases cannot cross a generation boundary.
    pub(crate) fn invalidate_device(
        &self,
        device_id: &myxstream_core::values::Id,
    ) -> Result<(), DeckError> {
        let mut state = self.mutable()?;
        state.displays.remove(device_id);
        state.identify.remove(device_id);
        state.frames.remove(device_id);
        if state.published_frames.contains_key(device_id) {
            Arc::make_mut(&mut state.published_frames).remove(device_id);
        }
        state.frame_coalescer.forget(device_id);
        state.current_rasters.remove(device_id);
        state.held.retain(|(device, _, _)| device != device_id);
        state
            .identify_holds
            .retain(|(device, _, _)| device != device_id);
        state.render_errors.remove(device_id);
        state.desired_brightness.remove(device_id);
        state.brightness_pending.remove(device_id);
        state.snapshot_needs.remove(device_id);
        Ok(())
    }

    pub(super) fn set_render_error(
        &self,
        device_id: &myxstream_core::values::Id,
        error: Option<myxstream_ipc::dto::deck::device::RenderError>,
    ) -> Result<bool, DeckError> {
        let mut state = self.mutable()?;
        let before = state.render_errors.get(device_id).copied();
        match error {
            Some(error) => {
                // clone: the render-error map owns its stable device key.
                state.render_errors.insert(device_id.clone(), error);
            }
            None => {
                state.render_errors.remove(device_id);
            }
        }
        Ok(before != error)
    }

    pub(super) fn set_queue_busy(
        &self,
        device_id: &myxstream_core::values::Id,
        busy: bool,
    ) -> Result<bool, DeckError> {
        let mut state = self.mutable()?;
        let before = state.render_errors.get(device_id).copied();
        if busy {
            if before != Some(device::RenderError::UpdateFailed) {
                state
                    .render_errors
                    .insert(device_id.clone(), device::RenderError::QueueBusy); // clone: error registry owns the device id.
            }
        } else if before == Some(device::RenderError::QueueBusy) {
            state.render_errors.remove(device_id);
        }
        Ok(before != state.render_errors.get(device_id).copied())
    }

    /// Writes a stored brightness to the deck (unless a set-up wash holds
    /// it) and records it as the runtime's brightness, both only while
    /// `ticket` is current: `None` when a restore of the device's settings
    /// has committed since the store, whose value then stands.
    /// The check, the write and the record are under the state lock that
    /// [`RuntimeView::settings_restored`] takes after the restore has
    /// advanced the epoch, so a restore lands either before the check (the
    /// write is skipped) or after the record (it replaces the value and
    /// syncs the deck).
    pub(super) fn apply_stored_brightness(
        &self,
        device_id: &myxstream_core::values::Id,
        serial: &Serial,
        percent: u8,
        washing: bool,
        defer_for_wake: bool,
        ticket: &crate::rpc::BrightnessTicket,
    ) -> Result<Option<device::HardwareWrite>, DeckError> {
        let mut state = self.mutable()?;
        if !ticket.current() {
            return Ok(None);
        }
        let hardware = if defer_for_wake {
            // The wake fence accepted this value; `pending` remains reserved
            // for a HID queue refusal.
            device::HardwareWrite::Submitted
        } else if washing {
            device::HardwareWrite::Submitted
        } else {
            self.output.set_brightness(serial, percent)?
        };
        // clone: desired brightness persists independently of this borrow.
        state.desired_brightness.insert(device_id.clone(), percent);
        if hardware == device::HardwareWrite::Pending {
            // clone: the pending set owns the device key until completion arrives.
            state.brightness_pending.insert(device_id.clone());
        } else {
            state.brightness_pending.remove(device_id);
        }
        Ok(Some(hardware))
    }

    pub(super) fn record_deferred_brightness(
        &self,
        device_id: &myxstream_core::values::Id,
        percent: u8,
    ) -> Result<(), DeckError> {
        let mut state = self.mutable()?;
        state.desired_brightness.insert(
            device_id.clone(), // clone: desired brightness persists beyond the request.
            percent,
        );
        state.brightness_pending.remove(device_id);
        Ok(())
    }

    pub(super) fn record_brightness(
        &self,
        device_id: &myxstream_core::values::Id,
        percent: u8,
        hardware: device::HardwareWrite,
    ) -> Result<(), DeckError> {
        let mut state = self.mutable()?;
        // clone: desired brightness persists independently of this RPC borrow.
        state.desired_brightness.insert(device_id.clone(), percent);
        if hardware == device::HardwareWrite::Pending {
            // clone: the pending set owns the device key until completion arrives.
            state.brightness_pending.insert(device_id.clone());
        } else {
            state.brightness_pending.remove(device_id);
        }
        Ok(())
    }

    pub(super) fn publish_host_brightness(
        &self,
        device_id: &myxstream_core::values::Id,
        percent: u8,
    ) {
        let Some(host) = &self.host else {
            return;
        };
        host.send_if_modified(|current| {
            if current
                .devices
                .iter()
                .find(|device| device.device.as_str() == device_id.as_str())
                .is_none_or(|device| device.brightness == Some(percent))
            {
                return false;
            }
            let next = Arc::make_mut(current);
            if let Some(device) = next
                .devices
                .iter_mut()
                .find(|device| device.device.as_str() == device_id.as_str())
            {
                device.brightness = Some(percent);
                true
            } else {
                false
            }
        });
    }

    /// Publish the whole catalogue roster before deploying its first control.
    /// Keep the live details of rows that have already been published.
    pub(super) fn publish_host_inventory(&self, snapshot: &Snapshot) {
        let Some(host) = &self.host else {
            return;
        };
        let devices = &snapshot.catalog.state().devices;
        host.send_if_modified(|current| {
            if current.devices_listed
                && current.devices.len() == devices.len()
                && devices.keys().all(|id| {
                    current.device(id.as_str()).is_some_and(|row| {
                        row.virtual_visible == host_virtual_visibility(snapshot, id)
                    })
                })
            {
                return false;
            }
            let next = Arc::make_mut(current);
            next.devices_listed = true;
            next.devices
                .retain(|row| devices.keys().any(|id| id.as_str() == row.device.as_str()));
            for id in devices.keys() {
                let virtual_visible = host_virtual_visibility(snapshot, id);
                if let Some(row) = next
                    .devices
                    .iter_mut()
                    .find(|row| row.device.as_str() == id.as_str())
                {
                    row.virtual_visible = virtual_visible;
                } else {
                    next.devices.push(DeviceSnapshot {
                        device: ActionDeviceId::new(id.as_str()),
                        connected: false,
                        brightness: None,
                        display: myxstream_actions_builtin::host::DisplayState::Awake,
                        virtual_visible,
                        page: None,
                        pages: Vec::new(),
                    });
                }
            }
            next.devices
                .sort_by(|left, right| left.device.as_str().cmp(right.device.as_str()));
            true
        });
    }

    pub(super) fn publish_host_device(
        &self,
        snapshot: &Snapshot,
        device_id: &myxstream_core::values::Id,
        connected: bool,
        deployed: Option<&DeployedTarget>,
        plugin_override: Option<&(myxstream_core::values::Id, myxstream_core::values::Id)>,
    ) {
        let Some(host) = &self.host else {
            return;
        };
        let fallback;
        let target = if let Some(deployed) = deployed {
            Some(deployed)
        } else {
            fallback = desired_target(snapshot, device_id, plugin_override);
            fallback.as_ref()
        };
        let (page, pages) = target.as_ref().map_or((None, Vec::new()), |target| {
            let pages = snapshot
                .catalog
                .state()
                .collections
                .get(device_id)
                .and_then(|collection| collection.profiles.get(&target.profile_id))
                .map(|profile| {
                    profile
                        .layout
                        .pages
                        .iter()
                        .map(|page| page.id.as_str().to_owned())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let page = pages
                .iter()
                .position(|page| page == target.page_id.as_str())
                .and_then(|position| {
                    Some((
                        u32::try_from(position).ok()?.saturating_add(1),
                        u32::try_from(pages.len()).ok()?,
                    ))
                });
            (page, pages)
        });
        let brightness = connected
            .then(|| {
                self.mutable()
                    .ok()
                    .and_then(|state| state.desired_brightness.get(device_id).copied())
                    .or_else(|| {
                        device_settings(snapshot, device_id)
                            .and_then(|settings| u8::try_from(settings.brightness.get()).ok())
                    })
            })
            .flatten();
        let display = self
            .mutable()
            .ok()
            .and_then(|state| state.displays.get(device_id).copied())
            .map_or(
                myxstream_actions_builtin::host::DisplayState::Awake,
                |policy| match policy.mode() {
                    DisplayMode::Awake => myxstream_actions_builtin::host::DisplayState::Awake,
                    DisplayMode::Sleeping => {
                        myxstream_actions_builtin::host::DisplayState::Sleeping
                    }
                    DisplayMode::Screensaver => {
                        myxstream_actions_builtin::host::DisplayState::Screensaver
                    }
                },
            );
        let virtual_visible = host_virtual_visibility(snapshot, device_id);
        let device = DeviceSnapshot {
            device: ActionDeviceId::new(device_id.as_str()),
            connected,
            brightness,
            display,
            virtual_visible,
            page,
            pages,
        };
        host.send_if_modified(|current| {
            if current
                .devices
                .iter()
                .find(|candidate| candidate.device == device.device)
                == Some(&device)
            {
                return false;
            }
            let next = Arc::make_mut(current);
            if let Some(existing) = next
                .devices
                .iter_mut()
                .find(|candidate| candidate.device == device.device)
            {
                *existing = device.clone(); // clone: the watch snapshot and comparison value both retain the row.
            } else {
                next.devices.push(device.clone()); // clone: the watch snapshot owns the new row after this closure.
                next.devices
                    .sort_by(|left, right| left.device.as_str().cmp(right.device.as_str()));
            }
            true
        });
    }
}

fn host_virtual_visibility(snapshot: &Snapshot, id: &myxstream_core::values::Id) -> Option<bool> {
    snapshot
        .catalog
        .state()
        .devices
        .get(id)
        .filter(|device| device.virtual_device)
        .map(|_| {
            device_settings(snapshot, id)
                .and_then(|settings| settings.virtual_surface.as_ref())
                .is_some_and(|surface| surface.visible)
        })
}
