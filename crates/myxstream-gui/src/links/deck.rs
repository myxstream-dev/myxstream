//! The Control Desk link.
//!
//! On every (re)connect the worker pipelines, in one write, `system.hello`,
//! `system.subscribe {deck, deck.device, deck.authoring, deck.iconPack,
//! deck.device.frames, plugin, action}`, `deck.snapshot`,
//! `deck.authoring.get {deviceId: shown}` (when a device is shown),
//! `plugin.snapshot` and `action.catalog`. Covering-snapshot
//! buffering is [`Resync`] with four keys: `deck.snapshot` (topics `deck`,
//! `deck.device` and every device's `AuthoringHead`), `plugin.snapshot`
//! (`plugin`), `action.catalog` (`action`) and
//! `deck.iconPack.list` (`deck.iconPack`, ignored until the application asks
//! for the list).
//!
//! The shown device's authoring view follows its head: a changed
//! `AuthoringHead` fetches `deck.authoring.get {deviceId, profileIds}` with
//! only the profiles whose digest changed or that are new (an empty list
//! when only the header changed), single-flight with the
//! pending profile sets merged. Live faces follow `deck.device.frame` for
//! the shown device and every realtime drop on that topic:
//! `deck.device.getFrames {deviceId, knownFingerprints, includeImages:
//! true}`, single-flight with one pending re-run.
//!
//! On a disconnect the application clears its deck state and the link
//! emits [`DeckEvent::InspectorMustClose`] before [`DeckEvent::Disconnected`]
//! (`connection-lost`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::sync::Arc;

use futures::SinkExt as _;
use futures::channel::mpsc;
use iced::Subscription;
use myxstream_core::roots::Roots;
use myxstream_ipc::client::{
    Backoff, ClientError, ConnectOptions, Connection, Endpoint, Event, Events, Generation, Method,
    PendingCall, Reason, Reconnect, Resync, Step, SystemHello, SystemSubscribe,
};
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::deck::asset::{self, PackListResult};
use myxstream_ipc::dto::deck::authoring::{self, AuthoringState, GetParams};
use myxstream_ipc::dto::deck::common::{AuthoringHead, DeviceId};
use myxstream_ipc::dto::deck::device::{self, FramesResult, GetFramesParams, SelectFramesParams};
use myxstream_ipc::dto::deck::general::{self, DeckSnapshot};
use myxstream_ipc::dto::deck::live::FrameSource;
use myxstream_ipc::dto::deck::notifications::{DeckCoreNotification, FrameParams};
use myxstream_ipc::dto::deck::{DeckNotification, DeckTopic, DeckdNotification};
use myxstream_ipc::dto::plugin::catalog::{self, ActionCatalog};
use myxstream_ipc::dto::plugin::installed::{self, PackageIcon, PluginList};
use myxstream_ipc::dto::plugin::notifications::PluginNotification;
use myxstream_ipc::dto::system::{Hello, SubscriptionSet, TopicsParams};
use myxstream_ipc::limits::Channel;
use myxstream_ipc::types::{Count, Digest, Id, Revision, UniqueVec};
use tokio::sync::{mpsc as commands, watch};

use super::LinkSpec;
use super::audio::{Ended, fail, stopped};
use super::session::{call_long, settle};

/// The topics the Control Desk subscribes to, in request order.
pub const TOPICS: [DeckTopic; 9] = [
    DeckTopic::Deck,
    DeckTopic::DeckDevice,
    DeckTopic::DeckAuthoring,
    DeckTopic::DeckIconPack,
    DeckTopic::DeckDeviceFrames,
    DeckTopic::DeckAuthoringFaces,
    DeckTopic::DeckControlSettings,
    DeckTopic::Plugin,
    DeckTopic::Action,
];

/// `knownFingerprints` holds at most 128 digests.
const MAX_KNOWN_FINGERPRINTS: usize = 128;

/// Commands queued from the application to the worker. More than this are
/// refused ([`Handle`] methods return `false`); each is idempotent, so the
/// application may send it again.
const COMMAND_CAPACITY: usize = 32;

/// Events buffered between the worker and iced (as the audio link).
const EVENT_BUFFER: usize = 128;

/// One retry after the default 10 s call timeout.
/// A second failure is reported to the application instead of leaving the
/// Control Desk on its preparing cover indefinitely.
const AUTHORING_RETRIES: u8 = 1;

/// A read the link makes on the application's behalf.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Read {
    /// `deck.snapshot`.
    Deck,
    /// `plugin.snapshot`.
    Plugins,
    /// `action.catalog`.
    Actions,
    /// `deck.iconPack.list`.
    IconPacks,
    /// `deck.authoring.get` for the shown device.
    Authoring,
    /// `deck.device.getFrames` for the shown device.
    Frames,
}

/// Which profiles a `deck.authoring.get` reply carries (the header is
/// always included).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Scope {
    /// Every profile: replace the device's authoring view.
    All,
    /// Only these profiles (possibly none): merge them, then drop the
    /// profiles the header no longer lists.
    Profiles(BTreeSet<Id>),
}

impl Scope {
    fn merge(&mut self, other: Self) {
        match (self, other) {
            (Self::All, _) => {}
            (this @ Self::Profiles(_), Self::All) => *this = Self::All,
            (Self::Profiles(mine), Self::Profiles(theirs)) => mine.extend(theirs),
        }
    }

    /// The request; a set the wire cannot carry (over 10 ids, which a
    /// collection never has) reads every profile instead.
    fn params(&self, device_id: &DeviceId) -> GetParams {
        let profile_ids = match self {
            Self::All => None,
            // cloned: the request owns its profile ids.
            Self::Profiles(ids) => UniqueVec::new(ids.iter().cloned().collect()).ok(),
        };
        GetParams {
            // clone: the request owns its device id.
            device_id: device_id.clone(),
            profile_ids,
        }
    }
}

/// Why the GUI must end its Property Inspector session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InspectorCloseReason {
    /// The deck link was lost (`connection-lost`; deckd is not notified).
    ConnectionLost,
}

