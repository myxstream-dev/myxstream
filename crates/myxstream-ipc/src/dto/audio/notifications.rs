//! audiod's notifications: one marker type per notification,
//! and the params DTOs that no method result already provides.
//!
//! Structural notifications carry `revision` first. Where a
//! notification has the same shape as a method result (`channel.changed` is
//! `{revision, channel}`, as `channel.update`'s result), it uses that type.

use serde::{Deserialize, Serialize};

use super::channel::{ChannelResult, RemovedResult};
use super::control::ControlResult;
use super::meter::{DuckingReading, LevelReading, MeterReading, ScopeReading, SelectedLevel};
use super::mix::MixResult;
use super::model::{HiddenDevice, InputSource, OutputDevice, Stream};
use super::profile::ListResult as ProfileList;
use super::route::RouteResult;
use super::settings::SettingsResult;
use super::store::StatusResult;
use super::target::ControlTarget;
use super::values::{NodeName, StreamApp};
use super::{NOTIFICATIONS, Notification, Topic};
use crate::client::{NoNotifications, NotificationSet, Route};
use crate::codec::{DecodeError, MethodName, Payload};
use crate::dto::system::{Topic as _, TopicClass};
use crate::types::{AudioId, BoundedVec, Count, Revision};

/// Defines a [`Notification`] marker type.
macro_rules! notification {
    ($(#[$meta:meta])* $marker:ident, $name:literal, $topic:ident, $params:ty) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub struct $marker;

        impl Notification for $marker {
            const NAME: &'static str = $name;
            const TOPIC: Topic = Topic::$topic;
            type Params = $params;
        }
    };
}

notification!(
    /// `mixer.invalidated`: re-read `mixer.snapshot`.
    MixerInvalidated,
    "mixer.invalidated",
    Mixer,
    RevisionParams
);
notification!(
    /// `channel.changed`: upsert.
    ChannelChanged,
    "channel.changed",
    Mixer,
    ChannelResult
);
notification!(
    /// `channel.removed`.
    ChannelRemoved,
    "channel.removed",
    Mixer,
    RemovedResult
);
notification!(
    /// `mix.changed`: upsert.
    MixChanged,
    "mix.changed",
    Mixer,
    MixResult
);
notification!(
    /// `mix.removed`.
    MixRemoved,
    "mix.removed",
    Mixer,
    RemovedResult
);
notification!(
    /// `route.changed`: upsert.
    RouteChanged,
    "route.changed",
    Mixer,
    RouteResult
);
notification!(
    /// `route.removed`.
    RouteRemoved,
    "route.removed",
    Mixer,
    RouteRemovedParams
);
notification!(
    /// `settings.changed`.
    SettingsChanged,
    "settings.changed",
    Mixer,
    SettingsResult
);
notification!(
    /// `store.changed`.
    StoreChanged,
    "store.changed",
    Mixer,
    StatusResult
);
notification!(
    /// `profile.listChanged`: replace.
    ProfileListChanged,
    "profile.listChanged",
    Profiles,
    ProfileList
);
notification!(
    /// `device.outputChanged`: upsert.
    DeviceOutputChanged,
    "device.outputChanged",
    Devices,
    OutputChangedParams
);
notification!(
    /// `device.outputRemoved`.
    DeviceOutputRemoved,
    "device.outputRemoved",
    Devices,
    NameRemovedParams
);
notification!(
    /// `device.inputChanged`: upsert.
    DeviceInputChanged,
    "device.inputChanged",
    Devices,
    InputChangedParams
);
notification!(
    /// `device.inputRemoved`.
    DeviceInputRemoved,
    "device.inputRemoved",
    Devices,
    NameRemovedParams
);
notification!(
    /// `device.hiddenChanged`: upsert.
    DeviceHiddenChanged,
    "device.hiddenChanged",
    Devices,
    HiddenChangedParams
);
notification!(
    /// `device.hiddenRemoved`.
    DeviceHiddenRemoved,
    "device.hiddenRemoved",
    Devices,
    NameRemovedParams
);
notification!(
    /// `stream.changed`: upsert by `app`.
    StreamChanged,
    "stream.changed",
    Streams,
    StreamChangedParams
);
notification!(
    /// `stream.removed`.
    StreamRemoved,
    "stream.removed",
    Streams,
    StreamRemovedParams
);
notification!(
    /// `control.changed`: upsert.
    ControlChanged,
    "control.changed",
    Controls,
    ControlResult
);
notification!(
    /// `control.removed`.
    ControlRemoved,
    "control.removed",
    Controls,
    ControlRemovedParams
);
notification!(
    /// `control.invalidated`: re-read `control.list`.
    ControlInvalidated,
    "control.invalidated",
    Controls,
    RevisionParams
);
notification!(
    /// `meter.frame` (20 Hz, GUI).
    MeterFrame,
    "meter.frame",
    Meters,
    MeterFrameParams
);
notification!(
    /// `meter.levels` (40 Hz, bar).
    MeterLevels,
    "meter.levels",
    Levels,
    MeterLevelsParams
);
notification!(
    /// `meter.selected` (≤ 30 Hz, change-only, peer).
    MeterSelected,
    "meter.selected",
    SelectedLevels,
    MeterSelectedParams
);
notification!(
    /// `meter.scope` (20 Hz, GUI Scope).
    MeterScope,
    "meter.scope",
    Scope,
    MeterScopeParams
);

/// `{revision}`: the invalidate shape.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RevisionParams {
    /// The commit's revision.
    pub revision: Revision,
}

