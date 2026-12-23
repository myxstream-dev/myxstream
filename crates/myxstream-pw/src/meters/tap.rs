//! What a meter tap is: its key, its target, its kind, and the exact stream
//! properties and format it is opened with.
//!
//! Every name is checked here, once, so the binding can hand them to the C
//! API without a fallible conversion (no NUL bytes, bounded length).

use std::fmt;
use std::sync::Arc;

use myxstream_mixer::backend::{cell_node, channel_pre_node, channel_strip_node, mix_virtual_node};

/// The prefix of every meter tap's `node.name` (`myxstream_meter_<key>`).
pub(crate) const METER_CLIENT_PREFIX: &str = "myxstream_meter_";
/// The tap format's sample rate (F32LE, 48 kHz).
pub const TAP_RATE: u32 = 48_000;
/// The longest key or target accepted. Real names are far shorter; the
/// bound keeps a bad caller from building unbounded property sets.
const MAX_NAME_BYTES: usize = 512;
/// At most 8 effects per channel, so at most 8 telemetry slots.
pub(crate) const MAX_TELEMETRY_SLOTS: usize = 8;

/// A tap's channel position (`audio.position`), in the order the telemetry
/// layout lists them. The binding maps each to its SPA value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChannelPosition {
    Mono,
    FL,
    FR,
    FC,
    LFE,
    RL,
    RR,
    FLC,
    FRC,
    RC,
    LFE2,
    SL,
    SR,
    TFL,
    TFR,
    TFC,
    TC,
    TRL,
    TRR,
}

/// `myxstream_pre_<ch>` positions are the first `2 + 2k` of this list.
const TELEMETRY_POSITIONS: [ChannelPosition; 18] = [
    ChannelPosition::FL,
    ChannelPosition::FR,
    ChannelPosition::FC,
    ChannelPosition::LFE,
    ChannelPosition::RL,
    ChannelPosition::RR,
    ChannelPosition::FLC,
    ChannelPosition::FRC,
    ChannelPosition::RC,
    ChannelPosition::LFE2,
    ChannelPosition::SL,
    ChannelPosition::SR,
    ChannelPosition::TFL,
    ChannelPosition::TFR,
    ChannelPosition::TFC,
    ChannelPosition::TC,
    ChannelPosition::TRL,
    ChannelPosition::TRR,
];

/// Why a tap could not be described or watched.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum MeterError {
    /// A name or layout is not acceptable.
    #[error("invalid meter tap: {0}")]
    Invalid(String),
    /// The meter plane already watches its maximum number of taps.
    #[error("too many meter taps (at most {0})")]
    Limit(usize),
    /// The meter thread is not running.
    #[error("meters are unavailable: {0}")]
    Unavailable(String),
}

/// The key a tap is watched and reported under: the metered
/// node's name for the standard taps, `observe_device_<mix>_<serial>` for
/// device observers, `effect_notify_<ch>` for effect telemetry.
///
/// The name is shared, so a clone (one per loudness batch, table effect and
/// stream event) is a reference-count increment; comparisons, hashing and
/// both printed forms are those of the name itself.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TapKey(Arc<str>);

