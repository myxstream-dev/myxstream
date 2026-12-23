//! `OmButton`.

use std::borrow::Cow;

use iced::widget::{column, container, row};
use iced::{Alignment, Color, Element, Length, Rectangle};

use super::control::{Click, Control, Decoration, KeyOutcome, Paint, Target};
use super::style_controls::ToggleKind;
use super::toggle::passive_indicator;
use crate::focus::FocusId;
use crate::semantics::{Role, Semantics};
use crate::style::{ButtonState, ButtonStyle, ControlScale};
use crate::text::{Elide, OmText};
use crate::theme::Skin;

/// `variant`: `secondary | outline | primary | danger`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ButtonVariant {
    #[default]
    Secondary,
    Outline,
    Primary,
    Danger,
    /// A focusable text link: no body edge, accent ink, full button
    /// activation semantics.
    Link,
}

/// The shell button: transparent at rest, emphasis by edge and ink, a fill
/// only while hovered or selected.
///
/// - Left click (a `MouseArea`: press and release inside) emits the press
///   message; disabled buttons (`enabled_action(false)`) use the skin's
///   neutral Outline roles using the resolved disabled-text token (including
///   Primary and Danger),
///   ignore the pointer and are not Tab stops.
/// - Return/Enter/Space press it while focused.
/// - `mnemonic`: the letter is underlined in the caption (`StyledText`) and
///   reported as `access_key`; the app routes Alt+letter to the press
///   message (see [`super`]).
/// - Hover fill `stateFillHover`, `selected` fill and bold caption, 2 px
///   accent focus ring 1 px outside, `danger_on_interaction` red ink while
///   hovered or showing focus. Focus shows only while
///   the app's ring policy says so (`ring_visible`).
/// - The fill animates over `fastMs` (120 ms) through the app's
///   [`Motion`](crate::theme::Motion).
///
/// The worked example of the skin's style functions: every colour, stroke,
/// radius, inset, size and opacity comes from
/// [`CoreStyle::button`](crate::style::CoreStyle::button) and the ring from
/// [`CoreStyle::focus_ring`](crate::style::CoreStyle::focus_ring); this
/// file holds no numeric look literal.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the button's boolean states are independent"
)]
pub struct OmButton<'a, Message> {
    text: Cow<'a, str>,
    description: Option<Cow<'a, str>>,
    description_wraps: bool,
    details: Option<Element<'a, Message>>,
    leading: Option<Element<'a, Message>>,
    skin: &'a Skin,
    variant: ButtonVariant,
    glyph: Option<Cow<'a, str>>,
    indicator: Option<ToggleKind>,
    mnemonic: Option<String>,
    selected: Option<bool>,
    enabled_action: bool,
    block: bool,
    app: bool,
    compact: bool,
    danger_on_interaction: bool,
    accessible_name: Option<String>,
    accessible_description: Option<String>,
    object_name: Option<String>,
    focus: Option<FocusId>,
    focused: bool,
    ring_visible: bool,
    opacity: f32,
    width: Option<Length>,
    on_press: Option<Click<'a, Message>>,
    ink_override: Option<Color>,
}

