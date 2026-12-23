//! Pure Audio Desk projection.
//!
//! Structural values come only from [`AudioModel`]; the presentation clock hands the
//! newest unmodified peak/RMS/held packets in through [`UiState::meters`].

use std::collections::BTreeMap;

use myxstream_ipc::dto::audio::effect::EffectKind;
use myxstream_ipc::dto::audio::meter::{DuckingReading, LoudnessReading};
use myxstream_ipc::dto::audio::model::{Channel, Limiter, Loudness, Mix, Route};
use myxstream_ipc::dto::audio::target::LevelSource;
use myxstream_ipc::dto::audio::values::{ChannelIcon, DeviceIcon, SendPoint, Swatch, TargetId};
use myxstream_mixer::gain::{perceptual_to_linear, stream_gain};
use myxstream_widgets::audio::{MeterPacket, ScopeFeed};

use crate::model::audio::AudioModel;

/// Presentation-only inputs to [`project`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiState {
    /// Whether the covering snapshot is live.
    pub connected: bool,
    /// Unchanged peak/RMS/held packets keyed by typed source.
    pub meters: BTreeMap<LevelSource, MeterPacket>,
    /// Live route ducking readings ordered by channel and mix ids.
    ducking: Vec<DuckingReading>,
    /// Live loudness-controller readings keyed by output id.
    pub loudness: BTreeMap<String, LoudnessReading>,
    /// Effect gain reduction and availability keyed by channel/effect ids.
    pub effect_reduction: BTreeMap<(String, String), (f64, bool)>,
    /// The Scope's `meter.scope` feeds keyed by their mix sources.
    pub scope: BTreeMap<LevelSource, ScopeFeed>,
}

impl UiState {
    /// Replaces the live ducking readings and reports whether the projection
    /// needs to apply new readings or clear old ones.
    pub(crate) fn set_ducking(&mut self, mut readings: Vec<DuckingReading>) -> bool {
        let refresh = !self.ducking.is_empty() || !readings.is_empty();
        readings.sort_by(|left, right| {
            left.channel_id
                .cmp(&right.channel_id)
                .then_with(|| left.mix_id.cmp(&right.mix_id))
        });
        self.ducking = readings;
        refresh
    }
}

