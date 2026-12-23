//! Connection model synchronisation, rendering, completion, and context deployment.
//!
//! `contexts` covers context deployment, stored contexts and disappearance handling.

mod contexts;

#[cfg(test)]
pub(super) use contexts::disappear_contexts;
pub(super) use contexts::{
    deploy_contexts_with_key_layers, disconnect_contexts, reset_profile_state_if_changed,
    sync_stored_contexts,
};

use myxstream_actions::Controller;
use myxstream_deck_model::codec::deck_state::SlotKind as StoredSlotKind;

use crate::wire::wire_invariant;

use super::plugin_keys::{Assignment, PluginKeys};

use super::{
    ActionDeviceId, ActionDeviceInfo, ActionDeviceType, ActionInput, ActionProvider,
    AlignedWakeState, Arc, AtomicBool, BTreeMap, BTreeSet, BoundedVec, ContextBinding, ContextId,
    ControlPosition, Count, DeckError, DeploymentSettlement, DeviceId, DeviceRuntime, DisplayMode,
    DisplayPolicy, Duration, FaceTime, FramePublication, FrameSource, LIFECYCLE_TIMEOUT,
    LandedTarget, LiveFrameScheduler, LiveSlot, LiveSlotParts, LiveSlots, LiveTriggerFeedback,
    Ordering, PluginPresentation, ProfileStateContext, ProviderGestureQueue, ProviderIndex,
    RenderCompletion, RenderRequest, RenderRequestClass, RenderScheduler, RenderWorker,
    RuntimeConnection, SCROLL_PERIOD, ScrollPhase, ScrollSegment, SetupWindow, SlotKind, Snapshot,
    Timestamp, WireSlotKind, WriteClass, binding_at, deployed_snapshot_needs, mpsc,
    repaint_identify, show_setup_preview, watch,
};

#[cfg(test)]
use super::AtomicU64;

pub(super) async fn sync_connection_model(
    runtime: &Arc<DeviceRuntime>,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    snapshot: &Arc<Snapshot>,
    connection: &mut RuntimeConnection,
) -> Result<DisplayMode, DeckError> {
    let target = runtime.selected_target_for(snapshot, &connection.device_id)?;
    let published_revision = target.as_ref().and_then(|target| {
        snapshot
            .catalog
            .state()
            .collections
            .get(&connection.device_id)
            .and_then(|collection| collection.profiles.get(&target.profile_id))
            .and_then(|profile| u64::try_from(profile.revision.get()).ok())
            .and_then(Count::new)
    });
    let landed = target.as_ref().map(|target| LandedTarget {
        target: target.clone(), // clone: the installed map and this sync retain the same immutable target.
        snapshot_revision: snapshot.revision,
        published_revision,
    });
    let report_changed = {
        let mut state = runtime.mutable()?;
        let changed = match (state.deployed_targets.get(&connection.device_id), &landed) {
            (Some(previous), Some(next)) => {
                previous.target != next.target
                    || previous.published_revision != next.published_revision
            }
            (None, None) => false,
            (Some(_), None) | (None, Some(_)) => true,
        };
        if let Some(landed) = landed.as_ref() {
            state.deployed_targets.insert(
                connection.device_id.clone(), // clone: deployment state owns its device key.
                landed.clone(), // clone: runtime state owns the installed landing beyond this sync.
            );
        } else {
            state.deployed_targets.remove(&connection.device_id);
        }
        changed
    };
    let needs =
        deployed_snapshot_needs(providers, snapshot, &connection.device_id, target.as_ref());
    runtime
        .mutable()?
        .snapshot_needs
        // clone: desktop dependency tracking is keyed beyond this render pass.
        .insert(connection.device_id.clone(), needs);
    runtime.record_deployment(
        &connection.device_id,
        connection.deployed_profile.as_ref(),
        connection.deployed_page.as_ref(),
        target.as_ref(),
    )?;
    let next_profile = target.as_ref().map(|value| &value.profile_id);
    reset_profile_state_if_changed(connection, next_profile);
    // clone: connection deployment state retains the resolved profile.
    connection.deployed_profile = target.as_ref().map(|value| value.profile_id.clone());
    // clone: connection deployment state retains the resolved page.
    connection.deployed_page = target.as_ref().map(|value| value.page_id.clone());
    if target.is_some() {
        // The first live selection ends the set-up window for good.
        connection.setup_window = SetupWindow::Closed;
    }
    let plugin_override = runtime.plugin_override_for(&connection.device_id)?;
    runtime.publish_host_device(
        snapshot,
        &connection.device_id,
        true,
        target.as_ref(),
        plugin_override.as_ref(),
    );
    deploy_contexts_with_key_layers(
        snapshot,
        providers,
        gestures,
        connection,
        Some(&runtime.plugin_keys),
    )
    .await;
    #[cfg(test)]
    let block_settlement = runtime
        .block_settlement_target
        .lock()
        .is_ok_and(|mut blocked| blocked.as_ref() == target.as_ref() && blocked.take().is_some());
    #[cfg(test)]
    if block_settlement {
        runtime.settlement_entered.notify_one();
        runtime.release_settlement.notified().await;
    }
    let still_installed = runtime
        .mutable()
        .is_ok_and(|state| state.deployed_targets.get(&connection.device_id) == landed.as_ref());
    if report_changed
        && still_installed
        && let Some(reporter) = runtime.deployment_reporter.as_ref()
    {
        reporter.landed(DeploymentSettlement {
            device_id: DeviceId::new(connection.device_id.clone()), // clone: the reverse report owns its device identity.
            snapshot_revision: snapshot.revision,
            profile_id: target.as_ref().map(|target| target.profile_id.clone()), // clone: report owns the installed profile identity.
            page_id: target.as_ref().map(|target| target.page_id.clone()), // clone: report owns the installed page identity.
            published_revision,
        });
    }
    runtime.display_mode(&connection.device_id)
}

