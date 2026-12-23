//! `OmTextInput` and the multi-line
//! `XTextAreaField`.
//!
//! Text entry is iced's own `text_input`/`text_editor`, which bring IME
//! preedit and commit; these widgets style them from the
//! tokens, report the captured semantics and turn focus loss into
//! `editingFinished`/`committed`.

use std::borrow::Cow;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell, mouse};
use iced::widget::text::LineHeight;
use iced::widget::text_editor::{self, Action, Content};
use iced::widget::{Space, column, container, stack, text_editor as editor_widget, text_input};
use iced::{Background, Border, Color, Element, Event, Length, Padding, Rectangle};

use super::chip::Decorated;
use super::control::{Control, Decoration, KeyPress, Paint, Target, faded};
use super::field::{FocusWatch, has_focus, input_id, intercept, text_size};
use super::style_fields::FieldState;
use crate::focus::FocusId;
use crate::semantics::{Role, SemanticWidget, Semantics};
use crate::style::Edges;
use crate::text::{Align, OmText, TextRole};
use crate::theme::Skin;

/// A single-line field. The owner holds `text`.
///
/// - Clicking focuses it (iced's input); the app learns through `on_focus`
///   and keeps its focus model in step.
/// - Every user edit emits `edited(text)`; Return/Enter emits
///   `accepted(text)`; losing focus emits `editingFinished(text)`.
/// - Escape cancels the current edit and retains focus; the next Escape
///   bubbles to the dialogue or app. [`Self::live`] fields instead let the
///   first Escape bubble because every edit has already been applied.
/// - The placeholder is drawn in `textDisabled` while the text is empty; the
///   box (or, `quiet`, the bottom rule) turns accent while focused and red
///   when `invalid`, with a 2 px ring 1 px outside.
/// - 31 px tall, 160 px wide by default.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the text input's boolean states are independent"
)]
pub struct OmTextInput<'a, Message> {
    text: Cow<'a, str>,
    placeholder: Cow<'a, str>,
    skin: &'a Skin,
    quiet: bool,
    scale: crate::style::ControlScale,
    inset: Option<f32>,
    invalid: bool,
    enabled_action: bool,
    accessible_name: Option<String>,
    error_text: Option<String>,
    object_name: Option<String>,
    focus: Option<FocusId>,
    focused: bool,
    ring_visible: bool,
    live: bool,
    pass_horizontal_arrows: bool,
    width: Length,
    on_edit: Option<Box<dyn Fn(String) -> Message + 'a>>,
    on_accept: Option<Box<dyn Fn(String) -> Message + 'a>>,
    on_editing_finished: Option<Box<dyn Fn(String) -> Message + 'a>>,
    on_focus: Option<Message>,
}

