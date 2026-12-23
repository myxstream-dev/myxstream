//! The page-control row attached to the settled carousel plane.

use iced::advanced::graphics::geometry::Renderer as _;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::border::Radius;
use iced::keyboard::{self, key::Named};
use iced::widget::canvas::{Frame, Path};
use iced::{Border, Element, Event, Length, Point, Rectangle, Size, Vector};

use crate::focus::FocusId;
use crate::semantics::{Role, SemanticColor, Semantics};
use crate::theme::Skin;

/// The red delete square is 18 px on each side.
pub(super) const DELETE_SIZE: f32 = 18.0;
/// The delete square has a 2 px radius.
const DELETE_RADIUS: f32 = 2.0;
/// The delete square has a 1 px danger edge.
const DELETE_EDGE: f32 = 1.0;
/// The cross has two 8 px centreline diagonals with butt caps.
const DELETE_CROSS: f32 = 8.0;
/// The cross outline matches a 1.5 px stroke.
const DELETE_CROSS_STROKE: f32 = 1.5;
/// The resting danger wash is 12 per cent.
const DELETE_REST_ALPHA: f32 = 0.12;
/// The hovered danger wash is 24 per cent.
const DELETE_HOVER_ALPHA: f32 = 0.24;
/// Unavailable controls remain visible at 38 per cent.
const DISABLED_ALPHA: f32 = 0.38;

#[derive(Clone, Copy, Debug, Default)]
struct State {
    hovered: bool,
    pressed: bool,
}

/// The graphical red × control. Its state is deliberately local pointer
/// state; focus remains in the application model.
#[expect(
    clippy::struct_excessive_bools,
    reason = "pointer, focus, enablement and drag interactivity are independent widget states"
)]
pub(super) struct PageDelete<'a, Message> {
    skin: &'a Skin,
    message: Message,
    focus: Option<FocusId>,
    focused: bool,
    ring_visible: bool,
    enabled: bool,
    interactive: bool,
    description: String,
    opacity: f32,
}

impl<Message: std::fmt::Debug> std::fmt::Debug for PageDelete<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PageDelete")
            .field("focused", &self.focused)
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> PageDelete<'a, Message> {
    #[expect(
        clippy::too_many_arguments,
        clippy::fn_params_excessive_bools,
        reason = "the custom control receives the independent state projected by its carousel owner"
    )]
    pub(super) fn new(
        skin: &'a Skin,
        message: Message,
        focus: Option<FocusId>,
        focused: bool,
        ring_visible: bool,
        enabled: bool,
        interactive: bool,
        description: String,
        opacity: f32,
    ) -> Self {
        Self {
            skin,
            message,
            focus,
            focused,
            ring_visible,
            enabled,
            interactive,
            description,
            opacity,
        }
    }
}

fn faded(mut color: iced::Color, opacity: f32) -> iced::Color {
    color.a *= opacity;
    color
}

