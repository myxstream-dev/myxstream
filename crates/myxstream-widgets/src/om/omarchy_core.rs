//! The Omarchy skin implements [`CoreStyle`].
//! Colours come from the skin's roles and alpha roles.
//!
//! Some arms are delegated to the Omarchy file of the family that owns them:
//!
//! | Arm | Function |
//! |---|---|
//! | `focus_ring(Tab)` | `om/omarchy_controls.rs::tab_ring` |
//! | `focus_ring(Knob)` | `om/omarchy_controls.rs::knob_ring` |
//! | `focus_ring(Switch)` | `om/omarchy_controls.rs::switch_ring` |
//! | `focus_ring(Field { invalid })` | `om/omarchy_fields.rs::field_ring` |
//! | `focus_ring(Tile)` | `deck/omarchy_style.rs::tile_ring` |
//! | `chip(FieldBox)` | `om/omarchy_fields.rs::field_box_chip` |
//! | `chip(Swatch(colour))` | `pickers/omarchy_style.rs::swatch_chip` |
//! | `chip(Preview)` | `pickers/omarchy_style.rs::preview_chip` |
//! | `chip(IconTile)` | `pickers/omarchy_style.rs::icon_tile_chip` |
//! | `chip(Tile)` | `deck/omarchy_style.rs::tile_chip` |
//! | `chip(Ghost)` | `deck/omarchy_style.rs::ghost_chip` |

use iced::border::Radius;
use iced::font::Weight;
use iced::{Color, Padding};

use super::button::ButtonVariant;
use super::control::{Paint, faded};
use super::display::BadgeStatus;
use super::style_controls::ControlStyle;
use super::style_core::{
    ButtonState, ButtonStyle, ChipKind, ChipState, ChipStyle, ControlScale, CoreStyle,
    DividerStyle, EmptyStateStyle, FieldsLayout, KeyValueListStyle, KeycapStyle,
    ProgressMarkerStyle, RingTarget, ScrimKind, ScrimStyle, SurfaceStyle,
};
use super::{omarchy_controls, omarchy_fields};
use crate::deck::omarchy_style as deck;
use crate::omarchy::OmarchyStyle;
use crate::pickers::omarchy_style as pickers;
use crate::style::{Decoration, HoverPaint, RingStyle, Stroke};
use crate::theme::Skin;

