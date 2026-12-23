//! The Omarchy skin implements [`PickerStyle`].
//! Colours come from the skin's roles.
//!
//! The chip arms (`om/omarchy_core.rs` delegates to them) are
//! below: `swatch_chip` (the `color` field's swatch, the colour picker's
//! preview), `preview_chip` and `icon_tile_chip` (the icon tile's frame,
//! which [`PickerStyle::icon_tile`] paints). The `swatch_chip` and
//! `icon_tile_chip` values are verified by the `fields` and `pickers`
//! digests; no `ChipKind::Preview` site exists yet, so `preview_chip` is
//! unverified.

use iced::border::Radius;
use iced::{Color, Padding};

use super::style::{
    HotkeyBoxState, HotkeyBoxStyle, IconTileStyle, PackRowState, PackRowStyle, PickerStyle,
    SwatchState, SwatchTileStyle, TileState,
};
use crate::audio::channel_icon::ink_is_bright;
use crate::om::control::{Paint, Target};
use crate::omarchy::OmarchyStyle;
use crate::style::{
    ChipKind, ChipState, ChipStyle, CoreStyle, Decoration, HoverPaint, RingStyle, Stroke,
};
use crate::theme::Skin;

impl PickerStyle for OmarchyStyle {
    /// 36 px square swatches 4 px apart, a
    /// 1 px `borderDivider` edge; the selection frame is 2 px, 3 px outside
    /// (`anchors.margins: -3`), `textHeading` while keyboard focus shows on
    /// it, else `accent`.
    fn colour_swatch(&self, skin: &Skin, state: SwatchState) -> SwatchTileStyle {
        let roles = skin.roles();
        let controls = skin.controls();
        let selection = (state.current || state.focused).then(|| RingStyle {
            width: controls.ring_width,
            outset: 3.0,
            color: if state.focused && state.focus_visible {
                roles.text_heading
            } else {
                roles.accent
            },
            radius: Radius::default(),
        });
        SwatchTileStyle {
            size: 36.0,
            gap: 4.0,
            edge: Stroke::new(controls.edge, roles.border_divider),
            radius: Radius::default(),
            selection,
        }
    }

    /// The field box (`stateFill`, 1 px
    /// `stateBorder`, radius 4, 30 px tall); while recording an `accent`
    /// wash at 12 % and an `accent` edge. The text sits 8 px in from each
    /// side, `textBody` when it shows a hotkey or the recording prompt,
    /// else `textSecondary`.
    fn hotkey_box(&self, skin: &Skin, state: HotkeyBoxState) -> HotkeyBoxStyle {
        let roles = skin.roles();
        let mut chip = self.chip(
            skin,
            ChipKind::FieldBox,
            ChipState {
                active: state.recording,
                ..ChipState::default()
            },
        );
        chip.padding = Padding::default().left(8).right(8);
        chip.height = None;
        chip.ink = if state.recording || state.assigned {
            roles.text_body
        } else {
            roles.text_secondary
        };
        HotkeyBoxStyle {
            chip,
            height: skin.controls().height,
        }
    }

    /// A `bgDeeper` tile with a 1 px
    /// `borderDivider` edge, a `stateFillHover` wash under the pointer, a
    /// 2 px `accent` edge when selected and a 1 px `textHeading` frame 3 px
    /// outside while keyboard focus shows on it. Square.
    fn icon_tile(&self, skin: &Skin, state: TileState) -> IconTileStyle {
        let roles = skin.roles();
        let controls = skin.controls();
        IconTileStyle {
            frame: icon_tile_chip(skin, ChipState::default()).decoration,
            hover: state
                .hovered
                .then(|| Decoration::fill(Target::Whole, Paint::Fixed(roles.state_fill_hover))),
            selection: state.selected.then(|| {
                Decoration::empty(Target::Whole).border(controls.edge_strong, roles.accent)
            }),
            focus: state.focus_shown.then(|| {
                Decoration::ring_styled(
                    Target::Whole,
                    &RingStyle {
                        width: controls.edge,
                        outset: 3.0,
                        color: roles.text_heading,
                        radius: Radius::default(),
                    },
                )
            }),
        }
    }

