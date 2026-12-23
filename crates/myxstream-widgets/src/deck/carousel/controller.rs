//! The carousel's application-owned state: the reducer's state and the
//! component's clocks, including the hold dwell.
//!
//! Carousel state is application state: the app keeps one
//! [`Carousel`], forwards the carousel widget's events and its own page and
//! drag changes to it, ticks it on `window::frames()` while
//! [`Carousel::is_animating`] holds, and applies the [`CarouselEffect`]s it
//! returns: a navigation request goes to the live page-selection path
//! exactly once; the New page slot never leaves the carousel.
//!
//! Motion is the skin's ([`Motion`]): a move animates
//! `progress` to 1 over `carousel_move_ms` on the skin's easing; the edge
//! nudge goes 24 px out and back over `carousel_nudge_ms` each way on the
//! same curve; a hold target's accent frame fades in over
//! `carousel_hold_accent_ms`, linearly. The product skin's are 280, 160 and 120 ms on
//! `cubic-bezier(0.2, 0, 0, 1)`. Reduced motion settles moves
//! at once, skips the nudge and the fade, but never shortens the 500 ms
//! hold-to-page dwell, which is behaviour, not motion.

use std::time::Duration;

use iced::mouse::ScrollDelta;
use iced::time::Instant;
use myxstream_core::skin::Easing;

use super::model::{
    self, CarouselState, Direction, Outcome, PageSlot, RingSlot, Source, WheelAccumulator,
    WheelDecision,
};
use crate::theme::Motion;

/// `newPageSlotId`: visual-only, never sent to the host.
pub const NEW_PAGE_SLOT_ID: &str = "__myxstream_new_page__";
/// `nudgeDistance`: how far the edge nudge
/// travels, layout like the keystone.
pub const NUDGE_DISTANCE: f32 = 24.0;
/// The hold-to-page dwell (`dragHoldTimer.interval`).
pub const HOLD_DWELL_MS: u64 = 500;

/// `_withNewPageSlot`: the pages plus the trailing slot.
#[must_use]
pub fn with_new_page_slot(pages: &[PageSlot]) -> Vec<PageSlot> {
    let mut slots = Vec::with_capacity(pages.len() + 1);
    // clone: the slot list is the carousel's own copy of the page records.
    slots.extend(pages.iter().cloned());
    slots.push(PageSlot::new_page_slot(NEW_PAGE_SLOT_ID));
    slots
}

/// `easing` at time fraction `t` (0..1): linear, or a CSS
/// `cubic-bezier(x1, y1, x2, y2)` (a Bezier spline ending at `(1, 1)`).
#[must_use]
pub fn ease(easing: Easing, t: f64) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let Easing::CubicBezier(x1, y1, x2, y2) = easing else {
        return t;
    };
    let (x1, y1, x2, y2) = (token_f64(x1), token_f64(y1), token_f64(x2), token_f64(y2));
    let bezier = |p1: f64, p2: f64, s: f64| {
        let inverse = 1.0 - s;
        3.0 * inverse * inverse * s * p1 + 3.0 * inverse * s * s * p2 + s * s * s
    };
    // x(s) is monotonic on [0, 1]: bisect for the parameter, then read y.
    let (mut low, mut high) = (0.0_f64, 1.0_f64);
    for _ in 0..48 {
        let middle = f64::midpoint(low, high);
        if bezier(x1, x2, middle) < t {
            low = middle;
        } else {
            high = middle;
        }
    }
    bezier(y1, y2, f64::midpoint(low, high))
}

/// A skin token (`f32`) as the `f64` of the decimal it was written as:
/// tokens carry at most six decimals, so `0.2` reaches the curve and the
/// keystone as `0.2_f64`, not as the widened `0.2000000029…` of its `f32`.
#[must_use]
pub(crate) fn token_f64(value: f32) -> f64 {
    // Six decimals: round to millionths, then divide back.
    (f64::from(value) * 1e6).round() / 1e6
}

