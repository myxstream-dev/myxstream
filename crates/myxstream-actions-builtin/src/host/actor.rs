//! Actor inbox, dispatch, presentation and lifecycle.

use myxstream_actions::{
    ContextId, DeviceId, Error,
    events::{InputEvent, OutputCommand, ProviderCommand, TouchPoint},
    provider::Consumed,
};
use serde_json::{Map, Value};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinSet,
};

use super::{
    Actor, BRIGHTNESS_FEEDBACK, HostSnapshot, RETRY, Then, Write,
    context::{self, Context, LiveFailure},
    gestures, ops, outcome, sequence, services, target_device, test_control,
};
use crate::manifests;

/// Which control of a context an edge runs on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Who {
    /// The context's own action.
    Top,
    /// `children[i]`.
    Child(usize),
    /// The Double press gesture's action.
    Double,
    /// The Hold gesture's action.
    Hold,
    /// `dial_bank.members[i]`.
    Bank(usize),
}

/// One input edge as a handler sees it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Edge {
    Down,
    Up,
    Rotate { ticks: i32, fine: bool },
    Push,
    Touch { position: TouchPoint },
    TouchHold { position: TouchPoint },
}

/// A timer that fired.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Timer {
    /// A failed audio press has shown its diagnostic for long enough.
    AudioFailure,
    /// A failed face-owning press has shown its report for long enough.
    FaceFailure,
    /// A momentary Mute reached 0.5 s.
    Momentary,
    /// A held Volume key repeats its adjustment.
    VolumeRepeat,
    /// A Multimedia encoder's next/previous chip reached 600 ms.
    MediaFlash,
    /// A Brightness key's changed-level window reached two seconds.
    BrightnessFeedback,
    /// A successful container completion has yielded back to Ready.
    ContainerComplete,
    /// Key Logic's Hold reached 0.5 s.
    LogicHold,
    /// Key Logic's double-press window (0.3 s) ended.
    LogicSingle,
    /// A countdown ticked (every 0.5 s) or ended.
    Countdown { owner: String },
    /// A Clocks dial's `TIMER DONE` caption reached ten seconds.
    ClockDone { owner: String },
    /// One of the bounded Action Trigger response frames.
    TriggerFeedback { generation: u64, frame: u8 },
}

/// What a container run asks the actor.
#[derive(Clone, Copy, Debug)]
pub(crate) enum StepRequest {
    /// Run one edge on one control.
    Edge { who: Who, edge: Edge },
    /// Evaluate an Audio condition step.
    Condition { who: Who },
}

/// The actor's answer to a step.
#[derive(Debug)]
pub(crate) enum StepReply {
    Done(outcome::HandlerResult),
    /// The step is this audio request; the run performs it.
    Audio {
        operation: &'static str,
        arguments: Map<String, Value>,
    },
    /// The step is this write; the run performs it under the step timeout
    /// and awaits its outcome, which reports nothing itself.
    Write(Write),
    Condition(bool),
    /// The run is no longer current: stop quietly.
    Stale,
}

pub(crate) enum Request {
    ControlTest {
        plan: test_control::TestPlan,
        reply: oneshot::Sender<
            Result<
                myxstream_actions::provider::ConfirmedTest,
                myxstream_actions::provider::ControlTestFailure,
            >,
        >,
    },
    Deliver {
        context: ContextId,
        /// Boxed: `WillAppear` carries a whole binding.
        event: Box<InputEvent>,
        reply: oneshot::Sender<Result<Consumed, Error>>,
    },
    Timer {
        context: ContextId,
        token: u64,
        timer: Timer,
    },
    Step {
        context: ContextId,
        run: u64,
        step: StepRequest,
        reply: oneshot::Sender<StepReply>,
    },
    /// Best-effort matching release for an external child whose run ended
    /// after its press began.
    Release { context: ContextId, who: Who },
    /// A run's progress or final report; `None` clears the report.
    RunReport {
        context: ContextId,
        run: u64,
        report: Option<sequence::RunReadout>,
        failed_who: Option<Who>,
        last: bool,
        complete: bool,
    },
    PathObserved {
        context: ContextId,
        who: Who,
        token: u64,
        result: Result<Value, String>,
    },
    /// A write's outcome (`services` contract).
    Written {
        context: ContextId,
        who: Who,
        then: Then,
        /// The decks and levels of a brightness write.
        brightness: Vec<(DeviceId, i64)>,
        result: Result<Value, String>,
    },
    /// A run's write was answered: its effects other than the report (the
    /// run reports for itself).
    RunWritten {
        context: ContextId,
        who: Who,
        then: Then,
        brightness: Vec<(DeviceId, i64)>,
        ok: bool,
    },
    /// A level frame for a Volume dial, or `None` when its stream ended.
    Level {
        context: ContextId,
        token: u64,
        rms: Option<f32>,
    },
    /// An ended level stream's back-off is over.
    LevelRetry { context: ContextId },
    /// The level release tick.
    LevelTick { token: u64 },
    /// Present again what the command queue refused.
    Retry,
    /// Present from the latest host snapshot and return the whole-slot
    /// values after the command-plane fence.
    PresentationFence {
        reply: oneshot::Sender<Vec<ProviderCommand>>,
    },
    /// Fence every context, answer, then stop.
    Shutdown { reply: oneshot::Sender<()> },
}

