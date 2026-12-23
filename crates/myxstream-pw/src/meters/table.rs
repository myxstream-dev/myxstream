//! The meter thread's tap table.
//!
//! It decides, from registry events and watch requests, when a tap's stream
//! is connected or torn down. It is pure: inputs in, effects out. The binding
//! carries the effects out and feeds stream failures back in.
//!
//! - A watched tap connects when its target node is in the graph, else it
//!   waits (`Pending`) and connects when a node of that name appears.
//! - A tap whose stream is unlinked (its target went away, e.g. a node host
//!   restarted) goes back to waiting and does not reconnect to
//!   the node it lost while that node remains; once the node is removed, any
//!   node of that name (even one reusing the id) is a target again. A
//!   [`TableInput::Retry`] (the meter thread sends one a while after the
//!   unlink) ends that wait: a node still there then was not going away.
//! - A connected tap whose stream reports an error stays down until it is
//!   watched again (a silent meter beats a wrong one). An
//!   error from a stream the table already tore down is ignored.
//! - Every stream event carries the watch generation, so an event from the
//!   stream of an earlier watch never touches a later one. One watch can
//!   open several streams in turn (one per target node); the meter thread
//!   drops an event that its batch delivers after the stream was replaced.

use std::collections::BTreeMap;

use super::runtime::TapStatus;
use super::tap::{METER_CLIENT_PREFIX, TapKey, TapSpec};

/// The endpoints reported by a link global. An input node is required for
/// the link to count as evidence that a capture stream is linked.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct LinkEndpoints {
    input: u32,
    output: Option<u32>,
}

impl LinkEndpoints {
    pub(crate) fn from_properties<'a>(property: impl Fn(&str) -> Option<&'a str>) -> Option<Self> {
        Some(Self {
            input: property("link.input.node")?.parse().ok()?,
            output: property("link.output.node").and_then(|value| value.parse().ok()),
        })
    }
}

/// Link globals keyed by their registry id.
#[derive(Debug, Default)]
struct LinkRegistry(BTreeMap<u32, LinkEndpoints>);

impl LinkRegistry {
    fn record(&mut self, id: u32, link: LinkEndpoints) {
        self.0.insert(id, link);
    }

    fn remove(&mut self, id: u32) {
        // An endpoint can disappear before its link removal arrives. A
        // stream that reuses its id must not inherit the old link.
        self.0
            .retain(|&link_id, link| link_id != id && link.input != id && link.output != Some(id));
    }

    fn has_incoming(&self, node: u32) -> bool {
        self.0.values().any(|link| link.input == node)
    }
}

/// One input to the table.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TableInput {
    /// A node global appeared with this `node.name`.
    NodeAdded { id: u32, name: String },
    /// A link global appeared with an input node.
    LinkAdded { id: u32, link: LinkEndpoints },
    /// A global was removed (any type; unknown ids are ignored).
    GlobalRemoved { id: u32 },
    /// Watch `spec` under a fresh `generation` (replacing any current watch).
    Watch { spec: TapSpec, generation: u64 },
    /// Stop watching `key`.
    Unwatch { key: TapKey },
    /// The stream of this generation lost its link (state `Unconnected`).
    StreamUnlinked { key: TapKey, generation: u64 },
    /// Stop skipping the node a tap of this generation lost when its stream
    /// was unlinked, and connect to it if it is still there.
    Retry { key: TapKey, generation: u64 },
    /// The stream of this generation reported an error, or could not be made.
    StreamFailed {
        key: TapKey,
        generation: u64,
        reason: String,
    },
}

/// One effect for the binding to carry out.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TableEffect {
    /// Create and connect the tap's stream to node `target`.
    Connect {
        key: TapKey,
        generation: u64,
        target: u32,
    },
    /// Destroy the tap's stream.
    Disconnect { key: TapKey },
    /// Publish the tap's status.
    Status { key: TapKey, status: TapStatus },
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    /// Waiting for a node named like the target; never `skip`.
    Pending {
        skip: Option<u32>,
    },
    Connected {
        node: u32,
    },
    Failed,
}

