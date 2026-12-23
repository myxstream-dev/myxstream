//! The write path: pure state machines with time passed in, so tests control
//! the clock and the application owns the timers.
//!
//! - [`LevelFlush`]: the desk's 50 ms flush of the newest level, a different
//!   target flushing the previous one first.
//! - [`Coalescer`]: per target at most one write in flight, newest value
//!   wins, writes at least 50 ms apart, a failed write drops what queued
//!   behind it.
//! - [`EchoGuard`]: the fader shows the value asked for until the daemon
//!   echoes it; an echo from earlier in the gesture keeps it; anything else
//!   wins 250 ms after the desk's last write; 1500 ms backstop. The reply's entity reconciles
//!   like a notification.
//! - [`LiveEditQueue`]: deck live edits, one in flight per form key, each
//!   queued edit rebased on the previous reply's `head.catalogRevision`.

use std::collections::BTreeMap;
use std::time::Duration;

use myxstream_ipc::types::Revision;
use tokio::time::Instant;

/// The desk's level flush interval (*frozen*).
pub const LEVEL_FLUSH: Duration = Duration::from_millis(50);

/// The minimum spacing of two writes to one target, counted from the start
/// of the earlier one (*frozen*).
pub const WRITE_SPACING: Duration = Duration::from_millis(50);

/// After this long since the desk's last write, a level it did not ask for
/// is someone else's change and wins.
pub const ECHO_WINDOW: Duration = Duration::from_millis(250);

/// The backstop for a write whose echo never arrives.
pub const ECHO_GUARD: Duration = Duration::from_millis(1500);

/// How many asked-for values a gesture remembers.
pub const ASKED_HISTORY: usize = 64;

/// One write to send now.
#[derive(Clone, Debug, PartialEq)]
pub struct Dispatch<K, V> {
    /// The target.
    pub target: K,
    /// The value to write.
    pub value: V,
}

/// The desk's level flush: only the newest value for a target waits; a
/// single-shot 50 ms timer flushes it; a value for a different target
/// flushes the waiting one first, so nothing is lost.
#[derive(Debug)]
pub struct LevelFlush<K, V> {
    pending: Option<(K, V)>,
    deadline: Option<Instant>,
}

impl<K, V> Default for LevelFlush<K, V> {
    fn default() -> Self {
        Self {
            pending: None,
            deadline: None,
        }
    }
}

impl<K: PartialEq, V> LevelFlush<K, V> {
    /// A new level for `target` at `now`; returns the previous target's
    /// value when a different target flushes it.
    pub fn apply(&mut self, now: Instant, target: K, value: V) -> Option<Dispatch<K, V>> {
        let flushed = match &self.pending {
            Some((waiting, _)) if *waiting != target => self.flush(),
            _ => None,
        };
        self.pending = Some((target, value));
        if self.deadline.is_none() {
            self.deadline = now.checked_add(LEVEL_FLUSH);
        }
        flushed
    }

    /// The timer at `now`: the waiting value once 50 ms have passed.
    pub fn poll(&mut self, now: Instant) -> Option<Dispatch<K, V>> {
        match self.deadline {
            Some(deadline) if now >= deadline => self.flush(),
            _ => None,
        }
    }

    /// When the application's timer should next call [`LevelFlush::poll`].
    #[must_use]
    pub const fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// Stops the timer and takes the waiting value (`App.flushLevel`).
    pub fn flush(&mut self) -> Option<Dispatch<K, V>> {
        self.deadline = None;
        self.pending
            .take()
            .map(|(target, value)| Dispatch { target, value })
    }
}

#[derive(Debug)]
enum Phase {
    /// The write that started at `started` awaits its reply.
    InFlight { started: Instant, sent: u64 },
    /// The reply came; the target stays reserved until `started + 50 ms`.
    Cooling {
        started: Instant,
        sent: u64,
        failed: bool,
    },
}

#[derive(Debug)]
struct Target<V> {
    /// The newest value asked for, and how many values replaced the first.
    value: V,
    revision: u64,
    phase: Phase,
}

