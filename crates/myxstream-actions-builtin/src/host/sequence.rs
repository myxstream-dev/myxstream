//! Container runs: a Multi Action's steps, a Switch list, a Random
//! Action's pick, and Key Logic's (or a gesture action's) single press.
//!
//! A run is a task that only sleeps and asks: each step's edges are run by
//! the actor (`StepRequest`), which answers `Stale` once the run is no
//! longer the slot's (a fence, a second press that cancelled it). The task
//! reports progress and its end through the actor too.

use std::time::Duration;

use myxstream_actions::{ContextId, Settings};
use myxstream_deck_model::containers::DelayMs;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use super::{
    Edge, Request, StepReply, StepRequest, Who, brightness_request,
    context::{Context, Validity},
    gestures::child_of,
    log_write_outcome, outcome,
    run::is_handler,
    services::HostServices,
    write_failed,
};
use crate::manifests::ActionKind;

/// How a run behaves (a Multi Action's settings, else the container
/// defaults: stop, 5000 ms, ignore).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RunOptions {
    pub(crate) stop_on_failure: bool,
    pub(crate) step_timeout: Duration,
    /// A second press while running is ignored ("Already running"), else
    /// it cancels ("Cancelled").
    pub(crate) ignore_second: bool,
    /// One action, no progress or delays.
    pub(crate) quiet: bool,
}

impl RunOptions {
    /// A Multi Action Switch, Random Action or Key Logic run.
    pub(crate) fn container(quiet: bool) -> Self {
        Self {
            stop_on_failure: true,
            step_timeout: Duration::from_millis(5000),
            ignore_second: true,
            quiet,
        }
    }

    /// A Multi Action run with its canonical settings.
    pub(crate) fn sequence(settings: &Settings) -> Self {
        let timeout = settings
            .get("stepTimeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(5000);
        Self {
            stop_on_failure: settings.get("failurePolicy").and_then(Value::as_str)
                != Some("continue"),
            step_timeout: Duration::from_millis(timeout),
            ignore_second: settings.get("secondPress").and_then(Value::as_str) != Some("cancel"),
            quiet: false,
        }
    }
}

/// What one step does.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StepKind {
    /// A Delay step.
    Wait(Duration),
    /// An Audio condition step.
    Condition,
    /// One press, then `after` (not after the last). A handler-backed
    /// action gets down, `press_release`, up; the plain native ones (Mute,
    /// Monitor, Route, Change page) one dispatch.
    Press {
        handler: bool,
        /// A plugin child needs a matching release even when its run is
        /// cancelled or times out after starting the press.
        release_on_abort: bool,
        press_release: Duration,
        after: Duration,
        /// A desktop action whose success means only "dispatched": the
        /// run's "Complete" says so.
        dispatch_only: bool,
    },
    /// Stored without its required input: "Configure action", a failure.
    Unconfigured,
}

/// A run's steps, decided when it starts.
#[derive(Clone, Debug)]
pub(crate) struct Plan {
    pub(crate) steps: Vec<(Who, StepKind)>,
    pub(crate) options: RunOptions,
}

impl Plan {
    pub(crate) fn new(context: &Context, steps: &[Who], options: RunOptions) -> Self {
        let steps = steps
            .iter()
            .map(|who| (*who, step_kind(context, *who, options.quiet)))
            .collect();
        Self { steps, options }
    }
}