impl<Message: Clone> Widget<Message, iced::Theme, iced::Renderer> for PageDelete<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(DELETE_SIZE), Length::Fixed(DELETE_SIZE))
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::Node::new(limits.resolve(
            Length::Fixed(DELETE_SIZE),
            Length::Fixed(DELETE_SIZE),
            Size::new(DELETE_SIZE, DELETE_SIZE),
        ))
    }

    fn operate(
        &mut self,
        _tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let roles = self.skin.roles();
        let opacity = self.opacity * if self.enabled { 1.0 } else { DISABLED_ALPHA };
        let mut semantics = Semantics::new("PageDelete", Role::Button);
        semantics.object_name = Some("pageDelete".to_owned());
        semantics.name = Some("Delete page".to_owned());
        semantics.description = (!self.description.is_empty()).then(|| self.description.clone()); // clone: the semantic tree owns the current refusal text.
        semantics.state.enabled = self.enabled;
        semantics.state.active_focus = self.focused;
        semantics.state.opacity = f64::from(opacity);
        semantics.state.color = Some(SemanticColor::from_iced(faded(roles.red, opacity)));
        semantics.focus.clone_from(&self.focus);
        semantics.actions.press = self.enabled && self.interactive;
        semantics.actions.focus = self.enabled;
        semantics.accessible.disabled = (!self.enabled).then_some(true);
        operation.custom(None, layout.bounds(), &mut semantics);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        if !self.enabled || !self.interactive {
            state.hovered = false;
            state.pressed = false;
            return;
        }
        let over = cursor.is_over(layout.bounds());
        if matches!(event, Event::Mouse(_)) && state.hovered != over {
            state.hovered = over;
            shell.request_redraw();
        }
        if shell.is_event_captured() {
            return;
        }
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) if over => {
                state.pressed = true;
                shell.capture_event();
                shell.request_redraw();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.pressed => {
                state.pressed = false;
                shell.capture_event();
                shell.request_redraw();
                if over {
                    // clone: a pointer and a keyboard activation publish the same owned event.
                    shell.publish(self.message.clone());
                }
            }
            Event::Window(iced::window::Event::Unfocused) => state.pressed = false,
            Event::Keyboard(keyboard::Event::KeyPressed { key, .. })
                if self.focused
                    && matches!(key, keyboard::Key::Named(Named::Enter | Named::Space)) =>
            {
                // clone: a pointer and a keyboard activation publish the same owned event.
                shell.publish(self.message.clone());
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        let roles = self.skin.roles();
        // A disabled × is drawn once at the disabled alpha, as the
        // move cells' ink is.
        let paint_opacity = self.opacity * if self.enabled { 1.0 } else { DISABLED_ALPHA };
        let fill_alpha = if state.pressed {
            1.0
        } else if state.hovered {
            DELETE_HOVER_ALPHA
        } else {
            DELETE_REST_ALPHA
        };
        let bounds = layout.bounds();
        renderer.fill_quad(
            renderer::Quad {
                bounds,
                border: Border {
                    color: faded(roles.red, paint_opacity),
                    width: DELETE_EDGE,
                    radius: Radius::from(DELETE_RADIUS),
                },
                ..renderer::Quad::default()
            },
            faded(roles.red, paint_opacity * fill_alpha),
        );
        let cross_color = faded(
            if state.pressed { roles.bg } else { roles.red },
            paint_opacity,
        );
        renderer.with_translation(Vector::new(bounds.x, bounds.y), |renderer| {
            let mut frame = Frame::new(renderer, bounds.size());
            let centre = Point::new(DELETE_SIZE * 0.5, DELETE_SIZE * 0.5);
            let half = DELETE_CROSS * 0.5;
            let cap = DELETE_CROSS_STROKE / (2.0 * std::f32::consts::SQRT_2);
            let notch = cap * 2.0;
            let cross = Path::new(|builder| {
                builder.move_to(Point::new(centre.x - half - cap, centre.y - half + cap));
                builder.line_to(Point::new(centre.x - notch, centre.y));
                builder.line_to(Point::new(centre.x - half - cap, centre.y + half - cap));
                builder.line_to(Point::new(centre.x - half + cap, centre.y + half + cap));
                builder.line_to(Point::new(centre.x, centre.y + notch));
                builder.line_to(Point::new(centre.x + half - cap, centre.y + half + cap));
                builder.line_to(Point::new(centre.x + half + cap, centre.y + half - cap));
                builder.line_to(Point::new(centre.x + notch, centre.y));
                builder.line_to(Point::new(centre.x + half + cap, centre.y - half + cap));
                builder.line_to(Point::new(centre.x + half - cap, centre.y - half - cap));
                builder.line_to(Point::new(centre.x, centre.y - notch));
                builder.line_to(Point::new(centre.x - half + cap, centre.y - half - cap));
                builder.close();
            });
            #[cfg(test)]
            TEST_DELETE_CROSS_PAINTS.set({
                let (fills, strokes) = TEST_DELETE_CROSS_PAINTS.get();
                (fills + 1, strokes)
            });
            frame.fill(&cross, cross_color);
            renderer.draw_geometry(frame.into_geometry());
        });
        if self.focused && self.ring_visible {
            let ring = self.skin.style().pager_chip(
                self.skin,
                crate::deck::style::PagerChipState {
                    available: true,
                    shows_focus: true,
                    ..crate::deck::style::PagerChipState::default()
                },
            );
            crate::deck::style::paint_ring(renderer, bounds, &ring.ring);
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if self.enabled && self.interactive && cursor.is_over(layout.bounds()) {
            mouse::Interaction::Idle
        } else {
            mouse::Interaction::None
        }
    }

    fn overlay<'b>(
        &'b mut self,
        _tree: &'b mut Tree,
        _layout: Layout<'b>,
        _renderer: &iced::Renderer,
        _viewport: &Rectangle,
        _translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        None
    }
}

impl<'a, Message: Clone + 'a> From<PageDelete<'a, Message>> for Element<'a, Message> {
    fn from(control: PageDelete<'a, Message>) -> Self {
        Element::new(control)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
use fixture_tests::TEST_DELETE_CROSS_PAINTS;
