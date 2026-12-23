//! The daemon-side IPC runtime, generic over the daemon.
//!
//! A daemon plugs in through four pieces:
//!
//! 1. In `main`, before the tokio runtime exists: [`prepare_socket`] checks
//!    `R`, takes the instance lock (the daemon's closure), removes a stale
//!    socket and binds under umask `0177`. Socket and
//!    lock paths come from core `Roots`.
//! 2. A [`Service`] implementation: its topic allow-list
//!    ([`crate::dto::system::Topic`]) and its subscription and close hooks.
//! 3. A [`Methods`] table: method name → typed async handler returning
//!    `Result<R: Serialize, RpcError>`. `system.*` is built in.
//! 4. [`Server::new`] → [`Server::hub`] for the engine (structural,
//!    owned-connection and realtime notifications, counters) →
//!    [`BoundSocket::listen`] at readiness → [`Server::serve`] until
//!    shutdown; then the daemon releases the lock.
//!
//! Inside: one task per connection runs its requests one at a time behind
//! the read gate, with the daemon-wide reply reservation and large-parse
//! permit; one ordered, byte-accounted outbound queue per connection takes
//! replies and notifications without awaiting; realtime frames wait in
//! latest-wins slots for an empty queue.

mod bounds;
mod connection;
mod counters;
mod hub;
mod methods;
mod outbound;
mod reader;
mod revision;
mod serve;
#[cfg(test)]
mod subscribers_tests;
#[cfg(test)]
mod tests;
mod transport;

pub use hub::{ConnectionClosed, ConnectionHandle, ConnectionId, Delivery, Hub, TopicSet};
pub use methods::{Methods, RegistryError, Service};
pub use revision::StreamRevision;
pub use serve::{Server, ServerConfig, ServerError};
pub use transport::{BoundSocket, Listener, PrepareError, check_runtime_dir, prepare_socket};
