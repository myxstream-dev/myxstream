//! The overlay host's pointer handling.
//!
//! - [`Blocker`]: the transparent background blocker. It takes every press
//!   and release over the window that no entry took, and asks the top entry
//!   to close only for a **click**: press and release both on the blocker.
//!   A press inside an entry that is dragged out and
//!   released over the blocker closes nothing.
//! - [`EntryFrame`]: wraps each entry's frame, the equivalent of the
//!   frame's own `MouseArea`: presses, releases and wheel events over the
//!   frame never reach the blocker, whatever the screen's content does with
//!   them.
//! - [`Inert`]: an entry's backdrop (a dialogue scrim) is drawn but takes no
//!   events, so a click on it is a click on the blocker.
//! - [`Disabled`]: every entry below the top one, frame and backdrop: drawn,
//!   takes no events, and reports `enabled: false` and no drop target. The
//!   Control Desk draws a closing container tray through it too.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use std::any::Any;

use iced::advanced::widget::operation::{Focusable, Scrollable, TextInput};
use iced::advanced::widget::{Id, Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, mouse, overlay};
use iced::{Element, Event, Length, Point, Rectangle, Size, Theme, Vector};
use myxstream_widgets::semantics::Semantics;

/// Whether `event` is a pointer button or wheel event.
const fn is_pointer_input(event: &Event) -> bool {
    matches!(
        event,
        Event::Mouse(
            mouse::Event::ButtonPressed(_)
                | mouse::Event::ButtonReleased(_)
                | mouse::Event::WheelScrolled { .. }
        )
    )
}

/// Positions a fixed-width child without offering it less layout room as
/// it crosses the host's right edge. The child is drawn in a layer clipped
/// to the host's bounds (within the viewport), so a sidebar translates
/// intact and nothing of it is drawn past the window edge, instead of being
/// reflowed by [`iced::widget::Pin`]'s remaining-width constraint.
pub(crate) struct Slide<'a, Message> {
    content: Element<'a, Message>,
    content_width: f32,
    x: f32,
    visible_width: Option<f32>,
    hold_on_press: bool,
}

impl<'a, Message> Slide<'a, Message> {
    pub(crate) fn new(
        content: impl Into<Element<'a, Message>>,
        content_width: f32,
        x: f32,
    ) -> Self {
        Self {
            content: content.into(),
            content_width,
            x,
            visible_width: None,
            hold_on_press: false,
        }
    }

    /// Positions the child so `visible_width` remains inside the host's
    /// right edge. The rest is clipped without changing the child's layout.
    pub(crate) fn from_right(
        content: impl Into<Element<'a, Message>>,
        content_width: f32,
        visible_width: f32,
    ) -> Self {
        Self {
            content: content.into(),
            content_width,
            x: 0.0,
            visible_width: Some(visible_width),
            hold_on_press: false,
        }
    }

