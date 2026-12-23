//! The Enhanced effect Scope: a true waveform drawn
//! from audiod's decimated min/max slices, as one centred trace.
//!
//! audiod closes 60 slices a second per scope-selected source and sends
//! them in `meter.scope` batches on its 20 Hz clock. The view model appends
//! each batch to the cell's [`ScopeFeed`], a fixed ring addressed by an
//! absolute index, with a gap marker where frames were lost. The cell's
//! [`Scope`] pulls what it has not taken yet and consumes it at 60 slices a
//! second against its own clock, holding a frame's worth in reserve so a
//! batch every 50 ms never starves the scroll. Each run of slices is drawn
//! as one polyline: a seeded carrier swung to each slice's true maximum on
//! its up half-cycle and true minimum on its down half-cycle, at linear
//! amplitude, with no fill, over five fainter ghosts of the previous
//! frames. The carrier is decorative; there is no kink or gain.

#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "bounded cell widths and slice counts become f32 canvas coordinates"
)]

use std::collections::VecDeque;
use std::f64::consts::TAU;

use iced::widget::canvas::{self, Frame, Path, Stroke};
use iced::{Point, Size};

use super::enhanced_effect::EffectConfig;

/// Entries a [`ScopeFeed`] holds: two 50 ms batches of six slices plus
/// their gap markers, with room to spare.
pub const SCOPE_FEED_CAPACITY: usize = 16;
/// One slice period: 60 slices a second.
const SCOPE_SLICE_S: f32 = 1.0 / 60.0;
/// The distance between neighbouring slices.
const SCOPE_SPACING: f32 = 2.0;
/// The slices held in reserve: one 50 ms frame's worth.
const SCOPE_RESERVE: usize = 3;
/// More waiting than this means the cell's clock has fallen behind the
/// stream: the oldest are dropped behind a gap marker.
const SCOPE_PENDING_CAP: usize = 4 * SCOPE_RESERVE;
/// Full scale (±1) reaches this fraction of the height from the centre.
const SCOPE_AMPLITUDE: f32 = 0.42;
/// The carrier's advance per slice at rate 1, in radians: about 24 slices
/// (48 px) a cycle.
const SCOPE_CARRIER: f32 = 0.26;
/// The oldest fraction of the width fades in by alpha.
const SCOPE_FADE: f32 = 0.25;
/// The frames whose traces are kept: the current one and five ghosts.
const SCOPE_FRAMES: usize = 6;
/// The current frame's stroke alpha.
const SCOPE_TRACE_ALPHA: f32 = 0.8;
/// The `n`th ghost, oldest first, strokes at `n` times this alpha.
const SCOPE_GHOST_ALPHA: f32 = 0.06;
/// A slice within this of zero on both sides is silent.
const SCOPE_SILENT: f32 = 0.001;
/// With a silent trace, frames stop this long after the last slice.
const SCOPE_IDLE_S: f32 = 0.2;

/// One entry of a cell's scope stream: a slice's smallest and largest
/// sample (−1…1), or a gap marker for lost time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScopeEntry {
    Slice { min: f32, max: f32 },
    Gap,
}

impl ScopeEntry {
    fn silent(self) -> bool {
        match self {
            Self::Slice { min, max } => min.abs() <= SCOPE_SILENT && max.abs() <= SCOPE_SILENT,
            Self::Gap => true,
        }
    }
}

/// The wire's grid: slice values have 4 decimal places.
const PACK_SCALE: f32 = 10_000.0;
/// A packed gap marker.
const PACKED_GAP: [i16; 2] = [i16::MIN; 2];

/// One entry on the wire's 4-place grid, two `i16`s (±10,000), so a feed
/// stays small enough to travel in the cell's `Copy` configuration.
fn pack(entry: ScopeEntry) -> [i16; 2] {
    let value = |sample: f32| (sample.clamp(-1.0, 1.0) * PACK_SCALE).round() as i16;
    match entry {
        ScopeEntry::Slice { min, max } => [value(min), value(max)],
        ScopeEntry::Gap => PACKED_GAP,
    }
}

