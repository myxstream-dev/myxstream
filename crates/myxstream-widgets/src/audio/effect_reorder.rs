//! Pointer drag handle for an Audio Desk effect row.

use iced::advanced::layout;
use iced::advanced::mouse;
use iced::advanced::overlay;
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Layout, Renderer as _, Shell, Widget};
use iced::{Color, Element, Event, Length, Point, Rectangle, Size, Vector};

use crate::theme::Skin;

#[derive(Clone, Debug, Default)]
struct State {
    origin: Option<Point>,
    last: Option<Point>,
    drag_key: Option<String>,
    from: usize,
    count: usize,
    row_height: f32,
}

/// A child that turns a left-button drag into one final row displacement.
/// The child still owns drawing and semantics; the wrapper owns the pointer
/// while pressed; only the handle takes pointer input.
pub struct EffectReorderHandle<'a, Message> {
    content: Element<'a, Message>,
    drag_key: String,
    from: usize,
    count: usize,
    row_height: f32,
    handle_width: f32,
    marker_width: f32,
    accent: Color,
    on_drop: Box<dyn Fn(String, usize) -> Message + 'a>,
}

impl<Message> std::fmt::Debug for EffectReorderHandle<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EffectReorderHandle")
            .finish_non_exhaustive()
    }
}

impl<'a, Message> EffectReorderHandle<'a, Message> {
    #[must_use]
    pub fn new(
        content: impl Into<Element<'a, Message>>,
        drag_key: impl Into<String>,
        from: usize,
        count: usize,
        row_height: f32,
        skin: &Skin,
        on_drop: impl Fn(String, usize) -> Message + 'a,
    ) -> Self {
        Self {
            content: content.into(),
            drag_key: drag_key.into(),
            from,
            count,
            row_height,
            handle_width: skin.metrics().space(40.0),
            marker_width: skin.controls().edge_strong,
            accent: skin.roles().accent,
            on_drop: Box::new(on_drop),
        }
    }

    fn over_handle(&self, bounds: Rectangle, cursor: mouse::Cursor) -> bool {
        cursor.position().is_some_and(|position| {
            bounds.contains(position)
                && position.x <= bounds.x + self.handle_width
                && position.y <= bounds.y + self.row_height
        })
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the row count and pointer displacement are bounded by the inspector"
    )]
    fn target(from: usize, count: usize, offset: f32, row_height: f32) -> usize {
        let delta = (offset / row_height.max(1.0)).round() as i32;
        let last = i32::try_from(count.saturating_sub(1)).unwrap_or(i32::MAX);
        (i32::try_from(from).unwrap_or(i32::MAX) + delta).clamp(0, last) as usize
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for EffectReorderHandle<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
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
        tree.children.first_mut().map_or_else(
            || layout::Node::new(Size::ZERO),
            |child| self.content.as_widget_mut().layout(child, renderer, limits),
        )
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
        let state = tree.state.downcast_mut::<State>();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if self.over_handle(layout.bounds(), cursor) =>
            {
                let position = cursor.position().unwrap_or(Point::ORIGIN);
                state.origin = Some(position);
                state.last = Some(position);
                state.drag_key = Some(self.drag_key.clone()); // clone: the gesture keeps its press-time identity across a view refresh.
                state.from = self.from;
                state.count = self.count;
                state.row_height = self.row_height;
                shell.capture_event();
                return;
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.origin.is_some() => {
                state.last = cursor.land().position();
                shell.capture_event();
                return;
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.origin.is_some() =>
            {
                let origin = state.origin.take().unwrap_or(Point::ORIGIN);
                let position = state.last.take().unwrap_or(origin);
                let offset = position.y - origin.y;
                let drag_key = state.drag_key.take();
                // Releases within 18 px are ignored.
                if offset.abs() > 18.0
                    && let Some(drag_key) = drag_key
                {
                    let target = Self::target(state.from, state.count, offset, state.row_height);
                    shell.publish((self.on_drop)(drag_key, target));
                }
                shell.capture_event();
                return;
            }
            Event::Window(iced::window::Event::Unfocused) => {
                state.origin = None;
                state.last = None;
                state.drag_key = None;
            }
            _ => {}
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
        let state = tree.state.downcast_ref::<State>();
        let offset = state
            .origin
            .zip(state.last)
            .map_or(0.0, |(origin, last)| last.y - origin.y);
        if let Some(child) = tree.children.first() {
            renderer.with_translation(Vector::new(0.0, offset), |renderer| {
                self.content
                    .as_widget()
                    .draw(child, renderer, theme, style, layout, cursor, viewport);
            });
        }
        if state.origin.is_some() {
            let bounds = layout.bounds();
            let target = Self::target(state.from, state.count, offset, state.row_height);
            let after = target >= state.from;
            let marker_y = if after {
                bounds.y
                    + bounds.height
                        * super::support::count_f32(target.saturating_sub(state.from) + 1)
            } else {
                bounds.y
                    - bounds.height * super::support::count_f32(state.from.saturating_sub(target))
            };
            renderer::Renderer::fill_quad(
                renderer,
                renderer::Quad {
                    bounds: Rectangle::new(
                        Point::new(bounds.x, marker_y - self.marker_width),
                        Size::new(bounds.width, self.marker_width),
                    ),
                    ..renderer::Quad::default()
                },
                self.accent,
            );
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
        if self.over_handle(layout.bounds(), cursor) {
            mouse::Interaction::Grabbing
        } else {
            tree.children
                .first()
                .map_or(mouse::Interaction::None, |child| {
                    self.content
                        .as_widget()
                        .mouse_interaction(child, layout, cursor, viewport, renderer)
                })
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
        self.content.as_widget_mut().overlay(
            tree.children.first_mut()?,
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message: 'a> From<EffectReorderHandle<'a, Message>> for Element<'a, Message> {
    fn from(handle: EffectReorderHandle<'a, Message>) -> Self {
        Element::new(handle)
    }
}
