//! The mutation actor loop, clock, and commit publication helpers.

use super::{
    ActionError, ActorMessage, Arc, AtomicBool, AudioError, AudioReader, BTreeMap, BTreeSet,
    BackendAction, BackendDone, BackendEvent, BackendJob, CellKey, Command, CommitSink,
    ConnectionId, DEVICE_SAFETY_POLL, DeviceRead, DeviceReadMark, DeviceReadOrder,
    DuckingController, Duration, Edit, EntityKey, HOST_REAPPLY_DELAY, HashMap, Instant,
    LoudnessController, MeterCommand, MeterInputs, MetricKind, MixerModel, Ordering, OutputRead,
    OutputReadRequest, OutputTarget, Pending, Persistence, Prepared, ProfilesDocument, Reply,
    STOP_DISPATCH_WAIT, SinkDefault, Snapshot, StartupCommand, StereoGain, VecDeque,
    canonical_stream_rows, commit_pending, engine_seconds, enqueue, finish_job, is_controller_edit,
    mpsc, oneshot, persist, pop_controller, pop_next, prepare, quiesce_activity,
    realise_startup_outputs, record_host_exit, schedule_output_read, spawn_device_read,
    startup_error, stop_background_reads, watch, wire,
};

/// The period of the actor's clock.
pub(super) const ACTOR_TICK: Duration = Duration::from_millis(50);

/// How far below an instant computed from engine seconds the clock wakes:
/// more than the rounding of an `f64` sum and of its conversion to a
/// `Duration`, so the wake is never after the first instant at which
/// [`engine_seconds`] reaches the value.
pub(super) const ENGINE_SECONDS_SLACK: Duration = Duration::from_micros(1);

/// Where the unarmed clock's timer is parked, so that its last
/// registration cannot wake the actor.
pub(super) const UNARMED_PARK: Duration = Duration::from_hours(24);

/// The actor's 50 ms clock: due host re-applies (`HOST_REAPPLY_DELAY`),
/// the once-a-second output-policy pass, the ducking step, the
/// once-a-second loudness step and the controller telemetry cells. It is armed only for the grid points where
/// its branch has work, on the grid `origin + k × 50 ms` of a clock that
/// ticks on every point. Given the instants at which work becomes due, it
/// takes, skips and owes the same grid points as that always-running
/// interval would if the interval fired exactly on its grid points.
/// Tokio's own timer lateness is not modelled: a sleep fires up to about
/// 1 ms after its deadline (millisecond rounding and driver delay), so an
/// event landing between a grid point and the interval's actual firing is
/// handled first, and the late tick then sees the new state, whereas
/// [`Self::woke`] counts that point as taken once `now` has passed it.
/// The sub-millisecond phase is arbitrary, so the interval already
/// produces both outcomes.
///
/// Firing exactly on its grid points, that interval (`Skip`) takes each
/// one at the first poll of the actor's `select!` at or after it: at the
/// point itself while the actor waits, late when the actor returns from
/// other work, and, when
/// another branch is ready at the same poll, at that poll or the next one
/// (the `select!` picks at random). After a tick at `now` its deadline is
/// the first grid point after `now`. Its branch acts only on due work, so
/// a tick with none changes nothing, and leaving that tick out changes
/// nothing either; what has to match is the deadline, which `next` keeps:
/// - a tick here moves it as there ([`Self::ticked`]);
/// - when another branch completes at a poll, that clock has taken every
///   grid point up to the poll or has a tick ready at it, which it may
///   take first; with no work due those ticks change nothing, so `next`
///   moves past the poll ([`Self::woke`]). If this clock is armed at or
///   before the poll, its tick is still owed and stays so;
/// - a grid point that passes while the actor is busy between polls stays
///   owed: when work is due at the next poll, the clock is armed on `next`
///   and fires at once, as that clock would.
///
/// Work due at an instant is armed on the grid point at or before it, not
/// after: that clock may take that point late, at or past the instant,
/// and then does the work; otherwise the tick there does nothing and the
/// clock re-arms on the next point.
#[derive(Debug)]
pub(super) struct ActorClock {
    origin: tokio::time::Instant,
    next: tokio::time::Instant,
    armed: Option<tokio::time::Instant>,
    sleep: std::pin::Pin<Box<tokio::time::Sleep>>,
}

impl ActorClock {
    /// A clock whose first grid point is one period from now.
    fn start() -> Self {
        let origin = tokio::time::Instant::now() + ACTOR_TICK;
        Self {
            origin,
            next: origin,
            armed: Some(origin),
            sleep: Box::pin(tokio::time::sleep_until(origin)),
        }
    }

    /// Whole periods from the origin to `at`, if `at` is not before it.
    fn periods(&self, at: tokio::time::Instant) -> Option<u128> {
        (at >= self.origin)
            .then(|| at.duration_since(self.origin).as_nanos() / ACTOR_TICK.as_nanos())
    }

    /// The grid point `periods` whole periods after the origin.
    fn point(&self, periods: u128) -> Option<tokio::time::Instant> {
        let nanos = u64::try_from(periods.checked_mul(ACTOR_TICK.as_nanos())?).ok()?;
        self.origin.checked_add(Duration::from_nanos(nanos))
    }

    /// The first grid point after `at`.
    fn after(&self, at: tokio::time::Instant) -> tokio::time::Instant {
        match self.periods(at) {
            None => self.origin,
            Some(periods) => self
                .point(periods.saturating_add(1))
                .or_else(|| at.checked_add(UNARMED_PARK))
                .unwrap_or(at),
        }
    }

    /// The latest grid point at or before `at`, or the first one.
    fn at_or_before(&self, at: tokio::time::Instant) -> tokio::time::Instant {
        self.periods(at)
            .and_then(|periods| self.point(periods))
            .unwrap_or(self.origin)
    }

    /// Arms the clock on `next`, when it has work on every grid point, or
    /// on the grid point at or before `due`, the earliest instant at which
    /// other work becomes due (never before `next`), or not at all.
    fn arm(&mut self, every_point: bool, due: Option<tokio::time::Instant>) {
        let armed = if every_point {
            Some(self.next)
        } else {
            due.map(|due| self.next.max(self.at_or_before(due)))
        };
        if armed != self.armed {
            self.armed = armed;
            let deadline = armed
                .or_else(|| self.next.checked_add(UNARMED_PARK))
                .unwrap_or(self.next);
            self.sleep.as_mut().reset(deadline);
        }
    }

