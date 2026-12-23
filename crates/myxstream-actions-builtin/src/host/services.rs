//! The host services the built-in handlers use, the operation
//! vocabulary they speak, and the ordering contract they keep.
//!
//! # Contract
//!
//! The provider runs under deckd's `Runtime`, which is later in the actor
//! order than `DeckEngine`. So:
//!
//! - **Reads never ask.** Everything a readout or a face shows comes from
//!   two latest-value [`watch`] snapshots the host publishes: the audio
//!   peer's rows ([`ControlRows`]) and the deck state
//!   ([`HostSnapshot`]: brightness, page position, connection, desk status).
//!   A change made anywhere re-presents every slot.
//! - **Writes to earlier actors never block the actor.** Navigation,
//!   profile, brightness, display power, desk and sound operations ([`ops`])
//!   leave the actor: a slot's write through one writer task, which performs
//!   them in order and sends each reply back as an outcome event that sets
//!   the slot's report; a Multi Action step's write by its run, which awaits
//!   it under the step timeout alone (an unanswered step reads
//!   "Timed out at i", whatever its timeout). deckd must answer every write
//!   within 5 s, for example acknowledging a navigation once it is queued
//!   rather than after the redeploy it causes; an unanswered slot write
//!   reads "Action failed". deckd publishes a brightness it applied in the
//!   snapshot before it answers `brightness.set`: the answer ends the
//!   provider's own record of the level it requested.
//! - **Audio requests are awaited**: the `AudioPeer` is later in the order. Each is bounded by 2 s
//!   and a timeout reads "Audio operation unconfirmed; not
//!   retried". Every other call is bounded by 5 s and a
//!   timeout reads "Action failed".
//!
//! Commands go through the shared [`HostCapabilities`] contract: each call
//! is one [`CapabilityRequest`] whose `operation` names an [`ops`] constant
//! and whose `arguments` are that operation's object. The audio operations
//! are the audiod `control.*` methods verbatim.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use myxstream_actions::{
    DeviceId, Error, Settings,
    capabilities::{CapabilityRequest, HostCapabilities},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::watch;

use crate::validators::TimeZoneCatalog;

/// The audio request bound.
pub(crate) const AUDIO_TIMEOUT: Duration = Duration::from_secs(2);
/// Every other cross-actor wait.
pub(crate) const HOST_TIMEOUT: Duration = Duration::from_secs(5);
/// What an unanswered audio request reads.
pub(crate) const AUDIO_UNCONFIRMED: &str = "Audio operation unconfirmed; not retried";

/// Capability operation names and their argument shapes.
pub mod ops {
    /// Audio requests (`HostCapabilities::audio`), awaited for 2 s: the
    /// audiod methods with their params and
    /// results verbatim.
    pub mod audio {
        /// `{target, delta}` → `{revision, control}`.
        pub const ADJUST: &str = "control.adjust";
        /// `{target, volume}` → `{revision, control}`.
        pub const SET_VOLUME: &str = "control.setVolume";
        /// `{target}` → `{revision, control}`.
        pub const TOGGLE_MUTE: &str = "control.toggleMute";
        /// `{target, muted}` → `{revision, control, previousMuted}`.
        pub const SET_MUTE: &str = "control.setMute";
    }

    /// Navigation writes (`HostCapabilities::navigation`), fire-
    /// and-forget; the reply is ignored except for a failure.
    pub mod navigation {
        /// `{device, destination: "next"|"previous"|"home"|"back"|"page",
        /// pageId?}`.
        pub const NAVIGATE: &str = "page.navigate";
        /// `{device, profileId: <id>|"next", page: 1…999}`.
        pub const SWITCH_PROFILE: &str = "profile.switch";
    }

