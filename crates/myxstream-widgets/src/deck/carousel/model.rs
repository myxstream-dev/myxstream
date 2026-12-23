//! The pure, stable-id page-carousel reducer.
//!
//! It owns no daemon revision and no optimistic counter: a request returns
//! the page the host must navigate to (`navigate`), once, and the host
//! dispatches it through the live authoring path. Every function is
//! a value-in, value-out function of the reducer step it names; the
//! empty string ("no page") is `""` in [`CarouselState`] and
//! `None` in an [`Outcome`].

/// Who asked for a settle or flight (the `source` strings).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Source {
    /// `"initial"`: the carousel's first state.
    #[default]
    Initial,
    /// `"pages"`: a page-list fallback.
    Pages,
    /// `"external"`: the host's own page changed (deck, another client).
    External,
    /// `"scope"`: the profile or device changed.
    Scope,
    /// `"target-removed"`: the flight's destination was deleted.
    TargetRemoved,
    /// `"resize"`: a resize cut the flight short.
    Resize,
    /// `"error"`: the host refused a navigation.
    Error,
    /// `"pointer"`: `requestPage`'s default.
    Pointer,
    Button,
    Chip,
    Keyboard,
    Neighbour,
    Wheel,
    Accessibility,
    /// `"drag-hold"`: hold-to-page during a drag.
    DragHold,
    /// `"hardware"`: a forced-direction request (`requestWrapped`).
    Hardware,
}

impl Source {
    /// The value of `source` in a semantic dump.
    #[must_use]
    pub const fn as_dump_label(self) -> &'static str {
        match self {
            Self::Initial => "initial",
            Self::Pages => "pages",
            Self::External => "external",
            Self::Scope => "scope",
            Self::TargetRemoved => "target-removed",
            Self::Resize => "resize",
            Self::Error => "error",
            Self::Pointer => "pointer",
            Self::Button => "button",
            Self::Chip => "chip",
            Self::Keyboard => "keyboard",
            Self::Neighbour => "neighbour",
            Self::Wheel => "wheel",
            Self::Accessibility => "accessibility",
            Self::DragHold => "drag-hold",
            Self::Hardware => "hardware",
        }
    }

    /// `HOST_SOURCES`: settles and flights the host chose, which
    /// the host's own page always outranks.
    #[must_use]
    pub const fn is_host_owned(self) -> bool {
        matches!(
            self,
            Self::Initial | Self::Pages | Self::External | Self::Scope | Self::TargetRemoved
        )
    }

    /// `_userSource`: a user's own request.
    #[must_use]
    pub const fn is_user(self) -> bool {
        matches!(
            self,
            Self::Button
                | Self::Chip
                | Self::Keyboard
                | Self::Neighbour
                | Self::Wheel
                | Self::Accessibility
        )
    }
}

/// The travel direction of a flight (`direction`: −1, 0 or 1).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Direction {
    Previous,
    #[default]
    Still,
    Next,
}

impl Direction {
    /// The signed step in page order.
    #[must_use]
    pub const fn sign(self) -> i8 {
        match self {
            Self::Previous => -1,
            Self::Still => 0,
            Self::Next => 1,
        }
    }

    #[must_use]
    pub const fn reversed(self) -> Self {
        match self {
            Self::Previous => Self::Next,
            Self::Still => Self::Still,
            Self::Next => Self::Previous,
        }
    }
}

/// One record of the carousel's page list: a stable id, its name, and
/// whether it is the visual-only New page slot (`newPage: true`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PageSlot {
    pub id: String,
    pub name: String,
    pub new_page: bool,
}

impl PageSlot {
    /// A real page with no name ("Page" in announcements).
    #[must_use]
    pub fn page(id: impl Into<String>) -> Self {
        Self::named(id, "")
    }

    /// A real page.
    #[must_use]
    pub fn named(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            new_page: false,
        }
    }

    /// The New page slot record (`{id, name: "New page", newPage: true}`).
    #[must_use]
    pub fn new_page_slot(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: "New page".to_owned(),
            new_page: true,
        }
    }
}

/// The normative state-machine surface.
#[derive(Clone, Debug, PartialEq)]
pub struct CarouselState {
    pub settled: String,
    pub requested: String,
    pub from: String,
    pub to: String,
    pub direction: Direction,
    /// 0..1, clamped (`_clamp01`).
    pub progress: f64,
    pub queued: String,
    pub source: Source,
}

