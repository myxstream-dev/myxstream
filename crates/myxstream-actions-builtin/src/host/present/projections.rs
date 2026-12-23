//! Action-specific key, clock and gauge faces.

use std::path::Path;

use myxstream_actions::{
    Settings,
    presentation::{
        AudioKeyTarget, AudioKeyTargetKind, ClockFace, ClockTimer, DialBackground, GaugeKeyFace,
        InfobarFace, InfobarStyle, MultimediaFace, MultimediaState, NativeFace, PageIndicator,
        VolumeKeyAction, WorldClockFace,
    },
};
use serde_json::Value;

use super::super::services::{
    AudioTargetAppearance, ControlRow, ControlRows, HostSnapshot, MediaSnapshot,
};
use super::{dial_background, flag, gauge_plate_colour, role, zone_caption};
use crate::manifests::ActionKind;

/// The Multimedia encoder card from the latest bounded MPRIS snapshot.
pub(in crate::host) fn multimedia_face(
    settings: &Settings,
    snapshot: &MediaSnapshot,
    transient: Option<MultimediaState>,
) -> NativeFace {
    let player = snapshot.active.as_ref();
    let state = transient.filter(|_| player.is_some()).unwrap_or_else(|| {
        if player.is_some_and(|value| value.playing) {
            MultimediaState::Playing
        } else if player.is_some() {
            MultimediaState::Paused
        } else {
            MultimediaState::None
        }
    });
    let scrolling = state == MultimediaState::Playing;
    NativeFace::Multimedia(Box::new(MultimediaFace {
        title: myxstream_actions::presentation::FaceLine::new(
            player.map_or_else(String::new, |value| {
                // clone: the presentation owns its text independently of the watched snapshot.
                value.title.clone()
            }),
            scrolling,
        ),
        artist: myxstream_actions::presentation::FaceLine::new(
            player.map_or_else(String::new, |value| {
                // clone: the presentation owns its text independently of the watched snapshot.
                value.artist.clone()
            }),
            scrolling,
        ),
        // clone: the presentation owns its text independently of the watched snapshot.
        player: player.map_or_else(String::new, |value| value.player.clone()),
        state,
        background: match settings.get("background").and_then(Value::as_str) {
            Some("transparent") => DialBackground::Transparent,
            _ => DialBackground::Plate,
        },
        plate_colour: role(settings, "plateColour", "key_ground"),
    }))
}

/// The name an audio key face shows for a target audiod has listed as absent
/// and deckd has not retained.
const MISSING_CHANNEL: &str = "Missing channel";

/// The name an audio face shows for its configured target: the listed or retained mixer name, else the control row's
/// name, else `Missing channel` once audiod is connected and has listed its
/// channels and mixes. `None` means no name was ever known and audiod has
/// not listed, so each face shows its own placeholder.
pub(super) fn audio_target_name(
    appearance: Option<&AudioTargetAppearance>,
    row: Option<&ControlRow>,
    rows: &ControlRows,
    host: &HostSnapshot,
) -> Option<String> {
    if let Some(appearance) = appearance {
        // clone: the face retains the mixer name after the shared host snapshot changes.
        Some(appearance.name.clone())
    } else if let Some(row) = row {
        // clone: the face owns its label after the shared row snapshot changes.
        Some(row.name.clone())
    } else if rows.connected && host.audio_targets.listed {
        Some(String::from(MISSING_CHANNEL))
    } else {
        None
    }
}

/// The Multimedia key's manifest state glyph (`audio.json`), which each
/// option's own glyph replaces.
const MEDIA_KEY_IMAGE: &str = "media-play-pause";

/// The Play Sound key's glyph and name: the built-in sound's own, or `note`
/// and the base name of a chosen file.
fn sound_face(settings: &Settings) -> Option<(String, String)> {
    if let Some(sound) = settings
        .get("sound")
        .and_then(Value::as_str)
        .and_then(myxstream_sounds::find)
        .filter(|sound| sound.picker_visible)
    {
        return Some((sound.id.to_owned(), sound.name.to_owned()));
    }
    let file = settings
        .get("file")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let name = Path::new(file)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())?;
    Some((String::from("note"), name.to_owned()))
}

