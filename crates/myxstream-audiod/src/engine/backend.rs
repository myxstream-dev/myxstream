//! Backend execution, pin reconciliation, and device observation.

use super::{
    ActionError, ActionOutput, AppStream, Arc, AtomicBool, AtomicU64, AudioBackend, AudioError,
    AudioReader, BACKEND_CAPACITY, BACKEND_STOP_WAIT, BACKEND_TEARDOWN_WAIT, BTreeMap, BTreeSet,
    BackendAction, BackendDone, BackendEvent, BackendEventSink, BackendJob, COMMAND_CAPACITY,
    DeviceObservation, DeviceState, DuckingController, Duration, ENGINE_EVENT_CAPACITY, Edit,
    Engine, Handle, HashMap, Instant, METER_COMMAND_CAPACITY, MeterInputs, MixerModel, Ordering,
    OutputObservation, OutputTarget, PIN_RELEASE_WAIT, Persistence, ProfilesDocument,
    PublishedDevice, PublishedInput, PublishedStream, QUIESCE_ACTIVITY_WAIT, Reapply, ResolvedSink,
    Snapshot, actor, channel_input_node, mpsc, oneshot, persist, watch, wholesale, wire,
};

/// An Output Channel's physical volume is unavailable.
pub(super) fn volume_unavailable(mix_id: &str) -> AudioError {
    AudioError::OutputVolumeUnavailable {
        target: myxstream_mixer::model::LevelTarget::Output {
            mix_id: mix_id.to_owned(),
        },
    }
}

/// An Output Channel's physical mute is unavailable.
pub(super) fn mute_unavailable(mix_id: &str) -> AudioError {
    AudioError::OutputMuteUnavailable {
        target: myxstream_mixer::model::LevelTarget::Output {
            mix_id: mix_id.to_owned(),
        },
    }
}

pub(super) async fn resolve_named_sink(
    reader: &dyn AudioReader,
    name: &str,
) -> Result<ResolvedSink, AudioError> {
    let sink = reader
        .list_sinks()
        .await
        .unwrap_or_default()
        .into_iter()
        .find(|sink| sink.name == name)
        .ok_or_else(|| AudioError::NoSuchOutputDevice {
            name: name.to_owned(),
        })?;
    let identity = reader.physical_identity(&sink.name).await.ok().flatten();
    Ok(ResolvedSink {
        name: sink.name,
        description: sink.description,
        id: identity.as_ref().map_or(sink.id, |identity| identity.id),
        serial: identity.map_or_else(String::new, |identity| identity.serial),
    })
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the value is finite, integral and range-checked before conversion"
)]
pub(super) fn aligned_delay(value: f64) -> Option<i64> {
    let rounded = value.round_ties_even();
    (rounded.is_finite() && (0.0..=500.0).contains(&rounded)).then_some(rounded as i64)
}

pub(super) fn engine_seconds(started_at: Instant) -> f64 {
    tokio::time::Instant::now()
        .into_std()
        .saturating_duration_since(started_at)
        .as_secs_f64()
}

/// Starts the actor and its one backend mutation worker.
#[cfg(any(test, feature = "bench"))]
pub(crate) fn spawn(initial: Snapshot, backend: Box<dyn AudioBackend>) -> Engine {
    spawn_inner(initial, backend, None, None, true)
}

/// Product lifecycle variant: the backend cannot connect until
/// [`Engine::wait_started`] observes that the actor has synchronised its
/// controllers. Existing engine fixtures retain eager start.
pub(crate) fn spawn_for_serve(
    initial: Snapshot,
    backend: Box<dyn AudioBackend>,
    persistence: persist::Handle,
    status: Persistence,
) -> Engine {
    spawn_inner(initial, backend, Some(persistence), Some(status), false)
}

