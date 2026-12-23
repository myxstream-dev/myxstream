//! Thin SCTK/calloop shell for the virtual-deck model.
//! `tests` holds virtual deck request handling, geometry and startup contracts.
//! `requests` holds the running virtual deck request socket and its bounded protocol.

mod requests;

use requests::{answer, serve_requests};

use std::collections::BTreeMap;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::TrySendError;
use std::time::{Duration, Instant};

use calloop::channel::{self, Event as ChannelEvent};
use calloop::generic::Generic;
use calloop::{Interest, Mode, PostAction};
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, LoopHandle};
use futures::StreamExt as _;
use myxstream_artwork::DeckTheme;
use myxstream_core::skin::source::SkinSnapshot;
use myxstream_ipc::dto::deck::common::DeviceId;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::{
    wl_callback, wl_display, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch,
};
use smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
    Shape, WpCursorShapeDeviceV1,
};
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, QueueHandle};
use smithay_client_toolkit::reexports::protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_v1::ZwpRelativePointerV1;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::pointer::{
    BTN_LEFT, BTN_RIGHT, PointerEvent, PointerEventKind, PointerHandler,
    cursor_shape::CursorShapeManager,
};
use smithay_client_toolkit::seat::relative_pointer::{
    RelativeMotionEvent, RelativePointerHandler, RelativePointerState,
};
use smithay_client_toolkit::seat::touch::TouchHandler;
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::{Shm, ShmHandler, slot::SlotPool};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_relative_pointer, delegate_seat, delegate_shm, delegate_touch, registry_handlers,
};

use super::link::{self, Link, LinkHandle};
use super::model::{
    Action, Button, Edge, Event, MOVE_SETTLE_TIMEOUT, Model, MovePacer, MoveSignal, OutputRect,
    Palette, PaletteSet, Placement, Viewport,
};
use crate::platform::virtual_deck::{
    SHOW_HERE_REQUEST, SHOWN_HERE_REPLY, SURFACE_ALREADY_RUNNING_EXIT, SinkStatus,
    SurfaceLockError, UNCHANGED_REPLY, VirtualDeckDesktop, WorkspaceFollower, WorkspaceReport,
    WorkspaceSink, acquire_surface_lock, surface_request_path,
};

const NAMESPACE: &str = "myxstream-virtual-deck";
/// Workspace observations queued for the event loop; a follower offers a
/// refused one again.
const WORKSPACE_CAPACITY: usize = 4;
const NO_LAYER_SHELL: &str =
    "This desktop has no layer shell; the virtual deck is unavailable here";

#[derive(Debug)]
pub struct RunError {
    message: String,
    exit_code: u8,
}

impl RunError {
    fn startup(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: 2,
        }
    }

    fn invalid_device(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: 3,
        }
    }

    /// A second surface for one device exits 4;
    /// any other lock failure is a startup failure.
    fn instance(error: SurfaceLockError) -> Self {
        match error {
            SurfaceLockError::AlreadyRunning(message) => Self {
                message,
                exit_code: SURFACE_ALREADY_RUNNING_EXIT,
            },
            SurfaceLockError::Failed(message) => Self::startup(message),
        }
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        self.exit_code
    }
}

/// Runs the virtual-deck mode without constructing iced or winit.
///
/// # Errors
///
/// Returns a startup or event-loop error, including the stable unsupported
/// desktop message when `zwlr_layer_shell_v1` is absent.
pub fn run(device_id: DeviceId, platform: &crate::platform::Platform) -> Result<(), RunError> {
    let roots = myxstream_store::roots::Roots::from_env().map_err(|error| {
        RunError::startup(format!("virtual deck has no home directory: {error}"))
    })?;
    // clone: the link thread shares one immutable resolved roots value.
    let roots = Arc::new(roots.resolved().clone());
    // Held for the process lifetime; status probes it.
    let _instance =
        acquire_surface_lock(roots.runtime_dir(), &device_id).map_err(RunError::instance)?;
    let prefs = crate::platform::prefs::Prefs::load(&roots);
    let reduced_motion = prefs.settings().reduced_motion;
    let initial = platform.skin.read();
    let palette = palette_from_snapshot(&initial, platform.build_skin, reduced_motion);
    let build_skin = platform.build_skin;
    let palettes = platform
        .skin
        .changes()
        .map(move |snapshot| palette_from_snapshot(&snapshot, build_skin, reduced_motion));
    run_with_model(
        roots,
        device_id,
        Model::new(palette),
        Box::pin(palettes),
        platform.virtual_deck.as_ref(),
    )
}

