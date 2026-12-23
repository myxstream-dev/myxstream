//! The one interactive building block behind the Om primitives.
//!
//! Every Om control is a rectangle or item that paints a fill and
//! an edge, follows hover, answers a click and, when
//! it has active focus, a few keys. A
//! [`Control`] is that shape once: it wraps composite content (texts, rows),
//! paints [`Decoration`]s before the content and focus rings after it,
//! tracks the pointer, and reports its [`Semantics`] as a container.
//!
//! Hover is pointer state, kept in the widget tree like iced's own buttons;
//! focus is application state passed in (`focused`).
//! Colour changes animate only through [`anim::Tween`](crate::anim::Tween)
//! with the app's [`Motion`], so reduced motion reaches them.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::border::Radius;
use iced::keyboard::{self, Key, Modifiers, key::Named};
use iced::time::Instant;
use iced::{Border, Color, Element, Event, Length, Rectangle, Shadow, Size, Vector, window};
use std::time::Duration;

use crate::anim::Tween;
use crate::semantics::{SemanticColor, Semantics};
use crate::style::{Edges, RingStyle, Stroke};
use crate::theme::Motion;

/// A key press as the Om widgets read it.
#[derive(Clone, Copy, Debug)]
pub struct KeyPress<'k> {
    pub key: &'k Key,
    pub modifiers: Modifiers,
    /// The text the key produces.
    pub text: Option<&'k str>,
}

impl<'k> KeyPress<'k> {
    /// The press carried by `event`, if it is one.
    #[must_use]
    pub fn from_event(event: &'k Event) -> Option<Self> {
        match event {
            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                modifiers,
                text,
                ..
            }) => Some(Self {
                key,
                modifiers: *modifiers,
                text: text.as_deref(),
            }),
            _ => None,
        }
    }

    #[must_use]
    pub fn named(&self) -> Option<Named> {
        match self.key {
            Key::Named(named) => Some(*named),
            _ => None,
        }
    }

    /// Return, Enter or Space, whatever the
    /// modifiers. winit reports the keypad Enter as `Enter` too.
    #[must_use]
    pub fn is_activation(&self) -> bool {
        matches!(self.named(), Some(Named::Enter | Named::Space))
    }

    /// An `Alt+letter` shortcut: Alt alone, the letter
    /// compared without case.
    #[must_use]
    pub fn is_alt_letter(&self, letter: char) -> bool {
        let Key::Character(character) = self.key else {
            return false;
        };
        let alt_only = self.modifiers.alt()
            && !self.modifiers.control()
            && !self.modifiers.shift()
            && !self.modifiers.logo();
        alt_only && character.to_lowercase() == letter.to_lowercase().to_string()
    }

    /// Any Alt+letter mnemonic chord. Editable controls use this to let the
    /// application shortcut layer see the chord instead of inserting it.
    /// Wayland/xkb reports `AltGr` as `ISO_Level3_Shift`, not as Alt.
    #[must_use]
    pub(crate) fn is_alt_character(&self) -> bool {
        matches!(self.key, Key::Character(character) if character.chars().any(char::is_alphabetic))
            && self.modifiers.alt()
            && !self.modifiers.control()
            && !self.modifiers.logo()
    }
}

/// A colour that animates through a linear [`Tween`], which interpolates the
/// RGBA components linearly.
#[derive(Clone, Debug)]
pub(crate) struct ColorTween {
    tween: Tween,
    from: Color,
    to: Color,
}

impl ColorTween {
    pub(crate) fn new(color: Color) -> Self {
        Self {
            tween: Tween::new(1.0),
            from: color,
            to: color,
        }
    }

    pub(crate) fn value(&self, at: Instant) -> Color {
        mix(self.from, self.to, self.tween.value(at))
    }

    /// Animates from the colour shown at `at` to `color`.
    pub(crate) fn retarget(&mut self, color: Color, at: Instant, duration_ms: u64, motion: Motion) {
        if color == self.to {
            return;
        }
        self.from = self.value(at);
        self.to = color;
        self.tween = Tween::new(0.0);
        self.tween.start(1.0, at, duration_ms, motion);
    }

    pub(crate) fn is_active(&self, at: Instant) -> bool {
        self.tween.is_active(at)
    }
}

pub(crate) fn mix(from: Color, to: Color, t: f32) -> Color {
    let lerp = |a: f32, b: f32| a + (b - a) * t;
    Color::from([
        lerp(from.r, to.r),
        lerp(from.g, to.g),
        lerp(from.b, to.b),
        lerp(from.a, to.a),
    ])
}

