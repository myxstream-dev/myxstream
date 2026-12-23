//! Meter-driven ducking and loudness controllers.
//!
//! These are deliberately pure state machines. The engine actor supplies its
//! monotonic clock, feeds the latest merged-meter readings, and serialises the
//! returned backend writes through the one mutation slot. Inputs arrive via
//! the engine's bounded latest-value image, while per-cell writes coalesce.

use std::collections::{BTreeSet, HashMap};

use myxstream_core::limits::MAX_INPUT_CHANNELS;
use myxstream_mixer::model::{Cell, DuckingConfig, LoudnessConfig, LoudnessMode, Mix};

const METER_FLOOR_DBFS: f64 = -60.0;
const DUCK_STALE_SECONDS: f64 = 0.25;
const DUCK_HYSTERESIS_DB: f64 = 3.0;
const DUCK_WRITE_EPSILON_DB: f64 = 0.1;
const LOUDNESS_STALE_SECONDS: f64 = 2.0;
const SILENCE_GATE_LUFS: f64 = -45.0;
const LOUDNESS_DEADBAND_LU: f64 = 0.2;
const LOUDNESS_WRITE_EPSILON_DB: f64 = 0.05;

pub(crate) type CellKey = (String, String);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LoudnessSample {
    pub(crate) momentary_lufs: Option<f64>,
    pub(crate) short_term_lufs: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct DuckEnvelope {
    reduction_db: f64,
    reported_db: f64,
    detector_active: bool,
    hold_until: f64,
    last_step: f64,
}

impl DuckEnvelope {
    const fn new(now: f64) -> Self {
        Self {
            reduction_db: 0.0,
            reported_db: -1.0,
            detector_active: false,
            hold_until: 0.0,
            last_step: now,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct DuckingController {
    configs: Vec<(CellKey, DuckingConfig)>,
    envelopes: HashMap<CellKey, DuckEnvelope>,
    meters: HashMap<String, (f64, f64)>,
    pending_dry: BTreeSet<CellKey>,
}

impl DuckingController {
    pub(crate) fn sync(&mut self, cells: &[Cell], now: f64) {
        if self.synced_with(cells) {
            return;
        }
        let configs: Vec<_> = cells
            .iter()
            .filter_map(|cell| {
                cell.ducking.as_ref().map(|ducking| {
                    (
                        (
                            cell.channel_id.clone(), // clone: the controller owns its channel key.
                            cell.mix_id.clone(),     // clone: the controller owns its mix key.
                        ),
                        ducking.clone(), // clone: controller configuration is independent of the model.
                    )
                })
            })
            .collect();
        let wanted: BTreeSet<_> = configs
            .iter()
            .map(|(key, _)| key.clone()) // clone: the membership set owns stable keys.
            .collect();
        let removed: Vec<_> = self
            .configs
            .iter()
            .map(|(key, _)| key)
            .filter(|key| !wanted.contains(*key))
            .cloned()
            .collect();
        for key in removed {
            if self
                .envelopes
                .get(&key)
                .is_some_and(|state| state.reduction_db > 0.0)
            {
                self.pending_dry.insert(key.clone()); // clone: the dry write survives envelope removal.
            }
            self.envelopes.remove(&key);
        }
        self.configs = configs;
        for (key, _) in &self.configs {
            self.envelopes
                .entry(key.clone()) // clone: each envelope owns its cell key.
                .or_insert_with(|| DuckEnvelope::new(now));
        }
    }

    /// Whether `cells` carry bit for bit the configurations of the last sync, in
    /// the same order. Syncing them again would change nothing: `configs`
    /// is set only by `sync`, which gives every configured cell an envelope
    /// that only a later `sync` removes.
    fn synced_with(&self, cells: &[Cell]) -> bool {
        let mut wanted = cells
            .iter()
            .filter_map(|cell| cell.ducking.as_ref().map(|ducking| (cell, ducking)));
        self.configs.iter().all(|((channel_id, mix_id), config)| {
            wanted.next().is_some_and(|(cell, ducking)| {
                cell.channel_id == *channel_id
                    && cell.mix_id == *mix_id
                    && same_ducking(ducking, config)
            })
        }) && wanted.next().is_none()
    }

    pub(crate) fn ingest(&mut self, channel_id: &str, rms_dbfs: f64, muted: bool, now: f64) {
        let value = if muted {
            METER_FLOOR_DBFS
        } else {
            rms_dbfs.clamp(METER_FLOOR_DBFS, 0.0)
        };
        if let Some(reading) = self.meters.get_mut(channel_id) {
            *reading = (value, now);
        } else {
            self.meters.insert(channel_id.to_owned(), (value, now));
        }
    }

    /// Reclaim readings left by channel churn while keeping any reading a
    /// returning trigger could still use.
    pub(crate) fn prune_expired_readings(&mut self, now: f64) {
        if self.meters.len() > MAX_INPUT_CHANNELS {
            self.meters
                .retain(|_, (_, seen)| now - *seen <= DUCK_STALE_SECONDS);
        }
    }

    pub(crate) fn reduction_for(&self, channel_id: &str, mix_id: &str) -> f64 {
        // A scan of at most 64 cells finds the key without building one.
        self.envelopes
            .iter()
            .find(|((channel, mix), _)| channel == channel_id && mix == mix_id)
            .map_or(0.0, |(_, state)| state.reduction_db)
    }

    /// Whether `published` is exactly the reduction telemetry for `cells`:
    /// one entry per cell with ducking, keyed by cell, holding its current
    /// reduction. Answers without building that map: published keys are
    /// distinct, so with equal counts a match for every published entry
    /// pairs each with its own cell.
    #[expect(
        clippy::float_cmp,
        reason = "telemetry is replaced on any exact change of a value, as map equality does"
    )]
    pub(crate) fn reductions_match(
        &self,
        cells: &[Cell],
        published: &HashMap<CellKey, f64>,
    ) -> bool {
        cells.iter().filter(|cell| cell.ducking.is_some()).count() == published.len()
            && published.iter().all(|((channel_id, mix_id), reduction)| {
                cells.iter().any(|cell| {
                    cell.ducking.is_some()
                        && cell.channel_id == *channel_id
                        && cell.mix_id == *mix_id
                }) && self.reduction_for(channel_id, mix_id) == *reduction
            })
    }

    #[expect(
        clippy::float_cmp,
        reason = "the envelope reports its exact clamped endpoints"
    )]
    pub(crate) fn step(&mut self, now: f64) -> Vec<(CellKey, f64)> {
        let mut writes = self
            .pending_dry
            .iter()
            .cloned()
            .map(|key| (key, 0.0))
            .collect::<Vec<_>>();
        self.pending_dry.clear();
        for (key, config) in &self.configs {
            let Some(state) = self.envelopes.get_mut(key) else {
                continue;
            };
            let elapsed = (now - state.last_step).max(0.0);
            state.last_step = now;
            let (measured, seen) = self
                .meters
                .get(&config.trigger_channel_id)
                .copied()
                .unwrap_or((METER_FLOOR_DBFS, f64::NEG_INFINITY));
            let level = if now - seen <= DUCK_STALE_SECONDS {
                measured
            } else {
                METER_FLOOR_DBFS
            };
            if config.enabled && level >= config.threshold_dbfs {
                state.detector_active = true;
                state.hold_until = 0.0;
            } else if !config.enabled || level <= config.threshold_dbfs - DUCK_HYSTERESIS_DB {
                if state.detector_active {
                    state.hold_until = now + seconds(config.hold_ms);
                }
                state.detector_active = false;
            }
            let target = if config.enabled && (state.detector_active || now < state.hold_until) {
                config.attenuation_db
            } else {
                0.0
            };
            if target > state.reduction_db {
                let rate = config.attenuation_db / seconds(config.attack_ms);
                state.reduction_db = target.min(state.reduction_db + rate * elapsed);
            } else if target < state.reduction_db {
                let rate = config.attenuation_db / seconds(config.release_ms);
                state.reduction_db = target.max(state.reduction_db - rate * elapsed);
            }
            state.reduction_db = state.reduction_db.clamp(0.0, config.attenuation_db);
            let endpoint = state.reduction_db == 0.0 || state.reduction_db == config.attenuation_db;
            if (state.reduction_db - state.reported_db).abs() >= DUCK_WRITE_EPSILON_DB
                || (endpoint && state.reduction_db != state.reported_db)
            {
                state.reported_db = state.reduction_db;
                writes.push((key.clone(), state.reduction_db)); // clone: backend writes own their key.
            }
        }
        writes
    }

    pub(crate) fn retry(&mut self, key: &CellKey) {
        if let Some(state) = self.envelopes.get_mut(key) {
            state.reported_db = -1.0;
        }
    }

    /// Whether [`Self::step`] would return no write and change nothing: no
    /// cell is configured and no dry write is pending.
    pub(crate) fn is_idle(&self) -> bool {
        self.configs.is_empty() && self.pending_dry.is_empty()
    }

    /// Stopping writes unity only for cells which are currently reduced.
    pub(crate) fn stop(&mut self) -> Vec<CellKey> {
        let mut writes = Vec::new();
        for (key, state) in &mut self.envelopes {
            if state.reduction_db > 0.0 {
                writes.push(key.clone()); // clone: shutdown owns the dry-write key.
                state.reduction_db = 0.0;
                state.reported_db = 0.0;
            }
        }
        writes.sort();
        writes
    }
}

