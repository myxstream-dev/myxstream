//! Pure state, input reduction and layout for the virtual-deck surface.
//!
//! Module map: `events` applies snapshots, `movement` owns input and placement, and `accessors`
//! exposes presentation state. Tests are grouped by input, movement and placement behaviour.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use myxstream_core::skin::Color;
use myxstream_widgets::theme::Skin;

use super::VirtualFace;

pub const MIN_KEY_SIZE: u16 = 48;
pub const MAX_KEY_SIZE: u16 = 160;
pub const DOCKED_MARGIN: i32 = 8;
pub const KEY_GAP_DIVISOR: f32 = 8.0;
/// The floating-only handle band is at least 20 logical pixels high.
pub const HANDLE_MIN_HEIGHT: u16 = 20;
/// The handle band is otherwise one fifth of the logical key size.
pub const HANDLE_KEY_DIVISOR: u16 = 5;
/// Movement begins after six logical pixels of travel.
pub const DRAG_THRESHOLD: f64 = 6.0;
/// Floating panels snap within twelve logical pixels of an output edge.
pub const EDGE_SNAP: i32 = 12;
/// A margin commit that neither its sync callback nor a configure has
/// settled within this time is treated as applied, so a missing answer never
/// stalls a move.
pub const MOVE_SETTLE_TIMEOUT: Duration = Duration::from_millis(100);
const MAX_SURFACE_COORDINATE: i32 = 16_384;

