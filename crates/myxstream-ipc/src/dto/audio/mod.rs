//! audiod's wire DTOs: every method's params and
//! result, every notification's params, the shared DTOs, the
//! error sites, and the method, topic and notification names
//! as data.
//!
//! # How the DTOs encode the member rules
//!
//! - **Types carry the bounds.** Every bound is part of a
//!   member's type ([`values`], [`crate::types`]); a violation is `-32602`
//!   with `data.path`, never a clamp.
//! - **Requests** (`…Params`, `…Input`) refuse unknown members at every
//!   level (`deny_unknown_fields`). **Replies and notifications** ignore
//!   them.
//! - **Presence.** A member is never a bare `Option<T>`; the
//!   `types::fields` helpers say which kind it is: an optional request member
//!   is `Option<T>` with `non_null` (absent = not supplied, `null` refused);
//!   a nullable member is `Option<T>` with `nullable` (present, `null` =
//!   none). A unit test scans this module for bare `Option` members.
//! - **Defaults.** Where a request has a default (`icon`: `letter`;
//!   `pins`: `[]`; limiter and loudness members; effect `enabled` and
//!   parameters), the member stays absent in the DTO and the daemon's
//!   `wire.rs` applies the default when it converts. Effect parameter
//!   defaults are part of the wire type, so [`effect::EffectInput::resolve`]
//!   applies them.
//! - **Names** (`name`, `virtualName`, profile names) are trimmed on
//!   admission and then validated ([`values::Trimmed`]); `stream.assign`'s
//!   `app` is trimmed and lower-cased ([`values::AppKeyInput`]).
//! - **Enum values** are `snake_case`; members are `lowerCamel`.
//!
//! A method is a marker type implementing the client's [`Method`]; a
//! notification is one implementing [`Notification`], and
//! [`notifications::AudioNotification`] is the [`crate::client::NotificationSet`]
//! a client decodes them with. [`METHODS`], [`Topic`] and [`NOTIFICATIONS`]
//! list them for the server's tables.

use serde::Serialize;
use serde::de::DeserializeOwned;

pub mod channel;
pub mod control;
pub mod device;
pub mod diagnostics;
pub mod ducking;
pub mod effect;
pub mod errors;
pub mod meter;
pub mod mix;
pub mod mixer;
pub mod model;
pub mod notifications;
pub mod profile;
pub mod route;
pub mod settings;
pub mod store;
pub mod stream;
pub mod target;
pub mod values;

#[cfg(test)]
mod tests;

pub use errors::AudioText;

pub use crate::client::Method;

/// One audiod notification: its name, topic and params DTO.
pub trait Notification {
    /// The notification name (`namespace.event`).
    const NAME: &'static str;
    /// The topic that carries it.
    const TOPIC: Topic;
    /// The params DTO.
    type Params: Serialize + DeserializeOwned;
}

