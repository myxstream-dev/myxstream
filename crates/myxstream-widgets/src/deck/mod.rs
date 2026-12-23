//! Control Desk canvas widgets.
//!
//! Each widget reads `Tokens` only. Selection, focus, the drag in flight, the drop decision and the
//! carousel's transition are application state: the
//! widgets draw them from their inputs and publish typed events the screen
//! maps into its `Message`. A drag source owns only its gesture: it starts
//! the drag past its threshold, captures moves only from then on, and
//! reports window-logical positions read from `cursor.land()` plus the
//! translation iced passes to `overlay` (see [`canvas`]).
//!
//! - [`dashed::XDashedOutline`]: the 1 px `[4, 4]` dashed frame, as quads.
//! - [`key::XDeckKey`]: one key: face, glyph and title, selection, focus
//!   ring, meter, drag source, drop target.
//! - [`strip::XTouchStrip`]: the touch display split into dial zones.
//! - [`carousel::XPageCarousel`]: the keystoned page carousel with the New
//!   page slot and pager; its pure reducer is [`carousel::model`], its
//!   app-owned clocks [`carousel::controller::Carousel`], and its neighbour
//!   faces are CPU rasters ([`carousel::compose`], [`carousel::warp`]).
//! - [`ghost::DeckDragGhost`]: the tile that follows a drag.
//! - [`action_tree::XActionTree`]: the Plugin → Category → Action library.
//! - [`rail::XActionsRail`]: the closed actions dock's Keys/Dials tabs.
//! - [`state_rail::XKeyStateRail`]: the key editor's preview and states.
//! - [`gesture_list::XGestureList`]: the key editor's gesture rows.
//!
//! Untrusted images (deckd faces, plugin artwork) reach these widgets only
//! as [`face::FaceImage`]s decoded by `myxstream-artwork`; no SVG handle is
//! built here except from bundled icons through
//! [`IconProvider`](crate::icons::IconProvider).

pub mod action_tree;
pub mod canvas;
pub mod carousel;
pub mod dashed;
pub mod device_geometry;
pub mod face;
pub mod gesture_list;
pub mod ghost;
pub mod hero;
pub mod insertion;
pub mod key;
pub mod nodes;
pub mod rail;
pub mod ring;
pub mod state_rail;
pub mod strip;
pub mod workbench_layout;

pub use myxstream_core::deck_geometry::glyph_bar_font_limit;

/// The workbench's physical-device palette, resolved independently of the
/// desktop surface palette: the chassis follows the desktop skin while the
/// key and strip
/// grounds are the deck palette's, the ones deckd
/// composes faces on (`key_surface` for the key, `background_deep` for the
/// strip display and the Neo window; always dark); the ink and
/// accent are resolved by the same [`KeyPalette`] contrast rules as
/// deckd-rendered faces; the accent at
/// the arc target, as every use draws it as a mark: the dial ring and
/// pointer, the touch points, the key meter, the carousel's hold edge and
/// slot ring.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeviceFaceColors {
    pub chassis: iced::Color,
    pub key: iced::Color,
    pub strip: iced::Color,
    pub ink: iced::Color,
    pub accent: iced::Color,
    pub chassis_ink: iced::Color,
    pub dial_fill: iced::Color,
    pub dial_accent: iced::Color,
    pub dial_ink: iced::Color,
}

/// The deck accent is drawn only as marks (the dial ring and pointer, the
/// touch points, the key meter, the carousel ring): it reaches the glyph and
/// arc target, 3:1.
const DIAL_ARC_CONTRAST: f64 = 3.0;