/// The glyph of a Multimedia key option. Play / Pause follows the
/// active player's state, and shows the combined glyph while no player's
/// status is known.
fn transport_glyph(settings: &Settings, media: &MediaSnapshot) -> &'static str {
    fixed_transport_glyph(settings).unwrap_or(match media.active.as_ref() {
        Some(player) if player.playing => "play",
        Some(_) => "pause",
        None => MEDIA_KEY_IMAGE,
    })
}

/// The glyph of a transport key whose face never follows the player:
/// Previous, Next and Stop. `None` for Play / Pause.
fn fixed_transport_glyph(settings: &Settings) -> Option<&'static str> {
    match settings.get("action").and_then(Value::as_str) {
        Some("previous") => Some("media-prev"),
        Some("next") => Some("media-next"),
        Some("stop") => Some("media-stop"),
        _ => None,
    }
}

fn brightness_glyph(settings: &Settings) -> &'static str {
    match settings.get("action").and_then(Value::as_str) {
        Some("darker") => "brightness-down",
        Some("maximum") => "brightness-max",
        Some("high") => "brightness-high",
        Some("medium") => "brightness-medium",
        Some("low") => "brightness-low",
        Some("minimum") => "brightness-min",
        Some("level") => "brightness-level",
        _ => "brightness-up",
    }
}

/// `face` posed for the control's state `state`,
/// for the preview of that one state. Mute's state 1 is muted and state 0
/// live (`presented_state`). A Play / Pause key in a known pose draws that
/// state's own image, so it stands in no glyph (`key_face`). Every other
/// face does not depend on the state index.
pub(in crate::host) fn posed_key_face(
    kind: ActionKind,
    settings: &Settings,
    face: NativeFace,
    state: usize,
) -> Option<NativeFace> {
    match face {
        NativeFace::MuteKey {
            target, available, ..
        } => Some(NativeFace::MuteKey {
            target,
            muted: state == 1,
            available,
        }),
        NativeFace::GlyphKey { .. }
            if kind == ActionKind::Media && fixed_transport_glyph(settings).is_none() =>
        {
            None
        }
        face => Some(face),
    }
}

/// The state a Play / Pause key presents: Playing (0) while the active player plays, otherwise Paused (1),
/// including while no player's status is known.
pub(super) fn media_state(media: &MediaSnapshot) -> u16 {
    u16::from(!media.active.as_ref().is_some_and(|player| player.playing))
}

/// A Multimedia key while it shows a failure report: its option's glyph
/// under the generic overlay. A sound keeps its own
/// glyph in the Play Sound key's orange.
pub(super) fn media_report_face(settings: &Settings, media: &MediaSnapshot) -> NativeFace {
    if settings.get("action").and_then(Value::as_str) == Some("sound") {
        return NativeFace::GlyphKey {
            glyph: sound_face(settings).map_or_else(|| String::from("note"), |(glyph, _)| glyph),
            role: Some(String::from("orange")),
            replaces: String::from(MEDIA_KEY_IMAGE),
        };
    }
    NativeFace::GlyphKey {
        glyph: String::from(transport_glyph(settings, media)),
        role: None,
        replaces: String::from(MEDIA_KEY_IMAGE),
    }
}

