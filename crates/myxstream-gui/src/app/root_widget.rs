//! The window's outermost widget: a transparent wrapper around the root
//! element.
//!
//! - On the first draw it logs which renderer iced chose at `info`
//!   (wgpu, or the tiny-skia fallback; `ICED_BACKEND` is never
//!   set by the product).
//! - With the `instrument` feature and `MYXSTREAM_INSTRUMENT_DIR` set, it
//!   measures the root child draw into `frame-times.log` and stamps the same
//!   end into the frozen end-only `frames.log`, immediately before iced
//!   presents.

use std::any::Any;
use std::sync::Once;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, operation, tree};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::{Element, Event, Length, Point, Rectangle, Size, Theme, Vector};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::semantics::{Role, Semantics};

/// The renderer is logged once per process.
static BACKEND_LOGGED: Once = Once::new();

type ResizeHandler<Message> = (Size, fn(Size) -> Message);

/// Wraps the root element (see the module docs).
pub struct RootFrame<'a, Message> {
    content: Element<'a, Message>,
    on_pointer_focus: Option<fn(FocusId) -> Message>,
    on_resize: Option<ResizeHandler<Message>>,
    #[cfg(feature = "instrument")]
    frames: Option<std::sync::Arc<crate::instrument::FrameLog>>,
}

impl<Message> std::fmt::Debug for RootFrame<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("RootFrame").finish_non_exhaustive()
    }
}

impl<'a, Message> RootFrame<'a, Message> {
    #[must_use]
    pub fn new(content: impl Into<Element<'a, Message>>) -> Self {
        Self {
            content: content.into(),
            on_pointer_focus: None,
            on_resize: None,
            #[cfg(feature = "instrument")]
            frames: None,
        }
    }

    /// Focuses the semantic control released under the pointer. This keeps
    /// pointer and keyboard focus in the same application-owned model.
    #[must_use]
    pub fn on_pointer_focus(mut self, build: fn(FocusId) -> Message) -> Self {
        self.on_pointer_focus = Some(build);
        self
    }

    /// Synchronises the model with the viewport before iced draws it.
    #[must_use]
    pub fn on_resize(mut self, current: Size, build: fn(Size) -> Message) -> Self {
        self.on_resize = Some((current, build));
        self
    }

    /// Stamps frames into `frames` after each draw.
    #[cfg(feature = "instrument")]
    #[must_use]
    pub fn frames(mut self, frames: Option<std::sync::Arc<crate::instrument::FrameLog>>) -> Self {
        self.frames = frames;
        self
    }
}