    /// Transparent at rest, `stateFillHover`
    /// under the pointer (no tween); a 1 px `accent` frame on the row while
    /// keyboard focus shows on it, and one 3 px outside the Remove link.
    fn pack_row(&self, skin: &Skin, state: PackRowState) -> PackRowStyle {
        let roles = skin.roles();
        let edge = skin.controls().edge;
        let ring = |outset: f32| RingStyle {
            width: edge,
            outset,
            color: roles.accent,
            radius: Radius::default(),
        };
        PackRowStyle {
            fill: HoverPaint {
                rest: Color::TRANSPARENT,
                hover: roles.state_fill_hover,
                tween_ms: 0,
            },
            ring: state.focus_shown.then(|| ring(0.0)),
            remove_ring: state.remove_focus_shown.then(|| ring(3.0)),
        }
    }
}

/// [`ChipKind::Swatch`](crate::style::ChipKind::Swatch): the colour (data)
/// inside a 1 px `borderStrong` edge, square. Its label chooses the more
/// contrasting of the skin's deep and bright inks.
pub(crate) fn swatch_chip(skin: &Skin, color: Color) -> ChipStyle {
    let roles = skin.roles();
    let ink = if ink_is_bright(color, roles.bg, roles.text_heading) {
        roles.text_heading
    } else {
        roles.bg
    };
    ChipStyle::plain(
        Decoration::boxed(
            Some(color),
            Stroke::new(skin.controls().edge, roles.border_strong),
            Radius::default(),
        ),
        ink,
    )
}

/// A fixed leading swatch in an Outline button. The edge begins with the
/// skin border and is toned only when either adjacent ground would lose it.
pub(crate) fn colour_button_swatch(skin: &Skin, color: Color) -> ChipStyle {
    use crate::audio::channel_icon::contrast_ratio;
    use crate::audio::tone::tone_towards;

    let roles = skin.roles();
    let meets = |edge| contrast_ratio(edge, color) >= 3.0 && contrast_ratio(edge, roles.bg) >= 3.0;
    let dark = tone_towards(roles.border_strong, roles.bg, meets);
    let bright = tone_towards(roles.border_strong, roles.text_heading, meets);
    let least = |edge| contrast_ratio(edge, color).min(contrast_ratio(edge, roles.bg));
    let edge = if least(dark) >= least(bright) {
        dark
    } else {
        bright
    };
    ChipStyle::plain(
        Decoration::boxed(Some(color), Stroke::new(1.0, edge), Radius::default()),
        roles.text_body,
    )
    .fixed_size(14.0)
}

/// [`ChipKind::Preview`](crate::style::ChipKind::Preview): a 1 px
/// `borderDivider` frame around an image, no fill.
pub(crate) fn preview_chip(skin: &Skin) -> ChipStyle {
    let roles = skin.roles();
    ChipStyle::plain(
        Decoration::boxed(
            None,
            Stroke::new(skin.controls().edge, roles.border_divider),
            Radius::default(),
        ),
        roles.text_body,
    )
}

/// [`ChipKind::IconTile`](crate::style::ChipKind::IconTile): `bgDeeper`
/// inside a 1 px `borderDivider` edge whatever the state; the hover fill
/// and the 2 px accent selection are overlays the picker draws above the
/// preview.
pub(crate) fn icon_tile_chip(skin: &Skin, _state: ChipState) -> ChipStyle {
    let roles = skin.roles();
    ChipStyle::plain(
        Decoration::boxed(
            Some(roles.bg_deeper),
            Stroke::new(skin.controls().edge, roles.border_divider),
            Radius::default(),
        ),
        roles.text_body,
    )
}

#[cfg(test)]
mod tests;
