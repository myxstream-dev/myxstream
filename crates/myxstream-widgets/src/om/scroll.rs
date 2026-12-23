//! `OmScrollView` wraps an iced
//! `scrollable` with the shell's scroll contract.

use std::time::Duration;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::operation::scrollable::{AbsoluteOffset, Scrollable as ScrollState};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Renderer as _, Shell, mouse};
use iced::time::Instant;
use iced::widget::container;
use iced::widget::scrollable as scroll_widget;
use iced::widget::scrollable::{self, Direction, Rail, Scrollbar, Scroller, Status};
use iced::{Background, Border, Element, Event, Length, Padding, Point, Rectangle, Size, Vector};

use super::control::faded;
use super::slider::DRAG_THRESHOLD;
use crate::semantics::{Role, Semantics};
use crate::style::{RingTarget, ScrollBarStyle};
use crate::theme::Skin;

/// The app-side fade clock of one scroll view's bars.
///
/// The bar is transparent at rest and shown at its active opacity (0.75
/// under the product skin) while the view moves or the bar is hovered or
/// dragged; when that ends it waits the skin's pause (450 ms), then fades
/// over the skin's fade (200 ms, zero under reduced motion). The view publishes [`ScrollActivity`]; the
/// widget records it here and schedules redraws while the fade is active.
/// The timings come from [`Skin::motion`], the active opacity from the
/// skin's scroll-bar style.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollBarFade {
    held: bool,
    /// When the bar last stopped being active.
    released_at: Option<Instant>,
}

/// What the scroll view reports to its fade clock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScrollActivity {
    /// The view moved (wheel, drag-to-pan, thumb).
    Scrolled,
    /// The pointer entered (`true`) or left a scroll bar.
    BarHovered(bool),
}

impl ScrollBarFade {
    pub fn record(&mut self, activity: ScrollActivity, at: Instant) {
        match activity {
            ScrollActivity::Scrolled => {
                if !self.held {
                    self.released_at = Some(at);
                }
            }
            ScrollActivity::BarHovered(hovered) => {
                if self.held && !hovered {
                    self.released_at = Some(at);
                }
                self.held = hovered;
            }
        }
    }

    /// The bar's opacity at `at` under `skin`.
    #[must_use]
    pub fn opacity(&self, at: Instant, skin: &Skin) -> f32 {
        let active = skin.style().scroll_bar(skin).active_opacity;
        if self.held {
            return active;
        }
        let Some(released) = self.released_at else {
            return 0.0;
        };
        let (pause, fade) = fade_timing(skin);
        let elapsed = at.saturating_duration_since(released);
        if elapsed < pause {
            return active;
        }
        let into = elapsed.saturating_sub(pause);
        if into >= fade {
            0.0
        } else {
            active * (1.0 - into.as_secs_f32() / fade.as_secs_f32())
        }
    }

    /// Whether the opacity is still changing under `skin` (the app keeps a
    /// frame subscription only then).
    #[must_use]
    pub fn is_animating(&self, at: Instant, skin: &Skin) -> bool {
        let (pause, fade) = fade_timing(skin);
        !self.held
            && self
                .released_at
                .is_some_and(|released| at.saturating_duration_since(released) < pause + fade)
    }

    fn next_redraw(&self, at: Instant, skin: &Skin) -> Option<Instant> {
        if self.held {
            return None;
        }
        let released = self.released_at?;
        let (pause, fade) = fade_timing(skin);
        let fade_start = released + pause;
        let end = fade_start + fade;
        if at < fade_start {
            Some(fade_start)
        } else if at < end {
            Some((at + Duration::from_nanos(16_666_667)).min(end))
        } else {
            None
        }
    }
}

/// The pause before an inactive bar fades, and the fade (zero under reduced
/// motion; the pause is a dwell, not an animation).
fn fade_timing(skin: &Skin) -> (Duration, Duration) {
    let motion = skin.motion();
    (
        Duration::from_millis(motion.scroll_fade_pause_ms),
        Duration::from_millis(motion.duration(motion.scroll_fade_ms)),
    )
}

