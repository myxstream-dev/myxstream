//! The thin adapter over `pipewire-rs`: the only module of the product that
//! imports `pipewire` or `libspa`.
//!
//! The meter `MainLoop` thread is in [`meters`]. This module owns the control
//! `MainLoop` on one named thread, turns registry, proxy
//! and core callbacks into [`GraphEvent`]s, carries out [`Effect`]s, and runs
//! [`driver::drive`]. No decision is taken here; the logic is in
//! `crate::control` and is tested without a `PipeWire` server.

mod meters;
mod pod;

use std::collections::HashMap;
use std::ffi::CString;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use myxstream_mixer::backend::BackendEventSink;
use myxstream_mixer::gain::StereoGain;
use pipewire::client::{Client, ClientChangeMask, ClientListener};
use pipewire::context::ContextRc;
use pipewire::core::{CoreRc, PW_ID_CORE};
use pipewire::link::{Link, LinkListener};
use pipewire::loop_::Timeout;
use pipewire::main_loop::MainLoopRc;
use pipewire::metadata::{Metadata, MetadataListener};
use pipewire::node::{Node, NodeChangeMask, NodeListener};
use pipewire::properties::PropertiesBox;
use pipewire::proxy::ProxyT;
use pipewire::registry::{GlobalObject, RegistryRc};
use pipewire::spa::param::ParamType;
use pipewire::spa::pod::Pod;
use pipewire::spa::utils::dict::DictRef;
use pipewire::types::ObjectType;
use tokio::sync::oneshot;

use crate::control::driver::{self, Ended, Graph, Input};
use crate::control::event::{Effect, GraphEvent, ObjectKind, ParamKind, Props, is_core_loss};
use crate::control::handle::{Control, ControlHandle, RequestTx};
use crate::control::mirror::DEFAULT_METADATA;
use crate::control::request::{CONNECT_BOUND, ControlError, MetadataWrite, NodeTarget, Request};

pub use meters::PwMeters;

/// The pod codec, reachable from `crate::bench_support` only.
#[cfg(feature = "bench")]
pub(crate) use pod::{decode_props, encode_props};

/// The control thread's name. Linux keeps 15 bytes of a
/// thread name, so names stay within that.
const THREAD_NAME: &str = "myx-pw-ctl";
/// The helper that joins the control thread after a drop.
const JOIN_THREAD_NAME: &str = "myx-pw-cjoin";
/// How long the control's `disconnect` and the meter plane's `stop` wait
/// for their threads to leave.
const JOIN_BOUND: Duration = Duration::from_secs(2);
const JOIN_POLL: Duration = Duration::from_millis(10);

/// Wait at most [`JOIN_BOUND`] for `threads` to finish, polling every
/// [`JOIN_POLL`] so the runtime never blocks on `join`; then join each
/// finished one (`panicked` runs if it panicked) and detach the rest
/// (`detached` runs). The handles stay in `threads` while waiting.
async fn join_within(threads: &mut Vec<JoinHandle<()>>, panicked: fn(), detached: fn()) {
    let deadline = tokio::time::Instant::now() + JOIN_BOUND;
    while threads.iter().any(|thread| !thread.is_finished())
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(JOIN_POLL).await;
    }
    for thread in std::mem::take(threads) {
        if !thread.is_finished() {
            detached();
        } else if thread.join().is_err() {
            panicked();
        }
    }
}

/// Join `threads` on a short-lived thread named `name`, so a drop on a
/// runtime worker never blocks; `panicked` runs for each that panicked.
fn join_off_thread(
    name: &str,
    threads: Vec<JoinHandle<()>>,
    panicked: fn(),
) -> std::io::Result<()> {
    let joiner = move || {
        for thread in threads {
            if thread.join().is_err() {
                panicked();
            }
        }
    };
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(joiner)
        .map(drop)
}

/// Requests to the control thread over `pipewire::channel`, which wakes the
/// loop. The channel is unbounded by count; it is bounded in practice by its
/// callers: one mutation task and the bounded query tasks, each awaiting
/// its reply before sending again.
pub(crate) struct PipeWireTx {
    tx: pipewire::channel::Sender<Request>,
    /// Set while the thread runs its loop; requests fail fast otherwise.
    alive: Arc<AtomicBool>,
}