/// Events the application receives from the deck link, in order.
#[derive(Debug)]
pub enum DeckEvent {
    /// The worker started ("Connecting to the Control Desk
    /// service…").
    Connecting,
    /// A new connection passed the handshake: a new generation and the
    /// handle for RPCs. The covering snapshots follow. The application must
    /// re-send its current device selection on the new handle: a selection
    /// queued on the previous handle after the link dropped is discarded
    /// by the worker as stale, without an event.
    Connected(Generation, Handle),
    /// A `deck.snapshot` reply: replace status, device types, devices and
    /// authoring heads.
    Snapshot(Box<DeckSnapshot>),
    /// The shown device's authoring view, or part of it ([`Scope`]).
    Authoring {
        /// The reply.
        state: Box<AuthoringState>,
        /// Which profiles it carries.
        scope: Scope,
    },
    /// A `plugin.snapshot` reply and its decoded thumbnails.
    PluginSnapshot(Box<crate::model::plugin::Inventory>),
    /// An `action.catalog` reply.
    ActionCatalog(Box<ActionCatalog>),
    /// A `deck.iconPack.list` reply (after [`Handle::load_icon_packs`]).
    IconPacks(Box<PackListResult>),
    /// The shown device's live faces (`deck.device.getFrames`); slots whose
    /// fingerprint the model already holds carry no image.
    Frames(Box<FramesResult>),
    /// The shown device's `busyPresses` map from a page notification, sent only when
    /// it differs from the last map sent on this connection for that
    /// device. Frames whose map is unchanged do not enter the
    /// app event stream; the usual `getFrames` refresh still follows.
    BusyPresses {
        /// The device whose controls supplied the counts.
        device: DeviceId,
        /// The non-zero counts, keyed by deployed control id; a control
        /// that is missing counts zero.
        counts: BTreeMap<Id, Count>,
    },
    /// A structural notification to apply in order.
    Notification(Box<DeckNotification>),
    /// A read failed with a daemon error (for example a plugin store that
    /// cannot be read, `ST-*`); the link keeps running. Show
    /// [`super::deck_error_text`].
    ReadFailed(Read, ClientError),
    /// Structural state of `topic` may be missing or was invalidated; the
    /// link is re-reading its covering snapshot. Informational.
    ResyncRequired(DeckTopic),
    /// Realtime frames of `topic` were dropped; the link refreshes the shown
    /// device's faces. Informational.
    RealtimeDropped(DeckTopic),
    /// Close any Property Inspector session. Precedes
    /// [`DeckEvent::Disconnected`] when an established link is lost.
    InspectorMustClose(InspectorCloseReason),
    /// The link was closed or could not connect. Clear deck state and retry.
    Disconnected(Reason),
}

/// What the application asks the worker to do. Commands are tagged with the generation of the handle that sent them; a
/// command from an older connection is dropped, so nothing queued while
/// disconnected acts on a new one.
#[derive(Debug)]
struct Command {
    generation: Generation,
    request: Request,
}

#[derive(Debug)]
enum Request {
    Show(Option<DeviceId>),
    Refresh(DeviceId),
    SelectFrames(Option<DeviceId>),
    Load(Read),
}

/// A cheap handle on one deck connection. RPCs on a handle from an older
/// connection fail with `NotRunning`.
#[derive(Clone, Debug)]
pub struct Handle {
    connection: Connection,
    endpoint: Endpoint,
    generation: Generation,
    commands: commands::Sender<Command>,
}

impl Handle {
    /// The link generation this handle belongs to.
    #[must_use]
    pub const fn generation(&self) -> Generation {
        self.generation
    }

    /// Whether this handle's connection is still open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.connection.close_reason().is_none()
    }

    /// One call of `M` on the main link, for `Task::perform`.
    ///
    /// # Errors
    ///
    /// The future yields the client errors.
    pub fn call<M>(
        &self,
        params: M::Params,
    ) -> impl Future<Output = Result<M::Result, ClientError>> + Send + 'static
    where
        M: Method + 'static,
        M::Params: Send + Sync + 'static,
        M::Result: Send + 'static,
    {
        // clone: the returned future owns its connection handle.
        let connection = self.connection.clone();
        async move { connection.call::<M>(&params).await }
    }

    /// One call of `M`, on a short-lived extra connection when its client
    /// timeout exceeds 30 s (see [`super::is_unconfirmed`]).
    ///
    /// # Errors
    ///
    /// The future yields the client errors.
    pub fn call_long<M>(
        &self,
        params: M::Params,
    ) -> impl Future<Output = Result<M::Result, ClientError>> + Send + 'static
    where
        M: Method + 'static,
        M::Params: Send + Sync + 'static,
        M::Result: Send + 'static,
    {
        // clone: the returned future owns its connection handle.
        let connection = self.connection.clone();
        // clone: and the endpoint an extra connection dials.
        let endpoint = self.endpoint.clone();
        async move { call_long::<M>(&connection, &endpoint, &params).await }
    }

    /// The device the Control Desk shows: its authoring view and live faces
    /// are fetched now and kept current, and re-read on every reconnect.
    /// `false` when the command queue is full.
    #[must_use]
    pub fn show_device(&self, device: Option<DeviceId>) -> bool {
        self.send(Request::Show(device))
    }

    /// Re-reads a shown device after the application deliberately dropped
    /// its authoring and face model. Unlike [`Self::show_device`], this is
    /// not a no-op when `device` is already selected.
    #[must_use]
    pub fn refresh_device(&self, device: DeviceId) -> bool {
        self.send(Request::Refresh(device))
    }

    /// Declares the device whose scrolling frames at 15 Hz and level frames
    /// at 30 Hz this visible GUI consumes, or clears interest while no face
    /// screen is visible.
    #[must_use]
    pub fn select_frames(&self, device: Option<DeviceId>) -> bool {
        self.send(Request::SelectFrames(device))
    }

    /// Reads `read` again (the icon library opening, a plugin page, Reload
    /// Saved after a conflict). `false` when the queue is full.
    #[must_use]
    pub fn reload(&self, read: Read) -> bool {
        self.send(Request::Load(read))
    }

    fn send(&self, request: Request) -> bool {
        self.commands
            .try_send(Command {
                generation: self.generation,
                request,
            })
            .is_ok()
    }

    /// Fetches `deck.iconPack.list`; `deck.iconPack.*` notifications apply
    /// from then on.
    #[must_use]
    pub fn load_icon_packs(&self) -> bool {
        self.reload(Read::IconPacks)
    }
}

