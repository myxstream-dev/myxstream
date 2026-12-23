//! Device reconciliation, display transitions, virtual input, and HID input.

use crate::wire::wire_invariant;
use myxstream_ipc::error::Reason;

use super::{
    Arc, BTreeMap, BTreeSet, Count, DeckError, DeckInfo, DeployedTarget, DeviceId, DeviceRuntime,
    DeviceSet, DisplayMode, DisplayPolicy, Duration, FrameSource, GestureTracker, Handle,
    HidBridge, HidEvent, IdleSchedule, InputEvent, LiveFrameScheduler, NeoNavigation,
    OutputCommand, PhysicalActivity, ProviderGestureQueue, ProviderIndex, RegionFailure,
    RenderCompletion, RenderScheduler, RuntimeConnection, SetupWindow, SlotKind, Snapshot, Swipe,
    SwipeCompletion, WriteRegion, admit_devices, arm_wake_brightness, classify_page_swipe,
    connection_accepts_unconfigured_wash, desired_target, device, disconnect_contexts,
    dispatch_gesture, finish_wake_brightness, invariant, mpsc, navigate_relative,
    neo_touch_navigation, refresh_connection_for_model_change_after_trim,
    relative_navigation_available, remember_presentation_brightness, remember_profile_state,
    render_connection, runtime_descriptor, show_setup_preview, show_unconfigured, start_page_swipe,
    watch, wire_kind,
};