impl<Message> std::fmt::Debug for OmTextInput<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmTextInput")
            .field("text", &self.text)
            .field("placeholder", &self.placeholder)
            .field("focused", &self.focused)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmTextInput<'a, Message> {
    #[must_use]
    pub fn new(text: impl Into<Cow<'a, str>>, skin: &'a Skin) -> Self {
        Self {
            text: text.into(),
            placeholder: Cow::Borrowed(""),
            skin,
            quiet: false,
            scale: crate::style::ControlScale::Shell,
            inset: None,
            invalid: false,
            enabled_action: true,
            accessible_name: None,
            error_text: None,
            object_name: None,
            focus: None,
            focused: false,
            ring_visible: false,
            live: false,
            pass_horizontal_arrows: false,
            width: Length::Fixed(160.0),
            on_edit: None,
            on_accept: None,
            on_editing_finished: None,
            on_focus: None,
        }
    }

    #[must_use]
    pub fn placeholder(mut self, placeholder: impl Into<Cow<'a, str>>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// The search-row variant: a bottom rule with no box or default inset.
    #[must_use]
    pub fn quiet(mut self, quiet: bool) -> Self {
        self.quiet = quiet;
        self
    }

    /// Uses the standard app field's horizontal inset at the current control scale.
    #[must_use]
    pub fn app_inset(mut self) -> Self {
        self.inset = Some(self.skin.controls().padding_x_app);
        self
    }

    #[must_use]
    pub fn app(mut self, app: bool) -> Self {
        self.scale = if app {
            crate::style::ControlScale::App
        } else {
            crate::style::ControlScale::Shell
        };
        self
    }

    #[must_use]
    pub fn invalid(mut self, invalid: bool, error_text: impl Into<String>) -> Self {
        self.invalid = invalid;
        self.error_text = Some(error_text.into());
        self
    }

    #[must_use]
    pub fn enabled_action(mut self, enabled: bool) -> Self {
        self.enabled_action = enabled;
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

    /// The field's focus identity (also its iced input id, [`input_id`]) and
    /// whether the app has it focused.
    #[must_use]
    pub fn focus(mut self, id: FocusId, focused: bool) -> Self {
        self.focus = Some(id);
        self.focused = focused;
        self
    }

    /// Whether the keyboard focus ring shows (the app's ring policy): the
    /// 2 px ring draws iff `focused &&
    /// ring_visible`. Like `:focus` on a browser input, the focus fill and
    /// accent edge follow `focused` alone, pointer or keyboard.
    #[must_use]
    pub fn ring_visible(mut self, visible: bool) -> Self {
        self.ring_visible = visible;
        self
    }

    /// Marks a live-applied field. Escape leaves the field without
    /// publishing a compensating edit, so the owning editor can handle it.
    /// Fields with an explicit accept step retain the default cancel/revert
    /// behaviour.
    #[must_use]
    pub fn live(mut self) -> Self {
        self.live = true;
        self
    }

    /// Leaves Left and Right for the owning key router instead of moving
    /// the caret. Used by search fields whose result grid owns horizontal
    /// navigation.
    #[must_use]
    pub fn pass_horizontal_arrows(mut self, pass: bool) -> Self {
        self.pass_horizontal_arrows = pass;
        self
    }

    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    #[must_use]
    pub fn on_edit(mut self, build: impl Fn(String) -> Message + 'a) -> Self {
        self.on_edit = Some(Box::new(build));
        self
    }

    #[must_use]
    pub fn on_accept(mut self, build: impl Fn(String) -> Message + 'a) -> Self {
        self.on_accept = Some(Box::new(build));
        self
    }

    #[must_use]
    pub fn on_editing_finished(mut self, build: impl Fn(String) -> Message + 'a) -> Self {
        self.on_editing_finished = Some(Box::new(build));
        self
    }

    /// Published when a click gives the field focus.
    #[must_use]
    pub fn on_focus(mut self, message: Message) -> Self {
        self.on_focus = Some(message);
        self
    }
}

/// The single-line input's own messages, turned into the owner's by
/// [`TextHost`].
#[derive(Clone, Debug)]
enum Edit {
    Input(String),
    Submit,
}

/// Turns the inner iced input's edits into `edited`/`accepted`/
/// `editingFinished`, built from the last edited value rather than the text
/// the view was built with: an edit and Return in one event batch accept
/// the edit. Also reports focus transitions and
/// makes the first Escape cancel a pending edit, then lets Escape bubble.
struct TextHost<'a, Message> {
    input: Element<'a, Edit>,
    view_text: String,
    on_edit: Option<Box<dyn Fn(String) -> Message + 'a>>,
    on_accept: Option<Box<dyn Fn(String) -> Message + 'a>>,
    on_finished: Option<Box<dyn Fn(String) -> Message + 'a>>,
    on_focus: Option<Message>,
    pass_horizontal_arrows: bool,
    live: bool,
}

#[derive(Debug, Default)]
struct HostState {
    /// The owner's text this state last saw; a new one resets `latest`.
    seen: Option<String>,
    /// The last edited value since the owner's text last changed.
    latest: Option<String>,
    /// The owner's value when this editing session began.
    baseline: Option<String>,
    focused: bool,
}