    /// The clock's branch runs at `now`.
    fn ticked(&mut self, now: tokio::time::Instant) {
        self.next = self.after(now);
    }

    /// Another branch of the actor's `select!` completed at `now`. A grid
    /// point before `now` counts as taken even when tokio's timer, firing
    /// up to about 1 ms late, had not yet fired it (see [`ActorClock`]).
    fn woke(&mut self, now: tokio::time::Instant) {
        match self.armed {
            Some(armed) if armed <= now => self.next = armed,
            _ if self.next <= now => self.next = self.after(now),
            _ => {}
        }
    }
}

/// Whether the controllers have work on every grid point: a ducking
/// envelope to step or a dry write to send, or telemetry that
/// differs from the published cells. Otherwise their only timed work is
/// the loudness step, and a tick without it changes nothing:
/// an idle ducking step returns no write, and matching telemetry is left.
pub(super) fn controllers_tick_every_point(
    ducking: &DuckingController,
    loudness: &LoudnessController,
    model: &MixerModel,
    ducking_levels: &watch::Sender<Arc<HashMap<CellKey, f64>>>,
    loudness_gains: &watch::Sender<Arc<HashMap<String, f64>>>,
) -> bool {
    if !ducking.is_idle() {
        return true;
    }
    let published_levels = Arc::clone(&ducking_levels.borrow()); // clone: compared without holding the watch borrow.
    if !ducking.reductions_match(&model.cells, &published_levels) {
        return true;
    }
    let published_gains = Arc::clone(&loudness_gains.borrow()); // clone: compared without holding the watch borrow.
    !loudness.gains_match(&model.mixes, &published_gains)
}

