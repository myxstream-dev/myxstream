//! Pure mapping for the Omarchy skin inputs.

use super::{
    AlphaRoles, BarTokens, ChromeColors, Color, ControlMetrics, DeckArtworkTokens,
    DeckKeyFallbacks, DeckKeyTokens, DeckTokens, DesignColors, Easing, HintColor, LogoColours,
    Metrics, MotionTokens, NamedColors, ProtocolHints, SkinInput, SkinMapping, ThemeMode, Tokens,
    Typography, WindowGrounds,
};

/// Fixed light ink for marks and text on solid status grounds: the toasts'
/// severities and the drag badges.
#[must_use]
pub const fn status_light_ink() -> Color {
    Color::from_channels(255, 255, 255)
}

const GUI_BACKGROUND: Color = color("#121212");
const GUI_DARK_BACKGROUND: Color = color("#161616");
const GUI_DARKER_BACKGROUND: Color = color("#0e0e0e");
const GUI_LIGHTER_BACKGROUND: Color = color("#2a2a2a");
const GUI_SELECTION: Color = color("#2a2a2a");
const GUI_FOREGROUND_SPELLING: &str = "#ffffff";
const GUI_FOREGROUND: Color = color(GUI_FOREGROUND_SPELLING);
const GUI_BRIGHT_FOREGROUND: Color = color("#ffffff");
const GUI_LIGHT_FOREGROUND: Color = color("#d0d0d0");
const GUI_DARK_FOREGROUND: Color = color("#bfbfbf");
const GUI_ACCENT_SPELLING: &str = "#5d7fb2";
const GUI_ACCENT: Color = color(GUI_ACCENT_SPELLING);
const GUI_MUTED: Color = color("#9e9e9e");
const GUI_GREEN: Color = color("#74b260");
const GUI_YELLOW: Color = color("#b5b668");
const GUI_RED: Color = color("#ae7659");
const GUI_ORANGE: Color = color("#b5896b");
const GUI_CYAN: Color = color("#5da8b2");
const GUI_BLUE: Color = color("#5d7fb2");
const GUI_MAGENTA: Color = color("#a07fb2");
const GUI_BROWN: Color = color("#7a5a4a");

const LIGHT_GREEN: Color = color("#237a43");
const LIGHT_YELLOW: Color = color("#8a5600");
const LIGHT_RED: Color = color("#b3261e");

const ART_BACKGROUND: Color = color("#121212");
const ART_BACKGROUND_DEEPER: Color = color("#050505");
const ART_FOREGROUND: Color = color("#bebebe");
const ART_FOREGROUND_BRIGHT: Color = color("#eaeaea");
const ART_ACCENT: Color = color("#e68e0d");
const ART_DIM: Color = color("#333333");
const ART_RED: Color = color("#d35f5f");
const ART_ORANGE: Color = color("#e68e0d");
const ART_YELLOW: Color = color("#ffc107");
const ART_CYAN: Color = color("#26a69a");

const KEY_BACKGROUND: Color = color("#1a1b26");
const KEY_DARK_BACKGROUND: Color = color("#13141c");
const KEY_DARKER_BACKGROUND: Color = color("#0e0e14");
const KEY_LIGHTER_BACKGROUND: Color = color("#24283b");
const KEY_FOREGROUND: Color = color("#a9b1d6");
const KEY_BRIGHT_FOREGROUND: Color = color("#c0caf5");
const KEY_ACCENT: Color = color("#7aa2f7");
const KEY_RED: Color = color("#f7768e");
const KEY_GREEN: Color = color("#9ece6a");
const KEY_BLUE: Color = color("#7aa2f7");
const KEY_CYAN: Color = color("#449dab");
const KEY_MAGENTA: Color = color("#ad8ee6");
const KEY_YELLOW: Color = color("#e0af68");
const KEY_ORANGE: Color = color("#eb927b");