/// Catalog/provider/desktop changes still update deployment and provider
/// contexts while a screensaver is visible. They refresh the retained page
/// table, but page pixels never reach the hardware. Wake
/// performs the full repaint.
#[expect(
    clippy::too_many_arguments,
    reason = "model refresh shares the runtime render join's explicit seams"
)]
pub(super) async fn refresh_connection_for_model_change(
    runtime: &Arc<DeviceRuntime>,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    renderer: &Arc<RenderScheduler>,
    frames: &Arc<LiveFrameScheduler>,
    completed: &mpsc::Sender<RenderCompletion>,
    snapshot: &Arc<Snapshot>,
    connection: &mut RuntimeConnection,
    supersede_queued_frames: bool,
) -> Result<(), DeckError> {
    refresh_connection_for_model_change_after_trim(
        runtime,
        providers,
        gestures,
        renderer,
        frames,
        completed,
        snapshot,
        connection,
        supersede_queued_frames,
        false,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "settings refresh carries the already-observed trim change across the shared render seam"
)]
pub(super) async fn refresh_connection_for_model_change_after_trim(
    runtime: &Arc<DeviceRuntime>,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    renderer: &Arc<RenderScheduler>,
    frames: &Arc<LiveFrameScheduler>,
    completed: &mpsc::Sender<RenderCompletion>,
    snapshot: &Arc<Snapshot>,
    connection: &mut RuntimeConnection,
    supersede_queued_frames: bool,
    known_trim_changed: bool,
) -> Result<(), DeckError> {
    let mut trim_changed = known_trim_changed;
    if !connection.virtual_device {
        trim_changed |= frames
            .set_colour_trim_values(
                &connection.info.serial,
                super::reconcile::colour_trim(snapshot, &connection.device_id),
            )
            .await?;
    }
    let palette_choice = renderer.palette_choice();
    let palette_changed = connection
        .last_palette_choice
        .is_some_and(|previous| previous != palette_choice);
    let mut display =
        sync_connection_model(runtime, providers, gestures, snapshot, connection).await?;
    if trim_changed && connection.flash.is_some() {
        return repaint_identify(renderer, frames, connection).await;
    }
    if trim_changed && (connection.wash_slot.is_some() || connection.setup_preview.is_some()) {
        return show_setup_preview(runtime, renderer, frames, connection).await;
    }
    let client_frames_active = runtime.selected_frames_wanted(&connection.device_id);
    if display == DisplayMode::Sleeping
        && connection
            .deployed_profile
            .as_ref()
            .zip(connection.deployed_page.as_ref())
            .is_none()
    {
        connection.rendered_revision = snapshot.revision;
        connection.client_frames_active = client_frames_active;
        return Ok(());
    }
    if display != DisplayMode::Awake
        && !client_frames_active
        && connection.render_class.level
        && !palette_changed
        && !trim_changed
    {
        return Ok(());
    }
    if supersede_queued_frames || trim_changed {
        frames.supersede(&connection.info.serial).await?;
        let state = runtime.mutable()?;
        // A reset or removal can clear the actor's deployment while it waits for the output lane.
        // The queued catalog refresh will install and draw the new target.
        if connection.deployed_profile.is_some()
            && !state.deployed_targets.contains_key(&connection.device_id)
        {
            return Ok(());
        }
        display = state
            .displays
            .get(&connection.device_id)
            .copied()
            .map_or(DisplayMode::Awake, DisplayPolicy::mode);
    }
    request_connection_render(
        runtime, renderer, frames, completed, snapshot, connection, display,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "rendering a connection directly still synchronises its deployment first"
)]
pub(super) async fn render_connection(
    runtime: &Arc<DeviceRuntime>,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    renderer: &Arc<RenderScheduler>,
    frames: &Arc<LiveFrameScheduler>,
    completed: &mpsc::Sender<RenderCompletion>,
    snapshot: &Arc<Snapshot>,
    connection: &mut RuntimeConnection,
) -> Result<(), DeckError> {
    let display = sync_connection_model(runtime, providers, gestures, snapshot, connection).await?;
    request_connection_render(
        runtime, renderer, frames, completed, snapshot, connection, display,
    )
}