    /// Deck writes (`HostCapabilities::deck_display`),
    /// fire-and-forget.
    pub mod deck {
        /// `{device, percent: 0…100}` → the percent applied (the slot
        /// reports `NN%`).
        pub const SET_BRIGHTNESS: &str = "brightness.set";
        /// `{targets: [{device, percent}, ...]}` → `null`; every connected
        /// target is attempted and one success makes the batch succeed.
        pub const SET_BRIGHTNESS_MANY: &str = "brightness.setMany";
        /// `{device, operation: "sleep"|"wake"|"screensaver"}` → the slot
        /// report text, or `null` for none.
        pub const DISPLAY_POWER: &str = "display.power";
        /// `{devices: [id, ...], operation}` → `null`; every connected
        /// target is attempted and one success makes the batch succeed.
        pub const DISPLAY_POWER_MANY: &str = "display.powerMany";
        /// Internal deckd join: persist a virtual surface's visibility.
        pub const SET_VIRTUAL_VISIBILITY: &str = "virtual.visibility";
        /// Internal provider join: deliver one edge to an appeared child
        /// context and wait for the child provider to accept it.
        pub const DISPATCH_CHILD: &str = "container.child.dispatch";
    }

    /// Desktop writes (`HostCapabilities::desktop`), fire-and-forget. A
    /// refusal is a capability error whose message the slot reads
    /// (texts worded by deckd).
    pub mod desktop {
        /// Toggle one configured virtual deck surface.
        pub const VIRTUAL_DECK: &str = "desktop.virtualDeck";
        /// `{hotkey: {mods, key}, repeat: 1…8}` → `null`: the hotkey sent
        /// `repeat` times, in order.
        pub const HOTKEY: &str = "desktop.hotkey";
        /// `{text, mode: "paste"|"type", pressEnter}` → `null`: the text is
        /// pasted or typed, then Enter is pressed when asked.
        pub const TEXT: &str = "desktop.text";
        /// `{url, browser: ""|<desktop id>}` → `null`.
        pub const OPEN_URL: &str = "desktop.openUrl";
        /// `{url, method: "get"}` or `{url, method: "post", contentType,
        /// body}` → the HTTP status code, an integer. The request is sent
        /// once, without redirects, and its reply body is bounded and
        /// discarded.
        pub const HTTP_GET: &str = "desktop.httpGet";
        /// `{path}` → `null`.
        pub const OPEN_PATH: &str = "desktop.openPath";
        /// `{desktopId, bringToFront}` → `null`: focus the running app when
        /// asked and possible, else launch it.
        pub const APPLICATION: &str = "desktop.application";
        /// `{desktopId, path, force}` (one of the two non-empty) → how many
        /// windows or processes were asked to close, an integer.
        pub const CLOSE: &str = "desktop.close";
        /// `{operation: "play-pause"|"play"|"pause"|"next"|"previous"|"stop",
        /// player}` → `null` (MPRIS transport).
        pub const MEDIA: &str = "desktop.media";
        /// `{executable, arguments}` → the slot report text or `null`.
        pub const COMMAND: &str = "desktop.command";
        /// `{operation}` → the slot report text or `null` (the desktop
        /// integration actions; a toggle answers its new state).
        pub const INTEGRATION: &str = "desktop.integration";
        /// `{kind: "file", path}` → a boolean, or `{kind: "command", path,
        /// startIn}` → exact path classifications. Asked when an Open or
        /// Run Command control appears, its settings change or it is pressed.
        pub const PROBE: &str = "desktop.probe";
    }

    /// Sound writes (`HostCapabilities::sound`), fire-and-forget. The
    /// channel is always an Audio Desk Input Channel the provider resolved
    /// from the rows; nothing plays into a hardware or default sink.
    pub mod sound {
        /// `{sound: <catalogue id>} | {file},
        /// channel, key, volume?: 0…1, mode?, fade?, fadeSeconds?` → `null`.
        /// `key` names the voice (the slot and the control); `mode` is
        /// `play-stop`, `play-overlap` (the default), `play-restart` or
        /// `loop-stop`; `fade` is `none`, `in`, `out` or `in-out`.
        pub const PLAY: &str = "sound.play";
    }
}

/// A deck display's live power state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DisplayState {
    #[default]
    Awake,
    Sleeping,
    Screensaver,
}

impl DisplayState {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Awake => "Awake",
            Self::Sleeping => "Sleeping",
            Self::Screensaver => "Screensaver",
        }
    }
}

