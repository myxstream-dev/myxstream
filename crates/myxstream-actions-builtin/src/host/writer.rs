//! Ordered host writes and their effects on actor state.

use myxstream_actions::{ContextId, DeviceId, Settings};
use serde_json::{Map, Value};
use tokio::sync::mpsc;

use super::services::Service;
use super::{
    Actor, HostServices, Request, Who, gestures, observed_live_failure, outcome, services,
};
use crate::manifests::{self, ids};

/// What a write's outcome does to its slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Then {
    /// Reconcile an applied brightness; presentation follows the live host
    /// snapshot instead of retaining a per-control report.
    Brightness,
    /// Clear a previous report on success; the live snapshot owns the text.
    Live,
    /// Report the reply's text, or clear the report.
    Text,
    /// Report only a failure.
    Failure,
    /// Nothing reported (a sound).
    Quiet,
    /// A Timer sound reports a refusal and clears its pending expiry write.
    TimerSound,
    /// On success move the control's state; report a failure.
    State(u16),
    /// Report `HTTP <code>` (Website's GET).
    Http,
    /// Report "Not running" when nothing was asked to close.
    Closed,
}

impl Then {
    pub(super) fn one_shot_result(self, value: &Value) -> Option<String> {
        match self {
            Self::Http => Some(value.as_i64().map_or_else(
                || String::from(outcome::ACTION_FAILED),
                |code| format!("HTTP {code}"),
            )),
            Self::Closed if value.as_u64() == Some(0) => Some(String::from(outcome::NOT_RUNNING)),
            _ => None,
        }
    }
}

/// Whether one host write is a failed action. Website GET status handling
/// is shared by direct writes and container-run writes.
pub(super) fn write_failed(then: Then, result: &Result<Value, String>) -> bool {
    result.is_err()
        || (then == Then::Http
            && result
                .as_ref()
                .ok()
                .and_then(Value::as_u64)
                .is_some_and(|code| (400..=599).contains(&code)))
}

fn virtual_deck_failure(text: &str) -> &'static str {
    let text = text.to_ascii_lowercase();
    if text.contains("state could not be inspected")
        || text.contains("process could not be inspected")
    {
        "Could not inspect virtual deck"
    } else if text.contains("exited before it started") || text.contains("exited during start-up") {
        "Virtual deck stopped during start"
    } else if text.contains("did not start within") {
        "Virtual deck start timed out"
    } else if text.contains("systemd could not start") {
        "Could not start virtual deck"
    } else if text.contains("service is unavailable")
        || text.contains("service did not become active")
    {
        "Virtual deck service unavailable"
    } else if text.contains("invalid state") || text.contains("invalid virtual deck state") {
        "Virtual deck state is invalid"
    } else {
        outcome::VIRTUAL_DECK_UNAVAILABLE
    }
}

/// One queued write.
#[derive(Debug)]
pub(crate) struct Write {
    pub(crate) context: ContextId,
    /// The control it is for (a `Then::State` moves its state).
    pub(crate) who: Who,
    pub(crate) service: Service,
    pub(crate) operation: &'static str,
    pub(crate) arguments: Map<String, Value>,
    pub(crate) then: Then,
    /// Provider action UUID, attached by the actor before the write leaves.
    pub(crate) action_id: Option<String>,
}

impl Write {
    pub(crate) fn new(
        context: &ContextId,
        who: Who,
        service: Service,
        operation: &'static str,
        arguments: Map<String, Value>,
        then: Then,
    ) -> Self {
        Self {
            context: context.to_owned(),
            who,
            service,
            operation,
            arguments,
            then,
            action_id: None,
        }
    }
}

/// The deck whose face and readout represent a targeted deck action. `all`
/// deliberately presents the key's own deck while applying to every deck.
pub(crate) fn target_device<'a>(own: &'a str, settings: &'a Settings) -> &'a str {
    match settings.get("device").and_then(Value::as_str) {
        Some(target) if !matches!(target, "" | "this" | "all") => target,
        _ => own,
    }
}

