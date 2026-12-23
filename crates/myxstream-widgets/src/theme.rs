//! The skin handle and the token → colour projection every widget reads.
//!
//! [`Skin`] is the only look source of widgets and screens: the tokens,
//! the colour [`Roles`] derived from them, the app's [`Motion`], the iced
//! [`Theme`], the resolved product font and the skin's style functions
//! ([`crate::style::Style`]). Widgets never hold a literal colour
//! in its drawing code. The iced [`Theme`] returned by [`from_tokens`]
//! colours the few built-in widgets the widgets use (`text_input`,
//! `text_editor`, `scrollable`, `tooltip`, `container`) from the skin's
//! role colours.

use std::sync::Arc;

use iced::font::Weight;
use iced::theme::palette::{self, Pair};
use iced::{Color as IcedColor, Font, Theme};
use myxstream_core::skin::{
    AlphaRoles, Color, ControlMetrics, Easing, Metrics, MotionTokens, Tokens, Typography,
    WindowOpacityMode,
};

use crate::style::Style;

/// Applies the skin-owned top-level window style without exposing iced's
/// direct styling API to GUI composition code.
pub fn with_application_style<P>(
    application: iced::Application<P>,
    style: impl Fn(&P::State, &P::Theme) -> iced::theme::Style,
) -> iced::Application<impl iced::Program<State = P::State, Message = P::Message, Theme = P::Theme>>
where
    P: iced::Program,
{
    application.style(style)
}

/// One skin, resolved: tokens, roles, the app's motion preference applied
/// to the skin's motion tokens, the iced theme, the product font and the
/// style functions. Every primitive constructor takes `&Skin`; screens get
/// it from the app's `ViewCtx` and never hold one.
///
/// Cheap to clone: the tokens are shared, the roles and motion are `Copy`,
/// and the iced theme shares its palette.
#[derive(Clone, Debug)]
pub struct Skin {
    tokens: Arc<Tokens>,
    roles: Roles,
    paint_opacity: f32,
    window_focused: bool,
    motion: Motion,
    theme: Theme,
    /// The product family as the renderer can draw it (the resolver's
    /// answer for `tokens.typography`), at normal weight.
    font: Font,
    family: &'static str,
    style: &'static dyn Style,
    device_chassis: Color,
    device_key_palette: myxstream_artwork::KeyPalette,
    device_faces: crate::deck::DeviceFaceColors,
    /// The style's hairline opacity, resolved once over these tokens.
    hairline_opacity: f32,
}

impl Skin {
    /// Resolves `tokens` with the app's reduced-motion preference and the
    /// skin's style functions. A skin's own module builds it (the product
    /// skin's `skin(tokens, reduced_motion)`).
    #[must_use]
    pub fn new(
        tokens: Arc<Tokens>,
        reduced_motion: bool,
        style: &'static dyn Style,
        device_key_palette: myxstream_artwork::KeyPalette,
    ) -> Self {
        let roles = Roles::from_tokens(&tokens);
        let motion = Motion::from_tokens(&tokens.motion, reduced_motion);
        let theme = from_tokens(&tokens);
        let font = crate::text::resolve_font(&tokens.typography, Weight::Normal);
        let family = crate::text::resolve_family(&tokens.typography);
        let device_chassis = style.device_chassis(&tokens);
        let device_faces =
            crate::deck::DeviceFaceColors::resolve(device_key_palette, device_chassis, tokens.mode);
        let mut skin = Self {
            tokens,
            roles,
            paint_opacity: 1.0,
            window_focused: true,
            motion,
            theme,
            font,
            family,
            style,
            device_chassis,
            device_key_palette,
            device_faces,
            hairline_opacity: 0.0,
        };
        skin.hairline_opacity = style.hairline_opacity(&skin);
        skin
    }