#[expect(
    clippy::too_many_lines,
    reason = "the constructor wires the actor's disjoint bounded channels and owned tasks"
)]
pub(super) fn spawn_inner(
    initial: Snapshot,
    mut backend: Box<dyn AudioBackend>,
    mut persistence: Option<persist::Handle>,
    status: Option<Persistence>,
    start_immediately: bool,
) -> Engine {
    // Tokio's instant shares the paused test clock and the system clock in
    // product runtimes. Mixing a real Instant with a paused controller clock
    // makes attack/release envelopes load-sensitive.
    let started_at = tokio::time::Instant::now().into_std();
    let reader = backend.reader();
    let realtime = backend.realtime();
    let restore = persistence.as_ref().map(persist::Handle::restore_handle);
    let (commands, command_rx) = mpsc::channel(COMMAND_CAPACITY);
    // Reverse callbacks never block; a full engine queue drops with a
    // counter. Stream refreshes are naturally coalesced by the next watcher
    // event, and core loss has the separate terminal latch below.
    let (events, event_rx) = mpsc::channel(ENGINE_EVENT_CAPACITY);
    let (core_lost_event, core_lost_rx) = watch::channel(None);
    let core_lost = Arc::new(AtomicBool::new(false));
    let sink = Arc::new(EventSink {
        events,
        core_lost_event,
        core_lost: Arc::clone(&core_lost), // clone: actor and event callback share shutdown state.
        engine_dropped: AtomicU64::new(0),
    });
    let event_sink: Arc<dyn BackendEventSink> = sink;
    backend.attach_events(Arc::clone(&event_sink)); // clone: backend callbacks and lifecycle retain the same sink.
    let (jobs, job_rx) = mpsc::channel(BACKEND_CAPACITY);
    let (done_tx, done_rx) = mpsc::channel(BACKEND_CAPACITY);
    let initial = Arc::new(initial);
    let (state_tx, state) = watch::channel(Arc::clone(&initial)); // clone: actor and watch channel share the initial immutable snapshot.
    let (commit_sink, commit_sink_rx) = watch::channel(None);
    let (persistence_status, _) = watch::channel(status);
    let (device_demand, device_demand_rx) = watch::channel(BTreeSet::new());
    let (device_keys, _) = watch::channel(None);
    let profile_document = Arc::new(persistence.as_mut().map_or_else(
        ProfilesDocument::missing,
        persist::Handle::take_profile_document,
    ));
    let persistence_events = persistence.as_mut().and_then(persist::Handle::take_events);
    let (meter_commands, meter_command_rx) = mpsc::channel(METER_COMMAND_CAPACITY);
    let (ducking_levels, ducking_level_rx) = watch::channel(Arc::new(HashMap::new()));
    let (loudness_gains, loudness_gain_rx) = watch::channel(Arc::new(HashMap::new()));
    let (meter_inputs, meter_input_rx) = watch::channel(MeterInputs::default());
    let (last_sinks, last_sink_rx) = watch::channel(Vec::new());
    let (started_tx, started) = oneshot::channel();
    let metrics = crate::diagnostics::EngineMetrics::default();
    let (backend_start_tx, backend_start_rx) = oneshot::channel();
    let backend_start = if start_immediately {
        let _started = backend_start_tx.send(());
        None
    } else {
        Some(backend_start_tx)
    };
    let backend_task = tokio::spawn(backend_worker(
        backend,
        job_rx,
        done_tx,
        backend_start_rx,
        started_tx,
    ));
    let (actor_ready_tx, actor_ready) = oneshot::channel();
    let actor_task = tokio::spawn(actor(
        initial,
        command_rx,
        jobs.clone(), // clone: lifecycle retains a forced-teardown path if the actor wedges.
        done_rx,
        event_rx,
        state_tx,
        persistence,
        persistence_events,
        core_lost,
        Arc::clone(&reader), // clone: event-driven pin reads use the read facet.
        commit_sink_rx,
        persistence_status.clone(), // clone: actor updates the status observed by snapshots.
        profile_document,
        meter_commands,
        ducking_levels,
        loudness_gains,
        meter_input_rx,
        last_sinks,
        started_at,
        device_demand_rx,
        actor_ready_tx,
        start_immediately,
        metrics.clone(), // clone: actor records into the image served by the handle.
    ));
    Engine {
        handle: Handle {
            commands,
            state,
            reader,
            commit_sink,
            persistence: persistence_status,
            ducking_levels: ducking_level_rx,
            loudness_gains: loudness_gain_rx,
            meter_inputs,
            last_sinks: last_sink_rx,
            started_at,
            restore,
            device_demand,
            device_keys,
            metrics,
            realtime,
        },
        core_lost_event: core_lost_rx,
        core_lost_seen: false,
        backend_start,
        actor_ready: Some(actor_ready),
        started: Some(started),
        actor_task,
        backend_task,
        backend_jobs: jobs,
        meter_commands: meter_command_rx,
        event_sink,
    }
}

#[derive(Debug)]
pub(super) struct EventSink {
    events: mpsc::Sender<BackendEvent>,
    core_lost_event: watch::Sender<Option<String>>,
    core_lost: Arc<AtomicBool>,
    engine_dropped: AtomicU64,
}

impl BackendEventSink for EventSink {
    fn deliver(&self, event: BackendEvent) {
        if let BackendEvent::CoreLost { reason } = &event {
            // The atomic suppresses reapply immediately; the watch value
            // is a terminal latch and cannot be lost to a full queue.
            self.core_lost.store(true, Ordering::Release);
            self.core_lost_event.send_replace(Some(reason.clone())); // clone: the lifecycle latch owns the terminal reason.
        }
        if self.events.try_send(event).is_err() {
            let dropped = self.engine_dropped.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::warn!(dropped, "engine backend-event queue full or closed");
        }
    }
}

pub(super) async fn backend_worker(
    mut backend: Box<dyn AudioBackend>,
    mut jobs: mpsc::Receiver<BackendJob>,
    done: mpsc::Sender<BackendDone>,
    start: oneshot::Receiver<()>,
    started: oneshot::Sender<Result<Option<String>, myxstream_mixer::Error>>,
) {
    if start.await.is_err() {
        let _observed = started.send(Err(myxstream_mixer::Error::Backend(String::from(
            "backend start was cancelled",
        ))));
        // Lifecycle may receive a signal while the actor is becoming ready.
        // Acknowledge its stop request without ever touching the backend.
        while let Some(job) = jobs.recv().await {
            match job {
                BackendJob::Action { direct, .. } => {
                    if let Some(reply) = direct {
                        let _ignored =
                            reply.send(Err(ActionError::Backend(myxstream_mixer::Error::Backend(
                                String::from("backend was not started"),
                            ))));
                    }
                }
                BackendJob::ReleasePins(reply) => {
                    let _ignored = reply.send(());
                }
                BackendJob::Stop(reply) => {
                    let _ignored = reply.send(true);
                    break;
                }
            }
        }
        return;
    }
    match backend.start().await {
        Ok(()) => {
            let _observed = started.send(Ok(backend.captured_default_sink()));
        }
        Err(error) => {
            let reported = error.to_string();
            let _observed = started.send(Err(error));
            // `start` may have acquired only some backend resources. Keep
            // ownership until lifecycle asks us to stop so teardown is
            // attempted even on a prerequisite/CoreUnavailable failure.
            while let Some(job) = jobs.recv().await {
                match job {
                    BackendJob::Action { direct, .. } => {
                        if let Some(reply) = direct {
                            let _ignored = reply.send(Err(ActionError::Backend(
                                myxstream_mixer::Error::Backend(format!(
                                    "backend did not start: {reported}"
                                )),
                            )));
                        }
                    }
                    BackendJob::ReleasePins(reply) => {
                        let _ignored = reply.send(());
                    }
                    BackendJob::Stop(reply) => {
                        let torn_down = teardown_backend(&mut *backend).await;
                        let _ignored = reply.send(torn_down);
                        break;
                    }
                }
            }
            return;
        }
    }
    let mut placements = HashMap::new();
    while let Some(job) = jobs.recv().await {
        match job {
            BackendJob::Action { action, direct } => {
                let result = execute_action(&mut *backend, action, &mut placements).await;
                if let Some(reply) = direct {
                    let _ignored = reply.send(result);
                } else if done.send(BackendDone { result }).await.is_err() {
                    break;
                }
            }
            BackendJob::ReleasePins(reply) => {
                release_placements(&mut *backend, &mut placements).await;
                let _ignored = reply.send(());
            }
            BackendJob::Stop(reply) => {
                release_placements(&mut *backend, &mut placements).await;
                let torn_down = teardown_backend(&mut *backend).await;
                let _ignored = reply.send(torn_down);
                break;
            }
        }
    }
}

