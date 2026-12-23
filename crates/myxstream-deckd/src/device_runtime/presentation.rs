//! Flash, wash, unconfigured, and setup-preview presentation operations.

use crate::wire::wire_invariant;

use super::{
    ActiveFlash, Arc, BTreeMap, BoundedVec, Count, DeckError, DeviceRuntime, Digest, DisplayMode,
    FACE_TICK, FLASH_BRIGHTNESS, FLASH_DURATION, FrameSource, LiveFrameScheduler, LiveSlots,
    ProviderGestureQueue, ProviderIndex, Raster, RenderCompletion, RenderScheduler, RoomBudget,
    RuntimeConnection, SetupWindow, Snapshot, WireSlotKind, device, device_settings,
    enter_sleep_display, mpsc, remember_presentation_brightness, render_connection,
};

pub(super) async fn start_flash(
    runtime: &DeviceRuntime,
    renderer: &RenderScheduler,
    frames: &LiveFrameScheduler,
    snapshot: &Snapshot,
    connection: &mut RuntimeConnection,
) -> Result<(), DeckError> {
    let now = runtime.clock.monotonic();
    if let Some(token) = connection.presentation_token.take() {
        frames
            .end_presentation_override(&connection.info.serial, token)
            .await?;
    }
    if connection.flash.is_none() {
        let saved = device_settings(snapshot, &connection.device_id)
            .and_then(|settings| u8::try_from(settings.brightness.get()).ok())
            .unwrap_or(50);
        let restore_brightness = if runtime
            .display_mode(&connection.device_id)
            .unwrap_or(DisplayMode::Awake)
            == DisplayMode::Sleeping
        {
            0
        } else {
            saved
        };
        if let Some(worker) = connection.render_task.take() {
            worker.stop().await;
        }
        connection.completed_render_version = connection.render_version;
        let original = frames.snapshot(&connection.info.serial)?;
        frames.supersede(&connection.info.serial).await?;
        connection.flash = Some(ActiveFlash {
            deadline: now + FLASH_DURATION,
            next_pulse: now + FACE_TICK,
            bright: true,
            restore_brightness,
            snapshot: original,
        });
    } else if let Some(flash) = connection.flash.as_mut() {
        flash.deadline = now + FLASH_DURATION;
        flash.next_pulse = now + FACE_TICK;
        flash.bright = true;
    }
    let token = frames
        .begin_presentation_override(&connection.info.serial)
        .await?;
    connection.presentation_token = Some(token);
    let hardware = runtime
        .output
        .set_brightness(&connection.info.serial, FLASH_BRIGHTNESS)?;
    remember_presentation_brightness(runtime, connection, FLASH_BRIGHTNESS, hardware);
    repaint_identify(renderer, frames, connection).await
}

/// Re-encodes the active Identify face without extending its deadline.
pub(super) async fn repaint_identify(
    renderer: &RenderScheduler,
    frames: &LiveFrameScheduler,
    connection: &RuntimeConnection,
) -> Result<(), DeckError> {
    let bright = connection.flash.as_ref().is_none_or(|flash| flash.bright);
    let token = connection
        .presentation_token
        .ok_or(DeckError::Internal("identify override is unavailable"))?;
    let suffix = connection
        .info
        .serial
        .as_str()
        .chars()
        .rev()
        .take(4)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    renderer
        .present_identify(
            frames,
            &connection.info,
            connection.info.class.deck_type().to_owned(),
            suffix,
            bright,
            connection.virtual_presentation_geometry(),
            renderer.palette_choice(),
            Some(token),
        )
        .await
}

