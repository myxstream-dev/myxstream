//! `OmSwitch` and `OmSwitchRow`.

use std::borrow::Cow;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse};
use iced::time::Instant;
use iced::widget::{column, container, row};
use iced::{Alignment, Color, Element, Event, Length, Padding, Rectangle, Size, window};

use super::control::{
    ColorTween, Control, Decoration, KeyPress, Paint, Target, faded, paint_decoration,
};
use super::style_controls::{SwitchState, SwitchStyle};
use crate::anim::Tween;
use crate::focus::FocusId;
use crate::semantics::{Role, SemanticColor, Semantics};
use crate::text::{OmText, Wrap};
use crate::theme::{Motion, Skin};

/// A 42×22 track with a 16 px thumb (30×18 / 12 px `small`) whose owner
/// holds `checked`: it asks, it never assigns.
///
/// - While enabled, a click or Return/Enter/Space while focused emits
///   `toggled(!checked)` and the switch is a Tab stop. A
///   disabled switch is inert, is skipped by Tab, and is drawn at the skin's
///   disabled opacity.
/// - The checked track takes the selected fill and drops its border; a
///   focused switch draws a 2 px accent border while the app shows focus
///   (`ring_visible`).
/// - The track colour animates over 100 ms and the thumb's x over 120 ms,
///   both through the app's [`Motion`].
/// - The look (track and thumb sizes, shapes, fills, edge, inset, tween
///   durations) is the skin's
///   [`ControlStyle::switch`](crate::style::ControlStyle::switch).
#[expect(
    clippy::struct_excessive_bools,
    reason = "the switch's boolean states are independent"
)]
pub struct OmSwitch<'a, Message> {
    skin: &'a Skin,
    checked: bool,
    small: bool,
    object_name: Option<String>,
    /// The switch's own accessible name, when its row's title is not it.
    accessible_name: Option<String>,
    focus: Option<FocusId>,
    focused: bool,
    ring_visible: bool,
    enabled_action: bool,
    on_toggle: Option<Box<dyn Fn(bool) -> Message + 'a>>,
}

impl<Message> std::fmt::Debug for OmSwitch<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmSwitch")
            .field("checked", &self.checked)
            .field("small", &self.small)
            .field("focused", &self.focused)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmSwitch<'a, Message> {
    #[must_use]
    pub fn new(checked: bool, skin: &'a Skin) -> Self {
        Self {
            skin,
            checked,
            small: false,
            object_name: None,
            accessible_name: None,
            focus: None,
            focused: false,
            ring_visible: false,
            enabled_action: true,
            on_toggle: None,
        }
    }

    /// The 30×18 processor-header size.
    #[must_use]
    pub fn small(mut self, small: bool) -> Self {
        self.small = small;
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }

    /// The switch's accessible name.
    #[must_use]
    pub fn accessible_name(mut self, name: impl Into<String>) -> Self {
        self.accessible_name = Some(name.into());
        self
    }

    #[must_use]
    pub fn focus(mut self, id: FocusId, focused: bool) -> Self {
        self.focus = Some(id);
        self.focused = focused;
        self
    }

    /// Whether focus is shown (the app's ring policy).
    #[must_use]
    pub fn ring_visible(mut self, visible: bool) -> Self {
        self.ring_visible = visible;
        self
    }

    /// Whether user and accessibility activation may toggle the switch.
    #[must_use]
    pub fn enabled_action(mut self, enabled: bool) -> Self {
        self.enabled_action = enabled;
        self
    }

    /// `toggled(checked)`: called with `!checked`.
    #[must_use]
    pub fn on_toggle(mut self, build: impl Fn(bool) -> Message + 'a) -> Self {
        self.on_toggle = Some(Box::new(build));
        self
    }

    fn shows_focus(&self) -> bool {
        self.enabled_action && self.focused && self.ring_visible
    }

    /// The switch's look under its skin.
    fn look(&self) -> SwitchStyle {
        self.skin.style().switch(
            self.skin,
            SwitchState {
                checked: self.checked,
                small: self.small,
                shows_focus: self.shows_focus(),
            },
        )
    }
}