pub(super) async fn teardown_backend(backend: &mut dyn AudioBackend) -> bool {
    let teardown = match tokio::time::timeout(BACKEND_TEARDOWN_WAIT, backend.teardown()).await {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            tracing::error!(?error, "audio backend teardown failed");
            false
        }
        Err(_) => {
            tracing::error!("audio backend teardown timed out");
            false
        }
    };
    let stopped = match tokio::time::timeout(BACKEND_STOP_WAIT, backend.stop()).await {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            tracing::error!(?error, "audio backend stop failed");
            false
        }
        Err(_) => {
            tracing::error!("audio backend stop timed out");
            false
        }
    };
    teardown && stopped
}

pub(super) async fn release_placements(
    backend: &mut dyn AudioBackend,
    placements: &mut HashMap<u32, String>,
) {
    let deadline = tokio::time::Instant::now() + PIN_RELEASE_WAIT;
    let placed: Vec<u32> = placements.keys().copied().collect();
    for node_id in placed {
        match tokio::time::timeout_at(deadline, backend.release_stream(node_id)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::error!(?error, node_id, "pinned stream release failed during stop");
            }
            Err(_) => {
                tracing::error!(node_id, "pinned stream release budget expired during stop");
                break;
            }
        }
        placements.remove(&node_id);
    }
    placements.clear();
}