#[expect(
    clippy::too_many_lines,
    reason = "a render request captures the connection's current deployment and output in one transaction"
)]
fn request_connection_render(
    runtime: &DeviceRuntime,
    renderer: &Arc<RenderScheduler>,
    frames: &Arc<LiveFrameScheduler>,
    completed: &mpsc::Sender<RenderCompletion>,
    snapshot: &Arc<Snapshot>,
    connection: &mut RuntimeConnection,
    display: DisplayMode,
) -> Result<(), DeckError> {
    let (interactive_renders, scroll_only, level_only, presentation_only) =
        connection.render_class.take_for_request();
    if connection.flash.is_some()
        || connection.wash_slot.is_some()
        || connection.setup_preview.is_some()
    {
        return Ok(());
    }
    // The Pedal has controls but no visual surface. Provider
    // contexts still deploy above; only composition and HID image submission
    // are skipped, so a valid Pedal never produces `NoDisplay`.
    if !connection.info.class.is_visual() {
        connection.shortest_interval = None;
        connection.clear_aligned_redraw();
        connection.rendered_revision = snapshot.revision;
        runtime.publish_frames(
            &connection.device_id,
            connection.info.generation,
            connection
                .deployed_profile
                .clone() // clone: the cached frame owns the deployed selection.
                .zip(connection.deployed_page.clone()), // clone: profile and page are captured atomically.
            snapshot.revision,
            renderer.composition_theme().digest(),
            super::presentation::empty_slots()?,
        )?;
        return Ok(());
    }
    let client_frames_active = runtime.selected_frames_wanted(&connection.device_id);
    connection.last_palette_choice = Some(renderer.palette_choice());
    connection.render_version = connection.render_version.wrapping_add(1);
    let version = connection.render_version;
    let request = RenderRequest {
        version,
        revision: snapshot.revision,
        composition_theme: renderer.composition_theme(),
        snapshot: Arc::clone(snapshot), // clone: the coalesced request owns one immutable catalog head.
        presentations: connection.presentations.clone(), // clone: latest immutable provider outputs form one render request.
        plugin_presentations: connection.plugin_presentations.clone(), // clone: SDK contexts own immutable display snapshots too.
        awaiting_presentations: if runtime.wake_pending(&connection.device_id)? {
            // A sleeping panel still holds its old pixels. During the wake
            // pass write the scheduler's authored fallback for every context
            // whose provider missed the bounded fence, rather than retaining
            // a screensaver tile.
            BTreeSet::new()
        } else {
            connection
                .contexts
                .keys()
                .filter(|context| {
                    !connection.presentations.contains_key(*context)
                        && !connection.plugin_presentations.contains_key(*context)
                })
                .cloned()
                .collect()
        },
        selection: connection
            .deployed_profile
            // clone: the render request owns the selected profile while the connection tracks the deployed target.
            .clone()
            .zip(connection.deployed_page.clone()), // clone: the request owns the exact deployed selection.
        display,
        setup_window: connection.setup_window == SetupWindow::Open,
        interactive_renders,
        scroll_phases: {
            let now = runtime.clock.monotonic();
            connection
                .scrolling_segments
                .iter()
                .map(|(slot, segment)| (*slot, scroll_phase(now, segment)))
                .collect()
        },
        class: if scroll_only {
            RenderRequestClass::Scroll
        } else if level_only {
            RenderRequestClass::Level
        } else {
            RenderRequestClass::Ordinary
        },
        publish: !presentation_only,
        client_frames_active,
    };
    if let Some(worker) = connection.render_task.as_ref() {
        worker.desired.send_replace(request);
        return Ok(());
    }
    let serial = connection.info.serial.as_str().to_owned();
    let generation = connection.info.generation;
    let device_id = connection.device_id.clone(); // clone: the per-device composition owns its target identity.
    let info = connection.info.clone(); // clone: the task owns connection geometry and generation.
    let virtual_geometry = connection.presentation_geometry();
    let renderer = Arc::clone(renderer); // clone: the owned task uses the shared blocking scheduler.
    let frames = Arc::clone(frames); // clone: native writes use the shared per-device output lane.
    let clock = Arc::clone(&runtime.clock); // clone: faces ask the supplied clock for their configured zones.
    let completed = completed.clone(); // clone: each per-device task returns through the bounded actor lane.
    let (desired, mut requests) = watch::channel(request);
    let active = Arc::new(AtomicBool::new(false));
    let task_active = Arc::clone(&active); // clone: the worker and diagnostics share pass activity.
    #[cfg(test)]
    let active_version = Arc::new(AtomicU64::new(0));
    #[cfg(test)]
    let task_active_version = Arc::clone(&active_version); // clone: test instrumentation observes the worker's exact pass.
    let task = tokio::spawn(async move {
        // A pass is level-only when no interactive request arrived since the
        // last pass took its request (writer priority).
        let mut last_interactive = None;
        loop {
            let request = requests.borrow_and_update().clone(); // clone: the in-flight render is isolated from later coalesced replacements.
            let write = pass_write_class(&mut last_interactive, request.interactive_renders);
            task_active.store(true, Ordering::Relaxed);
            #[cfg(test)]
            task_active_version.store(request.version, Ordering::SeqCst);
            // Read just before the pass reads the wall
            // clock for its aligned (screensaver minute) delay.
            let started_at = clock.monotonic();
            let result = renderer
                .compose_live_page_with_theme(
                    frames.as_ref(),
                    request.snapshot,
                    device_id.clone(), // clone: each pass through the persistent worker owns its target identity.
                    info.clone(),      // clone: each pass owns fixed generation and geometry facts.
                    virtual_geometry,
                    request.presentations,
                    request.plugin_presentations,
                    request.awaiting_presentations,
                    request.selection.clone(), // clone: composition and its completion stamp share the exact target.
                    request.display,
                    request.setup_window,
                    Arc::clone(&clock), // clone: completion timing still uses the same supplied clock.
                    request.composition_theme.clone(), // clone: the worker and completion share the exact renderer palette snapshot.
                    write,
                    request.scroll_phases,
                    request.client_frames_active,
                    request.publish,
                )
                .await;
            let publish = request.publish
                && (request.display == DisplayMode::Awake
                    || request.selection.is_none()
                    || result
                        .as_ref()
                        .is_ok_and(|composition| composition.source == FrameSource::Page));
            task_active.store(false, Ordering::Relaxed);
            // The pass is over: between passes nothing is composing, even
            // while the actor already counts a newer request in flight.
            #[cfg(test)]
            task_active_version.store(0, Ordering::SeqCst);
            if completed
                .send(RenderCompletion {
                    serial: serial.clone(), // clone: the long-lived worker reports each pass independently.
                    generation,
                    version: request.version,
                    revision: request.revision,
                    theme_digest: request.composition_theme.digest(),
                    selection: request.selection,
                    started_at,
                    completed_at: clock.monotonic(),
                    scroll_only: request.class == RenderRequestClass::Scroll,
                    level_only: request.class == RenderRequestClass::Level,
                    publish,
                    client_frames_active: request.client_frames_active,
                    result,
                })
                .await
                .is_err()
            {
                break;
            }
            let current_version = requests.borrow().version;
            if current_version == request.version && requests.changed().await.is_err() {
                break;
            }
        }
    });
    connection.render_task = Some(RenderWorker {
        desired,
        active,
        #[cfg(test)]
        active_version,
        #[cfg(test)]
        stopping: Arc::new(AtomicBool::new(false)),
        task,
    });
    Ok(())
}

