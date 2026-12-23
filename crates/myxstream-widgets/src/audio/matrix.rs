//! `XMatrix` and `XMatrixCell`: the routing matrix with sticky headers.
//!
//! Two clipped header panes sit at `-scrollX` / `-scrollY` of the body
//! scroller, "the only authority for both sticky header panes". The body is an iced `scrollable` whose
//! `on_scroll` reports a [`MatrixScroll`]; the screen answers with
//! [`sync_headers`], two `scroll_to` tasks that move the output header band
//! and the input header column (both scrollables without bars or wheel) by
//! the same offsets. A wheel over the input column scrolls the body
//! vertically through [`scroll_body_by`]; the body
//! then reports the new offset and the headers follow.
//!
//! Tests live in `tests`: `headers`, `scopes` and `interaction`.
//!
//! - `grid` assembles the header bands and scrolling matrix body.
//! - `cell` owns the cell's layout, interaction and painting.

mod cell;
mod grid;

use cell::CellState;
pub use cell::XMatrixCell;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse};
use iced::widget::operation::{self as widget_operation, AbsoluteOffset};
use iced::widget::responsive;
use iced::widget::scrollable::Viewport;
#[cfg(test)]
use iced::widget::{scrollable, space};
use iced::{Color, Element, Event, Length, Rectangle, Size, Task, widget};
use myxstream_core::skin::Tokens;

use super::channel_icon::{ChannelIconSpec, XChannelIcon};
use super::enhanced_effect::MatrixEffect;
use super::fader::{FaderEvent, MUTE_SIZE, XFaderRow};
use super::meter::MeterPacket;
#[cfg(test)]
use super::scope::ScopeEntry;
use super::scope::ScopeFeed;
use super::style::FaderState;
use super::support::count_f32;
use crate::focus::FocusId;
use crate::icons::IconProvider;
use crate::text::TextRole;
use crate::theme::Skin;
#[cfg(test)]
use crate::{semantics::SemanticColor, theme::Roles};

/// `faderColumnFloor`'s lower bound.
const FADER_COLUMN_FLOOR: f32 = 200.0;
/// `Math.min(232, …)` for the input header column.
const HEADER_COLUMN_MAX: f32 = 232.0;
/// `Math.max(220, …)` per output column.
const OUTPUT_COLUMN_MIN: f32 = 220.0;
/// `headerHeight: height < 220 ? 78 : fullHeaderHeight`.
const SHORT_MATRIX: f32 = 220.0;
const SHORT_HEADER_HEIGHT: f32 = 78.0;
/// `ensureVisible`'s margin.
const CURSOR_MARGIN: f32 = 8.0;
/// `faderMetrics.height`: the 14 px `FontMetrics` line height on the
/// capture host. `baseRowHeight` is 109 in every captured matrix dump
/// (e.g. `matrixInput_System` h 109 = 92 + 17).
const FADER_METRICS_HEIGHT: f32 = 17.0;
/// One grid notch, as iced scrolls it
/// (`scrollable.rs`, 60 px per line).
pub const WHEEL_LINE_PIXELS: f32 = 60.0;
/// The panes sit 1 px inside the matrix (`x: 1; y: 1`);
/// [`MatrixGeometry`] subtracts it on both sides.
const FRAME_INSET: f32 = 1.0;
/// The header and title row: the icon's 22 px row.
const TITLE_HEIGHT: f32 = 22.0;
/// The corner's column spacing and its insets.
const CORNER_SPACING: f32 = 6.0;
const CORNER_PADDING: f32 = 14.0;
/// The insets and spacing of a 78 px (short) header band.
const SHORT_PADDING: f32 = 8.0;
const SHORT_HEADER_SPACING: f32 = 5.0;
/// A cell's column spacing and its name's side margins.
const ROW_SPACING: f32 = 8.0;
const NAME_MARGIN: f32 = 8.0;
/// The input header's effects and deck line.
const META_SPACING: f32 = 10.0;