async fn announce_sdk_device(
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    connection: &mut RuntimeConnection,
) {
    let Some(provider) = providers
        .providers()
        .iter()
        .find(|provider| provider.id().as_str() == myxstream_plugins::sdk_provider::PROVIDER_ID)
    else {
        return;
    };
    if gestures
        .deliver_lifecycle(
            provider,
            myxstream_actions::ContextId::new(connection.device_id.as_str()),
            myxstream_actions::events::InputEvent::DeviceConnected(
                super::render::provider_device_info(connection),
            ),
        )
        .await
    {
        connection.connected_providers.insert(
            provider.id().as_str().to_owned(),
            Arc::clone(provider), // clone: the connection retains this device event owner through disconnect.
        );
    }
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "reconciliation applies hot-plug, offline-preview and atomic host-fact steps in order"
)]
pub(super) async fn reconcile_runtime(
    engine: &Handle,
    runtime: &Arc<DeviceRuntime>,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    renderer: &Arc<RenderScheduler>,
    frames: &Arc<LiveFrameScheduler>,
    render_completed: &mpsc::Sender<RenderCompletion>,
    devices: &mut watch::Receiver<DeviceSet>,
    connections: &mut BTreeMap<String, RuntimeConnection>,
) -> Result<(), DeckError> {
    let set = devices.borrow_and_update().clone(); // clone: reconciliation owns this discovery generation across awaits.
    let mut connection_changes = BTreeSet::new();
    let result = async {
        let mut snapshot = engine.committed();
        runtime.publish_host_inventory(&snapshot);
        let known_serials = snapshot
            .catalog
            .state()
            .devices
            .values()
            .map(|device| device.serial.as_str().to_owned())
            .collect::<BTreeSet<_>>();
        let admission = admit_devices(
            &known_serials,
            snapshot.catalog.state().devices.len(),
            &set.devices,
        );
        let mut admitted_serials = admission
            .admitted
            .iter()
            .map(|device| device.serial.as_str().to_owned())
            .collect::<BTreeSet<_>>();
        admitted_serials.extend(
            snapshot
                .catalog
                .state()
                .devices
                .values()
                .filter(|record| record.virtual_device)
                .map(|record| record.serial.as_str().to_owned()),
        );
        for device in &set.devices {
            if !admitted_serials.contains(device.serial.as_str()) {
                runtime.note_ignored(&device.serial);
            }
        }
        let removed = connections
            .keys()
            .filter(|serial| !admitted_serials.contains(serial.as_str()))
            .cloned() // clone: removed serials are processed after the registry traversal.
            .collect::<Vec<_>>();
        for serial in removed {
            if let Some(mut connection) = connections.remove(&serial) {
                connection_changes.insert(connection.device_id.clone()); // clone: delayed N2 notification owns the removed identity.
                if let Some(task) = connection.render_task.take() {
                    task.stop().await;
                }
                disconnect_contexts(gestures, &mut connection).await;
                // `lastSeenAt` is when this session last saw the deck
                // attached: its disconnect.
                runtime.note_seen(&connection.device_id)?;
                runtime.invalidate_device(&connection.device_id)?;
                runtime.release_wash_slot(&connection.device_id)?;
                frames.forget(&connection.info.serial).await?;
                runtime.output.set_virtual(&connection.info.serial, false);
            }
        }
        let mut admitted = admission.admitted;
        admitted.sort_by(|left, right| left.serial.cmp(&right.serial));
        for info in admitted {
            let already_known = known_serials.contains(info.serial.as_str());
            if !already_known {
                if let Err(error) = engine
                    .observe_physical_device(info.clone()) // clone: catalog admission and runtime connection each own observed facts.
                    .await
                {
                    if !matches!(error, DeckError::StoreNotLoaded { .. }) {
                        // A timed-out actor request may still commit. Revisit
                        // this generation without requiring another hotplug;
                        // the unloaded-store case is owned by the bounded
                        // admission backoff above and must never spin here.
                        devices.mark_changed();
                    }
                    return Err(error);
                }
                snapshot = engine.committed();
                runtime.publish_host_inventory(&snapshot);
            }
            let device_id = snapshot
                .catalog
                .state()
                .devices
                .iter()
                .find(|(_, device)| device.serial.as_str() == info.serial.as_str())
                .map(|(id, _)| id.clone()) // clone: the runtime connection owns the catalog identity.
                .ok_or(DeckError::Internal("observed device was not admitted"))?;
            let replaced = connections
                .get(info.serial.as_str())
                .is_none_or(|connection| connection.info.generation != info.generation);
            if !replaced {
                continue;
            }
            let notify_connection = already_known;
            runtime.note_seen(&device_id)?;
            let mut carried_preview = None;
            let mut carried_presentation_token = None;
            let mut carried_setup_window = SetupWindow::Closed;
            if let Some(mut old) = connections.remove(info.serial.as_str()) {
                if let Some(task) = old.render_task.take() {
                    task.stop().await;
                }
                disconnect_contexts(gestures, &mut old).await;
                runtime.invalidate_device(&old.device_id)?;
                frames.invalidate(&old.info.serial).await?;
                carried_preview = old.setup_preview.take();
                carried_presentation_token = old.presentation_token.take();
                carried_setup_window = old.setup_window;
            }
            // A new generation starts without scheduler state inherited from
            // the old handle, including its physical sleep gate.
            let _left_sleep = frames.leave_sleep(&info.serial).await?;
            let initial_brightness = apply_initial_brightness(runtime, &snapshot, &device_id)?;
            let mut connection =
                RuntimeConnection::new(info, device_id, &snapshot, runtime.clock.monotonic());
            announce_sdk_device(providers, gestures, &mut connection).await;
            if !connection.virtual_device {
                frames
                    .set_colour_trim_values(
                        &connection.info.serial,
                        colour_trim(&snapshot, &connection.device_id),
                    )
                    .await?;
            }
            runtime
                .output
                .set_virtual(&connection.info.serial, connection.virtual_device);
            let saved_brightness = device_settings(&snapshot, &connection.device_id)
                .and_then(|settings| u8::try_from(settings.brightness.get()).ok())
                .unwrap_or(50);
            remember_presentation_brightness(
                runtime,
                &mut connection,
                saved_brightness,
                initial_brightness,
            );
            if connection_accepts_unconfigured_wash(&snapshot, &connection) {
                connection.wash_slot = Some(runtime.ensure_wash_slot(&connection.device_id)?);
                connection.setup_preview = carried_preview;
                connection.presentation_token = carried_presentation_token;
            } else {
                connection.setup_window = carried_setup_window;
                if let Some(token) = carried_presentation_token {
                    frames
                        .end_presentation_override(&connection.info.serial, token)
                        .await?;
                }
                runtime.release_wash_slot(&connection.device_id)?;
            }
            if connection.wash_slot.is_some() {
                if notify_connection {
                    let _ = engine
                        .runtime_changed_notified(DeviceId::new(connection.device_id.clone())) // clone: the connection retains its identity for insertion.
                        .await;
                }
                show_unconfigured(runtime, renderer, frames, &mut connection).await?;
            } else {
                if notify_connection {
                    let _ = engine
                        .runtime_changed_notified(DeviceId::new(connection.device_id.clone())) // clone: the first sync and notification share the connection identity.
                        .await;
                }
                render_connection(
                    runtime,
                    providers,
                    gestures,
                    renderer,
                    frames,
                    render_completed,
                    &snapshot,
                    &mut connection,
                )
                .await?;
            }
            connections.insert(connection.info.serial.as_str().to_owned(), connection);
        }
        for (device_id, record) in snapshot
            .catalog
            .state()
            .devices
            .iter()
            .filter(|(_, record)| record.virtual_device)
        {
            let info = virtual_deck_info(record);
            match connections.get(record.serial.as_str()) {
                Some(connection) if connection.info.generation == info.generation => continue,
                // A reshape advances the generation; the old
                // incarnation goes (plugins see a disconnect, held keys are
                // released) and a new one connects at the new shape.
                Some(_) => {
                    if let Some(mut old) = connections.remove(record.serial.as_str()) {
                        if let Some(task) = old.render_task.take() {
                            task.stop().await;
                        }
                        disconnect_contexts(gestures, &mut old).await;
                        runtime.invalidate_device(&old.device_id)?;
                        frames.forget(&old.info.serial).await?;
                    }
                    connection_changes.insert(device_id.clone()); // clone: delayed N2 notification owns the reshaped identity.
                }
                None => {}
            }
            runtime.note_seen(device_id)?;
            let mut connection = RuntimeConnection::new(
                info,
                device_id.clone(), // clone: the runtime connection owns the catalogue id.
                &snapshot,
                runtime.clock.monotonic(),
            );
            announce_sdk_device(providers, gestures, &mut connection).await;
            runtime.output.set_virtual(&connection.info.serial, true);
            if connection_accepts_unconfigured_wash(&snapshot, &connection) {
                connection.wash_slot = Some(runtime.ensure_wash_slot(device_id)?);
                // The on-screen surface paints its local wash. Composing or
                // submitting a hardware wash here would both waste work and
                // violate the rule that a virtual deck has no hardware output.
            } else {
                render_connection(
                    runtime,
                    providers,
                    gestures,
                    renderer,
                    frames,
                    render_completed,
                    &snapshot,
                    &mut connection,
                )
                .await?;
            }
            connections.insert(record.serial.as_str().to_owned(), connection);
        }
        for device_id in snapshot.catalog.state().devices.keys() {
            let connected = connections
                .values()
                .any(|connection| connection.device_id == *device_id);
            let plugin_override = runtime.plugin_override_for(device_id)?;
            if !connected
                && let Err(error) = publish_offline_preview(
                    runtime,
                    renderer,
                    &snapshot,
                    device_id,
                    plugin_override.as_ref(),
                )
                .await
            {
                warn_offline_preview(&error, device_id);
            }
            let deployed = connections
                .values()
                .find(|connection| connection.device_id == *device_id)
                .and_then(|connection| {
                    Some(DeployedTarget {
                        // clone: host publication owns a stable target independent of the mutable connection.
                        profile_id: connection.deployed_profile.clone()?,
                        // clone: profile and page must come from the same observed connection state.
                        page_id: connection.deployed_page.clone()?,
                    })
                });
            runtime.publish_host_device(
                &snapshot,
                device_id,
                connected,
                deployed.as_ref(),
                plugin_override.as_ref(),
            );
        }
        Ok(())
    }
    .await;
    // Disconnects publish after teardown. Reconnects publish above before
    // their first sync, so a changed deployment settles in the following N2.
    // New catalogue admissions already notify through `observe_physical_device`;
    // these are the runtime-only disconnect, reconnect and replacement cases.
    for device_id in connection_changes {
        let _ = engine
            .runtime_changed_notified(DeviceId::new(device_id))
            .await;
    }
    result
}

