//! `OmOverlayHost`: renders
//! the app-owned overlay stack over the base view.
//!
//! The stack itself (entries, openers, focus return, native children) is
//! application state (the GUI's `OverlayStack`). The host draws
//! the base, then each entry in order, and routes input: while an entry is
//! open nothing beneath receives pointer input, only the top entry is
//! enabled, and a click on the bare background asks for the top entry's
//! `outside` dismissal.
//!
//! iced's `stack!` gives the drawing order but neither the routing nor the
//! semantic shape (the host node with its entries as children), so the
//! host is its own small stack widget. Keyboard input reaches only the top
//! entry: the base's controls (and their mnemonics) are out of scope while
//! a modal is up, so window-wide mnemonics do not fire under modal dialogs.
//!
//! The host draws no chrome of its own: its blocker is a transparent
//! rectangle, so there is no style function;
//! each entry draws its own scrim (`OmDialog` through `OmScrim`).

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, operation, tree};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::{Element, Event, Length, Rectangle, Size, Vector, window};

use crate::semantics::{Role, Semantics};

/// The host's own `z`.
pub const HOST_Z: f64 = 100_000.0;
/// Entry `i`'s `z` is `ENTRY_Z_BASE + i × ENTRY_Z_STEP`
/// (`z = 100 + i * 10`): stacking order, not look.
const ENTRY_Z_BASE: f64 = 100.0;
const ENTRY_Z_STEP: f64 = 10.0;

/// One open entry of the app's overlay stack.
pub struct OverlayEntry<'a, Message> {
    /// The entry's id (`entryId`), echoed in the outside-dismissal message.
    pub id: String,
    pub content: Element<'a, Message>,
    /// `dismissOnOutside` for clicks on the bare background.
    pub dismiss_on_outside: bool,
}

impl<Message> std::fmt::Debug for OverlayEntry<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OverlayEntry")
            .field("id", &self.id)
            .field("dismiss_on_outside", &self.dismiss_on_outside)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OverlayEntry<'a, Message> {
    #[must_use]
    pub fn new(id: impl Into<String>, content: impl Into<Element<'a, Message>>) -> Self {
        Self {
            id: id.into(),
            content: content.into(),
            dismiss_on_outside: true,
        }
    }

    #[must_use]
    pub fn dismiss_on_outside(mut self, dismiss: bool) -> Self {
        self.dismiss_on_outside = dismiss;
        self
    }
}

/// See the module documentation.
pub struct OmOverlayHost<'a, Message> {
    base: Element<'a, Message>,
    entries: Vec<OverlayEntry<'a, Message>>,
    native_child: bool,
    object_name: Option<String>,
    on_outside: Option<Box<dyn Fn(String) -> Message + 'a>>,
}

impl<Message> std::fmt::Debug for OmOverlayHost<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmOverlayHost")
            .field("entries", &self.entries)
            .field("native_child", &self.native_child)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmOverlayHost<'a, Message> {
    #[must_use]
    pub fn new(base: impl Into<Element<'a, Message>>) -> Self {
        Self {
            base: base.into(),
            entries: Vec::new(),
            native_child: false,
            object_name: None,
            on_outside: None,
        }
    }

    /// The open entries, bottom to top.
    #[must_use]
    pub fn entries(mut self, entries: impl IntoIterator<Item = OverlayEntry<'a, Message>>) -> Self {
        self.entries = entries.into_iter().collect();
        self
    }

    /// `nativeChildActive`: no outside dismissal while a file dialogue is up.
    #[must_use]
    pub fn native_child(mut self, active: bool) -> Self {
        self.native_child = active;
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }

    /// `requestDismissTop("outside")`: the top entry's id.
    #[must_use]
    pub fn on_outside(mut self, build: impl Fn(String) -> Message + 'a) -> Self {
        self.on_outside = Some(Box::new(build));
        self
    }

    fn elements(&self) -> impl Iterator<Item = &Element<'a, Message>> {
        std::iter::once(&self.base).chain(self.entries.iter().map(|entry| &entry.content))
    }
}

#[derive(Debug, Default)]
struct HostState {
    blocker_pressed: bool,
}

/// Forwards every callback, setting `z` on the first semantic node of an
/// entry (`item.z = 100 + i * 10`) and clearing `enabled` on every node of
/// a non-top entry: disabling the entry disables its whole subtree, and the
/// dumps report it on each descendant.
struct Stacked<'o, 'd> {
    inner: &'o mut dyn Operation,
    z: f64,
    enabled: bool,
    done: &'d mut bool,
}

