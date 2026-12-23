//! The Omarchy skin implements [`DeckStyle`].
//! Colours come from the skin's roles and alpha roles.
//! Every focus
//! ring starts from [`CoreStyle::focus_ring`] `Tile` (the rail tab's
//! 2 px accent, 2 px inside) and positions it on the focused control.

use iced::border::Radius;
use iced::font::Weight;
use iced::{Color, Padding};

use super::ghost::GhostKind;
use super::style::{
    CarouselFrameStyle, DashStyle, DeckStyle, GestureListStyle, GestureRowState, GestureRowStyle,
    GhostStyle, HeroStyle, InsertionMarkStyle, KeyTileStyle, NewPageSlotStyle, PagerChipState,
    PagerChipStyle, RailStyle, RailTabStyle, SetupStyle, StateRailStyle, StateRowState,
    StateRowStyle, StripZoneState, StripZoneStyle, TreeRowState, TreeRowStyle,
};
use crate::audio::channel_icon::contrast_ratio;
use crate::audio::tone::{least_alpha_either_blend, tone_towards};
use crate::om::control::{Decoration, Paint, Target, faded};
use crate::omarchy::OmarchyStyle;
use crate::style::{
    ChipState, ChipStyle, CoreStyle, HoverPaint, Mark, RingStyle, RingTarget, Stroke,
};
use crate::theme::Skin;

/// The side identifiers are subordinate labels: they reach the skin's
/// component and large-label threshold, 3:1.
const SIDE_IDENTIFIER_CONTRAST: f64 = 3.0;

/// A fill (`None`: no fill) with an inside edge (a zero width: none).
fn framed(fill: Option<Color>, edge: Stroke) -> Decoration {
    Decoration::empty(Target::Whole)
        .paint(fill.map(Paint::Fixed))
        .border(edge.width, edge.color)
}

/// A fill that follows the pointer, with an optional inside edge.
fn hover_fill(rest: Color, hover: Color, edge: Option<Stroke>) -> Decoration {
    let decoration = Decoration::fill(Target::Whole, Paint::Hover { rest, hover });
    match edge {
        Some(edge) => decoration.border(edge.width, edge.color),
        None => decoration,
    }
}

impl OmarchyStyle {
    /// The deck's focus ring: the core `Tile` ring moved to `outset` in
    /// `color`.
    fn deck_ring(self, skin: &Skin, outset: f32, color: Color) -> RingStyle {
        RingStyle {
            outset,
            color,
            ..self.focus_ring(skin, RingTarget::Tile)
        }
    }
}

impl DeckStyle for OmarchyStyle {
    fn device_chassis(&self, tokens: &myxstream_core::skin::Tokens) -> myxstream_core::skin::Color {
        super::theme_chassis(tokens)
    }

    fn hero(&self, skin: &Skin) -> HeroStyle {
        let roles = skin.roles();
        HeroStyle {
            chassis: crate::theme::iced_color(skin.tokens().chrome.scrim_drawer),
            chassis_edge: roles.border_strong,
            carousel_shade: roles.scrim_drawer,
            carousel_shadow: roles.scrim_drawer,
            ripple: roles.accent,
            chassis_radius: 14.0,
            chassis_edge_width: skin.controls().edge_strong,
            carousel_edge_width: 1.5,
            key_radius: 5.0,
            ripple_width: skin.controls().edge_strong,
        }
    }

    fn setup(&self, skin: &Skin) -> SetupStyle {
        SetupStyle {
            veil: skin.roles().bg,
            error_edge: Stroke::new(skin.controls().edge, skin.roles().red),
            error_padding: skin.metrics().space(12.0),
            step_mark_width: 16.0,
            step_height: 20.0,
        }
    }

    /// `strokeStyle` accent, `lineWidth: 1`, `setLineDash([4, 4])`.
    fn dashed_outline(&self, skin: &Skin) -> DashStyle {
        DashStyle {
            on: 4.0,
            off: 4.0,
            width: skin.controls().edge,
            color: skin.roles().accent,
        }
    }

    /// A 2 px accent bar reaching 4 px past
    /// the face at both ends, under an 8 px round head.
    fn insertion_mark(&self, skin: &Skin) -> InsertionMarkStyle {
        InsertionMarkStyle {
            width: 2.0,
            overhang: 4.0,
            head: 8.0,
            color: skin.roles().accent,
        }
    }

    fn tray_caption_width_cap(&self, tile_width: f32) -> f32 {
        (tile_width * 1.4).floor()
    }