/// The matrix's computed geometry for one size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MatrixGeometry {
    pub width: f32,
    pub height: f32,
    pub header_column: f32,
    pub output_column: f32,
    pub header_height: f32,
    /// `baseRowHeight`. Every row stays at the base height; it is not
    /// grown to the tallest wrapped content.
    pub row_height: f32,
    pub output_extent: f32,
    pub row_extent: f32,
    /// The output band, input column and body panes' shared viewport size.
    pub pane: Size,
}

impl MatrixGeometry {
    #[must_use]
    pub fn new(size: Size, inputs: usize, outputs: usize, tokens: &Tokens) -> Self {
        let width = size.width.max(0.0);
        let height = size.height.max(0.0);
        let body = px(TextRole::Title.pixels(tokens));
        let fs_body = px(TextRole::Body.pixels(tokens));
        // `24 + 96 + 8 + 4 × averageCharacterWidth + 8 + 30`, the readout's
        // average character being 0.6 em of `OmTheme.body`.
        let floor =
            FADER_COLUMN_FLOOR.max((24.0 + 96.0 + 8.0 + 4.0 * 0.6 * body + 8.0 + MUTE_SIZE).ceil());
        let inner = (width - 2.0).max(0.0);
        let header_column = floor.max(HEADER_COLUMN_MAX.min(inner * 0.25));
        let output_column = if outputs > 0 {
            OUTPUT_COLUMN_MIN
                .max(floor)
                .max((inner - header_column) / count_f32(outputs))
        } else {
            OUTPUT_COLUMN_MIN
        };
        let base_row_height =
            24.0 + TITLE_HEIGHT + ROW_SPACING + MUTE_SIZE + ROW_SPACING + FADER_METRICS_HEIGHT;
        let full_header_height =
            24.0 + TITLE_HEIGHT + ROW_SPACING + MUTE_SIZE + ROW_SPACING + fs_body * 1.5;
        let header_height = if height < SHORT_MATRIX {
            SHORT_HEADER_HEIGHT
        } else {
            full_header_height
        };
        Self {
            width,
            height,
            header_column,
            output_column,
            header_height,
            row_height: base_row_height,
            output_extent: count_f32(outputs) * output_column,
            row_extent: count_f32(inputs) * base_row_height,
            pane: Size::new(
                (width - header_column - 2.0).max(0.0),
                (height - header_height - 2.0).max(0.0),
            ),
        }
    }

    /// `height < 100`: the 78 px band hides the device line.
    #[must_use]
    pub fn short_header(&self) -> bool {
        self.header_height < 100.0
    }

    #[must_use]
    pub fn maximum(&self) -> (f32, f32) {
        (
            (self.output_extent - self.pane.width).max(0.0),
            (self.row_extent - self.pane.height).max(0.0),
        )
    }

    /// `ensureVisible(row, column)`: the scroll that keeps the
    /// cursor 8 px inside the body, clamped. Header rows and columns (−1)
    /// leave their axis alone.
    #[must_use]
    pub fn ensure_visible(&self, scroll: MatrixScroll, cursor: MatrixCursor) -> MatrixScroll {
        let (mut x, mut y) = (scroll.x, scroll.y);
        if let Ok(column) = usize::try_from(cursor.column) {
            let left = count_f32(column) * self.output_column;
            let right = left + self.output_column;
            if left < x + CURSOR_MARGIN {
                x = left - CURSOR_MARGIN;
            } else if right > x + self.pane.width - CURSOR_MARGIN {
                x = right - self.pane.width + CURSOR_MARGIN;
            }
        }
        if let Ok(row) = usize::try_from(cursor.row) {
            let top = count_f32(row) * self.row_height;
            let bottom = top + self.row_height;
            if top < y + CURSOR_MARGIN {
                y = top - CURSOR_MARGIN;
            } else if bottom > y + self.pane.height - CURSOR_MARGIN {
                y = bottom - self.pane.height + CURSOR_MARGIN;
            }
        }
        let (max_x, max_y) = self.maximum();
        MatrixScroll {
            x: x.clamp(0.0, max_x),
            y: y.clamp(0.0, max_y),
        }
    }
}