#[derive(Clone, Debug)]
struct Entry {
    spec: TapSpec,
    generation: u64,
    state: State,
}

/// The tap table.
#[derive(Debug, Default)]
pub(crate) struct TapTable {
    /// Node id → `node.name`, for every non-meter node in the graph.
    nodes: BTreeMap<u32, String>,
    links: LinkRegistry,
    taps: BTreeMap<TapKey, Entry>,
}

/// The node a target name resolves to: the newest node of that name, never
/// `skip`.
fn resolve(nodes: &BTreeMap<u32, String>, name: &str, skip: Option<u32>) -> Option<u32> {
    nodes
        .iter()
        .rev()
        .find(|(id, node)| node.as_str() == name && Some(**id) != skip)
        .map(|(id, _)| *id)
}

impl TapTable {
    /// Whether any link leads into the stream node, even while it is idle.
    pub(crate) fn has_incoming_link(&self, node: u32) -> bool {
        self.links.has_incoming(node)
    }

    /// The spec watched under `key`, with its generation.
    pub(crate) fn spec(&self, key: &TapKey) -> Option<(&TapSpec, u64)> {
        self.taps
            .get(key)
            .map(|entry| (&entry.spec, entry.generation))
    }

    /// The watched keys.
    pub(crate) fn keys(&self) -> impl Iterator<Item = &TapKey> {
        self.taps.keys()
    }

    /// The generation of `key` and the node it skips, while it waits after
    /// its stream was unlinked from that node: the wait a
    /// [`TableInput::Retry`] ends.
    pub(crate) fn skipping(&self, key: &TapKey) -> Option<(u64, u32)> {
        self.taps.get(key).and_then(|entry| match entry.state {
            State::Pending { skip: Some(node) } => Some((entry.generation, node)),
            State::Pending { skip: None } | State::Connected { .. } | State::Failed => None,
        })
    }

    /// Apply one input; the effects are appended to `effects` in order.
    pub(crate) fn apply(&mut self, input: TableInput, effects: &mut Vec<TableEffect>) {
        match input {
            TableInput::NodeAdded { id, name } => self.node_added(id, name, effects),
            TableInput::LinkAdded { id, link } => self.links.record(id, link),
            TableInput::GlobalRemoved { id } => self.global_removed(id, effects),
            TableInput::Watch { spec, generation } => self.watch(spec, generation, effects),
            TableInput::Unwatch { key } => {
                if let Some(entry) = self.taps.remove(&key)
                    && matches!(entry.state, State::Connected { .. })
                {
                    effects.push(TableEffect::Disconnect { key });
                }
            }
            TableInput::StreamUnlinked { key, generation } => {
                let Some(entry) = self.current(&key, generation) else {
                    return;
                };
                let State::Connected { node } = entry.state else {
                    return;
                };
                entry.state = State::Pending { skip: Some(node) };
                effects.push(TableEffect::Disconnect {
                    // clone: the effect owns its key.
                    key: key.clone(),
                });
                effects.push(TableEffect::Status {
                    key,
                    status: TapStatus::Pending,
                });
            }
            TableInput::Retry { key, generation } => self.retry(key, generation, effects),
            TableInput::StreamFailed {
                key,
                generation,
                reason,
            } => {
                // Only a connected tap has a stream. An error that arrives
                // after the table tore the stream down (its target went
                // away first) is stale and must not fail a waiting tap.
                let Some(entry) = self.current(&key, generation) else {
                    return;
                };
                if !matches!(entry.state, State::Connected { .. }) {
                    return;
                }
                entry.state = State::Failed;
                effects.push(TableEffect::Disconnect {
                    // clone: the effect owns its key.
                    key: key.clone(),
                });
                effects.push(TableEffect::Status {
                    key,
                    status: TapStatus::Failed(reason),
                });
            }
        }
    }

