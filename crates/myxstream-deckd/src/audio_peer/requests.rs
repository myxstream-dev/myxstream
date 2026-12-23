//! Audio capability dispatch and connection-scoped level subscriptions.

use std::sync::Arc;

use tokio::sync::Notify;

use super::{
    ActionError, BTreeMap, BTreeSet, CapabilityRequest, ClientError, Command, Diagnostics, Failure,
    GENERATION_CHANGED, LevelSource, LevelTarget, LinkStatus, MAX_LEVEL_SOURCES, MeasuredLevel,
    MeterSelectedParams, Ordering, Reason, SelectableSourceInput, Session, Subscriber, TargetId,
    UniqueVec, capability, control, latest_channel, meter, oneshot, publish_link, resync_failure,
    sanitise_for_display, upsert, watch,
};

pub(super) enum CommandResult {
    Continue { changed: bool },
    Stop(oneshot::Sender<()>),
    Failed(Failure),
}

pub(super) async fn apply_command(
    session: &mut Session,
    subscribers: &mut BTreeMap<u64, Subscriber>,
    next_subscriber: &mut u64,
    level_closed: &Arc<Notify>,
    command: Command,
    link: &watch::Sender<LinkStatus>,
    diagnostics: &Diagnostics,
) -> CommandResult {
    match command {
        Command::Invoke {
            generation,
            request,
            reply,
        } => {
            if generation != session.generation {
                diagnostics
                    .requests_refused_generation
                    .fetch_add(1, Ordering::Relaxed);
                let _ignored = reply.send(Err(capability(GENERATION_CHANGED)));
                return CommandResult::Continue { changed: false };
            }
            let call = match AudioCall::decode(request) {
                Ok(call) => call,
                Err(message) => {
                    let _ignored = reply.send(Err(capability(message)));
                    return CommandResult::Continue { changed: false };
                }
            };
            diagnostics
                .requests_dispatched
                .fetch_add(1, Ordering::Relaxed);
            let started = std::time::Instant::now();
            let result = dispatch(session, call).await;
            diagnostics.observe_request(started.elapsed());
            match result {
                Ok((value, changed)) => {
                    diagnostics
                        .requests_completed
                        .fetch_add(1, Ordering::Relaxed);
                    let _ignored = reply.send(Ok(value));
                    CommandResult::Continue { changed }
                }
                Err(CallFailure::Rpc(error)) => {
                    diagnostics.requests_failed.fetch_add(1, Ordering::Relaxed);
                    let message = sanitise_for_display(error.message_text()).into_owned();
                    let _ignored = reply.send(Err(capability(&message)));
                    CommandResult::Continue { changed: false }
                }
                Err(CallFailure::Link(failure)) => {
                    diagnostics.requests_failed.fetch_add(1, Ordering::Relaxed);
                    publish_link(link, session.generation, failure);
                    let _ignored = reply.send(Err(capability(failure.text())));
                    CommandResult::Failed(failure)
                }
            }
        }
        Command::AddLevel {
            generation,
            source,
            reply,
        } => {
            if generation != session.generation {
                diagnostics
                    .requests_refused_generation
                    .fetch_add(1, Ordering::Relaxed);
                let _ignored = reply.send(Err(capability(GENERATION_CHANGED)));
                return CommandResult::Continue { changed: false };
            }
            // Fold any pending closures into the selection for this addition.
            prune_closed_levels(subscribers);
            let distinct = subscribers
                .values()
                .map(|subscriber| &subscriber.source)
                .collect::<BTreeSet<_>>();
            if distinct.len() >= MAX_LEVEL_SOURCES && !distinct.contains(&source) {
                let _ignored = reply.send(Err(capability(
                    "Audio feedback supports at most 64 level sources",
                )));
                return CommandResult::Continue { changed: false };
            }
            *next_subscriber = next_subscriber.wrapping_add(1);
            let id = *next_subscriber;
            let (frames, receiver) = latest_channel(level_closed);
            subscribers.insert(id, Subscriber { source, frames });
            match update_selection(session, subscribers, diagnostics).await {
                Ok(()) => {
                    let _ignored = reply.send(Ok(receiver));
                    CommandResult::Continue { changed: false }
                }
                Err(failure) => {
                    subscribers.remove(&id);
                    let _ignored = reply.send(Err(capability(failure.text())));
                    CommandResult::Failed(failure)
                }
            }
        }
        Command::Stop(reply) => CommandResult::Stop(reply),
    }
}

enum CallFailure {
    Rpc(myxstream_ipc::error::RpcError),
    Link(Failure),
}

/// One admitted mutation, decoded once before it is counted
/// and dispatched.
enum AudioCall {
    Adjust(control::AdjustParams),
    SetVolume(control::SetVolumeParams),
    ToggleMute(control::TargetParams),
    SetMute(control::SetMuteParams),
}

impl AudioCall {
    /// An unknown operation is refused before its arguments are read;
    /// arguments its params type does not admit get the second text.
    fn decode(request: CapabilityRequest) -> Result<Self, &'static str> {
        let arguments = serde_json::Value::Object(request.arguments);
        let call = match request.operation.as_str() {
            "control.adjust" => serde_json::from_value(arguments).map(Self::Adjust),
            "control.setVolume" => serde_json::from_value(arguments).map(Self::SetVolume),
            "control.toggleMute" => serde_json::from_value(arguments).map(Self::ToggleMute),
            "control.setMute" => serde_json::from_value(arguments).map(Self::SetMute),
            _ => return Err("Unsupported audio operation"),
        };
        call.map_err(|_| "Invalid audio operation arguments")
    }
}

