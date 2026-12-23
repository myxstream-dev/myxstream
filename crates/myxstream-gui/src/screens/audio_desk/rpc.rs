//! The desk's calls: typed params for each
//! gesture, and the tasks that send them on the current link.
//!
//! Every reply is answered by the notifications queued before it,
//! so only success or failure comes back to the desk; a
//! failure shows the error toast without disconnecting.

use iced::Task;
use myxstream_ipc::client::Method;
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::audio::effect::{self, EffectInput, EffectList, EffectParameters};
use myxstream_ipc::dto::audio::model::{
    AttenuationDb, DuckingAttackMs, DuckingHoldMs, DuckingReleaseMs, LimiterInput, LoudnessInput,
    ThresholdDbfs,
};
use myxstream_ipc::dto::audio::values::{
    AppKey, AppKeyInput, AtLeastOne, Balance, BoostDb, CeilingDbtpRange, ChannelIcon, DelayMs,
    DeviceIcon, LimiterReleaseMsRange, NodeName, NodeText, Pins, PinsInput, ProfileName, SendLevel,
    SendPoint, Swatch, TargetLufsRange, Trimmed, Unit,
};
use myxstream_ipc::dto::audio::{channel, device, ducking, mix, profile, route, stream};
use myxstream_ipc::error::DataValue;
use myxstream_ipc::types::{AudioId, Float, Name, Revision};

use super::{
    DuckingDraft, InspectorFailure, InspectorWrite, LevelTarget, LimiterDraft, LoudnessDraft,
    Message,
};
use crate::links::audio::Handle;
use crate::links::{AUDIO_NOT_RUNNING, AUDIO_REFUSED_FALLBACK, audio_error_text};
use crate::vm::effects::{self as effects_vm, EffectRow};

/// A typed id from a projected one (the projection's ids came from typed
/// `AudioId`s).
pub(super) fn audio_id(id: &str) -> Option<AudioId> {
    AudioId::new(id.to_owned()).ok()
}

/// What the error toast says when a gesture's params cannot be built
/// (a name over the wire bound): the daemon would refuse it.
pub(super) const REFUSED: &str = AUDIO_REFUSED_FALLBACK;

/// Sends `params` and answers with `done(Ok(()))` or the toast text.
fn send<M>(
    handle: Option<&Handle>,
    params: M::Params,
    done: impl FnOnce(Result<(), String>) -> Message + Send + 'static,
) -> Task<Message>
where
    M: Method + 'static,
    M::Params: Send + Sync + 'static,
    M::Result: Send + 'static,
{
    let Some(handle) = handle else {
        return Task::done(done(Err(AUDIO_NOT_RUNNING.to_owned())));
    };
    Task::perform(handle.call::<M>(params), move |result| {
        done(result.map(|_| ()).map_err(|error| audio_error_text(&error)))
    })
}

/// An ordinary mutation; a failure is the toast.
pub(super) fn call<M>(handle: Option<&Handle>, params: M::Params) -> Task<Message>
where
    M: Method + 'static,
    M::Params: Send + Sync + 'static,
    M::Result: Send + 'static,
{
    send::<M>(handle, params, Message::Rpc)
}

fn inspector_call<M>(
    handle: Option<&Handle>,
    params: M::Params,
    write: InspectorWrite,
) -> Task<Message>
where
    M: Method + 'static,
    M::Params: Send + Sync + 'static,
    M::Result: Send + 'static,
{
    let Some(handle) = handle else {
        return Task::done(Message::InspectorRpc {
            write,
            result: Err(InspectorFailure {
                text: AUDIO_NOT_RUNNING.to_owned(),
                current_revision: None,
            }),
        });
    };
    Task::perform(handle.call::<M>(params), move |result| {
        Message::InspectorRpc {
            write,
            result: result.map(|_| ()).map_err(|error| {
                let current_revision = match &error {
                    myxstream_ipc::client::ClientError::Rpc(rpc) => rpc
                        .data()
                        .get("currentRevision")
                        .and_then(|value| match value {
                            DataValue::Int(value) => u64::try_from(*value).ok(),
                            _ => None,
                        })
                        .and_then(Revision::new),
                    _ => None,
                };
                InspectorFailure {
                    text: audio_error_text(&error),
                    current_revision,
                }
            }),
        }
    })
}

