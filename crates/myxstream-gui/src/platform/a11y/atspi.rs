//! The AT-SPI transport: `accesskit_unix` in a subscription worker.
//!
//! [`subscription`] runs one worker for the whole process. It first checks
//! that AT-SPI is reachable - the D-Bus session bus accepts a connection
//! ([`session_bus_reachable`]); the bus is absent in tests and CI - and
//! otherwise logs a `warn` and ends, so the GUI runs without the adapter.
//! When reachable it creates the `accesskit_unix::Adapter`, announces
//! [`Event::Ready`] with its command channel, and then owns the adapter (one owner, reached
//! through channels):
//!
//! - commands from the application ([`Command`]) are applied in order;
//! - `accesskit_unix` calls its handlers on its own thread. Activation and
//!   deactivation write a latest-value [`watch`] (never blocking that
//!   thread); action requests go through a bounded channel
//!   with `try_send`. The worker forwards both as [`Event`]s.
//!
//! **Full trees on (re)activation.** The activation handler cannot reach
//! the tree, so it returns none and the adapter waits for a complete one.
//! The worker therefore mirrors every node it has sent ([`Mirror`]) and
//! hands the adapter the whole mirrored tree whenever the activation epoch
//! moved since its last delivery - read inside the update callback, under
//! the adapter's own lock, so an activation can never be followed by a
//! partial tree.
//!
//! **Stopping.** On every return after [`Event::Ready`] (the adapter's
//! thread or bus went away, or the application dropped its commands) the
//! worker sends [`Event::Stopped`], and the application stops collecting.
//!
//! **Runtime.** `accesskit_unix` runs with
//! its `async-io` feature: its D-Bus loop runs on the crate's own thread
//! under `async-executor`, not on a second tokio runtime. zbus is built
//! with both backends (`ashpd` asks for tokio). It chooses per thread,
//! tokio only where a tokio runtime is current (zbus 5.19
//! `abstractions/mod.rs:45-55`), and latches that choice per connection
//! (`abstractions/executor.rs:83-90`). So the adapter's connection uses
//! async-io, while `ashpd`'s, built inside iced's runtime, stays on tokio.
//! The crate's thread can panic on two bus faults.

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use accesskit::{
    ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, Node, NodeId, TreeId,
    TreeInfo, TreeUpdate,
};
use futures::SinkExt as _;
use iced::Subscription;
use tokio::sync::{mpsc, watch};

use super::{Command, Commands, Event};

/// Events buffered between the worker and iced.
const EVENT_BUFFER: usize = 64;
/// Action requests buffered from the adapter's thread; more are dropped
/// (a screen reader sends one per user gesture).
const ACTION_BUFFER: usize = 32;
/// Commands buffered from the application; a full queue loses one update,
/// after which the application sends a complete tree.
const COMMAND_BUFFER: usize = 64;

/// The accessibility worker (one per process).
pub fn subscription() -> Subscription<Event> {
    Subscription::run(stream)
}

fn stream() -> impl futures::Stream<Item = Event> + use<> {
    iced::stream::channel(EVENT_BUFFER, async move |output| run(output).await)
}

/// The adapter's activation state as its handlers report it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Activity {
    /// Bumped by every activation.
    epoch: u64,
    active: bool,
}

/// `request_initial_tree`: records the activation; the worker sends the
/// tree (the handler cannot reach it).
#[derive(Debug)]
struct OnActivate(watch::Sender<Activity>);

impl ActivationHandler for OnActivate {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        self.0.send_modify(|activity| {
            activity.epoch = activity.epoch.wrapping_add(1);
            activity.active = true;
        });
        None
    }
}

#[derive(Debug)]
struct OnDeactivate(watch::Sender<Activity>);

impl DeactivationHandler for OnDeactivate {
    fn deactivate_accessibility(&mut self) {
        self.0.send_modify(|activity| activity.active = false);
    }
}

#[derive(Debug)]
struct OnAction(mpsc::Sender<ActionRequest>);

impl ActionHandler for OnAction {
    fn do_action(&mut self, request: ActionRequest) {
        if self.0.try_send(request).is_err() {
            tracing::debug!("accessibility: action request dropped (queue full)");
        }
    }
}

