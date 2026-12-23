//! The Omarchy skin implements [`ControlStyle`].
//! Colours come from the skin's roles.
//! Every focus indication comes
//! from [`CoreStyle::focus_ring`].
//!
//! This file also holds the focus-ring arms `omarchy_core.rs` delegates to
//! ([`tab_ring`], [`knob_ring`], [`switch_ring`], at the end of this file):
//! the edges the tabs, slider and switch draw.

use iced::border::Radius;
use iced::font::Weight;
use iced::{Color, Padding, Size};

use super::control::{Paint, Target};
use super::style_controls::{
    ControlStyle, MenuItemState, MenuItemStyle, MenuPreviewStyle, PopupSurfaceStyle, SelectState,
    SelectStyle, SliderStyle, SwitchRowStyle, SwitchState, SwitchStyle, TabStyle, TabsState,
    TabsStyle, ToggleKind, ToggleState, ToggleStyle,
};
use super::style_core::{CoreStyle, RingTarget};
use super::tabs::TabsVariant;
use crate::omarchy::OmarchyStyle;
use crate::style::{Decoration, HoverPaint, Mark, RingStyle, Stroke};
use crate::text::TextRole;
use crate::theme::Skin;

impl ControlStyle for OmarchyStyle {
    /// `OmTabs`: a transparent strip, 1 px `stateBorder` frame when
    /// joined (1 px accent while focus shows), the row inset 1 px inside
    /// it; 6/8/0 px gaps (strip/segmented/joined); the current tab filled
    /// `stateFillSelected` with heading ink, others hovering
    /// `stateFillHover` over 120 ms (segmented ones at rest `stateFill`
    /// with a 1 px `stateBorder` box, the current one's box transparent and
    /// its label bold); 1 px `stateBorder` rules between joined tabs; 10 px
    /// insets, the ordinal 8 px before the label; body (title when `app`)
    /// at leading 1.3. A disabled tab keeps the other tabs' rest fill and
    /// edge, does not answer hover, and takes `textDisabled` ink.
    fn tabs(&self, skin: &Skin, state: TabsState) -> TabsStyle {
        let roles = skin.roles();
        let controls = skin.controls();
        let joined = state.variant == TabsVariant::Joined;
        let segmented = state.variant == TabsVariant::Segmented;
        let height = if state.compact {
            controls.height_compact
        } else if state.app {
            controls.height_app
        } else {
            controls.height
        };
        let mut frame = Decoration::fill(Target::Whole, Paint::Fixed(Color::TRANSPARENT));
        if state.shows_focus {
            let ring = self.focus_ring(skin, RingTarget::Tab);
            frame = frame.border(ring.width, ring.color);
        } else if joined {
            frame = frame.border(controls.edge, roles.state_border);
        }
        let fast_ms = skin.motion().fast_ms;
        let current = TabStyle {
            fill: HoverPaint {
                rest: roles.state_fill_selected,
                hover: roles.state_fill_selected,
                tween_ms: fast_ms,
            },
            edge: segmented.then_some(Stroke::new(controls.edge, Color::TRANSPARENT)),
            radius: Radius::default(),
            ink: roles.text_heading,
            ordinal_ink: roles.text_heading,
            weight: if segmented {
                Weight::Bold
            } else {
                Weight::Normal
            },
        };
        let other = TabStyle {
            fill: HoverPaint {
                rest: if segmented {
                    roles.state_fill
                } else {
                    Color::TRANSPARENT
                },
                hover: roles.state_fill_hover,
                tween_ms: fast_ms,
            },
            edge: segmented.then_some(Stroke::new(controls.edge, roles.state_border)),
            radius: Radius::default(),
            ink: roles.text_body,
            ordinal_ink: roles.text_secondary,
            weight: Weight::Normal,
        };
        // A tab that cannot be chosen (R9FX-A): the other tabs' rest fill
        // and edge, no hover, disabled ink.
        let disabled = TabStyle {
            fill: HoverPaint {
                rest: other.fill.rest,
                hover: other.fill.rest,
                tween_ms: fast_ms,
            },
            ink: roles.text_disabled,
            ordinal_ink: roles.text_disabled,
            ..other
        };
        TabsStyle {
            height,
            frame,
            segment_ring: self.focus_ring(skin, RingTarget::Tab),
            frame_inset: if joined { 1.0 } else { 0.0 },
            gap: match state.variant {
                TabsVariant::Strip => 6.0,
                TabsVariant::Segmented => 8.0,
                TabsVariant::Joined => 0.0,
            },
            current,
            other,
            disabled,
            divider: joined.then_some(Stroke::new(controls.edge, roles.state_border)),
            cell_padding: Padding::default().left(10).right(10),
            ordinal_gap: 8.0,
            caption_role: TextRole::Body,
            leading: skin.typography().control_leading,
        }
    }

