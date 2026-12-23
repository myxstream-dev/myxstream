//! Controller inputs and wire rows for each realtime topic.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use myxstream_ipc::codec::MethodName;
use myxstream_ipc::dto::audio::meter::{
    DuckingReading, GainReductionDb, LevelReading, LoudnessReading as WireLoudness, MeterReading,
    ScopeReading, ScopeSlice as WireSlice,
};
use myxstream_ipc::dto::audio::notifications::{
    MeterFrameParams, MeterLevelsParams, MeterScopeParams,
};
use myxstream_ipc::dto::audio::target::{BarSource, LevelSource, SelectableSource};
use myxstream_ipc::dto::audio::values::{
    DuckingDbRange, GainReductionDbRange, NonNegativeRange, NormalizationGainDbRange, ScopeValue,
    TargetId,
};
use myxstream_ipc::dto::audio::{Notification, Topic, notifications};
use myxstream_ipc::server::Hub;
use myxstream_ipc::types::{AudioId, BoundedVec, Finite, Float};
use myxstream_mixer::effect_graph::telemetry_effect_indices;
use myxstream_mixer::model::{LevelTarget, MixerModel};
use myxstream_pw::{
    Measurement, MeterPlane, SCOPE_SLICES_KEPT, ScopeSlice, ScopeSlices, Stamped, TapKey,
    TapReadings,
};

use super::reconcile::EffectLayouts;
#[cfg(feature = "bench")]
use super::reconcile::effect_layouts_for;
use super::{SelectionSlot, lock_selection, reading, seq, wire_level};
use crate::engine::Handle as EngineHandle;

const EFFECT_FRESH_FOR: Duration = Duration::from_millis(250);

pub(super) fn target_source(target: &LevelTarget) -> Result<SelectableSource, &'static str> {
    let source = level_source(target)?;
    SelectableSource::new(source).ok_or("invalid selectable meter source")
}

fn level_source(target: &LevelTarget) -> Result<LevelSource, &'static str> {
    let id = |value: &str| TargetId::new(value).map_err(|_| "invalid meter target id");
    Ok(match target {
        LevelTarget::Input { channel_id } => LevelSource::Input {
            channel_id: id(channel_id)?,
        },
        LevelTarget::Output { mix_id } => LevelSource::Output {
            mix_id: id(mix_id)?,
        },
        LevelTarget::Send { channel_id, mix_id } => LevelSource::Mix {
            channel_id: id(channel_id)?,
            mix_id: id(mix_id)?,
        },
    })
}

fn method<N: Notification>() -> Option<MethodName> {
    MethodName::new(N::NAME)
}

/// The four realtime notification names, built once when the task starts.
#[derive(Debug)]
pub(super) struct MeterMethods {
    pub(super) frame: Option<MethodName>,
    pub(super) levels: Option<MethodName>,
    pub(super) selected: Option<MethodName>,
    pub(super) scope: Option<MethodName>,
}

impl MeterMethods {
    pub(super) fn new() -> Self {
        Self {
            frame: method::<notifications::MeterFrame>(),
            levels: method::<notifications::MeterLevels>(),
            selected: method::<notifications::MeterSelected>(),
            scope: method::<notifications::MeterScope>(),
        }
    }
}

pub(super) fn wire_loudness(
    readings: &TapReadings,
    now: Instant,
    normalization_gain_db: f64,
) -> Option<WireLoudness> {
    let loudness = readings.loudness.as_ref()?.borrow().clone()?; // clone: wire conversion owns the latest analyser image after releasing the watch borrow.
    if now.saturating_duration_since(loudness.at) > myxstream_pw::STALE_AFTER {
        return None;
    }
    Some(WireLoudness {
        normalization_gain_db: Float::<NormalizationGainDbRange>::new(normalization_gain_db)?,
        momentary_lufs: loudness.value.momentary_lufs.and_then(Finite::new),
        short_term_lufs: loudness.value.short_term_lufs.and_then(Finite::new),
        integrated_lufs: loudness.value.integrated_lufs.and_then(Finite::new),
        range_lu: loudness.value.range_lu.and_then(Finite::new),
        true_peak: loudness
            .value
            .true_peak
            .into_iter()
            .reduce(f64::max)
            .and_then(Float::<NonNegativeRange>::new),
    })
}

