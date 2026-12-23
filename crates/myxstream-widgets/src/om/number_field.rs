//! `OmNumberField`.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse};
use iced::keyboard::key::Named;
use iced::widget::text::LineHeight;
use iced::widget::{column, container, row, text_input};
use iced::{Background, Border, Color, Element, Event, Font, Length, Padding, Rectangle, Size};

use super::control::{Click, Control, Decoration, KeyPress, Paint, Repeat, Target, faded};
use super::display::Swatch;
use super::field::{
    format_number_draft, has_focus, input_id, intercept, parse_number_draft, round_decimal_places,
    text_size,
};
use super::style_core::ControlScale;
use super::style_fields::FieldState;
use crate::focus::FocusId;
use crate::semantics::{Role, SemanticValue, Semantics};
use crate::text::OmText;
use crate::theme::Skin;

/// The stepper auto-repeat delay and interval.
const REPEAT_DELAY: std::time::Duration = std::time::Duration::from_millis(300);
const REPEAT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

/// A held stepper's hockey-stick curve: one step
/// per repeat for the first second of repeats, then one more step every
/// half second, up to five steps per repeat.
const ACCELERATE_AFTER: std::time::Duration = std::time::Duration::from_secs(1);
const ACCELERATE_EVERY: std::time::Duration = std::time::Duration::from_millis(500);
const MAX_STEPS_PER_REPEAT: usize = 5;

/// The steps one repeat makes once a hold has repeated for `held`.
fn steps_per_repeat(held: std::time::Duration) -> usize {
    let Some(beyond) = held.checked_sub(ACCELERATE_AFTER) else {
        return 1;
    };
    let extra = beyond.as_millis() / ACCELERATE_EVERY.as_millis();
    usize::try_from(extra)
        .map_or(MAX_STEPS_PER_REPEAT, |extra| extra.saturating_add(2))
        .min(MAX_STEPS_PER_REPEAT)
}

/// The value rules of `commit()`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NumberRules {
    pub minimum: f64,
    pub maximum: f64,
    pub step: f64,
    /// `maximumDecimals`; `None` is unrounded.
    pub decimals: Option<usize>,
}

impl Default for NumberRules {
    fn default() -> Self {
        Self {
            minimum: f64::NEG_INFINITY,
            maximum: f64::INFINITY,
            step: 1.0,
            decimals: None,
        }
    }
}

impl NumberRules {
    /// `rounded(candidate)`.
    #[must_use]
    pub fn rounded(self, candidate: f64) -> f64 {
        self.decimals
            .map_or(candidate, |digits| round_decimal_places(candidate, digits))
    }

    /// `commit(candidate)`: the clamped, rounded value to emit, or `None`
    /// when it equals `value` (no emission).
    #[must_use]
    pub fn commit(self, candidate: f64, value: f64) -> Option<f64> {
        let clamped = self.rounded(self.maximum.min(self.minimum.max(candidate)));
        #[expect(
            clippy::float_cmp,
            reason = "`clamped === field.value`: identical numbers emit nothing"
        )]
        let same = clamped == value;
        (!same).then_some(clamped)
    }
}

/// A number field with a 28 px stepper column; the owner holds `value`.
///
/// - ▲/▼ clicks and ↑/↓ (while the text has focus) commit `value ± step`.
/// - Typing edits a draft; Return or losing focus commits the parsed,
///   clamped, rounded number, and a text that is no number reverts.
/// - `changed(value)` is emitted only when the committed value differs.
/// - The frame turns accent and fills while focused, pointer or keyboard
///   (text entry), red while `invalid`; the 2 px
///   ring 1 px outside draws only when `ring_visible` too; no motion.
/// - Escape cancels a typed draft and keeps focus; with no draft it bubbles
///   to the dialogue or app.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the number field's boolean states are independent"
)]
pub struct OmNumberField<'a, Message> {
    value: f64,
    rules: NumberRules,
    skin: &'a Skin,
    app: bool,
    suffix: String,
    display_value: Option<String>,
    /// The owner's `textPadding`; `None` takes the skin's default.
    text_padding: Option<u16>,
    enabled_action: bool,
    invalid: bool,
    error_text: Option<String>,
    accessible_name: Option<String>,
    object_name: Option<String>,
    focus: Option<FocusId>,
    focused: bool,
    ring_visible: bool,
    width: Length,
    on_change: Option<Box<dyn Fn(f64) -> Message + 'a>>,
    on_focus: Option<Message>,
}