impl<Message: Clone> Widget<Message, iced::Theme, iced::Renderer> for TextHost<'_, Message> {
    fn tag(&self) -> iced::advanced::widget::tree::Tag {
        iced::advanced::widget::tree::Tag::of::<HostState>()
    }

    fn state(&self) -> iced::advanced::widget::tree::State {
        iced::advanced::widget::tree::State::new(HostState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.input)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.input));
    }

    fn size(&self) -> iced::Size<Length> {
        self.input.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        match tree.children.first_mut() {
            Some(child) => self.input.as_widget_mut().layout(child, renderer, limits),
            None => layout::Node::new(iced::Size::ZERO),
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
        let state = tree.state.downcast_mut::<HostState>();
        if state.seen.as_deref() != Some(self.view_text.as_str()) {
            let owner_caught_up = state.latest.as_deref() == Some(self.view_text.as_str());
            // clone: the state remembers the owner's text it has seen.
            state.seen = Some(self.view_text.clone());
            if !owner_caught_up {
                state.latest = None;
                state.baseline = None;
            }
        }
        let escape = KeyPress::from_event(event)
            .is_some_and(|press| press.named() == Some(iced::keyboard::key::Named::Escape));
        let pending_edit = state
            .baseline
            .as_deref()
            .is_some_and(|baseline| current(state, &self.view_text) != baseline);
        if escape && state.focused && pending_edit && !self.live {
            // clone: cancellation needs an owned baseline while the host state is updated.
            let baseline = state.baseline.clone().unwrap_or_default();
            if let Some(build) = &self.on_edit {
                // clone: the owner message and widget state both retain the restored text.
                shell.publish(build(baseline.clone()));
            }
            state.latest = Some(baseline);
            shell.capture_event();
        }
        // iced's input unfocuses itself on Escape and swallows it. A pending
        // edit was handled above; otherwise leave it to the owning router.
        let pass_through = escape
            || KeyPress::from_event(event).is_some_and(|press| {
                press.is_alt_character()
                    || (self.pass_horizontal_arrows
                        && matches!(
                            press.named(),
                            Some(
                                iced::keyboard::key::Named::ArrowLeft
                                    | iced::keyboard::key::Named::ArrowRight
                            )
                        ))
            });
        let edits = if pass_through {
            Vec::new()
        } else {
            intercept(shell, |inner| {
                self.input.as_widget_mut().update(
                    child, event, layout, cursor, renderer, clipboard, inner, viewport,
                );
            })
        };
        let focused = has_focus(&mut self.input, child, layout, renderer);
        let state = tree.state.downcast_mut::<HostState>();
        for edit in edits {
            match edit {
                Edit::Input(text) => {
                    // clone: the first edit preserves the owner's rendered text as the cancel baseline.
                    state.baseline.get_or_insert_with(|| self.view_text.clone());
                    if let Some(build) = &self.on_edit {
                        // clone: the owner's message and the state each keep the edit.
                        shell.publish(build(text.clone()));
                    }
                    state.latest = Some(text);
                }
                Edit::Submit => {
                    if let Some(build) = &self.on_accept {
                        shell.publish(build(current(state, &self.view_text)));
                    }
                    state.baseline = Some(current(state, &self.view_text));
                }
            }
        }
        if focused != state.focused {
            state.focused = focused;
            if focused {
                if let Some(message) = &self.on_focus {
                    // clone: each focus gain publishes the same message.
                    shell.publish(message.clone());
                }
            } else {
                if let Some(build) = &self.on_finished {
                    shell.publish(build(current(state, &self.view_text)));
                }
                state.baseline = None;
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

/// The value the payloads carry: the last edit, else the owner's text.
fn current(state: &HostState, view_text: &str) -> String {
    state.latest.as_deref().unwrap_or(view_text).to_owned()
}

impl<'a, Message: Clone + 'a> From<OmTextInput<'a, Message>> for Element<'a, Message> {
    #[expect(
        clippy::too_many_lines,
        reason = "one composition keeps the text input's regions together"
    )]
    fn from(field: OmTextInput<'a, Message>) -> Self {
        let skin = field.skin;
        let enabled = field.enabled_action;
        // Text entry shows focus whenever it has it;
        // only the ring follows the keyboard ring policy.
        let state = FieldState {
            enabled,
            focused: field.focused,
            shows_ring: field.focused && field.ring_visible,
            invalid: field.invalid,
        };
        let style = skin
            .style()
            .text_field(skin, state, field.quiet, field.scale);
        let opacity = style.opacity;
        let text = field.text.to_string();
        let value_color = faded(style.value_ink, opacity);
        let selection = faded(style.selection, opacity);
        let mut input = text_input("", &text)
            .font(skin.font(iced::font::Weight::Normal))
            .size(text_size(style.text_pixels))
            .line_height(LineHeight::Relative(style.leading))
            // The surrounding container insets both the input and the placeholder.
            .padding(Padding::ZERO)
            .width(Length::Fill)
            .style(move |_, _| text_input::Style {
                background: Background::Color(Color::TRANSPARENT),
                border: Border::default(),
                icon: value_color,
                placeholder: Color::TRANSPARENT,
                value: value_color,
                selection,
            });
        if let Some(id) = &field.focus {
            input = input.id(input_id(id));
        }
        // An iced input without `on_input` is read-only: the owner that holds
        // the text supplies `on_edit` (`enabled: actionEnabled` otherwise).
        // The host turns these into the owner's messages.
        if enabled && field.on_edit.is_some() {
            input = input.on_input(Edit::Input).on_submit(Edit::Submit);
        }
        // The placeholder `OmText` lives inside the input, shown while the
        // text is empty.
        let placeholder: Element<'a, Edit> = if text.is_empty() {
            // clone: a `Cow` clone re-borrows (or copies a short label) for the text node.
            OmText::new(field.placeholder.clone(), skin)
                .pixels(style.text_pixels)
                .leading(style.leading)
                .color(style.placeholder_ink)
                .opacity(opacity)
                .into()
        } else {
            Space::new().into()
        };
        let mut input_semantics = Semantics::new("TextInput", Role::TextInput);
        // clone: the semantics and the messages each own the field's text.
        input_semantics.state.text = Some(text.clone());
        // clone: the semantics and the messages each own the field's text.
        input_semantics.state.display_text = Some(text.clone());
        input_semantics.state.placeholder = Some(field.placeholder.to_string());
        input_semantics.state.enabled = enabled;
        input_semantics.state.active_focus = field.focused;
        input_semantics.state.clip = true;
        // The `TextInput` node is the text line itself, centred in the box,
        // with its placeholder inside it, as the captured tree reports it.
        let input_node = container(SemanticWidget::new(
            input_semantics,
            stack![input, placeholder].width(Length::Fill),
        ))
        .center_y(Length::Fill);
        let watched = Element::new(TextHost {
            input: input_node.into(),
            // clone: the host compares the owner's text with what was typed.
            view_text: text.clone(),
            on_edit: field.on_edit,
            on_accept: field.on_accept,
            on_finished: field.on_editing_finished,
            on_focus: field.on_focus,
            pass_horizontal_arrows: field.pass_horizontal_arrows,
            live: field.live,
        });
        let height = style.height;
        let inset = field.inset.unwrap_or(style.inset);
        let padding = Padding::ZERO.left(inset).right(inset);
        let body: Element<'a, Message> = if let Some(rule) = style.underline {
            // The quiet rule is a bottom edge of the box (painted with the
            // other decorations); the text line keeps the rows above it.
            column![
                container(watched)
                    .padding(padding)
                    .height(height - rule.width)
                    .width(Length::Fill),
                Space::new().width(Length::Fill).height(rule.width),
            ]
            .width(field.width)
            .into()
        } else {
            container(watched)
                .padding(padding)
                .height(height)
                .width(field.width)
                .into()
        };

        let mut semantics = Semantics::new("OmTextInput", Role::TextInput);
        semantics.object_name = field.object_name;
        semantics.name = Some(
            field
                .accessible_name
                .unwrap_or_else(|| field.placeholder.to_string()),
        );
        semantics.description = field.error_text.filter(|_| field.invalid);
        semantics.state.text = Some(text);
        semantics.state.radius = Some(f64::from(style.radius.top_left));
        semantics.state.opacity = f64::from(opacity);
        semantics.state.active_focus = field.focused;
        semantics.focus = field.focus;
        semantics.actions.focus = enabled;
        semantics.actions.set_value = enabled;
        let mut decoration = Decoration::fill(
            Target::Whole,
            Paint::Hover {
                rest: style.fill.rest,
                hover: style.fill.hover,
            },
        )
        .corners(style.radius)
        .tween(style.fill.tween_ms);
        if let Some(edge) = style.edge {
            decoration = decoration.border(edge.width, edge.color);
        }
        if let Some(rule) = style.underline {
            decoration = decoration.edges(Edges {
                bottom: Some(rule),
                ..Edges::NONE
            });
        }
        let mut control = Control::new(semantics, body)
            .semantic_fill()
            .decoration(decoration)
            .motion(skin.motion())
            .opacity(opacity);
        if let Some(ring) = &style.ring {
            control = control.ring(Decoration::ring_styled(Target::Whole, ring));
        }
        control.into()
    }
}