/// Defines a [`Method`] marker type. A method without params omits
/// `params` on the wire (absent is `{}`), as the examples do.
macro_rules! method {
    ($(#[$meta:meta])* $marker:ident, $name:literal, NoParams, $result:ty) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub struct $marker;

        impl $crate::client::Method for $marker {
            const NAME: &'static str = $name;
            type Params = $crate::codec::NoParams;
            type Result = $result;

            fn wire_params(_params: &$crate::codec::NoParams) -> Option<&$crate::codec::NoParams> {
                None
            }
        }
    };
    ($(#[$meta:meta])* $marker:ident, $name:literal, $params:ty, $result:ty) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub struct $marker;

        impl $crate::client::Method for $marker {
            const NAME: &'static str = $name;
            type Params = $params;
            type Result = $result;
        }
    };
}

pub(crate) use method;

/// The topic class and allow-list contract are the core's; [`Topic`] implements it so audiod passes it to the server's
/// `Service`.
use crate::dto::system::{Topic as TopicList, TopicClass};

/// audiod's topic allow-list for `system.subscribe`.
#[derive(
    Clone, Copy, Debug, serde::Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(rename_all = "camelCase")]
pub enum Topic {
    /// `mixer`: channels, mixes, routes, settings, stores.
    Mixer,
    /// `profiles`: the profile list.
    Profiles,
    /// `devices`: sinks and capture sources.
    Devices,
    /// `streams`: application streams.
    Streams,
    /// `controls`: control rows (deckd peer).
    Controls,
    /// `meters`: `meter.frame`, 20 Hz (GUI).
    Meters,
    /// `levels`: `meter.levels`, 40 Hz (bar).
    Levels,
    /// `selectedLevels`: `meter.selected`, ≤ 30 Hz, change-only (peer).
    SelectedLevels,
    /// `scope`: `meter.scope`, ≤ 20 Hz (GUI Scope).
    Scope,
}

impl TopicList for Topic {
    /// Every topic.
    const ALL: &'static [Self] = &[
        Self::Mixer,
        Self::Profiles,
        Self::Devices,
        Self::Streams,
        Self::Controls,
        Self::Meters,
        Self::Levels,
        Self::SelectedLevels,
        Self::Scope,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Mixer => "mixer",
            Self::Profiles => "profiles",
            Self::Devices => "devices",
            Self::Streams => "streams",
            Self::Controls => "controls",
            Self::Meters => "meters",
            Self::Levels => "levels",
            Self::SelectedLevels => "selectedLevels",
            Self::Scope => "scope",
        }
    }

    fn class(self) -> TopicClass {
        match self {
            Self::Meters | Self::Levels | Self::SelectedLevels | Self::Scope => {
                TopicClass::Realtime
            }
            _ => TopicClass::Structural,
        }
    }
}

impl Topic {
    /// The topic whose name is `name`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        <Self as TopicList>::ALL
            .iter()
            .copied()
            .find(|topic| topic.name() == name)
    }
}

/// Every audiod method name (52; the core `system.*`
/// built-ins are the server's).
pub const METHODS: [&str; 52] = [
    <mixer::Snapshot as Method>::NAME,
    <mixer::Status as Method>::NAME,
    <channel::List as Method>::NAME,
    <channel::Add as Method>::NAME,
    <channel::Update as Method>::NAME,
    <channel::Remove as Method>::NAME,
    <mix::List as Method>::NAME,
    <mix::Create as Method>::NAME,
    <mix::Update as Method>::NAME,
    <mix::Remove as Method>::NAME,
    <mix::SetLimiter as Method>::NAME,
    <mix::SetLoudness as Method>::NAME,
    <mix::ResetLoudness as Method>::NAME,
    <mix::SetOutput as Method>::NAME,
    <mix::SetOutputVolume as Method>::NAME,
    <mix::SetOutputMuted as Method>::NAME,
    <mix::SetOutputDelay as Method>::NAME,
    <mix::AlignOutputs as Method>::NAME,
    <mix::PlayTestClick as Method>::NAME,
    <route::List as Method>::NAME,
    <route::Set as Method>::NAME,
    <route::Clear as Method>::NAME,
    <ducking::List as Method>::NAME,
    <ducking::Set as Method>::NAME,
    <ducking::Clear as Method>::NAME,
    <effect::List as Method>::NAME,
    <effect::SetChain as Method>::NAME,
    <effect::Reorder as Method>::NAME,
    <effect::Undo as Method>::NAME,
    <effect::Redo as Method>::NAME,
    <profile::List as Method>::NAME,
    <profile::Save as Method>::NAME,
    <profile::Load as Method>::NAME,
    <profile::Rename as Method>::NAME,
    <profile::Remove as Method>::NAME,
    <device::ListOutputs as Method>::NAME,
    <device::ListInputs as Method>::NAME,
    <device::Latencies as Method>::NAME,
    <device::KeyAction as Method>::NAME,
    <stream::List as Method>::NAME,
    <stream::Assign as Method>::NAME,
    <control::List as Method>::NAME,
    <control::Adjust as Method>::NAME,
    <control::SetVolume as Method>::NAME,
    <control::ToggleMute as Method>::NAME,
    <control::SetMute as Method>::NAME,
    <control::ToggleRoute as Method>::NAME,
    <settings::Get as Method>::NAME,
    <settings::Update as Method>::NAME,
    <meter::Select as Method>::NAME,
    <diagnostics::Get as Method>::NAME,
    <store::RestoreBackup as Method>::NAME,
];