/// An instant at or before the first at which [`engine_seconds`] reaches
/// `seconds`.
pub(super) fn engine_instant(started_at: Instant, seconds: f64) -> tokio::time::Instant {
    let start = tokio::time::Instant::from_std(started_at);
    Duration::try_from_secs_f64(seconds)
        .ok()
        .and_then(|elapsed| start.checked_add(elapsed))
        .and_then(|due| due.checked_sub(ENGINE_SECONDS_SLACK))
        .unwrap_or(start)
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the single mutation owner receives each disjoint engine channel explicitly"
)]
pub(super) async fn actor(
    initial: Arc<Snapshot>,
    mut commands: mpsc::Receiver<ActorMessage>,
    jobs: mpsc::Sender<BackendJob>,
    mut done: mpsc::Receiver<BackendDone>,
    mut events: mpsc::Receiver<BackendEvent>,
    state_tx: watch::Sender<Arc<Snapshot>>,
    mut persistence: Option<persist::Handle>,
    mut persistence_events: Option<mpsc::UnboundedReceiver<persist::StoreEvent>>,
    core_lost: Arc<AtomicBool>,
    reader: Arc<dyn AudioReader>,
    commit_sink: watch::Receiver<Option<Arc<dyn CommitSink>>>,
    persistence_status: watch::Sender<Option<Persistence>>,
    mut profile_document: Arc<ProfilesDocument>,
    meter_commands: mpsc::Sender<MeterCommand>,
    ducking_levels: watch::Sender<Arc<HashMap<CellKey, f64>>>,
    loudness_gains: watch::Sender<Arc<HashMap<String, f64>>>,
    mut meter_inputs: watch::Receiver<MeterInputs>,
    last_sinks: watch::Sender<Vec<myxstream_mixer::backend::Sink>>,
    started_at: Instant,
    mut device_demand: watch::Receiver<BTreeSet<ConnectionId>>,
    actor_ready: oneshot::Sender<()>,
    start_immediately: bool,
    metrics: crate::diagnostics::EngineMetrics,
) {
    let mut current = initial;
    // The hidden list the output policy last reconciled against.
    let mut reconciled_hidden = Arc::clone(&current.hidden_devices); // clone: compared with each later commit's list.
    let mut queue = VecDeque::new();
    let mut controller_turn = true;
    let mut pending: Option<Pending> = None;
    let mut preparations = tokio::task::JoinSet::new();
    let mut commands_open = true;
    // Shared with a blocking preparation by reference count; a commit makes
    // them unique (`Arc::make_mut`) only when it records a change.
    let mut last_changed: Arc<HashMap<EntityKey, u64>> = Arc::default();
    let mut host_exits: HashMap<String, Instant> = HashMap::new();
    let mut failed_hosts: Arc<BTreeSet<String>> = Arc::default();
    let mut reapplies: HashMap<String, tokio::time::Instant> = HashMap::new();
    let mut clock = ActorClock::start();
    let mut pin_reads = tokio::task::JoinSet::new();
    let mut pin_read_dirty = false;
    let mut output_reads = tokio::task::JoinSet::new();
    let mut output_read_dirty: Option<OutputReadRequest> = None;
    let mut last_default_sink = None;
    let mut meter_inputs_open = true;
    let mut ducking = DuckingController::default();
    let mut loudness = LoudnessController::default();
    ducking.sync(&current.model.cells, 0.0);
    loudness.sync(&current.model.mixes, 0.0);
    let _ready = actor_ready.send(());
    let mut next_loudness_step = 1.0;
    let mut next_output_poll = 1.0;
    // The pass number modulo 3 (discover on every third pass).
    let mut output_poll_pass = 0_u8;
    let mut device_reads = tokio::task::JoinSet::new();
    let mut device_epoch = 0_u64;
    // Device reads are numbered when started (the
    // seed is 0) and admitted in that order, whatever their queue order.
    let mut device_read_seq = 0_u64;
    let mut device_read_order = DeviceReadOrder::default();
    // The mark of the one non-controller edit in preparation (controller
    // edits carry no device read).
    let mut admitted_read: Option<DeviceReadMark> = None;
    let mut device_read_dirty = false;
    let mut device_read_dirty_complete = false;
    let mut device_read_after_output = false;
    let mut device_read_inflight_complete = false;
    let mut pending_device_read = None;
    let mut pending_output_observation = None;
    // At most one adoption per channel sink is in flight, from
    // its settled read until its commit or failure. A further event marks it
    // dirty and is coalesced into one fresh read afterwards, so a level read
    // before the unity reset lands is never counted twice.
    let mut channel_adoptions: BTreeMap<String, bool> = BTreeMap::new();
    let mut channel_sink_reads = tokio::task::JoinSet::new();
    let mut channel_adoption_replies = tokio::task::JoinSet::new();
    // Unit fixtures start both clocks eagerly. Product serve gates both
    // clocks at their explicit startup steps.
    let mut controllers_active = start_immediately;
    let mut output_policy_active = start_immediately;
    let mut background_frozen = false;
    let mut quiesced = false;
    let mut device_timer = tokio::time::interval_at(
        tokio::time::Instant::now() + DEVICE_SAFETY_POLL,
        DEVICE_SAFETY_POLL,
    );
    device_timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    'actor: loop {
        while pending.is_none() {
            let message = if preparations.is_empty() {
                pop_next(&mut queue, &mut controller_turn)
            } else {
                pop_controller(&mut queue)
            };
            let Some(message) = message else {
                break;
            };
            let mut command = match message {
                ActorMessage::Request(command) => command,
                ActorMessage::Startup { command, reply } => {
                    let result = match command {
                        StartupCommand::Backend(action) => {
                            let (direct, completed) = oneshot::channel();
                            if jobs
                                .send(BackendJob::Action {
                                    action: *action,
                                    direct: Some(direct),
                                })
                                .await
                                .is_err()
                            {
                                Err(myxstream_mixer::Error::Backend(String::from(
                                    "backend worker stopped during startup",
                                )))
                            } else {
                                completed
                                    .await
                                    .unwrap_or_else(|_| {
                                        Err(ActionError::Backend(myxstream_mixer::Error::Backend(
                                            String::from("backend worker stopped during startup"),
                                        )))
                                    })
                                    .map(|_| ())
                                    .map_err(startup_error)
                            }
                        }
                        StartupCommand::SeedDevices {
                            read,
                            captured_default,
                            first_launch,
                        } => {
                            let DeviceRead {
                                devices,
                                inputs,
                                sinks,
                                ..
                            } = read;
                            let mut seeded = current.as_ref().clone(); // clone: startup replaces cache fields in a new immutable snapshot.
                            if let Some(devices) = devices {
                                seeded.observed_devices = devices;
                            }
                            if let Some(inputs) = inputs {
                                seeded.observed_inputs = inputs;
                            }
                            if let Some(sinks) = sinks {
                                let names = sinks
                                    .iter()
                                    .filter(|sink| !seeded.is_hidden(&sink.name))
                                    .map(|sink| sink.name.clone()) // clone: startup realisation owns a name set beside sink rows.
                                    .collect::<BTreeSet<_>>();
                                realise_startup_outputs(Arc::make_mut(&mut seeded.model), &names);
                                last_sinks.send_replace(sinks);
                            }
                            let profile_update = if first_launch {
                                let physical = last_sinks
                                    .borrow()
                                    .iter()
                                    .map(|sink| sink.name.clone()) // clone: startup binding outlives the watch borrow.
                                    .collect::<BTreeSet<_>>();
                                let selected = captured_default.as_deref().filter(|name| {
                                    physical.contains(*name) && !seeded.is_hidden(name)
                                });
                                if let Some(mix) = Arc::make_mut(&mut seeded.model)
                                    .mixes
                                    .iter_mut()
                                    .find(|mix| mix.id == "speakers")
                                    && let Some(name) = selected
                                {
                                    name.clone_into(&mut mix.desired_output);
                                    mix.outputs = vec![OutputTarget::new(name)];
                                }
                                let mut stored = seeded.model.as_ref().clone(); // clone: profiles omit live attached outputs.
                                for mix in &mut stored.mixes {
                                    mix.outputs.clear();
                                }
                                if let Some(profile) = Arc::make_mut(&mut seeded.profiles)
                                    .profiles
                                    .iter_mut()
                                    .find(|profile| profile.id == "default")
                                {
                                    profile.snapshot = stored;
                                }
                                persist::profile_save_bytes(
                                    profile_document.as_ref(),
                                    seeded.profiles.as_ref(),
                                )
                                .map(|(document, _)| Some(document))
                                .map_err(|error| myxstream_mixer::Error::Backend(error.to_string()))
                            } else {
                                Ok(None)
                            };
                            match profile_update {
                                Err(error) => Err(error),
                                Ok(document) => {
                                    if let Some(document) = document {
                                        profile_document = Arc::new(document);
                                    }
                                    seeded.default_sink.clone_from(&captured_default);
                                    last_default_sink = captured_default;
                                    // The first observation
                                    // remembers connected hidden devices,
                                    // and a change is stored.
                                    let seen_changed = seeded.refresh_hidden_seen();
                                    current = Arc::new(seeded);
                                    state_tx.send_replace(Arc::clone(&current)); // clone: the watch channel shares the seeded snapshot.
                                    if (first_launch || seen_changed)
                                        && let Some(persistence) = persistence.as_ref()
                                    {
                                        persistence.publish(Arc::clone(&current)); // clone: first-launch stores retain the seeded physical binding.
                                    }
                                    Ok(())
                                }
                            }
                        }
                        StartupCommand::SeedStreams(streams) => {
                            let rows = canonical_stream_rows(&current.model, &streams).0;
                            let action = BackendAction::ReconcilePins {
                                model: Arc::clone(&current.model), // clone: the worker owns the revision-0 model while pinning.
                                streams,
                                invalidate: false,
                            };
                            let (direct, completed) = oneshot::channel();
                            let result = if jobs
                                .send(BackendJob::Action {
                                    action,
                                    direct: Some(direct),
                                })
                                .await
                                .is_err()
                            {
                                Err(myxstream_mixer::Error::Backend(String::from(
                                    "backend worker stopped during startup",
                                )))
                            } else {
                                completed
                                    .await
                                    .unwrap_or_else(|_| {
                                        Err(ActionError::Backend(myxstream_mixer::Error::Backend(
                                            String::from("backend worker stopped during startup"),
                                        )))
                                    })
                                    .map(|_| ())
                                    .map_err(startup_error)
                            };
                            if result.is_ok() {
                                let mut seeded = current.as_ref().clone(); // clone: startup publishes its initial stream cache atomically.
                                seeded.observed_streams = Arc::new(rows);
                                current = Arc::new(seeded);
                                state_tx.send_replace(Arc::clone(&current)); // clone: readers share the revision-0 stream image.
                            }
                            result
                        }
                        StartupCommand::StartControllers => {
                            controllers_active = true;
                            Ok(())
                        }
                        StartupCommand::StartOutputPolicy => {
                            output_policy_active = true;
                            let previous = last_default_sink.clone(); // clone: the catch-up read compares against the captured startup default.
                            schedule_output_read(
                                &mut output_reads,
                                &mut output_read_dirty,
                                Arc::clone(&reader), // clone: the catch-up discovery owns the read facet.
                                previous,
                                SinkDefault::Read,
                                true,
                            );
                            device_read_after_output = true;
                            if device_reads.is_empty() {
                                spawn_device_read(
                                    &mut device_reads,
                                    &reader,
                                    &mut device_read_seq,
                                    device_epoch,
                                    None,
                                );
                                device_read_inflight_complete = true;
                            } else {
                                device_read_dirty = true;
                                device_read_dirty_complete = true;
                            }
                            Ok(())
                        }
                    };
                    let _observed = reply.send(result);
                    continue;
                }
                ActorMessage::FlushPersistence(reply) => {
                    if let Some(mut worker) = persistence.take() {
                        worker.stop().await;
                    }
                    let _observed = reply.send(());
                    continue;
                }
                ActorMessage::FreezeBackground(reply) => {
                    if !background_frozen {
                        output_policy_active = false;
                        stop_background_reads(&mut pin_reads, &mut output_reads, &mut device_reads)
                            .await;
                        reapplies.clear();
                        background_frozen = true;
                    }
                    let _observed = reply.send(());
                    continue;
                }
                ActorMessage::Quiesce(reply) => {
                    if !quiesced {
                        controllers_active = false;
                        output_policy_active = false;
                        quiesce_activity(
                            &mut pin_reads,
                            &mut output_reads,
                            &mut device_reads,
                            &mut ducking,
                            &current,
                            &jobs,
                        )
                        .await;
                        reapplies.clear();
                        background_frozen = true;
                        quiesced = true;
                    }
                    let _observed = reply.send(());
                    continue;
                }
                ActorMessage::SchedulePinFollowup(reply) => {
                    let reader = Arc::clone(&reader); // clone: delayed startup reconcile owns the read facade.
                    pin_reads.spawn(async move {
                        tokio::time::sleep(Duration::from_millis(750)).await;
                        reader.streams().await
                    });
                    let _observed = reply.send(());
                    continue;
                }
                ActorMessage::ResetLoudness { mix_id, reply } => {
                    let result = if current.model.mixes.iter().any(|mix| mix.id == mix_id) {
                        match meter_commands.try_send(MeterCommand::ResetLoudness { mix_id }) {
                            Ok(()) => {}
                            Err(mpsc::error::TrySendError::Full(MeterCommand::ResetLoudness {
                                mix_id,
                            })) => tracing::warn!(
                                mix_id,
                                reason = "full",
                                "loudness reset was dropped because the engine meter-command queue is unavailable"
                            ),
                            Err(mpsc::error::TrySendError::Closed(
                                MeterCommand::ResetLoudness { mix_id },
                            )) => tracing::warn!(
                                mix_id,
                                reason = "closed",
                                "loudness reset was dropped because the engine meter-command queue is unavailable"
                            ),
                        }
                        Ok(())
                    } else {
                        Err(AudioError::NoSuchMix { id: mix_id })
                    };
                    let _observed = reply.send(result);
                    continue;
                }
                ActorMessage::Stop { accepted, reply } => {
                    if !quiesced {
                        quiesce_activity(
                            &mut pin_reads,
                            &mut output_reads,
                            &mut device_reads,
                            &mut ducking,
                            &current,
                            &jobs,
                        )
                        .await;
                    }
                    let (backend_reply, backend_done) = oneshot::channel();
                    let stop_sent = tokio::time::timeout(
                        STOP_DISPATCH_WAIT,
                        jobs.send(BackendJob::Stop(backend_reply)),
                    )
                    .await;
                    let torn_down = if matches!(stop_sent, Ok(Ok(()))) {
                        let _observed = accepted.send(());
                        backend_done.await.unwrap_or(false)
                    } else {
                        tracing::warn!("mixer backend stop request timed out");
                        false
                    };
                    if let Some(mut worker) = persistence.take() {
                        worker.stop().await;
                    }
                    let _ignored = reply.send(torn_down);
                    break 'actor;
                }
                #[cfg(test)]
                ActorMessage::QueueBarrier(reply) => {
                    let _observed = reply.send(());
                    continue;
                }
            };
            if matches!(&command.edit, Edit::ObserveDevices(read) if read.epoch != device_epoch) {
                continue;
            }
            if let Some(mark) = device_read_order.strip_edit(&mut command.edit, &current) {
                admitted_read = Some(mark);
            }
            if matches!(command.edit, Edit::ReapplyHost(_)) && core_lost.load(Ordering::Acquire) {
                continue;
            }
            if is_controller_edit(&command.edit) {
                // Controller preparation only selects one already-modelled
                // cell/mix. Keep it on the actor so a worst-case foreground
                // encode/validation in `spawn_blocking` cannot stall the
                // 50 ms controller clock.
                match prepare(
                    command,
                    &current,
                    &last_changed,
                    &failed_hosts,
                    &profile_document,
                ) {
                    Prepared::Immediate(reply, result) => {
                        if let Some(reply) = reply {
                            let _ignored = reply.send(result);
                        }
                    }
                    Prepared::Job(job, mut next_pending) => {
                        debug_assert!(!next_pending.commit_before_action);
                        match next_pending.metric_kind {
                            MetricKind::Mutation | MetricKind::Controller => {}
                            MetricKind::PinReconcile => metrics.pin_started(),
                            MetricKind::HostReapply => metrics.host_reapply_started(),
                        }
                        next_pending.before = Arc::clone(&current); // clone: controller-only revisions may advance while foreground preparation runs.
                        if jobs.send(job).await.is_err() {
                            break 'actor;
                        }
                        pending = Some(*next_pending);
                    }
                }
            } else {
                let candidate = Arc::clone(&current); // clone: blocking admission owns the immutable current image.
                let changed = Arc::clone(&last_changed); // clone: bounded CAS metadata is stable for this serial slot.
                let failed = Arc::clone(&failed_hosts); // clone: admission observes the current failed-host set.
                let profile = Arc::clone(&profile_document); // clone: large loaded TOML stays off the async worker.
                preparations.spawn_blocking(move || {
                    prepare(command, &candidate, &changed, &failed, &profile)
                });
            }
        }
        if !commands_open && pending.is_none() && preparations.is_empty() && queue.is_empty() {
            break;
        }
        // A committed change to the
        // hidden list re-runs the reconcile at once, as a hot-plug
        // does, so a hidden device's Output Channel detaches and an
        // unhidden one rebinds. Before the policy starts, its own first
        // discovery pass covers the change.
        if output_policy_active
            && !quiesced
            && !background_frozen
            && reconciled_hidden != current.hidden_devices
        {
            reconciled_hidden = Arc::clone(&current.hidden_devices); // clone: the baseline shares the committed list.
            let previous = last_default_sink.clone(); // clone: the forced pass owns its comparison baseline.
            schedule_output_read(
                &mut output_reads,
                &mut output_read_dirty,
                Arc::clone(&reader), // clone: the scheduled read owns the backend facet.
                previous,
                SinkDefault::Read,
                true,
            );
        }
        // The clock wakes on its next grid point with work: every point
        // while the controllers step or publish, otherwise the point at or
        // before the earliest due re-apply, output pass or loudness step.
        let every_point = controllers_active
            && controllers_tick_every_point(
                &ducking,
                &loudness,
                &current.model,
                &ducking_levels,
                &loudness_gains,
            );
        let due = [
            reapplies.values().min().copied(),
            output_policy_active.then(|| engine_instant(started_at, next_output_poll)),
            controllers_active.then(|| engine_instant(started_at, next_loudness_step)),
        ]
        .into_iter()
        .flatten()
        .min();
        clock.arm(every_point, due);
        tokio::select! {
            prepared = preparations.join_next(), if !preparations.is_empty() && pending.is_none() => {
                clock.woke(tokio::time::Instant::now());
                let Some(Ok(prepared)) = prepared else {
                    tracing::error!("audiod mutation preparation task failed");
                    break 'actor;
                };
                match prepared {
                Prepared::Immediate(reply, result) => {
                    // A no-op read matched the cache: it is applied as is.
                    if let Some(mark) = admitted_read.take()
                        && result.is_ok()
                    {
                        device_read_order.record(mark);
                    }
                    if let Some(reply) = reply {
                        let _ignored = reply.send(result);
                    }
                }
                Prepared::Job(job, mut next_pending) => {
                    next_pending.device_read = admitted_read.take();
                    next_pending.before = Arc::clone(&current); // clone: controller-only revisions may have advanced during blocking preparation.
                    match next_pending.metric_kind {
                        MetricKind::Mutation | MetricKind::Controller => {}
                        MetricKind::PinReconcile => metrics.pin_started(),
                        MetricKind::HostReapply => metrics.host_reapply_started(),
                    }
                    if next_pending.commit_before_action {
                        match commit_pending(
                            &mut next_pending,
                            &mut current,
                            &state_tx,
                            &mut last_changed,
                            persistence.as_ref(),
                            &commit_sink,
                            &mut profile_document,
                            &mut ducking,
                            &mut loudness,
                            started_at,
                            None,
                        ) {
                            Ok(published) => next_pending.restore_published(published),
                            Err(error) => {
                                if let Some(reply) = next_pending.reply.take() {
                                    let _ignored = reply.send(Err(error));
                                }
                                if next_pending.metric_kind == MetricKind::Mutation {
                                    metrics.mutation_finished(next_pending.metric_started);
                                }
                                if next_pending.metric_kind == MetricKind::PinReconcile {
                                    metrics.pin_finished(next_pending.metric_started, true);
                                }
                                continue;
                            }
                        }
                        next_pending.precommitted = true;
                        if let Some(mark) = next_pending.device_read.take() {
                            device_read_order.record(mark);
                        }
                    }
                    if jobs.send(job).await.is_err() {
                        if next_pending.metric_kind == MetricKind::Mutation {
                            metrics.mutation_finished(next_pending.metric_started);
                        }
                        if next_pending.metric_kind == MetricKind::PinReconcile {
                            metrics.pin_finished(next_pending.metric_started, true);
                        }
                        if let Some(reply) = next_pending.reply {
                            let _ignored = reply.send(Err(AudioError::Internal(
                                "the backend mutation task stopped",
                            )));
                        }
                        break 'actor;
                    }
                    pending = Some(*next_pending);
                }
            }
            },
            command = commands.recv(), if commands_open => {
                clock.woke(tokio::time::Instant::now());
                match command {
                    #[cfg(test)]
                    Some(ActorMessage::QueueBarrier(reply)) => {
                        let _observed = reply.send(());
                    }
                    Some(command) => enqueue(&mut queue, command),
                    None => commands_open = false,
                }
            },
            changed = meter_inputs.changed(), if meter_inputs_open && controllers_active && !quiesced => {
                clock.woke(tokio::time::Instant::now());
                if changed.is_err() {
                    meter_inputs_open = false;
                } else {
                    let inputs = meter_inputs.borrow_and_update().clone(); // clone: one bounded latest-value image is processed without holding the watch borrow.
                    for (channel_id, input) in inputs.ducking {
                        ducking.ingest(&channel_id, input.rms_dbfs, input.muted, input.at);
                    }
                    ducking.prune_expired_readings(engine_seconds(started_at));
                    for (mix_id, input) in inputs.loudness {
                        loudness.ingest(&mix_id, input.reading, input.at);
                    }
                }
            },
            completed = done.recv(), if pending.is_some() => {
                clock.woke(tokio::time::Instant::now());
                let Some(completed) = completed else { break 'actor };
                let Some(mut job) = pending.take() else { continue };
                let failed = completed.result.is_err();
                // A successful backend action is committed by `finish_job`.
                if let Some(mark) = job.device_read.take()
                    && !failed
                {
                    device_read_order.record(mark);
                }
                if job.metric_kind == MetricKind::Mutation {
                    metrics.mutation_finished(job.metric_started);
                }
                if job.metric_kind == MetricKind::PinReconcile {
                    metrics.pin_finished(job.metric_started, failed);
                }
                finish_job(
                    job,
                    completed,
                    &mut current,
                    &state_tx,
                    &mut last_changed,
                    &mut host_exits,
                    &mut failed_hosts,
                    persistence.as_ref(),
                    &commit_sink,
                    &mut profile_document,
                    &mut ducking,
                    &mut loudness,
                    started_at,
                    &persistence_status,
                    &mut device_epoch,
                );
            }
            event = events.recv(), if !quiesced && !background_frozen => {
                clock.woke(tokio::time::Instant::now());
                let Some(event) = event else { continue };
                match event {
                    BackendEvent::CoreLost { .. } => {
                        reapplies.clear();
                        queue.retain(|message| !matches!(message, ActorMessage::Request(Command { edit: Edit::ReapplyHost(_), .. })));
                    }
                    BackendEvent::HostExited { key, .. } if !core_lost.load(Ordering::Acquire) => {
                        metrics.host_failed();
                        if record_host_exit(&key, &mut host_exits, &mut failed_hosts) {
                            reapplies.remove(&key);
                        } else {
                            reapplies.insert(key, tokio::time::Instant::now() + HOST_REAPPLY_DELAY);
                        }
                    }
                    BackendEvent::StreamsChanged => {
                        if pin_reads.is_empty() {
                            let reader = Arc::clone(&reader); // clone: the owned task keeps the read facet until completion.
                            pin_reads.spawn(async move { reader.streams().await });
                        } else {
                            pin_read_dirty = true;
                        }
                    }
                    BackendEvent::DefaultSinkChanged { name } if output_policy_active => {
                        let previous = last_default_sink.clone(); // clone: the queued observation retains the old policy input.
                        last_default_sink.clone_from(&name);
                        schedule_output_read(
                            &mut output_reads,
                            &mut output_read_dirty,
                            Arc::clone(&reader), // clone: the scheduled read owns the backend facet.
                            previous,
                            SinkDefault::Known(name),
                            true,
                        );
                    }
                    BackendEvent::DevicesChanged if output_policy_active => {
                        let previous = last_default_sink.clone(); // clone: the asynchronous read owns its baseline.
                        schedule_output_read(
                            &mut output_reads,
                            &mut output_read_dirty,
                            Arc::clone(&reader), // clone: the scheduled read owns the backend facet.
                            previous,
                            SinkDefault::Read,
                            true,
                        );
                        device_read_after_output = true;
                        // Start the authoritative read at the graph edge. Its
                        // publication is held, when necessary, until the
                        // matching ownership reconcile has been queued.
                        if device_reads.is_empty() {
                            spawn_device_read(&mut device_reads, &reader, &mut device_read_seq, device_epoch, None);
                            device_read_inflight_complete = true;
                        } else {
                            device_read_dirty = true;
                            device_read_dirty_complete = true;
                        }
                    }
                    BackendEvent::DeviceStateChanged { .. } if output_policy_active => {
                        if device_reads.is_empty() {
                            spawn_device_read(&mut device_reads, &reader, &mut device_read_seq, device_epoch, None);
                            device_read_inflight_complete = true;
                        } else {
                            device_read_dirty = true;
                            device_read_dirty_complete = true;
                        }
                    }
                    BackendEvent::ChannelSinkStateChanged { name } => {
                        if let Some(dirty) = channel_adoptions.get_mut(&name) {
                            *dirty = true;
                            tracing::debug!(sink = %name, "coalesced channel-sink adoption event");
                        } else {
                            tracing::debug!(sink = %name, "reading external channel-sink gain");
                            spawn_channel_sink_read(&mut channel_sink_reads, &reader, &name);
                            channel_adoptions.insert(name, false);
                        }
                    }
                    _ => {}
                }
            },
            result = channel_sink_reads.join_next(), if !channel_sink_reads.is_empty() => {
                clock.woke(tokio::time::Instant::now());
                if let Some(Ok((sink, gain))) = result {
                    if let Some(gain) = gain {
                        tracing::debug!(
                            sink = %sink,
                            left = gain.left,
                            right = gain.right,
                            "queueing channel-sink gain adoption"
                        );
                        let (reply, answer) = oneshot::channel();
                        enqueue(&mut queue, ActorMessage::Request(Command {
                            edit: Edit::AdoptChannelVolume {
                                sink: sink.clone(), // clone: the edit and the in-flight marker each own the sink name.
                                gain,
                            },
                            reply: Some(Reply::one(reply)),
                        }));
                        channel_adoption_replies.spawn(async move {
                            let _settled = answer.await;
                            sink
                        });
                    } else {
                        tracing::debug!(sink = %sink, "channel-sink gain is unsettled or unreadable; adoption skipped");
                        finish_channel_adoption(
                            &mut channel_adoptions,
                            &mut channel_sink_reads,
                            &reader,
                            sink,
                        );
                    }
                }
            },
            result = channel_adoption_replies.join_next(), if !channel_adoption_replies.is_empty() => {
                clock.woke(tokio::time::Instant::now());
                if let Some(Ok(sink)) = result {
                    finish_channel_adoption(
                        &mut channel_adoptions,
                        &mut channel_sink_reads,
                        &reader,
                        sink,
                    );
                }
            },
            result = pin_reads.join_next(), if !pin_reads.is_empty() => {
                clock.woke(tokio::time::Instant::now());
                match result {
                    Some(Ok(Ok(streams))) => {
                        enqueue(&mut queue, ActorMessage::Request(Command {
                            edit: Edit::ReconcilePins(streams),
                            reply: None,
                        }));
                    }
                    Some(Ok(Err(error))) => {
                        tracing::warn!(%error, "stream read failed; pinning is disabled until the next graph event");
                    }
                    Some(Err(error)) => tracing::warn!(%error, "stream reader task failed"),
                    None => {}
                }
                if pin_read_dirty {
                    pin_read_dirty = false;
                    let reader = Arc::clone(&reader); // clone: a coalesced follow-up owns its read facet.
                    pin_reads.spawn(async move { reader.streams().await });
                }
            },
            result = output_reads.join_next(), if !output_reads.is_empty() => {
                clock.woke(tokio::time::Instant::now());
                let read = match result {
                    Some(Ok(read)) => read,
                    Some(Err(_)) | None => OutputRead {
                        observation: None,
                        discovery: true,
                        failed: true,
                    },
                };
                metrics.output_finished(read.discovery, read.failed);
                if let Some(mut observation) = read.observation {
                    last_default_sink.clone_from(&observation.default);
                    if !observation.sinks.is_empty() {
                        last_sinks.send_replace(observation.sinks.clone()); // clone: profile methods retain the last authoritative device rows.
                    }
                    if device_read_after_output {
                        if let Some(device_read) = pending_device_read.take() {
                            observation.device_read = Some(device_read);
                            device_read_after_output = false;
                            enqueue(&mut queue, ActorMessage::Request(Command {
                                edit: Edit::ReconcileOutputs(observation),
                                reply: None,
                            }));
                        } else if device_reads.is_empty() {
                            device_read_after_output = false;
                            enqueue(&mut queue, ActorMessage::Request(Command {
                                edit: Edit::ReconcileOutputs(observation),
                                reply: None,
                            }));
                        } else {
                            pending_output_observation = Some(observation);
                        }
                    } else {
                        enqueue(&mut queue, ActorMessage::Request(Command {
                            edit: Edit::ReconcileOutputs(observation),
                            reply: None,
                        }));
                    }
                } else if device_read_after_output {
                    device_read_after_output = false;
                    if let Some(read) = pending_device_read.take() {
                        enqueue(&mut queue, ActorMessage::Request(Command {
                            edit: Edit::ObserveDevices(read),
                            reply: None,
                        }));
                    }
                }
                if let Some(request) = output_read_dirty.take() {
                    schedule_output_read(
                        &mut output_reads,
                        &mut output_read_dirty,
                        Arc::clone(&reader), // clone: the coalesced read owns the backend facet.
                        request.previous_default,
                        request.default,
                        request.force_discovery,
                    );
                }
            },
            result = device_reads.join_next(), if !device_reads.is_empty() => {
                clock.woke(tokio::time::Instant::now());
                if let Some(Ok(Some(read))) = result
                    && read.epoch == device_epoch
                {
                    if read.complete && device_read_after_output {
                        if let Some(mut observation) = pending_output_observation.take() {
                            observation.device_read = Some(read);
                            device_read_after_output = false;
                            enqueue(&mut queue, ActorMessage::Request(Command {
                                edit: Edit::ReconcileOutputs(observation),
                                reply: None,
                            }));
                        } else {
                            pending_device_read = Some(read);
                        }
                    } else {
                        enqueue(&mut queue, ActorMessage::Request(Command {
                            edit: Edit::ObserveDevices(read),
                            reply: None,
                        }));
                    }
                }
                device_read_inflight_complete = false;
                if device_reads.is_empty()
                    && device_read_after_output
                    && pending_device_read.is_none()
                    && let Some(observation) = pending_output_observation.take()
                {
                    device_read_after_output = false;
                    enqueue(&mut queue, ActorMessage::Request(Command {
                        edit: Edit::ReconcileOutputs(observation),
                        reply: None,
                    }));
                }
                if device_read_dirty {
                    device_read_dirty = false;
                    let attached = (!device_read_dirty_complete).then(|| attached_sinks(&current));
                    device_read_inflight_complete = device_read_dirty_complete;
                    device_read_dirty_complete = false;
                    spawn_device_read(&mut device_reads, &reader, &mut device_read_seq, device_epoch, attached);
                }
            },
            () = &mut clock.sleep, if clock.armed.is_some() => {
                let now = tokio::time::Instant::now();
                clock.ticked(now);
                let due: Vec<String> = reapplies
                    .iter()
                    .filter_map(|(key, deadline)| (*deadline <= now).then_some(key.clone())) // clone: due commands own keys after removal.
                    .collect();
                for key in due {
                    reapplies.remove(&key);
                    enqueue(&mut queue, ActorMessage::Request(Command {
                        edit: Edit::ReapplyHost(key),
                        reply: None,
                    }));
                }
                let seconds = engine_seconds(started_at);
                if output_policy_active && seconds >= next_output_poll {
                    output_poll_pass = (output_poll_pass + 1) % 3;
                    let previous = last_default_sink.clone(); // clone: the scheduled pass owns its comparison baseline.
                    schedule_output_read(
                        &mut output_reads,
                        &mut output_read_dirty,
                        Arc::clone(&reader), // clone: the polling read owns the backend facet.
                        previous,
                        SinkDefault::Read,
                        output_poll_pass == 0,
                    );
                    next_output_poll = seconds + 1.0;
                }
                if controllers_active {
                    for (key, reduction_db) in ducking.step(seconds) {
                        enqueue(&mut queue, ActorMessage::Request(Command {
                            edit: Edit::SetDuckingGain(key, reduction_db),
                            reply: None,
                        }));
                    }
                    if seconds >= next_loudness_step {
                        for (mix_id, gain_db) in loudness.step(seconds) {
                            enqueue(&mut queue, ActorMessage::Request(Command {
                                edit: Edit::SetLoudnessGain(mix_id, gain_db),
                                reply: None,
                            }));
                        }
                        next_loudness_step = seconds + 1.0;
                    }
                    // The maps are built only when the published ones may differ.
                    let published_levels = Arc::clone(&ducking_levels.borrow()); // clone: compared without holding the watch borrow.
                    if !ducking.reductions_match(&current.model.cells, &published_levels) {
                        let levels = current
                            .model
                            .cells
                            .iter()
                            .filter(|cell| cell.ducking.is_some())
                            .map(|cell| {
                                let key = (cell.channel_id.clone(), cell.mix_id.clone()); // clone: telemetry owns its cell key.
                                let value = ducking.reduction_for(&cell.channel_id, &cell.mix_id);
                                (key, value)
                            })
                            .collect::<HashMap<_, _>>();
                        if ducking_levels.borrow().as_ref() != &levels {
                            ducking_levels.send_replace(Arc::new(levels));
                        }
                    }
                    let published_gains = Arc::clone(&loudness_gains.borrow()); // clone: compared without holding the watch borrow.
                    if !loudness.gains_match(&current.model.mixes, &published_gains) {
                        let gains = current
                            .model
                            .mixes
                            .iter()
                            .filter(|mix| mix.loudness.is_some())
                            .map(|mix| (mix.id.clone(), loudness.gain_for(&mix.id))) // clone: telemetry owns stable mix ids.
                            .collect::<HashMap<_, _>>();
                        if loudness_gains.borrow().as_ref() != &gains {
                            loudness_gains.send_replace(Arc::new(gains));
                        }
                    }
                }
            },
            _ = device_timer.tick(), if !quiesced && !background_frozen && !device_demand.borrow().is_empty() => {
                clock.woke(tokio::time::Instant::now());
                if device_reads.is_empty() {
                    spawn_device_read(
                        &mut device_reads,
                        &reader,
                        &mut device_read_seq,
                        device_epoch,
                        Some(attached_sinks(&current)),
                    );
                    device_read_inflight_complete = false;
                } else if !device_read_inflight_complete {
                    device_read_dirty = true;
                }
            },
            changed = device_demand.changed() => {
                clock.woke(tokio::time::Instant::now());
                if changed.is_ok() {
                    device_demand.borrow_and_update();
                }
            },
            event = async {
                match &mut persistence_events {
                    Some(events) => events.recv().await,
                    None => None,
                }
            }, if persistence_events.is_some() => {
                clock.woke(tokio::time::Instant::now());
                if let Some(event) = event {
                    update_persistence_status(&persistence_status, &event);
                    if let Some(revision) = current.revision.checked_add(1) {
                        let mut next = current.as_ref().clone(); // clone: a store event advances an owned snapshot image.
                        next.revision = revision;
                        current = Arc::new(next);
                        state_tx.send_replace(Arc::clone(&current)); // clone: readers observe the store-status revision before its notification.
                        if let Some(sink) = commit_sink_now(&commit_sink) {
                            sink.store_changed(&event, revision);
                        }
                    }
                } else {
                    persistence_events = None;
                }
            }
        }
    }
}