fn px(pixels: u32) -> f32 {
    f32::from(u16::try_from(pixels).unwrap_or(u16::MAX))
}

/// The keyboard cursor: `row` −1 is the output header band, `column` −1 the
/// input header column (`focusCell`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct MatrixCursor {
    pub row: i32,
    pub column: i32,
}

/// The body's scroll offset, which the screen keeps from
/// [`MatrixEvent::BodyScrolled`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MatrixScroll {
    pub x: f32,
    pub y: f32,
}

impl From<Viewport> for MatrixScroll {
    fn from(viewport: Viewport) -> Self {
        let offset = viewport.absolute_offset();
        Self {
            x: offset.x,
            y: offset.y,
        }
    }
}

/// The three scrollables' ids, owned by the screen.
#[derive(Clone, Debug, PartialEq)]
pub struct MatrixIds {
    pub body: widget::Id,
    pub outputs: widget::Id,
    pub inputs: widget::Id,
}

impl MatrixIds {
    #[must_use]
    pub fn unique() -> Self {
        Self {
            body: widget::Id::unique(),
            outputs: widget::Id::unique(),
            inputs: widget::Id::unique(),
        }
    }
}

impl Default for MatrixIds {
    fn default() -> Self {
        Self::unique()
    }
}

/// The output band follows `scrollX`, the input column `scrollY`.
#[must_use]
pub fn header_offsets(
    scroll: MatrixScroll,
) -> (AbsoluteOffset<Option<f32>>, AbsoluteOffset<Option<f32>>) {
    (
        AbsoluteOffset {
            x: Some(scroll.x),
            y: None,
        },
        AbsoluteOffset {
            x: None,
            y: Some(scroll.y),
        },
    )
}

/// Moves both sticky headers to the body's offset.
pub fn sync_headers<Message: Send + 'static>(
    ids: &MatrixIds,
    scroll: MatrixScroll,
) -> Task<Message> {
    let (outputs, inputs) = header_offsets(scroll);
    Task::batch([
        // clone: a task owns the id of the widget it addresses.
        widget_operation::scroll_to(ids.outputs.clone(), outputs),
        // clone: a task owns the id of the widget it addresses.
        widget_operation::scroll_to(ids.inputs.clone(), inputs),
    ])
}

/// `scrollBy(0, dy)` from a wheel over the input column: content moves down for a positive (upward) wheel delta.
pub fn scroll_body_by<Message: Send + 'static>(ids: &MatrixIds, dy: f32) -> Task<Message> {
    widget_operation::scroll_by(
        // clone: a task owns the id of the widget it addresses.
        ids.body.clone(),
        AbsoluteOffset { x: 0.0, y: -dy },
    )
}

/// Scrolls the body to `scroll` (after [`MatrixGeometry::ensure_visible`]);
/// the body's next `on_scroll` brings the headers along.
pub fn scroll_body_to<Message: Send + 'static>(
    ids: &MatrixIds,
    scroll: MatrixScroll,
) -> Task<Message> {
    widget_operation::scroll_to(
        // clone: a task owns the id of the widget it addresses.
        ids.body.clone(),
        AbsoluteOffset {
            x: Some(scroll.x),
            y: Some(scroll.y),
        },
    )
}

/// What a matrix fader, mute or icon addresses: a header or a cell
/// (`levelRequested(input, output, …)` with "" for the header axis).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MatrixTarget {
    Input(usize),
    Output(usize),
    Cell { row: usize, column: usize },
}

/// Every matrix gesture, plus the scroll plumbing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MatrixEvent {
    CellActivated {
        row: usize,
        column: usize,
    },
    InputActivated(usize),
    OutputActivated(usize),
    Level {
        target: MatrixTarget,
        level: f32,
    },
    MuteToggled(MatrixTarget),
    /// The channel icon square: `Input` or `Output` only.
    IconRequested(MatrixTarget),
    /// `matrixEmptyBackground`.
    BackgroundActivated,
    /// The body scrolled; answer with [`sync_headers`].
    BodyScrolled(MatrixScroll),
    /// Wheel over the input column, in pixels (positive = up); answer with
    /// [`scroll_body_by`].
    HeaderWheel(f32),
    /// The pointer entered (`entered`) or left the output header `column`,
    /// so the desk can report that channel in its status bar.
    /// Moving between adjacent headers may report the
    /// entry before the exit, so an exit names the header it left.
    OutputHovered {
        column: usize,
        entered: bool,
    },
}

