//! The shared audiod DTOs: mixer entities, devices, streams,
//! profiles, control rows and the snapshot.
//!
//! Reply DTOs have every member present (`null` for a nullable one) and
//! ignore unknown members. Request-only shapes (`…Input`) refuse
//! unknown members and keep optional members absent.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use myxstream_core::limits::SEND_LEVEL_MAX;

use super::effect::{Effect, EffectList};
use super::target::ControlTarget;
use super::values::TargetId;
use super::values::{
    Balance, BoostDb, CeilingDbtpRange, ChannelIcon, ControlName, DelayMs, DeviceIcon,
    DuckingDbRange, LatencyMs, LimiterReleaseMsRange, LoudnessMode, NodeName, NodeText,
    ObservedText, Pins, ProfileName, SendLevel, SendLevelRange, SendPoint, StreamApp, Swatch,
    TargetLufsRange, ThresholdDbfsRange, Unit, VirtualName,
};
use crate::codec::reject;
use crate::error::Reason;
use crate::types::{
    AudioId, BoundedVec, Count, Float, Int, Name, Revision, StoreName, StoreStatus, Timestamp,
    UniqueVec, ValueError, non_null, nullable,
};

/// `ceilingDbtp`: finite −6…0 dBTP.
pub type CeilingDbtp = Float<CeilingDbtpRange>;
/// A limiter `releaseMs`: finite 1…1000 ms.
pub type LimiterReleaseMs = Float<LimiterReleaseMsRange>;
/// `targetLufs`: finite −30…−10 LUFS.
pub type TargetLufs = Float<TargetLufsRange>;
/// `thresholdDbfs`: finite −60…0 dBFS.
pub type ThresholdDbfs = Float<ThresholdDbfsRange>;
/// `attenuationDb`: finite 0…36 dB.
pub type AttenuationDb = Float<DuckingDbRange>;
/// A ducking `attackMs`: integer 50…2000 ms.
pub type DuckingAttackMs = Int<50, 2000>;
/// Lower wire bound for [`DuckingAttackMs`].
pub const DUCKING_ATTACK_MS_MIN: i64 = 50;
/// Upper wire bound for [`DuckingAttackMs`].
pub const DUCKING_ATTACK_MS_MAX: i64 = 2000;
/// A ducking `holdMs`: integer 0…5000 ms.
pub type DuckingHoldMs = Int<0, 5000>;
/// Lower wire bound for [`DuckingHoldMs`].
pub const DUCKING_HOLD_MS_MIN: i64 = 0;
/// Upper wire bound for [`DuckingHoldMs`].
pub const DUCKING_HOLD_MS_MAX: i64 = 5000;
/// A ducking `releaseMs`: integer 100…5000 ms.
pub type DuckingReleaseMs = Int<100, 5000>;
/// Lower wire bound for [`DuckingReleaseMs`].
pub const DUCKING_RELEASE_MS_MIN: i64 = 100;
/// Upper wire bound for [`DuckingReleaseMs`].
pub const DUCKING_RELEASE_MS_MAX: i64 = 5000;

/// `Channel`: an Input Channel.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    /// Identity; `system` is the reserved System channel.
    pub id: AudioId,
    /// Display name.
    pub name: Name,
    /// The icon.
    pub icon: ChannelIcon,
    /// The colour.
    pub colour: Swatch,
    /// Application identity keys pinned here.
    pub pins: Pins,
    /// `""` for an application channel; otherwise the capture source.
    pub source_node: NodeText,
    /// Channel fader (fader position).
    pub volume: Unit,
    /// Pre-effects input boost, dB.
    pub boost_db: BoostDb,
    /// Channel mute.
    pub muted: bool,
    /// The chain in signal order.
    pub effects: EffectList<Effect>,
    /// The daemon revision of the chain's last change.
    pub effects_revision: Revision,
    /// Whether `effect.undo` has an entry.
    pub can_undo: bool,
    /// Whether `effect.redo` has an entry.
    pub can_redo: bool,
}