    /// `OmSwitch`: a square 42×22 track (30×18 small) with a square
    /// 16 px thumb (12 px) 3 px from the ends; the checked track
    /// `stateFillSelected` without an edge, otherwise `stateFill` with a
    /// 1 px `stateBorder` edge; a 2 px accent edge while focus shows; the
    /// thumb body ink when checked, secondary otherwise; the track colour
    /// over 100 ms, the thumb over 120 ms.
    fn switch(&self, skin: &Skin, state: SwitchState) -> SwitchStyle {
        let roles = skin.roles();
        let motion = skin.motion();
        let edge = if state.shows_focus {
            let ring = self.focus_ring(skin, RingTarget::Switch);
            Some(Stroke::new(ring.width, ring.color))
        } else if state.checked {
            None
        } else {
            Some(Stroke::new(skin.controls().edge, roles.state_border))
        };
        SwitchStyle {
            track: if state.small {
                Size::new(30.0, 18.0)
            } else {
                Size::new(42.0, 22.0)
            },
            thumb: if state.small { 12.0 } else { 16.0 },
            inset: 3.0,
            track_radius: Radius::default(),
            thumb_radius: Radius::default(),
            track_fill: if state.checked {
                roles.state_fill_selected
            } else {
                roles.state_fill
            },
            thumb_color: if state.checked {
                roles.text_body
            } else {
                roles.text_secondary
            },
            edge,
            track_ms: motion.switch_ms,
            thumb_ms: motion.fast_ms,
        }
    }

    /// `OmSwitchRow`: a transparent box with a 1 px `stateBorder`
    /// edge (accent, as a focused tab strip's frame, while the switch shows
    /// focus), 12 px above and below, 16 px at the sides, the body 14 px
    /// before the switch; a bold heading title 2 px above a secondary
    /// 11 px description.
    fn switch_row(&self, skin: &Skin, shows_focus: bool) -> SwitchRowStyle {
        let roles = skin.roles();
        let edge = if shows_focus {
            // A 1 px accent edge on the box's own
            // border, outset 0. That is `RingTarget::Tab`'s geometry (the
            // tab strip's frame); `Control` and `Field`
            // are 2 px rings 1 px outside.
            let ring = self.focus_ring(skin, RingTarget::Tab);
            Stroke::new(ring.width, ring.color)
        } else {
            Stroke::new(skin.controls().edge, roles.state_border)
        };
        SwitchRowStyle {
            padding: Padding::from([12, 16]),
            body_gap: 14.0,
            title_gap: 2.0,
            fill: Color::TRANSPARENT,
            edge,
            radius: Radius::default(),
            title_ink: roles.text_heading,
            title_weight: Weight::Bold,
            description_ink: roles.text_secondary,
            description_role: TextRole::BodySmall,
        }
    }

