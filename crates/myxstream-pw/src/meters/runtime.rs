//! One tap's runtime: the state the stream `process` callback drives
//! (peak/RMS per 25 ms window computed in the callback, the
//! latest reading kept per tap, virt samples shipped to the loudness worker).
//!
//! It is plain data over byte buffers, so the binding stays a thin adapter
//! and everything here is tested with synthetic buffers.

use std::sync::mpsc::{SyncSender, TrySendError};
use std::time::Instant;

use tokio::sync::watch;

use super::dsp::{
    LevelMeter, LevelReading, ScopeDecimator, ScopeSlice, SlotReduction, TelemetryMeter,
};
use super::loudness::{LoudnessBatch, LoudnessSink, batch_frames};
use super::tap::{TAP_RATE, TapKey, TapKind, TapSpec};

/// A value with the tap's sequence number and the instant it was measured.
/// Consumers apply the staleness rule with `at` (older than
/// 100 ms reads as silence).
#[derive(Clone, Debug, PartialEq)]
pub struct Stamped<T> {
    /// 1 for the first value since the tap was watched; a gap shows drops.
    pub seq: u64,
    pub at: Instant,
    pub value: T,
}

/// One window's measurement.
#[derive(Clone, Debug, PartialEq)]
pub enum Measurement {
    /// A level tap's reading.
    Level(LevelReading),
    /// An effect-telemetry tap's reductions, every slot from one window.
    Telemetry(Vec<SlotReduction>),
}

/// Where a tap is in its life.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TapStatus {
    /// Watched; its target is not in the graph (yet) or not linked yet.
    Pending,
    /// Connected and delivering buffers.
    Live,
    /// Torn down after an error; it stays down until it is watched again
    /// (a silent meter beats a wrong one).
    Failed(String),
}

/// The scope slices a tap keeps for the engine's next tick: the frame cap
/// of `meter.scope`.
pub const SCOPE_SLICES_KEPT: usize = 6;

/// A scope-selected tap's newest slices: a fixed ring, so
/// the stream callback never allocates or frees and a reader copies it
/// cheaply under the levels lock. Empty, with `closed` 0, while the tap is
/// not scope-selected.
#[derive(Clone, Copy, Debug, Default)]
pub struct ScopeSlices {
    /// Slices closed since the decimator started.
    pub closed: u64,
    ring: [ScopeSlice; SCOPE_SLICES_KEPT],
    /// The ring index of the oldest kept slice.
    start: usize,
    /// Slices kept, at most [`SCOPE_SLICES_KEPT`].
    len: usize,
}

impl ScopeSlices {
    /// Nothing decimated: the state of a tap that is not scope-selected.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            closed: 0,
            ring: [ScopeSlice { min: 0.0, max: 0.0 }; SCOPE_SLICES_KEPT],
            start: 0,
            len: 0,
        }
    }

    /// Record one closed slice, keeping the newest [`SCOPE_SLICES_KEPT`].
    pub fn push(&mut self, slice: ScopeSlice) {
        self.closed += 1;
        let slot = if self.len < SCOPE_SLICES_KEPT {
            self.len += 1;
            (self.start + self.len - 1) % SCOPE_SLICES_KEPT
        } else {
            let oldest = self.start;
            self.start = (self.start + 1) % SCOPE_SLICES_KEPT;
            oldest
        };
        if let Some(entry) = self.ring.get_mut(slot) {
            *entry = slice;
        }
    }

    /// The kept slices, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = ScopeSlice> + '_ {
        (0..self.len).filter_map(|offset| {
            self.ring
                .get((self.start + offset) % SCOPE_SLICES_KEPT)
                .copied()
        })
    }

    /// The number of kept slices.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether no slice is kept.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Equal when the count and the kept slices, in order, are equal, wherever
/// the ring starts.
impl PartialEq for ScopeSlices {
    fn eq(&self, other: &Self) -> bool {
        self.closed == other.closed && self.len == other.len && self.iter().eq(other.iter())
    }
}

/// The latest state of one tap, published through a `watch` (latest wins).
#[derive(Clone, Debug, PartialEq)]
pub struct TapLevels {
    pub status: TapStatus,
    pub latest: Option<Stamped<Measurement>>,
    /// The scope slices, while the tap is scope-selected.
    pub scope: ScopeSlices,
}

impl TapLevels {
    /// The state of a tap that was just watched.
    #[must_use]
    pub const fn pending() -> Self {
        Self {
            status: TapStatus::Pending,
            latest: None,
            scope: ScopeSlices::none(),
        }
    }
}

/// Feeds a virt tap's mono samples to the loudness worker in 50 ms batches.
#[derive(Debug)]
pub(crate) struct LoudnessFeed {
    key: TapKey,
    generation: u64,
    reset: watch::Receiver<u64>,
    sink: LoudnessSink,
    tx: SyncSender<LoudnessBatch>,
    buffer: Vec<f32>,
    rate: u32,
    batch: usize,
    dropped: u64,
}