impl TapKey {
    fn new(key: String) -> Result<Self, MeterError> {
        check_name("key", &key)?;
        Ok(Self(Arc::from(key)))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The tap's `node.name`: `myxstream_meter_<key>`.
    #[must_use]
    pub fn client_name(&self) -> String {
        format!("{METER_CLIENT_PREFIX}{}", self.0)
    }

    /// `myxstream_strip_<ch>`: an Input Channel after its fader.
    ///
    /// # Errors
    ///
    /// [`MeterError::Invalid`] when a name is empty, longer than 512 bytes
    /// or contains a NUL byte.
    pub fn input(channel: &str) -> Result<Self, MeterError> {
        Self::new(channel_strip_node(channel))
    }

    /// `myxstream_pre_<ch>`: after effects and mute, before the fader.
    ///
    /// # Errors
    ///
    /// [`MeterError::Invalid`] when a name is empty, longer than 512 bytes
    /// or contains a NUL byte.
    pub fn input_pre_fader(channel: &str) -> Result<Self, MeterError> {
        Self::new(channel_pre_node(channel))
    }

    /// `myxstream_virt_<mix>`: an Output Channel after its master stage.
    ///
    /// # Errors
    ///
    /// [`MeterError::Invalid`] when a name is empty, longer than 512 bytes
    /// or contains a NUL byte.
    pub fn output(mix: &str) -> Result<Self, MeterError> {
        Self::new(mix_virtual_node(mix))
    }

    /// `myxstream_cell_<ch>.<mix>`: a route's send after its gain stage.
    ///
    /// # Errors
    ///
    /// [`MeterError::Invalid`] when a name is empty, longer than 512 bytes
    /// or contains a NUL byte.
    pub fn send(channel: &str, mix: &str) -> Result<Self, MeterError> {
        Self::new(cell_node(channel, mix))
    }

    /// `observe_device_<mix>_<serial>`.
    ///
    /// # Errors
    ///
    /// [`MeterError::Invalid`] when a name is empty, longer than 512 bytes
    /// or contains a NUL byte.
    pub fn device(mix: &str, serial: &str) -> Result<Self, MeterError> {
        Self::new(format!("observe_device_{mix}_{serial}"))
    }

    /// `effect_notify_<ch>`.
    ///
    /// # Errors
    ///
    /// [`MeterError::Invalid`] when a name is empty, longer than 512 bytes
    /// or contains a NUL byte.
    pub fn effect(channel: &str) -> Result<Self, MeterError> {
        Self::new(format!("effect_notify_{channel}"))
    }
}

impl fmt::Display for TapKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

fn check_name(what: &str, name: &str) -> Result<(), MeterError> {
    if name.is_empty() {
        return Err(MeterError::Invalid(format!("{what} is empty")));
    }
    if name.len() > MAX_NAME_BYTES {
        return Err(MeterError::Invalid(format!(
            "{what} is longer than {MAX_NAME_BYTES} bytes"
        )));
    }
    if name.contains('\0') {
        return Err(MeterError::Invalid(format!("{what} contains a NUL byte")));
    }
    Ok(())
}

/// What a tap measures.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TapKind {
    /// A mono level tap on a node's output (strip, pre, virt, send).
    Level,
    /// A mono level tap on a sink's monitor (`stream.capture.sink`).
    DeviceObserver,
    /// The `2 + 2k` channel effect-telemetry tap on `myxstream_pre_<ch>`;
    /// `slots` are the effect indices that carry telemetry.
    Telemetry { slots: Vec<usize> },
}

/// One meter tap: what it is watched under, what it captures, and how.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TapSpec {
    key: TapKey,
    target: String,
    kind: TapKind,
    loudness: bool,
}

impl TapSpec {
    fn level(key: TapKey, loudness: bool) -> Self {
        Self {
            target: key.as_str().to_owned(),
            key,
            kind: TapKind::Level,
            loudness,
        }
    }

    /// The `input` source.
    ///
    /// # Errors
    ///
    /// [`MeterError::Invalid`] when a name is empty, longer than 512 bytes
    /// or contains a NUL byte.
    pub fn input(channel: &str) -> Result<Self, MeterError> {
        TapKey::input(channel).map(|key| Self::level(key, false))
    }

    /// The `input_pre_fader` source.
    ///
    /// # Errors
    ///
    /// [`MeterError::Invalid`] when a name is empty, longer than 512 bytes
    /// or contains a NUL byte.
    pub fn input_pre_fader(channel: &str) -> Result<Self, MeterError> {
        TapKey::input_pre_fader(channel).map(|key| Self::level(key, false))
    }

    /// The `output` source. Every virt tap also feeds the loudness analyser
    /// (`ebur128level` on every `myxstream_virt_` key).
    ///
    /// # Errors
    ///
    /// [`MeterError::Invalid`] when a name is empty, longer than 512 bytes
    /// or contains a NUL byte.
    pub fn output(mix: &str) -> Result<Self, MeterError> {
        TapKey::output(mix).map(|key| Self::level(key, true))
    }

    /// The `mix` source: measured on the route's send.
    ///
    /// # Errors
    ///
    /// [`MeterError::Invalid`] when a name is empty, longer than 512 bytes
    /// or contains a NUL byte.
    pub fn send(channel: &str, mix: &str) -> Result<Self, MeterError> {
        TapKey::send(channel, mix).map(|key| Self::level(key, false))
    }

    /// The `device` source: the bound sink's monitor, before device volume.
    ///
    /// # Errors
    ///
    /// [`MeterError::Invalid`] when a name is empty, longer than 512 bytes
    /// or contains a NUL byte.
    pub fn device(mix: &str, device: &str, serial: &str) -> Result<Self, MeterError> {
        check_name("device", device)?;
        Ok(Self {
            key: TapKey::device(mix, serial)?,
            target: device.to_owned(),
            kind: TapKind::DeviceObserver,
            loudness: false,
        })
    }