#[expect(
    clippy::too_many_lines,
    reason = "one exhaustive dispatcher documents every bounded backend action"
)]
#[expect(
    clippy::float_cmp,
    reason = "an identical requested device level is the protocol-defined no-op"
)]
pub(super) async fn execute_action(
    backend: &mut dyn AudioBackend,
    action: BackendAction,
    placements: &mut HashMap<u32, String>,
) -> Result<ActionOutput, ActionError> {
    match action {
        BackendAction::Plan(plan) => backend
            .execute(&plan)
            .await
            .map(|()| ActionOutput::default())
            .map_err(Into::into),
        BackendAction::PausePolicy(value) => backend
            .set_pause_playback_on_device_removal(value)
            .await
            .map(|()| ActionOutput::default())
            .map_err(Into::into),
        BackendAction::SetDeviceVolume {
            sink,
            volume,
            unchanged_is_noop,
        } => {
            let previous = backend.device_state(sink.id).await?;
            let state = if unchanged_is_noop && previous.volume == volume {
                previous
            } else {
                backend.set_device_node_volume(sink.id, volume).await?;
                backend.device_state(sink.id).await?
            };
            Ok(ActionOutput {
                device: Some(DeviceObservation {
                    id: sink.id,
                    name: sink.name,
                    description: sink.description,
                    state,
                    previous,
                }),
                restored: None,
                wholesale: None,
            })
        }
        BackendAction::SetDeviceMute { sink, muted } => {
            let previous = backend.device_state(sink.id).await?;
            backend.set_device_mute(&sink.name, muted).await?;
            let state = backend.device_state(sink.id).await?;
            Ok(ActionOutput {
                device: Some(DeviceObservation {
                    id: sink.id,
                    name: sink.name,
                    description: sink.description,
                    state,
                    previous,
                }),
                restored: None,
                wholesale: None,
            })
        }
        BackendAction::ToggleDeviceMute { sink } => {
            let previous = backend.device_state(sink.id).await?;
            backend.set_device_mute(&sink.name, !previous.muted).await?;
            let state = backend.device_state(sink.id).await?;
            Ok(ActionOutput {
                device: Some(DeviceObservation {
                    id: sink.id,
                    name: sink.name,
                    description: sink.description,
                    state,
                    previous,
                }),
                restored: None,
                wholesale: None,
            })
        }
        BackendAction::StepDeviceVolume { sink, delta } => {
            if !backend
                .device_identity_matches(sink.id, &sink.name, &sink.serial)
                .await?
            {
                return Err(ActionError::OutputBindingChanged);
            }
            let previous = backend.device_state(sink.id).await?;
            let mut applied_sink = sink;
            if backend.step_device_volume(applied_sink.id, delta).await?
                == myxstream_mixer::backend::StepOutcome::Refused
            {
                // A refusal is known to precede the write,
                // so resolve afresh and retry exactly once.
                let Some(identity) = backend.physical_identity(&applied_sink.name).await? else {
                    return Err(ActionError::Backend(myxstream_mixer::Error::Backend(
                        String::from("physical output disappeared before retry"),
                    )));
                };
                applied_sink.id = identity.id;
                applied_sink.serial = identity.serial;
                if backend.step_device_volume(applied_sink.id, delta).await?
                    == myxstream_mixer::backend::StepOutcome::Refused
                {
                    return Err(ActionError::Backend(myxstream_mixer::Error::Backend(
                        String::from("physical output step refused"),
                    )));
                }
            }
            // Once issued, any missing readback or identity
            // mismatch is an unconfirmed output volume because the step may
            // have landed.
            let state = backend
                .device_state(applied_sink.id)
                .await
                .map_err(|_| ActionError::OutputVolumeUnconfirmed)?;
            let confirmed = backend
                .device_identity_matches(applied_sink.id, &applied_sink.name, &applied_sink.serial)
                .await
                .map_err(|_| ActionError::OutputVolumeUnconfirmed)?;
            if !confirmed {
                return Err(ActionError::OutputVolumeUnconfirmed);
            }
            Ok(ActionOutput {
                device: Some(DeviceObservation {
                    id: applied_sink.id,
                    name: applied_sink.name,
                    description: applied_sink.description,
                    state,
                    previous,
                }),
                restored: None,
                wholesale: None,
            })
        }
        BackendAction::DeviceKeyStep { sink, delta } => {
            if !backend
                .device_identity_matches(sink.id, &sink.name, &sink.serial)
                .await?
            {
                return Err(ActionError::OutputBindingChanged);
            }
            let previous = backend.device_state(sink.id).await?;
            let volume = (previous.volume + delta).clamp(0.0, 1.0);
            backend.set_device_node_volume(sink.id, volume).await?;
            if previous.muted {
                backend.set_device_mute(&sink.name, false).await?;
            }
            let state = backend
                .device_state(sink.id)
                .await
                .map_err(|_| ActionError::OutputVolumeUnconfirmed)?;
            Ok(ActionOutput {
                device: Some(DeviceObservation {
                    id: sink.id,
                    name: sink.name,
                    description: sink.description,
                    state,
                    previous,
                }),
                restored: None,
                wholesale: None,
            })
        }
        BackendAction::Restore {
            store,
            restore,
            current,
            observation,
            current_pause_policy,
        } => {
            let prepared = restore.restore(store).await.map_err(ActionError::Restore)?;
            let mut wholesale = None;
            match prepared.data() {
                persist::RestoredData::Mixer(model) => {
                    let candidate = wholesale::prepare(
                        &current,
                        model.as_ref().clone(), // clone: wholesale preparation owns the decoded stored image.
                        &observation.sinks,
                        &observation.sources,
                        observation.streams,
                    );
                    if backend.execute(&candidate.forward).await.is_err() {
                        let rolled_back = backend.execute(&candidate.rollback).await.is_ok();
                        let event = restore.discard(prepared).await;
                        return Err(ActionError::RestoreApply { rolled_back, event });
                    }
                    if reconcile_pins(
                        backend,
                        placements,
                        &candidate.model,
                        candidate.streams.clone(), // clone: the committed result retains the same observation rows.
                        true,
                    )
                    .await
                    .is_err()
                    {
                        let mut rolled_back = backend.execute(&candidate.rollback).await.is_ok();
                        rolled_back &= reconcile_pins(
                            backend,
                            placements,
                            &current,
                            candidate.streams.clone(), // clone: rollback restores placements over the same live inventory.
                            true,
                        )
                        .await
                        .is_ok();
                        let event = restore.discard(prepared).await;
                        return Err(ActionError::RestoreApply { rolled_back, event });
                    }
                    wholesale = Some(candidate);
                }
                persist::RestoredData::Settings(audio, _, _) => {
                    if audio.pause_playback_on_device_removal != current_pause_policy
                        && backend
                            .set_pause_playback_on_device_removal(
                                audio.pause_playback_on_device_removal,
                            )
                            .await
                            .is_err()
                    {
                        let event = restore.discard(prepared).await;
                        return Err(ActionError::RestoreApply {
                            rolled_back: true,
                            event,
                        });
                    }
                }
                persist::RestoredData::Profiles(_) => {}
            }
            let committed_model = wholesale
                .as_ref()
                .map(|prepared| Arc::clone(&prepared.model)); // clone: the persistence arm awaits the exact model the engine will commit.
            let restored = restore
                .arm(prepared, committed_model)
                .await
                .map_err(ActionError::Restore)?;
            Ok(ActionOutput {
                device: None,
                restored: Some(restored),
                wholesale,
            })
        }
        BackendAction::Align { changes } => {
            for (index, (_, after)) in changes.iter().enumerate() {
                if backend.set_mix_output(after).await.is_err() {
                    let mut rolled_back = true;
                    for (before, _) in changes.iter().take(index + 1).rev() {
                        rolled_back &= backend.set_mix_output(before).await.is_ok();
                    }
                    return Err(ActionError::Alignment { rolled_back });
                }
            }
            Ok(ActionOutput::default())
        }
        BackendAction::ProfileTransition {
            forward,
            rollback,
            model,
            streams,
        } => {
            if backend.execute(&forward).await.is_ok() {
                reconcile_pins(backend, placements, &model, streams, true).await?;
                Ok(ActionOutput::default())
            } else {
                let rolled_back = backend.execute(&rollback).await.is_ok();
                Err(ActionError::Profile { rolled_back })
            }
        }
        BackendAction::EffectTransition {
            forward,
            rollback,
            model,
            rollback_model,
            streams,
            reconcile_pins: reconcile,
        } => match backend.execute(&forward).await {
            Ok(()) => {
                if reconcile {
                    reconcile_pins(backend, placements, &model, streams, false).await?;
                }
                Ok(ActionOutput::default())
            }
            Err(error) => {
                if backend.execute(&rollback).await.is_ok() && reconcile {
                    let _restored =
                        reconcile_pins(backend, placements, &rollback_model, streams, false).await;
                }
                Err(ActionError::Backend(error))
            }
        },
        BackendAction::MixTransition { forward, rollback } => {
            if let Err(error) = backend.execute(&forward).await {
                let rolled_back = backend.execute(&rollback).await.is_ok();
                if !rolled_back {
                    tracing::error!(?error, "output-processing rollback also failed");
                }
                return Err(ActionError::MixTransition { rolled_back });
            }
            Ok(ActionOutput::default())
        }
        BackendAction::SetDuckingGain { cell, reduction_db } => backend
            .set_cell_ducking_gain(&cell, reduction_db)
            .await
            .map(|()| ActionOutput::default())
            .map_err(Into::into),
        BackendAction::SetLoudnessGain { mix, gain_db } => backend
            .set_mix_loudness_gain(&mix, gain_db)
            .await
            .map(|()| ActionOutput::default())
            .map_err(Into::into),
        BackendAction::AdoptChannelGain {
            previous,
            adopted,
            input_sink,
        } => match backend.adopt_channel_gain(&adopted, input_sink).await {
            Ok(()) => Ok(ActionOutput::default()),
            Err(error) => {
                if let Err(reapply) = backend.set_channel_gain(&previous).await {
                    tracing::warn!(
                        channel = %previous.id,
                        %reapply,
                        "could not re-apply the channel after a failed volume adoption"
                    );
                }
                Err(error.into())
            }
        },
        BackendAction::ReconcilePins {
            model,
            streams,
            invalidate,
        } => {
            reconcile_pins(backend, placements, &model, streams, invalidate).await?;
            Ok(ActionOutput::default())
        }
        BackendAction::PlanAndPins {
            plan,
            model,
            streams,
            pins_first,
            invalidate,
        } => {
            if pins_first {
                reconcile_pins(backend, placements, &model, streams, invalidate).await?;
                backend.execute(&plan).await?;
            } else {
                backend.execute(&plan).await?;
                reconcile_pins(backend, placements, &model, streams, invalidate).await?;
            }
            Ok(ActionOutput::default())
        }
        BackendAction::ReconcileOutputs {
            plan,
            model,
            streams,
            sources,
            invalidate,
        } => {
            backend.execute(&plan).await?;
            if let Some(available) = sources {
                for channel in &model.channels {
                    backend.set_channel_source(channel, &available).await?;
                }
            }
            reconcile_pins(backend, placements, &model, streams, invalidate).await?;
            Ok(ActionOutput::default())
        }
        BackendAction::Reapply(reapply) => {
            match reapply {
                Reapply::Channel(channel, cells) => {
                    backend.apply_channel(&channel).await?;
                    for cell in cells {
                        backend.apply_cell(&cell).await?;
                    }
                }
                Reapply::Mix(mix, cells) => {
                    backend.apply_mix(&mix).await?;
                    for cell in cells {
                        backend.apply_cell(&cell).await?;
                    }
                    backend.set_mix_output(&mix).await?;
                }
                Reapply::Cell(cell) => backend.apply_cell(&cell).await?,
                Reapply::Output(mix) => backend.set_mix_output(&mix).await?,
                Reapply::Source(channel) => {
                    let available = [channel.source_node.clone()].into_iter().collect(); // clone: the backend call owns its availability set.
                    backend.set_channel_source(&channel, &available).await?;
                }
            }
            Ok(ActionOutput::default())
        }
    }
}