fn step_kind(context: &Context, who: Who, quiet: bool) -> StepKind {
    let (kind, external, settings, delays) = match child_of(context, who) {
        Some(child) => (
            child.kind,
            child.external,
            &child.settings,
            child.container.delays.as_ref(),
        ),
        None => (Some(context.kind), false, &context.settings, None),
    };
    if matches!(settings, Validity::Unconfigured(_)) {
        return StepKind::Unconfigured;
    }
    let dispatch_only = external || kind.is_some_and(is_dispatch_only);
    match kind {
        Some(ActionKind::Wait) => {
            let milliseconds = settings
                .settings()
                .and_then(|settings| settings.get("milliseconds"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            StepKind::Wait(Duration::from_millis(milliseconds))
        }
        Some(ActionKind::Condition) => StepKind::Condition,
        _ if quiet => StepKind::Press {
            handler: external || kind.is_some_and(is_handler),
            release_on_abort: external,
            press_release: Duration::ZERO,
            after: Duration::ZERO,
            dispatch_only,
        },
        _ => {
            // A step without stored delays runs with 100 ms and 100 ms.
            let (press_release, after) = delays.map_or(
                (DelayMs::RUNTIME_DEFAULT, DelayMs::RUNTIME_DEFAULT),
                |delays| (delays.press_release_ms, delays.after_ms),
            );
            StepKind::Press {
                handler: external || kind.is_some_and(is_handler),
                release_on_abort: external,
                press_release: Duration::from_millis(u64::from(press_release.get())),
                after: Duration::from_millis(u64::from(after.get())),
                dispatch_only,
            }
        }
    }
}

/// The desktop actions that only dispatch: Open Application, Website, Open,
/// Run Command and the desktop integration actions.
fn is_dispatch_only(kind: ActionKind) -> bool {
    matches!(
        kind,
        ActionKind::Application
            | ActionKind::Url
            | ActionKind::File
            | ActionKind::Command
            | ActionKind::DesktopIntegration
    )
}

/// How a step ended.
enum StepEnd {
    Ok(Option<String>),
    Failed,
    TimedOut,
    ConditionNotMet,
    Stale,
}

/// A run's status or a successful bounded result from a specific child.
pub(crate) enum RunReadout {
    Status(String),
    OneShot { who: Who, text: String },
}

/// The run task.
#[expect(
    clippy::too_many_lines,
    reason = "the sequence runner keeps ordered progress, step and final-report chronology together"
)]
pub(crate) async fn run(
    services: HostServices,
    inbox: mpsc::Sender<Request>,
    context: ContextId,
    run: u64,
    plan: Plan,
) {
    let reporter = RunReporter {
        // clone: the reporter retains a sender independently of the step runner.
        inbox: inbox.clone(),
        // clone: the reporter owns the context used by every progress message.
        context: context.clone(),
        run,
    };
    let options = plan.options;
    let total = plan.steps.len();
    let mut failures = 0_usize;
    let mut last_failure = None;
    let mut dispatched = false;
    let mut one_shot = None;
    for (position, (who, kind)) in plan.steps.iter().enumerate() {
        let position = position + 1;
        if !options.quiet {
            reporter
                .send(
                    Some(RunReadout::Status(format!("Running {position}/{total}"))),
                    None,
                    false,
                    false,
                )
                .await;
        }
        let end = match kind {
            StepKind::Unconfigured => {
                reporter
                    .send(
                        Some(RunReadout::Status(String::from(outcome::CONFIGURE_ACTION))),
                        None,
                        false,
                        false,
                    )
                    .await;
                StepEnd::Failed
            }
            StepKind::Wait(duration) => {
                tokio::time::sleep(*duration).await;
                StepEnd::Ok(None)
            }
            StepKind::Condition => {
                match ask(&inbox, &context, run, StepRequest::Condition { who: *who }).await {
                    Some(StepReply::Condition(true)) => StepEnd::Ok(None),
                    Some(StepReply::Condition(false)) => StepEnd::ConditionNotMet,
                    _ => StepEnd::Stale,
                }
            }
            StepKind::Press {
                handler,
                release_on_abort,
                press_release,
                ..
            } => {
                let edges: &[Edge] = if *handler {
                    &[Edge::Down, Edge::Up]
                } else {
                    &[Edge::Down]
                };
                press(
                    &services,
                    &inbox,
                    &context,
                    run,
                    *who,
                    edges,
                    PressOptions {
                        press_release: *press_release,
                        timeout: options.step_timeout,
                        release_on_abort: *release_on_abort,
                    },
                )
                .await
            }
        };
        match end {
            StepEnd::Ok(result) => {
                if options.quiet {
                    one_shot = result.map(|text| RunReadout::OneShot { who: *who, text });
                }
                if let StepKind::Press {
                    dispatch_only: true,
                    ..
                } = kind
                {
                    dispatched = true;
                }
            }
            StepEnd::Stale => return,
            StepEnd::ConditionNotMet => {
                let text = format!("Condition not met at {position}");
                reporter
                    .send(Some(RunReadout::Status(text)), Some(*who), true, false)
                    .await;
                return;
            }
            StepEnd::Failed | StepEnd::TimedOut => {
                failures += 1;
                last_failure = Some(*who);
                if options.stop_on_failure {
                    let text = failure_report(kind, &end, options.quiet, position);
                    reporter
                        .send(Some(RunReadout::Status(text)), Some(*who), true, false)
                        .await;
                    return;
                }
            }
        }
        if let StepKind::Press { after, .. } = kind
            && position < total
            && !after.is_zero()
        {
            tokio::time::sleep(*after).await;
        }
    }
    let final_report = final_report(options.quiet, failures > 0, dispatched);
    reporter
        .send(
            final_report.text.map(RunReadout::Status).or(one_shot),
            last_failure,
            true,
            final_report.complete,
        )
        .await;
}