/// Marks the render the level gate asks for as level-only, and counts the
/// other render requests (writer priority).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct RenderClass {
    /// The level gate asks for the next render.
    pub(super) level: bool,
    /// The render requests that were not level-only.
    pub(super) interactive_renders: u64,
    /// The level-class request is a scroll frame rather than live feedback.
    scroll: bool,
    /// A screensaver clock pass with no page-frame client and no page change.
    presentation_only: bool,
}

impl RenderClass {
    /// The level gate is about to ask for a render.
    pub(super) fn mark_level(&mut self) {
        self.level = true;
    }

    /// No level render followed the mark.
    pub(super) fn clear_level(&mut self) {
        self.level = false;
        self.scroll = false;
    }

    /// The scroll ticker is about to ask for a level-class render.
    pub(super) fn mark_scroll(&mut self) {
        self.level = true;
        self.scroll = true;
    }

    pub(super) fn mark_presentation_only(&mut self) {
        self.presentation_only = true;
    }

    /// A render request is made: consumes the level mark, counts the
    /// request when it is not level-only, and returns the count it carries.
    pub(super) fn take_for_request(&mut self) -> (u64, bool, bool, bool) {
        let scroll = self.scroll;
        self.scroll = false;
        let presentation_only = std::mem::take(&mut self.presentation_only);
        if !std::mem::take(&mut self.level) {
            self.interactive_renders = self.interactive_renders.wrapping_add(1);
            return (self.interactive_renders, false, false, presentation_only);
        }
        (self.interactive_renders, scroll, !scroll, presentation_only)
    }
}

