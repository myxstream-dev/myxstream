//! The Audio Desk meters' presentation.
//!
//! `meter.frame` arrives at 20 Hz and every frame is complete, so only the
//! newest one matters: [`MeterSlot`] keeps it (a latest-value slot) and the
//! application's 50 ms presentation clock drains it. The three daemon
//! values remain unchanged; presentation ballistics belong to the widgets
//! and run from their redraw timestamps.
//!
//! Mix cell lanes use the **measured** `mix` sources the daemon sends for
//! every routed route. A per-cell
//! estimate would key a node audiod never meters, leaving its lanes empty,
//! so nothing is derived here.
//! Muted rows are drawn at 0 from the model (the
//! wire carries no `muted` member), with the silence rate.

use std::collections::BTreeMap;
use std::time::Duration;

use myxstream_ipc::dto::audio::meter::{DuckingReading, MeterReading};
use myxstream_ipc::dto::audio::notifications::{MeterFrameParams, MeterScopeParams};
use myxstream_ipc::dto::audio::target::LevelSource;
use myxstream_ipc::types::Count;
use myxstream_widgets::audio::{MeterPacket, ScopeEntry, ScopeFeed};
use tokio::time::Instant;

/// The presentation clock (`METER_FRAME_INTERVAL_SECONDS`, *frozen*).
pub const PRESENTATION_INTERVAL: Duration = Duration::from_millis(50);

/// One presented reading and its unchanged three-value meter packet.
#[derive(Clone, Debug, PartialEq)]
pub struct PresentedReading {
    /// The reading as received (peak, held peak, loudness, effect
    /// telemetry are drawn as they are).
    pub reading: MeterReading,
    /// `None` for effect sources, which carry no level triple.
    pub meter: Option<MeterPacket>,
}

/// One presented frame.
#[derive(Clone, Debug, PartialEq)]
pub struct PresentedFrame {
    /// The frame's tick index (a jump shows skipped or dropped frames).
    pub seq: Count,
    /// Every watched source.
    pub readings: Vec<PresentedReading>,
    /// Every route with an enabled ducking record.
    pub ducking: Vec<DuckingReading>,
}

impl PresentedFrame {
    /// The presented reading of `source`; a source missing from the frame
    /// is no longer watched and is drawn silent.
    #[must_use]
    pub fn reading(&self, source: &LevelSource) -> Option<&PresentedReading> {
        self.readings
            .iter()
            .find(|presented| presented.reading.source() == source)
    }
}

/// The latest-value meter slot.
#[derive(Debug, Default)]
pub struct MeterSlot {
    latest: Option<MeterFrameParams>,
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the protocol value is clamped to the exactly represented unit interval"
)]
fn unit_f32(value: f64) -> f32 {
    value.clamp(0.0, 1.0) as f32
}

impl MeterSlot {
    /// A `meter.frame` arrived: it replaces any frame not yet presented.
    pub fn push(&mut self, frame: MeterFrameParams) {
        self.latest = Some(frame);
    }

    /// Whether a frame waits for the next tick.
    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.latest.is_some()
    }

    /// Takes the newest frame for presentation, or `None` until a new frame
    /// arrives. The slot passes through the daemon's packets. The view
    /// model applies mute when it projects the rows, so the slot leaves
    /// the supplied `_muted` predicate unused.
    pub fn drain(
        &mut self,
        _now: Instant,
        _muted: impl Fn(&LevelSource) -> bool,
    ) -> Option<PresentedFrame> {
        let frame = self.latest.take()?;
        let sequence = frame.seq.get();
        let readings = frame
            .readings
            .into_vec()
            .into_iter()
            .map(|reading| {
                let meter = reading.levels().map(|(peak, rms, held_peak)| {
                    MeterPacket::new(
                        sequence,
                        unit_f32(peak.get()),
                        unit_f32(rms.get()),
                        unit_f32(held_peak.get()),
                    )
                });
                PresentedReading { reading, meter }
            })
            .collect();
        Some(PresentedFrame {
            seq: frame.seq,
            readings,
            ducking: frame.ducking.into_vec(),
        })
    }

    /// The link closed: drop the waiting frame.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// A route's Scope stream: the entries received so far and the `seq` of
/// the last frame that carried it.
#[derive(Clone, Copy, Debug)]
struct ScopeTrack {
    feed: ScopeFeed,
    seq: u64,
}

/// The Scope's `meter.scope` feeds, keyed by route. Frames are lossy:
/// a `seq` jump since the last frame that carried a route appends a gap
/// marker before its slices, so lost time is drawn as a break.
#[derive(Debug, Default)]
pub struct ScopeSlot {
    tracks: BTreeMap<LevelSource, ScopeTrack>,
    next_stream: u64,
    dirty: bool,
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "slice values are on the wire's −1…1 4-place grid"
)]
fn sample(value: f64) -> f32 {
    value.clamp(-1.0, 1.0) as f32
}

impl ScopeSlot {
    /// Retains history for selected sends and admits future slices for them.
    pub(crate) fn select(&mut self, sources: &[LevelSource]) {
        self.tracks.retain(|source, _| sources.contains(source));
        for source in sources {
            if !self.tracks.contains_key(source) {
                self.tracks.insert(
                    source.clone(), // clone: the slot owns the selected key.
                    ScopeTrack {
                        feed: ScopeFeed::EMPTY,
                        seq: 0,
                    },
                );
            }
        }
    }

    /// A `meter.scope` frame arrived: each selected reading's slices join
    /// its route's feed. Late frames for unselected routes are ignored.
    pub fn push(&mut self, frame: MeterScopeParams) {
        let seq = frame.seq.get();
        for reading in frame.readings.into_vec() {
            let source = reading.source.into_inner();
            let Some(track) = self.tracks.get_mut(&source) else {
                continue;
            };
            if track.feed.end() == 0 {
                self.next_stream += 1;
                track.feed = ScopeFeed::with_stream(self.next_stream);
            } else if seq > track.seq.saturating_add(1) {
                track.feed.push(ScopeEntry::Gap);
            }
            track.seq = seq;
            for slice in reading.slices.into_vec() {
                track.feed.push(ScopeEntry::Slice {
                    min: sample(slice.min().get()),
                    max: sample(slice.max().get()),
                });
            }
            self.dirty = true;
        }
    }

    /// Whether a frame arrived since the last call.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// Whether a frame waits for the next presentation tick.
    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Every route's feed.
    pub fn feeds(&self) -> impl Iterator<Item = (&LevelSource, ScopeFeed)> {
        self.tracks
            .iter()
            .filter_map(|(key, track)| (track.feed.end() > 0).then_some((key, track.feed)))
    }

    /// The stream stopped (unsubscribed or the link closed): forget it.
    pub fn clear(&mut self) {
        self.tracks.clear();
        self.dirty = false;
    }
}