/// The Control Desk link on `roots`' deck socket.
pub fn subscription(roots: &Roots) -> Subscription<DeckEvent> {
    subscription_with(LinkSpec::unmanaged(roots.deck_socket_path()))
}

pub(crate) fn subscription_with(spec: LinkSpec) -> Subscription<DeckEvent> {
    Subscription::run_with(spec, stream)
}

fn stream(spec: &LinkSpec) -> impl futures::Stream<Item = DeckEvent> + use<> {
    // clone: the worker owns its inputs for the subscription's lifetime.
    let spec = spec.clone();
    iced::stream::channel(EVENT_BUFFER, async move |output| {
        let endpoint = Endpoint::new(spec.path, Channel::Deckd);
        run(endpoint, Backoff::GUI, spec.shutdown, output).await;
    })
}

/// The link worker (as [`super::audio::run`]).
pub async fn run(
    endpoint: Endpoint,
    backoff: Backoff,
    mut shutdown: watch::Receiver<bool>,
    mut output: mpsc::Sender<DeckEvent>,
) {
    let mut reconnect = Reconnect::new(backoff);
    let (commands, mut inbox) = commands::channel(COMMAND_CAPACITY);
    // The shown device outlives connections: a reconnect re-reads it.
    let mut shown: Option<DeviceId> = None;
    if output.send(DeckEvent::Connecting).await.is_err() {
        return;
    }
    loop {
        if *shutdown.borrow() {
            return;
        }
        let ended = match Connection::connect::<DeckNotification>(
            &endpoint,
            ConnectOptions::standard().with_error_reply_logging(),
        )
        .await
        {
            Ok((connection, events)) => {
                tracing::info!("deck link connected");
                let mut session = Session {
                    // clone: the session's handles dial the same socket.
                    endpoint: endpoint.clone(),
                    connection,
                    events,
                    resync: Resync::new(),
                    shown: &mut shown,
                    heads: HashMap::new(),
                    deck: None,
                    plugins: None,
                    plugin_icons: BTreeMap::new(),
                    actions: None,
                    packs: None,
                    authoring: AuthoringFetch::default(),
                    frames: FramesFetch::default(),
                    busy_presses: None,
                    connected: false,
                    generation: Generation::default(),
                };
                // clone: each session's handles queue into the one inbox.
                let session_commands = commands.clone();
                let ended = session
                    .run(
                        session_commands,
                        &mut inbox,
                        &mut reconnect,
                        &mut shutdown,
                        &mut output,
                    )
                    .await;
                let was_connected = session.connected;
                drop(session);
                if was_connected
                    && let Ended::Closed(_) = ended
                    && output
                        .send(DeckEvent::InspectorMustClose(
                            InspectorCloseReason::ConnectionLost,
                        ))
                        .await
                        .is_err()
                {
                    return;
                }
                ended
            }
            Err(error) => Ended::Closed(error.reason().unwrap_or(Reason::NotRunning)),
        };
        match ended {
            Ended::Stop => return,
            Ended::Closed(reason) => {
                tracing::info!(%reason, "deck link disconnected");
                if output.send(DeckEvent::Disconnected(reason)).await.is_err() {
                    return;
                }
            }
        }
        tokio::select! {
            again = reconnect.wait() => if !again { return },
            () = stopped(&mut shutdown) => return,
        }
    }
}

/// deckd's covering snapshots.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Cover {
    Deck,
    Plugin,
    Action,
    IconPacks,
}

/// The shown device's authoring fetches.
#[derive(Default)]
struct AuthoringFetch {
    call: Option<PendingCall<AuthoringState>>,
    /// The device and scope of the call in flight.
    asked: Option<(DeviceId, Scope)>,
    /// What to fetch after it.
    pending: Option<Scope>,
    /// Retries left in this single-flight chain.
    retries_left: u8,
}

/// The shown device's live-face fetches.
#[derive(Default)]
struct FramesFetch {
    call: Option<PendingCall<FramesResult>>,
    asked: Option<DeviceId>,
    again: bool,
    /// The fingerprints whose images the application holds for the shown
    /// device: exactly the faces of its last frames reply.
    known: BTreeSet<Digest>,
    /// The next fetch must request every image because the application has
    /// dropped its corresponding face model.
    reset_known: bool,
}

struct Session<'shown> {
    endpoint: Endpoint,
    connection: Connection,
    events: Events<DeckNotification>,
    resync: Resync<Cover, DeckNotification>,
    shown: &'shown mut Option<DeviceId>,
    /// Every device's last applied head, for the digest diff.
    heads: HashMap<DeviceId, AuthoringHead>,
    deck: Option<PendingCall<DeckSnapshot>>,
    plugins: Option<PendingCall<PluginList>>,
    plugin_icons: PluginIcons,
    actions: Option<PendingCall<ActionCatalog>>,
    packs: Option<PendingCall<PackListResult>>,
    authoring: AuthoringFetch,
    frames: FramesFetch,
    /// The last `busyPresses` map sent for the shown device on this
    /// connection; `None` until one is sent, and again after the shown
    /// device changes, so the next page frame is always sent.
    busy_presses: Option<BTreeMap<Id, Count>>,
    connected: bool,
    /// This session's link generation (commands from others are dropped).
    generation: Generation,
}

type PluginIcons = BTreeMap<myxstream_ipc::types::PackageId, CachedPluginIcon>;

struct CachedPluginIcon {
    source: PackageIcon,
    face: Option<Arc<myxstream_widgets::deck::FaceImage>>,
}

