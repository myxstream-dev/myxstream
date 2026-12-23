//! deckd's one topic allow-list and notification routing, shared by the
//! deck core and the plugin wire.
//!
//! - [`DeckTopic`]: every topic of both, structural and realtime.
//!   Owned-connection notifications (`plugin.inspector.progress` and
//!   `plugin.inspector.closed`) have no topic, so they are not a variant:
//!   they route as [`Route::Owned`].
//! - [`Notification`]: one deckd notification, deck core or plugin, with
//!   its [`Route`]. A unit defines its markers with a module-local macro, as
//!   `dto::audio::notifications` does, setting `ROUTE` to
//!   `DeckTopic::<Topic>.route()` (a `const fn`) or `Route::Owned`.
//! - [`DeckdNotification`]: the socket's [`NotificationSet`], combining the
//!   deck core set and the plugin set, each written by its own unit.

use std::fmt;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::client::{NotificationSet, Route};
use crate::codec::{DecodeError, MethodName, Payload, reject};
use crate::dto::system::{Topic, TopicClass};
use crate::error::Reason;

/// deckd's topic allow-list for `system.subscribe`. The allow-list is
/// closed; the CLI never subscribes.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DeckTopic {
    /// `deck`: `deck.changed` (`DeckStatus`).
    Deck,
    /// `deck.device`: `deck.device.changed`, `deck.device.removed`.
    DeckDevice,
    /// `deck.authoring`: `deck.authoring.changed`.
    DeckAuthoring,
    /// `deck.iconPack`: `deck.iconPack.changed`, `deck.iconPack.removed`.
    DeckIconPack,
    /// `deck.device.frames`: realtime `deck.device.frame`, slot key
    /// `deviceId`, ≤ 4 per second per device.
    DeckDeviceFrames,
    /// `deck.authoring.faces`: realtime contained-face invalidation.
    DeckAuthoringFaces,
    /// One control’s provider-written values.
    DeckControlSettings,
    /// `plugin`: package and lifecycle changes.
    Plugin,
    /// `action`: `action.catalogChanged` (invalidate-only).
    Action,
}

impl Topic for DeckTopic {
    /// Every topic: the deck core's, then the plugin wire's.
    const ALL: &'static [Self] = &[
        Self::Deck,
        Self::DeckDevice,
        Self::DeckAuthoring,
        Self::DeckIconPack,
        Self::DeckDeviceFrames,
        Self::DeckAuthoringFaces,
        Self::DeckControlSettings,
        Self::Plugin,
        Self::Action,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Deck => "deck",
            Self::DeckDevice => "deck.device",
            Self::DeckAuthoring => "deck.authoring",
            Self::DeckIconPack => "deck.iconPack",
            Self::DeckDeviceFrames => "deck.device.frames",
            Self::DeckAuthoringFaces => "deck.authoring.faces",
            Self::DeckControlSettings => "deck.control.settings",
            Self::Plugin => "plugin",
            Self::Action => "action",
        }
    }

    fn class(self) -> TopicClass {
        match self.route() {
            Route::Realtime(_) => TopicClass::Realtime,
            Route::Structural(_) | Route::Owned => TopicClass::Structural,
        }
    }
}

impl DeckTopic {
    /// The topic whose wire name is `name`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        <Self as Topic>::ALL
            .iter()
            .copied()
            .find(|topic| topic.name() == name)
    }

    /// How a notification of this topic is delivered: only
    /// `deck.device.frames` is realtime.
    #[must_use]
    pub const fn route(self) -> Route<Self> {
        match self {
            Self::DeckDeviceFrames | Self::DeckAuthoringFaces | Self::DeckControlSettings => {
                Route::Realtime(self)
            }
            Self::Deck
            | Self::DeckDevice
            | Self::DeckAuthoring
            | Self::DeckIconPack
            | Self::Plugin
            | Self::Action => Route::Structural(self),
        }
    }
}

impl fmt::Display for DeckTopic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

impl Serialize for DeckTopic {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name())
    }
}

impl<'de> Deserialize<'de> for DeckTopic {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Self::from_name(&name).ok_or_else(|| reject(Reason::UnknownValue))
    }
}

/// One deckd notification, deck core or plugin: its name, route and params
/// DTO. Structural and realtime notifications name their [`DeckTopic`];
/// owned-connection ones route as [`Route::Owned`].
pub trait Notification {
    /// The notification name (`namespace.event`).
    const NAME: &'static str;
    /// Its class and topic.
    const ROUTE: Route<DeckTopic>;
    /// The params DTO.
    type Params: Serialize + DeserializeOwned;
}

/// The `NotificationSet` of the deck socket: a notification of the deck
/// core set `C` or of the plugin set `P`. Each unit implements
/// [`NotificationSet`] with `Topic = DeckTopic` for its own enum; a method
/// is routed by `C` first, then by `P`, and names never overlap (a test of
/// each set's registry checks it).
#[derive(Clone, Debug, PartialEq)]
pub enum DeckdNotification<C, P> {
    /// A deck core notification.
    Deck(C),
    /// A plugin notification.
    Plugin(P),
}

impl<C, P> NotificationSet for DeckdNotification<C, P>
where
    C: NotificationSet<Topic = DeckTopic>,
    P: NotificationSet<Topic = DeckTopic>,
{
    type Topic = DeckTopic;

    fn route(method: &MethodName) -> Option<Route<DeckTopic>> {
        C::route(method).or_else(|| P::route(method))
    }

    fn decode(method: &MethodName, params: &Payload) -> Result<Self, DecodeError> {
        if C::route(method).is_some() {
            C::decode(method, params).map(Self::Deck)
        } else {
            P::decode(method, params).map(Self::Plugin)
        }
    }
}

#[cfg(test)]
mod tests;