    /// The entry of `key` if it is still at `generation`.
    fn current(&mut self, key: &TapKey, generation: u64) -> Option<&mut Entry> {
        self.taps
            .get_mut(key)
            .filter(|entry| entry.generation == generation)
    }

    fn retry(&mut self, key: TapKey, generation: u64, effects: &mut Vec<TableEffect>) {
        let Self { nodes, taps, .. } = self;
        let Some(entry) = taps
            .get_mut(&key)
            .filter(|entry| entry.generation == generation)
        else {
            return;
        };
        if !matches!(entry.state, State::Pending { skip: Some(_) }) {
            return;
        }
        entry.state = match resolve(nodes, entry.spec.target(), None) {
            Some(node) => {
                effects.push(TableEffect::Connect {
                    key,
                    generation,
                    target: node,
                });
                State::Connected { node }
            }
            None => State::Pending { skip: None },
        };
    }

    fn watch(&mut self, spec: TapSpec, generation: u64, effects: &mut Vec<TableEffect>) {
        // clone: the table keys its entry by the spec's key.
        let key = spec.key().clone();
        if let Some(previous) = self.taps.remove(&key)
            && matches!(previous.state, State::Connected { .. })
        {
            effects.push(TableEffect::Disconnect {
                // clone: the effect owns its key.
                key: key.clone(),
            });
        }
        let state = if let Some(node) = resolve(&self.nodes, spec.target(), None) {
            effects.push(TableEffect::Connect {
                // clone: the effect owns its key.
                key: key.clone(),
                generation,
                target: node,
            });
            State::Connected { node }
        } else {
            effects.push(TableEffect::Status {
                // clone: the effect owns its key.
                key: key.clone(),
                status: TapStatus::Pending,
            });
            State::Pending { skip: None }
        };
        self.taps.insert(
            key,
            Entry {
                spec,
                generation,
                state,
            },
        );
    }

    fn node_added(&mut self, id: u32, name: String, effects: &mut Vec<TableEffect>) {
        if name.starts_with(METER_CLIENT_PREFIX) {
            return;
        }
        for (key, entry) in &mut self.taps {
            if let State::Pending { skip } = entry.state
                && skip != Some(id)
                && entry.spec.target() == name
            {
                entry.state = State::Connected { node: id };
                effects.push(TableEffect::Connect {
                    // clone: the effect owns its key.
                    key: key.clone(),
                    generation: entry.generation,
                    target: id,
                });
            }
        }
        self.nodes.insert(id, name);
    }

    fn global_removed(&mut self, id: u32, effects: &mut Vec<TableEffect>) {
        self.links.remove(id);
        if self.nodes.remove(&id).is_none() {
            return;
        }
        for (key, entry) in &mut self.taps {
            // The lost node is gone, so nothing needs skipping any more:
            // PipeWire reuses freed ids, and a restarted host may come back
            // under this very id.
            if entry.state == (State::Pending { skip: Some(id) }) {
                entry.state = State::Pending { skip: None };
            }
            if entry.state == (State::Connected { node: id }) {
                entry.state = State::Pending { skip: None };
                effects.push(TableEffect::Disconnect {
                    // clone: the effect owns its key.
                    key: key.clone(),
                });
                effects.push(TableEffect::Status {
                    // clone: the effect owns its key.
                    key: key.clone(),
                    status: TapStatus::Pending,
                });
            }
        }
        // A tap left waiting may connect to another node of the same name.
        // `nodes` does not change in this pass, so each resolution depends
        // only on the tap itself.
        let Self { nodes, taps, .. } = self;
        for (key, entry) in taps {
            if let State::Pending { skip } = entry.state
                && let Some(node) = resolve(nodes, entry.spec.target(), skip)
            {
                entry.state = State::Connected { node };
                effects.push(TableEffect::Connect {
                    // clone: the effect owns its key.
                    key: key.clone(),
                    generation: entry.generation,
                    target: node,
                });
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/table.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/table_golden.rs"]
mod golden_tests;