    /// One 2 px (`edge_strong`) solid
    /// outline, `border_strong` at rest and the ground's ink on the current
    /// slot; the
    /// side planes stroke 1 px (`edge`); the candidate wash `stateFillHover`,
    /// the hot wash `stateFillSelected`. The resting colour is the deck
    /// frame: on a light theme `border_strong` takes the
    /// smallest available shift that clears both the chassis and current
    /// stroke; a dark theme keeps the base pixels.
    fn key_tile(&self, skin: &Skin) -> KeyTileStyle {
        let roles = skin.roles();
        let width = skin.controls().edge_strong;
        let faces = skin.device_faces();
        let dark = skin.tokens().mode == myxstream_core::skin::ThemeMode::Dark;
        let current = if dark {
            faces.ink
        } else {
            tone_towards(faces.accent, faces.dial_accent, |current| {
                contrast_ratio(current, faces.key) >= 3.0
                    && contrast_ratio(current, faces.strip) >= 3.0
                    && contrast_ratio(current, faces.dial_fill) >= 3.0
                    && contrast_ratio(current, faces.chassis) >= 3.0
            })
        };
        let chassis = faces.chassis;
        let meets =
            |frame| contrast_ratio(frame, chassis) >= 3.0 && contrast_ratio(frame, current) >= 3.0;
        let frame = if dark {
            // The base frame, kept pixel-exact on dark themes.
            let base_chassis = crate::theme::iced_color(skin.tokens().chrome.scrim_drawer);
            tone_towards(roles.border_strong, base_chassis, |frame| {
                contrast_ratio(frame, current) >= 3.0
            })
        } else {
            let candidates = [
                tone_towards(roles.border_strong, chassis, |frame| {
                    contrast_ratio(frame, current) >= 3.0
                }),
                tone_towards(roles.border_strong, current, |frame| {
                    contrast_ratio(frame, chassis) >= 3.0
                }),
                tone_towards(roles.border_strong, faces.key, meets),
                tone_towards(roles.border_strong, faces.ink, meets),
            ];
            candidates
                .into_iter()
                .filter(|candidate| meets(*candidate))
                .min_by(|left, right| {
                    let distance = |colour: Color| {
                        (colour.r - roles.border_strong.r).powi(2)
                            + (colour.g - roles.border_strong.g).powi(2)
                            + (colour.b - roles.border_strong.b).powi(2)
                    };
                    distance(*left).total_cmp(&distance(*right))
                })
                .unwrap_or_else(|| {
                    tone_towards(roles.border_strong, current, |frame| {
                        contrast_ratio(frame, chassis) >= 3.0
                    })
                })
        };
        KeyTileStyle {
            frame: Stroke::new(width, frame),
            current: Stroke::new(width, current),
            plane_width: skin.controls().edge,
            drop_candidate_fill: roles.state_fill_hover,
            drop_hot_fill: roles.state_fill_selected,
            source_opacity: 0.4,
        }
    }

    /// The panel and its dividers wear the key's
    /// outline; a current or hot segment's run of it is the current stroke;
    /// a hot segment fills `stateFillSelected`.
    fn strip_zone(&self, skin: &Skin, state: StripZoneState) -> StripZoneStyle {
        let key = self.key_tile(skin);
        StripZoneStyle {
            frame: key.frame,
            current: key.current,
            current_divider: skin.device_faces().ink,
            wash: if state.hot {
                key.drop_hot_fill
            } else {
                Color::TRANSPARENT
            },
            drop_candidate_fill: key.drop_candidate_fill,
            source_opacity: key.source_opacity,
        }
    }

    /// The overlay-panel ground and edge, with the audio inspector's tab
    /// rules.
    fn rail(&self, skin: &Skin) -> RailStyle {
        let roles = skin.roles();
        RailStyle {
            ground: roles.bg_deep,
            edge: Stroke::NONE,
            rule: Stroke::new(skin.controls().edge, roles.border_divider),
        }
    }

    /// `color: hover.hovered ? textHeading : textBody`, a
    /// `textSecondary` count, the core `Tile` ring.
    fn rail_tab(&self, skin: &Skin) -> RailTabStyle {
        let roles = skin.roles();
        RailTabStyle {
            label_ink: HoverPaint {
                rest: roles.text_body,
                hover: roles.text_heading,
                tween_ms: 0,
            },
            count_ink: roles.text_secondary,
            ring: self.focus_ring(skin, RingTarget::Tile),
        }
    }

    /// The rail's 1 px `borderDivider` right edge.
    fn state_rail(&self, skin: &Skin) -> StateRailStyle {
        StateRailStyle {
            divider: Stroke::new(skin.controls().edge, skin.roles().border_divider),
        }
    }