impl<Message> std::fmt::Debug for OmNumberField<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmNumberField")
            .field("value", &self.value)
            .field("rules", &self.rules)
            .field("focused", &self.focused)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmNumberField<'a, Message> {
    #[must_use]
    pub fn new(value: f64, skin: &'a Skin) -> Self {
        Self {
            value,
            rules: NumberRules::default(),
            skin,
            app: false,
            suffix: String::new(),
            display_value: None,
            text_padding: None,
            enabled_action: true,
            invalid: false,
            error_text: None,
            accessible_name: None,
            object_name: None,
            focus: None,
            focused: false,
            ring_visible: false,
            width: Length::Fixed(120.0),
            on_change: None,
            on_focus: None,
        }
    }

    #[must_use]
    pub fn rules(mut self, rules: NumberRules) -> Self {
        self.rules = rules;
        self
    }

    #[must_use]
    pub fn app(mut self, app: bool) -> Self {
        self.app = app;
        self
    }

    #[must_use]
    pub fn suffix(mut self, suffix: impl Into<String>) -> Self {
        self.suffix = suffix.into();
        self
    }

    /// A non-editing label for the current numeric value. Once the user
    /// types, the draft is shown and committed with the ordinary rules.
    #[must_use]
    pub fn display_value(mut self, value: impl Into<String>) -> Self {
        self.display_value = Some(value.into());
        self
    }

    #[must_use]
    pub fn text_padding(mut self, padding: u16) -> Self {
        self.text_padding = Some(padding);
        self
    }

    #[must_use]
    pub fn enabled_action(mut self, enabled: bool) -> Self {
        self.enabled_action = enabled;
        self
    }

    #[must_use]
    pub fn invalid(mut self, invalid: bool, error_text: impl Into<String>) -> Self {
        self.invalid = invalid;
        self.error_text = Some(error_text.into());
        self
    }

    #[must_use]
    pub fn accessible_name(mut self, name: impl Into<String>) -> Self {
        self.accessible_name = Some(name.into());
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }

    /// The field's focus identity (its iced input id too) and whether the
    /// app has it focused.
    #[must_use]
    pub fn focus(mut self, id: FocusId, focused: bool) -> Self {
        self.focus = Some(id);
        self.focused = focused;
        self
    }

    /// Whether the keyboard focus ring shows (the app's ring policy): the focus fill and accent edge follow `focused` alone.
    #[must_use]
    pub fn ring_visible(mut self, visible: bool) -> Self {
        self.ring_visible = visible;
        self
    }

    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    #[must_use]
    pub fn on_change(mut self, build: impl Fn(f64) -> Message + 'a) -> Self {
        self.on_change = Some(Box::new(build));
        self
    }

    /// Published when a click gives the text focus.
    #[must_use]
    pub fn on_focus(mut self, message: Message) -> Self {
        self.on_focus = Some(message);
        self
    }
}

#[derive(Clone, Debug)]
enum Edit {
    Input(String),
    Submit,
}

/// How the inner input is styled and identified.
#[derive(Clone, Debug)]
struct InputStyle {
    /// The resolved product font (through the skin's resolver).
    font: Font,
    size: u32,
    leading: f32,
    color: Color,
    selection: Color,
    id: Option<FocusId>,
    enabled: bool,
}

fn input<'a>(style: &InputStyle, text: &str) -> Element<'a, Edit> {
    let color = style.color;
    let selection = style.selection;
    let mut input = text_input("", text)
        .font(style.font)
        .size(text_size(style.size))
        .line_height(LineHeight::Relative(style.leading))
        // The reading's inset is the field's (`text_padding`).
        .padding(Padding::ZERO)
        .align_x(iced::alignment::Horizontal::Right)
        .width(Length::Fill)
        .style(move |_, _| text_input::Style {
            background: Background::Color(Color::TRANSPARENT),
            border: Border::default(),
            icon: color,
            placeholder: Color::TRANSPARENT,
            value: color,
            selection,
        });
    if let Some(id) = &style.id {
        input = input.id(input_id(id));
    }
    if style.enabled {
        input = input.on_input(Edit::Input).on_submit(Edit::Submit);
    }
    input.into()
}