/// The complete shipped Tokyo Night role set used for a neutral deck.
///
/// Kept in the token-mapping module so the frozen colour literals have one
/// owner; deck presentation parses it through the same mapping as a live
/// theme.
pub const NEUTRAL_DECK_COLORS: &str = "mode = \"dark\"\naccent = \"#7aa2f7\"\nselection = \"#292e42\"\nmuted = \"#414868\"\nbackground = \"#1a1b26\"\ndark_background = \"#13141c\"\ndarker_background = \"#0e0e14\"\nlighter_background = \"#24283b\"\nforeground = \"#a9b1d6\"\ndark_foreground = \"#565f89\"\nlight_foreground = \"#b4bee6\"\nbright_foreground = \"#c0caf5\"\nred = \"#f7768e\"\nyellow = \"#e0af68\"\norange = \"#eb927b\"\ngreen = \"#9ece6a\"\ncyan = \"#449dab\"\nblue = \"#7aa2f7\"\nmagenta = \"#ad8ee6\"\n";

impl super::Neutral {
    /// Black as `#rrggbb`: the default background of a page surface and a
    /// screensaver, independent of the active theme.
    pub const BLACK: &'static str = "#000000";

    /// The same fixed black as a validated colour value.
    #[must_use]
    pub const fn black() -> crate::values::HexColor {
        crate::values::HexColor::from_skin(Color::from_channels(0, 0, 0))
    }
}

/// The deck brand wordmark's ink: white whatever the theme, for the
/// black-backed deck surfaces; only the X follows the accent
/// (the `foreground` default).
const WORDMARK: Color = color("#ffffff");

/// The pressed accent of `mouseDownColor`: the accent taken a fifth of the
/// way to the deepest background.
const MOUSE_DOWN_DEPTH: f64 = 0.2;

/// Fully opaque, the alpha of every hint except `disabledColor`.
const OPAQUE: u8 = u8::MAX;

/// The platform mapper. I/O and polling remain in the adapter that supplies
/// [`SkinInput`].
#[derive(Clone, Copy, Debug, Default)]
pub struct OmarchySkin;

impl OmarchySkin {
    /// The Om type vocabulary defaults. [`Self::map`] replaces the size
    /// fields with the live shell values; the family and line rules stay
    /// fixed.
    pub const TYPOGRAPHY: Typography = Typography {
        family: "JetBrainsMono Nerd Font",
        fallback_family: "monospace",
        caption: 10,
        body_small: 11,
        body: 12,
        subtitle: 13,
        title: 14,
        heading: 16,
        section_label: 11,
        section_tracking_em: 0.12,
        leading: 1.5,
        control_leading: 1.3,
        number_leading: 1.0,
        body_app: 12,
        body_floating: 13,
        body_bar: 12,
    };

    /// The state-fill and border opacities and the component opacities
    /// (selection, scrims, disabled, scroll bar, drag ghost, carousel).
    pub const ALPHA: AlphaRoles = AlphaRoles {
        border_divider: 0.12,
        state_fill: 0.04,
        state_fill_hover: 0.08,
        state_fill_selected: 0.18,
        state_border: 0.40,
        selection: 0.35,
        active_field: 0.12,
        scrim: 0.55,
        scrim_drawer: 0.6,
        disabled: 0.45,
        scroll_bar_active: 0.75,
        drag_ghost: 0.92,
        carousel_neighbour: 0.6,
    };

    /// The control defaults. [`Self::map`] replaces the workbench height and
    /// horizontal padding with `qs.Ui`'s live `Style.spacing` tokens.
    /// The defaults are the Om control heights, the focus ring, the 1 px Om
    /// edge and the 2 px window frame.
    pub const CONTROLS: ControlMetrics = ControlMetrics {
        height: 30.0,
        height_app: 28.0,
        height_compact: 26.0,
        padding_x_app: 10.0,
        ring_width: 2.0,
        ring_outset: 1.0,
        ring_outset_box: 2.0,
        edge: 1.0,
        edge_strong: 2.0,
    };

    /// The motion defaults: the carousel curve is the Bezier spline
    /// `[0.2, 0, 0, 1, 1, 1]`.
    pub const MOTION: MotionTokens = MotionTokens {
        fast_ms: 120,
        panel_ms: 140,
        switch_ms: 100,
        scroll_fade_ms: 200,
        scroll_fade_pause_ms: 450,
        carousel_move_ms: 280,
        carousel_nudge_ms: 160,
        carousel_hold_accent_ms: 120,
        easing: Easing::CubicBezier(0.2, 0.0, 0.0, 1.0),
    };
}

