//! The plugin notifications: one marker type per
//! notification, the params DTOs no method result already provides, and
//! [`PluginNotification`], the plugin half of the deck socket's
//! [`crate::dto::deck::DeckdNotification`].
//!
//! Structural notifications carry `revision` first; the two owned-connection
//! notifications carry none and route as [`Route::Owned`].

use serde::{Deserialize, Serialize};

use super::NOTIFICATIONS;
use super::inspector::SessionId;
use super::installed::{DeclaredCapabilities, ObservedCapabilities, Status, empty_capabilities};
use crate::client::{NoNotifications, NotificationSet, Route};
use crate::codec::{DecodeError, MethodName, Payload};
use crate::dto::deck::{DeckTopic, Notification};
use crate::types::{Count, PackageId, Revision};

/// Defines a [`Notification`] marker type.
macro_rules! notification {
    ($(#[$meta:meta])* $marker:ident, $name:literal, $route:expr, $params:ty) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub struct $marker;

        impl Notification for $marker {
            const NAME: &'static str = $name;
            const ROUTE: Route<DeckTopic> = $route;
            type Params = $params;
        }
    };
}

notification!(
    /// `plugin.package.invalidated`: re-read
    /// `plugin.snapshot`.
    PackageInvalidated,
    "plugin.package.invalidated",
    DeckTopic::Plugin.route(),
    RevisionParams
);
notification!(
    /// `plugin.package.removed`.
    PackageRemoved,
    "plugin.package.removed",
    DeckTopic::Plugin.route(),
    InstallationRemovedParams
);
notification!(
    /// `plugin.lifecycleChanged`: the published installed plugin status.
    LifecycleChanged,
    "plugin.lifecycleChanged",
    DeckTopic::Plugin.route(),
    LifecycleChangedParams
);
notification!(
    /// `action.catalogChanged`: re-read `action.catalog` (P-D4).
    CatalogChanged,
    "action.catalogChanged",
    DeckTopic::Action.route(),
    RevisionParams
);
notification!(
    /// `plugin.inspector.progress`: registration and message counts (owned-connection).
    InspectorProgress,
    "plugin.inspector.progress",
    Route::Owned,
    InspectorProgressParams
);
notification!(
    /// `plugin.inspector.closed`: the session ended (owned-connection).
    InspectorClosed,
    "plugin.inspector.closed",
    Route::Owned,
    InspectorClosedParams
);

/// `{revision}`: the invalidate shape.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RevisionParams {
    /// The commit's revision.
    pub revision: Revision,
}

/// `plugin.package.removed` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallationRemovedParams {
    /// The commit's revision.
    pub revision: Revision,
    /// The deleted installation.
    pub installation_id: PackageId,
}

/// `plugin.lifecycleChanged` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleChangedParams {
    /// The stream revision of this change.
    pub revision: Revision,
    /// The installed plugin folder id.
    pub id: PackageId,
    /// Saved enablement, independent of the process state.
    pub enabled: bool,
    /// Current run status.
    pub status: Status,
    /// SDK features declared in the manifest that the host does not provide.
    #[serde(default, skip_serializing_if = "empty_capabilities")]
    pub unprovided_capabilities: DeclaredCapabilities,
    /// Unprovided SDK commands observed for the installed copy.
    #[serde(default, skip_serializing_if = "empty_capabilities")]
    pub used_unprovided_capabilities: ObservedCapabilities,
}

/// `plugin.inspector.progress` params (no `revision`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorProgressParams {
    /// The session.
    pub session_id: SessionId,
    /// False until the page socket registers successfully.
    pub registered: bool,
    /// The cumulative number of page messages accepted by deckd.
    pub messages: Count,
}

/// Why deckd closed a Property Inspector session.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectorClosedReason {
    /// The plugin stopped, was disabled or removed, or the slot
    /// changed.
    ContextRetired,
    /// The page's registration failed.
    RegistrationFailed,
    /// The registered page closed its socket.
    PageDisconnected,
    /// The page could not keep up with the plugin's frame queue.
    BacklogOverflow,
}

/// `plugin.inspector.closed` params (no `revision`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorClosedParams {
    /// The session.
    pub session_id: SessionId,
    /// Why it closed.
    pub reason: InspectorClosedReason,
}

/// Defines [`PluginNotification`] with one variant per notification marker.
macro_rules! plugin_notification_set {
    ($($variant:ident),+ $(,)?) => {
        /// Every plugin notification, decoded: the `P` of the deck socket's
        /// [`crate::dto::deck::DeckdNotification`].
        #[derive(Clone, Debug, PartialEq)]
        pub enum PluginNotification {
            $(
                #[doc = concat!("`", stringify!($variant), "` params.")]
                $variant(<$variant as Notification>::Params),
            )+
        }

        impl NotificationSet for PluginNotification {
            type Topic = DeckTopic;

            fn route(method: &MethodName) -> Option<Route<DeckTopic>> {
                NOTIFICATIONS
                    .iter()
                    .find(|(name, _)| *name == method.as_str())
                    .map(|(_, route)| *route)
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

        /// The markers [`PluginNotification`] decodes, in declaration order.
        #[cfg(test)]
        pub(super) const DECODED: &[&str] = &[$(<$variant as Notification>::NAME),+];
    };
}

plugin_notification_set!(
    PackageInvalidated,
    PackageRemoved,
    LifecycleChanged,
    CatalogChanged,
    InspectorProgress,
    InspectorClosed,
);