/// The installed commit sink, owned by the caller. Publication fans out to
/// every subscriber, so it never runs inside the cell's watch borrow.
pub(super) fn commit_sink_now(
    commit_sink: &watch::Receiver<Option<Arc<dyn CommitSink>>>,
) -> Option<Arc<dyn CommitSink>> {
    commit_sink.borrow().clone() // clone: publication owns the sink handle after releasing the watch borrow.
}

pub(super) fn update_persistence_status(
    statuses: &watch::Sender<Option<Persistence>>,
    event: &persist::StoreEvent,
) {
    let current = statuses.borrow().clone(); // clone: status replacement owns the prior three-row image.
    let Some(current) = current else {
        return;
    };
    let Ok(replacement) = wire::state::store_status(event.store, &event.path, event.health) else {
        tracing::error!(store = ?event.store, "store event failed status conversion");
        return;
    };
    let mut rows = current.as_slice().to_vec();
    let Some(row) = rows
        .iter_mut()
        .find(|status| status.store() == replacement.store())
    else {
        tracing::error!(store = ?event.store, "store event has no snapshot status row");
        return;
    };
    *row = replacement;
    let Ok(rows) = <[_; 3]>::try_from(rows) else {
        return;
    };
    match Persistence::new(rows) {
        Ok(next) => {
            statuses.send_replace(Some(next));
        }
        Err(error) => tracing::error!(?error, "store status update violated persistence shape"),
    }
}