/// The `TextInput` that edits a draft and commits it.
struct NumberInput<'a, Message> {
    value: f64,
    rules: NumberRules,
    suffix: String,
    display_value: Option<String>,
    style: InputStyle,
    input: Element<'a, Edit>,
    semantics: Semantics,
    on_change: Option<Box<dyn Fn(f64) -> Message + 'a>>,
    on_focus: Option<Message>,
}

#[derive(Debug, Default)]
struct NumberState {
    /// The text being edited (`reading.text` with its binding broken).
    draft: Option<String>,
    /// After a revert the text shows `value + suffix`, unrounded.
    reverted: bool,
    focused: bool,
}

impl<Message> NumberInput<'_, Message> {
    fn display(&self, state: &NumberState) -> String {
        // clone: the element owns its own copy.
        state.draft.clone().unwrap_or_else(|| {
            if !state.reverted
                && let Some(display) = &self.display_value
            {
                // clone: the element owns its copy of the configured display label.
                return display.clone();
            }
            let shown = if state.reverted {
                self.value
            } else {
                self.rules.rounded(self.value)
            };
            format!("{}{}", format_number_draft(shown), self.suffix)
        })
    }

    fn rebuild(&mut self, state: &NumberState) {
        let display = self.display(state);
        // clone: the element owns its own copy.
        self.semantics.state.text = Some(display.clone());
        // clone: the element owns its own copy.
        self.semantics.state.display_text = Some(display.clone());
        self.input = input(&self.style, &display);
    }

    fn change(&self, candidate: f64, shell: &mut Shell<'_, Message>) -> bool {
        let Some(next) = self.rules.commit(candidate, self.value) else {
            return false;
        };
        if let Some(build) = &self.on_change {
            shell.publish(build(next));
        }
        true
    }

    /// `onEditingFinished`: parse, then commit or revert.
    fn finish(&self, state: &mut NumberState, shell: &mut Shell<'_, Message>) {
        if state.draft.is_none() && self.display_value.is_some() {
            return;
        }
        let text = self.display(state);
        match parse_number_draft(&text) {
            Some(parsed) => {
                let _ = self.change(parsed, shell);
                state.reverted = false;
            }
            None => state.reverted = true,
        }
        state.draft = None;
    }
}

impl<Message: Clone> Widget<Message, iced::Theme, iced::Renderer> for NumberInput<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<NumberState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(NumberState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.input)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.input));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_ref::<NumberState>();
        let display = self.display(state);
        if self.semantics.state.text.as_deref() != Some(display.as_str()) {
            self.rebuild(state);
        }
        match tree.children.first_mut() {
            Some(child) => self.input.as_widget_mut().layout(child, renderer, limits),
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
        // A leaf node, then the iced input's own focus/text-input hooks so
        // the app's focus operations reach it.
        operation.custom(None, layout.bounds(), &mut self.semantics);
        if let Some(child) = tree.children.first_mut() {
            self.input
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
        let focused = has_focus(&mut self.input, child, layout, renderer);
        // clone: the element owns its own copy.
        let before = tree.state.downcast_ref::<NumberState>().draft.clone();
        // `Keys.onUpPressed`/`onDownPressed` on the focused text input.
        if focused
            && self.style.enabled
            && let Some(direction) =
                KeyPress::from_event(event).and_then(|press| match press.named() {
                    Some(Named::ArrowUp) => Some(1.0),
                    Some(Named::ArrowDown) => Some(-1.0),
                    _ => None,
                })
        {
            if self.change(self.value + direction * self.rules.step, shell) {
                let state = tree.state.downcast_mut::<NumberState>();
                state.draft = None;
                state.reverted = false;
            }
            shell.capture_event();
        } else if focused
            && KeyPress::from_event(event).is_some_and(|press| press.named() == Some(Named::Escape))
            && tree.state.downcast_ref::<NumberState>().draft.is_some()
        {
            let state = tree.state.downcast_mut::<NumberState>();
            state.draft = None;
            state.reverted = false;
            shell.capture_event();
        } else if KeyPress::from_event(event)
            .is_some_and(|press| press.named() == Some(Named::Escape) || press.is_alt_character())
        {
            // With no draft, leave Escape and mnemonic letters to the
            // dialog/application shortcut layer.
        } else {
            let edits = intercept(shell, |inner| {
                self.input.as_widget_mut().update(
                    child, event, layout, cursor, renderer, clipboard, inner, viewport,
                );
            });
            for edit in edits {
                let state = tree.state.downcast_mut::<NumberState>();
                match edit {
                    Edit::Input(text) => {
                        state.draft = Some(text);
                        state.reverted = false;
                    }
                    Edit::Submit => self.finish(state, shell),
                }
            }
        }
        let now_focused = tree
            .children
            .first_mut()
            .is_some_and(|child| has_focus(&mut self.input, child, layout, renderer));
        let state = tree.state.downcast_mut::<NumberState>();
        if state.focused && !now_focused {
            self.finish(state, shell);
        } else if !state.focused
            && now_focused
            && let Some(message) = &self.on_focus
        {
            // clone: each transition publishes the same message.
            shell.publish(message.clone());
        }
        state.focused = now_focused;
        if state.draft != before {
            self.rebuild(state);
            shell.invalidate_layout();
            shell.request_redraw();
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
            self.input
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
                self.input
                    .as_widget()
                    .mouse_interaction(child, layout, cursor, viewport, renderer)
            })
    }
}

