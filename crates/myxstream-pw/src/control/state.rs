//! The control thread's pure state machine: the registry mirror, the
//! pending-wait table and the stream gain, filter control and metadata writes.
//!
//! It reads no clock: every entry point takes `now`. It performs no I/O: it
//! returns [`Effect`]s for the binding to carry out and completes `oneshot`
//! replies, which never block.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use myxstream_mixer::backend::{AppStream, BackendEvent, SinkLatency};
use myxstream_mixer::gain::StereoGain;

use super::event::{
    Effect, GraphEvent, LatencyParam, ObjectKind, ParamKind, PropsParam, PropsWrite,
};
use super::mirror::{DEFAULT_METADATA, DEFAULT_SINK_KEY, Mirror, MirrorStats, NameRows};
use super::request::{
    CONNECT_BOUND, ControlError, MetadataWrite, NodeTarget, QUERY_BOUND, REGISTRATION_BOUND,
    RETRY_INTERVAL, Reply, Request, SETTLE_WINDOW, default_sink_json,
};

/// A control reads back within this distance.
const VERIFY_TOLERANCE: f64 = 1e-4;
/// A read-back amplitude equal to the written one within this distance is ours.
const SETTLE_TOLERANCE: f32 = 1e-6;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    /// Waiting for the `done` that ends the initial registry burst.
    Initial {
        seq: i32,
        deadline: Instant,
    },
    /// Waiting for the `done` that follows the first info events of every
    /// object bound during the burst.
    Settling {
        seq: i32,
        deadline: Instant,
    },
    Ready,
    Finished,
}

/// Where a node write is in its cycle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    /// Waiting for the target node to be registered.
    Resolve,
    /// The write was issued; waiting for the barrier `done`.
    Written { node: u32, sync: i32 },
    /// The read-back enumeration was issued; waiting for its barrier `done`.
    Verifying { node: u32, sync: i32 },
    /// A write failed; it is retried at this instant.
    RetryAt(Instant),
}

/// One entry of the pending-wait table: a write waits for its node to be
/// registered (bounded by `REGISTRATION_BOUND`), then for its barriers.
#[derive(Debug)]
enum OpKind {
    Gain {
        target: NodeTarget,
        left: f32,
        right: f32,
        settle: bool,
        reply: Reply<()>,
        stage: Stage,
        last_error: Option<String>,
    },
    Controls {
        target: NodeTarget,
        controls: Vec<(String, f32)>,
        reply: Reply<()>,
        stage: Stage,
        seen: Vec<PropsParam>,
        last_error: Option<String>,
        unverified: Option<String>,
    },
    Metadata {
        metadata: u32,
        sync: i32,
        reply: Reply<()>,
    },
    Latency {
        ids: Vec<(String, u32)>,
        clock: (u64, u64),
        sync: i32,
        /// `Latency` params received for this request, per node.
        seen: BTreeMap<u32, Vec<LatencyParam>>,
        reply: Reply<Vec<SinkLatency>>,
    },
}

/// One entry of the pending-wait table.
#[derive(Debug)]
struct Op {
    deadline: Instant,
    kind: OpKind,
}

/// A settled gain write awaiting a possible `WirePlumber` restore, or
/// (in `gain_echo`) a model-owned channel-sink write awaiting its read-back.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Settle {
    left: f32,
    right: f32,
    until: Instant,
}

/// The last published summaries, for change detection.
#[derive(Clone, Debug, Default, PartialEq)]
struct Published {
    nodes: NameRows,
    streams: Vec<AppStream>,
    devices: (NameRows, NameRows),
    default_sink: Option<String>,
}

/// Changes seen since the last publication.
#[derive(Clone, Debug, Default, PartialEq)]
struct Dirty {
    graph: bool,
    metadata: bool,
    device_state: BTreeSet<String>,
    channel_sink_state: BTreeSet<String>,
}

/// The control thread's state.
#[derive(Debug)]
pub(crate) struct ControlState {
    mirror: Mirror,
    phase: Phase,
    next_seq: i32,
    ops: Vec<Op>,
    deferred: Vec<Request>,
    settle: BTreeMap<u32, Settle>,
    /// Model-owned gain writes to managed Input Channel sinks
    /// whose read-back has not arrived. Until it does (or the window ends),
    /// the sink's level is not an external change and is not readable.
    gain_echo: BTreeMap<u32, Settle>,
    subscribed: BTreeSet<u32>,
    effects: Vec<Effect>,
    published: Published,
    dirty: Dirty,
    /// A node or client may have changed since the summaries in
    /// `published` were last built. Until one does, rebuilding them cannot
    /// publish anything, so a link-only change skips the rebuild.
    summaries_stale: bool,
    lost: Option<String>,
}

