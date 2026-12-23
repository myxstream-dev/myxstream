//! Bounded external effects for a confirmed Control Test.

use std::time::Duration;

use myxstream_actions::{
    Controller, Settings,
    provider::{ConfirmedTest, ControlTestFailure},
};
use serde_json::Value;
use tokio::{sync::oneshot, task::JoinHandle};

use super::{
    Actor, Edge,
    gestures::target_arguments,
    outcome,
    run::{Planned, text, volume},
    services::{self, HostServices, Service, ops},
};
use crate::manifests::ActionKind;

pub(crate) enum TestPlan {
    Audio {
        operation: &'static str,
        arguments: Settings,
        restore_mute: bool,
    },
    Desktop {
        operation: &'static str,
        arguments: Settings,
    },
}

pub(super) struct RunningTest {
    target: Option<Settings>,
    pub(super) task: JoinHandle<()>,
}

pub(super) fn confirms_desktop(kind: ActionKind, controller: Controller) -> bool {
    controller == Controller::Keypad
        && matches!(
            kind,
            ActionKind::Url
                | ActionKind::HotkeySwitch
                | ActionKind::Shortcut
                | ActionKind::File
                | ActionKind::Application
                | ActionKind::Close
                | ActionKind::Text
                | ActionKind::Command
                | ActionKind::DesktopIntegration
                | ActionKind::AiUsage
        )
}

pub(super) fn plan(
    kind: ActionKind,
    controller: Controller,
    settings: &Settings,
    direction: i32,
    initial_state: u16,
) -> Result<TestPlan, ControlTestFailure> {
    match kind {
        ActionKind::AudioVolume => {
            let edge = if controller == Controller::Encoder {
                Edge::Rotate {
                    ticks: direction,
                    fine: false,
                }
            } else {
                Edge::Down
            };
            match volume(settings, edge) {
                Planned::Audio {
                    operation,
                    arguments,
                    ..
                } => Ok(TestPlan::Audio {
                    operation,
                    arguments,
                    restore_mute: false,
                }),
                Planned::Done(_) => Err(ControlTestFailure::TargetUnavailable),
            }
        }
        ActionKind::AudioMute => {
            let target = settings
                .get("target")
                .and_then(Value::as_object)
                .ok_or(ControlTestFailure::TargetUnavailable)?;
            let mut arguments = target_arguments(target);
            let restore_mute = text(settings, "behaviour") == "momentary";
            let operation = if restore_mute {
                arguments.insert("muted".into(), Value::Bool(true));
                ops::audio::SET_MUTE
            } else {
                ops::audio::TOGGLE_MUTE
            };
            Ok(TestPlan::Audio {
                operation,
                arguments,
                restore_mute,
            })
        }
        kind if confirms_desktop(kind, controller) => {
            Actor::control_test_desktop(kind, settings, initial_state)
                .map(|(operation, arguments)| TestPlan::Desktop {
                    operation,
                    arguments,
                })
                .ok_or(ControlTestFailure::DesktopUnavailable)
        }
        _ => Err(ControlTestFailure::TargetUnavailable),
    }
}

impl Actor {
    pub(super) async fn start_control_test(
        &mut self,
        plan: TestPlan,
        reply: oneshot::Sender<Result<ConfirmedTest, ControlTestFailure>>,
    ) {
        if let Some(test) = &self.running_test
            && !test.task.is_finished()
        {
            let _ = reply.send(Err(ControlTestFailure::TargetHeld));
            return;
        }
        if let Some(previous) = self.running_test.take() {
            let _ = previous.task.await;
        }
        let target = match &plan {
            TestPlan::Audio { arguments, .. } => {
                arguments.get("target").and_then(Value::as_object).cloned()
            }
            TestPlan::Desktop { .. } => None,
        };
        if target
            .as_ref()
            .is_some_and(|target| !self.holds_of(target, None).is_empty())
        {
            let _ = reply.send(Err(ControlTestFailure::TargetHeld));
            return;
        }
        let services = self.services.clone(); // clone: the actor-owned test must finish if the caller disconnects.
        let task = tokio::spawn(async move {
            let _ = reply.send(execute(&services, plan).await);
        });
        self.running_test = Some(RunningTest { target, task });
    }

    pub(super) fn testing_audio_target(&self, target: &Settings) -> bool {
        self.running_test.as_ref().is_some_and(|test| {
            !test.task.is_finished()
                && test
                    .target
                    .as_ref()
                    .is_some_and(|held| services::same_target(held, target))
        })
    }
}

async fn execute(
    services: &HostServices,
    plan: TestPlan,
) -> Result<ConfirmedTest, ControlTestFailure> {
    let summary = match plan {
        TestPlan::Audio {
            operation,
            mut arguments,
            restore_mute,
        } => {
            if !services.rows().connected {
                return Err(ControlTestFailure::AudioDisconnected);
            }
            let answer = if restore_mute {
                services.audio(operation, arguments.clone()).await // clone: the restore needs the same target.
            } else {
                services
                    .audio(operation, std::mem::take(&mut arguments))
                    .await
            }
            .map_err(|failure| audio_failure(&failure))?;
            if restore_mute {
                let previous = answer
                    .get("previousMuted")
                    .and_then(Value::as_bool)
                    .ok_or(ControlTestFailure::AudioUnconfirmed)?;
                tokio::time::sleep(Duration::from_millis(500)).await;
                arguments.insert("muted".into(), Value::Bool(previous));
                services
                    .audio(operation, arguments)
                    .await
                    .map_err(|failure| audio_failure(&failure))?;
                String::from("Mute test confirmed · previous mute restored")
            } else if operation == ops::audio::TOGGLE_MUTE {
                match answer.pointer("/control/muted").and_then(Value::as_bool) {
                    Some(true) => String::from("Mute test confirmed · target is muted"),
                    Some(false) => String::from("Mute test confirmed · target is unmuted"),
                    None => String::from("Mute test confirmed"),
                }
            } else {
                let name = answer
                    .pointer("/control/name")
                    .and_then(Value::as_str)
                    .ok_or(ControlTestFailure::AudioUnconfirmed)?;
                let volume = answer
                    .pointer("/control/volume")
                    .and_then(Value::as_f64)
                    .ok_or(ControlTestFailure::AudioUnconfirmed)?;
                format!(
                    "Volume test confirmed · {name} is at {:.0} %",
                    volume * 100.0
                )
            }
        }
        TestPlan::Desktop {
            operation,
            arguments,
        } => {
            services
                .call(Service::Desktop, operation, arguments)
                .await
                .map_err(|_| ControlTestFailure::DesktopUnavailable)?;
            String::from("Desktop test confirmed")
        }
    };
    Ok(ConfirmedTest {
        summary,
        changed_external_state: true,
    })
}

fn audio_failure(failure: &str) -> ControlTestFailure {
    match failure {
        outcome::AUDIO_DISCONNECTED => ControlTestFailure::AudioDisconnected,
        services::AUDIO_UNCONFIRMED | "Audio operation unconfirmed; it will not be retried" => {
            ControlTestFailure::AudioUnconfirmed
        }
        _ => ControlTestFailure::TargetUnavailable,
    }
}