    /// Keep the editor at its drawn position during a pointer gesture.
    pub(crate) const fn hold_while_pressed(mut self) -> Self {
        self.hold_on_press = true;
        self
    }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for Slide<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Option<f32>>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(None::<f32>)
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(self.content.as_widget())]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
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
        let child_limits = layout::Limits::new(
            Size::new(self.content_width, 0.0),
            Size::new(self.content_width, size.height),
        );
        let x = tree.state.downcast_ref::<Option<f32>>().unwrap_or_else(|| {
            self.visible_width
                .map_or(self.x, |visible| size.width - visible)
        });
        let Some(tree) = tree.children.first_mut() else {
            return layout::Node::new(size);
        };
        let child = self
            .content
            .as_widget_mut()
            .layout(tree, renderer, &child_limits)
            .move_to(Point::new(x, 0.0));
        layout::Node::with_children(size, vec![child])
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let (Some(child), Some(tree)) = (layout.children().next(), tree.children.first_mut()) {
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
        let (Some(child), Some(child_tree)) = (layout.children().next(), tree.children.first_mut())
        else {
            return;
        };
        let already_captured = shell.is_event_captured();
        self.content.as_widget_mut().update(
            child_tree, event, child, cursor, renderer, clipboard, shell, viewport,
        );
        if !self.hold_on_press {
            return;
        }
        let held = tree.state.downcast_mut::<Option<f32>>();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if !already_captured && shell.is_event_captured() =>
            {
                *held = Some(child.bounds().x - layout.bounds().x);
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
            | Event::Window(iced::window::Event::Unfocused)
                if held.take().is_some() =>
            {
                shell.invalidate_layout();
            }
            _ => {}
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
        layout.children().next().zip(tree.children.first()).map_or(
            mouse::Interaction::None,
            |(child, tree)| {
                self.content
                    .as_widget()
                    .mouse_interaction(tree, child, cursor, viewport, renderer)
            },
        )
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
        if let (Some(clipped), Some(child), Some(tree)) = (
            layout.bounds().intersection(viewport),
            layout.children().next(),
            tree.children.first(),
        ) {
            // A viewport only culls; the layer is what clips quads and
            // images as well as text.
            iced::advanced::Renderer::with_layer(renderer, clipped, |renderer| {
                self.content
                    .as_widget()
                    .draw(tree, renderer, theme, style, child, cursor, &clipped);
            });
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
        let child = layout.children().next()?;
        self.content.as_widget_mut().overlay(
            tree.children.first_mut()?,
            child,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message: 'a> From<Slide<'a, Message>> for Element<'a, Message> {
    fn from(slide: Slide<'a, Message>) -> Self {
        Self::new(slide)
    }
}

/// The background blocker around the entry layer (see the module docs).
///
/// It wraps the layer rather than lying under it, so it sees every pointer
/// event, including those an entry frame captured: a press that started in
/// an entry can never pair with a later release on the blocker.
pub struct Blocker<'a, Message> {
    content: Element<'a, Message>,
    on_click: Message,
}

impl<Message> std::fmt::Debug for Blocker<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Blocker").finish_non_exhaustive()
    }
}

impl<'a, Message> Blocker<'a, Message> {
    /// A blocker under `content` (the entry layer) that publishes
    /// `on_click` for a click on it.
    pub fn new(content: impl Into<Element<'a, Message>>, on_click: Message) -> Self {
        Self {
            content: content.into(),
            on_click,
        }
    }
}

/// Whether the current press started on the blocker itself.
#[derive(Clone, Copy, Debug, Default)]
struct Pressed(bool);

impl<Message: Clone> Widget<Message, Theme, iced::Renderer> for Blocker<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Pressed>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Pressed::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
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
        let child = tree.children.first_mut().map_or_else(
            || layout::Node::new(Size::ZERO),
            |child| {
                self.content.as_widget_mut().layout(
                    child,
                    renderer,
                    &layout::Limits::new(Size::ZERO, size),
                )
            },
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
        if let (Some(child), Some(child_layout)) = (tree.children.first(), layout.children().next())
        {
            self.content.as_widget().draw(
                child,
                renderer,
                theme,
                style,
                child_layout,
                cursor,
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
        if let (Some(child), Some(child_layout)) =
            (tree.children.first_mut(), layout.children().next())
        {
            self.content
                .as_widget_mut()
                .operate(child, child_layout, renderer, operation);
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
        let on_blocker = cursor.is_over(layout.bounds()) && !shell.is_event_captured();
        let pressed = tree.state.downcast_mut::<Pressed>();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(_)) => pressed.0 = on_blocker,
            Event::Mouse(mouse::Event::ButtonReleased(_)) => {
                // A release always ends the press, wherever it lands.
                let clicked = std::mem::take(&mut pressed.0) && on_blocker;
                if clicked {
                    // clone: the blocker publishes its message on every click.
                    shell.publish(self.on_click.clone());
                }
            }
            _ => {}
        }
        if on_blocker && is_pointer_input(event) {
            shell.capture_event();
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
        let interaction = match (tree.children.first(), layout.children().next()) {
            (Some(child), Some(child_layout)) => self.content.as_widget().mouse_interaction(
                child,
                child_layout,
                cursor,
                viewport,
                renderer,
            ),
            _ => mouse::Interaction::None,
        };
        if interaction == mouse::Interaction::None && cursor.is_over(layout.bounds()) {
            mouse::Interaction::Idle
        } else {
            interaction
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
        let child = tree.children.first_mut()?;
        let child_layout = layout.children().next()?;
        self.content
            .as_widget_mut()
            .overlay(child, child_layout, renderer, viewport, translation)
    }
}

impl<'a, Message: Clone + 'a> From<Blocker<'a, Message>> for Element<'a, Message> {
    fn from(blocker: Blocker<'a, Message>) -> Self {
        Self::new(blocker)
    }
}

/// Delegates the layout and drawing methods to `content`; each wrapper
/// writes its own `update` and `operate`.
macro_rules! delegate_layout_and_draw {
    () => {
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
            self.content.as_widget_mut().layout(tree, renderer, limits)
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
            self.content
                .as_widget()
                .draw(tree, renderer, theme, style, layout, cursor, viewport);
        }
    };
}

/// Forwards `operate` to `content` unchanged.
macro_rules! delegate_operate {
    () => {
        fn operate(
            &mut self,
            tree: &mut Tree,
            layout: Layout<'_>,
            renderer: &iced::Renderer,
            operation: &mut dyn Operation,
        ) {
            self.content
                .as_widget_mut()
                .operate(tree, layout, renderer, operation);
        }
    };
}

/// An entry's frame (see the module docs).
pub struct EntryFrame<'a, Message> {
    content: Element<'a, Message>,
}