impl Clone for PipeWireTx {
    fn clone(&self) -> Self {
        Self {
            // clone: each reader handle owns a sender of the same channel.
            tx: self.tx.clone(),
            // clone: every sender observes the one liveness flag.
            alive: Arc::clone(&self.alive),
        }
    }
}

impl std::fmt::Debug for PipeWireTx {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PipeWireTx")
            .field("alive", &self.alive.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

impl RequestTx for PipeWireTx {
    fn send(&self, request: Request) -> Result<(), Request> {
        if !self.alive.load(Ordering::Acquire) {
            return Err(request);
        }
        self.tx.send(request)
    }
}

/// The control context's properties. `module.rt = false` keeps the
/// distribution `client.conf` from loading `libpipewire-module-rt` (its
/// condition is `module.rt = !false`): this context runs no data thread, so
/// it neither needs realtime nor may inherit the portal path that this setting
/// disables.
pub(crate) const CONTROL_CONTEXT_PROPS: &[(&str, &str)] = &[("module.rt", "false")];

fn context_properties() -> PropertiesBox {
    let mut properties = PropertiesBox::new();
    for (key, value) in CONTROL_CONTEXT_PROPS {
        properties.insert(*key, *value);
    }
    properties
}

/// One client connection's parts: main loop, context, core and registry.
type Connection = (MainLoopRc, ContextRc, CoreRc, RegistryRc);

/// Initialise `pipewire`, then connect one client: its main loop, a context
/// with the thread's `properties`, the core and the registry. Shared by
/// the control and meter threads; a failure is the reason, each step's text
/// prefixed with `prefix` (empty for the control thread, `"meter "` for the
/// meter thread), as it reaches the error log and the caller's error.
fn connect_client(prefix: &str, properties: fn() -> PropertiesBox) -> Result<Connection, String> {
    pipewire::init();
    let main_loop = MainLoopRc::new(None).map_err(|error| format!("{prefix}main loop: {error}"))?;
    let context = ContextRc::new(&main_loop, Some(properties()))
        .map_err(|error| format!("{prefix}context: {error}"))?;
    let core = context
        .connect_rc(None)
        .map_err(|error| format!("{prefix}connect: {error}"))?;
    let registry = core
        .get_registry_rc()
        .map_err(|error| format!("{prefix}registry: {error}"))?;
    Ok((main_loop, context, core, registry))
}

/// The product [`Control`]: a control thread started by `connect`, used once.
///
/// The request channel exists from construction, so read handles taken
/// before `connect` are valid (they answer `Disconnected` until the thread
/// runs). Dropping the control stops the thread and joins it off the runtime.
pub struct PwControl {
    handle: ControlHandle<PipeWireTx>,
    alive: Arc<AtomicBool>,
    /// The thread's end of the channel, until `connect` hands it over.
    pending: Option<pipewire::channel::Receiver<Request>>,
    join: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for PwControl {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PwControl")
            .field("handle", &self.handle)
            .field("alive", &self.alive.load(Ordering::Acquire))
            .field("connected", &self.pending.is_none())
            .field("running", &self.join.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for PwControl {
    fn default() -> Self {
        Self::new()
    }
}

impl PwControl {
    /// A control that connects when the backend starts.
    #[must_use]
    pub fn new() -> Self {
        let (tx, rx) = pipewire::channel::channel::<Request>();
        let alive = Arc::new(AtomicBool::new(false));
        Self {
            handle: ControlHandle::new(PipeWireTx {
                tx,
                // clone: the handle and the control share the liveness flag.
                alive: Arc::clone(&alive),
            }),
            alive,
            pending: Some(rx),
            join: None,
        }
    }
}

impl Drop for PwControl {
    fn drop(&mut self) {
        let Some(join) = self.join.take() else {
            return;
        };
        self.handle.shutdown();
        // The loop leaves within one iteration of the shutdown request.
        let panicked = || tracing::error!("PipeWire control thread panicked");
        if let Err(error) = join_off_thread(JOIN_THREAD_NAME, vec![join], panicked) {
            tracing::warn!(%error, "could not join the PipeWire control thread; it stops on its own");
        }
    }
}

#[async_trait]
impl Control for PwControl {
    type Reader = ControlHandle<PipeWireTx>;

    fn reader(&self) -> Self::Reader {
        // clone: a reader is a sender of the same request channel.
        self.handle.clone()
    }

    async fn connect(&mut self, events: Arc<dyn BackendEventSink>) -> Result<(), ControlError> {
        if self.join.is_some() {
            return Ok(());
        }
        let Some(rx) = self.pending.take() else {
            return Err(ControlError::Unavailable(String::from(
                "the control thread cannot be restarted",
            )));
        };
        let (startup_tx, startup_rx) = oneshot::channel();
        self.alive.store(true, Ordering::Release);
        // clone: the thread clears the flag when it leaves its loop.
        let thread_alive = Arc::clone(&self.alive);
        let join = std::thread::Builder::new()
            .name(String::from(THREAD_NAME))
            .spawn(move || {
                run_thread(rx, events.as_ref(), startup_tx);
                thread_alive.store(false, Ordering::Release);
            })
            .map_err(|error| {
                self.alive.store(false, Ordering::Release);
                ControlError::Unavailable(format!("control thread: {error}"))
            })?;
        self.join = Some(join);
        // Two registry barriers, each bounded by CONNECT_BOUND, plus a margin.
        let bound = CONNECT_BOUND * 2 + Duration::from_secs(1);
        let outcome = match tokio::time::timeout(bound, startup_rx).await {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(Ok(Err(reason))) => Err(ControlError::Unavailable(reason)),
            Ok(Err(_closed)) => Err(ControlError::Unavailable(String::from(
                "the control thread ended during startup",
            ))),
            Err(_elapsed) => Err(ControlError::Timeout(bound.as_millis())),
        };
        if outcome.is_err() {
            self.disconnect().await;
        }
        outcome
    }

    async fn disconnect(&mut self) {
        let Some(join) = self.join.take() else {
            return;
        };
        self.handle.shutdown();
        let panicked = || tracing::error!("PipeWire control thread panicked");
        let detached =
            || tracing::warn!("PipeWire control thread did not stop within the bound; detached");
        join_within(&mut vec![join], panicked, detached).await;
    }

    async fn stream_gain(
        &self,
        target: NodeTarget,
        gain: StereoGain,
        settle: bool,
    ) -> Result<(), ControlError> {
        self.handle.stream_gain(target, gain, settle).await
    }

    async fn filter_controls(
        &self,
        target: NodeTarget,
        controls: Vec<(String, f64)>,
    ) -> Result<(), ControlError> {
        self.handle.filter_controls(target, controls).await
    }

    async fn write_metadata(&self, write: MetadataWrite) -> Result<(), ControlError> {
        self.handle.write_metadata(write).await
    }
}

/// Raw inputs from callbacks. Proxies and listeners are created inside the
/// registry callback (so no event can be missed) and handed to the graph.
enum Raw {
    Event(GraphEvent),
    Request(Request),
    Done(i32),
    ProxyError {
        proxy: u32,
        res: i32,
        message: String,
    },
    Node(u32, Node, NodeListener),
    Client(u32, Client, ClientListener),
    Link(u32, Link, LinkListener),
    Metadata(u32, Metadata, MetadataListener),
}

/// The thread body: connect, register callbacks, drive the control state.
fn run_thread(
    rx: pipewire::channel::Receiver<Request>,
    events: &dyn BackendEventSink,
    startup: oneshot::Sender<Result<(), String>>,
) {
    let (main_loop, _context, core, registry) = match connect_client("", context_properties) {
        Ok(parts) => parts,
        Err(reason) => {
            tracing::error!(%reason, "PipeWire control connection failed");
            let _ignored = startup.send(Err(reason));
            return;
        }
    };

    // Callbacks only push to this queue; the driver drains it after each
    // loop iteration. Unbounded by count, bounded by what the server sends
    // during one iteration.
    let (raw_tx, raw_rx) = mpsc::channel::<Raw>();

    // clone: the core callback owns its sender.
    let core_tx = raw_tx.clone();
    // clone: the error callback owns its sender.
    let error_tx = raw_tx.clone();
    let _core_listener = core
        .add_listener_local()
        .done(move |id, seq| {
            if id == PW_ID_CORE {
                let _ignored = core_tx.send(Raw::Done(seq.seq()));
            }
        })
        .error(move |id, _seq, res, message| {
            let raw = if id == PW_ID_CORE && is_core_loss(res) {
                Raw::Event(GraphEvent::CoreLost {
                    reason: format!("core error {res}: {message}"),
                })
            } else if id == PW_ID_CORE {
                Raw::Event(GraphEvent::Error {
                    global: None,
                    res,
                    message: message.to_owned(),
                })
            } else {
                Raw::ProxyError {
                    proxy: id,
                    res,
                    message: message.to_owned(),
                }
            };
            let _ignored = error_tx.send(raw);
        })
        .register();

    let registry_weak = registry.downgrade();
    // clone: the global callback owns its sender.
    let global_tx = raw_tx.clone();
    // clone: the removal callback owns its sender.
    let remove_tx = raw_tx.clone();
    let _registry_listener = registry
        .add_listener_local()
        .global(move |global| {
            let Some(registry) = registry_weak.upgrade() else {
                return;
            };
            on_global(&registry, global, &global_tx);
        })
        .global_remove(move |id| {
            let _ignored = remove_tx.send(Raw::Event(GraphEvent::GlobalRemoved { id }));
        })
        .register();

    // clone: the command receiver callback owns its sender.
    let request_tx = raw_tx.clone();
    let _attached = rx.attach(main_loop.loop_(), move |request| {
        let _ignored = request_tx.send(Raw::Request(request));
    });

    let mut graph = LiveGraph {
        main_loop: &main_loop,
        core: &core,
        raw_rx,
        raw_tx,
        nodes: HashMap::new(),
        clients: HashMap::new(),
        links: HashMap::new(),
        metadata: HashMap::new(),
        proxies: HashMap::new(),
        syncs: HashMap::new(),
        queued: false,
    };
    match driver::drive(&mut graph, events, startup, Instant::now) {
        Ended::Shutdown => tracing::info!("PipeWire control thread stopped"),
        Ended::Lost(reason) => tracing::error!(%reason, "PipeWire control thread ended"),
    }
}

fn kind_of(type_: &ObjectType) -> ObjectKind {
    match type_ {
        ObjectType::Node => ObjectKind::Node,
        ObjectType::Client => ObjectKind::Client,
        ObjectType::Link => ObjectKind::Link,
        ObjectType::Port => ObjectKind::Port,
        ObjectType::Device => ObjectKind::Device,
        ObjectType::Metadata => ObjectKind::Metadata,
        _ => ObjectKind::Other,
    }
}

fn props_of(dict: Option<&DictRef>) -> Props {
    dict.map(|dict| {
        dict.iter()
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect()
    })
    .unwrap_or_default()
}

fn decode_param_event(
    id: u32,
    index: u32,
    param_type: ParamType,
    param: Option<&Pod>,
) -> Option<GraphEvent> {
    let bytes = param.map(Pod::as_bytes)?;
    if param_type == ParamType::Props {
        pod::decode_props(bytes).map(|param| {
            tracing::debug!(
                node = id,
                index,
                volume = ?param.volume,
                channel_volumes = ?param.channel_volumes,
                mute = ?param.mute,
                controls = param.params.len(),
                "received PipeWire Props event"
            );
            GraphEvent::Props { id, param }
        })
    } else if param_type == ParamType::Latency {
        pod::decode_latency(bytes).map(|param| GraphEvent::Latency { id, param })
    } else {
        None
    }
}

/// Mirror a global and bind the objects the control state needs: every node
/// (info, `Props`/`Latency` params), client (info: process id), link (info:
/// endpoints) and the `default`/`settings` metadata.
fn on_global(registry: &RegistryRc, global: &GlobalObject<&DictRef>, tx: &mpsc::Sender<Raw>) {
    let id = global.id;
    let kind = kind_of(&global.type_);
    // The mirror only counts ports and ignores other globals, so their
    // properties are never copied.
    let props = match kind {
        ObjectKind::Port | ObjectKind::Other => Props::new(),
        ObjectKind::Node
        | ObjectKind::Client
        | ObjectKind::Link
        | ObjectKind::Device
        | ObjectKind::Metadata => props_of(global.props),
    };
    let metadata_name = props.get("metadata.name").map(String::as_str);
    let bind_metadata = matches!(metadata_name, Some(DEFAULT_METADATA | "settings"));
    let _ignored = tx.send(Raw::Event(GraphEvent::Global { id, kind, props }));
    match kind {
        ObjectKind::Node => {
            let Ok(node) = registry.bind::<Node, _>(global) else {
                return;
            };
            // clone: the info callback owns its sender.
            let info_tx = tx.clone();
            // clone: the param callback owns its sender.
            let param_tx = tx.clone();
            let listener = node
                .add_listener_local()
                .info(move |info| {
                    if info.change_mask().contains(NodeChangeMask::PROPS) {
                        let _ignored = info_tx.send(Raw::Event(GraphEvent::Info {
                            id,
                            props: props_of(info.props()),
                        }));
                    }
                })
                .param(move |_seq, param_type, index, _next, param| {
                    if let Some(event) = decode_param_event(id, index, param_type, param) {
                        let _ignored = param_tx.send(Raw::Event(event));
                    }
                })
                .register();
            let _ignored = tx.send(Raw::Node(id, node, listener));
        }
        ObjectKind::Client => {
            let Ok(client) = registry.bind::<Client, _>(global) else {
                return;
            };
            // clone: the info callback owns its sender.
            let info_tx = tx.clone();
            let listener = client
                .add_listener_local()
                .info(move |info| {
                    if info.change_mask().contains(ClientChangeMask::PROPS) {
                        let _ignored = info_tx.send(Raw::Event(GraphEvent::Info {
                            id,
                            props: props_of(info.props()),
                        }));
                    }
                })
                .register();
            let _ignored = tx.send(Raw::Client(id, client, listener));
        }
        ObjectKind::Link => {
            let Ok(link) = registry.bind::<Link, _>(global) else {
                return;
            };
            // clone: the info callback owns its sender.
            let info_tx = tx.clone();
            let listener = link
                .add_listener_local()
                .info(move |info| {
                    let _ignored = info_tx.send(Raw::Event(GraphEvent::LinkInfo {
                        id,
                        output_node: info.output_node_id(),
                        input_node: info.input_node_id(),
                    }));
                })
                .register();
            let _ignored = tx.send(Raw::Link(id, link, listener));
        }
        ObjectKind::Metadata if bind_metadata => {
            let Ok(metadata) = registry.bind::<Metadata, _>(global) else {
                return;
            };
            // clone: the property callback owns its sender.
            let property_tx = tx.clone();
            let listener = metadata
                .add_listener_local()
                .property(move |subject, key, _type, value| {
                    let _ignored = property_tx.send(Raw::Event(GraphEvent::Metadata {
                        id,
                        subject,
                        key: key.map(str::to_owned),
                        value: value.map(str::to_owned),
                    }));
                    0
                })
                .register();
            let _ignored = tx.send(Raw::Metadata(id, metadata, listener));
        }
        ObjectKind::Metadata | ObjectKind::Port | ObjectKind::Device | ObjectKind::Other => {}
    }
}

/// The live [`Graph`]: proxies keyed by global id, plus the maps that turn
/// protocol sequences and proxy ids back into the control state's terms.
struct LiveGraph<'a> {
    main_loop: &'a MainLoopRc,
    core: &'a CoreRc,
    raw_rx: mpsc::Receiver<Raw>,
    raw_tx: mpsc::Sender<Raw>,
    nodes: HashMap<u32, (Node, NodeListener)>,
    clients: HashMap<u32, (Client, ClientListener)>,
    links: HashMap<u32, (Link, LinkListener)>,
    metadata: HashMap<u32, (Metadata, MetadataListener)>,
    /// Local proxy id → global id, for error attribution.
    proxies: HashMap<u32, u32>,
    /// The protocol's sync sequence → the control state's.
    syncs: HashMap<i32, i32>,
    /// `apply` queued an input; the next poll must not wait.
    queued: bool,
}

impl LiveGraph<'_> {
    fn bound(&mut self, global: u32, proxy: u32) {
        self.proxies.retain(|_, owner| *owner != global);
        self.proxies.insert(proxy, global);
    }

    fn forget(&mut self, global: u32) {
        self.nodes.remove(&global);
        self.clients.remove(&global);
        self.links.remove(&global);
        self.metadata.remove(&global);
        self.proxies.retain(|_, owner| *owner != global);
    }

    fn fail(&mut self, global: u32, message: &str) {
        self.queued = true;
        let _ignored = self.raw_tx.send(Raw::Event(GraphEvent::Error {
            global: Some(global),
            res: -1,
            message: message.to_owned(),
        }));
    }
}

impl Graph for LiveGraph<'_> {
    fn poll(&mut self, timeout: Duration, inputs: &mut Vec<Input>) {
        // Inputs queued by `apply` are served without waiting.
        let wait = if std::mem::take(&mut self.queued) {
            Duration::ZERO
        } else {
            timeout
        };
        let _dispatched = self.main_loop.loop_().iterate(Timeout::Finite(wait));
        while let Ok(raw) = self.raw_rx.try_recv() {
            match raw {
                Raw::Event(event) => {
                    if let GraphEvent::GlobalRemoved { id } = &event {
                        self.forget(*id);
                    }
                    inputs.push(Input::Event(event));
                }
                Raw::Request(request) => inputs.push(Input::Request(request)),
                Raw::Done(protocol) => {
                    if let Some(seq) = self.syncs.remove(&protocol) {
                        inputs.push(Input::Event(GraphEvent::Done { seq }));
                    }
                }
                Raw::ProxyError {
                    proxy,
                    res,
                    message,
                } => inputs.push(Input::Event(GraphEvent::Error {
                    global: self.proxies.get(&proxy).copied(),
                    res,
                    message,
                })),
                Raw::Node(id, node, listener) => {
                    self.bound(id, node.upcast_ref().id());
                    self.nodes.insert(id, (node, listener));
                }
                Raw::Client(id, client, listener) => {
                    self.bound(id, client.upcast_ref().id());
                    self.clients.insert(id, (client, listener));
                }
                Raw::Link(id, link, listener) => {
                    self.bound(id, link.upcast_ref().id());
                    self.links.insert(id, (link, listener));
                }
                Raw::Metadata(id, metadata, listener) => {
                    self.bound(id, metadata.upcast_ref().id());
                    self.metadata.insert(id, (metadata, listener));
                }
            }
        }
    }

    fn apply(&mut self, effect: Effect) {
        match effect {
            Effect::SetProps { node, write } => {
                let Some((proxy, _)) = self.nodes.get(&node) else {
                    self.fail(node, "node is not bound");
                    return;
                };
                let written = pod::encode_props(&write).and_then(|bytes| {
                    Pod::from_bytes(&bytes).map(|pod| proxy.set_param(ParamType::Props, 0, pod))
                });
                if written.is_none() {
                    self.fail(node, "could not encode the Props pod");
                }
            }
            Effect::EnumParams { node, kind } => {
                let Some((proxy, _)) = self.nodes.get(&node) else {
                    self.fail(node, "node is not bound");
                    return;
                };
                let param = match kind {
                    ParamKind::Props => ParamType::Props,
                    ParamKind::Latency => ParamType::Latency,
                };
                proxy.enum_params(0, Some(param), 0, u32::MAX);
            }
            Effect::SubscribeProps { node } => {
                if let Some((proxy, _)) = self.nodes.get(&node) {
                    proxy.subscribe_params(&[ParamType::Props]);
                }
            }
            Effect::SetMetadata {
                metadata,
                subject,
                key,
                type_,
                value,
            } => {
                let Some((proxy, _)) = self.metadata.get(&metadata) else {
                    self.fail(metadata, "metadata is not bound");
                    return;
                };
                // Interior NUL bytes cannot cross the C API; refuse instead of panicking.
                let key = CString::new(key).ok();
                let type_ = type_.map(CString::new).transpose().ok();
                let value = value.map(CString::new).transpose().ok();
                match (key, type_, value) {
                    (Some(key), Some(type_), Some(value)) => {
                        proxy.set_property_cstr(subject, &key, type_.as_deref(), value.as_deref());
                    }
                    _ => self.fail(metadata, "metadata text contains a NUL byte"),
                }
            }
            Effect::Sync { seq } => match self.core.sync(seq) {
                Ok(protocol) => {
                    self.syncs.insert(protocol.seq(), seq);
                }
                Err(error) => {
                    self.queued = true;
                    let _ignored = self.raw_tx.send(Raw::Event(GraphEvent::CoreLost {
                        reason: format!("sync: {error}"),
                    }));
                }
            },
            Effect::Connected | Effect::Publish(_) | Effect::Exit => {}
        }
    }
}

#[cfg(test)]
#[path = "tests/connect.rs"]
mod connect_tests;

#[cfg(test)]
mod tests;
