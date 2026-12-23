//! Where a client connects.

use std::path::{Path, PathBuf};

use myxstream_core::roots::Roots;

use crate::limits::Channel;

/// A daemon a product client talks to.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Daemon {
    /// `myxstream-audiod` on `R/myxstream-audio.sock`.
    Audio,
    /// `myxstream-deckd` on `R/myxstream-deck.sock`.
    Deck,
}

impl Daemon {
    /// The channel, which fixes the frame limits.
    #[must_use]
    pub const fn channel(self) -> Channel {
        match self {
            Self::Audio => Channel::Audiod,
            Self::Deck => Channel::Deckd,
        }
    }

    /// The socket path under `R`. `roots` comes from core
    /// [`Roots`], which resolves `R` from `XDG_RUNTIME_DIR` and otherwise
    /// from the caller's own uid, never a guessed uid.
    #[must_use]
    pub fn socket_path(self, roots: &Roots) -> PathBuf {
        match self {
            Self::Audio => roots.audio_socket_path(),
            Self::Deck => roots.deck_socket_path(),
        }
    }
}

/// A socket path and the channel whose limits apply to it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Endpoint {
    path: PathBuf,
    channel: Channel,
}

impl Endpoint {
    /// The product socket of `daemon`.
    #[must_use]
    pub fn daemon(daemon: Daemon, roots: &Roots) -> Self {
        Self {
            path: daemon.socket_path(roots),
            channel: daemon.channel(),
        }
    }

    /// An explicit socket path speaking `channel`'s limits (tests and the
    /// daemons' own conformance harness).
    #[must_use]
    pub fn new(path: impl Into<PathBuf>, channel: Channel) -> Self {
        Self {
            path: path.into(),
            channel,
        }
    }

    /// The socket path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The channel.
    #[must_use]
    pub const fn channel(&self) -> Channel {
        self.channel
    }
}

#[cfg(test)]
mod tests;
