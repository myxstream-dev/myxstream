//! `OmPopupSurface` provides the
//! bounded surface menus, selects and the touch-strip picker open in.
//!
//! The surface is an entry of the app-owned overlay stack
//! ([`OmOverlayHost`](super::OmOverlayHost)); its anchor arrives in the
//! opener's message, in the coordinates of the host's layer, which spans the
//! window from its origin.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::keyboard::key::Named;
use iced::{Element, Event, Length, Point, Rectangle, Size, Vector};

use super::control::{Decoration, KeyPress, Paint, Target, paint_decoration};
use super::style_controls::PopupSurfaceStyle;
use crate::semantics::{Role, Semantics};
use crate::theme::Skin;

/// The margin kept clear of the available area's edges.
pub const SAFE_MARGIN: f32 = 8.0;
/// The gap between the anchor and the popup.
pub const ANCHOR_GAP: f32 = 4.0;
/// The tallest a popup gets.
pub const MAXIMUM_HEIGHT: f32 = 420.0;

/// Where a popup opens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub bounds: Rectangle,
    /// Opened above the anchor because it did not fit below.
    pub flipped_above: bool,
}

impl Placement {
    /// Below the anchor, flipped above when it does not fit, clamped 8 px
    /// inside `available`, at most 420 px tall and never narrower than the
    /// anchor (`width`, `height`, `x`, `y`, `fitsBelow`, `fitsAbove`).
    #[must_use]
    pub fn compute(
        available: Rectangle,
        anchor: Option<Rectangle>,
        requested_width: f32,
        requested_height: f32,
    ) -> Self {
        let anchor_point = anchor.map_or(Point::new(available.x, available.y), |anchor| {
            Point::new(anchor.x, anchor.y)
        });
        let anchor_width = anchor.map_or(0.0, |anchor| anchor.width);
        let anchor_height = anchor.map_or(0.0, |anchor| anchor.height);
        let width = anchor_width
            .max(requested_width)
            .min((available.width - SAFE_MARGIN * 2.0).max(0.0));
        let height = requested_height
            .min(MAXIMUM_HEIGHT)
            .min((available.height - SAFE_MARGIN * 2.0).max(0.0))
            .max(0.0);
        let below = anchor_point.y + anchor_height + ANCHOR_GAP;
        let above = anchor_point.y - height - ANCHOR_GAP;
        let fits_below = below + height <= available.y + available.height - SAFE_MARGIN;
        let fits_above = above >= available.y + SAFE_MARGIN;
        let flipped_above = !fits_below && fits_above;
        let x = (available.x + SAFE_MARGIN).max(
            anchor_point
                .x
                .min(available.x + available.width - SAFE_MARGIN - width),
        );
        let y = (available.y + SAFE_MARGIN).max(
            (if flipped_above { above } else { below })
                .min(available.y + available.height - SAFE_MARGIN - height),
        );
        Self {
            bounds: Rectangle {
                x,
                y,
                width,
                height,
            },
            flipped_above,
        }
    }
}

/// Why a popup asks to be dismissed (`requestHostDismiss(reason)`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PopupDismiss {
    Outside,
    Escape,
}

/// A host-owned bounded surface: the skin's frame (product skin: `bgDeep`
/// with a 1 px `stateBorder` edge), content inset by the skin's inset (1 px)
/// and clipped (the look is
/// [`ControlStyle::popup_surface`](super::style_controls::ControlStyle::popup_surface)).
///
/// - A click outside the frame but inside `available` asks for `Outside`
///   dismissal when `dismiss_on_outside`; presses and wheel there are eaten.
/// - Escape asks for `Escape` dismissal when `dismiss_on_escape`, unless a
///   native child (a file dialogue) is open, which swallows it.
/// - Content gets every event first.
pub struct OmPopupSurface<'a, Message> {
    content: Element<'a, Message>,
    style: PopupSurfaceStyle,
    available: Rectangle,
    anchor: Option<Rectangle>,
    requested_width: f32,
    requested_height: f32,
    dismiss_on_outside: bool,
    dismiss_on_escape: bool,
    native_child: bool,
    semantics: Semantics,
    on_dismiss: Option<Box<dyn Fn(PopupDismiss) -> Message + 'a>>,
}