/// Ends an expired identify flash. A wash deck returns to its set-up
/// preview. Otherwise the frames captured at flash start are restored, with
/// the brightness, and a fresh render follows: flash start stops
/// any pass in flight, so the capture can hold some keys that pass had
/// already written beside older ones, and a render requested during the
/// flash was not drawn. The render writes only the slots whose pixels
/// differ from the restored ones.
#[expect(
    clippy::too_many_arguments,
    reason = "the fresh render needs the runtime render join's explicit seams"
)]
pub(super) async fn end_flash(
    runtime: &Arc<DeviceRuntime>,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    renderer: &Arc<RenderScheduler>,
    frames: &Arc<LiveFrameScheduler>,
    completed: &mpsc::Sender<RenderCompletion>,
    snapshot: &Arc<Snapshot>,
    connection: &mut RuntimeConnection,
) {
    let Some(flash) = connection.flash.take() else {
        return;
    };
    if let Some(token) = connection.presentation_token.take() {
        let _ = frames
            .end_presentation_override(&connection.info.serial, token)
            .await;
    }
    if connection.wash_slot.is_some() {
        let _ = show_setup_preview(runtime, renderer, frames, connection).await;
        return;
    }
    if runtime
        .display_mode(&connection.device_id)
        .is_ok_and(|mode| mode == DisplayMode::Sleeping)
    {
        let _ = enter_sleep_display(runtime, frames, snapshot, connection, None).await;
        return;
    }
    // An override can legitimately take the lane between flash start and
    // expiry. Pending therefore ends the flash; the owning presentation
    // repaints itself.
    let _ = frames
        .restore_snapshot(&connection.info.serial, &flash.snapshot)
        .await;
    if let Ok(hardware) = runtime
        .output
        .set_brightness(&connection.info.serial, flash.restore_brightness)
    {
        remember_presentation_brightness(runtime, connection, flash.restore_brightness, hardware);
    } else {
        connection.presentation_brightness = None;
    }
    let _ = render_connection(
        runtime, providers, gestures, renderer, frames, completed, snapshot, connection,
    )
    .await;
}

/// One wash tick: paints every washing deck within one queue-room budget,
/// fresh for this tick.
pub(super) async fn paint_wash_step(
    runtime: &DeviceRuntime,
    renderer: &RenderScheduler,
    frames: &LiveFrameScheduler,
    connections: &mut BTreeMap<String, RuntimeConnection>,
) {
    let mut room = RoomBudget::per_step();
    for connection in connections.values_mut() {
        if connection.washes() {
            let _ =
                show_unconfigured_within(runtime, renderer, frames, connection, &mut room).await;
        }
    }
}

/// Paints the wash outside a wash tick (admission, a lease change, an
/// RPC), with a queue-room budget of its own.
pub(super) async fn show_unconfigured(
    runtime: &DeviceRuntime,
    renderer: &RenderScheduler,
    frames: &LiveFrameScheduler,
    connection: &mut RuntimeConnection,
) -> Result<(), DeckError> {
    show_unconfigured_within(
        runtime,
        renderer,
        frames,
        connection,
        &mut RoomBudget::per_step(),
    )
    .await
}

pub(super) async fn show_unconfigured_within(
    runtime: &DeviceRuntime,
    renderer: &RenderScheduler,
    frames: &LiveFrameScheduler,
    connection: &mut RuntimeConnection,
    room: &mut RoomBudget,
) -> Result<(), DeckError> {
    let Some(slot) = connection.wash_slot else {
        return Ok(());
    };
    if connection.flash.is_some() {
        return Ok(());
    }
    if !connection.virtual_device && !connection.info.class.is_visual() {
        return Ok(());
    }
    if let Some(worker) = connection.render_task.take() {
        worker.stop().await;
    }
    // Consumes any page render still in flight, so its completion cannot
    // land over the table published below.
    connection.completed_render_version = connection.render_version;
    // The surface evaluates the wash locally from `washSlot` and
    // `washEpoch`. Composing it here would generate an unnecessary N7 stream,
    // so a virtual deck publishes only that nothing is composed, which also
    // clears a set-up preview.
    if connection.virtual_device {
        return publish_virtual_setup_table(
            runtime,
            connection,
            FrameSource::None,
            renderer.setup_composition_digest(),
            empty_slots()?,
            Vec::new(),
        );
    }
    let token = if let Some(token) = connection.presentation_token
        && frames.presentation_override_active(&connection.info.serial, token)?
    {
        token
    } else {
        let token = frames
            .begin_presentation_override(&connection.info.serial)
            .await?;
        connection.presentation_token = Some(token);
        token
    };
    frames.supersede(&connection.info.serial).await?;
    if connection.presentation_brightness != Some(FLASH_BRIGHTNESS) {
        let hardware = runtime
            .output
            .set_brightness(&connection.info.serial, FLASH_BRIGHTNESS)?;
        remember_presentation_brightness(runtime, connection, FLASH_BRIGHTNESS, hardware);
    }
    let elapsed = runtime.wash_elapsed(&connection.device_id)?;
    let strength = myxstream_core::pulse::wash_strength(elapsed);
    renderer
        .present_identify_wash_within(
            frames,
            &connection.info,
            renderer.wash_colour(slot),
            strength,
            token,
            connection.virtual_presentation_geometry(),
            room,
        )
        .await
}