/// The level write to `target` at `level` percent: a cell is `route.set {channelId, mixId, volume}`,
/// an input `channel.update {id, volume}`, a physical output
/// `mix.setOutputVolume {mixId, volume}`, a virtual one
/// `mix.update {id, volume}`. Every level is 0…1.
pub(super) fn level(
    handle: Option<&Handle>,
    target: LevelTarget,
    level: f32,
    physical: bool,
) -> Task<Message> {
    // clone: the completion names the target the params consume.
    let reply = target.clone();
    let done = move |result| Message::LevelRpc {
        target: reply,
        result,
    };
    match target {
        LevelTarget::Input(id) => {
            let value = f64::from(level.clamp(0.0, 100.0)) / 100.0;
            let (Some(id), Some(volume)) = (audio_id(&id), Unit::new(value)) else {
                return Task::done(done(Err(REFUSED.to_owned())));
            };
            let mut params = channel_update(id);
            params.volume = Some(volume);
            match AtLeastOne::new(params) {
                Ok(params) => send::<channel::Update>(handle, params, done),
                Err(_) => Task::done(done(Err(REFUSED.to_owned()))),
            }
        }
        LevelTarget::Output(id) => {
            let value = f64::from(level.clamp(0.0, 100.0)) / 100.0;
            let (Some(id), Some(volume)) = (audio_id(&id), Unit::new(value)) else {
                return Task::done(done(Err(REFUSED.to_owned())));
            };
            if physical {
                send::<mix::SetOutputVolume>(
                    handle,
                    mix::SetOutputVolumeParams { mix_id: id, volume },
                    done,
                )
            } else {
                let mut params = mix_update(id);
                params.volume = Some(volume);
                match AtLeastOne::new(params) {
                    Ok(params) => send::<mix::Update>(handle, params, done),
                    Err(_) => Task::done(done(Err(REFUSED.to_owned()))),
                }
            }
        }
        LevelTarget::Cell { input, output } => {
            let value = f64::from(level.clamp(0.0, 100.0)) / 100.0;
            let (Some(channel_id), Some(mix_id), Some(volume)) =
                (audio_id(&input), audio_id(&output), SendLevel::new(value))
            else {
                return Task::done(done(Err(REFUSED.to_owned())));
            };
            send::<route::Set>(
                handle,
                route::SetParams {
                    channel_id,
                    mix_id,
                    volume: Some(volume),
                    muted: None,
                    balance: None,
                    send_point: None,
                },
                done,
            )
        }
    }
}

/// The mute write: a routed cell
/// `route.set {channelId, mixId, muted}`, an input
/// `channel.update {id, muted}`, an output always
/// `mix.setOutputMuted {mixId, muted}`.
pub(super) fn mute(handle: Option<&Handle>, target: LevelTarget, muted: bool) -> Task<Message> {
    match target {
        LevelTarget::Input(id) => {
            let Some(id) = audio_id(&id) else {
                return refused();
            };
            let mut params = channel_update(id);
            params.muted = Some(muted);
            AtLeastOne::new(params).map_or_else(
                |_| refused(),
                |params| call::<channel::Update>(handle, params),
            )
        }
        LevelTarget::Output(id) => {
            let Some(mix_id) = audio_id(&id) else {
                return refused();
            };
            call::<mix::SetOutputMuted>(handle, mix::SetOutputMutedParams { mix_id, muted })
        }
        LevelTarget::Cell { input, output } => {
            let (Some(channel_id), Some(mix_id)) = (audio_id(&input), audio_id(&output)) else {
                return refused();
            };
            call::<route::Set>(
                handle,
                route::SetParams {
                    channel_id,
                    mix_id,
                    volume: None,
                    muted: Some(muted),
                    balance: None,
                    send_point: None,
                },
            )
        }
    }
}

