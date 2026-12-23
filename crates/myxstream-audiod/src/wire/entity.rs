//! Mixer model → entity DTOs, and the shared vocabulary tables.
//!
//! The model keeps stored spellings as strings (icons, swatches) and its
//! own enums (effect kind, send point, loudness mode); the wire uses closed
//! enums with the same `snake_case` spellings. The tables here are
//! the one mapping between them.

use myxstream_ipc::dto::audio::effect::{
    Effect, EffectKind as WireKind, EffectList, EffectParameters,
};
use myxstream_ipc::dto::audio::model as dto;
use myxstream_ipc::dto::audio::values::{
    ChannelIcon, DeviceIcon, LoudnessMode as WireMode, NodeText, Pin, Pins, SendPoint as WirePoint,
    Swatch, VirtualName,
};
use myxstream_ipc::types::{AudioId, BoundedVec, Count, Float, Int, Name};
use myxstream_mixer::model::{
    Cell, Channel, DuckingConfig, EffectConfig, EffectKind, LimiterConfig, LoudnessConfig,
    LoudnessMode, Mix, MixerModel, SendPoint,
};

use super::{ConversionError, FieldError, Item, member, present};

/// The effect-history state of one channel that the model does not hold:
/// the chain's `effectsRevision` and whether undo and redo
/// have entries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ChainState {
    /// The daemon revision of the chain's last change.
    pub(crate) revision: u64,
    /// Whether `effect.undo` has an entry.
    pub(crate) can_undo: bool,
    /// Whether `effect.redo` has an entry.
    pub(crate) can_redo: bool,
}

impl ChainState {
    /// A chain as the daemon starts it: revision 0 (the daemon revision at
    /// start), no history. The load-time budget check measures
    /// with it.
    pub(crate) const AT_START: Self = Self {
        revision: 0,
        can_undo: false,
        can_redo: false,
    };
}

// --- Vocabulary -----------------------------------------------------------

/// Every `ChannelIcon`, in wire order.
pub(crate) const CHANNEL_ICONS: [ChannelIcon; 13] = [
    ChannelIcon::Music,
    ChannelIcon::Voice,
    ChannelIcon::Chat,
    ChannelIcon::Game,
    ChannelIcon::System,
    ChannelIcon::Browser,
    ChannelIcon::Media,
    ChannelIcon::Call,
    ChannelIcon::Stream,
    ChannelIcon::Sfx,
    ChannelIcon::Alerts,
    ChannelIcon::General,
    ChannelIcon::Letter,
];

/// The stored spelling of `icon`.
pub(crate) const fn channel_icon_name(icon: ChannelIcon) -> &'static str {
    match icon {
        ChannelIcon::Music => "music",
        ChannelIcon::Voice => "voice",
        ChannelIcon::Chat => "chat",
        ChannelIcon::Game => "game",
        ChannelIcon::System => "system",
        ChannelIcon::Browser => "browser",
        ChannelIcon::Media => "media",
        ChannelIcon::Call => "call",
        ChannelIcon::Stream => "stream",
        ChannelIcon::Sfx => "sfx",
        ChannelIcon::Alerts => "alerts",
        ChannelIcon::General => "general",
        ChannelIcon::Letter => "letter",
    }
}

/// The `ChannelIcon` spelled `text`, if any.
pub(crate) fn channel_icon(text: &str) -> Option<ChannelIcon> {
    CHANNEL_ICONS
        .into_iter()
        .find(|icon| channel_icon_name(*icon) == text)
}

/// Every `DeviceIcon`, in wire order.
pub(crate) const DEVICE_ICONS: [DeviceIcon; 15] = [
    DeviceIcon::Speaker,
    DeviceIcon::SpeakersStereo,
    DeviceIcon::Headphones,
    DeviceIcon::Headset,
    DeviceIcon::Microphone,
    DeviceIcon::Earbuds,
    DeviceIcon::Interface,
    DeviceIcon::Display,
    DeviceIcon::Bluetooth,
    DeviceIcon::Webcam,
    DeviceIcon::Phone,
    DeviceIcon::Line,
    DeviceIcon::Capture,
    DeviceIcon::Virtual,
    DeviceIcon::Letter,
];

