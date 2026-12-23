//! The meter thread's loop, independent of the `pipewire` crate.
//!
//! [`drive`] waits on a [`MeterGraph`] for inputs (registry events, stream
//! events, requests), feeds them to the [`TapTable`], and carries out its
//! effects. The binding implements `MeterGraph` over the second `MainLoop`;
//! tests implement it with scripted inputs.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use myxstream_mixer::backend::{BackendEvent, BackendEventSink};
use tokio::sync::oneshot;

use super::plane::{NewWatch, TapChannels};
use super::runtime::TapStatus;
use super::table::{TableEffect, TableInput, TapTable};
use super::tap::{TapKey, TapSpec};

/// The longest single wait. Every input (requests, registry, core and
/// stream events) arrives through a loop source and wakes the loop at once;
/// its deadline is the next link check or retry, so the cap only has to
/// fit the `c_int` milliseconds that `pipewire-rs` passes to `iterate`.
const MAX_POLL: Duration = Duration::from_secs(60);

/// How long a tap whose stream was unlinked waits before it reconnects to
/// the node it lost, if that node is still there. A
/// restarted host's node is removed well within it, and the tap then
/// connects to the new node as soon as it appears. An unlink while the node
/// stays has other causes, for example `WirePlumber` destroying a
/// `node.dont-fallback` stream whose defined target it cannot find yet (a
/// tap that connected to a restarted cell before the cell's session item
/// existed). Each further unlink from the same node doubles the wait, up to
/// [`UNLINKED_RETRY_CAP`].
pub(crate) const UNLINKED_RETRY: Duration = Duration::from_secs(1);

/// The longest wait between retries of a tap that keeps being unlinked from
/// the same node.
pub(crate) const UNLINKED_RETRY_CAP: Duration = Duration::from_secs(30);

/// An unlink from the same node more than this long after the previous one
/// starts the waits again from [`UNLINKED_RETRY`].
const UNLINKED_RETRY_RESET: Duration = Duration::from_secs(60);

/// From this many unlinks in a row from the same node on, each is logged as
/// a warning.
const UNLINKED_RETRY_WARN: u32 = 3;

/// A fresh stream has one second to acquire a graph link.
const LINK_GRACE: Duration = Duration::from_secs(1);

/// One unlinked tap's retry, and the run of unlinks it belongs to.
#[derive(Debug)]
struct Retry {
    /// When the retry is due; `None` once it ran.
    due: Option<Instant>,
    /// The watch generation and the node of the run.
    generation: u64,
    node: u32,
    /// Unlinks in a row from that node, and when the last one came.
    count: u32,
    last: Instant,
}

impl Retry {
    /// The wait after the `count`th unlink in a row: `UNLINKED_RETRY`
    /// doubled `count - 1` times, at most `UNLINKED_RETRY_CAP`.
    fn wait(count: u32) -> Duration {
        let doublings = count.saturating_sub(1).min(16);
        UNLINKED_RETRY
            .saturating_mul(1 << doublings)
            .min(UNLINKED_RETRY_CAP)
    }

    fn warns(count: u32) -> bool {
        count >= UNLINKED_RETRY_WARN
    }
}

#[derive(Default)]
struct Timers {
    /// The watch generation and one-shot link check for each fresh stream.
    link_checks: BTreeMap<TapKey, (u64, Instant)>,
    retries: BTreeMap<TapKey, Retry>,
}

impl Timers {
    fn wait(&self, now: Instant) -> Duration {
        self.link_checks
            .values()
            .map(|&(_, due)| due)
            .chain(self.retries.values().filter_map(|retry| retry.due))
            .min()
            .map_or(MAX_POLL, |due| {
                whole_millis(due.saturating_duration_since(now)).min(MAX_POLL)
            })
    }

    fn check_links(
        &mut self,
        graph: &impl MeterGraph,
        table: &mut TapTable,
        effects: &mut Vec<TableEffect>,
        now: Instant,
    ) {
        for (key, (generation, _)) in self.link_checks.extract_if(.., |_, (_, due)| *due <= now) {
            if !graph
                .stream_node_id(&key)
                .is_some_and(|id| table.has_incoming_link(id))
            {
                unlink(
                    &mut self.retries,
                    key,
                    generation,
                    table,
                    effects,
                    now,
                    LINK_GRACE,
                );
            }
        }
    }
}

/// `wait` rounded up to whole milliseconds, the resolution `iterate` takes:
/// rounded down, a wait shorter than a millisecond would return at once and
/// the loop would spin until the retry was due.
fn whole_millis(wait: Duration) -> Duration {
    let millis = wait.as_nanos().div_ceil(1_000_000);
    Duration::from_millis(u64::try_from(millis).unwrap_or(u64::MAX))
}