impl DeviceFaceColors {
    #[must_use]
    pub fn resolve(
        palette: myxstream_artwork::KeyPalette,
        chassis: myxstream_core::skin::Color,
        mode: myxstream_core::skin::ThemeMode,
    ) -> Self {
        let [key, strip] = [palette.key_surface, palette.background_deep];
        let device_grounds = [key, strip];
        let chassis_ground = [chassis, key, strip];
        let ink = match mode {
            myxstream_core::skin::ThemeMode::Dark => palette.face_ink_for(&chassis_ground),
            myxstream_core::skin::ThemeMode::Light => palette.face_ink_for(&device_grounds),
        };
        let accent = match mode {
            myxstream_core::skin::ThemeMode::Dark => {
                palette.face_role_for(palette.blue, &chassis_ground, DIAL_ARC_CONTRAST)
            }
            myxstream_core::skin::ThemeMode::Light => {
                palette.face_role_for(palette.blue, &device_grounds, DIAL_ARC_CONTRAST)
            }
        };
        let dial = shift_hsl_lightness(
            crate::theme::iced_color(chassis),
            match mode {
                myxstream_core::skin::ThemeMode::Light => -0.06,
                myxstream_core::skin::ThemeMode::Dark => 0.06,
            },
        );
        let dial_core = core_color(dial);
        Self {
            chassis: crate::theme::iced_color(chassis),
            key: crate::theme::iced_color(key),
            strip: crate::theme::iced_color(strip),
            ink: crate::theme::iced_color(ink),
            accent: crate::theme::iced_color(accent),
            chassis_ink: crate::theme::iced_color(match mode {
                myxstream_core::skin::ThemeMode::Dark => ink,
                myxstream_core::skin::ThemeMode::Light => palette.face_ink(chassis),
            }),
            dial_fill: dial,
            dial_accent: crate::theme::iced_color(match mode {
                myxstream_core::skin::ThemeMode::Dark => accent,
                myxstream_core::skin::ThemeMode::Light => {
                    palette.face_role_for(palette.blue, &[dial_core], DIAL_ARC_CONTRAST)
                }
            }),
            dial_ink: crate::theme::iced_color(match mode {
                myxstream_core::skin::ThemeMode::Dark => ink,
                myxstream_core::skin::ThemeMode::Light => palette.face_ink(dial_core),
            }),
        }
    }

    /// An empty key's ground: the face ink
    /// composited over the key ground at the skin's resting `state_fill`
    /// alpha, so an empty tile differs from the panel it sits on.
    #[must_use]
    pub fn key_empty(&self, alpha: &myxstream_core::skin::AlphaRoles) -> iced::Color {
        crate::om::control::mix(self.key, self.ink, alpha.state_fill)
    }
}

fn core_color(color: iced::Color) -> myxstream_core::skin::Color {
    let [red, green, blue, _] = color.into_rgba8();
    myxstream_core::skin::Color::from_channels(red, green, blue)
}

fn shift_hsl_lightness(color: iced::Color, shift: f32) -> iced::Color {
    let maximum = color.r.max(color.g).max(color.b);
    let minimum = color.r.min(color.g).min(color.b);
    let lightness = maximum.midpoint(minimum);
    let delta = maximum - minimum;
    let saturation = if delta <= f32::EPSILON {
        0.0
    } else {
        delta / (1.0 - (2.0 * lightness - 1.0).abs())
    };
    let hue = if delta <= f32::EPSILON {
        0.0
    } else if maximum <= color.r {
        ((color.g - color.b) / delta).rem_euclid(6.0) / 6.0
    } else if maximum <= color.g {
        ((color.b - color.r) / delta + 2.0) / 6.0
    } else {
        ((color.r - color.g) / delta + 4.0) / 6.0
    };
    let lightness = (lightness + shift).clamp(0.0, 1.0);
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let sector = hue * 6.0;
    let intermediate = chroma * (1.0 - (sector.rem_euclid(2.0) - 1.0).abs());
    let (red, green, blue) = if sector < 1.0 {
        (chroma, intermediate, 0.0)
    } else if sector < 2.0 {
        (intermediate, chroma, 0.0)
    } else if sector < 3.0 {
        (0.0, chroma, intermediate)
    } else if sector < 4.0 {
        (0.0, intermediate, chroma)
    } else if sector < 5.0 {
        (intermediate, 0.0, chroma)
    } else {
        (chroma, 0.0, intermediate)
    };
    let match_value = lightness - chroma * 0.5;
    iced::Color::from([
        red + match_value,
        green + match_value,
        blue + match_value,
        color.a,
    ])
}