/// `device.latencies` on an output selection.
pub(super) fn latencies(handle: Option<&Handle>) -> Task<Message> {
    let Some(handle) = handle else {
        return Task::done(Message::Latencies(Err(AUDIO_NOT_RUNNING.to_owned())));
    };
    Task::perform(handle.call::<device::Latencies>(NoParams {}), |result| {
        Message::Latencies(
            result
                .map(|reply| {
                    reply
                        .reports
                        .into_vec()
                        .into_iter()
                        .map(|(node, report)| (node.as_str().to_owned(), report))
                        .collect()
                })
                .map_err(|error| audio_error_text(&error)),
        )
    })
}

/// A profile operation; its reply clears the busy label when it is still
/// the latest.
fn profile_call<M>(handle: Option<&Handle>, params: M::Params, serial: u64) -> Task<Message>
where
    M: Method + 'static,
    M::Params: Send + Sync + 'static,
    M::Result: Send + 'static,
{
    send::<M>(handle, params, move |result| Message::ProfileRpc {
        serial,
        result,
    })
}

/// `profile.load {id}`.
pub(super) fn load_profile(handle: Option<&Handle>, id: AudioId, serial: u64) -> Task<Message> {
    profile_call::<profile::Load>(handle, profile::IdParams { id }, serial)
}

/// `profile.save {id, name}`.
pub(super) fn save_profile(
    handle: Option<&Handle>,
    id: AudioId,
    name: ProfileName,
    serial: u64,
) -> Task<Message> {
    profile_call::<profile::Save>(
        handle,
        profile::NameParams {
            id,
            name: Trimmed(name),
        },
        serial,
    )
}

/// `profile.remove {id}`.
pub(super) fn remove_profile(handle: Option<&Handle>, id: AudioId, serial: u64) -> Task<Message> {
    profile_call::<profile::Remove>(
        handle,
        channel::RemoveParams {
            id,
            expected_revision: None,
        },
        serial,
    )
}

/// `channel.add {id, name}`.
pub(super) fn add_channel(handle: Option<&Handle>, id: AudioId, name: Name) -> Task<Message> {
    call::<channel::Add>(
        handle,
        channel::AddParams {
            id,
            name: Trimmed(name),
            icon: None,
            pins: None,
        },
    )
}

/// `mix.create {id, name}`.
pub(super) fn create_mix(handle: Option<&Handle>, id: AudioId, name: Name) -> Task<Message> {
    call::<mix::Create>(
        handle,
        mix::CreateParams {
            id,
            name: Trimmed(name),
            icon: None,
        },
    )
}

/// `stream.assign {app, channelId|null}` (`null` unpins).
pub(super) fn assign(handle: Option<&Handle>, app: &str, channel: Option<&str>) -> Task<Message> {
    let Ok(app) = AppKey::normalise(app) else {
        return refused();
    };
    call::<stream::Assign>(
        handle,
        stream::AssignParams {
            app: AppKeyInput(app),
            channel_id: channel.and_then(audio_id),
        },
    )
}

/// `channel.update {id, icon}` (input).
pub(super) fn channel_icon(handle: Option<&Handle>, id: &str, icon: ChannelIcon) -> Task<Message> {
    let Some(id) = audio_id(id) else {
        return refused();
    };
    let mut params = channel_update(id);
    params.icon = Some(icon);
    AtLeastOne::new(params).map_or_else(
        |_| refused(),
        |params| call::<channel::Update>(handle, params),
    )
}

