//! The pure vocabulary between the `PipeWire` binding and the control state.
//!
//! The binding (`crate::binding`, the only module that imports `pipewire` or
//! `libspa`) turns registry, proxy and core callbacks into [`GraphEvent`]s and
//! carries out [`Effect`]s. Everything in between is plain data, so the
//! registry mirror and the command handling are tested with scripted events.

use std::collections::BTreeMap;

use myxstream_mixer::backend::BackendEvent;

/// Linux `EPIPE`: the error `PipeWire` reports on the core when its
/// connection is gone.
const EPIPE: i32 = 32;

/// Whether a core (`id 0`) error means the connection is lost. Only
/// `-EPIPE` does, as in `PipeWire`'s own tools; other core errors are logged
/// and surfaced as errors.
pub(crate) fn is_core_loss(res: i32) -> bool {
    res == -EPIPE
}

/// Object properties as the registry or an info event reports them.
pub(crate) type Props = BTreeMap<String, String>;

/// The `PipeWire` interface of a global object.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ObjectKind {
    Node,
    Client,
    Link,
    Port,
    Device,
    Metadata,
    Other,
}

/// The decoded `Props` param of a node (`SPA_TYPE_OBJECT_Props`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PropsParam {
    pub volume: Option<f32>,
    pub mute: Option<bool>,
    pub channel_volumes: Option<Vec<f32>>,
    /// The filter-graph `params` struct as `(name, value)` pairs, in order.
    pub params: Vec<(String, f64)>,
}

/// The decoded `Latency` param of a node (`SPA_TYPE_OBJECT_ParamLatency`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LatencyParam {
    /// `true` for `SPA_DIRECTION_INPUT`, the playback direction.
    pub input: bool,
    pub min_quantum: f64,
    pub max_quantum: f64,
    pub min_rate: f64,
    pub max_rate: f64,
    pub min_ns: f64,
    pub max_ns: f64,
}

/// One input from the graph.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum GraphEvent {
    /// A registry `global` event.
    Global {
        id: u32,
        kind: ObjectKind,
        props: Props,
    },
    /// A registry `global_remove` event.
    GlobalRemoved { id: u32 },
    /// A node or client `info` event carrying its full property set.
    Info { id: u32, props: Props },
    /// A link `info` event.
    LinkInfo {
        id: u32,
        output_node: u32,
        input_node: u32,
    },
    /// A node `param` event for `Props`, from an enumeration or a subscription.
    ///
    /// Param events are correlated by node and by the sync barriers around
    /// the enumeration, not by `seq`: the protocol may substitute its own
    /// message sequence for the requested one.
    Props { id: u32, param: PropsParam },
    /// A node `param` event for `Latency`.
    Latency { id: u32, param: LatencyParam },
    /// A metadata `property` event. `key == None` clears every property of `subject`.
    Metadata {
        id: u32,
        subject: u32,
        key: Option<String>,
        value: Option<String>,
    },
    /// The core `done` event answering `Effect::Sync { seq }`.
    Done { seq: i32 },
    /// An error reported on a bound proxy (`global` is its global id, when known).
    Error {
        global: Option<u32>,
        res: i32,
        message: String,
    },
    /// The core connection failed or the loop could not continue.
    CoreLost { reason: String },
}

/// A value the binding writes to a node's `Props`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PropsWrite {
    /// `{ volume: 1.0, channelVolumes: [ left, right ] }`.
    StreamGain { left: f32, right: f32 },
    /// `{ params = [ "name" value … ] }`.
    Controls(Vec<(String, f32)>),
}

/// The param an enumeration asks for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ParamKind {
    Props,
    Latency,
}

/// One action the binding performs for the control state.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Effect {
    /// `Node::set_param(Props, …)`.
    SetProps { node: u32, write: PropsWrite },
    /// `Node::enum_params(_, kind, 0, u32::MAX)`.
    EnumParams { node: u32, kind: ParamKind },
    /// `Node::subscribe_params(&[Props])`.
    SubscribeProps { node: u32 },
    /// `Metadata::set_property(subject, key, type, value)`; `value == None` deletes.
    SetMetadata {
        metadata: u32,
        subject: u32,
        key: String,
        type_: Option<String>,
        value: Option<String>,
    },
    /// `Core::sync`; answered by `GraphEvent::Done { seq }`. The binding maps
    /// the protocol's returned sequence back to this `seq`.
    Sync { seq: i32 },
    /// The initial registry burst and every first info event have arrived.
    Connected,
    /// Deliver a notification to the backend's owner.
    Publish(BackendEvent),
    /// Leave the loop (shutdown or core loss).
    Exit,
}

#[cfg(test)]
#[path = "tests/event.rs"]
mod tests;