/// A scrolling region: wheel and thumb scrolling are iced's; the bar is
/// transparent at rest and shown at the app's [`ScrollBarFade`] opacity, or
/// always with `persistent_bars`; it is laid over the content (no reflow);
/// drag-to-pan works only when the content overflows.
pub struct OmScrollView<'a, Message> {
    content: Element<'a, Message>,
    skin: &'a Skin,
    pan_both: bool,
    allow_drag_pan: bool,
    persistent_bars: bool,
    bar_opacity: Option<f32>,
    width: Length,
    height: Length,
    id: Option<iced::widget::Id>,
    object_name: Option<String>,
    on_activity: Option<Box<dyn Fn(ScrollActivity) -> Message + 'a>>,
    on_scroll: Option<Box<dyn Fn(scrollable::Viewport) -> Message + 'a>>,
    overlay_bar: Option<f32>,
}

impl<Message> std::fmt::Debug for OmScrollView<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmScrollView")
            .field("pan_both", &self.pan_both)
            .field("persistent_bars", &self.persistent_bars)
            .field("bar_opacity", &self.bar_opacity)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmScrollView<'a, Message> {
    /// Width reserved at the trailing edge so content never sits beneath the
    /// vertical bar. The value comes from the same style used to construct
    /// and paint the bar.
    #[must_use]
    pub fn gutter(skin: &Skin) -> f32 {
        let look = skin.style().scroll_bar(skin);
        look.thumb_width + look.padding * 2.0
    }

    #[must_use]
    pub fn new(content: impl Into<Element<'a, Message>>, skin: &'a Skin) -> Self {
        Self {
            content: content.into(),
            skin,
            pan_both: false,
            allow_drag_pan: true,
            persistent_bars: false,
            bar_opacity: None,
            width: Length::Fill,
            height: Length::Fill,
            id: None,
            object_name: None,
            on_activity: None,
            on_scroll: None,
            overlay_bar: None,
        }
    }

    /// A canvas that pans both ways rather than a panel that scrolls.
    #[must_use]
    pub fn pan_both(mut self, pan_both: bool) -> Self {
        self.pan_both = pan_both;
        self
    }

    #[must_use]
    pub fn allow_drag_pan(mut self, allow: bool) -> Self {
        self.allow_drag_pan = allow;
        self
    }

    /// Keep an overflow thumb visible at rest.
    #[must_use]
    pub fn persistent_bars(mut self, persistent: bool) -> Self {
        self.persistent_bars = persistent;
        self
    }

    /// Paint and drag a narrow bar over the content without reserving a
    /// layout gutter. Used only by the control editor settings scrollers.
    #[must_use]
    pub fn overlay_bar(mut self, width: f32) -> Self {
        self.overlay_bar = Some(width);
        self
    }

    /// A fixed bar opacity for fidelity specimens and composed controls.
    /// Ordinary views leave this unset and use the shared activity fade.
    #[must_use]
    pub fn bar_opacity(mut self, opacity: f32) -> Self {
        self.bar_opacity = Some(opacity);
        self
    }

    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    #[must_use]
    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.height = height.into();
        self
    }

    /// The iced scrollable id (for the app's `scroll_to` tasks).
    #[must_use]
    pub fn id(mut self, id: impl Into<iced::widget::Id>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Give a focus-containing scroll view the same stable widget and
    /// semantic identifier, so the application can reveal its descendants.
    #[must_use]
    pub fn focus_reveal_id(mut self, id: &'static str) -> Self {
        self.id = Some(iced::widget::Id::new(id));
        self.object_name = Some(id.to_owned());
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }

    #[must_use]
    pub fn on_activity(mut self, build: impl Fn(ScrollActivity) -> Message + 'a) -> Self {
        self.on_activity = Some(Box::new(build));
        self
    }

    #[must_use]
    pub fn on_scroll(mut self, build: impl Fn(scrollable::Viewport) -> Message + 'a) -> Self {
        self.on_scroll = Some(Box::new(build));
        self
    }
}

