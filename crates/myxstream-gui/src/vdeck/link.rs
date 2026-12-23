//! deckd link for the native virtual-deck mode.
//!
//! This mode owns one tokio runtime on a dedicated thread. The main thread
//! remains the calloop/Wayland loop and receives every link result through a
//! calloop channel.

use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use calloop::channel;
use futures::{Stream, StreamExt as _};
use myxstream_ipc::client::{
    ClientError, ConnectOptions, Connection, Endpoint, Event as ClientEvent, Events,
    SystemSubscribe,
};
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::audio::values::AtLeastOne;
use myxstream_ipc::dto::deck::common::{DeviceId, SlotIndex, SlotKind};
use myxstream_ipc::dto::deck::device::{
    self, MonitorName, UpdateSettingsParams, VirtualCoordinate, VirtualEdge, VirtualInput,
    VirtualInputKind, VirtualInputParams, VirtualPlacement, VirtualSurface, VirtualSurfacePatch,
    WorkspaceName,
};
use myxstream_ipc::dto::deck::errors;
use myxstream_ipc::dto::deck::general;
use myxstream_ipc::dto::deck::live::FrameSource as WireFrameSource;
use myxstream_ipc::dto::deck::notifications::DeckCoreNotification;
use myxstream_ipc::dto::deck::{DeckNotification, DeckTopic, DeckdNotification};
use myxstream_ipc::dto::system::{Hello, SubscriptionSet, TopicsParams};
use myxstream_ipc::limits::Channel;
use myxstream_ipc::types::{BoundedVec, Count, Digest, Patch, UniqueVec};
use tokio::sync::mpsc;

use super::VirtualFace;
use super::model::{
    Edge, Frame, FrameSource, KeyChange, PaletteSet, Place, Placement, Position, Snapshot,
    SurfaceSettings,
};

const COMMAND_CAPACITY: usize = 32;
pub(super) const EVENT_CAPACITY: usize = 128;
const INPUT_MAX_AGE: Duration = Duration::from_secs(1);
const RECONNECT_DELAY: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub enum Event {
    Snapshot(Snapshot),
    Frames {
        source: FrameSource,
        frames: Vec<Frame>,
        clear: Vec<usize>,
    },
    StaleGeneration,
    ConnectionLost,
    PositionWritten {
        position: Position,
        success: bool,
    },
    PlaceWritten {
        place: Place,
        success: bool,
    },
    Removed,
    InvalidDevice(String),
    Shutdown,
    Palette(PaletteSet),
}

pub type PaletteChanges = Pin<Box<dyn Stream<Item = PaletteSet> + Send>>;

#[derive(Debug)]
enum Command {
    Inputs {
        generation: u64,
        inputs: Vec<KeyChange>,
        queued_at: Instant,
    },
    RefreshState,
    RefreshFrames,
    Position(Position),
    Place(Place),
    Stop,
}

#[derive(Clone, Debug)]
pub struct LinkHandle {
    commands: mpsc::Sender<Command>,
}

impl LinkHandle {
    #[must_use]
    pub fn inputs(&self, generation: u64, inputs: Vec<KeyChange>) -> bool {
        self.commands
            .try_send(Command::Inputs {
                generation,
                inputs,
                queued_at: Instant::now(),
            })
            .is_ok()
    }

    pub fn refresh_state(&self) {
        let _ = self.commands.try_send(Command::RefreshState);
    }

    pub fn refresh_frames(&self) {
        let _ = self.commands.try_send(Command::RefreshFrames);
    }

    #[must_use]
    pub fn position(&self, position: Position) -> bool {
        self.commands.try_send(Command::Position(position)).is_ok()
    }

    /// Queues the `show-here` write of `place`.
    #[must_use]
    pub fn place(&self, place: Place) -> bool {
        self.commands.try_send(Command::Place(place)).is_ok()
    }
}

#[derive(Debug)]
pub struct Link {
    handle: LinkHandle,
    thread: Option<thread::JoinHandle<()>>,
}

