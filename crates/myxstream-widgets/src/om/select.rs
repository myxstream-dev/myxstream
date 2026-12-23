//! `OmSelect` supplies the trigger. Its menu
//! is an [`OmMenu`](super::OmMenu) the app opens in the overlay stack with
//! [`OmSelect::menu_rows`] and the anchor the trigger publishes.

use std::borrow::Cow;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::keyboard::key::Named;
use iced::widget::{column, container, row};
use iced::{Alignment, Color, Element, Event, Length, Padding, Rectangle, Size, Vector};

use super::chip::OmChip;
use super::control::{Click, Control, Decoration, KeyOutcome, Target};
use super::menu::{IconStatus, MenuRow};
use super::style_controls::{SelectState, SelectStyle};
use crate::focus::FocusId;
use crate::semantics::{Role, SemanticValue, SemanticWidget, Semantics};
use crate::style::ChipKind;
use crate::text::{Align, Elide, OmText};
use crate::theme::Skin;

/// The trigger's layout floor: its implicit width is at least 160 px.
pub(crate) const MIN_WIDTH: f32 = 160.0;

/// One entry of `options`: `{value, label | text, icon | glyph, iconStatus}`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SelectOption<'a> {
    pub value: Cow<'a, str>,
    pub label: Cow<'a, str>,
    pub icon: Cow<'a, str>,
    pub icon_status: IconStatus,
    pub description: Cow<'a, str>,
    pub enabled: bool,
}

impl<'a> SelectOption<'a> {
    #[must_use]
    pub fn new(value: impl Into<Cow<'a, str>>, label: impl Into<Cow<'a, str>>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            enabled: true,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn icon(mut self, icon: impl Into<Cow<'a, str>>, status: IconStatus) -> Self {
        self.icon = icon.into();
        self.icon_status = status;
        self
    }

    #[must_use]
    pub fn description(mut self, description: impl Into<Cow<'a, str>>) -> Self {
        self.description = description.into();
        self
    }

    #[must_use]
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

/// A select trigger; the owner holds `value` and whether the menu is open.
///
/// - A click on the trigger focuses the select and toggles its menu: it
///   publishes `on_focus`, then `on_open(trigger bounds)` or `on_close`.
/// - Return/Enter/Space/↓ open the menu while focused.
/// - The trigger fills on hover, while open, or while showing focus
///   (`focused && ring_visible`) and paints the style's control ring; `▾` on
///   the right;
///   red edge when `invalid`, with the error text below.
/// - The look (trigger fill and edge, height, insets, chevron, caption and
///   error inks) is the skin's
///   [`ControlStyle::select`](crate::style::ControlStyle::select).
#[expect(
    clippy::struct_excessive_bools,
    reason = "the select control's boolean states are independent"
)]
pub struct OmSelect<'a, Message> {
    options: Vec<SelectOption<'a>>,
    value: Cow<'a, str>,
    skin: &'a Skin,
    placeholder: Cow<'a, str>,
    open: bool,
    app: bool,
    dense: bool,
    enabled_action: bool,
    invalid: bool,
    error_text: Cow<'a, str>,
    accessible_name: Option<String>,
    object_name: Option<String>,
    focus: Option<FocusId>,
    focused: bool,
    ring_visible: bool,
    width: Length,
    colour_chip: Option<Color>,
    on_open: Option<Box<dyn Fn(Rectangle) -> Message + 'a>>,
    on_close: Option<Message>,
    on_focus: Option<Message>,
}