impl LoudnessFeed {
    pub(crate) fn new(
        key: TapKey,
        generation: u64,
        reset: watch::Receiver<u64>,
        sink: LoudnessSink,
        tx: SyncSender<LoudnessBatch>,
    ) -> Self {
        let batch = batch_frames(TAP_RATE);
        Self {
            key,
            generation,
            reset,
            sink,
            tx,
            buffer: Vec::new(),
            rate: TAP_RATE,
            batch,
            dropped: 0,
        }
    }

    fn configure(&mut self, rate: u32) {
        if rate != self.rate {
            self.rate = rate;
            self.batch = batch_frames(rate);
            self.buffer.clear();
        }
    }

    /// Add channel 0 of one buffer of `channels` interleaved channels (every
    /// `channels`-th sample from the first; non-finite values are silence),
    /// shipping each batch as soon as it is complete. Returns `false` once
    /// the worker is gone: feeding stops at the batch that could not be
    /// sent, and the rest of the buffer is not fed.
    fn feed(&mut self, samples: &[f32], channels: usize, at: Instant) -> bool {
        let stride = channels.max(1);
        let sanitise = |sample: &f32| if sample.is_finite() { *sample } else { 0.0 };
        let mut rest = samples;
        loop {
            let take = self
                .batch
                .saturating_sub(self.buffer.len())
                .max(1)
                .min(rest.len().div_ceil(stride));
            if take == 0 {
                return true;
            }
            // A waiting tap needs storage only once there are samples to batch.
            if self.buffer.capacity() == 0 {
                self.buffer = Vec::with_capacity(self.batch);
            }
            if stride == 1 {
                let (run, tail) = rest.split_at(take);
                self.buffer.extend(run.iter().map(sanitise));
                rest = tail;
            } else {
                self.buffer
                    .extend(rest.iter().step_by(stride).take(take).map(sanitise));
                rest = rest.get(take * stride..).unwrap_or_default();
            }
            if self.buffer.len() < self.batch {
                return true;
            }
            if !self.ship(at) {
                return false;
            }
        }
    }

