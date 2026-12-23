//! The loudness analyser of the virt taps
//! (`ebur128level … interval=50000000`).
//!
//! It follows gst-plugins-rs `ebur128level` as run on every `myxstream_virt_`
//! tap's pipeline. That element is built on the same `ebur128` crate: all
//! modes (`Mode::all()`), a mono stream mapped to `Channel::DualMono`, one
//! message per 50 ms of frames, `reset` clearing the whole history. This
//! module does the same, and like the element it keeps the history across
//! gaps in the audio, so a gap does not reset the integrated reading: an
//! analyser is dropped only when its tap is unwatched (no reader is left) or
//! watched again under a new generation. It runs on one worker thread fed by
//! the meter thread over a bounded channel; a full channel drops the batch
//! (and counts it), it never blocks the meter thread.

use std::collections::BTreeMap;
use std::sync::mpsc::Receiver;
use std::time::Instant;

use ebur128::{Channel, EbuR128, Mode};
use tokio::sync::watch;

use super::runtime::Stamped;
use super::tap::{MeterError, TapKey};

/// Batches per second: one analyser reading per 50 ms of frames.
const READINGS_PER_SECOND: u32 = 20;

/// Frames per analyser batch at `rate` (2,400 at 48 kHz).
#[must_use]
pub(crate) fn batch_frames(rate: u32) -> usize {
    usize::try_from((rate / READINGS_PER_SECOND).max(1)).unwrap_or(1)
}

/// What the loudness controller and `meter.frame` read.
/// A value the analyser cannot give yet (not enough audio, or silence below
/// the gate) is `None`, never a non-finite number.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LoudnessReading {
    pub momentary_lufs: Option<f64>,
    pub short_term_lufs: Option<f64>,
    pub integrated_lufs: Option<f64>,
    pub range_lu: Option<f64>,
    /// Linear true-peak amplitude per channel (one: the tap is mono).
    pub true_peak: Vec<f64>,
}

fn finite(value: Result<f64, ebur128::Error>) -> Option<f64> {
    value.ok().filter(|value| value.is_finite())
}

/// One EBU R128 analyser over a mono stream.
pub(crate) struct Loudness {
    meter: EbuR128,
}

impl std::fmt::Debug for Loudness {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Loudness")
            .field("rate", &self.meter.rate())
            .finish_non_exhaustive()
    }
}

impl Loudness {
    pub(crate) fn new(rate: u32) -> Result<Self, MeterError> {
        let analyser = |error: ebur128::Error| MeterError::Invalid(format!("loudness: {error}"));
        let mut meter = EbuR128::new(1, rate, Mode::all()).map_err(analyser)?;
        meter.set_channel(0, Channel::DualMono).map_err(analyser)?;
        Ok(Self { meter })
    }

    /// Add mono samples (finite values only; the caller sanitises).
    pub(crate) fn add(&mut self, samples: &[f32]) -> Result<(), MeterError> {
        self.meter
            .add_frames_f32(samples)
            .map_err(|error| MeterError::Invalid(format!("loudness: {error}")))
    }

    /// The `ebur128level` message fields `loudness` carries.
    pub(crate) fn reading(&self) -> LoudnessReading {
        LoudnessReading {
            momentary_lufs: finite(self.meter.loudness_momentary()),
            short_term_lufs: finite(self.meter.loudness_shortterm()),
            integrated_lufs: finite(self.meter.loudness_global()),
            range_lu: finite(self.meter.loudness_range()),
            true_peak: finite(self.meter.true_peak(0)).into_iter().collect(),
        }
    }

    /// `resetMixLoudness`: clear the integrated history.
    pub(crate) fn reset(&mut self) {
        self.meter.reset();
    }
}

/// Where one tap's loudness readings go (latest wins).
pub(crate) type LoudnessSink = watch::Sender<Option<Stamped<LoudnessReading>>>;

/// One batch of a virt tap's mono samples.
#[derive(Debug)]
pub(crate) struct LoudnessBatch {
    pub key: TapKey,
    /// Distinguishes successive watches of the same key: a new generation
    /// starts a fresh analyser.
    pub generation: u64,
    /// The tap's reset counter; an increase resets the analyser first.
    pub reset_epoch: u64,
    pub rate: u32,
    pub samples: Vec<f32>,
    pub at: Instant,
    pub sink: LoudnessSink,
}

#[derive(Debug)]
struct Entry {
    generation: u64,
    reset_epoch: u64,
    rate: u32,
    meter: Loudness,
    seq: u64,
    /// The tap's sender; once every receiver is gone the tap was unwatched.
    sink: LoudnessSink,
}

/// The worker's state: one analyser per watched virt tap.
#[derive(Debug, Default)]
pub(crate) struct LoudnessBank {
    entries: BTreeMap<TapKey, Entry>,
}

impl LoudnessBank {
    /// Analyse one batch and publish the reading.
    pub(crate) fn handle(&mut self, batch: LoudnessBatch) {
        let LoudnessBatch {
            key,
            generation,
            reset_epoch,
            rate,
            samples,
            at,
            sink,
        } = batch;
        // Unwatched taps: the plane dropped every receiver of their readings.
        self.entries.retain(|_, entry| !entry.sink.is_closed());
        let fresh = self
            .entries
            .get(&key)
            .is_none_or(|entry| entry.generation != generation || entry.rate != rate);
        if fresh {
            match Loudness::new(rate) {
                Ok(meter) => {
                    self.entries.insert(
                        // clone: the bank keys its analyser by the tap key.
                        key.clone(),
                        Entry {
                            generation,
                            reset_epoch,
                            rate,
                            meter,
                            seq: 0,
                            // clone: the entry watches the tap's sender for closure.
                            sink: sink.clone(),
                        },
                    );
                }
                Err(error) => {
                    tracing::warn!(%key, %error, "could not start the loudness analyser");
                    return;
                }
            }
        }
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        if reset_epoch != entry.reset_epoch {
            entry.meter.reset();
            entry.reset_epoch = reset_epoch;
        }
        if let Err(error) = entry.meter.add(&samples) {
            tracing::warn!(%key, %error, "loudness analysis failed for one batch");
            return;
        }
        entry.seq += 1;
        sink.send_replace(Some(Stamped {
            seq: entry.seq,
            at,
            value: entry.meter.reading(),
        }));
    }
}

/// The worker thread's body: analyse batches until every sender is gone.
pub(crate) fn run_worker(batches: &Receiver<LoudnessBatch>) {
    let mut bank = LoudnessBank::default();
    while let Ok(batch) = batches.recv() {
        bank.handle(batch);
    }
    tracing::debug!("loudness worker stopped");
}

#[cfg(test)]
#[path = "tests/loudness.rs"]
mod tests;

#[cfg(test)]
mod impl_tests;