/// Scales a colour's alpha by an item opacity.
#[must_use]
pub(crate) fn faded(color: Color, opacity: f32) -> Color {
    Color {
        a: color.a * opacity,
        ..color
    }
}

/// Which box a decoration paints: the control, or a child of its content
/// reached by layout child indices.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Target {
    Whole,
    Path(Vec<usize>),
}

/// A colour that may follow the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Paint {
    Fixed(Color),
    Hover { rest: Color, hover: Color },
}

impl Paint {
    pub(crate) const fn color(self, hovered: bool) -> Color {
        match self {
            Self::Fixed(color) => color,
            Self::Hover { rest, hover } => {
                if hovered {
                    hover
                } else {
                    rest
                }
            }
        }
    }
}

/// One rectangle: a fill and an inside border over a target box grown
/// by `outset` (a margin of -1 is an outset of 1), with per-corner
/// radii, an optional shadow and edge-only strokes. It is what the style
/// functions return ([`crate::style`]) and what [`paint_decoration`] draws.
#[derive(Clone, Debug, PartialEq)]
pub struct Decoration {
    pub(crate) target: Target,
    pub(crate) outset: f32,
    pub(crate) fill: Option<Paint>,
    pub(crate) border: Option<(f32, Color)>,
    pub(crate) radius: Radius,
    /// Drawn by iced with the main quad, under its fill.
    pub(crate) shadow: Option<Shadow>,
    /// Side strokes drawn as quads inside the box, after the main quad.
    pub(crate) edges: Edges,
    /// `Behavior on color` duration; 0 = no animation.
    pub(crate) tween_ms: u64,
}

impl Decoration {
    /// A decoration over `target` that paints nothing yet.
    pub(crate) fn empty(target: Target) -> Self {
        Self {
            target,
            outset: 0.0,
            fill: None,
            border: None,
            radius: Radius::default(),
            shadow: None,
            edges: Edges::NONE,
            tween_ms: 0,
        }
    }

    pub(crate) fn fill(target: Target, paint: Paint) -> Self {
        Self::empty(target).paint(Some(paint))
    }

    /// A box over the whole target: an optional solid fill, an inside edge
    /// and corner radii (the chip arms' common shape).
    pub(crate) fn boxed(fill: Option<Color>, edge: Stroke, radius: Radius) -> Self {
        Self::empty(Target::Whole)
            .paint(fill.map(Paint::Fixed))
            .border(edge.width, edge.color)
            .corners(radius)
    }

    /// Replaces the fill (`None` paints no fill).
    pub(crate) fn paint(mut self, paint: Option<Paint>) -> Self {
        self.fill = paint;
        self
    }

    /// The same radius on all four corners.
    #[must_use]
    pub fn radius(self, radius: f32) -> Self {
        self.corners(Radius::from(radius))
    }

    /// Per-corner radii.
    #[must_use]
    pub fn corners(mut self, radius: Radius) -> Self {
        self.radius = radius;
        self
    }

    #[must_use]
    pub fn border(mut self, width: f32, color: Color) -> Self {
        self.border = (width > 0.0).then_some((width, color));
        self
    }

    #[must_use]
    pub fn shadow(mut self, shadow: Shadow) -> Self {
        self.shadow = Some(shadow);
        self
    }

    #[must_use]
    pub fn edges(mut self, edges: Edges) -> Self {
        self.edges = edges;
        self
    }

    #[must_use]
    pub fn tween(mut self, milliseconds: u64) -> Self {
        self.tween_ms = milliseconds;
        self
    }

    /// A focus ring as the skin specifies it.
    pub(crate) fn ring_styled(target: Target, ring: &RingStyle) -> Self {
        Self {
            outset: ring.outset,
            border: Some((ring.width, ring.color)),
            radius: ring.radius,
            ..Self::empty(target)
        }
    }
}