/// The settings-and-snapshot key face shared by live presentation and the
/// authoring preview. No host operation is performed to construct it.
#[expect(
    clippy::too_many_lines,
    reason = "one exhaustive dispatch keeps every native key face in the provider"
)]
pub(in crate::host) fn key_face(
    kind: ActionKind,
    settings: &Settings,
    rows: &ControlRows,
    host: &HostSnapshot,
    media: &MediaSnapshot,
) -> Option<NativeFace> {
    if kind == ActionKind::Brightness {
        return Some(NativeFace::GlyphKey {
            glyph: String::from(brightness_glyph(settings)),
            role: None,
            replaces: String::from("brightness-up"),
        });
    }
    if kind == ActionKind::VirtualToggle {
        let target = settings
            .get("device")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let (glyph, replaces) = if target.is_empty() {
            ("cat-device", "virtual-hidden")
        } else {
            match host.device(target).and_then(|deck| deck.virtual_visible) {
                Some(true) => ("virtual-shown", "virtual-shown"),
                Some(false) => ("virtual-hidden", "virtual-hidden"),
                None if host.devices_listed => ("device-notfound", "virtual-hidden"),
                None => return None,
            }
        };
        return Some(NativeFace::GlyphKey {
            glyph: String::from(glyph),
            role: Some(String::from("yellow")),
            replaces: String::from(replaces),
        });
    }
    if kind == ActionKind::SystemInfo {
        return Some(system_information_face(settings, host));
    }
    if kind == ActionKind::AiUsage {
        return Some(ai_usage_face(settings, host));
    }
    if kind == ActionKind::DesktopIntegration {
        let operation = settings
            .get("operation")
            .and_then(Value::as_str)
            .unwrap_or("menu");
        let (glyph, replaces) = host.desktop.integration.key_glyphs(operation);
        return Some(NativeFace::GlyphKey {
            glyph: glyph.to_owned(),
            role: None,
            replaces: replaces.to_owned(),
        });
    }
    if kind == ActionKind::Url && settings.get("openWith").and_then(Value::as_str) == Some("get") {
        return Some(NativeFace::GlyphKey {
            glyph: String::from("website-get"),
            role: None,
            replaces: String::from("website"),
        });
    }
    if kind == ActionKind::Media {
        if settings.get("action").and_then(Value::as_str) == Some("sound") {
            return sound_face(settings).map(|(glyph, name)| NativeFace::SoundKey { glyph, name });
        }
        let glyph = transport_glyph(settings, media);
        // A Play / Pause key with a known status presents its Playing or
        // Paused state's own image; the swap stands in only while no status
        // is known.
        if matches!(glyph, "play" | "pause") {
            return None;
        }
        return Some(NativeFace::GlyphKey {
            glyph: String::from(glyph),
            role: None,
            replaces: String::from(MEDIA_KEY_IMAGE),
        });
    }
    if !matches!(kind, ActionKind::AudioMute | ActionKind::AudioVolume) {
        return None;
    }
    let target = settings.get("target").and_then(Value::as_object)?;
    let appearance = host.audio_target(target);
    let row = rows.row(target);
    let target_kind = match target.get("kind").and_then(Value::as_str) {
        Some("input") => AudioKeyTargetKind::Input,
        Some("output") => AudioKeyTargetKind::Output,
        _ => AudioKeyTargetKind::Send,
    };
    // While audiod is away the face keeps its glyph and any retained name,
    // unavailable; with no name ever known it shows none.
    let name = audio_target_name(appearance, row, rows, host).unwrap_or_default();
    let target = AudioKeyTarget {
        name,
        icon: appearance.map_or_else(
            || match target_kind {
                AudioKeyTargetKind::Input => String::from("microphone"),
                AudioKeyTargetKind::Output => String::from("speaker"),
                AudioKeyTargetKind::Send => String::from("general"),
            },
            |appearance| {
                // clone: the face owns its icon after the host snapshot changes.
                appearance.icon.clone()
            },
        ),
        destination_icon: appearance
            .and_then(|appearance| {
                // clone: the face owns its destination icon after the host snapshot changes.
                appearance.destination_icon.clone()
            })
            .or_else(|| (target_kind == AudioKeyTargetKind::Send).then(|| String::from("speaker"))),
        kind: target_kind,
    };
    let muted = row.and_then(|row| row.muted) == Some(true);
    let available = appearance.is_some_and(|appearance| appearance.available)
        && row.is_some_and(|row| {
            row.available
                && row.muted.is_some()
                && row.routed != Some(false)
                && (kind != ActionKind::AudioVolume || row.volume.is_some())
        });
    if kind == ActionKind::AudioMute {
        return Some(NativeFace::MuteKey {
            target,
            muted,
            available,
        });
    }
    let (action, amount) = volume_key_action(settings);
    Some(NativeFace::VolumeKey {
        target,
        action,
        amount,
        volume: row.and_then(|row| row.volume).unwrap_or(0.0),
        muted,
        available,
    })
}

