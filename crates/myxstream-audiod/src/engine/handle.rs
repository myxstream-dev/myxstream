//! The engine supervisor and request handle API.

use super::{
    ActorMessage, AlignmentObservation, Arc, AudioError, AudioReader, BTreeSet, BackendAction,
    BackendEventSink, BackendJob, BackendOperation, Command, CommitResult, CommitSink,
    ConnectionId, ControlTarget, DeviceObservation, DeviceRead, DuckingInput, Duration,
    ENGINE_STOP_WAIT, Edit, Engine, Handle, HashMap, HistoryDirection, Instant, LifecycleEvent,
    LoudnessInput, LoudnessSample, METER_INPUT_CELL_BOUND, Persistence, Plan, Reply, ResolvedSink,
    RestoreObservation, RuntimeEvent, STOP_DISPATCH_WAIT, Snapshot, SourceObservation,
    StartupCommand, aligned_delay, channel, control, device, ducking, effect, fmt, mix,
    mute_unavailable, observe_devices, oneshot, profile, resolve_named_sink, route, settings,
    stream, volume_unavailable, watch, wire,
};

impl Engine {
    pub(crate) fn handle(&self) -> Handle {
        self.handle.clone() // clone: RPC and lifecycle share the actor front door.
    }

    pub(crate) fn core_lost_reason(&self) -> Option<String> {
        self.core_lost_event.borrow().clone() // clone: lifecycle owns the terminal reason after releasing the watch borrow.
    }

    /// One lifecycle-owned event stream, so the serve loop can observe the
    /// terminal core-loss latch and meter resets without split mutable
    /// borrows of the engine owner.
    pub(crate) async fn next_runtime_event(&mut self) -> Option<RuntimeEvent> {
        loop {
            let latched = self.core_lost_event.borrow().clone(); // clone: lifecycle owns the terminal reason after releasing the watch borrow.
            if !self.core_lost_seen
                && let Some(reason) = latched
            {
                self.core_lost_seen = true;
                return Some(RuntimeEvent::Lifecycle(LifecycleEvent::CoreLost { reason }));
            }
            tokio::select! {
                changed = self.core_lost_event.changed() => {
                    if changed.is_err() && self.meter_commands.is_closed() {
                        return None;
                    }
                }
                command = self.meter_commands.recv() => {
                    if let Some(command) = command {
                        return Some(RuntimeEvent::Meter(command));
                    }
                    return None;
                }
            }
        }
    }

    /// The backend-event sink shared by the control and meter `PipeWire`
    /// contexts. A meter-core loss therefore reaches the same terminal
    /// `CoreLost` latch as a control-core loss.
    pub(crate) fn event_sink(&self) -> Arc<dyn BackendEventSink> {
        Arc::clone(&self.event_sink) // clone: the meter plane shares the engine's terminal event sink.
    }

    /// Waits for the engine-owned backend start that follows event-sink
    /// attachment. Lifecycle calls this before accepting IPC clients.
    pub(crate) async fn wait_started(&mut self) -> Result<Option<String>, myxstream_mixer::Error> {
        if let Some(ready) = self.actor_ready.take() {
            let _ready = ready.await;
        }
        if let Some(start) = self.backend_start.take() {
            start.send(()).map_err(|()| {
                myxstream_mixer::Error::Backend(String::from("backend worker stopped before start"))
            })?;
        }
        let Some(started) = self.started.take() else {
            return Err(myxstream_mixer::Error::Backend(String::from(
                "backend start result already observed",
            )));
        };
        started.await.unwrap_or_else(|_| {
            Err(myxstream_mixer::Error::Backend(String::from(
                "backend worker stopped during start",
            )))
        })
    }

    /// Stop and flush the armed persistence worker after the
    /// IPC drain, before any graph/controller teardown.
    pub(crate) async fn flush_persistence(&self) {
        let (reply, done) = oneshot::channel();
        if self
            .handle
            .commands
            .send(ActorMessage::FlushPersistence(reply))
            .await
            .is_ok()
        {
            let _observed = done.await;
        }
    }

    /// Stop background readers and policy timers before the final save, so
    /// no device/stream observation can publish after that save.
    pub(crate) async fn freeze_background(&self) {
        let (reply, done) = oneshot::channel();
        if self
            .handle
            .commands
            .send(ActorMessage::FreezeBackground(reply))
            .await
            .is_ok()
        {
            let _observed = done.await;
        }
    }

