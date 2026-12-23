//! Semantic skin data and pure mapping inputs.

/// One opaque RGB colour token.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Color {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl Color {
    #[must_use]
    pub const fn from_channels(red: u8, green: u8, blue: u8) -> Self {
        Self { red, green, blue }
    }
}

/// A closed icon family.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum IconSet {
    /// Audio Desk channel icons.
    Channel,
    /// Audio Desk device icons.
    Device,
    /// Deck key glyphs: the supplied key glyphs plus the authored action
    /// glyphs.
    Glyph,
    /// The authored action glyphs alone.
    Action,
}

/// An icon request: a closed id in a set, tinted with a role colour the
/// caller resolved from the skin (never a literal). Resolved by the GUI's
/// `IconProvider`.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct IconRef {
    pub set: IconSet,
    pub id: String,
    pub tint: Color,
}

/// Complete named colour roles consumed by the GUI mapping.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NamedColors {
    pub background: Color,
    pub dark_background: Color,
    pub darker_background: Color,
    pub lighter_background: Color,
    pub selection: Color,
    pub foreground: Color,
    pub bright_foreground: Color,
    pub light_foreground: Color,
    pub dark_foreground: Color,
    pub accent: Color,
    pub muted: Color,
    pub green: Color,
    pub yellow: Color,
    pub red: Color,
    pub orange: Color,
    pub cyan: Color,
    pub blue: Color,
    pub magenta: Color,
    pub brown: Color,
}

/// Semantic design-system projection used by GUI widgets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DesignColors {
    pub background: Color,
    pub background_deep: Color,
    pub background_deeper: Color,
    pub accent: Color,
    pub red: Color,
    pub yellow: Color,
    pub green: Color,
    pub cyan: Color,
    pub blue: Color,
    pub magenta: Color,
    pub text_heading: Color,
    pub text_body: Color,
    pub text_secondary: Color,
    pub text_disabled: Color,
    pub border_strong: Color,
    pub orange: Color,
}

/// Opaque chrome roles derived from named GUI colours.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChromeColors {
    pub on_accent: Color,
    /// The drag-badge edge selected by the declared theme mode.
    pub drag_badge_edge: Color,
    pub focus_ring: Color,
    pub chrome_border: Color,
    pub selected_surface: Color,
    pub muted_surface: Color,
    pub warning_surface: Color,
    pub destructive: Color,
    /// The theme-independent ink of the drawer scrim (black at 0x99 alpha:
    /// [`AlphaRoles::scrim_drawer`]).
    pub scrim_drawer: Color,
}

/// Typography, spacing, and geometry tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub font_base_size: u32,
    pub text_scale: f64,
    pub corner_radius: u32,
    pub caption: u32,
    pub body_small: u32,
    pub body: u32,
    pub subtitle: u32,
    pub title: u32,
    pub heading: u32,
    pub display: u32,
    pub display_large: u32,
    pub section: u32,
    pub hero: u32,
    pub spacing_scale: f64,
    pub control_gap: u32,
    pub control_padding_x: u32,
    pub control_padding_y: u32,
    pub row_gap: u32,
    pub panel_gap: u32,
    pub panel_padding: u32,
    pub popup_padding: u32,
}

impl Metrics {
    /// Scales layout spacing by the theme's `spacing.scale`, rounding
    /// half steps up and clamping the result at zero.
    #[must_use]
    pub fn space(&self, value: f32) -> f32 {
        let scaled = f64::from(value) * self.spacing_scale;
        let rounded = (scaled + 0.5).floor();
        // The product is a logical pixel distance; the narrowing is exact for
        // every integer a layout can hold.
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a rounded logical pixel distance, far inside f32's exact integer range"
        )]
        let pixels = rounded.max(0.0) as f32;
        pixels
    }
}

/// The type vocabulary of the design system: one product family plus the
/// desktop skin's live type scale and the product's line boxes. A skin may
/// replace the sizes while the family and line rules stay those of
/// the product theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Typography {
    /// `OmTheme.fontFamily`: the product family, a
    /// system font the skin names.
    pub family: &'static str,
    /// The family drawn when [`Typography::family`] is not installed
    /// (`monospace`).
    pub fallback_family: &'static str,
    /// `fsCaption`.
    pub caption: u32,
    /// `fsBodySmall`.
    pub body_small: u32,
    /// `fsBody`.
    pub body: u32,
    /// `fsSubtitle`.
    pub subtitle: u32,
    /// `fsTitle`.
    pub title: u32,
    /// `fsHeading`.
    pub heading: u32,
    /// `sectionLabel`.
    pub section_label: u32,
    /// `sectionTracking` in em.
    pub section_tracking_em: f32,
    /// `OmText.leading`'s default, base.css `line-height: 1.5`.
    pub leading: f32,
    /// The control-row leading the components set (`.om-btn`, tabs, badges
    /// and inputs use `/1.3`).
    pub control_leading: f32,
    /// The number field's input leading.
    pub number_leading: f32,
    /// Workbench body size, aligned with `qs.Ui`'s body font.
    pub body_app: u32,
    /// The floating-window body size.
    pub body_floating: u32,
    /// The bar body size.
    pub body_bar: u32,
}