impl ControlState {
    /// A new state; its first effect is the barrier that ends the registry burst.
    pub(crate) fn new(now: Instant) -> Self {
        let mut state = Self {
            mirror: Mirror::default(),
            phase: Phase::Finished,
            next_seq: 0,
            ops: Vec::new(),
            deferred: Vec::new(),
            settle: BTreeMap::new(),
            gain_echo: BTreeMap::new(),
            subscribed: BTreeSet::new(),
            effects: Vec::new(),
            published: Published::default(),
            dirty: Dirty::default(),
            summaries_stale: false,
            lost: None,
        };
        let seq = state.sync();
        state.phase = Phase::Initial {
            seq,
            deadline: now + CONNECT_BOUND,
        };
        state
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.phase == Phase::Finished
    }

    /// Why the core was lost or never connected, if it was.
    pub(crate) fn lost_reason(&self) -> Option<&str> {
        self.lost.as_deref()
    }

    /// The effects produced since the last call, with coalesced publications last.
    pub(crate) fn take_effects(&mut self) -> Vec<Effect> {
        if self.phase == Phase::Ready {
            self.publish_changes();
        }
        std::mem::take(&mut self.effects)
    }

    fn sync(&mut self) -> i32 {
        self.next_seq = self.next_seq.wrapping_add(1);
        let seq = self.next_seq;
        self.effects.push(Effect::Sync { seq });
        seq
    }