/// `Limiter`, as replies carry it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Limiter {
    /// Ceiling, dBTP.
    pub ceiling_dbtp: CeilingDbtp,
    /// Release, ms.
    pub release_ms: LimiterReleaseMs,
    /// True-peak detection.
    pub true_peak: bool,
    /// Whether the limiter is active.
    pub enabled: bool,
}

/// A `Limiter` in a request: any subset of its members; absent members take
/// the model's own defaults, so the daemon applies them when it converts.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LimiterInput {
    /// Ceiling, dBTP (default −1.0).
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub ceiling_dbtp: Option<CeilingDbtp>,
    /// Release, ms (default 60.0).
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub release_ms: Option<LimiterReleaseMs>,
    /// True-peak detection (default `true`).
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub true_peak: Option<bool>,
    /// Whether the limiter is active (default `true`).
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub enabled: Option<bool>,
}

/// `Loudness`, as replies carry it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Loudness {
    /// Target, LUFS.
    pub target_lufs: TargetLufs,
    /// Controller mode.
    pub mode: LoudnessMode,
}

/// A `Loudness` in a request: any subset of its members; absent members
/// take the model's own defaults, applied by the daemon when it converts.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoudnessInput {
    /// Target, LUFS (default −16.0).
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub target_lufs: Option<TargetLufs>,
    /// Controller mode (default `off`).
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub mode: Option<LoudnessMode>,
}

/// `Mix`: an Output Channel.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Mix {
    /// Identity.
    pub id: AudioId,
    /// Display name.
    pub name: Name,
    /// The icon.
    pub icon: DeviceIcon,
    /// The colour.
    pub colour: Swatch,
    /// Master level (fader position).
    pub volume: Unit,
    /// Master mute.
    pub muted: bool,
    /// The capture-source name applications see.
    pub virtual_name: VirtualName,
    /// `""` for virtual-only; otherwise the chosen sink.
    pub desired_output: NodeText,
    /// The sink this mix plays to now, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub attached_output: Option<NodeName>,
    /// Delay of the output loopback, ms.
    pub output_delay_ms: DelayMs,
    /// The output limiter, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub limiter: Option<Limiter>,
    /// The loudness controller, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub loudness: Option<Loudness>,
}

/// `Ducking`: a route's ducking record.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Ducking {
    /// The trigger channel (not the route's own).
    pub trigger_channel_id: AudioId,
    /// Whether ducking is active.
    pub enabled: bool,
    /// Detector threshold, dBFS.
    pub threshold_dbfs: ThresholdDbfs,
    /// Attenuation, dB.
    pub attenuation_db: AttenuationDb,
    /// Attack, ms.
    pub attack_ms: DuckingAttackMs,
    /// Hold, ms.
    pub hold_ms: DuckingHoldMs,
    /// Release, ms.
    pub release_ms: DuckingReleaseMs,
}

/// `Route`: a Mix Channel.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Route {
    /// The Input Channel.
    pub channel_id: AudioId,
    /// The Output Channel.
    pub mix_id: AudioId,
    /// Send level (fader position, ≤ 1.0).
    pub volume: SendLevel,
    /// Send mute.
    pub muted: bool,
    /// Balance, −100…100.
    pub balance: Balance,
    /// Tap point.
    pub send_point: SendPoint,
    /// The ducking record, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub ducking: Option<Ducking>,
}

/// `audio.hiddenDevices`: at most 256 unique
/// `node.name`s.
pub type HiddenDeviceNames = UniqueVec<NodeName, 0, 256>;

/// `Settings.audio`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioSettings {
    /// Follow the desktop default output.
    pub follow_default_output: bool,
    /// `WirePlumber` `linking.pause-playback`.
    pub pause_playback_on_device_removal: bool,
    /// Route a USB audio device's own keys to that device.
    pub device_volume_keys: bool,
    /// The physical devices the user switched off.
    pub hidden_devices: HiddenDeviceNames,
}