    /// The style's hairline opacity over these tokens
    /// ([`AudioStyle::hairline_opacity`](crate::style::AudioStyle::hairline_opacity)),
    /// resolved once by [`Self::new`].
    #[must_use]
    pub const fn hairline_opacity(&self) -> f32 {
        self.hairline_opacity
    }

    #[must_use]
    pub fn tokens(&self) -> &Tokens {
        &self.tokens
    }

    /// The shared tokens (the app compares and hands them on).
    #[must_use]
    pub const fn shared_tokens(&self) -> &Arc<Tokens> {
        &self.tokens
    }

    #[must_use]
    pub const fn roles(&self) -> &Roles {
        &self.roles
    }

    /// Ancestor opacity already multiplied into this skin's paint roles.
    #[must_use]
    pub const fn paint_opacity(&self) -> f32 {
        self.paint_opacity
    }

    /// The Glass tier applied to `color` for the current window focus.
    #[must_use]
    pub fn glass(&self, color: IcedColor) -> IcedColor {
        with_alpha(color, self.tokens.window.glass_alpha(self.window_focused))
    }

    /// The Surface tier applied over the window's Glass ground. The returned
    /// source colour is pre-composition compensation: ordinary source-over
    /// drawing then leaves `color` at the exact Surface alpha instead of
    /// stacking the Surface alpha on top of Glass.
    #[must_use]
    pub fn surface(&self, color: IcedColor) -> IcedColor {
        let glass = self.tokens.window.glass_alpha(self.window_focused);
        let surface = self.tokens.window.surface_alpha(self.window_focused);
        if glass >= 1.0 {
            return with_alpha(color, 1.0);
        }
        let source_alpha = (surface - glass) / (1.0 - glass);
        if source_alpha <= f32::EPSILON {
            return IcedColor::TRANSPARENT;
        }
        let backdrop = self.roles.bg;
        let channel = |wanted: f32, behind: f32| {
            ((wanted * surface - behind * glass * (1.0 - source_alpha)) / source_alpha)
                .clamp(0.0, 1.0)
        };
        let mut compensated = color;
        compensated.r = channel(color.r, backdrop.r);
        compensated.g = channel(color.g, backdrop.g);
        compensated.b = channel(color.b, backdrop.b);
        compensated.a = source_alpha;
        compensated
    }

    /// The Solid tier applied to `color`.
    #[must_use]
    pub fn solid(&self, color: IcedColor) -> IcedColor {
        with_alpha(color, 1.0)
    }

    /// Whether the main window currently has keyboard focus.
    #[must_use]
    pub const fn window_focused(&self) -> bool {
        self.window_focused
    }

    /// The main-window opacity mode carried by this skin.
    #[must_use]
    pub fn window_opacity_mode(&self) -> WindowOpacityMode {
        self.tokens.window.mode
    }

    /// Applies a focus change immediately, with no motion.
    #[must_use]
    pub fn with_window_focus(&self, focused: bool) -> Self {
        Self {
            window_focused: focused,
            // clone: focus changes share every immutable skin payload.
            ..self.clone()
        }
    }

    /// The skin's motion with the app's preference applied.
    #[must_use]
    pub const fn motion(&self) -> Motion {
        self.motion
    }

    #[must_use]
    pub const fn theme(&self) -> &Theme {
        &self.theme
    }

    /// The skin's style functions.
    #[must_use]
    pub fn style(&self) -> &dyn Style {
        self.style
    }

    /// The shared caption cap for a tray tile of this width.
    #[must_use]
    pub fn tray_caption_width_cap(&self, tile_width: f32) -> f32 {
        self.style.tray_caption_width_cap(tile_width)
    }

    /// The physical deck's grounds, ink and accent, from the deck palette.
    #[must_use]
    pub const fn device_faces(&self) -> crate::deck::DeviceFaceColors {
        self.device_faces
    }

    #[must_use]
    pub fn typography(&self) -> &Typography {
        &self.tokens.typography
    }

    #[must_use]
    pub fn metrics(&self) -> &Metrics {
        &self.tokens.metrics
    }