    /// The earliest instant at which [`Self::tick`] has work to do.
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        let phase = match self.phase {
            Phase::Initial { deadline, .. } | Phase::Settling { deadline, .. } => Some(deadline),
            Phase::Ready | Phase::Finished => None,
        };
        let ops = self.ops.iter().flat_map(|op| {
            let retry = match op.kind {
                OpKind::Gain {
                    stage: Stage::RetryAt(at),
                    ..
                }
                | OpKind::Controls {
                    stage: Stage::RetryAt(at),
                    ..
                } => Some(at),
                _ => None,
            };
            std::iter::once(op.deadline).chain(retry)
        });
        phase
            .into_iter()
            .chain(ops)
            .chain(self.settle.values().map(|guard| guard.until))
            .chain(self.gain_echo.values().map(|guard| guard.until))
            .min()
    }

    /// Advance timers: retries, deadlines, settle windows, the connect bound.
    pub(crate) fn tick(&mut self, now: Instant) {
        match self.phase {
            Phase::Initial { deadline, .. } | Phase::Settling { deadline, .. }
                if now >= deadline =>
            {
                self.finish(Some(format!(
                    "the registry did not settle within {} ms",
                    CONNECT_BOUND.as_millis()
                )));
                return;
            }
            _ => {}
        }
        self.settle.retain(|_, guard| guard.until > now);
        self.expire_gain_echoes(now);
        self.advance(now);
    }

    /// An unanswered channel-sink write expires. If the sink now holds a
    /// level other than the one written, that level is external: publish it
    /// so it is adopted rather than silently kept.
    fn expire_gain_echoes(&mut self, now: Instant) {
        let expired: Vec<(u32, Settle)> = self
            .gain_echo
            .iter()
            .filter(|(_, guard)| guard.until <= now)
            .map(|(id, guard)| (*id, *guard))
            .collect();
        for (id, expected) in expired {
            self.gain_echo.remove(&id);
            if self.settle.contains_key(&id) {
                continue;
            }
            if let Some(node) = self.mirror.node(id)
                && node.info_seen
                && node.is_channel_sink()
                && node
                    .last_props
                    .as_ref()
                    .is_some_and(|param| diverges(param, expected.left, expected.right))
                && let Some(name) = node.name()
            {
                self.dirty.channel_sink_state.insert(name.to_owned());
            }
        }
    }

    /// Accept one command.
    pub(crate) fn on_request(&mut self, request: Request, now: Instant) {
        match self.phase {
            Phase::Finished => request.fail(&ControlError::Disconnected),
            Phase::Initial { .. } | Phase::Settling { .. } => match request {
                Request::Shutdown => self.finish(None),
                other => self.deferred.push(other),
            },
            Phase::Ready => self.serve(request, now),
        }
    }

    fn serve(&mut self, request: Request, now: Instant) {
        match request {
            Request::Inspect(inspect) => (inspect.0)(&self.mirror),
            Request::StreamGain {
                target,
                left,
                right,
                settle,
                reply,
            } => {
                if !(left.is_finite() && right.is_finite()) {
                    let _ignored = reply.send(Err(ControlError::Rejected {
                        name: target.name,
                        message: String::from("non-finite gain"),
                    }));
                    return;
                }
                self.ops.push(Op {
                    deadline: now + REGISTRATION_BOUND,
                    kind: OpKind::Gain {
                        target,
                        left,
                        right,
                        settle,
                        reply,
                        stage: Stage::Resolve,
                        last_error: None,
                    },
                });
            }
            Request::Controls {
                target,
                controls,
                reply,
            } => match validate_controls(controls) {
                Err(error) => {
                    let _ignored = reply.send(Err(error));
                }
                Ok(controls) if controls.is_empty() => {
                    let _ignored = reply.send(Ok(()));
                }
                Ok(controls) => self.ops.push(Op {
                    deadline: now + REGISTRATION_BOUND,
                    kind: OpKind::Controls {
                        target,
                        controls,
                        reply,
                        stage: Stage::Resolve,
                        seen: Vec::new(),
                        last_error: None,
                        unverified: None,
                    },
                }),
            },
            Request::Metadata { write, reply } => self.write_metadata(write, reply, now),
            Request::Latency { names, reply } => self.read_latency(&names, reply, now),
            Request::ChannelSinkGain { name, reply } => {
                let _ignored = reply.send(Ok(self.settled_channel_sink_gain(&name)));
            }
            Request::Shutdown => self.finish(None),
        }
        self.advance(now);
    }

    /// The external level of a managed channel sink, or `None`
    /// while one of our writes or a restore guard has not settled on it. A
    /// level read in that window may predate our write and be counted twice.
    fn settled_channel_sink_gain(&self, name: &str) -> Option<StereoGain> {
        let (id, gain) = self.mirror.channel_sink_gain(name)?;
        (!self.gain_echo.contains_key(&id) && !self.settle.contains_key(&id)).then_some(gain)
    }

    fn write_metadata(&mut self, write: MetadataWrite, reply: Reply<()>, now: Instant) {
        let Some(metadata) = self.mirror.metadata_id(DEFAULT_METADATA) else {
            let _ignored = reply.send(Err(ControlError::NoMetadata(DEFAULT_METADATA)));
            return;
        };
        let (subject, key, type_, value) = match write {
            MetadataWrite::DefaultSink(name) => (
                0,
                DEFAULT_SINK_KEY,
                Some(String::from("Spa:String:JSON")),
                Some(default_sink_json(&name)),
            ),
            MetadataWrite::MoveStream { node, sink } => (node, "target.object", None, Some(sink)),
            MetadataWrite::ReleaseStream { node } => (node, "target.object", None, None),
        };
        self.effects.push(Effect::SetMetadata {
            metadata,
            subject,
            key: key.to_owned(),
            type_,
            value,
        });
        let sync = self.sync();
        self.ops.push(Op {
            deadline: now + QUERY_BOUND,
            kind: OpKind::Metadata {
                metadata,
                sync,
                reply,
            },
        });
    }

    /// Resolve the named unmanaged sinks (a later node of a name
    /// replaces an earlier one), read the clock, enumerate `Latency`.
    fn read_latency(
        &mut self,
        names: &BTreeSet<String>,
        reply: Reply<Vec<SinkLatency>>,
        now: Instant,
    ) {
        let ids = self.latency_ids(names);
        let clock = self.mirror.clock();
        let (Some(clock), false) = (clock, ids.is_empty()) else {
            let _ignored = reply.send(Ok(Vec::new()));
            return;
        };
        for (_, id) in &ids {
            self.effects.push(Effect::EnumParams {
                node: *id,
                kind: ParamKind::Latency,
            });
        }
        let sync = self.sync();
        self.ops.push(Op {
            deadline: now + QUERY_BOUND,
            kind: OpKind::Latency {
                ids,
                clock,
                sync,
                seen: BTreeMap::new(),
                reply,
            },
        });
    }

    fn latency_ids(&self, names: &BTreeSet<String>) -> Vec<(String, u32)> {
        let mut ids: Vec<(String, u32)> = Vec::new();
        for sink in self.mirror.sinks() {
            if sink.name.is_empty() || !names.contains(&sink.name) {
                continue;
            }
            if let Some(entry) = ids.iter_mut().find(|(name, _)| *name == sink.name) {
                entry.1 = sink.id;
            } else {
                ids.push((sink.name, sink.id));
            }
        }
        ids
    }

    /// Accept one graph event.
    pub(crate) fn on_event(&mut self, event: &GraphEvent, now: Instant) {
        if self.phase == Phase::Finished {
            return;
        }
        let (first_props, first_gain) = match event {
            GraphEvent::Props { id, .. } => self.mirror.node(*id).map_or((false, false), |node| {
                (
                    node.last_props.is_none(),
                    node.last_props
                        .as_ref()
                        .is_none_or(|last| last.volume.is_none() && last.channel_volumes.is_none()),
                )
            }),
            _ => (false, false),
        };
        self.summaries_stale |= self.touches_summaries(event);
        let changed = self.mirror.apply(event);
        self.dirty.graph |= changed.graph;
        self.dirty.metadata |= changed.metadata;
        match event {
            GraphEvent::Info { id, .. } => self.subscribe_if_watched(*id),
            GraphEvent::GlobalRemoved { id } => {
                self.subscribed.remove(id);
                self.settle.remove(id);
                self.gain_echo.remove(id);
                // A write whose node vanished before its barrier is retried
                // against the node that replaces it.
                self.on_error(*id, "node removed", now);
            }
            GraphEvent::Props { id, param } => {
                self.on_props(*id, param, first_props, first_gain, changed, now);
            }
            GraphEvent::Done { seq } => self.on_done(*seq, now),
            GraphEvent::Error {
                global: Some(global),
                message,
                ..
            } => self.on_error(*global, message, now),
            GraphEvent::Error {
                global: None,
                res,
                message,
            } => {
                // A non-fatal core error, or an error on a proxy we cannot attribute.
                tracing::error!(res, %message, "PipeWire error");
            }
            GraphEvent::Latency { id, param } => {
                for op in &mut self.ops {
                    if let OpKind::Latency { ids, seen, .. } = &mut op.kind
                        && ids.iter().any(|(_, node)| node == id)
                    {
                        seen.entry(*id).or_default().push(*param);
                    }
                }
            }
            GraphEvent::CoreLost { reason } => {
                // clone: the reason is published and also kept for the startup report.
                self.finish(Some(reason.clone()));
                return;
            }
            _ => {}
        }
        self.advance(now);
    }

    /// Whether applying `event` to the mirror can change a node or a
    /// client, the only inputs of the change summaries. A link event cannot,
    /// unless its id still names a node or client (a re-announced global
    /// replaces whatever its id named); `Props` touch only a node's last
    /// `Props` value, which no summary reads.
    fn touches_summaries(&self, event: &GraphEvent) -> bool {
        match event {
            GraphEvent::Global { id, kind, .. } => {
                matches!(kind, ObjectKind::Node | ObjectKind::Client)
                    || self.mirror.holds_node_or_client(*id)
            }
            GraphEvent::GlobalRemoved { id } => self.mirror.holds_node_or_client(*id),
            GraphEvent::Info { .. } => true,
            GraphEvent::LinkInfo { .. }
            | GraphEvent::Props { .. }
            | GraphEvent::Metadata { .. }
            | GraphEvent::Latency { .. }
            | GraphEvent::Done { .. }
            | GraphEvent::Error { .. }
            | GraphEvent::CoreLost { .. } => false,
        }
    }

    /// Subscribe to `Props` on managed nodes (settle detection)
    /// and on physical sinks (device state events).
    fn subscribe_if_watched(&mut self, id: u32) {
        let watched = self
            .mirror
            .node(id)
            .is_some_and(|node| node.info_seen && (node.managed() || node.is_physical_sink()));
        if watched && self.subscribed.insert(id) {
            self.effects.push(Effect::SubscribeProps { node: id });
        }
    }

    fn on_props(
        &mut self,
        id: u32,
        param: &PropsParam,
        first_props: bool,
        first_gain: bool,
        changed: super::mirror::Changed,
        now: Instant,
    ) {
        let channel_sink = self
            .mirror
            .node(id)
            .is_some_and(|node| node.info_seen && node.is_channel_sink());
        let first = if channel_sink {
            first_gain
        } else {
            first_props
        };
        tracing::debug!(
            node = id,
            channel_sink,
            first_props,
            first_gain,
            props_changed = changed.props_of.is_some(),
            gain_changed = changed.gain_of.is_some(),
            settling = self.settle.contains_key(&id),
            echo = self.gain_echo.contains_key(&id),
            "classified PipeWire Props event"
        );
        if first && channel_sink {
            // A new channel sink is model-owned at unity. A
            // session-manager restore landing on it (or already in its first
            // value) is re-written once, exactly like a stream restore, and
            // is never adopted as a user change.
            self.settle.insert(
                id,
                Settle {
                    left: 1.0,
                    right: 1.0,
                    until: now + SETTLE_WINDOW,
                },
            );
        }
        let settling = self.settle.contains_key(&id);
        if let Some(guard) = self.settle.get(&id).copied()
            && diverges(param, guard.left, guard.right)
        {
            // A restore landed after the write: re-write the model's value once.
            self.settle.remove(&id);
            self.effects.push(Effect::SetProps {
                node: id,
                write: PropsWrite::StreamGain {
                    left: guard.left,
                    right: guard.right,
                },
            });
            if channel_sink {
                self.gain_echo.insert(
                    id,
                    Settle {
                        until: now + SETTLE_WINDOW,
                        ..guard
                    },
                );
            }
        }
        for op in &mut self.ops {
            if let OpKind::Controls {
                stage: Stage::Verifying { node, .. },
                seen,
                ..
            } = &mut op.kind
                && *node == id
            {
                // clone: the verifying write keeps its own read-back.
                seen.push(param.clone());
            }
        }
        if changed.props_of.is_none() || first {
            return;
        }
        let Some(node) = self.mirror.node(id) else {
            return;
        };
        if !node.info_seen {
            return;
        }
        if node.is_physical_sink()
            && let Some(name) = node.name()
        {
            self.dirty.device_state.insert(name.to_owned());
        } else if channel_sink && changed.gain_of.is_some() && !settling {
            // Only `volume`/`channelVolumes` count: effect controls, boost
            // and mute share this node's `Props` but are not a level change.
            if let Some(expected) = self.gain_echo.get(&id).copied() {
                // Until our write reads back, any other level predates it
                // and is replaced by it; expiry re-checks what remains.
                if !diverges(param, expected.left, expected.right) {
                    self.gain_echo.remove(&id);
                }
            } else if let Some(name) = node.name() {
                tracing::debug!(node = id, node_name = %name, "publishing external channel-sink gain change");
                self.dirty.channel_sink_state.insert(name.to_owned());
            }
        }
    }

    fn on_done(&mut self, seq: i32, now: Instant) {
        match self.phase {
            Phase::Initial { seq: expected, .. } if expected == seq => {
                let next = self.sync();
                self.phase = Phase::Settling {
                    seq: next,
                    deadline: now + CONNECT_BOUND,
                };
                return;
            }
            Phase::Settling { seq: expected, .. } if expected == seq => {
                self.become_ready(now);
                return;
            }
            _ => {}
        }
        for op in std::mem::take(&mut self.ops) {
            if let Some(op) = self.done_op(op, seq, now) {
                self.ops.push(op);
            }
        }
    }

    /// Advance one op for `done(seq)`; `None` once it has been answered.
    fn done_op(&mut self, mut op: Op, seq: i32, now: Instant) -> Option<Op> {
        let complete = match &mut op.kind {
            OpKind::Gain {
                stage: Stage::Written { sync, .. },
                ..
            }
            | OpKind::Metadata { sync, .. }
            | OpKind::Latency { sync, .. } => *sync == seq,
            OpKind::Controls {
                target,
                controls,
                stage,
                seen,
                unverified,
                ..
            } => match *stage {
                Stage::Written { node, sync } if sync == seq => {
                    // The write is applied: enumerate Props behind a second barrier.
                    seen.clear();
                    self.effects.push(Effect::EnumParams {
                        node,
                        kind: ParamKind::Props,
                    });
                    let sync = self.sync();
                    *stage = Stage::Verifying { node, sync };
                    false
                }
                Stage::Verifying { sync, .. } if sync == seq => {
                    match first_unverified(controls, seen) {
                        None => true,
                        Some(control) => {
                            tracing::debug!(
                                node = %target.name,
                                %control,
                                "filter control did not verify; retrying"
                            );
                            *unverified = Some(control);
                            *stage = Stage::RetryAt(now + RETRY_INTERVAL);
                            false
                        }
                    }
                }
                _ => false,
            },
            OpKind::Gain { .. } => false,
        };
        if complete {
            self.finish_op(op, now);
            None
        } else {
            Some(op)
        }
    }

    /// Reply to a completed op.
    fn finish_op(&mut self, op: Op, now: Instant) {
        match op.kind {
            OpKind::Gain {
                left,
                right,
                settle,
                reply,
                stage: Stage::Written { node, .. },
                ..
            } => {
                if settle {
                    self.settle.insert(
                        node,
                        Settle {
                            left,
                            right,
                            until: now + SETTLE_WINDOW,
                        },
                    );
                }
                let _ignored = reply.send(Ok(()));
            }
            OpKind::Gain { reply, .. }
            | OpKind::Controls { reply, .. }
            | OpKind::Metadata { reply, .. } => {
                let _ignored = reply.send(Ok(()));
            }
            OpKind::Latency {
                ids,
                clock,
                seen,
                reply,
                ..
            } => {
                let reports = self.latency_reports(&ids, &seen, clock);
                let _ignored = reply.send(Ok(reports));
            }
        }
    }

    /// A report per sink whose id still names it, from its first
    /// usable Input-direction range.
    fn latency_reports(
        &self,
        ids: &[(String, u32)],
        seen: &BTreeMap<u32, Vec<LatencyParam>>,
        (quantum, rate): (u64, u64),
    ) -> Vec<SinkLatency> {
        let names: BTreeSet<String> = ids.iter().map(|(name, _)| name.to_owned()).collect();
        let current = self.latency_ids(&names);
        let mut reports = Vec::new();
        for (name, id) in ids {
            if !current
                .iter()
                .any(|(other, now)| other == name && now == id)
            {
                continue;
            }
            let Some(params) = seen.get(id) else {
                continue;
            };
            if let Some((minimum_ms, maximum_ms)) = params
                .iter()
                .find_map(|param| playback_latency(param, quantum, rate))
            {
                reports.push(SinkLatency {
                    // clone: the request keeps its own copy of the name list.
                    node_name: name.clone(),
                    minimum_ms,
                    maximum_ms,
                    properties: BTreeMap::from([(
                        String::from("source"),
                        String::from("pipewire-reported-playback"),
                    )]),
                });
            }
        }
        reports
    }

    fn on_error(&mut self, global: u32, message: &str, now: Instant) {
        for mut op in std::mem::take(&mut self.ops) {
            match &mut op.kind {
                OpKind::Gain {
                    stage, last_error, ..
                }
                | OpKind::Controls {
                    stage, last_error, ..
                } => {
                    if let Stage::Written { node, .. } | Stage::Verifying { node, .. } = *stage
                        && node == global
                    {
                        *last_error = Some(message.to_owned());
                        *stage = Stage::RetryAt(now + RETRY_INTERVAL);
                    }
                }
                OpKind::Metadata { metadata, .. } if *metadata == global => {
                    if let OpKind::Metadata { reply, .. } = op.kind {
                        let _ignored = reply.send(Err(ControlError::Rejected {
                            name: String::from(DEFAULT_METADATA),
                            message: message.to_owned(),
                        }));
                    }
                    continue;
                }
                OpKind::Metadata { .. } | OpKind::Latency { .. } => {}
            }
            self.ops.push(op);
        }
    }

    /// Resolve waiting ops, issue writes, retry, and expire deadlines.
    fn advance(&mut self, now: Instant) {
        if self.phase != Phase::Ready {
            return;
        }
        for op in std::mem::take(&mut self.ops) {
            // Nothing is written once the bound has passed.
            if now >= op.deadline {
                expire(op);
            } else {
                let op = self.step(op, now);
                self.ops.push(op);
            }
        }
    }

    /// Issue the write of a resolving op whose node is registered.
    fn step(&mut self, mut op: Op, now: Instant) -> Op {
        match &mut op.kind {
            OpKind::Gain {
                target,
                left,
                right,
                stage,
                ..
            } => {
                if let Some(node) = self.ready_to_write(target, stage, now) {
                    // A later fader write supersedes the value, but not the
                    // outstanding WirePlumber-restore window. A freshly
                    // registered stream may still receive its stale restored
                    // Props after this write, so keep the guard aimed at the
                    // newest model-owned value.
                    if let Some(guard) = self.settle.get_mut(&node) {
                        guard.left = *left;
                        guard.right = *right;
                    }
                    if self
                        .mirror
                        .node(node)
                        .is_some_and(super::mirror::NodeEntry::is_channel_sink)
                    {
                        // Our own level on a channel sink is
                        // never an external change; await its read-back.
                        self.gain_echo.insert(
                            node,
                            Settle {
                                left: *left,
                                right: *right,
                                until: now + SETTLE_WINDOW,
                            },
                        );
                    }
                    self.effects.push(Effect::SetProps {
                        node,
                        write: PropsWrite::StreamGain {
                            left: *left,
                            right: *right,
                        },
                    });
                    let sync = self.sync();
                    *stage = Stage::Written { node, sync };
                }
            }
            OpKind::Controls {
                target,
                controls,
                stage,
                ..
            } => {
                if let Some(node) = self.ready_to_write(target, stage, now) {
                    self.effects.push(Effect::SetProps {
                        node,
                        // clone: the op keeps the expected values for verification.
                        write: PropsWrite::Controls(controls.clone()),
                    });
                    let sync = self.sync();
                    *stage = Stage::Written { node, sync };
                }
            }
            OpKind::Metadata { .. } | OpKind::Latency { .. } => {}
        }
        op
    }

    /// The node to write now: a due retry returns to `Resolve`, and a
    /// resolving write proceeds once its node is registered.
    fn ready_to_write(&self, target: &NodeTarget, stage: &mut Stage, now: Instant) -> Option<u32> {
        if let Stage::RetryAt(at) = *stage
            && now >= at
        {
            *stage = Stage::Resolve;
        }
        if *stage == Stage::Resolve {
            self.mirror.resolve(&target.name, target.pid)
        } else {
            None
        }
    }

    fn become_ready(&mut self, now: Instant) {
        self.phase = Phase::Ready;
        let MirrorStats {
            nodes,
            clients,
            links,
            ports,
            devices,
            metadata,
        } = self.mirror.stats();
        tracing::info!(
            nodes,
            clients,
            links,
            ports,
            devices,
            metadata,
            "PipeWire registry mirror ready"
        );
        self.published = self.summaries();
        self.summaries_stale = false;
        self.dirty = Dirty::default();
        self.effects.push(Effect::Connected);
        for request in std::mem::take(&mut self.deferred) {
            self.serve(request, now);
        }
    }

    fn summaries(&self) -> Published {
        Published {
            nodes: self.mirror.node_summary(),
            streams: self.mirror.streams(),
            devices: self.mirror.device_summary(),
            default_sink: self.mirror.default_sink(),
        }
    }

    /// Publish what changed since the last publication, at most once per kind.
    fn publish_changes(&mut self) {
        let dirty = std::mem::take(&mut self.dirty);
        if dirty.graph && std::mem::take(&mut self.summaries_stale) {
            let nodes = self.mirror.node_summary();
            if nodes != self.published.nodes {
                self.published.nodes = nodes;
                self.effects
                    .push(Effect::Publish(BackendEvent::NodesChanged));
            }
            let streams = self.mirror.streams();
            if streams != self.published.streams {
                self.published.streams = streams;
                self.effects
                    .push(Effect::Publish(BackendEvent::StreamsChanged));
            }
            let devices = self.mirror.device_summary();
            if devices != self.published.devices {
                self.published.devices = devices;
                self.effects
                    .push(Effect::Publish(BackendEvent::DevicesChanged));
            }
        }
        if dirty.metadata {
            let default_sink = self.mirror.default_sink();
            if default_sink != self.published.default_sink {
                // clone: the published copy and the event each need the name.
                self.published.default_sink.clone_from(&default_sink);
                self.effects
                    .push(Effect::Publish(BackendEvent::DefaultSinkChanged {
                        name: default_sink,
                    }));
            }
        }
        for name in dirty.device_state {
            self.effects
                .push(Effect::Publish(BackendEvent::DeviceStateChanged { name }));
        }
        for name in dirty.channel_sink_state {
            self.effects
                .push(Effect::Publish(BackendEvent::ChannelSinkStateChanged {
                    name,
                }));
        }
    }

    /// Stop serving: fail every waiting request and leave the loop. `reason`
    /// is `None` for an orderly shutdown and names the failure otherwise.
    fn finish(&mut self, reason: Option<String>) {
        let was_ready = self.phase == Phase::Ready;
        self.phase = Phase::Finished;
        for request in std::mem::take(&mut self.deferred) {
            request.fail(&ControlError::Disconnected);
        }
        for op in std::mem::take(&mut self.ops) {
            fail_op(op, &ControlError::Disconnected);
        }
        self.settle.clear();
        if let Some(reason) = reason {
            tracing::error!(%reason, "PipeWire control connection lost");
            if was_ready {
                self.effects.push(Effect::Publish(BackendEvent::CoreLost {
                    // clone: the reason is kept for the startup report too.
                    reason: reason.clone(),
                }));
            }
            self.lost = Some(reason);
        }
        self.effects.push(Effect::Exit);
    }
}