/// The renderer name for the log line.
fn backend_name(renderer: &iced::Renderer) -> &'static str {
    match renderer {
        iced::Renderer::Primary(_) => "wgpu",
        iced::Renderer::Secondary(_) => "tiny-skia",
    }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for RootFrame<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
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
        self.content.as_widget_mut().layout(child, renderer, limits)
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(self.content.as_widget())]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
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

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        #[cfg(feature = "instrument")]
        let frame_start = self.frames.as_ref().map(|_| crate::instrument::boot_ns());
        if let Some(child) = tree.children.first() {
            self.content
                .as_widget()
                .draw(child, renderer, theme, style, layout, cursor, viewport);
        }
        #[cfg(feature = "instrument")]
        if let (Some(frames), Some(start_ns)) = (&self.frames, frame_start) {
            frames.finish(start_ns);
        }
        BACKEND_LOGGED.call_once(|| {
            tracing::info!(backend = backend_name(renderer), "renderer selected");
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
        // iced relayouts the old view at the new viewport before sending
        // RedrawRequested. A message here makes iced rebuild the view in
        // this redraw, before drawing or presenting the resized surface.
        if matches!(
            event,
            Event::Window(iced::window::Event::RedrawRequested(_))
        ) && let Some((current, build)) = self.on_resize
            && current != viewport.size()
        {
            shell.publish(build(viewport.size()));
            return;
        }
        if let Some(child) = tree.children.first_mut() {
            let pointer_focus = if matches!(
                event,
                Event::Mouse(iced::mouse::Event::ButtonReleased(
                    iced::mouse::Button::Left
                ))
            ) {
                cursor.position().and_then(|point| {
                    let mut hit = PointerFocus::new(point);
                    self.content
                        .as_widget_mut()
                        .operate(child, layout, renderer, &mut hit);
                    hit.focus
                })
            } else {
                None
            };
            if let (Some(build), Some((id, role))) = (self.on_pointer_focus, &pointer_focus)
                && !matches!(role, Role::Tab | Role::TabList)
            {
                // Ordinary controls receive pointer focus before activation,
                // so an action that opens a dialogue or panel may deliberately
                // move focus into it afterwards.
                // clone: the hit remains available for the post-activation tab branch.
                shell.publish(build(id.clone()));
            }
            self.content.as_widget_mut().update(
                child, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
            if let (Some(build), Some((id, role))) = (self.on_pointer_focus, pointer_focus)
                && matches!(role, Role::Tab | Role::TabList)
            {
                // A tab activation schedules focus for its new panel. Publish
                // the pointer focus afterwards so that deferred request is
                // invalidated and the next Tab enters the panel from its tab.
                shell.publish(build(id));
            }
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

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, iced::Renderer>> {
        let child = tree.children.first_mut()?;
        self.content
            .as_widget_mut()
            .overlay(child, layout, renderer, viewport, translation)
    }
}

/// Finds the smallest enabled, visible semantic focus target under a point.
/// Smallest wins because semantic containers are visited alongside their
/// controls and the concrete control is the useful click target. Inside a
/// scroll view a control is where it is drawn: its laid-out bounds moved by
/// the view's offset, and only within the view (as `SemanticsOp` places it).
struct PointerFocus {
    point: Point,
    focus: Option<(FocusId, Role)>,
    area: f32,
    /// The scroll offset of the views around the current traversal.
    translation: Vector,
    /// The visible part of the views around the current traversal.
    clip: Option<Rectangle>,
    /// A scroll view's offset and visible box, applied to its children.
    pending_scroll: Option<(Vector, Rectangle)>,
}

impl PointerFocus {
    fn new(point: Point) -> Self {
        Self {
            point,
            focus: None,
            area: f32::INFINITY,
            translation: Vector::ZERO,
            clip: None,
            pending_scroll: None,
        }
    }
}

impl Operation for PointerFocus {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        let saved = (self.translation, self.clip);
        if let Some((scroll, viewport)) = self.pending_scroll.take() {
            self.translation -= scroll;
            self.clip = Some(self.clip.map_or(viewport, |clip| {
                clip.intersection(&viewport).unwrap_or_default()
            }));
        }
        operate(self);
        (self.translation, self.clip) = saved;
    }

    fn scrollable(
        &mut self,
        _id: Option<&iced::advanced::widget::Id>,
        bounds: Rectangle,
        _content_bounds: Rectangle,
        translation: Vector,
        _state: &mut dyn operation::Scrollable,
    ) {
        self.pending_scroll = Some((translation, bounds + self.translation));
    }

    fn custom(
        &mut self,
        _id: Option<&iced::advanced::widget::Id>,
        bounds: Rectangle,
        state: &mut dyn Any,
    ) {
        let Some(semantics) = state.downcast_ref::<Semantics>() else {
            return;
        };
        let bounds = bounds + self.translation;
        if !semantics.actions.focus
            || !semantics.state.enabled
            || !semantics.state.visible
            || !bounds.contains(self.point)
            || self.clip.is_some_and(|clip| !clip.contains(self.point))
        {
            return;
        }
        let area = bounds.width * bounds.height;
        if area <= self.area
            // clone: the operation owns the id after this borrowed semantic visit ends.
            && let Some(id) = semantics.focus.clone()
        {
            self.focus = Some((id, semantics.role));
            self.area = area;
        }
    }

    fn focusable(
        &mut self,
        _id: Option<&iced::advanced::widget::Id>,
        _bounds: Rectangle,
        _state: &mut dyn operation::Focusable,
    ) {
    }
}

impl<'a, Message: 'a> From<RootFrame<'a, Message>> for Element<'a, Message> {
    fn from(frame: RootFrame<'a, Message>) -> Self {
        Self::new(frame)
    }
}
