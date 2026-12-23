//! `XSwatchRow`: the six channel colours as squares in an even row.
//!
//! The chosen colour takes a 2 px accent outline 3 px outside its square;
//! the keyboard swatch (row focused) takes the same outline in `textHeading`
//! (the box and the outline are the skin's,
//! [`AudioStyle::swatch`](super::style::AudioStyle::swatch); the row's
//! height and spacing are layout).
//! ←/→ move the keyboard swatch, Return/Enter/Space pick it, a click picks
//! and focuses. Focus and the keyboard index are application state:
//! the row receives them and reports moves.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse};
use iced::keyboard::{self, key};
use iced::{Element, Event, Length, Rectangle, Size};

use super::style::{SwatchState, SwatchStyle};
use super::support::{count_f32, decorated_semantics, paint, role_color};
use crate::focus::FocusId;
use crate::om::control::Target;
use crate::semantics::{Role, SemanticValue, Semantics};
use crate::style::Decoration;
use crate::theme::Skin;

/// `CHANNEL_COLOURS`, the inspector's `colours`.
pub const CHANNEL_COLOURS: [&str; 6] = ["red", "yellow", "green", "cyan", "blue", "magenta"];
/// `cellHeight: 36`, `spacing: 4`.
const CELL_HEIGHT: f32 = 36.0;
const SPACING: f32 = 4.0;

/// The focus id of the swatch of `colour` under `scope` (`<scope>/<colour>`,
/// [`XSwatchRow::focus_scope`]).
#[must_use]
pub fn swatch_focus_id(scope: &str, colour: &str) -> FocusId {
    FocusId(format!("{scope}/{colour}"))
}

/// The swatch index `id` names under `scope`: what the screen picks on an
/// assistive-technology activation, as a click on it picks.
#[must_use]
pub fn swatch_for_focus(scope: &str, colours: &[&str], id: &FocusId) -> Option<usize> {
    let colour = id.0.strip_prefix(scope)?.strip_prefix('/')?;
    colours.iter().position(|candidate| *candidate == colour)
}

/// A swatch gesture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SwatchEvent {
    /// ←/→ moved the keyboard swatch to this index.
    Focus(usize),
    /// `picked(colours[index])`. From a click the app also focuses the row
    /// at `index`, as `forceActiveFocus` does.
    Picked(usize),
}

/// The keyboard index when the row gains focus: the selected colour, else
/// the first (`onActiveFocusChanged`).
#[must_use]
pub fn focus_index_on_entry(colours: &[&str], selected: &str) -> usize {
    colours
        .iter()
        .position(|colour| *colour == selected)
        .unwrap_or(0)
}

#[derive(Debug, Default)]
struct State {
    pressed: Option<usize>,
}

/// The swatch row.
#[derive(Debug)]
pub struct XSwatchRow<'a> {
    /// Each swatch's look in colour order, without and with the keyboard
    /// on it (the row's focus arrives after `new`).
    styles: Vec<[SwatchStyle; 2]>,
    colours: &'a [&'a str],
    selected: &'a str,
    focused: bool,
    focus_index: usize,
    object_name: Option<&'a str>,
    focus_scope: Option<&'a str>,
}

impl<'a> XSwatchRow<'a> {
    #[must_use]
    pub fn new(colours: &'a [&'a str], selected: &'a str, skin: &Skin) -> Self {
        let roles = skin.roles();
        let styles = colours
            .iter()
            .map(|name| {
                let state = |keyboard| SwatchState {
                    colour: role_color(roles, name).unwrap_or(roles.text_body),
                    selected: *name == selected,
                    keyboard,
                };
                [
                    skin.style().swatch(skin, state(false)),
                    skin.style().swatch(skin, state(true)),
                ]
            })
            .collect();
        Self {
            styles,
            colours,
            selected,
            focused: false,
            focus_index: 0,
            object_name: None,
            focus_scope: None,
        }
    }

    /// Gives the row the Tab-stop focus id `scope` (it is one Tab stop,
    /// `activeFocusOnTab`) and each swatch the AT-only anchor
    /// [`swatch_focus_id`]`(scope, colour)`, so assistive technology can
    /// pick it.
    #[must_use]
    pub fn focus_scope(mut self, scope: &'a str) -> Self {
        self.focus_scope = Some(scope);
        self
    }

    /// The row has active focus with the keyboard swatch at `index`.
    #[must_use]
    pub fn focus(mut self, focused: bool, index: usize) -> Self {
        self.focused = focused;
        self.focus_index = index;
        self
    }

    #[must_use]
    pub fn object_name(mut self, object_name: &'a str) -> Self {
        self.object_name = Some(object_name);
        self
    }

    /// Each square: `(width − spacing × (n − 1)) / n`.
    fn cells(&self, bounds: Rectangle) -> impl Iterator<Item = Rectangle> + '_ {
        let count = count_f32(self.colours.len()).max(1.0);
        let width = (bounds.width - SPACING * (count - 1.0)) / count;
        (0..self.colours.len()).map(move |index| Rectangle {
            x: bounds.x + count_f32(index) * (width + SPACING),
            y: bounds.y,
            width,
            height: CELL_HEIGHT,
        })
    }

    /// Swatch `index`'s look: with the keyboard on it while the row has
    /// focus.
    fn look(&self, index: usize) -> Option<&SwatchStyle> {
        let keyboard = self.focused && index == self.focus_index;
        self.styles
            .get(index)
            .map(|[rest, focused]| if keyboard { focused } else { rest })
    }
}