fn fail_op(op: Op, error: &ControlError) {
    match op.kind {
        OpKind::Gain { reply, .. }
        | OpKind::Controls { reply, .. }
        | OpKind::Metadata { reply, .. } => {
            // clone: every waiting request receives its own copy of the error.
            let _ignored = reply.send(Err(error.clone()));
        }
        OpKind::Latency { reply, .. } => {
            // clone: every waiting request receives its own copy of the error.
            let _ignored = reply.send(Err(error.clone()));
        }
    }
}

/// Answer an op whose deadline passed with the error its stage implies.
fn expire(op: Op) {
    let bound = |op: &Op| match op.kind {
        OpKind::Metadata { .. } | OpKind::Latency { .. } => QUERY_BOUND.as_millis(),
        _ => REGISTRATION_BOUND.as_millis(),
    };
    let millis = bound(&op);
    match op.kind {
        OpKind::Gain {
            target,
            reply,
            stage,
            last_error,
            ..
        } => {
            let _ignored = reply.send(Err(write_failure(target, stage, last_error, None, millis)));
        }
        OpKind::Controls {
            target,
            reply,
            stage,
            last_error,
            unverified,
            ..
        } => {
            let _ignored = reply.send(Err(write_failure(
                target, stage, last_error, unverified, millis,
            )));
        }
        OpKind::Metadata { reply, .. } => {
            let _ignored = reply.send(Err(ControlError::Timeout(millis)));
        }
        OpKind::Latency { reply, .. } => {
            // A read that cannot complete degrades to "no reports".
            let _ignored = reply.send(Ok(Vec::new()));
        }
    }
}

