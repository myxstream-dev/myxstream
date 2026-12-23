//! Provider-owned fixed poses for contained previews.

use std::sync::Arc;

use myxstream_actions::{
    ActionId, Controller, Settings,
    presentation::{NativeFace, VolumeKeyAction, format_timer_duration},
    provider::ContainedFace,
};
use myxstream_core::timestamp::Timestamp;
use serde_json::Value;

use super::{
    AiUsageAgent, AiUsageLimit, BatteryReading, BuiltinProvider, ControlRows, HostSnapshot,
    MediaSnapshot, UsageReading, present,
};
use crate::manifests::ActionKind;

const LEVEL: u8 = 50;
const LOCAL_TIME: &str = "2000-01-03T10:10:30Z";

impl BuiltinProvider {
    pub(super) fn contained_preview(
        &self,
        action: &ActionId,
        controller: Controller,
        settings: &Settings,
        state: usize,
        pages: &[&str],
    ) -> Option<ContainedFace> {
        let kind = crate::manifests::classify(&action.action)?;
        let dial = controller == Controller::Encoder;
        let mut readout = None;
        let mut local_time = None;
        let face = match kind {
            ActionKind::Clock | ActionKind::WorldClock => {
                local_time = Some(Timestamp::parse(LOCAL_TIME).ok()?);
                let state = u16::try_from(state).unwrap_or(0);
                if kind == ActionKind::Clock {
                    present::clock_face(settings, state, None, false)
                } else {
                    present::world_clock_face(settings, state, dial)
                }
            }
            ActionKind::Timer => {
                let seconds = settings
                    .get("duration")
                    .and_then(Value::as_u64)
                    .unwrap_or(30);
                present::timer_key_face(settings, format_timer_duration(seconds))
            }
            ActionKind::BrightnessDial => present::level_dial_face(settings, Some(LEVEL)),
            ActionKind::Media if dial => {
                present::multimedia_face(settings, &MediaSnapshot::default(), None)
            }
            ActionKind::AudioMute | ActionKind::AudioVolume => {
                let (face, audio_readout) = self.posed_audio(kind, settings, dial)?;
                readout = audio_readout;
                face
            }
            ActionKind::PageGoto => {
                let target = settings.get("page").and_then(Value::as_str)?;
                page_number_face((pages.iter().position(|page| *page == target)? + 1).to_string())
            }
            ActionKind::SystemInfo => {
                present::system_information_face(settings, &system_pose(settings))
            }
            ActionKind::AiUsage => {
                // clone: release the watch guard before reading the admitted agent names.
                let host = Arc::clone(&self.host.borrow());
                present::ai_usage_face(settings, &usage_pose(settings, &host))
            }
            ActionKind::Brightness | ActionKind::Media => present::key_face(
                kind,
                settings,
                &ControlRows::default(),
                &HostSnapshot::default(),
                &MediaSnapshot::default(),
            )?,
            _ => return None,
        };
        Some(ContainedFace {
            face,
            local_time,
            readout,
        })
    }

    fn posed_audio(
        &self,
        kind: ActionKind,
        settings: &Settings,
        dial: bool,
    ) -> Option<(NativeFace, Option<String>)> {
        // clone: release the watch guard before resolving target identity.
        let host = Arc::clone(&self.host.borrow());
        let rows = ControlRows::default();
        let mut readout = None;
        if dial {
            let NativeFace::VolumeDial(mut face) =
                present::authoring_volume_face(settings, &rows, &host)
            else {
                return None;
            };
            if settings.get("target").and_then(Value::as_object).is_some() {
                face.available = true;
                face.volume = Some(f64::from(LEVEL) / 100.0);
                face.level = Some(12); // Half of the live dial's 24 meter steps.
            }
            return Some((NativeFace::VolumeDial(face), None));
        }
        let face = match present::key_face(kind, settings, &rows, &host, &MediaSnapshot::default())?
        {
            NativeFace::MuteKey { target, .. } => NativeFace::MutePreview { target },
            NativeFace::VolumeKey {
                target,
                action,
                amount,
                ..
            } => {
                readout = Some(if present::volume_shows_action(&self.catalogue, settings) {
                    let prefix = match action {
                        VolumeKeyAction::Increase => "+",
                        VolumeKeyAction::Decrease => "-",
                        VolumeKeyAction::Set => "=",
                    };
                    format!("{prefix}{amount}%")
                } else {
                    format!("{LEVEL}%")
                });
                NativeFace::VolumeKey {
                    target,
                    action,
                    amount,
                    volume: f64::from(LEVEL) / 100.0,
                    muted: false,
                    available: true,
                }
            }
            _ => return None,
        };
        Some((face, readout))
    }
}

pub(super) fn page_number_face(text: String) -> NativeFace {
    NativeFace::Text {
        text,
        role: String::from("nav"),
        fill: true,
    }
}

fn system_pose(settings: &Settings) -> HostSnapshot {
    let mut host = HostSnapshot::default();
    let readings = &mut host.desktop.system;
    let usage = UsageReading {
        used_bytes: 1024_u64.pow(3),
        total_bytes: 2 * 1024_u64.pow(3),
        percent: LEVEL,
    };
    readings.cpu = Some(LEVEL);
    readings.memory = Some(LEVEL);
    readings.memory_used_bytes = Some(usage.used_bytes);
    readings.swap = Some(usage);
    let mount = settings.get("mount").and_then(Value::as_str).unwrap_or("/");
    readings.disks.insert(mount.to_owned(), usage);
    readings.temperature_celsius = Some(i16::from(LEVEL));
    readings.battery = Some(BatteryReading {
        capacity: LEVEL,
        status: String::new(),
    });
    host
}

fn usage_pose(settings: &Settings, snapshot: &HostSnapshot) -> HostSnapshot {
    let mut host = HostSnapshot::default();
    let agent = settings
        .get("agent")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !agent.is_empty() {
        let window = settings
            .get("window")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty());
        host.desktop.ai_usage.agents.push(AiUsageAgent {
            id: agent.to_owned(),
            name: snapshot
                .desktop
                .ai_usage
                .agents
                .iter()
                .find(|candidate| candidate.id == agent)
                .map_or("AI Usage", |candidate| candidate.name.as_str())
                .to_owned(),
            limits: vec![AiUsageLimit {
                label: window.unwrap_or("Limit").to_owned(),
                percent: 0.5,
                resets_at_unix: Some(3600),
            }],
            today_total_tokens: 1000,
            today_prompts: 10,
            today_sessions: 1,
            ..AiUsageAgent::default()
        });
    }
    host
}
