//! Mutation queue coalescing and prepared-operation types.

use super::{
    ActorMessage, AudioError, BackendJob, Command, CommitResult, DeviceRead, Edit, Pending, Reply,
    VecDeque,
};

/// Background entries coalesce in place by `(kind, key)`. Client commands
/// retain arrival order. A physical-volume adjustment that matches the last
/// queued client request, in the same direction, joins that request's write
/// even when background entries lie between them, and every reply is
/// retained in order.
#[expect(
    clippy::too_many_lines,
    reason = "one queue admission function keeps all coalescing and foreground-order rules together"
)]
pub(super) fn enqueue(queue: &mut VecDeque<ActorMessage>, command: ActorMessage) {
    let mut command = command;
    if let ActorMessage::Request(incoming) = &mut command
        && let Edit::ControlAdjust {
            params,
            sink: Some(_),
            deltas,
        } = &mut incoming.edit
        && let Some(ActorMessage::Request(existing)) = queue.iter_mut().rev().find(|message| {
            matches!(
                message,
                ActorMessage::Request(Command { reply: Some(_), .. })
            )
        })
        && let Edit::ControlAdjust {
            params: existing_params,
            sink: Some(_),
            deltas: existing_deltas,
        } = &mut existing.edit
        && existing_params.target == params.target
        && existing_params.require_physical.unwrap_or(false)
            == params.require_physical.unwrap_or(false)
        && same_direction(existing_deltas, deltas)
    {
        existing_deltas.append(deltas);
        if let Some(reply) = incoming.reply.take() {
            if let Some(existing_reply) = &mut existing.reply {
                existing_reply.append(reply);
            } else {
                existing.reply = Some(reply);
            }
        }
        return;
    }
    if let ActorMessage::Request(Command { edit: Edit::ReapplyHost(key), .. }) = &command
        && let Some(existing) = queue.iter_mut().find(
            |queued| matches!(queued, ActorMessage::Request(Command { edit: Edit::ReapplyHost(queued_key), .. }) if queued_key == key),
        )
    {
        *existing = command;
        return;
    }
    if matches!(
        &command,
        ActorMessage::Request(Command {
            edit: Edit::ReconcilePins(_),
            ..
        })
    ) && let Some(existing) = queue.iter_mut().find(|queued| {
        matches!(
            queued,
            ActorMessage::Request(Command {
                edit: Edit::ReconcilePins(_),
                ..
            })
        )
    }) {
        *existing = command;
        return;
    }
    if let ActorMessage::Request(Command {
        edit: Edit::SetDuckingGain(key, _),
        ..
    }) = &command
        && let Some(existing) = queue.iter_mut().find(|queued| {
            matches!(queued, ActorMessage::Request(Command { edit: Edit::SetDuckingGain(queued_key, _), .. }) if queued_key == key)
        })
    {
        *existing = command;
        return;
    }
    if let ActorMessage::Request(Command {
        edit: Edit::SetLoudnessGain(mix_id, _),
        ..
    }) = &command
        && let Some(existing) = queue.iter_mut().find(|queued| {
            matches!(queued, ActorMessage::Request(Command { edit: Edit::SetLoudnessGain(queued_id, _), .. }) if queued_id == mix_id)
        })
    {
        *existing = command;
        return;
    }
    if let ActorMessage::Request(Command {
        edit: Edit::ReconcileOutputs(newer),
        ..
    }) = &mut command
        && let Some(ActorMessage::Request(Command {
            edit: Edit::ReconcileOutputs(existing),
            ..
        })) = queue.iter_mut().find(|queued| {
            matches!(
                queued,
                ActorMessage::Request(Command {
                    edit: Edit::ReconcileOutputs(_),
                    ..
                })
            )
        })
    {
        // The first baseline and newest observation describe the complete
        // edge. Replacing the entry would turn A→B followed by B→B into a
        // no-op and permanently lose follow-default.
        existing.default.clone_from(&newer.default);
        existing.sinks.clone_from(&newer.sinks);
        existing.streams.clone_from(&newer.streams);
        existing
            .known_sink_names
            .clone_from(&newer.known_sink_names);
        if newer.sources.is_some() {
            existing.sources.clone_from(&newer.sources);
        }
        // The newer paired device read is the only
        // carrier of a hot-plugged sink's membership; dropping it lost the
        // sink's publication. An older read is kept when the newer has none.
        if let Some(read) = newer.device_read.take() {
            existing.device_read = Some(read);
        }
        return;
    }
    if let ActorMessage::Request(Command {
        edit: Edit::ObserveDevices(incoming),
        ..
    }) = &command
        && let Some(ActorMessage::Request(Command {
            edit: Edit::ObserveDevices(existing),
            ..
        })) = queue.iter_mut().find(|queued| {
            matches!(
                queued,
                ActorMessage::Request(Command {
                    edit: Edit::ObserveDevices(_),
                    ..
                })
            )
        })
    {
        if incoming.complete || !existing.complete {
            *existing = DeviceRead {
                // A failed newer sink read keeps the queued rows, so it keeps
                // their start order too.
                seq: if incoming.devices.is_some() {
                    incoming.seq
                } else {
                    existing.seq
                },
                epoch: incoming.epoch,
                complete: incoming.complete,
                devices: incoming
                    .devices
                    .clone() // clone: the queued full read owns the replacement cache.
                    .or_else(|| existing.devices.clone()), // clone: a failed newer component retains the queued successful one.
                inputs: incoming
                    .inputs
                    .clone() // clone: the queued full read owns the replacement input cache.
                    .or_else(|| existing.inputs.clone()), // clone: a failed newer component retains the queued successful one.
                sinks: incoming
                    .sinks
                    .clone() // clone: startup-only policy rows remain structurally complete when coalesced.
                    .or_else(|| existing.sinks.clone()), // clone: a failed newer component retains queued startup rows.
            };
        }
        return;
    }
    if matches!(
        &command,
        ActorMessage::Request(Command { reply: Some(_), .. })
    ) {
        let position = queue
            .iter()
            .position(|message| {
                matches!(message, ActorMessage::Request(Command { reply: None, .. }))
            })
            .unwrap_or(queue.len());
        queue.insert(position, command);
    } else {
        queue.push_back(command);
    }
}