/// One audio control row as the peer last reported it, without
/// presentation.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlRow {
    /// The row's `ControlTarget` object.
    pub target: Settings,
    /// The row's display name.
    #[serde(default)]
    pub name: String,
    /// The row's volume, `null` when unreadable or not routed.
    #[serde(default)]
    pub volume: Option<f64>,
    /// The row's mute, `null` when not routed.
    #[serde(default)]
    pub muted: Option<bool>,
    /// `false` only for an attached output whose volume cannot be read.
    pub available: bool,
    /// Output rows: whether this output is the monitored one.
    #[serde(default)]
    pub monitored: Option<bool>,
    /// Mix rows: whether the route exists.
    #[serde(default)]
    pub routed: Option<bool>,
    /// The row's `status` (`available`, `virtual`, `physical`, …). Output
    /// rows other than `virtual` drive a physical device.
    #[serde(default)]
    pub status: String,
}

/// The latest audio feedback: the peer link and its rows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ControlRows {
    /// Whether the audio peer is connected.
    pub connected: bool,
    /// What a slot reads while the peer is not connected, for example
    /// "Audio daemon disconnected".
    pub error: String,
    /// Every row `control.list` and the `controls` topic report.
    pub rows: Vec<ControlRow>,
}

impl ControlRows {
    /// The row of `target`, compared by kind and ids.
    #[must_use]
    pub fn row(&self, target: &Settings) -> Option<&ControlRow> {
        self.rows
            .iter()
            .find(|row| same_target(&row.target, target))
    }
}

/// The deck state the host publishes for readouts and faces.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostSnapshot {
    /// The catalogue roster has been published in full.
    pub devices_listed: bool,
    /// Known decks.
    pub devices: Vec<DeviceSnapshot>,
    /// Desktop facts the System actions read.
    pub desktop: DesktopSnapshot,
    /// Channel/mix presentation copied from the mixer model by deckd. This
    /// deliberately does not travel through audiod `ControlRow`.
    pub audio_targets: AudioTargets,
}

/// The audio target appearances deckd last knew.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioTargets {
    /// Whether the appearances follow audiod's current channel and mix
    /// lists. It is false before the first listing and while audiod is
    /// disconnected; every appearance is then a retained one, marked
    /// unavailable.
    pub listed: bool,
    /// Listed targets, plus retained targets that are not listed now.
    pub appearances: Vec<AudioTargetAppearance>,
}

/// The bounded MPRIS facts used by the Multimedia encoder face.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MediaSnapshot {
    /// The active player selected by the desktop observer, if any.
    pub active: Option<MediaPlayerSnapshot>,
}

/// Presentation-safe metadata for one MPRIS player.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MediaPlayerSnapshot {
    /// MPRIS `Identity`, or a cleaned bus-name suffix, bounded by the desktop observer.
    pub player: String,
    /// `xesam:title`, bounded by the desktop observer.
    pub title: String,
    /// First `xesam:artist`, bounded by the desktop observer.
    pub artist: String,
    /// Whether the selected player reports `Playing`.
    pub playing: bool,
}

/// Mixer-model presentation for one channel or mix target.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioTargetAppearance {
    /// The same typed target shape used by an action setting.
    pub target: Settings,
    /// Mixer-model display name, retained when no control row exists.
    pub name: String,
    /// Whether the target remains present in the current mixer model.
    pub available: bool,
    /// The channel or mix icon id.
    pub icon: String,
    /// Destination icon for a send target.
    pub destination_icon: Option<String>,
    /// The channel or mix swatch role; empty means theme/icon default.
    pub role: String,
}

/// Desktop facts for the System actions' readouts, refreshed by the host:
/// the system readings at least once a second.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DesktopSnapshot {
    /// The desktop input tools found (`virtual-keyboard`, `wtype`, `wl-copy`).
    pub tools: Vec<String>,
    /// Installed applications by desktop id; `None` while unknown (every
    /// application then reads as available).
    pub applications: Option<Vec<String>>,
    /// The System information readings.
    pub system: SystemReadings,
    /// Agent usage records admitted by the desktop seam.
    pub ai_usage: AiUsageSnapshot,
    /// The desktop integration actions' state.
    pub integration: IntegrationState,
}

/// Neutral, bounded AI usage data supplied by the desktop seam.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AiUsageSnapshot {
    /// Admitted agent records, sorted by name and id.
    pub agents: Vec<AiUsageAgent>,
    /// Unix timestamp used for reset and stale calculations.
    pub observed_at_unix: i64,
}

