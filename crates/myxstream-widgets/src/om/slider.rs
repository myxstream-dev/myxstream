//! `OmSlider`.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse};
use iced::border::Radius;
use iced::keyboard::key::Named;
use iced::{Color, Element, Event, Length, Point, Rectangle, Size};

use super::control::{Decoration, KeyPress, Paint, Target, paint_decoration};
use super::style_controls::SliderStyle;
use super::switch::rectangle;
use crate::focus::FocusId;
use crate::semantics::{Role, SemanticValue, Semantics};
use crate::text::{Align, OmText};
use crate::theme::Skin;
use crate::value::fraction;

/// The slider's box (200 × 28) is layout, not skin.
const WIDTH: f32 = 200.0;
const HEIGHT: f32 = 28.0;
/// One readout character, the average character width of the
/// 12 px product face: 0.6 em, a layout rule.
const READOUT_ADVANCE: f32 = 0.6 * 12.0;
/// The readout's least width, four average character widths.
/// A readout whose widest value and suffix need more
/// characters ("100 %", "160 px") grows to fit them.
const READOUT_WIDTH: f32 = 4.0 * READOUT_ADVANCE;
/// Between the lane and the readout (`anchors.rightMargin: 10`): it ends the lane the value maps across, so it is
/// layout, not skin.
const READOUT_GAP: f32 = 10.0;
/// The knob width the value mapping reads (`width: 16`; `x` and the drag's
/// position read `knob.width`). Hit target
/// and value mapping are layout: the skin draws its own knob
/// centred on the mapped point, never moving it.
const MAPPING_KNOB: f32 = 16.0;
/// The default drag distance: the drag activation threshold.
pub const DRAG_THRESHOLD: f32 = 10.0;

/// Round to the nearest integer, with ties towards positive infinity.
pub(crate) fn round_ties_up(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// A 4 px track with a 16 px square knob and a tabular value on the right.
///
/// The owner holds `value`; the slider reports what the pointer or keys ask
/// for:
///
/// - Pressing the lane outside the frozen 16 px mapping-knob box immediately
///   jumps to the snapped pointer value and starts a drag. Pressing the knob
///   keeps the 10 px drag threshold and does not jump. Active drags
///   emit only when the snapped value changes.
/// - ←/→ move by `key_step` only when `keyboard_accessible` and focused.
/// - The knob brightens to heading ink while hovered or dragged; a slider
///   showing focus (`focused && ring_visible`) has the skin's
///   standard control focus ring; `show_value` draws `round(value)` and the
///   suffix. A drag keeps following the pointer outside a scroll
///   viewport.
/// - The look (groove, knob size and shape, inks, focus edge)
///   is the skin's [`ControlStyle::slider`](crate::style::ControlStyle::slider).
///   The value mapping is layout: the pointer maps through
///   the frozen 16 px [`MAPPING_KNOB`],
///   and the skin's knob is drawn centred on that mapped point, so the same
///   pointer gives the same value under every skin.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the slider's boolean states are independent"
)]
pub struct OmSlider<'a, Message> {
    skin: &'a Skin,
    value: f64,
    minimum: f64,
    maximum: f64,
    step: f64,
    key_step: f64,
    keyboard_accessible: bool,
    enabled_action: bool,
    show_value: bool,
    suffix: String,
    width: Length,
    object_name: Option<String>,
    focus: Option<FocusId>,
    focused: bool,
    ring_visible: bool,
    mark: Option<f64>,
    /// The readout's text instead of `round(value)` and the suffix.
    readout: Option<String>,
    /// An explicit readout character budget for aligned groups.
    readout_characters: Option<u8>,
    on_move: Option<Box<dyn Fn(f64) -> Message + 'a>>,
    on_commit: Option<Box<dyn Fn(f64) -> Message + 'a>>,
}