/// The complete projection consumed by the Audio Desk and its inspector.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioDeskVm {
    pub inputs: Vec<InputVm>,
    pub outputs: Vec<OutputVm>,
    pub matrix_counts: String,
    pub input_sources: Vec<Choice>,
    pub devices: Vec<Choice>,
    pub profiles: Vec<Choice>,
    pub colours: Vec<String>,
    pub active_profile: String,
    /// The daemon-reported active dirty profile's name, or `None` while
    /// clean, disconnected, or without an active profile.
    pub unsaved_profile: Option<String>,
    pub daemon_connected: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OutputVm {
    pub id: String,
    pub(crate) meter_source: Option<LevelSource>,
    pub name: String,
    pub mix_count: usize,
    pub icon_colour: String,
    pub icon: String,
    pub letter: String,
    pub kind: &'static str,
    pub device: String,
    pub physical: bool,
    pub level: f32,
    pub mix_level: f32,
    /// Unchanged wire packet used outside the matrix (for example compact rows).
    pub meter: MeterPacket,
    /// The matrix-only pre-fader packet.
    pub matrix_meter: MeterPacket,
    /// `None` when the wire tap is already before the header's physical
    /// device fader; otherwise the exact model volume of the metered master.
    pub meter_fader_volume: Option<f64>,
    pub muted: bool,
    pub virtual_name: String,
    pub device_node: String,
    pub delay_ms: i64,
    pub limiter: Option<Limiter>,
    pub loudness: Option<Loudness>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InputVm {
    pub id: String,
    pub(crate) meter_source: Option<LevelSource>,
    pub name: String,
    pub colour: String,
    pub icon: String,
    pub letter: String,
    pub system: bool,
    pub apps: String,
    pub unpinned_apps: Vec<ApplicationVm>,
    pub effects: String,
    pub deck: String,
    pub level: f32,
    pub boost_db: f64,
    pub source_node: String,
    /// Unchanged wire packet used outside the matrix (for example compact rows).
    pub meter: MeterPacket,
    /// The matrix-only pre-fader packet.
    pub matrix_meter: MeterPacket,
    /// Exact channel volume used to reconstruct the pre-fader packet.
    pub meter_fader_volume: f64,
    pub muted: bool,
    pub pinned_apps: Vec<String>,
    pub effect_list: Vec<EffectVm>,
    pub mix_count: usize,
    pub cells: Vec<CellVm>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ApplicationVm {
    pub app: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EffectVm {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub enabled: bool,
    pub parameters: BTreeMap<String, f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CellVm {
    pub routed: bool,
    pub(crate) meter_source: Option<LevelSource>,
    pub output_id: String,
    pub output_name: String,
    pub ducking: DuckingVm,
    pub note: String,
    pub level: f32,
    pub balance: i64,
    pub send_point: &'static str,
    /// Unchanged wire packet retained for non-matrix consumers.
    pub meter: MeterPacket,
    /// The matrix-only pre-fader packet.
    pub matrix_meter: MeterPacket,
    /// Exact route volume used to reconstruct the pre-fader packet.
    pub meter_fader_volume: f64,
    pub muted: bool,
    /// The send's Scope slices; only the Scope effect draws them.
    pub scope: ScopeFeed,
}

impl CellVm {
    pub(crate) fn refresh_scope(&mut self, ui: &UiState) {
        self.scope = self
            .meter_source
            .as_ref()
            .and_then(|source| ui.scope.get(source))
            .copied()
            .unwrap_or_default();
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DuckingVm {
    pub bound: bool,
    pub enabled: bool,
    pub trigger_id: String,
    pub trigger: String,
    pub threshold_dbfs: i64,
    pub attenuation_db: i64,
    pub attack_ms: i64,
    pub hold_ms: i64,
    pub release_ms: i64,
    pub gain_reduction_db: f64,
}

/// Builds the Audio Desk's view model from the latest typed mirror.
#[must_use]
pub fn project(model: &AudioModel, ui: &UiState) -> AudioDeskVm {
    let unpinned_apps: Vec<ApplicationVm> = model
        .streams
        .iter()
        .filter(|stream| stream.channel_id.is_none())
        .map(|stream| ApplicationVm {
            app: stream.app.as_str().to_owned(),
            name: stream.name.as_str().to_owned(),
        })
        .collect();

    let outputs = model
        .mixes
        .iter()
        .map(|mix| output(model, ui, mix))
        .collect::<Vec<_>>();
    let mut routed_pairs = 0;
    let mut inputs = model
        .channels
        .iter()
        .map(|channel| {
            let row = input(model, ui, channel, &unpinned_apps);
            routed_pairs += row.mix_count;
            row
        })
        .collect::<Vec<_>>();
    // System is the desk's floor.
    inputs.sort_by_key(|row| !row.system);

    let profiles = model
        .profiles
        .iter()
        .map(|profile| Choice {
            value: profile.id.as_str().to_owned(),
            label: profile.name.as_str().to_owned(),
        })
        .collect::<Vec<_>>();
    let active_profile = model
        .active_profile_id
        .as_ref()
        .map_or_else(
            || profiles.first().map_or("", |row| row.value.as_str()),
            |id| id.as_str(),
        )
        .to_owned();
    let unsaved_profile = ui
        .connected
        .then(|| {
            model.active_profile_id.as_ref().and_then(|active| {
                model
                    .profiles
                    .iter()
                    .find(|profile| profile.id == *active && profile.dirty)
                    .map(|profile| profile.name.as_str().to_owned())
            })
        })
        .flatten();

    AudioDeskVm {
        matrix_counts: format!(
            "{} · {} · {}",
            plural(inputs.len(), "input"),
            plural(outputs.len(), "output"),
            plural(routed_pairs, "mix channel")
        ),
        input_sources: model
            .inputs
            .iter()
            .map(|source| Choice {
                value: source.name.as_str().to_owned(),
                label: source.description.as_str().to_owned(),
            })
            .collect(),
        devices: model
            .outputs
            .iter()
            .map(|device| Choice {
                value: device.name.as_str().to_owned(),
                label: device.description.as_str().to_owned(),
            })
            .collect(),
        profiles,
        colours: ["red", "yellow", "green", "cyan", "blue", "magenta"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        active_profile,
        unsaved_profile,
        daemon_connected: ui.connected,
        inputs,
        outputs,
    }
}

fn output(model: &AudioModel, ui: &UiState, mix: &Mix) -> OutputVm {
    let id = mix.id.as_str();
    let device = mix
        .attached_output
        .as_ref()
        .and_then(|name| model.outputs.iter().find(|device| device.name == *name));
    let physical = mix.attached_output.is_some();
    let level = if physical {
        // An unreadable physical device is not silence; it deliberately
        // reads 100%.
        device
            .and_then(|row| row.volume)
            .map_or(100.0, |value| percent(value.get()))
    } else {
        percent(mix.volume.get())
    };
    let muted = if physical {
        device.and_then(|row| row.muted).unwrap_or(mix.muted)
    } else {
        mix.muted
    };
    let device_node = mix
        .attached_output
        .as_ref()
        .map_or("", |name| name.as_str());
    let device_line = if physical {
        device.map_or_else(
            || device_node.to_owned(),
            |row| row.description.as_str().to_owned(),
        )
    } else {
        let virtual_name = mix.virtual_name.as_str();
        if virtual_name.is_empty() {
            "Virtual only".to_owned()
        } else {
            virtual_name.to_owned()
        }
    };
    let source = LevelSource::Output {
        mix_id: TargetId::from(&mix.id),
    };
    let output_meter = meter(ui, &source, muted);
    OutputVm {
        id: id.to_owned(),
        meter_source: Some(source),
        name: mix.name.as_str().to_owned(),
        mix_count: model
            .routes
            .iter()
            .filter(|route| route.mix_id == mix.id)
            .count(),
        icon_colour: colour_or(mix.colour, || fallback_output_colour(id)),
        icon: device_icon(mix.icon).to_owned(),
        letter: channel_letter(mix.name.as_str()),
        kind: if physical { "physical" } else { "virtual" },
        device: device_line,
        physical,
        level,
        mix_level: percent(mix.volume.get()),
        meter: output_meter,
        matrix_meter: pre_fader_meter(output_meter, (!physical).then_some(mix.volume.get())),
        meter_fader_volume: (!physical).then_some(mix.volume.get()),
        muted,
        virtual_name: mix.virtual_name.as_str().to_owned(),
        device_node: device_node.to_owned(),
        delay_ms: mix.output_delay_ms.get(),
        limiter: mix.limiter.clone(), // clone: the projected output owns the inspector's limiter record.
        loudness: mix.loudness.clone(), // clone: the projected output owns the inspector's loudness record.
    }
}

fn input(
    model: &AudioModel,
    ui: &UiState,
    channel: &Channel,
    unpinned_apps: &[ApplicationVm],
) -> InputVm {
    let id = channel.id.as_str();
    let system = id == "system";
    let effects = channel
        .effects
        .as_slice()
        .iter()
        .filter(|effect| effect.enabled())
        .map(|effect| effect_abbreviation(effect.kind()))
        .collect::<Vec<_>>();
    let mut cells = Vec::with_capacity(model.mixes.len());
    for mix in &model.mixes {
        let route = model
            .routes
            .iter()
            .find(|route| route.channel_id == channel.id && route.mix_id == mix.id);
        cells.push(route.map_or_else(CellVm::default, |route| {
            cell(model, ui, channel, mix, route)
        }));
    }
    let source = LevelSource::Input {
        channel_id: TargetId::from(&channel.id),
    };
    let icon = channel_icon(channel.icon);
    let pinned_apps = channel
        .pins
        .as_slice()
        .iter()
        .map(|pin| pin.as_str().to_owned())
        .collect::<Vec<_>>();
    let input_meter = meter(ui, &source, channel.muted);
    InputVm {
        id: id.to_owned(),
        meter_source: Some(source),
        name: channel.name.as_str().to_owned(),
        colour: colour_or(channel.colour, || fallback_input_role(icon).to_owned()),
        icon: icon.to_owned(),
        letter: channel_letter(channel.name.as_str()),
        system,
        apps: plural(
            if system {
                unpinned_apps.len()
            } else {
                pinned_apps.len()
            },
            "app",
        ),
        unpinned_apps: if system {
            unpinned_apps.to_vec()
        } else {
            Vec::new()
        },
        effects: if effects.is_empty() {
            "no effects".to_owned()
        } else {
            effects.join(" · ")
        },
        deck: String::new(),
        level: percent(channel.volume.get()),
        boost_db: channel.boost_db.get(),
        source_node: channel.source_node.as_str().to_owned(),
        meter: input_meter,
        matrix_meter: pre_fader_meter(input_meter, Some(channel.volume.get())),
        meter_fader_volume: channel.volume.get(),
        muted: channel.muted,
        pinned_apps,
        effect_list: channel
            .effects
            .as_slice()
            .iter()
            .map(|effect| EffectVm {
                id: effect.id().as_str().to_owned(),
                kind: effect_kind(effect.kind()).to_owned(),
                name: effect_name(effect.kind()).to_owned(),
                enabled: effect.enabled(),
                parameters: effect
                    .parameters()
                    .iter()
                    .map(|(name, value)| (name.to_owned(), value))
                    .collect(),
            })
            .collect(),
        mix_count: cells.iter().filter(|cell| cell.routed).count(),
        cells,
    }
}

fn cell(model: &AudioModel, ui: &UiState, channel: &Channel, mix: &Mix, route: &Route) -> CellVm {
    let (ducking, note) = route.ducking.as_ref().map_or_else(
        || {
            (
                DuckingVm::default(),
                match route.send_point {
                    SendPoint::Pre => "pre-fader".to_owned(),
                    SendPoint::Post => "post-fader".to_owned(),
                },
            )
        },
        |duck| {
            let trigger_id = duck.trigger_channel_id.as_str();
            let trigger = model
                .channels
                .iter()
                .find(|row| row.id == duck.trigger_channel_id)
                .map_or(trigger_id, |row| row.name.as_str())
                .to_owned();
            #[expect(
                clippy::cast_possible_truncation,
                reason = "wire bounds make both rounded values small signed integers"
            )]
            let view = DuckingVm {
                bound: true,
                enabled: duck.enabled,
                trigger_id: trigger_id.to_owned(),
                trigger: trigger.clone(), // clone: the view owns both the label and its summary text.
                threshold_dbfs: duck.threshold_dbfs.get().round() as i64,
                attenuation_db: duck.attenuation_db.get().round() as i64,
                attack_ms: duck.attack_ms.get(),
                hold_ms: duck.hold_ms.get(),
                release_ms: duck.release_ms.get(),
                gain_reduction_db: ducking_reduction(ui, channel.id.as_str(), mix.id.as_str()),
            };
            let note = if duck.enabled {
                format!(
                    "ducks {trigger} −{} dB",
                    duck.attenuation_db.get().abs().trunc()
                )
            } else {
                match route.send_point {
                    SendPoint::Pre => "pre-fader".to_owned(),
                    SendPoint::Post => "post-fader".to_owned(),
                }
            };
            (view, note)
        },
    );
    let source = LevelSource::Mix {
        channel_id: TargetId::from(&channel.id),
        mix_id: TargetId::from(&mix.id),
    };
    let cell_meter = meter(ui, &source, route.muted || channel.muted);
    let scope = ui.scope.get(&source).copied().unwrap_or_default();
    CellVm {
        routed: true,
        meter_source: Some(source),
        output_id: mix.id.as_str().to_owned(),
        output_name: mix.name.as_str().to_owned(),
        ducking,
        note,
        level: percent(route.volume.get()),
        balance: route.balance.get(),
        send_point: match route.send_point {
            SendPoint::Pre => "pre",
            SendPoint::Post => "post",
        },
        meter: cell_meter,
        matrix_meter: pre_fader_meter(cell_meter, Some(route.volume.get())),
        meter_fader_volume: route.volume.get(),
        muted: route.muted,
        scope,
    }
}

fn ducking_reduction(ui: &UiState, channel_id: &str, mix_id: &str) -> f64 {
    let key = (channel_id, mix_id);
    // Rows with the same key keep their wire order, so the last reading wins.
    let end = ui
        .ducking
        .partition_point(|row| (row.channel_id.as_str(), row.mix_id.as_str()) <= key);
    end.checked_sub(1)
        .and_then(|index| ui.ducking.get(index))
        .filter(|row| (row.channel_id.as_str(), row.mix_id.as_str()) == key)
        .map_or(0.0, |row| row.gain_reduction_db.get())
}

/// Re-reads every meter of an existing projection from `ui`, without
/// re-projecting the model: the 20 Hz presentation clock changes meters
/// only. A row drawn muted (its own mute,
/// an optimistic pending mute, or a cell whose input is muted) reads 0, as [`project`] draws it.
pub fn apply_meters(vm: &mut AudioDeskVm, ui: &UiState) {
    let read = |source: Option<&LevelSource>, muted| {
        source.map_or_else(MeterPacket::default, |source| meter(ui, source, muted))
    };
    for output in &mut vm.outputs {
        output.meter = read(output.meter_source.as_ref(), output.muted);
        output.matrix_meter = pre_fader_meter(output.meter, output.meter_fader_volume);
    }
    for input in &mut vm.inputs {
        input.meter = read(input.meter_source.as_ref(), input.muted);
        input.matrix_meter = pre_fader_meter(input.meter, Some(input.meter_fader_volume));
        for cell in input.cells.iter_mut().filter(|cell| cell.routed) {
            let source = cell.meter_source.as_ref();
            cell.meter = read(source, cell.muted || input.muted);
            cell.matrix_meter = pre_fader_meter(cell.meter, Some(cell.meter_fader_volume));
            cell.refresh_scope(ui);
            if cell.ducking.bound {
                cell.ducking.gain_reduction_db = ducking_reduction(ui, &input.id, &cell.output_id);
            }
        }
    }
}

fn meter(ui: &UiState, source: &LevelSource, muted: bool) -> MeterPacket {
    if muted {
        ui.meters.get(source).copied().unwrap_or_default().muted()
    } else {
        ui.meters.get(source).copied().unwrap_or_default()
    }
}

/// Undo one matrix target's squared-amplitude fader stage while
/// preserving the wire's silent floor. `None` means the tap is already
/// pre-fader (an attached output, whose header controls device volume).
fn pre_fader_meter(packet: MeterPacket, volume: Option<f64>) -> MeterPacket {
    let Some(volume) = volume else {
        return packet;
    };
    if !volume.is_finite() || volume <= 0.0 {
        return MeterPacket::new(packet.sequence, 0.0, 0.0, 0.0);
    }
    let amplitude = stream_gain(perceptual_to_linear(volume), 0).left;
    if !amplitude.is_finite() || amplitude <= 0.0 {
        return MeterPacket::new(packet.sequence, 0.0, 0.0, 0.0);
    }
    let gain_db = 20.0 * amplitude.log10();
    let remove_gain = |unit: f32| {
        if !unit.is_finite() || unit <= 0.0 {
            return 0.0;
        }
        let post_db = f64::from(unit) * 60.0 - 60.0;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the bounded dB display result is deliberately f32"
        )]
        let pre = ((post_db - gain_db + 60.0) / 60.0).clamp(0.0, 1.0) as f32;
        pre
    };
    MeterPacket::new(
        packet.sequence,
        remove_gain(packet.peak),
        remove_gain(packet.rms),
        remove_gain(packet.held_peak),
    )
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the clamped rounded result is an integer in 0..=100"
)]
fn percent(value: f64) -> f32 {
    let value = value.clamp(0.0, 1.0) * 100.0;
    value.round_ties_even() as f32
}

fn plural(count: usize, singular: &str) -> String {
    if count == 1 {
        format!("{count} {singular}")
    } else {
        format!("{count} {singular}s")
    }
}

fn colour_or(swatch: Swatch, fallback: impl FnOnce() -> String) -> String {
    match swatch {
        Swatch::Default => fallback(),
        Swatch::Red => "red".to_owned(),
        Swatch::Yellow => "yellow".to_owned(),
        Swatch::Green => "green".to_owned(),
        Swatch::Cyan => "cyan".to_owned(),
        Swatch::Blue => "blue".to_owned(),
        Swatch::Magenta => "magenta".to_owned(),
    }
}

/// The colour an output takes when none is stored, derived from its id.
#[must_use]
pub fn fallback_output_colour(id: &str) -> String {
    const COLOURS: [&str; 6] = ["red", "yellow", "green", "cyan", "blue", "magenta"];
    let total = id.chars().map(u32::from).fold(0_u32, u32::wrapping_add);
    let index = usize::try_from(total).unwrap_or_default() % COLOURS.len();
    COLOURS.get(index).copied().unwrap_or("red").to_owned()
}

/// The colour role an input takes when none is stored, derived from its icon.
#[must_use]
pub const fn fallback_input_role(icon: &str) -> &'static str {
    match icon.as_bytes() {
        b"music" => "green",
        b"voice" | b"call" => "blue",
        b"chat" | b"stream" => "magenta",
        b"game" => "red",
        b"system" | b"alerts" => "yellow",
        b"browser" => "cyan",
        b"media" | b"sfx" => "orange",
        _ => "textSecondary",
    }
}

/// The channel's letter (one Unicode alphanumeric scalar).
#[must_use]
pub fn channel_letter(name: &str) -> String {
    name.chars()
        .find(|character| character.is_alphanumeric())
        .map_or_else(
            || "?".to_owned(),
            |character| {
                let upper = character.to_uppercase().collect::<String>();
                if upper.chars().count() == 1 {
                    upper
                } else {
                    character.to_string()
                }
            },
        )
}

const fn channel_icon(icon: ChannelIcon) -> &'static str {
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

const fn device_icon(icon: DeviceIcon) -> &'static str {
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

const fn effect_kind(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::Equalizer => "equalizer",
        EffectKind::HighPass => "high_pass",
        EffectKind::LowPass => "low_pass",
        EffectKind::NoiseGate => "noise_gate",
        EffectKind::Compressor => "compressor",
        EffectKind::DeEsser => "de_esser",
    }
}