/// `Settings.bar`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BarSettings {
    /// Bar segment visible.
    pub show_icon: bool,
    /// Selected mix name beside the icon.
    pub show_mix_name: bool,
    /// Segment level meter.
    pub show_level_meter: bool,
}

/// `Settings`: app-wide audio and bar settings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Settings {
    /// `[audio]`.
    pub audio: AudioSettings,
    /// `[bar]`.
    pub bar: BarSettings,
}

/// `OutputDevice`: an unmanaged sink.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputDevice {
    /// The sink's `node.name`.
    pub name: NodeName,
    /// `node.description`, or `name`.
    pub description: ObservedText,
    /// Device volume, or `null` when unreadable.
    #[serde(deserialize_with = "nullable")]
    pub volume: Option<Unit>,
    /// Device mute, or `null` when unreadable.
    #[serde(deserialize_with = "nullable")]
    pub muted: Option<bool>,
    /// The Output Channel attached to it, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub mix_id: Option<AudioId>,
}

/// `InputSource`: a hardware capture source.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputSource {
    /// The source's `node.name`.
    pub name: NodeName,
    /// `node.description`, or `name`.
    pub description: ObservedText,
}

/// The shared AUDIO DEVICES display-order key: the title in NFKD, with
/// combining marks (`General_Category` Mn, Mc and Me) dropped, in lower case.
/// Both audiod's bounded observation and the GUI use this key.
#[must_use]
pub fn device_sort_key(title: &str) -> String {
    use icu_normalizer::DecomposingNormalizerBorrowed;
    use icu_properties::CodePointMapData;
    use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};

    let categories = CodePointMapData::<GeneralCategory>::new();
    DecomposingNormalizerBorrowed::new_nfkd()
        .normalize_iter(title.chars())
        .filter(|scalar| !GeneralCategoryGroup::Mark.contains(categories.get(*scalar)))
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether a hidden device is a sink or a capture source.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    /// An unmanaged sink, as in `outputs`.
    Output,
    /// A hardware capture source, as in `inputs`.
    Input,
}

/// `HiddenDevice`: a device named
/// in `settings.audio.hiddenDevices` that is connected now, or that audiod
/// remembers from when it was. A hidden name with
/// no row is not connected and not remembered.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HiddenDevice {
    /// The device's `node.name`.
    pub name: NodeName,
    /// Sink or capture source; the last kind seen while not connected.
    pub kind: DeviceKind,
    /// `node.description`, or `name`; the last one seen while not
    /// connected.
    pub description: ObservedText,
    /// Whether the device is connected now.
    pub connected: bool,
}

/// `Stream`: one application identity.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stream {
    /// The canonical identity key.
    pub app: StreamApp,
    /// Display name.
    pub name: ObservedText,
    /// The channel whose pins match, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub channel_id: Option<AudioId>,
}

/// `ProfileSummary`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSummary {
    /// Identity.
    pub id: AudioId,
    /// Display name.
    pub name: ProfileName,
    /// When the profile was created.
    pub created_at: Timestamp,
    /// When it was last saved.
    pub saved_at: Timestamp,
    /// `activeProfileId == id`.
    pub active: bool,
    /// The live mixer differs from the active profile's snapshot.
    pub dirty: bool,
    /// Input Channels in the snapshot.
    pub input_channels: Count,
    /// Output Channels in the snapshot.
    pub output_channels: Count,
    /// Routes in the snapshot.
    pub routes: Count,
}

/// `LatencyReport`: one sink's playback latency in
/// ms, one decimal, `0 < minimumMs ≤ maximumMs ≤ 2000`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LatencyReport {
    minimum_ms: LatencyMs,
    maximum_ms: LatencyMs,
}