/// Which part of a matrix target a [`MatrixFocus`] names.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MatrixPart {
    /// The header or body cell itself (its press activates it).
    Cell,
    /// Its fader's slider (steps and value).
    Fader,
    /// Its fader's mute square.
    Mute,
    /// A header's channel icon.
    Icon,
}

/// A pressable matrix node's focus identity under a screen-chosen scope
/// ([`XMatrix::focus_scope`]). Its [`FocusId`] is
/// `<scope>/cell/<row>/<column>`, `<scope>/input/<row>` or
/// `<scope>/output/<column>`, followed by `/fader`, `/mute` or `/icon` for
/// those parts. The screen answers an assistive-technology activation with
/// [`MatrixFocus::parse`] and [`MatrixFocus::activation`], the event a
/// pointer click on that node publishes.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct MatrixFocus {
    pub target: MatrixTarget,
    pub part: MatrixPart,
}

impl MatrixFocus {
    #[must_use]
    pub const fn new(target: MatrixTarget, part: MatrixPart) -> Self {
        Self { target, part }
    }

    /// The node's focus id under `scope`.
    #[must_use]
    pub fn id(self, scope: &str) -> FocusId {
        let target = match self.target {
            MatrixTarget::Cell { row, column } => format!("cell/{row}/{column}"),
            MatrixTarget::Input(row) => format!("input/{row}"),
            MatrixTarget::Output(column) => format!("output/{column}"),
        };
        let part = match self.part {
            MatrixPart::Cell => "",
            MatrixPart::Fader => "/fader",
            MatrixPart::Mute => "/mute",
            MatrixPart::Icon => "/icon",
        };
        FocusId(format!("{scope}/{target}{part}"))
    }

    /// The node `id` names under `scope`, if it is one of the matrix's.
    #[must_use]
    pub fn parse(scope: &str, id: &FocusId) -> Option<Self> {
        let rest = id.0.strip_prefix(scope)?.strip_prefix('/')?;
        let mut parts = rest.split('/');
        let index = |text: Option<&str>| text?.parse::<usize>().ok();
        let target = match parts.next()? {
            "cell" => MatrixTarget::Cell {
                row: index(parts.next())?,
                column: index(parts.next())?,
            },
            "input" => MatrixTarget::Input(index(parts.next())?),
            "output" => MatrixTarget::Output(index(parts.next())?),
            _ => return None,
        };
        let part = match parts.next() {
            None => MatrixPart::Cell,
            Some("fader") => MatrixPart::Fader,
            Some("mute") => MatrixPart::Mute,
            Some("icon") if !matches!(target, MatrixTarget::Cell { .. }) => MatrixPart::Icon,
            Some(_) => return None,
        };
        parts.next().is_none().then_some(Self { target, part })
    }

    /// What activating the node does, as a click on it publishes; `None`
    /// for the slider, which takes steps and values instead.
    #[must_use]
    pub const fn activation(self) -> Option<MatrixEvent> {
        match (self.part, self.target) {
            (MatrixPart::Cell, MatrixTarget::Cell { row, column }) => {
                Some(MatrixEvent::CellActivated { row, column })
            }
            (MatrixPart::Cell, MatrixTarget::Input(row)) => Some(MatrixEvent::InputActivated(row)),
            (MatrixPart::Cell, MatrixTarget::Output(column)) => {
                Some(MatrixEvent::OutputActivated(column))
            }
            (MatrixPart::Mute, target) => Some(MatrixEvent::MuteToggled(target)),
            (MatrixPart::Icon, target) => Some(MatrixEvent::IconRequested(target)),
            (MatrixPart::Fader, _) => None,
        }
    }
}