fn decode_plugin_icons(
    snapshot: PluginList,
    mut previous: PluginIcons,
) -> (crate::model::plugin::Inventory, PluginIcons) {
    let mut cache = BTreeMap::new();
    let mut icons = BTreeMap::new();
    for plugin in &snapshot.plugins {
        let Some(source) = &plugin.icon else { continue };
        let entry = previous
            .remove(&plugin.id)
            .filter(|entry| &entry.source == source)
            .unwrap_or_else(|| CachedPluginIcon {
                // clone: the cache retains the exact bytes for the next revision.
                source: source.clone(),
                face: myxstream_widgets::deck::FaceImage::decode(source.png(), "Plugin icon")
                    .ok()
                    .map(Arc::new),
            });
        if let Some(face) = &entry.face {
            // clone: the published view and cache share one decoded image.
            icons.insert(plugin.id.clone(), Arc::clone(face));
        }
        // clone: the cache keeps the installed row's identity until the next snapshot.
        cache.insert(plugin.id.clone(), entry);
    }
    (crate::model::plugin::Inventory { snapshot, icons }, cache)
}

type Flow = Result<(), Ended>;

impl Session<'_> {
    /// The shown device, owned by the fetch that asks for it.
    fn shown_device(&self) -> Option<DeviceId> {
        // clone: each fetch owns the id it asks about.
        self.shown.clone()
    }

    async fn run(
        &mut self,
        commands: commands::Sender<Command>,
        inbox: &mut commands::Receiver<Command>,
        reconnect: &mut Reconnect,
        shutdown: &mut watch::Receiver<bool>,
        output: &mut mpsc::Sender<DeckEvent>,
    ) -> Ended {
        let generation = match self.handshake(reconnect).await {
            Ok(generation) => generation,
            Err(ended) => return ended,
        };
        self.connected = true;
        self.generation = generation;
        let handle = Handle {
            // clone: the application's handle shares this connection.
            connection: self.connection.clone(),
            // clone: and dials the same socket for long operations.
            endpoint: self.endpoint.clone(),
            generation,
            commands,
        };
        if output
            .send(DeckEvent::Connected(generation, handle))
            .await
            .is_err()
        {
            return Ended::Stop;
        }
        loop {
            let step = tokio::select! {
                () = stopped(shutdown) => {
                    let _closed = self.connection.reject_reply();
                    return Ended::Stop;
                }
                event = self.events.recv() => self.on_event(event, output).await,
                Some(command) = inbox.recv() => self.on_command(command).await,
                reply = settle(&mut self.deck) => {
                    self.deck = None;
                    self.on_deck(reply, output).await
                }
                reply = settle(&mut self.plugins) => {
                    self.plugins = None;
                    self.on_plugins(reply, output).await
                }
                reply = settle(&mut self.actions) => {
                    self.actions = None;
                    self.on_actions(reply, output).await
                }
                reply = settle(&mut self.packs) => {
                    self.packs = None;
                    self.on_packs(reply, output).await
                }
                reply = settle(&mut self.authoring.call) => {
                    self.authoring.call = None;
                    self.on_authoring(reply, output).await
                }
                reply = settle(&mut self.frames.call) => {
                    self.frames.call = None;
                    self.on_frames(reply, output).await
                }
            };
            if let Err(ended) = step {
                return ended;
            }
        }
    }

    /// Pipelines the whole resync in one write, then checks
    /// hello and the subscription.
    async fn handshake(&mut self, reconnect: &mut Reconnect) -> Result<Generation, Ended> {
        let topics = TopicsParams::new(TOPICS).map_err(|_| Ended::Closed(Reason::InvalidReply))?;
        let hello = self
            .connection
            .send::<SystemHello<Hello>>(&NoParams {})
            .await
            .map_err(|error| fail(&self.connection, &error))?;
        let subscribed = self
            .connection
            .send::<SystemSubscribe<TopicsParams<DeckTopic>, SubscriptionSet>>(&topics)
            .await
            .map_err(|error| fail(&self.connection, &error))?;
        let selected = self
            .connection
            .send::<device::SelectFrames>(&SelectFramesParams { device_id: None })
            .await
            .map_err(|error| fail(&self.connection, &error))?;
        self.request(Cover::Deck).await?;
        if let Some(device) = self.shown_device() {
            // The shown device survives reconnects. Rebuild both halves of
            // its presentation: authoring alone leaves a set-up/ready hero
            // with an indefinitely empty live-face cache when `Show` is a
            // same-device no-op after the handshake.
            // clone: the authoring and frame reloads each own the shown device id.
            self.want_authoring(device.clone(), Scope::All).await?;
            self.want_frames(device).await?;
        }
        self.request(Cover::Plugin).await?;
        self.request(Cover::Action).await?;
        let hello = hello
            .await
            .map_err(|error| fail(&self.connection, &error))?;
        self.connection
            .verify_hello(&hello)
            .map_err(|_| Ended::Closed(Reason::Incompatible))?;
        let _set = subscribed
            .await
            .map_err(|error| fail(&self.connection, &error))?;
        let _selection = selected
            .await
            .map_err(|error| fail(&self.connection, &error))?;
        Ok(reconnect.established())
    }

    async fn on_command(&mut self, command: Command) -> Flow {
        if command.generation != self.generation {
            tracing::debug!("deck command from an older connection dropped");
            return Ok(());
        }
        match command.request {
            Request::Show(device) => {
                if *self.shown == device {
                    return Ok(());
                }
                // clone: the session keeps the shown id; the fetches own theirs.
                self.shown.clone_from(&device);
                self.busy_presses = None;
                self.authoring.pending = None;
                self.frames.again = false;
                self.frames.known.clear();
                self.frames.reset_known = true;
                if let Some(device) = device {
                    // clone: the two fetches each own the id.
                    self.want_authoring(device.clone(), Scope::All).await?;
                    self.want_frames(device).await?;
                }
                Ok(())
            }
            Request::Refresh(device) => {
                // clone: the session and both refresh fetches own the selected id.
                *self.shown = Some(device.clone());
                self.busy_presses = None;
                self.frames.known.clear();
                self.frames.reset_known = true;
                // clone: the two refresh fetches each own the id.
                self.want_authoring(device.clone(), Scope::All).await?;
                self.want_frames(device).await
            }
            Request::SelectFrames(device) => {
                let _selection = self
                    .connection
                    .call::<device::SelectFrames>(&SelectFramesParams { device_id: device })
                    .await
                    .map_err(|error| fail(&self.connection, &error))?;
                Ok(())
            }
            Request::Load(read) => self.load(read).await,
        }
    }

    async fn load(&mut self, read: Read) -> Flow {
        match read {
            Read::Deck => self.request(Cover::Deck).await,
            Read::Plugins => self.request(Cover::Plugin).await,
            Read::Actions => self.request(Cover::Action).await,
            Read::IconPacks => self.request(Cover::IconPacks).await,
            Read::Authoring => match self.shown_device() {
                Some(device) => self.want_authoring(device, Scope::All).await,
                None => Ok(()),
            },
            Read::Frames => match self.shown_device() {
                Some(device) => self.want_frames(device).await,
                None => Ok(()),
            },
        }
    }

    async fn on_event(
        &mut self,
        event: Option<Event<DeckNotification>>,
        output: &mut mpsc::Sender<DeckEvent>,
    ) -> Flow {
        match event {
            Some(Event::Notification { item, frame_bytes }) => {
                match classify(&item) {
                    Class::Structural(cover, revision) => {
                        let invalidation = is_invalidation(&item);
                        let step = self
                            .resync
                            .notification(&cover, revision, frame_bytes, item);
                        self.on_step(cover, step, invalidation, output).await
                    }
                    Class::Frame(device) => {
                        if self.shown.as_ref() == Some(&device) {
                            if let DeckdNotification::Deck(DeckCoreNotification::DeviceFrame(frame)) =
                                item
                                && let Some(counts) = busy_presses(&frame)
                                && self.busy_presses.as_ref() != Some(&counts)
                            {
                                // clone: the session keeps the map it compares the next frame with.
                                self.busy_presses = Some(counts.clone());
                                emit(
                                    output,
                                    DeckEvent::BusyPresses {
                                        // clone: the app event owns the shown device id.
                                        device: device.clone(),
                                        counts,
                                    },
                                )
                                .await?;
                            }
                            self.want_frames(device).await?;
                        }
                        Ok(())
                    }
                    Class::Direct => emit(output, DeckEvent::Notification(Box::new(item))).await,
                    // Inspectors receive their own traffic on a dedicated connection.
                    Class::Ignored => Ok(()),
                }
            }
            Some(Event::ResyncRequired(topic)) => {
                // Icon packs are re-read only once the list is held or being
                // read; before that nothing about them is shown.
                if let Some(cover) = cover_of(topic)
                    && (cover != Cover::IconPacks
                        || self.resync.applied_revision(&cover).is_some()
                        || self.resync.in_flight(&cover))
                {
                    self.request(cover).await?;
                }
                emit(output, DeckEvent::ResyncRequired(topic)).await
            }
            Some(Event::RealtimeDropped(topic)) => {
                if topic == DeckTopic::DeckDeviceFrames
                    && let Some(device) = self.shown_device()
                {
                    self.want_frames(device).await?;
                }
                if topic == DeckTopic::DeckControlSettings
                    && let Some(device) = self.shown_device()
                {
                    self.want_authoring(device, Scope::All).await?;
                }
                emit(output, DeckEvent::RealtimeDropped(topic)).await
            }
            Some(Event::OwnedSessionLost) => Ok(()),
            Some(Event::Closed(reason)) => Err(Ended::Closed(reason)),
            None => Err(Ended::Closed(
                self.connection.close_reason().unwrap_or(Reason::WentAway),
            )),
        }
    }

    async fn on_step(
        &mut self,
        cover: Cover,
        step: Step<DeckNotification>,
        invalidation: bool,
        output: &mut mpsc::Sender<DeckEvent>,
    ) -> Flow {
        match step {
            Step::Apply(item) => self.apply(item, output).await,
            // An invalidation whose covering read failed earlier (the slot
            // was abandoned) still asks for the read.
            Step::Ignored if invalidation => {
                if let Some(topic) = invalidates(cover) {
                    self.request(cover).await?;
                    emit(output, DeckEvent::ResyncRequired(topic)).await?;
                }
                Ok(())
            }
            Step::Buffered | Step::Stale | Step::Ignored | Step::Overflowed => Ok(()),
            Step::Resnapshot => self.send(cover).await,
        }
    }

    /// Applies one admitted structural notification.
    async fn apply(
        &mut self,
        item: DeckNotification,
        output: &mut mpsc::Sender<DeckEvent>,
    ) -> Flow {
        match &item {
            DeckdNotification::Plugin(
                PluginNotification::PackageInvalidated(_)
                | PluginNotification::PackageRemoved(_)
                | PluginNotification::LifecycleChanged(_),
            ) => {
                self.request(Cover::Plugin).await?;
                return emit(output, DeckEvent::ResyncRequired(DeckTopic::Plugin)).await;
            }
            DeckdNotification::Plugin(PluginNotification::CatalogChanged(_)) => {
                self.request(Cover::Action).await?;
                return emit(output, DeckEvent::ResyncRequired(DeckTopic::Action)).await;
            }
            DeckdNotification::Deck(DeckCoreNotification::AuthoringChanged(changed)) => {
                // clone: the head is kept for the next diff and sent on.
                let head = changed.authoring.clone();
                self.head_changed(head).await?;
            }
            DeckdNotification::Deck(DeckCoreNotification::DeviceRemoved(removed)) => {
                self.heads.remove(&removed.device_id);
                if self.shown.as_ref() == Some(&removed.device_id) {
                    self.authoring.pending = None;
                    self.frames.again = false;
                    self.frames.known.clear();
                }
            }
            _ => {}
        }
        emit(output, DeckEvent::Notification(Box::new(item))).await
    }

    /// Records `head` and, for the shown device, fetches what its digests
    /// say changed.
    async fn head_changed(&mut self, head: AuthoringHead) -> Flow {
        // clone: the map keys the head by its device.
        let device = head.device_id.clone();
        // clone: the map owns its key; `device` is diffed below.
        let previous = self.heads.insert(device.clone(), head);
        if self.shown.as_ref() != Some(&device) {
            return Ok(());
        }
        let Some(current) = self.heads.get(&device) else {
            return Ok(());
        };
        match changed_scope(previous.as_ref(), current) {
            Some(scope) => self.want_authoring(device, scope).await,
            None => Ok(()),
        }
    }

    async fn on_deck(
        &mut self,
        reply: Result<DeckSnapshot, ClientError>,
        output: &mut mpsc::Sender<DeckEvent>,
    ) -> Flow {
        // `deck.snapshot` has no error case.
        let snapshot = reply.map_err(|error| fail(&self.connection, &error))?;
        let parts = snapshot.parts();
        let applied = self.resync.snapshot(Cover::Deck, parts.revision);
        // A re-read after a gap may carry heads whose notifications were
        // lost: diff the shown device's head as a notification would.
        // to_vec: the snapshot moves to the application; the link keeps
        // its own copy of the heads for the digest diff.
        let fresh: Vec<AuthoringHead> = parts.authoring.as_slice().to_vec();
        let shown_head = self
            .shown
            .as_ref()
            .and_then(|shown| fresh.iter().find(|head| head.device_id == *shown))
            // cloned: the shown head is diffed after the map is replaced.
            .cloned();
        let previous_shown = self
            .shown
            .as_ref()
            .and_then(|shown| self.heads.get(shown))
            // cloned: the previous head outlives the replaced map.
            .cloned();
        self.heads = fresh
            .into_iter()
            // clone: each map entry owns its key.
            .map(|head| (head.device_id.clone(), head))
            .collect();
        emit(output, DeckEvent::Snapshot(Box::new(snapshot))).await?;
        if let (Some(previous), Some(current)) = (previous_shown, shown_head)
            && let Some(scope) = changed_scope(Some(&previous), &current)
        {
            self.want_authoring(current.device_id, scope).await?;
        }
        self.after_cover(Cover::Deck, applied.resend, applied.replay, output)
            .await
    }

    async fn on_plugins(
        &mut self,
        reply: Result<PluginList, ClientError>,
        output: &mut mpsc::Sender<DeckEvent>,
    ) -> Flow {
        let snapshot = match reply {
            Ok(snapshot) => snapshot,
            Err(error) => return self.read_failed(Cover::Plugin, error, output).await,
        };
        let applied = self.resync.snapshot(Cover::Plugin, snapshot.revision);
        let (inventory, cache) = if snapshot.plugins.iter().any(|plugin| plugin.icon.is_some()) {
            let cache = std::mem::take(&mut self.plugin_icons);
            tokio::task::spawn_blocking(move || decode_plugin_icons(snapshot, cache))
                .await
                .map_err(|_| Ended::Closed(Reason::InvalidReply))?
        } else {
            (
                crate::model::plugin::Inventory {
                    snapshot,
                    icons: BTreeMap::new(),
                },
                BTreeMap::new(),
            )
        };
        self.plugin_icons = cache;
        emit(output, DeckEvent::PluginSnapshot(Box::new(inventory))).await?;
        self.after_cover(Cover::Plugin, applied.resend, applied.replay, output)
            .await
    }

    async fn on_actions(
        &mut self,
        reply: Result<ActionCatalog, ClientError>,
        output: &mut mpsc::Sender<DeckEvent>,
    ) -> Flow {
        let catalog = match reply {
            Ok(catalog) => catalog,
            Err(error) => return self.read_failed(Cover::Action, error, output).await,
        };
        let applied = self.resync.snapshot(Cover::Action, catalog.get().revision);
        emit(output, DeckEvent::ActionCatalog(Box::new(catalog))).await?;
        self.after_cover(Cover::Action, applied.resend, applied.replay, output)
            .await
    }

    async fn on_packs(
        &mut self,
        reply: Result<PackListResult, ClientError>,
        output: &mut mpsc::Sender<DeckEvent>,
    ) -> Flow {
        let packs = match reply {
            Ok(packs) => packs,
            Err(error) => return self.read_failed(Cover::IconPacks, error, output).await,
        };
        let applied = self.resync.snapshot(Cover::IconPacks, packs.revision);
        emit(output, DeckEvent::IconPacks(Box::new(packs))).await?;
        self.after_cover(Cover::IconPacks, applied.resend, applied.replay, output)
            .await
    }

    /// After a covering reply: send it again when the buffer overflowed or a
    /// gap arrived meanwhile, then replay what it did not include.
    async fn after_cover(
        &mut self,
        cover: Cover,
        resend: bool,
        replay: Vec<DeckNotification>,
        output: &mut mpsc::Sender<DeckEvent>,
    ) -> Flow {
        // Invalidations of `cover` held while its read was in flight ask
        // for one read together (as the audio link).
        let mut invalidated = false;
        for item in replay {
            if is_invalidation(&item) {
                invalidated = true;
            } else {
                self.apply(item, output).await?;
            }
        }
        if resend {
            // The slot already waits for this request (rule 1a).
            self.send(cover).await?;
        } else if invalidated {
            self.request(cover).await?;
        }
        if invalidated && let Some(topic) = invalidates(cover) {
            emit(output, DeckEvent::ResyncRequired(topic)).await?;
        }
        Ok(())
    }

    /// A covering read failed. A daemon error (a plugin store that cannot be
    /// read) is reported and the link stays up with that part unknown; a
    /// lost or timed-out call ends the session.
    async fn read_failed(
        &mut self,
        cover: Cover,
        error: ClientError,
        output: &mut mpsc::Sender<DeckEvent>,
    ) -> Flow {
        if error.reason().is_some() {
            return Err(fail(&self.connection, &error));
        }
        self.resync.abandon(&cover);
        let read = match cover {
            Cover::Deck => Read::Deck,
            Cover::Plugin => Read::Plugins,
            Cover::Action => Read::Actions,
            Cover::IconPacks => Read::IconPacks,
        };
        emit(output, DeckEvent::ReadFailed(read, error)).await
    }

    async fn on_authoring(
        &mut self,
        reply: Result<AuthoringState, ClientError>,
        output: &mut mpsc::Sender<DeckEvent>,
    ) -> Flow {
        let asked = self.authoring.asked.take();
        let shown = asked
            .as_ref()
            .is_some_and(|(device, _)| self.shown.as_ref() == Some(device));
        match reply {
            Ok(state) => {
                if let Some((_, scope)) = asked
                    && shown
                {
                    emit(
                        output,
                        DeckEvent::Authoring {
                            state: Box::new(state),
                            scope,
                        },
                    )
                    .await?;
                }
            }
            Err(error)
                if error
                    .reason()
                    .is_some_and(|reason| reason != Reason::Timeout) =>
            {
                return Err(fail(&self.connection, &error));
            }
            Err(error) => match asked {
                // A changed profile may be gone by the time the read runs
                // (an unknown-profile refusal): read the whole view instead.
                Some((device, Scope::Profiles(_))) if shown => {
                    self.authoring
                        .pending
                        .get_or_insert(Scope::All)
                        .merge(Scope::All);
                    tracing::debug!(%error, "partial authoring read failed; reading all");
                    drop(device);
                }
                Some((device, Scope::All)) if shown && self.authoring.retries_left > 0 => {
                    self.authoring.retries_left -= 1;
                    self.authoring
                        .pending
                        .get_or_insert(Scope::All)
                        .merge(Scope::All);
                    tracing::debug!(%error, %device, "authoring read failed; retrying once");
                }
                Some(_) if shown => {
                    emit(output, DeckEvent::ReadFailed(Read::Authoring, error)).await?;
                }
                _ => {}
            },
        }
        if let (Some(scope), Some(device)) = (self.authoring.pending.take(), self.shown_device()) {
            self.send_authoring(device, scope).await?;
        }
        Ok(())
    }

    async fn on_frames(
        &mut self,
        reply: Result<FramesResult, ClientError>,
        output: &mut mpsc::Sender<DeckEvent>,
    ) -> Flow {
        let asked = self.frames.asked.take();
        let shown = asked
            .as_ref()
            .is_some_and(|device| self.shown.as_ref() == Some(device));
        let rerun = std::mem::take(&mut self.frames.again);
        let mut rerun_sent = false;
        match reply {
            Ok(frames) => {
                if shown {
                    self.frames.known = held_fingerprints(&self.frames.known, &frames);
                    // Queue the coalesced read before exposing this reply to
                    // the application. The event therefore proves ordering
                    // without a wall-clock assertion on a loaded host.
                    if rerun && let Some(device) = self.shown_device() {
                        self.send_frames(device).await?;
                        rerun_sent = true;
                    }
                    emit(output, DeckEvent::Frames(Box::new(frames))).await?;
                }
            }
            Err(error) if error.reason().is_some() => {
                return Err(fail(&self.connection, &error));
            }
            Err(error) => {
                // An unknown device (removed meanwhile): nothing to show.
                tracing::debug!(%error, "live faces read failed");
            }
        }
        if rerun
            && !rerun_sent
            && let Some(device) = self.shown_device()
        {
            self.send_frames(device).await?;
        }
        Ok(())
    }

    /// Asks for covering snapshot `cover` (single-flight via [`Resync`]).
    async fn request(&mut self, cover: Cover) -> Flow {
        if self.resync.request(cover) {
            self.send(cover).await
        } else {
            Ok(())
        }
    }

    async fn send(&mut self, cover: Cover) -> Flow {
        let connection = &self.connection;
        let failed = |error: ClientError| fail(connection, &error);
        match cover {
            Cover::Deck => {
                self.deck = Some(
                    connection
                        .send::<general::Snapshot>(&NoParams {})
                        .await
                        .map_err(failed)?,
                );
            }
            Cover::Plugin => {
                self.plugins = Some(
                    connection
                        .send::<installed::List>(&NoParams {})
                        .await
                        .map_err(failed)?,
                );
            }
            Cover::Action => {
                self.actions = Some(
                    connection
                        .send::<catalog::Catalog>(&NoParams {})
                        .await
                        .map_err(failed)?,
                );
            }
            Cover::IconPacks => {
                self.packs = Some(
                    connection
                        .send::<asset::PackList>(&NoParams {})
                        .await
                        .map_err(failed)?,
                );
            }
        }
        Ok(())
    }

    async fn want_authoring(&mut self, device: DeviceId, scope: Scope) -> Flow {
        if self.authoring.asked.is_some() {
            match &mut self.authoring.pending {
                Some(pending) => pending.merge(scope),
                pending @ None => *pending = Some(scope),
            }
            return Ok(());
        }
        self.authoring.retries_left = AUTHORING_RETRIES;
        self.send_authoring(device, scope).await
    }

    async fn send_authoring(&mut self, device: DeviceId, scope: Scope) -> Flow {
        let params = scope.params(&device);
        let call = self
            .connection
            .send::<authoring::Get>(&params)
            .await
            .map_err(|error| fail(&self.connection, &error))?;
        self.authoring.call = Some(call);
        self.authoring.asked = Some((device, scope));
        Ok(())
    }

    async fn want_frames(&mut self, device: DeviceId) -> Flow {
        if self.frames.asked.is_some() {
            self.frames.again = true;
            return Ok(());
        }
        self.send_frames(device).await
    }

    async fn send_frames(&mut self, device: DeviceId) -> Flow {
        if std::mem::take(&mut self.frames.reset_known) {
            self.frames.known.clear();
        }
        let known: Vec<Digest> = self
            .frames
            .known
            .iter()
            .take(MAX_KNOWN_FINGERPRINTS)
            // cloned: the request owns its digest list.
            .cloned()
            .collect();
        let params = GetFramesParams {
            // clone: the request owns its device id; the fetch keeps one.
            device_id: device.clone(),
            known_fingerprints: UniqueVec::new(known).ok(),
            include_images: Some(true),
        };
        let call = self
            .connection
            .send::<device::GetFrames>(&params)
            .await
            .map_err(|error| fail(&self.connection, &error))?;
        self.frames.call = Some(call);
        self.frames.asked = Some(device);
        Ok(())
    }
}