pub(super) fn observed_live_failure(
    context: &Context,
    who: Who,
    host: &HostSnapshot,
) -> Option<LiveFailure> {
    let (kind, settings) = if who == Who::Top {
        (Some(context.kind), context.settings.settings())
    } else {
        let child = gestures::child_of(context, who)?;
        (child.kind, child.settings.settings())
    };
    let settings = settings?;
    match kind? {
        crate::manifests::ActionKind::Display => {
            let target = target_device(context.device.as_str(), settings);
            let observed = host
                .device(target)
                .filter(|device| device.connected)
                .map(|device| device.display);
            Some(LiveFailure::Display {
                target: target.to_owned(),
                observed,
            })
        }
        crate::manifests::ActionKind::VirtualToggle => {
            let target = settings.get("device")?.as_str()?;
            Some(LiveFailure::Virtual {
                target: target.to_owned(),
                observed: host
                    .device(target)
                    .and_then(|device| device.virtual_visible),
            })
        }
        _ => None,
    }
}

fn live_failure_changed(failure: &LiveFailure, host: &HostSnapshot) -> bool {
    match failure {
        LiveFailure::Display { target, observed } => {
            let current = host
                .device(target)
                .filter(|device| device.connected)
                .map(|device| device.display);
            current != *observed
        }
        LiveFailure::Virtual { target, observed } => {
            let current = host
                .device(target)
                .and_then(|device| device.virtual_visible);
            current != *observed
        }
    }
}

impl Actor {
    pub(super) async fn run(mut self, mut requests: mpsc::Receiver<Request>) {
        let mut watching = true;
        let mut watching_host = true;
        let mut watching_media = true;
        loop {
            tokio::select! {
                request = requests.recv() => match request {
                    Some(Request::Shutdown { reply }) => {
                        self.stop().await;
                        let _ = reply.send(());
                        break;
                    }
                    Some(request) => self.handle(request).await,
                    None => break,
                },
                changed = self.controls.changed(), if watching => {
                    if changed.is_ok() {
                        self.reconcile_audio_failures();
                        self.resubscribe_levels();
                        self.present_all();
                    } else {
                        // The host dropped its rows: keep the last ones.
                        watching = false;
                    }
                }
                changed = self.host.changed(), if watching_host => {
                    if changed.is_ok() {
                        self.reconcile_brightness();
                        self.reconcile_brightness_feedback();
                        self.reconcile_live_failures();
                        self.present_all();
                    } else {
                        watching_host = false;
                    }
                }
                changed = self.media.changed(), if watching_media => {
                    if changed.is_ok() {
                        self.present_all();
                    } else {
                        watching_media = false;
                    }
                }
                Some(_) = self.tasks.join_next(), if !self.tasks.is_empty() => {}
            }
        }
    }