/// A quiet run reports only "Failed"; configured interactive runs
/// identify the step and whether it stopped or timed out.
fn failure_report(kind: &StepKind, end: &StepEnd, quiet: bool, position: usize) -> String {
    if matches!(kind, StepKind::Unconfigured) {
        String::from(outcome::CONFIGURE_ACTION)
    } else if quiet {
        String::from(outcome::FAILED)
    } else if matches!(end, StepEnd::TimedOut) {
        format!("Timed out at {position}")
    } else {
        format!("Stopped at {position}")
    }
}

struct RunReporter {
    inbox: mpsc::Sender<Request>,
    context: ContextId,
    run: u64,
}

impl RunReporter {
    async fn send(
        &self,
        text: Option<RunReadout>,
        failed_who: Option<Who>,
        last: bool,
        complete: bool,
    ) {
        let _ = self
            .inbox
            .send(Request::RunReport {
                // clone: each queued report owns its context identifier.
                context: self.context.clone(),
                run: self.run,
                report: text,
                failed_who,
                last,
                complete,
            })
            .await;
    }
}

/// A run's last report: a quiet run says
/// only "Failed" or clears; else `Complete` or `Complete · failures`, then
/// `· dispatched` when a desktop step only dispatched.
fn final_report(quiet: bool, failed: bool, dispatched: bool) -> FinalReport {
    if quiet {
        return FinalReport {
            text: failed.then(|| String::from(outcome::FAILED)),
            complete: false,
        };
    }
    let mut text = String::from(if failed {
        "Complete · failures"
    } else {
        "Complete"
    });
    if dispatched {
        text.push_str(" · dispatched");
    }
    FinalReport {
        text: Some(text),
        complete: true,
    }
}

/// A run's final presentation and whether it is the expiring completion.
struct FinalReport {
    text: Option<String>,
    complete: bool,
}

