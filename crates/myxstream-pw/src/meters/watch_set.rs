//! Which taps run: a pure function of the committed model, what the
//! connections subscribe to and select, and two graph queries the engine
//! makes through the backend reader (`ExistingNodes`, sink `NodeGenerations`).
//!
//! The engine recomputes it on every subscription change,
//! `meter.select`, connection close and channel, mix, route or stream
//! commit, and hands the result to [`reconcile`].

use std::collections::{BTreeMap, BTreeSet};

use myxstream_mixer::effect_graph::telemetry_effect_indices;
use myxstream_mixer::model::{LevelTarget, LoudnessMode, MixerModel, SendPoint};

use super::tap::{MeterError, TapKey, TapSpec};

/// What the connections want, summed over every connection.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeterDemand {
    /// Some connection subscribes to `meters` (the GUI, `meter.frame`).
    pub meters: bool,
    /// Some connection subscribes to `levels` (the bar, `meter.levels`).
    pub levels: bool,
    /// The union of the selections of connections subscribed to
    /// `selectedLevels` (the deckd peer, `meter.selected`).
    pub selected: Vec<LevelTarget>,
    /// The union of the selections of connections subscribed to `scope`
    /// (the Audio Desk Scope, `meter.scope`).
    pub scope: Vec<LevelTarget>,
}

/// The wanted taps, and what was left out and why.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WatchSet {
    pub taps: BTreeMap<TapKey, TapSpec>,
    /// Attached mixes whose sink reports no serial (skipped
    /// and counted).
    pub missing_serial: usize,
    /// Wanted taps whose target is not in the graph (logged).
    pub absent: Vec<TapKey>,
    /// The wanted taps that decimate for `meter.scope`.
    pub scope: BTreeSet<TapKey>,
}

impl WatchSet {
    fn add(&mut self, spec: Result<TapSpec, MeterError>) {
        match spec {
            Ok(spec) => {
                // clone: the set is keyed by the spec's own key.
                self.taps.insert(spec.key().clone(), spec);
            }
            Err(error) => tracing::warn!(%error, "not metering an entity with an unusable name"),
        }
    }
}

/// The inputs from the graph, read through the backend reader.
#[derive(Clone, Copy, Debug)]
pub struct GraphView<'a> {
    /// `ExistingNodes`; `None` skips gating this round.
    pub existing: Option<&'a BTreeSet<String>>,
    /// Sink `NodeGenerations`: bound device `node.name` → `object.serial`.
    pub sink_serials: &'a BTreeMap<String, String>,
}

/// Compute the wanted taps.
#[must_use]
pub fn watch_set(model: &MixerModel, demand: &MeterDemand, graph: GraphView<'_>) -> WatchSet {
    let mut set = WatchSet::default();
    let display = demand.meters || demand.levels;

    // Always: the controllers need these.
    for cell in &model.cells {
        if let Some(ducking) = cell.ducking.as_ref().filter(|ducking| ducking.enabled) {
            set.add(TapSpec::input(&ducking.trigger_channel_id));
        }
    }
    for mix in &model.mixes {
        if mix
            .loudness
            .as_ref()
            .is_some_and(|loudness| loudness.mode != LoudnessMode::Off)
        {
            set.add(TapSpec::output(&mix.id));
        }
    }

    if display {
        for channel in &model.channels {
            set.add(TapSpec::input(&channel.id));
        }
        for cell in model
            .cells
            .iter()
            .filter(|cell| cell.send_point == SendPoint::Pre)
        {
            set.add(TapSpec::input_pre_fader(&cell.channel_id));
        }
        for mix in &model.mixes {
            set.add(TapSpec::output(&mix.id));
        }
    }
    if demand.meters {
        // A measured send for every routed route.
        for cell in &model.cells {
            set.add(TapSpec::send(&cell.channel_id, &cell.mix_id));
        }
    }
    add_selected(&mut set, model, demand);

    // Node taps are gated on the graph.
    if let Some(existing) = graph.existing {
        let absent: Vec<TapKey> = set
            .taps
            .values()
            .filter(|spec| !existing.contains(spec.target()))
            // clone: the report lists the keys it left out.
            .map(|spec| spec.key().clone())
            .collect();
        for key in &absent {
            set.taps.remove(key);
            set.scope.remove(key);
        }
        set.absent = absent;
    }

    // Device observers and effect telemetry.
    if display {
        for mix in &model.mixes {
            let Some(output) = mix.outputs.first() else {
                continue;
            };
            match graph
                .sink_serials
                .get(&output.node_name)
                .filter(|serial| !serial.is_empty())
            {
                Some(serial) => set.add(TapSpec::device(&mix.id, &output.node_name, serial)),
                None => set.missing_serial += 1,
            }
        }
    }
    if demand.meters {
        for channel in &model.channels {
            let slots = telemetry_effect_indices(&channel.effects);
            if slots.is_empty() {
                continue;
            }
            let spec = TapSpec::effect_telemetry(&channel.id, &slots);
            let present = |spec: &TapSpec| {
                graph
                    .existing
                    .is_none_or(|existing| existing.contains(spec.target()))
            };
            if spec.as_ref().is_ok_and(|spec| !present(spec)) {
                continue;
            }
            set.add(spec);
        }
    }
    set
}