#[expect(
    clippy::too_many_lines,
    reason = "one exhaustive metric match keeps the system face vocabulary together"
)]
pub(in crate::host) fn system_information_face(
    settings: &Settings,
    host: &HostSnapshot,
) -> NativeFace {
    let metric = settings
        .get("metric")
        .and_then(Value::as_str)
        .filter(|metric| {
            matches!(
                *metric,
                "memory" | "swap" | "disk" | "temperature" | "battery"
            )
        })
        .unwrap_or("cpu");
    let readings = &host.desktop.system;
    let mount = settings.get("mount").and_then(Value::as_str).unwrap_or("/");
    let (glyph, title, reading, band, detail, meter, warning, available) = match metric {
        "memory" => readings.memory.map_or_else(
            || unavailable_gauge("info-memory", "Memory", "UNAVAILABLE"),
            |percent| {
                available_gauge(
                    "info-memory",
                    "Memory",
                    percent,
                    "",
                    readings.memory_used_bytes.map(binary_amount),
                    percent >= 90,
                )
            },
        ),
        "swap" => readings.swap.map_or_else(
            || unavailable_gauge("info-swap", "Swap", "NO SWAP"),
            |swap| {
                if swap.total_bytes == 0 {
                    unavailable_gauge("info-swap", "Swap", "NO SWAP")
                } else {
                    available_gauge(
                        "info-swap",
                        "Swap",
                        swap.percent,
                        "",
                        Some(binary_amount(swap.used_bytes)),
                        swap.percent >= 90,
                    )
                }
            },
        ),
        "disk" => readings.disks.get(mount).map_or_else(
            || {
                unavailable_gauge(
                    "info-disk",
                    format!("Disk {mount}"),
                    if readings.disk_starting.contains(mount) {
                        ""
                    } else {
                        "UNAVAILABLE"
                    },
                )
            },
            |disk| {
                available_gauge(
                    "info-disk",
                    format!("Disk {mount}"),
                    disk.percent,
                    "",
                    Some(binary_amount(disk.used_bytes)),
                    disk.percent >= 90,
                )
            },
        ),
        "temperature" => readings.temperature_celsius.map_or_else(
            || unavailable_gauge("info-temperature", "Temp", "UNAVAILABLE"),
            |temperature| {
                (
                    String::from("info-temperature"),
                    String::from("Temp"),
                    format!("{temperature}°C"),
                    String::new(),
                    None,
                    Some(u8::try_from(temperature.clamp(0, 100)).unwrap_or_default()),
                    temperature >= 85,
                    true,
                )
            },
        ),
        "battery" => readings.battery.as_ref().map_or_else(
            || unavailable_gauge("info-battery", "Battery", "NO BATTERY"),
            |battery| {
                available_gauge(
                    "info-battery",
                    "Battery",
                    battery.capacity,
                    "",
                    None,
                    battery.capacity <= 10 && battery.status != "Charging",
                )
            },
        ),
        _ => readings.cpu.map_or_else(
            || {
                unavailable_gauge(
                    "info-cpu",
                    "CPU",
                    if readings.cpu_starting {
                        ""
                    } else {
                        "UNAVAILABLE"
                    },
                )
            },
            |percent| available_gauge("info-cpu", "CPU", percent, "", None, percent >= 90),
        ),
    };
    NativeFace::GaugeKey(Box::new(GaugeKeyFace {
        glyph,
        title,
        reading,
        band,
        detail,
        meter,
        warning,
        available,
        background: dial_background(settings),
        plate_colour: gauge_plate_colour(settings),
    }))
}