/// One press of one step: its edges, with the press-to-release delay
/// before the release; each edge under the step timeout.
async fn press(
    services: &HostServices,
    inbox: &mpsc::Sender<Request>,
    context: &ContextId,
    run: u64,
    who: Who,
    edges: &[Edge],
    options: PressOptions,
) -> StepEnd {
    // Armed from the moment the run sends a plugin child's `keyDown` until
    // it sends the matching `keyUp`; dropped armed, it asks the actor for
    // that release. A cancel or timeout anywhere in between, the press wait
    // or an unanswered `keyUp` request included, therefore still releases.
    let mut release = ReleaseGuard {
        // clone: the cancellation guard must retain a sender while the press future runs.
        inbox: inbox.clone(),
        // clone: the cancellation guard owns the context needed for a deferred release.
        context: context.clone(),
        who,
        armed: false,
    };
    let mut one_shot = None;
    for &edge in edges {
        if edge == Edge::Up && !options.press_release.is_zero() {
            tokio::time::sleep(options.press_release).await;
        }
        let step = async {
            match ask(inbox, context, run, StepRequest::Edge { who, edge }).await {
                Some(StepReply::Done(Ok(_))) => StepEnd::Ok(None),
                Some(StepReply::Done(Err(_))) => StepEnd::Failed,
                // The run makes the step's audio request itself.
                Some(StepReply::Audio {
                    operation,
                    arguments,
                }) => match services.audio(operation, arguments).await {
                    Ok(_) => StepEnd::Ok(None),
                    Err(_) => StepEnd::Failed,
                },
                // The run makes the step's write itself and awaits it, so a
                // failure stops the run and no late outcome overwrites its
                // final report. Only the step timeout bounds it: an
                // unanswered write reads "Timed out at i", whatever that
                // timeout.
                Some(StepReply::Write(write)) => {
                    // The actor accepted the edge and the run sends it now,
                    // before its next suspension: a sent `keyDown` owes a
                    // `keyUp`, and a sent `keyUp` settles it.
                    if options.release_on_abort {
                        release.armed = edge == Edge::Down;
                    }
                    let brightness = brightness_request(write.then, &write.arguments);
                    // A step timeout or a cancelled run drops this future
                    // before the answer: the guard then reports the write
                    // as failed, so its effects (a pending brightness) end
                    let mut guard = Unanswered {
                        // clone: the guard reports through its own sender.
                        inbox: inbox.clone(),
                        answer: Some(Request::RunWritten {
                            context: write.context,
                            who: write.who,
                            then: write.then,
                            brightness,
                            ok: false,
                        }),
                    };
                    let result = services
                        .call_within(write.service, write.operation, write.arguments, None)
                        .await;
                    log_write_outcome(
                        write.service,
                        write.operation,
                        write.action_id.as_deref(),
                        &result,
                    );
                    let ok = !write_failed(write.then, &result);
                    if let Some(Request::RunWritten { ok: answered, .. }) = &mut guard.answer {
                        *answered = ok;
                    }
                    if let Some(answer) = guard.answer.take() {
                        let _ = inbox.send(answer).await;
                    }
                    if ok {
                        StepEnd::Ok(
                            result
                                .ok()
                                .and_then(|value| write.then.one_shot_result(&value)),
                        )
                    } else {
                        StepEnd::Failed
                    }
                }
                _ => StepEnd::Stale,
            }
        };
        match tokio::time::timeout(options.timeout, step).await {
            Err(_) => return StepEnd::TimedOut,
            Ok(StepEnd::Ok(result)) => {
                one_shot = result.or(one_shot);
            }
            Ok(end) => {
                if edge == Edge::Down {
                    release.armed = false;
                }
                return end;
            }
        }
    }
    release.armed = false;
    StepEnd::Ok(one_shot)
}

struct PressOptions {
    press_release: Duration,
    timeout: Duration,
    release_on_abort: bool,
}

struct ReleaseGuard {
    inbox: mpsc::Sender<Request>,
    context: ContextId,
    who: Who,
    armed: bool,
}

impl Drop for ReleaseGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.inbox.try_send(Request::Release {
                // clone: the queued release owns its context after the guard is dropped.
                context: self.context.clone(),
                who: self.who,
            });
        }
    }
}

/// A run's write still unanswered when its future is dropped: reported to
/// the actor as failed (fire-and-forget).
struct Unanswered {
    inbox: mpsc::Sender<Request>,
    answer: Option<Request>,
}

impl Drop for Unanswered {
    fn drop(&mut self) {
        if let Some(answer) = self.answer.take() {
            let _ = self.inbox.try_send(answer);
        }
    }
}

async fn ask(
    inbox: &mpsc::Sender<Request>,
    context: &ContextId,
    run: u64,
    step: StepRequest,
) -> Option<StepReply> {
    let (reply, answer) = oneshot::channel();
    inbox
        .send(Request::Step {
            context: context.to_owned(),
            run,
            step,
            reply,
        })
        .await
        .ok()?;
    answer.await.ok()
}

#[cfg(test)]
mod tests;