async fn dispatch(
    session: &mut Session,
    call: AudioCall,
) -> Result<(serde_json::Value, bool), CallFailure> {
    macro_rules! call {
        ($method:ty, $params:expr) => {{
            let params = $params;
            let result = session
                .connection
                .call::<$method>(&params)
                .await
                .map_err(call_failure)?;
            if result.control.target() != &params.target.0 {
                return Err(CallFailure::Link(Failure::InvalidResponse));
            }
            let value = serde_json::to_value(&result)
                .map_err(|_| CallFailure::Link(Failure::InvalidResponse))?;
            let changed = upsert(session, result.revision, result.control);
            Ok((value, changed))
        }};
    }
    match call {
        AudioCall::Adjust(params) => call!(control::Adjust, params),
        AudioCall::SetVolume(params) => call!(control::SetVolume, params),
        AudioCall::ToggleMute(params) => call!(control::ToggleMute, params),
        AudioCall::SetMute(params) => call!(control::SetMute, params),
    }
}

fn call_failure(error: ClientError) -> CallFailure {
    match error {
        ClientError::Rpc(error) => CallFailure::Rpc(error),
        ClientError::DaemonUnavailable(Reason::Timeout | Reason::WentAway) => {
            CallFailure::Link(Failure::Unconfirmed)
        }
        ClientError::DaemonUnavailable(Reason::InvalidReply) => {
            CallFailure::Link(Failure::InvalidResponse)
        }
        ClientError::DaemonUnavailable(Reason::Incompatible) => {
            CallFailure::Link(Failure::Incompatible)
        }
        ClientError::DaemonUnavailable(Reason::NotRunning) => {
            CallFailure::Link(Failure::Disconnected)
        }
        _ => CallFailure::Link(Failure::Unavailable),
    }
}

pub(super) fn selected_sources(
    subscribers: &BTreeMap<u64, Subscriber>,
) -> Result<Vec<SelectableSourceInput>, Failure> {
    let sources: BTreeSet<LevelSource> = subscribers
        .values()
        .map(|subscriber| subscriber.source.clone()) // clone: the wire request owns its typed source set.
        .collect();
    let sources = sources
        .into_iter()
        .map(|source| SelectableSourceInput::new(source).ok_or(Failure::Unavailable))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(sources)
}

pub(super) async fn update_selection(
    session: &Session,
    subscribers: &BTreeMap<u64, Subscriber>,
    diagnostics: &Diagnostics,
) -> Result<(), Failure> {
    let sources =
        UniqueVec::new(selected_sources(subscribers)?).map_err(|_| Failure::Unavailable)?;
    session
        .connection
        .call::<meter::Select>(&meter::SelectParams { sources })
        .await
        .map_err(resync_failure)?;
    diagnostics
        .level_selection_changes
        .fetch_add(1, Ordering::Relaxed);
    Ok(())
}

pub(super) fn deliver_levels(
    subscribers: &mut BTreeMap<u64, Subscriber>,
    frame: &MeterSelectedParams,
) -> bool {
    let readings = frame.readings.as_slice();
    let mut selection_changed = false;
    for (index, reading) in readings.iter().enumerate() {
        let source = reading.source.get();
        let rms = selected_to_f32(reading.rms.get());
        let last_reading = index + 1 == readings.len();
        selection_changed |= retain_levels(subscribers, |subscriber| {
            if subscriber.source == *source {
                subscriber.frames.send_replace(Ok(MeasuredLevel { rms }))
            } else {
                !last_reading || !subscriber.frames.is_closed()
            }
        });
    }
    selection_changed
}

pub(super) fn prune_closed_levels(subscribers: &mut BTreeMap<u64, Subscriber>) -> bool {
    retain_levels(subscribers, |subscriber| !subscriber.frames.is_closed())
}

/// Reports whether a source lost its last subscriber. Open frames allocate
/// no removal storage, and duplicate streams share one selected source.
fn retain_levels(
    subscribers: &mut BTreeMap<u64, Subscriber>,
    mut keep: impl FnMut(&Subscriber) -> bool,
) -> bool {
    let removed: Vec<_> = subscribers
        .extract_if(.., |_, subscriber| !keep(subscriber))
        .map(|(_, subscriber)| subscriber.source)
        .collect();
    removed.iter().any(|source| {
        !subscribers
            .values()
            .any(|subscriber| subscriber.source == *source)
    })
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the capability contract intentionally narrows a bounded 0..1 wire value to f32"
)]
fn selected_to_f32(value: f64) -> f32 {
    value as f32
}

pub(super) fn level_source(target: LevelTarget) -> Result<LevelSource, ActionError> {
    let id = |value: String| TargetId::new(value).map_err(|_| capability("Invalid audio target"));
    match target {
        LevelTarget::Input { channel_id } => Ok(LevelSource::Input {
            channel_id: id(channel_id)?,
        }),
        LevelTarget::Output { mix_id } => Ok(LevelSource::Output {
            mix_id: id(mix_id)?,
        }),
        LevelTarget::Send { channel_id, mix_id } => Ok(LevelSource::Mix {
            channel_id: id(channel_id)?,
            mix_id: id(mix_id)?,
        }),
    }
}