/// The `busyPresses` map of one notification: each control's non-zero
/// count, by control id; a slot without the member, or with zero, is left
/// out. `None` for a presentation table (screensaver, brand wall, set-up
/// preview or nothing composed), which shows no control and so carries no
/// count information.
fn busy_presses(frame: &FrameParams) -> Option<BTreeMap<Id, Count>> {
    let frame = frame.parts();
    (frame.source == FrameSource::Page).then(|| {
        frame
            .slots
            .parts()
            .as_slice()
            .iter()
            .filter_map(|slot| {
                let slot = slot.parts();
                let count = slot.busy_presses.filter(|count| *count != Count::ZERO)?;
                // clone: the count map owns each control id.
                Some((slot.control_id.as_ref()?.clone(), count))
            })
            .collect()
    })
}

/// Sends `event` to the application; `Stop` when it went away.
async fn emit(output: &mut mpsc::Sender<DeckEvent>, event: DeckEvent) -> Flow {
    output.send(event).await.map_err(|_| Ended::Stop)
}

/// Whether `item` is an invalidate-shape notification.
const fn is_invalidation(item: &DeckNotification) -> bool {
    matches!(
        item,
        DeckdNotification::Plugin(
            PluginNotification::PackageInvalidated(_)
                | PluginNotification::PackageRemoved(_)
                | PluginNotification::LifecycleChanged(_)
                | PluginNotification::CatalogChanged(_)
        )
    )
}