/// The worker: gate, start, then serve until the application or the
/// adapter goes away.
async fn run(mut output: futures::channel::mpsc::Sender<Event>) {
    match tokio::task::spawn_blocking(|| session_bus_reachable(&|name| std::env::var_os(name)))
        .await
    {
        Ok(Ok(())) => {}
        Ok(Err(reason)) => {
            tracing::warn!(%reason, "accessibility: AT-SPI is not reachable; running without the adapter");
            return;
        }
        Err(error) => {
            tracing::warn!(%error, "accessibility: the bus check stopped; running without the adapter");
            return;
        }
    }
    let (activity_sender, activity) = watch::channel(Activity::default());
    let (action_sender, actions) = mpsc::channel(ACTION_BUFFER);
    let (commands, queue) = Commands::channel(COMMAND_BUFFER);
    let mut adapter = accesskit_unix::Adapter::new(
        // clone: activation and deactivation each own a sender of the one watch.
        OnActivate(activity_sender.clone()),
        OnAction(action_sender),
        OnDeactivate(activity_sender),
    );
    tracing::info!("accessibility: AT-SPI adapter started");
    if output.send(Event::Ready(commands)).await.is_err() {
        return;
    }
    serve(&mut output, &mut adapter, queue, activity, actions).await;
    // Every return after `Ready` tells the application.
    let _ = output.send(Event::Stopped).await;
}

/// Serves until the application or the adapter goes away.
async fn serve(
    output: &mut futures::channel::mpsc::Sender<Event>,
    adapter: &mut accesskit_unix::Adapter,
    mut queue: mpsc::Receiver<Command>,
    mut activity: watch::Receiver<Activity>,
    mut actions: mpsc::Receiver<ActionRequest>,
) {
    let mut mirror = Mirror::default();
    loop {
        tokio::select! {
            command = queue.recv() => match command {
                Some(Command::Update(update)) => mirror.deliver(adapter, &activity, update),
                Some(Command::WindowFocus(focused)) => adapter.update_window_focus_state(focused),
                None => return,
            },
            changed = activity.changed() => {
                // The handlers are gone: the adapter's thread could not run.
                if changed.is_err() {
                    tracing::warn!("accessibility: the AT-SPI adapter stopped");
                    return;
                }
                let now = *activity.borrow_and_update();
                if now.active {
                    mirror.redeliver(adapter, &activity);
                }
                if output.send(Event::Active(now.active)).await.is_err() {
                    return;
                }
            },
            request = actions.recv() => match request {
                Some(request) => {
                    if output.send(Event::Action(request)).await.is_err() {
                        return;
                    }
                }
                None => return,
            },
        }
    }
}

/// Every node the adapter was sent, so that a complete tree can be given
/// again after an activation.
#[derive(Debug, Default)]
pub(crate) struct Mirror {
    nodes: HashMap<NodeId, Node>,
    /// Present once a complete tree arrived.
    tree: Option<TreeInfo>,
    focus: Option<NodeId>,
    /// The activation epoch the adapter last got a complete tree for.
    delivered_epoch: u64,
    /// The node count after the last prune.
    pruned: usize,
}

impl Mirror {
    /// Records `update`: a complete one (with tree data) replaces
    /// everything.
    pub(crate) fn apply(&mut self, update: &TreeUpdate) {
        if let Some(info) = &update.tree {
            self.nodes.clear();
            self.tree = Some(info.clone()); // clone: the mirror keeps the tree data for later full trees.
        }
        for (id, node) in &update.nodes {
            // clone: the update goes on to the adapter; the mirror keeps a copy.
            self.nodes.insert(*id, node.clone());
        }
        self.focus = Some(update.focus);
        // Removed subtrees linger until a prune; bound them.
        if self.nodes.len() > self.pruned.saturating_mul(2).max(1024) {
            self.prune();
        }
    }

    /// The complete tree: every node reachable from the root.
    pub(crate) fn full(&self) -> Option<TreeUpdate> {
        let info = self.tree.as_ref()?;
        let mut nodes = Vec::with_capacity(self.nodes.len());
        let mut pending = vec![info.root];
        while let Some(id) = pending.pop() {
            let Some(node) = self.nodes.get(&id) else {
                continue;
            };
            pending.extend(node.children().iter().rev().copied());
            nodes.push((id, node.clone())); // clone: the complete tree owns its nodes.
        }
        Some(TreeUpdate {
            nodes,
            tree: Some(info.clone()), // clone: as above.
            tree_id: TreeId::ROOT,
            focus: self.focus.unwrap_or(info.root),
        })
    }