/// The selected sources: a tap for each whose entity exists, marked for
/// scope decimation when a `scope` subscriber selected it.
fn add_selected(set: &mut WatchSet, model: &MixerModel, demand: &MeterDemand) {
    for (target, scope) in demand
        .selected
        .iter()
        .map(|target| (target, false))
        .chain(demand.scope.iter().map(|target| (target, true)))
    {
        let exists = match target {
            LevelTarget::Input { channel_id } => model
                .channels
                .iter()
                .any(|channel| &channel.id == channel_id),
            LevelTarget::Output { mix_id } => model.mixes.iter().any(|mix| &mix.id == mix_id),
            LevelTarget::Send { channel_id, mix_id } => model
                .cells
                .iter()
                .any(|cell| &cell.channel_id == channel_id && &cell.mix_id == mix_id),
        };
        if !exists {
            continue;
        }
        if scope && let Ok(key) = key_for(target) {
            set.scope.insert(key);
        }
        set.add(spec_for(target));
    }
}

/// The tap a selected or displayed level source reads.
///
/// # Errors
///
/// [`MeterError::Invalid`] when a name is empty, longer than 512 bytes
/// or contains a NUL byte.
pub(crate) fn spec_for(target: &LevelTarget) -> Result<TapSpec, MeterError> {
    match target {
        LevelTarget::Input { channel_id } => TapSpec::input(channel_id),
        LevelTarget::Output { mix_id } => TapSpec::output(mix_id),
        LevelTarget::Send { channel_id, mix_id } => TapSpec::send(channel_id, mix_id),
    }
}

/// The key a level source's readings are found under.
///
/// # Errors
///
/// [`MeterError::Invalid`] when a name is empty, longer than 512 bytes
/// or contains a NUL byte.
pub fn key_for(target: &LevelTarget) -> Result<TapKey, MeterError> {
    match target {
        LevelTarget::Input { channel_id } => TapKey::input(channel_id),
        LevelTarget::Output { mix_id } => TapKey::output(mix_id),
        LevelTarget::Send { channel_id, mix_id } => TapKey::send(channel_id, mix_id),
    }
}

/// The steps from the watched set to the wanted one:
/// unwatch what is no longer wanted or whose spec changed (a telemetry
/// layout change), then watch what is new or changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reconcile {
    pub unwatch: Vec<TapKey>,
    pub watch: Vec<TapSpec>,
}

/// Diff `current` against `wanted`.
#[must_use]
pub fn reconcile(
    current: &BTreeMap<TapKey, TapSpec>,
    wanted: &BTreeMap<TapKey, TapSpec>,
) -> Reconcile {
    let mut steps = Reconcile::default();
    for (key, spec) in current {
        if wanted.get(key) != Some(spec) {
            // clone: the step owns the key it unwatches.
            steps.unwatch.push(key.clone());
        }
    }
    for (key, spec) in wanted {
        if current.get(key) != Some(spec) {
            // clone: the step owns the spec it watches.
            steps.watch.push(spec.clone());
        }
    }
    steps
}

#[cfg(test)]
#[path = "tests/watch_set.rs"]
mod tests;
