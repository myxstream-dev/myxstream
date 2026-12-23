//! Reconnect cadence and link generations.
//!
//! [`Reconnect`] is a small state machine each long-lived link owns: it
//! yields the delay before the next connect attempt and counts link
//! generations, so a link can refuse work resolved against an older
//! connection. Nothing is ever replayed across a reconnect.

use std::time::Duration;

/// When to try again after a connect failure or a disconnect.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backoff {
    /// Never reconnect: one connection per invocation (the CLI).
    Never,
    /// A fixed delay before every attempt: the GUI links' 2 s
    /// and the deckd peer's 0.5 s.
    Fixed(Duration),
}

impl Backoff {
    /// The CLI.
    pub const CLI: Self = Self::Never;
    /// The GUI's Audio Desk and Control Desk links.
    pub const GUI: Self = Self::Fixed(Duration::from_secs(2));
    /// The deckd peer.
    pub const PEER: Self = Self::Fixed(Duration::from_millis(500));
}

/// A link generation: changes on every established connection.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Generation(u64);

impl Generation {
    /// The generation as a number (diagnostics only).
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// The reconnect state of one link.
#[derive(Debug)]
pub struct Reconnect {
    backoff: Backoff,
    generation: Generation,
    connected: bool,
}

impl Reconnect {
    /// A link that has not connected yet (generation 0).
    #[must_use]
    pub const fn new(backoff: Backoff) -> Self {
        Self {
            backoff,
            generation: Generation(0),
            connected: false,
        }
    }

    /// The delay before the next attempt, after a failed attempt or a
    /// disconnect; `None` means do not reconnect. Also marks the link
    /// disconnected.
    pub fn next_delay(&mut self) -> Option<Duration> {
        self.connected = false;
        match self.backoff {
            Backoff::Never => None,
            Backoff::Fixed(delay) => Some(delay),
        }
    }

    /// Sleeps for [`Reconnect::next_delay`]; returns `false` at once when
    /// the policy never reconnects.
    pub async fn wait(&mut self) -> bool {
        match self.next_delay() {
            Some(delay) => {
                tokio::time::sleep(delay).await;
                true
            }
            None => false,
        }
    }

    /// The link is (re)established: the generation advances. The peer calls this after its resync succeeds;
    /// the GUI links on every connect.
    pub fn established(&mut self) -> Generation {
        self.connected = true;
        self.generation = Generation(self.generation.0.saturating_add(1));
        self.generation
    }

    /// The current generation.
    #[must_use]
    pub const fn generation(&self) -> Generation {
        self.generation
    }

    /// Whether work resolved against `generation` may still be dispatched:
    /// the link is established and has not reconnected since.
    #[must_use]
    pub fn admits(&self, generation: Generation) -> bool {
        self.connected && self.generation == generation
    }
}

#[cfg(test)]
mod tests;
