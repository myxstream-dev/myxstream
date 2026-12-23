//! Pure Settings projections.
//!
//! The screen owns interaction state; daemon DTOs stay in the root mirrors.
//! This module contains the deterministic parts shared by the Settings-hosted
//! and Control-Desk-hosted Devices forms: section metadata, timing choices,
//! input validation and the state inventory. No projection owns a theme or
//! performs I/O.

use std::time::{Duration, Instant};

use myxstream_ipc::dto::audio::model::device_sort_key;
use myxstream_ipc::dto::deck::device::{
    ContextDecision, ContextMode, DeviceState, ScreensaverSource,
};
use myxstream_ipc::types::Id;

/// The eight Settings sections. The first seven keep their numbered order;
/// Developer Mode follows Advanced when enabled.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Section {
    #[default]
    General,
    Audio,
    Bar,
    Devices,
    DeckProfiles,
    Plugins,
    Advanced,
    Developer,
}

impl Section {
    pub const STANDARD: [Self; 7] = [
        Self::General,
        Self::Audio,
        Self::Bar,
        Self::Devices,
        Self::DeckProfiles,
        Self::Plugins,
        Self::Advanced,
    ];

    pub const ALL: [Self; 8] = [
        Self::General,
        Self::Audio,
        Self::Bar,
        Self::Devices,
        Self::DeckProfiles,
        Self::Plugins,
        Self::Advanced,
        Self::Developer,
    ];

    #[must_use]
    pub const fn visible(developer_mode: bool) -> &'static [Self] {
        if developer_mode {
            &Self::ALL
        } else {
            &Self::STANDARD
        }
    }

    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Audio => "audio",
            Self::Bar => "bar",
            Self::Devices => "control",
            Self::DeckProfiles => "deck-profiles",
            Self::Plugins => "plugins",
            Self::Advanced => "advanced",
            Self::Developer => "developer",
        }
    }

    /// The navigation row's caption: its digit (`index + 1`)
    /// and label.
    #[must_use]
    pub const fn numbered_label(self) -> &'static str {
        match self {
            Self::General => "1  General",
            Self::Audio => "2  Audio Controls",
            Self::Bar => "3  Desktop Bar",
            Self::Devices => "4  Deck Devices",
            Self::DeckProfiles => "5  Deck Profiles",
            Self::Plugins => "6  Plugins",
            Self::Advanced => "7  Advanced",
            Self::Developer => "8  Developer Mode",
        }
    }

    /// The navigation label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Audio => "Audio Controls",
            Self::Bar => "Desktop Bar",
            Self::Devices => "Deck Devices",
            Self::DeckProfiles => "Deck Profiles",
            Self::Plugins => "Plugins",
            Self::Advanced => "Advanced",
            Self::Developer => "Developer Mode",
        }
    }

    /// Footer guidance.
    #[must_use]
    pub const fn guidance(self) -> &'static str {
        match self {
            Self::DeckProfiles => {
                "/ filters · ↑ / ↓ selects · Return uses · Delete removes · Escape closes"
            }
            Self::Devices => "↑ / ↓ selects · Return opens · Escape closes",
            Self::General | Self::Audio | Self::Bar | Self::Advanced => {
                "Tab moves · Space toggles · Escape closes"
            }
            Self::Developer | Self::Plugins => "Tab moves · Return/Space activates · Escape closes",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|section| section.key() == key)
    }
}

/// Where the shared Devices form is mounted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DevicesHost {
    Settings,
    LegacySheet,
}

/// One permitted sleep choice. The daemon stores `minutes = 0` for both
/// Never and When desktop locks; `sleep_on_lock` distinguishes them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SleepChoice {
    pub key: &'static str,
    pub label: &'static str,
    pub minutes: u16,
    pub on_lock: bool,
}