impl<Message> std::fmt::Debug for OmSelect<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmSelect")
            .field("options", &self.options)
            .field("value", &self.value)
            .field("open", &self.open)
            .field("focused", &self.focused)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmSelect<'a, Message> {
    #[must_use]
    pub fn new(
        options: impl IntoIterator<Item = SelectOption<'a>>,
        value: impl Into<Cow<'a, str>>,
        skin: &'a Skin,
    ) -> Self {
        Self {
            options: options.into_iter().collect(),
            value: value.into(),
            skin,
            placeholder: Cow::Borrowed("Choose…"),
            open: false,
            app: false,
            dense: false,
            enabled_action: true,
            invalid: false,
            error_text: Cow::Borrowed(""),
            accessible_name: None,
            object_name: None,
            focus: None,
            focused: false,
            ring_visible: false,
            width: Length::Shrink,
            colour_chip: None,
            on_open: None,
            on_close: None,
            on_focus: None,
        }
    }

    #[must_use]
    pub fn placeholder(mut self, placeholder: impl Into<Cow<'a, str>>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// Whether the app has this select's menu open.
    #[must_use]
    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    #[must_use]
    pub fn app(mut self, app: bool) -> Self {
        self.app = app;
        self
    }

    /// The 28 px dense trigger.
    #[must_use]
    pub fn dense(mut self, dense: bool) -> Self {
        self.dense = dense;
        self
    }

    #[must_use]
    pub fn enabled_action(mut self, enabled: bool) -> Self {
        self.enabled_action = enabled;
        self
    }

    #[must_use]
    pub fn invalid(mut self, invalid: bool, error_text: impl Into<Cow<'a, str>>) -> Self {
        self.invalid = invalid;
        self.error_text = error_text.into();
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

    #[must_use]
    pub fn focus(mut self, id: FocusId, focused: bool) -> Self {
        self.focus = Some(id);
        self.focused = focused;
        self
    }

    /// Whether focus is shown under the app's ring policy: the trigger uses
    /// its focus fill and the style's ring.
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

    /// A theme-role colour chip before the selected label.
    #[must_use]
    pub fn colour_chip(mut self, colour: Option<Color>) -> Self {
        self.colour_chip = colour;
        self
    }

    /// Opens the menu, anchored to the trigger's window bounds.
    #[must_use]
    pub fn on_open(mut self, build: impl Fn(Rectangle) -> Message + 'a) -> Self {
        self.on_open = Some(Box::new(build));
        self
    }

    #[must_use]
    pub fn on_close(mut self, message: Message) -> Self {
        self.on_close = Some(message);
        self
    }

    /// `select.forceActiveFocus()` on a click.
    #[must_use]
    pub fn on_focus(mut self, message: Message) -> Self {
        self.on_focus = Some(message);
        self
    }

    /// The menu's rows for these options (`model: select.options`).
    #[must_use]
    pub fn menu_rows<'r>(options: &[SelectOption<'r>]) -> Vec<MenuRow<'r>> {
        options
            .iter()
            .map(|option| {
                // clone: the menu owns its rows independently of the select.
                MenuRow::new(option.label.clone(), option.value.clone())
                    // clone: a `Cow` clone re-borrows (or copies a short label) for the text node.
                    .description(option.description.clone())
                    // clone: a `Cow` clone re-borrows (or copies a short label) for the text node.
                    .icon(option.icon.clone(), option.icon_status)
                    .enabled(option.enabled)
            })
            .collect()
    }

    /// `requestedWidth: Math.max(280, select.width)`.
    #[must_use]
    pub fn menu_width(anchor: Rectangle) -> f32 {
        anchor.width.max(280.0)
    }

    /// The select's look under its skin.
    fn look(&self) -> SelectStyle {
        self.skin.style().select(
            self.skin,
            SelectState {
                open: self.open,
                shows_focus: self.focused && self.ring_visible,
                invalid: self.invalid,
                enabled: self.enabled_action,
                app: self.app,
                dense: self.dense,
            },
        )
    }
}

/// Keeps the trigger's 160 px implicit-width floor while forwarding the
/// control's operations and overlay.
struct MinimumWidthHost<'a, Message> {
    content: Element<'a, Message>,
    min_width: f32,
}

#[derive(Debug, Default)]
struct MinimumWidthState;

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for MinimumWidthHost<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<MinimumWidthState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(MinimumWidthState)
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
        let Some(child) = tree.children.first_mut() else {
            return layout::Node::new(Size::ZERO);
        };
        let node = self.content.as_widget_mut().layout(child, renderer, limits);
        // `implicitWidth: max(160, …)`: a shrinking trigger keeps its floor.
        if node.size().width >= self.min_width
            || !matches!(self.content.as_widget().size().width, Length::Shrink)
        {
            return node;
        }
        let floor = limits.max().width.min(self.min_width);
        let fixed = layout::Limits::new(
            Size::new(floor, limits.min().height),
            Size::new(floor, limits.max().height),
        );
        self.content.as_widget_mut().layout(child, renderer, &fixed)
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
        if let Some(child) = tree.children.first_mut() {
            self.content.as_widget_mut().update(
                child, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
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
        tree.children.first_mut().and_then(|child| {
            self.content
                .as_widget_mut()
                .overlay(child, layout, renderer, viewport, translation)
        })
    }
}