/// `mix.update {id, icon}` (output).
pub(super) fn mix_icon(handle: Option<&Handle>, id: &str, icon: DeviceIcon) -> Task<Message> {
    let Some(id) = audio_id(id) else {
        return refused();
    };
    let mut params = mix_update(id);
    params.icon = Some(icon);
    AtLeastOne::new(params).map_or_else(|_| refused(), |params| call::<mix::Update>(handle, params))
}

/// `channel.update {id, sourceNode, pins: []}`
/// (`setChannelSourceAndClearPins`).
pub(super) fn switch_source(handle: Option<&Handle>, id: &str, source: &str) -> Task<Message> {
    let (Some(id), Ok(source_node), Ok(pins)) = (
        audio_id(id),
        NodeText::new(source.to_owned()),
        Pins::new(Vec::new()),
    ) else {
        return refused();
    };
    let Ok(pins) = PinsInput::new(pins) else {
        return refused();
    };
    let mut params = channel_update(id);
    params.source_node = Some(source_node);
    params.pins = Some(pins);
    AtLeastOne::new(params).map_or_else(
        |_| refused(),
        |params| call::<channel::Update>(handle, params),
    )
}

/// `route.set {volume:1, muted:false}`.
pub(super) fn route_cell(handle: Option<&Handle>, channel: &str, output: &str) -> Task<Message> {
    let (Some(channel_id), Some(mix_id), Some(volume)) =
        (audio_id(channel), audio_id(output), SendLevel::new(1.0))
    else {
        return refused();
    };
    call::<route::Set>(
        handle,
        route::SetParams {
            channel_id,
            mix_id,
            volume: Some(volume),
            muted: Some(false),
            balance: None,
            send_point: None,
        },
    )
}

pub(super) fn clear_route(handle: Option<&Handle>, channel: &str, output: &str) -> Task<Message> {
    let (Some(channel_id), Some(mix_id)) = (audio_id(channel), audio_id(output)) else {
        return refused();
    };
    call::<route::Clear>(handle, route::RouteKeyParams { channel_id, mix_id })
}

pub(super) fn route_balance(
    handle: Option<&Handle>,
    channel: &str,
    output: &str,
    value: i64,
) -> Task<Message> {
    let (Some(channel_id), Some(mix_id), Some(balance)) =
        (audio_id(channel), audio_id(output), Balance::new(value))
    else {
        return refused();
    };
    call::<route::Set>(
        handle,
        route::SetParams {
            channel_id,
            mix_id,
            volume: None,
            muted: None,
            balance: Some(balance),
            send_point: None,
        },
    )
}

pub(super) fn route_send_point(
    handle: Option<&Handle>,
    channel: &str,
    output: &str,
    send_point: SendPoint,
) -> Task<Message> {
    let (Some(channel_id), Some(mix_id)) = (audio_id(channel), audio_id(output)) else {
        return refused();
    };
    call::<route::Set>(
        handle,
        route::SetParams {
            channel_id,
            mix_id,
            volume: None,
            muted: None,
            balance: None,
            send_point: Some(send_point),
        },
    )
}

pub(super) fn set_ducking(
    handle: Option<&Handle>,
    channel: &str,
    output: &str,
    draft: &DuckingDraft,
) -> Task<Message> {
    let params = (
        audio_id(channel),
        audio_id(output),
        audio_id(&draft.trigger_id),
        ThresholdDbfs::new(draft.threshold_dbfs),
        AttenuationDb::new(draft.attenuation_db),
        DuckingAttackMs::new(draft.attack_ms),
        DuckingHoldMs::new(draft.hold_ms),
        DuckingReleaseMs::new(draft.release_ms),
    );
    let (
        Some(channel_id),
        Some(mix_id),
        Some(trigger_channel_id),
        Some(threshold_dbfs),
        Some(attenuation_db),
        Some(attack_ms),
        Some(hold_ms),
        Some(release_ms),
    ) = params
    else {
        return refused();
    };
    inspector_call::<ducking::Set>(
        handle,
        ducking::SetParams {
            channel_id,
            mix_id,
            enabled: Some(draft.enabled),
            trigger_channel_id: Some(trigger_channel_id),
            threshold_dbfs: Some(threshold_dbfs),
            attenuation_db: Some(attenuation_db),
            attack_ms: Some(attack_ms),
            hold_ms: Some(hold_ms),
            release_ms: Some(release_ms),
        },
        InspectorWrite::Ducking,
    )
}

