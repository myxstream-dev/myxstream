//! Live dial-level admission and cadence gating.

use super::{AtomicBool, BTreeMap, Duration, Future, LEVEL_PERIOD, LEVEL_STEPS, Ordering};

#[derive(Debug, Default)]
pub(super) struct DeviceLevels {
    last_sent: Option<Duration>,
    /// The quantised level each dial's face shows.
    values: BTreeMap<u8, u8>,
    /// The latest quantised level each dial waits to show.
    pub(super) pending: BTreeMap<u8, u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LevelAdmission {
    /// The dials written now, each with its quantised level.
    Ready(Vec<(u8, u8)>),
    Deferred,
    Unchanged,
}

/// Gates one of the runtime actor's tickers (`awake`: whether it was polled
/// on the previous pass) and returns whether to poll it now. Woken, its next
/// tick is the first point of its grid after `after`; a point already past
/// fires at once, as a late tick does.
pub(super) fn gate_ticker(
    interval: &mut tokio::time::Interval,
    awake: bool,
    wanted: bool,
    origin: tokio::time::Instant,
    after: tokio::time::Instant,
) -> bool {
    if wanted && !awake {
        interval.reset_at(crate::lifecycle::next_grid_point(
            origin,
            interval.period(),
            after,
        ));
    }
    wanted
}

/// A `select!` branch that never completes. Polled first under `biased`, it
/// records when the actor woke from a wait: the time of each poll after the
/// first, except the poll right after one that ended with the coop budget
/// spent (`note_budget`), which is tokio's forced yield, not a wake. A
/// `select!` whose branch was ready at once leaves it `None`.
pub(super) fn stamp_wake<'a>(
    woke: &'a mut Option<tokio::time::Instant>,
    budget_spent: &'a AtomicBool,
) -> impl Future<Output = ()> + 'a {
    let mut first = true;
    std::future::poll_fn(move |_| {
        if !first && !budget_spent.load(Ordering::Relaxed) {
            *woke = Some(tokio::time::Instant::now());
        }
        first = false;
        std::task::Poll::Pending
    })
}

/// A `select!` branch that never completes. Polled last, so only when no
/// branch was ready, it records whether that poll spent the task's coop
/// budget, after which tokio re-polls the task at once.
pub(super) fn note_budget(budget_spent: &AtomicBool) -> impl Future<Output = ()> + '_ {
    std::future::poll_fn(move |_| {
        budget_spent.store(
            !tokio::task::coop::has_budget_remaining(),
            Ordering::Relaxed,
        );
        std::task::Poll::Pending
    })
}