/// `route.removed` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteRemovedParams {
    /// The commit's revision.
    pub revision: Revision,
    /// The route's Input Channel.
    pub channel_id: AudioId,
    /// The route's Output Channel.
    pub mix_id: AudioId,
}

/// `device.outputChanged` params.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct OutputChangedParams {
    /// The commit's revision.
    pub revision: Revision,
    /// The sink after the change.
    pub device: OutputDevice,
}

/// `device.outputRemoved`, `device.inputRemoved` and
/// `device.hiddenRemoved` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct NameRemovedParams {
    /// The commit's revision.
    pub revision: Revision,
    /// The removed node's `node.name`.
    pub name: NodeName,
}

/// `device.inputChanged` params.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct InputChangedParams {
    /// The commit's revision.
    pub revision: Revision,
    /// The capture source after the change.
    pub source: InputSource,
}

/// `device.hiddenChanged` params.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct HiddenChangedParams {
    /// The commit's revision.
    pub revision: Revision,
    /// The connected hidden device after the change.
    pub device: HiddenDevice,
}

/// `stream.changed` params.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct StreamChangedParams {
    /// The commit's revision.
    pub revision: Revision,
    /// The row after the change.
    pub stream: Stream,
}

/// `stream.removed` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StreamRemovedParams {
    /// The commit's revision.
    pub revision: Revision,
    /// The removed identity.
    pub app: StreamApp,
}

/// `control.removed` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ControlRemovedParams {
    /// The commit's revision.
    pub revision: Revision,
    /// The removed row's target.
    pub target: ControlTarget,
}

/// `meter.frame` params.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct MeterFrameParams {
    /// The tick index since start.
    pub seq: Count,
    /// Every source watched for display (at most 192).
    pub readings: BoundedVec<MeterReading, 0, 192>,
    /// Every route with an enabled ducking record (at most 64).
    pub ducking: BoundedVec<DuckingReading, 0, 64>,
}

/// `meter.levels` params.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct MeterLevelsParams {
    /// The tick index since start.
    pub seq: Count,
    /// The bar set (at most 48).
    pub readings: BoundedVec<LevelReading, 0, 48>,
}

/// `meter.selected` params.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct MeterSelectedParams {
    /// The tick index since start.
    pub seq: Count,
    /// Whether every selected source with a tap is present.
    pub full: bool,
    /// The changed (or, when `full`, all) sources (at most 64).
    pub readings: BoundedVec<SelectedLevel, 0, 64>,
}

/// `meter.scope` params. An empty frame is never
/// sent.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct MeterScopeParams {
    /// The tick index since start (the 20 Hz meters clock).
    pub seq: Count,
    /// One reading per selected source that closed a slice (1 to 64).
    pub readings: BoundedVec<ScopeReading, 1, 64>,
}

/// Defines [`AudioNotification`] with one variant per notification marker.
macro_rules! audio_notification_set {
    ($($variant:ident),+ $(,)?) => {
        /// Every audiod notification, decoded: the client's
        /// [`NotificationSet`] for the audio socket.
        #[derive(Clone, Debug, PartialEq)]
        pub enum AudioNotification {
            $(
                #[doc = concat!("`", stringify!($variant), "` params.")]
                $variant(<$variant as Notification>::Params),
            )+
        }

        impl NotificationSet for AudioNotification {
            type Topic = Topic;

            fn route(method: &MethodName) -> Option<Route<Topic>> {
                NOTIFICATIONS
                    .iter()
                    .find(|(name, _)| *name == method.as_str())
                    .map(|(_, topic)| match topic.class() {
                        TopicClass::Structural => Route::Structural(*topic),
                        TopicClass::Realtime => Route::Realtime(*topic),
                    })
            }

            fn decode(method: &MethodName, params: &Payload) -> Result<Self, DecodeError> {
                $(
                    if method.as_str() == <$variant as Notification>::NAME {
                        return params.decode().map(Self::$variant);
                    }
                )+
                // `route` returns `None` for any other method, so the reader
                // never asks; an empty enum refuses every input.
                params.decode::<NoNotifications>().map(|never| match never {})
            }
        }
    };
}

audio_notification_set!(
    MixerInvalidated,
    ChannelChanged,
    ChannelRemoved,
    MixChanged,
    MixRemoved,
    RouteChanged,
    RouteRemoved,
    SettingsChanged,
    StoreChanged,
    ProfileListChanged,
    DeviceOutputChanged,
    DeviceOutputRemoved,
    DeviceInputChanged,
    DeviceInputRemoved,
    DeviceHiddenChanged,
    DeviceHiddenRemoved,
    StreamChanged,
    StreamRemoved,
    ControlChanged,
    ControlRemoved,
    ControlInvalidated,
    MeterFrame,
    MeterLevels,
    MeterSelected,
    MeterScope,
);
