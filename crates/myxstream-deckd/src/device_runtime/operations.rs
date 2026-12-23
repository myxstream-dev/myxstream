//! Runtime retries, brightness restoration, and capability dispatch.

use super::{
    ActionError, ActionInput, Arc, BTreeMap, BrightnessCoalescer, CapabilityRequest, Consumed,
    DeckError, DeviceId, DeviceRuntime, DisplayMode, DisplayPolicy, Duration, FLASH_BRIGHTNESS,
    Handle, LiveFrameScheduler, ProviderGestureQueue, ProviderIndex, RegionFailure,
    RenderCompletion, RenderScheduler, RuntimeClock, RuntimeConnection, Snapshot, Swipe,
    WakeBrightness, WriteRegion, apply_display_transition, device, device_settings, idle_schedule,
    mpsc, navigate_plugin_page, navigate_relative, oneshot, ops, rearm_locked_resleep,
    render_connection, show_setup_preview,
};

pub(super) fn startup_render_targets(
    connections: &BTreeMap<String, RuntimeConnection>,
) -> BTreeMap<String, (u64, u64)> {
    connections
        .iter()
        .filter(|(_, connection)| connection.render_task.is_some())
        .map(|(serial, connection)| {
            (
                serial.clone(), // clone: readiness owns the identity until that render completes.
                (connection.info.generation, connection.render_version),
            )
        })
        .collect()
}

pub(super) fn finish_startup_if_rendered(
    ready: &mut Option<oneshot::Sender<()>>,
    pending: &BTreeMap<String, (u64, u64)>,
    discovery_complete: bool,
) {
    if discovery_complete
        && pending.is_empty()
        && let Some(ready) = ready.take()
    {
        let _sent = ready.send(());
    }
}

/// Failed writes are retried at a 150 ms cadence, at most three times,
/// while retaining the latest desired brightness/frame rather than
/// replaying stale bytes.
pub(super) fn next_retry_delay(
    runtime: &DeviceRuntime,
    connections: &BTreeMap<String, RuntimeConnection>,
) -> Option<Duration> {
    let now = runtime.clock.monotonic();
    connections
        .values()
        .flat_map(|connection| {
            connection
                .failed_regions
                .values()
                .filter_map(|failure| failure.retry_at)
                .chain(connection.admission_retry_at)
        })
        .map(|deadline| deadline.saturating_sub(now))
        .min()
}

