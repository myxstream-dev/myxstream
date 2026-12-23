//! The Omarchy skin's [`AudioStyle`] supplies audio control geometry.
//! Colours come from the skin's roles only. Hairlines are the
//! control edge token (1 px), the selection the strong edge (2 px).

use iced::border::Radius;
use myxstream_core::skin::ThemeMode;

use super::channel_icon::contrast_ratio;
use super::style::{
    AudioStyle, ChannelIconState, ChannelIconStyle, DuckingStyle, EffectGraphStyle, FaderState,
    FaderStyle, IconTileState, IconTileStyle, LoudnessStyle, MatrixCellState, MatrixCellStyle,
    MatrixEffectStyle, MatrixHeaderStyle, MeterStyle, SwatchState, SwatchStyle,
};
use super::tone::{least_alpha, lightens_on, mix, over, tone_towards};
use crate::om::control::{Paint, Target};
use crate::omarchy::OmarchyStyle;
use crate::style::{Decoration, RingStyle, Stroke};
use crate::theme::Skin;

fn alpha(mut color: iced::Color, value: f32) -> iced::Color {
    color.a = value;
    color
}

/// The meter toning: `color` toned hue-preserving to 3:1 against
/// `track`, lightened where `foreground` is the lighter of the two.
fn contrast_correct(
    color: iced::Color,
    track: iced::Color,
    foreground: iced::Color,
) -> iced::Color {
    super::tone::contrast_correct(color, track, 3.0, lightens_on(foreground, track))
}

/// The meter's track: `bg` with 12 % (light) or 10 % (dark) of `text_body`.
fn meter_track(skin: &Skin) -> iced::Color {
    let roles = skin.roles();
    let light = skin.tokens().mode == ThemeMode::Light;
    mix(roles.bg, roles.text_body, if light { 0.12 } else { 0.10 })
}

/// The skin's hairline opacity, of the
/// enhanced fader track and the matrix Lid's guide: 22 % of `text_body`
/// raised to the smallest opacity at which the hairline reaches 1.5:1
/// against every ground a hairline sits on: `bg` and the routed background
/// of every input colour (the fader track), and the meter track (the Lid's
/// guide).
fn hairline_alpha(style: OmarchyStyle, skin: &Skin) -> f32 {
    let roles = skin.roles();
    let effect = style.matrix_effect(skin);
    let grounds = [
        roles.red,
        roles.yellow,
        roles.orange,
        roles.green,
        roles.cyan,
        roles.blue,
        roles.magenta,
    ]
    .map(|input| effect.routed_background(roles, input).unwrap_or(roles.bg));
    let mut all = vec![roles.bg, meter_track(skin)];
    all.extend(grounds);
    least_alpha(roles.text_body, 0.22, 1.5, &all)
}

fn filled(color: iced::Color) -> Decoration {
    Decoration::fill(Target::Whole, Paint::Fixed(color))
}

fn outline(width: f32, color: iced::Color) -> Decoration {
    Decoration::empty(Target::Whole).border(width, color)
}

impl AudioStyle for OmarchyStyle {
    /// A 16 px lane; a 6 px `bgDeep` track 5 px
    /// down with a 1 px `borderDivider` hairline on top of it;
    /// a 4 px meter 6 px down; a 16 px `textBody` knob; the mute square
    /// `stateFill` with a 1 px `stateBorder`, red when muted, and its M in
    /// `bg` when muted, else `textBody`.
    fn fader(&self, skin: &Skin, state: FaderState) -> FaderStyle {
        let roles = skin.roles();
        let edge = skin.controls().edge;
        if state.enhanced {
            let background = skin.solid(state.cell_background.unwrap_or(roles.bg));
            return FaderStyle {
                lane_height: 18.0,
                track: filled(iced::Color {
                    a: skin.hairline_opacity(),
                    ..roles.text_body
                }),
                track_offset: 8.5,
                track_height: 1.0,
                meter_offset: 14.0,
                meter_height: 3.0,
                knob: filled(background).radius(9.0),
                knob_size: 18.0,
                knob_inner: Some(filled(roles.text_body).radius(6.0)),
                knob_inner_size: 12.0,
                knob_focus: state
                    .focused
                    .then(|| outline(2.0, roles.focus_ring).radius(11.0)),
                knob_focus_size: 22.0,
                scale_mark_width: 1.0,
                mute: filled(background).border(
                    edge,
                    if state.muted {
                        roles.red
                    } else {
                        roles.state_border
                    },
                ),
                mute_ink: if state.muted {
                    roles.red
                } else {
                    roles.text_body
                },
            };
        }
        let (mute_fill, mute_edge, mute_ink) = if state.muted {
            (roles.red, roles.red, roles.bg)
        } else {
            (roles.state_fill, roles.state_border, roles.text_body)
        };
        FaderStyle {
            lane_height: 16.0,
            track: filled(roles.bg_deep).border(edge, roles.border_divider),
            track_offset: 5.0,
            track_height: 6.0,
            meter_offset: 6.0,
            meter_height: 4.0,
            knob: filled(roles.text_body),
            knob_size: 16.0,
            knob_inner: None,
            knob_inner_size: 0.0,
            knob_focus: None,
            knob_focus_size: 0.0,
            scale_mark_width: 1.0,
            mute: filled(mute_fill).border(edge, mute_edge),
            mute_ink,
        }
    }