/// One input to the meter thread.
#[derive(Debug)]
pub(crate) enum MeterInput {
    /// The initial registry round trip finished: the thread is ready.
    Ready,
    /// A registry or stream event for the tap table.
    Table(TableInput),
    /// A watch request from the plane.
    Watch(NewWatch),
    /// An unwatch request from the plane.
    Unwatch(TapKey),
    /// The `PipeWire` core connection is gone (`-EPIPE` on the core).
    CoreLost(String),
    /// Leave the loop.
    Shutdown,
}

/// The graph side of the meter thread.
pub(crate) trait MeterGraph {
    /// Wait at most `timeout` for inputs and append whatever arrived.
    fn poll(&mut self, timeout: Duration, inputs: &mut Vec<MeterInput>);
    /// Create and connect the stream of `spec` (watch `generation`) to node
    /// `target`, publishing through `channels`. An error is the reason.
    fn connect(
        &mut self,
        spec: &TapSpec,
        generation: u64,
        target: u32,
        channels: &TapChannels,
    ) -> Result<(), String>;
    /// The registry node id of the current stream of `key`, if any.
    fn stream_node_id(&self, key: &TapKey) -> Option<u32>;
    /// Destroy the stream of `key`, if any.
    fn disconnect(&mut self, key: &TapKey);
}

/// How the loop ended.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum MeterEnded {
    Shutdown,
    Lost(String),
}

/// Run the meter loop until shutdown or core loss. `startup` is completed
/// with `Ok` when the graph reports [`MeterInput::Ready`], or with the
/// failure if the loop ends first.
pub(crate) fn drive<G: MeterGraph>(
    graph: &mut G,
    events: &dyn BackendEventSink,
    startup: oneshot::Sender<Result<(), String>>,
    clock: impl Fn() -> Instant,
) -> MeterEnded {
    let mut startup = Some(startup);
    let mut table = TapTable::default();
    let mut channels: BTreeMap<TapKey, TapChannels> = BTreeMap::new();
    let mut timers = Timers::default();
    // The taps whose stream this batch of inputs replaced or tore down: a
    // stream event later in the same batch was queued before that and
    // comes from the earlier stream (one watch can open several streams,
    // one per target node, and events carry only the watch generation).
    let mut replaced: BTreeSet<TapKey> = BTreeSet::new();
    let mut inputs = Vec::new();
    let mut effects = Vec::new();
    let ended = 'run: loop {
        graph.poll(timers.wait(clock()), &mut inputs);
        replaced.clear();
        for input in inputs.drain(..) {
            match input {
                MeterInput::Ready => {
                    if let Some(startup) = startup.take() {
                        let _ignored = startup.send(Ok(()));
                    }
                }
                MeterInput::Table(
                    TableInput::StreamUnlinked { ref key, .. }
                    | TableInput::StreamFailed { ref key, .. },
                ) if replaced.contains(key) => {
                    tracing::debug!(%key, "ignoring an event of a replaced meter stream");
                }
                MeterInput::Table(TableInput::StreamUnlinked { key, generation }) => {
                    unlink(
                        &mut timers.retries,
                        key,
                        generation,
                        &mut table,
                        &mut effects,
                        clock(),
                        Duration::ZERO,
                    );
                }
                MeterInput::Table(TableInput::GlobalRemoved { id }) => {
                    timers.retries.retain(|_, retry| retry.node != id);
                    table.apply(TableInput::GlobalRemoved { id }, &mut effects);
                }
                MeterInput::Table(input) => table.apply(input, &mut effects),
                MeterInput::Watch(NewWatch {
                    spec,
                    generation,
                    channels: tap,
                }) => {
                    // clone: the channel map is keyed by the tap key.
                    channels.insert(spec.key().clone(), tap);
                    table.apply(TableInput::Watch { spec, generation }, &mut effects);
                }
                MeterInput::Unwatch(key) => {
                    // clone: the table and the channel map each consume the key.
                    table.apply(TableInput::Unwatch { key: key.clone() }, &mut effects);
                    channels.remove(&key);
                    timers.retries.remove(&key);
                }
                MeterInput::CoreLost(reason) => {
                    events.deliver(BackendEvent::CoreLost {
                        // clone: the event and the loop's result each own the reason.
                        reason: reason.clone(),
                    });
                    break 'run MeterEnded::Lost(reason);
                }
                MeterInput::Shutdown => break 'run MeterEnded::Shutdown,
            }
            execute(
                graph,
                &mut table,
                &channels,
                &mut effects,
                &mut replaced,
                &mut timers.link_checks,
                &clock,
            );
        }
        let now = clock();
        timers.check_links(graph, &mut table, &mut effects, now);
        run_due_retries(&mut table, &mut timers.retries, &mut effects, now);
        execute(
            graph,
            &mut table,
            &channels,
            &mut effects,
            &mut replaced,
            &mut timers.link_checks,
            &clock,
        );
    };
    // clone: the keys are collected before the streams are destroyed.
    let keys: Vec<TapKey> = table.keys().cloned().collect();
    for key in &keys {
        graph.disconnect(key);
    }
    if let Some(startup) = startup.take() {
        let reason = match &ended {
            MeterEnded::Lost(reason) => reason.to_owned(),
            MeterEnded::Shutdown => String::from("stopped before the meter thread was ready"),
        };
        let _ignored = startup.send(Err(reason));
    }
    ended
}