impl OmarchySkin {
    /// Maps already-read source text and an explicit corner radius into all
    /// frozen GUI, bar, and deck token contracts.
    #[must_use]
    pub fn map(input: &SkinInput<'_>) -> SkinMapping {
        let colors_table = input
            .colors_toml
            .and_then(|raw| raw.parse::<toml::Table>().ok());
        let named = gui_named(colors_table.as_ref());
        let wash = crate::pulse::WashPalette {
            accent: named.accent,
            warning: named.yellow,
            ok: named.green,
            critical: named.red,
        };
        let shell = ShellConfig::new(input.theme_shell_toml, input.user_shell_toml);
        let metrics = metrics(&shell, input.corner_radius);
        let typography = typography(&shell);
        let controls = controls(&shell);
        let mode = theme_mode(colors_table.as_ref()).unwrap_or(ThemeMode::Dark);

        SkinMapping {
            gui: Tokens {
                mode,
                named,
                wash,
                design: design(named),
                chrome: chrome(named, mode),
                metrics,
                typography,
                alpha: Self::ALPHA,
                controls,
                motion: Self::MOTION,
                window: WindowGrounds::opaque(),
            },
            bar: bar_tokens(input.colors_toml.unwrap_or_default()),
            deck: DeckTokens {
                keys: deck_keys(colors_table.as_ref()),
                artwork: deck_artwork(colors_table.as_ref()),
                wash,
                wordmark: WORDMARK,
                protocol: protocol_hints(named),
            },
        }
    }

    /// The theme's spelling of `accent` and `foreground` for the themed
    /// logo's source string: a valid value as
    /// written, else the default role's spelling,
    /// without the `#`.
    #[must_use]
    pub fn logo_colours(colors_toml: Option<&str>) -> LogoColours {
        let table = colors_toml.and_then(|raw| raw.parse::<toml::Table>().ok());
        let spelling = |key: &str, fallback: &str| {
            table
                .as_ref()
                .and_then(|values| values.get(key))
                .and_then(toml::Value::as_str)
                .filter(|value| parse_color(value).is_some())
                .unwrap_or(fallback)
                .trim_start_matches('#')
                .to_owned()
        };
        LogoColours {
            accent: spelling("accent", GUI_ACCENT_SPELLING),
            foreground: spelling("foreground", GUI_FOREGROUND_SPELLING),
        }
    }

    /// Returns the frozen deck-key fallback palette used for omitted roles.
    #[must_use]
    pub const fn deck_key_fallbacks() -> DeckKeyFallbacks {
        DeckKeyFallbacks {
            mode: ThemeMode::Dark,
            background: KEY_BACKGROUND,
            dark_background: KEY_DARK_BACKGROUND,
            darker_background: KEY_DARKER_BACKGROUND,
            lighter_background: KEY_LIGHTER_BACKGROUND,
            foreground: KEY_FOREGROUND,
            bright_foreground: KEY_BRIGHT_FOREGROUND,
            accent: KEY_ACCENT,
            red: KEY_RED,
            green: KEY_GREEN,
            blue: KEY_BLUE,
            cyan: KEY_CYAN,
            magenta: KEY_MAGENTA,
            yellow: KEY_YELLOW,
            orange: KEY_ORANGE,
        }
    }
}

fn gui_named(table: Option<&toml::Table>) -> NamedColors {
    let roles = NamedColors {
        background: table_color(table, "background", GUI_BACKGROUND),
        dark_background: table_color(table, "dark_background", GUI_DARK_BACKGROUND),
        darker_background: table_color(table, "darker_background", GUI_DARKER_BACKGROUND),
        lighter_background: table_color(table, "lighter_background", GUI_LIGHTER_BACKGROUND),
        selection: table_color(table, "selection", GUI_SELECTION),
        foreground: table_color(table, "foreground", GUI_FOREGROUND),
        bright_foreground: table_color(table, "bright_foreground", GUI_BRIGHT_FOREGROUND),
        light_foreground: table_color(table, "light_foreground", GUI_LIGHT_FOREGROUND),
        dark_foreground: table_color(table, "dark_foreground", GUI_DARK_FOREGROUND),
        accent: table_color(table, "accent", GUI_ACCENT),
        muted: table_color(table, "muted", GUI_MUTED),
        green: table_color(table, "green", GUI_GREEN),
        yellow: table_color(table, "yellow", GUI_YELLOW),
        red: table_color(table, "red", GUI_RED),
        orange: table_color(table, "orange", GUI_ORANGE),
        cyan: table_color(table, "cyan", GUI_CYAN),
        blue: table_color(table, "blue", GUI_BLUE),
        magenta: table_color(table, "magenta", GUI_MAGENTA),
        brown: table_color(table, "brown", GUI_BROWN),
    };
    apply_gui_fallbacks(roles, table)
}