/// Bit-exact equality of two ducking configurations, for skipping a sync:
/// `-0.0` and `0.0` differ here (the envelope passes the sign through to the
/// published reductions, whose encoding keeps it), so a sync that would
/// change a sign is never skipped. The destructuring is exhaustive, so a new
/// field fails to compile until it is compared.
fn same_ducking(left: &DuckingConfig, right: &DuckingConfig) -> bool {
    let DuckingConfig {
        trigger_channel_id,
        enabled,
        threshold_dbfs,
        attenuation_db,
        attack_ms,
        hold_ms,
        release_ms,
    } = left;
    *trigger_channel_id == right.trigger_channel_id
        && *enabled == right.enabled
        && threshold_dbfs.to_bits() == right.threshold_dbfs.to_bits()
        && attenuation_db.to_bits() == right.attenuation_db.to_bits()
        && *attack_ms == right.attack_ms
        && *hold_ms == right.hold_ms
        && *release_ms == right.release_ms
}

/// Bit-exact equality of two loudness configurations, for skipping a sync,
/// as [`same_ducking`].
fn same_loudness(left: &LoudnessConfig, right: &LoudnessConfig) -> bool {
    let LoudnessConfig { target_lufs, mode } = left;
    target_lufs.to_bits() == right.target_lufs.to_bits() && *mode == right.mode
}