/// Paints `decoration` over `bounds` (the target box; the decoration's
/// outset grows it): the main quad (fill, inside border, per-corner radii,
/// and the shadow iced draws under it), then each edge stroke as a quad
/// inside the box. `fill` is the decoration's current fill (a tween's
/// value, or `None` for no fill); every colour is faded by `opacity`.
///
/// Edge order is top, right, bottom, left. Later edges cover earlier ones
/// at shared corner pixels; in particular, bottom covers right at the
/// bottom-right corner.
///
/// The one painter: [`Control`] draws its decorations with it, the display
/// leaves ([`Swatch`](super::display::Swatch), the chip, the window frame,
/// the scrim) too, and an audio or deck draw path paints a style function's
/// [`Decoration`] at a raw-quad site through it.
pub(crate) fn paint_decoration(
    renderer: &mut iced::Renderer,
    bounds: Rectangle,
    decoration: &Decoration,
    fill: Option<Color>,
    opacity: f32,
) {
    let bounds = bounds.expand(decoration.outset);
    let fill = fill.map_or(Color::TRANSPARENT, |color| faded(color, opacity));
    let border = decoration.border.map_or_else(
        || Border {
            radius: decoration.radius,
            ..Border::default()
        },
        |(width, color)| Border {
            color: faded(color, opacity),
            width,
            radius: decoration.radius,
        },
    );
    let shadow = decoration.shadow.map(|shadow| Shadow {
        color: faded(shadow.color, opacity),
        ..shadow
    });
    if fill.a > 0.0 || border.width > 0.0 || shadow.is_some_and(|shadow| shadow.color.a > 0.0) {
        renderer::Renderer::fill_quad(
            renderer,
            Quad {
                bounds,
                border,
                shadow: shadow.unwrap_or_default(),
                ..Quad::default()
            },
            fill,
        );
    }
    for (stroke, side) in [
        (decoration.edges.top, Side::Top),
        (decoration.edges.right, Side::Right),
        (decoration.edges.bottom, Side::Bottom),
        (decoration.edges.left, Side::Left),
    ] {
        let Some(stroke) = stroke.filter(|stroke| stroke.width > 0.0) else {
            continue;
        };
        let width = stroke.width.min(bounds.width);
        let height = stroke.width.min(bounds.height);
        let edge = match side {
            Side::Top => Rectangle { height, ..bounds },
            Side::Bottom => Rectangle {
                y: bounds.y + bounds.height - height,
                height,
                ..bounds
            },
            Side::Left => Rectangle { width, ..bounds },
            Side::Right => Rectangle {
                x: bounds.x + bounds.width - width,
                width,
                ..bounds
            },
        };
        renderer::Renderer::fill_quad(
            renderer,
            Quad {
                bounds: edge,
                ..Quad::default()
            },
            faded(stroke.color, opacity),
        );
    }
}

#[derive(Clone, Copy)]
enum Side {
    Top,
    Right,
    Bottom,
    Left,
}

/// What a click publishes: a message, or one built from the clicked box in
/// window coordinates (an overlay opener's anchor).
pub(crate) enum Click<'a, Message> {
    Message(Message),
    /// Several messages, published in order.
    Messages(Vec<Message>),
    /// Messages published first, then one built from the bounds.
    Bounds(Vec<Message>, Box<dyn Fn(Rectangle) -> Message + 'a>),
    /// One message per step count: the first makes one step, the n-th n
    /// steps. A click publishes the first; an accelerated repeat the one
    /// for its step count, or the last when the count exceeds them.
    Steps(Vec<Message>),
}

/// Pointer auto-repeat timings for controls such as number-field steppers.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Repeat {
    delay: Duration,
    interval: Duration,
    /// The step count of a repeat, given how long the hold has repeated;
    /// `None` makes every repeat one step.
    steps: Option<fn(Duration) -> usize>,
}

impl Repeat {
    pub(crate) const fn new(delay: Duration, interval: Duration) -> Self {
        Self {
            delay,
            interval,
            steps: None,
        }
    }

    /// Each repeat makes `steps(elapsed)` steps, `elapsed` being the time
    /// since the hold's first repeat; a release starts the curve again.
    pub(crate) const fn accelerated(mut self, steps: fn(Duration) -> usize) -> Self {
        self.steps = Some(steps);
        self
    }
}

/// What a focused control does with a key press.
pub(crate) enum KeyOutcome<Message> {
    /// Acts as a click (`Keys.onPressed` calling `clicked()`).
    Click,
    Publish(Message),
    /// Accepted without a message.
    Swallow,
}

type KeyHandler<'a, Message> = Box<dyn Fn(KeyPress<'_>) -> Option<KeyOutcome<Message>> + 'a>;