pub(super) fn virtual_deck_info(
    record: &myxstream_deck_model::codec::deck_state::Device,
) -> DeckInfo {
    let class = record.descriptor_id.registry().map_or(
        // Custom grids use 96 × 96 key images. XL is the existing HID
        // class with that size; no HID transport is opened for this
        // synthetic connection.
        myxstream_deck_hid::ModelClass::Xl,
        |descriptor| {
            myxstream_deck_hid::class_for_product(descriptor.vid, descriptor.canonical_pid())
                .unwrap_or(myxstream_deck_hid::ModelClass::Xl)
        },
    );
    DeckInfo {
        serial: myxstream_deck_hid::Serial::new(record.serial.as_str()),
        vendor_id: 0,
        product_id: 0,
        class,
        firmware: None,
        unit_information: None,
        generation: u64::try_from(record.virtual_generation.get()).unwrap_or(u64::MAX),
    }
}

pub(super) async fn publish_offline_preview(
    runtime: &DeviceRuntime,
    renderer: &RenderScheduler,
    snapshot: &Arc<Snapshot>,
    device_id: &myxstream_core::values::Id,
    plugin_override: Option<&(myxstream_core::values::Id, myxstream_core::values::Id)>,
) -> Result<(), DeckError> {
    let device = snapshot
        .catalog
        .state()
        .devices
        .get(device_id)
        .ok_or(DeckError::NothingLive)?;
    let descriptor = device
        .descriptor_id
        .registry()
        .filter(|descriptor| descriptor.is_visual)
        .ok_or(DeckError::NoDisplay)?;
    let class = myxstream_deck_hid::class_for_product(descriptor.vid, descriptor.canonical_pid())
        .ok_or(DeckError::NoDisplay)?;
    let target = offline_preview_target(snapshot, device_id, plugin_override)
        .ok_or(DeckError::NothingLive)?;
    let selection = Some((
        target.profile_id.clone(), // clone: IPC identity and the compositor own the same profile.
        target.page_id.clone(),    // clone: as above for the page.
    ));
    let offline = renderer
        .compose_offline_page(
            Arc::clone(snapshot), // clone: blocking preview owns an immutable catalog head.
            device_id.clone(),    // clone: blocking preview owns its catalog identity.
            class,
            target.profile_id,
            target.page_id,
            Arc::clone(&runtime.clock), // clone: offline clock faces use the runtime clock seam.
            Arc::clone(&runtime.actions), // clone: providers describe the offline Infobar face.
        )
        .await?;
    runtime.publish_composed_frames(
        device_id,
        0,
        selection,
        FrameSource::Page,
        snapshot.revision,
        offline.theme_digest,
        offline.slots,
        offline.rasters,
    )
}

pub(super) fn offline_preview_target(
    snapshot: &Snapshot,
    device_id: &myxstream_core::values::Id,
    plugin_override: Option<&(myxstream_core::values::Id, myxstream_core::values::Id)>,
) -> Option<DeployedTarget> {
    desired_target(snapshot, device_id, plugin_override)
}

pub(super) fn warn_offline_preview(error: &DeckError, device_id: &myxstream_core::values::Id) {
    if matches!(error, DeckError::NothingLive) {
        tracing::debug!(?error, device = %device_id, "offline deck preview unavailable");
    } else if !matches!(error, DeckError::NoDisplay) {
        tracing::warn!(?error, device = %device_id, "offline deck preview failed");
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum OfflinePreviewDisposition {
    Published,
    Unavailable,
    Failed,
}

pub(super) fn finish_offline_preview(
    result: Result<(), DeckError>,
    device_id: &myxstream_core::values::Id,
) -> OfflinePreviewDisposition {
    match result {
        Ok(()) => OfflinePreviewDisposition::Published,
        Err(error) => {
            warn_offline_preview(&error, device_id);
            if matches!(error, DeckError::NoDisplay | DeckError::NothingLive) {
                OfflinePreviewDisposition::Unavailable
            } else {
                OfflinePreviewDisposition::Failed
            }
        }
    }
}

pub(super) fn apply_initial_brightness(
    runtime: &DeviceRuntime,
    snapshot: &Snapshot,
    device_id: &myxstream_core::values::Id,
) -> Result<device::HardwareWrite, DeckError> {
    let fallback = myxstream_deck_model::codec::device_settings::DeviceSettingsDocument::first_run(
        device_id.clone(), // clone: the temporary first-run document owns the device identity.
    );
    let settings = device_settings(snapshot, device_id).unwrap_or_else(|| fallback.settings());
    let serial = DeviceRuntime::serial(snapshot, device_id)?;
    let percent = u8::try_from(settings.brightness.get()).map_err(|_| {
        wire_invariant(
            "apply_initial_brightness",
            "settings.brightness",
            Reason::OutOfRange,
            None,
        )
    })?;
    let hardware = runtime.output.set_brightness(&serial, percent)?;
    runtime.record_brightness(device_id, percent, hardware)?;
    runtime.mutable()?.displays.insert(
        device_id.clone(), // clone: the display registry owns the catalog identity.
        DisplayPolicy::new(),
    );
    Ok(hardware)
}

pub(super) fn device_settings<'a>(
    snapshot: &'a Snapshot,
    device_id: &myxstream_core::values::Id,
) -> Option<&'a myxstream_deck_model::codec::device_settings::DeviceSettings> {
    snapshot
        .settings
        .get(device_id)
        .map(myxstream_deck_model::codec::device_settings::DeviceSettingsDocument::settings)
}