    /// Stop engine reads/timers and return ducking to 0 dB.
    /// The meter plane is stopped by lifecycle after this acknowledgement;
    /// backend pins and hosts remain intact until [`Engine::stop`].
    pub(crate) async fn quiesce(&self) {
        let (reply, done) = oneshot::channel();
        if self
            .handle
            .commands
            .send(ActorMessage::Quiesce(reply))
            .await
            .is_ok()
        {
            let _observed = done.await;
        }
    }

    /// Drains prior FIFO mutations, tears the backend down, flushes armed
    /// stores, and observes both named tasks.
    pub(crate) async fn stop(mut self) {
        drop(self.backend_start.take());
        self.flush_persistence().await;
        self.quiesce().await;
        let deadline = tokio::time::Instant::now() + ENGINE_STOP_WAIT;
        let _torn_down = self.finish_stop(deadline).await;
    }

    /// Finish teardown by the lifecycle's one signal-relative deadline.
    pub(crate) async fn stop_after_quiesce_until(mut self, deadline: tokio::time::Instant) -> bool {
        drop(self.backend_start.take());
        self.finish_stop(deadline).await
    }

    async fn finish_stop(self, deadline: tokio::time::Instant) -> bool {
        let Engine {
            handle,
            mut actor_task,
            mut backend_task,
            backend_jobs,
            ..
        } = self;
        let deadline = deadline.min(tokio::time::Instant::now() + ENGINE_STOP_WAIT);
        let dispatch_deadline = deadline.min(tokio::time::Instant::now() + STOP_DISPATCH_WAIT);
        let (accepted, actor_accepted) = oneshot::channel();
        let (reply, stopped) = oneshot::channel();
        let sent = tokio::time::timeout_at(
            dispatch_deadline,
            handle.commands.send(ActorMessage::Stop { accepted, reply }),
        )
        .await;
        let actor_owns_stop = if matches!(sent, Ok(Ok(()))) {
            matches!(
                tokio::time::timeout_at(dispatch_deadline, actor_accepted).await,
                Ok(Ok(()))
            )
        } else {
            tracing::warn!("mixer actor stop request timed out");
            false
        };
        let graph_torn_down = if actor_owns_stop {
            match tokio::time::timeout_at(deadline, stopped).await {
                Ok(Ok(torn_down)) => torn_down,
                Ok(Err(_)) => false,
                Err(_) => {
                    tracing::warn!("mixer actor stop acknowledgement timed out");
                    false
                }
            }
        } else {
            tracing::warn!("mixer actor did not dispatch backend teardown; forcing it");
            actor_task.abort();
            let (reply, stopped) = oneshot::channel();
            if matches!(
                tokio::time::timeout_at(deadline, backend_jobs.send(BackendJob::Stop(reply))).await,
                Ok(Ok(()))
            ) {
                match tokio::time::timeout_at(deadline, stopped).await {
                    Ok(Ok(torn_down)) => torn_down,
                    Ok(Err(_)) => false,
                    Err(_) => {
                        tracing::warn!("forced backend teardown acknowledgement timed out");
                        false
                    }
                }
            } else {
                tracing::warn!("forced backend teardown request timed out");
                false
            }
        };
        if tokio::time::timeout_at(deadline, &mut actor_task)
            .await
            .is_err()
        {
            tracing::warn!("mixer actor task stop timed out");
            actor_task.abort();
            let _aborted = actor_task.await;
        }
        let backend_stopped = if tokio::time::timeout_at(deadline, &mut backend_task)
            .await
            .is_err()
        {
            tracing::warn!("mixer backend task stop timed out");
            backend_task.abort();
            let _aborted = backend_task.await;
            false
        } else {
            true
        };
        graph_torn_down && backend_stopped
    }
}

impl fmt::Debug for Handle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MixerEngineHandle")
            .finish_non_exhaustive()
    }
}

impl Handle {
    pub(crate) fn install_commit_sink(&self, sink: Arc<dyn CommitSink>) {
        self.commit_sink.send_replace(Some(sink));
    }

    pub(crate) fn install_persistence(&self, persistence: Persistence) {
        self.persistence.send_replace(Some(persistence));
    }