type BuildSkin = fn(
    Arc<myxstream_core::skin::Tokens>,
    bool,
    myxstream_artwork::KeyPalette,
) -> myxstream_widgets::theme::Skin;

fn palette_from_snapshot(
    snapshot: &SkinSnapshot,
    build_skin: BuildSkin,
    reduced_motion: bool,
) -> PaletteSet {
    let tokens = Arc::new(snapshot.mapping.gui);
    let key_palette = DeckTheme::from_snapshot(snapshot).keys;
    let themed = Palette::from_skin(&build_skin(
        Arc::clone(&tokens), // clone: both palette projections share this skin generation.
        reduced_motion,
        key_palette,
    ));
    let neutral = Palette::from_skin(&build_skin(
        tokens,
        reduced_motion,
        DeckTheme::neutral_ref().keys,
    ));
    PaletteSet { themed, neutral }
}

fn run_with_model(
    roots: Arc<myxstream_core::roots::Roots>,
    device_id: DeviceId,
    model: Model,
    palettes: link::PaletteChanges,
    desktop: &dyn VirtualDeckDesktop,
) -> Result<(), RunError> {
    let connection = Connection::connect_to_env().map_err(|error| {
        RunError::startup(format!(
            "virtual deck could not connect to Wayland: {error}"
        ))
    })?;
    let (globals, event_queue) = registry_queue_init(&connection).map_err(|error| {
        RunError::startup(format!(
            "virtual deck could not read Wayland globals: {error}"
        ))
    })?;
    let queue_handle = event_queue.handle();
    let display = connection.display();
    let compositor = CompositorState::bind(&globals, &queue_handle).map_err(|error| {
        RunError::startup(format!(
            "virtual deck has no Wayland compositor global: {error}"
        ))
    })?;
    let layer_shell =
        LayerShell::bind(&globals, &queue_handle).map_err(|_| RunError::startup(NO_LAYER_SHELL))?;
    let shm = Shm::bind(&globals, &queue_handle).map_err(|error| {
        RunError::startup(format!(
            "virtual deck has no Wayland shared memory: {error}"
        ))
    })?;
    let pool = SlotPool::new(4, &shm).map_err(|error| {
        RunError::startup(format!(
            "virtual deck could not allocate shared memory: {error}"
        ))
    })?;
    let mut event_loop: EventLoop<State> = EventLoop::try_new().map_err(|error| {
        RunError::startup(format!("virtual deck event loop could not start: {error}"))
    })?;
    WaylandSource::new(connection, event_queue)
        .insert(event_loop.handle())
        .map_err(|error| {
            RunError::startup(format!(
                "virtual deck Wayland source could not start: {error}"
            ))
        })?;

    let (event_sender, event_source) = channel::sync_channel(link::EVENT_CAPACITY);
    // Named before the link takes the roots and the id.
    let request_path = surface_request_path(roots.runtime_dir(), device_id.as_str());
    let link = Link::spawn(roots, device_id, event_sender, palettes).map_err(RunError::startup)?;
    let loop_handle = event_loop.handle();
    loop_handle
        .insert_source(event_source, |event, (), state| match event {
            ChannelEvent::Msg(event) => state.link_event(event),
            ChannelEvent::Closed => state.exit = true,
        })
        .map_err(|error| {
            RunError::startup(format!("virtual deck link source could not start: {error}"))
        })?;

    let workspace_follower = follow_workspaces(desktop, &loop_handle)?;
    let request_socket = serve_requests(request_path, &loop_handle);

    let cursor_shapes = CursorShapeManager::bind(&globals, &queue_handle).ok();
    // Optional; without it moves use absolute motion.
    let relative_pointers = RelativePointerState::bind(&globals, &queue_handle);

    let mut state = State {
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &queue_handle),
        outputs: OutputState::new(&globals, &queue_handle),
        compositor,
        layer_shell,
        shm,
        pool,
        layer: None,
        layer_output: None,
        entered_output: None,
        pointer: None,
        cursor_shape: None,
        cursor_shapes,
        relative_pointers,
        relative_pointer: None,
        touch: None,
        model,
        display,
        link: link.handle(),
        queue_handle,
        loop_handle,
        configured: false,
        waiting: false,
        pacer: MovePacer::default(),
        buffer_scale: 1,
        exit: false,
        fatal_error: None,
        last_wash_tick: Instant::now(),
    };

    while !state.exit {
        let timeout = state.model.wash_timeout();
        event_loop.dispatch(timeout, &mut state).map_err(|error| {
            RunError::startup(format!("virtual deck Wayland event failed: {error}"))
        })?;
        state.wash_tick();
    }
    drop(workspace_follower);
    drop(request_socket);
    link.shutdown();
    state
        .fatal_error
        .map_or(Ok(()), |message| Err(RunError::invalid_device(message)))
}