    /// The `effect` telemetry tap of a channel; `slots` are its compressor
    /// and de-esser indices, ascending (`telemetry_effect_indices`).
    ///
    /// # Errors
    ///
    /// [`MeterError::Invalid`] for a bad name, or when `slots` is empty,
    /// longer than 8, or not ascending and distinct.
    pub fn effect_telemetry(channel: &str, slots: &[usize]) -> Result<Self, MeterError> {
        if slots.is_empty() || slots.len() > MAX_TELEMETRY_SLOTS {
            return Err(MeterError::Invalid(format!(
                "telemetry needs 1 to {MAX_TELEMETRY_SLOTS} slots"
            )));
        }
        if slots
            .windows(2)
            .any(|pair| matches!(pair, [a, b] if a >= b))
        {
            return Err(MeterError::Invalid(String::from(
                "telemetry slots must be ascending and distinct",
            )));
        }
        Ok(Self {
            key: TapKey::effect(channel)?,
            target: channel_pre_node(channel),
            kind: TapKind::Telemetry {
                slots: slots.to_vec(),
            },
            loudness: false,
        })
    }

    #[must_use]
    pub fn key(&self) -> &TapKey {
        &self.key
    }

    /// The metered node's `node.name` (`target.object`).
    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }

    #[must_use]
    pub fn kind(&self) -> &TapKind {
        &self.kind
    }

    /// Whether the tap's samples also feed the loudness analyser.
    #[must_use]
    pub fn loudness(&self) -> bool {
        self.loudness
    }

    /// The negotiated channel count: 1, or `2 + 2k` for telemetry.
    #[must_use]
    pub fn channels(&self) -> usize {
        match &self.kind {
            TapKind::Level | TapKind::DeviceObserver => 1,
            TapKind::Telemetry { slots } => 2 + 2 * slots.len(),
        }
    }

    /// The format's `audio.position` list. Telemetry taps use the
    /// `myxstream_pre_<ch>` layout exactly: `FL FR RL RR` with
    /// one slot, else the first `2 + 2k` of the list.
    #[must_use]
    pub fn positions(&self) -> Vec<ChannelPosition> {
        match &self.kind {
            TapKind::Level | TapKind::DeviceObserver => vec![ChannelPosition::Mono],
            TapKind::Telemetry { slots } if slots.len() == 1 => vec![
                ChannelPosition::FL,
                ChannelPosition::FR,
                ChannelPosition::RL,
                ChannelPosition::RR,
            ],
            TapKind::Telemetry { .. } => TELEMETRY_POSITIONS
                .iter()
                .copied()
                .take(self.channels())
                .collect(),
        }
    }

    /// The stream properties, in a fixed order (verified
    /// against the `GStreamer` golden).
    #[must_use]
    pub fn properties(&self) -> Vec<(&'static str, String)> {
        let mut properties = vec![
            ("node.name", self.key.client_name()),
            ("media.name", self.key.client_name()),
            ("node.description", self.key.client_name()),
            ("node.target", self.target.clone()), // clone: each property owns its value.
            ("target.object", self.target.clone()), // clone: each property owns its value.
            ("node.autoconnect", String::from("true")),
            ("node.async", String::from("true")),
            ("node.dont-reconnect", String::from("true")),
            ("node.want-driver", String::from("true")),
            ("object.register", String::from("false")),
            ("stream.is-live", String::from("true")),
            ("port.group", String::from("stream.0")),
            ("adapt.follower.spa-node", String::new()),
            ("node.loop.class", String::from("main")),
            ("node.loop.name", String::from("pipewire-main-l")),
            // Every tap; an absent target never falls back to the default.
            ("node.dont-fallback", String::from("true")),
            // Mono taps read the target's first channel, never a downmix.
            ("stream.dont-remix", String::from("true")),
        ];
        match &self.kind {
            TapKind::Level => {}
            TapKind::DeviceObserver => {
                properties.push(("stream.capture.sink", String::from("true")));
            }
            TapKind::Telemetry { .. } => {
                properties.push(("node.dont-move", String::from("true")));
            }
        }
        properties
    }
}

#[cfg(test)]
#[path = "tests/tap.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/tap_key.rs"]
mod key_tests;
