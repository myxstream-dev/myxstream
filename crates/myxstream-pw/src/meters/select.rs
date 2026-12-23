//! What audiod publishes from the taps' latest readings: the
//! staleness rule, the rounding, and the per-connection `meter.selected`
//! stream, including the full frame after `meter.select`.
//!
//! These are hooks for the engine's clocks; they hold no clock of their own
//! and take `now` as a parameter.

use std::time::{Duration, Instant};

use super::dsp::{LevelReading, hundredths, round_places};
use super::runtime::{Measurement, Stamped, TapLevels};

/// A watched source whose latest reading is older than this reads as
/// silence (its tap delivered no buffers).
pub const STALE_AFTER: Duration = Duration::from_millis(100);
/// `maxLevelSelection`.
pub const MAX_SELECTION: usize = 64;
/// Decimal places in `meter.frame` and `meter.levels`.
const FRAME_PLACES: u8 = 4;

/// The level of a tap as of `now`: its latest reading, or silence when it has
/// none, it is stale, or it is not a level tap.
#[must_use]
pub fn current_level(levels: &TapLevels, now: Instant) -> LevelReading {
    match &levels.latest {
        Some(Stamped {
            at,
            value: Measurement::Level(reading),
            ..
        }) if now.saturating_duration_since(*at) <= STALE_AFTER => *reading,
        _ => LevelReading::SILENT,
    }
}

/// The three values a `LevelReading`/`MeterReading` carries, rounded to 4
/// places.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameLevel {
    pub peak: f64,
    pub rms: f64,
    pub held_peak: f64,
}

/// A tap's `meter.frame`/`meter.levels` values as of `now`.
#[must_use]
pub fn frame_level(levels: &TapLevels, now: Instant) -> FrameLevel {
    let reading = current_level(levels, now);
    FrameLevel {
        peak: round_places(reading.peak, FRAME_PLACES),
        rms: round_places(reading.rms, FRAME_PLACES),
        held_peak: round_places(reading.held_peak, FRAME_PLACES),
    }
}

/// A selected source's quantised `(peak, rms)`, in hundredths.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Quantised {
    pub peak: u8,
    pub rms: u8,
}

impl Quantised {
    /// Quantise a tap's level as of `now`.
    #[must_use]
    pub fn of(levels: &TapLevels, now: Instant) -> Self {
        let reading = current_level(levels, now);
        Self {
            peak: hundredths(reading.peak),
            rms: hundredths(reading.rms),
        }
    }

    /// The wire value of the peak (2 places).
    #[must_use]
    pub fn peak(self) -> f64 {
        f64::from(self.peak) / 100.0
    }

    /// The wire value of the RMS (2 places).
    #[must_use]
    pub fn rms(self) -> f64 {
        f64::from(self.rms) / 100.0
    }
}

/// Why a selection was refused (`-32602`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum SelectError {
    #[error("at most {MAX_SELECTION} sources may be selected")]
    TooMany,
    #[error("a source is selected twice")]
    Duplicate,
}

/// One `meter.selected` frame for one connection.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectedFrame<K> {
    pub full: bool,
    /// In selection order.
    pub readings: Vec<(K, Quantised)>,
}

/// One connection's selection and what it was last sent.
///
/// - `meter.select` replaces the selection; the next frame is full.
/// - Subscribing to `selectedLevels`, and the first tick after a dropped
///   `meter.selected` frame, also make the next frame full.
/// - Otherwise a tick sends only the sources whose quantised value differs
///   from what this connection last received, and nothing when none does.
/// - A source without a tap (its entity does not exist) is left out; when it
///   gets one, it is sent as a change.
#[derive(Clone, Debug)]
pub struct SelectedLevels<K> {
    selection: Vec<K>,
    /// What this connection last received for each source, index-aligned
    /// with `selection` (a selection has no duplicates); `None` for a source
    /// not yet sent or left out by the last tick. Empty after `select`.
    sent: Vec<Option<Quantised>>,
    full_due: bool,
}

impl<K> Default for SelectedLevels<K> {
    fn default() -> Self {
        Self {
            selection: Vec::new(),
            sent: Vec::new(),
            full_due: false,
        }
    }
}

impl<K: Clone + PartialEq> SelectedLevels<K> {
    /// `meter.select`: replace the selection (`[]` clears it).
    ///
    /// # Errors
    ///
    /// [`SelectError`] when more than [`MAX_SELECTION`] sources are given or
    /// one is given twice.
    pub fn select(&mut self, sources: Vec<K>) -> Result<(), SelectError> {
        if sources.len() > MAX_SELECTION {
            return Err(SelectError::TooMany);
        }
        if sources
            .iter()
            .enumerate()
            .any(|(index, source)| sources.iter().skip(index + 1).any(|other| other == source))
        {
            return Err(SelectError::Duplicate);
        }
        self.selection = sources;
        self.sent.clear();
        self.full_due = true;
        Ok(())
    }

    /// The stored selection (the `meter.select` result).
    #[must_use]
    pub fn selection(&self) -> &[K] {
        &self.selection
    }

    /// The connection subscribed to `selectedLevels`: the next frame is full.
    pub fn subscribed(&mut self) {
        self.full_due = true;
    }

    /// A `meter.selected` frame for this connection was dropped: the next frame is full.
    pub fn dropped(&mut self) {
        self.full_due = true;
    }

    /// One selected-levels tick (30 Hz). `level` gives a
    /// source's current quantised value, or `None` when the source has no
    /// tap.
    pub fn tick(
        &mut self,
        mut level: impl FnMut(&K) -> Option<Quantised>,
    ) -> Option<SelectedFrame<K>> {
        let full = std::mem::take(&mut self.full_due);
        let mut readings = Vec::new();
        self.sent.resize(self.selection.len(), None);
        for (source, sent) in self.selection.iter().zip(&mut self.sent) {
            let current = level(source);
            let previous = std::mem::replace(sent, current);
            let Some(value) = current else {
                continue;
            };
            if full || previous != Some(value) {
                // clone: the frame owns the source.
                readings.push((source.clone(), value));
            }
        }
        (full || !readings.is_empty()).then_some(SelectedFrame { full, readings })
    }
}

#[cfg(test)]
#[path = "tests/select.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/select_oracle.rs"]
mod oracle_tests;