/// A floating surface follows the desktop's workspaces through the desktop seam; without them every surface shows.
/// The follower runs until the returned handle is dropped.
fn follow_workspaces(
    desktop: &dyn VirtualDeckDesktop,
    loop_handle: &LoopHandle<'static, State>,
) -> Result<Option<WorkspaceFollower>, RunError> {
    let (sender, source) = channel::sync_channel::<Option<WorkspaceReport>>(WORKSPACE_CAPACITY);
    loop_handle
        .insert_source(source, |event, (), state| {
            if let ChannelEvent::Msg(report) = event {
                let (shown, focused) =
                    report.map_or((None, None), |report| (Some(report.shown), report.focused));
                // Focus first: a workspace change may run show-here's choice.
                state.model_event(Event::FocusedOutput(focused));
                state.model_event(Event::Workspaces(shown));
            }
        })
        .map_err(|error| {
            RunError::startup(format!(
                "virtual deck workspace source could not start: {error}"
            ))
        })?;
    let sink: WorkspaceSink = Box::new(move |workspaces| match sender.try_send(workspaces) {
        Ok(()) => SinkStatus::Taken,
        Err(TrySendError::Full(_)) => SinkStatus::Busy,
        Err(TrySendError::Disconnected(_)) => SinkStatus::Closed,
    });
    Ok(desktop.follow_workspaces(sink))
}

/// Every output's logical rectangle that the compositor has reported in
/// full, except `gone`.
fn output_rects(
    outputs: &OutputState,
    gone: Option<&wl_output::WlOutput>,
) -> BTreeMap<String, OutputRect> {
    outputs
        .outputs()
        .filter(|output| Some(output) != gone)
        .filter_map(|output| {
            let info = outputs.info(&output)?;
            let (x, y) = info.logical_position?;
            let (width, height) = info.logical_size?;
            Some((
                info.name?,
                OutputRect {
                    x,
                    y,
                    width: u32::try_from(width).ok()?,
                    height: u32::try_from(height).ok()?,
                },
            ))
        })
        .collect()
}

struct State {
    registry: RegistryState,
    seats: SeatState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: SlotPool,
    layer: Option<LayerSurface>,
    layer_output: Option<wl_output::WlOutput>,
    entered_output: Option<wl_output::WlOutput>,
    pointer: Option<wl_pointer::WlPointer>,
    cursor_shape: Option<WpCursorShapeDeviceV1>,
    cursor_shapes: Option<CursorShapeManager>,
    relative_pointers: RelativePointerState,
    /// Relative motion of [`State::pointer`], when the compositor offers it.
    relative_pointer: Option<ZwpRelativePointerV1>,
    touch: Option<wl_touch::WlTouch>,
    model: Model,
    /// For the `wl_display.sync` that settles a margin commit.
    display: wl_display::WlDisplay,
    link: LinkHandle,
    queue_handle: QueueHandle<Self>,
    loop_handle: LoopHandle<'static, Self>,
    configured: bool,
    /// The stored monitor is not connected; the surface waits for it.
    waiting: bool,
    pacer: MovePacer,
    buffer_scale: i32,
    exit: bool,
    fatal_error: Option<String>,
    last_wash_tick: Instant,
}

impl State {
    fn link_event(&mut self, event: link::Event) {
        let event = match event {
            link::Event::Snapshot(snapshot) => {
                if !snapshot.prepared {
                    self.last_wash_tick = Instant::now();
                }
                Event::Snapshot(snapshot)
            }
            link::Event::Frames {
                source,
                frames,
                clear,
            } => Event::Frames {
                source,
                frames,
                clear,
            },
            link::Event::StaleGeneration => Event::StaleGeneration,
            link::Event::ConnectionLost => Event::ConnectionLost,
            link::Event::PositionWritten { position, success } => {
                Event::PositionWritten { position, success }
            }
            link::Event::PlaceWritten { place, success } => Event::PlaceWritten { place, success },
            link::Event::Removed => Event::Removed,
            link::Event::InvalidDevice(message) => {
                self.fatal_error = Some(message);
                self.exit = true;
                return;
            }
            link::Event::Shutdown => Event::Shutdown,
            link::Event::Palette(palette) => Event::Palette(palette),
        };
        self.model_event(event);
    }

