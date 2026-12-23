//! The GUI's two daemon links.
//!
//! Each link is a [`iced::Subscription`] whose worker owns one daemon
//! connection at a time and runs the connection protocol: the pipelined
//! handshake, the covering-snapshot buffering ([`Resync`]),
//! single-flight re-reads after invalidations and gaps, and (deck) the
//! authoring digest diff and the live-face refresh. The application owns the
//! typed mirrors ([`crate::model`]) and applies the events the worker yields;
//! every event is already filtered by the revision rules, so applying them in
//! order is correct. RPCs go straight to the connection through the cheap
//! [`audio::Handle`]/[`deck::Handle`] (`Task::perform(handle.call::<M>(..))`).
//!
//! The worker is a plain async function over a `futures` sink
//! ([`audio::run`], [`deck::run`]), so tests drive it against the fake
//! daemons of [`crate::test_support`] without an iced runtime;
//! [`audio::subscription`] and [`deck::subscription`] wrap it in
//! `iced::stream::channel`.
//!
//! [`Resync`]: myxstream_ipc::client::Resync

pub mod audio;
pub mod deck;
pub mod inspector;
pub mod scratch;
pub mod writes;

mod session;
mod text;

#[cfg(test)]
mod tests;

use std::fmt;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use futures::future::BoxFuture;
use iced::Subscription;
use myxstream_core::roots::Roots;
use myxstream_ipc::client::Endpoint;
use myxstream_ipc::limits::Channel;
use tokio::sync::watch;

pub use session::is_unconfirmed;
pub use text::{
    AUDIO_CONNECTING, AUDIO_NOT_RUNNING, AUDIO_REFUSED_FALLBACK, DECK_CONNECTING, DECK_NOT_RUNNING,
    DECK_REFUSED_FALLBACK, audio_error_text, deck_error_text,
};

/// Where the application's links connect. The application
/// owns one as `Box<dyn Links>`: [`SocketLinks`] in the product, and
/// `test_support::FakeLinks` in the screen units' headless tests, which
/// points the same workers at fake daemons in a temporary
/// `XDG_RUNTIME_DIR`.
pub trait Links: fmt::Debug + Send + Sync {
    /// The Audio Desk link.
    fn audio(&self) -> Subscription<audio::AudioEvent>;

    /// The Control Desk link.
    fn deck(&self) -> Subscription<deck::DeckEvent>;

    /// The deck socket, for a dedicated Property Inspector connection
    /// ([`inspector::open_inspector_connection`]).
    fn deck_endpoint(&self) -> Endpoint;

    /// Orderly quit: both workers close their connections and
    /// stop reconnecting. Pending calls fail with `NotRunning`; the
    /// application drops its handles.
    fn close(&self);

    /// Resolves once every link worker has stopped after
    /// [`Links::close`]. The application bounds the wait (2 s for the
    /// whole quit).
    fn closed(&self) -> BoxFuture<'static, ()>;
}

/// The product links: the two sockets under `R`.
#[derive(Debug)]
pub struct SocketLinks {
    audio: PathBuf,
    deck: PathBuf,
    shutdown: watch::Sender<bool>,
}

impl SocketLinks {
    /// The links of the sockets `roots` names.
    #[must_use]
    pub fn from_roots(roots: &Roots) -> Self {
        Self::new(roots.audio_socket_path(), roots.deck_socket_path())
    }

    /// Links to explicit socket paths (the fake daemons).
    #[must_use]
    pub fn new(audio: PathBuf, deck: PathBuf) -> Self {
        let (shutdown, _) = watch::channel(false);
        Self {
            audio,
            deck,
            shutdown,
        }
    }

    fn spec(&self, path: &Path) -> LinkSpec {
        LinkSpec {
            path: path.to_path_buf(),
            shutdown: self.shutdown.subscribe(),
        }
    }
}

impl Links for SocketLinks {
    fn audio(&self) -> Subscription<audio::AudioEvent> {
        audio::subscription_with(self.spec(&self.audio))
    }

    fn deck(&self) -> Subscription<deck::DeckEvent> {
        deck::subscription_with(self.spec(&self.deck))
    }

    fn deck_endpoint(&self) -> Endpoint {
        // clone: the endpoint is handed to a task that outlives this borrow.
        Endpoint::new(self.deck.clone(), Channel::Deckd)
    }

    fn close(&self) {
        // Receivers that already ended do not matter: their worker is gone.
        let _ = self.shutdown.send(true);
    }

    fn closed(&self) -> BoxFuture<'static, ()> {
        // Each running worker holds a receiver of the shutdown channel and
        // drops it when it returns.
        // clone: the future owns its handle on the channel.
        let shutdown = self.shutdown.clone();
        Box::pin(async move { shutdown.closed().await })
    }
}

/// The identity and inputs of one link subscription: iced restarts a
/// subscription whose data hashes differently, so only the socket path is
/// hashed (the shutdown receiver is an input, not an identity).
#[derive(Clone, Debug)]
pub(crate) struct LinkSpec {
    pub(crate) path: PathBuf,
    pub(crate) shutdown: watch::Receiver<bool>,
}

impl LinkSpec {
    /// A link that never shuts down (the standalone `subscription(roots)`).
    pub(crate) fn unmanaged(path: PathBuf) -> Self {
        let (sender, shutdown) = watch::channel(false);
        // The sender is dropped: `changed()` then never resolves, so the
        // worker runs until iced drops the subscription.
        drop(sender);
        Self { path, shutdown }
    }
}

impl Hash for LinkSpec {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.path.hash(state);
    }
}

/// One call in flight with at most one pending re-run:
/// a request while a call runs marks one more run, however
/// many requests arrive, and that run starts when the current one ends.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct SingleFlight {
    in_flight: bool,
    pending: bool,
}

#[cfg(test)]
impl SingleFlight {
    /// Asks for a run: `true` means send now; `false` means one is running
    /// and exactly one more run follows it.
    #[must_use]
    pub const fn request(&mut self) -> bool {
        if self.in_flight {
            self.pending = true;
            false
        } else {
            self.in_flight = true;
            true
        }
    }

    /// The running call finished: `true` means send the pending re-run now
    /// (the slot stays in flight).
    #[must_use]
    pub const fn complete(&mut self) -> bool {
        if self.pending {
            self.pending = false;
            true
        } else {
            self.in_flight = false;
            false
        }
    }

    /// The call failed or the connection went: no run is outstanding.
    pub const fn abandon(&mut self) {
        self.in_flight = false;
        self.pending = false;
    }

    /// Whether a run is outstanding.
    #[must_use]
    pub const fn in_flight(self) -> bool {
        self.in_flight
    }
}