/// Device observers are read once per tick when a mix is attached.
fn attached_device_observers(
    model: &MixerModel,
    plane: Option<&dyn MeterPlane>,
) -> BTreeMap<String, TapKey> {
    match plane {
        Some(plane) if model.mixes.iter().any(|mix| !mix.outputs.is_empty()) => {
            plane.live_device_observers()
        }
        _ => BTreeMap::new(),
    }
}

/// A `meter.levels` row for a node tap. The wire source is built only for a
/// tap with a usable reading.
fn bar_row(
    plane: Option<&dyn MeterPlane>,
    key: Option<&TapKey>,
    now: Instant,
    source: impl FnOnce() -> Option<LevelSource>,
) -> Option<LevelReading> {
    let readings = reading(plane, key?)?;
    let (peak, rms, held_peak) = wire_level(&readings, now)?;
    Some(LevelReading {
        source: BarSource::new(source()?)?,
        peak,
        rms,
        held_peak,
    })
}

/// A `meter.frame` level row for a node tap. The wire source and the
/// loudness object are built only for a tap with a usable reading.
fn frame_row(
    plane: Option<&dyn MeterPlane>,
    key: Option<&TapKey>,
    now: Instant,
    source: impl FnOnce() -> Option<LevelSource>,
    loudness: impl FnOnce(&TapReadings) -> Option<WireLoudness>,
) -> Option<MeterReading> {
    let readings = reading(plane, key?)?;
    let (peak, rms, held_peak) = wire_level(&readings, now)?;
    let source = source()?;
    MeterReading::level(source, peak, rms, held_peak, loudness(&readings)).ok()
}

/// Keys derived from the committed model, independent of the live watch set.
#[derive(Default)]
pub(super) struct DisplayTapKeys {
    model: Weak<MixerModel>,
    inputs: Vec<Option<TapKey>>,
    outputs: Vec<Option<TapKey>>,
    sends: OnceCell<Vec<Option<TapKey>>>,
}

impl DisplayTapKeys {
    pub(super) fn new(model: &MixerModel) -> Self {
        Self {
            inputs: model
                .channels
                .iter()
                .map(|channel| TapKey::input(&channel.id).ok())
                .collect(),
            outputs: model
                .mixes
                .iter()
                .map(|mix| TapKey::output(&mix.id).ok())
                .collect(),
            ..Self::default()
        }
    }

    fn for_model(&mut self, model: &Arc<MixerModel>) -> &Self {
        if !std::ptr::eq(self.model.as_ptr(), Arc::as_ptr(model)) {
            *self = Self {
                model: Arc::downgrade(model),
                ..Self::new(model)
            };
        }
        self
    }

    fn sends(&self, model: &MixerModel) -> &[Option<TapKey>] {
        self.sends.get_or_init(|| {
            model
                .cells
                .iter()
                .map(|cell| TapKey::send(&cell.channel_id, &cell.mix_id).ok())
                .collect()
        })
    }
}

pub(super) fn publish_levels(
    hub: &Hub<Topic>,
    model: &Arc<MixerModel>,
    keys: &mut DisplayTapKeys,
    plane: Option<&dyn MeterPlane>,
    method: Option<&MethodName>,
    sequence: u64,
) {
    let now = Instant::now();
    let Some(params) = build_levels(model, keys.for_model(model), plane, sequence, now) else {
        return;
    };
    if let Some(method) = method {
        hub.publish_realtime(Topic::Levels, "all", method, &params);
    }
}