/// The drawn body colour for this desktop skin.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the interpolated RGB channel remains within its u8 endpoints"
)]
pub(crate) fn theme_chassis(tokens: &myxstream_core::skin::Tokens) -> myxstream_core::skin::Color {
    use myxstream_core::skin::ThemeMode;

    if tokens.mode == ThemeMode::Dark {
        return myxstream_artwork::KeyPalette::from_theme_text(None).key_surface;
    }
    let background = tokens.design.background;
    let text = tokens.design.text_heading;
    let mix = |amount: f64| {
        let channel = |start: u8, end: u8| {
            (f64::from(start) + (f64::from(end) - f64::from(start)) * amount).round() as u8
        };
        myxstream_core::skin::Color::from_channels(
            channel(background.red, text.red),
            channel(background.green, text.green),
            channel(background.blue, text.blue),
        )
    };
    let contrast = |first: myxstream_core::skin::Color, second: myxstream_core::skin::Color| {
        let luminance = |colour: myxstream_core::skin::Color| {
            let channel = |value: u8| {
                let value = f64::from(value) / 255.0;
                if value <= 0.040_45 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(colour.red)
                + 0.7152 * channel(colour.green)
                + 0.0722 * channel(colour.blue)
        };
        let (first, second) = (luminance(first), luminance(second));
        (first.max(second) + 0.05) / (first.min(second) + 0.05)
    };
    let (mut low, mut high) = (0.0_f64, 1.0_f64);
    for _ in 0..12 {
        let middle = low.midpoint(high);
        if contrast(mix(middle), background) >= 1.25 {
            high = middle;
        } else {
            low = middle;
        }
    }
    mix(high)
}

#[cfg(test)]
mod device_face_tests;

// The family's style sub-trait and its skins (`crate::style` re-exports the
// trait).
pub(crate) mod omarchy_style;
pub(crate) mod style;
#[cfg(any(test, feature = "test-support"))]
pub(crate) mod test_skin_style;

#[cfg(test)]
mod roving_tests;

pub use action_tree::{RowKind, TreeEvent, TreeRow, XActionTree, branch_open};
pub use canvas::{CanvasKey, CanvasShape, CanvasStop, SlotKind, rove};
pub use carousel::compose::{
    FaceInfoBar, FaceKey, FaceRaster, FaceSpec, FaceStrip, FaceZone, PlaneOutlines,
    compose_new_page_slot, compose_page, compose_page_with_base,
};
pub use carousel::controller::{Carousel, CarouselEffect, WheelDelta, with_new_page_slot};
pub use carousel::model::{PageSlot, Source};
pub use carousel::{
    CarouselEvent, CarouselStop, CurrentOutline, PAGE_IDENTIFIER_HEIGHT_ABOVE_CHASSIS,
    PAGER_HEIGHT, RasterDropAffordance, XPageCarousel, plane_width,
};
pub use dashed::XDashedOutline;
pub use device_geometry::{
    DeviceGeometry, DialGeometry, device_geometry, neo_info_bar, neo_info_bar_with,
};
pub use face::{FaceError, FaceImage};
pub use gesture_list::{GestureEvent, GestureRow, XGestureList};
pub use ghost::{DeckDragGhost, DragBadge, GHOST_POINTER_OFFSET, GhostKind};
#[cfg(any(test, feature = "test-support"))]
pub use hero::hero_morph_controls_inside;
pub use hero::{
    CarouselDeck, DeckCarousel, DeckHero, DeckHeroKind, DeckPlate, HeroPreview, SetupStepState,
    SetupTone, deck_geometry, fade_veil, hero_name, setup_actions_fit, setup_body, setup_caption,
    setup_card_error, setup_card_veil, setup_error_box, setup_eyebrow, setup_positioned,
    setup_soft, setup_step, setup_veil,
};
pub use insertion::XInsertionMark;
pub use key::{
    DeckKeyEvent, KEY_SIZE, KEY_SIZE_COMPACT, LandingOutline, XDeckKey, XLandingOutlines,
};
pub use rail::{RailEvent, RailTab, XActionsRail};
pub use ring::{
    ChooserSlot, ProjectedPoint, RingCamera, RingShadow, chooser_slot_size, chooser_slots,
    chooser_step, far_slot_fade, paint_contact_shadow, slot_angle, tessellate_circle,
    tessellate_rounded_rect,
};
pub use state_rail::{StateRailEvent, StateRow, XKeyStateRail, state_name};
pub use strip::{StripEvent, TriggerTileFeedback, XTouchStrip, ZoneSpec};
pub use workbench_layout::{
    BLOCK_HEIGHT_EXCLUDING_CHASSIS, BLOCK_VERTICAL_INSET, CAROUSEL_FRAME_PADDING, RAIL_WIDTH,
    WIDE_CHASSIS_WIDTH, workbench_block_rect, workbench_chassis_rect, workbench_chassis_width,
};

/// Resolves a catalogue glyph colour role through the active design tokens.
#[must_use]
pub fn glyph_color(skin: &crate::theme::Skin, role: &str) -> myxstream_core::skin::Color {
    let design = &skin.tokens().design;
    match role {
        "accent" | "nav" => design.accent,
        "textHeading" => design.text_heading,
        "textBody" => design.text_body,
        "textDisabled" => design.text_disabled,
        "red" => design.red,
        "yellow" => design.yellow,
        "green" => design.green,
        "cyan" => design.cyan,
        "blue" => design.blue,
        "magenta" => design.magenta,
        "orange" => design.orange,
        _ => design.text_secondary,
    }
}