pub const SLEEP_CHOICES: [SleepChoice; 8] = [
    SleepChoice {
        key: "10",
        label: "10 minutes",
        minutes: 10,
        on_lock: false,
    },
    SleepChoice {
        key: "15",
        label: "15 minutes",
        minutes: 15,
        on_lock: false,
    },
    SleepChoice {
        key: "20",
        label: "20 minutes",
        minutes: 20,
        on_lock: false,
    },
    SleepChoice {
        key: "25",
        label: "25 minutes",
        minutes: 25,
        on_lock: false,
    },
    SleepChoice {
        key: "30",
        label: "30 minutes",
        minutes: 30,
        on_lock: false,
    },
    SleepChoice {
        key: "60",
        label: "1 hour",
        minutes: 60,
        on_lock: false,
    },
    SleepChoice {
        key: "0",
        label: "Never",
        minutes: 0,
        on_lock: false,
    },
    SleepChoice {
        key: "lock",
        label: "When desktop locks",
        minutes: 0,
        on_lock: true,
    },
];

/// Screensaver timeout choices, value `minutes` with 0 for Never
/// (presets only).
pub const SAVER_CHOICES: [(&str, &str, u16); 7] = [
    ("5", "5 minutes", 5),
    ("10", "10 minutes", 10),
    ("15", "15 minutes", 15),
    ("20", "20 minutes", 20),
    ("25", "25 minutes", 25),
    ("30", "30 minutes", 30),
    ("0", "Never", 0),
];

/// The ten themed screensavers plus the three special choices.
/// Values are protocol source/theme tokens.
pub const SCREENSAVERS: [(&str, &str); 14] = [
    ("off", "Off · keys go dark"),
    ("decrypt", "Decrypt"),
    ("rain", "Rain"),
    ("beams", "Beams"),
    ("synthgrid", "Synthgrid"),
    ("waves", "Waves"),
    ("burn", "Burn"),
    ("matrix", "Matrix"),
    ("blackhole", "Blackhole"),
    ("spotlights", "Spotlights"),
    ("vhstape", "VHS tape"),
    ("clock", "Clock only"),
    ("branding", "myXstream branding"),
    ("custom", "Custom image…"),
];

pub const FIT_CHOICES: [(&str, &str); 5] = [
    ("fit", "Fit"),
    ("fill", "Fill"),
    ("stretch", "Stretch"),
    ("tile", "Tile"),
    ("center", "Center"),
];

/// A positive screensaver starts strictly before a positive sleep.
#[must_use]
pub fn visible_sleep_choices(saver_minutes: u16, saver_enabled: bool) -> Vec<SleepChoice> {
    SLEEP_CHOICES
        .into_iter()
        .filter(|choice| {
            choice.minutes == 0
                || !saver_enabled
                || saver_minutes == 0
                || choice.minutes > saver_minutes
        })
        .collect()
}

/// `#RRGGBB`, exactly; input remains visible and invalid text is never sent.
#[must_use]
pub fn valid_background(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 7
        && bytes.first() == Some(&b'#')
        && bytes
            .get(1..)
            .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit))
}

/// The device count beside the selector.
#[must_use]
pub fn device_count_label(count: usize) -> String {
    if count == 1 {
        "1 device".to_owned()
    } else {
        format!("{count} devices")
    }
}

/// `relativeLastSeen`: "offline"
/// without a time, then just now / minutes / hours (below 48) / days, each
/// rounded.
#[must_use]
pub fn relative_last_seen(seen: Option<time::OffsetDateTime>, now: time::OffsetDateTime) -> String {
    let Some(seen) = seen else {
        return "offline".to_owned();
    };
    let seconds = (now - seen).whole_seconds().max(0);
    let round = |value: i64, unit: i64| (value + unit / 2) / unit;
    if seconds < 60 {
        return "just now".to_owned();
    }
    let minutes = round(seconds, 60);
    if minutes < 60 {
        return format!(
            "{minutes} {}",
            if minutes == 1 {
                "minute ago"
            } else {
                "minutes ago"
            }
        );
    }
    let hours = round(minutes, 60);
    if hours < 48 {
        return format!(
            "{hours} {}",
            if hours == 1 { "hour ago" } else { "hours ago" }
        );
    }
    let days = round(hours, 24);
    format!("{days} {}", if days == 1 { "day ago" } else { "days ago" })
}

