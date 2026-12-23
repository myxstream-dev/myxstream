//! `OmCheckbox` and `OmRadio`.

use std::borrow::Cow;
use std::num::NonZeroUsize;

use iced::widget::{Space, row, svg};
use iced::{Alignment, Color, Element, Size};

use super::control::{Click, Control, Decoration, KeyOutcome, Paint, Target, faded};
use super::display::{CenterIn, Swatch};
use super::style_controls::{ToggleKind, ToggleState, ToggleStyle};
use crate::focus::FocusId;
use crate::icons::{BundledIcons, IconProvider};
use crate::semantics::{Role, Semantics};
use crate::style::Mark;
use crate::text::{Align, OmText};
use crate::theme::Skin;

/// A draw-only toggle mark for a composite control such as a choice card.
pub(crate) fn passive_indicator<'a, Message: Clone + 'a>(
    kind: ToggleKind,
    checked: bool,
    skin: &'a Skin,
) -> Element<'a, Message> {
    let style = skin.style().toggle(
        skin,
        ToggleState {
            kind,
            checked,
            enabled: true,
            shows_focus: false,
        },
    );
    let mark: Element<'a, Message> = style.mark.as_ref().map_or_else(
        || Space::new().into(),
        |shape| mark(shape, true, style.mark_ink, style.opacity, None, skin),
    );
    let mut semantics = Semantics::new("OmToggleIndicator", Role::Group);
    semantics.state.checked = Some(checked);
    Control::new(
        semantics,
        CenterIn::new(Size::new(style.box_size, style.box_size), mark),
    )
    .decoration(
        Decoration::fill(Target::Whole, Paint::Fixed(style.fill.rest))
            .border(style.edge.width, style.edge.color)
            .corners(style.radius),
    )
    .interactive(false)
    .into()
}

/// Draws a style function's [`Mark`] in `ink` at `opacity`.
///
/// - A glyph is an `OmText` (a text node, as the `✓`/`▾` items are);
///   when `shown` is false it is the empty text, in the same ink, that the
///   unchecked state reports. In a `cell` it is that wide and centred
///   (`horizontalAlignment: Text.AlignHCenter`).
/// - A square, a dot (a circle of that diameter) or an icon is a draw-only
///   leaf, transparent when not `shown`, centred in a `cell` when given.
///   An icon takes the cell's width (else the glyph size of the body role).
pub(crate) fn mark<'a, Message: 'a>(
    mark: &Mark,
    shown: bool,
    ink: Color,
    opacity: f32,
    cell: Option<f32>,
    skin: &'a Skin,
) -> Element<'a, Message> {
    // A hidden glyph keeps its ink (the empty text reports a colour); a
    // hidden shape is transparent.
    let shape_ink = if shown { ink } else { Color::TRANSPARENT };
    let leaf: Element<'a, Message> = match mark {
        Mark::Glyph(glyph, pixels) => {
            let mut text = OmText::new(if shown { *glyph } else { "" }, skin)
                .pixels(*pixels)
                .color(ink)
                .opacity(opacity);
            if let Some(width) = cell {
                text = text.width(width).align(Align::Center);
            }
            return text.into();
        }
        Mark::Square(side) => Swatch::new(*side, *side, faded(shape_ink, opacity)).into(),
        Mark::Dot(diameter) => Swatch::decorated(
            *diameter,
            *diameter,
            Decoration::fill(Target::Whole, Paint::Fixed(faded(shape_ink, opacity)))
                .radius(diameter / 2.0),
        )
        .into(),
        Mark::Icon(icon) => {
            #[expect(
                clippy::cast_precision_loss,
                reason = "type-scale pixel sizes are small"
            )]
            let side = cell.unwrap_or(skin.typography().body as f32);
            // One handle for one mark: the provider's cache is not needed.
            let handle = BundledIcons::with_capacity(NonZeroUsize::MIN).svg(icon);
            svg(handle)
                .width(side)
                .height(side)
                .opacity(if shown { opacity } else { 0.0 })
                .into()
        }
    };
    match cell {
        Some(width) => CenterIn::new(Size::new(width, width), leaf).into(),
        None => leaf,
    }
}

