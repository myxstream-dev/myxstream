//! Read-only selectable text used where diagnostic copy must remain easy.

use std::borrow::Cow;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, clipboard, mouse, overlay};
use iced::keyboard::{Key, Modifiers};
use iced::{Element, Event, Length, Rectangle, Size, Vector};

use crate::text::{OmText, Wrap};
use crate::theme::Skin;

/// Read-only text whose pointer selection can be copied. The diagnostic
/// banner uses whole-message selection: drag across it (or Ctrl+A), then
/// Ctrl+C. It emits no application message and cannot edit the text.
#[derive(Debug)]
pub struct OmSelectableText<'a> {
    text: Cow<'a, str>,
    skin: &'a Skin,
    object_name: Option<String>,
    width: Length,
    wrap: Wrap,
}

impl<'a> OmSelectableText<'a> {
    #[must_use]
    pub fn new(text: impl Into<Cow<'a, str>>, skin: &'a Skin) -> Self {
        Self {
            text: text.into(),
            skin,
            object_name: None,
            width: Length::Shrink,
            wrap: Wrap::None,
        }
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }

    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    #[must_use]
    pub fn wrap(mut self, wrap: Wrap) -> Self {
        self.wrap = wrap;
        self
    }
}

#[derive(Debug, Default)]
struct SelectionState {
    pressed: bool,
    selected: bool,
}

struct SelectionHost<'a, Message> {
    text: String,
    content: Element<'a, Message>,
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for SelectionHost<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<SelectionState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(SelectionState::default())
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

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<SelectionState>();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if cursor.is_over(layout.bounds()) =>
            {
                state.pressed = true;
                state.selected = false;
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.pressed => {
                state.selected = true;
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.pressed => {
                state.pressed = false;
                if state.selected {
                    // clone: the clipboard owns the selected text.
                    clipboard.write(clipboard::Kind::Primary, self.text.clone());
                }
                shell.capture_event();
            }
            Event::Keyboard(iced::keyboard::Event::KeyPressed {
                key: Key::Character(key),
                modifiers,
                ..
            }) if modifiers.contains(Modifiers::CTRL) && key.eq_ignore_ascii_case("a") => {
                state.selected = true;
                shell.capture_event();
            }
            Event::Keyboard(iced::keyboard::Event::KeyPressed {
                key: Key::Character(key),
                modifiers,
                ..
            }) if state.selected
                && modifiers.contains(Modifiers::CTRL)
                && key.eq_ignore_ascii_case("c") =>
            {
                // clone: the clipboard owns the selected text.
                clipboard.write(clipboard::Kind::Standard, self.text.clone());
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

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Text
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

    fn overlay<'a>(
        &'a mut self,
        tree: &'a mut Tree,
        layout: Layout<'a>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'a, Message, iced::Theme, iced::Renderer>> {
        self.content.as_widget_mut().overlay(
            tree.children.first_mut()?,
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message: 'a> From<OmSelectableText<'a>> for Element<'a, Message> {
    fn from(selectable: OmSelectableText<'a>) -> Self {
        let text = selectable.text.into_owned();
        // clone: the child semantics and selection host each own the text.
        let mut content = OmText::new(text.clone(), selectable.skin)
            .wrap(selectable.wrap)
            .width(selectable.width);
        if let Some(object_name) = selectable.object_name {
            content = content.object_name(object_name);
        }
        Element::new(SelectionHost {
            text,
            content: content.into(),
        })
    }
}

#[cfg(test)]
mod tests;