    /// Answers every pending request on the request socket.
    fn accept_requests(&mut self, listener: &UnixListener) {
        loop {
            match listener.accept() {
                Ok((stream, _)) => self.answer_request(&stream),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return,
                Err(error) => {
                    tracing::warn!(%error, "virtual deck request could not be accepted");
                    return;
                }
            }
        }
    }

    /// `show-here`: a deck closed off its stored workspace takes the
    /// workspace its output shows now, writes it and is shown there.
    /// Anything else changes nothing.
    fn answer_request(&mut self, stream: &UnixStream) {
        let mut shown = None;
        let model = &mut self.model;
        if let Err(error) = answer(stream, || {
            shown = model.show_here();
            shown.is_some()
        }) {
            tracing::debug!(%error, "virtual deck request was not answered");
        }
        if let Some(actions) = shown {
            self.apply_actions(actions);
        }
    }

    /// Tells the model where every output lies, for clipping relative
    /// pointer travel.
    fn outputs_changed(&mut self, gone: Option<&wl_output::WlOutput>) {
        let rects = output_rects(&self.outputs, gone);
        self.model_event(Event::Outputs(rects));
    }

    fn model_event(&mut self, event: Event) {
        let actions = self.model.update(event);
        self.apply_actions(actions);
    }

    fn apply_actions(&mut self, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Reconfigure => self.reconfigure(),
                Action::UpdateSurface => self.update_surface(),
                Action::MoveSurface => self.schedule_move(),
                Action::Repaint => self.repaint(),
                Action::ScheduleInputFlush => {
                    self.loop_handle.insert_idle(|state| {
                        state.model_event(Event::FlushInputs);
                    });
                }
                Action::SendInputs { generation, inputs } => {
                    if !self.link.inputs(generation, inputs) {
                        self.model_event(Event::InputQueueFull);
                    }
                }
                Action::RefreshState => self.link.refresh_state(),
                Action::RefreshFrames => self.link.refresh_frames(),
                Action::PersistPosition(position) => {
                    // clone: the queue attempt owns one value while failure is returned to the model.
                    if !self.link.position(position.clone()) {
                        tracing::warn!(
                            "virtual deck position could not enter the bounded link queue"
                        );
                        self.model_event(Event::PositionWritten {
                            position,
                            success: false,
                        });
                    }
                }
                Action::PersistPlace(place) => {
                    // clone: the queue attempt owns one value while failure is returned to the model.
                    if !self.link.place(place.clone()) {
                        tracing::warn!(
                            "virtual deck workspace could not enter the bounded link queue"
                        );
                        self.model_event(Event::PlaceWritten {
                            place,
                            success: false,
                        });
                    }
                }
                Action::Exit => self.exit = true,
            }
        }
    }

    fn reconfigure(&mut self) {
        self.configure_surface(true);
    }

    fn update_surface(&mut self) {
        self.configure_surface(false);
    }

    /// Closes the layer surface, keeping the process and its model.
    fn close_surface(&mut self) {
        self.layer = None;
        self.layer_output = None;
        self.entered_output = None;
        self.configured = false;
        self.pacer.reset();
    }

    fn configure_surface(&mut self, mut recreate: bool) {
        if !self.model.visible() {
            self.close_surface();
            return;
        }
        let Some(geometry) = self.model.geometry() else {
            return;
        };
        if self.outputs.outputs().next().is_none() {
            self.close_surface();
            return;
        }
        let monitor = self.model.target_output().to_owned();
        let output = match choose_output(&monitor, self.named_output(&monitor)) {
            OutputChoice::Named(output) => Some(output),
            OutputChoice::Compositor => None,
            OutputChoice::Waiting => {
                // A stored monitor that is not
                // connected is waited for; `new_output` re-creates the
                // surface when it appears.
                if !self.waiting {
                    tracing::info!(
                        monitor = monitor.as_str(),
                        "virtual deck waits for its monitor"
                    );
                    self.waiting = true;
                    // The toggle's show-here moves a waiting deck.
                    self.model_event(Event::OutputWaiting(true));
                }
                self.close_surface();
                return;
            }
        };
        if self.waiting {
            self.waiting = false;
            self.model_event(Event::OutputWaiting(false));
        }
        let output_viewport = output
            .as_ref()
            .and_then(|output| self.output_viewport(output));
        if output_requires_recreate(output.as_ref(), self.layer_output.as_ref()) {
            recreate = true;
        }
        if !recreate && let Some(layer) = self.layer.as_ref() {
            Self::apply_geometry(layer, &geometry);
            self.configured = false;
            layer.commit();
            self.pacer.note_applied(floating_margin(&geometry));
            return;
        }
        self.close_surface();
        // The model ends any move and learns the named output's size, so the
        // new surface fits and is clamped into that output.
        self.model_event(Event::SurfaceCreated {
            output: output_viewport,
        });
        let Some(geometry) = self.model.geometry() else {
            return;
        };
        let surface = self.compositor.create_surface(&self.queue_handle);
        // Scale is updated only by CompositorHandler::scale_factor_changed.
        self.buffer_scale = 1;
        surface.set_buffer_scale(self.buffer_scale);
        let layer = self.layer_shell.create_layer_surface(
            &self.queue_handle,
            surface,
            Layer::Overlay,
            Some(NAMESPACE),
            output.as_ref(),
        );
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        Self::apply_geometry(&layer, &geometry);
        layer.commit();
        self.pacer.note_applied(floating_margin(&geometry));
        self.layer_output = output;
        self.layer = Some(layer);
    }

    fn apply_geometry(layer: &LayerSurface, geometry: &super::model::SurfaceGeometry) {
        layer.set_exclusive_zone(exclusive_zone(geometry.placement));
        match geometry.placement {
            Placement::Docked => {
                let anchor = match geometry.edge {
                    Edge::Top => Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
                    Edge::Bottom => Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                    Edge::Left => Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM,
                    Edge::Right => Anchor::RIGHT | Anchor::TOP | Anchor::BOTTOM,
                };
                layer.set_anchor(anchor);
                layer.set_margin(
                    super::model::DOCKED_MARGIN,
                    super::model::DOCKED_MARGIN,
                    super::model::DOCKED_MARGIN,
                    super::model::DOCKED_MARGIN,
                );
                layer.set_size(geometry.surface.width, geometry.surface.height);
            }
            Placement::Floating => {
                layer.set_anchor(Anchor::TOP | Anchor::LEFT);
                layer.set_margin(geometry.y, 0, 0, geometry.x);
                layer.set_size(geometry.surface.width, geometry.surface.height);
            }
        }
    }

    /// The connected output named `monitor`, if any.
    fn named_output(&self, monitor: &str) -> Option<wl_output::WlOutput> {
        if monitor.is_empty() {
            return None;
        }
        self.outputs.outputs().find(|output| {
            self.outputs
                .info(output)
                .and_then(|info| info.name)
                .is_some_and(|name| name == monitor)
        })
    }

    fn output_viewport(&self, output: &wl_output::WlOutput) -> Option<Viewport> {
        let info = self.outputs.info(output)?;
        if let Some((width, height)) = info.logical_size {
            return Some(Viewport::new(
                u32::try_from(width).ok()?,
                u32::try_from(height).ok()?,
            ));
        }
        let mode = info.modes.into_iter().find(|mode| mode.current)?;
        let scale = u32::try_from(info.scale_factor.max(1)).ok()?;
        Some(Viewport::new(
            u32::try_from(mode.dimensions.0).ok()?.checked_div(scale)?,
            u32::try_from(mode.dimensions.1).ok()?.checked_div(scale)?,
        ))
    }

    fn entered_output(&mut self, output: &wl_output::WlOutput) {
        let Some(viewport) = self.output_viewport(output) else {
            return;
        };
        let name = self
            .outputs
            .info(output)
            .and_then(|info| info.name)
            .unwrap_or_default();
        if self.layer_output.is_none() {
            // The compositor chose this output; recording it means naming the
            // same output later does not re-create the surface.
            // clone: the layer's output is retained for later re-creation checks.
            self.layer_output = Some(output.clone());
        }
        // clone: state retains the protocol object so later output updates refresh its metadata.
        self.entered_output = Some(output.clone());
        self.model_event(Event::OutputEntered { name, viewport });
    }

    /// Commits the floating margin together with a frame request (the move is
    /// damage), then requests a `wl_display.sync` whose `done` settles the
    /// commit. Further moves coalesce until it settles.
    fn schedule_move(&mut self) {
        let (Some(layer), Some(geometry)) = (self.layer.as_ref(), self.model.geometry()) else {
            return;
        };
        if geometry.placement != Placement::Floating {
            return;
        }
        let Some(ticket) = self.pacer.request((geometry.x, geometry.y)) else {
            return;
        };
        Self::apply_geometry(layer, &geometry);
        let surface = layer.wl_surface();
        // Tagged with the commit's ticket, so only this commit's callback
        // admits the next one.
        let _frame = surface.frame(&self.queue_handle, MoveCallback::Frame(ticket));
        layer.commit();
        // Requested after the commit, so its `done` follows every event the
        // compositor generated before it processed the commit.
        let _sync = self
            .display
            .sync(&self.queue_handle, MoveCallback::Synced(ticket));
        let timeout = self.loop_handle.insert_source(
            Timer::from_duration(MOVE_SETTLE_TIMEOUT),
            move |_, (), state| {
                let applied = state.pacer.settle(MoveSignal::TimedOut(ticket));
                state.move_signalled(applied);
                TimeoutAction::Drop
            },
        );
        if let Err(error) = timeout {
            tracing::warn!(%error, "virtual deck move timeout could not be armed");
        }
    }

    /// Promotes a settled margin commit into the model, then commits any
    /// target that coalesced when the pacer admits it.
    fn move_signalled(&mut self, applied: Option<(i32, i32)>) {
        if let Some((x, y)) = applied {
            self.model_event(Event::PositionApplied { x, y });
        }
        self.schedule_move();
    }

    fn repaint(&mut self) {
        if !self.configured {
            return;
        }
        let Some(layer) = self.layer.as_ref() else {
            return;
        };
        let Some(pixmap) = super::paint::paint(&self.model, self.buffer_scale) else {
            return;
        };
        let Ok(width) = i32::try_from(pixmap.width()) else {
            return;
        };
        let Ok(height) = i32::try_from(pixmap.height()) else {
            return;
        };
        let Some(stride) = width.checked_mul(4) else {
            return;
        };
        let (buffer, canvas) =
            match self
                .pool
                .create_buffer(width, height, stride, wl_shm::Format::Argb8888)
            {
                Ok(buffer) => buffer,
                Err(error) => {
                    tracing::warn!(%error, "virtual deck shm buffer could not be allocated");
                    return;
                }
            };
        let (sources, _) = pixmap.data().as_chunks::<4>();
        let (targets, _) = canvas.as_chunks_mut::<4>();
        for (&[red, green, blue, alpha], target) in sources.iter().zip(targets) {
            *target = [blue, green, red, alpha];
        }
        layer.wl_surface().damage_buffer(0, 0, width, height);
        if let Err(error) = buffer.attach_to(layer.wl_surface()) {
            tracing::warn!(%error, "virtual deck shm buffer could not attach");
            return;
        }
        layer.commit();
    }

    fn wash_tick(&mut self) {
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.last_wash_tick);
        if elapsed < myxstream_core::pulse::WASH_STEP {
            return;
        }
        self.last_wash_tick = now;
        // The model decides whether the wash curve advances.
        self.model_event(Event::WashTick(elapsed));
    }
}