impl CarouselState {
    /// `_settled(pageId, source)`.
    #[must_use]
    pub fn settled(page: &str, source: Source) -> Self {
        Self {
            settled: page.to_owned(),
            requested: page.to_owned(),
            from: page.to_owned(),
            to: page.to_owned(),
            direction: Direction::Still,
            progress: 1.0,
            queued: String::new(),
            source,
        }
    }

    /// `isMoving`.
    #[must_use]
    pub fn is_moving(&self) -> bool {
        !self.from.is_empty() && !self.to.is_empty() && self.from != self.to
    }
}

/// What one reducer step decided (`_result`).
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub state: CarouselState,
    /// The page the host must navigate to, exactly once.
    pub navigate: Option<String>,
    /// The page that became settled and must be announced.
    pub announced: Option<String>,
    pub changed: bool,
}

fn outcome(state: CarouselState, navigate: &str, announced: &str, changed: bool) -> Outcome {
    let some = |id: &str| (!id.is_empty()).then(|| id.to_owned());
    Outcome {
        state,
        navigate: some(navigate),
        announced: some(announced),
        changed,
    }
}

/// `pageIds`: ids in order, empty and repeated ids dropped.
#[must_use]
pub fn page_ids(pages: &[PageSlot]) -> Vec<&str> {
    let mut ids: Vec<&str> = Vec::with_capacity(pages.len());
    for page in pages {
        if !page.id.is_empty() && !ids.contains(&page.id.as_str()) {
            ids.push(&page.id);
        }
    }
    ids
}

/// `realPageIds`: the ids without the New page slot.
#[must_use]
pub fn real_page_ids(pages: &[PageSlot]) -> Vec<&str> {
    let mut ids: Vec<&str> = Vec::with_capacity(pages.len());
    for page in pages.iter().filter(|page| !page.new_page) {
        if !page.id.is_empty() && !ids.contains(&page.id.as_str()) {
            ids.push(&page.id);
        }
    }
    ids
}

/// `contains`.
#[must_use]
pub fn contains(pages: &[PageSlot], page: &str) -> bool {
    page_ids(pages).contains(&page)
}

/// `indexOf`.
#[must_use]
pub fn index_of(pages: &[PageSlot], page: &str) -> Option<usize> {
    page_ids(pages).iter().position(|id| *id == page)
}

/// Ring direction between two slots: a forced direction wins.
#[must_use]
pub fn direction_between(pages: &[PageSlot], from: &str, to: &str, forced: Direction) -> Direction {
    if forced != Direction::Still {
        return forced;
    }
    match (index_of(pages, from), index_of(pages, to)) {
        (Some(from), Some(to)) => match wrapped_distance(from, to, page_ids(pages).len()) {
            distance if distance > 0 => Direction::Next,
            distance if distance < 0 => Direction::Previous,
            _ => Direction::Still,
        },
        _ => Direction::Still,
    }
}

/// `create`: the wanted page if it is real, else the first real
/// page, else nothing.
#[must_use]
pub fn create(pages: &[PageSlot], initial: &str, source: Source) -> CarouselState {
    let ids = real_page_ids(pages);
    let page = if ids.contains(&initial) {
        initial
    } else {
        ids.first().copied().unwrap_or("")
    };
    CarouselState::settled(page, source)
}

/// `_begin`.
fn begin(
    state: &CarouselState,
    pages: &[PageSlot],
    target: &str,
    source: Source,
    forced: Direction,
) -> CarouselState {
    let from = state.settled.as_str();
    CarouselState {
        // clone: the new flight state owns its page ids.
        settled: state.settled.clone(),
        requested: target.to_owned(),
        from: from.to_owned(),
        to: target.to_owned(),
        direction: direction_between(pages, from, target, forced),
        progress: 0.0,
        queued: String::new(),
        source,
    }
}