impl LatencyReport {
    /// A report, if `0 < minimum ≤ maximum`.
    ///
    /// # Errors
    ///
    /// Returns `out_of_range` otherwise.
    pub fn new(minimum_ms: LatencyMs, maximum_ms: LatencyMs) -> Result<Self, ValueError> {
        if minimum_ms.get() > 0.0 && minimum_ms.get() <= maximum_ms.get() {
            Ok(Self {
                minimum_ms,
                maximum_ms,
            })
        } else {
            Err(ValueError::new(Reason::OutOfRange))
        }
    }

    /// The minimum latency, ms.
    #[must_use]
    pub const fn minimum_ms(&self) -> LatencyMs {
        self.minimum_ms
    }

    /// The maximum latency, ms.
    #[must_use]
    pub const fn maximum_ms(&self) -> LatencyMs {
        self.maximum_ms
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct LatencyReportWire {
    minimum_ms: LatencyMs,
    maximum_ms: LatencyMs,
}

impl Serialize for LatencyReport {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        LatencyReportWire {
            minimum_ms: self.minimum_ms,
            maximum_ms: self.maximum_ms,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for LatencyReport {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = LatencyReportWire::deserialize(deserializer)?;
        Self::new(wire.minimum_ms, wire.maximum_ms).map_err(|error| reject(error.reason()))
    }
}

/// `ControlRow.maximum`: `1.0` for every target.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ControlMaximum {
    /// `1.0`: a channel, mix, or send fader, or a device volume.
    Fader,
}

impl ControlMaximum {
    /// The bound as a number.
    #[must_use]
    pub const fn value(self) -> f64 {
        SEND_LEVEL_MAX
    }
}

impl Serialize for ControlMaximum {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(self.value())
    }
}

impl<'de> Deserialize<'de> for ControlMaximum {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = f64::deserialize(deserializer)?;
        [Self::Fader]
            .into_iter()
            .find(|maximum| maximum.value().to_bits() == value.to_bits())
            .ok_or_else(|| reject(Reason::OutOfRange))
    }
}

/// `ControlRow.status`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlStatus {
    /// Inputs and routed mixes.
    Available,
    /// A virtual-only output.
    Virtual,
    /// An output whose desired device is absent.
    VirtualOutputUnavailable,
    /// An attached output.
    Physical,
    /// An attached output whose device volume cannot be read.
    PhysicalOutputUnavailable,
    /// A removed route, only in a `control.toggleRoute` reply.
    NotRouted,
}

/// What an `output` row says about its physical output
/// (`status`, `volume`, `available`, `device`).
#[derive(Clone, Debug, PartialEq)]
pub enum OutputState {
    /// `virtual`: virtual-only; `volume` is the mix master.
    Virtual(Unit),
    /// `virtual_output_unavailable`: the desired device is absent; `volume`
    /// is the mix master.
    VirtualOutputUnavailable(Unit),
    /// `physical`: attached; `volume` is the device volume.
    Physical {
        /// The attached sink.
        device: NodeName,
        /// Its device volume.
        volume: Unit,
    },
    /// `physical_output_unavailable`: attached, device volume unreadable
    /// (`volume` `null`, `available` `false`).
    PhysicalOutputUnavailable {
        /// The attached sink.
        device: NodeName,
    },
}

/// `ControlRow`: the control-surface view of one
/// target. No presentation data.
///
/// The members depend on the target kind, so the fields are private and each
/// constructor builds one kind. Decoding applies the same rules; a row that
/// breaks them is `bad_format` at the row:
/// - `input`: `volume` a `Unit`, `maximum` 1.0, `muted` a `Bool`, `available`
///   `true`, `status` `available`, `monitored`, `routed` and `device` `null`;
/// - `output`: `maximum` 1.0, `muted` a `Bool`, `monitored` a `Bool`,
///   `routed` `null`, and `status`, `volume` (a `Unit` or `null`),
///   `available` and `device` as [`OutputState`] says;
/// - `mix`: `maximum` 1.0, `routed` a `Bool`, `monitored` and `device`
///   `null`; routed: `volume` a `SendLevel`, `muted` a `Bool`, `status`
///   `available`; not routed: `volume` and `muted` `null`, `status`
///   `not_routed`; `available` `true`.
#[derive(Clone, Debug, PartialEq)]
pub struct ControlRow {
    target: ControlTarget,
    name: ControlName,
    volume: Option<Float<SendLevelRange>>,
    maximum: ControlMaximum,
    muted: Option<bool>,
    available: bool,
    status: ControlStatus,
    monitored: Option<bool>,
    routed: Option<bool>,
    device: Option<NodeName>,
}

