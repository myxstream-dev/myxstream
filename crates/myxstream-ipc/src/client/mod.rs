//! The product client of the daemon wire.
//!
//! - [`Connection`]: connect within 2 s, one actor per connection that
//!   reads continuously, request ids from 1, pipelined calls, per-method
//!   timeouts, late replies discarded, `id: null` handling and
//!   the two client error kinds ([`ClientError`]).
//! - [`Method`] and [`NotificationSet`]: the DTO units describe methods and
//!   notifications once; the connection is generic over them.
//! - [`Resync`] and [`EntityRevisions`]: the client reconciliation rules.
//! - [`Reconnect`]: the per-profile reconnect cadence and link generation.
//! - [`Peer`]: the symmetric endpoint of the inspector helper channel
//!   both the GUI and `myxstream-inspector` use it.
//!
//! **Logging.** The library logs connect and close at `debug`, and each
//! call in its own `rpc` span (`method`, `id`). The link
//! that consumes it (GUI link, deckd peer) logs lifecycle (connected,
//! disconnected, reconnecting) at `info`.
//!
//! A GUI link rebuilds its state in one round trip by awaiting
//! each `send` before any reply. Every `true`
//! from [`Resync::request`] and every [`Applied::resend`] is followed by
//! [`Resync::snapshot`] with the reply, or by [`Resync::abandon`] when the
//! reply never comes; otherwise the slot stays in flight and the topic is
//! wedged. The DTOs here are stand-ins for the DTO units' types:
//!
//! ```no_run
//! use myxstream_ipc::client::{
//!     ClientError, Connection, HelloReply, Method, Resync, SystemHello, SystemSubscribe,
//! };
//! use myxstream_ipc::codec::NoParams;
//! use myxstream_ipc::types::Revision;
//!
//! #[derive(serde::Deserialize)]
//! struct Hello { protocol: u64 }
//! impl HelloReply for Hello {
//!     fn protocol(&self) -> u64 { self.protocol }
//! }
//! #[derive(serde::Serialize)]
//! struct Topics { topics: Vec<&'static str> }
//! #[derive(serde::Deserialize)]
//! struct SubscriptionSet { topics: Vec<String> }
//! #[derive(serde::Deserialize)]
//! struct Snapshot { revision: Revision }
//! struct MixerSnapshot;
//! impl Method for MixerSnapshot {
//!     const NAME: &'static str = "mixer.snapshot";
//!     type Params = NoParams;
//!     type Result = Snapshot;
//! }
//! #[derive(Clone, Copy, Eq, Hash, PartialEq)]
//! enum Covering { Mixer }
//!
//! async fn resync(conn: &Connection, resync: &mut Resync<Covering, ()>) -> Result<(), ClientError> {
//!     let topics = Topics { topics: vec!["mixer", "profiles", "devices", "streams", "meters"] };
//!     let hello = conn.send::<SystemHello<Hello>>(&NoParams {}).await?;
//!     let subscribed = conn.send::<SystemSubscribe<Topics, SubscriptionSet>>(&topics).await?;
//!     let mut snapshot = if resync.request(Covering::Mixer) {
//!         Some(conn.send::<MixerSnapshot>(&NoParams {}).await)
//!     } else {
//!         None // already in flight: its reply re-runs it
//!     };
//!     conn.verify_hello(&hello.await?)?;
//!     subscribed.await?;
//!     // Meanwhile, notifications drained from `Events` go through
//!     // `resync.notification(..)`.
//!     while let Some(sent) = snapshot.take() {
//!         match async { sent?.await }.await {
//!             Ok(reply) => {
//!                 let applied = resync.snapshot(Covering::Mixer, reply.revision);
//!                 // Apply the snapshot, then `applied.replay` in order.
//!                 if applied.resend {
//!                     // The helper already waits: keep this reply too.
//!                     snapshot = Some(conn.send::<MixerSnapshot>(&NoParams {}).await);
//!                 }
//!             }
//!             Err(error) => {
//!                 // The reply will never come: release the slot so the next
//!                 // gap (or the reconnect) can request it again.
//!                 resync.abandon(&Covering::Mixer);
//!                 // `true` now: the link sends it on its next attempt.
//!                 let _retry = resync.request(Covering::Mixer);
//!                 return Err(error);
//!             }
//!         }
//!     }
//!     Ok(())
//! }
//! ```

mod connection;
mod display;
mod endpoint;
mod error;
mod method;
mod notify;
mod peer;
mod reconnect;
mod resync;

pub use connection::{
    ConnectOptions, Connection, DEFAULT_EVENT_BYTES, DEFAULT_EVENT_CAPACITY, Events, PendingCall,
};
pub use display::{quote_path_for_command, sanitise_for_display};
pub use endpoint::{Daemon, Endpoint};
pub use error::{ClientError, Reason};
pub use method::{
    CONNECT_TIMEOUT, DEFAULT_CALL_TIMEOUT, HelloReply, Method, PEER_CALL_TIMEOUT, PROTOCOL,
    SystemHello, SystemSubscribe, SystemUnsubscribe, TimeoutPolicy, is_long_operation,
    method_timeout,
};
pub use notify::{Event, NoNotifications, NoTopic, NotificationSet, Route};
pub use peer::{
    DEFAULT_PEER_EVENT_CAPACITY, MethodTable, Peer, PeerEvent, PeerEvents, PeerOptions,
    SHUTDOWN_FLUSH_TIMEOUT,
};
pub use reconnect::{Backoff, Generation, Reconnect};
pub use resync::{
    Applied, BUFFER_MAX_BYTES, BUFFER_MAX_NOTIFICATIONS, EntityRevisions, Resync, Step,
};

#[cfg(test)]
mod tests;
