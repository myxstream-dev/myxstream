//! Notification routing for a client connection.
//!
//! A DTO unit describes a daemon's notifications once with
//! [`NotificationSet`]: the class and topic of each method, and how to
//! decode its params. The connection's reader applies the client's rules
//! to every notification without knowing the DTOs.

use std::fmt::Debug;
use std::hash::Hash;

use super::error::Reason;
use crate::codec::{DecodeError, MethodName, Payload};

/// The class and topic of one notification method.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Route<T> {
    /// Never dropped by the daemon; carries `revision`.
    Structural(T),
    /// Lossy, latest-wins.
    Realtime(T),
    /// Delivered only to the connection that owns the session.
    Owned,
}

/// A daemon's notifications, as one client decodes them.
pub trait NotificationSet: Sized + Send + 'static {
    /// The daemon's topics. A DTO unit uses its closed topic enum.
    type Topic: Copy + Debug + Eq + Hash + Send + 'static;

    /// The route of `method`, or `None` for a method this build does not
    /// know, which the client ignores.
    fn route(method: &MethodName) -> Option<Route<Self::Topic>>;

    /// Decodes `params` of `method` into the notification DTO. Unknown
    /// members are tolerated.
    ///
    /// # Errors
    ///
    /// Returns the first violation; the reader then treats the notification as undecodable.
    fn decode(method: &MethodName, params: &Payload) -> Result<Self, DecodeError>;
}

/// For clients that never subscribe, such as the CLI:
/// every notification is ignored.
#[derive(Debug, serde::Deserialize)]
pub enum NoNotifications {}

/// The topic type of [`NoNotifications`]: there is none.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum NoTopic {}

impl NotificationSet for NoNotifications {
    type Topic = NoTopic;

    fn route(_: &MethodName) -> Option<Route<NoTopic>> {
        None
    }

    fn decode(_: &MethodName, params: &Payload) -> Result<Self, DecodeError> {
        // `route` is always `None`, so the reader never asks; an empty enum
        // refuses every input anyway.
        params.decode()
    }
}

/// What a connection delivers to its consumer, in arrival order, through a
/// bounded channel.
#[derive(Debug)]
pub enum Event<N: NotificationSet> {
    /// A decoded notification.
    Notification {
        /// The notification.
        item: N,
        /// Its received frame size including `\n`, for the
        /// resync buffer's byte bound.
        frame_bytes: usize,
    },
    /// Structural state of `topic` may be missing: a notification did not
    /// decode or the consumer fell behind
    /// the bounded channel. Re-snapshot the topic's covering snapshot.
    ResyncRequired(N::Topic),
    /// An owned-connection notification did not decode or could not be
    /// delivered: close the session per its daemon doc.
    OwnedSessionLost,
    /// Realtime frames of `topic` were dropped because the consumer fell
    /// behind: with the channel full (by count or bytes) the newest frame is
    /// dropped, not an older queued one. A change-only stream then misses
    /// changes, so its consumer must force a full frame, for example by
    /// re-sending its selection (`meter.select`). Undecodable
    /// realtime frames are dropped silently.
    RealtimeDropped(N::Topic),
    /// The connection closed; it is the last event.
    Closed(Reason),
}