pub(super) async fn reconcile_pins(
    backend: &mut dyn AudioBackend,
    placements: &mut HashMap<u32, String>,
    model: &MixerModel,
    streams: Vec<AppStream>,
    invalidate: bool,
) -> Result<(), ActionError> {
    if invalidate {
        placements.clear();
    }
    let live = streams
        .iter()
        .map(|item| item.node_id)
        .collect::<BTreeSet<_>>();
    placements.retain(|node_id, _| live.contains(node_id));
    let pins = PinIndex::new(model);
    for item in streams {
        let wanted = pins.desired_stream_sink(&item.keys);
        let previous = placements.get(&item.node_id).map(String::as_str);
        if wanted.as_deref() == previous {
            continue;
        }
        match wanted {
            Some(sink) => {
                match backend.move_stream(item.node_id, &sink).await {
                    Ok(()) => {
                        placements.insert(item.node_id, sink);
                    }
                    Err(error) => {
                        // A failed move is left unrecorded so the next
                        // reconciliation retries it.
                        tracing::warn!(?error, node_id = item.node_id, "stream move failed");
                    }
                }
            }
            None if placements.contains_key(&item.node_id) => {
                match backend.release_stream(item.node_id).await {
                    Ok(()) => {
                        placements.remove(&item.node_id);
                    }
                    Err(error) => {
                        // As for a move, a failed release retains the last
                        // successful placement so a later pass can try again.
                        tracing::warn!(?error, node_id = item.node_id, "stream release failed");
                    }
                }
            }
            None => {}
        }
    }
    Ok(())
}

/// Pin matching against one model. A pin matches a stream key when
/// both, trimmed and lower-cased as whole strings, are equal. Each pin is
/// folded once per index and each key once per lookup, rather than both for
/// every pair compared. Folding whole strings with `str::to_lowercase` on
/// both sides keeps its context rules (a word-final `Σ` folds to `ς`),
/// which a per-character comparison would not.
pub(crate) struct PinIndex<'a> {
    model: &'a MixerModel,
    /// Each channel's folded pins, in model order. They are folded at the
    /// first lookup, so an index with no stream to match folds nothing.
    pins: std::cell::OnceCell<Vec<Vec<String>>>,
}

impl<'a> PinIndex<'a> {
    pub(crate) fn new(model: &'a MixerModel) -> Self {
        Self {
            model,
            pins: std::cell::OnceCell::new(),
        }
    }