fn write_failure(
    target: NodeTarget,
    stage: Stage,
    last_error: Option<String>,
    unverified: Option<String>,
    millis: u128,
) -> ControlError {
    if let Some(control) = unverified {
        return ControlError::Unverified {
            name: target.name,
            control,
        };
    }
    if let Some(message) = last_error {
        return ControlError::Rejected {
            name: target.name,
            message,
        };
    }
    match stage {
        Stage::Resolve => ControlError::NotRegistered { name: target.name },
        Stage::Written { .. } | Stage::Verifying { .. } | Stage::RetryAt(_) => {
            ControlError::Timeout(millis)
        }
    }
}

/// Control names must be non-empty and values finite (no NaN).
fn validate_controls(controls: Vec<(String, f64)>) -> Result<Vec<(String, f32)>, ControlError> {
    controls
        .into_iter()
        .map(|(name, value)| {
            if name.is_empty() {
                return Err(ControlError::InvalidControl(String::from(
                    "control names must be non-empty",
                )));
            }
            #[expect(
                clippy::cast_possible_truncation,
                reason = "filter-graph controls are 32-bit floats; the range is checked below"
            )]
            let narrow = value as f32;
            if !value.is_finite() || !narrow.is_finite() {
                return Err(ControlError::InvalidControl(format!(
                    "{name} must be a finite number"
                )));
            }
            Ok((name, narrow))
        })
        .collect()
}