struct Track<Message> {
    semantics: Semantics,
    checked: bool,
    focused: bool,
    style: SwitchStyle,
    motion: Motion,
    opacity: f32,
    on_toggle: Option<Message>,
}

#[derive(Debug, Default)]
struct TrackState {
    now: Option<Instant>,
    track: Option<ColorTween>,
    /// 0 = left (`x: 3`), 1 = right (`x: width - thumb - 3`), and the
    /// target it last started towards.
    position: Option<(Tween, f32)>,
    pressed: bool,
}

impl<Message> Track<Message> {
    fn target(&self) -> f32 {
        if self.checked { 1.0 } else { 0.0 }
    }

    fn current(&self, state: &TrackState) -> (Color, f32) {
        match state.now {
            Some(now) => (
                state
                    .track
                    .as_ref()
                    .map_or(self.style.track_fill, |tween| tween.value(now)),
                state
                    .position
                    .as_ref()
                    .map_or(self.target(), |(tween, _)| tween.value(now)),
            ),
            None => (self.style.track_fill, self.target()),
        }
    }

    /// `x: checked ? parent.width - width - inset : inset`, vertically
    /// centred.
    fn thumb_bounds(&self, bounds: Rectangle, position: f32) -> Rectangle {
        let SwitchStyle { thumb, inset, .. } = self.style;
        let travel = bounds.width - thumb - inset - inset;
        Rectangle {
            x: bounds.x + inset + travel * position,
            y: bounds.y + (bounds.height - thumb) / 2.0,
            width: thumb,
            height: thumb,
        }
    }

    /// A rectangle node with this skin's corner radius.
    fn rectangle(color: Color, radius: iced::border::Radius) -> Semantics {
        let mut semantics = rectangle(color);
        semantics.state.radius = Some(f64::from(radius.top_left));
        semantics
    }
}

/// A rectangle node: its colour and radius only.
pub(crate) fn rectangle(color: Color) -> Semantics {
    let mut semantics = Semantics::new("Rectangle", Role::Generic);
    semantics.state.color = Some(SemanticColor::from_iced(color));
    semantics.state.radius = Some(0.0);
    semantics
}