impl Operation for Stacked<'_, '_> {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        let (z, enabled) = (self.z, self.enabled);
        let done = &mut *self.done;
        self.inner.traverse(&mut |inner| {
            let mut stacked = Stacked {
                inner,
                z,
                enabled,
                done: &mut *done,
            };
            operate(&mut stacked);
        });
    }

    fn container(&mut self, id: Option<&iced::widget::Id>, bounds: Rectangle) {
        self.inner.container(id, bounds);
    }

    fn scrollable(
        &mut self,
        id: Option<&iced::widget::Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        state: &mut dyn operation::Scrollable,
    ) {
        self.inner
            .scrollable(id, bounds, content_bounds, translation, state);
    }

    fn focusable(
        &mut self,
        id: Option<&iced::widget::Id>,
        bounds: Rectangle,
        state: &mut dyn operation::Focusable,
    ) {
        self.inner.focusable(id, bounds, state);
    }

    fn text_input(
        &mut self,
        id: Option<&iced::widget::Id>,
        bounds: Rectangle,
        state: &mut dyn operation::TextInput,
    ) {
        self.inner.text_input(id, bounds, state);
    }

    fn text(&mut self, id: Option<&iced::widget::Id>, bounds: Rectangle, text: &str) {
        self.inner.text(id, bounds, text);
    }

    fn custom(
        &mut self,
        id: Option<&iced::widget::Id>,
        bounds: Rectangle,
        state: &mut dyn std::any::Any,
    ) {
        if let Some(semantics) = state.downcast_mut::<Semantics>() {
            if !*self.done {
                semantics.state.z = self.z;
                *self.done = true;
            }
            semantics.state.enabled &= self.enabled;
        }
        self.inner.custom(id, bounds, state);
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for OmOverlayHost<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<HostState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(HostState::default())
    }

    fn children(&self) -> Vec<Tree> {
        self.elements().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        let elements: Vec<&Element<'_, Message>> = self.elements().collect();
        tree.diff_children(&elements);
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
        let full = layout::Limits::new(Size::ZERO, size);
        let elements = std::iter::once(&mut self.base)
            .chain(self.entries.iter_mut().map(|entry| &mut entry.content));
        let children = elements
            .zip(tree.children.iter_mut())
            .map(|(element, child)| element.as_widget_mut().layout(child, renderer, &full))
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
        let mut children = tree.children.iter_mut().zip(layout.children());
        if let Some((child, base_layout)) = children.next() {
            self.base
                .as_widget_mut()
                .operate(child, base_layout, renderer, operation);
        }
        if self.entries.is_empty() {
            // `visible: backgroundBlocked`: an empty host is not in the tree.
            return;
        }
        let mut semantics = Semantics::new("OmOverlayHost", Role::Group);
        semantics.object_name.clone_from(&self.object_name);
        semantics.state.z = HOST_Z;
        operation.custom(None, layout.bounds(), &mut semantics);
        let top = self.entries.len() - 1;
        operation.traverse(&mut |operation| {
            for (index, (entry, (child, entry_layout))) in self
                .entries
                .iter_mut()
                .zip(
                    tree.children
                        .iter_mut()
                        .skip(1)
                        .zip(layout.children().skip(1)),
                )
                .enumerate()
            {
                let mut done = false;
                let mut stacked = Stacked {
                    inner: &mut *operation,
                    z: ENTRY_Z_BASE
                        + ENTRY_Z_STEP * f64::from(u32::try_from(index).unwrap_or(u32::MAX)),
                    enabled: index == top,
                    done: &mut done,
                };
                entry
                    .content
                    .as_widget_mut()
                    .operate(child, entry_layout, renderer, &mut stacked);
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
        let frame = matches!(event, Event::Window(window::Event::RedrawRequested(_)));
        let count = self.entries.len();
        let elements = std::iter::once(&mut self.base)
            .chain(self.entries.iter_mut().map(|entry| &mut entry.content));
        for (index, ((element, child), child_layout)) in elements
            .zip(tree.children.iter_mut())
            .zip(layout.children())
            .enumerate()
        {
            // Frames reach everything (animation clocks); input reaches the
            // base only when nothing is open, else the top entry only.
            let routed = frame || index == count;
            if routed {
                element.as_widget_mut().update(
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
        }
        if count == 0 || shell.is_event_captured() {
            return;
        }
        // The background blocker under the entries.
        let state = tree.state.downcast_mut::<HostState>();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(_)) if cursor.is_over(layout.bounds()) => {
                state.blocker_pressed = true;
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonReleased(_)) if state.blocker_pressed => {
                state.blocker_pressed = false;
                shell.capture_event();
                if cursor.is_over(layout.bounds())
                    && !self.native_child
                    && let Some(top) = self.entries.last()
                    && top.dismiss_on_outside
                    && let Some(build) = &self.on_outside
                {
                    // clone: the dismissal message carries the entry's id.
                    shell.publish(build(top.id.clone()));
                }
            }
            Event::Mouse(mouse::Event::WheelScrolled { .. }) if cursor.is_over(layout.bounds()) => {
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
        let count = self.entries.len();
        for (index, ((element, child), child_layout)) in self
            .elements()
            .zip(&tree.children)
            .zip(layout.children())
            .enumerate()
        {
            // Only the top layer sees the pointer.
            let cursor = if index == count {
                cursor
            } else {
                mouse::Cursor::Unavailable
            };
            renderer::Renderer::with_layer(renderer, *viewport, |renderer| {
                element.as_widget().draw(
                    child,
                    renderer,
                    theme,
                    style,
                    child_layout,
                    cursor,
                    viewport,
                );
            });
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
        let count = self.entries.len();
        self.elements()
            .zip(&tree.children)
            .zip(layout.children())
            .nth(count)
            .map_or(
                mouse::Interaction::None,
                |((element, child), child_layout)| {
                    element.as_widget().mouse_interaction(
                        child,
                        child_layout,
                        cursor,
                        viewport,
                        renderer,
                    )
                },
            )
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        // Only the top layer's own popups (tooltips) are live.
        let count = self.entries.len();
        let element = if count == 0 {
            &mut self.base
        } else {
            &mut self.entries.last_mut()?.content
        };
        let child = tree.children.get_mut(count)?;
        let child_layout = layout.children().nth(count)?;
        element
            .as_widget_mut()
            .overlay(child, child_layout, renderer, viewport, translation)
    }
}

impl<'a, Message: 'a> From<OmOverlayHost<'a, Message>> for Element<'a, Message> {
    fn from(host: OmOverlayHost<'a, Message>) -> Self {
        Self::new(host)
    }
}

#[cfg(test)]
mod tests;