impl<Message> std::fmt::Debug for OmPopupSurface<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmPopupSurface")
            .field("available", &self.available)
            .field("anchor", &self.anchor)
            .field("requested_width", &self.requested_width)
            .field("requested_height", &self.requested_height)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmPopupSurface<'a, Message> {
    /// A surface of `requested_height` in the `available` bounds scope.
    #[must_use]
    pub fn new(
        content: impl Into<Element<'a, Message>>,
        skin: &'a Skin,
        available: Rectangle,
        requested_height: f32,
    ) -> Self {
        Self {
            content: content.into(),
            style: skin.style().popup_surface(skin),
            available,
            anchor: None,
            requested_width: 280.0,
            requested_height,
            dismiss_on_outside: true,
            dismiss_on_escape: true,
            native_child: false,
            semantics: Semantics::new("OmPopupSurface", Role::Group),
            on_dismiss: None,
        }
    }

    /// The opener's bounds, from its message.
    #[must_use]
    pub fn anchor(mut self, anchor: Rectangle) -> Self {
        self.anchor = Some(anchor);
        self
    }

    /// `requestedWidth` (280 by default).
    #[must_use]
    pub fn width(mut self, width: f32) -> Self {
        self.requested_width = width;
        self
    }

    #[must_use]
    pub fn dismiss_on_outside(mut self, dismiss: bool) -> Self {
        self.dismiss_on_outside = dismiss;
        self
    }

    #[must_use]
    pub fn dismiss_on_escape(mut self, dismiss: bool) -> Self {
        self.dismiss_on_escape = dismiss;
        self
    }

    /// The overlay host's `nativeChildActive`.
    #[must_use]
    pub fn native_child(mut self, active: bool) -> Self {
        self.native_child = active;
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.semantics.object_name = Some(name.into());
        self
    }

    #[must_use]
    pub fn on_dismiss(mut self, build: impl Fn(PopupDismiss) -> Message + 'a) -> Self {
        self.on_dismiss = Some(Box::new(build));
        self
    }

    /// The semantic node the surface reports (an `OmMenu` reports itself).
    pub(crate) fn semantics(mut self, semantics: Semantics) -> Self {
        let object_name = self.semantics.object_name.take();
        self.semantics = semantics;
        if self.semantics.object_name.is_none() {
            self.semantics.object_name = object_name;
        }
        self
    }

    /// Where the frame lands.
    #[must_use]
    pub fn placement(&self) -> Placement {
        Placement::compute(
            self.available,
            self.anchor,
            self.requested_width,
            self.requested_height,
        )
    }
}

#[derive(Debug, Default)]
struct SurfaceState {
    outside_pressed: bool,
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for OmPopupSurface<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<SurfaceState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(SurfaceState::default())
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
        // The content host: inset inside the frame.
        let inner = self.placement().bounds.shrink(self.style.inset);
        let inner_size = Size::new(inner.width.max(0.0), inner.height.max(0.0));
        let child = tree.children.first_mut().map(|child| {
            self.content
                .as_widget_mut()
                .layout(
                    child,
                    renderer,
                    &layout::Limits::new(inner_size, inner_size),
                )
                .move_to(Point::new(inner.x, inner.y))
        });
        layout::Node::with_children(size, child.into_iter().collect())
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let frame = self.frame(layout);
        operation.custom(None, frame, &mut self.semantics);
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
        let frame = self.frame(layout);
        let available = self.available + Vector::new(layout.bounds().x, layout.bounds().y);
        // Escape while a native child is open never reaches the content.
        let escape =
            KeyPress::from_event(event).is_some_and(|press| press.named() == Some(Named::Escape));
        if escape && self.native_child {
            shell.capture_event();
            return;
        }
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
        if shell.is_event_captured() {
            return;
        }
        let state = tree.state.downcast_mut::<SurfaceState>();
        let publish = |shell: &mut Shell<'_, Message>, reason| {
            if let Some(build) = &self.on_dismiss {
                shell.publish(build(reason));
            }
        };
        match event {
            Event::Keyboard(_) if escape && self.dismiss_on_escape => {
                publish(shell, PopupDismiss::Escape);
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonPressed(_)) => {
                if cursor.is_over(frame) {
                    shell.capture_event();
                } else if cursor.is_over(available) {
                    state.outside_pressed = true;
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(_)) if state.outside_pressed => {
                state.outside_pressed = false;
                shell.capture_event();
                if self.dismiss_on_outside && cursor.is_over(available) && !cursor.is_over(frame) {
                    publish(shell, PopupDismiss::Outside);
                }
            }
            Event::Mouse(mouse::Event::WheelScrolled { .. }) if cursor.is_over(available) => {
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
        _viewport: &Rectangle,
    ) {
        let look = &self.style;
        let frame = self.frame(layout);
        let mut decoration = Decoration::fill(Target::Whole, Paint::Fixed(look.fill))
            .border(look.edge.width, look.edge.color)
            .corners(look.radius);
        if let Some(shadow) = look.shadow {
            decoration = decoration.shadow(shadow);
        }
        paint_decoration(renderer, frame, &decoration, Some(look.fill), 1.0);
        if let (Some(child), Some(child_layout)) = (tree.children.first(), layout.children().next())
        {
            let clip = frame.shrink(look.inset);
            renderer::Renderer::with_layer(renderer, clip, |renderer| {
                self.content.as_widget().draw(
                    child,
                    renderer,
                    theme,
                    style,
                    child_layout,
                    cursor,
                    &clip,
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
        if inner == mouse::Interaction::None && cursor.is_over(self.frame(layout)) {
            mouse::Interaction::Idle
        } else {
            inner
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
        let child = tree.children.first_mut()?;
        let child_layout = layout.children().next()?;
        self.content
            .as_widget_mut()
            .overlay(child, child_layout, renderer, viewport, translation)
    }
}

impl<Message> OmPopupSurface<'_, Message> {
    fn frame(&self, layout: Layout<'_>) -> Rectangle {
        self.placement().bounds + Vector::new(layout.bounds().x, layout.bounds().y)
    }
}

impl<'a, Message: 'a> From<OmPopupSurface<'a, Message>> for Element<'a, Message> {
    fn from(surface: OmPopupSurface<'a, Message>) -> Self {
        Self::new(surface)
    }
}

#[cfg(test)]
mod tests;
