//! Tooltip composition with the product delay, focus behaviour and spacing tokens.

use std::time::Duration;

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use iced::keyboard::{self, key::Named};
use iced::widget::tooltip;
use iced::{Element, Event, Length, Rectangle, Size, Vector, window};

use crate::theme::Skin;

/// Product tooltip delay shared by primitive and composite controls.
pub const TOOLTIP_DELAY: Duration = Duration::from_millis(500);

/// Place a product tooltip below its trigger. Keyboard focus opens it
/// immediately; moving focus or pressing Escape closes it with the focus.
#[must_use]
pub fn om_tooltip<'a, Message: 'a>(
    trigger: Element<'a, Message>,
    popup: Element<'a, Message>,
    skin: &Skin,
    focused: bool,
) -> Element<'a, Message> {
    let delay = if focused {
        Duration::ZERO
    } else {
        TOOLTIP_DELAY
    };
    Element::new(FocusTooltip {
        tooltip: tooltip::Tooltip::new(trigger, popup, tooltip::Position::Bottom)
            .delay(delay)
            .padding(iced::Pixels::ZERO)
            .gap(skin.metrics().space(4.0))
            .into(),
        focused,
    })
}

struct FocusTooltip<'a, Message> {
    tooltip: Element<'a, Message>,
    focused: bool,
}

#[derive(Debug, Default)]
struct FocusState {
    focused: bool,
    dismissed: bool,
    hover_dismissed: bool,
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for FocusTooltip<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<FocusState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(FocusState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.tooltip)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.tooltip));
    }

    fn size(&self) -> Size<Length> {
        self.tooltip.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.tooltip.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        tree.children.first_mut().map_or_else(
            || layout::Node::new(Size::ZERO),
            |child| self.tooltip.as_widget_mut().layout(child, renderer, limits),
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
        let state = tree.state.downcast_mut::<FocusState>();
        let focus_changed = state.focused != self.focused;
        if focus_changed {
            state.focused = self.focused;
            state.dismissed = false;
        }
        let click = matches!(
            event,
            Event::Mouse(mouse::Event::ButtonPressed(_) | mouse::Event::ButtonReleased(_))
        );
        let escape = matches!(
            event,
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(Named::Escape),
                ..
            })
        );
        let over = cursor.is_over(layout.bounds());
        state.hover_dismissed = over && !click && (escape || state.hover_dismissed);
        if self.focused && (click || escape) {
            state.dismissed = true;
        }
        let dismissed = state.dismissed;
        if focus_changed || escape {
            let redraw = Event::Window(window::Event::RedrawRequested(iced::time::Instant::now()));
            let focus_cursor = if self.focused && !dismissed {
                mouse::Cursor::Available(layout.bounds().center())
            } else {
                mouse::Cursor::Unavailable
            };
            if let Some(child) = tree.children.first_mut() {
                self.tooltip.as_widget_mut().update(
                    child,
                    &redraw,
                    layout,
                    focus_cursor,
                    renderer,
                    clipboard,
                    shell,
                    viewport,
                );
            }
        }
        let effective_cursor = if self.focused && !dismissed && !click {
            mouse::Cursor::Available(layout.bounds().center())
        } else if !click && (state.hover_dismissed || (self.focused && dismissed)) {
            mouse::Cursor::Unavailable
        } else {
            cursor
        };
        if let Some(child) = tree.children.first_mut() {
            self.tooltip.as_widget_mut().update(
                child,
                event,
                layout,
                effective_cursor,
                renderer,
                clipboard,
                shell,
                viewport,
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
            self.tooltip
                .as_widget_mut()
                .operate(child, layout, renderer, operation);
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
            self.tooltip
                .as_widget()
                .draw(child, renderer, theme, style, layout, cursor, viewport);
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
                self.tooltip
                    .as_widget()
                    .mouse_interaction(child, layout, cursor, viewport, renderer)
            })
    }

    fn overlay<'a>(
        &'a mut self,
        tree: &'a mut Tree,
        layout: Layout<'a>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'a, Message, iced::Theme, iced::Renderer>> {
        let child = tree.children.first_mut()?;
        self.tooltip
            .as_widget_mut()
            .overlay(child, layout, renderer, viewport, translation)
    }
}

#[cfg(test)]
mod tests;