pub(super) fn idle_schedule(
    snapshot: &Snapshot,
    device_id: &myxstream_core::values::Id,
    now: Duration,
) -> IdleSchedule {
    let fallback = myxstream_deck_model::codec::device_settings::DeviceSettingsDocument::first_run(
        device_id.clone(), // clone: the temporary first-run document owns the device identity.
    );
    let settings = device_settings(snapshot, device_id).unwrap_or_else(|| fallback.settings());
    IdleSchedule::new(
        now,
        settings.sleep_after_minutes.minutes(),
        settings
            .screensaver
            .enabled
            .then(|| settings.screensaver.timeout_minutes.minutes()),
    )
}

pub(super) fn rearm_locked_resleep(
    runtime: &DeviceRuntime,
    snapshot: &Snapshot,
    connection: &mut RuntimeConnection,
) {
    let locked = runtime
        .mutable()
        .is_ok_and(|state| state.session_lock.locked == Some(true));
    let fallback = myxstream_deck_model::codec::device_settings::DeviceSettingsDocument::first_run(
        connection.device_id.clone(), // clone: the temporary first-run document owns the connection identity.
    );
    let sleeps_on_lock = device_settings(snapshot, &connection.device_id)
        .unwrap_or_else(|| fallback.settings())
        .sleep_on_lock;
    let prepared = snapshot
        .catalog
        .state()
        .collections
        .contains_key(&connection.device_id);
    connection.locked_resleep_at =
        (locked && sleeps_on_lock && prepared && connection.info.class.is_visual())
            .then(|| runtime.clock.monotonic() + Duration::from_secs(60));
}

pub(super) const WAKE_PRESENTATION_FENCE: Duration = Duration::from_millis(100);

/// Publishes the woken host state, then gives every action provider one
/// bounded opportunity to return its latest whole-slot presentation before
/// the first resumed render request is built.
pub(super) async fn fence_wake_presentations(
    runtime: &DeviceRuntime,
    providers: &ProviderIndex,
    snapshot: &Snapshot,
    connection: &mut RuntimeConnection,
) -> Result<(), DeckError> {
    let target = runtime.selected_target_for(snapshot, &connection.device_id)?;
    let plugin_override = runtime.plugin_override_for(&connection.device_id)?;
    runtime.publish_host_device(
        snapshot,
        &connection.device_id,
        true,
        target.as_ref(),
        plugin_override.as_ref(),
    );
    let mut fences = tokio::task::JoinSet::new();
    for provider in providers.providers() {
        let provider = Arc::clone(provider); // clone: each concurrent fence task owns its provider handle.
        fences.spawn(async move { provider.presentation_fence().await });
    }
    let expected = fences.len();
    let mut commands = Vec::new();
    let collect = async {
        for _ in 0..expected {
            if let Some(Ok(Ok(current))) = fences.join_next().await {
                commands.extend(current);
            }
        }
    };
    let _ = tokio::time::timeout(WAKE_PRESENTATION_FENCE, collect).await;
    fences.abort_all();
    for command in commands {
        let (scope, context) = command.context.deployment_parts();
        if scope.is_none_or(|device| device == connection.device_id.as_str())
            && connection.contexts.contains_key(context)
            && let OutputCommand::Present(presentation) = command.command
        {
            remember_profile_state(connection, context, presentation.state);
            connection
                .presentations
                .insert(context.to_owned(), Arc::new(*presentation));
        }
    }
    #[cfg(test)]
    runtime.wake_requests.lock().unwrap().push(
        connection
            .presentations
            .iter()
            .map(|(context, presentation)| {
                (
                    context.clone(), // clone: the test recorder owns a stable context key.
                    presentation
                        .report
                        .clone() // clone: the recorder owns the report seen at first wake render.
                        .or_else(|| presentation.readout.clone()), // clone: the recorder owns the fallback readout.
                )
            })
            .collect(),
    );
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "display effects join actor-owned HID, render and notification seams"
)]
pub(super) async fn apply_display_transition(
    engine: &Handle,
    runtime: &Arc<DeviceRuntime>,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    renderer: &Arc<RenderScheduler>,
    frames: &Arc<LiveFrameScheduler>,
    completed: &mpsc::Sender<RenderCompletion>,
    snapshot: &Arc<Snapshot>,
    connection: &mut RuntimeConnection,
    mode: DisplayMode,
) -> Result<(), DeckError> {
    apply_display_transition_after_brightness(
        engine, runtime, providers, gestures, renderer, frames, completed, snapshot, connection,
        mode, None,
    )
    .await
}