/// A `Unit` as a row volume (`Unit` is within `SendLevel`).
fn as_level(volume: Unit) -> Option<Float<SendLevelRange>> {
    Float::new(volume.get())
}

impl ControlRow {
    /// An `input` row.
    #[must_use]
    pub fn input(channel_id: TargetId, name: ControlName, volume: Unit, muted: bool) -> Self {
        Self {
            target: ControlTarget::Input { channel_id },
            name,
            volume: as_level(volume),
            maximum: ControlMaximum::Fader,
            muted: Some(muted),
            available: true,
            status: ControlStatus::Available,
            monitored: None,
            routed: None,
            device: None,
        }
    }

    /// An `output` row.
    #[must_use]
    pub fn output(
        mix_id: TargetId,
        name: ControlName,
        state: OutputState,
        muted: bool,
        monitored: bool,
    ) -> Self {
        let (status, volume, device) = match state {
            OutputState::Virtual(volume) => (ControlStatus::Virtual, as_level(volume), None),
            OutputState::VirtualOutputUnavailable(volume) => (
                ControlStatus::VirtualOutputUnavailable,
                as_level(volume),
                None,
            ),
            OutputState::Physical { device, volume } => {
                (ControlStatus::Physical, as_level(volume), Some(device))
            }
            OutputState::PhysicalOutputUnavailable { device } => {
                (ControlStatus::PhysicalOutputUnavailable, None, Some(device))
            }
        };
        Self {
            target: ControlTarget::Output { mix_id },
            name,
            volume,
            maximum: ControlMaximum::Fader,
            muted: Some(muted),
            available: status != ControlStatus::PhysicalOutputUnavailable,
            status,
            monitored: Some(monitored),
            routed: None,
            device,
        }
    }

    /// A `mix` (route) row: `send` is `(volume, muted)` of a routed Mix
    /// Channel, `None` for the `not_routed` row of `control.toggleRoute`.
    #[must_use]
    pub fn mix(
        channel_id: TargetId,
        mix_id: TargetId,
        name: ControlName,
        send: Option<(SendLevel, bool)>,
    ) -> Self {
        Self {
            target: ControlTarget::Mix { channel_id, mix_id },
            name,
            volume: send.map(|(volume, _)| volume),
            maximum: ControlMaximum::Fader,
            muted: send.map(|(_, muted)| muted),
            available: true,
            status: if send.is_some() {
                ControlStatus::Available
            } else {
                ControlStatus::NotRouted
            },
            monitored: None,
            routed: Some(send.is_some()),
            device: None,
        }
    }