/// Opacity roles: the state fills derived over the body ink, and the
/// opacities the components apply. A skin
/// may set any of them, including 0 (no state fill) or 1 (opaque).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AlphaRoles {
    /// `borderDivider` over `textBody`.
    pub border_divider: f32,
    /// `stateFill`.
    pub state_fill: f32,
    /// `stateFillHover`.
    pub state_fill_hover: f32,
    /// `stateFillSelected`.
    pub state_fill_selected: f32,
    /// `stateBorder`.
    pub state_border: f32,
    /// The text selection over `textBody`.
    pub selection: f32,
    /// The accent wash of an active field box.
    pub active_field: f32,
    /// The dialogue scrim over `bgDeeper`.
    pub scrim: f32,
    /// The Audio Desk drawer's scrim (black at 0x99 alpha: 0x99 / 255 = 0.6).
    pub scrim_drawer: f32,
    /// A disabled control's item opacity (every Om control).
    pub disabled: f32,
    /// An active scroll bar's opacity.
    pub scroll_bar_active: f32,
    /// The drag ghost's opacity.
    pub drag_ghost: f32,
    /// A carousel neighbour face's opacity.
    pub carousel_neighbour: f32,
}

/// Control geometry the primitives share: heights per scale, the focus
/// ring and edge strokes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ControlMetrics {
    /// `controlHeight`.
    pub height: f32,
    /// Workbench control height, aligned with `qs.Ui`'s
    /// `Style.controlHeight`.
    pub height_app: f32,
    /// `controlHeightCompact`.
    pub height_compact: f32,
    /// Horizontal inset of workbench controls, aligned with `qs.Ui`'s
    /// `Style.spacing.controlPaddingX`.
    pub padding_x_app: f32,
    /// The focus ring's stroke.
    pub ring_width: f32,
    /// The ring's outset around a control.
    pub ring_outset: f32,
    /// The ring's outset around a check box.
    pub ring_outset_box: f32,
    /// A control's edge stroke.
    pub edge: f32,
    /// A strong edge stroke (the window frame).
    pub edge_strong: f32,
}

/// An easing curve for a skin's motion.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Easing {
    #[default]
    Linear,
    /// CSS `cubic-bezier(x1, y1, x2, y2)` (a Bezier spline with
    /// the end point `(1, 1)`).
    CubicBezier(f32, f32, f32, f32),
}

/// Motion feel: durations and the easing of the animated transitions.
/// Reduced motion is the app's preference, never a
/// token; behavioural timers (dwell, type-ahead, tooltip delay, toast
/// timeout) are not motion and stay frozen in their widgets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionTokens {
    /// `fastMs`.
    pub fast_ms: u64,
    /// `panelMs`.
    pub panel_ms: u64,
    /// The switch thumb.
    pub switch_ms: u64,
    /// The scroll bar's fade.
    pub scroll_fade_ms: u64,
    /// The pause before an idle scroll bar fades.
    pub scroll_fade_pause_ms: u64,
    /// The carousel's page move.
    pub carousel_move_ms: u64,
    /// The carousel's end-of-range nudge, each way.
    pub carousel_nudge_ms: u64,
    /// The carousel's hold-accent fade.
    pub carousel_hold_accent_ms: u64,
    /// The carousel's move and nudge curve.
    pub easing: Easing,
}

/// Complete GUI token result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tokens {
    /// The theme author's explicit light/dark declaration. Visual rules that
    /// differ by mode use this token and never infer mode from luminance.
    pub mode: ThemeMode,
    /// The platform theme's own named colour keys, internal to the platform
    /// mapping: widgets read the design and chrome roles (through the
    /// widgets' `Roles`), never these keys, apart from the built-in-widget
    /// roles and the pickers' role table.
    pub named: NamedColors,
    /// The repaired semantic colours shared by onboarding and deckd's
    /// unconfigured-device presentation.
    pub wash: crate::pulse::WashPalette,
    pub design: DesignColors,
    pub chrome: ChromeColors,
    pub metrics: Metrics,
    pub typography: Typography,
    pub alpha: AlphaRoles,
    pub controls: ControlMetrics,
    pub motion: MotionTokens,
    /// The main GUI window's three-tier ground alphas. This is
    /// a desktop input carried with the GUI projection; deck projections
    /// deliberately do not include it.
    pub window: WindowGrounds,
}