    #[must_use]
    pub fn alpha(&self) -> &AlphaRoles {
        &self.tokens.alpha
    }

    #[must_use]
    pub fn controls(&self) -> &ControlMetrics {
        &self.tokens.controls
    }

    /// The product font at `weight`: the skin's family when the renderer
    /// has it, else its fallback ([`crate::text::resolve_font`]).
    #[must_use]
    pub fn font(&self, weight: Weight) -> Font {
        Font {
            weight,
            ..self.font
        }
    }

    /// The family name to hand a text shaper directly (the carousel's
    /// cosmic-text faces), resolved like [`Skin::font`].
    #[must_use]
    pub const fn family(&self) -> &'static str {
        self.family
    }

    /// The same skin under another reduced-motion preference (the app's
    /// preference changed).
    #[must_use]
    pub fn with_reduced_motion(&self, reduced: bool) -> Self {
        Self {
            motion: Motion::from_tokens(&self.tokens.motion, reduced),
            // clone: the new skin shares the tokens, theme and style.
            ..self.clone()
        }
    }

    /// The same style functions and preference over new tokens (a theme
    /// change).
    #[must_use]
    pub fn with_tokens(&self, tokens: Arc<Tokens>) -> Self {
        let skin = Self::new(
            tokens,
            self.motion.reduced,
            self.style,
            self.device_key_palette,
        );
        skin.with_window_focus(self.window_focused)
    }

    /// Resolves the device grounds, ink and accent again after the skin
    /// source's deck projection changes (all from the deck palette).
    #[must_use]
    pub fn with_device_key_palette(&self, palette: myxstream_artwork::KeyPalette) -> Self {
        Self {
            device_key_palette: palette,
            device_faces: crate::deck::DeviceFaceColors::resolve(
                palette,
                self.device_chassis,
                self.tokens.mode,
            ),
            // clone: a palette update shares the immutable skin payload.
            ..self.clone()
        }
    }

    /// The live theme's deck projection used by deck-facing controls.
    #[must_use]
    pub const fn device_key_palette(&self) -> &myxstream_artwork::KeyPalette {
        &self.device_key_palette
    }

    /// The same skin colours under a screen-owned ancestor opacity.
    #[must_use]
    pub fn with_paint_opacity(&self, opacity: f32) -> Self {
        Self {
            roles: Roles::from_tokens(&self.tokens).faded(opacity),
            paint_opacity: opacity.clamp(0.0, 1.0),
            // clone: transition paint shares the immutable skin payload.
            ..self.clone()
        }
    }
}

/// The roles iced's built-in widgets read: the application palette for
/// built-in controls, one field per palette role it sets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuiltinRoles {
    pub window: IcedColor,
    pub base: IcedColor,
    pub alternate_base: IcedColor,
    pub text: IcedColor,
    pub window_text: IcedColor,
    pub button: IcedColor,
    pub button_text: IcedColor,
    /// Scrollbar thumb at rest.
    pub mid: IcedColor,
    /// Scrollbar thumb while dragged.
    pub dark: IcedColor,
    pub placeholder_text: IcedColor,
    pub highlight: IcedColor,
    pub highlighted_text: IcedColor,
    /// The VU meter's safe, warning and clip colours.
    pub link: IcedColor,
    pub link_visited: IcedColor,
    pub bright_text: IcedColor,
}

