//! The device runtime actor and its ordered event chronology.

use super::facade::PluginInvalidations;
use super::plugin_keys::PluginKeys;
use super::plugin_pictures::PictureJobs;
use super::provider::PendingControlWrite;
use std::collections::VecDeque;

use super::{
    ActionInput, ActionProvider, Arc, AtomicBool, BTreeMap, BTreeSet, BackendState,
    BrightnessCoalescer, CatalogAdmissionRetry, ContextId, DeckError, DeviceId, DeviceRuntime,
    DeviceSet, DisplayMode, DisplayPolicy, FACE_TICK, FLASH_BRIGHTNESS, FRAME_TICK, GatedTicker,
    Handle, HidBridge, HidEvent, HidLanes, IdentifyRecord, IdentifyState, IdleIdentify, Int,
    LEVEL_PERIOD, LIFECYCLE_TIMEOUT, LiveFrameScheduler, LiveLevelGate, Mutex, Ordering,
    ProviderGestureQueue, ProviderIndex, RenderScheduler, RuntimeConnection, RuntimeControl,
    RuntimeTheme, SCROLL_PERIOD, SetupPreview, Snapshot, accept_aligned_wake,
    apply_display_transition, apply_display_transition_after_brightness, apply_pending_level,
    apply_render_completion, apply_updated_settings, arm_brightness_retry_after_refusal, device,
    device_settings, disconnect_contexts, end_flash, finish_offline_preview,
    finish_startup_if_rendered, finish_wake_brightness, handle_hid_event, handle_provider_command,
    handle_runtime_capability, handle_virtual_input, idle_schedule, level_wake, mpsc,
    next_retry_delay, note_budget, oneshot, overdue, paint_wash_step, publish_offline_preview,
    rearm_locked_resleep, reconcile_overflowed, reconcile_runtime,
    refresh_connection_for_model_change, release_virtual_owner, render_connection,
    restore_system_wake_brightness, retry_pending_writes, scroll_render_wanted, show_setup_preview,
    show_unconfigured, stamp_wake, start_flash, startup_render_targets, suppress_trigger_feedback,
    sync_aligned_timer, sync_restored_brightness, sync_stored_contexts,
    sync_unconfigured_presentation, virtual_deck_info, wait_retry, warn_offline_preview, watch,
};