fn unpack(packed: [i16; 2]) -> ScopeEntry {
    if packed == PACKED_GAP {
        return ScopeEntry::Gap;
    }
    let [min, max] = packed.map(|value| f32::from(value) / PACK_SCALE);
    ScopeEntry::Slice { min, max }
}

/// A cell's received scope entries: the newest [`SCOPE_FEED_CAPACITY`] of
/// every entry appended since the feed started, addressed by absolute
/// index so the cell takes each one exactly once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScopeFeed {
    stream: u64,
    end: u64,
    ring: [[i16; 2]; SCOPE_FEED_CAPACITY],
}

impl Default for ScopeFeed {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl ScopeFeed {
    /// Nothing received.
    pub const EMPTY: Self = Self::with_stream(0);

    /// Starts an empty feed. A new stream identifier resets a cell's trace
    /// even when the cell is reused and its next feed already has slices.
    #[must_use]
    pub const fn with_stream(stream: u64) -> Self {
        Self {
            stream,
            end: 0,
            ring: [PACKED_GAP; SCOPE_FEED_CAPACITY],
        }
    }

    /// Appends one entry, on the wire's 4-place grid.
    pub fn push(&mut self, entry: ScopeEntry) {
        if let Some(slot) = self.ring.get_mut(Self::slot(self.end)) {
            *slot = pack(entry);
        }
        self.end += 1;
    }

    /// The number of entries ever appended; the newest is `end - 1`.
    #[must_use]
    pub const fn end(&self) -> u64 {
        self.end
    }

    /// The entry at absolute `index`, while the ring still holds it.
    #[must_use]
    pub fn get(&self, index: u64) -> Option<ScopeEntry> {
        (index < self.end && self.end - index <= SCOPE_FEED_CAPACITY as u64)
            .then(|| self.ring.get(Self::slot(index)).copied().map(unpack))
            .flatten()
    }

    fn slot(index: u64) -> usize {
        (index % SCOPE_FEED_CAPACITY as u64) as usize
    }
}

/// A scrolled slice keeps its vertical displacement across redraws and resizes.
#[derive(Clone, Copy, Debug)]
enum ShownEntry {
    Slice {
        swing: f32,
        silent: bool,
        #[cfg(test)]
        min: f32,
        #[cfg(test)]
        max: f32,
    },
    Gap,
}

impl ShownEntry {
    const fn silent(self) -> bool {
        matches!(self, Self::Gap | Self::Slice { silent: true, .. })
    }
}

/// One drawn slice: its x and the y the trace passes through; tests also
/// keep the y of its maximum and minimum (the measured envelope).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ScopeColumn {
    pub x: f32,
    pub y: f32,
    #[cfg(test)]
    pub top: f32,
    #[cfg(test)]
    pub bottom: f32,
}

/// One frame's trace: its drawn slices, oldest first, split into runs at
/// gap markers. `ends` holds each run's end index into `columns`; `silent`
/// is whether every slice it shows is silent (a flat line).
#[derive(Clone, Debug, Default, PartialEq)]
struct ScopeFrame {
    columns: Vec<ScopeColumn>,
    ends: Vec<usize>,
    silent: bool,
}

impl ScopeFrame {
    /// The frame's runs, oldest first.
    fn runs(&self) -> impl Iterator<Item = &[ScopeColumn]> {
        let mut start = 0;
        self.ends.iter().filter_map(move |&end| {
            let run = self.columns.get(start..end);
            start = end;
            run
        })
    }
}

/// One stroke of the Scope: the trace of one run of a kept frame.
#[derive(Clone, Copy, Debug)]
pub(super) struct ScopeStroke<'a> {
    /// Whether the stroke belongs to the current frame (not a ghost).
    pub current: bool,
    /// The stroke's alpha before the fade and the effect-layer transform.
    pub alpha: f32,
    pub run: &'a [ScopeColumn],
}