impl<Message> std::fmt::Debug for EntryFrame<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("EntryFrame").finish_non_exhaustive()
    }
}

impl<'a, Message> EntryFrame<'a, Message> {
    pub fn new(content: impl Into<Element<'a, Message>>) -> Self {
        Self {
            content: content.into(),
        }
    }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for EntryFrame<'_, Message> {
    delegate_layout_and_draw!();
    delegate_operate!();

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
        self.content.as_widget_mut().update(
            tree, event, layout, cursor, renderer, clipboard, shell, viewport,
        );
        if is_pointer_input(event) && cursor.is_over(layout.bounds()) {
            shell.capture_event();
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
        let interaction = self
            .content
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer);
        if interaction == mouse::Interaction::None && cursor.is_over(layout.bounds()) {
            mouse::Interaction::Idle
        } else {
            interaction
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
        self.content
            .as_widget_mut()
            .overlay(tree, layout, renderer, viewport, translation)
    }
}

impl<'a, Message: 'a> From<EntryFrame<'a, Message>> for Element<'a, Message> {
    fn from(frame: EntryFrame<'a, Message>) -> Self {
        Self::new(frame)
    }
}

/// A drawn-only element (see the module docs).
pub struct Inert<'a, Message> {
    content: Element<'a, Message>,
}

impl<Message> std::fmt::Debug for Inert<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Inert").finish_non_exhaustive()
    }
}

impl<'a, Message> Inert<'a, Message> {
    pub fn new(content: impl Into<Element<'a, Message>>) -> Self {
        Self {
            content: content.into(),
        }
    }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for Inert<'_, Message> {
    delegate_layout_and_draw!();
    delegate_operate!();
}

impl<'a, Message: 'a> From<Inert<'a, Message>> for Element<'a, Message> {
    fn from(inert: Inert<'a, Message>) -> Self {
        Self::new(inert)
    }
}

/// An overlay entry below the top one: drawn,
/// but it takes no events, so a click on it reaches the blocker, and every
/// semantic node in it reports `enabled: false`.
pub struct Disabled<'a, Message> {
    content: Element<'a, Message>,
    disabled: bool,
}

impl<Message> std::fmt::Debug for Disabled<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Disabled").finish_non_exhaustive()
    }
}

impl<'a, Message> Disabled<'a, Message> {
    pub fn new(content: impl Into<Element<'a, Message>>) -> Self {
        Self {
            content: content.into(),
            disabled: true,
        }
    }