/// Finds the view's own scrollable (the direct child), reads its overflow
/// and optionally scrolls it.
struct Pan {
    by: Option<AbsoluteOffset>,
    snapshot: Option<ScrollSnapshot>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ScrollSnapshot {
    bounds: Rectangle,
    content_bounds: Rectangle,
    translation: Vector,
}

impl Operation for Pan {
    fn traverse(&mut self, _operate: &mut dyn FnMut(&mut dyn Operation)) {}

    fn scrollable(
        &mut self,
        _id: Option<&iced::widget::Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        state: &mut dyn ScrollState,
    ) {
        if self.snapshot.is_some() {
            return;
        }
        // A ScrollView reports an unresolved size as overflowing;
        // iced always resolves it.
        self.snapshot = Some(ScrollSnapshot {
            bounds,
            content_bounds,
            translation,
        });
        if let Some(by) = self.by {
            state.scroll_by(by, bounds, content_bounds);
        }
    }
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "the host preserves four independent public scrolling policies"
)]
struct ScrollHost<'a, Message> {
    scrollable: Element<'a, Message>,
    semantics: Semantics,
    /// The bar's extent across the content edge: its hover zone.
    bar_extent: f32,
    overlay_bar: bool,
    pan_both: bool,
    allow_drag_pan: bool,
    persistent_bars: bool,
    fixed_opacity: Option<f32>,
    look: ScrollBarStyle,
    skin: Skin,
    on_activity: Option<Box<dyn Fn(ScrollActivity) -> Message + 'a>>,
}

#[derive(Debug, Default)]
struct HostState {
    pressed: Option<Point>,
    panning: Option<Point>,
    /// The content captured a pressed move (its own drag is active): the
    /// gesture is the child's until release.
    child_owns: bool,
    bar_hovered: bool,
    bar_pressed: bool,
    bar_last: Option<Point>,
    fade: ScrollBarFade,
    now: Option<Instant>,
    snapshot: Option<ScrollSnapshot>,
}