impl<Message: Clone> Widget<Message, iced::Theme, iced::Renderer> for Track<Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<TrackState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(TrackState::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(
            Length::Fixed(self.style.track.width),
            Length::Fixed(self.style.track.height),
        )
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, self.style.track.width, self.style.track.height)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let state = tree.state.downcast_ref::<TrackState>();
        let (track, position) = self.current(state);
        let bounds = layout.bounds();
        let thumb = self.thumb_bounds(bounds, position);
        let SwitchStyle {
            thumb_color,
            track_radius,
            thumb_radius,
            ..
        } = self.style;
        // `OmSwitch` (an `Item`) > track `Rectangle` > thumb `Rectangle`.
        operation.custom(None, bounds, &mut self.semantics);
        operation.traverse(&mut |operation| {
            operation.custom(
                None,
                bounds,
                &mut Self::rectangle(faded(track, self.opacity), track_radius),
            );
            operation.traverse(&mut |operation| {
                operation.custom(
                    None,
                    thumb,
                    &mut Self::rectangle(faded(thumb_color, self.opacity), thumb_radius),
                );
            });
        });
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
        let state = tree.state.downcast_mut::<TrackState>();
        match event {
            Event::Window(window::Event::RedrawRequested(now)) => {
                state.now = Some(*now);
                let track = state
                    .track
                    .get_or_insert_with(|| ColorTween::new(self.style.track_fill));
                track.retarget(
                    self.style.track_fill,
                    *now,
                    self.style.track_ms,
                    self.motion,
                );
                let target = self.target();
                let (position, aimed) = state
                    .position
                    .get_or_insert_with(|| (Tween::new(target), target));
                if (*aimed - target).abs() > f32::EPSILON {
                    // `Behavior on x`: from wherever the thumb is now.
                    position.start(target, *now, self.style.thumb_ms, self.motion);
                    *aimed = target;
                }
                let active = track.is_active(*now) || position.is_active(*now);
                if active {
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if cursor.is_over(layout.bounds()) && self.on_toggle.is_some() =>
            {
                state.pressed = true;
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.pressed => {
                state.pressed = false;
                shell.capture_event();
                if cursor.is_over(layout.bounds())
                    && let Some(message) = &self.on_toggle
                {
                    // clone: each transition publishes the same message.
                    shell.publish(message.clone());
                }
            }
            // A press can never complete once the window loses focus. Leaving
            // the window keeps it (X11 delivers a grabbed release outside).
            Event::Window(window::Event::Unfocused) => state.pressed = false,
            Event::Keyboard(_) if self.focused => {
                if KeyPress::from_event(event).is_some_and(|press| press.is_activation())
                    && let Some(message) = &self.on_toggle
                {
                    // clone: each transition publishes the same message.
                    shell.publish(message.clone());
                    shell.capture_event();
                }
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
        let state = tree.state.downcast_ref::<TrackState>();
        let bounds = layout.bounds();
        let (track, position) = self.current(state);
        let style = &self.style;
        let mut groove =
            Decoration::fill(Target::Whole, Paint::Fixed(track)).corners(style.track_radius);
        if let Some(edge) = style.edge {
            groove = groove.border(edge.width, edge.color);
        }
        paint_decoration(renderer, bounds, &groove, Some(track), self.opacity);
        let thumb = Decoration::fill(Target::Whole, Paint::Fixed(style.thumb_color))
            .corners(style.thumb_radius);
        paint_decoration(
            renderer,
            self.thumb_bounds(bounds, position),
            &thumb,
            Some(style.thumb_color),
            self.opacity,
        );
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if self.on_toggle.is_some() && cursor.is_over(layout.bounds()) {
            mouse::Interaction::Idle
        } else {
            mouse::Interaction::None
        }
    }
}

impl<'a, Message: Clone + 'a> From<OmSwitch<'a, Message>> for Element<'a, Message> {
    fn from(switch: OmSwitch<'a, Message>) -> Self {
        let style = switch.look();
        let enabled = switch.enabled_action;
        let opacity = if enabled {
            1.0
        } else {
            switch.skin.alpha().disabled
        };
        let mut semantics = Semantics::new("OmSwitch", Role::Switch);
        semantics.object_name = switch.object_name;
        semantics.name = switch.accessible_name;
        semantics.state.checked = Some(switch.checked);
        semantics.state.enabled = enabled;
        semantics.state.opacity = f64::from(opacity);
        semantics.state.active_focus = enabled && switch.focused;
        semantics.focus = switch.focus;
        semantics.actions.press = enabled;
        semantics.actions.focus = enabled;
        Element::new(Track {
            semantics,
            checked: switch.checked,
            focused: enabled && switch.focused,
            style,
            motion: switch.skin.motion(),
            opacity,
            on_toggle: switch
                .enabled_action
                .then(|| switch.on_toggle.map(|build| build(!switch.checked)))
                .flatten(),
        })
    }
}

/// The boxed toggle row: title (bold heading), optional description
/// (secondary, 11 px), the switch and optional trailing control on the right;
/// 1 px border that turns accent while the switch has focus; 12/16 px padding.
/// The look is the skin's
/// [`ControlStyle::switch_row`](crate::style::ControlStyle::switch_row).
pub struct OmSwitchRow<'a, Message> {
    title: Cow<'a, str>,
    description: Cow<'a, str>,
    switch: OmSwitch<'a, Message>,
    trailing: Option<Element<'a, Message>>,
    object_name: Option<String>,
    width: Length,
}

impl<Message> std::fmt::Debug for OmSwitchRow<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmSwitchRow")
            .field("title", &self.title)
            .field("switch", &self.switch)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmSwitchRow<'a, Message> {
    #[must_use]
    pub fn new(title: impl Into<Cow<'a, str>>, checked: bool, skin: &'a Skin) -> Self {
        Self {
            title: title.into(),
            description: Cow::Borrowed(""),
            switch: OmSwitch::new(checked, skin),
            trailing: None,
            object_name: None,
            width: Length::Fill,
        }
    }

    #[must_use]
    pub fn description(mut self, description: impl Into<Cow<'a, str>>) -> Self {
        self.description = description.into();
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }

    /// Assigns an object name to the inner switch rather than the enclosing
    /// group, for callers that need to address the interactive control.
    #[must_use]
    pub fn switch_object_name(mut self, name: impl Into<String>) -> Self {
        self.switch = self.switch.object_name(name);
        self
    }

    /// Names the inner switch for assistive technology, for a row whose
    /// title names something else (the device a switch makes available).
    #[must_use]
    pub fn switch_accessible_name(mut self, name: impl Into<String>) -> Self {
        self.switch = self.switch.accessible_name(name);
        self
    }

    /// The inner switch's focus (`focusControl()` focuses the switch).
    #[must_use]
    pub fn focus(mut self, id: FocusId, focused: bool) -> Self {
        self.switch = self.switch.focus(id, focused);
        self
    }

    /// Whether focus is shown (the app's ring policy): the
    /// row's accent border and the switch's accent edge.
    #[must_use]
    pub fn ring_visible(mut self, visible: bool) -> Self {
        self.switch = self.switch.ring_visible(visible);
        self
    }

    /// Forwards the action gate to the row's switch.
    #[must_use]
    pub fn enabled_action(mut self, enabled: bool) -> Self {
        self.switch = self.switch.enabled_action(enabled);
        self
    }

    #[must_use]
    pub fn on_toggle(mut self, build: impl Fn(bool) -> Message + 'a) -> Self {
        self.switch = self.switch.on_toggle(build);
        self
    }

    /// Adds a control after the switch in the row's trailing area.
    ///
    /// Keeping the switch first preserves the row's switch-then-trailing
    /// keyboard focus order.
    #[must_use]
    pub fn trailing(mut self, trailing: impl Into<Element<'a, Message>>) -> Self {
        self.trailing = Some(trailing.into());
        self
    }

    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }
}