    /// Chosen fills
    /// `stateFillSelected`, a choosable row hovers `stateFillHover`; a 1 px
    /// accent edge on the chosen row while the list shows focus; a
    /// `textSecondary` index, the name `textHeading` when chosen, the
    /// caption "active" in accent.
    fn state_row(&self, skin: &Skin, state: StateRowState) -> StateRowStyle {
        let roles = skin.roles();
        let rest = if state.chosen {
            roles.state_fill_selected
        } else {
            Color::TRANSPARENT
        };
        let hover = if state.chosen {
            roles.state_fill_selected
        } else if state.choosable {
            roles.state_fill_hover
        } else {
            Color::TRANSPARENT
        };
        // The focused list's chosen row
        // shows a 2 px heading stroke, so the stop is visible. The row is
        // on the desktop surface, so it keeps the heading ink.
        let edge = (state.shows_focus && state.chosen)
            .then(|| Stroke::new(skin.controls().edge_strong, roles.text_heading));
        StateRowStyle {
            decoration: hover_fill(rest, hover, edge),
            index_ink: roles.text_secondary,
            name_ink: if state.chosen {
                roles.text_heading
            } else {
                roles.text_body
            },
            when_ink: roles.text_secondary,
            active_pixels: skin.typography().caption,
            active_ink: roles.accent,
            thumbnail: 28.0,
        }
    }

    /// The sheet's 1 px `borderDivider` rule.
    fn gesture_list(&self, skin: &Skin) -> GestureListStyle {
        GestureListStyle {
            rule: Stroke::new(skin.controls().edge, skin.roles().border_divider),
        }
    }

    /// No fill at rest, `stateFillHover` under
    /// the pointer when selectable, a 1 px accent edge on the chosen row
    /// while the rows show focus, a 1 px `borderDivider` top rule, the
    /// label accent when chosen, quiet lines `textSecondary`, a bold accent
    /// "›", 0.45 opacity when unselectable.
    fn gesture_row(&self, skin: &Skin, state: GestureRowState) -> GestureRowStyle {
        let roles = skin.roles();
        let hover = if state.selectable {
            roles.state_fill_hover
        } else {
            Color::TRANSPARENT
        };
        let edge = (state.shows_focus && state.chosen)
            .then(|| Stroke::new(skin.controls().edge, roles.accent));
        GestureRowStyle {
            decoration: hover_fill(Color::TRANSPARENT, hover, edge),
            rule: Stroke::new(skin.controls().edge, roles.border_divider),
            label_ink: if state.chosen {
                roles.accent
            } else {
                roles.text_body
            },
            action_ink: if state.quiet {
                roles.text_secondary
            } else {
                roles.text_heading
            },
            meta_ink: roles.text_secondary,
            marker: Mark::Glyph("›", skin.typography().body),
            marker_ink: roles.accent,
            marker_weight: Weight::Bold,
            opacity: if state.selectable {
                1.0
            } else {
                skin.alpha().disabled
            },
        }
    }

    /// Selected fills `stateFillSelected`,
    /// hovered or focused `stateFillHover`; a group's 1 px `borderDivider`
    /// bottom rule; a 2 px accent ring on the row's edge. A container
    /// stage's insertion line is 2 px of accent.
    fn tree_row(&self, skin: &Skin, state: TreeRowState) -> TreeRowStyle {
        let roles = skin.roles();
        let fill = if state.selected {
            roles.state_fill_selected
        } else if state.hovered || state.shows_focus {
            roles.state_fill_hover
        } else {
            Color::TRANSPARENT
        };
        TreeRowStyle {
            fill,
            group_rule: state
                .group
                .then(|| Stroke::new(skin.controls().edge, roles.border_divider)),
            ring: self.deck_ring(skin, 0.0, roles.accent),
            insertion: Stroke::new(2.0, roles.accent),
        }
    }

    /// The `tile` variant: `bgDeeper` with a
    /// 2 px accent edge, the whole item at 0.92; an 18 px glyph 4 px above
    /// the label (2 for dials); the "+" badge 3 px in from the top right.
    fn ghost(&self, skin: &Skin, kind: GhostKind) -> GhostStyle {
        let roles = skin.roles();
        let opacity = skin.alpha().drag_ghost;
        GhostStyle {
            body: framed(
                Some(faded(roles.bg_deeper, opacity)),
                Stroke::new(2.0, faded(roles.accent, opacity)),
            ),
            opacity,
            glyph_pixels: 18,
            gap: match kind {
                GhostKind::Keys => 4.0,
                GhostKind::Dials => 2.0,
            },
            badge_inset: Padding::default().top(3).right(3),
            badge_edge: Stroke::new(2.0, roles.drag_badge_edge),
            badge_mark_width: 2.0,
            glyph_ink: roles.text_heading,
            label_ink: roles.text_body,
            badge_ink: roles.accent,
        }
    }