pub(super) fn same_direction(existing: &[f64], incoming: &[f64]) -> bool {
    let left = existing.iter().copied().find(|value| *value != 0.0);
    let right = incoming.iter().copied().find(|value| *value != 0.0);
    left.zip(right)
        .is_none_or(|(left, right)| left.is_sign_positive() == right.is_sign_positive())
}

/// Neumaier (compensated) summation, the batch sum:
/// preserve every held-key delta until the one physical write is formed.
pub(super) fn accurate_sum(values: &[f64]) -> f64 {
    let mut sum = 0.0;
    let mut correction = 0.0;
    for value in values {
        let next = sum + value;
        correction += if sum.abs() >= value.abs() {
            (sum - next) + value
        } else {
            (value - next) + sum
        };
        sum = next;
    }
    let total = sum + correction;
    if total.is_finite() {
        total
    } else {
        values
            .iter()
            .copied()
            .find(|value| *value != 0.0)
            .map_or(1.0e308, |value| value.signum() * 1.0e308)
    }
}

/// Criterion entry point for the exact held-volume merge primitive used by
/// the actor. Keeping the wrapper here prevents the benchmark from drifting
/// to an approximation of the product batching rule.
#[cfg(feature = "bench")]
pub(crate) fn benchmark_held_volume_batch(existing: &[f64], incoming: &[f64]) -> (bool, f64) {
    (
        same_direction(existing, incoming),
        accurate_sum(
            existing
                .iter()
                .chain(incoming)
                .copied()
                .collect::<Vec<_>>()
                .as_slice(),
        ),
    )
}

/// Controller writes and other admitted work alternate when both classes are
/// queued. This preserves foreground FIFO within its class while ensuring a
/// sustained request stream cannot starve the 50 ms controller class (and
/// sustained controller movement cannot starve clients).
pub(super) fn pop_next(
    queue: &mut VecDeque<ActorMessage>,
    controller_turn: &mut bool,
) -> Option<ActorMessage> {
    let controller = queue.iter().position(|message| {
        matches!(
            message,
            ActorMessage::Request(Command {
                edit: Edit::SetDuckingGain(..) | Edit::SetLoudnessGain(..),
                ..
            })
        )
    });
    let foreground = queue.iter().position(|message| {
        !matches!(
            message,
            ActorMessage::Request(Command {
                edit: Edit::SetDuckingGain(..) | Edit::SetLoudnessGain(..),
                ..
            })
        )
    });
    let index = match (controller, foreground) {
        (Some(controller), Some(foreground)) => {
            let selected = if *controller_turn {
                controller
            } else {
                foreground
            };
            *controller_turn = !*controller_turn;
            selected
        }
        (Some(controller), None) => controller,
        (None, Some(foreground)) => foreground,
        (None, None) => return None,
    };
    queue.remove(index)
}

pub(super) fn is_controller_edit(edit: &Edit) -> bool {
    matches!(edit, Edit::SetDuckingGain(..) | Edit::SetLoudnessGain(..))
}

pub(super) fn pop_controller(queue: &mut VecDeque<ActorMessage>) -> Option<ActorMessage> {
    let index = queue.iter().position(|message| {
        matches!(message, ActorMessage::Request(Command { edit, .. }) if is_controller_edit(edit))
    })?;
    queue.remove(index)
}

pub(super) enum Prepared {
    Immediate(Option<Reply>, Result<CommitResult, AudioError>),
    Job(BackendJob, Box<Pending>),
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) enum EntityKey {
    Channel(String),
    Mix(String),
    Profile(String),
}