/// Every semantic colour a widget may consume.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Roles {
    pub bg: IcedColor,
    pub bg_deep: IcedColor,
    pub bg_deeper: IcedColor,
    pub accent: IcedColor,
    pub red: IcedColor,
    pub yellow: IcedColor,
    pub green: IcedColor,
    pub cyan: IcedColor,
    pub blue: IcedColor,
    pub magenta: IcedColor,
    pub orange: IcedColor,
    pub text_heading: IcedColor,
    pub text_body: IcedColor,
    pub text_secondary: IcedColor,
    pub text_disabled: IcedColor,
    pub border_strong: IcedColor,
    pub border_divider: IcedColor,
    pub state_fill: IcedColor,
    pub state_fill_hover: IcedColor,
    pub state_fill_selected: IcedColor,
    pub state_border: IcedColor,
    pub on_accent: IcedColor,
    pub focus_ring: IcedColor,
    pub chrome_border: IcedColor,
    pub selected_surface: IcedColor,
    pub muted_surface: IcedColor,
    pub warning_surface: IcedColor,
    pub destructive: IcedColor,
    /// The two-pixel drag-badge edge: white in a dark theme and the skin's
    /// dark ink in a light theme.
    pub drag_badge_edge: IcedColor,
    /// The drawer scrim's opaque ink (its alpha is
    /// `AlphaRoles::scrim_drawer`).
    pub scrim_drawer: IcedColor,
    pub accent_text: IcedColor,
    pub builtin: BuiltinRoles,
}

impl Roles {
    #[must_use]
    pub fn from_tokens(tokens: &Tokens) -> Self {
        let design = &tokens.design;
        let named = &tokens.named;
        let chrome = &tokens.chrome;
        let text_body = color(design.text_body);
        let accent_text = color(chrome.on_accent);
        Self {
            bg: color(design.background),
            bg_deep: color(design.background_deep),
            bg_deeper: color(design.background_deeper),
            accent: color(design.accent),
            red: color(design.red),
            yellow: color(design.yellow),
            green: color(design.green),
            cyan: color(design.cyan),
            blue: color(design.blue),
            magenta: color(design.magenta),
            orange: color(design.orange),
            text_heading: color(design.text_heading),
            text_body,
            text_secondary: color(design.text_secondary),
            text_disabled: color(design.text_disabled),
            border_strong: color(design.border_strong),
            // Alpha roles over textBody, the opacities the skin's tokens
            // carry.
            border_divider: alpha(text_body, tokens.alpha.border_divider),
            state_fill: alpha(text_body, tokens.alpha.state_fill),
            state_fill_hover: alpha(text_body, tokens.alpha.state_fill_hover),
            state_fill_selected: alpha(text_body, tokens.alpha.state_fill_selected),
            state_border: alpha(text_body, tokens.alpha.state_border),
            on_accent: accent_text,
            focus_ring: color(chrome.focus_ring),
            chrome_border: color(chrome.chrome_border),
            selected_surface: color(chrome.selected_surface),
            muted_surface: color(chrome.muted_surface),
            warning_surface: color(chrome.warning_surface),
            destructive: color(chrome.destructive),
            drag_badge_edge: color(chrome.drag_badge_edge),
            scrim_drawer: color(chrome.scrim_drawer),
            // accentText = contrasting_text(accent), the same derivation as
            // onAccent.
            accent_text,
            builtin: BuiltinRoles {
                window: color(named.background),
                base: color(named.darker_background),
                alternate_base: color(named.lighter_background),
                text: color(named.foreground),
                window_text: color(named.foreground),
                button: color(named.darker_background),
                button_text: color(named.foreground),
                mid: color(named.muted),
                dark: color(named.light_foreground),
                placeholder_text: color(named.dark_foreground),
                highlight: color(named.accent),
                highlighted_text: accent_text,
                link: color(named.green),
                link_visited: color(named.yellow),
                bright_text: color(named.red),
            },
        }
    }