fn apply_gui_fallbacks(mut roles: NamedColors, table: Option<&toml::Table>) -> NamedColors {
    let has = |key: &str| {
        table
            .and_then(|values| values.get(key))
            .and_then(value_color)
            .is_some()
    };
    if !has("dark_background") {
        roles.dark_background = if has("darker_background") {
            roles.darker_background
        } else if has("background") {
            roles.background
        } else {
            roles.dark_background
        };
    }
    if !has("bright_foreground") && has("foreground") {
        roles.bright_foreground = roles.foreground;
    }
    if !has("light_foreground") {
        roles.light_foreground = if has("dark_foreground") {
            roles.dark_foreground
        } else if has("foreground") {
            roles.foreground
        } else {
            roles.light_foreground
        };
    }
    if !has("selection") {
        roles.selection = if has("lighter_background") {
            roles.lighter_background
        } else if has("muted") {
            roles.muted
        } else {
            roles.selection
        };
    }
    if !has("cyan") && has("accent") {
        roles.cyan = roles.accent;
    }
    if !has("blue") && has("accent") {
        roles.blue = roles.accent;
    }
    if !has("magenta") && has("accent") {
        roles.magenta = roles.accent;
    }
    if !has("orange") && has("yellow") {
        roles.orange = roles.yellow;
    }
    if !has("brown") && has("muted") {
        roles.brown = roles.muted;
    }
    repair_meter_ramp(
        &mut roles.green,
        &mut roles.yellow,
        &mut roles.red,
        roles.background,
    );
    roles
}

fn table_color(table: Option<&toml::Table>, key: &str, fallback: Color) -> Color {
    match table
        .and_then(|values| values.get(key))
        .and_then(value_color)
    {
        Some(value) => value,
        None => fallback,
    }
}

fn value_color(value: &toml::Value) -> Option<Color> {
    value.as_str().and_then(parse_color)
}

fn design(named: NamedColors) -> DesignColors {
    DesignColors {
        background: named.background,
        background_deep: named.dark_background,
        background_deeper: named.darker_background,
        accent: named.accent,
        red: named.red,
        yellow: named.yellow,
        green: named.green,
        cyan: named.cyan,
        blue: named.blue,
        magenta: named.magenta,
        text_heading: named.bright_foreground,
        text_body: named.foreground,
        text_secondary: named.light_foreground,
        text_disabled: named.dark_foreground,
        border_strong: named.muted,
        orange: named.orange,
    }
}

/// The plugin protocol hints from the Omarchy palette roles, in the
/// Om button vocabulary:
///
/// - the pressed button sits on the surface role (`lighter_background`),
///   edged with the strong border (`muted`, `borderStrong`) and inked with
///   the body text (`foreground`, `textBody`);
/// - `highlightColor` is the accent;
/// - `disabledColor` is the accent at the Om disabled opacity
///   ([`OmarchySkin::ALPHA`] `disabled`);
/// - `mouseDownColor` is the pressed accent ([`MOUSE_DOWN_DEPTH`]);
/// - `application.font` is the UI family ([`OmarchySkin::TYPOGRAPHY`]).
fn protocol_hints(named: NamedColors) -> ProtocolHints {
    let opaque = |color| HintColor {
        color,
        alpha: OPAQUE,
    };
    ProtocolHints {
        button_pressed_background: opaque(named.lighter_background),
        button_pressed_border: opaque(named.muted),
        button_pressed_text: opaque(named.foreground),
        disabled: HintColor {
            color: named.accent,
            alpha: round_u8(f64::from(OmarchySkin::ALPHA.disabled) * f64::from(OPAQUE)),
        },
        highlight: opaque(named.accent),
        mouse_down: opaque(blend(
            named.accent,
            named.darker_background,
            MOUSE_DOWN_DEPTH,
        )),
        font: OmarchySkin::TYPOGRAPHY.family,
    }
}