/// Darkens and blanks one physical visual deck, retaining refused blank
/// payloads for the actor's existing region retry cadence.
pub(super) async fn enter_sleep_display(
    runtime: &DeviceRuntime,
    frames: &LiveFrameScheduler,
    snapshot: &Snapshot,
    connection: &mut RuntimeConnection,
    applied_brightness: Option<device::HardwareWrite>,
) -> Result<(), DeckError> {
    let settings = device_settings(snapshot, &connection.device_id).ok_or(DeckError::Internal(
        "connected device settings are unavailable",
    ))?;
    // Retire a screensaver pass before the sleep blank enters the writer
    // lane. Page changes made after this transition create a fresh worker
    // whose client-only rasters cannot overtake the blank on hardware.
    if let Some(worker) = connection.render_task.take() {
        worker.stop().await;
        connection.completed_render_version = connection.render_version;
    }
    connection.wake_brightness = None;
    connection.shortest_interval = None;
    connection.client_frames_active = false;
    connection.clear_aligned_redraw();
    let hardware = if let Some(hardware) = applied_brightness {
        hardware
    } else {
        let hardware = runtime.output.set_brightness(&connection.info.serial, 0)?;
        runtime.record_brightness(
            &connection.device_id,
            u8::try_from(settings.brightness.get()).map_err(|_| {
                wire_invariant(
                    "enter_sleep_display",
                    "settings.brightness",
                    Reason::OutOfRange,
                    None,
                )
            })?,
            hardware,
        )?;
        hardware
    };
    remember_presentation_brightness(runtime, connection, 0, hardware);
    if !connection.virtual_device && connection.info.class.is_visual() {
        let submit = hardware != device::HardwareWrite::Pending;
        let pending = frames
            .enter_sleep(&connection.info.serial, connection.info.class, submit)
            .await?;
        let retry_at = runtime.clock.monotonic() + Duration::from_millis(150);
        for region in pending.into_iter().filter_map(WriteRegion::from_hid_region) {
            connection.failed_regions.insert(
                region,
                RegionFailure {
                    failures: 0,
                    retries: 0,
                    retry_at: Some(retry_at),
                },
            );
        }
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "display effects join actor-owned HID, render and notification seams"
)]
pub(super) async fn apply_display_transition_after_brightness(
    engine: &Handle,
    runtime: &Arc<DeviceRuntime>,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    renderer: &Arc<RenderScheduler>,
    frames: &Arc<LiveFrameScheduler>,
    completed: &mpsc::Sender<RenderCompletion>,
    snapshot: &Arc<Snapshot>,
    connection: &mut RuntimeConnection,
    mode: DisplayMode,
    applied_brightness: Option<device::HardwareWrite>,
) -> Result<(), DeckError> {
    let left_sleep = if mode != DisplayMode::Sleeping && !connection.virtual_device {
        frames.leave_sleep(&connection.info.serial).await?
    } else {
        false
    };
    if connection.wash_slot.is_some() {
        if mode == DisplayMode::Awake && runtime.wake_pending(&connection.device_id)? {
            connection.wake_brightness = None;
            runtime.wake_completed(&connection.device_id)?;
        }
        return show_setup_preview(runtime, renderer, frames, connection).await;
    }
    if mode == DisplayMode::Sleeping {
        return enter_sleep_display(runtime, frames, snapshot, connection, applied_brightness)
            .await;
    }
    let settings = device_settings(snapshot, &connection.device_id).ok_or(DeckError::Internal(
        "connected device settings are unavailable",
    ))?;
    // A display transition replaces the outgoing surface's wall schedule.
    // Ordinary awake requests, including scroll passes, keep it intact.
    let waking_from_sleep =
        mode == DisplayMode::Awake && runtime.wake_pending(&connection.device_id)?;
    connection.clear_aligned_redraw();
    if waking_from_sleep && !connection.virtual_device {
        connection
            .failed_regions
            .retain(|region, _| *region == WriteRegion::Brightness);
        if !left_sleep {
            frames.wake_from_sleep(&connection.info.serial).await?;
        }
    } else {
        frames.invalidate(&connection.info.serial).await?;
    }
    if mode == DisplayMode::Awake {
        fence_wake_presentations(runtime, providers, snapshot, connection).await?;
    }
    let render = render_connection(
        runtime, providers, gestures, renderer, frames, completed, snapshot, connection,
    )
    .await;
    if waking_from_sleep {
        arm_wake_brightness(runtime, snapshot, connection)?;
        if render.is_err()
            && let Some(wake) = connection.wake_brightness.as_mut()
        {
            wake.render_finished = true;
            finish_wake_brightness(runtime, connection)?;
        }
        return render;
    }
    render?;
    if mode == DisplayMode::Awake {
        let percent = u8::try_from(settings.brightness.get()).map_err(|_| {
            wire_invariant(
                "apply_display_transition_after_brightness",
                "settings.brightness",
                Reason::OutOfRange,
                None,
            )
        })?;
        let hardware = runtime
            .output
            .set_brightness(&connection.info.serial, percent)?;
        runtime.record_brightness(&connection.device_id, percent, hardware)?;
        remember_presentation_brightness(runtime, connection, percent, hardware);
    }
    let _ = engine;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "settings effects use the same actor-owned display and render seams as idle transitions"
)]
pub(super) async fn apply_updated_settings(
    engine: &Handle,
    runtime: &Arc<DeviceRuntime>,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    renderer: &Arc<RenderScheduler>,
    frames: &Arc<LiveFrameScheduler>,
    completed: &mpsc::Sender<RenderCompletion>,
    snapshot: &Arc<Snapshot>,
    connection: &mut RuntimeConnection,
) -> Result<(), DeckError> {
    let settings = device_settings(snapshot, &connection.device_id).ok_or(DeckError::Internal(
        "connected device settings are unavailable",
    ))?;
    let trim_changed = if connection.virtual_device {
        false
    } else {
        frames
            .set_colour_trim_values(
                &connection.info.serial,
                colour_trim(snapshot, &connection.device_id),
            )
            .await?
    };
    connection.idle = idle_schedule(snapshot, &connection.device_id, runtime.clock.monotonic());
    let locked = runtime
        .mutable()
        .is_ok_and(|state| state.session_lock.locked == Some(true));
    let (before, after) = {
        let mut state = runtime.mutable()?;
        let display = state
            .displays
            .entry(connection.device_id.clone()) // clone: display policy owns the stable device id.
            .or_insert_with(DisplayPolicy::new);
        let before = display.mode();
        if locked
            && settings.sleep_on_lock
            && snapshot
                .catalog
                .state()
                .collections
                .contains_key(&connection.device_id)
            && connection.info.class.is_visual()
        {
            display.sleep(true);
        } else if (display.lock_slept() && !settings.sleep_on_lock)
            || (display.mode() == DisplayMode::Sleeping
                && settings.sleep_after_minutes.minutes() == 0)
            || (display.mode() == DisplayMode::Screensaver && !settings.screensaver.enabled)
        {
            let _consumed = display.physical_activity();
        }
        (before, display.mode())
    };
    rearm_locked_resleep(runtime, snapshot, connection);
    if before != after {
        if after == DisplayMode::Awake {
            runtime.diagnostics.display_woke();
        }
        apply_display_transition(
            engine, runtime, providers, gestures, renderer, frames, completed, snapshot,
            connection, after,
        )
        .await?;
        let _ = engine
            .runtime_changed_notified(DeviceId::new(connection.device_id.clone())) // clone: notification owns the device identity.
            .await;
    } else if after != DisplayMode::Sleeping {
        refresh_connection_for_model_change_after_trim(
            runtime,
            providers,
            gestures,
            renderer,
            frames,
            completed,
            snapshot,
            connection,
            true,
            trim_changed,
        )
        .await?;
    }
    Ok(())
}