/// Builder state shared by the two square controls.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the toggle's boolean states are independent"
)]
struct Square<'a, Message> {
    label: Cow<'a, str>,
    skin: &'a Skin,
    checked: bool,
    enabled_action: bool,
    accessible_name: Option<String>,
    object_name: Option<String>,
    focus: Option<FocusId>,
    focused: bool,
    ring_visible: bool,
    on_activate: Option<Message>,
}

impl<'a, Message> Square<'a, Message> {
    fn new(label: Cow<'a, str>, skin: &'a Skin) -> Self {
        Self {
            label,
            skin,
            checked: false,
            enabled_action: true,
            accessible_name: None,
            object_name: None,
            focus: None,
            focused: false,
            ring_visible: false,
            on_activate: None,
        }
    }

    /// The control's look under its skin.
    fn look(&self, kind: ToggleKind) -> ToggleStyle {
        self.skin.style().toggle(
            self.skin,
            ToggleState {
                kind,
                checked: self.checked,
                enabled: self.enabled_action,
                shows_focus: self.focused && self.ring_visible,
            },
        )
    }

    fn semantics(
        &mut self,
        component_type: &'static str,
        role: Role,
        style: &ToggleStyle,
    ) -> Semantics {
        let enabled = self.enabled_action;
        let mut semantics = Semantics::new(component_type, role);
        semantics.object_name = self.object_name.take();
        semantics.name = Some(
            self.accessible_name
                .take()
                .unwrap_or_else(|| self.label.to_string()),
        );
        semantics.state.label = Some(self.label.to_string());
        semantics.state.checked = Some(self.checked);
        semantics.state.active_focus = self.focused;
        semantics.state.opacity = f64::from(style.opacity);
        semantics.focus = self.focus.take();
        semantics.actions.press = enabled;
        semantics.actions.focus = enabled;
        semantics
    }

    /// The box with its mark centred, then the caption `label_gap` after it
    /// when there is a label; the box fill and edge, the ring.
    fn control(self, semantics: Semantics, style: &ToggleStyle) -> Element<'a, Message>
    where
        Message: Clone + 'a,
    {
        let opacity = style.opacity;
        let mark: Element<'a, Message> = style.mark.as_ref().map_or_else(
            || Space::new().into(),
            |shape| mark(shape, true, style.mark_ink, opacity, None, self.skin),
        );
        let side = style.box_size;
        let mut content = row![CenterIn::new(Size::new(side, side), mark)]
            .spacing(style.label_gap)
            .align_y(Alignment::Center);
        if !self.label.is_empty() {
            // clone: a `Cow` clone re-borrows (or copies a short label) for the text node.
            content = content.push(OmText::new(self.label.clone(), self.skin).opacity(opacity));
        }
        let enabled = self.enabled_action;
        let mut control = Control::new(semantics, content)
            .decoration(
                Decoration::fill(
                    Target::Path(vec![0]),
                    Paint::Hover {
                        rest: style.fill.rest,
                        hover: style.fill.hover,
                    },
                )
                .border(style.edge.width, style.edge.color)
                .corners(style.radius)
                .tween(style.fill.tween_ms),
            )
            .interactive(enabled)
            .focused(self.focused)
            .opacity(opacity)
            .on_click(self.on_activate.map(Click::Message))
            .on_key(|press| press.is_activation().then_some(KeyOutcome::Click));
        if let Some(ring) = &style.ring {
            // Around the box; shown per the app's ring policy.
            control = control.ring(Decoration::ring_styled(Target::Path(vec![0]), ring));
        }
        control.into()
    }
}