/// Per-target live writes: the first value for an
/// idle target is written at once; values arriving while it is in flight or
/// within 50 ms of its start replace one another; after both the reply and
/// the 50 ms window, the newest value is written if one came, else the
/// target is released. A failed write releases the target and drops the
/// value queued behind it.
#[derive(Debug)]
pub struct Coalescer<K, V> {
    targets: BTreeMap<K, Target<V>>,
}

impl<K, V> Default for Coalescer<K, V> {
    fn default() -> Self {
        Self {
            targets: BTreeMap::new(),
        }
    }
}

impl<K: Clone + Ord, V: Clone> Coalescer<K, V> {
    /// Number of targets with an in-flight, cooling, or queued write.
    #[cfg(feature = "instrument")]
    #[must_use]
    pub fn pending_len(&self) -> usize {
        self.targets.len()
    }

    /// A new value for `target` at `now`: the write to send now, if the
    /// target was idle.
    pub fn queue(&mut self, now: Instant, target: K, value: V) -> Option<Dispatch<K, V>> {
        if let Some(state) = self.targets.get_mut(&target) {
            state.value = value;
            state.revision = state.revision.wrapping_add(1);
            return None;
        }
        // clone: the state keeps the newest value; the dispatch sends it.
        let dispatch_value = value.clone();
        // clone: the map keeps the target; the dispatch names it.
        let key = target.clone();
        self.targets.insert(
            key,
            Target {
                value,
                revision: 0,
                phase: Phase::InFlight {
                    started: now,
                    sent: 0,
                },
            },
        );
        Some(Dispatch {
            target,
            value: dispatch_value,
        })
    }

    /// The reply of `target`'s write arrived at `now` (`ok: false` for an
    /// error or unavailability); returns the next write if it is due.
    pub fn complete(&mut self, now: Instant, target: &K, ok: bool) -> Option<Dispatch<K, V>> {
        let state = self.targets.get_mut(target)?;
        if let Phase::InFlight { started, sent } = state.phase {
            state.phase = Phase::Cooling {
                started,
                sent,
                failed: !ok,
            };
        }
        self.advance(now, target)
    }

    /// The timer at `now`: every write whose 50 ms window has ended.
    pub fn poll(&mut self, now: Instant) -> Vec<Dispatch<K, V>> {
        let due: Vec<K> = self
            .targets
            .iter()
            .filter(|(_, state)| matches!(state.phase, Phase::Cooling { started, .. } if spaced(started, now)))
            // clone: the keys are collected before the map is changed.
            .map(|(target, _)| target.clone())
            .collect();
        due.iter()
            .filter_map(|target| self.advance(now, target))
            .collect()
    }

    /// When the application's timer should next call [`Coalescer::poll`].
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.targets
            .values()
            .filter_map(|state| match state.phase {
                Phase::Cooling { started, .. } => started.checked_add(WRITE_SPACING),
                Phase::InFlight { .. } => None,
            })
            .min()
    }

    /// Whether `target` has a write in flight or cooling.
    #[must_use]
    pub fn is_busy(&self, target: &K) -> bool {
        self.targets.contains_key(target)
    }

    /// Drops every queued write (link closed).
    pub fn clear(&mut self) {
        self.targets.clear();
    }

    fn advance(&mut self, now: Instant, target: &K) -> Option<Dispatch<K, V>> {
        let state = self.targets.get_mut(target)?;
        let Phase::Cooling {
            started,
            sent,
            failed,
        } = state.phase
        else {
            return None;
        };
        if !spaced(started, now) {
            return None;
        }
        if failed || state.revision == sent {
            self.targets.remove(target);
            return None;
        }
        state.phase = Phase::InFlight {
            started: now,
            sent: state.revision,
        };
        Some(Dispatch {
            // clone: the dispatch names the target the map keeps.
            target: target.clone(),
            // clone: the state keeps the newest value for later replacements.
            value: state.value.clone(),
        })
    }
}