/// What the app must do after a carousel step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CarouselEffect {
    /// `navigationRequested(pageId, source)`: wire to the live page path.
    Navigate { page: String, source: Source },
    /// `pageSettled(pageId)`: announce [`announcement`] for it.
    Settled(String),
    /// A user request landed on the New page slot: focus it.
    FocusNewPageSlot,
    /// `edgeReached(direction)`: no page that way.
    EdgeReached(i8),
    /// Carries the message when navigation is rejected.
    NavigationRejected(String),
}

/// One wheel event's deltas: pixel travel (touchpads) and
/// angle units (120 per notch).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelDelta {
    pub pixel_x: f64,
    pub pixel_y: f64,
    pub angle_x: f64,
    pub angle_y: f64,
}

impl From<ScrollDelta> for WheelDelta {
    /// winit's line deltas are notches (angle units / 120); its pixel
    /// deltas are pixel travel. Both keep winit's sign: positive x scrolls
    /// the content right.
    fn from(delta: ScrollDelta) -> Self {
        match delta {
            ScrollDelta::Lines { x, y } => Self {
                angle_x: f64::from(x) * 120.0,
                angle_y: f64::from(y) * 120.0,
                ..Self::default()
            },
            ScrollDelta::Pixels { x, y } => Self {
                pixel_x: f64::from(x),
                pixel_y: f64::from(y),
                ..Self::default()
            },
        }
    }
}