    /// `pageFrame`: `bg` with a 1 px `borderDivider` edge mixed toward the
    /// accent by a hold; the current slot's
    /// 2 px accent focus frame on its edge. The side planes'
    /// identifiers (`text_heading`, drawn over the page) take a
    /// subordinate opacity, raised to the least that reaches 3:1 against
    /// the page whichever way the renderer blends; on a
    /// light skin the identifiers draw the heavier weight.
    fn carousel_frame(&self, skin: &Skin) -> CarouselFrameStyle {
        let roles = skin.roles();
        CarouselFrameStyle {
            fill: roles.bg,
            edge_width: skin.controls().edge,
            edge: roles.border_divider,
            hold_edge: roles.accent,
            slot_ring: self.deck_ring(skin, 0.0, roles.accent),
            side_identifier_alpha: least_alpha_either_blend(
                roles.text_heading,
                super::carousel::SIDE_IDENTIFIER_ALPHA,
                SIDE_IDENTIFIER_CONTRAST,
                roles.bg,
            ),
            identifier_bold: skin.tokens().mode == myxstream_core::skin::ThemeMode::Light,
        }
    }

    /// `PagerCell`: `stateFillSelected`
    /// when selected, else `stateFillHover` under the pointer; the boxed
    /// `[+]` a 1 px `stateBorder` edge; ink heading (bold) when selected,
    /// body when available, disabled otherwise; a 2 px accent ring on the
    /// cell's edge.
    fn pager_chip(&self, skin: &Skin, state: PagerChipState) -> PagerChipStyle {
        let roles = skin.roles();
        let rest = if state.selected {
            roles.state_fill_selected
        } else {
            Color::TRANSPARENT
        };
        let hover = if state.selected {
            roles.state_fill_selected
        } else {
            roles.state_fill_hover
        };
        let edge = state
            .boxed
            .then(|| Stroke::new(skin.controls().edge, roles.state_border));
        PagerChipStyle {
            decoration: hover_fill(rest, hover, edge),
            ink: if state.selected {
                roles.text_heading
            } else if state.available {
                roles.text_body
            } else {
                roles.text_disabled
            },
            weight: if state.selected {
                Weight::Bold
            } else {
                Weight::Normal
            },
            ring: self.deck_ring(skin, 0.0, roles.accent),
        }
    }

    /// `bg` under a `stateBorder` dashed frame.
    fn new_page_slot(&self, skin: &Skin) -> NewPageSlotStyle {
        let roles = skin.roles();
        NewPageSlotStyle {
            ground: roles.bg,
            frame: self.dashed_outline(skin).with_color(roles.state_border),
        }
    }
}

/// [`RingTarget::Tile`](crate::style::RingTarget::Tile), the arm
/// `om/omarchy_core.rs` delegates here: 2 px accent, 2 px inside the tile
/// (`anchors.margins: 2`). Verified by the
/// `x_actions_rail/*_focused` digests; every deck ring starts from it.
pub(crate) fn tile_ring(skin: &Skin) -> RingStyle {
    RingStyle {
        width: skin.controls().ring_width,
        outset: -2.0,
        color: skin.roles().accent,
        radius: Radius::default(),
    }
}

/// [`ChipKind::Tile`](crate::style::ChipKind::Tile): a filled deck tile,
/// `bgDeeper` inside a 1 px `borderDivider` edge that the selection
/// replaces with 2 px accent. Unused in `deck/`:
/// a key draws [`DeckStyle::key_tile`], which also knows empty and dashed
/// keys.
pub(crate) fn tile_chip(skin: &Skin, state: ChipState) -> ChipStyle {
    let roles = skin.roles();
    let stroke = if state.selected {
        Stroke::new(2.0, roles.accent)
    } else {
        Stroke::new(skin.controls().edge, roles.border_divider)
    };
    ChipStyle::plain(
        Decoration::boxed(Some(roles.bg_deeper), stroke, Radius::default()),
        roles.text_body,
    )
}

/// [`ChipKind::Ghost`](crate::style::ChipKind::Ghost): the drag ghost's
/// body as [`DeckStyle::ghost`] draws it: `bgDeeper` inside a 2 px accent
/// edge, both at `alpha.drag_ghost`.
pub(crate) fn ghost_chip(skin: &Skin) -> ChipStyle {
    let roles = skin.roles();
    let opacity = skin.alpha().drag_ghost;
    ChipStyle::plain(
        Decoration::boxed(
            Some(faded(roles.bg_deeper, opacity)),
            Stroke::new(2.0, faded(roles.accent, opacity)),
            Radius::default(),
        ),
        roles.text_body,
    )
}

#[cfg(test)]
#[path = "style_tests.rs"]
mod tests;