    /// Whether the members follow the kind rules above.
    fn is_consistent(&self) -> bool {
        let unit =
            |volume: Option<Float<SendLevelRange>>| volume.is_none_or(|volume| volume.get() <= 1.0);
        match &self.target {
            ControlTarget::Input { .. } => {
                self.volume.is_some()
                    && unit(self.volume)
                    && self.maximum == ControlMaximum::Fader
                    && self.muted.is_some()
                    && self.available
                    && self.status == ControlStatus::Available
                    && self.monitored.is_none()
                    && self.routed.is_none()
                    && self.device.is_none()
            }
            ControlTarget::Output { .. } => {
                let (volume, available, device) = match self.status {
                    ControlStatus::Virtual | ControlStatus::VirtualOutputUnavailable => {
                        (true, true, false)
                    }
                    ControlStatus::Physical => (true, true, true),
                    ControlStatus::PhysicalOutputUnavailable => (false, false, true),
                    ControlStatus::Available | ControlStatus::NotRouted => return false,
                };
                self.volume.is_some() == volume
                    && unit(self.volume)
                    && self.available == available
                    && self.device.is_some() == device
                    && self.maximum == ControlMaximum::Fader
                    && self.muted.is_some()
                    && self.monitored.is_some()
                    && self.routed.is_none()
            }
            ControlTarget::Mix { .. } => {
                let routed = self.status == ControlStatus::Available;
                matches!(
                    self.status,
                    ControlStatus::Available | ControlStatus::NotRouted
                ) && self.routed == Some(routed)
                    && self.volume.is_some() == routed
                    && self.muted.is_some() == routed
                    && self.maximum == ControlMaximum::Fader
                    && self.available
                    && self.monitored.is_none()
                    && self.device.is_none()
            }
        }
    }

    /// The row's target.
    #[must_use]
    pub const fn target(&self) -> &ControlTarget {
        &self.target
    }

    /// The row name.
    #[must_use]
    pub const fn name(&self) -> &ControlName {
        &self.name
    }

    /// The level in the target's units, or `None`.
    #[must_use]
    pub fn volume(&self) -> Option<f64> {
        self.volume.map(Float::get)
    }

    /// The volume's upper bound.
    #[must_use]
    pub const fn maximum(&self) -> ControlMaximum {
        self.maximum
    }

    /// The mute, or `None` for a not-routed row.
    #[must_use]
    pub const fn muted(&self) -> Option<bool> {
        self.muted
    }

    /// `false` only for an attached output whose volume cannot be read.
    #[must_use]
    pub const fn available(&self) -> bool {
        self.available
    }

    /// The row status.
    #[must_use]
    pub const fn status(&self) -> ControlStatus {
        self.status
    }

    /// `output` rows: whether the attached device is the desktop default.
    #[must_use]
    pub const fn monitored(&self) -> Option<bool> {
        self.monitored
    }

    /// `mix` rows: whether the route exists.
    #[must_use]
    pub const fn routed(&self) -> Option<bool> {
        self.routed
    }

    /// The attached sink of an attached `output` row.
    #[must_use]
    pub const fn device(&self) -> Option<&NodeName> {
        self.device.as_ref()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ControlRowWire {
    target: ControlTarget,
    name: ControlName,
    #[serde(deserialize_with = "nullable")]
    volume: Option<Float<SendLevelRange>>,
    maximum: ControlMaximum,
    #[serde(deserialize_with = "nullable")]
    muted: Option<bool>,
    available: bool,
    status: ControlStatus,
    #[serde(deserialize_with = "nullable")]
    monitored: Option<bool>,
    #[serde(deserialize_with = "nullable")]
    routed: Option<bool>,
    #[serde(deserialize_with = "nullable")]
    device: Option<NodeName>,
}

/// The wire form of a [`ControlRow`], borrowed for encoding.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ControlRowOut<'a> {
    target: &'a ControlTarget,
    name: &'a ControlName,
    volume: Option<Float<SendLevelRange>>,
    maximum: ControlMaximum,
    muted: Option<bool>,
    available: bool,
    status: ControlStatus,
    monitored: Option<bool>,
    routed: Option<bool>,
    device: Option<&'a NodeName>,
}

impl Serialize for ControlRow {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ControlRowOut {
            target: &self.target,
            name: &self.name,
            volume: self.volume,
            maximum: self.maximum,
            muted: self.muted,
            available: self.available,
            status: self.status,
            monitored: self.monitored,
            routed: self.routed,
            device: self.device.as_ref(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ControlRow {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = ControlRowWire::deserialize(deserializer)?;
        let row = Self {
            target: wire.target,
            name: wire.name,
            volume: wire.volume,
            maximum: wire.maximum,
            muted: wire.muted,
            available: wire.available,
            status: wire.status,
            monitored: wire.monitored,
            routed: wire.routed,
            device: wire.device,
        };
        if row.is_consistent() {
            Ok(row)
        } else {
            Err(reject(Reason::BadFormat))
        }
    }
}

/// `MixerLimits`: the model's fixed
/// limits, `{inputChannels: 16, outputChannels: 16, routes: 64,
/// effectsPerChannel: 8, profiles: 64}`. Any other value is `bad_format`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MixerLimits;

impl MixerLimits {
    /// Input Channels.
    pub const INPUT_CHANNELS: u64 = 16;
    /// Output Channels.
    pub const OUTPUT_CHANNELS: u64 = 16;
    /// Routes.
    pub const ROUTES: u64 = 64;
    /// Effects per channel.
    pub const EFFECTS_PER_CHANNEL: u64 = 8;
    /// Mixer profiles.
    pub const PROFILES: u64 = 64;