impl WheelDelta {
    /// The reducer's decision for this event from `prior` (pure).
    #[must_use]
    pub fn decide(self, prior: WheelAccumulator) -> WheelDecision {
        model::accumulate_wheel(
            prior,
            self.pixel_x,
            self.pixel_y,
            self.angle_x,
            self.angle_y,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Flight {
    started: Instant,
    from: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Nudge {
    started: Instant,
    from: f32,
    to: f32,
}

#[derive(Clone, Debug, PartialEq)]
struct Fade {
    page: String,
    started: Instant,
    from: f32,
    rising: bool,
}

/// The carousel model the app owns.
#[derive(Clone, Debug, PartialEq)]
pub struct Carousel {
    state: CarouselState,
    confirmed: String,
    wheel: WheelAccumulator,
    /// The skin's carousel durations and easing, under the app's
    /// reduced-motion preference.
    motion: Motion,
    flight: Option<Flight>,
    nudge: Option<Nudge>,
    hold: Option<Fade>,
    released: Option<Fade>,
    pinned: String,
    dwell: Option<(String, Instant)>,
}

impl Carousel {
    /// `Component.onCompleted`: settled on `current` if it is
    /// a real page, else the first one, animating with the skin's `motion`
    /// ([`Skin::motion`](crate::theme::Skin::motion), which carries the
    /// app's reduced-motion preference).
    #[must_use]
    pub fn new(slots: &[PageSlot], current: &str, motion: Motion) -> Self {
        let state = model::create(slots, current, Source::Initial);
        Self {
            // clone: the confirmed page is kept apart from the live state.
            confirmed: state.settled.clone(),
            state,
            wheel: WheelAccumulator::default(),
            motion,
            flight: None,
            nudge: None,
            hold: None,
            released: None,
            pinned: String::new(),
            dwell: None,
        }
    }

    #[must_use]
    pub const fn state(&self) -> &CarouselState {
        &self.state
    }

    /// The wheel accumulator the widget decides capture with.
    #[must_use]
    pub const fn wheel(&self) -> WheelAccumulator {
        self.wheel
    }

    #[must_use]
    pub fn is_moving(&self) -> bool {
        self.state.is_moving()
    }

    /// `newPageCurrent`.
    #[must_use]
    pub fn new_page_current(&self) -> bool {
        !self.is_moving() && self.state.settled == NEW_PAGE_SLOT_ID
    }

    /// The pager follows the destination as soon as a move begins.
    #[must_use]
    pub fn pager_page(&self) -> &str {
        if self.is_moving() {
            &self.state.to
        } else {
            &self.state.settled
        }
    }

    #[must_use]
    pub const fn reduced_motion(&self) -> bool {
        self.motion.reduced
    }

    /// The motion the carousel animates with.
    #[must_use]
    pub const fn motion(&self) -> Motion {
        self.motion
    }

    /// The effective durations: the skin's, zero under reduced motion.
    const fn move_ms(&self) -> u64 {
        self.motion.duration(self.motion.carousel_move_ms)
    }

    const fn nudge_ms(&self) -> u64 {
        self.motion.duration(self.motion.carousel_nudge_ms)
    }

    const fn hold_accent_ms(&self) -> u64 {
        self.motion.duration(self.motion.carousel_hold_accent_ms)
    }

    /// `pinnedPageId`: the page whose face owns an in-flight control drag.
    #[must_use]
    pub fn pinned(&self) -> &str {
        &self.pinned
    }

    /// `onEffectiveReducedMotionChanged`: turning it on settles
    /// a flight at once.
    pub fn set_reduced_motion(
        &mut self,
        reduced: bool,
        slots: &[PageSlot],
        now: Instant,
    ) -> Vec<CarouselEffect> {
        let changed = reduced != self.motion.reduced;
        self.motion = self.motion.with_reduced(reduced);
        if changed && reduced && self.is_moving() {
            return self.apply(model::settle_for_resize(&self.state, slots), slots, now);
        }
        Vec::new()
    }

    /// `_apply`.
    fn apply(&mut self, outcome: Outcome, slots: &[PageSlot], now: Instant) -> Vec<CarouselEffect> {
        let mut effects = Vec::new();
        // An outcome that changed nothing, such as the host's page
        // reaching the flight's destination, leaves a running flight's
        // clock alone.
        let restart = outcome.changed || self.flight.is_none();
        self.state = outcome.state;
        if let Some(page) = outcome.navigate.filter(|page| page != NEW_PAGE_SLOT_ID) {
            effects.push(CarouselEffect::Navigate {
                page,
                source: self.state.source,
            });
        }
        if let Some(page) = outcome.announced {
            let slot = page == NEW_PAGE_SLOT_ID;
            effects.push(CarouselEffect::Settled(page));
            if slot && self.state.source.is_user() {
                effects.push(CarouselEffect::FocusNewPageSlot);
            }
        }
        if !self.is_moving() {
            self.flight = None;
        } else if restart {
            effects.extend(self.start_flight(slots, now));
        }
        effects
    }

    /// `_startAnimation`: from the current progress to 1.
    fn start_flight(&mut self, slots: &[PageSlot], now: Instant) -> Vec<CarouselEffect> {
        if self.motion.reduced {
            self.state.progress = 1.0;
            return self.finish(slots, now);
        }
        self.flight = Some(Flight {
            started: now,
            from: self.state.progress,
        });
        Vec::new()
    }

    /// `_finishTransition`.
    fn finish(&mut self, slots: &[PageSlot], now: Instant) -> Vec<CarouselEffect> {
        self.flight = None;
        let completed = model::complete(&self.state, slots);
        self.apply(completed, slots, now)
    }

    /// `requestPage`.
    pub fn request_page(
        &mut self,
        slots: &[PageSlot],
        page: &str,
        source: Source,
        now: Instant,
    ) -> Vec<CarouselEffect> {
        self.request_toward(slots, page, source, Direction::Still, now)
    }

    fn request_toward(
        &mut self,
        slots: &[PageSlot],
        page: &str,
        source: Source,
        forced: Direction,
        now: Instant,
    ) -> Vec<CarouselEffect> {
        let outcome = model::request(
            &self.state,
            slots,
            page,
            source,
            self.motion.reduced,
            forced,
        );
        self.apply(outcome, slots, now)
    }

    /// Request the adjacent physical ring slot, wrapping through New page.
    pub fn request_adjacent(
        &mut self,
        slots: &[PageSlot],
        delta: i32,
        source: Source,
        now: Instant,
    ) -> Vec<CarouselEffect> {
        let step = if delta < 0 { -1 } else { 1 };
        model::adjacent_page_id(&self.state, slots, step).map_or_else(Vec::new, |target| {
            self.request_toward(
                slots,
                &target,
                source,
                if step < 0 {
                    Direction::Previous
                } else {
                    Direction::Next
                },
                now,
            )
        })
    }

    /// `nudge`: 24 px toward the far side and back; nothing
    /// moves under reduced motion, but the edge is still reported.
    pub fn nudge(&mut self, direction: i8, now: Instant) -> Vec<CarouselEffect> {
        let effects = vec![CarouselEffect::EdgeReached(direction)];
        if self.motion.reduced {
            return effects;
        }
        self.nudge = Some(Nudge {
            started: now,
            from: self.edge_nudge(now),
            to: if direction < 0 {
                NUDGE_DISTANCE
            } else {
                -NUDGE_DISTANCE
            },
        });
        effects
    }

    /// `acceptAuthoritative`.
    pub fn accept_authoritative(
        &mut self,
        slots: &[PageSlot],
        page: &str,
        source: Source,
        scope_changed: bool,
        force_external: bool,
        now: Instant,
    ) -> Vec<CarouselEffect> {
        if model::contains(slots, page) {
            page.clone_into(&mut self.confirmed);
        }
        let outcome = model::authoritative(
            &self.state,
            slots,
            page,
            source,
            self.motion.reduced,
            scope_changed,
            force_external,
        );
        self.apply(outcome, slots, now)
    }

    /// `onCurrentPageIdChanged`: the host's page changed.
    pub fn current_changed(
        &mut self,
        slots: &[PageSlot],
        current: &str,
        now: Instant,
    ) -> Vec<CarouselEffect> {
        self.accept_authoritative(slots, current, Source::External, false, false, now)
    }

    /// `onPagesChanged`.
    pub fn pages_changed(
        &mut self,
        slots: &[PageSlot],
        current: &str,
        now: Instant,
    ) -> Vec<CarouselEffect> {
        let outcome = model::reconcile(&self.state, slots, current, Source::Pages);
        self.apply(outcome, slots, now)
    }

    /// `onScopeKeyChanged`: a profile or device switch snaps.
    pub fn scope_changed(
        &mut self,
        slots: &[PageSlot],
        current: &str,
        now: Instant,
    ) -> Vec<CarouselEffect> {
        self.accept_authoritative(slots, current, Source::Scope, true, true, now)
    }

    /// Settle on `page` if supplied, or fall back to the last confirmed page.
    pub fn reject_navigation(
        &mut self,
        slots: &[PageSlot],
        page: Option<&str>,
        message: &str,
        now: Instant,
    ) -> Vec<CarouselEffect> {
        let fallback = page
            .filter(|page| !page.is_empty())
            .unwrap_or(&self.confirmed)
            .to_owned();
        let outcome = model::reject(&self.state, slots, &fallback, Source::Error);
        let mut effects = self.apply(outcome, slots, now);
        let message = if message.is_empty() {
            "Page navigation failed"
        } else {
            message
        };
        effects.push(CarouselEffect::NavigationRejected(message.to_owned()));
        effects
    }

    /// `settleBeforeResize`: a resize cuts a flight to its end.
    /// The app calls it when the carousel's size changes.
    pub fn settle_before_resize(
        &mut self,
        slots: &[PageSlot],
        now: Instant,
    ) -> Vec<CarouselEffect> {
        if !self.is_moving() {
            return Vec::new();
        }
        let outcome = model::settle_for_resize(&self.state, slots);
        self.apply(outcome, slots, now)
    }

    /// `handleWheel`: accumulates and pages; returns whether
    /// the carousel took the event (the widget already decided capture
    /// with the same pure rule) and the effects.
    pub fn handle_wheel(
        &mut self,
        slots: &[PageSlot],
        delta: WheelDelta,
        now: Instant,
    ) -> (bool, Vec<CarouselEffect>) {
        let decision = delta.decide(self.wheel);
        self.wheel = decision.accumulator;
        let effects = if decision.direction == 0 {
            Vec::new()
        } else {
            self.request_adjacent(slots, i32::from(decision.direction), Source::Wheel, now)
        };
        (decision.accepted, effects)
    }

    /// Advances the clocks to `now`: the flight's eased progress, landing
    /// it at 280 ms, and expiring a finished nudge or fade.
    pub fn tick(&mut self, slots: &[PageSlot], now: Instant) -> Vec<CarouselEffect> {
        if let Some(nudge) = self.nudge
            && elapsed_ms(nudge.started, now) >= 2 * self.nudge_ms()
        {
            self.nudge = None;
        }
        if self
            .released
            .as_ref()
            .is_some_and(|fade| elapsed_ms(fade.started, now) >= self.hold_accent_ms())
        {
            self.released = None;
        }
        let Some(flight) = self.flight else {
            return Vec::new();
        };
        let elapsed = elapsed_ms(flight.started, now);
        let duration = self.move_ms();
        if elapsed >= duration {
            self.state.progress = 1.0;
            return self.finish(slots, now);
        }
        #[expect(clippy::cast_precision_loss, reason = "milliseconds below the move")]
        let t = elapsed as f64 / duration as f64;
        let eased = ease(self.motion.easing, t);
        self.state = model::with_progress(&self.state, flight.from + (1.0 - flight.from) * eased);
        Vec::new()
    }

    /// Whether frames are needed: a flight, a nudge or a fade is running.
    #[must_use]
    pub fn is_animating(&self, now: Instant) -> bool {
        self.flight.is_some()
            || self
                .nudge
                .is_some_and(|nudge| elapsed_ms(nudge.started, now) < 2 * self.nudge_ms())
            || [&self.hold, &self.released]
                .into_iter()
                .flatten()
                .any(|fade| elapsed_ms(fade.started, now) < self.hold_accent_ms())
    }

    /// `edgeNudge` at `now`.
    #[must_use]
    pub fn edge_nudge(&self, now: Instant) -> f32 {
        let Some(nudge) = self.nudge else {
            return 0.0;
        };
        let elapsed = elapsed_ms(nudge.started, now);
        let (duration, easing) = (self.nudge_ms(), self.motion.easing);
        #[expect(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            reason = "small eased offsets"
        )]
        let value = if elapsed < duration {
            let t = ease(easing, elapsed as f64 / duration as f64) as f32;
            nudge.from + (nudge.to - nudge.from) * t
        } else if elapsed < 2 * duration {
            let t = ease(easing, (elapsed - duration) as f64 / duration as f64) as f32;
            nudge.to * (1.0 - t)
        } else {
            0.0
        };
        value
    }

    /// `holdPageId`: the neighbour a drag holds over wears the accent frame.
    pub fn set_hold(&mut self, page: Option<&str>, now: Instant) {
        let page = page.unwrap_or_default();
        if self.hold.as_ref().map_or("", |fade| fade.page.as_str()) == page {
            return;
        }
        if let Some(previous) = self.hold.take() {
            let amount = self.fade_amount(&previous, now);
            self.released = Some(Fade {
                started: now,
                from: amount,
                rising: false,
                ..previous
            });
        }
        if !page.is_empty() {
            self.hold = Some(Fade {
                page: page.to_owned(),
                started: now,
                from: 0.0,
                rising: true,
            });
        }
    }

    /// `holdPageId` now.
    #[must_use]
    pub fn hold_page(&self) -> Option<&str> {
        self.hold.as_ref().map(|fade| fade.page.as_str())
    }

    fn fade_amount(&self, fade: &Fade, now: Instant) -> f32 {
        if self.motion.reduced {
            return if fade.rising { 1.0 } else { 0.0 };
        }
        let duration = self.hold_accent_ms();
        if duration == 0 {
            return if fade.rising { 1.0 } else { 0.0 };
        }
        #[expect(clippy::cast_precision_loss, reason = "milliseconds below the fade")]
        let t = (elapsed_ms(fade.started, now) as f32 / duration as f32).min(1.0);
        if fade.rising {
            fade.from + (1.0 - fade.from) * t
        } else {
            fade.from * (1.0 - t)
        }
    }

    /// `accentAmount` of `page`'s frame, linear over 120 ms.
    #[must_use]
    pub fn hold_amount(&self, page: &str, now: Instant) -> f32 {
        [&self.hold, &self.released]
            .into_iter()
            .flatten()
            .find(|fade| fade.page == page)
            .map_or(0.0, |fade| self.fade_amount(fade, now))
    }

    /// `trackDragHover`: the page
    /// under a drag; a new page restarts the 500 ms dwell, none stops it.
    pub fn track_drag_hover(&mut self, page: Option<&str>, now: Instant) {
        let page = page.unwrap_or_default();
        if self
            .dwell
            .as_ref()
            .map_or("", |(current, _)| current.as_str())
            == page
        {
            return;
        }
        self.dwell = (!page.is_empty()).then(|| (page.to_owned(), now));
    }

    /// The page the drag hovers (`dragHoverPage`).
    #[must_use]
    pub fn hovered_page(&self) -> Option<&str> {
        self.dwell.as_ref().map(|(page, _)| page.as_str())
    }

    /// `dragHoldTimer.onTriggered` → `commitDragHold`: the hovered page once
    /// its 500 ms dwell has passed (not shortened by reduced motion); the
    /// hover is consumed. The app then requests the page with
    /// [`Source::DragHold`] while its drag continues.
    pub fn poll_hold(&mut self, now: Instant) -> Option<String> {
        let due = self
            .dwell
            .as_ref()
            .is_some_and(|(_, since)| elapsed_ms(*since, now) >= HOLD_DWELL_MS);
        if due {
            self.dwell.take().map(|(page, _)| page)
        } else {
            None
        }
    }

    /// When the pending dwell fires, for the app's timer.
    #[must_use]
    pub fn hold_due(&self) -> Option<Instant> {
        self.dwell
            .as_ref()
            .map(|(_, since)| *since + Duration::from_millis(HOLD_DWELL_MS))
    }

    /// The visual set (the nearest five repeated-sequence ring positions).
    #[must_use]
    pub fn visual_ring_slots<'a>(&self, slots: &'a [PageSlot]) -> Vec<RingSlot<'a>> {
        model::visual_ring_slots(&self.state, slots)
    }