    /// The same roles under an ancestor item's opacity.
    #[must_use]
    pub fn faded(self, opacity: f32) -> Self {
        let opacity = opacity.clamp(0.0, 1.0);
        let fade = |color: IcedColor| IcedColor {
            a: color.a * opacity,
            ..color
        };
        let builtin = BuiltinRoles {
            window: fade(self.builtin.window),
            base: fade(self.builtin.base),
            alternate_base: fade(self.builtin.alternate_base),
            text: fade(self.builtin.text),
            window_text: fade(self.builtin.window_text),
            button: fade(self.builtin.button),
            button_text: fade(self.builtin.button_text),
            mid: fade(self.builtin.mid),
            dark: fade(self.builtin.dark),
            placeholder_text: fade(self.builtin.placeholder_text),
            highlight: fade(self.builtin.highlight),
            highlighted_text: fade(self.builtin.highlighted_text),
            link: fade(self.builtin.link),
            link_visited: fade(self.builtin.link_visited),
            bright_text: fade(self.builtin.bright_text),
        };
        Self {
            bg: fade(self.bg),
            bg_deep: fade(self.bg_deep),
            bg_deeper: fade(self.bg_deeper),
            accent: fade(self.accent),
            red: fade(self.red),
            yellow: fade(self.yellow),
            green: fade(self.green),
            cyan: fade(self.cyan),
            blue: fade(self.blue),
            magenta: fade(self.magenta),
            orange: fade(self.orange),
            text_heading: fade(self.text_heading),
            text_body: fade(self.text_body),
            text_secondary: fade(self.text_secondary),
            text_disabled: fade(self.text_disabled),
            border_strong: fade(self.border_strong),
            border_divider: fade(self.border_divider),
            state_fill: fade(self.state_fill),
            state_fill_hover: fade(self.state_fill_hover),
            state_fill_selected: fade(self.state_fill_selected),
            state_border: fade(self.state_border),
            on_accent: fade(self.on_accent),
            focus_ring: fade(self.focus_ring),
            chrome_border: fade(self.chrome_border),
            selected_surface: fade(self.selected_surface),
            muted_surface: fade(self.muted_surface),
            warning_surface: fade(self.warning_surface),
            destructive: fade(self.destructive),
            drag_badge_edge: fade(self.drag_badge_edge),
            scrim_drawer: fade(self.scrim_drawer),
            accent_text: fade(self.accent_text),
            builtin,
        }
    }
}

/// The skin's motion tokens with the app's reduced-motion preference
/// applied; every animated widget reads it.
///
/// `reduced_motion` is an app setting, not a skin token; the app
/// builds the [`Skin`] from it and every widget reads it.
/// [`Motion::default`] has no durations (instant) and is not reduced: what a
/// building block holds until its widget hands it the skin's motion.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Motion {
    pub fast_ms: u64,
    pub panel_ms: u64,
    pub switch_ms: u64,
    pub scroll_fade_ms: u64,
    pub scroll_fade_pause_ms: u64,
    pub carousel_move_ms: u64,
    pub carousel_nudge_ms: u64,
    pub carousel_hold_accent_ms: u64,
    pub easing: Easing,
    pub reduced: bool,
}

impl Motion {
    /// The skin's durations and easing under the app's preference.
    #[must_use]
    pub const fn from_tokens(tokens: &MotionTokens, reduced: bool) -> Self {
        Self {
            fast_ms: tokens.fast_ms,
            panel_ms: tokens.panel_ms,
            switch_ms: tokens.switch_ms,
            scroll_fade_ms: tokens.scroll_fade_ms,
            scroll_fade_pause_ms: tokens.scroll_fade_pause_ms,
            carousel_move_ms: tokens.carousel_move_ms,
            carousel_nudge_ms: tokens.carousel_nudge_ms,
            carousel_hold_accent_ms: tokens.carousel_hold_accent_ms,
            easing: tokens.easing,
            reduced,
        }
    }

    /// The same motion under another preference.
    #[must_use]
    pub const fn with_reduced(self, reduced: bool) -> Self {
        Self { reduced, ..self }
    }

    /// The effective duration: zero under reduced motion, as `OmTheme` does.
    #[must_use]
    pub const fn duration(self, milliseconds: u64) -> u64 {
        if self.reduced { 0 } else { milliseconds }
    }
}