impl<Message> std::fmt::Debug for OmButton<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmButton")
            .field("text", &self.text)
            .field("variant", &self.variant)
            .field("selected", &self.selected)
            .field("enabled_action", &self.enabled_action)
            .field("focused", &self.focused)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmButton<'a, Message> {
    #[must_use]
    pub fn new(text: impl Into<Cow<'a, str>>, skin: &'a Skin) -> Self {
        Self {
            text: text.into(),
            description: None,
            description_wraps: false,
            details: None,
            leading: None,
            skin,
            variant: ButtonVariant::Secondary,
            glyph: None,
            indicator: None,
            mnemonic: None,
            selected: None,
            enabled_action: true,
            block: false,
            app: false,
            compact: false,
            danger_on_interaction: false,
            accessible_name: None,
            accessible_description: None,
            object_name: None,
            focus: None,
            focused: false,
            ring_visible: false,
            opacity: 1.0,
            width: None,
            on_press: None,
            ink_override: None,
        }
    }

    #[must_use]
    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    /// Overrides caption ink for semantic colour keys such as the physical
    /// deck chooser's wash dots. The caller still supplies a skin role.
    #[must_use]
    pub fn ink(mut self, ink: Color) -> Self {
        self.ink_override = Some(ink);
        self
    }

    /// A visible soft second line turns the button into a choice card.
    #[must_use]
    pub fn description(mut self, description: impl Into<Cow<'a, str>>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Lets a choice card reserve multiple lines for copy which must remain
    /// readable at the supported narrow width.
    #[must_use]
    pub fn description_wraps(mut self, wraps: bool) -> Self {
        self.description_wraps = wraps;
        self
    }

    /// Nested card controls, laid out beneath the caption column. Child
    /// controls receive input first, so their activation is not mistaken
    /// for activation of the surrounding choice card.
    #[must_use]
    pub fn details(mut self, details: impl Into<Element<'a, Message>>) -> Self {
        self.details = Some(details.into());
        self
    }

    /// Places caller-owned, draw-only content before the button caption.
    #[must_use]
    pub fn leading(mut self, leading: impl Into<Element<'a, Message>>) -> Self {
        self.leading = Some(leading.into());
        self
    }

    /// A leading glyph at 14 px.
    #[must_use]
    pub fn glyph(mut self, glyph: impl Into<Cow<'a, str>>) -> Self {
        self.glyph = Some(glyph.into()).filter(|glyph| !glyph.is_empty());
        self
    }

    /// A draw-only 16 px toggle mark owned by this button's selected state.
    #[must_use]
    pub fn indicator(mut self, kind: ToggleKind) -> Self {
        self.indicator = Some(kind);
        self
    }

    #[must_use]
    pub fn mnemonic(mut self, letter: impl Into<String>) -> Self {
        self.mnemonic = Some(letter.into()).filter(|letter| !letter.is_empty());
        self
    }

    #[must_use]
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = Some(selected);
        self
    }

    #[must_use]
    pub fn enabled_action(mut self, enabled: bool) -> Self {
        self.enabled_action = enabled;
        self
    }

    /// Caption anchored left with a 10 px margin instead of centred.
    #[must_use]
    pub fn block(mut self, block: bool) -> Self {
        self.block = block;
        self
    }

    /// The qs.Ui-aligned 28 px / 12 px workbench scale.
    #[must_use]
    pub fn app(mut self, app: bool) -> Self {
        self.app = app;
        self
    }

    /// The 26 px floating-window scale.
    #[must_use]
    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    #[must_use]
    pub fn danger_on_interaction(mut self, danger: bool) -> Self {
        self.danger_on_interaction = danger;
        self
    }

    #[must_use]
    pub fn accessible_name(mut self, name: impl Into<String>) -> Self {
        self.accessible_name = Some(name.into());
        self
    }

    /// Additional assistive text, for example why a button is disabled.
    #[must_use]
    pub fn accessible_description(mut self, description: impl Into<String>) -> Self {
        self.accessible_description = Some(description.into());
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }

    /// The button's focus identity and whether the app has it focused.
    #[must_use]
    pub fn focus(mut self, id: FocusId, focused: bool) -> Self {
        self.focus = Some(id);
        self.focused = focused;
        self
    }

    /// Whether focus is shown (the app's `FocusModel` ring policy): the ring
    /// and the focus-driven danger ink draw iff `focused && ring_visible`.
    #[must_use]
    pub fn ring_visible(mut self, visible: bool) -> Self {
        self.ring_visible = visible;
        self
    }

    /// Multiplies the complete control paint without changing its geometry
    /// or interaction state.
    #[must_use]
    pub(crate) fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity.clamp(0.0, 1.0);
        self
    }

    /// A caller-set width (`Layout.fillWidth`, explicit `width`); the caption
    /// elides when it does not fit.
    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = Some(width.into());
        self
    }

    #[must_use]
    pub fn on_press(mut self, message: Message) -> Self {
        self.on_press = Some(Click::Message(message));
        self
    }

    /// Publishes the button's window-space bounds: the anchor of the menu
    /// or popup it opens.
    #[must_use]
    pub fn on_press_with(mut self, build: impl Fn(Rectangle) -> Message + 'a) -> Self {
        self.on_press = Some(Click::Bounds(Vec::new(), Box::new(build)));
        self
    }

    /// The semantic state the skin's style function reads.
    fn state(&self) -> ButtonState {
        ButtonState {
            variant: self.variant,
            selected: self.selected.unwrap_or(false),
            enabled: self.enabled_action,
            danger_on_interaction: self.danger_on_interaction,
            shows_focus: self.focused && self.ring_visible,
            scale: if self.compact {
                ControlScale::Compact
            } else if self.app {
                ControlScale::App
            } else {
                ControlScale::Shell
            },
            block: self.block,
            card: self.description.is_some(),
        }
    }

    /// The button's look under its skin.
    fn look(&self) -> ButtonStyle {
        self.skin.style().button(self.skin, self.state())
    }

    /// The width a one-line button (no glyph, indicator or leading part)
    /// takes: its caption as shaped, plus the style's horizontal padding.
    /// A row that must keep its buttons whole sizes its other parts from
    /// it.
    #[must_use]
    pub fn natural_width(&self) -> f32 {
        let style = self.look();
        let weight = if self.selected == Some(true) {
            style.selected_weight
        } else {
            iced::font::Weight::Normal
        };
        let pixels = f32::from(u16::try_from(style.caption_pixels).unwrap_or(u16::MAX));
        crate::text::shaped_text_width(&self.text, self.skin.font(weight), pixels)
            + style.padding.left
            + style.padding.right
    }
}