    /// Enables or disables the subtree without changing its widget identity.
    pub const fn when(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for Disabled<'_, Message> {
    delegate_layout_and_draw!();

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if self.disabled {
            self.content
                .as_widget_mut()
                .operate(tree, layout, renderer, &mut Disabling(operation));
        } else {
            self.content
                .as_widget_mut()
                .operate(tree, layout, renderer, operation);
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
        if !self.disabled {
            self.content.as_widget_mut().update(
                tree, event, layout, cursor, renderer, clipboard, shell, viewport,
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
        if self.disabled {
            mouse::Interaction::None
        } else {
            self.content
                .as_widget()
                .mouse_interaction(tree, layout, cursor, viewport, renderer)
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
        if self.disabled {
            None
        } else {
            self.content
                .as_widget_mut()
                .overlay(tree, layout, renderer, viewport, translation)
        }
    }
}

impl<'a, Message: 'a> From<Disabled<'a, Message>> for Element<'a, Message> {
    fn from(disabled: Disabled<'a, Message>) -> Self {
        Self::new(disabled)
    }
}

/// Passes an operation through a disabled subtree, marking every semantic
/// node it reports `enabled: false` (the element is rebuilt every view, so
/// the change lasts one traversal).
struct Disabling<'a>(&'a mut dyn Operation);

impl Operation for Disabling<'_> {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        self.0.traverse(&mut |inner| operate(&mut Disabling(inner)));
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        self.0.container(id, bounds);
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        state: &mut dyn Scrollable,
    ) {
        self.0
            .scrollable(id, bounds, content_bounds, translation, state);
    }

    fn focusable(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        self.0.focusable(id, bounds, state);
    }

    fn text_input(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn TextInput) {
        self.0.text_input(id, bounds, state);
    }

    fn text(&mut self, id: Option<&Id>, bounds: Rectangle, text: &str) {
        self.0.text(id, bounds, text);
    }

    fn custom(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Any) {
        if let Some(semantics) = state.downcast_mut::<Semantics>() {
            semantics.state.enabled = false;
            // A drop is an event, and a disabled subtree takes none.
            semantics.drop_target = None;
        }
        self.0.custom(id, bounds, state);
    }
}

/// Two full-size layers whose drawing order is the reverse of their order
/// everywhere else. `front` comes first in the tree, so focus order,
/// operations and events reach it before `back`, and it is drawn above
/// `back`. The Control Desk keeps the deck before the container tray in
/// focus order while the gliding deck is drawn over the fading tray.
pub struct FrontOver<'a, Message> {
    front: Element<'a, Message>,
    back: Element<'a, Message>,
}

impl<Message> std::fmt::Debug for FrontOver<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("FrontOver").finish_non_exhaustive()
    }
}