    /// Ship the complete batch. Returns `false` once the worker is gone.
    fn ship(&mut self, at: Instant) -> bool {
        let batch = LoudnessBatch {
            // clone: each batch owns the key it is analysed under.
            key: self.key.clone(),
            generation: self.generation,
            reset_epoch: *self.reset.borrow(),
            rate: self.rate,
            samples: std::mem::take(&mut self.buffer),
            at,
            // clone: each batch carries the tap's reading sender.
            sink: self.sink.clone(),
        };
        match self.tx.try_send(batch) {
            Ok(()) => true,
            Err(TrySendError::Full(batch)) => {
                self.buffer = batch.samples;
                self.buffer.clear();
                self.dropped += 1;
                if self.dropped == 1 {
                    tracing::warn!(key = %self.key, "loudness worker is behind; dropping batches");
                } else {
                    tracing::trace!(key = %self.key, dropped = self.dropped, "loudness batch dropped");
                }
                true
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }
}

/// A level tap's scope decimation: the engine's flag
/// says whether the tap is scope-selected; the decimator exists only while
/// it is.
#[derive(Debug)]
pub(crate) struct ScopeFeed {
    selected: watch::Receiver<bool>,
    pub(crate) decimator: Option<ScopeDecimator>,
}

#[derive(Debug)]
enum Meter {
    Level(LevelMeter),
    Telemetry(TelemetryMeter),
    /// The negotiated format does not fit the tap; nothing is measured.
    Refused,
}

/// The per-tap state owned by the stream listener.
#[derive(Debug)]
pub(crate) struct TapRuntime {
    kind: TapKind,
    expected_channels: usize,
    rate: u32,
    channels: usize,
    meter: Meter,
    seq: u64,
    levels: watch::Sender<TapLevels>,
    loudness: Option<LoudnessFeed>,
    pub(crate) scope: ScopeFeed,
    scratch: Vec<f32>,
}

impl TapRuntime {
    /// A runtime for `spec`, assuming the requested format until the
    /// negotiated one is known.
    pub(crate) fn new(
        spec: &TapSpec,
        levels: watch::Sender<TapLevels>,
        loudness: Option<LoudnessFeed>,
        scope: watch::Receiver<bool>,
    ) -> Self {
        let channels = spec.channels();
        Self {
            // clone: the runtime keeps the kind to rebuild its meter on renegotiation.
            kind: spec.kind().clone(),
            expected_channels: channels,
            rate: TAP_RATE,
            channels,
            meter: Self::meter(spec.kind(), channels, TAP_RATE),
            seq: 0,
            levels,
            loudness,
            scope: ScopeFeed {
                selected: scope,
                decimator: None,
            },
            scratch: Vec::new(),
        }
    }

    fn meter(kind: &TapKind, channels: usize, rate: u32) -> Meter {
        match kind {
            TapKind::Level | TapKind::DeviceObserver => {
                Meter::Level(LevelMeter::new(channels, rate))
            }
            TapKind::Telemetry { slots } => {
                // clone: the meter owns the slot list it labels readings with.
                Meter::Telemetry(TelemetryMeter::new(slots.clone(), rate))
            }
        }
    }

    /// The format was negotiated (`param_changed`). A level tap reads
    /// channel 0 of whatever it gets; a telemetry tap must get exactly its
    /// layout, else it measures nothing and reports the failure.
    pub(crate) fn configure(&mut self, rate: u32, channels: usize) {
        if rate == 0 || channels == 0 {
            return;
        }
        if rate == self.rate && channels == self.channels && !matches!(self.meter, Meter::Refused) {
            return;
        }
        self.rate = rate;
        self.channels = channels;
        if matches!(self.kind, TapKind::Telemetry { .. }) && channels != self.expected_channels {
            self.meter = Meter::Refused;
            self.set_status(TapStatus::Failed(format!(
                "negotiated {channels} channels, expected {}",
                self.expected_channels
            )));
            return;
        }
        self.meter = Self::meter(&self.kind, channels, rate);
        if let Some(feed) = &mut self.loudness {
            feed.configure(rate);
        }
        if self.scope.decimator.is_some() {
            self.scope.decimator = Some(ScopeDecimator::new(channels, rate));
        }
    }

    /// Publish a status change (a no-op when it is unchanged).
    pub(crate) fn set_status(&self, status: TapStatus) {
        self.levels.send_if_modified(|state| {
            if state.status == status {
                return false;
            }
            state.status = status;
            true
        });
    }

    /// One buffer of little-endian `F32` samples (the `MAP_BUFFERS` chunk).
    /// A trailing partial sample is ignored.
    pub(crate) fn consume_bytes(&mut self, bytes: &[u8], now: Instant) {
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.clear();
        scratch.extend(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|chunk| f32::from_le_bytes(*chunk)),
        );
        self.consume(&scratch, now);
        self.scratch = scratch;
    }

    /// Interleaved samples in the negotiated layout.
    pub(crate) fn consume(&mut self, samples: &[f32], now: Instant) {
        self.decimate(samples);
        let Self {
            meter,
            seq,
            levels,
            loudness,
            channels,
            ..
        } = self;
        let mut publish = |measurement: Measurement| {
            *seq += 1;
            let stamped = Stamped {
                seq: *seq,
                at: now,
                value: measurement,
            };
            levels.send_modify(|state| {
                state.latest = Some(stamped);
                if state.status == TapStatus::Pending {
                    state.status = TapStatus::Live;
                }
            });
        };
        match meter {
            Meter::Level(level) => {
                level.push(samples, |reading| publish(Measurement::Level(reading)));
            }
            Meter::Telemetry(telemetry) => {
                telemetry.push(samples, |reductions| {
                    publish(Measurement::Telemetry(reductions));
                });
            }
            Meter::Refused => return,
        }
        if let Some(feed) = loudness
            && !feed.feed(samples, *channels, now)
        {
            tracing::debug!("loudness worker gone; this tap stops feeding it");
            *loudness = None;
        }
    }
}

impl TapRuntime {
    /// Follow the engine's scope flag, then feed the decimator.
    /// Any change of the flag since the last buffer ends
    /// the running decimator, even one lowered and raised again in between;
    /// a raised flag then starts a fresh one. Starting and stopping both
    /// clear the published slices. Only level taps decimate.
    fn decimate(&mut self, samples: &[f32]) {
        let level = matches!(self.meter, Meter::Level(_));
        // One borrow reads the flag and whether it changed, so a change
        // landing between two separate reads cannot be marked seen unnoticed.
        let (changed, flag) = {
            let flag = self.scope.selected.borrow_and_update();
            (flag.has_changed(), *flag)
        };
        let selected = level && flag;
        let running = self.scope.decimator.is_some();
        if running != selected || (changed && running) {
            self.scope.decimator = selected.then(|| ScopeDecimator::new(self.channels, self.rate));
            self.levels.send_if_modified(|state| {
                let cleared = state.scope != ScopeSlices::none();
                state.scope = ScopeSlices::none();
                cleared
            });
        }
        let Some(decimator) = &mut self.scope.decimator else {
            return;
        };
        let levels = &self.levels;
        let selected = &self.scope.selected;
        decimator.push(samples, |slice| publish_slice(levels, selected, slice));
    }
}

/// Publish one closed scope slice, unless the flag changed since the
/// callback last read it: the slice then belongs to a decimator that change
/// ended. The check runs under the levels lock, under which the
/// engine changes the flag and clears the slices
/// ([`super::plane::WatchBook::set_scope`]), so a slice is either cleared by
/// that change or never published.
pub(crate) fn publish_slice(
    levels: &watch::Sender<TapLevels>,
    selected: &watch::Receiver<bool>,
    slice: ScopeSlice,
) {
    levels.send_if_modified(|state| {
        let current = matches!(selected.has_changed(), Ok(false));
        if current {
            state.scope.push(slice);
        }
        current
    });
}

#[cfg(test)]
#[path = "tests/runtime.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/runtime_oracle.rs"]
mod oracle_tests;

#[cfg(test)]
mod impl_tests;