pub(in crate::host) fn ai_usage_face(settings: &Settings, host: &HostSnapshot) -> NativeFace {
    let agent_id = settings
        .get("agent")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if agent_id.is_empty() {
        return NativeFace::GaugeKey(Box::new(GaugeKeyFace {
            glyph: String::from("ai-usage"),
            title: String::from("AI Usage"),
            reading: String::from("–"),
            band: String::from("Choose an agent"),
            detail: None,
            meter: None,
            warning: false,
            available: false,
            background: dial_background(settings),
            plate_colour: gauge_plate_colour(settings),
        }));
    }
    let stat = settings
        .get("stat")
        .and_then(Value::as_str)
        .filter(|stat| {
            matches!(
                *stat,
                "limit-left"
                    | "limit-used"
                    | "reset"
                    | "tokens-today"
                    | "prompts-today"
                    | "sessions-today"
            )
        })
        .unwrap_or("limit-left");
    let selected_window = settings
        .get("window")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let agent = host
        .desktop
        .ai_usage
        .agents
        .iter()
        .find(|agent| agent.id == agent_id);
    let mut face = match agent {
        None => GaugeKeyFace {
            glyph: String::from("ai-usage"),
            title: String::from("AI Usage"),
            reading: String::from("–"),
            band: String::from("NO DATA"),
            detail: None,
            meter: None,
            warning: false,
            available: false,
            background: dial_background(settings),
            plate_colour: gauge_plate_colour(settings),
        },
        Some(agent) if agent.signed_out => GaugeKeyFace {
            glyph: String::from("ai-usage"),
            // clone: the face owns the external record's admitted display name.
            title: agent.name.clone(),
            reading: String::from("–"),
            band: String::from("SIGN IN"),
            detail: None,
            meter: None,
            warning: false,
            available: false,
            background: dial_background(settings),
            plate_colour: gauge_plate_colour(settings),
        },
        Some(agent) => ai_usage_stat_face(
            settings,
            agent,
            stat,
            selected_window,
            host.desktop.ai_usage.observed_at_unix,
        ),
    };
    if let Some(agent) = agent
        && face.available
        && host
            .desktop
            .ai_usage
            .observed_at_unix
            .saturating_sub(agent.updated_at_unix)
            > 30 * 60
    {
        face.band = String::from("STALE");
    }
    NativeFace::GaugeKey(Box::new(face))
}

fn ai_usage_stat_face(
    settings: &Settings,
    agent: &super::super::services::AiUsageAgent,
    stat: &str,
    selected_window: &str,
    now: i64,
) -> GaugeKeyFace {
    let limit_stat = matches!(stat, "limit-left" | "limit-used" | "reset");
    let limit = limit_stat
        .then(|| {
            if selected_window.is_empty() {
                agent.limits.first()
            } else {
                agent
                    .limits
                    .iter()
                    .find(|limit| limit.label == selected_window)
            }
        })
        .flatten();
    if limit_stat && limit.is_none() {
        return GaugeKeyFace {
            glyph: String::from("ai-usage"),
            // clone: the face owns the external record's admitted display name.
            title: agent.name.clone(),
            reading: String::from("–"),
            band: String::from("NO LIMIT"),
            detail: None,
            meter: None,
            warning: false,
            available: false,
            background: dial_background(settings),
            plate_colour: gauge_plate_colour(settings),
        };
    }
    let (reading, band, meter, warning) = match (stat, limit) {
        ("limit-used", Some(limit)) => {
            let used = limit_percent(limit, now);
            (
                format!("{used}%"),
                String::from("USED"),
                Some(used),
                used >= 90,
            )
        }
        ("reset", Some(limit)) => {
            let Some(reset) = limit.resets_at_unix else {
                return unavailable_ai_reset(settings, agent);
            };
            (
                reset_duration(reset.saturating_sub(now)),
                String::from("TO RESET"),
                None,
                false,
            )
        }
        ("tokens-today", _) => (
            scaled_amount(agent.today_total_tokens, 1000, &["", "K", "M", "B"]),
            String::from("TOKENS TODAY"),
            None,
            false,
        ),
        ("prompts-today", _) => (
            agent.today_prompts.to_string(),
            String::from("PROMPTS TODAY"),
            None,
            false,
        ),
        ("sessions-today", _) => (
            agent.today_sessions.to_string(),
            String::from("SESSIONS TODAY"),
            None,
            false,
        ),
        ("limit-left", Some(limit)) => {
            let left = 100_u8.saturating_sub(limit_percent(limit, now));
            (
                format!("{left}%"),
                String::from("LEFT"),
                Some(left),
                left <= 10,
            )
        }
        _ => return unavailable_ai_limit(settings, agent),
    };
    GaugeKeyFace {
        glyph: String::from("ai-usage"),
        // clone: the face owns the external record's admitted display name.
        title: agent.name.clone(),
        reading,
        band,
        detail: None,
        meter,
        warning,
        available: true,
        background: dial_background(settings),
        plate_colour: gauge_plate_colour(settings),
    }
}

