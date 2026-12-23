//! Graph observations, tap reconciliation and effect layouts.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use myxstream_ipc::dto::audio::Topic;
use myxstream_ipc::server::{ConnectionHandle, Hub};
use myxstream_mixer::effect_graph::telemetry_effect_indices;
use myxstream_mixer::model::{LevelTarget, MixerModel};
use myxstream_pw::{GraphView, MeterDemand, MeterPlane, TapKey, reconcile, watch_set};
use tokio::sync::watch;

use super::{Gauges, SelectionSlot, clocks::GraphRetry, lock_selection, publishing::ScopeCursors};

pub(super) type EffectLayouts = BTreeMap<TapKey, BTreeMap<usize, String>>;

/// What a reconcile leaves for the task.
#[derive(Clone, Debug)]
pub(super) struct Pass {
    /// Demanded taps absent from the graph, each with its own retry cadence.
    pub(super) absent: BTreeSet<TapKey>,
    /// Still-wanted taps failed after this pass, each with its own back-off.
    pub(super) failed: BTreeSet<TapKey>,
    /// Taps unwatched or watched afresh outside this pass's backed-off
    /// failed retries. Any old failed-tap state for them is no longer valid.
    pub(super) reconfigured_failed: BTreeSet<TapKey>,
    /// Failed taps replaced by this graph-recovery pass.
    pub(super) retried_failed: BTreeSet<TapKey>,
    /// Some connection subscribes to `levels`.
    pub(super) levels: bool,
    /// The meters clock has work: a `meters`, `selectedLevels` or `scope`
    /// subscriber, or a wanted tap (watched or absent). Every tap the
    /// controller feed reads is a wanted one, since a reconcile unwatches
    /// every other, failed taps included.
    pub(super) frames: bool,
    /// The selected-levels clock has work: a `selectedLevels` subscriber.
    pub(super) selected: bool,
}

/// The committed snapshot, owned by the tick. The watch borrow ends here, so
/// a tick never holds it while it calls the engine, the hub or the plane: a
/// re-read of the cell behind a waiting commit would deadlock both.
pub(super) fn committed(
    state: &watch::Receiver<Arc<crate::engine::Snapshot>>,
) -> Arc<crate::engine::Snapshot> {
    Arc::clone(&state.borrow()) // clone: the tick owns the image after releasing the watch borrow.
}