pub(super) fn clear_ducking(handle: Option<&Handle>, channel: &str, output: &str) -> Task<Message> {
    let (Some(channel_id), Some(mix_id)) = (audio_id(channel), audio_id(output)) else {
        return refused();
    };
    call::<ducking::Clear>(handle, route::RouteKeyParams { channel_id, mix_id })
}

pub(super) fn rename_channel(handle: Option<&Handle>, id: &str, name: &str) -> Task<Message> {
    let (Some(id), Ok(name)) = (audio_id(id), Name::new(name.trim().to_owned())) else {
        return refused();
    };
    let mut params = channel_update(id);
    params.name = Some(Trimmed(name));
    AtLeastOne::new(params).map_or_else(
        |_| refused(),
        |params| call::<channel::Update>(handle, params),
    )
}

pub(super) fn rename_mix(handle: Option<&Handle>, id: &str, name: &str) -> Task<Message> {
    let (Some(id), Ok(name)) = (audio_id(id), Name::new(name.trim().to_owned())) else {
        return refused();
    };
    let mut params = mix_update(id);
    params.name = Some(Trimmed(name));
    AtLeastOne::new(params).map_or_else(|_| refused(), |params| call::<mix::Update>(handle, params))
}

pub(super) fn channel_colour(handle: Option<&Handle>, id: &str, colour: Swatch) -> Task<Message> {
    let Some(id) = audio_id(id) else {
        return refused();
    };
    let mut params = channel_update(id);
    params.colour = Some(colour);
    AtLeastOne::new(params).map_or_else(
        |_| refused(),
        |params| call::<channel::Update>(handle, params),
    )
}

pub(super) fn mix_colour(handle: Option<&Handle>, id: &str, colour: Swatch) -> Task<Message> {
    let Some(id) = audio_id(id) else {
        return refused();
    };
    let mut params = mix_update(id);
    params.colour = Some(colour);
    AtLeastOne::new(params).map_or_else(|_| refused(), |params| call::<mix::Update>(handle, params))
}

pub(super) fn channel_source(handle: Option<&Handle>, id: &str, source: &str) -> Task<Message> {
    let (Some(id), Ok(source_node)) = (audio_id(id), NodeText::new(source.to_owned())) else {
        return refused();
    };
    let mut params = channel_update(id);
    params.source_node = Some(source_node);
    AtLeastOne::new(params).map_or_else(
        |_| refused(),
        |params| call::<channel::Update>(handle, params),
    )
}

pub(super) fn channel_boost(handle: Option<&Handle>, id: &str, value: f64) -> Task<Message> {
    let (Some(id), Some(boost_db)) = (audio_id(id), BoostDb::new(value)) else {
        return refused();
    };
    let mut params = channel_update(id);
    params.boost_db = Some(boost_db);
    AtLeastOne::new(params).map_or_else(
        |_| refused(),
        |params| inspector_call::<channel::Update>(handle, params, InspectorWrite::Boost),
    )
}

pub(super) fn remove_channel(handle: Option<&Handle>, id: &str) -> Task<Message> {
    let Some(id) = audio_id(id) else {
        return refused();
    };
    call::<channel::Remove>(
        handle,
        channel::RemoveParams {
            id,
            expected_revision: None,
        },
    )
}