impl Link {
    /// Starts the mode's only tokio runtime and the existing reconnecting GUI
    /// deck link. No socket is contacted by the calloop thread.
    ///
    /// # Errors
    ///
    /// Returns an error when the named link thread cannot be created.
    pub fn spawn(
        roots: Arc<myxstream_core::roots::Roots>,
        device_id: DeviceId,
        events: channel::SyncSender<Event>,
        palettes: PaletteChanges,
    ) -> Result<Self, String> {
        let (commands, inbox) = mpsc::channel(COMMAND_CAPACITY);
        let handle = LinkHandle { commands };
        let thread = thread::Builder::new()
            .name("myxstream-vdeck-link".to_owned())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        tracing::error!(%error, "virtual deck runtime could not start");
                        let _ = events.send(Event::Shutdown);
                        return;
                    }
                };
                runtime.block_on(run_link(roots, device_id, events, inbox, palettes));
            })
            .map_err(|error| format!("virtual deck link thread could not start: {error}"))?;
        Ok(Self {
            handle,
            thread: Some(thread),
        })
    }

    #[must_use]
    pub fn handle(&self) -> LinkHandle {
        // clone: calloop keeps its command sender while Link retains one for shutdown.
        self.handle.clone()
    }

    pub fn shutdown(mut self) {
        self.stop_and_join();
    }

    fn stop_and_join(&mut self) {
        // This runs on the calloop thread, never on the link runtime. A
        // blocking bounded send preserves pending-input-before-stop order.
        let _ = self.handle.commands.blocking_send(Command::Stop);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::warn!("virtual deck link thread panicked");
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

async fn run_link(
    roots: Arc<myxstream_core::roots::Roots>,
    device_id: DeviceId,
    events: channel::SyncSender<Event>,
    mut inbox: mpsc::Receiver<Command>,
    mut palettes: PaletteChanges,
) {
    let endpoint = Endpoint::new(roots.deck_socket_path(), Channel::Deckd);
    let signal_tasks = install_signal_forwarders(&events);
    let mut known_valid = false;
    loop {
        let connected = Connection::connect::<DeckNotification>(
            &endpoint,
            ConnectOptions::standard().with_error_reply_logging(),
        )
        .await;
        let outcome = match connected {
            Ok((connection, notifications)) => {
                run_session(
                    connection,
                    notifications,
                    &device_id,
                    &events,
                    &mut inbox,
                    &mut palettes,
                    &mut known_valid,
                )
                .await
            }
            Err(error) => {
                tracing::warn!(%error, "virtual deck link unavailable; reconnecting");
                SessionOutcome::Disconnected
            }
        };
        if outcome == SessionOutcome::Stop {
            break;
        }
        emit(&events, Event::ConnectionLost);
        if !wait_to_reconnect(&events, &mut inbox, &mut palettes).await {
            break;
        }
    }
    for task in signal_tasks {
        task.abort();
        let _ = task.await;
    }
}

fn install_signal_forwarders(
    events: &channel::SyncSender<Event>,
) -> Vec<tokio::task::JoinHandle<()>> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut tasks = Vec::new();
    for kind in [SignalKind::terminate(), SignalKind::interrupt()] {
        let Ok(mut signal) = signal(kind) else {
            continue;
        };
        // clone: each signal task needs an independently owned calloop sender.
        let events = events.clone();
        tasks.push(tokio::spawn(async move {
            let _ = signal.recv().await;
            emit(&events, Event::Shutdown);
        }));
    }
    tasks
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SessionOutcome {
    Stop,
    Disconnected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CommandOutcome {
    Continue,
    Reconnect,
    Stop,
}

async fn run_session(
    connection: Connection,
    mut notifications: Events<DeckNotification>,
    device_id: &DeviceId,
    events: &channel::SyncSender<Event>,
    inbox: &mut mpsc::Receiver<Command>,
    palettes: &mut PaletteChanges,
    known_valid: &mut bool,
) -> SessionOutcome {
    let hello: Result<Hello, _> = connection.hello().await;
    if let Err(error) = hello {
        tracing::warn!(%error, "virtual deck handshake failed");
        return SessionOutcome::Disconnected;
    }
    let Ok(topics) = TopicsParams::new([
        DeckTopic::Deck,
        DeckTopic::DeckDevice,
        DeckTopic::DeckDeviceFrames,
    ]) else {
        tracing::error!("virtual deck subscription topics exceeded their wire bound");
        return SessionOutcome::Stop;
    };
    if let Err(error) = connection
        .call::<SystemSubscribe<TopicsParams<DeckTopic>, SubscriptionSet>>(&topics)
        .await
    {
        tracing::warn!(%error, "virtual deck subscription failed");
        return SessionOutcome::Disconnected;
    }
    let selection = device::SelectFramesParams {
        device_id: Some(device_id.clone()), // clone: the connection owns its declared selected-frame interest.
    };
    if let Err(error) = connection.call::<device::SelectFrames>(&selection).await {
        tracing::warn!(%error, "virtual deck frame selection failed");
        return SessionOutcome::Disconnected;
    }
    match refresh_snapshot(&connection, device_id, events, *known_valid).await {
        Ok(connected) => {
            *known_valid = true;
            if connected {
                let mut faces = BTreeMap::new();
                if let Err(error) = refresh_frames(&connection, device_id, events, &mut faces).await
                {
                    tracing::warn!(%error, "virtual deck faces could not be refreshed");
                }
                let mut io = SessionIo {
                    events,
                    inbox,
                    palettes,
                };
                return session_loop(
                    &connection,
                    &mut notifications,
                    device_id,
                    &mut io,
                    known_valid,
                    &mut faces,
                )
                .await;
            }
        }
        Err(RefreshError::Invalid(message)) => {
            emit(events, Event::InvalidDevice(message));
            return SessionOutcome::Stop;
        }
        Err(RefreshError::Removed) => {
            emit(events, Event::Removed);
            return SessionOutcome::Stop;
        }
        Err(RefreshError::Connection(error)) => {
            tracing::warn!(%error, "virtual deck state could not be refreshed");
            return SessionOutcome::Disconnected;
        }
    }
    let mut faces = BTreeMap::new();
    let mut io = SessionIo {
        events,
        inbox,
        palettes,
    };
    session_loop(
        &connection,
        &mut notifications,
        device_id,
        &mut io,
        known_valid,
        &mut faces,
    )
    .await
}

struct SessionIo<'a> {
    events: &'a channel::SyncSender<Event>,
    inbox: &'a mut mpsc::Receiver<Command>,
    palettes: &'a mut PaletteChanges,
}

async fn session_loop(
    connection: &Connection,
    notifications: &mut Events<DeckNotification>,
    device_id: &DeviceId,
    io: &mut SessionIo<'_>,
    known_valid: &mut bool,
    faces: &mut BTreeMap<Digest, Arc<VirtualFace>>,
) -> SessionOutcome {
    loop {
        tokio::select! {
            notification = notifications.recv() => match notification {
                Some(ClientEvent::Notification { item, .. }) => match relevant_notice(&item, device_id) {
                    Notice::Refresh => match refresh_snapshot(connection, device_id, io.events, *known_valid).await {
                        Ok(connected) => {
                            if connected
                                && let Err(error) = refresh_frames(connection, device_id, io.events, faces).await
                            {
                                tracing::warn!(%error, "virtual deck faces could not be refreshed");
                            }
                        }
                        Err(RefreshError::Invalid(message)) => {
                            emit(io.events, Event::InvalidDevice(message));
                            return SessionOutcome::Stop;
                        }
                        Err(RefreshError::Removed) => {
                            emit(io.events, Event::Removed);
                            return SessionOutcome::Stop;
                        }
                        Err(RefreshError::Connection(error)) => {
                            tracing::warn!(%error, "virtual deck state could not be refreshed");
                            return SessionOutcome::Disconnected;
                        }
                    },
                    Notice::Frames => {
                        if let Err(error) = refresh_frames(connection, device_id, io.events, faces).await {
                            tracing::warn!(%error, "virtual deck faces could not be refreshed");
                        }
                    }
                    Notice::Removed => {
                        emit(io.events, Event::Removed);
                        return SessionOutcome::Stop;
                    }
                    Notice::Ignore => {}
                },
                Some(ClientEvent::ResyncRequired(DeckTopic::Deck | DeckTopic::DeckDevice)) => {
                    match refresh_snapshot(connection, device_id, io.events, *known_valid).await {
                        Ok(_) => {}
                        Err(RefreshError::Removed) => {
                            emit(io.events, Event::Removed);
                            return SessionOutcome::Stop;
                        }
                        Err(RefreshError::Invalid(message)) => {
                            emit(io.events, Event::InvalidDevice(message));
                            return SessionOutcome::Stop;
                        }
                        Err(RefreshError::Connection(error)) => {
                            tracing::warn!(%error, "virtual deck resnapshot failed");
                            return SessionOutcome::Disconnected;
                        }
                    }
                }
                Some(ClientEvent::RealtimeDropped(DeckTopic::DeckDeviceFrames)) => {
                    if let Err(error) = refresh_frames(connection, device_id, io.events, faces).await {
                        tracing::warn!(%error, "virtual deck dropped-frame recovery failed");
                    }
                }
                Some(ClientEvent::Closed(reason)) => {
                    tracing::warn!(%reason, "virtual deck link disconnected; reconnecting");
                    return SessionOutcome::Disconnected;
                }
                Some(ClientEvent::ResyncRequired(_)
                    | ClientEvent::RealtimeDropped(_)
                    | ClientEvent::OwnedSessionLost) => {}
                None => return SessionOutcome::Disconnected,
            },
            command = io.inbox.recv() => {
                let Some(command) = command else { return SessionOutcome::Stop };
                match process_command(command, device_id, io.events, connection, faces).await {
                    CommandOutcome::Continue => {}
                    CommandOutcome::Reconnect => return SessionOutcome::Disconnected,
                    CommandOutcome::Stop => return SessionOutcome::Stop,
                }
            }
            palette = io.palettes.next() => publish_palette(palette, io.events, io.palettes),
        }
    }
}

async fn wait_to_reconnect(
    events: &channel::SyncSender<Event>,
    inbox: &mut mpsc::Receiver<Command>,
    palettes: &mut PaletteChanges,
) -> bool {
    let delay = tokio::time::sleep(RECONNECT_DELAY);
    tokio::pin!(delay);
    loop {
        tokio::select! {
            () = &mut delay => return true,
            command = inbox.recv() => match command {
                Some(Command::Stop) | None => return false,
                Some(Command::Position(position)) => {
                    emit(events, Event::PositionWritten { position, success: false });
                }
                Some(Command::Place(place)) => {
                    emit(events, Event::PlaceWritten { place, success: false });
                }
                Some(Command::Inputs { .. } | Command::RefreshState | Command::RefreshFrames) => {}
            },
            palette = palettes.next() => publish_palette(palette, events, palettes),
        }
    }
}

fn publish_palette(
    palette: Option<PaletteSet>,
    events: &channel::SyncSender<Event>,
    palettes: &mut PaletteChanges,
) {
    if let Some(palette) = palette {
        emit(events, Event::Palette(palette));
    } else {
        tracing::warn!("the virtual deck skin source stopped; the theme is no longer followed");
        *palettes = Box::pin(futures::stream::pending());
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Notice {
    Refresh,
    Frames,
    Removed,
    Ignore,
}

fn relevant_notice(notification: &DeckNotification, device_id: &DeviceId) -> Notice {
    match notification {
        DeckdNotification::Deck(DeckCoreNotification::DeckChanged(_)) => Notice::Refresh,
        DeckdNotification::Deck(DeckCoreNotification::DeviceChanged(device))
            if device.device.parts().device_id == *device_id =>
        {
            Notice::Refresh
        }
        DeckdNotification::Deck(DeckCoreNotification::DeviceRemoved(removed))
            if removed.device_id == *device_id =>
        {
            Notice::Removed
        }
        DeckdNotification::Deck(DeckCoreNotification::DeviceFrame(frame))
            if frame.parts().device_id == *device_id =>
        {
            Notice::Frames
        }
        _ => Notice::Ignore,
    }
}

fn emit(events: &channel::SyncSender<Event>, event: Event) {
    if events.try_send(event).is_err() {
        tracing::warn!("virtual deck event dropped because the bounded UI channel is full");
    }
}

async fn process_command(
    command: Command,
    device_id: &DeviceId,
    events: &channel::SyncSender<Event>,
    connection: &Connection,
    faces: &mut BTreeMap<Digest, Arc<VirtualFace>>,
) -> CommandOutcome {
    match command {
        Command::Inputs {
            generation,
            inputs,
            queued_at,
        } => {
            if input_expired(queued_at, Instant::now()) {
                tracing::warn!("stale virtual deck input batch dropped after a link stall");
                emit(events, Event::StaleGeneration);
                return CommandOutcome::Continue;
            }
            let Some(generation) = Count::new(generation) else {
                return CommandOutcome::Continue;
            };
            let mut wire_inputs = Vec::with_capacity(inputs.len());
            for input in inputs {
                let Ok(index) = i64::try_from(input.index) else {
                    tracing::error!(index = input.index, "virtual deck input index is too large");
                    return CommandOutcome::Continue;
                };
                let Some(index) = SlotIndex::new(index) else {
                    tracing::error!(
                        index = input.index,
                        "virtual deck input index is outside the wire range"
                    );
                    return CommandOutcome::Continue;
                };
                wire_inputs.push(VirtualInput {
                    kind: VirtualInputKind::Key,
                    index,
                    pressed: input.pressed,
                });
            }
            let Ok(inputs) = BoundedVec::new(wire_inputs) else {
                tracing::error!("virtual deck input batch is outside the 1..=64 wire bound");
                return CommandOutcome::Continue;
            };
            let params = VirtualInputParams {
                // clone: the request owns its device id across the async call.
                device_id: device_id.clone(),
                generation,
                inputs,
            };
            match connection.call::<device::VirtualInputMethod>(&params).await {
                Ok(_) => CommandOutcome::Continue,
                Err(ClientError::Rpc(error)) if error == errors::stale_generation() => {
                    emit(events, Event::StaleGeneration);
                    CommandOutcome::Continue
                }
                Err(ClientError::Rpc(error)) if error == errors::disconnected() => {
                    emit(events, Event::ConnectionLost);
                    CommandOutcome::Reconnect
                }
                Err(error) => {
                    tracing::warn!(%error, "virtual deck input failed");
                    CommandOutcome::Continue
                }
            }
        }
        Command::RefreshState => {
            match refresh_snapshot(connection, device_id, events, true).await {
                Ok(_) => CommandOutcome::Continue,
                Err(RefreshError::Invalid(message)) => {
                    emit(events, Event::InvalidDevice(message));
                    CommandOutcome::Stop
                }
                Err(RefreshError::Removed) => {
                    emit(events, Event::Removed);
                    CommandOutcome::Stop
                }
                Err(RefreshError::Connection(error)) => {
                    tracing::warn!(%error, "virtual deck state refresh failed");
                    emit(events, Event::ConnectionLost);
                    CommandOutcome::Reconnect
                }
            }
        }
        Command::RefreshFrames => {
            match refresh_frames(connection, device_id, events, faces).await {
                Ok(()) => CommandOutcome::Continue,
                Err(ClientError::Rpc(error)) if error == errors::disconnected() => {
                    emit(events, Event::ConnectionLost);
                    CommandOutcome::Reconnect
                }
                Err(error) => {
                    tracing::warn!(%error, "virtual deck faces could not be refreshed");
                    CommandOutcome::Continue
                }
            }
        }
        Command::Position(position) => {
            persist_position(connection, device_id, events, position).await
        }
        Command::Place(place) => persist_place(connection, device_id, events, place).await,
        Command::Stop => CommandOutcome::Stop,
    }
}

async fn persist_position(
    connection: &Connection,
    device_id: &DeviceId,
    events: &channel::SyncSender<Event>,
    position: Position,
) -> CommandOutcome {
    let Some(params) = position_params(device_id, &position) else {
        emit(
            events,
            Event::PositionWritten {
                position,
                success: false,
            },
        );
        return CommandOutcome::Continue;
    };
    let result = connection.call::<device::UpdateSettings>(&params).await;
    let success = result.is_ok();
    if let Err(error) = &result {
        tracing::warn!(%error, "virtual deck position could not be persisted");
    }
    let disconnected = matches!(
        result,
        Err(ClientError::Rpc(ref error)) if error == &errors::disconnected()
    );
    emit(events, Event::PositionWritten { position, success });
    if disconnected {
        CommandOutcome::Reconnect
    } else {
        CommandOutcome::Continue
    }
}

fn position_params(
    device_id: &DeviceId,
    position: &Position,
) -> Option<AtLeastOne<UpdateSettingsParams>> {
    let x = VirtualCoordinate::new(i64::from(position.x))?;
    let y = VirtualCoordinate::new(i64::from(position.y))?;
    let monitor = match position.monitor.as_deref() {
        Some(name) => match myxstream_ipc::dto::deck::device::MonitorName::new(name) {
            Ok(name) => Some(name),
            Err(error) => {
                tracing::warn!(%error, "virtual deck output name could not be persisted");
                return None;
            }
        },
        None => None,
    };
    let params = UpdateSettingsParams {
        // clone: the asynchronous settings request owns the selected device identity.
        device_id: device_id.clone(),
        name: Patch::Absent,
        sleep_after_minutes: None,
        sleep_on_lock: None,
        swipe_changes_page: None,
        touch_brightness: None,
        colour_trim: Patch::Absent,
        screensaver: Patch::Absent,
        virtual_surface: Some(VirtualSurfacePatch {
            x: Some(x),
            y: Some(y),
            monitor,
            ..VirtualSurfacePatch::default()
        }),
    };
    AtLeastOne::new(params).ok()
}

/// Writes the stored monitor and workspace `show-here` chose.
async fn persist_place(
    connection: &Connection,
    device_id: &DeviceId,
    events: &channel::SyncSender<Event>,
    place: Place,
) -> CommandOutcome {
    let Some(params) = place_params(device_id, &place) else {
        emit(
            events,
            Event::PlaceWritten {
                place,
                success: false,
            },
        );
        return CommandOutcome::Continue;
    };
    let result = connection.call::<device::UpdateSettings>(&params).await;
    let success = result.is_ok();
    if let Err(error) = &result {
        tracing::warn!(%error, "virtual deck workspace could not be stored");
    }
    let disconnected = matches!(
        result,
        Err(ClientError::Rpc(ref error)) if error == &errors::disconnected()
    );
    emit(events, Event::PlaceWritten { place, success });
    if disconnected {
        CommandOutcome::Reconnect
    } else {
        CommandOutcome::Continue
    }
}

fn place_params(device_id: &DeviceId, place: &Place) -> Option<AtLeastOne<UpdateSettingsParams>> {
    let refused = |error: &dyn std::fmt::Display| {
        tracing::warn!(%error, "virtual deck place could not be stored");
    };
    let monitor = MonitorName::new(&place.monitor)
        .map_err(|error| refused(&error))
        .ok()?;
    let workspace = match place.workspace.as_deref() {
        Some(workspace) => Some(
            WorkspaceName::new(workspace)
                .map_err(|error| refused(&error))
                .ok()?,
        ),
        None => None,
    };
    let params = UpdateSettingsParams {
        // clone: the asynchronous settings request owns the selected device identity.
        device_id: device_id.clone(),
        name: Patch::Absent,
        sleep_after_minutes: None,
        sleep_on_lock: None,
        swipe_changes_page: None,
        touch_brightness: None,
        colour_trim: Patch::Absent,
        screensaver: Patch::Absent,
        virtual_surface: Some(VirtualSurfacePatch {
            monitor: Some(monitor),
            workspace,
            ..VirtualSurfacePatch::default()
        }),
    };
    AtLeastOne::new(params).ok()
}

fn input_expired(queued_at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(queued_at) > INPUT_MAX_AGE
}

#[derive(Debug)]
enum RefreshError {
    Invalid(String),
    Removed,
    Connection(ClientError),
}

async fn refresh_snapshot(
    connection: &Connection,
    device_id: &DeviceId,
    events: &channel::SyncSender<Event>,
    known_valid: bool,
) -> Result<bool, RefreshError> {
    match connection.call::<general::Snapshot>(&NoParams {}).await {
        Ok(snapshot) => {
            let snapshot = snapshot.parts();
            let Some(device) = snapshot
                .devices
                .as_slice()
                .iter()
                .find(|device| device.parts().device_id == *device_id)
            else {
                return if known_valid {
                    Err(RefreshError::Removed)
                } else {
                    Err(RefreshError::Invalid(format!(
                        "Virtual deck device {device_id} does not exist"
                    )))
                };
            };
            let device = device.parts();
            if !device.is_virtual {
                return Err(RefreshError::Invalid(format!(
                    "Device {device_id} is not a virtual deck"
                )));
            }
            let Some(surface) = device.settings.parts().virtual_surface.as_ref() else {
                return Err(RefreshError::Invalid(format!(
                    "Virtual deck device {device_id} has no surface settings"
                )));
            };
            let elapsed = device.wash_epoch.map_or(Duration::ZERO, |epoch| {
                let now = time::OffsetDateTime::now_utc().unix_timestamp_nanos();
                let epoch = epoch.get().as_datetime().unix_timestamp_nanos();
                let nanos = u64::try_from(now.saturating_sub(epoch)).unwrap_or_default();
                Duration::from_nanos(nanos)
            });
            let snapshot = Snapshot {
                generation: device.generation.get(),
                columns: usize::try_from(device.capabilities.key_columns.get()).unwrap_or_default(),
                rows: usize::try_from(device.capabilities.key_rows.get()).unwrap_or_default(),
                face_width: u32::try_from(device.capabilities.key_width.get()).unwrap_or(1),
                face_height: u32::try_from(device.capabilities.key_height.get()).unwrap_or(1),
                prepared: device.prepared,
                wash_slot: device
                    .wash_slot
                    .and_then(|slot| u8::try_from(slot.get()).ok()),
                wash_elapsed: elapsed,
                follow_theme: snapshot.status.parts().follow_theme,
                desktop_theme: snapshot.status.parts().desktop_theme,
                surface: surface_settings(surface),
            };
            emit(events, Event::Snapshot(snapshot));
            if !device.connected {
                emit(events, Event::ConnectionLost);
            }
            Ok(device.connected)
        }
        Err(error) => Err(RefreshError::Connection(error)),
    }
}

async fn refresh_frames(
    connection: &Connection,
    device_id: &DeviceId,
    events: &channel::SyncSender<Event>,
    faces: &mut BTreeMap<Digest, Arc<VirtualFace>>,
) -> Result<(), ClientError> {
    let known: Vec<_> = faces.keys().take(128).cloned().collect();
    let params = device::GetFramesParams {
        // clone: the request owns its device id.
        device_id: device_id.clone(),
        known_fingerprints: UniqueVec::new(known).ok(),
        include_images: Some(true),
    };
    let result = connection.call::<device::GetFrames>(&params).await?;
    let decoded = tokio::task::spawn_blocking(move || decode_frames(&result)).await;
    match decoded {
        Ok(decoded) => {
            let source = decoded.source;
            let (frames, clear) = apply_decoded_frames(faces, decoded);
            emit(
                events,
                Event::Frames {
                    source,
                    frames,
                    clear,
                },
            );
        }
        Err(error) => tracing::warn!(%error, "virtual deck frame decoder stopped"),
    }
    Ok(())
}

fn apply_decoded_frames(
    faces: &mut BTreeMap<Digest, Arc<VirtualFace>>,
    decoded: DecodedFrames,
) -> (Vec<Frame>, Vec<usize>) {
    faces.extend(decoded.images);
    faces.retain(|digest, _| {
        decoded
            .slots
            .iter()
            .any(|(_, current)| current.as_ref() == Some(digest))
    });
    let frames = decoded
        .slots
        .iter()
        .filter_map(|(index, digest)| {
            digest.as_ref().and_then(|digest| {
                faces.get(digest).cloned().map(|face| Frame {
                    index: *index,
                    face,
                })
            })
        })
        .collect();
    let clear = decoded
        .slots
        .into_iter()
        .filter_map(|(index, digest)| digest.is_none().then_some(index))
        .collect();
    (frames, clear)
}

fn surface_settings(surface: &VirtualSurface) -> SurfaceSettings {
    SurfaceSettings {
        key_size: u16::try_from(surface.key_size.get()).unwrap_or(super::model::MAX_KEY_SIZE),
        opacity: u8::try_from(surface.opacity.get()).unwrap_or(100),
        visible: surface.visible,
        placement: match surface.placement {
            VirtualPlacement::Floating => Placement::Floating,
            VirtualPlacement::Docked => Placement::Docked,
        },
        edge: match surface.edge {
            VirtualEdge::Top => Edge::Top,
            VirtualEdge::Bottom => Edge::Bottom,
            VirtualEdge::Left => Edge::Left,
            VirtualEdge::Right => Edge::Right,
        },
        monitor: surface.monitor.as_str().to_owned(),
        workspace: surface.workspace.as_str().to_owned(),
        x: i32::try_from(surface.x.get()).unwrap_or_default(),
        y: i32::try_from(surface.y.get()).unwrap_or_default(),
    }
}

#[derive(Debug)]
struct DecodedFrames {
    source: FrameSource,
    slots: Vec<(usize, Option<Digest>)>,
    images: Vec<(Digest, Arc<VirtualFace>)>,
}

fn decode_frames(frames: &myxstream_ipc::dto::deck::device::FramesResult) -> DecodedFrames {
    let mut slots = Vec::new();
    let mut images = Vec::new();
    for slot in frames.slots.parts().as_slice() {
        let parts = slot.parts();
        if parts.kind != SlotKind::Key {
            continue;
        }
        let Ok(index) = usize::try_from(parts.index.get()) else {
            continue;
        };
        // clone: the slot list and decoded-image cache independently own the digest.
        slots.push((index, parts.fingerprint.clone()));
        if let (Some(digest), Some(image)) = (&parts.fingerprint, &parts.image) {
            match VirtualFace::decode(image.png()) {
                // clone: the cache key is retained after this borrowed wire slot is dropped.
                Ok(face) => images.push((digest.clone(), Arc::new(face))),
                Err(error) => tracing::warn!(%error, index, "virtual deck face was refused"),
            }
        }
    }
    DecodedFrames {
        source: frame_source(frames.source),
        slots,
        images,
    }
}

/// The surface's view of a wire `source`. The
/// wire's `composedRevision` is not needed: the surface applies each table
/// it is handed, in order.
const fn frame_source(source: WireFrameSource) -> FrameSource {
    match source {
        WireFrameSource::Page => FrameSource::Page,
        WireFrameSource::Screensaver => FrameSource::Screensaver,
        WireFrameSource::Brand => FrameSource::Brand,
        WireFrameSource::SetupPreview => FrameSource::SetupPreview,
        WireFrameSource::None => FrameSource::None,
    }
}

#[cfg(test)]
mod tests;