    async fn handle(&mut self, request: Request) {
        match request {
            Request::ControlTest { plan, reply } => self.start_control_test(plan, reply).await,
            Request::Deliver {
                context,
                event,
                reply,
            } => {
                let local = self.local_input(&context, &event);
                let result = self.on_event(&context, *event).await;
                // Queue the event's presentation commands before `deliver` returns.
                // A local handler changes only its own slot. Shared state reaches
                // other faces through the watches checked by `present_local`.
                if local {
                    self.present_local(&context);
                } else {
                    self.present_all();
                }
                // The runtime may have stopped waiting; the event still ran.
                let _ = reply.send(result);
            }
            Request::Timer {
                context,
                token,
                timer,
            } => {
                self.on_timer(&context, token, timer).await;
                self.present_all();
            }
            Request::Step {
                context,
                run,
                step,
                reply,
            } => {
                let answer = self.on_step(&context, run, step);
                self.present_all();
                let _ = reply.send(answer);
            }
            Request::Release { context, who } => {
                let _ = self.plan(&context, who, Edge::Up);
            }
            Request::PathObserved {
                context,
                who,
                token,
                result,
            } => {
                self.record_probe(&context, who, token, &result);
                self.present(&context);
            }
            Request::Written {
                context,
                who,
                then,
                brightness,
                result,
            } => {
                self.on_written(&context, who, then, &brightness, result);
                self.present_local(&context);
            }
            Request::RunWritten {
                context,
                who,
                then,
                brightness,
                ok,
            } => {
                self.on_run_written(&context, who, then, &brightness, ok);
                self.present_all();
            }
            Request::Level {
                context,
                token,
                rms,
            } => self.on_level(&context, token, rms),
            Request::LevelRetry { context } => self.retry_level(&context),
            Request::LevelTick { token } => self.on_level_tick(token),
            Request::Retry => {
                self.retry_armed = false;
                self.present_all();
            }
            Request::PresentationFence { reply } => {
                let _ = reply.send(self.fence_presentations());
            }
            // Handled by `run`.
            Request::Shutdown { .. } => {}
            Request::RunReport {
                context,
                run,
                report,
                failed_who,
                last,
                complete,
            } => {
                self.on_run_report(&context, run, report, failed_who, last, complete);
                self.present(&context);
            }
        }
    }

    fn local_input(&self, context: &ContextId, event: &InputEvent) -> bool {
        // Changing a Dial Stack selection also reconciles level subscriptions.
        matches!(
            event,
            InputEvent::KeyDown
                | InputEvent::KeyUp
                | InputEvent::DialDown
                | InputEvent::DialRotate { .. }
                | InputEvent::DialUp
                | InputEvent::TouchTap { .. }
                | InputEvent::TouchLong { .. }
        ) && self
            .contexts
            .get(context)
            .is_none_or(|entry| entry.kind != manifests::ActionKind::DialBank)
    }

    pub(super) fn token(&mut self) -> u64 {
        self.next_token = self.next_token.wrapping_add(1);
        self.next_token
    }

    /// A target-bearing control update supersedes a stale failed-press
    /// readout. A removal and a connection transition do the same.
    fn reconcile_audio_failures(&mut self) {
        let rows = self.services.rows();
        for context in self.contexts.values_mut() {
            let clear = context
                .memory
                .audio_failure
                .as_ref()
                .is_some_and(|failure| {
                    let current = rows.row(&failure.target);
                    current.is_some()
                        || failure.observed.is_some()
                        || failure.connected != rows.connected
                });
            if clear {
                context.memory.audio_failure = None;
                context.memory.report = None;
            }
        }
    }

    /// A failed live-state write yields to the target as soon as another
    /// path changes that target. There is deliberately no timer.
    fn reconcile_live_failures(&mut self) {
        let host = self.services.snapshot();
        for context in self.contexts.values_mut() {
            let changed = context
                .memory
                .live_failure
                .as_ref()
                .is_some_and(|failure| live_failure_changed(failure, &host));
            if changed {
                context.memory.live_failure = None;
                context.memory.report = None;
            }
        }
    }

    /// Sends one command, fire-and-forget; `false` when the queue refused
    /// it, and then a retry tick is armed.
    pub(super) fn emit(&mut self, context: &ContextId, command: OutputCommand) -> bool {
        let command = ProviderCommand {
            picture_budget: myxstream_actions::events::PictureBudget::default(),
            context: context.to_owned(),
            command,
        };
        if self.commands.try_send(command).is_ok() {
            return true;
        }
        self.dropped = self.dropped.saturating_add(1);
        tracing::warn!(
            target: "myxstream_actions_builtin::host",
            dropped = self.dropped,
            "built-in provider command queue full; presentation deferred"
        );
        if !self.retry_armed {
            self.retry_armed = true;
            // clone: the retry tick is sent back to the actor.
            let inbox = self.inbox.clone();
            self.tasks.spawn(async move {
                tokio::time::sleep(RETRY).await;
                let _ = inbox.send(Request::Retry).await;
            });
        }
        false
    }

    /// Drops a hidden retained context once it has no countdown, pending
    /// Timer sound or failure report left to restore on return.
    pub(crate) fn cleanup_hidden_context(&mut self, id: &ContextId) {
        let remove = self.contexts.get(id).is_some_and(|context| {
            !context.visible
                && context.memory.countdowns.is_empty()
                && !context.memory.pending_timer_sound
                && context.memory.report.is_none()
        });
        if remove {
            self.contexts.remove(id);
            self.presented.remove(id);
        }
    }