    /// Green, yellow, red; 4 px as the fader's meter. The muted role is `text_disabled`, toned
    /// towards `text_body` only as far as its 40 % fill needs to reach 1.3:1
    /// against the track.
    fn meter(&self, skin: &Skin) -> MeterStyle {
        let roles = skin.roles();
        let light = skin.tokens().mode == ThemeMode::Light;
        let track = meter_track(skin);
        let muted_alpha = 0.40;
        let muted = tone_towards(roles.text_disabled, roles.text_body, |muted| {
            contrast_ratio(over(muted, muted_alpha, track), track) >= 1.3
        });
        MeterStyle {
            height: 4.0,
            track,
            guide: Stroke::new(
                1.0,
                iced::Color {
                    a: skin.hairline_opacity(),
                    ..roles.text_body
                },
            ),
            notch: mix(track, roles.bg, 0.5),
            accent: contrast_correct(roles.accent, track, roles.text_body),
            yellow: contrast_correct(roles.yellow, track, roles.text_body),
            red: contrast_correct(roles.red, track, roles.text_body),
            hold: roles.text_heading,
            muted,
            peak_alpha: if light { 0.45 } else { 0.38 },
            muted_alpha,
            hold_width: 2.0,
            clip_width: 3.0,
            clip_gap: 2.0,
            notch_width: 1.0,
        }
    }

    /// `stateFill` when selected; 1 px
    /// `borderDivider` dividers; the cursor a 1 px `textBody` outline inside,
    /// the selection a 2 px accent outline inside.
    fn matrix_cell(&self, skin: &Skin, state: MatrixCellState) -> MatrixCellStyle {
        let roles = skin.roles();
        let controls = skin.controls();
        MatrixCellStyle {
            background: state.routed_color.and_then(|color| {
                self.matrix_effect(skin)
                    .routed_background(roles, color)
                    .map(filled)
            }),
            fill: if state.selected {
                filled(roles.state_fill)
            } else {
                Decoration::empty(Target::Whole)
            },
            divider: Stroke::new(controls.edge, roles.border_divider),
            cursor: (state.focused && !state.selected)
                .then(|| outline(controls.edge, roles.text_body)),
            selection: state
                .selected
                .then(|| outline(controls.edge_strong, roles.accent)),
        }
    }

    /// Header cells are cells (a selected output header takes the cell's
    /// selected look); the kind badge is a 1 px `borderDivider` box; the
    /// frame a 1 px `stateBorder` box.
    fn matrix_header(&self, skin: &Skin, state: MatrixCellState) -> MatrixHeaderStyle {
        let roles = skin.roles();
        let edge = skin.controls().edge;
        MatrixHeaderStyle {
            cell: self.matrix_cell(skin, state),
            kind_badge: outline(edge, roles.border_divider),
            frame: outline(edge, roles.state_border),
        }
    }

    /// [`hairline_alpha`], resolved once per skin.
    fn hairline_opacity(&self, skin: &Skin) -> f32 {
        hairline_alpha(*self, skin)
    }