    /// The channels, in model order, that have a pin matching one of `keys`.
    fn matching(
        &self,
        keys: &[String],
    ) -> impl Iterator<Item = &'a myxstream_mixer::model::Channel> {
        let pins: &[Vec<String>] = if self
            .model
            .channels
            .iter()
            .all(|channel| channel.pins.is_empty())
        {
            &[]
        } else {
            self.pins.get_or_init(|| {
                self.model
                    .channels
                    .iter()
                    .map(|channel| channel.pins.iter().map(|pin| fold_pin(pin)).collect())
                    .collect()
            })
        };
        let keys: Vec<String> = if pins.is_empty() {
            Vec::new()
        } else {
            keys.iter().map(|key| fold_pin(key)).collect()
        };
        self.model
            .channels
            .iter()
            .zip(pins)
            .filter(move |(_, pins)| pins.iter().any(|pin| keys.contains(pin)))
            .map(|(channel, _)| channel)
    }

    /// The channel that captures a stream with `keys` (the desired
    /// sink): the first channel other than `system` that pins it. The row
    /// and the desired sink both start from it, so a row never names a
    /// channel other than the one its stream is moved to.
    fn capturing_channel(&self, keys: &[String]) -> Option<&'a myxstream_mixer::model::Channel> {
        self.matching(keys).find(|channel| channel.id != "system")
    }

    /// The channel whose row publishes a stream with `keys`: the capturing
    /// channel. `None` is the one way a row says the stream plays in System,
    /// which holds no pins, so a row never names `system`.
    pub(crate) fn stream_channel(&self, keys: &[String]) -> Option<&'a str> {
        self.capturing_channel(keys)
            .map(|channel| channel.id.as_str())
    }

    /// The input sink a stream with `keys` is moved to: the capturing
    /// channel's input, else the System input when `system` exists and has a
    /// Mix Channel.
    pub(super) fn desired_stream_sink(&self, keys: &[String]) -> Option<String> {
        self.capturing_channel(keys)
            .map(|channel| channel_input_node(&channel.id))
            .or_else(|| {
                (self
                    .model
                    .channels
                    .iter()
                    .any(|channel| channel.id == "system")
                    && self
                        .model
                        .cells
                        .iter()
                        .any(|cell| cell.channel_id == "system"))
                .then(|| channel_input_node("system"))
            })
    }
}

pub(super) fn fold_pin(text: &str) -> String {
    text.trim().to_lowercase()
}

/// `sinks` without the devices the user hid: a hidden sink is absent
/// to every output decision, as if unplugged.
pub(super) fn visible_sinks(
    mut sinks: Vec<myxstream_mixer::backend::Sink>,
    state: &Snapshot,
) -> Vec<myxstream_mixer::backend::Sink> {
    sinks.retain(|sink| !state.is_hidden(&sink.name));
    sinks
}

/// `names` (sinks or sources) without the devices the user hid.
pub(super) fn visible_names(mut names: BTreeSet<String>, state: &Snapshot) -> BTreeSet<String> {
    names.retain(|name| !state.is_hidden(name));
    names
}

/// Saved output ownership that is available at startup is initial realised
/// state, not a daemon commit: `ApplyMix`
/// later in startup realises these loopbacks with revision still 0.
pub(super) fn realise_startup_outputs(model: &mut MixerModel, sink_names: &BTreeSet<String>) {
    if sink_names.is_empty() {
        return;
    }
    let mut claimed = model
        .mixes
        .iter()
        .filter_map(|mix| {
            mix.outputs.first().map(|output| output.node_name.clone()) // clone: claimed names outlive the model borrow.
        })
        .collect::<BTreeSet<_>>();
    for mix in &mut model.mixes {
        if mix.outputs.is_empty()
            && !mix.desired_output.is_empty()
            && sink_names.contains(&mix.desired_output)
            && !claimed.contains(&mix.desired_output)
        {
            let mut output = OutputTarget::new(&mix.desired_output);
            output.delay_ms = mix.desired_output_delay_ms;
            mix.outputs.push(output);
            claimed.insert(mix.desired_output.clone()); // clone: later rows consult the independent ownership set.
        }
    }
}

#[derive(Debug)]
pub(super) enum SinkDefault {
    Read,
    Known(Option<String>),
}

#[derive(Debug)]
pub(super) struct OutputReadRequest {
    pub(super) previous_default: Option<String>,
    pub(super) default: SinkDefault,
    pub(super) force_discovery: bool,
}

#[derive(Debug)]
pub(super) struct OutputRead {
    pub(super) observation: Option<OutputObservation>,
    pub(super) discovery: bool,
    pub(super) failed: bool,
}

pub(super) fn schedule_output_read(
    reads: &mut tokio::task::JoinSet<OutputRead>,
    dirty: &mut Option<OutputReadRequest>,
    reader: Arc<dyn AudioReader>,
    previous_default: Option<String>,
    default: SinkDefault,
    force_discovery: bool,
) {
    if !reads.is_empty() {
        match dirty {
            Some(request) => {
                request.default = default;
                request.force_discovery |= force_discovery;
            }
            None => {
                *dirty = Some(OutputReadRequest {
                    previous_default,
                    default,
                    force_discovery,
                });
            }
        }
        return;
    }
    reads.spawn(async move {
        let (resolved_default, mut failed) = match default {
            SinkDefault::Known(value) => (value, false),
            SinkDefault::Read => match reader.default_sink().await {
                Ok(value) => (value, false),
                Err(_) => (None, true),
            },
        };
        let discovery = force_discovery || resolved_default != previous_default;
        if !discovery {
            return OutputRead {
                observation: None,
                discovery,
                failed,
            };
        }
        let (sinks, streams, sources) =
            tokio::join!(reader.list_sinks(), reader.streams(), reader.list_sources());
        failed |= sinks.is_err() || sources.is_err();
        let sinks = sinks.unwrap_or_default();
        let known_sink_names = sinks
            .iter()
            // clone: the actor retains sink identities independently of this observation vector.
            .map(|sink| sink.name.clone())
            .collect::<BTreeSet<_>>();
        OutputRead {
            observation: Some(OutputObservation {
                previous_default,
                default: resolved_default,
                sinks,
                streams: streams.unwrap_or_default(),
                sources: sources
                    .ok()
                    .flatten()
                    .map(|sources| sources.into_iter().map(|source| source.name).collect()),
                known_sink_names,
                device_read: None,
            }),
            discovery,
            failed,
        }
    });
}

/// Canonical stream rows: de-duplicate by app, discard invalid
/// wire identities, sort by case-folded display name then app, and cap at
/// 512 before observation diffs are committed.
pub(crate) fn canonical_stream_rows(
    model: &MixerModel,
    streams: &[AppStream],
) -> (Vec<PublishedStream>, bool) {
    let mut by_app = std::collections::BTreeMap::<String, (&str, &[String])>::new();
    for item in streams {
        by_app
            .entry(item.app.clone()) // clone: canonical rows own one stable app key.
            .or_insert((&item.name, &item.keys));
    }
    let pins = PinIndex::new(model);
    let mut rows = Vec::new();
    for (app, (name, keys)) in by_app {
        let channel_id = pins.stream_channel(keys);
        if let Ok(Some(row)) = wire::observed::stream(&app, Some(name), channel_id) {
            rows.push(PublishedStream {
                app: row.app.as_str().to_owned(),
                name: row.name.as_str().to_owned(),
                channel_id: row.channel_id.map(|id| id.as_str().to_owned()),
            });
        }
    }
    sort_stream_rows(&mut rows);
    let truncated = rows.len() > 512;
    rows.truncate(512);
    (rows, truncated)
}