fn chrome(named: NamedColors, mode: ThemeMode) -> ChromeColors {
    ChromeColors {
        on_accent: contrasting_text(named.accent),
        drag_badge_edge: if mode == ThemeMode::Dark {
            color("#ffffff")
        } else {
            named.darker_background
        },
        focus_ring: named.foreground,
        chrome_border: named.muted,
        selected_surface: blend(named.lighter_background, named.accent, 0.22),
        muted_surface: blend(named.darker_background, named.red, 0.10),
        warning_surface: blend(named.background, named.yellow, 0.14),
        destructive: named.red,
        // The drawer scrim is black whatever the theme.
        scrim_drawer: color("#000000"),
    }
}

fn metrics(shell: &ShellConfig, corner_radius: u32) -> Metrics {
    let base = shell.font_base();
    let font = |key: &str, multiplier: f64| {
        let fallback = f64::from(round_u32((base * multiplier).max(1.0)));
        round_u32(positive_number(shell.value("font", key), fallback))
    };
    let spacing_scale = shell.spacing_scale();
    let spacing = |key: &str, fallback: f64| {
        round_u32(nonnegative_number(
            shell.value("spacing", key),
            fallback * spacing_scale,
        ))
    };

    Metrics {
        font_base_size: round_u32(base),
        text_scale: base / 12.0,
        corner_radius,
        caption: font("caption", 0.833),
        body_small: font("body-small", 0.917),
        body: font("body", 1.0),
        subtitle: font("subtitle", 1.083),
        title: font("title", 1.167),
        heading: font("heading", 1.333),
        display: font("display", 2.0),
        display_large: font("display-large", 2.333),
        section: round_u32((base * 1.5).max(1.0)),
        hero: round_u32((base * 1.667).max(1.0)),
        spacing_scale,
        control_gap: spacing("control-gap", 8.0),
        control_padding_x: spacing("control-padding-x", 10.0),
        control_padding_y: spacing("control-padding-y", 6.0),
        row_gap: spacing("row-gap", 8.0),
        panel_gap: spacing("panel-gap", 14.0),
        panel_padding: spacing("panel-padding", 18.0),
        popup_padding: spacing("popup-padding", 14.0),
    }
}

/// Omarchy's font tokens (`fontPx`/`fontToken`; caption through heading).
/// The three surface sizes use those same live tokens:
/// section labels use `body-small`, the workbench and bar use `body`, and
/// floating chrome uses `subtitle`. The family and line-height ratios are
/// deliberately unchanged.
fn typography(shell: &ShellConfig) -> Typography {
    Typography {
        caption: shell.font_token("caption", 0.833),
        body_small: shell.font_token("body-small", 0.917),
        body: shell.font_token("body", 1.0),
        subtitle: shell.font_token("subtitle", 1.083),
        title: shell.font_token("title", 1.167),
        heading: shell.font_token("heading", 1.333),
        section_label: shell.font_token("body-small", 0.917),
        body_app: shell.font_token("body", 1.0),
        body_floating: shell.font_token("subtitle", 1.083),
        body_bar: shell.font_token("body", 1.0),
        ..OmarchySkin::TYPOGRAPHY
    }
}

/// Omarchy's workbench control tokens: an
/// explicit non-negative override is rounded directly; otherwise the
/// fallback follows the effective spacing scale, with positive fallback
/// geometry kept at least one pixel. Shell and compact controls, focus
/// rings and edges are product primitives with no corresponding qs.Ui
/// token, so they retain the skin defaults.
fn controls(shell: &ShellConfig) -> ControlMetrics {
    ControlMetrics {
        height_app: pixels_f32(shell.spacing_token("control-height", 28.0)),
        padding_x_app: pixels_f32(shell.spacing_token("control-padding-x", 10.0)),
        ..OmarchySkin::CONTROLS
    }
}

struct ShellConfig {
    theme: Option<toml::Table>,
    user: Option<toml::Table>,
}

impl ShellConfig {
    fn new(theme: Option<&str>, user: Option<&str>) -> Self {
        Self {
            theme: theme.and_then(|raw| raw.parse().ok()),
            user: user.and_then(|raw| raw.parse().ok()),
        }
    }

    fn value(&self, section: &str, key: &str) -> Option<&toml::Value> {
        section_value(self.user.as_ref(), section, key)
            .or_else(|| section_value(self.theme.as_ref(), section, key))
    }

    fn font_base(&self) -> f64 {
        positive_number(self.value("font", "base-size"), 12.0)
    }

    fn font_token(&self, key: &str, multiplier: f64) -> u32 {
        let fallback = round_spacing(self.font_base() * multiplier).max(1);
        self.value("font", key)
            .and_then(number)
            .filter(|value| value.is_finite() && *value > 0.0)
            .map_or(fallback, round_spacing)
    }