/// Waits until `deadline` on the runtime clock, or forever without one.
pub(super) async fn level_wake(clock: &dyn RuntimeClock, deadline: Option<Duration>) {
    match deadline {
        Some(deadline) => clock.sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

pub(super) async fn wait_retry(delay: Option<Duration>) {
    match delay {
        Some(delay) => tokio::time::sleep(delay).await,
        None => std::future::pending().await,
    }
}

pub(super) fn retry_pending_writes(
    runtime: &Arc<DeviceRuntime>,
    frames: &Arc<LiveFrameScheduler>,
    snapshot: &Arc<Snapshot>,
    connections: &mut BTreeMap<String, RuntimeConnection>,
) {
    for connection in connections.values_mut() {
        let now = runtime.clock.monotonic();
        let due = connection
            .failed_regions
            .iter()
            .filter_map(|(region, failure)| {
                (failure.failures < 3
                    && failure.retries < 3
                    && failure.retry_at.is_some_and(|at| now >= at))
                .then_some(*region)
            })
            .collect::<Vec<_>>();
        let sleeping = runtime
            .display_mode(&connection.device_id)
            .is_ok_and(|mode| mode == DisplayMode::Sleeping);
        let blank_waits_for_brightness = sleeping
            && connection
                .failed_regions
                .get(&WriteRegion::Brightness)
                .is_some_and(|failure| {
                    failure.failures < 3 && failure.retries < 3 && failure.retry_at.is_some()
                });
        let mut ordered_sleep_blank_retry = false;
        for region in due {
            if blank_waits_for_brightness && region != WriteRegion::Brightness {
                if let Some(failure) = connection.failed_regions.get_mut(&region) {
                    // Brightness owns the next attempt. Keep the blank on the
                    // bounded cadence without consuming its own retry budget
                    // or leaving a past deadline that spins the actor.
                    failure.retry_at = Some(now + Duration::from_millis(150));
                }
                continue;
            }
            let pending = if region == WriteRegion::Brightness {
                let saved = runtime
                    .mutable()
                    .ok()
                    .and_then(|state| state.desired_brightness.get(&connection.device_id).copied())
                    .or_else(|| {
                        device_settings(snapshot, &connection.device_id)
                            .and_then(|settings| u8::try_from(settings.brightness.get()).ok())
                    })
                    .unwrap_or(50);
                let target = if connection.wake_brightness.is_some() {
                    0
                } else if connection.flash.is_some() || connection.wash_slot.is_some() {
                    FLASH_BRIGHTNESS
                } else if runtime
                    .display_mode(&connection.device_id)
                    .unwrap_or(DisplayMode::Awake)
                    == DisplayMode::Sleeping
                {
                    0
                } else {
                    saved
                };
                if let Ok(hardware) = runtime
                    .output
                    .set_brightness(&connection.info.serial, target)
                {
                    let _ = runtime.record_brightness(&connection.device_id, saved, hardware);
                    connection.presentation_brightness = Some(target);
                    hardware == device::HardwareWrite::Pending
                } else {
                    connection.presentation_brightness = None;
                    true
                }
            } else {
                if sleeping && !ordered_sleep_blank_retry {
                    frames.begin_sleep_blank_retry(&connection.info.serial);
                    ordered_sleep_blank_retry = true;
                }
                frames
                    .retry_region(&connection.info.serial, region.hid_region())
                    .map_or(true, |disposition| {
                        disposition == crate::render_scheduler::PresentDisposition::Pending
                    })
            };
            if let Some(failure) = connection.failed_regions.get_mut(&region) {
                failure.retries = failure.retries.saturating_add(1);
                let retrying = pending && failure.retries < 3;
                failure.retry_at = retrying.then(|| now + Duration::from_millis(150));
                if region == WriteRegion::Brightness && pending && !retrying {
                    connection.presentation_brightness = None;
                }
            }
        }
    }
}

/// A restore made `brightness` the deck's brightness: the attached deck shows it
/// now, as it would at its next connection, or 0 while it sleeps. A
/// brightness action since the restore has replaced the runtime's value and
/// wins. A flash in progress returns to the restored value when it ends,
/// and a set-up wash ends on the stored value; neither is cut
/// short.
pub(super) fn sync_restored_brightness(
    runtime: &DeviceRuntime,
    connection: &mut RuntimeConnection,
    brightness: u8,
) -> Result<(), DeckError> {
    let current = runtime
        .mutable()?
        .desired_brightness
        .get(&connection.device_id)
        .copied();
    if connection.virtual_device || current != Some(brightness) {
        return Ok(());
    }
    runtime.publish_host_brightness(&connection.device_id, brightness);
    if let Some(flash) = connection.flash.as_mut() {
        if flash.restore_brightness != 0 {
            flash.restore_brightness = brightness;
        }
        return Ok(());
    }
    if connection.wash_slot.is_some() {
        return Ok(());
    }
    if let Some(wake) = connection.wake_brightness.as_mut() {
        wake.percent = brightness;
        return Ok(());
    }
    let target = if runtime
        .display_mode(&connection.device_id)
        .unwrap_or(DisplayMode::Awake)
        == DisplayMode::Sleeping
    {
        0
    } else {
        brightness
    };
    let hardware = runtime
        .output
        .set_brightness(&connection.info.serial, target)?;
    runtime.record_brightness(&connection.device_id, brightness, hardware)?;
    remember_presentation_brightness(runtime, connection, target, hardware);
    Ok(())
}

/// Restores the brightness a physical deck was presenting before suspend.
/// Firmware can forget that value even when the USB connection survives, so
/// the report must precede every image submitted by the resume repaint.
pub(super) fn restore_system_wake_brightness(
    runtime: &DeviceRuntime,
    snapshot: &Snapshot,
    connection: &mut RuntimeConnection,
) -> Result<(), DeckError> {
    if connection.virtual_device {
        return Ok(());
    }
    let stored = runtime
        .mutable()?
        .desired_brightness
        .get(&connection.device_id)
        .copied()
        .or_else(|| {
            device_settings(snapshot, &connection.device_id)
                .and_then(|settings| u8::try_from(settings.brightness.get()).ok())
        })
        .ok_or(DeckError::Internal(
            "connected device brightness is unavailable",
        ))?;
    let target = if connection.flash.is_some() || connection.wash_slot.is_some() {
        FLASH_BRIGHTNESS
    } else if runtime
        .display_mode(&connection.device_id)
        .unwrap_or(DisplayMode::Awake)
        == DisplayMode::Sleeping
    {
        0
    } else {
        stored
    };
    let hardware = runtime
        .output
        .set_brightness(&connection.info.serial, target)?;
    runtime.record_brightness(&connection.device_id, stored, hardware)?;
    remember_presentation_brightness(runtime, connection, target, hardware);
    Ok(())
}

pub(super) fn arm_brightness_retry_after_refusal(
    runtime: &DeviceRuntime,
    connection: &mut RuntimeConnection,
) {
    connection.failed_regions.insert(
        WriteRegion::Brightness,
        RegionFailure {
            failures: 0,
            retries: 0,
            retry_at: Some(runtime.clock.monotonic() + Duration::from_millis(150)),
        },
    );
}

pub(super) fn remember_presentation_brightness(
    runtime: &DeviceRuntime,
    connection: &mut RuntimeConnection,
    target: u8,
    hardware: device::HardwareWrite,
) {
    connection.presentation_brightness = Some(target);
    if hardware == device::HardwareWrite::Pending {
        arm_brightness_retry_after_refusal(runtime, connection);
    }
}

/// Restore a soft-sleep wake only once its live render has finished
/// submitting images. An older queued zero-brightness slot must leave first,
/// otherwise coalescing would retain its earlier queue position.
pub(super) fn finish_wake_brightness(
    runtime: &DeviceRuntime,
    connection: &mut RuntimeConnection,
) -> Result<bool, DeckError> {
    let Some(wake) = connection.wake_brightness else {
        return Ok(false);
    };
    if !wake.render_finished || runtime.output.brightness_queued(&connection.info.serial) {
        return Ok(false);
    }
    if connection.virtual_device {
        connection.wake_brightness = None;
        runtime.wake_completed(&connection.device_id)?;
        return Ok(true);
    }
    let percent = runtime
        .mutable()?
        .desired_brightness
        .get(&connection.device_id)
        .copied()
        .unwrap_or(wake.percent);
    let hardware = runtime
        .output
        .set_brightness(&connection.info.serial, percent)?;
    runtime.record_brightness(&connection.device_id, percent, hardware)?;
    connection.failed_regions.remove(&WriteRegion::Brightness);
    remember_presentation_brightness(runtime, connection, percent, hardware);
    connection.wake_brightness = None;
    runtime.wake_completed(&connection.device_id)?;
    Ok(true)
}

pub(super) fn arm_wake_brightness(
    runtime: &DeviceRuntime,
    snapshot: &Snapshot,
    connection: &mut RuntimeConnection,
) -> Result<(), DeckError> {
    let percent = runtime
        .mutable()?
        .desired_brightness
        .get(&connection.device_id)
        .copied()
        .or_else(|| {
            device_settings(snapshot, &connection.device_id)
                .and_then(|settings| u8::try_from(settings.brightness.get()).ok())
        })
        .ok_or(DeckError::Internal(
            "connected device brightness is unavailable",
        ))?;
    connection.wake_brightness = Some(WakeBrightness {
        render_version: connection.render_version,
        percent,
        render_finished: false,
    });
    Ok(())
}

/// A `container.child.dispatch` request's child context, its SDK event and
/// the step bound its delivery must meet.
pub(super) fn child_dispatch<'a>(
    request: &'a CapabilityRequest,
    capability: &'static str,
) -> Result<(&'a str, ActionInput, Duration), ActionError> {
    let context = capability_argument(request, "context", capability)?;
    let event = match capability_argument(request, "event", capability)? {
        "keyDown" => request
            .arguments
            .get("userDesiredState")
            .and_then(serde_json::Value::as_u64)
            .and_then(|state| u16::try_from(state).ok())
            .map_or(ActionInput::KeyDown, |state| ActionInput::KeyDownSetState {
                state,
            }),
        "keyUp" => request
            .arguments
            .get("userDesiredState")
            .and_then(serde_json::Value::as_u64)
            .and_then(|state| u16::try_from(state).ok())
            .map_or(ActionInput::KeyUp, |state| ActionInput::KeyUpSetState {
                state,
            }),
        "dialDown" => ActionInput::DialDown,
        "dialUp" => ActionInput::DialUp,
        "dialRotate" => ActionInput::DialRotate {
            ticks: request
                .arguments
                .get("ticks")
                .and_then(serde_json::Value::as_i64)
                .and_then(|ticks| i16::try_from(ticks).ok())
                .ok_or_else(|| capability_error(capability, "invalid dial ticks"))?,
            pressed: false,
        },
        event @ ("touchTap" | "touchLong") => {
            let coordinate = |name| {
                request
                    .arguments
                    .get(name)
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|value| u16::try_from(value).ok())
                    .ok_or_else(|| capability_error(capability, "invalid touch position"))
            };
            let position = myxstream_actions::events::TouchPoint {
                x: coordinate("x")?,
                y: coordinate("y")?,
            };
            if event == "touchTap" {
                ActionInput::TouchTap { position }
            } else {
                ActionInput::TouchLong { position }
            }
        }
        _ => return Err(capability_error(capability, "invalid child event")),
    };
    let timeout = request
        .arguments
        .get("timeoutMs")
        .and_then(serde_json::Value::as_u64)
        .map(Duration::from_millis)
        .filter(|timeout| !timeout.is_zero())
        .ok_or_else(|| capability_error(capability, "invalid child timeout"))?;
    Ok((context, event, timeout))
}