/// The desktop window-opacity setting.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WindowOpacityMode {
    /// The window ground is opaque.
    #[default]
    Opaque,
    /// The focused/unfocused transparent pair.
    Transparent,
    /// The terminal-style glass ground used with compositor blur.
    Glassy,
}

/// Main-window ground alphas derived from the opacity mode and theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowGrounds {
    pub mode: WindowOpacityMode,
    /// The per-theme WCAG AA floor for grounds carrying text or controls.
    pub surface_floor: f32,
}

impl WindowGrounds {
    /// Opaque fallback for headless runs and sources without desktop state.
    #[must_use]
    pub const fn opaque() -> Self {
        Self {
            mode: WindowOpacityMode::Opaque,
            surface_floor: 1.0,
        }
    }

    /// Resolves the theme's legibility floor.
    #[must_use]
    pub fn resolve(mode: WindowOpacityMode, tokens: &Tokens) -> Self {
        Self {
            mode,
            surface_floor: surface_floor(tokens),
        }
    }

    /// Glass alpha for the current window focus state.
    #[must_use]
    pub const fn glass_alpha(self, focused: bool) -> f32 {
        match self.mode {
            WindowOpacityMode::Opaque => 1.0,
            WindowOpacityMode::Transparent if focused => 0.985,
            WindowOpacityMode::Transparent => 0.96,
            WindowOpacityMode::Glassy => 0.65,
        }
    }

    /// Surface alpha for the current window focus state.
    #[must_use]
    pub fn surface_alpha(self, focused: bool) -> f32 {
        self.glass_alpha(focused).max(self.surface_floor)
    }
}

/// The WCAG 2 relative luminance contrast of two opaque sRGB colours.
#[must_use]
pub fn contrast_ratio(left: Color, right: Color) -> f32 {
    let (left, right) = (relative_luminance(left), relative_luminance(right));
    (left.max(right) + 0.05) / (left.min(right) + 0.05)
}

/// Contrast of opaque `text` against `ground` composited over `backdrop`.
/// Channels are blended in sRGB, matching the compositor.
#[must_use]
pub fn composited_contrast(text: Color, ground: Color, backdrop: Color, alpha: f32) -> f32 {
    let text = relative_luminance(text);
    let ground = composited_luminance(ground, backdrop, alpha);
    (text.max(ground) + 0.05) / (text.min(ground) + 0.05)
}

/// The per-theme Surface floor, rounded up to one hundredth.
#[must_use]
pub fn surface_floor(tokens: &Tokens) -> f32 {
    ground_floor(tokens.design.text_secondary, tokens.design.background)
}

fn ground_floor(text: Color, ground: Color) -> f32 {
    if contrast_ratio(text, ground) < 4.5 {
        return 1.0;
    }
    let backdrop = f32::from(relative_luminance(text) > relative_luminance(ground));
    for hundredths in (0_u8..=100).rev() {
        let alpha = f32::from(hundredths) / 100.0;
        let ground = composited_luminance_channels(ground, backdrop, alpha);
        let text = relative_luminance(text);
        if (text.max(ground) + 0.05) / (text.min(ground) + 0.05) < 4.5 {
            return f32::from(hundredths.saturating_add(1)) / 100.0;
        }
    }
    0.0
}

fn composited_luminance(foreground: Color, backdrop: Color, alpha: f32) -> f32 {
    let backdrop =
        [backdrop.red, backdrop.green, backdrop.blue].map(|channel| f32::from(channel) / 255.0);
    let blend =
        |front: u8, back: f32| (f32::from(front) / 255.0).mul_add(alpha, back * (1.0 - alpha));
    relative_luminance_channels(
        blend(foreground.red, backdrop[0]),
        blend(foreground.green, backdrop[1]),
        blend(foreground.blue, backdrop[2]),
    )
}

fn composited_luminance_channels(foreground: Color, backdrop: f32, alpha: f32) -> f32 {
    let blend = |front: u8| (f32::from(front) / 255.0).mul_add(alpha, backdrop * (1.0 - alpha));
    relative_luminance_channels(
        blend(foreground.red),
        blend(foreground.green),
        blend(foreground.blue),
    )
}

fn relative_luminance(color: Color) -> f32 {
    relative_luminance_channels(
        f32::from(color.red) / 255.0,
        f32::from(color.green) / 255.0,
        f32::from(color.blue) / 255.0,
    )
}