/// `request`: requests made while moving either reverse the
/// flight continuously or replace the single queued destination; a queued
/// destination is navigated only when its own flight begins.
#[must_use]
pub fn request(
    state: &CarouselState,
    pages: &[PageSlot],
    target: &str,
    source: Source,
    reduced_motion: bool,
    forced: Direction,
) -> Outcome {
    // clone: the reducer returns a new state value; the caller keeps its own.
    let mut current = state.clone();
    if target.is_empty() || !contains(pages, target) {
        return outcome(current, "", "", false);
    }
    if reduced_motion {
        if !current.is_moving() && current.settled == target {
            return outcome(current, "", "", false);
        }
        return outcome(CarouselState::settled(target, source), target, target, true);
    }
    if !current.is_moving() {
        if current.settled == target {
            return outcome(current, "", "", false);
        }
        return outcome(
            begin(&current, pages, target, source, forced),
            target,
            "",
            true,
        );
    }
    if target == current.to {
        let cleared = !current.queued.is_empty() || current.requested != target;
        current.queued.clear();
        target.clone_into(&mut current.requested);
        current.source = source;
        return outcome(current, "", "", cleared);
    }
    if target == current.from {
        std::mem::swap(&mut current.from, &mut current.to);
        current.direction = if forced == Direction::Still {
            current.direction.reversed()
        } else {
            forced
        };
        current.progress = 1.0 - current.progress;
        target.clone_into(&mut current.requested);
        current.queued.clear();
        current.source = source;
        return outcome(current, target, "", true);
    }
    let changed = current.queued != target || current.requested != target;
    target.clone_into(&mut current.requested);
    target.clone_into(&mut current.queued);
    current.source = source;
    outcome(current, "", "", changed)
}

/// `withProgress`.
#[must_use]
pub fn with_progress(state: &CarouselState, progress: f64) -> CarouselState {
    CarouselState {
        progress: clamp01(progress),
        // clone: a new state value; the caller keeps its own.
        ..state.clone()
    }
}

/// `complete`: the flight landed; a queued destination starts
/// its own flight now and is navigated now.
#[must_use]
pub fn complete(state: &CarouselState, pages: &[PageSlot]) -> Outcome {
    if !state.is_moving() {
        // clone: the reducer returns a new state value.
        return outcome(state.clone(), "", "", false);
    }
    if !contains(pages, &state.to) {
        return reconcile(state, pages, &state.settled, Source::TargetRemoved);
    }
    let arrived = state.to.as_str();
    let settled = CarouselState::settled(arrived, state.source);
    if !state.queued.is_empty() && contains(pages, &state.queued) && state.queued != arrived {
        let next = begin(
            &settled,
            pages,
            &state.queued,
            state.source,
            Direction::Still,
        );
        return outcome(next, &state.queued, arrived, true);
    }
    outcome(settled, "", arrived, true)
}

/// `authoritative`: hardware, plugin and context changes. A
/// change matching the flight's destination only acknowledges it; another
/// target cancels the local flight with one visual transition and never asks
/// the host to navigate to its own page.
#[must_use]
pub fn authoritative(
    state: &CarouselState,
    pages: &[PageSlot],
    target: &str,
    source: Source,
    reduced_motion: bool,
    scope_changed: bool,
    force_external: bool,
) -> Outcome {
    if !contains(pages, target) {
        return reconcile(state, pages, target, source);
    }
    if scope_changed || reduced_motion {
        return outcome(CarouselState::settled(target, source), "", target, true);
    }
    let moving = state.is_moving();
    if moving && target == state.to {
        // clone: the reducer returns a new state value.
        return outcome(state.clone(), "", "", false);
    }
    // Only a user's flight can outrun the host: a return to its origin is
    // then a stale snapshot. A flight the host itself started is reversed.
    let host_flight = state.source.is_host_owned();
    if moving && target == state.settled && !force_external && !host_flight {
        // clone: the reducer returns a new state value.
        return outcome(state.clone(), "", "", false);
    }
    if moving && target == state.from && (force_external || host_flight) {
        // clone: the reversed flight is a new state value.
        let mut reversed = state.clone();
        std::mem::swap(&mut reversed.from, &mut reversed.to);
        reversed.direction = reversed.direction.reversed();
        reversed.progress = 1.0 - reversed.progress;
        target.clone_into(&mut reversed.requested);
        reversed.queued.clear();
        reversed.source = source;
        return outcome(reversed, "", "", true);
    }
    if !moving && target == state.settled {
        // clone: the reducer returns a new state value.
        return outcome(state.clone(), "", "", false);
    }
    let visual_origin = if !moving {
        state.settled.as_str()
    } else if state.progress >= 0.5 {
        state.to.as_str()
    } else {
        state.from.as_str()
    };
    if !contains(pages, visual_origin) || visual_origin == target {
        return outcome(CarouselState::settled(target, source), "", target, true);
    }
    let base = CarouselState::settled(visual_origin, source);
    outcome(
        begin(&base, pages, target, source, Direction::Still),
        "",
        "",
        true,
    )
}