impl<'a, Message: Clone + 'a> From<OmNumberField<'a, Message>> for Element<'a, Message> {
    #[expect(
        clippy::too_many_lines,
        reason = "one composition keeps the number field's regions together"
    )]
    fn from(field: OmNumberField<'a, Message>) -> Self {
        let skin = field.skin;
        let enabled = field.enabled_action;
        // The frame turns accent and fills while focused, pointer or
        // keyboard; the ring follows the policy.
        let state = FieldState {
            enabled,
            focused: field.focused,
            shows_ring: field.focused && field.ring_visible,
            invalid: field.invalid,
        };
        let scale = if field.app {
            ControlScale::App
        } else {
            ControlScale::Shell
        };
        let look = skin.style().number_field(skin, state, scale);
        let opacity = look.opacity;
        let height = look.height;
        let style = InputStyle {
            font: skin.font(iced::font::Weight::Normal),
            size: look.text_pixels,
            leading: look.leading,
            color: faded(look.value_ink, opacity),
            selection: faded(look.selection, opacity),
            // clone: the inner input carries the field's focus identity.
            id: field.focus.clone(),
            enabled,
        };
        // clone: semantics and the input each need the field's configured display label.
        let display = field.display_value.clone().unwrap_or_else(|| {
            format!(
                "{}{}",
                format_number_draft(field.rules.rounded(field.value)),
                field.suffix
            )
        });
        let mut input_semantics = Semantics::new("TextInput", Role::TextInput);
        // clone: the element owns its own copy.
        input_semantics.state.text = Some(display.clone());
        // clone: the element owns its own copy.
        input_semantics.state.display_text = Some(display.clone());
        input_semantics.state.enabled = enabled;
        input_semantics.state.active_focus = field.focused;
        // Each stepper commits `value ± n × step` when that changes the
        // value: a click one step, a held stepper's repeat the steps of its
        // curve. Whole steps keep an on-grid value on the grid, and `commit`
        // clamps it to the bounds.
        let stepper_messages = |direction: f64| -> Vec<Message> {
            (1..=MAX_STEPS_PER_REPEAT)
                .map_while(|steps| {
                    let steps = f64::from(u8::try_from(steps).unwrap_or(u8::MAX));
                    field
                        .rules
                        .commit(
                            field.value + direction * steps * field.rules.step,
                            field.value,
                        )
                        .and_then(|next| field.on_change.as_ref().map(|build| build(next)))
                        .filter(|_| enabled)
                })
                .collect()
        };
        let up = stepper_messages(1.0);
        let down = stepper_messages(-1.0);
        let reading = NumberInput {
            value: field.value,
            rules: field.rules,
            suffix: field.suffix,
            display_value: field.display_value,
            input: input(&style, &display),
            style,
            semantics: input_semantics,
            on_change: field.on_change,
            on_focus: field.on_focus,
        };
        // The dividers are children of the faded field (`opacity: 0.45`).
        let divider = faded(look.divider.color, opacity);
        let rule = look.divider.thickness;
        let stepper = |glyph: &'static str, messages: Vec<Message>, upper: bool| {
            let corners = if upper {
                look.stepper_radius.0
            } else {
                look.stepper_radius.1
            };
            let mut glyph_semantics = Semantics::new("Rectangle", Role::Button);
            glyph_semantics.name = Some(glyph.to_owned());
            // One radius is reported; a stepper's is its rounded corner's.
            glyph_semantics.state.radius = Some(f64::from(
                corners
                    .top_left
                    .max(corners.top_right)
                    .max(corners.bottom_right)
                    .max(corners.bottom_left),
            ));
            glyph_semantics.actions.press = !messages.is_empty();
            let mark = container(
                // The stepper control fades its ink once for 0.45.
                OmText::new(glyph, skin)
                    .pixels(look.stepper_glyph_pixels)
                    .color(look.stepper_ink.rest)
                    .inherit_ink(),
            )
            .center(Length::Fill);
            let mut face = column![mark].height(Length::Fill);
            if upper {
                face = face.push(Swatch::new(Length::Fill, rule, divider));
            }
            Control::new(
                glyph_semantics,
                row![Swatch::new(rule, Length::Fill, divider), face].height(Length::FillPortion(1)),
            )
            .semantic_fill()
            .decoration(
                Decoration::fill(
                    Target::Whole,
                    Paint::Hover {
                        rest: look.stepper_fill.rest,
                        hover: look.stepper_fill.hover,
                    },
                )
                .corners(corners)
                .tween(look.stepper_fill.tween_ms),
            )
            .motion(skin.motion())
            .opacity(opacity)
            .ink(Paint::Hover {
                rest: look.stepper_ink.rest,
                hover: look.stepper_ink.hover,
            })
            .repeat(Repeat::new(REPEAT_DELAY, REPEAT_INTERVAL).accelerated(steps_per_repeat))
            .on_click((!messages.is_empty()).then_some(Click::Steps(messages)))
        };
        // `height: floor(parent.height / 2)` above the rest, inside the
        // column's inset from the edge.
        let inset = look.stepper_inset;
        let inner = height - 2.0 * inset;
        let upper_height = (inner / 2.0).floor();
        let steps = column![
            container(stepper("▲", up, true)).height(upper_height),
            container(stepper("▼", down, false)).height(inner - upper_height),
        ]
        .width(look.stepper_width)
        .height(Length::Fill);
        let text_padding = field.text_padding.map_or(look.text_padding, f32::from);
        let body = row![
            container(Element::new(reading))
                .padding(Padding::default().left(text_padding).right(text_padding))
                .width(Length::Fill)
                .center_y(Length::Fill),
            container(steps).padding(Padding::default().top(inset).right(inset).bottom(inset)),
        ]
        .height(height)
        .width(field.width);

        let mut semantics = Semantics::new("OmNumberField", Role::SpinButton);
        semantics.object_name = field.object_name;
        semantics.name = field.accessible_name;
        semantics.description = field.error_text.filter(|_| field.invalid);
        semantics.state.value = Some(SemanticValue::Number(field.value));
        semantics.state.radius = Some(f64::from(look.radius.top_left));
        semantics.state.opacity = f64::from(opacity);
        semantics.state.active_focus = field.focused;
        semantics.focus = field.focus;
        semantics.actions.focus = enabled;
        semantics.actions.increment = enabled;
        semantics.actions.decrement = enabled;
        semantics.actions.set_value = enabled;
        let mut control = Control::new(semantics, body)
            .semantic_fill()
            .decoration(
                Decoration::fill(Target::Whole, Paint::Fixed(look.fill))
                    .border(look.edge.width, look.edge.color)
                    .corners(look.radius),
            )
            .opacity(opacity);
        if let Some(ring) = &look.ring {
            control = control.ring(Decoration::ring_styled(Target::Whole, ring));
        }
        control.into()
    }
}

#[cfg(test)]
mod tests;