pub(super) fn capability_error(
    capability: &'static str,
    message: impl Into<String>,
) -> ActionError {
    ActionError::Capability {
        capability,
        message: message.into(),
    }
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "Result::map_err transfers the owned error here for final formatting"
)]
pub(super) fn deck_capability_error(capability: &'static str, error: DeckError) -> ActionError {
    capability_error(capability, format!("{error:?}"))
}

pub(super) fn capability_argument<'a>(
    request: &'a CapabilityRequest,
    key: &str,
    capability: &'static str,
) -> Result<&'a str, ActionError> {
    request
        .arguments
        .get(key)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| capability_error(capability, format!("missing {key}")))
}

fn batch_capability_requests(request: &CapabilityRequest) -> Option<Vec<CapabilityRequest>> {
    match request.operation.as_str() {
        ops::deck::SET_BRIGHTNESS_MANY => Some(
            request
                .arguments
                .get("targets")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|target| {
                    target.as_object().map(|arguments| CapabilityRequest {
                        operation: ops::deck::SET_BRIGHTNESS.to_owned(),
                        arguments: arguments.clone(), // clone: each expanded request owns its arguments.
                    })
                })
                .collect(),
        ),
        ops::deck::DISPLAY_POWER_MANY => {
            let operation = request.arguments.get("operation")?.as_str()?;
            Some(
                request
                    .arguments
                    .get("devices")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                    .map(|device| CapabilityRequest {
                        operation: ops::deck::DISPLAY_POWER.to_owned(),
                        arguments: serde_json::Map::from_iter([
                            (
                                "device".to_owned(),
                                serde_json::Value::String(device.to_owned()),
                            ),
                            (
                                "operation".to_owned(),
                                serde_json::Value::String(operation.to_owned()),
                            ),
                        ]),
                    })
                    .collect(),
            )
        }
        _ => None,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the capability join applies serialized engine, display and render effects"
)]
pub(super) async fn handle_runtime_capability(
    engine: &Handle,
    runtime: &Arc<DeviceRuntime>,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    renderer: &Arc<RenderScheduler>,
    frames: &Arc<LiveFrameScheduler>,
    render_completed: &mpsc::Sender<RenderCompletion>,
    brightness: &Arc<BrightnessCoalescer>,
    connections: &mut BTreeMap<String, RuntimeConnection>,
    request: CapabilityRequest,
) -> Result<serde_json::Value, ActionError> {
    let Some(requests) = batch_capability_requests(&request) else {
        return handle_runtime_capability_one(
            engine,
            runtime,
            providers,
            gestures,
            renderer,
            frames,
            render_completed,
            brightness,
            connections,
            request,
        )
        .await;
    };
    let mut succeeded = 0_u64;
    let mut last_error = None;
    for request in requests {
        match handle_runtime_capability_one(
            engine,
            runtime,
            providers,
            gestures,
            renderer,
            frames,
            render_completed,
            brightness,
            connections,
            request,
        )
        .await
        {
            Ok(_) => succeeded = succeeded.saturating_add(1),
            Err(error) => last_error = Some(error),
        }
    }
    if succeeded == 0 {
        Err(last_error
            .unwrap_or_else(|| capability_error("deck-display", "Device controls are unavailable")))
    } else {
        Ok(serde_json::Value::from(succeeded))
    }
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the capability join applies serialized engine, display and render effects"
)]
async fn handle_runtime_capability_one(
    engine: &Handle,
    runtime: &Arc<DeviceRuntime>,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    renderer: &Arc<RenderScheduler>,
    frames: &Arc<LiveFrameScheduler>,
    render_completed: &mpsc::Sender<RenderCompletion>,
    brightness: &Arc<BrightnessCoalescer>,
    connections: &mut BTreeMap<String, RuntimeConnection>,
    request: CapabilityRequest,
) -> Result<serde_json::Value, ActionError> {
    let capability = if matches!(
        request.operation.as_str(),
        ops::navigation::NAVIGATE | ops::navigation::SWITCH_PROFILE
    ) {
        "navigation"
    } else {
        "deck-display"
    };
    let device = capability_argument(&request, "device", capability)?;
    let device_id = myxstream_core::values::Id::new(device)
        .map_err(|_| capability_error(capability, "invalid device"))?;
    let snapshot = engine.committed();
    if request.operation == "virtual.visibility.get" {
        let visible = device_settings(&snapshot, &device_id)
            .and_then(|settings| settings.virtual_surface.as_ref())
            .map(|surface| surface.visible)
            .ok_or_else(|| capability_error(capability, "Device not found"))?;
        return Ok(serde_json::Value::Bool(visible));
    }
    if request.operation == ops::deck::SET_VIRTUAL_VISIBILITY {
        let visible = request
            .arguments
            .get("visible")
            .and_then(serde_json::Value::as_bool)
            .ok_or_else(|| capability_error(capability, "invalid visibility"))?;
        if device_settings(&snapshot, &device_id)
            .is_none_or(|settings| settings.virtual_surface.is_none())
        {
            return Err(capability_error(capability, "Device not found"));
        }
        let params = device::UpdateSettingsParams {
            // clone: the settings update owns the identifier while validation retains it.
            device_id: DeviceId::new(device_id.clone()),
            name: myxstream_ipc::types::Patch::Absent,
            sleep_after_minutes: None,
            sleep_on_lock: None,
            swipe_changes_page: None,
            touch_brightness: None,
            colour_trim: myxstream_ipc::types::Patch::Absent,
            screensaver: myxstream_ipc::types::Patch::Absent,
            virtual_surface: Some(device::VirtualSurfacePatch {
                visible: Some(visible),
                ..device::VirtualSurfacePatch::default()
            }),
        };
        engine
            .update_device_settings(
                myxstream_ipc::dto::audio::values::AtLeastOne::new(params)
                    .map_err(|_| capability_error(capability, "invalid visibility"))?,
            )
            .await
            .map_err(|error| deck_capability_error(capability, error))?;
        let updated = engine.committed();
        let connected = connections
            .values()
            .any(|connection| connection.device_id == device_id);
        let target = runtime
            .selected_target_for(&updated, &device_id)
            .map_err(|error| deck_capability_error(capability, error))?;
        let plugin_override = runtime
            .plugin_override_for(&device_id)
            .map_err(|error| deck_capability_error(capability, error))?;
        runtime.publish_host_device(
            &updated,
            &device_id,
            connected,
            target.as_ref(),
            plugin_override.as_ref(),
        );
        let _ = engine
            .runtime_changed_notified(DeviceId::new(device_id))
            .await;
        for connection in connections.values_mut() {
            frames
                .invalidate(&connection.info.serial)
                .await
                .map_err(|error| deck_capability_error(capability, error))?;
            render_connection(
                runtime,
                providers,
                gestures,
                renderer,
                frames,
                render_completed,
                &updated,
                connection,
            )
            .await
            .map_err(|error| deck_capability_error(capability, error))?;
        }
        return Ok(serde_json::Value::Null);
    }
    let connection = connections
        .values_mut()
        .find(|connection| connection.device_id == device_id)
        .ok_or_else(|| capability_error(capability, "Device controls are unavailable"))?;

    match request.operation.as_str() {
        ops::deck::DISPATCH_CHILD => {
            let (context, event, timeout) = child_dispatch(&request, capability)?;
            let provider = connection
                .contexts
                .get(context)
                .ok_or_else(|| capability_error(capability, "Child action is unavailable"))?;
            return match gestures
                .deliver_step(
                    provider,
                    provider.deployment_context(connection.device_id.as_str(), context),
                    event,
                    timeout,
                )
                .await
            {
                Ok(Consumed::Yes) => Ok(serde_json::Value::Null),
                Ok(Consumed::No) => Err(capability_error(
                    capability,
                    "Child action refused the event",
                )),
                Err(error) => Err(error),
            };
        }
        ops::navigation::NAVIGATE => {
            let destination = capability_argument(&request, "destination", capability)?;
            match destination {
                "next" => navigate_relative(engine, runtime, &snapshot, connection, Swipe::Next)
                    .await
                    .map_err(|error| deck_capability_error(capability, error))?,
                "previous" => {
                    navigate_relative(engine, runtime, &snapshot, connection, Swipe::Previous)
                        .await
                        .map_err(|error| deck_capability_error(capability, error))?;
                }
                "home" | "back" | "page" => {
                    let target = runtime
                        .selected_target_for(&snapshot, &connection.device_id)
                        .map_err(|error| deck_capability_error(capability, error))?
                        .ok_or_else(|| capability_error(capability, "Nothing is live"))?;
                    let profile = snapshot
                        .catalog
                        .state()
                        .collections
                        .get(&device_id)
                        .and_then(|collection| collection.profiles.get(&target.profile_id))
                        .ok_or_else(|| capability_error(capability, "Nothing is live"))?;
                    let page_id = match destination {
                        "home" => native_root_page(&profile.layout, None),
                        "back" => native_root_page(
                            &profile.layout,
                            runtime
                                .history_destination(&device_id, &target.profile_id, profile)
                                .map_err(|error| deck_capability_error(capability, error))?,
                        ),
                        "page" => Some(
                            myxstream_core::values::Id::new(capability_argument(
                                &request, "pageId", capability,
                            )?)
                            .map_err(|_| capability_error(capability, "invalid page"))?,
                        ),
                        _ => None,
                    }
                    .ok_or_else(|| capability_error(capability, "Page is unavailable"))?;
                    if profile.layout.page(&page_id).is_none() {
                        return Err(capability_error(capability, "Page is unavailable"));
                    }
                    // clone: plugin navigation borrows an owned page id while the engine fallback may consume the original.
                    let navigated_plugin = runtime
                        .with_plugin_ownership(&connection.device_id, |ownership| {
                            navigate_plugin_page(
                                &snapshot,
                                &connection.device_id,
                                ownership,
                                // clone: plugin navigation and fallback may both need the request page.
                                page_id.clone(),
                            )
                        })
                        .map_err(|error| deck_capability_error(capability, error))?;
                    if !navigated_plugin {
                        engine
                            .navigate_profile(myxstream_ipc::dto::deck::profile::NavigateParams {
                                // clone: the serialized engine request owns its device id.
                                device_id: DeviceId::new(device_id.clone()),
                                page_id,
                                expected_revision: None,
                            })
                            .await
                            .map_err(|error| deck_capability_error(capability, error))?;
                    }
                }
                _ => return Err(capability_error(capability, "invalid destination")),
            }
        }
        ops::navigation::SWITCH_PROFILE => {
            let requested = capability_argument(&request, "profileId", capability)?;
            let current = runtime
                .selected_target_for(&snapshot, &connection.device_id)
                .map_err(|error| deck_capability_error(capability, error))?;
            let collection = snapshot
                .catalog
                .state()
                .collections
                .get(&device_id)
                .ok_or_else(|| capability_error(capability, "Device controls are unavailable"))?;
            let profile_id = if requested == "next" {
                let at = current
                    .as_ref()
                    .and_then(|target| {
                        collection
                            .profile_order
                            .iter()
                            .position(|id| id == &target.profile_id)
                    })
                    .unwrap_or(0);
                collection
                    .profile_order
                    .get((at + 1) % collection.profile_order.len().max(1))
                    .cloned()
            } else {
                myxstream_core::values::Id::new(requested).ok()
            }
            .ok_or_else(|| capability_error(capability, "Profile is unavailable"))?;
            let profile = collection
                .profiles
                .get(&profile_id)
                .ok_or_else(|| capability_error(capability, "Profile is unavailable"))?;
            let page = request
                .arguments
                .get("page")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(1);
            let page_index = usize::try_from(page.saturating_sub(1)).unwrap_or(usize::MAX);
            let page_id = profile
                .layout
                .pages
                .get(page_index)
                // clone: activation retains the selected page after the collection borrow ends.
                .map(|page| page.id.clone());
            // A user/built-in profile choice revokes SDK profile ownership:
            // native selection takes precedence.
            runtime
                .revoke_plugin_ownership(&connection.device_id)
                .map_err(|error| deck_capability_error(capability, error))?;
            engine
                .activate_profile(myxstream_ipc::dto::deck::profile::ActivateParams {
                    // clone: the activation request owns its device identity.
                    device_id: DeviceId::new(device_id.clone()),
                    profile_id,
                    page_id,
                    expected_revision: None,
                })
                .await
                .map_err(|error| deck_capability_error(capability, error))?;
        }
        ops::deck::SET_BRIGHTNESS => {
            let percent = request
                .arguments
                .get("percent")
                .and_then(serde_json::Value::as_i64)
                .and_then(myxstream_ipc::dto::deck::values::Percent::new)
                .ok_or_else(|| capability_error(capability, "invalid brightness"))?;
            let params = device::BrightnessParams {
                // clone: brightness persistence and later repaint retain the runtime device id.
                device_id: DeviceId::new(device_id.clone()),
                percent,
            };
            let stored = brightness
                .store(engine, params)
                .await
                .map_err(|error| deck_capability_error(capability, error))?;
            let after = stored.after;
            let serial = DeviceRuntime::serial(&after, &device_id)
                .map_err(|error| deck_capability_error(capability, error))?;
            let level = u8::try_from(percent.get()).unwrap_or(100);
            let defer_for_wake = {
                let mut state = runtime
                    .mutable()
                    .map_err(|error| deck_capability_error(capability, error))?;
                let display = state
                    .displays
                    .entry(device_id.clone()) // clone: display policy owns the stable device id.
                    .or_insert_with(DisplayPolicy::new);
                let _consumed = display.physical_activity();
                display.wake_pending()
            };
            // A restore since the store has the deck.
            let applied = runtime
                .apply_stored_brightness(
                    &device_id,
                    &serial,
                    level,
                    connection.wash_slot.is_some(),
                    defer_for_wake,
                    &stored.ticket,
                )
                .map_err(|error| deck_capability_error(capability, error))?;
            if !defer_for_wake && applied == Some(device::HardwareWrite::Pending) {
                arm_brightness_retry_after_refusal(runtime, connection);
            }
            if applied.is_some() {
                runtime.publish_host_brightness(&device_id, level);
            }
            // A skipped apply still counts as user activity (wake, idle
            // re-arm, repaint): the user did press it.
            connection.idle = idle_schedule(&after, &device_id, runtime.clock.monotonic());
            let _ = engine
                .runtime_changed_notified(DeviceId::new(device_id.clone())) // clone: the brightness notification owns its device identity.
                .await;
            if defer_for_wake && connection.wake_brightness.is_none() {
                apply_display_transition(
                    engine,
                    runtime,
                    providers,
                    gestures,
                    renderer,
                    frames,
                    render_completed,
                    &after,
                    connection,
                    DisplayMode::Awake,
                )
                .await
                .map_err(|error| deck_capability_error(capability, error))?;
            } else if !defer_for_wake {
                frames
                    .invalidate(&connection.info.serial)
                    .await
                    .map_err(|error| deck_capability_error(capability, error))?;
                if connection.wash_slot.is_some() {
                    show_setup_preview(runtime, renderer, frames, connection)
                        .await
                        .map_err(|error| deck_capability_error(capability, error))?;
                } else {
                    render_connection(
                        runtime,
                        providers,
                        gestures,
                        renderer,
                        frames,
                        render_completed,
                        &after,
                        connection,
                    )
                    .await
                    .map_err(|error| deck_capability_error(capability, error))?;
                }
            }
            return Ok(serde_json::Value::from(percent.get()));
        }
        ops::deck::DISPLAY_POWER => {
            let operation = capability_argument(&request, "operation", capability)?;
            if !snapshot
                .catalog
                .state()
                .collections
                .contains_key(&device_id)
                && matches!(operation, "sleep" | "screensaver")
            {
                return Err(capability_error(
                    capability,
                    "Device controls are unavailable",
                ));
            }
            if operation == "screensaver"
                && !device_settings(&snapshot, &device_id)
                    .is_some_and(|settings| settings.screensaver.enabled)
            {
                return Err(capability_error(
                    capability,
                    "Screensaver is not configured",
                ));
            }
            let (before, mode) = {
                let mut state = runtime
                    .mutable()
                    .map_err(|error| deck_capability_error(capability, error))?;
                let display = state
                    .displays
                    // clone: display-power capability updates the keyed policy row.
                    .entry(device_id.clone())
                    .or_insert_with(DisplayPolicy::new);
                let before = display.mode();
                match operation {
                    "sleep" => display.sleep(false),
                    "wake" => {
                        let _consumed = display.physical_activity();
                    }
                    "screensaver" => display.screensave(),
                    _ => return Err(capability_error(capability, "invalid display operation")),
                }
                (before, display.mode())
            };
            if before != mode && mode == DisplayMode::Awake {
                runtime.diagnostics.display_woke();
            }
            connection.idle = idle_schedule(&snapshot, &device_id, runtime.clock.monotonic());
            if operation == "wake" {
                rearm_locked_resleep(runtime, &snapshot, connection);
            }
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
                mode,
            )
            .await
            .map_err(|error| deck_capability_error(capability, error))?;
            let _ = engine
                .runtime_changed_notified(DeviceId::new(device_id))
                .await;
            let report = match mode {
                DisplayMode::Awake => "Awake",
                DisplayMode::Screensaver => "Screensaver",
                DisplayMode::Sleeping => "Sleeping",
            };
            return Ok(serde_json::Value::String(report.to_owned()));
        }
        _ => return Err(capability_error(capability, "unsupported operation")),
    }

    let updated = engine.committed();
    frames
        .invalidate(&connection.info.serial)
        .await
        .map_err(|error| deck_capability_error(capability, error))?;
    render_connection(
        runtime,
        providers,
        gestures,
        renderer,
        frames,
        render_completed,
        &updated,
        connection,
    )
    .await
    .map_err(|error| deck_capability_error(capability, error))?;
    Ok(serde_json::Value::Null)
}

pub(super) fn native_root_page(
    layout: &myxstream_deck_model::codec::deck_state::Layout,
    history: Option<myxstream_core::values::Id>,
) -> Option<myxstream_core::values::Id> {
    history.filter(|id| layout.page(id).is_some()).or_else(|| {
        // clone: the navigation request owns its destination.
        layout.first_available_page().map(|page| page.id.clone())
    })
}