/// The first control whose first read-back differs from the
/// written 32-bit value by more than 1e-4, or is absent.
fn first_unverified(controls: &[(String, f32)], seen: &[PropsParam]) -> Option<String> {
    controls.iter().find_map(|(name, expected)| {
        let actual = seen
            .iter()
            .flat_map(|param| param.params.iter())
            .find(|(candidate, _)| candidate == name)
            .map(|(_, value)| *value);
        match actual {
            Some(actual) if (actual - f64::from(*expected)).abs() <= VERIFY_TOLERANCE => None,
            _ => Some(name.to_owned()),
        }
    })
}

/// Whether a `Props` read-back differs from a written stream gain: the
/// master volume is not 1.0 or the first two channel volumes differ.
fn diverges(param: &PropsParam, left: f32, right: f32) -> bool {
    let volume = param
        .volume
        .is_some_and(|volume| (volume - 1.0).abs() > SETTLE_TOLERANCE);
    let channels = param.channel_volumes.as_ref().is_some_and(|channels| {
        match (channels.first(), channels.get(1)) {
            (Some(l), Some(r)) => {
                (l - left).abs() > SETTLE_TOLERANCE || (r - right).abs() > SETTLE_TOLERANCE
            }
            (Some(l), None) => (l - left).abs() > SETTLE_TOLERANCE,
            _ => false,
        }
    });
    volume || channels
}