impl CompositorHandler for State {
    fn scale_factor_changed(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        scale: i32,
    ) {
        if self
            .layer
            .as_ref()
            .is_some_and(|layer| layer.wl_surface() == surface)
        {
            self.buffer_scale = scale.max(1);
            surface.set_buffer_scale(self.buffer_scale);
            self.repaint();
        }
    }

    fn transform_changed(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _transform: wl_output::Transform,
    ) {
    }

    // Margin commits request their frame callbacks with their own ticket
    // (`MoveCallback::Frame`), and nothing else requests one, so no frame
    // callback is delivered here.
    fn frame(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
    }

    fn surface_enter(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        output: &wl_output::WlOutput,
    ) {
        if !self
            .layer
            .as_ref()
            .is_some_and(|layer| layer.wl_surface() == surface)
        {
            return;
        }
        self.entered_output(output);
    }

    fn surface_leave(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        output: &wl_output::WlOutput,
    ) {
        if self
            .layer
            .as_ref()
            .is_some_and(|layer| layer.wl_surface() == surface)
            && self.entered_output.as_ref() == Some(output)
        {
            self.entered_output = None;
        }
    }
}

impl LayerShellHandler for State {
    fn closed(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        layer: &LayerSurface,
    ) {
        if self.layer.as_ref() == Some(layer) {
            self.layer = None;
            self.layer_output = None;
            self.entered_output = None;
            self.configured = false;
            self.pacer.reset();
            self.model_event(Event::SurfaceClosed);
        }
    }