/// Every audiod notification with its topic (25).
pub const NOTIFICATIONS: [(&str, Topic); 25] = {
    use notifications as n;
    [
        (
            <n::MixerInvalidated as Notification>::NAME,
            <n::MixerInvalidated as Notification>::TOPIC,
        ),
        (
            <n::ChannelChanged as Notification>::NAME,
            <n::ChannelChanged as Notification>::TOPIC,
        ),
        (
            <n::ChannelRemoved as Notification>::NAME,
            <n::ChannelRemoved as Notification>::TOPIC,
        ),
        (
            <n::MixChanged as Notification>::NAME,
            <n::MixChanged as Notification>::TOPIC,
        ),
        (
            <n::MixRemoved as Notification>::NAME,
            <n::MixRemoved as Notification>::TOPIC,
        ),
        (
            <n::RouteChanged as Notification>::NAME,
            <n::RouteChanged as Notification>::TOPIC,
        ),
        (
            <n::RouteRemoved as Notification>::NAME,
            <n::RouteRemoved as Notification>::TOPIC,
        ),
        (
            <n::SettingsChanged as Notification>::NAME,
            <n::SettingsChanged as Notification>::TOPIC,
        ),
        (
            <n::StoreChanged as Notification>::NAME,
            <n::StoreChanged as Notification>::TOPIC,
        ),
        (
            <n::ProfileListChanged as Notification>::NAME,
            <n::ProfileListChanged as Notification>::TOPIC,
        ),
        (
            <n::DeviceOutputChanged as Notification>::NAME,
            <n::DeviceOutputChanged as Notification>::TOPIC,
        ),
        (
            <n::DeviceOutputRemoved as Notification>::NAME,
            <n::DeviceOutputRemoved as Notification>::TOPIC,
        ),
        (
            <n::DeviceInputChanged as Notification>::NAME,
            <n::DeviceInputChanged as Notification>::TOPIC,
        ),
        (
            <n::DeviceInputRemoved as Notification>::NAME,
            <n::DeviceInputRemoved as Notification>::TOPIC,
        ),
        (
            <n::DeviceHiddenChanged as Notification>::NAME,
            <n::DeviceHiddenChanged as Notification>::TOPIC,
        ),
        (
            <n::DeviceHiddenRemoved as Notification>::NAME,
            <n::DeviceHiddenRemoved as Notification>::TOPIC,
        ),
        (
            <n::StreamChanged as Notification>::NAME,
            <n::StreamChanged as Notification>::TOPIC,
        ),
        (
            <n::StreamRemoved as Notification>::NAME,
            <n::StreamRemoved as Notification>::TOPIC,
        ),
        (
            <n::ControlChanged as Notification>::NAME,
            <n::ControlChanged as Notification>::TOPIC,
        ),
        (
            <n::ControlRemoved as Notification>::NAME,
            <n::ControlRemoved as Notification>::TOPIC,
        ),
        (
            <n::ControlInvalidated as Notification>::NAME,
            <n::ControlInvalidated as Notification>::TOPIC,
        ),
        (
            <n::MeterFrame as Notification>::NAME,
            <n::MeterFrame as Notification>::TOPIC,
        ),
        (
            <n::MeterLevels as Notification>::NAME,
            <n::MeterLevels as Notification>::TOPIC,
        ),
        (
            <n::MeterSelected as Notification>::NAME,
            <n::MeterSelected as Notification>::TOPIC,
        ),
        (
            <n::MeterScope as Notification>::NAME,
            <n::MeterScope as Notification>::TOPIC,
        ),
    ]
};

/// `maxLevelSelection` of `system.hello.limits`: the most sources one
/// `meter.select` may carry.
pub const MAX_LEVEL_SELECTION: usize = 64;