/// Multi-line text for built-in action settings (the Text action): the
/// owner holds the iced editor [`Content`] and applies its actions.
///
/// Shows `N / limit` under the text, red once over the limit, or `N / -`
/// without one (N counts Unicode scalars); the box is
/// at least 72 px, radius 4, accent while focused; the placeholder shows
/// while empty and unfocused; losing focus emits `committed(text)`.
pub struct XTextAreaField<'a, Message> {
    content: &'a Content,
    skin: &'a Skin,
    placeholder: Cow<'a, str>,
    limit: usize,
    counter: bool,
    invalid: Option<String>,
    enabled_action: bool,
    accessible_name: String,
    focus: Option<FocusId>,
    focused: bool,
    on_action: Option<Box<dyn Fn(Action) -> Message + 'a>>,
    on_commit: Option<Box<dyn Fn(String) -> Message + 'a>>,
    on_focus: Option<Message>,
}

impl<Message> std::fmt::Debug for XTextAreaField<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("XTextAreaField")
            .field("limit", &self.limit)
            .field("focused", &self.focused)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> XTextAreaField<'a, Message> {
    #[must_use]
    pub fn new(content: &'a Content, skin: &'a Skin) -> Self {
        Self {
            content,
            skin,
            placeholder: Cow::Borrowed(""),
            limit: 0,
            counter: true,
            invalid: None,
            enabled_action: true,
            accessible_name: "Text".to_owned(),
            focus: None,
            focused: false,
            on_action: None,
            on_commit: None,
            on_focus: None,
        }
    }

    #[must_use]
    pub fn placeholder(mut self, placeholder: impl Into<Cow<'a, str>>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// The character limit; 0 is unlimited.
    #[must_use]
    pub fn limit(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }

    /// Whether the `N / limit` counter line shows (default true). The
    /// schema `lines` editor hides it without a `maxLength`.
    #[must_use]
    pub fn counter(mut self, counter: bool) -> Self {
        self.counter = counter;
        self
    }

    #[must_use]
    pub fn invalid(mut self, invalid: bool, error_text: impl Into<String>) -> Self {
        self.invalid = invalid.then(|| error_text.into());
        self
    }

    #[must_use]
    pub fn enabled_action(mut self, enabled: bool) -> Self {
        self.enabled_action = enabled;
        self
    }

    #[must_use]
    pub fn accessible_name(mut self, name: impl Into<String>) -> Self {
        self.accessible_name = name.into();
        self
    }

    #[must_use]
    pub fn focus(mut self, id: FocusId, focused: bool) -> Self {
        self.focus = Some(id);
        self.focused = focused;
        self
    }

    /// Editor actions for the owner to apply to its [`Content`].
    #[must_use]
    pub fn on_action(mut self, build: impl Fn(Action) -> Message + 'a) -> Self {
        self.on_action = Some(Box::new(build));
        self
    }

    #[must_use]
    pub fn on_commit(mut self, build: impl Fn(String) -> Message + 'a) -> Self {
        self.on_commit = Some(Box::new(build));
        self
    }

    #[must_use]
    pub fn on_focus(mut self, message: Message) -> Self {
        self.on_focus = Some(message);
        self
    }
}