/// `reject`: settle on the confirmed page, else the settled
/// page, else the first real page.
#[must_use]
pub fn reject(
    state: &CarouselState,
    pages: &[PageSlot],
    confirmed: &str,
    source: Source,
) -> Outcome {
    let ids = real_page_ids(pages);
    let target = if ids.contains(&confirmed) {
        confirmed
    } else if ids.contains(&state.settled.as_str()) {
        state.settled.as_str()
    } else {
        ids.first().copied().unwrap_or("")
    };
    outcome(CarouselState::settled(target, source), "", target, true)
}

/// `reconcile`: reordering never restarts an id-valid flight;
/// deleting either end settles on the authoritative (or first surviving)
/// page. A host-chosen stand-in gives way once the host's page is listed.
#[must_use]
pub fn reconcile(
    state: &CarouselState,
    pages: &[PageSlot],
    authoritative: &str,
    source: Source,
) -> Outcome {
    let ids = page_ids(pages);
    let real = real_page_ids(pages);
    let Some(first) = real.first().copied() else {
        return outcome(CarouselState::settled("", source), "", "", true);
    };
    let fallback = if real.contains(&authoritative) {
        authoritative
    } else if real.contains(&state.settled.as_str()) {
        state.settled.as_str()
    } else {
        first
    };
    if state.is_moving() {
        if !ids.contains(&state.from.as_str()) || !ids.contains(&state.to.as_str()) {
            return outcome(CarouselState::settled(fallback, source), "", fallback, true);
        }
        if !state.queued.is_empty() && !ids.contains(&state.queued.as_str()) {
            // clone: the reducer returns a new state value.
            let mut current = state.clone();
            current.queued.clear();
            current.requested.clone_from(&current.to);
            return outcome(current, "", "", true);
        }
        // clone: the reducer returns a new state value.
        return outcome(state.clone(), "", "", false);
    }
    if ids.contains(&state.settled.as_str())
        && (!state.source.is_host_owned() || fallback == state.settled)
    {
        // clone: the reducer returns a new state value.
        return outcome(state.clone(), "", "", false);
    }
    outcome(CarouselState::settled(fallback, source), "", fallback, true)
}

/// `settleForResize`: a resize cuts the flight to its end.
#[must_use]
pub fn settle_for_resize(state: &CarouselState, pages: &[PageSlot]) -> Outcome {
    let mut target = if state.is_moving() && contains(pages, &state.to) {
        state.to.as_str()
    } else {
        state.settled.as_str()
    };
    let real = real_page_ids(pages);
    if !contains(pages, target) || real.is_empty() {
        target = real.first().copied().unwrap_or("");
    }
    outcome(
        CarouselState::settled(target, Source::Resize),
        "",
        target,
        state.is_moving(),
    )
}

/// Adjacent ring slot, anchored on the newest intent.
#[must_use]
pub fn adjacent_page_id(state: &CarouselState, pages: &[PageSlot], delta: i32) -> Option<String> {
    let ids = page_ids(pages);
    let anchor = [&state.queued, &state.requested, &state.to, &state.settled]
        .into_iter()
        .find(|id| !id.is_empty())
        .map_or("", String::as_str);
    let at = ids.iter().position(|id| *id == anchor)?;
    let count = ids.len();
    let next = if delta < 0 {
        (at + count - 1) % count
    } else {
        (at + 1) % count
    };
    ids.get(next).map(|id| (*id).to_owned())
}

/// One repeated-sequence position on the page ring.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RingSlot<'a> {
    pub position: i32,
    pub id: &'a str,
    pub distance: f64,
}