    pub(crate) fn persistence(&self) -> Option<Persistence> {
        self.persistence.borrow().clone() // clone: an RPC snapshot owns stable status rows after releasing the watch borrow.
    }

    /// The realtime path of the managed children.
    pub(crate) fn realtime(&self) -> myxstream_mixer::backend::RealtimePath {
        self.realtime
    }

    pub(crate) fn metrics(&self) -> crate::diagnostics::EngineMetrics {
        self.metrics.clone() // clone: diagnostics reads the shared counters without owning the engine handle.
    }

    pub(crate) fn mark_ready(&self) {
        self.metrics.ready();
    }

    pub(crate) fn device_demand(&self, connection: ConnectionId, watching: bool) {
        self.device_demand.send_modify(|connections| {
            if watching {
                connections.insert(connection);
            } else {
                connections.remove(&connection);
            }
        });
    }

    pub(crate) fn install_device_keys(&self, actions: crate::device_keys::ActionHandle) {
        self.device_keys.send_replace(Some(actions));
    }

    pub(crate) async fn device_key_action(
        &self,
        params: device::KeyActionParams,
    ) -> Result<crate::device_keys::ActionOutcome, AudioError> {
        let name = params.device.as_str().to_owned();
        // clone: the async request owns the actor handle after releasing the watch borrow.
        let Some(actions) = self.device_keys.borrow().clone() else {
            return Err(AudioError::NoSuchOutputDevice { name });
        };
        actions
            .apply(name.clone(), params.action) // clone: both the actor request and refusal error own the requested compositor name.
            .await
            .map_err(|error| {
                tracing::warn!(device = name, %error, "device-key action was refused");
                match error {
                    crate::device_keys::ActionError::Unavailable(_) => {
                        AudioError::NoSuchOutputDevice { name }
                    }
                    crate::device_keys::ActionError::Apply(_) => {
                        AudioError::Internal("device-key action failed")
                    }
                }
            })
    }

    /// Current committed state. This remains available during a long write.
    pub(crate) fn snapshot(&self) -> Arc<Snapshot> {
        self.state.borrow().clone() // clone: readers own an immutable snapshot after releasing the watch borrow.
    }

    pub(crate) fn reader(&self) -> Arc<dyn AudioReader> {
        Arc::clone(&self.reader) // clone: reads share the backend's thread-safe read facet.
    }

    pub(crate) fn state_receiver(&self) -> watch::Receiver<Arc<Snapshot>> {
        self.state.clone() // clone: meter publication observes state without retaining the engine handle.
    }

    /// Completes once the engine actor has ended. The actor owns both the
    /// command receiver and the state sender, so they drop together with
    /// its task, whether it stops or is aborted.
    pub(crate) async fn closed(&self) {
        self.commands.closed().await;
    }

    pub(crate) fn ducking_reduction(&self, channel_id: &str, mix_id: &str) -> f64 {
        // A scan of at most 64 cells finds the key without building one.
        self.ducking_levels
            .borrow()
            .iter()
            .find(|((channel, mix), _)| channel == channel_id && mix == mix_id)
            .map_or(0.0, |(_, reduction)| *reduction)
    }

    pub(crate) fn loudness_gain(&self, mix_id: &str) -> f64 {
        self.loudness_gains
            .borrow()
            .get(mix_id)
            .copied()
            .unwrap_or(0.0)
    }