    /// The effect layer: on a light skin a
    /// 10 % routed tint, pigments toned to 4.5:1 against it and alphas
    /// raised to the 0.6 power; on a dark one no tint, pigments toned only
    /// as far as 3:1 against `bg`, and alphas unchanged.
    fn matrix_effect(&self, skin: &Skin) -> MatrixEffectStyle {
        let (routed_tint, pigment_target, alpha_exponent) =
            if skin.tokens().mode == ThemeMode::Light {
                (0.10, 4.5, 0.6)
            } else {
                (0.0, 3.0, 1.0)
            };
        MatrixEffectStyle {
            ember_radius_min: 0.7,
            ember_radius_span: 1.5,
            scope_width: 1.0,
            scope_trace_width: 1.25,
            tide_edge_width: 1.0,
            routed_tint,
            pigment_target,
            alpha_exponent,
        }
    }

    /// A `bgDeeper` box with a 1 px `borderDivider`
    /// frame; 1 px grid and guides; 1.5 px curves; a thumbnail's 1 px curve;
    /// a 10 px handle with a 1 px edge.
    fn effect_graph(&self, skin: &Skin) -> EffectGraphStyle {
        let roles = skin.roles();
        let edge = skin.controls().edge;
        EffectGraphStyle {
            background: roles.bg_deeper,
            frame: Stroke::new(edge, roles.border_divider),
            grid: Stroke::new(edge, alpha(roles.text_body, 0.06)),
            guide_width: 1.0,
            curve_width: 1.5,
            thumbnail_width: 1.0,
            handle: 10.0,
            handle_edge: 1.0,
        }
    }

    /// 14 px, `bgDeeper` with a 1 px
    /// `borderDivider`, the reading 1 px inside, a 1 px accent marker.
    fn loudness(&self, skin: &Skin) -> LoudnessStyle {
        let roles = skin.roles();
        let edge = skin.controls().edge;
        LoudnessStyle {
            bar_height: 14.0,
            track: filled(roles.bg_deeper).border(edge, roles.border_divider),
            fill_inset: 1.0,
            marker: Stroke::new(1.0, roles.accent),
        }
    }

    /// A 6 px `bgDeep` track with a 1 px
    /// `borderDivider`; the yellow bar 1 px down, 4 px tall.
    fn ducking(&self, skin: &Skin) -> DuckingStyle {
        let roles = skin.roles();
        DuckingStyle {
            track: filled(roles.bg_deep).border(skin.controls().edge, roles.border_divider),
            track_height: 6.0,
            bar_inset: 1.0,
            bar_height: 4.0,
            bar: roles.yellow,
        }
    }

    /// A square box; the outline 2 px, 3 px out,
    /// `textHeading` on the keyboard swatch, else accent on the chosen one.
    fn swatch(&self, skin: &Skin, state: SwatchState) -> SwatchStyle {
        let roles = skin.roles();
        let color = if state.keyboard {
            Some(roles.text_heading)
        } else if state.selected {
            Some(roles.accent)
        } else {
            None
        };
        SwatchStyle {
            square: filled(state.colour),
            outline: color.map(|color| RingStyle {
                width: skin.controls().edge_strong,
                outset: 3.0,
                color,
                radius: Radius::default(),
            }),
        }
    }

    /// A solid, unrounded square; the glyph
    /// `max(8, round(size × 0.72))`, the letter `max(8, round(size × 0.6))`.
    fn channel_icon(&self, _skin: &Skin, state: ChannelIconState) -> ChannelIconStyle {
        ChannelIconStyle {
            square: filled(state.fill),
            glyph_scale: 0.72,
            letter_scale: 0.6,
            minimum: 8.0,
        }
    }

    /// `bgDeeper`, 2 px accent when selected,
    /// else 1 px `borderDivider`.
    fn audio_icon_tile(&self, skin: &Skin, state: IconTileState) -> IconTileStyle {
        let roles = skin.roles();
        let controls = skin.controls();
        let (width, color) = if state.selected {
            (controls.edge_strong, roles.accent)
        } else {
            (controls.edge, roles.border_divider)
        };
        IconTileStyle {
            frame: filled(roles.bg_deeper).border(width, color),
        }
    }
}

#[cfg(test)]
mod tests;