pub(super) fn colour_trim(snapshot: &Snapshot, device_id: &myxstream_core::values::Id) -> [u8; 4] {
    let trim = device_settings(snapshot, device_id)
        .map(myxstream_deck_model::codec::device_settings::DeviceSettings::effective_colour_trim)
        .unwrap_or_default();
    [
        u8::try_from(trim.red.get()).unwrap_or(100),
        u8::try_from(trim.green.get()).unwrap_or(100),
        u8::try_from(trim.blue.get()).unwrap_or(100),
        u8::try_from(trim.gamma.get()).unwrap_or(100),
    ]
}

#[expect(
    clippy::too_many_arguments,
    reason = "virtual input deliberately enters the complete HID-equivalent runtime path"
)]
pub(super) async fn handle_virtual_input(
    engine: &Handle,
    runtime: &Arc<DeviceRuntime>,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    renderer: &Arc<RenderScheduler>,
    frames: &Arc<LiveFrameScheduler>,
    render_completed: &mpsc::Sender<RenderCompletion>,
    swipe_tasks: &mut tokio::task::JoinSet<SwipeCompletion>,
    connections: &mut BTreeMap<String, RuntimeConnection>,
    holds: &mut BTreeMap<(String, u8), BTreeSet<u64>>,
    owner: u64,
    params: device::VirtualInputParams,
) -> Result<device::VirtualInputResult, DeckError> {
    let snapshot = engine.committed();
    let (serial, generation, admitted) = validate_virtual_input(&snapshot, connections, &params)?;
    let accepted = admitted.len();
    for (index, pressed) in admitted {
        let key = (serial.as_str().to_owned(), index);
        let emit = if pressed {
            let owners = holds.entry(key).or_default();
            let first = owners.is_empty();
            first & owners.insert(owner)
        } else if let Some(owners) = holds.get_mut(&key) {
            let removed = owners.remove(&owner);
            let last = removed && owners.is_empty();
            if last {
                holds.remove(&key);
            }
            last
        } else {
            false
        };
        if emit {
            handle_hid_event(
                engine,
                runtime,
                providers,
                gestures,
                renderer,
                frames,
                render_completed,
                swipe_tasks,
                connections,
                HidEvent::Input {
                    serial: serial.clone(), // clone: the emitted event owns the admitted connection serial.
                    generation,
                    event: InputEvent::Key { index, pressed },
                },
            )
            .await?;
        }
    }
    Ok(device::VirtualInputResult {
        revision: engine.committed().revision,
        accepted: Count::new(u64::try_from(accepted).map_err(|_| {
            wire_invariant("handle_virtual_input", "accepted", Reason::OutOfRange, None)
        })?)
        .ok_or_else(invariant)?,
    })
}

#[expect(
    clippy::type_complexity,
    reason = "the admitted synthetic HID event keeps its wire tuple explicit"
)]
pub(super) fn validate_virtual_input(
    snapshot: &Snapshot,
    connections: &BTreeMap<String, RuntimeConnection>,
    params: &device::VirtualInputParams,
) -> Result<(myxstream_deck_hid::Serial, u64, Vec<(u8, bool)>), DeckError> {
    let record = snapshot
        .catalog
        .state()
        .devices
        .get(params.device_id.id())
        .ok_or_else(|| DeckError::UnknownDeck(params.device_id.clone()))?; // clone: the error owns the requested id.
    if !record.virtual_device {
        return Err(DeckError::NotVirtual);
    }
    let (serial, generation) = connections
        .values()
        .find(|connection| connection.device_id == *params.device_id.id())
        // clone: the admitted input outlives the borrowed connection lookup.
        .map(|connection| (connection.info.serial.clone(), connection.info.generation))
        .ok_or(DeckError::Disconnected)?;
    if params.generation.get() != generation {
        return Err(DeckError::StaleGeneration);
    }
    let key_count = record.geometry().keys;
    let mut admitted = Vec::with_capacity(params.inputs.as_slice().len());
    for input in params.inputs.as_slice() {
        let index = u8::try_from(input.index.get()).map_err(|_| DeckError::OutsideGeometry)?;
        if usize::from(index) >= key_count {
            return Err(DeckError::OutsideGeometry);
        }
        admitted.push((index, input.pressed));
    }
    Ok((serial, generation, admitted))
}

pub(super) fn release_virtual_owner(
    owner: u64,
    holds: &mut BTreeMap<(String, u8), BTreeSet<u64>>,
    connections: &BTreeMap<String, RuntimeConnection>,
) -> Vec<HidEvent> {
    let mut released = Vec::new();
    holds.retain(|(serial, index), owners| {
        let owner_removed = owners.remove(&owner);
        if owner_removed
            && owners.is_empty()
            && let Some(connection) = connections.get(serial)
        {
            released.push(HidEvent::Input {
                serial: connection.info.serial.clone(), // clone: the release event owns the connection serial.
                generation: connection.info.generation,
                event: InputEvent::Key {
                    index: *index,
                    pressed: false,
                },
            });
        }
        !owners.is_empty()
    });
    released
}

