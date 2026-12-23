//! The Omarchy skin implements [`FieldStyle`].
//! Colours come from the skin's roles and alpha roles.
//!
//! This file also holds the arms below, which `omarchy_core.rs` delegates to:
//! the field focus ring and the field-box chip (`om/text_input.rs`,
//! `om/number_field.rs`, the text area and the hotkey value box).

use iced::Color;
use iced::border::Radius;

use super::control::Decoration;
use super::style_core::{ChipKind, ChipState, ChipStyle, ControlScale, CoreStyle, RingTarget};
use super::style_fields::{
    FieldState, FieldStyle, NumberFieldStyle, TextAreaStyle, TextFieldStyle,
};
use crate::omarchy::OmarchyStyle;
use crate::style::{HoverPaint, RingStyle, Stroke};
use crate::theme::Skin;

/// `color` at the alpha role `alpha` (`OmTheme.alpha(color, a)`).
fn at_alpha(color: Color, alpha: f32) -> Color {
    Color {
        a: color.a * alpha,
        ..color
    }
}

/// The edge colour every Om field shares: red while invalid, accent while
/// focused, else `stateBorder`.
fn edge_color(skin: &Skin, state: FieldState) -> Color {
    let roles = skin.roles();
    if state.invalid {
        roles.red
    } else if state.focused {
        roles.accent
    } else {
        roles.state_border
    }
}

impl FieldStyle for OmarchyStyle {
    /// `OmTextInput`: 31 px tall at every scale,
    /// text 10 px from either side (none when quiet), the focus
    /// or hover fill, a 1 px edge or, quiet, only a 1 px bottom
    /// rule in the same colour, square, `fsBody` at leading 1.3,
    /// a 35 % `textBody` selection, the placeholder in
    /// `textDisabled`, the 2 px ring 1 px outside, 0.45
    /// opacity when disabled.
    fn text_field(
        &self,
        skin: &Skin,
        state: FieldState,
        quiet: bool,
        scale: ControlScale,
    ) -> TextFieldStyle {
        let roles = skin.roles();
        let controls = skin.controls();
        let typography = skin.typography();
        let stroke = Stroke::new(controls.edge, edge_color(skin, state));
        let fill = if quiet {
            HoverPaint {
                rest: Color::TRANSPARENT,
                hover: Color::TRANSPARENT,
                tween_ms: 0,
            }
        } else {
            HoverPaint {
                rest: if state.focused {
                    roles.state_fill_hover
                } else {
                    roles.state_fill
                },
                hover: roles.state_fill_hover,
                tween_ms: 0,
            }
        };
        TextFieldStyle {
            height: if scale == ControlScale::App {
                controls.height_app
            } else {
                31.0
            },
            inset: if quiet {
                0.0
            } else if scale == ControlScale::App {
                controls.padding_x_app
            } else {
                10.0
            },
            fill,
            edge: (!quiet).then_some(stroke),
            underline: quiet.then_some(stroke),
            radius: Radius::default(),
            text_pixels: if scale == ControlScale::App {
                typography.body_app
            } else {
                typography.body
            },
            leading: typography.control_leading,
            value_ink: roles.text_body,
            placeholder_ink: roles.text_disabled,
            selection: at_alpha(roles.text_body, skin.alpha().selection),
            opacity: if state.enabled {
                1.0
            } else {
                skin.alpha().disabled
            },
            ring: state.shows_ring.then(|| {
                self.focus_ring(
                    skin,
                    RingTarget::Field {
                        invalid: state.invalid,
                    },
                )
            }),
        }
    }

    /// `XTextAreaField`: the field box (`stateFill`, a 1 px
    /// accent or `stateBorder` edge, radius 4: the core field-box chip),
    /// text 8 px inside it at `fsBody` and at least
    /// `72 − 2 × 8` tall, an accent selection, the
    /// placeholder in `textSecondary`, the counter 4 px below
    /// in `textSecondary`, red past the limit.
    fn text_area(&self, skin: &Skin, state: FieldState) -> TextAreaStyle {
        let roles = skin.roles();
        let chip = ChipState {
            enabled: state.enabled,
            focused: state.focused,
            invalid: state.invalid,
            ..ChipState::default()
        };
        TextAreaStyle {
            frame: self.chip(skin, ChipKind::FieldBox, chip).decoration,
            padding: 8.0,
            min_height: 56.0,
            text_pixels: skin.typography().body,
            value_ink: roles.text_body,
            placeholder_ink: roles.text_secondary,
            selection: roles.accent,
            counter_gap: 4.0,
            counter_ink: roles.text_secondary,
            counter_over_ink: roles.red,
        }
    }

