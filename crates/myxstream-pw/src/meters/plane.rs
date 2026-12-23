//! The meter plane as the engine sees it.
//!
//! The engine owns one [`MeterPlane`]. It watches and unwatches taps (the
//! [`super::watch_set::reconcile`] steps) and reads each tap's latest values
//! from `watch` receivers: the meter thread and the loudness worker publish
//! with `send`, which never blocks them, and the engine's 20/40 Hz clocks
//! read the newest value (latest wins). A lost `PipeWire` core on the meter
//! context is reported as `BackendEvent::CoreLost` to the backend's event
//! sink, like the control context's.
//!
//! The meter plane is kept apart from the backend so a meter failure never
//! affects audio.

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::sync::Arc;

use async_trait::async_trait;
use myxstream_mixer::backend::BackendEventSink;
use tokio::sync::watch;

use super::loudness::{LoudnessReading, LoudnessSink};
use super::runtime::{ScopeSlices, Stamped, TapLevels, TapStatus};
use super::tap::{MeterError, TapKey, TapKind, TapSpec};

/// The most taps watched at once. A full frame is about
/// 160 readings; the bound leaves room for the controllers' and the
/// selections' taps and stops a runaway caller.
pub const MAX_TAPS: usize = 256;

/// A tap's latest values.
#[derive(Clone, Debug)]
pub struct TapReadings {
    /// Status and the latest level or telemetry window.
    pub levels: watch::Receiver<TapLevels>,
    /// The latest loudness reading, for taps that feed the analyser.
    pub loudness: Option<watch::Receiver<Option<Stamped<LoudnessReading>>>>,
}

/// The in-process meters. The product implementation is
/// `PwMeters`; the engine's tests use a fake.
#[async_trait]
pub trait MeterPlane: Send + Debug {
    /// Start the meter thread and wait until it is connected. A failure is
    /// a lost core: the daemon exits 6.
    async fn start(&mut self, events: Arc<dyn BackendEventSink>) -> Result<(), MeterError>;
    /// Stop the meter thread (idempotent); every tap is torn down.
    async fn stop(&mut self);
    /// Watch `spec`. Watching a key again with the same spec returns its
    /// readings unchanged; with a different spec, or after the tap failed,
    /// it replaces the tap.
    ///
    /// # Errors
    ///
    /// [`MeterError::Limit`] beyond [`MAX_TAPS`] taps, or
    /// [`MeterError::Unavailable`] when the meter thread is not running.
    fn watch(&mut self, spec: TapSpec) -> Result<TapReadings, MeterError>;
    /// Stop watching `key` (a no-op when it is not watched).
    fn unwatch(&mut self, key: &TapKey);
    /// Start or stop the scope decimator of a watched level tap.
    /// Returns whether `key` is watched. A tap watched afresh (a
    /// new key, a changed spec, a replaced failed tap) starts unselected.
    fn set_scope(&mut self, key: &TapKey, selected: bool) -> bool;
    /// `resetMixLoudness`: clear the tap's loudness history.
    /// Returns whether `key` is a watched tap that feeds the analyser.
    fn reset_loudness(&mut self, key: &TapKey) -> bool;
    /// The watched taps that have not failed (the `current` side of
    /// `reconcile`). A failed tap drops out here, so the next reconcile
    /// watches it again.
    fn watched(&self) -> BTreeMap<TapKey, TapSpec>;
    /// The first non-failed device observer in key order for each sink.
    /// Pending taps are included.
    fn live_device_observers(&self) -> BTreeMap<String, TapKey> {
        device_observers(&self.watched(), |_| true)
    }
    /// The watched taps that failed, which [`MeterPlane::watched`] leaves
    /// out. A reconcile unwatches each one it no longer wants.
    /// The default suits a plane whose taps never fail.
    fn failed(&self) -> Vec<TapKey> {
        Vec::new()
    }
    /// The recorded specification for `key`, including a failed tap.
    fn spec(&self, key: &TapKey) -> Option<TapSpec> {
        self.watched().remove(key)
    }
    /// The readings of a watched tap.
    fn readings(&self, key: &TapKey) -> Option<TapReadings>;
}

fn device_observers(
    specs: &BTreeMap<TapKey, TapSpec>,
    is_live: impl Fn(&TapKey) -> bool,
) -> BTreeMap<String, TapKey> {
    let mut observers = BTreeMap::new();
    for (key, spec) in specs {
        if matches!(spec.kind(), TapKind::DeviceObserver) && is_live(key) {
            observers
                .entry(spec.target().to_owned())
                .or_insert_with(|| key.clone()); // clone: the result owns the observer's key.
        }
    }
    observers
}

/// The thread-side ends of one watched tap's channels.
#[derive(Debug)]
pub(crate) struct TapChannels {
    pub levels: watch::Sender<TapLevels>,
    pub loudness: Option<LoudnessSink>,
    pub reset: watch::Receiver<u64>,
    /// Whether the tap is scope-selected.
    pub scope: watch::Receiver<bool>,
}

#[derive(Debug)]
struct Watched {
    readings: TapReadings,
    /// The engine's end of the tap's levels, used only to clear the scope
    /// slices when the scope flag changes.
    levels: watch::Sender<TapLevels>,
    reset: watch::Sender<u64>,
    scope: watch::Sender<bool>,
}

impl Watched {
    fn failed(&self) -> bool {
        matches!(self.readings.levels.borrow().status, TapStatus::Failed(_))
    }
}