fn limit_percent(limit: &super::super::services::AiUsageLimit, now: i64) -> u8 {
    if limit.resets_at_unix.is_some_and(|reset| reset <= now) {
        0
    } else {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped rounded percentage is 0…100"
        )]
        {
            (limit.percent * 100.0).round().clamp(0.0, 100.0) as u8
        }
    }
}

fn unavailable_ai_limit(
    settings: &Settings,
    agent: &super::super::services::AiUsageAgent,
) -> GaugeKeyFace {
    GaugeKeyFace {
        glyph: String::from("ai-usage"),
        // clone: the face owns the external record's admitted display name.
        title: agent.name.clone(),
        reading: String::from("–"),
        band: String::from("NO LIMIT"),
        detail: None,
        meter: None,
        warning: false,
        available: false,
        background: dial_background(settings),
        plate_colour: gauge_plate_colour(settings),
    }
}

fn unavailable_ai_reset(
    settings: &Settings,
    agent: &super::super::services::AiUsageAgent,
) -> GaugeKeyFace {
    let mut face = unavailable_ai_limit(settings, agent);
    face.band = String::from("NO RESET");
    face
}

fn reset_duration(seconds: i64) -> String {
    if seconds <= 0 {
        return String::from("now");
    }
    let days = seconds / 86_400;
    let hours = (seconds % 86_400) / 3_600;
    let minutes = (seconds % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if seconds < 60 {
        String::from("<1m")
    } else {
        format!("{minutes}m")
    }
}

type GaugeParts = (
    String,
    String,
    String,
    String,
    Option<String>,
    Option<u8>,
    bool,
    bool,
);

fn available_gauge(
    glyph: &str,
    title: impl Into<String>,
    percent: u8,
    band: &str,
    detail: Option<String>,
    warning: bool,
) -> GaugeParts {
    (
        glyph.to_owned(),
        title.into(),
        format!("{percent}%"),
        band.to_owned(),
        detail,
        Some(percent),
        warning,
        true,
    )
}

fn unavailable_gauge(glyph: &str, title: impl Into<String>, band: &str) -> GaugeParts {
    (
        glyph.to_owned(),
        title.into(),
        String::from("–"),
        band.to_owned(),
        None,
        None,
        false,
        false,
    )
}

fn binary_amount(bytes: u64) -> String {
    scaled_amount(bytes, 1024, &["", "K", "M", "G", "T"])
}

fn scaled_amount(value: u64, base: u64, units: &[&str]) -> String {
    let mut divisor = 1_u64;
    let mut unit = 0_usize;
    while unit + 1 < units.len() && value >= divisor.saturating_mul(base) {
        divisor = divisor.saturating_mul(base);
        unit += 1;
    }
    let mut rounded_tenths =
        (u128::from(value) * 10 + u128::from(divisor / 2)) / u128::from(divisor);
    if unit + 1 < units.len() && rounded_tenths >= u128::from(base) * 10 {
        divisor = divisor.saturating_mul(base);
        unit += 1;
        rounded_tenths = (u128::from(value) * 10 + u128::from(divisor / 2)) / u128::from(divisor);
    }
    let suffix = units.get(unit).copied().unwrap_or_default();
    if unit > 0 && rounded_tenths < 1000 {
        format!("{}.{:01}{suffix}", rounded_tenths / 10, rounded_tenths % 10)
    } else {
        let rounded = (u128::from(value) + u128::from(divisor / 2)) / u128::from(divisor);
        format!("{rounded}{suffix}")
    }
}

/// A Clock or World Clock face described entirely from authored settings.
/// Live presentation adds only the optional running timer.
pub(in crate::host) fn authoring_clock_face(
    kind: ActionKind,
    settings: &Settings,
    dial: bool,
) -> Option<NativeFace> {
    match kind {
        ActionKind::Clock => Some(clock_face(settings, 0, None, false)),
        ActionKind::WorldClock => Some(world_clock_face(settings, 0, dial)),
        _ => None,
    }
}

pub(in crate::host) fn clock_face(
    settings: &Settings,
    state: u16,
    timer: Option<ClockTimer>,
    timer_done: bool,
) -> NativeFace {
    let (zone, label) = zone_caption(settings, state);
    NativeFace::Clock(ClockFace {
        design: role(settings, "face", "default"),
        zone,
        label,
        timer,
        timer_done,
        background: dial_background(settings),
        plate_colour: role(settings, "plateColour", "key_ground"),
        show_date: flag(settings, "showDate"),
        show_seconds: flag(settings, "showSeconds"),
        show_face: flag(settings, "showFace"),
        flash_colons: flag(settings, "flashColons"),
        strip_colons: flag(settings, "stripColons"),
        show_weekday: flag(settings, "showWeekday"),
        hour12: flag(settings, "hour12"),
        time_colour: role(settings, "timeColour", "fg_bright"),
        date_colour: role(settings, "dateColour", "fg_bright"),
        face_colour: role(settings, "faceColour", "surface_2"),
    })
}

pub(in crate::host) fn world_clock_face(settings: &Settings, state: u16, dial: bool) -> NativeFace {
    let (zone, caption) = zone_caption(settings, state);
    let label = if dial && caption.is_empty() {
        String::from("Local")
    } else {
        caption
    };
    NativeFace::WorldClock(WorldClockFace {
        zone,
        label,
        background: dial_background(settings),
        plate_colour: role(settings, "plateColour", "key_ground"),
        show_date: flag(settings, "showDate"),
        long_time: flag(settings, "longTime"),
        hour12: flag(settings, "hour12"),
        icon_colour: role(settings, "iconColour", "fg_bright"),
        show_ticks: flag(settings, "showTicks"),
    })
}

pub(super) fn volume_key_action(settings: &Settings) -> (VolumeKeyAction, u8) {
    let action = match settings.get("action").and_then(Value::as_str) {
        Some("decrease") => VolumeKeyAction::Decrease,
        Some("set") => VolumeKeyAction::Set,
        _ => VolumeKeyAction::Increase,
    };
    let (field, default_amount) = if action == VolumeKeyAction::Set {
        ("level", 50)
    } else {
        ("step", 5)
    };
    let amount = settings
        .get(field)
        .and_then(Value::as_f64)
        .map_or(f64::from(default_amount), |value| {
            if value <= 1.0 { value * 100.0 } else { value }
        })
        .round()
        .clamp(0.0, 100.0)
        .to_string()
        .parse::<u8>()
        .unwrap_or(default_amount);
    (action, amount)
}

/// The Infobar face of "Clock and pages": its
/// components as typed fields, with the style's own touch tint while
/// `touchTint` is the style default. Missing or unknown values read as the
/// defaults. deckd adds the page and the time. The provider presents it
/// for a live slot and describes it for previews
/// (`ActionProvider::authoring_native_face`).
pub(in crate::host) fn infobar_face(settings: &Settings) -> InfobarFace {
    let defaults = InfobarFace::default();
    let text = |key: &str| settings.get(key).and_then(Value::as_str);
    let check = |key: &str, default: bool| {
        settings
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(default)
    };
    let style = match text("style") {
        Some("thin") => InfobarStyle::Thin,
        Some("dots") => InfobarStyle::Dots,
        Some("analogue") => InfobarStyle::Analogue,
        Some("terminal") => InfobarStyle::Terminal,
        _ => InfobarStyle::Digital,
    };
    let page_indicator = match text("pageIndicator") {
        Some("none") => PageIndicator::None,
        Some("count") => PageIndicator::Count,
        _ => PageIndicator::Pips,
    };
    let tint = role(settings, "touchTint", "");
    InfobarFace {
        style,
        show_time: check("showTime", defaults.show_time),
        show_seconds: check("showSeconds", defaults.show_seconds),
        hour24: !check("hour12", !defaults.hour24),
        show_date: check("showDate", defaults.show_date),
        show_page_name: check("showPageName", defaults.show_page_name),
        page_indicator,
        zone: text("zone")
            .filter(|zone| !zone.is_empty())
            .map(str::to_owned),
        time_colour: match text("timeColour") {
            None | Some("default") => String::from(style.default_time_colour()),
            Some(chosen) => String::from(chosen),
        },
        date_colour: role(settings, "dateColour", &defaults.date_colour),
        touch_tint: if tint.is_empty() {
            String::from(style.default_tint())
        } else {
            tint
        },
    }
}