impl<'a, Message: Clone + 'a> From<OmSwitchRow<'a, Message>> for Element<'a, Message> {
    fn from(mut row_widget: OmSwitchRow<'a, Message>) -> Self {
        if row_widget.switch.accessible_name.is_none() {
            row_widget.switch.accessible_name = Some(row_widget.title.to_string());
        }
        let skin = row_widget.switch.skin;
        let style = skin
            .style()
            .switch_row(skin, row_widget.switch.shows_focus());
        let checked = row_widget.switch.checked;
        let enabled = row_widget.switch.enabled_action;
        let opacity = if enabled { 1.0 } else { skin.alpha().disabled };
        let mut body = column![
            // clone: a `Cow` clone re-borrows (or copies a short label) for the text node.
            OmText::new(row_widget.title.clone(), skin)
                .weight(style.title_weight)
                .color(faded(style.title_ink, opacity))
                .width(Length::Fill)
                .wrap(Wrap::Word)
        ]
        .spacing(style.title_gap)
        .width(Length::Fill);
        if !row_widget.description.is_empty() {
            body = body.push(
                OmText::new(row_widget.description, skin)
                    .role(style.description_role)
                    .color(faded(style.description_ink, opacity))
                    .width(Length::Fill)
                    .wrap(Wrap::Word),
            );
        }
        let mut trailing = row![Element::from(row_widget.switch)]
            .spacing(skin.metrics().space(16.0))
            .align_y(Alignment::Center);
        if let Some(control) = row_widget.trailing {
            trailing = trailing.push(control);
        }
        let content = container(
            row![
                container(body).padding(Padding::default().right(style.body_gap)),
                trailing,
            ]
            .align_y(Alignment::Center),
        )
        .padding(style.padding)
        .width(row_widget.width);
        let mut semantics = Semantics::new("OmSwitchRow", Role::Group);
        semantics.object_name = row_widget.object_name;
        semantics.name = Some(row_widget.title.to_string());
        semantics.state.title = Some(row_widget.title.to_string());
        semantics.state.checked = Some(checked);
        semantics.state.enabled = enabled;
        semantics.state.opacity = f64::from(opacity);
        semantics.state.color = Some(SemanticColor::from_iced(style.fill));
        semantics.state.radius = Some(f64::from(style.radius.top_left));
        Control::new(semantics, content)
            .decoration(
                Decoration::fill(Target::Whole, Paint::Fixed(style.fill))
                    .border(style.edge.width, style.edge.color)
                    .corners(style.radius),
            )
            .opacity(opacity)
            .into()
    }
}

#[cfg(test)]
mod tests;