/// Whether the marquee ticker has useful work for this connection. Keeping
/// this predicate beside the render class makes every sleep and overlay stop
/// use the same rule as ticker admission.
pub(super) fn scroll_render_wanted(
    connection: &RuntimeConnection,
    display: DisplayMode,
    client_frames_active: impl FnOnce() -> bool,
) -> bool {
    !connection.render_in_flight()
        && connection.aligned_wake == AlignedWakeState::Idle
        && !connection.scrolling_segments.is_empty()
        && connection.flash.is_none()
        && connection.wash_slot.is_none()
        && connection.setup_preview.is_none()
        && (display == DisplayMode::Awake || client_frames_active())
}

/// Samples a marquee on the ticker's 15 Hz grid. Level and interactive
/// redraws between ticks therefore reuse the last device phase instead of
/// turning those redraws into extra scroll writes.
pub(super) fn scroll_phase(now: Duration, segment: &ScrollSegment) -> ScrollPhase {
    let elapsed = now.saturating_sub(segment.started_at);
    let ticks = elapsed.as_nanos() / SCROLL_PERIOD.as_nanos();
    let ticks = u32::try_from(ticks).unwrap_or(u32::MAX);
    ScrollPhase {
        scroll_key: segment.scroll_key,
        elapsed: SCROLL_PERIOD.saturating_mul(ticks),
    }
}

/// The writer-queue class of a pass that took a request carrying
/// `interactive_renders`: level when no interactive request arrived since
/// the previous pass (`last`), else interactive.
pub(super) fn pass_write_class(last: &mut Option<u64>, interactive_renders: u64) -> WriteClass {
    let class = if *last == Some(interactive_renders) {
        WriteClass::Level
    } else {
        WriteClass::Interactive
    };
    *last = Some(interactive_renders);
    class
}