impl<'a, Message: Clone + 'a> From<OmButton<'a, Message>> for Element<'a, Message> {
    #[expect(
        clippy::too_many_lines,
        reason = "one projection keeps the visual, semantic, focus, and input state of this reusable control synchronized"
    )]
    fn from(button: OmButton<'a, Message>) -> Self {
        let skin = button.skin;
        let style = button.look();
        let ink = button.ink_override.unwrap_or(style.ink.rest);
        let enabled = button.enabled_action;

        let card = button.description.is_some() || button.details.is_some();
        let mut caption = OmText::new(
            button.text.clone(), // clone: the semantics and the messages each own the field's text.
            skin,
        )
        .leading(style.leading)
        .pixels(style.caption_pixels)
        .elide(Elide::Right)
        // The control fades its ink once for the disabled opacity.
        .color(ink)
        .inherit_ink();
        if button.selected == Some(true) || card {
            caption = caption.weight(style.selected_weight);
        }
        if let Some(letter) = &button.mnemonic {
            caption = caption.mnemonic(letter);
        }
        let glyph = button.glyph.as_ref().map(|glyph| {
            // clone: the element owns its own copy.
            OmText::new(glyph.clone(), skin)
                .leading(style.leading)
                .pixels(style.glyph_pixels)
                .color(ink)
                .inherit_ink()
        });
        let indicator = button
            .indicator
            .map(|kind| passive_indicator(kind, button.selected == Some(true), skin));
        let content: Element<'a, Message> = if let Some(description) = &button.description {
            let description = OmText::new(description.clone(), skin) // clone: the visible line and semantics each own the card description.
                .role(crate::text::TextRole::BodySmall)
                .color(skin.roles().text_secondary);
            let description = if button.description_wraps {
                description
                    .wrap(crate::text::Wrap::Word)
                    .width(Length::Fill)
            } else {
                // A card's one description line ends in an ellipsis rather
                // than a clipped word.
                description.elide(crate::text::Elide::Right)
            };
            let mut copy = column![caption, description].spacing(skin.metrics().space(2.0));
            if let Some(details) = button.details {
                copy = copy.push(
                    container(details)
                        .padding(iced::Padding::default().top(skin.metrics().space(6.0))),
                );
            }
            let mut card = row![].spacing(style.gap).align_y(Alignment::Start);
            if let Some(leading) = button.leading {
                card = card.push(leading);
            }
            if let Some(indicator) = indicator {
                card = card.push(indicator);
            }
            if let Some(glyph) = glyph {
                card = card.push(glyph);
            }
            card.push(copy).into()
        } else {
            let mut line = row![].spacing(style.gap).align_y(Alignment::Center);
            if let Some(leading) = button.leading {
                line = line.push(leading);
            }
            if let Some(indicator) = indicator {
                line = line.push(indicator);
            }
            if let Some(glyph) = glyph {
                line = line.push(glyph);
            }
            line.push(caption).into()
        };
        let mut body = container(content).padding(style.padding);
        if !card {
            body = body.height(style.height).center_y(style.height);
        }
        body = match button.width {
            Some(width) if button.block => body.width(width).align_left(width),
            Some(width) => body.width(width).center_x(width),
            None => body,
        };

        let mut semantics = Semantics::new("OmButton", Role::Button);
        semantics.object_name = button.object_name;
        semantics.name = Some(
            button
                .accessible_name
                .unwrap_or_else(|| button.text.to_string()),
        );
        semantics.state.text = Some(button.text.to_string());
        semantics.description = button
            .accessible_description
            .or_else(|| button.description.map(Cow::into_owned));
        semantics.state.radius = Some(f64::from(style.radius.top_left));
        semantics.state.opacity = f64::from(style.opacity * button.opacity);
        semantics.state.active_focus = button.focused;
        semantics.state.highlighted = None;
        semantics.focus = button.focus;
        semantics.actions.press = enabled;
        semantics.actions.focus = enabled;
        semantics.accessible.disabled = (!enabled).then_some(true);
        semantics.accessible.selected = button.selected;
        semantics.access_key = button
            .mnemonic
            .as_deref()
            .and_then(|letter| letter.chars().next())
            .and_then(|letter| letter.to_lowercase().next());

        let mut control = Control::new(semantics, body)
            .semantic_fill()
            .decoration(
                Decoration::fill(
                    Target::Whole,
                    Paint::Hover {
                        rest: style.fill.rest,
                        hover: style.fill.hover,
                    },
                )
                .border(style.edge.width, style.edge.color)
                .corners(style.radius)
                .tween(style.fill.tween_ms),
            )
            .ink(Paint::Hover {
                rest: ink,
                hover: button.ink_override.unwrap_or(style.ink.hover),
            })
            .interactive(enabled)
            .focused(button.focused)
            .motion(skin.motion())
            .opacity(style.opacity * button.opacity)
            .on_click(button.on_press)
            .on_key(|press| press.is_activation().then_some(KeyOutcome::Click));
        if let Some(ring) = &style.ring {
            control = control.ring(Decoration::ring_styled(Target::Whole, ring));
        }
        control.into()
    }
}

/// Applies a caller-owned transition alpha at the shared primitive boundary.
#[must_use]
pub fn button_fade<'a, Message: Clone + 'a>(
    button: OmButton<'a, Message>,
    opacity: f32,
) -> Element<'a, Message> {
    button.opacity(opacity).into()
}

#[cfg(test)]
mod tests;