/// The outline a [`SwatchStyle`] draws around its square, as a decoration.
fn outline(style: &SwatchStyle) -> Option<Decoration> {
    style
        .outline
        .map(|ring| Decoration::ring_styled(Target::Whole, &ring))
}

impl Widget<SwatchEvent, iced::Theme, iced::Renderer> for XSwatchRow<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(CELL_HEIGHT))
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, Length::Fill, CELL_HEIGHT)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, SwatchEvent>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(index) = self.cells(bounds).position(|cell| cursor.is_over(cell)) {
                    state.pressed = Some(index);
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if let Some(index) = state.pressed.take() {
                    if self
                        .cells(bounds)
                        .nth(index)
                        .is_some_and(|cell| cursor.is_over(cell))
                    {
                        shell.publish(SwatchEvent::Picked(index));
                    }
                    shell.capture_event();
                }
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(named),
                ..
            }) if self.focused && !self.colours.is_empty() => {
                let last = self.colours.len() - 1;
                match named {
                    key::Named::ArrowLeft | key::Named::ArrowRight => {
                        let next = if *named == key::Named::ArrowRight {
                            (self.focus_index + 1).min(last)
                        } else {
                            self.focus_index.saturating_sub(1).min(last)
                        };
                        shell.publish(SwatchEvent::Focus(next));
                        shell.capture_event();
                    }
                    key::Named::Enter | key::Named::Space => {
                        shell.publish(SwatchEvent::Picked(self.focus_index.min(last)));
                        shell.capture_event();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        for (index, cell) in self.cells(layout.bounds()).enumerate() {
            let Some(look) = self.look(index) else {
                continue;
            };
            paint(renderer, cell, &look.square);
            if let Some(outline) = outline(look) {
                paint(renderer, cell, &outline);
            }
        }
    }

    fn operate(
        &mut self,
        _tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let bounds = layout.bounds();
        let mut semantics = Semantics::new("XSwatchRow", Role::List);
        semantics.object_name = self.object_name.map(str::to_owned);
        semantics.accessible.value = Some(SemanticValue::Text(self.selected.to_owned()));
        semantics.accessible.current_index =
            Some(i64::try_from(self.focus_index).unwrap_or(i64::MAX));
        semantics.accessible.count = Some(i64::try_from(self.colours.len()).unwrap_or(i64::MAX));
        semantics.state.active_focus = self.focused;
        // The row is the one Tab stop when it has colours
        // (`activeFocusOnTab: colours.length > 0`); ←/→ move inside it.
        if let Some(scope) = self.focus_scope
            && !self.colours.is_empty()
        {
            semantics.focus = Some(FocusId(scope.to_owned()));
            semantics.actions.focus = true;
        }
        operation.custom(None, bounds, &mut semantics);
        operation.traverse(&mut |operation| {
            for (index, (cell, name)) in self.cells(bounds).zip(self.colours).enumerate() {
                let Some(look) = self.look(index) else {
                    continue;
                };
                let mut swatch = decorated_semantics(Some(&format!("swatch_{name}")), &look.square);
                swatch.role = Role::RadioButton;
                swatch.name = Some((*name).to_owned());
                swatch.accessible.checked = Some(*name == self.selected);
                swatch.actions.press = true;
                swatch.focus = self.focus_scope.map(|scope| swatch_focus_id(scope, name));
                // An AT anchor, not a Tab stop.
                swatch.actions.focus = false;
                operation.custom(None, cell, &mut swatch);
                if let (Some(ring), Some(outline)) = (look.outline, outline(look)) {
                    let mut node =
                        decorated_semantics(Some(&format!("swatchSelection_{name}")), &outline);
                    operation.custom(None, cell.expand(ring.outset), &mut node);
                }
            }
        });
    }
}

impl<'a> From<XSwatchRow<'a>> for Element<'a, SwatchEvent> {
    fn from(row: XSwatchRow<'a>) -> Self {
        Element::new(row)
    }
}

#[cfg(test)]
mod tests;