const fn effect_abbreviation(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::Equalizer => "eq",
        EffectKind::HighPass => "hp",
        EffectKind::LowPass => "lp",
        EffectKind::NoiseGate => "gate",
        EffectKind::Compressor => "comp",
        EffectKind::DeEsser => "de-ess",
    }
}

/// The inspector's full processor name.
#[must_use]
pub const fn effect_name(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::Equalizer => "Three-band equalizer",
        EffectKind::HighPass => "High-pass filter",
        EffectKind::LowPass => "Low-pass filter",
        EffectKind::NoiseGate => "Noise gate",
        EffectKind::Compressor => "Compressor",
        EffectKind::DeEsser => "De-esser",
    }
}

/// The collision-preserving id rule.
#[must_use]
pub fn new_id(name: &str, existing: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    let base = myxstream_core::ids::sanitise_id(name)
        .chars()
        .take(64)
        .collect::<String>();
    let used = existing
        .into_iter()
        .map(|value| value.as_ref().to_owned())
        .collect::<std::collections::BTreeSet<_>>();
    if !used.contains(&base) {
        return base;
    }
    // At most `used.len()` candidates can collide, so the search ends long
    // before the suffix space does; the base is the (never reached) answer
    // after that, and the daemon would refuse a duplicate id.
    let free = (2_u64..)
        .take(used.len().saturating_add(1))
        .map(|suffix| {
            let tail = format!("_{suffix}");
            let keep = 64_usize.saturating_sub(tail.len());
            format!("{}{}", base.chars().take(keep).collect::<String>(), tail)
        })
        .find(|candidate| !used.contains(candidate));
    free.unwrap_or(base)
}

#[cfg(test)]
mod tests;