/// The value shown by the screensaver select
/// (Off when disabled, else the source id, `clock` without one) and the
/// branding and custom image choices.
#[must_use]
pub fn screensaver_key(device: &DeviceState) -> String {
    let saver = &device.parts().settings.parts().screensaver;
    if !saver.enabled {
        return "off".to_owned();
    }
    match saver.source {
        ScreensaverSource::Branding => "branding".to_owned(),
        ScreensaverSource::CustomImage => "custom".to_owned(),
        ScreensaverSource::Theme => saver
            .source_id
            .as_ref()
            .map_or_else(|| "clock".to_owned(), ToString::to_string),
    }
}

/// The brightness optimistic-hold/throttle state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BrightnessHold {
    shown: Option<u8>,
    queued: Option<u8>,
    sent: Option<(u8, Instant)>,
    last_send: Option<Instant>,
}

impl BrightnessHold {
    pub const SEND_INTERVAL: Duration = Duration::from_millis(50);
    pub const SETTLE_TIMEOUT: Duration = Duration::from_millis(1_000);

    /// The thumb moves immediately; a value is returned only when a daemon
    /// write may be sent now. At most one is returned in any 50 ms window.
    pub fn moved(&mut self, percent: u8, now: Instant) -> Option<u8> {
        let percent = percent.min(100);
        self.shown = Some(percent);
        self.queued = Some(percent);
        if self
            .last_send
            .is_none_or(|sent| now.saturating_duration_since(sent) >= Self::SEND_INTERVAL)
        {
            self.take_queued(now)
        } else {
            None
        }
    }

    /// Flush the newest queued value after the throttle interval.
    pub fn tick(&mut self, now: Instant) -> Option<u8> {
        if self.queued.is_some()
            && self
                .last_send
                .is_none_or(|sent| now.saturating_duration_since(sent) >= Self::SEND_INTERVAL)
        {
            return self.take_queued(now);
        }
        None
    }

    fn take_queued(&mut self, now: Instant) -> Option<u8> {
        let value = self.queued.take()?;
        self.last_send = Some(now);
        self.sent = Some((value, now));
        Some(value)
    }

    /// Hold until deckd reports the last sent value, or one second passes.
    #[must_use]
    pub fn value(&mut self, daemon: u8, now: Instant) -> u8 {
        if let Some((sent, at)) = self.sent
            && (daemon == sent || now.saturating_duration_since(at) >= Self::SETTLE_TIMEOUT)
        {
            self.sent = None;
            self.shown = None;
        }
        self.shown.unwrap_or(daemon).min(100)
    }

