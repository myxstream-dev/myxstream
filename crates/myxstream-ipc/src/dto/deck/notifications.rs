//! deckd's core notifications: one marker type per
//! notification, the params DTOs no method result provides, and
//! [`DeckCoreNotification`], the deck core half (`C`) of the socket's
//! [`super::DeckdNotification`].
//!
//! Structural notifications carry `revision` first; `deck.device.frame` is
//! realtime (slot key `deviceId`) and carries no revision and no images.

use serde::{Deserialize, Serialize};

use super::asset::IconPackSummary;
use super::common::{AuthoringHead, DeviceId};
use super::device::DeviceResult;
use super::live::{FrameSource, LiveSlots};
use super::status::DeckStatus;
use super::values::{checked, ensure};
use super::{DeckTopic, NOTIFICATIONS, Notification};
use crate::client::{NoNotifications, NotificationSet, Route};
use crate::codec::{DecodeError, MethodName, Payload};
use crate::types::{Count, Digest, Id, JsonObject, PackageId, Revision, ValueError, nullable};

/// Defines a [`Notification`] marker type.
macro_rules! notification {
    ($(#[$meta:meta])* $marker:ident, $name:literal, $topic:ident, $params:ty) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub struct $marker;

        impl Notification for $marker {
            const NAME: &'static str = $name;
            const ROUTE: Route<DeckTopic> = DeckTopic::$topic.route();
            type Params = $params;
        }
    };
}

notification!(
    /// `deck.changed`: any `DeckStatus` member changed.
    DeckChanged,
    "deck.changed",
    Deck,
    StatusChangedParams
);
notification!(
    /// `deck.device.changed`: upsert.
    DeviceChanged,
    "deck.device.changed",
    DeckDevice,
    DeviceResult
);
notification!(
    /// `deck.device.removed`: its authoring head goes with it.
    DeviceRemoved,
    "deck.device.removed",
    DeckDevice,
    DeviceRemovedParams
);
notification!(
    /// `deck.authoring.changed`: upsert of the device's head.
    AuthoringChanged,
    "deck.authoring.changed",
    DeckAuthoring,
    AuthoringChangedParams
);
notification!(
    /// `deck.iconPack.changed`: upsert.
    IconPackChanged,
    "deck.iconPack.changed",
    DeckIconPack,
    IconPackChangedParams
);
notification!(
    /// `deck.iconPack.removed`.
    IconPackRemoved,
    "deck.iconPack.removed",
    DeckIconPack,
    IconPackRemovedParams
);
notification!(
    /// `deck.device.frame` (realtime, ≤ 4 per second per device).
    DeviceFrame,
    "deck.device.frame",
    DeckDeviceFrames,
    FrameParams
);
notification!(
    /// `deck.authoring.facesChanged`: contained faces may draw differently.
    ContainedFacesChanged,
    "deck.authoring.facesChanged",
    DeckAuthoringFaces,
    ContainedFacesChangedParams
);

notification!(
    /// `deck.control.settingsChanged`: provider-written settings for one control.
    ControlSettingsChanged,
    "deck.control.settingsChanged",
    DeckControlSettings,
    ControlSettingsChangedParams
);

/// `deck.control.settingsChanged` params, coalesced per device and control.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlSettingsChangedParams {
    pub device_id: DeviceId,
    pub profile_id: Id,
    pub control_id: Id,
    pub settings: JsonObject,
    pub resources: JsonObject,
}

/// `deck.authoring.facesChanged` params. The empty notification object remains forward-compatible
/// with unknown members, unlike strict no-params request objects.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ContainedFacesChangedParams {}

/// `deck.changed` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StatusChangedParams {
    /// The commit's revision.
    pub revision: Revision,
    /// deckd's status after the change.
    pub status: DeckStatus,
}

/// `deck.device.removed` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRemovedParams {
    /// The commit's revision.
    pub revision: Revision,
    /// The removed device.
    pub device_id: DeviceId,
}

/// `deck.authoring.changed` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AuthoringChangedParams {
    /// The commit's revision.
    pub revision: Revision,
    /// The device's head.
    pub authoring: AuthoringHead,
}

/// `deck.iconPack.changed` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IconPackChangedParams {
    /// The commit's revision.
    pub revision: Revision,
    /// The imported or replaced pack.
    pub icon_pack: IconPackSummary,
}

/// `deck.iconPack.removed` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct IconPackRemovedParams {
    /// The commit's revision.
    pub revision: Revision,
    /// The removed pack.
    pub id: PackageId,
}

/// The members of [`FrameParams`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameParts {
    /// The device (the realtime slot key).
    pub device_id: DeviceId,
    /// Its connection generation.
    pub generation: Count,
    /// The deployed profile.
    #[serde(deserialize_with = "nullable")]
    pub profile_id: Option<Id>,
    /// The deployed page.
    #[serde(deserialize_with = "nullable")]
    pub page_id: Option<Id>,
    /// What the table shows: the page, or the presentation over it.
    pub source: FrameSource,
    /// The structural revision of the catalogue state the composition was
    /// built from (`composedRevision`).
    pub composed_revision: Revision,
    /// The resolved palette digest used for this composition.
    pub theme_digest: Digest,
    /// The device's full slot table.
    pub slots: LiveSlots,
}

fn check_frame(parts: &FrameParts) -> Result<(), ValueError> {
    ensure(
        parts
            .slots
            .parts()
            .as_slice()
            .iter()
            .all(|slot| slot.parts().image.is_none()),
    )
}

checked! {
    /// `deck.device.frame` params: a device's full slot table, every `image`
    /// `null` (no pushed images; clients pull faces with
    /// `deck.device.getFrames`).
    pub struct FrameParams(FrameParts) = check_frame;
}

/// Defines [`DeckCoreNotification`] with one variant per notification marker.
macro_rules! deck_notification_set {
    ($($variant:ident),+ $(,)?) => {
        /// Every deck core notification, decoded: the deck core half of the
        /// deck socket's [`NotificationSet`] (combine it with the plugin
        /// half in [`super::DeckdNotification`]).
        #[expect(
            clippy::large_enum_variant,
            reason = "decoded once per frame and moved to the link's consumer; boxing adds an allocation without saving a copy"
        )]
        #[derive(Clone, Debug, PartialEq)]
        pub enum DeckCoreNotification {
            $(
                #[doc = concat!("`", stringify!($variant), "` params.")]
                $variant(<$variant as Notification>::Params),
            )+
        }

        impl NotificationSet for DeckCoreNotification {
            type Topic = DeckTopic;

            fn route(method: &MethodName) -> Option<Route<DeckTopic>> {
                NOTIFICATIONS
                    .iter()
                    .find(|(name, _)| *name == method.as_str())
                    .map(|(_, topic)| topic.route())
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

deck_notification_set!(
    DeckChanged,
    DeviceChanged,
    DeviceRemoved,
    AuthoringChanged,
    IconPackChanged,
    IconPackRemoved,
    DeviceFrame,
    ContainedFacesChanged,
    ControlSettingsChanged,
);