/// Overflow reconciliation. For each affected deck it replays,
/// through the normal input path, every key or dial-push edge the input lane
/// dropped (so wake, identify, flash, Neo navigation and the hold set all
/// apply), then repaints the deck. A deck with an edge still in the lane
/// replays nothing and is returned for a later pass.
#[expect(
    clippy::too_many_arguments,
    reason = "reconciliation replays and repaints through the same seams as the actor's input path"
)]
pub(super) async fn reconcile_overflowed(
    engine: &Handle,
    bridge: &HidBridge,
    serials: BTreeSet<String>,
    runtime: &Arc<DeviceRuntime>,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    renderer: &Arc<RenderScheduler>,
    frames: &Arc<LiveFrameScheduler>,
    render_completed: &mpsc::Sender<RenderCompletion>,
    swipe_tasks: &mut tokio::task::JoinSet<SwipeCompletion>,
    connections: &mut BTreeMap<String, RuntimeConnection>,
) -> BTreeSet<String> {
    let mut deferred = BTreeSet::new();
    for serial in serials {
        let Some((device_serial, generation)) = connections.get(&serial).map(|connection| {
            // clone: each replayed event owns the connection's serial.
            (connection.info.serial.clone(), connection.info.generation)
        }) else {
            continue;
        };
        let reconciliation = bridge.take_reconciliation(&serial, generation);
        for (kind, index, pressed) in reconciliation.replay {
            let event = match kind {
                SlotKind::Key => InputEvent::Key { index, pressed },
                SlotKind::Dial => InputEvent::DialPush { index, pressed },
                // The Infobar takes no input, so nothing of it is replayed.
                SlotKind::Infobar => continue,
            };
            if let Err(error) = handle_hid_event(
                engine,
                runtime,
                providers,
                gestures,
                renderer,
                frames,
                render_completed,
                swipe_tasks,
                connections,
                HidEvent::Input {
                    serial: device_serial.clone(), // clone: the synthetic event owns its serial.
                    generation,
                    event,
                },
            )
            .await
            {
                tracing::warn!(?error, "replayed deck HID input failed");
            }
        }
        let snapshot = engine.committed();
        let Some(connection) = connections.get_mut(&serial) else {
            continue;
        };
        let _ = frames.invalidate(&connection.info.serial).await;
        if connection.wash_slot.is_some() {
            let _ = show_setup_preview(runtime, renderer, frames, connection).await;
        } else {
            let _ = render_connection(
                runtime,
                providers,
                gestures,
                renderer,
                frames,
                render_completed,
                &snapshot,
                connection,
            )
            .await;
        }
        if reconciliation.pending {
            deferred.insert(serial);
        }
    }
    deferred
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "input pre-routing explicitly receives each runtime-owned seam"
)]
pub(super) async fn handle_hid_event(
    engine: &Handle,
    runtime: &Arc<DeviceRuntime>,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    renderer: &Arc<RenderScheduler>,
    frames: &Arc<LiveFrameScheduler>,
    render_completed: &mpsc::Sender<RenderCompletion>,
    swipe_tasks: &mut tokio::task::JoinSet<SwipeCompletion>,
    connections: &mut BTreeMap<String, RuntimeConnection>,
    event: HidEvent,
) -> Result<(), DeckError> {
    let HidEvent::Input {
        serial,
        generation,
        event,
    } = event
    else {
        if let HidEvent::WriteResult(result) = event
            && let Some(connection) = connections.get_mut(result.serial.as_str())
            && connection.info.generation == result.generation
            && let Some(region) = WriteRegion::from_result(&result)
        {
            if result.success {
                connection.failed_regions.remove(&region);
                if region == WriteRegion::Brightness
                    && let Ok(mut state) = runtime.mutable()
                {
                    state.brightness_pending.remove(&connection.device_id);
                }
            } else {
                if region != WriteRegion::Brightness {
                    frames.forget_deployed(&result.serial)?;
                }
                let failure = connection
                    .failed_regions
                    .entry(region)
                    .or_insert(RegionFailure {
                        failures: 0,
                        retries: 0,
                        retry_at: None,
                    });
                failure.failures = failure.failures.saturating_add(1);
                // Retrying stops here, so no deadline stays armed: a past
                // one would wake the actor on every pass.
                failure.retry_at = (failure.failures < 3 && failure.retries < 3)
                    .then(|| runtime.clock.monotonic() + Duration::from_millis(150));
                // The deck's brightness is now unknown, so a later
                // presentation writes it again, as after a refused last retry.
                if region == WriteRegion::Brightness && failure.retry_at.is_none() {
                    connection.presentation_brightness = None;
                }
            }
            let error = if connection.failed_regions.is_empty() {
                (connection.admission_retries >= 3).then_some(device::RenderError::QueueBusy)
            } else {
                Some(device::RenderError::UpdateFailed)
            };
            let changed = runtime.set_render_error(&connection.device_id, error)?;
            if changed {
                let _ = engine
                    // clone: failure notification dispatch owns the connection identity.
                    .runtime_changed_notified(DeviceId::new(connection.device_id.clone()))
                    .await;
            }
            if finish_wake_brightness(runtime, connection)? {
                let _ = engine
                    .runtime_changed_notified(DeviceId::new(
                        connection.device_id.clone(), // clone: wake completion notification owns the device identity.
                    ))
                    .await;
            }
        }
        return Ok(());
    };
    let Some(connection) = connections.get_mut(serial.as_str()) else {
        return Ok(());
    };
    if connection.info.generation != generation {
        return Ok(());
    }
    let snapshot = engine.committed();
    let slot = match event {
        InputEvent::Key { index, .. } => Some((SlotKind::Key, index)),
        InputEvent::DialPush { index, .. } | InputEvent::DialRotate { index, .. } => {
            Some((SlotKind::Dial, index))
        }
        InputEvent::Touch { x, .. } => connection.info.class.touchscreen().and_then(|touch| {
            let count = u16::from(connection.info.class.dial_count());
            (count != 0).then_some((
                SlotKind::Dial,
                u8::try_from(x / (touch.width / count)).ok()?,
            ))
        }),
        _ => None,
    };
    let pressed = matches!(
        event,
        InputEvent::Key { pressed: true, .. } | InputEvent::DialPush { pressed: true, .. }
    );
    let released = matches!(
        event,
        InputEvent::Key { pressed: false, .. } | InputEvent::DialPush { pressed: false, .. }
    );
    let flash_owed_release = slot.is_some_and(|(kind, index)| {
        connection.flash.is_some()
            && released
            && connection
                .trackers
                .get(&(kind, index))
                .is_some_and(GestureTracker::any_pressed)
    });
    if let Some((kind, index)) = slot {
        if released && connection.flash_holds.remove(&(kind, index)) {
            runtime.set_held(&connection.device_id, wire_kind(kind), index, false)?;
            return Ok(());
        }
        if connection.flash.is_some() && !flash_owed_release {
            if pressed {
                connection.flash_holds.insert((kind, index));
                runtime.set_held(&connection.device_id, wire_kind(kind), index, true)?;
            }
            return Ok(());
        }
    } else if connection.flash.is_some() {
        return Ok(());
    }
    let settings = device_settings(&snapshot, &connection.device_id).ok_or(DeckError::Internal(
        "connected device settings are unavailable",
    ))?;
    if !flash_owed_release {
        connection.idle =
            idle_schedule(&snapshot, &connection.device_id, runtime.clock.monotonic());
        // The lock grace re-arms after every physical input, not only the
        // input that happened to wake the display.
        rearm_locked_resleep(runtime, &snapshot, connection);
    }
    if let Some((kind, index)) = slot {
        if released && connection.wake_holds.remove(&(kind, index)) {
            runtime.set_held(&connection.device_id, wire_kind(kind), index, false)?;
            return Ok(());
        }
        // A release owed to a press that went down while live is
        // never wake input. The hold set records every such press, including
        // ones identify capture or a Neo touch key
        // consumed before gesture dispatch; the trackers also hold presses
        // replayed by HID overflow reconciliation, which bypasses the hold set.
        let owed_release = released
            && (connection
                .trackers
                .get(&(kind, index))
                .is_some_and(GestureTracker::any_pressed)
                || runtime.is_held(&connection.device_id, wire_kind(kind), index)?);
        let activity = if owed_release || flash_owed_release {
            PhysicalActivity {
                consumed: false,
                woke: false,
            }
        } else {
            runtime.physical_activity(&connection.device_id)?
        };
        if activity.woke {
            runtime.diagnostics.display_woke();
            apply_display_transition(
                engine,
                runtime,
                providers,
                gestures,
                renderer,
                frames,
                render_completed,
                &snapshot,
                connection,
                DisplayMode::Awake,
            )
            .await?;
            // N2 for the new `display.state`, as the idle and Wake paths
            // announce theirs, so Settings does not keep showing
            // Sleep disabled after a key has woken the deck.
            let _ = engine
                .runtime_changed_notified(DeviceId::new(
                    connection.device_id.clone(), // clone: the notification owns the woken device identity.
                ))
                .await;
        }
        if activity.consumed {
            if pressed {
                connection.wake_holds.insert((kind, index));
            }
            return Ok(());
        }
        if pressed || released {
            runtime.set_held(&connection.device_id, wire_kind(kind), index, pressed)?;
        }
        if released
            && runtime.swallow_identify_release(&connection.device_id, wire_kind(kind), index)?
        {
            return Ok(());
        }
        if pressed || matches!(event, InputEvent::DialRotate { .. }) {
            let captured = runtime.capture_identify(
                &connection.device_id,
                wire_kind(kind),
                index,
                // clone: gesture dispatch retains the deployed profile beyond this call.
                connection.deployed_profile.clone(),
                // clone: gesture dispatch retains the deployed page beyond this call.
                connection.deployed_page.clone(),
            )?;
            if !captured.is_empty() {
                for device_id in captured {
                    let _ = engine
                        .runtime_changed_notified(DeviceId::new(device_id))
                        .await;
                }
                return Ok(());
            }
        }
        if let InputEvent::Key { index, pressed } = event
            && let Some(navigation) = runtime_descriptor(connection)
                .and_then(|descriptor| neo_touch_navigation(descriptor, index))
        {
            if pressed {
                let direction = match navigation {
                    NeoNavigation::Previous => Swipe::Previous,
                    NeoNavigation::Next => Swipe::Next,
                };
                if !relative_navigation_available(runtime, &snapshot, connection)? {
                    return Ok(());
                }
                navigate_relative(engine, runtime, &snapshot, connection, direction).await?;
                frames.invalidate(&connection.info.serial).await?;
                let navigated = engine.committed();
                if connection.wash_slot.is_some() {
                    show_setup_preview(runtime, renderer, frames, connection).await?;
                } else {
                    render_connection(
                        runtime,
                        providers,
                        gestures,
                        renderer,
                        frames,
                        render_completed,
                        &navigated,
                        connection,
                    )
                    .await?;
                }
            }
            return Ok(());
        }
        if let InputEvent::Touch { kind, x, y, end } = event {
            let descriptor_id = snapshot
                .catalog
                .state()
                .devices
                .get(&connection.device_id)
                .map(|device| device.descriptor_id.as_str())
                .unwrap_or_default();
            let enabled = settings.effective_swipe_changes_page(descriptor_id);
            let width = connection
                .info
                .class
                .touchscreen()
                .map_or(0, |touch| touch.width);
            if let Some(swipe) = classify_page_swipe(kind, (x, y), end, width, enabled) {
                if start_page_swipe(engine, runtime, &snapshot, connection, swipe, swipe_tasks)? {
                    frames.invalidate(&connection.info.serial).await?;
                    if connection.wash_slot.is_some() {
                        show_setup_preview(runtime, renderer, frames, connection).await?;
                    } else {
                        render_connection(
                            runtime,
                            providers,
                            gestures,
                            renderer,
                            frames,
                            render_completed,
                            &snapshot,
                            connection,
                        )
                        .await?;
                    }
                }
                return Ok(());
            }
        }
        let tracker = connection.trackers.entry((kind, index)).or_default();
        for gesture in tracker.input(event, runtime.clock.monotonic()) {
            dispatch_gesture(
                &snapshot, providers, gestures, connection, kind, index, gesture,
            );
        }
    }
    render_connection(
        runtime,
        providers,
        gestures,
        renderer,
        frames,
        render_completed,
        &snapshot,
        connection,
    )
    .await
}