/// The stored spelling of `icon` (`speakers-stereo` keeps its hyphen).
pub(crate) const fn device_icon_name(icon: DeviceIcon) -> &'static str {
    match icon {
        DeviceIcon::Speaker => "speaker",
        DeviceIcon::SpeakersStereo => "speakers-stereo",
        DeviceIcon::Headphones => "headphones",
        DeviceIcon::Headset => "headset",
        DeviceIcon::Microphone => "microphone",
        DeviceIcon::Earbuds => "earbuds",
        DeviceIcon::Interface => "interface",
        DeviceIcon::Display => "display",
        DeviceIcon::Bluetooth => "bluetooth",
        DeviceIcon::Webcam => "webcam",
        DeviceIcon::Phone => "phone",
        DeviceIcon::Line => "line",
        DeviceIcon::Capture => "capture",
        DeviceIcon::Virtual => "virtual",
        DeviceIcon::Letter => "letter",
    }
}

/// The `DeviceIcon` spelled `text`, if any.
pub(crate) fn device_icon(text: &str) -> Option<DeviceIcon> {
    DEVICE_ICONS
        .into_iter()
        .find(|icon| device_icon_name(*icon) == text)
}

/// Every `Swatch`, `""` first.
pub(crate) const SWATCHES: [Swatch; 7] = [
    Swatch::Default,
    Swatch::Red,
    Swatch::Yellow,
    Swatch::Green,
    Swatch::Cyan,
    Swatch::Blue,
    Swatch::Magenta,
];

/// The stored spelling of `swatch` (`""` follows the icon or theme).
pub(crate) const fn swatch_name(swatch: Swatch) -> &'static str {
    match swatch {
        Swatch::Default => "",
        Swatch::Red => "red",
        Swatch::Yellow => "yellow",
        Swatch::Green => "green",
        Swatch::Cyan => "cyan",
        Swatch::Blue => "blue",
        Swatch::Magenta => "magenta",
    }
}

/// The `Swatch` spelled `text`, if any.
pub(crate) fn swatch(text: &str) -> Option<Swatch> {
    SWATCHES
        .into_iter()
        .find(|swatch| swatch_name(*swatch) == text)
}

/// The wire form of a model effect kind.
pub(crate) const fn wire_kind(kind: EffectKind) -> WireKind {
    match kind {
        EffectKind::Equalizer => WireKind::Equalizer,
        EffectKind::HighPass => WireKind::HighPass,
        EffectKind::LowPass => WireKind::LowPass,
        EffectKind::NoiseGate => WireKind::NoiseGate,
        EffectKind::Compressor => WireKind::Compressor,
        EffectKind::DeEsser => WireKind::DeEsser,
    }
}

/// The model form of a wire effect kind.
pub(crate) const fn model_kind(kind: WireKind) -> EffectKind {
    match kind {
        WireKind::Equalizer => EffectKind::Equalizer,
        WireKind::HighPass => EffectKind::HighPass,
        WireKind::LowPass => EffectKind::LowPass,
        WireKind::NoiseGate => EffectKind::NoiseGate,
        WireKind::Compressor => EffectKind::Compressor,
        WireKind::DeEsser => EffectKind::DeEsser,
    }
}

/// The wire form of a model send point.
pub(crate) const fn wire_point(point: SendPoint) -> WirePoint {
    match point {
        SendPoint::Pre => WirePoint::Pre,
        SendPoint::Post => WirePoint::Post,
    }
}

/// The model form of a wire send point.
pub(crate) const fn model_point(point: WirePoint) -> SendPoint {
    match point {
        WirePoint::Pre => SendPoint::Pre,
        WirePoint::Post => SendPoint::Post,
    }
}

/// The wire form of a model loudness mode.
pub(crate) const fn wire_mode(mode: LoudnessMode) -> WireMode {
    match mode {
        LoudnessMode::Off => WireMode::Off,
        LoudnessMode::Gentle => WireMode::Gentle,
        LoudnessMode::Strict => WireMode::Strict,
    }
}