    fn prune(&mut self) {
        let Some(full) = self.full() else {
            return;
        };
        self.nodes = full.nodes.into_iter().collect();
        self.pruned = self.nodes.len();
    }

    /// Hands `update` to the adapter, as a complete tree when it was
    /// activated since the last complete one.
    fn deliver(
        &mut self,
        adapter: &mut accesskit_unix::Adapter,
        activity: &watch::Receiver<Activity>,
        update: TreeUpdate,
    ) {
        self.apply(&update);
        if self.tree.is_none() {
            return;
        }
        adapter.update_if_active(|| self.choose(activity.borrow().epoch, update));
    }

    /// After an activation: give the adapter the whole tree now, without
    /// waiting for the next change.
    fn redeliver(
        &mut self,
        adapter: &mut accesskit_unix::Adapter,
        activity: &watch::Receiver<Activity>,
    ) {
        let Some(full) = self.full() else {
            return;
        };
        adapter.update_if_active(|| self.choose(activity.borrow().epoch, full));
    }

    /// Runs under the adapter's lock: `update` as is, or the complete tree
    /// when the adapter was activated since it last had one.
    pub(crate) fn choose(&mut self, epoch: u64, update: TreeUpdate) -> TreeUpdate {
        if epoch == self.delivered_epoch {
            return update;
        }
        self.delivered_epoch = epoch;
        self.full().unwrap_or(update)
    }
}

/// Whether the D-Bus session bus accepts a connection, where `zbus`
/// would look for it: each `unix:path=` or `unix:abstract=` address of
/// `DBUS_SESSION_BUS_ADDRESS`, or `$XDG_RUNTIME_DIR/bus` when that is
/// unset. `Err` names why not (logged, never shown).
pub(crate) fn session_bus_reachable(env: &dyn Fn(&str) -> Option<OsString>) -> Result<(), String> {
    let candidates = if let Some(address) = env("DBUS_SESSION_BUS_ADDRESS") {
        let address = address
            .into_string()
            .map_err(|_| "DBUS_SESSION_BUS_ADDRESS is not UTF-8".to_owned())?;
        unix_sockets(&address)
    } else {
        let runtime = env("XDG_RUNTIME_DIR")
            .ok_or_else(|| "no DBUS_SESSION_BUS_ADDRESS and no XDG_RUNTIME_DIR".to_owned())?;
        vec![Socket::Path(PathBuf::from(runtime).join("bus"))]
    };
    if candidates.is_empty() {
        return Err("the session bus address names no unix socket".to_owned());
    }
    for socket in &candidates {
        if socket.connect().is_ok() {
            return Ok(());
        }
    }
    Err("no session bus socket accepted a connection".to_owned())
}

/// A unix socket of a D-Bus address.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Socket {
    Path(PathBuf),
    Abstract(Vec<u8>),
}

impl Socket {
    fn connect(&self) -> std::io::Result<UnixStream> {
        match self {
            Self::Path(path) => UnixStream::connect(path),
            Self::Abstract(name) => {
                use std::os::linux::net::SocketAddrExt as _;
                let address = std::os::unix::net::SocketAddr::from_abstract_name(name)?;
                UnixStream::connect_addr(&address)
            }
        }
    }
}

/// The unix sockets a D-Bus server address list names (D-Bus
/// specification, "Server Addresses": `;`-separated `transport:key=value,…`
/// entries, values `%XX`-escaped). Other transports and malformed entries
/// are skipped.
pub(crate) fn unix_sockets(address: &str) -> Vec<Socket> {
    address
        .split(';')
        .filter_map(|entry| {
            let parameters = entry.strip_prefix("unix:")?;
            parameters.split(',').find_map(|pair| {
                let (key, value) = pair.split_once('=')?;
                let value = unescape(value)?;
                match key {
                    "path" => Some(Socket::Path(PathBuf::from(OsString::from_vec(value)))),
                    "abstract" => Some(Socket::Abstract(value)),
                    _ => None,
                }
            })
        })
        .collect()
}

/// D-Bus address value unescaping: `%XX` is the byte `0xXX`.
fn unescape(value: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(value.len());
    let mut input = value.bytes();
    while let Some(byte) = input.next() {
        if byte == b'%' {
            let high = char::from(input.next()?).to_digit(16)?;
            let low = char::from(input.next()?).to_digit(16)?;
            bytes.push(u8::try_from(high * 16 + low).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    (!bytes.is_empty()).then_some(bytes)
}