pub(super) fn publish_store_event(
    event: &persist::StoreEvent,
    current: &mut Arc<Snapshot>,
    state_tx: &watch::Sender<Arc<Snapshot>>,
    persistence_status: &watch::Sender<Option<Persistence>>,
    commit_sink: &watch::Receiver<Option<Arc<dyn CommitSink>>>,
) -> Result<(), AudioError> {
    update_persistence_status(persistence_status, event);
    let revision = current
        .revision
        .checked_add(1)
        .ok_or(AudioError::RevisionExhausted)?;
    let mut next = current.as_ref().clone(); // clone: status-only commit owns its revision image.
    next.revision = revision;
    *current = Arc::new(next);
    state_tx.send_replace(Arc::clone(current)); // clone: readers observe status before its notification.
    if let Some(sink) = commit_sink_now(commit_sink) {
        sink.store_changed(event, revision);
    }
    Ok(())
}

pub(super) fn attached_sinks(state: &Snapshot) -> BTreeSet<String> {
    state
        .model
        .mixes
        .iter()
        .filter_map(|mix| {
            mix.outputs.first().map(|output| output.node_name.clone()) // clone: the observation task owns the attached sink set.
        })
        .collect()
}

/// Read one channel sink's settled external level.
pub(super) fn spawn_channel_sink_read(
    reads: &mut tokio::task::JoinSet<(String, Option<StereoGain>)>,
    reader: &Arc<dyn AudioReader>,
    sink: &str,
) {
    let reader = Arc::clone(reader); // clone: the read task owns a backend reader across await.
    let sink = sink.to_owned();
    reads.spawn(async move {
        let gain = reader.channel_sink_gain(&sink).await.ok().flatten();
        (sink, gain)
    });
}

/// An adoption ended (committed, no-op, failed or unreadable).
/// Events seen meanwhile are coalesced into one fresh read.
pub(super) fn finish_channel_adoption(
    adoptions: &mut BTreeMap<String, bool>,
    reads: &mut tokio::task::JoinSet<(String, Option<StereoGain>)>,
    reader: &Arc<dyn AudioReader>,
    sink: String,
) {
    if adoptions.remove(&sink) == Some(true) {
        spawn_channel_sink_read(reads, reader, &sink);
        adoptions.insert(sink, false);
    }
}