#[cfg(test)]
use super::{Duration, SlotKind, TestIdleState, TestRenderState, test_volume_level};

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "one select loop visibly owns all device-runtime sources and timers"
)]
pub(super) async fn runtime_actor(
    engine: Handle,
    mut catalog_changes: watch::Receiver<Arc<Snapshot>>,
    bridge: Arc<HidBridge>,
    mut devices: watch::Receiver<DeviceSet>,
    lanes: HidLanes,
    runtime: Arc<DeviceRuntime>,
    provider_list: Vec<Arc<dyn ActionProvider>>,
    mut provider_changes: watch::Receiver<u64>,
    plugin_invalidations: Arc<Mutex<PluginInvalidations>>,
    renderer: Arc<RenderScheduler>,
    frames: Arc<LiveFrameScheduler>,
    brightness: Arc<BrightnessCoalescer>,
    theme: Option<Arc<dyn RuntimeTheme>>,
    mut controls: mpsc::UnboundedReceiver<RuntimeControl>,
    ready: oneshot::Sender<()>,
    mut stop: oneshot::Receiver<()>,
) {
    if let Err(error) = engine.advance_virtual_generations().await {
        tracing::warn!(
            ?error,
            "virtual connection generations could not be advanced"
        );
    }
    // Decks remembered without a stored name that
    // share a model are told apart once, before any deck is shown.
    if let Err(error) = engine.name_unnamed_decks().await {
        tracing::warn!(?error, "default deck names could not be stored");
    }
    // `infobar_filled`: each unmarked Neo collection's
    // empty Infobar slots take the default control once, one collection
    // per commit, before any deck is shown, so no profile goes blank by
    // surprise.
    match engine.fill_empty_infobars().await {
        Ok(true) => tracing::info!("the one-off Infobar fill ran"),
        Ok(false) => {}
        Err(error) => tracing::warn!(?error, "empty Infobar slots could not be filled"),
    }
    if let Some(theme) = theme.as_ref()
        && let Err(error) = runtime.set_theme_digest(theme.digest())
    {
        tracing::warn!(?error, "deck theme digest initialization failed");
    }
    let (provider_commands_tx, mut provider_commands) = mpsc::channel(1024);
    let mut provider_tasks = tokio::task::JoinSet::new();
    // Test instrumentation: commands a forwarder has taken from its provider
    // stream but not yet queued, which the idle barrier cannot otherwise see.
    #[cfg(test)]
    let forwarding = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for provider in &provider_list {
        let mut stream = provider.commands();
        let commands = provider_commands_tx.clone(); // clone: each provider stream owns one bounded runtime sender.
        #[cfg(test)]
        let in_hand = Arc::clone(&forwarding); // clone: each forwarder reports its in-hand command to the barrier.
        provider_tasks.spawn(async move {
            while let Some(command) =
                std::future::poll_fn(|context| stream.as_mut().poll_next(context)).await
            {
                #[cfg(test)]
                in_hand.fetch_add(1, Ordering::SeqCst);
                let sent = commands.send(command).await;
                #[cfg(test)]
                in_hand.fetch_sub(1, Ordering::SeqCst);
                if sent.is_err() {
                    break;
                }
            }
        });
    }
    drop(provider_commands_tx);
    let mut providers = ProviderIndex::new(
        provider_list.clone(), // clone: refreshes retain the stable provider actors.
    )
    .with_installed(renderer.action_availability());
    let gestures = ProviderGestureQueue::spawn();
    let mut connections = BTreeMap::new();
    let mut virtual_holds: BTreeMap<(String, u8), BTreeSet<u64>> = BTreeMap::new();
    let HidLanes {
        input: mut input_lane,
        mut completions,
    } = lanes;
    let mut dropped = bridge.dropped();
    // Overflowed decks a reconciliation pass left for later because some of
    // their edges were still in the input lane.
    let mut deferred_reconciliation = BTreeSet::new();
    // The tickers share an origin and each follows its own period, even
    // when they sleep for lack of work.
    let origin = tokio::time::Instant::now();
    let mut ticker = GatedTicker::new(origin, FACE_TICK, tokio::time::MissedTickBehavior::Skip);
    let mut frame_ticker =
        GatedTicker::new(origin, FRAME_TICK, tokio::time::MissedTickBehavior::Skip);
    let mut wash_ticker = GatedTicker::new(
        origin,
        myxstream_core::pulse::WASH_STEP,
        tokio::time::MissedTickBehavior::Skip,
    );
    // Expires locked re-sleep deadlines and keeps sampling the gauges on
    // its grid while a render is in flight. Live levels have their own
    // deadline wake (`level_wake`).
    let mut level_ticker =
        GatedTicker::new(origin, LEVEL_PERIOD, tokio::time::MissedTickBehavior::Burst);
    let mut scroll_ticker =
        GatedTicker::new(origin, SCROLL_PERIOD, tokio::time::MissedTickBehavior::Skip);
    // When the actor last woke from a wait, stamped by the first `select!`
    // branch; `None` after a pass whose branch was ready at once.
    let mut woke_at = None;
    let budget_spent = AtomicBool::new(false);
    let mut levels = LiveLevelGate::default();
    let mut provider_commands_open = true;
    let mut control_writes = VecDeque::<PendingControlWrite>::new();
    let mut picture_jobs = PictureJobs::default();
    let mut key_flush = None;
    let (render_completed_tx, mut render_completed) = mpsc::channel(128);
    let (aligned_wake_tx, mut aligned_wakes) = mpsc::channel(128);
    // One monotonic namespace covers every connection incarnation, so a
    // stale wake can never match a replacement's first timer token.
    let mut aligned_timer_token = 0_u64;
    let mut swipe_tasks = tokio::task::JoinSet::new();
    let mut catalog_admission_retry = CatalogAdmissionRetry::default();
    // Test instrumentation: face-ticker passes and the clock the last one saw.
    #[cfg(test)]
    let mut test_ticks = (0_u64, Duration::ZERO);
    #[cfg(test)]
    let mut test_frame_ticks = 0_u64;
    let initial_snapshot = engine.committed();
    let availability = renderer.action_availability();
    runtime
        .plugin_keys
        .reconcile(&initial_snapshot, &BTreeSet::new(), &availability);
    let mut stored_context_retry = stored_context_retry_at(
        sync_stored_contexts(&initial_snapshot, &providers, &gestures).await,
    );
    if let Err(error) = reconcile_runtime(
        &engine,
        &runtime,
        &providers,
        &gestures,
        &renderer,
        &frames,
        &render_completed_tx,
        &mut devices,
        &mut connections,
    )
    .await
    {
        if !catalog_admission_retry.failed(&error) {
            tracing::warn!(?error, "initial deck runtime reconciliation failed");
        }
    } else {
        catalog_admission_retry.recovered();
    }
    let mut ready = Some(ready);
    let mut discovery_complete = !matches!(
        devices.borrow().status.state,
        BackendState::Stopped | BackendState::Starting
    );
    let mut readiness = startup_render_targets(&connections);
    finish_startup_if_rendered(&mut ready, &readiness, discovery_complete);
    loop {
        let (render_errors, held_controls) = runtime.mutable().map_or((0, 0), |state| {
            (state.render_errors.len(), state.held.len())
        });
        runtime.diagnostics.observe_gauges(
            connections
                .values()
                .map(|connection| connection.failed_regions.len())
                .sum(),
            connections
                .values()
                .filter(|connection| {
                    connection.admission_retry_at.is_some()
                        || connection
                            .failed_regions
                            .values()
                            .any(|failure| failure.retry_at.is_some())
                })
                .count(),
            connections
                .values()
                .filter(|connection| {
                    connection
                        .render_task
                        .as_ref()
                        .is_some_and(|worker| worker.active.load(Ordering::Relaxed))
                })
                .count(),
            render_errors,
            held_controls,
        );
        // Every completion queued now, before the select; later ones wait
        // for the next pass, so a completion burst cannot hold the actor
        // away from input.
        for _ in 0..completions.len() {
            let Ok(result) = completions.try_recv() else {
                break;
            };
            if let Err(error) = handle_hid_event(
                &engine,
                &runtime,
                &providers,
                &gestures,
                &renderer,
                &frames,
                &render_completed_tx,
                &mut swipe_tasks,
                &mut connections,
                HidEvent::WriteResult(result),
            )
            .await
            {
                tracing::warn!(?error, "deck HID write completion failed");
            }
        }
        let retry_delay = [
            next_retry_delay(&runtime, &connections),
            catalog_admission_retry.delay(),
        ]
        .into_iter()
        .flatten()
        .min();
        if let Some(woke) = woke_at.take() {
            for gated in [
                &mut ticker,
                &mut frame_ticker,
                &mut wash_ticker,
                &mut level_ticker,
                &mut scroll_ticker,
            ] {
                gated.waited(woke);
            }
        }
        // A ticker sleeps while its tick would find nothing to do. With no
        // deck connected, the face tick still reconciles an input overflow
        // and expires an armed identify, and both are seen here before their
        // tick is due. A drop happens only when the input lane is full, so
        // the lane's branch is ready and wakes this actor for the gate to
        // see the new count; the arming RPC commits a runtime change, whose
        // catalogue edge wakes it.
        // While a render is in flight its worker flips the `renderTasks`
        // gauge input without waking the actor, so all three stay awake:
        // each pass samples the gauges, on the grids of tickers that never
        // slept. Every other gauge input changes only in a
        // pass, and the next pass's prelude samples it.
        let rendering = connections.values().any(|connection| {
            connection.render_in_flight()
                || connection
                    .render_task
                    .as_ref()
                    .is_some_and(|worker| worker.active.load(Ordering::Relaxed))
        });
        let face_awake = ticker.gate(
            rendering
                || !connections.is_empty()
                || bridge.dropped() != dropped
                || !deferred_reconciliation.is_empty()
                || runtime.identify_armed(),
        );
        let frame_awake = frame_ticker.gate(runtime.frame_recovery_pending());
        let wash_awake =
            wash_ticker.gate(rendering || connections.values().any(RuntimeConnection::washes));
        let level_awake = level_ticker.gate(
            rendering
                || connections
                    .values()
                    .any(|connection| connection.locked_resleep_at.is_some()),
        );
        let scroll_awake = scroll_ticker.gate(connections.values().any(|connection| {
            runtime
                .display_mode(&connection.device_id)
                .is_ok_and(|display| {
                    scroll_render_wanted(connection, display, || {
                        runtime.selected_frames_wanted(&connection.device_id)
                    })
                })
        }));
        // Pending levels are written when their device's window
        // opens. The wake is armed for that instant on the runtime clock,
        // which never fires early, so jitter in two wake times can never
        // make a window look closed. A device with a render in flight waits
        // for its completion, which runs this loop again.
        let level_deadline = connections
            .values()
            .filter(|connection| !connection.render_in_flight())
            .filter_map(|connection| levels.due(connection.info.serial.as_str()))
            .min();
        let context_retry = connections
            .values()
            .filter_map(|connection| connection.context_retry_at)
            .chain(stored_context_retry)
            .min();
        let plugin_draw_due = connections
            .values()
            .filter(|connection| !connection.render_in_flight())
            .filter_map(RuntimeConnection::next_plugin_draw)
            .min();
        let (face_due, wash_due, level_due, scroll_due) = (
            ticker.due(),
            wash_ticker.due(),
            level_ticker.due(),
            scroll_ticker.due(),
        );
        let frame_due = frame_ticker.due();
        let key_flush_due = runtime
            .plugin_keys
            .flush_deadline()
            .filter(|_| PluginKeys::catalogue_armed(&engine.committed()));
        budget_spent.store(false, Ordering::Relaxed);
        tokio::select! {
            // A restore must consume the catalogue edge before a simultaneously
            // due back-off retry can clear its deadline, so the wake remains
            // observable and deterministically drives re-admission.
            biased;
            () = stamp_wake(&mut woke_at, &budget_spent) => {}
            _ = &mut stop => break,
            stored = async {
                match control_writes.front_mut() {
                    Some(write) => write.result().await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some(write) = control_writes.pop_front() {
                    write.finish(stored, &providers, &gestures, &mut connections);
                }
            }
            changed = catalog_changes.changed() => {
                if changed.is_err() { break; }
                if catalog_admission_retry.wake() {
                    tracing::info!("deck_state restore woke physical deck admission retry");
                }
                let (snapshot, ready) = {
                    let watched = catalog_changes.borrow_and_update();
                    // The engine processes the runtime's FIFO submissions in order.
                    // Holding the watch image while collecting replies keeps a later
                    // write from patching a binding ahead of this deployment.
                    let mut ready = Vec::new();
                    while let Some(stored) = control_writes.front_mut().and_then(PendingControlWrite::ready) {
                        if let Some(write) = control_writes.pop_front() {
                            ready.push((write, stored));
                        }
                    }
                    // clone: deployment needs an owned image after releasing the watch lock.
                    (Arc::clone(&watched), ready)
                };
                for (write, stored) in ready {
                    write.finish(stored, &providers, &gestures, &mut connections);
                }
                runtime.plugin_keys.reconcile(&snapshot, &BTreeSet::new(), &availability);
                runtime.publish_host_inventory(&snapshot);
                stored_context_retry = stored_context_retry_at(
                    sync_stored_contexts(&snapshot, &providers, &gestures).await,
                );
                let connected_missing_from_catalog = {
                    let observed = devices.borrow();
                    observed.devices.iter().any(|info| {
                        !snapshot.catalog.state().devices.values().any(|device| {
                            device.serial.as_str() == info.serial.as_str()
                        })
                    })
                };
                if catalog_admission_retry.deadline.is_some() || connected_missing_from_catalog {
                    if connected_missing_from_catalog {
                        tracing::info!("restored catalog omitted a connected deck; retrying physical admission");
                    }
                    // A restore may replace the catalogue with an older copy
                    // that predates a still-connected deck. Re-run physical
                    // admission against that authoritative head without a
                    // synthetic unplug/replug.
                    devices.mark_changed();
                }
                for connection in connections.values_mut() {
                    let washing = sync_unconfigured_presentation(
                        &runtime, &renderer, &frames, &snapshot, connection,
                    ).await.unwrap_or(false);
                    if let Err(error) = refresh_connection_for_model_change(
                        &runtime, &providers, &gestures, &renderer, &frames,
                        &render_completed_tx, &snapshot, connection, false,
                    ).await {
                        tracing::warn!(?error, "deck catalog refresh failed");
                    }
                    if washing {
                        let _ = show_setup_preview(&runtime, &renderer, &frames, connection).await;
                    }
                }
            }
            changed = provider_changes.changed() => {
                if changed.is_err() { break; }
                let _generation = *provider_changes.borrow_and_update();
                let invalidated = plugin_invalidations.lock().map_or_else(
                    |_| PluginInvalidations::default(),
                    |mut pending| std::mem::take(&mut *pending),
                );
                // clone: rebuild from each provider's latest catalogue.
                providers = ProviderIndex::new(provider_list.clone())
                    .with_installed(renderer.action_availability());
                let snapshot = engine.committed();
                stored_context_retry = stored_context_retry_at(
                    sync_stored_contexts(&snapshot, &providers, &gestures).await,
                );
                runtime.plugin_keys.invalidate_dial_layouts(&invalidated.replaced_packages);
                let removals = invalidated.removed_packages;
                runtime.plugin_keys.reconcile(&snapshot, &removals.keys().cloned().collect(), &availability);
                // Forgetting a plugin walks every known serial, including
                // disconnected decks. Do this once under the runtime lock
                // before repainting any connection.
                let ownership_changed = runtime
                    .forget_plugin_installations(&invalidated.profiles)
                    .unwrap_or_default();
                for connection in connections.values_mut() {
                    if let Err(error) = refresh_connection_for_model_change(
                        &runtime, &providers, &gestures, &renderer, &frames,
                        &render_completed_tx, &snapshot, connection, false,
                    ).await {
                        tracing::warn!(?error, "deck plugin provider refresh failed");
                    }
                }
                for device_id in ownership_changed {
                    if !connections.values().any(|connection| connection.device_id == device_id)
                        && let Err(error) = publish_offline_preview(
                            &runtime,
                            &renderer,
                            &snapshot,
                            &device_id,
                            None,
                        ).await
                    {
                        warn_offline_preview(&error, &device_id);
                    }
                    let _ = engine
                        .runtime_changed_notified(DeviceId::new(device_id))
                        .await;
                }
                if !removals.is_empty() {
                    if let Some(save) = key_flush.take() {
                        runtime.plugin_keys.finish_flush(&save.await);
                    }
                    let saved = runtime.plugin_keys.flush().await;
                    for reply in removals.into_values() {
                        let _ = reply.send(saved);
                    }
                }
            }
            () = tokio::time::sleep_until(context_retry.unwrap_or(origin)), if context_retry.is_some() => {
                let now = tokio::time::Instant::now();
                let snapshot = engine.committed();
                if stored_context_retry.is_some_and(|deadline| deadline <= now) {
                    stored_context_retry = stored_context_retry_at(
                        sync_stored_contexts(&snapshot, &providers, &gestures).await,
                    );
                }
                for connection in connections.values_mut().filter(|connection| {
                    connection.context_retry_at.is_some_and(|deadline| deadline <= now)
                }) {
                    if let Err(error) = refresh_connection_for_model_change(
                        &runtime, &providers, &gestures, &renderer, &frames,
                        &render_completed_tx, &snapshot, connection, false,
                    ).await {
                        connection.schedule_context_retry();
                        tracing::warn!(?error, "deck provider lifecycle retry failed");
                    }
                }
            }
            () = tokio::time::sleep_until(key_flush_due.unwrap_or(origin)), if key_flush_due.is_some() && key_flush.is_none() => {
                if PluginKeys::catalogue_armed(&engine.committed()) {
                    key_flush = runtime.plugin_keys.start_flush();
                }
            }
            saved = async {
                match key_flush.as_mut() {
                    Some(save) => save.await,
                    None => std::future::pending().await,
                }
            }, if key_flush.is_some() => {
                key_flush = None;
                runtime.plugin_keys.finish_flush(&saved);
            }
            control = controls.recv() => {
                let Some(control) = control else { break };
                let snapshot = engine.committed();
                match control {
                    RuntimeControl::SetFollowTheme { follow_theme, reply } => {
                        let previous = runtime.follow_theme.swap(follow_theme, Ordering::AcqRel);
                        if previous == follow_theme {
                            let _ignored = reply.send(());
                            continue;
                        }
                        renderer.set_follow_theme(follow_theme);
                        for connection in connections.values_mut() {
                            let _ = refresh_connection_for_model_change(
                                &runtime, &providers, &gestures, &renderer, &frames,
                                &render_completed_tx, &snapshot, connection, true,
                            ).await;
                        }
                        for device_id in snapshot.catalog.state().devices.keys() {
                            if !connections.values().any(|connection| &connection.device_id == device_id)
                                && let Err(error) = publish_offline_preview(
                                    &runtime, &renderer, &snapshot, device_id, None,
                                ).await
                            {
                                warn_offline_preview(&error, device_id);
                            }
                        }
                        let _ignored = reply.send(());
                    }
                    RuntimeControl::SetReducedMotion { reduced, reply } => {
                        let previous = runtime.reduced_motion.swap(reduced, Ordering::AcqRel);
                        if previous == reduced {
                            if runtime
                                .presentation
                                .as_ref()
                                .is_some_and(|store| store.needs_reconcile())
                                && let Some(writer) = runtime.presentation_writes.as_ref()
                            {
                                writer.send_replace(Some(reduced));
                            }
                            let _ignored = reply.send(());
                            continue;
                        }
                        for connection in connections.values_mut() {
                            if reduced {
                                for presentation in connection.presentations.values_mut() {
                                    let presentation = Arc::make_mut(presentation);
                                    suppress_trigger_feedback(presentation);
                                }
                            }
                            let _ = refresh_connection_for_model_change(
                                &runtime, &providers, &gestures, &renderer, &frames,
                                &render_completed_tx, &snapshot, connection, true,
                            ).await;
                        }
                        if let Some(writer) = runtime.presentation_writes.as_ref() {
                            writer.send_replace(Some(reduced));
                        }
                        let _ignored = reply.send(());
                    }
                    RuntimeControl::Repaint { device_id, rearm_idle, arm_brightness_retry, display_transition, applied_brightness } => {
                        if let Some(connection) = connections.values_mut().find(|value| value.device_id == device_id) {
                            if arm_brightness_retry {
                                arm_brightness_retry_after_refusal(&runtime, connection);
                            }
                            if rearm_idle {
                                connection.idle = idle_schedule(&snapshot, &device_id, runtime.clock.monotonic());
                                rearm_locked_resleep(&runtime, &snapshot, connection);
                            }
                            if let Some(mode) = display_transition
                                && runtime
                                    .display_mode(&device_id)
                                    .is_ok_and(|current| current == mode)
                            {
                                let _ = apply_display_transition_after_brightness(
                                    &engine,
                                    &runtime,
                                    &providers,
                                    &gestures,
                                    &renderer,
                                    &frames,
                                    &render_completed_tx,
                                    &snapshot,
                                    connection,
                                    mode,
                                    applied_brightness,
                                )
                                .await;
                            } else {
                                let _ = refresh_connection_for_model_change(
                                    &runtime, &providers, &gestures, &renderer, &frames,
                                    &render_completed_tx, &snapshot, connection, true,
                                ).await;
                            }
                        }
                    }
                    RuntimeControl::SessionLock(status) => {
                        if let Ok(mut state) = runtime.mutable() {
                            state.session_lock = status;
                        }
                        let _ = engine.runtime_changed().await;
                    }
                    RuntimeControl::SleepOnLock => {
                        for connection in connections.values_mut() {
                            if device_settings(&snapshot, &connection.device_id)
                                .is_some_and(|settings| settings.sleep_on_lock)
                                && snapshot
                                    .catalog
                                    .state()
                                    .collections
                                    .contains_key(&connection.device_id)
                                && connection.info.class.is_visual()
                            {
                                if let Ok(mut state) = runtime.mutable() {
                                    state.displays
                                        // clone: display policy is keyed for the connection lifetime.
                                        .entry(connection.device_id.clone())
                                        .or_insert_with(DisplayPolicy::new)
                                        .sleep(true);
                                }
                                connection.locked_resleep_at = None;
                                let _ = apply_display_transition(
                                    &engine, &runtime, &providers, &gestures, &renderer, &frames,
                                    &render_completed_tx, &snapshot, connection, DisplayMode::Sleeping,
                                ).await;
                                // clone: the structural notification owns its device identity.
                                let _ = engine
                                    .runtime_changed_notified(DeviceId::new(
                                        connection.device_id.clone(), // clone: notification owns the identity beyond this borrow.
                                    ))
                                    .await;
                            }
                        }
                    }
                    RuntimeControl::WakeOnUnlock => {
                        for connection in connections.values_mut() {
                            let woke = if let Ok(mut state) = runtime.mutable() {
                                let display = state.displays
                                    // clone: unlock updates the connection's persistent display-policy row.
                                    .entry(connection.device_id.clone())
                                    .or_insert_with(DisplayPolicy::new);
                                let before = display.mode();
                                display.desktop_unlocked();
                                before != display.mode()
                            } else { false };
                            connection.locked_resleep_at = None;
                            if woke {
                                connection.idle = idle_schedule(&snapshot, &connection.device_id, runtime.clock.monotonic());
                                runtime.diagnostics.display_woke();
                                let _ = apply_display_transition(
                                    &engine, &runtime, &providers, &gestures, &renderer, &frames,
                                    &render_completed_tx, &snapshot, connection, DisplayMode::Awake,
                                ).await;
                                // clone: the wake notification outlives the mutable connection borrow.
                                let _ = engine
                                    .runtime_changed_notified(DeviceId::new(
                                        connection.device_id.clone(), // clone: notification owns the identity beyond this borrow.
                                    ))
                                    .await;
                            }
                        }
                    }
                    RuntimeControl::DesktopChanged(changed) => {
                        let affected = runtime.mutable().map_or_else(|_| BTreeSet::new(), |state| {
                            state.snapshot_needs.iter()
                                .filter(|(_, needs)| needs.iter().any(|need| changed.contains(need)))
                                // clone: the temporary affected set owns device identities after the state lock is released.
                                .map(|(device, _)| device.clone())
                                .collect()
                        });
                        for connection in connections.values_mut().filter(|connection| affected.contains(&connection.device_id)) {
                            let _ = refresh_connection_for_model_change(
                                &runtime, &providers, &gestures, &renderer, &frames,
                                &render_completed_tx, &snapshot, connection, false,
                            ).await;
                        }
                    }
                    RuntimeControl::CatalogChanged {
                        device_id,
                        ownership_revoked,
                        notified,
                    } => {
                        if ownership_revoked && !notified {
                            let _ = engine
                                .runtime_changed_notified(DeviceId::new(device_id.clone())) // clone: rendering below retains the device identity.
                                .await;
                        }
                        let virtual_connection_change = snapshot
                            .catalog
                            .state()
                            .devices
                            .get(&device_id)
                            .is_some_and(|record| {
                                record.virtual_device
                                    && !connections.values().any(|connection| {
                                        connection.device_id == device_id
                                            && connection.info.generation
                                                == virtual_deck_info(record).generation
                                    })
                            })
                            || !snapshot.catalog.state().devices.contains_key(&device_id)
                                && connections.values().any(|connection| {
                                    connection.device_id == device_id && connection.virtual_device
                                });
                        if virtual_connection_change {
                            let _ = reconcile_runtime(
                                &engine, &runtime, &providers, &gestures, &renderer, &frames,
                                &render_completed_tx, &mut devices, &mut connections,
                            ).await;
                        }
                        if let Some(connection) = connections.values_mut()
                            .find(|value| value.device_id == device_id)
                        {
                            let washing = sync_unconfigured_presentation(
                                &runtime, &renderer, &frames, &snapshot, connection,
                            ).await.unwrap_or(false);
                            let _ = refresh_connection_for_model_change(
                                &runtime, &providers, &gestures, &renderer, &frames,
                                &render_completed_tx, &snapshot, connection, true,
                            ).await;
                            if washing {
                                let _ = show_setup_preview(&runtime, &renderer, &frames, connection).await;
                            }
                        } else if let Err(error) = publish_offline_preview(
                            &runtime,
                            &renderer,
                            &snapshot,
                            &device_id,
                            runtime.plugin_override_for(&device_id).ok().flatten().as_ref(),
                        ).await {
                            warn_offline_preview(&error, &device_id);
                        }
                    }
                    RuntimeControl::FramesChanged => {
                        if let Err(error) = runtime.publish_due_frames() {
                            tracing::warn!(?error, "deck frame notification failed");
                        }
                    }
                    RuntimeControl::FrameSubscriber => {}
                    #[cfg(test)]
                    RuntimeControl::PluginOverride { device_id, reply } => {
                        let target = runtime.plugin_override_for(&device_id).ok().flatten();
                        let _waiting_rpc = reply.send(target);
                    }
                    #[cfg(test)]
                    RuntimeControl::TestParkPass { entered, release } => {
                        let _waiting_test = entered.send(());
                        let _released_or_dropped = release.await;
                    }
                    #[cfg(test)]
                    RuntimeControl::TestIdleBarrier { reply } => {
                        // In-hand first, then the queue: a command polled
                        // after the first read is either queued before the
                        // second or arrived after this barrier.
                        let idle = forwarding.load(Ordering::SeqCst) == 0
                            && provider_commands.is_empty()
                            && picture_jobs.is_idle()
                            && render_completed.is_empty()
                            && connections.values().all(|connection| {
                                connection.completed_render_version == connection.render_version
                                    && !connection
                                        .render_task
                                        .as_ref()
                                        .is_some_and(|worker| worker.active.load(Ordering::Relaxed))
                                    && !connection.contexts.keys().any(|context| {
                                        !connection.presentations.contains_key(context)
                                            && !connection
                                                .plugin_presentations
                                                .contains_key(context)
                                    })
                            });
                        let renders = connections
                            .values()
                            .map(|connection| TestRenderState {
                                serial: connection.info.serial.as_str().to_owned(),
                                requested: connection.render_version,
                                completed: connection.completed_render_version,
                                in_flight_version: connection
                                    .render_in_flight()
                                    .then(|| {
                                        connection.render_task.as_ref().map(|worker| {
                                            worker.active_version.load(Ordering::SeqCst)
                                        })
                                    })
                                    .flatten()
                                    .filter(|version| *version != 0),
                                minute_timer_at: connection
                                    .aligned_timer
                                    .as_ref()
                                    .map(|timer| timer.deadline),
                                minute_deadline: connection.aligned_redraw_at,
                                minute_wakes: connection.minute_wakes,
                                // clone: test instrumentation records the actor-owned deployed page.
                                page: connection.deployed_page.clone(),
                                dial_levels: connection
                                    .context_slots
                                    .iter()
                                    .filter(|(_, (kind, _))| *kind == SlotKind::Dial)
                                    .map(|(context, (_, index))| {
                                        (*index, connection.presentations.get(context).and_then(|presentation| test_volume_level(presentation)))
                                    })
                                    .collect(),
                                pending_levels: connection
                                    .pending_levels
                                    .iter()
                                    .map(|(dial, presentation)| (*dial, test_volume_level(presentation)))
                                    .collect(),
                                level_renders: connection.level_renders,
                                scrolling_segments: connection.scrolling_segments.len(),
                                rendered_revision: connection.rendered_revision.get(),
                            })
                            .collect::<Vec<_>>();
                        let _waiting_test = reply.send(TestIdleState {
                            idle,
                            retry_delay,
                            renders,
                            ticks: test_ticks.0,
                            ticked_at: test_ticks.1,
                            frame_ticks: test_frame_ticks,
                        });
                    }
                    RuntimeControl::NavigateProfile { params, reply } => {
                        // The actor serializes override reads with SDK switch
                        // commands, so validation and the engine commit use
                        // one ownership observation.
                        let override_target = runtime
                            .plugin_override_for(params.device_id.id())
                            .ok()
                            .flatten();
                        // A timed-out request remains queued and can still
                        // land later; the resulting commit notification
                        // converges clients on the accepted state.
                        let result = engine
                            .navigate_profile_with_override(params, override_target)
                            .await;
                        let _waiting_rpc = reply.send(result);
                    }
                    RuntimeControl::ReloadTheme(force) => {
                        let reload = theme.as_ref().and_then(|theme| theme.reload(force));
                        // Nothing the deck draws changed (a repeated trigger,
                        // or a GUI-only skin change): no invalidation and no
                        // redraw. A forced reload (resume) always
                        // redraws.
                        if reload.is_some() || force {
                            let mut changed_digest = None;
                            if let Some(reload) = reload {
                                let digest = reload.theme.digest();
                                if reload.changed {
                                    changed_digest = Some(digest.clone()); // clone: renderer and runtime status publish the same immutable identity.
                                }
                                renderer.update_theme(reload.theme, digest);
                            }
                            for connection in connections.values_mut() {
                                if !force
                                    && renderer.palette_choice()
                                        == crate::render_scheduler::PaletteChoice::Neutral
                                    && connection.wash_slot.is_none()
                                    && connection.setup_preview.is_none()
                                {
                                    continue;
                                }
                                let _ = frames.invalidate(&connection.info.serial).await;
                                if connection.wash_slot.is_some() {
                                    let _ = show_setup_preview(
                                        &runtime, &renderer, &frames, connection,
                                    ).await;
                                } else {
                                    let _ = render_connection(
                                        &runtime, &providers, &gestures, &renderer, &frames,
                                        &render_completed_tx, &snapshot, connection,
                                    ).await;
                                }
                            }
                            for device_id in snapshot.catalog.state().devices.keys().filter(|device_id| {
                                !connections.values().any(|connection| connection.device_id == **device_id)
                                    && (force
                                        || renderer.palette_choice()
                                            == crate::render_scheduler::PaletteChoice::Themed)
                            }) {
                                if let Err(error) = publish_offline_preview(
                                    &runtime,
                                    &renderer,
                                    &snapshot,
                                    device_id,
                                    runtime.plugin_override_for(device_id).ok().flatten().as_ref(),
                                ).await {
                                    warn_offline_preview(&error, device_id);
                                }
                            }
                            if let Some(digest) = changed_digest {
                                if let Err(error) = runtime.set_theme_digest(digest) {
                                    tracing::warn!(?error, "deck theme digest publication failed");
                                }
                                let _ = engine.runtime_status_changed().await;
                            }
                        }
                    }
                    RuntimeControl::SystemWake => {
                        for provider in providers.context_memory_providers() {
                            let _accepted = gestures.try_deliver(
                                &provider,
                                ContextId::new("system-wake"),
                                ActionInput::SystemWake,
                            );
                        }
                        for connection in connections.values_mut() {
                            for (context, provider) in &connection.contexts {
                                if !provider.has_context_memory() {
                                    let _accepted = gestures.try_deliver(
                                        provider, provider.deployment_context(connection.device_id.as_str(), context), ActionInput::SystemWake,
                                    );
                                }
                            }
                            if let Err(error) = restore_system_wake_brightness(
                                &runtime,
                                &snapshot,
                                connection,
                            ) {
                                tracing::warn!(
                                    ?error,
                                    device = %connection.device_id,
                                    "deck brightness was not restored after system wake"
                                );
                            }
                            let _ = frames.invalidate(&connection.info.serial).await;
                            if connection.wash_slot.is_some() {
                                let _ = show_setup_preview(&runtime, &renderer, &frames, connection).await;
                            } else {
                                let _ = render_connection(
                                    &runtime, &providers, &gestures, &renderer, &frames,
                                    &render_completed_tx, &snapshot, connection,
                                ).await;
                            }
                        }
                    }
                    RuntimeControl::SettingsUpdated { device_id, reply } => {
                        let result = if let Some(connection) = connections
                            .values_mut()
                            .find(|value| value.device_id == device_id)
                        {
                            apply_updated_settings(
                                &engine, &runtime, &providers, &gestures, &renderer, &frames,
                                &render_completed_tx, &snapshot, connection,
                            ).await
                        } else {
                            let plugin_override = runtime
                                .plugin_override_for(&device_id)
                                .ok()
                                .flatten();
                            finish_offline_preview(
                                publish_offline_preview(
                                    &runtime,
                                    &renderer,
                                    &snapshot,
                                    &device_id,
                                    plugin_override.as_ref(),
                                )
                                .await,
                                &device_id,
                            );
                            Ok(())
                        };
                        let _waiting_rpc = reply.send(result);
                    }
                    RuntimeControl::BrightnessRestored { device_id, brightness } => {
                        if let Some(connection) = connections
                            .values_mut()
                            .find(|value| value.device_id == device_id)
                            && let Err(error) =
                                sync_restored_brightness(&runtime, connection, brightness)
                        {
                            tracing::warn!(?error, "restored deck brightness was not applied");
                        }
                    }
                    RuntimeControl::Flash { device_id, revision, reply } => {
                        let result = if let Some(connection) = connections
                            .values_mut()
                            .find(|value| value.device_id == device_id)
                        {
                            start_flash(&runtime, &renderer, &frames, &snapshot, connection)
                                .await
                                .and_then(|()| {
                                    let duration_ms = Int::new(3_000).ok_or(
                                        DeckError::Internal("invalid flash duration constant"),
                                    )?;
                                    let brightness = Int::new(i64::from(FLASH_BRIGHTNESS)).ok_or(
                                        DeckError::Internal("invalid flash brightness constant"),
                                    )?;
                                    Ok(device::FlashResult {
                                        revision,
                                        device_id: DeviceId::new(device_id),
                                        duration_ms,
                                        brightness,
                                    })
                                })
                        } else {
                            Err(DeckError::Disconnected)
                        };
                        let _waiting_rpc = reply.send(result);
                    }
                    RuntimeControl::SetupPreviewSet { owner, device_id, keys, surfaces, reply } => {
                        let result = if let Some(connection) = connections
                            .values_mut()
                            .find(|connection| connection.device_id == device_id)
                        {
                            if connection.wash_slot.is_none() {
                                Err(DeckError::AlreadyPrepared)
                            } else {
                                let previous = connection.setup_preview.replace(SetupPreview {
                                    owner, keys, surfaces,
                                });
                                match show_setup_preview(&runtime, &renderer, &frames, connection).await {
                                    Ok(()) => Ok(()),
                                    Err(error) => {
                                        connection.setup_preview = previous;
                                        let _ = show_setup_preview(
                                            &runtime, &renderer, &frames, connection,
                                        ).await;
                                        Err(error)
                                    }
                                }
                            }
                        } else {
                            Err(DeckError::Disconnected)
                        };
                        let _waiting_rpc = reply.send(result);
                    }
                    RuntimeControl::SetupPreviewClear { owner, device_id, reply } => {
                        let result = if let Some(connection) = connections
                            .values_mut()
                            .find(|connection| connection.device_id == device_id)
                        {
                            if connection
                                .setup_preview
                                .as_ref()
                                .is_some_and(|preview| preview.owner != owner)
                            {
                                Ok(())
                            } else {
                                connection.setup_preview = None;
                                show_unconfigured(&runtime, &renderer, &frames, connection).await
                            }
                        } else {
                            Err(DeckError::Disconnected)
                        };
                        let _waiting_rpc = reply.send(result);
                    }
                    RuntimeControl::ConnectionClosed { owner } => {
                        let cleared_identify = runtime.mutable().map_or_else(
                            |_| Vec::new(),
                            |mut state| {
                                let ids = state.identify.iter()
                                    .filter(|(_, record)| record.owner == Some(owner))
                                    .map(|(id, _)| id.clone()) // clone: cleanup mutates the map after the immutable collection pass.
                                    .collect::<Vec<_>>();
                                for id in &ids {
                                    state.identify.insert(id.clone(), IdentifyRecord { // clone: the map owns its key while the result retains the cleared ids.
                                        value: IdentifyState::Idle(IdleIdentify {}),
                                        deadline: None,
                                        owner: None,
                                    });
                                }
                                ids
                            },
                        );
                        for connection in connections.values_mut() {
                            if connection.setup_preview.as_ref()
                                .is_some_and(|preview| preview.owner == owner)
                            {
                                connection.setup_preview = None;
                                let _ = show_unconfigured(
                                    &runtime, &renderer, &frames, connection,
                                ).await;
                            }
                        }
                        for id in cleared_identify {
                            let _ = engine.runtime_changed_notified(DeviceId::new(id)).await;
                        }
                        for event in release_virtual_owner(owner, &mut virtual_holds, &connections) {
                            let _ = handle_hid_event(
                                &engine, &runtime, &providers, &gestures, &renderer, &frames,
                                &render_completed_tx, &mut swipe_tasks, &mut connections, event,
                            ).await;
                        }
                    }
                    RuntimeControl::VirtualInput { owner, params, reply } => {
                        let result = handle_virtual_input(
                            &engine, &runtime, &providers, &gestures, &renderer, &frames,
                            &render_completed_tx, &mut swipe_tasks, &mut connections,
                            &mut virtual_holds, owner, params,
                        ).await;
                        let _waiting_rpc = reply.send(result);
                    }
                    RuntimeControl::Capability { request, reply } => {
                        let result = handle_runtime_capability(
                            &engine, &runtime, &providers, &gestures, &renderer, &frames,
                            &render_completed_tx, &brightness, &mut connections, request,
                        ).await;
                        let _waiting_provider = reply.send(result);
                    }
                }
            }
            completed = render_completed.recv() => {
                if let Some(completed) = completed {
                    let serial = completed.serial.clone(); // clone: notification lookup follows completion consumption.
                    let completed_generation = completed.generation;
                    let completed_version = completed.version;
                    let wake_render_finished = match &completed.result {
                        Ok(composed) => !composed.admission_pending,
                        Err(_) => true,
                    };
                    let startup_rendered = readiness.get(&serial).is_some_and(|target| {
                        target.0 == completed.generation && completed.version >= target.1
                    });
                    let applied = apply_render_completion(&runtime, &mut connections, completed);
                    if let Some(connection) = connections.get_mut(&serial) {
                        if connection.info.generation == completed_generation
                            && let Some(wake) = connection.wake_brightness.as_mut()
                            && completed_version >= wake.render_version
                            && (wake_render_finished || connection.admission_retries >= 3)
                        {
                            wake.render_finished = true;
                        }
                        if let Err(error) = finish_wake_brightness(&runtime, connection) {
                            tracing::warn!(
                                ?error,
                                device = %connection.device_id,
                                "deck brightness was not restored after live wake render"
                            );
                        }
                        sync_aligned_timer(
                            connection,
                            &runtime.clock,
                            &aligned_wake_tx,
                            &mut aligned_timer_token,
                        );
                    }
                    match applied {
                        Ok(true) => {
                            if let Some(connection) = connections.get(&serial) {
                                // clone: notification dispatch owns the identity beyond the connection borrow.
                                let _ = engine
                                    .runtime_changed_notified(DeviceId::new(
                                        connection.device_id.clone(), // clone: notification owns the identity beyond this borrow.
                                    ))
                                    .await;
                            }
                        }
                        Ok(false) => {}
                        Err(error) => tracing::warn!(?error, "deck composition failed"),
                    }
                    if startup_rendered {
                        readiness.remove(&serial);
                        finish_startup_if_rendered(&mut ready, &readiness, discovery_complete);
                    }
                }
            }
            wake = aligned_wakes.recv() => {
                let Some(wake) = wake else { break };
                let Some(connection) = connections.get_mut(&wake.serial) else {
                    continue;
                };
                if !accept_aligned_wake(connection, &wake) {
                    continue;
                }
                let snapshot = engine.committed();
                // Use the face-tick decision path, including its in-flight
                // gate and deadline consumption. If a pass is in flight it
                // will publish and re-arm the still-due deadline.
                let display = runtime
                    .display_mode(&connection.device_id)
                    .unwrap_or(DisplayMode::Awake);
                let client_frames_active = runtime.selected_frames_wanted(&connection.device_id);
                if display == DisplayMode::Sleeping && !client_frames_active {
                    connection.client_frames_active = false;
                    connection.shortest_interval = None;
                    connection.clear_aligned_redraw();
                    continue;
                }
                let interest_changed = !connection.render_in_flight()
                    && display != DisplayMode::Awake
                    && client_frames_active != connection.client_frames_active;
                let page_changed = snapshot.revision != connection.rendered_revision;
                let render_wanted = interest_changed
                    || connection.face_tick(runtime.clock.monotonic(), snapshot.revision);
                if render_wanted
                    && display == DisplayMode::Screensaver
                    && !client_frames_active
                    && !page_changed
                    && !interest_changed
                {
                    connection.render_class.mark_presentation_only();
                }
                if render_wanted
                    && render_connection(
                        &runtime, &providers, &gestures, &renderer, &frames,
                        &render_completed_tx, &snapshot, connection,
                    )
                    .await
                    .is_err()
                {
                    // Match the face tick: a request failure did not draw
                    // the consumed minute, so leave it due for retry.
                    connection.restore_aligned_redraw();
                }
            }
            completed = swipe_tasks.join_next(), if !swipe_tasks.is_empty() => {
                if let Some(Ok(completed)) = completed
                    && let Some(connection) = connections.get_mut(&completed.serial)
                    && connection.info.generation == completed.generation
                {
                    connection.swipe_in_flight = false;
                    match completed.result {
                        Ok(()) => {
                            let snapshot = engine.committed();
                            let _ = frames.supersede(&connection.info.serial).await;
                            let _ = render_connection(
                                &runtime, &providers, &gestures, &renderer, &frames,
                                &render_completed_tx, &snapshot, connection,
                            ).await;
                        }
                        Err(error) => {
                            runtime.diagnostics.swipe_rejected();
                            tracing::warn!(?error, "deck page swipe failed");
                        }
                    }
                }
            }
            changed = devices.changed() => {
                if changed.is_err() { break; }
                if let Err(error) = reconcile_runtime(
                    &engine, &runtime, &providers, &gestures, &renderer, &frames,
                    &render_completed_tx,
                    &mut devices, &mut connections,
                ).await {
                    if !catalog_admission_retry.failed(&error) {
                        tracing::warn!(?error, "deck runtime reconciliation failed");
                    }
                } else {
                    catalog_admission_retry.recovered();
                }
                if ready.is_some() {
                    discovery_complete = !matches!(
                        devices.borrow().status.state,
                        BackendState::Stopped | BackendState::Starting
                    );
                    readiness = startup_render_targets(&connections);
                    finish_startup_if_rendered(&mut ready, &readiness, discovery_complete);
                }
            }
            event = input_lane.recv() => {
                let Some(event) = event else { break };
                if let Err(error) = handle_hid_event(
                    &engine, &runtime, &providers, &gestures, &renderer, &frames,
                    &render_completed_tx,
                    &mut swipe_tasks,
                    &mut connections, event,
                ).await {
                    tracing::warn!(?error, "deck HID event failed");
                }
            }
            // Wakes the actor for completions that arrive while it waits.
            // It follows input, so a press that arrives with a completion is
            // handled first.
            completion = completions.recv() => {
                let Some(result) = completion else { break };
                if let Err(error) = handle_hid_event(
                    &engine, &runtime, &providers, &gestures, &renderer, &frames,
                    &render_completed_tx,
                    &mut swipe_tasks,
                    &mut connections, HidEvent::WriteResult(result),
                ).await {
                    tracing::warn!(?error, "deck HID write completion failed");
                }
            }
            scheduled = wash_ticker.interval.tick(), if wash_awake => {
                wash_ticker.ticked(scheduled);
                paint_wash_step(&runtime, &renderer, &frames, &mut connections).await;
            }
            () = overdue(wash_due), if !wash_awake => wash_ticker.skipped(),
            () = tokio::time::sleep_until(plugin_draw_due.unwrap_or(origin)), if plugin_draw_due.is_some() => {
                let now = tokio::time::Instant::now();
                let snapshot = engine.committed();
                for connection in connections.values_mut() {
                    if !connection.take_due_plugin_draw(now) {
                        continue;
                    }
                    if let Err(error) = refresh_connection_for_model_change(
                        &runtime, &providers, &gestures, &renderer, &frames,
                        &render_completed_tx, &snapshot, connection, false,
                    ).await {
                        tracing::warn!(?error, "coalesced plugin draw failed");
                    }
                }
            }
            result = picture_jobs.tasks.join_next(), if !picture_jobs.tasks.is_empty() => {
                if let Some(Ok(result)) = result {
                    PictureJobs::complete(&result, &runtime, &engine.committed(), &mut connections);
                }
                picture_jobs.start_ready(&renderer, &connections);
            }
            command = provider_commands.recv(), if provider_commands_open && control_writes.len() < 1024 => {
                match command {
                    Some(mut command) => {
                        if let Some(write) = PendingControlWrite::submit(&engine, &mut command) {
                            control_writes.push_back(write);
                            continue;
                        }
                        let snapshot = engine.committed();
                        let command = picture_jobs.receive(
                            &runtime, &snapshot, &mut connections, command,
                        );
                        picture_jobs.start_ready(&renderer, &connections);
                        let Some(command) = command else { continue; };
                        if let Err(error) = handle_provider_command(
                            &engine, &runtime, &providers, &gestures, &renderer, &frames,
                            &render_completed_tx,
                            &snapshot, &mut connections, &mut levels, command,
                        ).await {
                            tracing::warn!(?error, "deck provider presentation failed");
                        }
                    }
                    None => provider_commands_open = false,
                }
            }
            scheduled = level_ticker.interval.tick(), if level_awake => {
                level_ticker.ticked(scheduled);
                let snapshot = engine.committed();
                for connection in connections.values_mut() {
                    if connection.locked_resleep_at.is_some_and(|deadline| runtime.clock.monotonic() >= deadline) {
                        if let Ok(mut state) = runtime.mutable() {
                            state.displays
                                // clone: idle expiry updates the connection's display-policy row.
                                .entry(connection.device_id.clone())
                                .or_insert_with(DisplayPolicy::new)
                                .sleep(true);
                        }
                        connection.locked_resleep_at = None;
                        let _ = apply_display_transition(
                            &engine, &runtime, &providers, &gestures, &renderer, &frames,
                            &render_completed_tx, &snapshot, connection, DisplayMode::Sleeping,
                        ).await;
                        // clone: the idle transition notification owns its device identity.
                        let _ = engine
                            .runtime_changed_notified(DeviceId::new(
                                connection.device_id.clone(), // clone: notification owns the identity beyond this borrow.
                            ))
                            .await;
                    }
                }
            }
            () = overdue(level_due), if !level_awake => level_ticker.skipped(),
            scheduled = scroll_ticker.interval.tick(), if scroll_awake => {
                scroll_ticker.ticked(scheduled);
                let snapshot = engine.committed();
                for connection in connections.values_mut() {
                    if !runtime
                        .display_mode(&connection.device_id)
                        .is_ok_and(|display| {
                            scroll_render_wanted(
                                connection,
                                display,
                                || runtime.selected_frames_wanted(&connection.device_id),
                            )
                        })
                    {
                        continue;
                    }
                    connection.render_class.mark_scroll();
                    let _ = render_connection(
                        &runtime, &providers, &gestures, &renderer, &frames,
                        &render_completed_tx, &snapshot, connection,
                    ).await;
                }
            }
            () = overdue(scroll_due), if !scroll_awake => scroll_ticker.skipped(),
            () = level_wake(runtime.clock.as_ref(), level_deadline) => {
                let snapshot = engine.committed();
                let now = runtime.clock.monotonic();
                for connection in connections.values_mut() {
                    // Never supersede an in-flight render.
                    // Each dial's pending level stays in the gate as its
                    // latest value until then.
                    if connection.render_in_flight() {
                        continue;
                    }
                    let mut changed = false;
                    for (dial, _level) in levels.poll(connection.info.serial.as_str(), now) {
                        changed |= apply_pending_level(connection, dial);
                    }
                    if changed {
                        let display = runtime
                            .display_mode(&connection.device_id)
                            .unwrap_or(DisplayMode::Awake);
                        let client_frames_active =
                            runtime.selected_frames_wanted(&connection.device_id);
                        if display == DisplayMode::Sleeping && !client_frames_active {
                            continue;
                        }
                        connection.render_class.mark_level();
                        if display == DisplayMode::Screensaver && !client_frames_active {
                            connection.render_class.mark_presentation_only();
                        }
                        let _ = render_connection(
                            &runtime, &providers, &gestures, &renderer, &frames,
                            &render_completed_tx,
                            &snapshot, connection,
                        ).await;
                    }
                }
            }
            () = wait_retry(retry_delay) => {
                if catalog_admission_retry.take_due() {
                    devices.mark_changed();
                }
                let snapshot = engine.committed();
                retry_pending_writes(
                    &runtime, &frames, &snapshot, &mut connections,
                );
                let now = runtime.clock.monotonic();
                for connection in connections.values_mut() {
                    if connection.admission_retry_at.is_some_and(|at| now >= at) {
                        connection.admission_retry_at = None;
                        let _ = render_connection(
                            &runtime, &providers, &gestures, &renderer, &frames,
                            &render_completed_tx, &snapshot, connection,
                        ).await;
                    }
                }
            }
            () = wait_retry(runtime.next_frame_delay()) => {
                if let Err(error) = runtime.publish_due_frames() {
                    tracing::warn!(?error, "deck trailing frame notification failed");
                }
            }
            scheduled = frame_ticker.interval.tick(), if frame_awake => {
                frame_ticker.ticked(scheduled);
                #[cfg(test)]
                {
                    test_frame_ticks += 1;
                }
                if let Err(error) = runtime.frame_tick() {
                    tracing::warn!(?error, "deck frame recovery tick failed");
                }
            }
            () = overdue(frame_due), if !frame_awake => frame_ticker.skipped(),
            scheduled = ticker.interval.tick(), if face_awake => {
                ticker.ticked(scheduled);
                #[cfg(test)]
                {
                    test_ticks = (test_ticks.0.wrapping_add(1), runtime.clock.monotonic());
                }
                let observed = bridge.dropped();
                if observed != dropped || !deferred_reconciliation.is_empty() {
                    if observed != dropped {
                        tracing::warn!(dropped = observed - dropped, "deck HID event burst overflowed; reconciling affected input state and frames");
                        dropped = observed;
                    }
                    let mut serials = bridge.take_overflowed();
                    serials.append(&mut deferred_reconciliation);
                    deferred_reconciliation = reconcile_overflowed(
                        &engine, &bridge, serials, &runtime, &providers, &gestures,
                        &renderer, &frames, &render_completed_tx, &mut swipe_tasks,
                        &mut connections,
                    ).await;
                }
                if let Ok(expired) = runtime.expire_identify_actor() {
                    for device in expired {
                        let _ = engine
                            .runtime_changed_notified(DeviceId::new(device))
                            .await;
                    }
                }
                let snapshot = engine.committed();
                for connection in connections.values_mut() {
                    let now = runtime.clock.monotonic();
                    if connection
                        .flash
                        .as_ref()
                        .is_some_and(|flash| now >= flash.deadline)
                    {
                        end_flash(
                            &runtime, &providers, &gestures, &renderer, &frames,
                            &render_completed_tx, &snapshot, connection,
                        ).await;
                        continue;
                    }
                    let pulse = connection.flash.as_mut().and_then(|flash| {
                        (now >= flash.next_pulse).then(|| {
                            flash.bright = !flash.bright;
                            flash.next_pulse = now + FACE_TICK;
                            flash.bright
                        })
                    });
                    if let Some(bright) = pulse {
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
                        let _ = renderer
                            .present_identify(
                                &frames,
                                &connection.info,
                                connection.info.class.deck_type().to_owned(),
                                suffix,
                                bright,
                                connection.virtual_presentation_geometry(),
                                renderer.palette_choice(),
                                connection.presentation_token,
                            )
                            .await;
                    }
                    if connection.flash.is_some() {
                        continue;
                    }
                    if connection.setup_preview.is_some() {
                        // A lease is static; all competing render paths stop
                        // here until it changes or clears.
                        continue;
                    }
                    if connection.wash_slot.is_some() {
                        continue;
                    }
                    if device_settings(&snapshot, &connection.device_id).is_some()
                        && let Ok(Some((_before, after))) = runtime.apply_idle(
                            &connection.device_id,
                            connection.idle,
                        )
                    {
                        let _ = apply_display_transition(
                            &engine, &runtime, &providers, &gestures, &renderer, &frames,
                            &render_completed_tx, &snapshot, connection, after,
                        ).await;
                        let _ = engine
                            .runtime_changed_notified(DeviceId::new(
                                connection.device_id.clone(), // clone: notification owns the connected device identity.
                            ))
                            .await;
                    }
                    // The revision and face intervals describe the last
                    // *applied* render, so while a render is in flight
                    // they are stale by construction and would want a
                    // render on every tick. A superseded completion is
                    // still applied, but a request here would only queue
                    // redundant passes behind the in-flight one.
                    // A later tick re-checks once the newest request has
                    // completed. A due face is stamped with this tick, the
                    // start of the pass it requests.
                    // A catalogue revision remains due until the retained
                    // client page advances. With no revision or selected
                    // client interest, a screensaver clock deadline is a
                    // presentation-only pass and does not compose that page.
                    let display = runtime
                        .display_mode(&connection.device_id)
                        .unwrap_or(DisplayMode::Awake);
                    let client_frames_active =
                        runtime.selected_frames_wanted(&connection.device_id);
                    if display == DisplayMode::Sleeping && !client_frames_active {
                        connection.client_frames_active = false;
                        connection.shortest_interval = None;
                        connection.clear_aligned_redraw();
                        continue;
                    }
                    let interest_changed = !connection.render_in_flight()
                        && display != DisplayMode::Awake
                        && client_frames_active != connection.client_frames_active;
                    let now = runtime.clock.monotonic();
                    let wall_jump = connection.wall_clock_jump(now, &runtime.clock.now());
                    let page_changed = snapshot.revision != connection.rendered_revision;
                    let render_wanted = interest_changed
                        || wall_jump
                        || connection.face_tick(now, snapshot.revision);
                    if render_wanted
                        && display == DisplayMode::Screensaver
                        && !client_frames_active
                        && !page_changed
                        && !interest_changed
                    {
                        connection.render_class.mark_presentation_only();
                    }
                    if render_wanted
                        && render_connection(
                            &runtime, &providers, &gestures, &renderer, &frames,
                            &render_completed_tx,
                            &snapshot, connection,
                        ).await.is_err()
                    {
                        // No pass was requested: the next tick retries a
                        // consumed minute redraw.
                        connection.restore_aligned_redraw();
                    }
                }
            }
            () = overdue(face_due), if !face_awake => ticker.skipped(),
            () = note_budget(&budget_spent) => {}
        }
    }
    if let Some(save) = key_flush {
        runtime.plugin_keys.finish_flush(&save.await);
    }
    let snapshot = engine.committed();
    let invalidated = plugin_invalidations.lock().map_or_else(
        |_| PluginInvalidations::default(),
        |mut pending| std::mem::take(&mut *pending),
    );
    let removals = invalidated.removed_packages;
    if PluginKeys::catalogue_armed(&snapshot) || !removals.is_empty() {
        runtime
            .plugin_keys
            .invalidate_dial_layouts(&invalidated.replaced_packages);
        runtime.plugin_keys.reconcile(
            &snapshot,
            &removals.keys().cloned().collect(),
            &availability,
        );
        let saved = runtime.plugin_keys.flush().await;
        for reply in removals.into_values() {
            let _ = reply.send(saved);
        }
    }
    let owners = virtual_holds
        .values()
        .flat_map(|owners| owners.iter().copied())
        .collect::<BTreeSet<_>>();
    for owner in owners {
        for event in release_virtual_owner(owner, &mut virtual_holds, &connections) {
            let _ = handle_hid_event(
                &engine,
                &runtime,
                &providers,
                &gestures,
                &renderer,
                &frames,
                &render_completed_tx,
                &mut swipe_tasks,
                &mut connections,
                event,
            )
            .await;
        }
    }
    for connection in connections.values_mut() {
        if let Some(task) = connection.render_task.take() {
            task.stop().await;
        }
    }
    let lifecycle_shutdown = async {
        for connection in connections.values_mut() {
            disconnect_contexts(&gestures, connection).await;
        }
        gestures.drain().await;
    };
    if tokio::time::timeout(LIFECYCLE_TIMEOUT, lifecycle_shutdown)
        .await
        .is_err()
    {
        tracing::warn!("timed out draining deck provider lifecycle events during shutdown");
    }
    for connection in connections.values_mut() {
        let _ = runtime.invalidate_device(&connection.device_id);
        let _ = frames.invalidate(&connection.info.serial).await;
    }
    picture_jobs.shutdown();
    while picture_jobs.tasks.join_next().await.is_some() {}
    provider_tasks.abort_all();
    while provider_tasks.join_next().await.is_some() {}
    swipe_tasks.abort_all();
    while swipe_tasks.join_next().await.is_some() {}
}

fn stored_context_retry_at(queued: bool) -> Option<tokio::time::Instant> {
    (!queued).then(|| tokio::time::Instant::now() + std::time::Duration::from_secs(1))
}