/// A fader's values as the desk resolves them (pending-aware level and
/// mute), 0..100.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FaderValue {
    pub level: f32,
    /// The measured wire packet retained for effects and accessibility.
    pub meter: MeterPacket,
    /// The reconstructed pre-fader packet, used only to draw the Lid.
    pub lid_meter: MeterPacket,
    pub muted: bool,
}

/// One output column header.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MatrixOutput<'a> {
    pub name: &'a str,
    pub icon: ChannelIconSpec<'a>,
    pub kind: &'a str,
    pub device: &'a str,
    pub fader: FaderValue,
}

/// One mix cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MatrixCellValue<'a> {
    pub routed: bool,
    pub note: &'a str,
    pub fader: FaderValue,
    /// The send's `meter.scope` slices, drawn by the Scope effect.
    pub scope: ScopeFeed,
}

/// One input row: its header and its cells in output order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MatrixInput<'a> {
    pub name: &'a str,
    pub icon: ChannelIconSpec<'a>,
    pub apps: &'a str,
    pub effects: &'a str,
    pub deck: &'a str,
    /// The input channel's design colour role (for routed-cell effects).
    pub colour: &'a str,
    pub fader: FaderValue,
    pub cells: &'a [MatrixCellValue<'a>],
}

/// The routing matrix.
pub struct XMatrix<'a> {
    skin: &'a Skin,
    tokens: &'a Tokens,
    icons: &'a dyn IconProvider,
    ids: &'a MatrixIds,
    inputs: &'a [MatrixInput<'a>],
    outputs: &'a [MatrixOutput<'a>],
    counts: &'a str,
    selected_cell: Option<(usize, usize)>,
    selected_input: Option<usize>,
    selected_output: Option<usize>,
    cursor: Option<MatrixCursor>,
    focus_scope: Option<&'a str>,
    effect: Option<MatrixEffect>,
}

impl std::fmt::Debug for XMatrix<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("XMatrix")
            .field("inputs", &self.inputs.len())
            .field("outputs", &self.outputs.len())
            .field("selected_cell", &self.selected_cell)
            .field("selected_input", &self.selected_input)
            .field("selected_output", &self.selected_output)
            .field("cursor", &self.cursor)
            .finish_non_exhaustive()
    }
}