pub(super) fn remove_mix(handle: Option<&Handle>, id: &str) -> Task<Message> {
    let Some(id) = audio_id(id) else {
        return refused();
    };
    call::<mix::Remove>(
        handle,
        channel::RemoveParams {
            id,
            expected_revision: None,
        },
    )
}

fn effect_input(row: &EffectRow) -> Option<EffectInput> {
    let kind = effects_vm::to_wire(row.kind);
    let parameters = EffectParameters::new(
        kind,
        row.parameters
            .iter()
            .map(|(name, value)| (name.as_str(), *value)),
    )
    .ok()?;
    EffectInput::new(
        audio_id(&row.id)?,
        kind,
        Some(row.enabled),
        Some(parameters),
    )
    .ok()
}

pub(super) fn set_effects(
    handle: Option<&Handle>,
    channel: &str,
    rows: &[EffectRow],
    revision: Revision,
) -> Task<Message> {
    let Some(channel_id) = audio_id(channel) else {
        return refused();
    };
    let Some(effects) = rows.iter().map(effect_input).collect::<Option<Vec<_>>>() else {
        return refused();
    };
    let Ok(effects) = EffectList::new(effects) else {
        return refused();
    };
    inspector_call::<effect::SetChain>(
        handle,
        effect::SetChainParams {
            channel_id,
            effects,
            expected_revision: Some(revision),
        },
        InspectorWrite::Effects,
    )
}

pub(super) fn effect_history(
    handle: Option<&Handle>,
    channel: &str,
    revision: Revision,
    redo: bool,
) -> Task<Message> {
    let Some(channel_id) = audio_id(channel) else {
        return refused();
    };
    let params = effect::HistoryParams {
        channel_id,
        expected_revision: revision,
    };
    if redo {
        call::<effect::Redo>(handle, params)
    } else {
        call::<effect::Undo>(handle, params)
    }
}

pub(super) fn set_output(handle: Option<&Handle>, mix_id: &str, node: &str) -> Task<Message> {
    let Some(mix_id) = audio_id(mix_id) else {
        return refused();
    };
    let device = if node.is_empty() {
        None
    } else {
        let Ok(device) = NodeName::new(node.to_owned()) else {
            return refused();
        };
        Some(device)
    };
    call::<mix::SetOutput>(handle, mix::SetOutputParams { mix_id, device })
}

pub(super) fn output_delay(handle: Option<&Handle>, id: &str, delay_ms: i64) -> Task<Message> {
    let (Some(mix_id), Some(delay_ms)) = (audio_id(id), DelayMs::new(delay_ms)) else {
        return refused();
    };
    call::<mix::SetOutputDelay>(handle, mix::SetOutputDelayParams { mix_id, delay_ms })
}

pub(super) fn align_outputs(handle: Option<&Handle>) -> Task<Message> {
    call::<mix::AlignOutputs>(handle, NoParams {})
}

pub(super) fn test_click(handle: Option<&Handle>, id: &str) -> Task<Message> {
    let Some(mix_id) = audio_id(id) else {
        return refused();
    };
    call::<mix::PlayTestClick>(handle, mix::MixIdParams { mix_id })
}

pub(super) fn limiter(
    handle: Option<&Handle>,
    id: &str,
    value: Option<LimiterDraft>,
) -> Task<Message> {
    let Some(mix_id) = audio_id(id) else {
        return refused();
    };
    let limiter = match value {
        Some(value) => {
            let (Some(ceiling_dbtp), Some(release_ms)) = (
                Float::<CeilingDbtpRange>::new(value.ceiling_dbtp),
                Float::<LimiterReleaseMsRange>::new(value.release_ms),
            ) else {
                return refused();
            };
            Some(LimiterInput {
                ceiling_dbtp: Some(ceiling_dbtp),
                release_ms: Some(release_ms),
                true_peak: Some(value.true_peak),
                enabled: Some(value.enabled),
            })
        }
        None => None,
    };
    inspector_call::<mix::SetLimiter>(
        handle,
        mix::SetLimiterParams { mix_id, limiter },
        InspectorWrite::Limiter,
    )
}

