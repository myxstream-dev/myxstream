//! Pure meter DSP: 25 ms windows, peak/RMS, held peak, telemetry reduction
//! and the quantisation of what audiod publishes.
//!
//! Time is counted in frames, never read from a clock, so every rule is
//! deterministic and tested with synthetic buffers.

/// The display floor: −60 dBFS reads as 0.
pub(crate) const FLOOR_DBFS: f64 = -60.0;
/// Windows per second: 25 ms windows (`interval=25000000`).
const WINDOWS_PER_SECOND: u32 = 40;
/// Held-peak time to live, in seconds (`peak-ttl=1000000000`).
const HOLD_SECONDS: u64 = 1;
/// Held-peak fall after the hold, in published dBFS per second (golden
/// `rpc-audio-meters`): `GStreamer` `level`
/// applies its `peak-falloff=24.0` to a squared amplitude, so the published
/// `decay` falls at half the nominal rate.
const FALLOFF_DB_PER_SECOND: f64 = 12.0;
/// Scope slices per second (800 frames at 48 kHz).
const SLICES_PER_SECOND: u32 = 60;
/// The largest telemetry reduction (`clamp(−rms, 0, 60)`).
const MAX_REDUCTION_DB: f64 = 60.0;

/// Frames in one 25 ms window at `rate` (1,200 at 48 kHz); at least 1.
#[must_use]
pub(crate) fn window_frames(rate: u32) -> u32 {
    (rate / WINDOWS_PER_SECOND).max(1)
}

/// An amplitude in dBFS; silence and non-finite input are `−∞`.
fn amplitude_db(amplitude: f64) -> f64 {
    if amplitude > 0.0 && amplitude.is_finite() {
        20.0 * amplitude.log10()
    } else {
        f64::NEG_INFINITY
    }
}

/// Clamp a dBFS value to the display range `[−60, 0]`.
fn clamp_dbfs(db: f64) -> f64 {
    if db.is_nan() {
        FLOOR_DBFS
    } else {
        db.clamp(FLOOR_DBFS, 0.0)
    }
}

/// Map a clamped dBFS value to the unit range: `(dB + 60) / 60`.
fn unit(db: f64) -> f64 {
    ((clamp_dbfs(db) - FLOOR_DBFS) / -FLOOR_DBFS).clamp(0.0, 1.0)
}

/// One published level reading: unit values for clients, dBFS values for
/// the controllers (the ducking detector reads `rms_dbfs`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LevelReading {
    pub peak: f64,
    pub rms: f64,
    pub held_peak: f64,
    pub peak_dbfs: f64,
    pub rms_dbfs: f64,
    pub held_peak_dbfs: f64,
}

impl LevelReading {
    /// Silence: every member at the floor (the reading of a stale tap).
    pub const SILENT: Self = Self {
        peak: 0.0,
        rms: 0.0,
        held_peak: 0.0,
        peak_dbfs: FLOOR_DBFS,
        rms_dbfs: FLOOR_DBFS,
        held_peak_dbfs: FLOOR_DBFS,
    };

    /// A reading from dBFS values, each clamped to `[−60, 0]`.
    #[must_use]
    pub fn from_dbfs(peak_dbfs: f64, rms_dbfs: f64, held_peak_dbfs: f64) -> Self {
        let (peak_dbfs, rms_dbfs, held_peak_dbfs) = (
            clamp_dbfs(peak_dbfs),
            clamp_dbfs(rms_dbfs),
            clamp_dbfs(held_peak_dbfs),
        );
        Self {
            peak: unit(peak_dbfs),
            rms: unit(rms_dbfs),
            held_peak: unit(held_peak_dbfs),
            peak_dbfs,
            rms_dbfs,
            held_peak_dbfs,
        }
    }
}

/// Peak and RMS amplitude of one channel over one window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ChannelStats {
    /// The largest absolute sample.
    pub peak: f64,
    /// The root mean square of the window's samples.
    pub rms: f64,
}