impl<'a, Message: Clone + 'a> From<OmSelect<'a, Message>> for Element<'a, Message> {
    #[expect(
        clippy::too_many_lines,
        reason = "one composition keeps the select control's regions together"
    )]
    fn from(select: OmSelect<'a, Message>) -> Self {
        let skin = select.skin;
        let style = select.look();
        let enabled = select.enabled_action;
        let opacity = style.opacity;
        let height = style.height;
        let current = select
            .options
            .iter()
            .position(|option| option.value == select.value);
        let selected = current.and_then(|index| select.options.get(index));
        // `label`: the option's label, or the placeholder.
        let label = selected.map_or_else(
            || select.placeholder.to_string(),
            |option| option.label.to_string(),
        );
        let inset = style.inset;
        let mut trigger = row![].align_y(Alignment::Center).height(height);
        let icon = selected.map(|option| (option.icon.to_string(), option.icon_status));
        let has_icon = icon.as_ref().is_some_and(|(icon, _)| !icon.is_empty());
        if let Some((icon, status)) = icon.filter(|_| has_icon) {
            trigger = trigger.push(
                container(
                    OmText::new(icon, skin)
                        .color(status.color(skin.roles()))
                        .width(style.icon_width)
                        .align(Align::Center)
                        .opacity(opacity),
                )
                .padding(Padding::default().left(inset)),
            );
        }
        if let Some(colour) = select.colour_chip {
            let mut semantics = Semantics::new("Rectangle", Role::Generic);
            semantics.object_name = select
                .object_name
                .as_ref()
                .map(|name| format!("{name}Chip"));
            semantics.state.color = Some(crate::semantics::SemanticColor::from_iced(colour));
            semantics.accessible.hidden = true;
            trigger = trigger.push(
                container(SemanticWidget::new(
                    semantics,
                    OmChip::new(
                        iced::widget::Space::new(),
                        ChipKind::ColourButtonSwatch(colour),
                        skin,
                    ),
                ))
                .padding(Padding::default().left(inset)),
            );
        }
        trigger = trigger.push(
            container(
                // clone: a `Cow` clone re-borrows (or copies a short label) for the text node.
                OmText::new(label.clone(), skin)
                    .role(style.caption_role)
                    .elide(Elide::Right)
                    .width(Length::Fill)
                    .color(style.caption_ink)
                    .opacity(opacity),
            )
            .padding(
                Padding::default()
                    .left(if has_icon || select.colour_chip.is_some() {
                        style.icon_gap
                    } else {
                        inset
                    })
                    .right(style.chevron_gap),
            )
            .align_y(iced::alignment::Vertical::Center)
            .height(height)
            .width(Length::Fill),
        );
        trigger = trigger.push(
            container(super::toggle::mark(
                &style.chevron,
                true,
                style.chevron_ink,
                opacity,
                None,
                skin,
            ))
            .padding(Padding::default().right(inset)),
        );
        // `implicitWidth: max(160, caption + insets + 8 + 14 + 2)`.
        let trigger: Element<'a, Message> = trigger.width(select.width).into();
        let mut body = column![trigger];
        let show_error = select.invalid && !select.error_text.is_empty();
        if show_error {
            body = body.push(
                container(
                    // clone: the semantics and the messages each own the field's text.
                    OmText::new(select.error_text.clone(), skin)
                        .role(style.error_role)
                        .color(style.error_ink)
                        .elide(Elide::Right)
                        .width(Length::Fill),
                )
                .padding(Padding::default().top(style.error_gap))
                .height(style.error_height),
            );
        }
        let body = Element::new(MinimumWidthHost {
            content: body.into(),
            min_width: MIN_WIDTH,
        });

        let count = select.options.len();
        let mut semantics = Semantics::new("OmSelect", Role::ComboBox);
        semantics.object_name = select.object_name;
        semantics.name = Some(
            select
                .accessible_name
                .unwrap_or_else(|| select.placeholder.to_string()),
        );
        semantics.description = Some(if show_error {
            select.error_text.to_string()
        } else {
            format!(
                "{label}, {count} options, {}",
                if select.open { "expanded" } else { "collapsed" }
            )
        });
        semantics.state.label = Some(label);
        semantics.state.value = Some(SemanticValue::Text(select.value.to_string()));
        semantics.state.current_index = Some(
            current
                .and_then(|index| i64::try_from(index).ok())
                .unwrap_or(-1),
        );
        semantics.state.count = Some(i64::try_from(count).unwrap_or(i64::MAX));
        semantics.state.opacity = f64::from(opacity);
        semantics.state.enabled = enabled;
        semantics.state.active_focus = select.focused;
        semantics.focus = select.focus;
        semantics.actions.press = enabled;
        semantics.actions.focus = enabled;

        let mut trigger_decoration = style.trigger;
        trigger_decoration.target = Target::Path(vec![0]);
        let open = select.open;
        let mut messages = Vec::new();
        if let Some(focus) = select.on_focus {
            messages.push(focus);
        }
        // `forceActiveFocus()` then `toggleMenu()`.
        let click = if open {
            select.on_close.map(|close| {
                messages.push(close);
                Click::Messages(messages)
            })
        } else {
            select.on_open.map(|build| Click::Bounds(messages, build))
        };
        let mut control = Control::new(semantics, body)
            .decoration(trigger_decoration)
            .hit(Target::Path(vec![0]))
            .hover(Target::Whole)
            .interactive(enabled)
            .focused(select.focused)
            .opacity(opacity)
            .on_click(click)
            .on_key(move |press| {
                // Opening is a no-op while open, but the key is still
                // accepted.
                let opens = press.is_activation() || press.named() == Some(Named::ArrowDown);
                opens.then_some(if open {
                    KeyOutcome::Swallow
                } else {
                    KeyOutcome::Click
                })
            });
        if let Some(ring) = &style.ring {
            control = control.ring(Decoration::ring_styled(Target::Path(vec![0]), ring));
        }
        control.into()
    }
}

#[cfg(test)]
mod tests;