impl<Message> ScrollHost<'_, Message> {
    fn overflow(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        by: Option<AbsoluteOffset>,
    ) -> Option<ScrollSnapshot> {
        let mut pan = Pan { by, snapshot: None };
        if let Some(child) = tree.children.first_mut() {
            self.scrollable
                .as_widget_mut()
                .operate(child, layout, renderer, &mut pan);
        }
        pan.snapshot
    }

    fn activity(
        &self,
        state: &mut HostState,
        shell: &mut Shell<'_, Message>,
        activity: ScrollActivity,
        at: Instant,
    ) {
        if !self.persistent_bars && self.fixed_opacity.is_none() {
            state.fade.record(activity, at);
            state.now = Some(at);
            shell.request_redraw();
        }
        if let Some(build) = &self.on_activity {
            shell.publish(build(activity));
        }
    }

    fn note_snapshot(
        &self,
        tree: &mut Tree,
        snapshot: Option<ScrollSnapshot>,
        shell: &mut Shell<'_, Message>,
        at: Instant,
    ) {
        let state = tree.state.downcast_mut::<HostState>();
        let moved = state
            .snapshot
            .zip(snapshot)
            .is_some_and(|(before, after)| before.translation != after.translation);
        state.snapshot = snapshot;
        if moved {
            self.activity(state, shell, ScrollActivity::Scrolled, at);
        }
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for ScrollHost<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<HostState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(HostState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.scrollable)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.scrollable));
    }

    fn size(&self) -> Size<Length> {
        self.scrollable.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let node = match tree.children.first_mut() {
            Some(child) => self
                .scrollable
                .as_widget_mut()
                .layout(child, renderer, limits),
            None => layout::Node::new(Size::ZERO),
        };
        let snapshot = self.overflow(tree, Layout::new(&node), renderer, None);
        tree.state.downcast_mut::<HostState>().snapshot = snapshot;
        node
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let before = tree.state.downcast_ref::<HostState>().snapshot;
        // The node box is the scrollable's viewport, so the semantics
        // operation marks it clipping (`semantics.rs`, lead addition).
        operation.custom(None, layout.bounds(), &mut self.semantics);
        operation.traverse(&mut |operation| {
            if let Some(child) = tree.children.first_mut() {
                self.scrollable
                    .as_widget_mut()
                    .operate(child, layout, renderer, operation);
            }
        });
        let snapshot = self.overflow(tree, layout, renderer, None);
        let state = tree.state.downcast_mut::<HostState>();
        let moved = before
            .zip(snapshot)
            .is_some_and(|(before, after)| before.translation != after.translation);
        state.snapshot = snapshot;
        if moved && !self.persistent_bars && self.fixed_opacity.is_none() {
            let at = Instant::now();
            state.fade.record(ScrollActivity::Scrolled, at);
            state.now = Some(at);
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the host arbitrates one pointer gesture and the activity fade around its child"
    )]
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
        let at = match event {
            Event::Window(iced::window::Event::RedrawRequested(at)) => *at,
            _ => Instant::now(),
        };
        let bounds = layout.bounds();
        let snapshot = self.overflow(tree, layout, renderer, None);
        self.note_snapshot(tree, snapshot, shell, at);
        let (overflow_x, overflow_y) = snapshot.map_or((false, false), |snapshot| {
            (
                snapshot.content_bounds.width > snapshot.bounds.width,
                snapshot.content_bounds.height > snapshot.bounds.height,
            )
        });
        let pan_x = self.pan_both && overflow_x;
        let pannable = self.allow_drag_pan && (overflow_y || pan_x);
        // An editor overlay bar wakes from anywhere inside its scroll area,
        // while only its narrow strip can arm the custom thumb drag. Normal
        // scroll views leave bar interaction entirely to iced.
        let rail = self.bar_extent;
        let over_bar = cursor.position_over(bounds).is_some_and(|position| {
            (overflow_y && position.x >= bounds.x + bounds.width - rail)
                || (pan_x && position.y >= bounds.y + bounds.height - rail)
        });
        let over_hover_area = if self.overlay_bar {
            cursor.position_over(bounds).is_some() && (overflow_y || pan_x)
        } else {
            over_bar
        };
        let state = tree.state.downcast_mut::<HostState>();
        if matches!(event, Event::Mouse(_)) && over_hover_area != state.bar_hovered {
            state.bar_hovered = over_hover_area;
            if !state.bar_pressed {
                self.activity(
                    state,
                    shell,
                    ScrollActivity::BarHovered(over_hover_area),
                    at,
                );
            }
        }
        let state = tree.state.downcast_mut::<HostState>();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                state.child_owns = false;
                state.bar_pressed = over_bar;
                state.bar_last = (self.overlay_bar && state.bar_pressed)
                    .then(|| cursor.position())
                    .flatten();
                if state.bar_pressed {
                    self.activity(state, shell, ScrollActivity::BarHovered(true), at);
                }
                state.pressed = cursor
                    .position_over(bounds)
                    .filter(|_| pannable && !state.bar_pressed);
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if self.overlay_bar
                    && state.bar_pressed
                    && let (Some(last), Some(position), Some(snapshot)) =
                        (state.bar_last, cursor.position(), snapshot)
                {
                    state.bar_last = Some(position);
                    let by = AbsoluteOffset {
                        x: 0.0,
                        y: (position.y - last.y) * snapshot.content_bounds.height
                            / snapshot.bounds.height.max(1.0),
                    };
                    let _ = self.overflow(tree, layout, renderer, Some(by));
                    let snapshot = self.overflow(tree, layout, renderer, None);
                    self.note_snapshot(tree, snapshot, shell, at);
                    shell.capture_event();
                    shell.request_redraw();
                    return;
                }
                if let (Some(origin), Some(position)) = (state.pressed, cursor.position()) {
                    if let Some(last) = state.panning {
                        let delta = position - last;
                        state.panning = Some(position);
                        let by = AbsoluteOffset {
                            x: if pan_x { -delta.x } else { 0.0 },
                            y: if overflow_y { -delta.y } else { 0.0 },
                        };
                        let _ = self.overflow(tree, layout, renderer, Some(by));
                        let snapshot = self.overflow(tree, layout, renderer, None);
                        self.note_snapshot(tree, snapshot, shell, at);
                        shell.capture_event();
                        shell.request_redraw();
                        return;
                    }
                    if !state.child_owns {
                        // The content sees a pressed move first: a child
                        // whose own drag is active captures it and keeps the
                        // gesture (an action row's `DragHandler`, with its
                        // grab guard).
                        if let Some(child) = tree.children.first_mut() {
                            self.scrollable.as_widget_mut().update(
                                child, event, layout, cursor, renderer, clipboard, shell, viewport,
                            );
                        }
                        let state = tree.state.downcast_mut::<HostState>();
                        if shell.is_event_captured() {
                            state.child_owns = true;
                            return;
                        }
                        // The drag starts where the threshold is crossed, so
                        // the content does not jump by the threshold.
                        let crossed = (overflow_y
                            && (position.y - origin.y).abs() > DRAG_THRESHOLD)
                            || (pan_x && (position.x - origin.x).abs() > DRAG_THRESHOLD);
                        if crossed {
                            state.panning = Some(position);
                            // The flick steals the grab from the child: the
                            // content sees a release with no cursor, so
                            // whatever it pressed resets without a click. Anything it publishes for the cancel
                            // is dropped.
                            if let Some(child) = tree.children.first_mut() {
                                let cancel =
                                    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
                                let _dropped =
                                    super::field::intercept::<Message, Message>(shell, |inner| {
                                        self.scrollable.as_widget_mut().update(
                                            child,
                                            &cancel,
                                            layout,
                                            mouse::Cursor::Unavailable,
                                            renderer,
                                            clipboard,
                                            inner,
                                            viewport,
                                        );
                                    });
                            }
                            shell.capture_event();
                        }
                        // The move has been delivered either way.
                        return;
                    }
                }
            }
            // A release that went to another window (a portal mapped under
            // the pointer) never arrives: losing focus disarms the gesture,
            // or a buttonless move would pan.
            Event::Window(iced::window::Event::Unfocused) => {
                state.pressed = None;
                state.panning = None;
                state.child_owns = false;
                let bar_was_held = state.bar_pressed || state.bar_hovered;
                state.bar_pressed = false;
                state.bar_last = None;
                state.bar_hovered = false;
                if bar_was_held {
                    self.activity(state, shell, ScrollActivity::BarHovered(false), at);
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let was_panning = state.panning.take().is_some();
                state.pressed = None;
                state.child_owns = false;
                let bar_was_pressed = state.bar_pressed;
                state.bar_pressed = false;
                state.bar_last = None;
                if bar_was_pressed {
                    self.activity(
                        state,
                        shell,
                        ScrollActivity::BarHovered(state.bar_hovered),
                        at,
                    );
                }
                if was_panning {
                    // The flick took the grab: nothing beneath sees a click.
                    shell.capture_event();
                    return;
                }
            }
            _ => {}
        }
        if let Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            let state = tree.state.downcast_mut::<HostState>();
            state.now = Some(*now);
            if let Some(next) = state.fade.next_redraw(*now, &self.skin) {
                shell.request_redraw_at(next);
            }
        }
        if let Some(child) = tree.children.first_mut() {
            self.scrollable.as_widget_mut().update(
                child, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }
        let snapshot = self.overflow(tree, layout, renderer, None);
        self.note_snapshot(tree, snapshot, shell, at);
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
            self.scrollable
                .as_widget()
                .draw(child, renderer, theme, style, layout, cursor, viewport);
        }
        let state = tree.state.downcast_ref::<HostState>();
        let opacity = if self.persistent_bars {
            self.look.active_opacity
        } else if let Some(opacity) = self.fixed_opacity {
            opacity
        } else {
            state
                .fade
                .opacity(state.now.unwrap_or_else(Instant::now), &self.skin)
        };
        if opacity > f32::EPSILON
            && let Some(mut snapshot) = state.snapshot
        {
            // A snapshot captured during layout has local bounds because
            // the parent positions the node afterwards. Its extents and
            // translation are final; painting uses this draw's window
            // position.
            snapshot.bounds = layout.bounds();
            draw_bars(
                renderer,
                snapshot,
                self.pan_both,
                self.look,
                opacity,
                state.bar_pressed,
                viewport,
            );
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
                self.scrollable
                    .as_widget()
                    .mouse_interaction(child, layout, cursor, viewport, renderer)
            })
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        let child = tree.children.first_mut()?;
        self.scrollable
            .as_widget_mut()
            .overlay(child, layout, renderer, viewport, translation)
    }
}