/// A stream unlink event and an expired link check both take the same
/// table transition and count towards the same run of retries.
fn unlink(
    retries: &mut BTreeMap<TapKey, Retry>,
    key: TapKey,
    generation: u64,
    table: &mut TapTable,
    effects: &mut Vec<TableEffect>,
    now: Instant,
    grace: Duration,
) {
    let before = table.skipping(&key);
    table.apply(
        TableInput::StreamUnlinked {
            // clone: the table and the retry each keep the key.
            key: key.clone(),
            generation,
        },
        effects,
    );
    if before.is_none()
        && let Some((generation, node)) = table.skipping(&key)
    {
        schedule(retries, key, generation, node, now, grace);
    }
}

/// Send each due retry to the table and carry out what it decides; forget
/// a run of unlinks once its retry ran and a minute passed since its last
/// unlink.
fn run_due_retries(
    table: &mut TapTable,
    retries: &mut BTreeMap<TapKey, Retry>,
    effects: &mut Vec<TableEffect>,
    now: Instant,
) {
    for (key, retry) in retries.iter_mut() {
        if retry.due.is_none_or(|due| due > now) {
            continue;
        }
        retry.due = None;
        if table.skipping(key).is_some() {
            tracing::debug!(%key, node = retry.node, "reconnecting an unlinked meter tap");
        }
        table.apply(
            TableInput::Retry {
                // clone: the retry input owns its key.
                key: key.clone(),
                generation: retry.generation,
            },
            effects,
        );
    }
    retries.retain(|_, retry| {
        retry.due.is_some() || now.saturating_duration_since(retry.last) < UNLINKED_RETRY_RESET
    });
}

/// Schedule the retry of a tap that `node` unlinked under `generation`,
/// counting the run of unlinks from that node.
fn schedule(
    retries: &mut BTreeMap<TapKey, Retry>,
    key: TapKey,
    generation: u64,
    node: u32,
    now: Instant,
    grace: Duration,
) {
    let count = retries
        .get(&key)
        .filter(|retry| {
            retry.generation == generation
                && retry.node == node
                && now.saturating_duration_since(retry.last) < UNLINKED_RETRY_RESET
        })
        .map_or(1, |retry| retry.count.saturating_add(1));
    let wait = Retry::wait(count).saturating_sub(grace);
    if Retry::warns(count) {
        tracing::warn!(%key, node, count, wait_ms = wait.as_millis(), "meter tap is repeatedly unlinked while its target stays; retrying");
    } else {
        tracing::debug!(%key, node, wait_ms = wait.as_millis(), "meter tap is unlinked while its target stays; retrying");
    }
    retries.insert(
        key,
        Retry {
            due: Some(now + wait),
            generation,
            node,
            count,
            last: now,
        },
    );
}

/// Carry out the table's effects; a failed connect feeds back as a failure.
/// Every tap whose stream is opened or destroyed here is added to
/// `replaced`.
fn execute<G: MeterGraph>(
    graph: &mut G,
    table: &mut TapTable,
    channels: &BTreeMap<TapKey, TapChannels>,
    effects: &mut Vec<TableEffect>,
    replaced: &mut BTreeSet<TapKey>,
    link_checks: &mut BTreeMap<TapKey, (u64, Instant)>,
    clock: &impl Fn() -> Instant,
) {
    while !effects.is_empty() {
        for effect in std::mem::take(effects) {
            match effect {
                TableEffect::Connect {
                    key,
                    generation,
                    target,
                } => {
                    let (Some((spec, _)), Some(tap)) = (table.spec(&key), channels.get(&key))
                    else {
                        continue;
                    };
                    // clone: the batch's replaced set keeps its own key.
                    replaced.insert(key.clone());
                    if let Err(reason) = graph.connect(spec, generation, target, tap) {
                        tracing::warn!(%key, %reason, "could not open a meter tap");
                        table.apply(
                            TableInput::StreamFailed {
                                key,
                                generation,
                                reason,
                            },
                            effects,
                        );
                    } else {
                        link_checks.insert(key, (generation, clock() + LINK_GRACE));
                    }
                }
                TableEffect::Disconnect { key } => {
                    graph.disconnect(&key);
                    link_checks.remove(&key);
                    replaced.insert(key);
                }
                TableEffect::Status { key, status } => {
                    if let TapStatus::Failed(reason) = &status {
                        tracing::warn!(%key, %reason, "meter tap failed; it stays down until watched again");
                    }
                    if let Some(tap) = channels.get(&key) {
                        tap.levels.send_if_modified(|state| {
                            let changed = state.status != status;
                            state.status = status;
                            changed
                        });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/thread.rs"]
mod tests;