pub(super) fn loudness(handle: Option<&Handle>, id: &str, value: LoudnessDraft) -> Task<Message> {
    let (Some(mix_id), Some(target_lufs)) = (
        audio_id(id),
        Float::<TargetLufsRange>::new(value.target_lufs),
    ) else {
        return refused();
    };
    inspector_call::<mix::SetLoudness>(
        handle,
        mix::SetLoudnessParams {
            mix_id,
            loudness: Some(LoudnessInput {
                target_lufs: Some(target_lufs),
                mode: Some(value.mode),
            }),
        },
        InspectorWrite::Loudness,
    )
}

pub(super) fn remove_loudness(handle: Option<&Handle>, id: &str) -> Task<Message> {
    let Some(mix_id) = audio_id(id) else {
        return refused();
    };
    inspector_call::<mix::SetLoudness>(
        handle,
        mix::SetLoudnessParams {
            mix_id,
            loudness: None,
        },
        InspectorWrite::Loudness,
    )
}

pub(super) fn reset_loudness(handle: Option<&Handle>, id: &str) -> Task<Message> {
    let Some(mix_id) = audio_id(id) else {
        return refused();
    };
    call::<mix::ResetLoudness>(handle, mix::MixIdParams { mix_id })
}

/// The toast for params the wire would refuse.
pub(super) fn refused() -> Task<Message> {
    Task::done(Message::Rpc(Err(REFUSED.to_owned())))
}

const fn channel_update(id: AudioId) -> channel::UpdateParams {
    channel::UpdateParams {
        id,
        name: None,
        icon: None,
        colour: None,
        volume: None,
        boost_db: None,
        muted: None,
        source_node: None,
        pins: None,
    }
}

const fn mix_update(id: AudioId) -> mix::UpdateParams {
    mix::UpdateParams {
        id,
        name: None,
        icon: None,
        colour: None,
        volume: None,
        muted: None,
        virtual_name: None,
    }
}

/// The wire icon of an input's icon id (`presentation/icons/manifest.json`).
pub(super) fn channel_icon_value(icon: &str) -> Option<ChannelIcon> {
    Some(match icon {
        "music" => ChannelIcon::Music,
        "voice" => ChannelIcon::Voice,
        "chat" => ChannelIcon::Chat,
        "game" => ChannelIcon::Game,
        "system" => ChannelIcon::System,
        "browser" => ChannelIcon::Browser,
        "media" => ChannelIcon::Media,
        "call" => ChannelIcon::Call,
        "stream" => ChannelIcon::Stream,
        "sfx" => ChannelIcon::Sfx,
        "alerts" => ChannelIcon::Alerts,
        "general" => ChannelIcon::General,
        "letter" => ChannelIcon::Letter,
        _ => return None,
    })
}

/// The wire icon of an output's icon id.
pub(super) fn device_icon_value(icon: &str) -> Option<DeviceIcon> {
    Some(match icon {
        "speaker" => DeviceIcon::Speaker,
        "speakers-stereo" => DeviceIcon::SpeakersStereo,
        "headphones" => DeviceIcon::Headphones,
        "headset" => DeviceIcon::Headset,
        "microphone" => DeviceIcon::Microphone,
        "earbuds" => DeviceIcon::Earbuds,
        "interface" => DeviceIcon::Interface,
        "display" => DeviceIcon::Display,
        "bluetooth" => DeviceIcon::Bluetooth,
        "webcam" => DeviceIcon::Webcam,
        "phone" => DeviceIcon::Phone,
        "line" => DeviceIcon::Line,
        "capture" => DeviceIcon::Capture,
        "virtual" => DeviceIcon::Virtual,
        "letter" => DeviceIcon::Letter,
        _ => return None,
    })
}