fn draw_bars(
    renderer: &mut iced::Renderer,
    snapshot: ScrollSnapshot,
    pan_both: bool,
    look: ScrollBarStyle,
    opacity: f32,
    dragged: bool,
    viewport: &Rectangle,
) {
    let bounds = snapshot.bounds;
    let content = snapshot.content_bounds;
    let vertical = content.height > bounds.height;
    let horizontal = pan_both && content.width > bounds.width;
    let bar_width = look.thumb_width + look.padding * 2.0;
    let total_extent = bar_width.max(look.thumb_width) + 2.0 * look.padding;
    let horizontal_height = if horizontal {
        bar_width.max(look.thumb_width) + look.padding
    } else {
        0.0
    };
    let vertical_width = if vertical { total_extent } else { 0.0 };
    let thumb = faded(
        if dragged {
            look.thumb_dragged
        } else {
            look.thumb
        },
        opacity,
    );
    let draw = |renderer: &mut iced::Renderer, rail: Rectangle, scroller: Rectangle| {
        if let Some(color) = look.rail {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: rail,
                    border: Border {
                        radius: look.radius,
                        ..Border::default()
                    },
                    ..renderer::Quad::default()
                },
                faded(color, opacity),
            );
        }
        renderer.fill_quad(
            renderer::Quad {
                bounds: scroller,
                border: Border {
                    radius: look.radius,
                    ..Border::default()
                },
                ..renderer::Quad::default()
            },
            thumb,
        );
    };
    let Some(clip) = bounds.intersection(viewport) else {
        return;
    };
    renderer.with_layer(clip, |renderer| {
        if vertical {
            let rail = Rectangle {
                x: bounds.x + bounds.width - total_extent / 2.0 - bar_width / 2.0,
                y: bounds.y,
                width: bar_width,
                height: (bounds.height - horizontal_height).max(0.0),
            };
            let ratio = bounds.height / content.height;
            let height = (rail.height * ratio).max(2.0);
            let offset = snapshot.translation.y * ratio * rail.height / bounds.height;
            let scroller = Rectangle {
                x: bounds.x + bounds.width - total_extent / 2.0 - look.thumb_width / 2.0,
                y: rail.y + offset,
                width: look.thumb_width,
                height,
            };
            draw(renderer, rail, scroller);
        }
        if horizontal {
            let rail = Rectangle {
                x: bounds.x,
                y: bounds.y + bounds.height - total_extent / 2.0 - bar_width / 2.0,
                width: (bounds.width - vertical_width).max(0.0),
                height: bar_width,
            };
            let ratio = bounds.width / content.width;
            let width = (rail.width * ratio).max(2.0);
            let offset = snapshot.translation.x * ratio * rail.width / bounds.width;
            let scroller = Rectangle {
                x: rail.x + offset,
                y: bounds.y + bounds.height - total_extent / 2.0 - look.thumb_width / 2.0,
                width,
                height: look.thumb_width,
            };
            draw(renderer, rail, scroller);
        }
    });
}