    /// Read-only projection for a render pass; state is cleared by the next
    /// input/reconciliation turn, but an acknowledged or expired hold is not
    /// displayed.
    #[must_use]
    pub fn shown(self, daemon: u8) -> u8 {
        if self.sent.is_some_and(|(sent, _)| daemon == sent) {
            daemon.min(100)
        } else {
            self.shown.unwrap_or(daemon).min(100)
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// One row of Settings → Audio Controls → AUDIO DEVICES.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioDeviceRow<'a> {
    /// The `node.name` the hidden list stores.
    pub name: &'a str,
    /// The row's title: the device's description, else its node name.
    pub title: &'a str,
    /// "Output" or "Input", or "not connected" for a hidden device that is
    /// not connected now.
    pub detail: &'static str,
    /// The **Available in myXstream** switch.
    pub available: bool,
}

/// The AUDIO DEVICES rows, in one alphabetical list: every physical
/// output and input that audiod reports, every device it describes in
/// `hiddenDevices`, and each other name in the hidden list. audiod leaves a
/// hidden device out of `outputs` and `inputs` and describes it in
/// `hiddenDevices` while it is connected, and after that by what it
/// remembers (`connected: false`); a hidden name with no such row
/// has nothing remembered and is titled by its node name. `hidden` is the
/// list the switches
/// show: the one being written, else audiod's. A row's switch is on unless
/// `hidden` names it, so a device being switched on keeps its row while
/// audiod still describes it only in `hiddenDevices`.
///
/// The order is the title's [`device_sort_key`] (caseless and
/// accent-folded), then the exact title, then the node name, which is unique
/// among the rows, so it is total.
/// Availability is not part of it: a switch never moves its row, and a
/// device that connects takes its place without moving the others.
#[must_use]
pub fn audio_device_rows<'a>(
    outputs: &'a [myxstream_ipc::dto::audio::model::OutputDevice],
    inputs: &'a [myxstream_ipc::dto::audio::model::InputSource],
    connected_hidden: &'a [myxstream_ipc::dto::audio::model::HiddenDevice],
    hidden: &'a [String],
) -> Vec<AudioDeviceRow<'a>> {
    use myxstream_ipc::dto::audio::model::DeviceKind;
    let is_hidden = |name: &str| hidden.iter().any(|hidden| hidden == name);
    let visible = outputs
        .iter()
        .map(|output| (output.name.as_str(), output.description.as_str(), "Output"))
        .chain(
            inputs
                .iter()
                .map(|input| (input.name.as_str(), input.description.as_str(), "Input")),
        );
    let mut rows: Vec<AudioDeviceRow<'a>> = visible
        .map(|(name, title, detail)| AudioDeviceRow {
            name,
            title,
            detail,
            available: !is_hidden(name),
        })
        .collect();
    for device in connected_hidden {
        if rows.iter().any(|row| row.name == device.name.as_str()) {
            continue;
        }
        rows.push(AudioDeviceRow {
            name: device.name.as_str(),
            title: device.description.as_str(),
            detail: match (device.connected, device.kind) {
                (false, _) => "not connected",
                (true, DeviceKind::Output) => "Output",
                (true, DeviceKind::Input) => "Input",
            },
            available: !is_hidden(device.name.as_str()),
        });
    }
    for name in hidden {
        if rows.iter().any(|row| row.name == name.as_str()) {
            continue;
        }
        rows.push(AudioDeviceRow {
            name: name.as_str(),
            title: name.as_str(),
            detail: "not connected",
            available: false,
        });
    }
    rows.sort_by_cached_key(|row| (device_sort_key(row.title), row.title, row.name));
    rows
}

/// The profile Profile Autoswitch last put on a deck through a matching
/// rule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AutoSwitched<'a> {
    /// The profile the rule selected.
    pub profile_id: &'a Id,
    /// The rule that matched.
    pub rule_id: &'a Id,
    /// The focused application's class.
    pub application_class: &'a str,
}

/// The device's last Profile Autoswitch decision, when a rule made it. A rule
/// hands the deck back to the chosen profile while myXstream itself is
/// focused (`mode: "self"`), which is exactly when the GUI is looked at, so
/// the still-configured rule from the preceding non-self decision is
/// available by ID. Resolve the label and profile from the policy.
#[must_use]
pub fn auto_switched<'a>(
    decision: &'a ContextDecision,
    rules: &'a [myxstream_ipc::dto::deck::authoring::ContextRule],
) -> Option<AutoSwitched<'a>> {
    let parts = decision.parts();
    if !parts.enabled {
        return None;
    }
    match parts.mode {
        ContextMode::Rule => Some(AutoSwitched {
            profile_id: parts.effective_profile_id.as_ref()?,
            rule_id: parts.rule_id.as_ref()?,
            application_class: parts.application_class.as_str(),
        }),
        ContextMode::SelfFocused => {
            let last_id = parts.last_rule_id.as_ref()?;
            let rule = rules.iter().find(|rule| &rule.id == last_id)?;
            Some(AutoSwitched {
                profile_id: &rule.profile_id,
                rule_id: last_id,
                application_class: rule.application_class.as_str(),
            })
        }
        ContextMode::Disabled
        | ContextMode::Unavailable
        | ContextMode::Conflict
        | ContextMode::Default => None,
    }
}

#[cfg(test)]
const STATE_INVENTORY: [&str; 40] = include!("../../tests/fixtures/settings_state_inventory.rs");

#[cfg(test)]
mod tests;