    /// `OmCheckbox`, `OmRadio`: a 16 px box (2 px corners on
    /// the checkbox, square radio), `stateFill` hovering `stateFillHover`
    /// (a checked checkbox `stateFillSelected`), a 1 px `stateBorder` edge
    /// (transparent on a checked checkbox); the checkbox's 14 px `✓` and
    /// the radio's 8 px square in heading ink; the label 8 px after the
    /// box; 0.45 opacity when disabled; the 2 px accent ring 2 px outside
    /// the box while focus shows.
    fn toggle(&self, skin: &Skin, state: ToggleState) -> ToggleStyle {
        let roles = skin.roles();
        let checkbox = state.kind == ToggleKind::Checkbox;
        let fill = if checkbox && state.checked {
            HoverPaint {
                rest: roles.state_fill_selected,
                hover: roles.state_fill_selected,
                tween_ms: 0,
            }
        } else {
            HoverPaint {
                rest: roles.state_fill,
                hover: roles.state_fill_hover,
                tween_ms: 0,
            }
        };
        let (radius, mark, mark_ink) = if checkbox {
            (
                Radius::from(2.0),
                state.checked.then_some(Mark::Glyph("✓", 14)),
                roles.text_heading,
            )
        } else {
            (
                Radius::default(),
                Some(Mark::Square(8.0)),
                if state.checked {
                    roles.text_heading
                } else {
                    Color::TRANSPARENT
                },
            )
        };
        ToggleStyle {
            box_size: 16.0,
            radius,
            fill,
            edge: Stroke::new(
                skin.controls().edge,
                if checkbox && state.checked {
                    Color::TRANSPARENT
                } else {
                    roles.state_border
                },
            ),
            mark,
            mark_ink,
            label_gap: 8.0,
            opacity: if state.enabled {
                1.0
            } else {
                skin.alpha().disabled
            },
            ring: state
                .shows_focus
                .then(|| self.focus_ring(skin, RingTarget::Box)),
        }
    }

    /// `OmSlider`: a square 4 px `borderStrong` groove, no fill, a
    /// square 16 px knob in body ink (heading ink hovered or dragged), with
    /// the standard control focus ring around the complete slider.
    fn slider(&self, skin: &Skin, shows_focus: bool) -> SliderStyle {
        let roles = skin.roles();
        SliderStyle {
            track_thickness: 4.0,
            track_radius: Radius::default(),
            track_color: roles.border_strong,
            filled: None,
            knob: Size::new(16.0, 16.0),
            knob_radius: Radius::default(),
            knob_fill: HoverPaint {
                rest: roles.text_body,
                hover: roles.text_heading,
                tween_ms: 0,
            },
            ring: shows_focus.then(|| self.focus_ring(skin, RingTarget::Control)),
        }
    }

    /// `OmSelect`: a square trigger (28 px dense, else the control
    /// height), `stateFill` hovering `stateFillHover` (also while open or
    /// showing focus: the restrained focus fill), a 1 px
    /// `stateBorder` edge (red when invalid); 10 px insets (12 `app`), a
    /// 14 px icon cell 6 px before the caption, `▾` at 12 px in secondary
    /// ink 8 px after it; a body (title) caption, disabled ink when
    /// disabled; a 16 px caption-role red error line 2 px below; the
    /// tooltip on the popup surface with 4/8 px insets; 0.45 opacity when
    /// disabled.
    fn select(&self, skin: &Skin, state: SelectState) -> SelectStyle {
        let roles = skin.roles();
        let controls = skin.controls();
        let rest = if state.open || state.shows_focus {
            roles.state_fill_hover
        } else {
            roles.state_fill
        };
        let trigger = Decoration::fill(
            Target::Whole,
            Paint::Hover {
                rest,
                hover: roles.state_fill_hover,
            },
        )
        .border(
            controls.edge,
            if state.invalid {
                roles.red
            } else {
                roles.state_border
            },
        );
        let height = if state.dense {
            28.0
        } else if state.app {
            controls.height_app
        } else {
            controls.height
        };
        SelectStyle {
            height,
            trigger,
            inset: if state.app {
                controls.padding_x_app
            } else {
                10.0
            },
            icon_width: 14.0,
            icon_gap: 6.0,
            chevron_gap: 8.0,
            chevron: Mark::Glyph("▾", 12),
            chevron_ink: roles.text_secondary,
            caption_role: TextRole::Body,
            caption_ink: if state.enabled {
                roles.text_body
            } else {
                roles.text_disabled
            },
            error_height: 16.0,
            error_gap: 2.0,
            error_role: TextRole::Caption,
            error_ink: roles.red,
            opacity: if state.enabled {
                1.0
            } else {
                skin.alpha().disabled
            },
            ring: state
                .shows_focus
                .then(|| self.focus_ring(skin, RingTarget::Control)),
        }
    }