/// The topic an invalidation of `cover` re-reads.
const fn invalidates(cover: Cover) -> Option<DeckTopic> {
    match cover {
        Cover::Plugin => Some(DeckTopic::Plugin),
        Cover::Action => Some(DeckTopic::Action),
        Cover::Deck | Cover::IconPacks => None,
    }
}

const fn cover_of(topic: DeckTopic) -> Option<Cover> {
    match topic {
        DeckTopic::Deck | DeckTopic::DeckDevice | DeckTopic::DeckAuthoring => Some(Cover::Deck),
        DeckTopic::DeckIconPack => Some(Cover::IconPacks),
        DeckTopic::Plugin => Some(Cover::Plugin),
        DeckTopic::Action => Some(Cover::Action),
        DeckTopic::DeckDeviceFrames
        | DeckTopic::DeckAuthoringFaces
        | DeckTopic::DeckControlSettings => None,
    }
}

enum Class {
    Structural(Cover, Revision),
    Frame(DeviceId),
    Direct,
    Ignored,
}

fn classify(item: &DeckNotification) -> Class {
    use DeckCoreNotification as D;
    use PluginNotification as P;
    match item {
        DeckdNotification::Deck(core) => match core {
            D::DeckChanged(value) => Class::Structural(Cover::Deck, value.revision),
            D::DeviceChanged(value) => Class::Structural(Cover::Deck, value.revision),
            D::DeviceRemoved(value) => Class::Structural(Cover::Deck, value.revision),
            D::AuthoringChanged(value) => Class::Structural(Cover::Deck, value.revision),
            D::IconPackChanged(value) => Class::Structural(Cover::IconPacks, value.revision),
            D::IconPackRemoved(value) => Class::Structural(Cover::IconPacks, value.revision),
            // clone: the refresh owns its device id.
            D::DeviceFrame(value) => Class::Frame(value.parts().device_id.clone()),
            D::ContainedFacesChanged(_) | D::ControlSettingsChanged(_) => Class::Direct,
        },
        DeckdNotification::Plugin(plugin) => match plugin {
            P::PackageInvalidated(value) => Class::Structural(Cover::Plugin, value.revision),
            P::CatalogChanged(value) => Class::Structural(Cover::Action, value.revision),
            P::PackageRemoved(value) => Class::Structural(Cover::Plugin, value.revision),
            P::LifecycleChanged(value) => Class::Structural(Cover::Plugin, value.revision),
            P::InspectorProgress(_) | P::InspectorClosed(_) => Class::Ignored,
        },
    }
}