/// The stream row order: case-folded display name, then app. The
/// sort is stable and folds each name once rather than per comparison.
pub(super) fn sort_stream_rows(rows: &mut [PublishedStream]) {
    // clone: each sort key owns the app that breaks a tie of folded names.
    rows.sort_by_cached_key(|row| (row.name.to_lowercase(), row.app.clone()));
}

#[derive(Clone, Debug)]
pub(super) struct DeviceRead {
    /// Start order: numbered when the read starts,
    /// so [`DeviceReadOrder`] can refuse a read older than one it applied.
    pub(super) seq: u64,
    pub(super) epoch: u64,
    pub(super) complete: bool,
    pub(super) devices: Option<Vec<PublishedDevice>>,
    pub(super) inputs: Option<Vec<PublishedInput>>,
    pub(super) sinks: Option<Vec<myxstream_mixer::backend::Sink>>,
}

/// The newest device reads the actor has applied, by start order.
/// Queue position does
/// not give read order: a coalesced output pass can carry a newer read ahead
/// of a queued `ObserveDevices`, and a complete read waits for its paired
/// output pass while a later safety read is applied. Each part of a read is
/// therefore checked on its own when the actor admits it: an older part is
/// skipped, so the newest read of each part is the one applied last. The
/// order advances only when the read's edit commits.
#[derive(Debug, Default)]
pub(super) struct DeviceReadOrder {
    /// Sequence of the newest applied sink membership (a complete read).
    membership: u64,
    /// Sequence of the newest applied capture-source set.
    inputs: u64,
    /// Per sink, the sequence of the newest read that set its state.
    states: BTreeMap<String, u64>,
}

/// What an admitted device read advances in [`DeviceReadOrder`] once its
/// edit commits: nothing is recorded for a read whose
/// edit fails.
#[derive(Debug)]
pub(super) struct DeviceReadMark {
    seq: u64,
    /// The sink names of a complete read whose membership is applied.
    membership: Option<BTreeSet<String>>,
    /// Whether the read's capture-source set is applied.
    inputs: bool,
    /// The sinks whose state the read sets.
    states: Vec<String>,
}

impl DeviceReadOrder {
    /// Strip from `read` every part a newer applied read already covers, and
    /// return what the rest will advance once committed:
    /// - membership and inputs older than the applied ones are dropped;
    /// - a safety (attached-only) read older than the applied membership may
    ///   refresh a listed sink but never add one, so a sink a newer complete
    ///   read removed cannot return;
    /// - a sink whose state a newer read set keeps the cached state in
    ///   `current`.
    ///
    /// A complete read overtaken only by a newer safety read still delivers
    /// its membership.
    pub(super) fn strip(&self, read: &mut DeviceRead, current: &Snapshot) -> DeviceReadMark {
        if read.inputs.is_some() && read.seq < self.inputs {
            read.inputs = None;
        }
        if read.seq < self.membership {
            if read.complete {
                read.devices = None;
            } else if let Some(devices) = &mut read.devices {
                devices.retain(|device| {
                    current
                        .observed_devices
                        .iter()
                        .any(|cached| cached.name == device.name)
                });
            }
        }
        let mut states = Vec::new();
        if let Some(devices) = &mut read.devices {
            for device in devices.iter_mut() {
                if self
                    .states
                    .get(&device.name)
                    .is_some_and(|newest| *newest > read.seq)
                {
                    if let Some(cached) = current
                        .observed_devices
                        .iter()
                        .find(|cached| cached.name == device.name)
                    {
                        device.state = cached.state;
                    }
                } else {
                    states.push(device.name.clone()); // clone: the mark keys the order by sink name.
                }
            }
        }
        let membership = read
            .devices
            .as_ref()
            .filter(|_| read.complete)
            .map(|devices| {
                devices
                    .iter()
                    .map(|device| device.name.clone()) // clone: the mark owns the applied membership.
                    .collect()
            });
        DeviceReadMark {
            seq: read.seq,
            membership,
            inputs: read.inputs.is_some(),
            states,
        }
    }

    /// Record a committed read's [`DeviceReadMark`].
    pub(super) fn record(&mut self, mark: DeviceReadMark) {
        if mark.inputs {
            self.inputs = self.inputs.max(mark.seq);
        }
        for name in mark.states {
            let newest = self.states.entry(name).or_insert(0);
            *newest = (*newest).max(mark.seq);
        }
        if let Some(names) = mark.membership
            && mark.seq >= self.membership
        {
            self.membership = mark.seq;
            self.states.retain(|name, _| names.contains(name));
        }
    }

    /// Strip the device read `edit` carries, if any (see [`Self::strip`]).
    pub(super) fn strip_edit(&self, edit: &mut Edit, current: &Snapshot) -> Option<DeviceReadMark> {
        let read = match edit {
            Edit::ObserveDevices(read) => Some(read),
            Edit::ReconcileOutputs(observation) => observation.device_read.as_mut(),
            _ => None,
        }?;
        Some(self.strip(read, current))
    }
}

/// Start a device read numbered by `seq`, the actor's start counter.
pub(super) fn spawn_device_read(
    reads: &mut tokio::task::JoinSet<Option<DeviceRead>>,
    reader: &Arc<dyn AudioReader>,
    seq: &mut u64,
    epoch: u64,
    attached: Option<BTreeSet<String>>,
) {
    *seq = seq.saturating_add(1);
    let seq = *seq;
    let reader = Arc::clone(reader); // clone: the observation owns the read facade until every state query completes.
    reads.spawn(async move { observe_devices(reader, seq, epoch, attached).await });
}