    fn spacing_scale(&self) -> f64 {
        let mut scale = nonnegative_number(self.value("spacing", "scale"), 1.0);
        if boolean(self.value("spacing", "scale-with-font"), true) {
            scale *= self.font_base() / 12.0;
        }
        scale
    }

    fn spacing_token(&self, key: &str, fallback: f64) -> u32 {
        self.value("spacing", key)
            .and_then(number)
            .filter(|value| value.is_finite() && *value >= 0.0)
            .map_or_else(|| space(fallback, self.spacing_scale()), round_spacing)
    }
}

fn space(value: f64, scale: f64) -> u32 {
    if value.is_finite() && value > 0.0 {
        round_spacing(value * scale).max(1)
    } else {
        0
    }
}

/// Rounds non-negative spacing to the nearest whole pixel, with ties up.
fn round_spacing(value: f64) -> u32 {
    let rounded = (value + 0.5).floor().clamp(0.0, f64::from(u32::MAX));
    format!("{rounded:.0}").parse().unwrap_or(u32::MAX)
}

#[expect(
    clippy::cast_precision_loss,
    reason = "iced stores logical pixels as f32; extreme theme values may lose sub-pixel precision"
)]
fn pixels_f32(value: u32) -> f32 {
    value as f32
}

fn section_value<'a>(
    table: Option<&'a toml::Table>,
    section: &str,
    key: &str,
) -> Option<&'a toml::Value> {
    table?.get(section)?.as_table()?.get(key)
}

fn positive_number(value: Option<&toml::Value>, fallback: f64) -> f64 {
    let number = value.and_then(number).unwrap_or(fallback);
    if number.is_finite() && number > 0.0 {
        number
    } else {
        fallback
    }
}

fn nonnegative_number(value: Option<&toml::Value>, fallback: f64) -> f64 {
    let number = value.and_then(number).unwrap_or(fallback);
    if number.is_finite() && number >= 0.0 {
        number
    } else {
        fallback
    }
}

fn number(value: &toml::Value) -> Option<f64> {
    match value {
        toml::Value::Integer(number) => number.to_string().parse().ok(),
        toml::Value::Float(number) => Some(*number),
        toml::Value::Boolean(boolean) => Some(u8::from(*boolean).into()),
        toml::Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn boolean(value: Option<&toml::Value>, fallback: bool) -> bool {
    match value {
        Some(toml::Value::Boolean(boolean)) => *boolean,
        Some(toml::Value::String(text)) => match text.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => true,
            "false" | "0" | "no" | "off" => false,
            _ => fallback,
        },
        _ => fallback,
    }
}

fn bar_tokens(raw: &str) -> BarTokens {
    let supplied = bar_lines(raw);
    let get = |key: &str, fallback: Color| supplied_color(&supplied, key).unwrap_or(fallback);
    let mut roles = BarTokens {
        background: get("background", GUI_BACKGROUND),
        dark_background: get("dark_background", GUI_DARK_BACKGROUND),
        darker_background: get("darker_background", GUI_DARKER_BACKGROUND),
        foreground: get("foreground", GUI_FOREGROUND),
        bright_foreground: get("bright_foreground", GUI_BRIGHT_FOREGROUND),
        light_foreground: get("light_foreground", GUI_LIGHT_FOREGROUND),
        dark_foreground: get("dark_foreground", GUI_DARK_FOREGROUND),
        accent: get("accent", GUI_ACCENT),
        muted: get("muted", GUI_MUTED),
        green: get("green", GUI_GREEN),
        yellow: get("yellow", GUI_YELLOW),
        red: get("red", GUI_RED),
    };
    let has = |key: &str| supplied_color(&supplied, key).is_some();
    if !has("dark_background") {
        roles.dark_background = if has("darker_background") {
            roles.darker_background
        } else if has("background") {
            roles.background
        } else {
            roles.dark_background
        };
    }
    if !has("darker_background") {
        roles.darker_background = if has("dark_background") {
            roles.dark_background
        } else if has("background") {
            roles.background
        } else {
            roles.darker_background
        };
    }
    if !has("bright_foreground") && has("foreground") {
        roles.bright_foreground = roles.foreground;
    }
    if !has("light_foreground") {
        roles.light_foreground = if has("dark_foreground") {
            roles.dark_foreground
        } else if has("foreground") {
            roles.foreground
        } else {
            roles.light_foreground
        };
    }
    if !has("dark_foreground") {
        roles.dark_foreground = if has("light_foreground") {
            roles.light_foreground
        } else if has("foreground") {
            roles.foreground
        } else {
            roles.dark_foreground
        };
    }
    repair_meter_ramp(
        &mut roles.green,
        &mut roles.yellow,
        &mut roles.red,
        roles.background,
    );
    roles
}

fn bar_lines(raw: &str) -> Vec<(String, Color)> {
    raw.lines().filter_map(bar_line).collect()
}

fn bar_line(line: &str) -> Option<(String, Color)> {
    let (key, rest) = line.trim().split_once('=')?;
    let key = key.trim();
    if key.is_empty()
        || !key
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return None;
    }
    let rest = rest.trim();
    let quote = rest.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let closing = rest.get(1..)?.find(quote)? + 1;
    let encoded = rest.get(1..closing)?;
    let trailing = rest.get(closing + 1..)?.trim();
    if !trailing.is_empty() && !trailing.starts_with('#') {
        return None;
    }
    Some((key.to_owned(), parse_color(encoded)?))
}