impl ScopeStroke<'_> {
    /// The polyline the stroke draws.
    pub fn points(self) -> impl Iterator<Item = Point> {
        self.run.iter().map(|column| Point::new(column.x, column.y))
    }
}

/// A cell's Scope state.
#[derive(Clone, Debug)]
pub(super) struct Scope {
    /// The carrier's phase at the first slice ever scrolled in, in radians.
    phase: f32,
    /// The carrier's rate, a multiple of [`SCOPE_CARRIER`] per slice.
    rate: f32,
    /// Entries ever scrolled in; the newest shown is `scrolled - 1`.
    scrolled: u64,
    /// Taken from the feed, waiting to scroll in, oldest first.
    pending: VecDeque<ScopeEntry>,
    /// Scrolled in, oldest first; the newest sits at the right edge.
    shown: VecDeque<ShownEntry>,
    /// The stream and the feed's `end` already taken.
    taken: Option<(u64, u64)>,
    /// Seconds into the current slice period, while scrolling.
    accumulator: f32,
    scrolling: bool,
    /// Seconds since a non-silent slice last arrived.
    quiet: f32,
    /// The traces of the last [`SCOPE_FRAMES`] steps, oldest first; the
    /// newest is the current frame, the others its ghosts.
    frames: VecDeque<ScopeFrame>,
    /// The cell size the kept frames were traced at.
    frame_size: Size,
}

impl Default for Scope {
    /// An unseeded carrier: phase 0 at the unit rate.
    fn default() -> Self {
        Self::new(0.0, 1.0)
    }
}

impl Scope {
    /// A Scope whose carrier starts at `phase` and advances at `rate`
    /// (the cell's seeded motion).
    pub fn new(phase: f32, rate: f32) -> Self {
        Self {
            phase,
            rate,
            scrolled: 0,
            pending: VecDeque::new(),
            shown: VecDeque::new(),
            taken: None,
            accumulator: 0.0,
            scrolling: false,
            quiet: 0.0,
            frames: VecDeque::new(),
            frame_size: Size::ZERO,
        }
    }

    /// Takes the feed's new entries, scrolls at 60 slices a second while
    /// more than the reserve waits, keeps only what the width shows, and
    /// keeps this step's trace as the current frame, the oldest of six
    /// dropping off. Returns whether another frame is needed.
    pub fn step(&mut self, feed: &ScopeFeed, dt: f32, size: Size) -> bool {
        if self.stream_changed(feed) {
            *self = Self::new(self.phase, self.rate);
        }
        let loud = self.take(feed);
        // Only a non-silent slice is activity: a silent stream keeps
        // arriving while subscribed and must not keep the cell redrawing.
        self.quiet = if loud { 0.0 } else { self.quiet + dt };
        if !self.scrolling && self.pending.len() > SCOPE_RESERVE {
            self.scrolling = true;
        }
        if self.scrolling {
            self.accumulator += dt;
            while self.accumulator >= SCOPE_SLICE_S {
                let Some(entry) = self.pending.pop_front() else {
                    break;
                };
                let shown = match entry {
                    ScopeEntry::Slice { min, max } => {
                        let (min, max) = (min.clamp(-1.0, 1.0), max.clamp(-1.0, 1.0));
                        let carrier = self.carrier(self.scrolled);
                        let swing = (if carrier >= 0.0 { max } else { -min }) * carrier;
                        ShownEntry::Slice {
                            swing: swing.clamp(-1.0, 1.0),
                            silent: entry.silent(),
                            #[cfg(test)]
                            min,
                            #[cfg(test)]
                            max,
                        }
                    }
                    ScopeEntry::Gap => ShownEntry::Gap,
                };
                self.shown.push_back(shown);
                self.scrolled += 1;
                self.accumulator -= SCOPE_SLICE_S;
            }
            if self.pending.is_empty() {
                // The reserve ran dry: hold with the newest at the edge.
                self.scrolling = false;
                self.accumulator = 0.0;
            }
        }
        let capacity = (size.width / SCOPE_SPACING).ceil().max(0.0) as usize + 2;
        while self.shown.len() > capacity {
            self.shown.pop_front();
        }
        let silent = self.shown.iter().all(|entry| entry.silent())
            && self.pending.iter().all(|entry| entry.silent());
        let settling = self.keep_frame(size);
        self.quiet < SCOPE_IDLE_S || (self.scrolling && !silent) || settling
    }