fn relative_luminance_channels(red: f32, green: f32, blue: f32) -> f32 {
    let linear = |value: f32| {
        if value <= 0.040_45 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(red) + 0.7152 * linear(green) + 0.0722 * linear(blue)
}

/// Theme roles independently mapped for the existing bar contract.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BarTokens {
    pub background: Color,
    pub dark_background: Color,
    pub darker_background: Color,
    pub foreground: Color,
    pub bright_foreground: Color,
    pub light_foreground: Color,
    pub dark_foreground: Color,
    pub accent: Color,
    pub muted: Color,
    pub green: Color,
    pub yellow: Color,
    pub red: Color,
}

/// Light/dark hint accepted by the deck-key palette contract.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThemeMode {
    Light,
    Dark,
}

/// Present-and-valid roles passed into the deck-key fallback builder.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DeckKeyTokens {
    pub mode: Option<ThemeMode>,
    pub background: Option<Color>,
    pub dark_background: Option<Color>,
    pub darker_background: Option<Color>,
    pub lighter_background: Option<Color>,
    pub foreground: Option<Color>,
    pub bright_foreground: Option<Color>,
    pub accent: Option<Color>,
    pub red: Option<Color>,
    pub green: Option<Color>,
    pub blue: Option<Color>,
    pub cyan: Option<Color>,
    pub magenta: Option<Color>,
    pub yellow: Option<Color>,
    pub orange: Option<Color>,
}

/// Complete fallback inputs used when a deck-key theme omits a role.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeckKeyFallbacks {
    pub mode: ThemeMode,
    pub background: Color,
    pub dark_background: Color,
    pub darker_background: Color,
    pub lighter_background: Color,
    pub foreground: Color,
    pub bright_foreground: Color,
    pub accent: Color,
    pub red: Color,
    pub green: Color,
    pub blue: Color,
    pub cyan: Color,
    pub magenta: Color,
    pub yellow: Color,
    pub orange: Color,
}

/// Complete, independently defaulted palette for deck artwork.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeckArtworkTokens {
    pub background: Color,
    pub background_deeper: Color,
    pub foreground: Color,
    pub foreground_bright: Color,
    pub accent: Color,
    pub dim: Color,
    pub red: Color,
    pub orange: Color,
    pub yellow: Color,
    pub cyan: Color,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeckTokens {
    pub keys: DeckKeyTokens,
    pub artwork: DeckArtworkTokens,
    /// The same repaired wash palette exposed to the GUI projection.
    pub wash: crate::pulse::WashPalette,
    /// The brand wordmark's ink on the deck's brand wall: an artwork role the skin supplies, so the renderer holds
    /// no colour of its own. Theme-independent in the shipped skin.
    pub wordmark: Color,
    /// The plugin protocol's host hints.
    pub protocol: ProtocolHints,
}

/// One protocol hint colour: an opaque colour and its alpha, sent as
/// `#RRGGBBAA`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HintColor {
    pub color: Color,
    pub alpha: u8,
}

/// The host appearance hints of the plugin protocol: the six `colors` members and
/// `application.font` of `-info` and the Property Inspector's `inInfo`.
///
/// A skin supplies the values; the protocol crate owns the member names,
/// their wire order and the `#RRGGBBAA` spelling (the wire shape
/// is unchanged, only the values come from the skin).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProtocolHints {
    /// `buttonPressedBackgroundColor`.
    pub button_pressed_background: HintColor,
    /// `buttonPressedBorderColor`.
    pub button_pressed_border: HintColor,
    /// `buttonPressedTextColor`.
    pub button_pressed_text: HintColor,
    /// `disabledColor`.
    pub disabled: HintColor,
    /// `highlightColor`.
    pub highlight: HintColor,
    /// `mouseDownColor`.
    pub mouse_down: HintColor,
    /// `application.font`: the skin's UI font family.
    pub font: &'static str,
}

/// The theme's own spelling of the accent and foreground colours, without
/// the `#`: the themed logo's cache-busting
/// source string carries them as the theme file wrote them (`C1C497` stays
/// upper-case).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LogoColours {
    pub accent: String,
    pub foreground: String,
}

/// One pure mapping result with the three frozen fallback contracts kept apart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkinMapping {
    pub gui: Tokens,
    pub bar: BarTokens,
    pub deck: DeckTokens,
}

/// Already-read text and compositor geometry supplied to a pure skin mapper.
#[derive(Clone, Copy, Debug)]
pub struct SkinInput<'a> {
    pub colors_toml: Option<&'a str>,
    pub theme_shell_toml: Option<&'a str>,
    pub user_shell_toml: Option<&'a str>,
    pub corner_radius: u32,
}

/// Theme-independent colour values that a wire or CLI default spells out:
/// the `--background` default of `deck page appearance set`
/// and of `deck device screensaver set`, and the
/// `Background.background` default of the deck wire document.
/// Fixed colours live in the token-mapping module and remain independent of theme roles.
#[derive(Clone, Copy, Debug)]
pub struct Neutral;

pub mod omarchy;
pub mod source;