/// A deck is docked to an output edge or floats; fill is
/// retired and a stored one arrives as docked.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Placement {
    Floating,
    #[default]
    Docked,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Edge {
    Top,
    #[default]
    Bottom,
    Left,
    Right,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SurfaceSettings {
    pub key_size: u16,
    pub opacity: u8,
    pub visible: bool,
    pub placement: Placement,
    pub edge: Edge,
    pub monitor: String,
    /// The stored workspace of `monitor` a floating deck is drawn on
    /// Empty in a record that never stored one.
    pub workspace: String,
    pub x: i32,
    pub y: i32,
}

impl Default for SurfaceSettings {
    fn default() -> Self {
        Self {
            key_size: 96,
            opacity: 100,
            visible: true,
            placement: Placement::Docked,
            edge: Edge::Bottom,
            monitor: String::new(),
            workspace: String::new(),
            x: 0,
            y: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
}

impl Viewport {
    #[must_use]
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceGeometry {
    pub placement: Placement,
    pub edge: Edge,
    pub monitor: String,
    pub x: i32,
    pub y: i32,
    pub key_size: u16,
    pub key_width: f32,
    pub key_height: f32,
    pub surface: Viewport,
    pub panel: Viewport,
}

impl SurfaceSettings {
    /// The geometry at the stored key size, before the output is known.
    #[must_use]
    pub fn geometry(
        &self,
        columns: usize,
        rows: usize,
        face_width: u32,
        face_height: u32,
    ) -> SurfaceGeometry {
        let aspect = face_aspect(face_width, face_height);
        let key_size = self.key_size.clamp(MIN_KEY_SIZE, MAX_KEY_SIZE);
        self.geometry_at(columns, rows, aspect, key_size)
    }

    /// The geometry on an output of logical size `output`: the stored key
    /// size, or the largest smaller key size at which the whole panel fits
    /// inside the output, a floating panel with its handle band
    /// and a docked panel within its edge margins. The stored key size is not
    /// rewritten.
    #[must_use]
    pub fn fitted_geometry(
        &self,
        columns: usize,
        rows: usize,
        face_width: u32,
        face_height: u32,
        output: Viewport,
    ) -> SurfaceGeometry {
        let aspect = face_aspect(face_width, face_height);
        let key_size = match self.placement {
            Placement::Floating => floating_key_size(columns, rows, aspect, self.key_size, output),
            Placement::Docked => docked_key_size(columns, rows, aspect, self.key_size, output),
        };
        self.geometry_at(columns, rows, aspect, key_size)
    }

    fn geometry_at(
        &self,
        columns: usize,
        rows: usize,
        aspect: f32,
        key_size: u16,
    ) -> SurfaceGeometry {
        let key_width = f32::from(key_size);
        let key_height = key_width / aspect;
        let mut panel = panel_size(columns, rows, key_width, key_height);
        if self.placement == Placement::Floating {
            panel.height = panel
                .height
                .saturating_add(u32::from(handle_height_pixels(key_size)));
        }
        SurfaceGeometry {
            placement: self.placement,
            edge: self.edge,
            // clone: the computed geometry owns the output name independently of settings.
            monitor: self.monitor.clone(),
            x: self.x,
            y: self.y,
            key_size,
            key_width,
            key_height,
            surface: panel,
            panel,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rgba {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub alpha: u8,
}

impl Rgba {
    #[must_use]
    pub const fn rgb(red: u8, green: u8, blue: u8) -> Self {
        Self {
            red,
            green,
            blue,
            alpha: 255,
        }
    }
}

impl From<Color> for Rgba {
    fn from(value: Color) -> Self {
        Self::rgb(value.red, value.green, value.blue)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub panel: Rgba,
    /// An empty key's ground: `DeviceFaceColors::key_empty`.
    pub tile: Rgba,
    /// Every key's outline outside its tile: the skin's slot frame.
    pub outline: Rgba,
    /// The hovered key's outline: the skin's current-slot colour.
    pub hover: Rgba,
    pub pressed: Rgba,
    pub grip: Rgba,
    pub washes: [Rgba; 4],
    pub panel_radius: f32,
    pub key_radius: f32,
    /// The key outline's stroke: the skin's slot frame width.
    pub outline_width: f32,
    pub offline_alpha: f32,
}

impl Palette {
    #[must_use]
    pub fn from_skin(skin: &Skin) -> Self {
        let faces = skin.device_faces();
        let hero = Skin::style(skin).hero(skin);
        let key_tile = Skin::style(skin).key_tile(skin);
        let wash = skin.tokens().wash;
        let mut grip = iced_rgba(skin.roles().text_secondary);
        grip.alpha = u8::try_from(u16::from(grip.alpha) * 3 / 5).unwrap_or(u8::MAX);
        Self {
            panel: iced_rgba(faces.chassis),
            // The chassis and the key ground resolve to
            // the same colour, so an empty key needs its own tile and edge.
            tile: iced_rgba(faces.key_empty(skin.alpha())),
            outline: iced_rgba(key_tile.frame.color),
            hover: iced_rgba(key_tile.current.color),
            pressed: iced_rgba(skin.roles().state_fill_selected),
            grip,
            washes: [
                wash.accent.into(),
                wash.warning.into(),
                wash.ok.into(),
                wash.critical.into(),
            ],
            panel_radius: hero.chassis_radius,
            key_radius: hero.key_radius,
            outline_width: key_tile.frame.width,
            offline_alpha: skin.tokens().alpha.disabled,
        }
    }
}

/// Both palette projections the virtual surface may mirror.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaletteSet {
    pub themed: Palette,
    pub neutral: Palette,
}

impl From<Palette> for PaletteSet {
    fn from(palette: Palette) -> Self {
        Self {
            themed: palette,
            neutral: palette,
        }
    }
}

fn iced_rgba(colour: iced::Color) -> Rgba {
    let [red, green, blue, alpha] = colour.into_rgba8();
    Rgba {
        red,
        green,
        blue,
        alpha,
    }
}

/// One output's logical rectangle in the desktop's layout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OutputRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl OutputRect {
    fn contains(self, (x, y): (f64, f64)) -> bool {
        let (left, top, right, bottom) = self.edges();
        x >= left && y >= top && x < right && y < bottom
    }

    fn edges(self) -> (f64, f64, f64, f64) {
        let left = f64::from(self.x);
        let top = f64::from(self.y);
        (
            left,
            top,
            left + f64::from(self.width),
            top + f64::from(self.height),
        )
    }

    /// The point of this output nearest `point`.
    fn nearest(self, (x, y): (f64, f64)) -> (f64, f64) {
        let (left, top, right, bottom) = self.edges();
        (
            x.clamp(left, (right - 1.0).max(left)),
            y.clamp(top, (bottom - 1.0).max(top)),
        )
    }
}

/// `point` kept inside the union of `outputs`, as the compositor keeps the pointer: a point outside every
/// output moves to the nearest point of the nearest output.
fn clip_to_outputs<'a>(
    outputs: impl IntoIterator<Item = &'a OutputRect>,
    point: (f64, f64),
) -> (f64, f64) {
    let mut nearest: Option<((f64, f64), f64)> = None;
    for output in outputs {
        if output.contains(point) {
            return point;
        }
        let candidate = output.nearest(point);
        let distance = (candidate.0 - point.0).hypot(candidate.1 - point.1);
        if nearest.is_none_or(|(_, best)| distance < best) {
            nearest = Some((candidate, distance));
        }
    }
    nearest.map_or(point, |(candidate, _)| candidate)
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub generation: u64,
    pub columns: usize,
    pub rows: usize,
    pub face_width: u32,
    pub face_height: u32,
    pub prepared: bool,
    pub wash_slot: Option<u8>,
    pub wash_elapsed: Duration,
    pub follow_theme: bool,
    pub desktop_theme: bool,
    pub surface: SurfaceSettings,
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub index: usize,
    pub face: Arc<VirtualFace>,
}

/// Which composition a published frame table carries
/// (`deck.device.getFrames` `source`). The surface mirrors the device:
/// page, set-up preview and brand tables are device content and set the
/// faces, `None` clears every face, and a screensaver table, which a
/// virtual deck never has, is ignored.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameSource {
    Page,
    SetupPreview,
    Screensaver,
    Brand,
    None,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KeyChange {
    pub index: usize,
    pub pressed: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Button {
    Left,
    Right,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Position {
    pub x: i32,
    pub y: i32,
    pub monitor: Option<String>,
}

/// A stored place the surface writes: an output and, when it is written
/// too, a workspace of it. `show-here` writes both; a record that names no
/// monitor or a floating record that stores no workspace adopts them when
/// the surface appears.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Place {
    pub monitor: String,
    /// `None` leaves the stored workspace as it is.
    pub workspace: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Event {
    Snapshot(Snapshot),
    Frames {
        source: FrameSource,
        frames: Vec<Frame>,
        clear: Vec<usize>,
    },
    PointerEntered {
        x: f64,
        y: f64,
    },
    PointerMoved {
        x: f64,
        y: f64,
    },
    /// Relative pointer motion (`zwp_relative_pointer_v1`), in surface
    /// logical pixels: the accelerated delta the pointer moved, whatever
    /// position the compositor draws the surface at.
    PointerRelative {
        dx: f64,
        dy: f64,
    },
    PointerPressed {
        button: Button,
        x: f64,
        y: f64,
    },
    PointerReleased(Button),
    PointerLeft,
    FingerPressed {
        id: i32,
        x: f64,
        y: f64,
    },
    FingerMoved {
        id: i32,
        x: f64,
        y: f64,
    },
    FingerLifted(i32),
    FingerLost(i32),
    TouchCancelled,
    SurfaceClosed,
    InputQueueFull,
    FlushInputs,
    StaleGeneration,
    OutputEntered {
        name: String,
        viewport: Viewport,
    },
    /// The shell created a new layer surface. `output` is the logical size of
    /// the named output it is created on, or `None` when the compositor
    /// chooses.
    SurfaceCreated {
        output: Option<Viewport>,
    },
    /// The margin commit at `x`, `y` settled (its sync callback, a
    /// configure or the timeout).
    PositionApplied {
        x: i32,
        y: i32,
    },
    PositionWritten {
        position: Position,
        success: bool,
    },
    /// The `show-here` write of `place` was acknowledged or failed.
    PlaceWritten {
        place: Place,
        success: bool,
    },
    WashTick(Duration),
    /// The workspace each output shows, by output name, or `None` while the
    /// desktop cannot say.
    Workspaces(Option<BTreeMap<String, String>>),
    /// The output the user is on (the desktop's focused output), or `None`
    /// while the desktop cannot say: where `show-here` puts the deck.
    FocusedOutput(Option<String>),
    /// Whether the shell is waiting for the stored monitor, which is not
    /// connected ("Waiting for <monitor>").
    OutputWaiting(bool),
    /// Every output's logical rectangle, by output name, as far as the
    /// compositor reports it.
    Outputs(BTreeMap<String, OutputRect>),
    ConnectionLost,
    Removed,
    Shutdown,
    Palette(PaletteSet),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Reconfigure,
    UpdateSurface,
    MoveSurface,
    Repaint,
    ScheduleInputFlush,
    SendInputs {
        generation: u64,
        inputs: Vec<KeyChange>,
    },
    RefreshState,
    RefreshFrames,
    PersistPosition(Position),
    /// Write the stored monitor and workspace (`show-here`).
    PersistPlace(Place),
    Exit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Grab {
    Pointer(Button),
    Finger(i32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Drag {
    origin: Grab,
    grab_local: (f64, f64),
    /// The stored-or-local position before the drag; a dropped drag returns here.
    start_xy: (i32, i32),
    /// The margin whose commit has settled; local pointer coordinates are
    /// relative to it.
    applied_xy: (i32, i32),
    /// The panel position at the press, which relative motion starts from.
    press_xy: (i32, i32),
    /// The relative pointer motion since the press, once any has arrived
    /// While it is `Some` absolute motion does not move
    /// the panel.
    relative: Option<(f64, f64)>,
    /// The pointer in the desktop's layout at the press, when the layout of
    /// the surface's output is known; relative travel then stays inside
    /// the outputs as the pointer does.
    press_pointer: Option<(f64, f64)>,
    moved: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PendingPosition {
    position: Position,
    /// `false` once the write has failed; a failed write is retried on the
    /// next release or reconnect.
    in_flight: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct InputState {
    pointer: Option<usize>,
    fingers: BTreeMap<i32, usize>,
    hover: Option<usize>,
}

impl InputState {
    fn holders(&self, index: usize) -> usize {
        usize::from(self.pointer == Some(index))
            + self.fingers.values().filter(|held| **held == index).count()
    }

    fn release_index_if_last(&self, index: usize) -> Vec<KeyChange> {
        (self.holders(index) == 0)
            .then_some(KeyChange {
                index,
                pressed: false,
            })
            .into_iter()
            .collect()
    }

    fn press_pointer(&mut self, index: usize) -> Vec<KeyChange> {
        let mut changes = self.release_pointer();
        let first = self.holders(index) == 0;
        self.pointer = Some(index);
        if first {
            changes.push(KeyChange {
                index,
                pressed: true,
            });
        }
        changes
    }

    fn release_pointer(&mut self) -> Vec<KeyChange> {
        self.pointer
            .take()
            .map_or_else(Vec::new, |index| self.release_index_if_last(index))
    }

    fn press_finger(&mut self, id: i32, index: usize) -> Vec<KeyChange> {
        let mut changes = self.release_finger(id);
        let first = self.holders(index) == 0;
        self.fingers.insert(id, index);
        if first {
            changes.push(KeyChange {
                index,
                pressed: true,
            });
        }
        changes
    }

    fn release_finger(&mut self, id: i32) -> Vec<KeyChange> {
        self.fingers
            .remove(&id)
            .map_or_else(Vec::new, |index| self.release_index_if_last(index))
    }

    fn release_touches(&mut self) -> Vec<KeyChange> {
        let held = std::mem::take(&mut self.fingers);
        let mut releases = Vec::new();
        for index in held.into_values() {
            if self.holders(index) == 0
                && !releases
                    .iter()
                    .any(|change: &KeyChange| change.index == index)
            {
                releases.push(KeyChange {
                    index,
                    pressed: false,
                });
            }
        }
        releases
    }

    fn release_all(&mut self) -> Vec<KeyChange> {
        let mut released = self.release_pointer();
        released.extend(self.release_touches());
        released
    }

    fn is_pressed(&self, index: usize) -> bool {
        self.pointer == Some(index) || self.fingers.values().any(|held| *held == index)
    }
}

/// A `show-here` write in flight: the place written and the stored place it
/// replaces, which a stale snapshot still carries.
#[derive(Clone, Debug, Eq, PartialEq)]
struct PendingPlace {
    place: Place,
    /// The stored monitor and workspace once the write applies.
    written: (String, String),
    /// The stored monitor and workspace the write replaces.
    previous: (String, String),
    /// An adoption rather than a `show-here` move.
    adopted: bool,
}

/// The state behind the surface's own writes of its stored place
/// (`show-here`, adoption) and the facts they depend on.
#[derive(Clone, Debug, Default)]
struct PlaceTracking {
    /// The place written and not yet acknowledged.
    pending: Option<PendingPlace>,
    /// The output the user is on, while the desktop reports it.
    focused: Option<String>,
    /// The shell waits for the stored monitor, which is not connected.
    waiting: bool,
    /// An adoption write failed; it is retried after the link reconnects.
    adoption_held: bool,
}

#[derive(Clone, Debug)]
pub struct Model {
    palette: Palette,
    palettes: PaletteSet,
    device: Option<Snapshot>,
    faces: Vec<Option<Arc<VirtualFace>>>,
    /// The source of the table whose faces are shown: `Page`, `SetupPreview`
    /// or `None`. deckd's set-up preview replaces the local wash on an
    /// unprepared deck.
    faces_source: FrameSource,
    input: InputState,
    pending_inputs: Vec<KeyChange>,
    flush_scheduled: bool,
    viewport: Viewport,
    wash_elapsed: Duration,
    connected: bool,
    /// Whether `viewport` is the logical size of the surface's output rather
    /// than the start-up default.
    output_known: bool,
    drag: Option<Drag>,
    pending_position: Option<PendingPosition>,
    /// The `x`, `y` of the last daemon snapshot or acknowledged write.
    stored_xy: Option<(i32, i32)>,
    entered_output: Option<String>,
    /// The workspace each output shows, while the desktop reports it.
    workspaces: Option<BTreeMap<String, String>>,
    /// Where the surface's stored place is going.
    places: PlaceTracking,
    /// The desktop's outputs, for clipping relative pointer travel.
    outputs: BTreeMap<String, OutputRect>,
}

mod accessors;
mod events;
mod movement;
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    #[must_use]
    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }
}

#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "Wayland surface dimensions are far below f32's exact integer range"
)]
pub fn panel_rect(geometry: &SurfaceGeometry) -> Rect {
    Rect {
        x: geometry.surface.width.saturating_sub(geometry.panel.width) as f32 / 2.0,
        y: geometry
            .surface
            .height
            .saturating_sub(geometry.panel.height) as f32
            / 2.0,
        width: geometry.panel.width as f32,
        height: geometry.panel.height as f32,
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "virtual grids are at most eight by eight"
)]
fn key_rect(geometry: &SurfaceGeometry, index: usize, columns: usize) -> Option<Rect> {
    if columns == 0 {
        return None;
    }
    let panel = panel_rect(geometry);
    let gap = geometry.key_width / KEY_GAP_DIVISOR;
    let column = index % columns;
    let row = index / columns;
    Some(Rect {
        x: panel.x + gap + column as f32 * (geometry.key_width + gap),
        y: panel.y
            + if geometry.placement == Placement::Floating {
                handle_height(geometry.key_size)
            } else {
                0.0
            }
            + gap
            + row as f32 * (geometry.key_height + gap),
        width: geometry.key_width,
        height: geometry.key_height,
    })
}

#[must_use]
pub fn handle_height_pixels(key_size: u16) -> u16 {
    key_size.div_ceil(HANDLE_KEY_DIVISOR).max(HANDLE_MIN_HEIGHT)
}

#[must_use]
pub fn handle_height(key_size: u16) -> f32 {
    f32::from(handle_height_pixels(key_size))
}

/// Clamps `value` to `0..=maximum` and snaps it to the nearer edge within
/// [`EDGE_SNAP`]. The nearer edge wins: a panel that fits its
/// output with less than twice the snap distance to spare can still reach
/// its far edge.
fn snap_to_edge(value: i32, maximum: i32) -> i32 {
    let value = value.clamp(0, maximum);
    let to_far_edge = maximum.saturating_sub(value);
    if value <= to_far_edge {
        if value <= EDGE_SNAP { 0 } else { value }
    } else if to_far_edge <= EDGE_SNAP {
        maximum
    } else {
        value
    }
}

#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "virtual grids are at most eight by eight"
)]
#[must_use]
pub fn panel_size(columns: usize, rows: usize, key_width: f32, key_height: f32) -> Viewport {
    let gap = key_width / KEY_GAP_DIVISOR;
    Viewport::new(
        (columns as f32 * key_width + (columns + 1) as f32 * gap).ceil() as u32,
        (rows as f32 * key_height + (rows + 1) as f32 * gap).ceil() as u32,
    )
}

fn face_aspect(width: u32, height: u32) -> f32 {
    if width == 0 || height == 0 {
        1.0
    } else {
        let width = u16::try_from(width).unwrap_or(u16::MAX);
        let height = u16::try_from(height).unwrap_or(u16::MAX);
        f32::from(width) / f32::from(height)
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "the result is clamped to 48..=160 and grid dimensions are at most eight"
)]
/// The largest key size, 48…160, at which a `columns` × `rows` grid with its
/// gaps fits inside `viewport`.
#[must_use]
pub fn largest_key_size(columns: usize, rows: usize, aspect: f32, viewport: Viewport) -> u16 {
    if columns == 0 || rows == 0 {
        return MIN_KEY_SIZE;
    }
    let width_units = columns as f32 + (columns + 1) as f32 / KEY_GAP_DIVISOR;
    let height_units = rows as f32 / aspect + (rows + 1) as f32 / KEY_GAP_DIVISOR;
    let fit = (viewport.width as f32 / width_units)
        .min(viewport.height as f32 / height_units)
        .floor();
    (fit as u16).clamp(MIN_KEY_SIZE, MAX_KEY_SIZE)
}

/// The floating key size on an output of logical size `output`. The fit rule bounds it from above (the largest key whose grid
/// fits), the stored size caps it, and it steps down until the handle band
/// fits too. It never goes below [`MIN_KEY_SIZE`]; a panel that does not fit
/// even then is clamped to the output's top-left corner.
#[must_use]
pub fn floating_key_size(
    columns: usize,
    rows: usize,
    aspect: f32,
    stored: u16,
    output: Viewport,
) -> u16 {
    let mut key_size = stored
        .clamp(MIN_KEY_SIZE, MAX_KEY_SIZE)
        .min(largest_key_size(columns, rows, aspect, output));
    while key_size > MIN_KEY_SIZE && !floating_panel_fits(columns, rows, aspect, key_size, output) {
        key_size -= 1;
    }
    key_size
}

/// The docked key size on an output of logical size `output`: the stored size, or the largest
/// smaller key size at which the panel fits inside the output less its
/// [`DOCKED_MARGIN`] on every side, never below [`MIN_KEY_SIZE`].
#[must_use]
pub fn docked_key_size(
    columns: usize,
    rows: usize,
    aspect: f32,
    stored: u16,
    output: Viewport,
) -> u16 {
    let margins = DOCKED_MARGIN.unsigned_abs().saturating_mul(2);
    let room = Viewport::new(
        output.width.saturating_sub(margins),
        output.height.saturating_sub(margins),
    );
    stored
        .clamp(MIN_KEY_SIZE, MAX_KEY_SIZE)
        .min(largest_key_size(columns, rows, aspect, room))
}

fn floating_panel_fits(
    columns: usize,
    rows: usize,
    aspect: f32,
    key_size: u16,
    output: Viewport,
) -> bool {
    let key_width = f32::from(key_size);
    let grid = panel_size(columns, rows, key_width, key_width / aspect);
    grid.width <= output.width
        && grid
            .height
            .saturating_add(u32::from(handle_height_pixels(key_size)))
            <= output.height
}

/// Pacing for floating-move margin commits.
///
/// - A commit settles, and becomes the margin local coordinates are relative
///   to, only on the `done` of the `wl_display.sync` requested right after
///   it, or on the timeout armed with its ticket. A configure never settles
///   one, nor does a frame callback: a frame
///   callback proves a frame was drawn, not that the margin was in effect
///   before a given motion event. The compositor processes requests and
///   sends events in order, so with a compositor that applies the margin
///   when it processes the commit every motion after the sync's `done` was
///   generated with the new margin and every motion before it with the old
///   one.
/// - The next commit waits for the previous commit's frame callback (or its
///   timeout), so at most one margin commit is made per display frame.
/// - Targets coalesce meanwhile; the latest is committed when both gates
///   open, and an unchanged margin is never re-committed.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MovePacer {
    in_flight: Option<InFlightMove>,
    /// The ticket of the last commit whose frame callback has not arrived.
    awaiting_frame: Option<u64>,
    /// The last committed margin.
    committed: Option<(i32, i32)>,
    next_ticket: u64,
}

/// A protocol event the shell forwards to [`MovePacer::settle`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MoveSignal {
    /// The `done` of the `wl_display.sync` requested right after the margin
    /// commit with this ticket.
    Synced(u64),
    /// A layer-surface configure.
    Configured,
    /// The frame callback requested with the margin commit with this
    /// ticket.
    FrameDone(u64),
    /// The settle timeout armed with this ticket fired.
    TimedOut(u64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct InFlightMove {
    xy: (i32, i32),
    ticket: u64,
}

impl MovePacer {
    /// Returns the ticket of a margin commit the caller makes now, together
    /// with a frame request and followed by a `wl_display.sync`, or `None`
    /// while an earlier commit is unsettled or awaits its frame callback, or
    /// when `xy` is the margin already committed.
    pub fn request(&mut self, xy: (i32, i32)) -> Option<u64> {
        if self.in_flight.is_some() || self.awaiting_frame.is_some() || self.committed == Some(xy) {
            return None;
        }
        self.next_ticket = self.next_ticket.wrapping_add(1);
        self.in_flight = Some(InFlightMove {
            xy,
            ticket: self.next_ticket,
        });
        self.awaiting_frame = Some(self.next_ticket);
        self.committed = Some(xy);
        Some(self.next_ticket)
    }

    /// Returns the margin `signal` settles, if any. The frame callback of
    /// the last commit, or that commit's own timeout, also admits the next
    /// commit; a frame callback of an earlier commit admits nothing.
    pub fn settle(&mut self, signal: MoveSignal) -> Option<(i32, i32)> {
        match signal {
            MoveSignal::FrameDone(ticket) | MoveSignal::TimedOut(ticket)
                if self.awaiting_frame == Some(ticket) =>
            {
                self.awaiting_frame = None;
            }
            MoveSignal::Synced(_)
            | MoveSignal::TimedOut(_)
            | MoveSignal::FrameDone(_)
            | MoveSignal::Configured => {}
        }
        let settles = match signal {
            MoveSignal::Synced(ticket) | MoveSignal::TimedOut(ticket) => self
                .in_flight
                .is_some_and(|in_flight| in_flight.ticket == ticket),
            MoveSignal::Configured | MoveSignal::FrameDone(_) => false,
        };
        if settles {
            self.in_flight.take().map(|in_flight| in_flight.xy)
        } else {
            None
        }
    }

    /// The shell committed `xy` as the floating margin outside the pacer
    /// (surface creation or a settings update), or `None` when the surface
    /// is not floating, so a later target equal to the previous pacer commit
    /// is not refused as unchanged.
    pub fn note_applied(&mut self, xy: Option<(i32, i32)>) {
        self.committed = xy;
    }

    /// The surface was destroyed or re-created; nothing is in flight.
    pub fn reset(&mut self) {
        *self = Self {
            next_ticket: self.next_ticket,
            ..Self::default()
        };
    }
}

#[cfg(test)]
mod tests;