impl<'a, Message: Clone + 'a> From<XTextAreaField<'a, Message>> for Element<'a, Message> {
    fn from(field: XTextAreaField<'a, Message>) -> Self {
        let skin = field.skin;
        // Text entry: the accent edge follows focus, pointer or keyboard
        // The area has no ring and never fades:
        // a disabled area is read-only.
        let state = FieldState {
            enabled: field.enabled_action,
            focused: field.focused,
            shows_ring: false,
            invalid: field.invalid.is_some(),
        };
        let style = skin.style().text_area(skin, state);
        let text = field.content.text();
        let length = text.chars().count();
        let (value, selection) = (style.value_ink, style.selection);
        let mut editor = editor_widget(field.content)
            .font(skin.font(iced::font::Weight::Normal))
            .size(text_size(style.text_pixels))
            .padding(style.padding)
            .min_height(style.min_height)
            .style(move |_, _| text_editor::Style {
                background: Background::Color(Color::TRANSPARENT),
                border: Border::default(),
                placeholder: Color::TRANSPARENT,
                value,
                selection,
            });
        if let Some(id) = &field.focus {
            editor = editor.id(input_id(id));
        }
        if field.enabled_action
            && let Some(build) = field.on_action
        {
            editor = editor.on_action(build);
        }
        let placeholder: Element<'a, Message> = if text.is_empty() && !field.focused {
            container(
                // clone: a `Cow` clone re-borrows (or copies a short label) for the text node.
                OmText::new(field.placeholder.clone(), skin).color(style.placeholder_ink),
            )
            .padding(style.padding)
            .into()
        } else {
            Space::new().into()
        };
        let mut editor_semantics = Semantics::new("TextEdit", Role::TextInput);
        editor_semantics.object_name = Some("textAreaEditor".to_owned());
        // clone: the list and the menu each report the name.
        editor_semantics.name = Some(field.accessible_name.clone());
        // clone: the semantics and the messages each own the field's text.
        editor_semantics.state.text = Some(text.clone());
        editor_semantics.state.active_focus = field.focused;
        // The box paints under the editor, as a styled container's
        // background does.
        let editor_box = Decorated::new(
            container(SemanticWidget::new(
                editor_semantics,
                stack![editor, placeholder],
            ))
            .width(Length::Fill),
            style.frame,
        );
        // clone: the semantics and the messages each own the field's text.
        let committed = field.on_commit.as_ref().map(|build| build(text.clone()));
        let watched = FocusWatch::new(editor_box, field.on_focus, committed);
        let limit = if field.limit > 0 {
            field.limit.to_string()
        } else {
            "-".to_owned()
        };
        let over = field.limit > 0 && length > field.limit;
        let counter = OmText::new(format!("{length} / {limit}"), skin)
            .role(TextRole::BodySmall)
            .color(if over {
                style.counter_over_ink
            } else {
                style.counter_ink
            })
            .object_name("textAreaCounter")
            .width(Length::Fill)
            .align(Align::Right);
        let mut semantics = Semantics::new("XTextAreaField", Role::TextInput);
        semantics.name = Some(field.accessible_name);
        semantics.state.text = Some(text);
        semantics.description = field.invalid;
        semantics.focus = field.focus;
        semantics.actions.focus = field.enabled_action;
        let body = if field.counter {
            column![watched, counter]
        } else {
            column![watched]
        };
        SemanticWidget::new(
            semantics,
            body.spacing(style.counter_gap).width(Length::Fill),
        )
        .into()
    }
}

#[cfg(test)]
mod tests;