fn spaced(started: Instant, now: Instant) -> bool {
    now.saturating_duration_since(started) >= WRITE_SPACING
}

/// What a level observed in the model means for the desk's pending value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Echo {
    /// Nothing is pending for this target, or the model has no value: show
    /// the model.
    Idle,
    /// Our own write came back: the override is forgotten (show the model).
    OwnEcho,
    /// A value asked for earlier in this gesture, or a change within 250 ms
    /// of the last write: keep showing the pending value.
    KeepPending,
    /// Something else changed the level: follow it (the override is gone).
    External,
}

/// The desk's pending level. Levels are
/// percent 0…100, compared after rounding to a whole percent.
#[derive(Debug)]
pub struct EchoGuard<K> {
    key: Option<K>,
    value: f64,
    asked: Vec<i64>,
    at: Option<Instant>,
}

impl<K> Default for EchoGuard<K> {
    fn default() -> Self {
        Self {
            key: None,
            value: -1.0,
            asked: Vec::new(),
            at: None,
        }
    }
}

impl<K: PartialEq> EchoGuard<K> {
    /// The desk asks for `level` on `key` at `now` (`requestLevel`); `base`
    /// is the model's level when this starts a new run (a snapshot taken
    /// before the first write still carries it). Returns the clamped level.
    pub fn request(&mut self, now: Instant, key: K, level: f64, base: Option<f64>) -> f64 {
        let next = level.clamp(0.0, 100.0);
        if self.key.as_ref() != Some(&key) {
            self.asked = base.map(round_ties_up).into_iter().collect();
        }
        self.asked.push(round_ties_up(next));
        if self.asked.len() > ASKED_HISTORY {
            let excess = self.asked.len() - ASKED_HISTORY;
            self.asked.drain(..excess);
        }
        self.key = Some(key);
        self.value = next;
        self.at = Some(now);
        next
    }

    /// What the fader shows for `key`: the pending level, or `None` for
    /// "the model's" (`resolveLevel`).
    #[must_use]
    pub fn resolve(&self, key: &K) -> Option<f64> {
        (self.key.as_ref() == Some(key) && self.value >= 0.0).then_some(self.value)
    }

    /// The model changed; `current` is its level for the pending key
    /// (`reconcilePendingLevel`).
    pub fn reconcile(&mut self, now: Instant, current: Option<f64>) -> Echo {
        if self.key.is_none() {
            return Echo::Idle;
        }
        let Some(level) = current else {
            return Echo::Idle;
        };
        if round_ties_up(level) == round_ties_up(self.value) {
            self.forget();
            Echo::OwnEcho
        } else if self.asked.contains(&round_ties_up(level)) {
            Echo::KeepPending
        } else if self
            .at
            .is_none_or(|at| now.saturating_duration_since(at) > ECHO_WINDOW)
        {
            self.forget();
            Echo::External
        } else {
            Echo::KeepPending
        }
    }

    /// The 1500 ms backstop at `now` (`pendingLevelGuard`); `true` when it
    /// fired and the override is gone.
    pub fn expire(&mut self, now: Instant) -> bool {
        let due = self
            .at
            .is_some_and(|at| now.saturating_duration_since(at) >= ECHO_GUARD);
        if due {
            self.forget();
        }
        due
    }

    /// When the backstop fires.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.at.and_then(|at| at.checked_add(ECHO_GUARD))
    }

    /// The pending key.
    #[must_use]
    pub const fn key(&self) -> Option<&K> {
        self.key.as_ref()
    }

    /// `forgetPendingLevel`.
    pub fn forget(&mut self) {
        self.key = None;
        self.value = -1.0;
        self.asked.clear();
        self.at = None;
    }
}

/// Round to the nearest integer, with ties towards positive infinity.
#[must_use]
pub fn round_ties_up(value: f64) -> i64 {
    // The levels are 0…100, so the conversion cannot overflow; a NaN level
    // (none reaches here) would map to 0.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "levels are 0…100 percent; `as` saturates and maps NaN to 0"
    )]
    let rounded = (value + 0.5).floor() as i64;
    rounded
}