/// One admitted agent usage record.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AiUsageAgent {
    pub id: String,
    pub name: String,
    pub updated_at_unix: i64,
    pub signed_out: bool,
    pub limits: Vec<AiUsageLimit>,
    pub today_total_tokens: u64,
    pub today_prompts: u64,
    pub today_sessions: u64,
}

/// One named usage window from an agent record.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AiUsageLimit {
    pub label: String,
    pub percent: f64,
    pub resets_at_unix: Option<i64>,
}

/// System information readings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SystemReadings {
    /// CPU use, whole percent; `None` while sampling.
    pub cpu: Option<u8>,
    /// The first valid CPU counter sample is waiting for one fresh interval.
    pub cpu_starting: bool,
    /// Memory use, whole percent; `None` when unreadable.
    pub memory: Option<u8>,
    /// Memory used in bytes (total less available).
    pub memory_used_bytes: Option<u64>,
    /// Swap use, including a zero total for a configured reading with no swap.
    pub swap: Option<UsageReading>,
    /// File-system use keyed by the requested absolute mount point.
    pub disks: BTreeMap<String, UsageReading>,
    /// Requested mounts whose first bounded query is still in flight.
    pub disk_starting: BTreeSet<String>,
    /// CPU package temperature in whole degrees Celsius.
    pub temperature_celsius: Option<i16>,
    /// The first battery; `None` when there is none.
    pub battery: Option<BatteryReading>,
}

/// A bounded storage or memory reading.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsageReading {
    /// Used bytes.
    pub used_bytes: u64,
    /// Total bytes.
    pub total_bytes: u64,
    /// Used fraction as a whole percentage.
    pub percent: u8,
}

/// One battery reading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatteryReading {
    /// Capacity, 0…100.
    pub capacity: u8,
    /// `Charging`, `Discharging`, `Full` or anything else (no suffix).
    pub status: String,
}

/// The desktop integration's availability.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum IntegrationState {
    /// No integration tool, or no desktop session.
    #[default]
    Unavailable,
    /// Its capabilities are still being read.
    Checking,
    /// The operations it offers.
    Ready(Vec<IntegrationOperation>),
}

/// One desktop integration operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegrationOperation {
    /// The operation (`menu`, `terminal`, …).
    pub operation: String,
    /// For a toggle: its state, `None` when unreadable.
    pub enabled: Option<bool>,
}

impl HostSnapshot {
    /// The snapshot of `device`.
    #[must_use]
    pub fn device(&self, device: &str) -> Option<&DeviceSnapshot> {
        self.devices
            .iter()
            .find(|candidate| candidate.device.as_str() == device)
    }

    /// Presentation for `target`, derived from the mixer model rather than
    /// from an audiod control row.
    #[must_use]
    pub fn audio_target(&self, target: &Settings) -> Option<&AudioTargetAppearance> {
        self.audio_targets
            .appearances
            .iter()
            .find(|appearance| same_target(&appearance.target, target))
    }
}

/// One deck as the host last saw it.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceSnapshot {
    /// The deck.
    pub device: DeviceId,
    /// Whether it is connected (Sleep reads "Device not connected").
    pub connected: bool,
    /// Its brightness percent, `None` when unknown.
    pub brightness: Option<u8>,
    /// The display power state published by deckd.
    pub display: DisplayState,
    /// Stored virtual-surface visibility, or `None` for a physical deck.
    pub virtual_visible: Option<bool>,
    /// The live page's 1-based position and the page count, `None` when
    /// it shows no page.
    pub page: Option<(u32, u32)>,
    /// The live profile's page ids in order (Go to Page shows its page's
    /// 1-based position).
    pub pages: Vec<String>,
}

/// Whether two `ControlTarget` objects name the same target.
pub(crate) fn same_target(first: &Settings, second: &Settings) -> bool {
    ["kind", "channelId", "mixId"]
        .iter()
        .all(|key| first.get(*key) == second.get(*key))
}

/// The Random Action's choice.
pub trait RandomIndex: Send + Sync {
    /// A uniformly chosen index below `bound` (`bound` ≥ 1).
    fn below(&self, bound: usize) -> usize;
}

