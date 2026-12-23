//! The inspector’s dialogue limiter.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Plugin dialogues (script dialogues and choosers) shown within [`DIALOG_WINDOW`] before the rest are
/// dismissed.
pub const DIALOGS_PER_WINDOW: usize = 3;
/// The window of [`DIALOGS_PER_WINDOW`].
pub const DIALOG_WINDOW: Duration = Duration::from_secs(5);

/// Admits at most [`DIALOGS_PER_WINDOW`] plugin dialogues per
/// [`DIALOG_WINDOW`]. Time is passed in.
#[derive(Debug, Default)]
pub struct DialogLimiter {
    shown: VecDeque<Instant>,
}

impl DialogLimiter {
    /// Whether a dialogue may be shown at `now`; a shown one is recorded.
    pub fn admit(&mut self, now: Instant) -> bool {
        while self
            .shown
            .front()
            .is_some_and(|shown| now.saturating_duration_since(*shown) >= DIALOG_WINDOW)
        {
            self.shown.pop_front();
        }
        if self.shown.len() >= DIALOGS_PER_WINDOW {
            return false;
        }
        self.shown.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests;