pub(super) async fn observe_devices(
    reader: Arc<dyn AudioReader>,
    seq: u64,
    epoch: u64,
    attached: Option<BTreeSet<String>>,
) -> Option<DeviceRead> {
    const READ_WAIT: Duration = Duration::from_secs(5);
    let (sinks, sources) = tokio::join!(
        tokio::time::timeout(READ_WAIT, reader.list_sink_identities()),
        tokio::time::timeout(READ_WAIT, reader.list_sources()),
    );
    let (devices, sinks) = if let Some(sinks) = sinks.ok().and_then(Result::ok) {
        let mut reads = tokio::task::JoinSet::new();
        for sink in sinks {
            if attached
                .as_ref()
                .is_some_and(|names| !names.contains(&sink.name))
            {
                continue;
            }
            let reader = Arc::clone(&reader); // clone: each concurrent state task owns a reader handle.
            reads.spawn(async move {
                let state = tokio::time::timeout(READ_WAIT, reader.device_state(sink.id))
                    .await
                    .ok()
                    .and_then(Result::ok);
                let published = PublishedDevice {
                    id: sink.id,
                    name: sink.name.clone(), // clone: published and policy seed rows own the same observed identity.
                    description: sink.description.clone(), // clone: published and policy seed rows own the same label.
                    state,
                };
                let state = state.unwrap_or(DeviceState {
                    volume: 0.0,
                    muted: false,
                });
                let sink = myxstream_mixer::backend::Sink {
                    volume: state.volume,
                    muted: state.muted,
                    state_known: published.state.is_some(),
                    ..sink
                };
                (published, sink)
            });
        }
        let mut devices = Vec::new();
        let mut sinks = Vec::new();
        while let Some(result) = reads.join_next().await {
            if let Ok((device, sink)) = result {
                devices.push(device);
                sinks.push(sink);
            }
        }
        devices.sort_by(|left, right| left.name.cmp(&right.name));
        sinks.sort_by(|left, right| left.name.cmp(&right.name));
        (Some(devices), Some(sinks))
    } else {
        (None, None)
    };
    let inputs = if attached.is_some() {
        None
    } else {
        sources.ok().and_then(Result::ok).flatten().map(|sources| {
            let mut rows = sources
                .into_iter()
                .map(|source| PublishedInput {
                    name: source.name,
                    description: source.description,
                })
                .collect::<Vec<_>>();
            rows.sort_by(|left, right| left.name.cmp(&right.name));
            rows
        })
    };
    (devices.is_some() || inputs.is_some()).then_some(DeviceRead {
        seq,
        epoch,
        complete: attached.is_none(),
        devices,
        inputs,
        sinks,
    })
}

/// Stop every engine-owned observation/controller activity while leaving
/// placements and the backend alive for the meter-before-backend shutdown
/// boundary.
pub(super) async fn quiesce_activity(
    pin_reads: &mut tokio::task::JoinSet<Result<Vec<AppStream>, myxstream_mixer::Error>>,
    output_reads: &mut tokio::task::JoinSet<OutputRead>,
    device_reads: &mut tokio::task::JoinSet<Option<DeviceRead>>,
    ducking: &mut DuckingController,
    current: &Snapshot,
    jobs: &mpsc::Sender<BackendJob>,
) {
    let deadline = tokio::time::Instant::now() + QUIESCE_ACTIVITY_WAIT;
    stop_background_reads(pin_reads, output_reads, device_reads).await;
    let (release_reply, released) = oneshot::channel();
    if !matches!(
        tokio::time::timeout_at(deadline, jobs.send(BackendJob::ReleasePins(release_reply))).await,
        Ok(Ok(()))
    ) || tokio::time::timeout_at(deadline, released).await.is_err()
    {
        tracing::warn!("pinned stream release timed out during stop");
    }
    // The stop order requires pin release before controller dry
    // writes.
    // A failed/timed-out release is logged, and shutdown still progresses.
    for key in ducking.stop() {
        let Some(cell) = current
            .model
            .cells
            .iter()
            .find(|cell| cell.channel_id == key.0 && cell.mix_id == key.1)
        else {
            continue;
        };
        let (dry_reply, dry_done) = oneshot::channel();
        let dry_job = BackendJob::Action {
            action: BackendAction::SetDuckingGain {
                cell: cell.clone(), // clone: shutdown owns stable route metadata.
                reduction_db: 0.0,
            },
            direct: Some(dry_reply),
        };
        if !matches!(
            tokio::time::timeout_at(deadline, jobs.send(dry_job)).await,
            Ok(Ok(()))
        ) {
            tracing::warn!(?key, "ducking dry write queue timed out during stop");
            break;
        }
        if !matches!(
            tokio::time::timeout_at(deadline, dry_done).await,
            Ok(Ok(Ok(_)))
        ) {
            tracing::warn!(?key, "ducking dry write failed during stop");
            break;
        }
    }
}

pub(super) async fn stop_background_reads(
    pin_reads: &mut tokio::task::JoinSet<Result<Vec<AppStream>, myxstream_mixer::Error>>,
    output_reads: &mut tokio::task::JoinSet<OutputRead>,
    device_reads: &mut tokio::task::JoinSet<Option<DeviceRead>>,
) {
    pin_reads.abort_all();
    while pin_reads.join_next().await.is_some() {}
    output_reads.abort_all();
    while output_reads.join_next().await.is_some() {}
    device_reads.abort_all();
    while device_reads.join_next().await.is_some() {}
}

pub(super) fn startup_error(error: ActionError) -> myxstream_mixer::Error {
    match error {
        ActionError::Backend(error) => error,
        other => myxstream_mixer::Error::Backend(format!("startup action failed: {other:?}")),
    }
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::spawn_with_persistence;