/// See the module documentation.
pub(crate) struct Control<'a, Message> {
    content: Element<'a, Message>,
    semantics: Semantics,
    decorations: Vec<Decoration>,
    rings: Vec<Decoration>,
    hit: Target,
    /// The `HoverHandler`'s box when it differs from the `MouseArea`'s.
    hover: Option<Target>,
    interactive: bool,
    focused: bool,
    on_click: Option<Click<'a, Message>>,
    repeat: Option<Repeat>,
    on_key: Option<KeyHandler<'a, Message>>,
    ink: Option<Paint>,
    motion: Motion,
    opacity: f32,
    /// The decoration whose current fill is the node's `color`.
    semantic_fill: Option<usize>,
}

impl<'a, Message> Control<'a, Message> {
    pub(crate) fn new(semantics: Semantics, content: impl Into<Element<'a, Message>>) -> Self {
        Self {
            content: content.into(),
            semantics,
            decorations: Vec::new(),
            rings: Vec::new(),
            hit: Target::Whole,
            hover: None,
            interactive: true,
            focused: false,
            on_click: None,
            repeat: None,
            on_key: None,
            ink: None,
            motion: Motion::default(),
            opacity: 1.0,
            semantic_fill: None,
        }
    }

    pub(crate) fn decoration(mut self, decoration: Decoration) -> Self {
        self.decorations.push(decoration);
        self
    }

    /// The decoration added next reports its fill as the node `color`.
    pub(crate) fn semantic_fill(mut self) -> Self {
        self.semantic_fill = Some(self.decorations.len());
        self
    }

    pub(crate) fn ring(mut self, ring: Decoration) -> Self {
        self.rings.push(ring);
        self
    }

    pub(crate) fn hit(mut self, hit: Target) -> Self {
        self.hit = hit;
        self
    }

    /// A hover box other than the click box (`OmSelect`: the whole item
    /// hovers, only the trigger clicks).
    pub(crate) fn hover(mut self, hover: Target) -> Self {
        self.hover = Some(hover);
        self
    }

    /// `HoverHandler`/`MouseArea` `enabled: actionEnabled`.
    pub(crate) fn interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    pub(crate) fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    pub(crate) fn on_click(mut self, click: Option<Click<'a, Message>>) -> Self {
        self.on_click = click;
        self
    }

    /// Repeats the click while the primary pointer button remains held.
    pub(crate) fn repeat(mut self, repeat: Repeat) -> Self {
        self.repeat = Some(repeat);
        self
    }

    pub(crate) fn on_key(
        mut self,
        handler: impl Fn(KeyPress<'_>) -> Option<KeyOutcome<Message>> + 'a,
    ) -> Self {
        self.on_key = Some(Box::new(handler));
        self
    }

    pub(crate) fn ink(mut self, ink: Paint) -> Self {
        self.ink = Some(ink);
        self
    }

    pub(crate) fn motion(mut self, motion: Motion) -> Self {
        self.motion = motion;
        self
    }

    pub(crate) fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity;
        self
    }
}

#[derive(Debug, Default)]
struct ControlState {
    hovered: bool,
    pressed: bool,
    repeated: bool,
    repeat_at: Option<Instant>,
    /// When the current hold first repeated: an accelerated repeat's
    /// curve runs from here.
    repeat_since: Option<Instant>,
    /// The last frame time (`RedrawRequested`); tweens are evaluated at it.
    now: Option<Instant>,
    fills: Vec<Option<ColorTween>>,
    /// The translation of the scrollables this control sits in, as iced
    /// last passed it to `overlay` (once per event batch, before the
    /// events): layout bounds plus this are window coordinates.
    translation: Vector,
}

/// The box `target` names inside `layout`.
pub(crate) fn target_bounds(layout: Layout<'_>, target: &Target) -> Option<Rectangle> {
    match target {
        Target::Whole => Some(layout.bounds()),
        Target::Path(path) => {
            let mut current = layout.children().next()?;
            for index in path {
                current = current.children().nth(*index)?;
            }
            Some(current.bounds())
        }
    }
}