    /// Moves the state of the control `who` names in `context`.
    pub(crate) fn set_state(&mut self, context: &ContextId, who: Who, state: u16) {
        let Some(entry) = self.contexts.get_mut(context) else {
            return;
        };
        // clone: the child id keys its own state.
        match gestures::child_of(entry, who).map(|child| child.id.clone()) {
            Some(child) => {
                entry.memory.child_state.insert(child, state);
            }
            None => entry.memory.state = state,
        }
    }

    /// Stops every context and restores every held momentary Mute, one
    /// restore per target, all at once (each bounded by the audio timeout,
    /// so all fit the shutdown bound); a restore that fails is logged.
    async fn stop(&mut self) {
        let mut holds: Vec<context::Hold> = Vec::new();
        for context in self.contexts.values_mut() {
            let memory = std::mem::take(&mut context.memory);
            if let Some(run) = memory.run {
                run.abort.abort();
            }
            for countdown in memory.countdowns.into_values() {
                countdown.ticker.abort();
            }
            if let context::Momentary::Held(hold) = memory.momentary
                && !holds
                    .iter()
                    .any(|held| services::same_target(&held.target, &hold.target))
            {
                holds.push(hold);
            }
        }
        self.contexts.clear();
        self.tasks.abort_all();
        let mut restores = JoinSet::new();
        for hold in holds {
            // clone: each restore makes its own audio request.
            let services = self.services.clone();
            restores.spawn(async move {
                let mut arguments = Map::new();
                arguments.insert("target".into(), Value::Object(hold.target));
                arguments.insert("muted".into(), Value::Bool(hold.restore));
                services.audio(ops::audio::SET_MUTE, arguments).await
            });
        }
        if let Some(test) = self.running_test.take() {
            // Physical restores already started above. Join the test too, so
            // shutdown cannot interrupt its momentary mute restoration.
            let _ = test.task.await;
        }
        while let Some(done) = restores.join_next().await {
            match done {
                Ok(Ok(_)) => {}
                Ok(Err(reason)) => {
                    tracing::warn!(
                        target: "myxstream_actions_builtin::host",
                        %reason, "held mute not restored at shutdown",
                    );
                }
                Err(error) => tracing::warn!(
                    target: "myxstream_actions_builtin::host",
                    %error, "held mute restore did not finish",
                ),
            }
        }
    }

    /// Drops a requested brightness the published snapshot has reached.
    fn reconcile_brightness(&mut self) {
        let snapshot = self.services.snapshot();
        self.pending_brightness.retain(|device, requested| {
            snapshot
                .device(device.as_str())
                .and_then(|deck| deck.brightness)
                .is_none_or(|published| i64::from(published) != *requested)
        });
    }

    /// Arms or restarts the bounded Brightness reading for every visible
    /// Brightness control on a deck whose published level changed. Sleep
    /// clears it immediately; page disappearance resets the same memory.
    fn reconcile_brightness_feedback(&mut self) {
        let snapshot = self.services.snapshot();
        let updates = self
            .contexts
            .iter_mut()
            .filter(|(_, context)| {
                context.visible && context.kind == manifests::ActionKind::Brightness
            })
            .filter_map(|(id, context)| {
                let latest = snapshot
                    .device(target_device(
                        context.device.as_str(),
                        context.settings.settings()?,
                    ))
                    .map(|device| (device.brightness, device.display))?;
                let previous = context.memory.brightness_snapshot.replace(latest);
                let value = (latest.1 == services::DisplayState::Awake)
                    .then(|| previous?.0.zip(latest.0))
                    .flatten()
                    .and_then(|(previous, latest)| (previous != latest).then_some(latest));
                Some((id.to_owned(), value, latest.1))
            })
            .collect::<Vec<_>>();
        for (id, value, display) in updates {
            if display != services::DisplayState::Awake {
                if let Some(context) = self.contexts.get_mut(&id) {
                    context.memory.brightness_feedback = None;
                }
                continue;
            }
            let Some(value) = value else { continue };
            let (token, _) = self.schedule(&id, BRIGHTNESS_FEEDBACK, Timer::BrightnessFeedback);
            if let Some(context) = self.contexts.get_mut(&id) {
                context.memory.brightness_feedback = Some((value, token));
            }
        }
    }

    /// Starts a timer task that sends `timer` back after `delay`.
    pub(super) fn schedule(
        &mut self,
        context: &ContextId,
        delay: std::time::Duration,
        timer: Timer,
    ) -> (u64, tokio::task::AbortHandle) {
        let token = self.token();
        // clone: the timer task sends its expiry back to the actor.
        let inbox = self.inbox.clone();
        let context = context.to_owned();
        let handle = self.tasks.spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = inbox
                .send(Request::Timer {
                    context,
                    token,
                    timer,
                })
                .await;
        });
        (token, handle)
    }
}