/// The decks and levels a brightness write names.
pub(crate) fn brightness_request(
    then: Then,
    arguments: &Map<String, Value>,
) -> Vec<(DeviceId, i64)> {
    if then != Then::Brightness {
        return Vec::new();
    }
    if let Some(targets) = arguments.get("targets").and_then(Value::as_array) {
        return targets
            .iter()
            .filter_map(|target| {
                let device = target.get("device").and_then(Value::as_str)?;
                let percent = target.get("percent").and_then(Value::as_i64)?;
                Some((DeviceId::new(device), percent))
            })
            .collect();
    }
    let Some(device) = arguments.get("device").and_then(Value::as_str) else {
        return Vec::new();
    };
    let Some(percent) = arguments.get("percent").and_then(Value::as_i64) else {
        return Vec::new();
    };
    vec![(DeviceId::new(device), percent)]
}

/// Record desktop-backed outcomes and Timer sound failures. Website calls
/// already have their completion event at the HTTP seam.
pub(crate) fn log_write_outcome(
    service: Service,
    operation: &str,
    action_id: Option<&str>,
    result: &Result<Value, String>,
) {
    if operation == services::ops::desktop::HTTP_GET {
        return;
    }
    if service == Service::Sound && action_id == Some(ids::DECK_TIMER) {
        if let Err(report) = result {
            tracing::warn!(
                target: "myxstream_actions_builtin::host",
                reason = outcome::failure_texts(report).0,
                "Timer sound failed"
            );
        }
        return;
    }
    if service != Service::Desktop {
        return;
    }
    let action_id = action_id.unwrap_or("unknown");
    match result {
        Ok(_) => tracing::debug!(
            target: "myxstream_actions_builtin::host",
            action_id,
            operation,
            outcome = "succeeded",
            "desktop action completed"
        ),
        Err(reason) => {
            tracing::warn!(
                target: "myxstream_actions_builtin::host",
                action_id,
                operation,
                reason = desktop_error_class(reason),
                report = outcome::failure_texts(reason).0,
                "desktop action failed"
            );
        }
    }
}

fn desktop_error_class(reason: &str) -> &'static str {
    if reason.starts_with("Required desktop tool is unavailable:") {
        "desktop tool unavailable"
    } else if reason.starts_with("Desktop tool refused input:") {
        "desktop tool input refused"
    } else if reason.starts_with("Desktop tool timed out:") {
        "desktop tool timed out"
    } else if reason.starts_with("Desktop tool failed:") {
        "desktop tool failed"
    } else if reason == "Desktop tool returned too much output" {
        "desktop tool returned too much output"
    } else {
        "desktop action refused"
    }
}

/// The writer task: performs writes in order, each bounded, and sends each
/// outcome back to the actor.
pub(super) async fn writer(
    services: HostServices,
    mut writes: mpsc::Receiver<Write>,
    inbox: mpsc::Sender<Request>,
) {
    while let Some(write) = writes.recv().await {
        let brightness = brightness_request(write.then, &write.arguments);
        let result = services
            .call(write.service, write.operation, write.arguments)
            .await;
        log_write_outcome(
            write.service,
            write.operation,
            write.action_id.as_deref(),
            &result,
        );
        let outcome = Request::Written {
            context: write.context,
            who: write.who,
            then: write.then,
            brightness,
            result,
        };
        if inbox.send(outcome).await.is_err() {
            return;
        }
    }
}

impl Actor {
    /// Queues one write; `false` when the writer's queue is full.
    pub(crate) fn write(
        &mut self,
        context: &ContextId,
        who: Who,
        service: Service,
        operation: &'static str,
        arguments: Map<String, Value>,
        then: Then,
    ) -> bool {
        self.submit(Write::new(
            context, who, service, operation, arguments, then,
        ))
    }

    /// Queues `write`, or captures it inside a run's step; `false` when the
    /// writer's queue is full.
    pub(crate) fn submit(&mut self, mut write: Write) -> bool {
        write.action_id = self.contexts.get(&write.context).map(|context| {
            gestures::child_of(context, write.who).map_or_else(
                || context.uuid.as_str().to_owned(),
                |child| child.uuid.as_str().to_owned(),
            )
        });
        if let Some(captured) = &mut self.run_writes {
            captured.push(write);
            return true;
        }
        self.writes.try_send(write).is_ok()
    }

