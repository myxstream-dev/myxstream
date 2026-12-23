//! Support shared by the text fields: focus-transition reporting around an
//! iced `text_input`/`text_editor`, shell interception for widgets that keep
//! an edit draft, and number formatting and parsing for `OmNumberField`.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, operation, tree};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::{Element, Event, Length, Pixels, Rectangle, Size, Vector};

use crate::focus::FocusId;

/// A field style's text size (`font.pixelSize`) as the pixels iced's
/// inputs take.
pub(crate) fn text_size(pixels: u32) -> Pixels {
    Pixels(f32::from(u16::try_from(pixels).unwrap_or(u16::MAX)))
}

/// The iced widget id of the text input or editor inside a field focused as
/// `id`: the app focuses it with `iced::widget::operation::focus(input_id(id))`
/// and unfocuses with `operation::unfocus()` when its `FocusModel` moves
/// focus elsewhere.
#[must_use]
pub fn input_id(id: &FocusId) -> iced::widget::Id {
    // clone: the iced id owns its string.
    iced::widget::Id::from(id.0.clone())
}

/// Whether anything focusable in a subtree has iced focus.
#[derive(Debug, Default)]
struct FocusProbe {
    focused: bool,
}

impl Operation for FocusProbe {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn focusable(
        &mut self,
        _id: Option<&iced::widget::Id>,
        _bounds: Rectangle,
        state: &mut dyn operation::Focusable,
    ) {
        self.focused |= state.is_focused();
    }
}

/// Whether the iced input in `element` currently has focus.
pub(crate) fn has_focus<M>(
    element: &mut Element<'_, M>,
    tree: &mut Tree,
    layout: Layout<'_>,
    renderer: &iced::Renderer,
) -> bool {
    let mut probe = FocusProbe::default();
    element
        .as_widget_mut()
        .operate(tree, layout, renderer, &mut probe);
    probe.focused
}

/// Reports focus transitions of the iced input inside its content: gaining
/// focus (a click) publishes `on_focus` so the app's focus model follows;
/// losing it publishes `on_blur`, which finishes the edit.
pub(crate) struct FocusWatch<'a, Message> {
    content: Element<'a, Message>,
    on_focus: Option<Message>,
    on_blur: Option<Message>,
}

impl<'a, Message> FocusWatch<'a, Message> {
    pub(crate) fn new(
        content: impl Into<Element<'a, Message>>,
        on_focus: Option<Message>,
        on_blur: Option<Message>,
    ) -> Self {
        Self {
            content: content.into(),
            on_focus,
            on_blur,
        }
    }
}

#[derive(Debug, Default)]
struct WatchState {
    focused: bool,
}