impl<Message: Clone> Control<'_, Message> {
    fn click(&self, shell: &mut Shell<'_, Message>, bounds: Rectangle) {
        self.click_steps(shell, bounds, 1);
    }

    /// A click that makes `steps` steps where the control publishes step
    /// messages; any other click is published as it is.
    fn click_steps(&self, shell: &mut Shell<'_, Message>, bounds: Rectangle, steps: usize) {
        match &self.on_click {
            // clone: each transition publishes the same message.
            Some(Click::Message(message)) => shell.publish(message.clone()),
            Some(Click::Steps(messages)) => {
                let index = steps.clamp(1, messages.len().max(1)) - 1;
                if let Some(message) = messages.get(index) {
                    // clone: each repeat publishes the message for its step count.
                    shell.publish(message.clone());
                }
            }
            Some(Click::Messages(messages)) => {
                for message in messages {
                    // clone: each transition publishes the same message.
                    shell.publish(message.clone());
                }
            }
            Some(Click::Bounds(before, build)) => {
                for message in before {
                    // clone: each transition publishes the same message.
                    shell.publish(message.clone());
                }
                shell.publish(build(bounds));
            }
            None => {}
        }
    }

    fn update_frame_state(
        &self,
        state: &mut ControlState,
        event: &Event,
        repeat_bounds: Rectangle,
        shell: &mut Shell<'_, Message>,
    ) {
        match event {
            Event::Window(window::Event::RedrawRequested(now)) => {
                state.now = Some(*now);
                if self.retarget(state, *now) {
                    shell.request_redraw();
                }
                if state.pressed
                    && let (Some(repeat), Some(repeat_at)) = (self.repeat, state.repeat_at)
                {
                    if *now >= repeat_at {
                        let since = *state.repeat_since.get_or_insert(*now);
                        let steps = repeat
                            .steps
                            .map_or(1, |curve| curve(now.saturating_duration_since(since)));
                        self.click_steps(shell, repeat_bounds + state.translation, steps);
                        state.repeated = true;
                        state.repeat_at = Some(*now + repeat.interval);
                    }
                    if let Some(next) = state.repeat_at {
                        shell.request_redraw_at(next);
                    }
                }
            }
            // Losing focus ends a press (backstop for a grab elsewhere
            // that took the release). Leaving ends the hover only: X11 keeps delivering a grabbed
            // press's release outside the window.
            Event::Mouse(mouse::Event::CursorLeft) => state.hovered = false,
            Event::Window(window::Event::Unfocused) => {
                state.pressed = false;
                state.repeated = false;
                state.repeat_at = None;
                state.repeat_since = None;
            }
            _ => {}
        }
    }
}

impl<Message> Control<'_, Message> {
    fn hovered(&self, state: &ControlState) -> bool {
        self.interactive && state.hovered
    }

    fn fill_color(&self, state: &ControlState, index: usize) -> Option<Color> {
        let decoration = self.decorations.get(index)?;
        let paint = decoration.fill?;
        let target = paint.color(self.hovered(state));
        let tweened = state
            .fills
            .get(index)
            .and_then(Option::as_ref)
            .zip(state.now)
            .map(|(tween, now)| tween.value(now));
        Some(tweened.unwrap_or(target))
    }

    fn retarget(&self, state: &mut ControlState, now: Instant) -> bool {
        let hovered = self.hovered(state);
        state.fills.resize(self.decorations.len(), None);
        let mut active = false;
        for (decoration, slot) in self.decorations.iter().zip(state.fills.iter_mut()) {
            let Some(paint) = decoration.fill.filter(|_| decoration.tween_ms > 0) else {
                *slot = None;
                continue;
            };
            let target = paint.color(hovered);
            match slot {
                Some(tween) => tween.retarget(target, now, decoration.tween_ms, self.motion),
                None => *slot = Some(ColorTween::new(target)),
            }
            active |= slot.as_ref().is_some_and(|tween| tween.is_active(now));
        }
        active
    }

    fn paint(
        &self,
        renderer: &mut iced::Renderer,
        layout: Layout<'_>,
        decoration: &Decoration,
        fill: Option<Color>,
    ) {
        let Some(bounds) = target_bounds(layout, &decoration.target) else {
            return;
        };
        paint_decoration(renderer, bounds, decoration, fill, self.opacity);
    }
}