    /// `OmMenuItem`: a square row, `stateFillHover` while hovered or
    /// keyboard-current, else `stateFillSelected` when marked, else
    /// transparent; a body-size `✓` in heading ink (red when destructive)
    /// in a 14 px cell 8 px from the left, an icon cell 4 px after it, the
    /// text 6 px after that and 8 px from the right; body ink (red when
    /// destructive), a secondary caption description. Disabled rows use
    /// only neutral disabled ink, never hover or destructive tint.
    fn menu_item(&self, skin: &Skin, state: MenuItemState) -> MenuItemStyle {
        let roles = skin.roles();
        let rest = if !state.enabled {
            Color::TRANSPARENT
        } else if state.keyboard_current {
            roles.state_fill_hover
        } else if state.marked {
            roles.state_fill_selected
        } else {
            Color::TRANSPARENT
        };
        MenuItemStyle {
            fill: HoverPaint {
                rest,
                hover: if state.enabled {
                    roles.state_fill_hover
                } else {
                    Color::TRANSPARENT
                },
                tween_ms: 0,
            },
            radius: Radius::default(),
            mark: Mark::Glyph("✓", skin.typography().body),
            mark_ink: if !state.enabled {
                roles.text_disabled
            } else if state.destructive {
                roles.red
            } else {
                roles.text_heading
            },
            mark_inset: 8.0,
            cell_width: 14.0,
            icon_gap: 4.0,
            text_padding: Padding::default().left(6).right(8),
            divider_gap: 3.0,
            ink: if !state.enabled {
                roles.text_disabled
            } else if state.destructive {
                roles.red
            } else {
                roles.text_body
            },
            description_role: TextRole::Caption,
            description_ink: if state.enabled {
                roles.text_secondary
            } else {
                roles.text_disabled
            },
            opacity: if state.enabled {
                1.0
            } else {
                skin.alpha().disabled
            },
        }
    }

    /// Previews contained in 176 × 40
    /// on 50 px rows, 3 px corners and a hairline in the divider colour; a
    /// placeholder is the menu ground inside that hairline.
    fn menu_preview(&self, skin: &Skin) -> MenuPreviewStyle {
        let divider = self.divider(skin);
        MenuPreviewStyle {
            cell: Size::new(176.0, 40.0),
            row_height: 50.0,
            radius: Radius::from(3.0),
            edge: Stroke::new(divider.thickness, divider.color),
            placeholder: self.popup_surface(skin).fill,
        }
    }

    /// A square `bgDeep` frame with a 1 px
    /// `stateBorder` edge, no shadow, the content inset 1 px. The select's
    /// tooltip and the tooltip chip (`omarchy_core.rs`) draw on it too.
    fn popup_surface(&self, skin: &Skin) -> PopupSurfaceStyle {
        let roles = skin.roles();
        PopupSurfaceStyle {
            fill: roles.bg_deep,
            edge: Stroke::new(skin.controls().edge, roles.state_border),
            radius: Radius::default(),
            shadow: None,
            inset: 1.0,
        }
    }
}

/// [`RingTarget::Tab`](crate::style::RingTarget::Tab): the tab strip's
/// frame turns a 1 px accent edge.
pub(crate) fn tab_ring(skin: &Skin) -> RingStyle {
    edge_ring(skin.controls().edge, skin)
}

/// [`RingTarget::Knob`](crate::style::RingTarget::Knob): a 1 px accent
/// border on the slider knob.
pub(crate) fn knob_ring(skin: &Skin) -> RingStyle {
    edge_ring(skin.controls().edge, skin)
}

/// [`RingTarget::Switch`](crate::style::RingTarget::Switch): the track's
/// edge turns 2 px accent.
pub(crate) fn switch_ring(skin: &Skin) -> RingStyle {
    edge_ring(skin.controls().ring_width, skin)
}

/// An accent stroke of `width` on the target's own edge.
fn edge_ring(width: f32, skin: &Skin) -> RingStyle {
    RingStyle {
        width,
        outset: 0.0,
        color: skin.roles().accent,
        radius: Radius::default(),
    }
}