    /// `OmNumberField`: 30 px shell controls; the app scale
    /// follows qs.Ui at 28 px. Body text at leading 1, 10 px inset,
    /// the focus fill and a 1 px edge, a 35 % `textBody`
    /// selection (the shared `OmTheme` text selection), a 28 px stepper
    /// column 1 px inside the edge with 9 px `▲`/`▼` in
    /// `textSecondary`, `textHeading` and a `stateFillHover` fill under the
    /// pointer, 1 px `borderDivider` rules, the 2 px
    /// ring 1 px outside, 0.45 opacity when disabled.
    fn number_field(
        &self,
        skin: &Skin,
        state: FieldState,
        scale: ControlScale,
    ) -> NumberFieldStyle {
        let roles = skin.roles();
        let controls = skin.controls();
        let typography = skin.typography();
        let (height, text_pixels) = match scale {
            ControlScale::App => (controls.height_app, typography.body_app),
            ControlScale::Shell | ControlScale::Compact => (controls.height, typography.body),
        };
        NumberFieldStyle {
            height,
            text_pixels,
            leading: typography.number_leading,
            text_padding: if scale == ControlScale::App {
                controls.padding_x_app
            } else {
                10.0
            },
            fill: if state.focused {
                roles.state_fill_hover
            } else {
                roles.state_fill
            },
            edge: Stroke::new(controls.edge, edge_color(skin, state)),
            radius: Radius::default(),
            value_ink: roles.text_body,
            selection: at_alpha(roles.text_body, skin.alpha().selection),
            stepper_width: 28.0,
            stepper_inset: controls.edge,
            stepper_glyph_pixels: 9,
            stepper_ink: HoverPaint {
                rest: roles.text_secondary,
                hover: roles.text_heading,
                tween_ms: 0,
            },
            stepper_fill: HoverPaint {
                rest: Color::TRANSPARENT,
                hover: roles.state_fill_hover,
                tween_ms: 0,
            },
            // Square, like the box.
            stepper_radius: (Radius::default(), Radius::default()),
            divider: self.divider(skin),
            opacity: if state.enabled {
                1.0
            } else {
                skin.alpha().disabled
            },
            ring: state.shows_ring.then(|| {
                self.focus_ring(
                    skin,
                    RingTarget::Field {
                        invalid: state.invalid,
                    },
                )
            }),
        }
    }
}

/// [`RingTarget::Field`](crate::style::RingTarget::Field): 2 px, 1 px out,
/// accent, or red around an invalid field.
pub(crate) fn field_ring(skin: &Skin, invalid: bool) -> RingStyle {
    let roles = skin.roles();
    let controls = skin.controls();
    RingStyle {
        width: controls.ring_width,
        outset: controls.ring_outset,
        color: if invalid { roles.red } else { roles.accent },
        radius: Radius::default(),
    }
}

/// [`ChipKind::FieldBox`](crate::style::ChipKind::FieldBox): `stateFill`
/// inside a 1 px edge (red invalid, accent focused, `stateBorder` at rest),
/// radius 4 (the text area, the hotkey value box).
pub(crate) fn field_box_chip(skin: &Skin, state: ChipState) -> ChipStyle {
    let roles = skin.roles();
    let stroke = if state.invalid {
        roles.red
    } else if state.focused || state.active {
        roles.accent
    } else {
        roles.state_border
    };
    let fill = if state.active {
        Color {
            a: skin.alpha().active_field,
            ..roles.accent
        }
    } else if state.hovered {
        roles.state_fill_hover
    } else {
        roles.state_fill
    };
    ChipStyle::plain(
        Decoration::boxed(
            Some(fill),
            Stroke::new(skin.controls().edge, stroke),
            Radius::from(4.0),
        ),
        roles.text_body,
    )
}