pub(super) async fn show_setup_preview(
    runtime: &DeviceRuntime,
    renderer: &RenderScheduler,
    frames: &LiveFrameScheduler,
    connection: &mut RuntimeConnection,
) -> Result<(), DeckError> {
    // clone: rendering owns a stable model while the connection may replace its lease.
    let Some(preview) = connection.setup_preview.clone() else {
        return show_unconfigured(runtime, renderer, frames, connection).await;
    };
    if connection.flash.is_some() {
        return Ok(());
    }
    if let Some(worker) = connection.render_task.take() {
        worker.stop().await;
    }
    connection.completed_render_version = connection.render_version;
    // A virtual deck's output never reaches HID, so its
    // preview is published as a `setupPreview` composition for N7 and
    // `getFrames` instead of taking the presentation override.
    if connection.virtual_device {
        let geometry = connection
            .virtual_presentation_geometry()
            .ok_or(DeckError::NoDisplay)?;
        let theme_digest = renderer.setup_composition_digest();
        let tiles = tokio::task::spawn_blocking(move || {
            RenderScheduler::compose_setup_preview_tiles(&preview.keys, geometry, theme_digest)
        })
        .await
        .map_err(|_| DeckError::Internal("set-up preview composer failed"))??;
        return publish_virtual_setup_table(
            runtime,
            connection,
            FrameSource::SetupPreview,
            tiles.theme_digest,
            tiles.slots,
            tiles.rasters,
        );
    }
    let token = if let Some(token) = connection.presentation_token
        && frames.presentation_override_active(&connection.info.serial, token)?
    {
        token
    } else {
        let token = frames
            .begin_presentation_override(&connection.info.serial)
            .await?;
        connection.presentation_token = Some(token);
        token
    };
    frames.supersede(&connection.info.serial).await?;
    if connection.presentation_brightness != Some(FLASH_BRIGHTNESS) {
        let hardware = runtime
            .output
            .set_brightness(&connection.info.serial, FLASH_BRIGHTNESS)?;
        remember_presentation_brightness(runtime, connection, FLASH_BRIGHTNESS, hardware);
    }
    renderer
        .present_setup_preview(
            frames,
            &connection.info,
            &preview.keys,
            &preview.surfaces,
            token,
            connection.virtual_presentation_geometry(),
        )
        .await
}

pub(super) fn empty_slots() -> Result<LiveSlots, DeckError> {
    let slots = BoundedVec::new(Vec::new())
        .map_err(|error| wire_invariant("empty_slots", "slots", error.reason(), None))?;
    LiveSlots::new(slots)
        .map_err(|error| wire_invariant("empty_slots", "LiveSlots", error.reason(), None))
}