    fn configure(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        layer: &LayerSurface,
        _configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        if self.layer.as_ref() != Some(layer) {
            return;
        }
        self.configured = true;
        self.repaint();
        // A configure never settles a margin commit.
        let applied = self.pacer.settle(MoveSignal::Configured);
        self.move_signalled(applied);
    }
}

impl SeatHandler for State {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _connection: &Connection,
        queue: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        match capability {
            Capability::Pointer if self.pointer.is_none() => {
                match self.seats.get_pointer(queue, &seat) {
                    Ok(pointer) => {
                        self.cursor_shape = self
                            .cursor_shapes
                            .as_ref()
                            .map(|shapes| shapes.get_shape_device(&pointer, queue));
                        self.relative_pointer =
                            match self.relative_pointers.get_relative_pointer(&pointer, queue) {
                                Ok(relative) => Some(relative),
                                Err(error) => {
                                    tracing::info!(
                                        %error,
                                        "virtual deck moves follow absolute pointer motion"
                                    );
                                    None
                                }
                            };
                        self.pointer = Some(pointer);
                    }
                    Err(error) => tracing::warn!(%error, "virtual deck pointer could not start"),
                }
            }
            Capability::Touch if self.touch.is_none() => match self.seats.get_touch(queue, &seat) {
                Ok(touch) => self.touch = Some(touch),
                Err(error) => tracing::warn!(%error, "virtual deck touch could not start"),
            },
            _ => {}
        }
    }

    fn remove_capability(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        match capability {
            Capability::Pointer => {
                if let Some(relative) = self.relative_pointer.take() {
                    relative.destroy();
                }
                if let Some(pointer) = self.pointer.take() {
                    pointer.release();
                }
                if let Some(shape) = self.cursor_shape.take() {
                    shape.destroy();
                }
                self.model_event(Event::PointerLeft);
            }
            Capability::Touch => {
                if let Some(touch) = self.touch.take() {
                    touch.release();
                }
                self.model_event(Event::TouchCancelled);
            }
            _ => {}
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for State {
    fn pointer_frame(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            if !self
                .layer
                .as_ref()
                .is_some_and(|layer| layer.wl_surface() == &event.surface)
            {
                continue;
            }
            let (x, y) = event.position;
            match event.kind {
                PointerEventKind::Enter { serial } => {
                    if let Some(shape) = self.cursor_shape.as_ref() {
                        shape.set_shape(serial, Shape::Pointer);
                    }
                    self.model_event(Event::PointerEntered { x, y });
                }
                PointerEventKind::Motion { .. } => self.model_event(Event::PointerMoved { x, y }),
                PointerEventKind::Leave { .. } => self.model_event(Event::PointerLeft),
                PointerEventKind::Press {
                    button: BTN_LEFT, ..
                } => {
                    self.model_event(Event::PointerPressed {
                        button: Button::Left,
                        x,
                        y,
                    });
                }
                PointerEventKind::Release {
                    button: BTN_LEFT, ..
                } => {
                    self.model_event(Event::PointerReleased(Button::Left));
                }
                PointerEventKind::Press {
                    button: BTN_RIGHT, ..
                } => {
                    self.model_event(Event::PointerPressed {
                        button: Button::Right,
                        x,
                        y,
                    });
                }
                PointerEventKind::Release {
                    button: BTN_RIGHT, ..
                } => {
                    self.model_event(Event::PointerReleased(Button::Right));
                }
                PointerEventKind::Press { .. }
                | PointerEventKind::Release { .. }
                | PointerEventKind::Axis { .. } => {}
            }
        }
    }
}

impl RelativePointerHandler for State {
    /// Relative motion is delivered only while this client has pointer focus, and the surface is its only surface.
    fn relative_pointer_motion(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        _relative_pointer: &ZwpRelativePointerV1,
        _pointer: &wl_pointer::WlPointer,
        event: RelativeMotionEvent,
    ) {
        let (dx, dy) = event.delta;
        self.model_event(Event::PointerRelative { dx, dy });
    }
}

impl TouchHandler for State {
    fn down(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        _touch: &wl_touch::WlTouch,
        _serial: u32,
        _time: u32,
        surface: wl_surface::WlSurface,
        id: i32,
        position: (f64, f64),
    ) {
        if self
            .layer
            .as_ref()
            .is_some_and(|layer| layer.wl_surface() == &surface)
        {
            self.model_event(Event::FingerPressed {
                id,
                x: position.0,
                y: position.1,
            });
        }
    }

    fn up(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        _touch: &wl_touch::WlTouch,
        _serial: u32,
        _time: u32,
        id: i32,
    ) {
        self.model_event(Event::FingerLifted(id));
    }

    fn motion(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        _touch: &wl_touch::WlTouch,
        _time: u32,
        id: i32,
        position: (f64, f64),
    ) {
        self.model_event(Event::FingerMoved {
            id,
            x: position.0,
            y: position.1,
        });
    }

    fn shape(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        _touch: &wl_touch::WlTouch,
        _id: i32,
        _major: f64,
        _minor: f64,
    ) {
    }

    fn orientation(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        _touch: &wl_touch::WlTouch,
        _id: i32,
        _orientation: f64,
    ) {
    }

    fn cancel(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        _touch: &wl_touch::WlTouch,
    ) {
        self.model_event(Event::TouchCancelled);
    }
}

impl OutputHandler for State {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.outputs_changed(None);
        if self.layer.is_none() && self.model.visible() {
            self.reconfigure();
        }
    }

    fn update_output(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.outputs_changed(None);
        if self.model.geometry().is_none() {
            return;
        }
        // A changed size refits the surface on the output it entered.
        if self.entered_output.as_ref() == Some(&output) {
            self.entered_output(&output);
        }
        // The stored monitor may be named only now, after `new_output`.
        let selected = self.named_output(self.model.target_output());
        if output_requires_recreate(selected.as_ref(), self.layer_output.as_ref()) {
            self.reconfigure();
        }
    }

    fn output_destroyed(
        &mut self,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.outputs_changed(Some(&output));
        if self.layer_output.as_ref() == Some(&output) {
            self.layer = None;
            self.layer_output = None;
            self.entered_output = None;
            self.configured = false;
            self.pacer.reset();
            self.model_event(Event::SurfaceClosed);
        } else if self.layer.is_none() && self.model.visible() {
            self.reconfigure();
        }
    }
}