/// Accumulates interleaved `F32` samples into complete windows.
///
/// A window closes after exactly `window` frames, whatever the buffer
/// boundaries are. A non-finite sample counts as silence, so the cadence
/// never drifts on bad input.
#[derive(Clone, Debug)]
pub(crate) struct Windows {
    channels: usize,
    window: u32,
    frames: u32,
    /// The channel the next sample belongs to.
    channel: usize,
    peak: Vec<f64>,
    sum_squares: Vec<f64>,
    stats: Vec<ChannelStats>,
}

impl Windows {
    /// `channels` is at least 1; `window` is at least 1 frame.
    pub(crate) fn new(channels: usize, window: u32) -> Self {
        let channels = channels.max(1);
        Self {
            channels,
            window: window.max(1),
            frames: 0,
            channel: 0,
            peak: vec![0.0; channels],
            sum_squares: vec![0.0; channels],
            stats: vec![ChannelStats::default(); channels],
        }
    }

    pub(crate) fn window(&self) -> u32 {
        self.window
    }

    /// Add interleaved samples; `on_window` runs once per completed window
    /// with one [`ChannelStats`] per channel. A trailing partial frame is
    /// carried into the next call.
    pub(crate) fn push(&mut self, samples: &[f32], on_window: impl FnMut(&[ChannelStats])) {
        if self.channels == 1 {
            self.push_mono(samples, on_window);
        } else {
            self.push_interleaved(samples, on_window);
        }
    }

    /// The mono path (every level tap): the same per-sample operations in
    /// the same order as [`Self::push_interleaved`], so every window is bit
    /// for bit the same, but run to each window boundary with local
    /// accumulators instead of per-sample channel and bounds bookkeeping.
    /// The sum stays sequential: reordering it would change its bits.
    fn push_mono(&mut self, mut samples: &[f32], mut on_window: impl FnMut(&[ChannelStats])) {
        let Self {
            window,
            frames,
            peak,
            sum_squares,
            stats,
            ..
        } = self;
        let (Some(peak), Some(sum)) = (peak.first_mut(), sum_squares.first_mut()) else {
            return;
        };
        let (mut run_peak, mut run_sum) = (*peak, *sum);
        while !samples.is_empty() {
            let room = usize::try_from(window.saturating_sub(*frames)).unwrap_or(usize::MAX);
            let (run, rest) = samples.split_at(room.min(samples.len()));
            samples = rest;
            for &sample in run {
                let value = if sample.is_finite() {
                    f64::from(sample)
                } else {
                    0.0
                };
                run_peak = run_peak.max(value.abs());
                run_sum += value * value;
            }
            // `run` is at most `window - frames` long, so `frames` never passes `window`.
            *frames += u32::try_from(run.len()).unwrap_or(u32::MAX);
            if *frames < *window {
                continue;
            }
            if let Some(first) = stats.first_mut() {
                *first = ChannelStats {
                    peak: run_peak,
                    rms: (run_sum / f64::from(*window)).sqrt(),
                };
            }
            run_peak = 0.0;
            run_sum = 0.0;
            *frames = 0;
            on_window(stats);
        }
        *peak = run_peak;
        *sum = run_sum;
    }

    /// The general interleaved path (telemetry, or a level tap negotiated
    /// with more than one channel).
    fn push_interleaved(&mut self, samples: &[f32], mut on_window: impl FnMut(&[ChannelStats])) {
        for &sample in samples {
            let value = if sample.is_finite() {
                f64::from(sample)
            } else {
                0.0
            };
            if let (Some(peak), Some(sum)) = (
                self.peak.get_mut(self.channel),
                self.sum_squares.get_mut(self.channel),
            ) {
                *peak = peak.max(value.abs());
                *sum += value * value;
            }
            self.channel += 1;
            if self.channel < self.channels {
                continue;
            }
            self.channel = 0;
            self.frames += 1;
            if self.frames < self.window {
                continue;
            }
            let frames = f64::from(self.window);
            for ((stats, peak), sum) in self
                .stats
                .iter_mut()
                .zip(&mut self.peak)
                .zip(&mut self.sum_squares)
            {
                *stats = ChannelStats {
                    peak: *peak,
                    rms: (*sum / frames).sqrt(),
                };
                *peak = 0.0;
                *sum = 0.0;
            }
            self.frames = 0;
            on_window(&self.stats);
        }
    }
}

