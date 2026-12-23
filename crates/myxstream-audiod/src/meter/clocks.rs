//! Publication grids, event-ready stamps and per-tap recovery deadlines.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use myxstream_pw::{MeterPlane, TapKey};

use super::{Event, reconcile::Pass};

pub(super) const GRAPH_RETRY_INTERVAL: Duration = Duration::from_millis(25);
pub(super) const GRAPH_RETRY_LIMIT: u8 = 80;
pub(super) const GRAPH_RECOVERY_INTERVAL: Duration = Duration::from_secs(1);
pub(super) const GRAPH_RECOVERY_MAX_TICKS: u8 = 30;
/// The meters clock (`meter.frame`, `meter.scope`).
const FRAME_PERIOD: Duration = Duration::from_millis(50);
/// The selected-levels clock (`meter.selected`): 30 Hz, the
/// deck's live-level rate, rounded up so that no
/// second holds more than 30 ticks.
const SELECTED_PERIOD: Duration = Duration::from_micros(33_334);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum AbsentRetry {
    Fast(u8),
    Slow { due: tokio::time::Instant },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum FailedRetry {
    Waiting {
        due: tokio::time::Instant,
        delay: u8,
    },
    Proving {
        delay: u8,
    },
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct GraphRetry {
    pub(super) absent: BTreeMap<TapKey, AbsentRetry>,
    pub(super) failed: BTreeMap<TapKey, FailedRetry>,
}

impl GraphRetry {
    pub(super) fn observed(&mut self, pass: &Pass) {
        self.sync_absent(&pass.absent, true, tokio::time::Instant::now());
        self.sync_failed(pass);
    }

    pub(super) fn fast(&self) -> bool {
        self.absent
            .values()
            .any(|retry| matches!(retry, AbsentRetry::Fast(_)))
    }

    pub(super) fn slow(&self) -> bool {
        self.recovery_due().is_some()
    }

    pub(super) fn take_fast(&mut self) {
        let now = tokio::time::Instant::now();
        for retry in self.absent.values_mut() {
            let AbsentRetry::Fast(remaining) = retry else {
                continue;
            };
            *remaining -= 1;
            if *remaining == 0 {
                *retry = AbsentRetry::Slow {
                    due: now + GRAPH_RECOVERY_INTERVAL,
                };
            }
        }
    }

    pub(super) fn observed_fast(&mut self, pass: &Pass) {
        self.absent.retain(|key, _| pass.absent.contains(key));
        for key in &pass.absent {
            self.absent
                .entry(key.clone()) // clone: retry state owns the tap identity.
                .or_insert(AbsentRetry::Fast(GRAPH_RETRY_LIMIT));
        }
        self.sync_failed(pass);
    }

    pub(super) fn recovery_due(&self) -> Option<tokio::time::Instant> {
        self.absent
            .values()
            .filter_map(|retry| match retry {
                AbsentRetry::Slow { due } => Some(*due),
                AbsentRetry::Fast(_) => None,
            })
            .chain(self.failed.values().filter_map(|retry| match retry {
                FailedRetry::Waiting { due, .. } => Some(*due),
                FailedRetry::Proving { .. } => None,
            }))
            .min()
    }

    pub(super) fn failed_waiting(now: tokio::time::Instant, delay: u8) -> FailedRetry {
        FailedRetry::Waiting {
            due: now + Duration::from_secs(u64::from(delay)),
            delay,
        }
    }

    fn failed_after(now: tokio::time::Instant, delay: u8) -> FailedRetry {
        Self::failed_waiting(now, delay.saturating_mul(2).min(GRAPH_RECOVERY_MAX_TICKS))
    }

    pub(super) fn due_failed(&self, now: tokio::time::Instant) -> BTreeSet<TapKey> {
        self.failed
            .iter()
            .filter_map(|(key, retry)| match retry {
                FailedRetry::Waiting { due, .. } if *due <= now => Some(key.clone()), // clone: the recovery pass owns its due-key set.
                FailedRetry::Waiting { .. } | FailedRetry::Proving { .. } => None,
            })
            .collect()
    }

    /// Complete one recovery pass. Each absent and failed tap advances only
    /// its own schedule; a replacement retains its delay until it is live.
    pub(super) fn recovered(&mut self, pass: &Pass, now: tokio::time::Instant) {
        self.sync_absent(&pass.absent, false, now);

        for key in &pass.reconfigured_failed {
            self.failed.remove(key);
        }
        self.failed.retain(|key, retry| {
            pass.failed.contains(key)
                || pass.retried_failed.contains(key)
                || matches!(retry, FailedRetry::Proving { .. })
        });
        for key in &pass.retried_failed {
            let delay = match self.failed.get(key) {
                Some(FailedRetry::Waiting { delay, .. } | FailedRetry::Proving { delay }) => *delay,
                None => 1,
            };
            self.failed
                .insert(key.clone(), FailedRetry::Proving { delay }); // clone: retry state owns the tap identity.
        }
        for key in &pass.failed {
            self.failed
                .entry(key.clone()) // clone: retry state owns the tap identity.
                .or_insert_with(|| Self::failed_waiting(now, 1));
        }
    }

    /// Replacements are independent: pending retains one tap's delay, failure
    /// doubles it, and live or removed clears only that tap.
    pub(super) fn observe_replacements(&mut self, plane: Option<&dyn MeterPlane>) {
        let Some(plane) = plane else {
            self.failed.clear();
            return;
        };
        let now = tokio::time::Instant::now();
        self.failed.retain(|key, retry| {
            let FailedRetry::Proving { delay } = retry else {
                return true;
            };
            let Some(readings) = plane.readings(key) else {
                return false;
            };
            let status = readings.levels.borrow().status.clone(); // clone: the status leaves the watch borrow before the match arms run.
            match status {
                myxstream_pw::TapStatus::Pending => true,
                myxstream_pw::TapStatus::Live => false,
                myxstream_pw::TapStatus::Failed(_) => {
                    *retry = Self::failed_after(now, *delay);
                    true
                }
            }
        });
    }

    fn sync_absent(
        &mut self,
        absent: &BTreeSet<TapKey>,
        new_fast: bool,
        now: tokio::time::Instant,
    ) {
        self.absent.retain(|key, _| absent.contains(key));
        for key in absent {
            if new_fast {
                self.absent
                    .insert(key.clone(), AbsentRetry::Fast(GRAPH_RETRY_LIMIT)); // clone: retry state owns the tap identity.
                continue;
            }
            match self.absent.get_mut(key) {
                Some(AbsentRetry::Slow { due }) if *due <= now => {
                    *due = now + GRAPH_RECOVERY_INTERVAL;
                }
                Some(AbsentRetry::Fast(_) | AbsentRetry::Slow { .. }) => {}
                None => {
                    self.absent.insert(
                        key.clone(), // clone: retry state owns the tap identity.
                        AbsentRetry::Slow {
                            due: now + GRAPH_RECOVERY_INTERVAL,
                        },
                    );
                }
            }
        }
    }

    fn sync_failed(&mut self, pass: &Pass) {
        for key in &pass.reconfigured_failed {
            self.failed.remove(key);
        }
        self.failed.retain(|key, retry| {
            pass.failed.contains(key) || matches!(retry, FailedRetry::Proving { .. })
        });
        let now = tokio::time::Instant::now();
        for key in &pass.failed {
            self.failed
                .entry(key.clone()) // clone: retry state owns the tap identity.
                .or_insert_with(|| Self::failed_waiting(now, 1));
        }
    }
}

/// The earliest instant, since the meter task last completed its
/// `select!`, at which an event for a branch above both clocks (a command,
/// a selection, a reconcile) was sent to it. Each sender lowers
/// it just before sending; the task takes it at every select completion.
/// Nanoseconds since a fixed tokio instant, so a paused test clock works;
/// `u64::MAX` means none.
#[derive(Debug)]
pub(super) struct ReadyStamp {
    start: tokio::time::Instant,
    nanos: AtomicU64,
}

impl ReadyStamp {
    pub(super) fn new() -> Self {
        Self {
            start: tokio::time::Instant::now(),
            nanos: AtomicU64::new(u64::MAX),
        }
    }

    /// An event is about to be sent now.
    pub(super) fn mark(&self) {
        let elapsed = tokio::time::Instant::now().saturating_duration_since(self.start);
        let nanos = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX - 1);
        self.nanos
            .fetch_min(nanos.min(u64::MAX - 1), Ordering::SeqCst);
    }

    /// The earliest instant marked since the last take, if any.
    pub(super) fn take(&self) -> Option<tokio::time::Instant> {
        let nanos = self.nanos.swap(u64::MAX, Ordering::SeqCst);
        (nanos != u64::MAX)
            .then(|| self.start.checked_add(Duration::from_nanos(nanos)))
            .flatten()
    }
}

/// The bar clock (`meter.levels`).
pub(super) const LEVELS_PERIOD: Duration = Duration::from_millis(25);

/// A phase-locked meter clock that runs only while it has work.
/// Off, its `select!` branch is not polled, so it does not wake the task.
///
/// A clock that never stops takes each grid point at the first poll of the
/// task's `select!` at or after that point where every branch above the
/// clock is pending: at the point itself while the task waits with nothing
/// above it ready, late (after those branches) once an event above it is
/// ready or while the task is busy. `settled` is the last instant up to
/// which such a clock took every grid point, with no output, since this
/// clock is off only while it has nothing to do: after a wait, the earlier
/// of the poll and the instant the first event above the clocks became
/// ready (stamped by its sender, or a tick's deadline); otherwise the
/// clock's own tick, or for the levels clock a meters tick below it.
/// Turned on at `now`, the clock owes a late tick exactly when the latest
/// grid point at or before `now` is after `settled`: it resets to that
/// point, which is due at once and fires at the next poll where the
/// branches above it are pending, and `Skip` then keeps the original grid.
/// Otherwise it resets to the first grid point after `now`. A grid point
/// at `settled` itself counts as taken. Given the instants at which events
/// become ready, this is what the unconditional clock does; the latency of
/// its own timer wake-up is not modelled (with none, the two agree).
#[derive(Debug)]
pub(super) struct Clock {
    pub(super) tick: tokio::time::Interval,
    pub(super) start: tokio::time::Instant,
    period: Duration,
    pub(super) on: bool,
    pub(super) settled: tokio::time::Instant,
}

impl Clock {
    /// A clock whose grid starts now. It runs until the first reconcile
    /// says whether it has work.
    pub(super) fn start(period: Duration) -> Self {
        let start = tokio::time::Instant::now();
        let mut tick = tokio::time::interval_at(start, period);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        Self {
            tick,
            start,
            period,
            on: true,
            settled: start,
        }
    }

    /// Whole periods from the start of the grid to `at`.
    fn periods(&self, at: tokio::time::Instant) -> u64 {
        let periods = at.saturating_duration_since(self.start).as_nanos() / self.period.as_nanos();
        u64::try_from(periods).unwrap_or(u64::MAX)
    }

    /// The grid point `periods` whole periods after the start.
    fn point(&self, periods: u64) -> Option<tokio::time::Instant> {
        let nanos = u128::from(periods) * self.period.as_nanos();
        let nanos = u64::try_from(nanos).ok()?;
        self.start.checked_add(Duration::from_nanos(nanos))
    }

    /// Turns the clock on or off at `now`; returns whether it was off and
    /// is now on.
    pub(super) fn set(&mut self, on: bool, now: tokio::time::Instant) -> bool {
        let resumed = on && !self.on;
        if resumed {
            let periods = self.periods(now);
            let deadline = self
                .point(periods)
                .filter(|latest| *latest > self.settled)
                .or_else(|| self.point(periods.saturating_add(1)))
                .unwrap_or(now);
            self.tick.reset_at(deadline);
        }
        self.on = on;
        resumed
    }
}

/// A meters clock (`meter.frame` and `meter.scope`, or `meter.selected`)
/// and its `seq`, the elapsed-tick index.
#[derive(Debug)]
pub(super) struct MetersClock {
    pub(super) clock: Clock,
    seq: u64,
    ticked: bool,
    /// The last reconcile found work for the clock ([`Pass::frames`]).
    wanted: bool,
}

impl MetersClock {
    pub(super) fn start() -> Self {
        Self::start_with(FRAME_PERIOD)
    }

    fn start_with(period: Duration) -> Self {
        Self {
            clock: Clock::start(period),
            seq: 0,
            ticked: false,
            wanted: true,
        }
    }

    /// A tick at `now`: `seq` becomes the elapsed-tick index.
    pub(super) fn tick(&mut self, now: tokio::time::Instant) -> u64 {
        self.seq = elapsed_tick(
            self.clock.start,
            self.clock.period,
            now,
            self.ticked.then_some(self.seq),
        );
        self.ticked = true;
        self.seq
    }

    /// The `seq` of a frame sent between ticks: the last tick's. While the
    /// clock is off, that is the tick a clock that never stops took last,
    /// at the latest grid point up to `settled`.
    pub(super) fn seq_now(&self) -> u64 {
        if self.clock.on {
            self.seq
        } else {
            self.seq.max(self.clock.periods(self.clock.settled))
        }
    }

    /// After a reconcile that ended at `now`: the clock runs while it has
    /// work, and while scope cursors remain, so that the tick that clears
    /// them still runs. Turned on, it takes up the `seq` of the ticks it
    /// skipped.
    pub(super) fn reconciled(&mut self, wanted: bool, cursors: bool, now: tokio::time::Instant) {
        self.wanted = wanted;
        let seq = self.seq_now();
        if self.clock.set(wanted || cursors, now) {
            self.seq = seq;
            self.ticked = true;
        }
    }

    /// After a tick: the clock stops once it has no work and the tick has
    /// cleared the scope cursors.
    pub(super) fn after_tick(&mut self, cursors: bool) {
        if !self.wanted && !cursors {
            self.clock.on = false;
        }
    }
}

/// The meter clocks, in the meter task's `select!` order.
#[derive(Debug)]
pub(super) struct Clocks {
    pub(super) levels: Clock,
    pub(super) meters: MetersClock,
    pub(super) selected: MetersClock,
}

impl Clocks {
    /// Starts the levels grid, then the meters grid, then the selected
    /// grid, when the task starts.
    pub(super) fn start() -> Self {
        let levels = Clock::start(LEVELS_PERIOD);
        let meters = MetersClock::start();
        Self {
            levels,
            meters,
            selected: MetersClock::start_with(SELECTED_PERIOD),
        }
    }

    /// Notes up to when each clock could take a due tick, given the poll
    /// that produced `event` at `now`. After a wait every branch was
    /// pending until the first event above the clocks became ready
    /// (`became_ready`: the earliest stamp of a sender, or a tick's
    /// deadline), so both clocks settle at that instant, or at `now` if it
    /// is later. Each clock also settles at its own tick and at the tick of
    /// any clock below it.
    pub(super) fn polled(
        &mut self,
        event: &Event,
        waited: bool,
        became_ready: Option<tokio::time::Instant>,
        now: tokio::time::Instant,
    ) {
        if waited {
            let woke = became_ready.map_or(now, |ready| ready.min(now));
            self.levels.settled = woke;
            self.meters.clock.settled = woke;
            self.selected.clock.settled = woke;
        }
        if matches!(
            event,
            Event::Levels(_) | Event::Frame(_) | Event::SelectedTick(_)
        ) {
            self.levels.settled = now;
        }
        if matches!(event, Event::Frame(_) | Event::SelectedTick(_)) {
            self.meters.clock.settled = now;
        }
        if matches!(event, Event::SelectedTick(_)) {
            self.selected.clock.settled = now;
        }
    }

    /// Applies a reconcile that ended at `now`; `cursors` is whether scope
    /// cursors remain.
    pub(super) fn reconciled(&mut self, pass: &Pass, cursors: bool, now: tokio::time::Instant) {
        self.levels.set(pass.levels, now);
        self.meters.reconciled(pass.frames, cursors, now);
        self.selected.reconciled(pass.selected, false, now);
    }
}

/// The meters clock's `seq` at `now`: the elapsed-tick index,
/// whole periods since the clock started, so ticks skipped while the task
/// stalled show as a jump. It
/// always moves on from the previous tick's `seq`, if any.
fn elapsed_tick(
    start: tokio::time::Instant,
    period: Duration,
    now: tokio::time::Instant,
    previous: Option<u64>,
) -> u64 {
    let elapsed = now.saturating_duration_since(start).as_nanos() / period.as_nanos();
    u64::try_from(elapsed)
        .unwrap_or(u64::MAX)
        .max(previous.map_or(0, |previous| previous.saturating_add(1)))
}

/// A stream failure is visible through the plane's watch book but emits no
/// engine mutation. The active meters clock therefore arms the backed-off
/// graph-recovery cadence without performing a watch itself.
pub(super) fn arm_failed_recovery(retry: &mut GraphRetry, plane: Option<&dyn MeterPlane>) {
    let Some(plane) = plane else {
        return;
    };
    let now = tokio::time::Instant::now();
    for key in plane.failed() {
        retry
            .failed
            .entry(key)
            .or_insert_with(|| GraphRetry::failed_waiting(now, 1));
    }
}

#[cfg(test)]
mod impl_tests;