    const WIRE: MixerLimitsWire = MixerLimitsWire {
        input_channels: Self::INPUT_CHANNELS,
        output_channels: Self::OUTPUT_CHANNELS,
        routes: Self::ROUTES,
        effects_per_channel: Self::EFFECTS_PER_CHANNEL,
        profiles: Self::PROFILES,
    };
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct MixerLimitsWire {
    input_channels: u64,
    output_channels: u64,
    routes: u64,
    effects_per_channel: u64,
    profiles: u64,
}

impl Serialize for MixerLimits {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Self::WIRE.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for MixerLimits {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if MixerLimitsWire::deserialize(deserializer)? == Self::WIRE {
            Ok(Self)
        } else {
            Err(reject(Reason::BadFormat))
        }
    }
}

/// The Input Channels of a mixer: at most 16.
pub type Channels = BoundedVec<Channel, 0, 16>;
/// The Output Channels of a mixer: at most 16.
pub type Mixes = BoundedVec<Mix, 0, 16>;
/// The routes of a mixer: at most 64.
pub type Routes = BoundedVec<Route, 0, 64>;
/// The maximum number of observed output or input device rows on the wire.
pub const MAX_DEVICE_ROWS: usize = 256;
/// Output devices: at most 256.
pub type OutputDevices = BoundedVec<OutputDevice, 0, MAX_DEVICE_ROWS>;
/// Input sources: at most 256.
pub type InputSources = BoundedVec<InputSource, 0, MAX_DEVICE_ROWS>;
/// Connected hidden devices: at most one per hidden name, so 256.
pub type HiddenDevices = BoundedVec<HiddenDevice, 0, 256>;
/// Stream rows: at most 512.
pub type Streams = BoundedVec<Stream, 0, 512>;
/// Profile summaries: at most 64.
pub type Profiles = BoundedVec<ProfileSummary, 0, 64>;

/// `MixerState`: the model part of a snapshot, in
/// display order. Its encoding is what the model budget measures.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct MixerState {
    /// Input Channels.
    pub channels: Channels,
    /// Output Channels.
    pub mixes: Mixes,
    /// Routes.
    pub routes: Routes,
}

/// `MixerSnapshot`: the result of
/// `mixer.snapshot`, the single initial-state call.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MixerSnapshot {
    /// The revision the snapshot reflects.
    pub revision: Revision,
    /// Input Channels, in display order.
    pub channels: Channels,
    /// Output Channels, in display order.
    pub mixes: Mixes,
    /// Routes, in display order.
    pub routes: Routes,
    /// App settings.
    pub settings: Settings,
    /// Unmanaged sinks.
    pub outputs: OutputDevices,
    /// Hardware capture sources.
    pub inputs: InputSources,
    /// The hidden devices that are connected now.
    pub hidden_devices: HiddenDevices,
    /// Application streams.
    pub streams: Streams,
    /// Whether the stream list hit its cap.
    pub streams_truncated: bool,
    /// The active profile, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub active_profile_id: Option<AudioId>,
    /// Profile summaries, in creation order.
    pub profiles: Profiles,
    /// The three audiod stores, each once.
    pub persistence: Persistence,
    /// The model limits.
    pub limits: MixerLimits,
}

/// One of audiod's three stores.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioStore {
    /// `C/mixer.toml`.
    Mixer,
    /// `C/mixer-profiles.toml`.
    MixerProfiles,
    /// audiod's keys in `C/app.toml`.
    AppSettings,
}

impl From<AudioStore> for StoreName {
    fn from(store: AudioStore) -> Self {
        match store {
            AudioStore::Mixer => Self::Mixer,
            AudioStore::MixerProfiles => Self::MixerProfiles,
            AudioStore::AppSettings => Self::AppSettings,
        }
    }
}

impl AudioStore {
    /// Every audiod store.
    pub const ALL: [Self; 3] = [Self::Mixer, Self::MixerProfiles, Self::AppSettings];