impl CoreStyle for OmarchyStyle {
    /// `OmButton`: transparent at rest (secondary), emphasis
    /// by a 1 px edge and the ink, a fill only while hovered or selected,
    /// 11 px shell side insets (10 px at app scale), a 14 px glyph 8 px
    /// before the caption, 30/28/26 px tall per scale, 0.45 opacity when
    /// disabled.
    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive style table keeps every button state visually auditable"
    )]
    fn button(&self, skin: &Skin, state: ButtonState) -> ButtonStyle {
        let roles = skin.roles();
        let transparent = Color::TRANSPARENT;
        let inverse_selected =
            state.selected && !state.card && state.variant == ButtonVariant::Outline;
        // `edge` and `ink`.
        let edge = if state.card && state.selected {
            roles.accent
        } else {
            match state.variant {
                ButtonVariant::Primary => roles.accent,
                ButtonVariant::Danger => roles.red,
                ButtonVariant::Outline => roles.state_border,
                ButtonVariant::Secondary | ButtonVariant::Link if state.card => roles.state_border,
                ButtonVariant::Secondary | ButtonVariant::Link => transparent,
            }
        };
        let base_ink = match state.variant {
            ButtonVariant::Primary | ButtonVariant::Link => roles.accent,
            ButtonVariant::Danger => roles.red,
            ButtonVariant::Outline | ButtonVariant::Secondary => roles.text_body,
        };
        let interacting_ink = if inverse_selected {
            roles.bg
        } else if state.danger_on_interaction {
            roles.red
        } else {
            base_ink
        };
        let rest_ink = if inverse_selected {
            roles.bg
        } else if state.danger_on_interaction && state.shows_focus {
            roles.red
        } else {
            base_ink
        };
        // `color`.
        let selected_card_fill = faded(roles.accent, roles.state_fill_hover.a);
        let rest_fill = if state.card && state.selected {
            selected_card_fill
        } else if inverse_selected {
            roles.accent
        } else if state.selected {
            roles.state_fill_selected
        } else if state.card {
            roles.bg
        } else if matches!(
            state.variant,
            ButtonVariant::Secondary | ButtonVariant::Link
        ) {
            transparent
        } else {
            roles.state_fill
        };
        let hover_fill = if state.card && state.selected {
            selected_card_fill
        } else if inverse_selected {
            roles.accent
        } else if state.selected {
            roles.state_fill_selected
        } else {
            roles.state_fill_hover
        };
        let controls = skin.controls();
        let typography = skin.typography();
        // `implicitWidth = ceil(glyph + caption) + 22`; a block caption is
        // anchored 10 px from the left edge.
        let padding = if state.card {
            Padding::from(skin.metrics().space(12.0))
        } else if state.block {
            Padding::default().left(10).right(12)
        } else if state.scale == ControlScale::App {
            Padding::from([0.0, controls.padding_x_app])
        } else {
            Padding::default().left(11).right(11)
        };
        let (height, caption_pixels) = match state.scale {
            ControlScale::Compact => (controls.height_compact, typography.body),
            ControlScale::App => (controls.height_app, typography.body_app),
            ControlScale::Shell => (controls.height, typography.body),
        };
        ButtonStyle {
            fill: HoverPaint {
                rest: rest_fill,
                hover: hover_fill,
                tween_ms: skin.motion().fast_ms,
            },
            edge: Stroke::new(
                controls.edge,
                if state.selected && !state.card {
                    transparent
                } else {
                    edge
                },
            ),
            radius: Radius::default(),
            ink: HoverPaint {
                rest: rest_ink,
                hover: interacting_ink,
                tween_ms: 0,
            },
            selected_weight: Weight::Bold,
            caption_pixels,
            leading: typography.control_leading,
            padding,
            height,
            glyph_pixels: 14,
            gap: 8.0,
            opacity: if state.enabled {
                1.0
            } else {
                skin.alpha().disabled
            },
            ring: state
                .shows_focus
                .then(|| self.focus_ring(skin, RingTarget::Control)),
        }
        .neutral_disabled(skin, state.enabled)
    }

    /// A square accent stroke: 2 px, 1 px outside a control
    /// and 2 px outside a check box; the other targets delegate to their owners
    /// (the table above).
    fn focus_ring(&self, skin: &Skin, target: RingTarget) -> RingStyle {
        let controls = skin.controls();
        let outset = match target {
            RingTarget::Control => controls.ring_outset,
            RingTarget::Box => controls.ring_outset_box,
            RingTarget::Field { invalid } => return omarchy_fields::field_ring(skin, invalid),
            RingTarget::Tab => return omarchy_controls::tab_ring(skin),
            RingTarget::Knob => return omarchy_controls::knob_ring(skin),
            RingTarget::Switch => return omarchy_controls::switch_ring(skin),
            RingTarget::Tile => return deck::tile_ring(skin),
        };
        RingStyle {
            width: controls.ring_width,
            outset,
            color: skin.roles().accent,
            radius: Radius::default(),
        }
    }

    /// `bgDeeper` at 0.55 under a dialogue; black at 0x99 alpha (0.6) under
    /// the drawer.
    fn scrim(&self, skin: &Skin, kind: ScrimKind) -> ScrimStyle {
        let (ink, alpha) = match kind {
            ScrimKind::Dialog => (skin.roles().bg_deeper, skin.alpha().scrim),
            ScrimKind::Drawer => (skin.roles().scrim_drawer, skin.alpha().scrim_drawer),
        };
        ScrimStyle {
            color: Color { a: alpha, ..ink },
        }
    }

    /// The window colour is `bg`.
    #[expect(
        clippy::cast_precision_loss,
        reason = "compositor radii that fit a window are exactly representable as f32"
    )]
    fn window_surface(&self, skin: &Skin) -> SurfaceStyle {
        SurfaceStyle {
            fill: skin.glass(skin.roles().bg),
            radius: skin.metrics().corner_radius as f32,
        }
    }

    /// `windowBorder`: a 2 px accent frame.
    fn window_frame(&self, skin: &Skin) -> Stroke {
        Stroke::new(skin.controls().edge_strong, skin.roles().accent)
    }

    /// Square boxes with a 1 px edge: badge, keycap
    /// and tooltip (the popup surface); the other
    /// kinds delegate to their owners (the table above).
    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive match keeps each core chip style auditable"
    )]
    fn chip(&self, skin: &Skin, kind: ChipKind, state: ChipState) -> ChipStyle {
        let roles = skin.roles();
        let edge = skin.controls().edge;
        let square = Radius::default();
        match kind {
            ChipKind::Badge(status) => {
                let tone = status.tone(roles);
                ChipStyle {
                    decoration: Decoration::boxed(None, Stroke::new(edge, tone), square),
                    padding: Padding::default().left(7).right(7),
                    width: None,
                    height: Some(20.0),
                    ink: if status == BadgeStatus::Neutral {
                        roles.text_body
                    } else {
                        tone
                    },
                }
            }
            ChipKind::Keycap => ChipStyle {
                // `width: cap + 8; height: cap + 4`, bgDeep, 1 px stateBorder.
                decoration: Decoration::boxed(
                    Some(roles.bg_deep),
                    Stroke::new(edge, roles.state_border),
                    square,
                ),
                padding: Padding::from([2, 4]),
                width: None,
                height: None,
                ink: roles.text_body,
            },
            ChipKind::Tooltip => {
                // The popup surface.
                let surface = self.popup_surface(skin);
                let mut style = ChipStyle::plain(
                    Decoration::boxed(Some(surface.fill), surface.edge, surface.radius),
                    roles.text_body,
                );
                let vertical = skin.metrics().space(4.0);
                let horizontal = skin.metrics().space(8.0);
                style.padding = Padding {
                    top: vertical,
                    right: horizontal,
                    bottom: vertical,
                    left: horizontal,
                };
                style
            }
            ChipKind::FieldBox => omarchy_fields::field_box_chip(skin, state),
            ChipKind::OverlayPanel => ChipStyle::plain(
                Decoration::boxed(
                    Some(roles.bg_deep),
                    Stroke::new(edge, roles.state_border),
                    square,
                ),
                roles.text_body,
            ),
            ChipKind::Swatch(color) => pickers::swatch_chip(skin, color),
            ChipKind::ColourButtonSwatch(color) => pickers::colour_button_swatch(skin, color),
            ChipKind::Preview => pickers::preview_chip(skin),
            ChipKind::IconTile => pickers::icon_tile_chip(skin, state),
            ChipKind::Tile => deck::tile_chip(skin, state),
            ChipKind::Ghost => deck::ghost_chip(skin),
            ChipKind::StatusDot(tone) => ChipStyle::plain(
                Decoration::boxed(None, Stroke::NONE, square).paint(Some(Paint::Fixed(tone))),
                roles.text_body,
            )
            .fixed_size(8.0),
            ChipKind::Banner(severity) => ChipStyle::plain(
                Decoration::boxed(Some(roles.warning_surface), Stroke::NONE, square).edges(
                    crate::style::Edges {
                        left: Some(Stroke::new(3.0, severity)),
                        ..crate::style::Edges::NONE
                    },
                ),
                roles.text_body,
            ),
            ChipKind::Callout(status) => {
                let tone = status.tone(roles);
                ChipStyle::plain(
                    Decoration::boxed(
                        Some(roles.state_fill),
                        Stroke::new(edge, tone),
                        Radius::from(4.0),
                    ),
                    roles.text_body,
                )
                .padding(iced::Padding::from([
                    f32::from(u16::try_from(skin.metrics().control_padding_y).unwrap_or(u16::MAX)),
                    f32::from(u16::try_from(skin.metrics().control_padding_x).unwrap_or(u16::MAX)),
                ]))
            }
            ChipKind::NavItem => ChipStyle::plain(
                Decoration::boxed(
                    state.hovered.then_some(roles.state_fill_hover),
                    if state.focused {
                        Stroke::new(edge, roles.state_border)
                    } else {
                        Stroke::NONE
                    },
                    square,
                )
                .edges(crate::style::Edges {
                    left: state.selected.then(|| Stroke::new(3.0, roles.accent)),
                    ..crate::style::Edges::NONE
                }),
                if state.selected {
                    roles.text_heading
                } else {
                    roles.text_body
                },
            ),
        }
    }

    /// 1 px of `borderDivider`.
    fn divider(&self, skin: &Skin) -> DividerStyle {
        DividerStyle {
            thickness: skin.controls().edge,
            color: skin.roles().border_divider,
        }
    }

    /// Caps and joiners 6 px apart, a secondary `+`.
    fn keycap(&self, skin: &Skin) -> KeycapStyle {
        KeycapStyle {
            gap: 6.0,
            joiner_ink: skin.roles().text_secondary,
        }
    }

    /// Values 14 px right of the key column, rows
    /// 8 px apart, 4 when dense.
    fn key_value_list(&self, _skin: &Skin, dense: bool) -> KeyValueListStyle {
        KeyValueListStyle {
            column_gap: 14.0,
            row_gap: if dense { 4.0 } else { 8.0 },
        }
    }

    /// 18 px padding, 8 px gaps, a 24 px glyph, a
    /// description capped at 420 px, hints 12 px from their label and 4 px
    /// apart, 4 px above the hint list and the action row.
    fn empty_state(&self, _skin: &Skin) -> EmptyStateStyle {
        EmptyStateStyle {
            padding: 18.0,
            gap: 8.0,
            glyph_pixels: 24,
            description_width: 420.0,
            hint_gap: 12.0,
            hint_row_gap: 4.0,
            group_top: 4.0,
            action_gap: 8.0,
        }
    }

    fn progress_marker(&self, skin: &Skin) -> ProgressMarkerStyle {
        ProgressMarkerStyle {
            track: Decoration::boxed(
                Some(skin.roles().bg_deeper),
                Stroke::NONE,
                Radius::from(4.0),
            ),
            fill: Decoration::boxed(Some(skin.roles().accent), Stroke::NONE, Radius::from(4.0)),
            width: 162.0,
            height: 8.0,
            error_size: 8.0,
        }
    }

    /// Columns 20 px apart, a 20 px
    /// header row, rows 8 px apart (5 dense, 14 in two columns); not scaled.
    fn fields_layout(&self, _skin: &Skin) -> FieldsLayout {
        FieldsLayout {
            column_gap: 20.0,
            header_height: 20.0,
            row_gap: 8.0,
            row_gap_dense: 5.0,
            row_gap_two_columns: 14.0,
            editor_label_gap: 4.0,
            editor_section_gap: 14.0,
            editor_rule_heading_gap: 8.0,
            editor_heading_field_gap: 6.0,
            editor_header_body_gap: 12.0,
            editor_panel_padding: 14.0,
            editor_footer_padding: 12.0,
            editor_scrollbar_width: 4.0,
            editor_tooltip_width: 320.0,
            editor_preview_gap: 10.0,
            editor_key_preview_size: 48.0,
            editor_dial_preview_width: 96.0,
            editor_dial_preview_height: 48.0,
        }
    }
}