impl ShmHandler for State {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }

    registry_handlers![OutputState, SeatState];
}

/// The dispatch data of a margin commit's callbacks, tagged with its
/// ticket: the `wl_display.sync` that settles it and the frame callback that
/// admits the next commit.
#[derive(Clone, Copy, Debug)]
enum MoveCallback {
    Synced(u64),
    Frame(u64),
}

impl Dispatch<wl_callback::WlCallback, MoveCallback> for State {
    fn event(
        state: &mut Self,
        _callback: &wl_callback::WlCallback,
        event: wl_callback::Event,
        callback: &MoveCallback,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            let signal = match *callback {
                MoveCallback::Synced(ticket) => MoveSignal::Synced(ticket),
                MoveCallback::Frame(ticket) => MoveSignal::FrameDone(ticket),
            };
            let applied = state.pacer.settle(signal);
            state.move_signalled(applied);
        }
    }
}

/// The floating margin a geometry commits, if the surface floats.
const fn floating_margin(geometry: &super::model::SurfaceGeometry) -> Option<(i32, i32)> {
    match geometry.placement {
        Placement::Floating => Some((geometry.x, geometry.y)),
        Placement::Docked => None,
    }
}

delegate_compositor!(State);
delegate_output!(State);
delegate_shm!(State);
delegate_seat!(State);
delegate_pointer!(State);
delegate_relative_pointer!(State);
delegate_touch!(State);
delegate_layer!(State);
delegate_registry!(State);

