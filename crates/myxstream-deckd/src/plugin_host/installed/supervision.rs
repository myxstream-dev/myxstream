//! Per-installation death budget.

use std::time::Duration;

use tokio::time::Instant;

const DEATH_WINDOW: Duration = Duration::from_secs(60);
const RETRY_DELAY: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct Supervision {
    deaths: [Option<Instant>; 2],
    pub(super) retry_at: Option<Instant>,
    pub(super) keeps_failing: bool,
}

impl Supervision {
    pub(super) fn died(&mut self, at: Instant, registered: Option<Instant>) {
        if registered.is_some_and(|start| at.duration_since(start) >= DEATH_WINDOW) {
            self.deaths = [None; 2];
        }
        self.keeps_failing =
            self.deaths[0].is_some_and(|first| at.duration_since(first) <= DEATH_WINDOW);
        self.deaths.rotate_left(1);
        self.deaths[1] = Some(at);
        self.retry_at = (!self.keeps_failing).then_some(at + RETRY_DELAY);
    }
}

#[cfg(test)]
mod tests;