fn supplied_color(values: &[(String, Color)], key: &str) -> Option<Color> {
    values
        .iter()
        .rev()
        .find_map(|(candidate, value)| (candidate == key).then_some(*value))
}

fn deck_keys(table: Option<&toml::Table>) -> DeckKeyTokens {
    let color = |key: &str| {
        table
            .and_then(|values| values.get(key))
            .and_then(value_color)
    };
    let mode = theme_mode(table);
    DeckKeyTokens {
        mode,
        background: color("background"),
        dark_background: color("dark_background"),
        darker_background: color("darker_background"),
        lighter_background: color("lighter_background"),
        foreground: color("foreground"),
        bright_foreground: color("bright_foreground"),
        accent: color("accent"),
        red: color("red"),
        green: color("green"),
        blue: color("blue"),
        cyan: color("cyan"),
        magenta: color("magenta"),
        yellow: color("yellow"),
        orange: color("orange"),
    }
}

fn theme_mode(table: Option<&toml::Table>) -> Option<ThemeMode> {
    table
        .and_then(|values| values.get("mode"))
        .and_then(toml::Value::as_str)
        .and_then(|value| match value.trim().to_ascii_lowercase().as_str() {
            "light" => Some(ThemeMode::Light),
            "dark" => Some(ThemeMode::Dark),
            _ => None,
        })
}

fn deck_artwork(table: Option<&toml::Table>) -> DeckArtworkTokens {
    let get = |key: &str, fallback: Color| {
        table
            .and_then(|values| values.get(key))
            .and_then(value_color)
            .unwrap_or(fallback)
    };
    DeckArtworkTokens {
        background: get("background", ART_BACKGROUND),
        background_deeper: get("darker_background", ART_BACKGROUND_DEEPER),
        foreground: get("foreground", ART_FOREGROUND),
        foreground_bright: get("bright_foreground", ART_FOREGROUND_BRIGHT),
        accent: get("accent", ART_ACCENT),
        dim: get("dark_foreground", ART_DIM),
        red: get("red", ART_RED),
        orange: get("orange", ART_ORANGE),
        yellow: get("yellow", ART_YELLOW),
        cyan: get("cyan", ART_CYAN),
    }
}

fn repair_meter_ramp(green: &mut Color, yellow: &mut Color, red: &mut Color, background: Color) {
    if meter_ramp_usable(*green, *yellow, *red, background) {
        return;
    }
    if relative_luminance(background) > 0.5 {
        *green = LIGHT_GREEN;
        *yellow = LIGHT_YELLOW;
        *red = LIGHT_RED;
    } else {
        *green = GUI_GREEN;
        *yellow = GUI_YELLOW;
        *red = GUI_RED;
    }
}

fn meter_ramp_usable(green: Color, yellow: Color, red: Color, background: Color) -> bool {
    let (green_hue, green_saturation) = hsv(green);
    let (yellow_hue, yellow_saturation) = hsv(yellow);
    let (red_hue, red_saturation) = hsv(red);
    green_saturation >= 0.22
        && yellow_saturation >= 0.22
        && red_saturation >= 0.22
        && (0.20..=0.48).contains(&green_hue)
        && (0.07..=0.20).contains(&yellow_hue)
        && (red_hue <= 0.09 || red_hue >= 0.90)
        && [green, yellow, red]
            .into_iter()
            .all(|value| contrast(value, background) >= 4.5)
}