    fn stream_changed(&self, feed: &ScopeFeed) -> bool {
        self.taken
            .is_some_and(|(stream, end)| end != 0 && stream != feed.stream)
    }

    /// Traces the current frame into the buffer of the frame that drops
    /// off, or a new one while fewer than six are kept; a resized cell
    /// starts its frames again. Returns whether a non-flat ghost still
    /// differs from the current frame, so the halo is still decaying: a
    /// held trace's ghosts settle onto it and a silent one's are flat.
    fn keep_frame(&mut self, size: Size) -> bool {
        if self.frame_size != size {
            self.frames.clear();
            self.frame_size = size;
        }
        let mut frame = if self.frames.len() >= SCOPE_FRAMES {
            self.frames.pop_front().unwrap_or_default()
        } else {
            ScopeFrame::default()
        };
        self.trace(size, &mut frame);
        let settling = self
            .frames
            .iter()
            .any(|ghost| !ghost.silent && *ghost != frame);
        self.frames.push_back(frame);
        settling
    }

    /// Moves the feed's entries not taken yet to `pending`; a feed that ran
    /// past what its ring holds, or a cell that fell behind, leaves a gap.
    /// Returns whether a non-silent slice arrived.
    fn take(&mut self, feed: &ScopeFeed) -> bool {
        let end = feed.end();
        let oldest = end.saturating_sub(SCOPE_FEED_CAPACITY as u64);
        let from = match self.taken {
            // A feed that went backwards is a new stream.
            Some((_, taken)) if taken <= end => taken,
            _ => oldest,
        };
        if from < oldest {
            self.pending.push_back(ScopeEntry::Gap);
        }
        let from = from.max(oldest);
        let before = self.pending.len();
        self.pending
            .extend((from..end).filter_map(|index| feed.get(index)));
        let loud = self
            .pending
            .iter()
            .skip(before)
            .any(|entry| !entry.silent());
        self.taken = Some((feed.stream, end));
        if self.pending.len() > SCOPE_PENDING_CAP {
            let excess = self.pending.len() - 2 * SCOPE_RESERVE;
            self.pending.drain(..excess);
            self.pending.push_front(ScopeEntry::Gap);
        }
        loud
    }

    /// The carrier's value at the slice scrolled in `index`th: each slice
    /// keeps its phase as it scrolls, so the trace moves rigidly.
    fn carrier(&self, index: u64) -> f32 {
        let step = f64::from(SCOPE_CARRIER) * f64::from(self.rate);
        (f64::from(self.phase) + index as f64 * step)
            .rem_euclid(TAU)
            .sin() as f32
    }