impl<Message: Clone> Widget<Message, iced::Theme, iced::Renderer> for Control<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<ControlState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(ControlState::default())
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

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let Some(child) = tree.children.first_mut() else {
            return layout::Node::new(Size::ZERO);
        };
        let node = self.content.as_widget_mut().layout(child, renderer, limits);
        let size = node.size();
        layout::Node::with_children(size, vec![node])
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(index) = self.semantic_fill {
            let state = tree.state.downcast_ref::<ControlState>();
            let color = self.fill_color(state, index).unwrap_or(Color::TRANSPARENT);
            self.semantics.state.color = Some(SemanticColor::from_iced(color));
        }
        operation.custom(None, layout.bounds(), &mut self.semantics);
        operation.traverse(&mut |operation| {
            if let (Some(child), Some(child_layout)) =
                (tree.children.first_mut(), layout.children().next())
            {
                self.content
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
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let repeat_bounds = target_bounds(layout, &self.hit).unwrap_or_else(|| layout.bounds());
        self.update_frame_state(
            tree.state.downcast_mut::<ControlState>(),
            event,
            repeat_bounds,
            shell,
        );
        if let (Some(child), Some(child_layout)) =
            (tree.children.first_mut(), layout.children().next())
        {
            self.content.as_widget_mut().update(
                child,
                event,
                child_layout,
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
        }
        let hit = target_bounds(layout, &self.hit).unwrap_or_else(|| layout.bounds());
        let hover_box = self
            .hover
            .as_ref()
            .and_then(|hover| target_bounds(layout, hover))
            .unwrap_or(hit);
        let state = tree.state.downcast_mut::<ControlState>();
        if !self.interactive {
            state.hovered = false;
            state.pressed = false;
            state.repeated = false;
            state.repeat_at = None;
            state.repeat_since = None;
            return;
        }
        let over = cursor.is_over(hit);
        let hovering = cursor.is_over(hover_box);
        if matches!(event, Event::Mouse(_)) && hovering != state.hovered {
            state.hovered = hovering;
            shell.request_redraw();
        }
        if shell.is_event_captured() {
            return;
        }
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if over && self.on_click.is_some() =>
            {
                state.pressed = true;
                state.repeated = false;
                state.repeat_since = None;
                state.repeat_at = self.repeat.map(|repeat| {
                    let now = state.now.unwrap_or_else(Instant::now);
                    let at = now + repeat.delay;
                    shell.request_redraw_at(at);
                    at
                });
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.pressed => {
                state.pressed = false;
                state.repeat_at = None;
                state.repeat_since = None;
                shell.capture_event();
                // `MouseArea.clicked`: released inside the area it was
                // pressed in.
                if over && !state.repeated {
                    self.click(shell, hit + state.translation);
                }
                state.repeated = false;
            }
            Event::Keyboard(_) => {
                let Some(press) = KeyPress::from_event(event) else {
                    return;
                };
                let translation = state.translation;
                // Alt+mnemonics are the app's: its shortcut
                // table finds the control by `access_key` in the semantic
                // tree of the top overlay scope and sends the control's own
                // activation message, so a control never consumes them.
                if self.focused
                    && let Some(handler) = &self.on_key
                    && let Some(outcome) = handler(press)
                {
                    match outcome {
                        KeyOutcome::Click => self.click(shell, hit + translation),
                        KeyOutcome::Publish(message) => shell.publish(message),
                        KeyOutcome::Swallow => {}
                    }
                    shell.capture_event();
                }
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
        let state = tree.state.downcast_ref::<ControlState>();
        for (index, decoration) in self.decorations.iter().enumerate() {
            self.paint(renderer, layout, decoration, self.fill_color(state, index));
        }
        let text_color = self.ink.map_or(style.text_color, |ink| {
            faded(ink.color(self.hovered(state)), self.opacity)
        });
        if let (Some(child), Some(child_layout)) = (tree.children.first(), layout.children().next())
        {
            self.content.as_widget().draw(
                child,
                renderer,
                theme,
                &renderer::Style { text_color },
                child_layout,
                cursor,
                viewport,
            );
        }
        for ring in &self.rings {
            self.paint(renderer, layout, ring, None);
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
        let inner = match (tree.children.first(), layout.children().next()) {
            (Some(child), Some(child_layout)) => self.content.as_widget().mouse_interaction(
                child,
                child_layout,
                cursor,
                viewport,
                renderer,
            ),
            _ => mouse::Interaction::None,
        };
        if inner != mouse::Interaction::None {
            return inner;
        }
        let hit = target_bounds(layout, &self.hit).unwrap_or_else(|| layout.bounds());
        // The cursor stays the arrow; `Idle` is the arrow while
        // still telling a parent stack that something here is interactive.
        if self.interactive && self.on_click.is_some() && cursor.is_over(hit) {
            mouse::Interaction::Idle
        } else {
            mouse::Interaction::None
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        tree.state.downcast_mut::<ControlState>().translation = translation;
        let child = tree.children.first_mut()?;
        let child_layout = layout.children().next()?;
        self.content
            .as_widget_mut()
            .overlay(child, child_layout, renderer, viewport, translation)
    }
}

impl<'a, Message: Clone + 'a> From<Control<'a, Message>> for Element<'a, Message> {
    fn from(control: Control<'a, Message>) -> Self {
        Self::new(control)
    }
}