/// A watch the meter thread must carry out.
#[derive(Debug)]
pub(crate) struct NewWatch {
    pub spec: TapSpec,
    pub generation: u64,
    pub channels: TapChannels,
}

/// The engine-side record of watched taps: their specs, readings, reset
/// counters and generations. Pure; `PwMeters` forwards its decisions.
#[derive(Debug, Default)]
pub(crate) struct WatchBook {
    specs: BTreeMap<TapKey, TapSpec>,
    entries: BTreeMap<TapKey, Watched>,
    generation: u64,
}

impl WatchBook {
    /// Record a watch. Returns the readings, and the watch for the thread
    /// unless the same spec is already watched.
    pub(crate) fn watch(
        &mut self,
        spec: TapSpec,
    ) -> Result<(TapReadings, Option<NewWatch>), MeterError> {
        if self.specs.get(spec.key()) == Some(&spec)
            && let Some(watched) = self.entries.get(spec.key())
            && !watched.failed()
        {
            // clone: a second caller gets its own receivers of the same tap.
            return Ok((watched.readings.clone(), None));
        }
        if !self.specs.contains_key(spec.key()) && self.specs.len() >= MAX_TAPS {
            return Err(MeterError::Limit(MAX_TAPS));
        }
        self.generation += 1;
        let (levels_tx, levels_rx) = watch::channel(TapLevels::pending());
        let (reset_tx, reset_rx) = watch::channel(0_u64);
        let (scope_tx, scope_rx) = watch::channel(false);
        let (loudness_tx, loudness_rx) = if spec.loudness() {
            let (tx, rx) = watch::channel(None);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let readings = TapReadings {
            levels: levels_rx,
            loudness: loudness_rx,
        };
        // clone: the book and the thread each keep the key.
        let key = spec.key().clone();
        self.entries.insert(
            // clone: both maps are keyed by the tap key.
            key.clone(),
            Watched {
                // clone: the caller and the book each hold receivers.
                readings: readings.clone(),
                // clone: the book clears the scope slices that the thread publishes.
                levels: levels_tx.clone(),
                reset: reset_tx,
                scope: scope_tx,
            },
        );
        // clone: the book keeps the spec; the thread gets its own.
        self.specs.insert(key, spec.clone());
        let watch = NewWatch {
            spec,
            generation: self.generation,
            channels: TapChannels {
                levels: levels_tx,
                loudness: loudness_tx,
                reset: reset_rx,
                scope: scope_rx,
            },
        };
        Ok((readings, Some(watch)))
    }

    /// Forget a watch; returns whether it existed.
    pub(crate) fn unwatch(&mut self, key: &TapKey) -> bool {
        self.entries.remove(key);
        self.specs.remove(key).is_some()
    }

    /// Bump a loudness tap's reset counter.
    pub(crate) fn reset(&mut self, key: &TapKey) -> bool {
        let feeds = self.specs.get(key).is_some_and(TapSpec::loudness);
        match self.entries.get(key) {
            Some(watched) if feeds => {
                watched.reset.send_modify(|epoch| *epoch += 1);
                true
            }
            _ => false,
        }
    }

    /// Set a watched tap's scope flag; returns whether `key` is watched. A
    /// change of the flag also clears the published slices at once, under
    /// the levels lock, so a reader never sees a slice of the decimator the
    /// change ended ([`super::runtime::publish_slice`]).
    pub(crate) fn set_scope(&mut self, key: &TapKey, selected: bool) -> bool {
        match self.entries.get(key) {
            Some(watched) => {
                watched.levels.send_if_modified(|state| {
                    let changed = watched.scope.send_if_modified(|flag| {
                        let changed = *flag != selected;
                        *flag = selected;
                        changed
                    });
                    let cleared = changed && state.scope != ScopeSlices::none();
                    if cleared {
                        state.scope = ScopeSlices::none();
                    }
                    cleared
                });
                true
            }
            None => false,
        }
    }

    /// The watched taps that failed.
    pub(crate) fn failed(&self) -> Vec<TapKey> {
        self.entries
            .iter()
            .filter(|(_, watched)| watched.failed())
            // clone: the caller owns the keys it unwatches.
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// Every recorded watch, failed or not.
    pub(crate) fn specs(&self) -> &BTreeMap<TapKey, TapSpec> {
        &self.specs
    }

    /// The watches whose tap has not failed.
    pub(crate) fn live_specs(&self) -> BTreeMap<TapKey, TapSpec> {
        self.specs
            .iter()
            .filter(|(key, _)| self.is_live(key))
            // clone: the caller gets its own copy of the current set.
            .map(|(key, spec)| (key.clone(), spec.clone()))
            .collect()
    }

    pub(crate) fn live_device_observers(&self) -> BTreeMap<String, TapKey> {
        device_observers(&self.specs, |key| self.is_live(key))
    }

    fn is_live(&self, key: &TapKey) -> bool {
        self.entries
            .get(key)
            .is_some_and(|watched| !watched.failed())
    }

    pub(crate) fn readings(&self, key: &TapKey) -> Option<TapReadings> {
        self.entries
            .get(key)
            // clone: the caller gets its own receivers.
            .map(|watched| watched.readings.clone())
    }

    /// Forget every watch (the thread stopped).
    pub(crate) fn clear(&mut self) {
        self.specs.clear();
        self.entries.clear();
    }
}

#[cfg(test)]
#[path = "tests/plane.rs"]
mod tests;