fn seconds(milliseconds: i64) -> f64 {
    // Validated ducking durations are positive and at most 5,000 ms, so this
    // narrowing conversion is exact and cannot take the fallback branch.
    f64::from(u32::try_from(milliseconds).unwrap_or_default()) / 1_000.0
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct LoudnessState {
    gain_db: f64,
    reported_db: f64,
    reading: Option<LoudnessSample>,
    seen_at: f64,
    stepped_at: f64,
}

impl LoudnessState {
    const fn new(now: f64) -> Self {
        Self {
            gain_db: 0.0,
            reported_db: 0.0,
            reading: None,
            seen_at: f64::NEG_INFINITY,
            stepped_at: now,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct LoudnessController {
    configs: Vec<(String, LoudnessConfig)>,
    states: HashMap<String, LoudnessState>,
}

impl LoudnessController {
    pub(crate) fn sync(&mut self, mixes: &[Mix], now: f64) {
        if self.synced_with(mixes) {
            return;
        }
        self.configs = mixes
            .iter()
            .filter_map(|mix| {
                mix.loudness.as_ref().map(|config| {
                    (
                        mix.id.clone(), // clone: the controller owns the mix key.
                        config.clone(), // clone: controller configuration is independent of the model.
                    )
                })
            })
            .collect();
        let wanted: BTreeSet<_> = self
            .configs
            .iter()
            .map(|(id, _)| id.clone()) // clone: the membership set owns stable keys.
            .collect();
        self.states.retain(|id, _| wanted.contains(id));
        for (id, _) in &self.configs {
            self.states
                .entry(id.clone()) // clone: each state owns its mix key.
                .or_insert_with(|| LoudnessState::new(now));
        }
    }

    /// Whether `mixes` carry bit for bit the configurations of the last sync, in
    /// the same order. Syncing them again would change nothing: `sync` and
    /// `reset_all` keep one state for each configured mix and no other.
    fn synced_with(&self, mixes: &[Mix]) -> bool {
        let mut wanted = mixes
            .iter()
            .filter_map(|mix| mix.loudness.as_ref().map(|config| (mix, config)));
        self.configs.iter().all(|(mix_id, config)| {
            wanted
                .next()
                .is_some_and(|(mix, loudness)| mix.id == *mix_id && same_loudness(loudness, config))
        }) && wanted.next().is_none()
    }

    pub(crate) fn reset_all(&mut self, now: f64) {
        self.states.clear();
        for (id, _) in &self.configs {
            self.states.insert(id.clone(), LoudnessState::new(now)); // clone: reset states own keys.
        }
    }

    pub(crate) fn ingest(&mut self, mix_id: &str, reading: LoudnessSample, now: f64) {
        if let Some(state) = self.states.get_mut(mix_id) {
            state.reading = Some(reading);
            state.seen_at = now;
        }
    }

    pub(crate) fn gain_for(&self, mix_id: &str) -> f64 {
        self.states.get(mix_id).map_or(0.0, |state| state.gain_db)
    }

    /// Whether `published` is exactly the gain telemetry for `mixes`: one
    /// entry per mix with loudness, keyed by mix id, holding its current
    /// gain. Answers without building that map: published keys are
    /// distinct, so with equal counts a match for every published entry
    /// pairs each with its own mix.
    #[expect(
        clippy::float_cmp,
        reason = "telemetry is replaced on any exact change of a value, as map equality does"
    )]
    pub(crate) fn gains_match(&self, mixes: &[Mix], published: &HashMap<String, f64>) -> bool {
        mixes.iter().filter(|mix| mix.loudness.is_some()).count() == published.len()
            && published.iter().all(|(mix_id, gain)| {
                mixes
                    .iter()
                    .any(|mix| mix.loudness.is_some() && mix.id == *mix_id)
                    && self.gain_for(mix_id) == *gain
            })
    }

    pub(crate) fn force_unity(&mut self, mix_id: &str) {
        if let Some(state) = self.states.get_mut(mix_id) {
            state.gain_db = 0.0;
            state.reported_db = 0.0;
        }
    }

    pub(crate) fn step(&mut self, now: f64) -> Vec<(String, f64)> {
        let mut writes = Vec::new();
        for (mix_id, config) in &self.configs {
            let Some(state) = self.states.get_mut(mix_id) else {
                continue;
            };
            let elapsed = (now - state.stepped_at).max(0.0);
            state.stepped_at = now;
            if config.mode == LoudnessMode::Off {
                state.gain_db = 0.0;
            } else if let Some(reading) = state.reading
                && now - state.seen_at <= LOUDNESS_STALE_SECONDS
                && reading
                    .momentary_lufs
                    .is_some_and(|value| value >= SILENCE_GATE_LUFS)
                && let Some(short_term) = reading.short_term_lufs
            {
                let error = config.target_lufs - short_term;
                if error.abs() > LOUDNESS_DEADBAND_LU {
                    let (limit, rate) = match config.mode {
                        LoudnessMode::Gentle => (3.0, 0.5),
                        LoudnessMode::Strict => (9.0, 1.0),
                        LoudnessMode::Off => (0.0, 0.0),
                    };
                    let movement = error.clamp(-rate * elapsed, rate * elapsed);
                    state.gain_db = (state.gain_db + movement).clamp(-limit, limit);
                }
            }
            if (state.gain_db - state.reported_db).abs() >= LOUDNESS_WRITE_EPSILON_DB {
                state.reported_db = state.gain_db;
                writes.push((mix_id.clone(), state.gain_db)); // clone: backend writes own their key.
            }
        }
        writes
    }

    pub(crate) fn retry(&mut self, mix_id: &str) {
        if let Some(state) = self.states.get_mut(mix_id) {
            state.reported_db = f64::INFINITY;
        }
    }
}

#[cfg(test)]
mod sync_props;

#[cfg(test)]
mod telemetry_props;

#[cfg(test)]
mod tests;