/// Maps the skin onto the palette iced's built-in widgets read.
///
/// Each slot takes the palette role that colours the same part of the
/// built-in control. The read sites are
/// `iced_widget-0.14.2`: `text_input.rs:1759-1793` and
/// `text_editor.rs:1467-1500` (field = background.base, border =
/// background.strong, focus border = primary.strong, placeholder =
/// secondary.base, selection = primary.weak, disabled = background.weak /
/// background.strongest), `scrollable.rs:2346-2414` (rail =
/// background.weak, thumb = background.strongest, hovered/dragged thumb =
/// primary) and `container.rs:584-655` (boxes = background.weak/weakest).
#[must_use]
pub fn from_tokens(tokens: &Tokens) -> Theme {
    let roles = Roles::from_tokens(tokens);
    let qt = roles.builtin;
    let base = palette::Palette {
        background: qt.window,
        text: qt.text,
        primary: qt.highlight,
        success: qt.link,
        warning: qt.link_visited,
        danger: qt.bright_text,
    };
    Theme::custom_with_fn("myXstream".to_owned(), base, move |base| {
        let generated = palette::Extended::generate(base);
        palette::Extended {
            background: palette::Background {
                // Base: the stock TextField's field colour and text.
                base: pair(qt.base, qt.text),
                weakest: pair(qt.window, qt.window_text),
                weaker: pair(qt.window, qt.window_text),
                // AlternateBase: rails, boxed containers, disabled fields.
                weak: pair(qt.alternate_base, qt.text),
                neutral: pair(qt.button, qt.button_text),
                // Mid: field borders; Dark: the dragged thumb.
                strong: pair(qt.mid, qt.text),
                stronger: pair(qt.dark, qt.window),
                // The thumb at rest is Mid.
                strongest: pair(qt.mid, qt.text),
            },
            primary: palette::Primary {
                base: pair(qt.highlight, qt.highlighted_text),
                weak: pair(qt.highlight, qt.highlighted_text),
                strong: pair(qt.highlight, qt.highlighted_text),
            },
            secondary: palette::Secondary {
                // PlaceholderText.
                base: pair(qt.placeholder_text, qt.window),
                weak: pair(qt.placeholder_text, qt.window),
                strong: pair(qt.placeholder_text, qt.window),
            },
            success: palette::Success {
                base: pair(qt.link, qt.window),
                weak: pair(qt.link, qt.window),
                strong: pair(qt.link, qt.window),
            },
            warning: palette::Warning {
                base: pair(qt.link_visited, qt.window),
                weak: pair(roles.warning_surface, qt.text),
                strong: pair(qt.link_visited, qt.window),
            },
            danger: palette::Danger {
                base: pair(qt.bright_text, qt.window),
                weak: pair(roles.muted_surface, qt.text),
                strong: pair(qt.bright_text, qt.window),
            },
            is_dark: generated.is_dark,
        }
    })
}

/// The one token → renderer colour conversion (8-bit channels to linear f32
/// components exactly as iced's own 8-bit constructors divide them).
/// A palette pair with exactly the role colours. `Pair::new` would swap in
/// a contrast-adjusted text colour; the role colours are used as given.
const fn pair(color: IcedColor, text: IcedColor) -> Pair {
    Pair { color, text }
}

fn color(value: Color) -> IcedColor {
    let channel = |component: u8| f32::from(component) / 255.0;
    IcedColor::from([
        channel(value.red),
        channel(value.green),
        channel(value.blue),
        1.0,
    ])
}

/// Converts a validated stored or skin colour at the renderer boundary.
#[must_use]
pub fn iced_color(value: Color) -> IcedColor {
    color(value)
}

fn alpha(value: IcedColor, alpha: f32) -> IcedColor {
    IcedColor { a: alpha, ..value }
}

fn with_alpha(value: IcedColor, alpha: f32) -> IcedColor {
    IcedColor {
        a: alpha.clamp(0.0, 1.0),
        ..value
    }
}

#[cfg(test)]
mod tests;