/// The model form of a wire loudness mode.
pub(crate) const fn model_mode(mode: WireMode) -> LoudnessMode {
    match mode {
        WireMode::Off => LoudnessMode::Off,
        WireMode::Gentle => LoudnessMode::Gentle,
        WireMode::Strict => LoudnessMode::Strict,
    }
}

// --- Scalars --------------------------------------------------------------

/// A model id as an `AudioId`.
pub(crate) fn audio_id(id: &str, field: &'static str) -> Result<AudioId, FieldError> {
    member(AudioId::new(id), field)
}

/// A model number as a bounded wire float.
fn float<R: myxstream_ipc::types::FloatRange>(
    value: f64,
    field: &'static str,
) -> Result<Float<R>, FieldError> {
    present(Float::new(value), field)
}

/// A model integer as a bounded wire integer.
fn int<const MIN: i64, const MAX: i64>(
    value: i64,
    field: &'static str,
) -> Result<Int<MIN, MAX>, FieldError> {
    present(Int::new(value), field)
}

/// A count or revision.
pub(crate) fn count(value: u64, field: &'static str) -> Result<Count, FieldError> {
    present(Count::new(value), field)
}

/// A count of model items.
pub(crate) fn len(value: usize, field: &'static str) -> Result<Count, FieldError> {
    count(member(u64::try_from(value), field)?, field)
}

// --- Entities -------------------------------------------------------------

/// One model effect: its parameters in table
/// order, complete.
pub(crate) fn effect(effect: &EffectConfig) -> Result<Effect, FieldError> {
    let parameters = member(
        EffectParameters::new(
            wire_kind(effect.kind),
            effect
                .parameters
                .iter()
                .map(|(name, value)| (name.as_str(), *value)),
        ),
        "parameters",
    )?;
    member(
        Effect::new(audio_id(&effect.id, "id")?, effect.enabled, parameters),
        "parameters",
    )
}

/// One model Input Channel with its history state.
pub(crate) fn channel(channel: &Channel, chain: ChainState) -> Result<dto::Channel, FieldError> {
    let pins = channel
        .pins
        .iter()
        .map(|pin| member(Pin::new(pin.as_str()), "pins"))
        .collect::<Result<Vec<_>, _>>()?;
    let effects = channel
        .effects
        .iter()
        .map(effect)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(dto::Channel {
        id: audio_id(&channel.id, "id")?,
        name: member(Name::new(channel.name.as_str()), "name")?,
        icon: present(channel_icon(&channel.icon), "icon")?,
        colour: present(swatch(&channel.colour), "colour")?,
        pins: member(Pins::new(pins), "pins")?,
        source_node: member(NodeText::new(channel.source_node.as_str()), "sourceNode")?,
        volume: float(channel.volume, "volume")?,
        boost_db: float(channel.boost_db, "boostDb")?,
        muted: channel.muted,
        effects: member(EffectList::new(effects), "effects")?,
        effects_revision: count(chain.revision, "effectsRevision")?,
        can_undo: chain.can_undo,
        can_redo: chain.can_redo,
    })
}

/// A model limiter, every member present.
pub(crate) fn limiter(limiter: &LimiterConfig) -> Result<dto::Limiter, FieldError> {
    Ok(dto::Limiter {
        ceiling_dbtp: float(limiter.ceiling_dbtp, "ceilingDbtp")?,
        release_ms: float(limiter.release_ms, "releaseMs")?,
        true_peak: limiter.true_peak,
        enabled: limiter.enabled,
    })
}

/// A model loudness record.
pub(crate) fn loudness(loudness: &LoudnessConfig) -> Result<dto::Loudness, FieldError> {
    Ok(dto::Loudness {
        target_lufs: float(loudness.target_lufs, "targetLufs")?,
        mode: wire_mode(loudness.mode),
    })
}