/// Everything the built-in provider is given by its host.
#[derive(Clone)]
pub struct HostServices {
    /// The named capabilities.
    pub capabilities: Arc<dyn HostCapabilities>,
    /// The audio peer's latest rows.
    pub controls: watch::Receiver<Arc<ControlRows>>,
    /// The deck state.
    pub host: watch::Receiver<Arc<HostSnapshot>>,
    /// The desktop observer's latest bounded MPRIS presentation facts.
    pub media: watch::Receiver<Arc<MediaSnapshot>>,
    /// Time-zone availability for the clock validators.
    pub zones: Arc<dyn TimeZoneCatalog + Send + Sync>,
    /// The Random Action's choice.
    pub random: Arc<dyn RandomIndex>,
}

impl std::fmt::Debug for HostServices {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HostServices")
            .field("controls", &self.controls.borrow().rows.len())
            .finish_non_exhaustive()
    }
}

/// Which capability a call goes to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Service {
    Audio,
    Navigation,
    Deck,
    Desktop,
    Sound,
}

impl HostServices {
    /// Invokes one operation on one capability, bounded by its timeout; a
    /// failure is the slot text it reads.
    pub(crate) async fn call(
        &self,
        service: Service,
        operation: &str,
        arguments: Map<String, Value>,
    ) -> Result<Value, String> {
        let bound = if service == Service::Audio {
            AUDIO_TIMEOUT
        } else {
            HOST_TIMEOUT
        };
        self.call_within(service, operation, arguments, Some(bound))
            .await
    }

    /// Invokes one operation; `bound` `None` leaves the wait to the caller's
    /// own timeout (a Multi Action step's).
    pub(crate) async fn call_within(
        &self,
        service: Service,
        operation: &str,
        arguments: Map<String, Value>,
        bound: Option<Duration>,
    ) -> Result<Value, String> {
        let request = CapabilityRequest {
            operation: operation.to_owned(),
            arguments,
        };
        let capabilities = &*self.capabilities;
        let call = async {
            match service {
                Service::Audio => capabilities.audio().invoke(request).await,
                Service::Navigation => capabilities.navigation().invoke(request).await,
                Service::Deck => capabilities.deck_display().invoke(request).await,
                Service::Desktop => capabilities.desktop().invoke(request).await,
                Service::Sound => capabilities.sound().invoke(request).await,
            }
        };
        let unanswered = if service == Service::Audio {
            AUDIO_UNCONFIRMED
        } else {
            super::outcome::ACTION_FAILED
        };
        let answer = match bound {
            Some(bound) => tokio::time::timeout(bound, call).await,
            None => Ok(call.await),
        };
        match answer {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(failure_text(&error)),
            Err(_) => Err(String::from(unanswered)),
        }
    }

    /// One audio request; the peer must be connected.
    pub(crate) async fn audio(
        &self,
        operation: &str,
        arguments: Map<String, Value>,
    ) -> Result<Value, String> {
        let rows = self.rows();
        if !rows.connected {
            return Err(disconnected_text(&rows.error));
        }
        self.call(Service::Audio, operation, arguments).await
    }

    /// The current audio rows.
    pub(crate) fn rows(&self) -> Arc<ControlRows> {
        // clone: the snapshot is shared, never copied.
        Arc::clone(&self.controls.borrow())
    }

    /// The current deck state.
    pub(crate) fn snapshot(&self) -> Arc<HostSnapshot> {
        // clone: the snapshot is shared, never copied.
        Arc::clone(&self.host.borrow())
    }
}

/// What a slot reads while the peer is disconnected.
pub(crate) fn disconnected_text(error: &str) -> String {
    if error.is_empty() {
        String::from(super::outcome::AUDIO_DISCONNECTED)
    } else {
        error.to_owned()
    }
}

/// What a failed capability call reads on its slot: the host's own text
/// for a capability refusal (deckd words it itself), else
/// "Action failed".
fn failure_text(error: &Error) -> String {
    match error {
        Error::Capability { message, .. } => message.to_owned(),
        _ => String::from(super::outcome::ACTION_FAILED),
    }
}