#[expect(
    clippy::too_many_lines,
    reason = "one ordered completion applies admission, cadence, scheduling and publication state"
)]
pub(super) fn apply_render_completion(
    runtime: &DeviceRuntime,
    connections: &mut BTreeMap<String, RuntimeConnection>,
    completion: RenderCompletion,
) -> Result<bool, DeckError> {
    let Some(connection) = connections.get_mut(&completion.serial) else {
        return Ok(false);
    };
    // A completion of this generation that is newer than the last
    // one consumed is applied even when a newer request is already in
    // flight. Dropping it as superseded would publish nothing
    // while requests kept arriving faster than a pass took. One worker
    // completes its passes in version order, so `completed_render_version`
    // only moves forward and a newer request stays in flight until its own
    // completion arrives.
    if connection.info.generation != completion.generation
        || completion.version <= connection.completed_render_version
    {
        return Ok(false);
    }
    connection.completed_render_version = completion.version;
    // Never publish an older catalogue revision over a newer one. Engine
    // revisions only advance, so this is defensive; the completion still
    // counts as consumed above so the in-flight state cannot stick.
    if completion.revision < connection.rendered_revision {
        return Ok(false);
    }
    connection.client_frames_active = completion.client_frames_active;
    if completion.scroll_only {
        return publish_scroll_completion(runtime, &connection.device_id, completion);
    }
    let mut error_changed = false;
    let selection = completion.selection;
    match completion.result {
        Ok(mut composed) => {
            // Only a rejection of the newest request counts as an
            // admission attempt. An older pending pass neither advances the
            // retries, nor sets QueueBusy, nor arms the retry timer, whose
            // render request ignores the in-flight state; the newer pass
            // already in flight is the retry. QueueBusy is diagnostic state,
            // not a terminal retry budget: the newest desired page keeps one
            // actor-owned retry armed until an admitted pass or a superseding
            // render clears it. Any applied admitted pass clears both.
            let newest = completion.version == connection.render_version;
            if !composed.admission_pending {
                connection.admission_retries = 0;
                connection.admission_retry_at = None;
                error_changed |= runtime.set_queue_busy(&connection.device_id, false)?;
            } else if newest {
                if connection.admission_retries < 3 {
                    connection.admission_retries += 1;
                }
                if connection.admission_retries >= 3 {
                    error_changed |= runtime.set_queue_busy(&connection.device_id, true)?;
                }
                connection.admission_retry_at =
                    Some(completion.completed_at + Duration::from_secs(2));
            }
            connection.shortest_interval = composed.shortest_interval;
            // The aligned delay was measured from this
            // pass's start, so its deadline is too, never from completion.
            connection.aligned_redraw_at = composed
                .aligned_delay
                .map(|delay| completion.started_at.saturating_add(delay));
            // A published pass ends any collided wake: a pass that began
            // before the boundary leaves its aligned deadline already due,
            // so the retry fires at once, and scroll passes resume.
            connection.aligned_wake = AlignedWakeState::Idle;
            connection.aligned_wall_anchor = connection
                .aligned_redraw_at
                .map(|_| (completion.started_at, composed.wall_now));
            connection.aligned_timer_eligible = connection.aligned_redraw_at.is_some();
            connection.aligned_consumed = None;
            if !completion.publish {
                return Ok(error_changed);
            }
            composed.slots =
                trigger_signalled_slots(composed.slots, &connection.trigger_feedback_signals)?;
            // A completed level-only pass and a pass on an actively
            // scrolling page both carry selected interest. They share
            // one latest-wins cadence, while levels alone never create
            // scrolling segments.
            let publication = FramePublication::full_path(
                !composed.scrolling_segments.is_empty(),
                completion.level_only,
            );
            let mut scrolling_segments = BTreeMap::new();
            for (kind, index, scroll_key) in &composed.scrolling_segments {
                let slot = (*kind, *index);
                let started_at = connection
                    .scrolling_segments
                    .get(&slot)
                    .filter(|segment| segment.scroll_key == *scroll_key)
                    .map_or(completion.started_at, |segment| segment.started_at);
                scrolling_segments.insert(
                    slot,
                    ScrollSegment {
                        scroll_key: *scroll_key,
                        started_at,
                    },
                );
            }
            connection.scrolling_segments = scrolling_segments;
            runtime.publish_composed_frames_at_theme(
                &connection.device_id,
                completion.generation,
                selection,
                composed.source,
                completion.revision,
                composed.theme_digest,
                composed.slots,
                composed.rasters,
                publication,
            )?;
        }
        Err(DeckError::NothingLive | DeckError::NotPrepared) if completion.publish => {
            connection.scrolling_segments.clear();
            connection.shortest_interval = None;
            connection.clear_aligned_redraw();
            runtime.publish_frames(
                &connection.device_id,
                completion.generation,
                selection,
                completion.revision,
                completion.theme_digest,
                super::presentation::empty_slots()?,
            )?;
        }
        Err(error) => {
            // A failed pass
            // drew no minute, so the next tick retries the one it consumed.
            connection.restore_aligned_redraw();
            return Err(error);
        }
    }
    connection.rendered_revision = completion.revision;
    Ok(error_changed)
}