impl<Message> std::fmt::Debug for OmSlider<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmSlider")
            .field("value", &self.value)
            .field("minimum", &self.minimum)
            .field("maximum", &self.maximum)
            .field("step", &self.step)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmSlider<'a, Message> {
    /// `minimum` 0, `maximum` 100, continuous, readout shown.
    #[must_use]
    pub fn new(value: f64, skin: &'a Skin) -> Self {
        Self {
            skin,
            value,
            minimum: 0.0,
            maximum: 100.0,
            step: 0.0,
            key_step: 1.0,
            keyboard_accessible: false,
            enabled_action: true,
            show_value: true,
            suffix: String::new(),
            width: Length::Fixed(WIDTH),
            object_name: None,
            focus: None,
            focused: false,
            ring_visible: false,
            mark: None,
            readout: None,
            readout_characters: None,
            on_move: None,
            on_commit: None,
        }
    }

    #[must_use]
    pub fn range(mut self, minimum: f64, maximum: f64) -> Self {
        self.minimum = minimum;
        self.maximum = maximum;
        self
    }

    /// Pointer drags snap to multiples of `step` above `minimum`; 0 is
    /// continuous.
    #[must_use]
    pub fn step(mut self, step: f64) -> Self {
        self.step = step;
        self
    }

    /// ←/→ move by `key_step` (`keyboardAccessible`), which also makes the
    /// slider a Tab stop.
    #[must_use]
    pub fn keyboard(mut self, key_step: f64) -> Self {
        self.keyboard_accessible = true;
        self.key_step = key_step;
        self
    }

    /// Whether pointer, keyboard, and accessibility value actions may
    /// change the value. Disabled sliders remain visible and report their
    /// value, but expose no actions.
    #[must_use]
    pub fn enabled_action(mut self, enabled: bool) -> Self {
        self.enabled_action = enabled;
        self
    }

    #[must_use]
    pub fn show_value(mut self, show: bool) -> Self {
        self.show_value = show;
        self
    }

    #[must_use]
    pub fn suffix(mut self, suffix: impl Into<String>) -> Self {
        self.suffix = suffix.into();
        self
    }

    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }

    #[must_use]
    pub fn focus(mut self, id: FocusId, focused: bool) -> Self {
        self.focus = Some(id);
        self.focused = focused;
        self
    }

    /// Whether focus is shown (the app's ring policy): the
    /// skin's standard focus ring around the complete slider.
    #[must_use]
    pub fn ring_visible(mut self, visible: bool) -> Self {
        self.ring_visible = visible;
        self
    }

    /// Draws a scale tick at `value` (for example unity on a boosted send).
    #[must_use]
    pub fn mark(mut self, value: f64) -> Self {
        self.mark = Some(value);
        self
    }

    /// Optional form of [`Self::mark`] for shared form builders.
    #[must_use]
    pub fn mark_optional(mut self, value: Option<f64>) -> Self {
        self.mark = value;
        self
    }

    /// Shows `text` in the readout instead of the rounded value and the
    /// suffix ("Off" below the touch-light floor). The readout keeps
    /// the width the range's own values need.
    #[must_use]
    pub fn readout(mut self, text: impl Into<String>) -> Self {
        self.readout = Some(text.into());
        self
    }

    /// Reserves a fixed tabular-character count in the readout so sliders
    /// with differently formatted values can align their tracks.
    #[must_use]
    pub fn readout_characters(mut self, characters: u8) -> Self {
        self.readout_characters = Some(characters);
        self
    }

    #[must_use]
    pub fn on_move(mut self, build: impl Fn(f64) -> Message + 'a) -> Self {
        self.on_move = Some(Box::new(build));
        self
    }

    /// The settled value, for an owner that stores each change: the
    /// last value of a drag or lane jump when the button is released (or
    /// the window loses focus mid-drag), and each ←/→ step. `on_move` still reports every value on the way.
    #[must_use]
    pub fn on_commit(mut self, build: impl Fn(f64) -> Message + 'a) -> Self {
        self.on_commit = Some(Box::new(build));
        self
    }
}