fn hsv(value: Color) -> (f64, f64) {
    let red = f64::from(value.red) / 255.0;
    let green = f64::from(value.green) / 255.0;
    let blue = f64::from(value.blue) / 255.0;
    let maximum_channel = value.red.max(value.green).max(value.blue);
    let minimum_channel = value.red.min(value.green).min(value.blue);
    let maximum = f64::from(maximum_channel) / 255.0;
    let minimum = f64::from(minimum_channel) / 255.0;
    let delta = maximum - minimum;
    let mut hue = if delta == 0.0 {
        0.0
    } else if maximum_channel == value.red {
        ((green - blue) / delta) % 6.0
    } else if maximum_channel == value.green {
        ((blue - red) / delta) + 2.0
    } else {
        ((red - green) / delta) + 4.0
    } / 6.0;
    if hue < 0.0 {
        hue += 1.0;
    }
    let saturation = if maximum == 0.0 { 0.0 } else { delta / maximum };
    (hue, saturation)
}

fn contrasting_text(background: Color) -> Color {
    let luminance = relative_luminance(background);
    let white_ratio = 1.05 / (luminance + 0.05);
    let black_ratio = (luminance + 0.05) / 0.05;
    if black_ratio >= white_ratio {
        color("#000000")
    } else {
        color("#ffffff")
    }
}

fn blend(first: Color, second: Color, second_weight: f64) -> Color {
    let weight = second_weight.clamp(0.0, 1.0);
    let channel = |left: u8, right: u8| {
        round_u8(f64::from(left) * (1.0 - weight) + f64::from(right) * weight)
    };
    Color::from_channels(
        channel(first.red, second.red),
        channel(first.green, second.green),
        channel(first.blue, second.blue),
    )
}

fn contrast(first: Color, second: Color) -> f64 {
    let first = relative_luminance(first);
    let second = relative_luminance(second);
    (first.max(second) + 0.05) / (first.min(second) + 0.05)
}

fn relative_luminance(value: Color) -> f64 {
    let linear = |channel: u8| {
        let channel = f64::from(channel) / 255.0;
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(value.red) + 0.7152 * linear(value.green) + 0.0722 * linear(value.blue)
}

fn round_u8(value: f64) -> u8 {
    u8::try_from(round_u32(value).min(u32::from(u8::MAX))).unwrap_or(u8::MAX)
}

fn round_u32(value: f64) -> u32 {
    let rounded = value.round_ties_even().clamp(0.0, f64::from(u32::MAX));
    format!("{rounded:.0}").parse().unwrap_or(u32::MAX)
}

fn parse_color(value: &str) -> Option<Color> {
    let bytes = value.as_bytes();
    if bytes.len() != 7 || bytes.first().copied() != Some(b'#') {
        return None;
    }
    Some(Color::from_channels(
        hex_pair(*bytes.get(1)?, *bytes.get(2)?)?,
        hex_pair(*bytes.get(3)?, *bytes.get(4)?)?,
        hex_pair(*bytes.get(5)?, *bytes.get(6)?)?,
    ))
}

const fn color(value: &str) -> Color {
    match value.as_bytes() {
        [
            b'#',
            red_high,
            red_low,
            green_high,
            green_low,
            blue_high,
            blue_low,
        ] => Color::from_channels(
            hex_pair_const(*red_high, *red_low),
            hex_pair_const(*green_high, *green_low),
            hex_pair_const(*blue_high, *blue_low),
        ),
        _ => Color::from_channels(0, 0, 0),
    }
}

fn hex_pair(high: u8, low: u8) -> Option<u8> {
    Some(hex_digit(high)? * 16 + hex_digit(low)?)
}

fn hex_digit(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

const fn hex_pair_const(high: u8, low: u8) -> u8 {
    hex_digit_const(high) * 16 + hex_digit_const(low)
}

const fn hex_digit_const(value: u8) -> u8 {
    match value {
        b'0'..=b'9' => value - b'0',
        b'a'..=b'f' => value - b'a' + 10,
        b'A'..=b'F' => value - b'A' + 10,
        _ => 0,
    }
}
