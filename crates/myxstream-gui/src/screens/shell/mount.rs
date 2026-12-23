//! Keeping both desks alive: the Audio and Control Desks stay instantiated
//! in one slot and only the shown one is drawn, so switching desk keeps
//! each desk's own state (scroll positions, a field's focus).
//!
//! [`Mounted`] holds a desk in a fixed place of the widget tree whether it
//! is shown or not. A hidden desk keeps its widget state but is not drawn,
//! receives no events, reports nothing to operations (so it is neither in
//! the semantic tree nor in the Tab chain, and a focused field in it does
//! not count as text entry), has no overlay and no pointer interaction.
//!
//! A hidden desk is not laid out at all: its node has no children (it has
//! zero size). iced 0.14's scrollable keeps its offset in its
//! state and does not touch it during layout, so scroll
//! positions survive; the desk is laid out again when it is shown.
//!
//! An operation never reaches a hidden desk, so the root brings iced's
//! focus back in line with its focus model on every switch
//! (`App::switch_desk_focus`).

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, mouse, overlay};
use iced::{Element, Event, Length, Rectangle, Size, Theme, Vector};

/// A desk kept in the tree; drawn and interactive only while `shown`.
pub struct Mounted<'a, Message> {
    content: Element<'a, Message>,
    shown: bool,
}

impl<Message> std::fmt::Debug for Mounted<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Mounted")
            .field("shown", &self.shown)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> Mounted<'a, Message> {
    pub fn new(content: impl Into<Element<'a, Message>>, shown: bool) -> Self {
        Self {
            content: content.into(),
            shown,
        }
    }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for Mounted<'_, Message> {
    fn tag(&self) -> tree::Tag {
        self.content.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.content.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }

    fn diff(&self, tree: &mut Tree) {
        self.content.as_widget().diff(tree);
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
        if !self.shown {
            return layout::Node::new(size);
        }
        let child = self.content.as_widget_mut().layout(
            tree,
            renderer,
            &layout::Limits::new(Size::ZERO, size),
        );
        layout::Node::with_children(size, vec![child])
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
        if let (true, Some(child)) = (self.shown, layout.children().next()) {
            self.content
                .as_widget()
                .draw(tree, renderer, theme, style, child, cursor, viewport);
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let (true, Some(child)) = (self.shown, layout.children().next()) {
            self.content
                .as_widget_mut()
                .operate(tree, child, renderer, operation);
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
        if let (true, Some(child)) = (self.shown, layout.children().next()) {
            self.content.as_widget_mut().update(
                tree, event, child, cursor, renderer, clipboard, shell, viewport,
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
        match (self.shown, layout.children().next()) {
            (true, Some(child)) => self
                .content
                .as_widget()
                .mouse_interaction(tree, child, cursor, viewport, renderer),
            _ => mouse::Interaction::None,
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, iced::Renderer>> {
        if !self.shown {
            return None;
        }
        let child = layout.children().next()?;
        self.content
            .as_widget_mut()
            .overlay(tree, child, renderer, viewport, translation)
    }
}

impl<'a, Message: 'a> From<Mounted<'a, Message>> for Element<'a, Message> {
    fn from(mounted: Mounted<'a, Message>) -> Self {
        Self::new(mounted)
    }
}