    /// Traces the shown slices into `frame`, replacing what it held: each
    /// slice's envelope spans its minimum to its maximum at linear
    /// amplitude, and the trace passes through `max × c` on the carrier's
    /// up half-cycle (`c ≥ 0`) and `−min × c` on its down half-cycle; the
    /// newest is at the right edge, older ones `SCOPE_SPACING` apart, all
    /// offset by the fraction of the slice period already elapsed; a gap
    /// marker ends a run.
    fn trace(&self, size: Size, frame: &mut ScopeFrame) {
        let centre = size.height / 2.0;
        let amplitude = size.height * SCOPE_AMPLITUDE;
        let offset = if self.scrolling {
            self.accumulator / SCOPE_SLICE_S
        } else {
            0.0
        };
        let newest = self.shown.len().saturating_sub(1);
        frame.columns.clear();
        frame.ends.clear();
        frame.silent = self.shown.iter().all(|entry| entry.silent());
        for (index, entry) in self.shown.iter().enumerate() {
            match *entry {
                ShownEntry::Slice {
                    swing,
                    #[cfg(test)]
                    min,
                    #[cfg(test)]
                    max,
                    ..
                } => {
                    let age = (newest - index) as f32 + offset;
                    frame.columns.push(ScopeColumn {
                        x: size.width - age * SCOPE_SPACING,
                        y: centre - amplitude * swing,
                        #[cfg(test)]
                        top: centre - amplitude * max,
                        #[cfg(test)]
                        bottom: centre - amplitude * min,
                    });
                }
                ShownEntry::Gap => {
                    if frame.ends.last().copied().unwrap_or(0) < frame.columns.len() {
                        frame.ends.push(frame.columns.len());
                    }
                }
            }
        }
        if frame.ends.last().copied().unwrap_or(0) < frame.columns.len() {
            frame.ends.push(frame.columns.len());
        }
    }

    /// Every stroke of the kept frames, in drawing order: the ghosts oldest
    /// first, the `n`th at `n × 0.06` alpha, then the current frame at 0.8.
    /// Each run of two or more slices strokes its trace once; a lone slice
    /// draws nothing.
    pub fn strokes(&self) -> impl Iterator<Item = ScopeStroke<'_>> {
        let newest = self.frames.len().saturating_sub(1);
        self.frames
            .iter()
            .enumerate()
            .flat_map(move |(index, frame)| {
                let current = index == newest;
                let alpha = if current {
                    SCOPE_TRACE_ALPHA
                } else {
                    SCOPE_GHOST_ALPHA * (index + 1) as f32
                };
                frame
                    .runs()
                    .filter(|run| run.len() > 1)
                    .map(move |run| ScopeStroke {
                        current,
                        alpha,
                        run,
                    })
            })
    }

    /// The faint centre line, then every stroke of [`Self::strokes`]: the
    /// current frame's at the style's trace width, the ghosts' at the
    /// Scope width, each fading in by alpha over the oldest quarter of the
    /// width (heights stay true to the data). Nothing is filled.
    pub fn draw(&self, frame: &mut Frame, config: EffectConfig, size: Size) {
        frame.stroke(
            &Path::line(
                Point::new(0.0, size.height / 2.0),
                Point::new(size.width, size.height / 2.0),
            ),
            Stroke::default()
                .with_color(config.paint_color(config.foreground, 0.06))
                .with_width(config.style.scope_width),
        );
        if self.stream_changed(&config.scope) {
            return;
        }
        let fade = |alpha: f32| {
            canvas::gradient::Linear::new(Point::ORIGIN, Point::new(size.width, 0.0))
                .add_stop(0.0, config.paint_color(config.color, 0.0))
                .add_stop(SCOPE_FADE, config.paint_color(config.color, alpha))
                .add_stop(1.0, config.paint_color(config.color, alpha))
        };
        for stroke in self.strokes() {
            let path = Path::new(|builder| {
                for (index, point) in stroke.points().enumerate() {
                    if index == 0 {
                        builder.move_to(point);
                    } else {
                        builder.line_to(point);
                    }
                }
            });
            frame.stroke(
                &path,
                Stroke {
                    style: canvas::Style::Gradient(fade(stroke.alpha).into()),
                    width: if stroke.current {
                        config.style.scope_trace_width
                    } else {
                        config.style.scope_width
                    },
                    ..Stroke::default()
                },
            );
        }
    }
}

#[cfg(test)]
#[path = "scope_tests.rs"]
mod tests;

#[cfg(test)]
mod impl_tests;