    async fn startup(&self, command: StartupCommand) -> Result<(), myxstream_mixer::Error> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(ActorMessage::Startup { command, reply })
            .await
            .map_err(|_| {
                myxstream_mixer::Error::Backend(String::from("the mixer engine stopped"))
            })?;
        answer.await.unwrap_or_else(|_| {
            Err(myxstream_mixer::Error::Backend(String::from(
                "the mixer engine stopped during startup",
            )))
        })
    }

    /// Failure is logged by lifecycle and is non-fatal.
    pub(crate) async fn set_startup_pause_policy(
        &self,
        enabled: bool,
    ) -> Result<(), myxstream_mixer::Error> {
        self.startup(StartupCommand::Backend(Box::new(
            BackendAction::PausePolicy(enabled),
        )))
        .await
    }

    /// Run one independently guarded backend operation at a
    /// time. Lifecycle deliberately calls this once per channel, mix, cell
    /// and physical source so a signal/failure is observed at each boundary.
    pub(crate) async fn realise(
        &self,
        operation: BackendOperation,
    ) -> Result<(), myxstream_mixer::Error> {
        self.startup(StartupCommand::Backend(Box::new(BackendAction::Plan(
            Plan {
                operations: vec![operation],
            },
        ))))
        .await
    }

    /// Reconcile the complete cell set after individually guarded cells.
    pub(crate) async fn reconcile_cells_startup(&self) -> Result<(), myxstream_mixer::Error> {
        let operation = BackendOperation::reconcile_cells(&self.snapshot().model.cells);
        self.realise(operation).await
    }

    /// Seed the class-R device views before IPC can accept a client. Failed
    /// state reads deliberately remain unknown rather than borrowing the
    /// compatibility values carried by sink discovery.
    pub(crate) async fn seed_devices(
        &self,
        captured_default: Option<String>,
        first_launch: bool,
    ) -> Result<(), myxstream_mixer::Error> {
        let read = observe_devices(Arc::clone(&self.reader), 0, 0, None) // clone: the bounded startup read owns a reader handle.
            .await
            .unwrap_or(DeviceRead {
                seq: 0,
                epoch: 0,
                complete: true,
                devices: None,
                inputs: None,
                sinks: None,
            });
        self.startup(StartupCommand::SeedDevices {
            read,
            captured_default,
            first_launch,
        })
        .await
    }

    /// Enable controller clocks after profile repair.
    pub(crate) async fn start_controllers(&self) -> Result<(), myxstream_mixer::Error> {
        self.startup(StartupCommand::StartControllers).await
    }

    /// Enable periodic output-policy discovery.
    pub(crate) async fn start_output_policy(&self) -> Result<(), myxstream_mixer::Error> {
        self.startup(StartupCommand::StartOutputPolicy).await
    }

    /// Read the already-running streams only after the graph
    /// exists, then serialize the initial pin/row reconcile through the
    /// engine without committing a revision before listen. This prevents
    /// startup ghost rows while keeping the initial observation in revision
    /// 0.
    pub(crate) async fn observe_streams(&self) -> Result<(), AudioError> {
        let streams = match self.reader.streams().await {
            Ok(streams) => streams,
            Err(error) => {
                tracing::warn!(%error, "startup stream read failed; pinning is disabled");
                return Ok(());
            }
        };
        self.startup(StartupCommand::SeedStreams(streams))
            .await
            .map_err(|_| AudioError::Internal("startup stream pin reconciliation failed"))?;
        let (reply, scheduled) = oneshot::channel();
        self.commands
            .send(ActorMessage::SchedulePinFollowup(reply))
            .await
            .map_err(|_| AudioError::Internal("mixer actor stopped"))?;
        scheduled
            .await
            .map_err(|_| AudioError::Internal("mixer actor stopped"))?;
        Ok(())
    }

    fn monotonic_seconds(&self, at: Instant) -> f64 {
        at.saturating_duration_since(self.started_at).as_secs_f64()
    }

    /// Feed the latest merged input meter value to the ducking controller.
    pub(crate) fn ingest_ducking_level(
        &self,
        channel_id: String,
        rms_dbfs: f64,
        muted: bool,
        at: Instant,
    ) {
        let state = self.snapshot();
        let known = |id: &str| state.model.channels.iter().any(|channel| channel.id == id);
        if !known(&channel_id) {
            return;
        }
        self.meter_inputs.send_modify(|inputs| {
            inputs.ducking.retain(|id, _| known(id));
            inputs.ducking.insert(
                channel_id,
                DuckingInput {
                    rms_dbfs,
                    muted,
                    at: self.monotonic_seconds(at),
                },
            );
            debug_assert!(inputs.ducking.len() + inputs.loudness.len() <= METER_INPUT_CELL_BOUND);
        });
    }

    /// Feed the latest merged EBU R128 reading to the loudness controller.
    pub(crate) fn ingest_loudness(&self, mix_id: String, reading: LoudnessSample, at: Instant) {
        let state = self.snapshot();
        let known = |id: &str| state.model.mixes.iter().any(|mix| mix.id == id);
        if !known(&mix_id) {
            return;
        }
        self.meter_inputs.send_modify(|inputs| {
            inputs.loudness.retain(|id, _| known(id));
            inputs.loudness.insert(
                mix_id,
                LoudnessInput {
                    reading,
                    at: self.monotonic_seconds(at),
                },
            );
            debug_assert!(inputs.ducking.len() + inputs.loudness.len() <= METER_INPUT_CELL_BOUND);
        });
    }

    pub(crate) async fn reset_loudness(&self, mix_id: &str) -> Result<(), AudioError> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(ActorMessage::ResetLoudness {
                mix_id: mix_id.to_owned(),
                reply,
            })
            .await
            .map_err(|_| AudioError::Internal("the mixer engine stopped"))?;
        result
            .await
            .map_err(|_| AudioError::Internal("the mixer engine stopped"))?
    }

    pub(super) async fn request(&self, edit: Edit) -> Result<CommitResult, AudioError> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(ActorMessage::Request(Command {
                edit,
                reply: Some(Reply::one(reply)),
            }))
            .await
            .map_err(|_| AudioError::Internal("the mixer engine stopped"))?;
        answer
            .await
            .map_err(|_| AudioError::Internal("the mixer engine stopped"))?
    }

    pub(crate) async fn add_channel(
        &self,
        params: channel::AddParams,
    ) -> Result<CommitResult, AudioError> {
        let streams = self.reader.streams().await.unwrap_or_default();
        self.request(Edit::AddChannel(params, streams)).await
    }

    pub(crate) async fn update_channel(
        &self,
        params: channel::UpdateParams,
    ) -> Result<CommitResult, AudioError> {
        let sources = if params.source_node.is_some() {
            match self.reader.list_sources().await {
                Ok(Some(sources)) => SourceObservation::Names(
                    sources.into_iter().map(|source| source.name).collect(),
                ),
                Ok(None) | Err(_) => SourceObservation::Unavailable,
            }
        } else {
            SourceObservation::NotRequested
        };
        let streams = self.reader.streams().await.unwrap_or_default();
        self.request(Edit::UpdateChannel(params, sources, streams))
            .await
    }

    pub(crate) async fn remove_channel(
        &self,
        params: channel::RemoveParams,
    ) -> Result<CommitResult, AudioError> {
        let streams = self.reader.streams().await.unwrap_or_default();
        self.request(Edit::RemoveChannel(params, streams)).await
    }

    pub(crate) async fn create_mix(
        &self,
        params: mix::CreateParams,
    ) -> Result<CommitResult, AudioError> {
        self.request(Edit::CreateMix(params)).await
    }

    pub(crate) async fn update_mix(
        &self,
        params: mix::UpdateParams,
    ) -> Result<CommitResult, AudioError> {
        self.request(Edit::UpdateMix(params)).await
    }

    pub(crate) async fn remove_mix(
        &self,
        params: channel::RemoveParams,
    ) -> Result<CommitResult, AudioError> {
        self.request(Edit::RemoveMix(params)).await
    }

    pub(crate) async fn set_output(
        &self,
        params: mix::SetOutputParams,
    ) -> Result<CommitResult, AudioError> {
        let baseline_devices = self.snapshot().observed_devices.clone(); // clone: discovery retains the cache image from before its backend read.
        let sinks = self.reader.list_sinks().await.unwrap_or_default();
        let streams = self.reader.streams().await.unwrap_or_default();
        self.request(Edit::SetOutput(params, sinks, streams, baseline_devices))
            .await
    }

    pub(crate) async fn set_output_delay(
        &self,
        params: mix::SetOutputDelayParams,
    ) -> Result<CommitResult, AudioError> {
        self.request(Edit::SetOutputDelay(params)).await
    }

    pub(crate) async fn set_output_volume(
        &self,
        params: mix::SetOutputVolumeParams,
    ) -> Result<CommitResult, AudioError> {
        let mix_id = params.mix_id.as_str();
        let sink = self
            .attached_sink(mix_id, volume_unavailable)
            .await?
            .ok_or_else(|| AudioError::NoPhysicalOutput {
                mix_id: mix_id.to_owned(),
            })?;
        self.request(Edit::SetOutputVolume(params, sink)).await
    }

    pub(crate) async fn set_output_muted(
        &self,
        params: mix::SetOutputMutedParams,
    ) -> Result<CommitResult, AudioError> {
        let sink = self
            .attached_sink(params.mix_id.as_str(), mute_unavailable)
            .await?;
        self.request(Edit::SetOutputMuted(params, sink)).await
    }

    /// The live sink of an Output Channel's physical output, resolved from
    /// one snapshot taken before the backend reads: `NoSuchMix` when the
    /// mix is absent, `None` when it has no physical output (each caller
    /// applies its own empty-output policy), and the caller's `unavailable`
    /// refusal when the output is not a live sink.
    async fn attached_sink(
        &self,
        mix_id: &str,
        unavailable: fn(&str) -> AudioError,
    ) -> Result<Option<ResolvedSink>, AudioError> {
        let state = self.snapshot();
        let mix = state
            .model
            .mixes
            .iter()
            .find(|mix| mix.id == mix_id)
            .ok_or_else(|| AudioError::NoSuchMix {
                id: mix_id.to_owned(),
            })?;
        let Some(output) = mix.outputs.first() else {
            return Ok(None);
        };
        resolve_named_sink(&*self.reader, &output.node_name)
            .await
            .map(Some)
            .map_err(|_| unavailable(mix_id))
    }

    pub(crate) async fn set_limiter(
        &self,
        params: mix::SetLimiterParams,
    ) -> Result<CommitResult, AudioError> {
        self.request(Edit::SetLimiter(params)).await
    }

    pub(crate) async fn set_loudness(
        &self,
        params: mix::SetLoudnessParams,
    ) -> Result<CommitResult, AudioError> {
        self.request(Edit::SetLoudness(params)).await
    }

    pub(crate) async fn align_outputs(&self) -> Result<CommitResult, AudioError> {
        let state = self.snapshot();
        let names: BTreeSet<String> = state
            .model
            .mixes
            .iter()
            .filter_map(|mix| mix.outputs.first().map(|output| output.node_name.clone())) // clone: the latency request owns sink names across await.
            .collect();
        if names.len() < 2 {
            return Err(AudioError::AlignNeedsTwoOutputs);
        }
        let reports = self
            .reader
            .reported_sink_latencies(&names)
            .await
            .unwrap_or_default();
        let missing: Vec<String> = names
            .iter()
            .filter(|name| {
                !reports.iter().any(|report| {
                    report.node_name == name.as_str()
                        && wire::observed::latency_report(report.minimum_ms, report.maximum_ms)
                            .is_some()
                })
            })
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Err(AudioError::LatencyUnreported { names: missing });
        }
        let maximum = reports
            .iter()
            .filter(|report| names.contains(&report.node_name))
            .map(|report| report.minimum_ms)
            .fold(0.0_f64, f64::max);
        let mut delays = Vec::new();
        let mut bindings = HashMap::new();
        for mix in &state.model.mixes {
            let Some(output) = mix.outputs.first() else {
                continue;
            };
            let Some(report) = reports
                .iter()
                .find(|report| report.node_name == output.node_name)
            else {
                continue;
            };
            let Some(delay) = aligned_delay(maximum - report.minimum_ms) else {
                return Err(AudioError::LatencyOutOfRange);
            };
            delays.push((mix.id.clone(), delay)); // clone: the alignment candidate owns stable mix keys.
            bindings.insert(mix.id.clone(), output.node_name.clone()); // clone: admission validates the exact pre-slot binding.
        }
        self.request(Edit::AlignOutputs(AlignmentObservation {
            delays,
            reports,
            bindings,
        }))
        .await
    }

    pub(crate) async fn set_route(
        &self,
        params: route::SetParams,
    ) -> Result<CommitResult, AudioError> {
        self.request(Edit::SetRoute(params)).await
    }

    pub(crate) async fn clear_route(
        &self,
        params: route::RouteKeyParams,
    ) -> Result<CommitResult, AudioError> {
        self.request(Edit::ClearRoute(params)).await
    }

    pub(crate) async fn set_ducking(
        &self,
        params: ducking::SetParams,
    ) -> Result<CommitResult, AudioError> {
        self.request(Edit::SetDucking(params)).await
    }

    pub(crate) async fn clear_ducking(
        &self,
        params: route::RouteKeyParams,
    ) -> Result<CommitResult, AudioError> {
        self.request(Edit::ClearDucking(params)).await
    }

    pub(crate) async fn set_effect_chain(
        &self,
        params: effect::SetChainParams,
    ) -> Result<CommitResult, AudioError> {
        let streams = self.reader.streams().await.unwrap_or_default();
        self.request(Edit::SetEffectChain(params, streams)).await
    }

    pub(crate) async fn reorder_effects(
        &self,
        params: effect::ReorderParams,
    ) -> Result<CommitResult, AudioError> {
        let streams = self.reader.streams().await.unwrap_or_default();
        self.request(Edit::ReorderEffects(params, streams)).await
    }

    pub(crate) async fn undo_effects(
        &self,
        params: effect::HistoryParams,
    ) -> Result<CommitResult, AudioError> {
        let streams = self.reader.streams().await.unwrap_or_default();
        self.request(Edit::TravelEffects(params, HistoryDirection::Undo, streams))
            .await
    }

    pub(crate) async fn redo_effects(
        &self,
        params: effect::HistoryParams,
    ) -> Result<CommitResult, AudioError> {
        let streams = self.reader.streams().await.unwrap_or_default();
        self.request(Edit::TravelEffects(params, HistoryDirection::Redo, streams))
            .await
    }

    pub(crate) async fn save_profile(
        &self,
        params: profile::NameParams,
        timestamp: String,
    ) -> Result<CommitResult, AudioError> {
        self.request(Edit::SaveProfile(params, timestamp)).await
    }

    pub(crate) async fn load_profile(
        &self,
        params: profile::IdParams,
    ) -> Result<CommitResult, AudioError> {
        let mut sinks = self.reader.list_sinks().await.unwrap_or_default();
        if sinks.is_empty() {
            sinks.clone_from(&self.last_sinks.borrow()); // clone: restore retains the actor's last authoritative discovery.
        }
        let sources = self
            .reader
            .list_sources()
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
            .into_iter()
            .map(|source| source.name)
            .collect();
        let streams = self.reader.streams().await.unwrap_or_default();
        self.request(Edit::LoadProfile(params, sinks, sources, streams))
            .await
    }

    pub(crate) async fn rename_profile(
        &self,
        params: profile::NameParams,
    ) -> Result<CommitResult, AudioError> {
        self.request(Edit::RenameProfile(params)).await
    }

    pub(crate) async fn remove_profile(
        &self,
        params: channel::RemoveParams,
    ) -> Result<CommitResult, AudioError> {
        let mut sinks = self.reader.list_sinks().await.unwrap_or_default();
        if sinks.is_empty() {
            sinks.clone_from(&self.last_sinks.borrow()); // clone: the last authoritative discovery is used.
        }
        let streams = self.reader.streams().await.unwrap_or_default();
        self.request(Edit::RemoveProfile(params, sinks, streams))
            .await
    }

    pub(crate) async fn assign_stream(
        &self,
        params: stream::AssignParams,
    ) -> Result<CommitResult, AudioError> {
        let streams = self.reader.streams().await.unwrap_or_default();
        self.request(Edit::AssignStream(params, streams)).await
    }

    pub(crate) async fn update_settings(
        &self,
        params: settings::UpdateParams,
    ) -> Result<CommitResult, AudioError> {
        self.request(Edit::UpdateSettings(params)).await
    }

    /// Apply one paired USB audio device's compositor volume-key step to its
    /// physical
    /// sink, independent of Output Channel ownership.
    pub(crate) async fn device_key_step(
        &self,
        sink_name: &str,
        delta: f64,
    ) -> Result<DeviceObservation, AudioError> {
        let sink = resolve_named_sink(&*self.reader, sink_name).await?;
        self.request(Edit::DeviceKeyStep(sink, delta))
            .await?
            .device
            .ok_or(AudioError::Internal("device-key step has no observation"))
    }

    /// Toggle one paired USB audio device's sink mute.
    pub(crate) async fn device_key_toggle_mute(
        &self,
        sink_name: &str,
    ) -> Result<DeviceObservation, AudioError> {
        let sink = resolve_named_sink(&*self.reader, sink_name).await?;
        self.request(Edit::DeviceKeyToggleMute(sink))
            .await?
            .device
            .ok_or(AudioError::Internal("device-key mute has no observation"))
    }

    pub(crate) async fn control_adjust(
        &self,
        params: control::AdjustParams,
    ) -> Result<CommitResult, AudioError> {
        if params.require_physical.is_some()
            && !matches!(params.target.0, ControlTarget::Output { .. })
        {
            return Err(AudioError::RequirePhysicalNeedsOutput);
        }
        let sink = if let ControlTarget::Output { mix_id } = &params.target.0 {
            let sink = self
                .attached_sink(mix_id.as_str(), volume_unavailable)
                .await?;
            if sink.is_none() && wire::request::require_physical(&params) {
                return Err(AudioError::NoPhysicalOutput {
                    mix_id: mix_id.as_str().to_owned(),
                });
            }
            sink
        } else {
            None
        };
        let delta = params.delta.get();
        self.request(Edit::ControlAdjust {
            params,
            sink,
            deltas: vec![delta],
        })
        .await
    }

    pub(crate) async fn control_set_volume(
        &self,
        params: control::SetVolumeParams,
    ) -> Result<CommitResult, AudioError> {
        let sink = if let ControlTarget::Output { mix_id } = &params.target.0 {
            self.attached_sink(mix_id.as_str(), volume_unavailable)
                .await?
        } else {
            None
        };
        self.request(Edit::ControlSetVolume { params, sink }).await
    }

    pub(crate) async fn control_set_mute(
        &self,
        params: control::SetMuteParams,
    ) -> Result<CommitResult, AudioError> {
        let sink = if let ControlTarget::Output { mix_id } = &params.target.0 {
            self.attached_sink(mix_id.as_str(), mute_unavailable)
                .await?
        } else {
            None
        };
        self.request(Edit::ControlMute {
            target: params.target.0,
            muted: Some(params.muted),
            sink,
        })
        .await
    }

    pub(crate) async fn control_toggle_mute(
        &self,
        params: control::TargetParams,
    ) -> Result<CommitResult, AudioError> {
        let sink = if let ControlTarget::Output { mix_id } = &params.target.0 {
            self.attached_sink(mix_id.as_str(), mute_unavailable)
                .await?
        } else {
            None
        };
        self.request(Edit::ControlMute {
            target: params.target.0,
            muted: None,
            sink,
        })
        .await
    }

    pub(crate) async fn control_toggle_route(
        &self,
        params: control::ToggleRouteParams,
    ) -> Result<CommitResult, AudioError> {
        self.request(Edit::ControlToggleRoute(params)).await
    }

    pub(crate) async fn restore_backup(
        &self,
        store: myxstream_ipc::dto::audio::model::AudioStore,
    ) -> Result<CommitResult, AudioError> {
        let restore = self
            .restore
            .clone() // clone: the serialised backend job owns the persistence front door.
            .ok_or_else(|| AudioError::BackupNotPublished {
                store: wire::state::store(store),
            })?;
        let mut sinks = self.reader.list_sinks().await.unwrap_or_default();
        if sinks.is_empty() {
            sinks.clone_from(&self.last_sinks.borrow()); // clone: restore and profile.load share the latest authoritative discovery.
        }
        let sources = self
            .reader
            .list_sources()
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
            .into_iter()
            .map(|source| source.name)
            .collect();
        let streams = self.reader.streams().await.unwrap_or_default();
        self.request(Edit::RestoreBackup(
            store,
            restore,
            RestoreObservation {
                sinks,
                sources,
                streams,
            },
        ))
        .await
    }

    pub(crate) async fn play_test_click(&self, mix_id: &str) -> Result<String, AudioError> {
        let state = self.snapshot();
        let mix = state
            .model
            .mixes
            .iter()
            .find(|item| item.id == mix_id)
            .ok_or_else(|| AudioError::NoSuchMix {
                id: mix_id.to_owned(),
            })?;
        let device = wire::observed::test_click_device(mix)?;
        let name = device.as_str().to_owned();
        let available = self
            .reader
            .list_sinks()
            .await
            .unwrap_or_default()
            .into_iter()
            .any(|sink| sink.name == name);
        if !available {
            return Err(AudioError::SelectedOutputUnavailable {
                mix_id: mix_id.to_owned(),
                name,
            });
        }
        match tokio::time::timeout(
            Duration::from_secs(2),
            self.reader.play_output_test_click(device.as_str()),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return Err(AudioError::TestClickUnreachable),
            Err(_) => return Err(AudioError::TestClickTimedOut),
        }
        Ok(device.as_str().to_owned())
    }
}

#[cfg(test)]
mod impl_tests;