impl<Message: Clone> Widget<Message, iced::Theme, iced::Renderer> for FocusWatch<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<WatchState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(WatchState::default())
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
        match tree.children.first_mut() {
            Some(child) => self.content.as_widget_mut().layout(child, renderer, limits),
            None => layout::Node::new(Size::ZERO),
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
        let Some(child) = tree.children.first_mut() else {
            return;
        };
        // iced's inputs unfocus themselves on Escape and swallow it; the
        // field must leave it to the dialogue or the app, so it bubbles past
        // the field.
        let pass_through = super::control::KeyPress::from_event(event).is_some_and(|press| {
            press.named() == Some(iced::keyboard::key::Named::Escape) || press.is_alt_character()
        });
        if !pass_through {
            self.content.as_widget_mut().update(
                child, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }
        // Focus can also move between events (the app's focus operations),
        // so the transition is detected against the last observed state.
        let focused = has_focus(&mut self.content, child, layout, renderer);
        let state = tree.state.downcast_mut::<WatchState>();
        if focused != state.focused {
            state.focused = focused;
            let message = if focused {
                &self.on_focus
            } else {
                &self.on_blur
            };
            if let Some(message) = message {
                // clone: each transition publishes the same message.
                shell.publish(message.clone());
            }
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
        tree.children
            .first()
            .map_or(mouse::Interaction::None, |child| {
                self.content
                    .as_widget()
                    .mouse_interaction(child, layout, cursor, viewport, renderer)
            })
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
        self.content
            .as_widget_mut()
            .overlay(child, layout, renderer, viewport, translation)
    }
}

impl<'a, Message: Clone + 'a> From<FocusWatch<'a, Message>> for Element<'a, Message> {
    fn from(watch: FocusWatch<'a, Message>) -> Self {
        Self::new(watch)
    }
}

/// Runs a child that publishes `Inner` messages and returns them, merging
/// everything else (capture, redraw, layout, input method) into `shell`.
pub(crate) fn intercept<Inner, Outer>(
    shell: &mut Shell<'_, Outer>,
    run: impl FnOnce(&mut Shell<'_, Inner>),
) -> Vec<Inner> {
    let mut local = Vec::new();
    let (status, redraw, layout_invalid, widgets_invalid, input_method) = {
        let mut inner = Shell::new(&mut local);
        run(&mut inner);
        (
            inner.event_status(),
            inner.redraw_request(),
            inner.is_layout_invalid(),
            inner.are_widgets_invalid(),
            // clone: the inner shell's request outlives it in the outer one.
            inner.input_method().clone(),
        )
    };
    if status == iced::event::Status::Captured {
        shell.capture_event();
    }
    shell.request_redraw_at(redraw);
    if layout_invalid {
        shell.invalidate_layout();
    }
    if widgets_invalid {
        shell.invalidate_widgets();
    }
    shell.request_input_method(&input_method);
    local
}

/// Rounds a binary value to the given number of decimal places. Exact
/// ties round away from zero.
#[must_use]
pub fn round_decimal_places(value: f64, digits: usize) -> f64 {
    if !value.is_finite() || value.abs() >= 1e21 {
        return value;
    }
    // Every f64 has an exact decimal expansion within 1100 fraction digits.
    let exact = format!("{:.1100}", value.abs());
    let Some((whole, fraction)) = exact.split_once('.') else {
        return value;
    };
    let kept = fraction.get(..digits).unwrap_or(fraction);
    let round_up = fraction
        .as_bytes()
        .get(digits)
        .is_some_and(|digit| *digit >= b'5');
    let magnitude: f64 = format!("{whole}.{kept}").parse().unwrap_or(value.abs());
    let step = 10_f64
        .powi(i32::try_from(digits).unwrap_or(i32::MAX))
        .recip();
    let rounded = if round_up {
        // Re-parse the decimal sum so the result is the nearest double of
        // the decimal string.
        format!("{:.digits$}", magnitude + step)
            .parse()
            .unwrap_or(magnitude + step)
    } else {
        magnitude
    };
    if value.is_sign_negative() && rounded != 0.0 {
        -rounded
    } else {
        rounded
    }
}

/// The shortest round-trip decimal, with exponents outside `[1e-6, 1e21)` in magnitude.
#[must_use]
pub fn format_number_draft(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if value == 0.0 {
        return "0".to_owned();
    }
    let magnitude = value.abs();
    if (1e-6..1e21).contains(&magnitude) {
        // Values in this range use decimal notation.
        return format!("{value}");
    }
    let exponent = format!("{value:e}");
    match exponent.split_once('e') {
        Some((mantissa, power)) if !power.starts_with('-') => format!("{mantissa}e+{power}"),
        _ => exponent,
    }
}

/// Keeps ASCII digits, decimal points and minus signs, then parses the result.
/// Empty and invalid results revert the draft.
#[must_use]
pub fn parse_number_draft(text: &str) -> Option<f64> {
    let kept: String = text
        .chars()
        .filter(|character| character.is_ascii_digit() || matches!(character, '.' | '-'))
        .collect();
    if kept.is_empty() {
        return None;
    }
    // StrDecimalLiteral without exponent: `-?(\d+\.?\d*|\.\d+)`.
    let unsigned = kept.strip_prefix('-').unwrap_or(&kept);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let digits = |part: &str| part.chars().all(|character| character.is_ascii_digit());
    let valid = digits(whole)
        && digits(fraction)
        && (!whole.is_empty() || !fraction.is_empty())
        && unsigned.matches('.').count() <= 1;
    if !valid {
        return None;
    }
    kept.parse::<f64>().ok().filter(|number| number.is_finite())
}

#[cfg(test)]
mod tests;