/// The raw value clamped to the range and snapped to the step.
#[must_use]
pub fn snapped(raw: f64, minimum: f64, maximum: f64, step: f64) -> f64 {
    let clamped = raw.min(maximum).max(minimum);
    if step <= 0.0 {
        return clamped;
    }
    maximum.min(minimum + round_ties_up((clamped - minimum) / step) * step)
}

/// The value after a ←/→ key press.
#[must_use]
pub fn key_moved(value: f64, minimum: f64, maximum: f64, key_step: f64, direction: i32) -> f64 {
    if direction < 0 {
        minimum.max(round_ties_up((value - key_step) / key_step) * key_step)
    } else {
        maximum.min(round_ties_up((value + key_step) / key_step) * key_step)
    }
}

struct Slider<'a, Message> {
    config: OmSlider<'a, Message>,
    semantics: Semantics,
    readout: Option<Element<'a, Message>>,
    /// The readout box, wide enough for every value the range can show.
    readout_width: f32,
    style: SliderStyle,
}

#[derive(Debug, Default)]
struct SliderState {
    hovered: bool,
    /// The press point while the button is down.
    pressed: Option<Point>,
    /// The drag is active; holds the last value it emitted (`slider.value`).
    dragging: Option<f64>,
}

impl<Message> Slider<'_, Message> {
    fn lane(&self, bounds: Rectangle) -> Rectangle {
        let readout = if self.readout.is_some() {
            self.readout_width + READOUT_GAP
        } else {
            0.0
        };
        Rectangle {
            width: (bounds.width - readout).max(0.0),
            ..bounds
        }
    }

    fn fraction(&self) -> f64 {
        let OmSlider {
            value,
            minimum,
            maximum,
            ..
        } = self.config;
        fraction(value, minimum, maximum)
    }

    fn mark(&self, lane: Rectangle) -> Option<Rectangle> {
        let value = self.config.mark?;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a clamped fraction is exactly representable enough for pixel geometry"
        )]
        let share = fraction(value, self.config.minimum, self.config.maximum) as f32;
        let centre = lane.x + MAPPING_KNOB / 2.0 + ((lane.width - MAPPING_KNOB) * share).round();
        Some(Rectangle::new(
            Point::new(centre - 0.5, lane.y + (lane.height - 10.0) / 2.0),
            Size::new(1.0, 10.0),
        ))
    }

    /// The knob as the skin draws it, centred on the mapped knob's centre:
    /// the scaled lane travel, rounded to the nearest pixel.
    fn knob(&self, lane: Rectangle) -> Rectangle {
        let knob = self.style.knob;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a fraction of a widget width"
        )]
        let x = (f64::from(lane.width - MAPPING_KNOB) * self.fraction()).round() as f32;
        let center_x = lane.x + x + MAPPING_KNOB / 2.0;
        Rectangle {
            x: center_x - knob.width / 2.0,
            y: lane.y + (lane.height - knob.height) / 2.0,
            width: knob.width,
            height: knob.height,
        }
    }

    /// The frozen 16 px box used for value mapping and press hit testing.
    fn mapping_knob(&self, lane: Rectangle) -> Rectangle {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a fraction of a widget width"
        )]
        let x = (f64::from(lane.width - MAPPING_KNOB) * self.fraction()).round() as f32;
        Rectangle::new(
            Point::new(lane.x + x, lane.y + (lane.height - MAPPING_KNOB) / 2.0),
            Size::new(MAPPING_KNOB, MAPPING_KNOB),
        )
    }

    fn value_at(&self, lane: Rectangle, position: Point) -> Option<f64> {
        if lane.width <= MAPPING_KNOB {
            return None;
        }
        let share = f64::from(
            ((position.x - lane.x - MAPPING_KNOB / 2.0) / (lane.width - MAPPING_KNOB))
                .clamp(0.0, 1.0),
        );
        Some(snapped(
            self.config.minimum + share * (self.config.maximum - self.config.minimum),
            self.config.minimum,
            self.config.maximum,
            self.config.step,
        ))
    }

    /// The groove: the lane's width, the style's thickness, centred.
    fn track(&self, lane: Rectangle) -> Rectangle {
        let thickness = self.style.track_thickness;
        Rectangle {
            y: lane.y + (lane.height - thickness) / 2.0,
            height: thickness,
            ..lane
        }
    }

    fn knob_color(&self, state: &SliderState) -> Color {
        let fill = self.style.knob_fill;
        if state.hovered || state.dragging.is_some() {
            fill.hover
        } else {
            fill.rest
        }
    }

    /// Ends a drag: `on_commit` with its last value.
    fn settle(&self, state: &mut SliderState, shell: &mut Shell<'_, Message>) {
        if let (Some(last), Some(build)) = (state.dragging.take(), &self.config.on_commit) {
            shell.publish(build(last));
        }
    }

    /// A rectangle node with this skin's corner radius.
    fn rectangle(color: Color, radius: Radius) -> Semantics {
        let mut semantics = rectangle(color);
        semantics.state.radius = Some(f64::from(radius.top_left));
        semantics
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for Slider<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<SliderState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(SliderState::default())
    }

    fn children(&self) -> Vec<Tree> {
        self.readout.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        let readout: Vec<&Element<'_, Message>> = self.readout.iter().collect();
        tree.diff_children(&readout);
    }

    fn size(&self) -> Size<Length> {
        Size::new(self.config.width, Length::Fixed(HEIGHT))
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = limits.resolve(self.config.width, HEIGHT, Size::new(WIDTH, HEIGHT));
        let children = match (&mut self.readout, tree.children.first_mut()) {
            (Some(readout), Some(child)) => {
                let node = readout.as_widget_mut().layout(
                    child,
                    renderer,
                    &layout::Limits::new(Size::ZERO, Size::new(self.readout_width, HEIGHT)),
                );
                let node_size = node.size();
                vec![node.move_to(Point::new(
                    size.width - node_size.width,
                    (size.height - node_size.height) / 2.0,
                ))]
            }
            _ => Vec::new(),
        };
        layout::Node::with_children(size, children)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let bounds = layout.bounds();
        let lane = self.lane(bounds);
        let knob = self.knob(lane);
        let state = tree.state.downcast_ref::<SliderState>();
        let knob_color = self.knob_color(state);
        let track_bounds = self.track(lane);
        let SliderStyle {
            track_color,
            track_radius,
            knob_radius,
            ..
        } = self.style;
        operation.custom(None, bounds, &mut self.semantics);
        operation.traverse(&mut |operation| {
            // lane `Item` > track and knob `Rectangle`s.
            let mut lane_node = Semantics::new("Item", Role::Generic);
            operation.custom(None, lane, &mut lane_node);
            operation.traverse(&mut |operation| {
                operation.custom(
                    None,
                    track_bounds,
                    &mut Self::rectangle(track_color, track_radius),
                );
                let mut knob_node = Self::rectangle(knob_color, knob_radius);
                knob_node.object_name = Some("sliderKnob".to_owned());
                operation.custom(None, knob, &mut knob_node);
                if let Some(mark) = self.mark(lane) {
                    let mut tick = Self::rectangle(knob_color, Radius::default());
                    tick.object_name = Some("sliderScaleMark".to_owned());
                    operation.custom(None, mark, &mut tick);
                }
            });
            if let (Some(readout), Some(child), Some(child_layout)) = (
                &mut self.readout,
                tree.children.first_mut(),
                layout.children().next(),
            ) {
                readout
                    .as_widget_mut()
                    .operate(child, child_layout, renderer, operation);
            }
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        if !self.config.enabled_action {
            return;
        }
        let lane = self.lane(layout.bounds());
        let state = tree.state.downcast_mut::<SliderState>();
        if let Event::Mouse(_) = event {
            let over = cursor.is_over(lane);
            if over != state.hovered {
                state.hovered = over;
                shell.request_redraw();
            }
        }
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(position) = cursor.position_over(lane) {
                    state.pressed = Some(position);
                    if !self.mapping_knob(lane).contains(position)
                        && let Some(next) = self.value_at(lane, position)
                    {
                        state.dragging = Some(next);
                        if let Some(build) = &self.config.on_move {
                            shell.publish(build(next));
                        }
                        shell.request_redraw();
                    }
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                // While pressed the drag follows the pointer anywhere: a
                // scrollable hands content a levitated cursor outside its
                // viewport, and the `DragHandler` keeps its grab there.
                let (Some(origin), Some(position)) = (state.pressed, cursor.land().position())
                else {
                    return;
                };
                let Some(last) = state.dragging else {
                    // The move that crosses the threshold activates the
                    // handler; the centroid updates before activating, so
                    // the first `moved` follows the next move. Until the drag
                    // is active the move stays uncaptured, so an enclosing
                    // scroll view may still take a vertical gesture.
                    let delta = position - origin;
                    if delta.x.abs() > DRAG_THRESHOLD || delta.y.abs() > DRAG_THRESHOLD {
                        state.dragging = Some(self.config.value);
                        shell.request_redraw();
                    }
                    return;
                };
                // An active drag owns the gesture.
                shell.capture_event();
                let Some(next) = self.value_at(lane, position) else {
                    return;
                };
                #[expect(
                    clippy::float_cmp,
                    reason = "`next === slider.value`: the same snapped value is no move"
                )]
                let same = next == last;
                if same {
                    return;
                }
                state.dragging = Some(next);
                if let Some(build) = &self.config.on_move {
                    shell.publish(build(next));
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if state.pressed.take().is_some() {
                    self.settle(state, shell);
                    shell.capture_event();
                    shell.request_redraw();
                }
            }
            // The grab ends if the pointer leaves the window or the window
            // loses focus (or a pan cancelled it with a cursorless release).
            // Leaving only ends the hover: X11 keeps delivering a grabbed
            // drag outside the window. Losing focus ends the grab.
            Event::Mouse(mouse::Event::CursorLeft) => state.hovered = false,
            Event::Window(iced::window::Event::Unfocused) => {
                // A grab that ends without a release still settles its
                // value: the owner already shows it.
                self.settle(state, shell);
                state.pressed = None;
                state.hovered = false;
            }
            Event::Keyboard(_) if self.config.focused && self.config.keyboard_accessible => {
                let direction = match KeyPress::from_event(event).and_then(|press| press.named()) {
                    Some(Named::ArrowLeft) => -1,
                    Some(Named::ArrowRight) => 1,
                    _ => return,
                };
                let OmSlider {
                    value,
                    minimum,
                    maximum,
                    key_step,
                    ..
                } = self.config;
                let next = key_moved(value, minimum, maximum, key_step, direction);
                if let Some(build) = &self.config.on_move {
                    shell.publish(build(next));
                }
                if let Some(build) = &self.config.on_commit {
                    shell.publish(build(next));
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
        let state = tree.state.downcast_ref::<SliderState>();
        let lane = self.lane(layout.bounds());
        let look = &self.style;
        let track = self.track(lane);
        let groove = Decoration::fill(Target::Whole, Paint::Fixed(look.track_color))
            .corners(look.track_radius);
        paint_decoration(renderer, track, &groove, Some(look.track_color), 1.0);
        if let Some(mark) = self.mark(lane) {
            let tick = Decoration::fill(Target::Whole, Paint::Fixed(look.knob_fill.rest));
            paint_decoration(renderer, mark, &tick, Some(look.knob_fill.rest), 1.0);
        }
        let knob = self.knob(lane);
        if let Some(filled) = look.filled {
            // From the lane's start to the knob's centre.
            let part = Rectangle {
                width: (knob.center_x() - track.x).max(0.0),
                ..track
            };
            let fill =
                Decoration::fill(Target::Whole, Paint::Fixed(filled)).corners(look.track_radius);
            paint_decoration(renderer, part, &fill, Some(filled), 1.0);
        }
        let knob_color = self.knob_color(state);
        let handle =
            Decoration::fill(Target::Whole, Paint::Fixed(knob_color)).corners(look.knob_radius);
        paint_decoration(renderer, knob, &handle, Some(knob_color), 1.0);
        if let (Some(readout), Some(child), Some(child_layout)) = (
            &self.readout,
            tree.children.first(),
            layout.children().next(),
        ) {
            readout.as_widget().draw(
                child,
                renderer,
                theme,
                style,
                child_layout,
                cursor,
                viewport,
            );
        }
        if let Some(ring) = &look.ring {
            let ring = Decoration::ring_styled(Target::Whole, ring);
            paint_decoration(renderer, layout.bounds(), &ring, None, 1.0);
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if self.config.enabled_action && cursor.is_over(self.lane(layout.bounds())) {
            mouse::Interaction::Idle
        } else {
            mouse::Interaction::None
        }
    }
}

impl<'a, Message: 'a> From<OmSlider<'a, Message>> for Element<'a, Message> {
    fn from(mut slider: OmSlider<'a, Message>) -> Self {
        let style = slider
            .skin
            .style()
            .slider(slider.skin, slider.focused && slider.ring_visible);
        let readout_width = readout_width(&slider);
        let readout = slider.show_value.then(|| {
            let text = slider
                .readout
                .take()
                .unwrap_or_else(|| readout_text(slider.value, &slider.suffix));
            OmText::new(text, slider.skin)
                .width(readout_width)
                .align(Align::Right)
                .into()
        });
        let mut semantics = Semantics::new("OmSlider", Role::Slider);
        semantics.object_name = slider.object_name.take();
        semantics.state.value = Some(SemanticValue::Number(slider.value));
        semantics.accessible.value = Some(SemanticValue::Number(slider.value));
        semantics.accessible.min = Some(slider.minimum);
        semantics.accessible.max = Some(slider.maximum);
        semantics.state.enabled = slider.enabled_action;
        semantics.state.active_focus = slider.focused;
        semantics.focus.clone_from(&slider.focus);
        semantics.actions.focus = slider.enabled_action && slider.keyboard_accessible;
        semantics.actions.increment = slider.enabled_action && slider.keyboard_accessible;
        semantics.actions.decrement = slider.enabled_action && slider.keyboard_accessible;
        semantics.actions.set_value = slider.enabled_action;
        Element::new(Slider {
            config: slider,
            semantics,
            readout,
            readout_width,
            style,
        })
    }
}

/// What the readout shows for `value`: `round(value)` and the suffix.
fn readout_text(value: f64, suffix: &str) -> String {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a rounded slider value for display"
    )]
    let rounded = round_ties_up(value) as i64;
    format!("{rounded}{suffix}")
}

/// The readout box: [`READOUT_WIDTH`], or one advance per character of the
/// widest text the range can show. The rounded value's length grows with
/// its distance from zero, so the wider of the two ends is the widest.
fn readout_width<Message>(slider: &OmSlider<'_, Message>) -> f32 {
    use unicode_segmentation::UnicodeSegmentation as _;

    if let Some(characters) = slider.readout_characters {
        return READOUT_WIDTH.max(READOUT_ADVANCE * f32::from(characters));
    }
    let characters = [slider.minimum, slider.maximum]
        .into_iter()
        .map(|end| readout_text(end, &slider.suffix).graphemes(true).count())
        .max()
        .unwrap_or_default();
    let characters = u16::try_from(characters).unwrap_or(u16::MAX);
    READOUT_WIDTH.max(READOUT_ADVANCE * f32::from(characters))
}

#[cfg(test)]
mod tests;