    /// A write's outcome sets its slot's report.
    pub(super) fn on_written(
        &mut self,
        context: &ContextId,
        who: Who,
        then: Then,
        brightness: &[(DeviceId, i64)],
        result: Result<Value, String>,
    ) {
        self.answered(context, who, then, brightness, result.is_ok());
        let failed = write_failed(then, &result);
        if then == Then::TimerSound {
            if let Some(entry) = self.contexts.get_mut(context) {
                entry.memory.pending_timer_sound = false;
                entry.memory.report = result.err();
                entry.memory.report_failed = failed;
            }
            if failed {
                self.arm_face_failure(context, gestures::FaceFailureSource::Action(who));
            }
            self.cleanup_hidden_context(context);
            return;
        }
        let live_failure = (then == Then::Live && failed)
            .then(|| {
                self.contexts.get(context).and_then(|context| {
                    observed_live_failure(context, who, &self.services.snapshot())
                })
            })
            .flatten();
        let action_kind = self.contexts.get(context).and_then(|entry| {
            gestures::child_of(entry, who).map_or(Some(entry.kind), |child| child.kind)
        });
        if who == Who::Top
            && matches!(then, Then::Failure | Then::Text)
            && matches!(
                action_kind,
                Some(manifests::ActionKind::File | manifests::ActionKind::Command)
            )
        {
            self.probe(context, who);
        }
        let report = match (then, result) {
            (Then::Quiet, Err(text)) => {
                // The quiet writes are a sound and a plugin child's event
                // outside a run (a Dial Stack member's turn or touch, a
                // deferred release). A child's refusal is per-input detail.
                let plugin_child = self
                    .contexts
                    .get(context)
                    .and_then(|entry| gestures::child_of(entry, who))
                    .is_some_and(|child| child.external);
                if plugin_child {
                    tracing::debug!(
                        target: "myxstream_actions_builtin::host",
                        reason = %text, "plugin child event was not delivered",
                    );
                } else {
                    tracing::warn!(
                        target: "myxstream_actions_builtin::host",
                        reason = %text, "built-in sound did not play",
                    );
                }
                return;
            }
            (Then::TimerSound, _) | (Then::Quiet | Then::Failure | Then::State(_), Ok(_)) => return,
            (_, Err(text)) => Some(
                if action_kind == Some(manifests::ActionKind::VirtualToggle) {
                    virtual_deck_failure(&text).to_owned()
                } else {
                    text
                },
            ),
            (Then::Brightness | Then::Live, Ok(_)) => None,
            (Then::Text, Ok(value)) => value
                .as_str()
                .filter(|text| !text.is_empty())
                .map(str::to_owned),
            (Then::Http | Then::Closed, Ok(value)) => then.one_shot_result(&value),
        };
        let transient_result = report.is_some() && matches!(then, Then::Http | Then::Closed);
        if let Some(entry) = self.contexts.get_mut(context) {
            entry.memory.report = report;
            entry.memory.report_failed = failed;
            if then == Then::Live {
                entry.memory.live_failure = live_failure;
            }
        }
        if failed {
            self.arm_face_failure(context, gestures::FaceFailureSource::Action(who));
        } else if transient_result {
            self.arm_report_expiry(context);
        }
    }

    /// A run's write was answered: the run reports for itself, so only the
    /// other effects apply.
    pub(super) fn on_run_written(
        &mut self,
        context: &ContextId,
        who: Who,
        then: Then,
        brightness: &[(DeviceId, i64)],
        ok: bool,
    ) {
        self.answered(context, who, then, brightness, ok);
    }

    /// The effects of an answered write other than its report: its own
    /// requested brightness is no longer pending (the host published it
    /// before answering, or the write failed), and a
    /// successful `Then::State` moves the control's state.
    fn answered(
        &mut self,
        context: &ContextId,
        who: Who,
        then: Then,
        brightness: &[(DeviceId, i64)],
        ok: bool,
    ) {
        for (device, percent) in brightness {
            if self.pending_brightness.get(device) == Some(percent) {
                self.pending_brightness.remove(device);
            }
        }
        if let (Then::State(state), true) = (then, ok) {
            self.set_state(context, who, state);
        }
    }
}