    /// The continuous ring position, before modulo reduction.
    #[must_use]
    pub fn ring_position(&self, slots: &[PageSlot]) -> f64 {
        model::ring_position(&self.state, slots)
    }

    /// `currentIndex`: the settled slot's index.
    #[must_use]
    pub fn current_index(&self, slots: &[PageSlot]) -> Option<usize> {
        model::index_of(slots, &self.state.settled)
    }

    /// The pager's count line.
    #[must_use]
    pub fn count_text(&self, slots: &[PageSlot]) -> String {
        let page = self.pager_page();
        if page == NEW_PAGE_SLOT_ID {
            return "New page".to_owned();
        }
        let pages = slots.iter().filter(|slot| !slot.new_page).count();
        match model::index_of(slots, page) {
            Some(index) if index < pages => format!("Page {} of {pages}", index + 1),
            _ => "No pages".to_owned(),
        }
    }
}

/// `_pageAnnouncement`: "Page n of m, Name", "New page", or
/// "No page".
#[must_use]
pub fn announcement(slots: &[PageSlot], page: &str) -> String {
    if page == NEW_PAGE_SLOT_ID {
        return "New page".to_owned();
    }
    let pages: Vec<&PageSlot> = slots.iter().filter(|slot| !slot.new_page).collect();
    match pages.iter().position(|slot| slot.id == page) {
        Some(index) => {
            let name = pages
                .get(index)
                .map(|slot| slot.name.as_str())
                .filter(|name| !name.is_empty())
                .unwrap_or("Page");
            format!("Page {} of {}, {name}", index + 1, pages.len())
        }
        None => "No page".to_owned(),
    }
}

fn elapsed_ms(since: Instant, now: Instant) -> u64 {
    u64::try_from(now.saturating_duration_since(since).as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
#[path = "controller_tests.rs"]
mod tests;
