//! The Omarchy skin implements [`OverlayStyle`].
//! Colours come from the skin's roles and alpha roles.

use iced::Color;
use iced::border::Radius;

use super::style_overlays::{DialogStyle, OverlayStyle, ScrollBarStyle, ToastStyle};
use super::toast::ToastStatus;
use crate::omarchy::OmarchyStyle;
use crate::style::{HoverPaint, Stroke};
use crate::theme::Skin;

impl OverlayStyle for OmarchyStyle {
    /// A square `bg` frame, a 2 px accent edge
    /// (`accent`) or a 1 px `stateBorder` one, no shadow.
    fn dialog(&self, skin: &Skin, accent: bool) -> DialogStyle {
        let roles = skin.roles();
        let controls = skin.controls();
        DialogStyle {
            frame_fill: roles.bg,
            edge: if accent {
                Stroke::new(controls.edge_strong, roles.accent)
            } else {
                Stroke::new(controls.edge, roles.state_border)
            },
            radius: Radius::default(),
            shadow: None,
        }
    }

    /// The severity token is the solid ground. Each ground independently selects
    /// white when it reaches WCAG AA, otherwise the skin's dark ink.
    fn toast(&self, skin: &Skin, status: ToastStatus) -> ToastStyle {
        let roles = skin.roles();
        let ground = match status {
            ToastStatus::Success => roles.green,
            ToastStatus::Warning => roles.yellow,
            ToastStatus::Error => roles.red,
            ToastStatus::Neutral => roles.blue,
        };
        let ink = self.ink_on_status(skin, ground);
        ToastStyle {
            padding: 14.0,
            text_gap: 10.0,
            line_gap: 2.0,
            fill: ground,
            edge: Stroke::new(skin.controls().edge, ground),
            radius: Radius::default(),
            glyph_pixels: 16,
            glyph_width: 16.0,
            glyph_ink: ink,
            title_ink: ink,
            detail_ink: ink,
            close_ink: HoverPaint {
                rest: ink,
                hover: ink,
                tween_ms: 0,
            },
        }
    }

    /// White where it reaches WCAG AA (4.5:1) on `ground`, otherwise the
    /// skin's dark ink, worked out per theme from its tokens.
    fn ink_on_status(&self, skin: &Skin, ground: Color) -> Color {
        let light_ink = crate::theme::iced_color(myxstream_core::skin::omarchy::status_light_ink());
        if crate::audio::channel_icon::contrast_ratio(light_ink, ground) < 4.5 {
            skin.roles().builtin.base
        } else {
            light_ink
        }
    }

    /// The scroll bar: a square 6 px thumb inside 2 px of padding, no rail,
    /// `borderStrong` at rest and `textSecondary` while dragged, shown at
    /// 0.75 while active.
    fn scroll_bar(&self, skin: &Skin) -> ScrollBarStyle {
        let roles = skin.roles();
        ScrollBarStyle {
            thumb_width: 6.0,
            padding: 2.0,
            radius: Radius::default(),
            thumb: roles.border_strong,
            thumb_dragged: roles.text_secondary,
            rail: None,
            active_opacity: skin.alpha().scroll_bar_active,
        }
    }
}