    /// The audiod store called `store`, if it is one.
    #[must_use]
    pub fn from_store_name(store: StoreName) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|candidate| StoreName::from(*candidate) == store)
    }

    /// The wire token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mixer => "mixer",
            Self::MixerProfiles => "mixer_profiles",
            Self::AppSettings => "app_settings",
        }
    }
}

/// A `StoreStatus` of one of audiod's three stores.
/// A status of another store is `bad_format`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct AudioStoreStatus(StoreStatus);

impl AudioStoreStatus {
    /// The status, if its store is audiod's.
    ///
    /// # Errors
    ///
    /// Returns `bad_format` for another daemon's store.
    pub fn new(status: StoreStatus) -> Result<Self, ValueError> {
        match AudioStore::from_store_name(status.store()) {
            Some(_) => Ok(Self(status)),
            None => Err(ValueError::new(Reason::BadFormat)),
        }
    }

    /// The store.
    #[must_use]
    pub fn store(&self) -> AudioStore {
        // `new` admitted only audiod stores.
        AudioStore::from_store_name(self.0.store()).unwrap_or(AudioStore::Mixer)
    }

    /// The status.
    #[must_use]
    pub const fn get(&self) -> &StoreStatus {
        &self.0
    }
}

impl<'de> Deserialize<'de> for AudioStoreStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let status = StoreStatus::deserialize(deserializer)?;
        Self::new(status).map_err(|error| reject(error.reason()))
    }
}

/// `MixerSnapshot.persistence`: the three audiod stores, each exactly once,
/// in any order. A repeated store is `duplicate` at its index.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Persistence(BoundedVec<AudioStoreStatus, 3, 3>);

impl Persistence {
    /// The statuses, if each audiod store appears exactly once.
    ///
    /// # Errors
    ///
    /// Returns `duplicate` for a repeated store.
    pub fn new(statuses: [AudioStoreStatus; 3]) -> Result<Self, ValueError> {
        if first_repeat(&statuses).is_some() {
            return Err(ValueError::new(Reason::Duplicate));
        }
        BoundedVec::new(statuses.into()).map(Self)
    }

    /// The statuses.
    #[must_use]
    pub fn as_slice(&self) -> &[AudioStoreStatus] {
        self.0.as_slice()
    }
}

/// The index of the first status whose store an earlier one already has.
fn first_repeat(statuses: &[AudioStoreStatus]) -> Option<usize> {
    (0..statuses.len()).find(|&index| {
        statuses.get(index).is_some_and(|status| {
            statuses
                .iter()
                .take(index)
                .any(|earlier| earlier.store() == status.store())
        })
    })
}

impl<'de> Deserialize<'de> for Persistence {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let statuses = BoundedVec::<AudioStoreStatus, 3, 3>::deserialize(deserializer)?;
        match first_repeat(statuses.as_slice()) {
            Some(index) => Err(crate::codec::reject_item(Reason::Duplicate, index)),
            None => Ok(Self(statuses)),
        }
    }
}