/// Applies a ticker-only pass without changing the connection's ordinary
/// face deadlines or admission state.
pub(super) fn publish_scroll_completion(
    runtime: &DeviceRuntime,
    device_id: &myxstream_core::values::Id,
    completion: RenderCompletion,
) -> Result<bool, DeckError> {
    let composed = completion.result?;
    runtime.publish_composed_frames_at_theme(
        device_id,
        completion.generation,
        completion.selection,
        composed.source,
        completion.revision,
        composed.theme_digest,
        composed.slots,
        composed.rasters,
        FramePublication::Selected,
    )?;
    Ok(false)
}

pub(super) fn face_time(timestamp: Timestamp) -> FaceTime {
    let value = timestamp.get().as_datetime();
    FaceTime::new(
        value.hour(),
        value.minute(),
        value.second(),
        value.day(),
        value.weekday().number_days_from_monday(),
    )
    .with_month(u8::from(value.month()))
}

pub(super) fn trigger_signalled_slots(
    slots: LiveSlots,
    signals: &BTreeMap<String, LiveTriggerFeedback>,
) -> Result<LiveSlots, DeckError> {
    let slots = slots
        .into_parts()
        .into_vec()
        .into_iter()
        .map(|slot| {
            let mut parts: LiveSlotParts = slot.into_parts();
            parts.trigger_feedback = (parts.kind == WireSlotKind::Dial)
                .then(|| {
                    parts
                        .control_id
                        .as_ref()
                        .and_then(|control| signals.get(control.as_str()))
                        .copied()
                })
                .flatten();
            LiveSlot::new(parts).map_err(|error| {
                wire_invariant("trigger_signalled_slots", "LiveSlot", error.reason(), None)
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let slots = BoundedVec::new(slots).map_err(|error| {
        wire_invariant("trigger_signalled_slots", "slots", error.reason(), None)
    })?;
    LiveSlots::new(slots).map_err(|error| {
        wire_invariant("trigger_signalled_slots", "LiveSlots", error.reason(), None)
    })
}

/// A newly appeared plugin context's presentation: its authored state and
/// the manifest's title defaults and `UserTitleEnabled`, which deckd's
/// title resolution reads beneath the user's and the runtime title.
/// The manifest title is a
/// source of its own and never becomes the user's stored title.
pub(super) fn plugin_presentation(
    provider: &dyn ActionProvider,
    binding: &myxstream_actions::events::ContextBinding,
) -> PluginPresentation {
    let mut presentation = PluginPresentation::new(binding.state.unwrap_or_default());
    presentation.manifest_states = provider
        .authoring_default_states(&binding.action, binding.controller, &binding.settings)
        .unwrap_or_default();
    let catalogue = provider.describe();
    if let Some(action) = catalogue
        .manifests
        .iter()
        .filter(|manifest| manifest.uuid.as_ref() == Some(&binding.action.plugin))
        .flat_map(|manifest| &manifest.actions)
        .find(|action| action.uuid == binding.action.action)
    {
        presentation.user_title_enabled = action.user_title_enabled;
        if binding.controller == Controller::Encoder
            && let Some(encoder) = &action.encoder
        {
            presentation.encoder_background = encoder
                .extra
                .get("background")
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            let descriptions = &encoder.trigger_description;
            for (trigger, description) in [
                (
                    myxstream_actions::events::Trigger::Rotate,
                    descriptions.rotate.as_deref(),
                ),
                (
                    myxstream_actions::events::Trigger::Push,
                    descriptions.push.as_deref(),
                ),
                (
                    myxstream_actions::events::Trigger::Touch,
                    descriptions.touch.as_deref(),
                ),
                (
                    myxstream_actions::events::Trigger::LongTouch,
                    descriptions.long_touch.as_deref(),
                ),
            ] {
                if let Some(description) = description {
                    let description =
                        myxstream_plugins::sdk_provider::display::trigger_text(description);
                    if !description.is_empty() {
                        presentation.triggers.insert(trigger, description);
                    }
                }
            }
        }
    }
    presentation
}

pub(super) fn provider_device_info(connection: &RuntimeConnection) -> ActionDeviceInfo {
    let kind = if connection.virtual_device {
        ActionDeviceType::Virtual
    } else {
        match connection.info.class {
            myxstream_deck_hid::ModelClass::Original
            | myxstream_deck_hid::ModelClass::OriginalV2 => ActionDeviceType::Original,
            myxstream_deck_hid::ModelClass::Mini => ActionDeviceType::Mini,
            myxstream_deck_hid::ModelClass::Xl => ActionDeviceType::Xl,
            myxstream_deck_hid::ModelClass::Pedal => ActionDeviceType::Pedal,
            myxstream_deck_hid::ModelClass::Plus => ActionDeviceType::Plus,
            myxstream_deck_hid::ModelClass::Neo => ActionDeviceType::Neo,
            myxstream_deck_hid::ModelClass::Studio => ActionDeviceType::Studio,
            myxstream_deck_hid::ModelClass::PlusXl => ActionDeviceType::PlusXl,
            _ => ActionDeviceType::Unknown,
        }
    };
    ActionDeviceInfo {
        touch_segment_width: connection.info.class.touchscreen().and_then(|touch| {
            touch
                .width
                .checked_div(u16::from(connection.info.class.dial_count()))
        }),
        id: ActionDeviceId::new(connection.device_id.as_str()),
        serial: Some(connection.info.serial.as_str().to_owned()),
        name: connection
            .virtual_name
            // clone: provider lifecycle receives an owned device name.
            .clone()
            .unwrap_or_else(|| connection.info.class.deck_type().to_owned()),
        columns: u16::from(connection.key_columns),
        rows: u16::from(connection.key_rows),
        kind,
    }
}

pub(super) fn deployed_context_binding(
    snapshot: &Snapshot,
    providers: &ProviderIndex,
    device_id: &myxstream_core::values::Id,
    control: &myxstream_deck_model::codec::deck_state::Control,
    kind: SlotKind,
    index: u8,
) -> Result<ContextBinding, DeckError> {
    let device = snapshot
        .catalog
        .state()
        .devices
        .get(device_id)
        .ok_or_else(|| DeckError::UnknownDeck(DeviceId::new(device_id.clone())))?; // clone: the error owns the missing device identity.
    let columns = device
        .descriptor_id
        .registry()
        .map(|descriptor| descriptor.key_cols.max(1))
        .or_else(|| {
            device
                .descriptor_id
                .virtual_grid()
                .and_then(|(columns, _)| u16::try_from(columns).ok())
        })
        .unwrap_or(1);
    let position = if kind == SlotKind::Key {
        ControlPosition {
            column: u16::from(index) % columns,
            row: u16::from(index) / columns,
        }
    } else {
        ControlPosition {
            column: u16::from(index),
            row: 0,
        }
    };
    binding_at(
        ActionDeviceId::new(device_id.as_str()),
        control,
        kind,
        position,
        |child| {
            child.action.plugin.as_str() == myxstream_actions_builtin::manifests::ids::PROVIDER
                || providers
                    .container_controller(control)
                    .is_some_and(|container| providers.is_container_child(child, container))
        },
    )
}