fn build_levels(
    model: &MixerModel,
    keys: &DisplayTapKeys,
    plane: Option<&dyn MeterPlane>,
    sequence: u64,
    now: Instant,
) -> Option<MeterLevelsParams> {
    let mut rows = Vec::new();
    for (channel, key) in model.channels.iter().zip(&keys.inputs) {
        let source = || {
            Some(LevelSource::Input {
                channel_id: TargetId::new(&channel.id).ok()?,
            })
        };
        rows.extend(bar_row(plane, key.as_ref(), now, source));
    }
    for (mix, key) in model.mixes.iter().zip(&keys.outputs) {
        let source = || {
            Some(LevelSource::Output {
                mix_id: TargetId::new(&mix.id).ok()?,
            })
        };
        rows.extend(bar_row(plane, key.as_ref(), now, source));
    }
    let devices = attached_device_observers(model, plane);
    for mix in &model.mixes {
        let Some(output) = mix.outputs.first() else {
            continue;
        };
        let source = || {
            Some(LevelSource::Device {
                mix_id: TargetId::new(&mix.id).ok()?,
            })
        };
        let key = devices.get(output.node_name.as_str());
        rows.extend(bar_row(plane, key, now, source));
    }
    Some(MeterLevelsParams {
        seq: seq(sequence),
        readings: BoundedVec::new(rows).ok()?,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "frame publication receives the model, live plane and tick state separately"
)]
pub(super) fn publish_frame(
    hub: &Hub<Topic>,
    model: &Arc<MixerModel>,
    keys: &mut DisplayTapKeys,
    plane: Option<&dyn MeterPlane>,
    effect_layouts: &EffectLayouts,
    engine: &EngineHandle,
    method: Option<&MethodName>,
    sequence: u64,
) {
    let now = Instant::now();
    let Some(params) = build_frame(
        model,
        keys.for_model(model),
        plane,
        effect_layouts,
        engine,
        sequence,
        now,
    ) else {
        return;
    };
    if let Some(method) = method {
        hub.publish_realtime(Topic::Meters, "all", method, &params);
    }
}

fn build_frame(
    model: &MixerModel,
    keys: &DisplayTapKeys,
    plane: Option<&dyn MeterPlane>,
    effect_layouts: &EffectLayouts,
    engine: &EngineHandle,
    sequence: u64,
    now: Instant,
) -> Option<MeterFrameParams> {
    let mut rows = Vec::new();
    for (channel, key) in model.channels.iter().zip(&keys.inputs) {
        let source = || {
            Some(LevelSource::Input {
                channel_id: TargetId::new(&channel.id).ok()?,
            })
        };
        rows.extend(frame_row(plane, key.as_ref(), now, source, |_| None));
    }
    for (mix, key) in model.mixes.iter().zip(&keys.outputs) {
        let source = || {
            Some(LevelSource::Output {
                mix_id: TargetId::new(&mix.id).ok()?,
            })
        };
        let loudness =
            |readings: &TapReadings| wire_loudness(readings, now, engine.loudness_gain(&mix.id));
        rows.extend(frame_row(plane, key.as_ref(), now, source, loudness));
    }
    for (cell, key) in model.cells.iter().zip(keys.sends(model)) {
        let source = || {
            Some(LevelSource::Mix {
                channel_id: TargetId::new(&cell.channel_id).ok()?,
                mix_id: TargetId::new(&cell.mix_id).ok()?,
            })
        };
        rows.extend(frame_row(plane, key.as_ref(), now, source, |_| None));
    }
    let mut pre_fader = BTreeSet::new();
    for cell in model
        .cells
        .iter()
        .filter(|cell| cell.send_point == myxstream_mixer::model::SendPoint::Pre)
    {
        if !pre_fader.insert(cell.channel_id.as_str()) {
            continue;
        }
        let source = || {
            Some(LevelSource::InputPreFader {
                channel_id: TargetId::new(&cell.channel_id).ok()?,
            })
        };
        let key = TapKey::input_pre_fader(&cell.channel_id).ok();
        rows.extend(frame_row(plane, key.as_ref(), now, source, |_| None));
    }
    let devices = attached_device_observers(model, plane);
    for mix in &model.mixes {
        let Some(output) = mix.outputs.first() else {
            continue;
        };
        let source = || {
            Some(LevelSource::Device {
                mix_id: TargetId::new(&mix.id).ok()?,
            })
        };
        let key = devices.get(output.node_name.as_str());
        rows.extend(frame_row(plane, key, now, source, |_| None));
    }
    append_effect_rows(&mut rows, model, plane, effect_layouts, now);
    let ducking_rows = ducking_rows(model, engine);
    Some(MeterFrameParams {
        seq: seq(sequence),
        readings: BoundedVec::new(rows).ok()?,
        ducking: BoundedVec::new(ducking_rows).ok()?,
    })
}

#[cfg(feature = "bench")]
pub(crate) fn benchmark_levels(
    model: &MixerModel,
    plane: &dyn MeterPlane,
) -> Option<MeterLevelsParams> {
    let now = Instant::now();
    build_levels(model, &DisplayTapKeys::new(model), Some(plane), 1, now)
}

#[cfg(feature = "bench")]
pub(crate) fn benchmark_frame(
    model: &MixerModel,
    plane: &dyn MeterPlane,
    engine: &EngineHandle,
) -> Option<MeterFrameParams> {
    let now = Instant::now();
    build_frame(
        model,
        &DisplayTapKeys::new(model),
        Some(plane),
        &effect_layouts_for(model),
        engine,
        1,
        now,
    )
}

fn ducking_rows(model: &MixerModel, engine: &EngineHandle) -> Vec<DuckingReading> {
    model
        .cells
        .iter()
        .filter(|cell| cell.ducking.as_ref().is_some_and(|ducking| ducking.enabled))
        .filter_map(|cell| {
            Some(DuckingReading {
                channel_id: AudioId::new(&cell.channel_id).ok()?,
                mix_id: AudioId::new(&cell.mix_id).ok()?,
                gain_reduction_db: Float::<DuckingDbRange>::new(
                    engine.ducking_reduction(&cell.channel_id, &cell.mix_id),
                )?,
            })
        })
        .collect()
}

pub(super) fn append_effect_rows(
    rows: &mut Vec<MeterReading>,
    model: &MixerModel,
    plane: Option<&dyn MeterPlane>,
    effect_layouts: &EffectLayouts,
    now: Instant,
) {
    for channel in &model.channels {
        let slots = telemetry_effect_indices(&channel.effects);
        if slots.is_empty() {
            continue;
        }
        let Ok(key) = TapKey::effect(&channel.id) else {
            continue;
        };
        let latest = reading(plane, &key).and_then(|readings| {
            readings.levels.borrow().latest.clone() // clone: publication owns the sample after releasing the watch borrow.
        });
        let reductions = latest.and_then(|Stamped { at, value, .. }| {
            (now.saturating_duration_since(at) <= EFFECT_FRESH_FOR).then_some(value)
        });
        let Measurement::Telemetry(reductions) =
            reductions.unwrap_or(Measurement::Telemetry(Vec::new()))
        else {
            continue;
        };
        let layout = effect_layouts.get(&key);
        for slot in slots {
            let Some(effect) = channel.effects.get(slot) else {
                continue;
            };
            if layout
                .and_then(|layout| layout.get(&slot))
                .is_none_or(|watched_id| watched_id != &effect.id)
            {
                continue;
            }
            let reading = reductions.iter().find(|reading| reading.slot == slot);
            let available = effect.enabled && reading.is_some();
            let reduction = if available {
                reading.map_or(0.0, |reading| reading.left_db.max(reading.right_db))
            } else {
                0.0
            };
            let source = LevelSource::Effect {
                channel_id: match TargetId::new(&channel.id) {
                    Ok(id) => id,
                    Err(_) => continue,
                },
                effect_id: match TargetId::new(&effect.id) {
                    Ok(id) => id,
                    Err(_) => continue,
                },
            };
            let Some(reduction) = Float::<GainReductionDbRange>::new(reduction.clamp(0.0, 60.0))
            else {
                continue;
            };
            if let Ok(row) =
                MeterReading::effect(source, GainReductionDb::from(reduction), available)
            {
                rows.push(row);
            }
        }
    }
}

/// Per scope-selected tap, the `closed` count already sent.
pub(super) type ScopeCursors = BTreeMap<TapKey, u64>;

/// The slices a tap closed since `cursor` (its `closed` count at the
/// previous tick), at most the newest [`SCOPE_SLICES_KEPT`], oldest first,
/// with the new cursor. A count below the cursor is a restarted decimator,
/// counted from zero.
pub(super) fn new_scope_slices(cursor: Option<u64>, state: &ScopeSlices) -> (u64, Vec<ScopeSlice>) {
    let since = cursor.filter(|cursor| *cursor <= state.closed).unwrap_or(0);
    let fresh = usize::try_from(state.closed - since)
        .unwrap_or(usize::MAX)
        .min(state.len())
        .min(SCOPE_SLICES_KEPT);
    let skip = state.len() - fresh;
    (state.closed, state.iter().skip(skip).collect())
}

/// A slice on the wire: each bound rounded to 4 places.
fn wire_slice(slice: ScopeSlice) -> Option<WireSlice> {
    let bound = |value: f32| ScopeValue::round(f64::from(value));
    WireSlice::new(bound(slice.min)?, bound(slice.max)?).ok()
}

/// `meter.scope`: on the 20 Hz tick, each `scope`
/// subscriber gets, per source of its `meter.select` selection whose tap
/// closed slices since the previous tick, those slices; a frame with no
/// reading is not sent. Each tap's new slices are read once per tick.
pub(super) fn publish_scope(
    hub: &Hub<Topic>,
    plane: Option<&dyn MeterPlane>,
    method: Option<&MethodName>,
    cursors: &mut ScopeCursors,
    sequence: u64,
) {
    let subscribers: Vec<_> = hub
        .subscribers(Topic::Scope)
        .into_iter()
        .filter_map(|connection| {
            let slot = connection.slot::<SelectionSlot>()?;
            let selection = lock_selection(&slot).levels.selection().to_vec();
            Some((connection, selection))
        })
        .collect();
    let mut fresh: BTreeMap<&TapKey, Vec<WireSlice>> = BTreeMap::new();
    for key in subscribers
        .iter()
        .flat_map(|(_, selection)| selection)
        .filter_map(|source| source.key.as_ref())
    {
        if fresh.contains_key(key) {
            continue;
        }
        let Some(readings) = reading(plane, key) else {
            continue;
        };
        // A `Copy` ring: the read lock is held only for the copy.
        let state = readings.levels.borrow().scope;
        let (cursor, slices) = new_scope_slices(cursors.get(key).copied(), &state);
        if let Some(sent) = cursors.get_mut(key) {
            *sent = cursor;
        } else {
            // clone: the cursor map outlives this tick's keys.
            cursors.insert(key.clone(), cursor);
        }
        fresh.insert(key, slices.into_iter().filter_map(wire_slice).collect());
    }
    cursors.retain(|key, _| fresh.contains_key(key));
    let Some(method) = method else {
        return;
    };
    for (connection, selection) in &subscribers {
        let rows: Vec<ScopeReading> = selection
            .iter()
            .filter_map(|source| {
                let slices = fresh.get(source.key.as_ref()?)?;
                Some(ScopeReading {
                    source: target_source(&source.target).ok()?,
                    // clone: two connections may select the same source.
                    slices: BoundedVec::new(slices.clone()).ok()?,
                })
            })
            .collect();
        let Ok(readings) = BoundedVec::new(rows) else {
            continue;
        };
        let _delivery = connection.push_realtime(
            Topic::Scope,
            "scope",
            method,
            &MeterScopeParams {
                seq: seq(sequence),
                readings,
            },
        );
    }
}