/// Publishes a virtual deck's set-up table (`setupPreview` or `none`), stamped with the revision current when it was composed. A table
/// whose source, generation and slots match the published one is not
/// republished: a catalogue commit alone is not a new composition.
pub(super) fn publish_virtual_setup_table(
    runtime: &DeviceRuntime,
    connection: &RuntimeConnection,
    source: FrameSource,
    theme_digest: Digest,
    slots: LiveSlots,
    rasters: Vec<(WireSlotKind, u8, Digest, Arc<Raster>)>,
) -> Result<(), DeckError> {
    let generation = Count::new(connection.info.generation).unwrap_or(Count::MAX);
    let unchanged = runtime
        .mutable()?
        .frames
        .get(&connection.device_id)
        .is_some_and(|current| {
            current.source == source
                && current.generation == generation
                && current.theme_digest == theme_digest
                && current.slots == slots
        });
    if unchanged {
        return Ok(());
    }
    runtime.publish_composed_frames(
        &connection.device_id,
        connection.info.generation,
        None,
        source,
        connection.setup_revision,
        theme_digest,
        slots,
        rasters,
    )
}

pub(super) fn connection_accepts_unconfigured_wash(
    snapshot: &Snapshot,
    connection: &RuntimeConnection,
) -> bool {
    let prepared = snapshot
        .catalog
        .state()
        .collections
        .contains_key(&connection.device_id);
    let record = snapshot.catalog.state().devices.get(&connection.device_id);
    let descriptor = record.and_then(|record| record.descriptor_id.registry());
    let custom_grid = record.is_some_and(|record| record.descriptor_id.virtual_grid().is_some());
    device::UnconfiguredWashEligibility {
        connected: true,
        supported: descriptor.is_some() || custom_grid,
        is_virtual: connection.virtual_device,
        prepared,
    }
    .accepts()
}

/// Reconcile the one unconfigured/live presentation handoff for both
/// per-device commits and whole-catalog restore commits.
pub(super) async fn sync_unconfigured_presentation(
    runtime: &DeviceRuntime,
    renderer: &RenderScheduler,
    frames: &LiveFrameScheduler,
    snapshot: &Snapshot,
    connection: &mut RuntimeConnection,
) -> Result<bool, DeckError> {
    connection.setup_revision = snapshot.revision;
    let wants_wash = connection_accepts_unconfigured_wash(snapshot, connection);
    if wants_wash {
        if !connection.virtual_device {
            frames.leave_sleep(&connection.info.serial).await?;
        }
        connection.locked_resleep_at = None;
        connection.setup_window = SetupWindow::Closed;
        if connection.wash_slot.is_none() {
            connection.wash_slot = Some(runtime.ensure_wash_slot(&connection.device_id)?);
        }
        return Ok(true);
    }

    if connection.wash_slot.take().is_some() {
        // The deck was prepared while connected; until its first
        // live selection it shows the empty-page look, not the brand wall.
        connection.setup_window = SetupWindow::Open;
        connection.setup_preview = None;
        connection.flash = None;
        if let Some(token) = connection.presentation_token.take() {
            frames
                .end_presentation_override(&connection.info.serial, token)
                .await?;
        }
        runtime.release_wash_slot(&connection.device_id)?;
        if connection.virtual_device {
            // The virtual counterpart of ending the override: the set-up
            // preview ends at once.
            publish_virtual_setup_table(
                runtime,
                connection,
                FrameSource::None,
                renderer.setup_composition_digest(),
                empty_slots()?,
                Vec::new(),
            )?;
            frames.invalidate(&connection.info.serial).await?;
        } else {
            let saved = device_settings(snapshot, &connection.device_id)
                .and_then(|settings| u8::try_from(settings.brightness.get()).ok())
                .unwrap_or(50);
            let hardware = runtime
                .output
                .set_brightness(&connection.info.serial, saved)?;
            runtime.record_brightness(&connection.device_id, saved, hardware)?;
            remember_presentation_brightness(runtime, connection, saved, hardware);
            frames.invalidate(&connection.info.serial).await?;
        }
    }
    Ok(false)
}