impl<'a> XMatrix<'a> {
    #[must_use]
    pub fn new(
        skin: &'a Skin,
        icons: &'a dyn IconProvider,
        ids: &'a MatrixIds,
        inputs: &'a [MatrixInput<'a>],
        outputs: &'a [MatrixOutput<'a>],
        counts: &'a str,
    ) -> Self {
        Self {
            skin,
            tokens: skin.tokens(),
            icons,
            ids,
            inputs,
            outputs,
            counts,
            selected_cell: None,
            selected_input: None,
            selected_output: None,
            cursor: None,
            focus_scope: None,
            effect: None,
        }
    }

    /// Gives every pressable node (cells, headers, faders, mute squares,
    /// icons) a focus id under `scope` ([`MatrixFocus`]), so assistive
    /// technology can act on it.
    /// They are AT anchors, not Tab stops: `actions.focus` stays false, and
    /// the matrix keeps its own keyboard cursor.
    ///
    /// Scope rule: `scope` must be unique in the window and must not nest,
    /// meaning no other focus id may start with `<scope>/`.
    /// [`MatrixFocus::parse`] strips `<scope>/` and would otherwise claim
    /// another widget's ids.
    #[must_use]
    pub fn focus_scope(mut self, scope: &'a str) -> Self {
        self.focus_scope = Some(scope);
        self
    }

    /// Enables the selected owner effect for routed body cells only.
    #[must_use]
    pub fn enhanced_effect(mut self, effect: Option<MatrixEffect>) -> Self {
        self.effect = effect;
        self
    }

    fn focus_id(&self, target: MatrixTarget, part: MatrixPart) -> Option<FocusId> {
        self.focus_scope
            .map(|scope| MatrixFocus::new(target, part).id(scope))
    }

    fn fader_state(&self, value: FaderValue, cell_background: Option<Color>) -> FaderState {
        FaderState {
            muted: value.muted,
            enhanced: self.effect.is_some(),
            // The cell outline is the matrix's sole focus/selection
            // indicator; its fader thumb never changes with either state.
            focused: false,
            cell_background,
        }
    }

    fn fader(
        &self,
        value: FaderValue,
        target: MatrixTarget,
        cell_background: Option<Color>,
    ) -> Element<'a, MatrixEvent> {
        let state = self.fader_state(value, cell_background);
        let mut row = XFaderRow::new(
            value.level,
            value.lid_meter.rms * 100.0,
            value.muted,
            self.skin,
        )
        .meter_packet(value.lid_meter)
        .accessible_meter_packet(value.meter);
        row = row.lid(state.enhanced, state.cell_background, self.skin);
        let row = match (
            self.focus_id(target, MatrixPart::Fader),
            self.focus_id(target, MatrixPart::Mute),
        ) {
            (Some(slider), Some(mute)) => row.focus_ids(slider, mute),
            _ => row,
        };
        Element::from(row).map(move |event| match event {
            FaderEvent::Level(level) => MatrixEvent::Level { target, level },
            FaderEvent::MuteToggled => MatrixEvent::MuteToggled(target),
        })
    }

    fn icon(
        &self,
        spec: ChannelIconSpec<'a>,
        target: MatrixTarget,
        object_name: String,
    ) -> Element<'a, MatrixEvent> {
        let icon = XChannelIcon::new(spec, self.skin, self.icons).object_name(object_name);
        let icon = match self.focus_id(target, MatrixPart::Icon) {
            Some(id) => icon.focus_id(id),
            None => icon,
        };
        icon.into_element()
            .map(move |_| MatrixEvent::IconRequested(target))
    }

    /// `selectedCell`.
    #[must_use]
    pub fn selected_cell(mut self, cell: Option<(usize, usize)>) -> Self {
        self.selected_cell = cell;
        self
    }

    /// `selectedInput`.
    #[must_use]
    pub fn selected_input(mut self, row: Option<usize>) -> Self {
        self.selected_input = row;
        self
    }

    /// The selected output header. CH-SELECT and the Tier A design give
    /// selected headers the `stateFill` and 2 px accent treatment, so this
    /// one does too.
    #[must_use]
    pub fn selected_output(mut self, column: Option<usize>) -> Self {
        self.selected_output = column;
        self
    }

    /// `focusCell`; `None` is the unplaced cursor (−2, −2).
    #[must_use]
    pub fn cursor(mut self, cursor: Option<MatrixCursor>) -> Self {
        self.cursor = cursor;
        self
    }

    /// The matrix element: it sizes itself to the space it is given.
    #[must_use]
    pub fn into_element(self) -> Element<'a, MatrixEvent> {
        responsive(move |size| self.view(size)).into()
    }
}

fn as_i32(index: usize) -> i32 {
    i32::try_from(index).unwrap_or(i32::MAX)
}

/// `sidePadding`.
const SIDE_PADDING: f32 = 12.0;
/// `topPadding`, `bottomPadding` (the output header's full-height insets).
const CELL_PADDING: f32 = 12.0;

// ---------------------------------------------------------------------------
// Wheel and background plumbing

/// How a matrix pane treats the wheel. Touch never reaches the panes'
/// scrollables: the matrix has no drag-pan (`allowDragPan: false`,
/// and the header panes follow the body only.
#[derive(Clone, Copy, Debug)]
enum WheelPolicy<Message> {
    /// The output band has no `WheelHandler`: the wheel bubbles to the
    /// parent untouched and never scrolls the band.
    Bubble,
    /// The input column turns its vertical delta into a body scroll and
    /// accepts the event.
    Forward(fn(f32) -> Message),
    /// The body scrolls itself.
    Scroll,
}

struct WheelGate<'a, Message> {
    content: Element<'a, Message>,
    policy: WheelPolicy<Message>,
}