/// One live edit to send now: `expected_revision` is the catalogue revision
/// it is rebased on (`expectedRevision`).
#[derive(Clone, Debug, PartialEq)]
pub struct LiveEdit<K, P> {
    /// The form key.
    pub key: K,
    /// The edit.
    pub params: P,
    /// The `expectedRevision` to send.
    pub expected_revision: Revision,
}

/// The edit waiting behind the one in flight for a form key.
#[derive(Debug)]
struct Runner<P> {
    pending: Option<(P, Revision)>,
}

/// Deck live edits: one edit in flight per form key; while it runs, newer edits for that key
/// replace one another; each one sent after a reply carries that reply's
/// `head.catalogRevision`, not the stale revision captured while the user
/// was typing. A failed edit ends the run and drops what queued behind it.
#[derive(Debug)]
pub struct LiveEditQueue<K, P> {
    runners: BTreeMap<K, Runner<P>>,
}

impl<K, P> Default for LiveEditQueue<K, P> {
    fn default() -> Self {
        Self {
            runners: BTreeMap::new(),
        }
    }
}

impl<K: Clone + Ord, P> LiveEditQueue<K, P> {
    /// Number of forms with an edit in flight or queued behind one.
    #[cfg(feature = "instrument")]
    #[must_use]
    pub fn pending_len(&self) -> usize {
        self.runners.len()
    }

    /// An edit for form `key` captured against catalogue `revision`: sent now
    /// when the form is idle (with that revision), else it waits.
    pub fn queue(&mut self, key: K, params: P, revision: Revision) -> Option<LiveEdit<K, P>> {
        if let Some(runner) = self.runners.get_mut(&key) {
            runner.pending = Some((params, revision));
            return None;
        }
        // clone: the map keeps the form key; the dispatch names it.
        self.runners.insert(key.clone(), Runner { pending: None });
        Some(LiveEdit {
            key,
            params,
            expected_revision: revision,
        })
    }

    /// The reply of `key`'s edit: `Some(head.catalogRevision)`, or `None`
    /// for an error. Returns the waiting edit, rebased, if any.
    pub fn complete(&mut self, key: &K, reply: Option<Revision>) -> Option<LiveEdit<K, P>> {
        let Some(revision) = reply else {
            self.runners.remove(key);
            return None;
        };
        let runner = self.runners.get_mut(key)?;
        if let Some((params, _)) = runner.pending.take() {
            Some(LiveEdit {
                // clone: the dispatch names the form key the map keeps.
                key: key.clone(),
                params,
                expected_revision: revision,
            })
        } else {
            self.runners.remove(key);
            None
        }
    }

    /// Dispatches a correction using the revision it was authored against.
    /// A refused preflight cannot advance that revision.
    pub(crate) fn complete_refused(&mut self, key: &K) -> Option<LiveEdit<K, P>> {
        let revision = self
            .runners
            .get(key)?
            .pending
            .as_ref()
            .map(|(_, revision)| *revision);
        self.complete(key, revision)
    }

    /// Whether the edit waiting behind a dispatched one matches.
    pub(crate) fn waiting(&self, key: &K, matches: impl FnOnce(&P) -> bool) -> bool {
        self.runners
            .get(key)
            .and_then(|runner| runner.pending.as_ref())
            .is_some_and(|(params, _)| matches(params))
    }

    /// Whether a matching form has a dispatched edit.
    pub(crate) fn any_pending(&self, matches: impl FnMut(&K) -> bool) -> bool {
        self.runners.keys().any(matches)
    }

    /// Whether form `key` has an edit in flight.
    #[must_use]
    pub fn is_busy(&self, key: &K) -> bool {
        self.runners.contains_key(key)
    }

    /// Drops every run (link closed).
    pub fn clear(&mut self) {
        self.runners.clear();
    }
}