/// The held peak: it follows any peak at or above it, holds for 1 s, then
/// falls 12 dB/s from the held value until a new peak reaches it.
/// Age is counted in frames.
#[derive(Clone, Debug)]
pub(crate) struct HeldPeak {
    rate: u32,
    /// The current held value, dBFS (floored at −60).
    db: f64,
    /// The value the falloff starts from.
    base_db: f64,
    /// Frames since `base_db` was set.
    age: u64,
}

impl HeldPeak {
    pub(crate) fn new(rate: u32) -> Self {
        Self {
            rate: rate.max(1),
            db: FLOOR_DBFS,
            base_db: FLOOR_DBFS,
            age: 0,
        }
    }

    /// Advance by one window of `frames` whose peak was `peak_db`; returns
    /// the held value. As the `GStreamer` `level` element does, the falloff is applied
    /// first and a peak equal to the (fallen) held value re-arms the hold.
    pub(crate) fn update(&mut self, peak_db: f64, frames: u32) -> f64 {
        let peak_db = peak_db.max(FLOOR_DBFS);
        self.age = self.age.saturating_add(u64::from(frames));
        let hold = u64::from(self.rate).saturating_mul(HOLD_SECONDS);
        if self.age > hold {
            #[expect(
                clippy::cast_precision_loss,
                reason = "frame counts stay far below 2^52 for any realistic uptime"
            )]
            let seconds = (self.age - hold) as f64 / f64::from(self.rate);
            self.db = (self.base_db - FALLOFF_DB_PER_SECOND * seconds).max(FLOOR_DBFS);
        }
        if peak_db >= self.db {
            self.db = peak_db;
            self.base_db = peak_db;
            self.age = 0;
        }
        self.db
    }
}

/// A level tap's state: channel 0 of each window, plus the held peak.
#[derive(Clone, Debug)]
pub(crate) struct LevelMeter {
    windows: Windows,
    held: HeldPeak,
}

impl LevelMeter {
    pub(crate) fn new(channels: usize, rate: u32) -> Self {
        Self {
            windows: Windows::new(channels, window_frames(rate)),
            held: HeldPeak::new(rate),
        }
    }

    /// Add samples; `on_reading` runs once per completed window. Level taps
    /// are mono, so channel 0 is the tapped node's left channel.
    pub(crate) fn push(&mut self, samples: &[f32], mut on_reading: impl FnMut(LevelReading)) {
        let Self { windows, held } = self;
        let window = windows.window();
        windows.push(samples, |stats| {
            let first = stats.first().copied().unwrap_or_default();
            let peak_db = amplitude_db(first.peak);
            let held_db = held.update(peak_db, window);
            on_reading(LevelReading::from_dbfs(
                peak_db,
                amplitude_db(first.rms),
                held_db,
            ));
        });
    }
}

/// Frames in one scope slice at `rate` (800 at 48 kHz); at least 1.
#[must_use]
pub fn slice_frames(rate: u32) -> u32 {
    (rate / SLICES_PER_SECOND).max(1)
}

/// One scope slice: the smallest and the largest signed sample of channel
/// 0 over [`slice_frames`] frames, each clamped to −1…1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScopeSlice {
    pub min: f32,
    pub max: f32,
}

/// The scope decimator a scope-selected level tap keeps beside its 25 ms
/// window. It reads channel 0 of interleaved `F32`
/// samples, counts a non-finite sample as 0, and closes one slice every
/// [`slice_frames`] frames whatever the buffer boundaries are, so the slices
/// are phase-locked to the tap's sample clock. It does no smoothing,
/// scaling or gain: min and max are measurements.
#[derive(Clone, Debug)]
pub struct ScopeDecimator {
    channels: usize,
    slice: u32,
    frames: u32,
    /// The channel the next sample belongs to.
    channel: usize,
    min: f32,
    max: f32,
}