/// Stands in for a sleeping ticker's tick in the `select!`: ready once `due`
/// has passed, without arming a timer, so it never wakes the actor. Like the
/// interval's `Sleep`, it is ready only with coop budget left, and spends it.
pub(super) fn overdue(due: tokio::time::Instant) -> impl Future<Output = ()> {
    std::future::poll_fn(move |cx| {
        let coop = std::task::ready!(tokio::task::coop::poll_proceed(cx));
        if tokio::time::Instant::now() >= due {
            coop.made_progress();
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
}

/// How late a tick may be and still be on time: tokio's interval applies
/// its missed-tick behaviour only beyond this (`Interval::poll_tick`).
pub(super) const TICK_LATENESS: Duration = Duration::from_millis(5);

/// One of the runtime actor's face, wash and level tickers. It ticks where
/// a tokio interval polled on every pass would, but arms no timer while it
/// has nothing to do. Its deadline is always the first point of its grid
/// (`origin + k * period`) after `after`:
/// - awake, its interval ticks and `after` follows each tick;
/// - asleep, `overdue` takes the interval's place in the `select!`, so where
///   the interval would have ticked (no earlier branch was ready) `after`
///   moves on by the same rule, and a wait that passed the deadline moves
///   `after` to the wake, as the interval would have ticked during it.
///
/// Woken, it therefore ticks next exactly where that interval would have:
/// at once for a tick a busy pass left owed, otherwise on its grid.
///
/// The deadline is kept beside `after` and recomputed only when `after`
/// moves, so the actor's passes read it without dividing by the period.
#[derive(Debug)]
pub(super) struct GatedTicker {
    pub(super) interval: tokio::time::Interval,
    origin: tokio::time::Instant,
    after: tokio::time::Instant,
    /// `next_grid_point(origin, period, after)`.
    due: tokio::time::Instant,
    awake: bool,
}

impl GatedTicker {
    pub(super) fn new(
        origin: tokio::time::Instant,
        period: Duration,
        missed: tokio::time::MissedTickBehavior,
    ) -> Self {
        let mut interval = tokio::time::interval_at(origin, period);
        interval.set_missed_tick_behavior(missed);
        // Before the origin, so the first deadline is the origin itself.
        let after = origin.checked_sub(period).unwrap_or(origin);
        Self {
            interval,
            origin,
            after,
            due: crate::lifecycle::next_grid_point(origin, period, after),
            awake: true,
        }
    }

    /// The deadline of the next tick, awake or asleep.
    pub(super) fn due(&self) -> tokio::time::Instant {
        self.due
    }

    /// Moves `after`, and with it the deadline.
    fn set_after(&mut self, after: tokio::time::Instant) {
        self.after = after;
        self.due = crate::lifecycle::next_grid_point(self.origin, self.interval.period(), after);
    }

    /// Moves past a tick scheduled for `scheduled` that fired at `now`, by
    /// the interval's rule: Burst keeps the schedule, and Skip resumes after
    /// `now` once the tick is late.
    fn advance(&mut self, scheduled: tokio::time::Instant, now: tokio::time::Instant) {
        let late = now > scheduled + TICK_LATENESS;
        let skip = self.interval.missed_tick_behavior() == tokio::time::MissedTickBehavior::Skip;
        self.set_after(if late && skip { now } else { scheduled });
    }

    /// The awake interval ticked for `scheduled`. Its next deadline is set
    /// from the same reading of the clock as `after`.
    pub(super) fn ticked(&mut self, scheduled: tokio::time::Instant) {
        self.advance(scheduled, tokio::time::Instant::now());
        self.interval.reset_at(self.due());
    }

    /// `overdue` resolved: the asleep interval would have ticked here.
    pub(super) fn skipped(&mut self) {
        self.advance(self.due(), tokio::time::Instant::now());
    }

    /// The previous pass's `select!` waited until `woke`; asleep, the
    /// interval would have ticked on time through the wait.
    pub(super) fn waited(&mut self, woke: tokio::time::Instant) {
        if !self.awake && self.due <= woke {
            self.set_after(woke);
        }
    }

    /// Sleeps or wakes the ticker for this pass; returns whether it is awake.
    pub(super) fn gate(&mut self, wanted: bool) -> bool {
        self.awake = gate_ticker(
            &mut self.interval,
            self.awake,
            wanted,
            self.origin,
            self.after,
        );
        self.awake
    }
}

/// Dial-only live-level admission: face values are per dial, while one
/// device-wide 30 Hz window writes the latest pending value of every dial
/// on each tick.
#[derive(Debug, Default)]
pub(crate) struct LiveLevelGate {
    devices: BTreeMap<String, DeviceLevels>,
}

impl LiveLevelGate {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the finite value is clamped to 0…1 and rounded to the proven 0…24 range"
    )]
    /// Admit a dial's latest level. With `defer` (a render of the deck is in
    /// flight) the value only replaces the dial's pending one and
    /// nothing is flushed; the level ticker drains it once that render has
    /// completed.
    pub(crate) fn admit(
        &mut self,
        serial: &str,
        dial: u8,
        level: f32,
        now: Duration,
        defer: bool,
    ) -> LevelAdmission {
        let finite = if level.is_finite() { level } else { 0.0 };
        let quantised = (finite.clamp(0.0, 1.0) * f32::from(LEVEL_STEPS)).round() as u8;
        // Levels arrive many times a second per dial: only a device's first
        // one allocates its key.
        let device = match self.devices.get_mut(serial) {
            Some(device) => device,
            None => self.devices.entry(serial.to_owned()).or_default(),
        };
        if device.values.get(&dial) == Some(&quantised) {
            // The latest value is the one displayed: an older pending value
            // for this dial is obsolete and must not be drawn later.
            device.pending.remove(&dial);
            return LevelAdmission::Unchanged;
        }
        // Latest value per dial: a newer value replaces the pending one.
        device.pending.insert(dial, quantised);
        if defer {
            return LevelAdmission::Deferred;
        }
        let ready = Self::flush_device(device, now);
        if ready.is_empty() {
            LevelAdmission::Deferred
        } else {
            LevelAdmission::Ready(ready)
        }
    }

    /// When `serial`'s pending levels may be written: its last write plus
    /// one window, or at once when it has written none. `None` while it has
    /// nothing pending.
    pub(super) fn due(&self, serial: &str) -> Option<Duration> {
        self.devices
            .get(serial)
            .filter(|device| !device.pending.is_empty())
            .map(|device| {
                device
                    .last_sent
                    .map_or(Duration::ZERO, |last| last.saturating_add(LEVEL_PERIOD))
            })
    }

    pub(crate) fn poll(&mut self, serial: &str, now: Duration) -> Vec<(u8, u8)> {
        self.devices
            .get_mut(serial)
            .map(|device| Self::flush_device(device, now))
            .unwrap_or_default()
    }

    /// Writes every dial's pending level at once, in dial order, when the
    /// device's window is open; nothing while it is not.
    fn flush_device(device: &mut DeviceLevels, now: Duration) -> Vec<(u8, u8)> {
        if device.pending.is_empty()
            || device
                .last_sent
                .is_some_and(|last| now.saturating_sub(last) < LEVEL_PERIOD)
        {
            return Vec::new();
        }
        let written: Vec<(u8, u8)> = std::mem::take(&mut device.pending).into_iter().collect();
        device.values.extend(written.iter().copied());
        device.last_sent = Some(now);
        written
    }
}