impl<'a, Message> WheelGate<'a, Message> {
    fn new(content: impl Into<Element<'a, Message>>, policy: WheelPolicy<Message>) -> Self {
        Self {
            content: content.into(),
            policy,
        }
    }
}

/// `pixelDelta.y || angleDelta.y / 2`: a notch is 60 px.
#[must_use]
pub fn wheel_pixels(delta: mouse::ScrollDelta) -> (f32, f32) {
    match delta {
        mouse::ScrollDelta::Lines { x, y } => (x * WHEEL_LINE_PIXELS, y * WHEEL_LINE_PIXELS),
        mouse::ScrollDelta::Pixels { x, y } => (x, y),
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for WheelGate<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        match tree.children.first_mut() {
            Some(child) => self.content.as_widget_mut().layout(child, renderer, limits),
            None => layout::Node::new(Size::ZERO),
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if matches!(event, Event::Touch(_)) {
            return;
        }
        if let Event::Mouse(mouse::Event::WheelScrolled { delta }) = event
            && cursor.is_over(layout.bounds())
        {
            match self.policy {
                WheelPolicy::Bubble => return,
                WheelPolicy::Forward(forward) => {
                    let (_, dy) = wheel_pixels(*delta);
                    shell.publish(forward(dy));
                    shell.capture_event();
                    return;
                }
                WheelPolicy::Scroll => {}
            }
        }
        if let Some(child) = tree.children.first_mut() {
            self.content.as_widget_mut().update(
                child, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if let Some(child) = tree.children.first() {
            self.content
                .as_widget()
                .draw(child, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(child) = tree.children.first_mut() {
            self.content
                .as_widget_mut()
                .operate(child, layout, renderer, operation);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        tree.children
            .first()
            .map_or(mouse::Interaction::None, |child| {
                self.content
                    .as_widget()
                    .mouse_interaction(child, layout, cursor, viewport, renderer)
            })
    }
}

impl<'a, Message: 'a> From<WheelGate<'a, Message>> for Element<'a, Message> {
    fn from(gate: WheelGate<'a, Message>) -> Self {
        Element::new(gate)
    }
}

/// `matrixEmptyBackground`: a click in the body
/// that no cell or scrollbar took lands below the last row and clears the
/// selection. The rows span the body's full width, so the only
/// untaken body area is the one below them.
struct BackgroundClick<'a, Message> {
    content: Element<'a, Message>,
    message: Message,
}

impl<'a, Message> BackgroundClick<'a, Message> {
    fn new(content: impl Into<Element<'a, Message>>, message: Message) -> Self {
        Self {
            content: content.into(),
            message,
        }
    }
}

impl<Message: Clone> Widget<Message, iced::Theme, iced::Renderer> for BackgroundClick<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<CellState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(CellState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        match tree.children.first_mut() {
            Some(child) => self.content.as_widget_mut().layout(child, renderer, limits),
            None => layout::Node::new(Size::ZERO),
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if let Some(child) = tree.children.first_mut() {
            self.content.as_widget_mut().update(
                child, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }
        let state = tree.state.downcast_mut::<CellState>();
        if shell.is_event_captured() {
            if matches!(
                event,
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            ) {
                state.pressed = false;
            }
            return;
        }
        let over = cursor.is_over(layout.bounds());
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) if over => {
                state.pressed = true;
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.pressed => {
                state.pressed = false;
                if over {
                    // clone: each click publishes its own copy of the message.
                    shell.publish(self.message.clone());
                }
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if let Some(child) = tree.children.first() {
            self.content
                .as_widget()
                .draw(child, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(child) = tree.children.first_mut() {
            self.content
                .as_widget_mut()
                .operate(child, layout, renderer, operation);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        tree.children
            .first()
            .map_or(mouse::Interaction::None, |child| {
                self.content
                    .as_widget()
                    .mouse_interaction(child, layout, cursor, viewport, renderer)
            })
    }
}

impl<'a, Message: Clone + 'a> From<BackgroundClick<'a, Message>> for Element<'a, Message> {
    fn from(click: BackgroundClick<'a, Message>) -> Self {
        Element::new(click)
    }
}

#[cfg(test)]
mod tests;