impl<'a, Message: Clone + 'a> From<OmScrollView<'a, Message>> for Element<'a, Message> {
    fn from(view: OmScrollView<'a, Message>) -> Self {
        let mut look = view.skin.style().scroll_bar(view.skin);
        let bar_extent = view
            .overlay_bar
            .unwrap_or_else(|| OmScrollView::<Message>::gutter(view.skin));
        if let Some(width) = view.overlay_bar {
            look.thumb_width = width;
            look.padding = 0.0;
        }
        let bar = if view.overlay_bar.is_some() {
            Scrollbar::new().width(0.0).margin(0.0).scroller_width(0.0)
        } else {
            Scrollbar::new()
                .width(bar_extent)
                .margin(look.padding)
                .scroller_width(look.thumb_width)
        };
        let direction = if view.pan_both {
            Direction::Both {
                vertical: bar,
                horizontal: bar,
            }
        } else {
            Direction::Vertical(bar)
        };
        // The built-in scrollbars keep their input geometry, while the host
        // paints the state-owned activity fade over them.
        let style = move |_: &iced::Theme, _status: Status| {
            let rail = Rail {
                background: look.rail.map(|rail| Background::Color(faded(rail, 0.0))),
                border: Border {
                    radius: look.radius,
                    ..Border::default()
                },
                scroller: Scroller {
                    background: Background::Color(faded(look.thumb, 0.0)),
                    border: Border {
                        radius: look.radius,
                        ..Border::default()
                    },
                },
            };
            scrollable::Style {
                container: iced::widget::container::Style::default(),
                vertical_rail: rail,
                horizontal_rail: rail,
                gap: None,
                auto_scroll: scrollable::AutoScroll {
                    background: Background::Color(iced::Color::TRANSPARENT),
                    border: Border::default(),
                    shadow: iced::Shadow::default(),
                    icon: iced::Color::TRANSPARENT,
                },
            }
        };
        let overlay_bar = view.overlay_bar.is_some();
        let content: Element<'a, Message> = if overlay_bar {
            let padding = crate::fields::editor_layout(view.skin).editor_panel_padding;
            let top = view
                .skin
                .style()
                .focus_ring(view.skin, RingTarget::Control)
                .outset;
            container(view.content)
                .padding(
                    Padding::default()
                        .top(top)
                        .right(padding)
                        .bottom(padding)
                        .left(padding),
                )
                .width(Length::Fill)
                .into()
        } else {
            view.content
        };
        let on_activity = view.on_activity;
        let mut inner = scroll_widget::Scrollable::new(content)
            .direction(direction)
            .width(view.width)
            .height(view.height)
            .style(style);
        if let Some(id) = view.id {
            inner = inner.id(id);
        }
        if let Some(build) = view.on_scroll {
            inner = inner.on_scroll(build);
        }
        let mut semantics = Semantics::new("OmScrollView", Role::ScrollView);
        semantics.object_name = view.object_name;
        Element::new(ScrollHost {
            scrollable: inner.into(),
            semantics,
            bar_extent,
            overlay_bar,
            pan_both: view.pan_both,
            allow_drag_pan: view.allow_drag_pan,
            persistent_bars: view.persistent_bars,
            fixed_opacity: view.bar_opacity,
            look,
            // clone: the widget owns its skin while the view's borrow ends.
            skin: view.skin.clone(),
            on_activity,
        })
    }
}

#[cfg(test)]
mod tests;
