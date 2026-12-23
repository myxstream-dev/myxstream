//! Scrollable menu rows, focus following and input dispatch.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::time::Instant;
use iced::{Element, Event, Length, Point, Rectangle, Size, Vector};

use super::{KeyPress, ROW_PADDING, Semantics};

/// The `ListView`: rows between 6 px margins, clipped, scrolled by the wheel
/// and kept on the current row (`positionViewAtIndex(…, Contain)`).
pub(super) struct MenuList<'a, Message> {
    pub(super) rows: Vec<Element<'a, Message>>,
    pub(super) heights: Vec<f32>,
    pub(super) release_messages: Vec<Vec<Message>>,
    pub(super) current: Option<usize>,
    pub(super) semantics: Semantics,
    pub(super) keys: KeyHandler<'a, Message>,
}

/// Turns a key press into messages and whether the key was accepted.
pub(super) type KeyHandler<'a, Message> =
    Box<dyn Fn(KeyPress<'_>, Instant) -> (Vec<Message>, bool) + 'a>;

#[derive(Debug, Default)]
struct ListState {
    offset: f32,
    /// The current row the offset last followed, once it has followed one.
    followed: Option<usize>,
    has_followed: bool,
    /// The enabled row that owned the current primary-button press.
    pressed_row: Option<usize>,
}

impl<Message> MenuList<'_, Message> {
    fn content_height(&self) -> f32 {
        ROW_PADDING * 2.0 + self.heights.iter().sum::<f32>()
    }

    fn row_top(&self, index: usize) -> f32 {
        ROW_PADDING + self.heights.iter().take(index).sum::<f32>()
    }
}

impl<Message: Clone> Widget<Message, iced::Theme, iced::Renderer> for MenuList<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<ListState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(ListState::default())
    }

    fn children(&self) -> Vec<Tree> {
        self.rows.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&self.rows);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = limits.max();
        let viewport = size.height;
        let maximum = (self.content_height() - viewport).max(0.0);
        let current = self.current;
        let top = current.map(|index| self.row_top(index));
        let height = current
            .and_then(|index| self.heights.get(index))
            .copied()
            .unwrap_or_default();
        let state = tree.state.downcast_mut::<ListState>();
        if !state.has_followed || state.followed != current {
            state.followed = current;
            state.has_followed = true;
            if let Some(top) = top {
                // Contain: scroll the least that shows the whole row.
                if top < state.offset {
                    state.offset = top;
                } else if top + height > state.offset + viewport {
                    state.offset = top + height - viewport;
                }
            }
        }
        state.offset = state.offset.clamp(0.0, maximum);
        let offset = state.offset;
        let mut y = ROW_PADDING - offset;
        let children = self
            .rows
            .iter_mut()
            .zip(tree.children.iter_mut())
            .zip(&self.heights)
            .map(|((row, child), height)| {
                let row_size = Size::new(size.width, *height);
                let node = row
                    .as_widget_mut()
                    .layout(child, renderer, &layout::Limits::new(row_size, row_size))
                    .move_to(Point::new(0.0, y));
                y += height;
                node
            })
            .collect();
        layout::Node::with_children(size, children)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.custom(None, layout.bounds(), &mut self.semantics);
        operation.traverse(&mut |operation| {
            for ((row, child), row_layout) in self
                .rows
                .iter_mut()
                .zip(tree.children.iter_mut())
                .zip(layout.children())
            {
                row.as_widget_mut()
                    .operate(child, row_layout, renderer, operation);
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
        let bounds = layout.bounds();
        // The list holds active focus while the menu is open.
        if let Some(press) = KeyPress::from_event(event) {
            let (messages, accepted) = (self.keys)(press, Instant::now());
            for message in messages {
                shell.publish(message);
            }
            if accepted {
                shell.capture_event();
            }
            return;
        }
        if matches!(
            event,
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
        ) {
            let pressed = if cursor.is_over(bounds) {
                self.release_messages
                    .iter()
                    .zip(layout.children())
                    .enumerate()
                    .find_map(|(index, (messages, row))| {
                        (!messages.is_empty() && cursor.is_over(row.bounds())).then_some(index)
                    })
            } else {
                None
            };
            tree.state.downcast_mut::<ListState>().pressed_row = pressed;
        }
        if matches!(
            event,
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
        ) {
            let pressed = tree.state.downcast_mut::<ListState>().pressed_row.take();
            let released = if cursor.is_over(bounds) {
                self.release_messages
                    .iter()
                    .zip(layout.children())
                    .position(|(messages, row)| {
                        !messages.is_empty() && cursor.is_over(row.bounds())
                    })
            } else {
                None
            };
            if let Some(index) = pressed.filter(|pressed| Some(*pressed) == released) {
                let Some(messages) = self.release_messages.get(index) else {
                    return;
                };
                for message in messages {
                    // clone: the shell owns each release message while the menu retains its row actions.
                    shell.publish(message.clone());
                }
                shell.capture_event();
                return;
            }
        }
        let row_cursor = if cursor.is_over(bounds) {
            cursor
        } else {
            mouse::Cursor::Unavailable
        };
        for ((row, child), row_layout) in self
            .rows
            .iter_mut()
            .zip(tree.children.iter_mut())
            .zip(layout.children())
        {
            row.as_widget_mut().update(
                child, event, row_layout, row_cursor, renderer, clipboard, shell, viewport,
            );
        }
        if let Event::Mouse(mouse::Event::WheelScrolled { delta }) = event
            && cursor.is_over(bounds)
        {
            let dy = match delta {
                mouse::ScrollDelta::Lines { y, .. } => y * 60.0,
                mouse::ScrollDelta::Pixels { y, .. } => *y,
            };
            let maximum = (self.content_height() - bounds.height).max(0.0);
            let state = tree.state.downcast_mut::<ListState>();
            let next = (state.offset - dy).clamp(0.0, maximum);
            if (next - state.offset).abs() > f32::EPSILON {
                state.offset = next;
                shell.invalidate_layout();
                shell.request_redraw();
            }
            shell.capture_event();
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
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let cursor = if cursor.is_over(bounds) {
            cursor
        } else {
            mouse::Cursor::Unavailable
        };
        renderer::Renderer::with_layer(renderer, bounds, |renderer| {
            for ((row, child), row_layout) in
                self.rows.iter().zip(&tree.children).zip(layout.children())
            {
                if row_layout.bounds().intersects(&bounds) {
                    row.as_widget()
                        .draw(child, renderer, theme, style, row_layout, cursor, &bounds);
                }
            }
        });
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let cursor = if cursor.is_over(layout.bounds()) {
            cursor
        } else {
            mouse::Cursor::Unavailable
        };
        self.rows
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .map(|((row, child), row_layout)| {
                row.as_widget()
                    .mouse_interaction(child, row_layout, cursor, viewport, renderer)
            })
            .max()
            .unwrap_or(mouse::Interaction::None)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        // Rows record their window translation here (`Control`).
        overlay::from_children(
            &mut self.rows,
            tree,
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}