/// One model Output Channel.
///
/// `attachedOutput` is the first attached output: the model attaches at
/// most one, and only names [`super::observed::attachable`] admits. A
/// desired output (`Text(4096)`) that is not a `NodeName` can never be
/// attached; one that is attached anyway is a defect and fails here.
pub(crate) fn mix(mix: &Mix) -> Result<dto::Mix, FieldError> {
    let attached = mix
        .outputs
        .first()
        .map(|output| super::observed::node_name(&output.node_name))
        .map(|name| present(name, "attachedOutput"))
        .transpose()?;
    Ok(dto::Mix {
        id: audio_id(&mix.id, "id")?,
        name: member(Name::new(mix.name.as_str()), "name")?,
        icon: present(device_icon(&mix.icon), "icon")?,
        colour: present(swatch(&mix.colour), "colour")?,
        volume: float(mix.volume, "volume")?,
        muted: mix.muted,
        virtual_name: member(VirtualName::new(mix.virtual_name.as_str()), "virtualName")?,
        desired_output: member(NodeText::new(mix.desired_output.as_str()), "desiredOutput")?,
        attached_output: attached,
        output_delay_ms: int(mix.desired_output_delay_ms, "outputDelayMs")?,
        limiter: mix.limiter.as_ref().map(limiter).transpose()?,
        loudness: mix.loudness.as_ref().map(loudness).transpose()?,
    })
}

/// A model ducking record.
pub(crate) fn ducking(ducking: &DuckingConfig) -> Result<dto::Ducking, FieldError> {
    Ok(dto::Ducking {
        trigger_channel_id: audio_id(&ducking.trigger_channel_id, "triggerChannelId")?,
        enabled: ducking.enabled,
        threshold_dbfs: float(ducking.threshold_dbfs, "thresholdDbfs")?,
        attenuation_db: float(ducking.attenuation_db, "attenuationDb")?,
        attack_ms: int(ducking.attack_ms, "attackMs")?,
        hold_ms: int(ducking.hold_ms, "holdMs")?,
        release_ms: int(ducking.release_ms, "releaseMs")?,
    })
}

/// One model route.
pub(crate) fn route(cell: &Cell) -> Result<dto::Route, FieldError> {
    Ok(dto::Route {
        channel_id: audio_id(&cell.channel_id, "channelId")?,
        mix_id: audio_id(&cell.mix_id, "mixId")?,
        volume: float(cell.volume, "volume")?,
        muted: cell.muted,
        balance: int(cell.balance, "balance")?,
        send_point: wire_point(cell.send_point),
        ducking: cell.ducking.as_ref().map(ducking).transpose()?,
    })
}

/// The model as `MixerState`, in display order, each
/// channel with the history state `chains` reports for its id.
pub(crate) fn mixer_state(
    model: &MixerModel,
    chains: impl Fn(&str) -> ChainState,
) -> Result<dto::MixerState, ConversionError> {
    let channels = model
        .channels
        .iter()
        .enumerate()
        .map(|(index, item)| {
            channel(item, chains(&item.id)).map_err(|error| error.at(Item::Channel, index))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mixes = model
        .mixes
        .iter()
        .enumerate()
        .map(|(index, item)| mix(item).map_err(|error| error.at(Item::Mix, index)))
        .collect::<Result<Vec<_>, _>>()?;
    let routes = model
        .cells
        .iter()
        .enumerate()
        .map(|(index, item)| route(item).map_err(|error| error.at(Item::Route, index)))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(dto::MixerState {
        channels: bounded::<_, 16>(channels, Item::Channel)?,
        mixes: bounded::<_, 16>(mixes, Item::Mix)?,
        routes: bounded::<_, 64>(routes, Item::Route)?,
    })
}

/// `items` as a wire list of at most `MAX`; the first item past the bound
/// is the one reported.
fn bounded<T, const MAX: usize>(
    items: Vec<T>,
    item: Item,
) -> Result<BoundedVec<T, 0, MAX>, ConversionError> {
    let excess = items.len();
    BoundedVec::new(items).map_err(|_| FieldError("length").at(item, excess.min(MAX)))
}