macro_rules! square_builders {
    ($name:ident) => {
        impl<'a, Message> $name<'a, Message> {
            #[must_use]
            pub fn checked(mut self, checked: bool) -> Self {
                self.0.checked = checked;
                self
            }

            #[must_use]
            pub fn enabled_action(mut self, enabled: bool) -> Self {
                self.0.enabled_action = enabled;
                self
            }

            #[must_use]
            pub fn accessible_name(mut self, name: impl Into<String>) -> Self {
                self.0.accessible_name = Some(name.into());
                self
            }

            #[must_use]
            pub fn object_name(mut self, name: impl Into<String>) -> Self {
                self.0.object_name = Some(name.into());
                self
            }

            /// Whether focus is shown (the app's ring policy).
            #[must_use]
            pub fn ring_visible(mut self, visible: bool) -> Self {
                self.0.ring_visible = visible;
                self
            }

            /// The control's focus identity and whether the app has it focused.
            #[must_use]
            pub fn focus(mut self, id: FocusId, focused: bool) -> Self {
                self.0.focus = Some(id);
                self.0.focused = focused;
                self
            }
        }

        impl<Message> std::fmt::Debug for $name<'_, Message> {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter
                    .debug_struct(stringify!($name))
                    .field("label", &self.0.label)
                    .field("checked", &self.0.checked)
                    .field("enabled_action", &self.0.enabled_action)
                    .field("focused", &self.0.focused)
                    .finish_non_exhaustive()
            }
        }
    };
}

/// A 16 px checkbox whose owner holds `checked` (signal-only ownership).
///
/// A click anywhere on box and label, or Return/Enter/Space while focused,
/// emits `toggled(!checked)`; ✓ in heading ink when checked; hover fill; a
/// 2 px focus ring 2 px outside the box; no motion.
/// The look is the skin's
/// [`ControlStyle::toggle`](crate::style::ControlStyle::toggle).
pub struct OmCheckbox<'a, Message>(
    Square<'a, Message>,
    Option<Box<dyn Fn(bool) -> Message + 'a>>,
);

impl<'a, Message> OmCheckbox<'a, Message> {
    #[must_use]
    pub fn new(label: impl Into<Cow<'a, str>>, skin: &'a Skin) -> Self {
        Self(Square::new(label.into(), skin), None)
    }

    /// `toggled(checked)`: called with the state the click asks for.
    #[must_use]
    pub fn on_toggle(mut self, build: impl Fn(bool) -> Message + 'a) -> Self {
        self.1 = Some(Box::new(build));
        self
    }
}

square_builders!(OmCheckbox);

impl<'a, Message: Clone + 'a> From<OmCheckbox<'a, Message>> for Element<'a, Message> {
    fn from(checkbox: OmCheckbox<'a, Message>) -> Self {
        let mut square = checkbox.0;
        square.on_activate = checkbox.1.map(|build| build(!square.checked));
        let style = square.look(ToggleKind::Checkbox);
        let semantics = square.semantics("OmCheckbox", Role::CheckBox, &style);
        square.control(semantics, &style)
    }
}

/// A square radio whose owner holds `checked`.
///
/// A click, or Return/Enter/Space while focused, emits `picked()`; an 8 px
/// heading-coloured inner square when checked; hover fill; a 2 px focus
/// ring 2 px outside the box; no motion. The look is
/// the skin's [`ControlStyle::toggle`](crate::style::ControlStyle::toggle).
pub struct OmRadio<'a, Message>(Square<'a, Message>, ());

impl<'a, Message> OmRadio<'a, Message> {
    #[must_use]
    pub fn new(label: impl Into<Cow<'a, str>>, skin: &'a Skin) -> Self {
        Self(Square::new(label.into(), skin), ())
    }

    #[must_use]
    pub fn on_pick(mut self, message: Message) -> Self {
        self.0.on_activate = Some(message);
        self
    }
}

square_builders!(OmRadio);

impl<'a, Message: Clone + 'a> From<OmRadio<'a, Message>> for Element<'a, Message> {
    fn from(radio: OmRadio<'a, Message>) -> Self {
        let mut square = radio.0;
        let style = square.look(ToggleKind::Radio);
        let semantics = square.semantics("OmRadio", Role::RadioButton, &style);
        square.control(semantics, &style)
    }
}

#[cfg(test)]
mod tests;