/// What changed between two heads of one device: the
/// profiles whose digest changed or that are new; an empty set when only
/// the header (order, selection, live page, context, preparation) changed;
/// `None` when nothing but `catalogRevision` changed.
#[must_use]
pub fn changed_scope(previous: Option<&AuthoringHead>, current: &AuthoringHead) -> Option<Scope> {
    let Some(previous) = previous else {
        return Some(Scope::All);
    };
    let digest_of = |id: &Id| {
        previous
            .profiles
            .as_slice()
            .iter()
            .find(|profile| profile.id == *id)
            .map(|profile| &profile.digest)
    };
    let changed: BTreeSet<Id> = current
        .profiles
        .as_slice()
        .iter()
        .filter(|profile| digest_of(&profile.id) != Some(&profile.digest))
        // clone: the fetch owns its profile ids.
        .map(|profile| profile.id.clone())
        .collect();
    let header_changed = previous.prepared != current.prepared
        || previous.selected_profile_id != current.selected_profile_id
        || previous.live_profile_id != current.live_profile_id
        || previous.live_page_id != current.live_page_id
        || previous.context_digest != current.context_digest
        || !same_order(previous, current);
    (header_changed || !changed.is_empty()).then_some(Scope::Profiles(changed))
}

fn same_order(first: &AuthoringHead, second: &AuthoringHead) -> bool {
    first
        .profiles
        .as_slice()
        .iter()
        .map(|profile| &profile.id)
        .eq(second.profiles.as_slice().iter().map(|profile| &profile.id))
}

/// The fingerprints held after a frames reply: every slot face that came
/// with an image or was already held. The model keeps exactly these images
/// (`model::deck::LiveFaces`), so the next `knownFingerprints` is honest.
#[must_use]
pub fn held_fingerprints(before: &BTreeSet<Digest>, frames: &FramesResult) -> BTreeSet<Digest> {
    frames
        .slots
        .parts()
        .as_slice()
        .iter()
        .filter_map(|slot| {
            let slot = slot.parts();
            let fingerprint = slot.fingerprint.as_ref()?;
            // clone: the set owns its digests.
            (slot.image.is_some() || before.contains(fingerprint)).then(|| fingerprint.clone())
        })
        .collect()
}