/// A floating panel ignores other surfaces' exclusive zones, so its
/// margins are measured from the output's full logical rectangle; docked
/// panels keep respecting them.
const fn exclusive_zone(placement: Placement) -> i32 {
    match placement {
        Placement::Floating => -1,
        Placement::Docked => 0,
    }
}

/// Where the shell creates the surface.
#[derive(Debug, Eq, PartialEq)]
enum OutputChoice<O> {
    /// On the stored monitor, which is connected.
    Named(O),
    /// Where the compositor chooses: a record that names no monitor.
    Compositor,
    /// Nowhere yet: the stored monitor is not connected.
    Waiting,
}

/// The output for a stored `monitor`, given the connected output of that
/// name (`found`). A named monitor is never replaced by the compositor's
/// choice.
fn choose_output<O>(monitor: &str, found: Option<O>) -> OutputChoice<O> {
    match found {
        Some(output) => OutputChoice::Named(output),
        None if monitor.is_empty() => OutputChoice::Compositor,
        None => OutputChoice::Waiting,
    }
}

/// A surface is re-created only for a named output it is not already on. With
/// no named output available the compositor's choice stands.
fn output_requires_recreate<O: PartialEq>(selected: Option<&O>, current: Option<&O>) -> bool {
    selected.is_some() && selected != current
}

#[cfg(test)]
mod tests;