/// The ring's continuous visual position. It is deliberately not reduced
/// modulo the slot count while a flight crosses the New page -> Page 1 seam.
#[must_use]
pub fn ring_position(state: &CarouselState, pages: &[PageSlot]) -> f64 {
    let ids = page_ids(pages);
    let index = |id: &str| ids.iter().position(|candidate| *candidate == id);
    let exact = |value: usize| u32::try_from(value).map_or(0.0, f64::from);
    if !state.is_moving() {
        return index(&state.settled).map_or(0.0, exact);
    }
    let (Some(from), Some(to)) = (index(&state.from), index(&state.to)) else {
        return 0.0;
    };
    let count = ids.len();
    if count == 0 {
        return 0.0;
    }
    let forward = (to + count - from) % count;
    let backward = (from + count - to) % count;
    let delta = match state.direction {
        Direction::Next => exact(forward),
        Direction::Previous => -exact(backward),
        Direction::Still => i32::try_from(wrapped_distance(from, to, count)).map_or(0.0, f64::from),
    };
    exact(from) + delta * clamp01(state.progress)
}

/// The nearest five integer positions of the repeated slot sequence. Unlike
/// the old unique-id list this intentionally returns the same id twice for a
/// one-page ring, putting New page on both sides.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the page ring position is bounded by the 65-slot authoring model"
)]
pub fn visual_ring_slots<'a>(state: &CarouselState, pages: &'a [PageSlot]) -> Vec<RingSlot<'a>> {
    let ids = page_ids(pages);
    let Ok(count) = i32::try_from(ids.len()) else {
        return Vec::new();
    };
    if count == 0 {
        return Vec::new();
    }
    let position = ring_position(state, pages);
    let start = (position - 2.5).floor() as i32 + 1;
    let end = (position + 2.5).ceil() as i32 - 1;
    (start..=end)
        .filter_map(|ring_position| {
            let index = usize::try_from(ring_position.rem_euclid(count)).ok()?;
            Some(RingSlot {
                position: ring_position,
                id: ids.get(index)?,
                distance: f64::from(ring_position) - position,
            })
        })
        .take(5)
        .collect()
}

/// Nearest signed ring distance; exact half-ring ties travel forwards.
#[must_use]
pub fn wrapped_distance(from: usize, to: usize, count: usize) -> isize {
    if count == 0 {
        return 0;
    }
    let forward = (to + count - from) % count;
    if forward <= count / 2 {
        isize::try_from(forward).unwrap_or(isize::MAX)
    } else {
        -isize::try_from(count - forward).unwrap_or(isize::MAX)
    }
}

/// The wheel accumulator; `pixel` and `angle` carry over.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelAccumulator {
    pub pixel: f64,
    pub angle: f64,
}

/// One wheel decision: the new accumulator, the page step, and whether the
/// carousel took the event (partial travel stays unaccepted, so a
/// surrounding vertical scroller keeps authority).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelDecision {
    pub accumulator: WheelAccumulator,
    /// −1 previous, 1 next, 0 none.
    pub direction: i8,
    pub accepted: bool,
}

/// `accumulateWheel`: horizontally dominant travel only
/// (|x| ≥ 1.25 |y|); 40 px of pixel travel or 120 angle units pages, and
/// negative travel is the next page.
#[must_use]
pub fn accumulate_wheel(
    prior: WheelAccumulator,
    pixel_x: f64,
    pixel_y: f64,
    angle_x: f64,
    angle_y: f64,
) -> WheelDecision {
    let finite = |value: f64| if value.is_finite() { value } else { 0.0 };
    let (px, py) = (finite(pixel_x), finite(pixel_y));
    let (ax, ay) = (finite(angle_x), finite(angle_y));
    let pixel_dominant = px.abs() > 0.0 && px.abs() >= 1.25 * py.abs();
    let angle_dominant = ax.abs() > 0.0 && ax.abs() >= 1.25 * ay.abs();
    if !pixel_dominant && !angle_dominant {
        return WheelDecision {
            accumulator: WheelAccumulator::default(),
            direction: 0,
            accepted: false,
        };
    }
    let mut pixel = finite(prior.pixel);
    let mut angle = finite(prior.angle);
    if pixel_dominant {
        pixel += px;
    }
    if angle_dominant {
        angle += ax;
    }
    let travel = if pixel.abs() >= 40.0 {
        pixel
    } else if angle.abs() >= 120.0 {
        angle
    } else {
        0.0
    };
    if travel == 0.0 {
        return WheelDecision {
            accumulator: WheelAccumulator { pixel, angle },
            direction: 0,
            accepted: false,
        };
    }
    WheelDecision {
        accumulator: WheelAccumulator::default(),
        direction: if travel < 0.0 { 1 } else { -1 },
        accepted: true,
    }
}

fn clamp01(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