/// Reconcile one due graph-recovery turn and advance each tap's independent
/// schedule from the pass result.
#[expect(
    clippy::too_many_arguments,
    reason = "the recovery turn passes the meter task's owned reconciliation state"
)]
pub(super) async fn recover_graph(
    retry: &mut GraphRetry,
    hub: &Hub<Topic>,
    state: &watch::Receiver<Arc<crate::engine::Snapshot>>,
    reader: &Arc<dyn myxstream_mixer::backend::AudioReader>,
    gauges: &Gauges,
    plane: &mut Option<Box<dyn MeterPlane>>,
    effect_layouts: &mut EffectLayouts,
    scope_cursors: &mut ScopeCursors,
) -> Pass {
    let now = tokio::time::Instant::now();
    let retry_failed = retry.due_failed(now);
    let pass = reconcile_pass(
        hub,
        state,
        reader,
        gauges,
        plane,
        effect_layouts,
        scope_cursors,
        &retry_failed,
    )
    .await;
    retry.recovered(&pass, now);
    pass
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "one reconciliation transaction owns the coupled plane, layout and scope state"
)]
pub(super) async fn reconcile_pass(
    hub: &Hub<Topic>,
    state: &watch::Receiver<Arc<crate::engine::Snapshot>>,
    reader: &Arc<dyn myxstream_mixer::backend::AudioReader>,
    gauges: &Gauges,
    plane: &mut Option<Box<dyn MeterPlane>>,
    effect_layouts: &mut EffectLayouts,
    scope_cursors: &mut ScopeCursors,
    retry_failed: &BTreeSet<TapKey>,
) -> Pass {
    let meters = hub.has_subscribers(Topic::Meters);
    let levels = hub.has_subscribers(Topic::Levels);
    let selected = hub.subscribers(Topic::SelectedLevels);
    let scope = hub.subscribers(Topic::Scope);
    let subscribed = meters || !selected.is_empty() || !scope.is_empty();
    let Some(plane) = plane.as_mut() else {
        gauges.clear();
        return Pass {
            absent: BTreeSet::new(),
            failed: BTreeSet::new(),
            reconfigured_failed: BTreeSet::new(),
            retried_failed: BTreeSet::new(),
            levels,
            frames: subscribed,
            selected: !selected.is_empty(),
        };
    };
    let demand = MeterDemand {
        meters,
        levels,
        selected: selections_of(&selected),
        scope: selections_of(&scope),
    };
    let snapshot = committed(state);
    let serials = async {
        if !demand.meters && !demand.levels {
            return BTreeMap::new();
        }
        let names = snapshot
            .model
            .mixes
            .iter()
            .filter_map(|mix| mix.outputs.first().map(|output| output.node_name.clone())) // clone: graph query owns attached sink names across await.
            .collect::<BTreeSet<_>>();
        if names.is_empty() {
            return BTreeMap::new();
        }
        reader.sink_generations(&names).await.unwrap_or_default()
    };
    let (existing, serials) = tokio::join!(reader.existing_nodes(), serials);
    let existing = existing.ok().flatten();
    let wanted = watch_set(
        &snapshot.model,
        &demand,
        GraphView {
            existing: existing.as_ref(),
            sink_serials: &serials,
        },
    );
    let absent: BTreeSet<TapKey> = wanted.absent.iter().cloned().collect();
    let wanted_any = !absent.is_empty() || !wanted.taps.is_empty();
    gauges
        .monitor_failures
        .fetch_add(wanted.missing_serial, Ordering::Relaxed);
    let desired_layouts = effect_layouts_for(&snapshot.model);
    let changed_layouts: Vec<TapKey> = effect_layouts
        .iter()
        .filter_map(|(key, layout)| {
            (desired_layouts.get(key) != Some(layout)).then_some(key.clone()) // clone: unwatch owns the changed key.
        })
        .collect();
    let mut failed: BTreeSet<TapKey> = plane.failed().into_iter().collect();
    // The taps this pass unwatches or watches afresh: each one's scope
    // decimator, if any, ends here.
    let mut renewed = BTreeSet::new();
    for key in changed_layouts {
        plane.unwatch(&key);
        effect_layouts.remove(&key);
        failed.remove(&key);
        renewed.insert(key);
    }
    let retried_failed = failed
        .intersection(retry_failed)
        .filter(|key| wanted.taps.contains_key(*key))
        .cloned()
        .collect();
    let mut present = plane.watched();
    // A wanted failed tap remains logically present until its own backed-off
    // recovery turn. Unrelated changes and other taps' due turns therefore
    // leave its deadline unchanged.
    present.extend(
        failed
            .iter()
            .filter(|key| !retry_failed.contains(*key))
            .filter_map(|key| {
                if wanted.taps.contains_key(key) {
                    plane.spec(key).map(|spec| (key.clone(), spec)) // clone: the temporary reconcile image owns the key.
                } else {
                    None
                }
            }),
    );
    let steps = reconcile(&present, &wanted.taps);
    // A failed tap no longer wanted is unwatched immediately. On a recovery
    // turn, a wanted failed tap is absent from `present`, so `steps.watch`
    // replaces it without a preceding unwatch.
    let unwanted_failed = failed
        .into_iter()
        .filter(|key| !wanted.taps.contains_key(key));
    for key in steps.unwatch.into_iter().chain(unwanted_failed) {
        plane.unwatch(&key);
        effect_layouts.remove(&key);
        renewed.insert(key);
    }
    for spec in steps.watch {
        let key = spec.key().clone(); // clone: identity layout outlives the watch request.
        renewed.insert(key.clone()); // clone: the renewed set and the layout map each keep the key.
        if let Err(error) = plane.watch(spec) {
            tracing::warn!(
                target: "myxstream_audiod::meter",
                %error, "meter tap could not be watched",
            );
        } else if let Some(layout) = desired_layouts.get(&key) {
            effect_layouts.insert(key, layout.clone()); // clone: the watched identity is stable until rewatch.
        }
    }
    // A tap watched afresh starts unselected, so every
    // reconcile sets each watched tap's scope flag from the wanted set.
    let watched = plane.watched();
    let mut scope_taps = 0;
    for key in watched.keys() {
        let selected = wanted.scope.contains(key);
        if plane.set_scope(key, selected) && selected {
            scope_taps += 1;
        }
    }
    // A cursor counts the slices of one decimator run. Lowering a tap's
    // flag, or unwatching or rewatching the tap, ends the run, and the next
    // run counts from zero, so its slices are all new.
    scope_cursors.retain(|key, _| wanted.scope.contains(key) && !renewed.contains(key));
    gauges.watches.store(watched.len(), Ordering::Relaxed);
    gauges.scope_taps.store(scope_taps, Ordering::Relaxed);
    let failed = plane
        .failed()
        .into_iter()
        .filter(|key| wanted.taps.contains_key(key))
        .collect();
    let reconfigured_failed = renewed.difference(&retried_failed).cloned().collect();
    Pass {
        absent,
        failed,
        reconfigured_failed,
        retried_failed,
        levels,
        frames: subscribed || wanted_any,
        selected: !selected.is_empty(),
    }
}

/// The union of the meter selections of `connections`, the subscribers of
/// `selectedLevels` or `scope`.
fn selections_of(connections: &[ConnectionHandle<Topic>]) -> Vec<LevelTarget> {
    let mut targets = Vec::new();
    for slot in connections
        .iter()
        .filter_map(ConnectionHandle::slot::<SelectionSlot>)
    {
        let state = lock_selection(&slot);
        targets.extend(
            state
                .levels
                .selection()
                .iter()
                .map(|source| source.target.clone()), // clone: reconciliation outlives the slot guard.
        );
    }
    targets
}

pub(super) fn effect_layouts_for(model: &MixerModel) -> EffectLayouts {
    model
        .channels
        .iter()
        .filter_map(|channel| {
            let key = TapKey::effect(&channel.id).ok()?;
            let layout = telemetry_effect_indices(&channel.effects)
                .into_iter()
                .filter_map(|slot| {
                    channel
                        .effects
                        .get(slot)
                        .map(|effect| (slot, effect.id.clone())) // clone: watch identity owns effect ids.
                })
                .collect::<BTreeMap<_, _>>();
            (!layout.is_empty()).then_some((key, layout))
        })
        .collect()
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(super) use fixture_tests::reconcile_plane;