impl ScopeDecimator {
    /// A decimator for `channels` interleaved channels (at least 1) at
    /// `rate`, starting a fresh slice.
    #[must_use]
    pub fn new(channels: usize, rate: u32) -> Self {
        Self {
            channels: channels.max(1),
            slice: slice_frames(rate),
            frames: 0,
            channel: 0,
            min: f32::INFINITY,
            max: f32::NEG_INFINITY,
        }
    }

    /// Add interleaved samples; `on_slice` runs once per closed slice. A
    /// partial slice is carried into the next call.
    pub fn push(&mut self, samples: &[f32], mut on_slice: impl FnMut(ScopeSlice)) {
        for &sample in samples {
            if self.channel == 0 {
                let value = if sample.is_finite() {
                    sample.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                self.min = self.min.min(value);
                self.max = self.max.max(value);
            }
            self.channel += 1;
            if self.channel < self.channels {
                continue;
            }
            self.channel = 0;
            self.frames += 1;
            if self.frames < self.slice {
                continue;
            }
            on_slice(ScopeSlice {
                min: self.min,
                max: self.max,
            });
            self.frames = 0;
            self.min = f32::INFINITY;
            self.max = f32::NEG_INFINITY;
        }
    }
}

/// One telemetry slot's gain reduction, in dB per side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlotReduction {
    /// The effect's index in the channel's chain.
    pub slot: usize,
    pub left_db: f64,
    pub right_db: f64,
}

/// Gain reduction from the RMS of a DC-encoded `rlm` multiplier channel:
/// `clamp(−rms_dB, 0, 60)`.
#[must_use]
pub(crate) fn reduction_db(rms: f64) -> f64 {
    let db = amplitude_db(rms);
    if db.is_finite() {
        (-db).clamp(0.0, MAX_REDUCTION_DB)
    } else {
        MAX_REDUCTION_DB
    }
}

/// An effect-telemetry tap: channels 0–1 are acoustic and ignored; each
/// following pair carries one slot's left and right multiplier.
#[derive(Clone, Debug)]
pub(crate) struct TelemetryMeter {
    windows: Windows,
    slots: Vec<usize>,
}

impl TelemetryMeter {
    /// The layout is `2 + 2·slots.len()` channels.
    pub(crate) fn new(slots: Vec<usize>, rate: u32) -> Self {
        let channels = 2 + 2 * slots.len();
        Self {
            windows: Windows::new(channels, window_frames(rate)),
            slots,
        }
    }

    /// Add samples; `on_reading` runs once per completed window with every
    /// slot's reduction from that window (both sides always pair up).
    pub(crate) fn push(&mut self, samples: &[f32], mut on_reading: impl FnMut(Vec<SlotReduction>)) {
        let Self { windows, slots } = self;
        windows.push(samples, |stats| {
            let reductions = slots
                .iter()
                .zip(stats.get(2..).unwrap_or_default().as_chunks::<2>().0)
                .map(|(slot, [left, right])| SlotReduction {
                    slot: *slot,
                    left_db: reduction_db(left.rms),
                    right_db: reduction_db(right.rms),
                })
                .collect();
            on_reading(reductions);
        });
    }
}

/// Round `value` to `places` decimal places (4 for `meter.frame`
/// and `meter.levels`, 2 for `meter.selected`). Non-finite input is 0.
#[must_use]
pub(crate) fn round_places(value: f64, places: u8) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    let scale = 10_f64.powi(i32::from(places));
    let rounded = (value * scale).round() / scale;
    // Never publish a negative zero.
    rounded + 0.0
}

/// A unit value quantised to hundredths, 0…100.
#[must_use]
pub(crate) fn hundredths(value: f64) -> u8 {
    let scaled = (round_places(value, 2) * 100.0).round().clamp(0.0, 100.0);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 0..=100 just above"
    )]
    let quantised = scaled as u8;
    quantised
}

#[cfg(test)]
#[path = "tests/dsp.rs"]
mod tests;

#[cfg(test)]
mod impl_tests;