/// One Input-direction range in milliseconds, accepted only when
/// every component is finite and non-negative and `0 < min ≤ max ≤ 2000`;
/// both bounds rounded to 0.1 ms ([`round_tenth`]).
fn playback_latency(param: &LatencyParam, quantum: u64, rate: u64) -> Option<(f64, f64)> {
    if !param.input || quantum == 0 || rate == 0 {
        return None;
    }
    let values = [
        param.min_quantum,
        param.max_quantum,
        param.min_rate,
        param.max_rate,
        param.min_ns,
        param.max_ns,
    ];
    if values
        .iter()
        .any(|value| !value.is_finite() || *value < 0.0)
    {
        return None;
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "clock values are small positive integers, exact in f64"
    )]
    let (quantum, rate) = (quantum as f64, rate as f64);
    let milliseconds =
        |q: f64, r: f64, ns: f64| (q * quantum / rate + r / rate + ns / 1e9) * 1000.0;
    let minimum = milliseconds(param.min_quantum, param.min_rate, param.min_ns);
    let maximum = milliseconds(param.max_quantum, param.max_rate, param.max_ns);
    if !(0.0 < minimum && minimum <= maximum && maximum <= 2000.0) {
        return None;
    }
    Some((round_tenth(minimum), round_tenth(maximum)))
}

/// One decimal place, correctly rounded from the exact binary value.
fn round_tenth(value: f64) -> f64 {
    format!("{value:.1}").parse().unwrap_or(value)
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(super) use fixture_tests::{test_diverges, test_playback_latency};