impl<'a, Message> FrontOver<'a, Message> {
    pub fn new(
        front: impl Into<Element<'a, Message>>,
        back: impl Into<Element<'a, Message>>,
    ) -> Self {
        Self {
            front: front.into(),
            back: back.into(),
        }
    }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for FrontOver<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.front), Tree::new(&self.back)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&[&self.front, &self.back]);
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
        let size = limits.width(Length::Fill).height(Length::Fill).resolve(
            Length::Fill,
            Length::Fill,
            Size::ZERO,
        );
        let limits = layout::Limits::new(Size::ZERO, size);
        let mut nodes = Vec::with_capacity(2);
        for (layer, tree) in [&mut self.front, &mut self.back]
            .into_iter()
            .zip(tree.children.iter_mut())
        {
            nodes.push(layer.as_widget_mut().layout(tree, renderer, &limits));
        }
        layout::Node::with_children(size, nodes)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.container(None, layout.bounds());
        operation.traverse(&mut |operation| {
            for ((layer, tree), layout) in [&mut self.front, &mut self.back]
                .into_iter()
                .zip(tree.children.iter_mut())
                .zip(layout.children())
            {
                layer
                    .as_widget_mut()
                    .operate(tree, layout, renderer, operation);
            }
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        mut cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let over = cursor.is_over(layout.bounds());
        let mut layouts = layout.children();
        let (Some(front_layout), Some(back_layout)) = (layouts.next(), layouts.next()) else {
            return;
        };
        let [front_tree, back_tree] = tree.children.as_mut_slice() else {
            return;
        };
        self.front.as_widget_mut().update(
            front_tree,
            event,
            front_layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
        if shell.is_event_captured() {
            return;
        }
        // As iced's stack: a layer that shows an interaction under the
        // cursor keeps the cursor from the layer below it.
        if over
            && !cursor.is_levitating()
            && self.front.as_widget().mouse_interaction(
                front_tree,
                front_layout,
                cursor,
                viewport,
                renderer,
            ) != mouse::Interaction::None
        {
            cursor = cursor.levitate();
        }
        self.back.as_widget_mut().update(
            back_tree,
            event,
            back_layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        [&self.front, &self.back]
            .into_iter()
            .zip(&tree.children)
            .zip(layout.children())
            .map(|((layer, tree), layout)| {
                layer
                    .as_widget()
                    .mouse_interaction(tree, layout, cursor, viewport, renderer)
            })
            .find(|interaction| *interaction != mouse::Interaction::None)
            .unwrap_or_default()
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
        let mut layouts = layout.children();
        let (Some(front_layout), Some(back_layout)) = (layouts.next(), layouts.next()) else {
            return;
        };
        let [front_tree, back_tree] = tree.children.as_slice() else {
            return;
        };
        self.back.as_widget().draw(
            back_tree,
            renderer,
            theme,
            style,
            back_layout,
            cursor,
            viewport,
        );
        iced::advanced::Renderer::with_layer(renderer, *viewport, |renderer| {
            self.front.as_widget().draw(
                front_tree,
                renderer,
                theme,
                style,
                front_layout,
                cursor,
                viewport,
            );
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, iced::Renderer>> {
        let mut layouts = layout.children();
        let (front_layout, back_layout) = (layouts.next()?, layouts.next()?);
        let [front_tree, back_tree] = tree.children.as_mut_slice() else {
            return None;
        };
        let overlays: Vec<_> = [
            self.front.as_widget_mut().overlay(
                front_tree,
                front_layout,
                renderer,
                viewport,
                translation,
            ),
            self.back.as_widget_mut().overlay(
                back_tree,
                back_layout,
                renderer,
                viewport,
                translation,
            ),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!overlays.is_empty()).then(|| overlay::Group::with_children(overlays).overlay())
    }
}

impl<'a, Message: 'a> From<FrontOver<'a, Message>> for Element<'a, Message> {
    fn from(layers: FrontOver<'a, Message>) -> Self {
        Self::new(layers)
    }
}

/// Draws `content` above the whole window while `lifted`. In place it keeps
/// its layout, events, focus and operations, but draws nothing; its overlay
/// draws it at the same place over every later sibling (the docked editor,
/// the actions panel). The overlay takes no events and shows no cursor, so
/// the window's input is unchanged. The Control Desk lifts the deck while it
/// glides beside the tray.
pub struct Lifted<'a, Message> {
    content: Element<'a, Message>,
    lifted: bool,
}

impl<Message> std::fmt::Debug for Lifted<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Lifted")
            .field("lifted", &self.lifted)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> Lifted<'a, Message> {
    pub fn new(content: impl Into<Element<'a, Message>>, lifted: bool) -> Self {
        Self {
            content: content.into(),
            lifted,
        }
    }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for Lifted<'_, Message> {
    delegate_operate!();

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
        self.content.as_widget_mut().layout(tree, renderer, limits)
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
        if !self.lifted {
            self.content
                .as_widget()
                .draw(tree, renderer, theme, style, layout, cursor, viewport);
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
        self.content.as_widget_mut().update(
            tree, event, layout, cursor, renderer, clipboard, shell, viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.content
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, iced::Renderer>> {
        if !self.lifted {
            return self.content.as_widget_mut().overlay(
                tree,
                layout,
                renderer,
                viewport,
                translation,
            );
        }
        Some(overlay::Element::new(Box::new(LiftedDrawing {
            content: &self.content,
            tree,
            layout,
            translation,
        })))
    }
}

impl<'a, Message: 'a> From<Lifted<'a, Message>> for Element<'a, Message> {
    fn from(lifted: Lifted<'a, Message>) -> Self {
        Self::new(lifted)
    }
}

/// The overlay of a [`Lifted`] element: its content drawn at its own place,
/// clipped only by the window. Its node is the window; it shows no cursor
/// and takes no events, so the window below keeps them.
struct LiftedDrawing<'a, 'b, Message> {
    content: &'b Element<'a, Message>,
    tree: &'b Tree,
    layout: Layout<'b>,
    translation: Vector,
}

impl<Message> overlay::Overlay<Message, Theme, iced::Renderer> for LiftedDrawing<'_, '_, Message> {
    fn layout(&mut self, _renderer: &iced::Renderer, bounds: Size) -> layout::Node {
        layout::Node::new(bounds)
    }

    fn draw(
        &self,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
    ) {
        let window = layout.bounds();
        iced::advanced::Renderer::with_layer(renderer, window, |renderer| {
            iced::advanced::Renderer::with_translation(renderer, self.translation, |renderer| {
                self.content.as_widget().draw(
                    self.tree,
                    renderer,
                    theme,
                    style,
                    self.layout,
                    cursor,
                    &(window - self.translation),
                );
            });
        });
    }
}

#[cfg(test)]
#[path = "overlay_host_tests.rs"]
mod tests;
