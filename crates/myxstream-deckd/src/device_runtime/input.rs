//! Gesture tracking, swipe classification, and display idle policy.

use super::{BTreeSet, Duration, InputEvent, TouchKind};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum SlotKind {
    Key,
    Dial,
    /// The Neo Infobar: display only, it never takes input.
    Infobar,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum GestureEvent {
    KeyDown,
    KeyUp,
    DialDown,
    DialUp,
    DialRotate { ticks: i16, pressed: bool },
    TouchTap { x: u16, y: u16 },
    TouchLong { x: u16, y: u16 },
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Slot {
    kind: SlotKind,
    index: u8,
}

/// Raw edge recogniser. Double/hold and push-after-turn policy belongs to
/// each provider.
#[derive(Debug, Default)]
pub(crate) struct GestureTracker {
    pressed: BTreeSet<Slot>,
}

impl GestureTracker {
    pub(crate) fn input(&mut self, event: InputEvent, now: Duration) -> Vec<GestureEvent> {
        let _ = now;
        let mut output = Vec::new();
        match event {
            InputEvent::Key { index, pressed } => {
                let slot = Slot {
                    kind: SlotKind::Key,
                    index,
                };
                if pressed {
                    if self.pressed.contains(&slot) {
                        return output;
                    }
                    self.pressed.insert(slot);
                    output.push(GestureEvent::KeyDown);
                } else if self.pressed.remove(&slot) {
                    output.push(GestureEvent::KeyUp);
                }
            }
            InputEvent::DialPush { index, pressed } => {
                let slot = Slot {
                    kind: SlotKind::Dial,
                    index,
                };
                if pressed {
                    if self.pressed.insert(slot) {
                        output.push(GestureEvent::DialDown);
                    }
                } else if self.pressed.remove(&slot) {
                    output.push(GestureEvent::DialUp);
                }
            }
            InputEvent::DialRotate { index, ticks } => {
                output.push(GestureEvent::DialRotate {
                    ticks: i16::from(ticks),
                    pressed: self.pressed.contains(&Slot {
                        kind: SlotKind::Dial,
                        index,
                    }),
                });
            }
            InputEvent::Touch { kind, x, y, .. } => match kind {
                TouchKind::Short => {
                    output.push(GestureEvent::TouchTap { x, y });
                }
                TouchKind::Long => output.push(GestureEvent::TouchLong { x, y }),
                _ => {}
            },
            _ => {}
        }
        output
    }

    #[must_use]
    pub(crate) fn any_pressed(&self) -> bool {
        !self.pressed.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Swipe {
    Next,
    Previous,
}

/// Conservative Stream Deck + page-swipe classifier.
#[must_use]
pub(crate) fn classify_page_swipe(
    kind: TouchKind,
    start: (u16, u16),
    end: Option<(u16, u16)>,
    strip_width: u16,
    enabled: bool,
) -> Option<Swipe> {
    if !enabled || kind != TouchKind::Drag || strip_width == 0 {
        return None;
    }
    let (end_x, end_y) = end?;
    let horizontal = i32::from(end_x) - i32::from(start.0);
    let vertical = i32::from(end_y) - i32::from(start.1);
    if horizontal.abs() * 100 < i32::from(strip_width) * 5 || horizontal.abs() < 2 * vertical.abs()
    {
        return None;
    }
    Some(if horizontal < 0 {
        Swipe::Next
    } else {
        Swipe::Previous
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DisplayMode {
    Awake,
    Screensaver,
    Sleeping,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct PhysicalActivity {
    pub(super) consumed: bool,
    pub(super) woke: bool,
}

/// Pure display state used by the runtime actor's idle/lock/wake timers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DisplayPolicy {
    mode: DisplayMode,
    pub(super) lock_slept: bool,
    /// A soft-sleep wake keeps the panel dark until the resumed live-page
    /// render has submitted every surface.
    wake_pending: bool,
}

/// Absolute idle deadlines for one device. The actor recreates this value
/// after every physical event or settings change, avoiding detached timer
/// tasks that can outlive a connection generation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct IdleSchedule {
    screensaver_at: Option<Duration>,
    sleep_at: Option<Duration>,
}

impl IdleSchedule {
    #[must_use]
    pub(crate) fn new(now: Duration, sleep_minutes: u8, screensaver: Option<u8>) -> Self {
        let after = |minutes: u8| {
            (minutes != 0).then(|| now + Duration::from_secs(u64::from(minutes) * 60))
        };
        Self {
            screensaver_at: screensaver.and_then(after),
            sleep_at: after(sleep_minutes),
        }
    }

    /// Apply at most the state implied by `now`; sleep wins if a delayed
    /// actor observes both deadlines together.
    pub(crate) fn apply(self, now: Duration, display: &mut DisplayPolicy) {
        if self.sleep_at.is_some_and(|deadline| now >= deadline) {
            display.sleep(false);
        } else if self.screensaver_at.is_some_and(|deadline| now >= deadline) {
            display.screensave();
        }
    }
}

impl DisplayPolicy {
    #[must_use]
    pub(crate) const fn new() -> Self {
        Self {
            mode: DisplayMode::Awake,
            lock_slept: false,
            wake_pending: false,
        }
    }

    pub(crate) fn screensave(&mut self) {
        if self.mode == DisplayMode::Awake {
            self.mode = DisplayMode::Screensaver;
            self.wake_pending = false;
        }
    }

    pub(crate) fn sleep(&mut self, desktop_lock: bool) {
        self.mode = DisplayMode::Sleeping;
        self.lock_slept = desktop_lock;
        self.wake_pending = false;
    }

    /// Returns whether the input is consumed only as wake input: the
    /// waking gesture is always consumed.
    pub(crate) fn physical_activity(&mut self) -> bool {
        let woke = self.mode != DisplayMode::Awake;
        if woke {
            self.wake_pending = self.mode == DisplayMode::Sleeping;
        }
        self.mode = DisplayMode::Awake;
        self.lock_slept = false;
        woke
    }

    pub(crate) fn desktop_unlocked(&mut self) {
        if self.lock_slept {
            self.mode = DisplayMode::Awake;
            self.lock_slept = false;
            self.wake_pending = true;
        }
    }

    #[must_use]
    pub(crate) const fn wake_pending(self) -> bool {
        self.wake_pending
    }

    pub(crate) fn wake_completed(&mut self) {
        self.wake_pending = false;
    }

    #[must_use]
    pub(crate) const fn mode(self) -> DisplayMode {
        self.mode
    }

    #[must_use]
    pub(super) const fn lock_slept(self) -> bool {
        self.lock_slept
    }
}

#[cfg(test)]
mod impl_tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::SystemWakeDetector;
