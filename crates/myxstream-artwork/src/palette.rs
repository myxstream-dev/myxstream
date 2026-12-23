use myxstream_core::skin::{Color, DeckArtworkTokens, DeckKeyFallbacks, DeckKeyTokens, ThemeMode};
use myxstream_core::values::{DeckColourRole, Digest};

/// Fully resolved Deck Key roles.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KeyPalette {
    pub red: Color,
    pub green: Color,
    pub blue: Color,
    pub cyan: Color,
    pub magenta: Color,
    pub yellow: Color,
    pub orange: Color,
    pub background_deep: Color,
    pub surface: Color,
    pub foreground_bright: Color,
    /// The one Dim foreground colour for this effective palette.
    pub foreground_dim: Color,
    pub key_surface: Color,
    pub ink: Color,
    pub mode: ThemeMode,
}

impl KeyPalette {
    /// The deck palette of a theme: the theme's own roles, made
    /// always dark when the theme is light.
    pub(crate) fn from_tokens(tokens: DeckKeyTokens, fallback: DeckKeyFallbacks) -> Self {
        let themed = Self::themed(tokens, fallback);
        if themed.mode == ThemeMode::Light {
            themed.on_dark_deck(tokens.foreground.unwrap_or(fallback.foreground), fallback)
        } else {
            themed
        }
    }

    /// The theme's roles with the frozen fallback chain, in the theme's mode.
    fn themed(tokens: DeckKeyTokens, fallback: DeckKeyFallbacks) -> Self {
        let pick = |values: &[Option<Color>], fallback: Color| {
            values.iter().flatten().next().copied().unwrap_or(fallback)
        };
        let background = tokens.background.unwrap_or(fallback.background);
        let mode = tokens.mode.unwrap_or_else(|| {
            if relative_luminance(background) < 0.5 {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            }
        });
        let dark_chain = [
            tokens.darker_background,
            tokens.dark_background,
            tokens.background,
        ];
        let background_deep = pick(
            &[tokens.dark_background, tokens.background],
            fallback.dark_background,
        );
        let foreground_bright = pick(
            &[tokens.bright_foreground, tokens.foreground],
            fallback.bright_foreground,
        );
        let foreground = tokens.foreground.unwrap_or(fallback.foreground);
        Self {
            red: tokens.red.unwrap_or(fallback.red),
            green: tokens.green.unwrap_or(fallback.green),
            blue: pick(&[tokens.blue, tokens.accent], fallback.blue),
            cyan: pick(&[tokens.cyan, tokens.accent], fallback.cyan),
            magenta: pick(&[tokens.magenta, tokens.accent], fallback.magenta),
            yellow: tokens.yellow.unwrap_or(fallback.yellow),
            orange: pick(&[tokens.orange, tokens.yellow], fallback.orange),
            background_deep,
            surface: pick(
                &[tokens.lighter_background, tokens.background],
                fallback.lighter_background,
            ),
            foreground_bright,
            foreground_dim: dim_foreground(foreground, background_deep),
            key_surface: pick(&dark_chain, fallback.darker_background),
            ink: if mode == ThemeMode::Light {
                background
            } else {
                pick(&dark_chain, fallback.darker_background)
            },
            mode,
        }
    }

    /// A light theme's palette on the always-dark deck. The three
    /// grounds take `foreground`'s hue and saturation at the HSV values of
    /// the default dark grounds; the bright ink is the theme's page colour
    /// (a light theme's `ink`), the dark ink the key ground, and the mode
    /// dark. The accent and colour roles are the theme's.
    fn on_dark_deck(self, foreground: Color, fallback: DeckKeyFallbacks) -> Self {
        let ground = |value: Color| with_value(foreground, hsv(value).2);
        let key_surface = ground(fallback.darker_background);
        let background_deep = ground(fallback.dark_background);
        let foreground_bright = self.ink;
        let foreground = mix(foreground_bright, background_deep, 0.2);
        Self {
            background_deep,
            surface: ground(fallback.lighter_background),
            foreground_bright,
            foreground_dim: dim_foreground(foreground, background_deep),
            key_surface,
            ink: key_surface,
            mode: ThemeMode::Dark,
            ..self
        }
    }

    /// The art palette's tokens on the always-dark deck for a
    /// light theme (`light`): `Background` and `BackgroundDeeper` are this
    /// palette's deep and key grounds, `ForegroundBright` the theme's page
    /// colour (this palette's bright ink) and `Foreground` that mixed 20 %
    /// towards the deep ground; `Dim` is the theme's `dark_foreground` toned
    /// hue-preserving until the bright ink reaches 4.5:1 against it, so the
    /// pattern marks drawn from it, which lie between it and the dark
    /// ground, never defeat the ink pair; the accent and the
    /// colour roles are the theme's. A dark theme's tokens are returned
    /// unchanged.
    #[must_use]
    pub(crate) fn deck_artwork(
        &self,
        artwork: DeckArtworkTokens,
        light: bool,
    ) -> DeckArtworkTokens {
        if !light {
            return artwork;
        }
        DeckArtworkTokens {
            background: self.background_deep,
            background_deeper: self.key_surface,
            foreground: mix(self.foreground_bright, self.background_deep, 0.2),
            foreground_bright: self.foreground_bright,
            dim: tone(artwork.dim, &[self.foreground_bright], FACE_TEXT_CONTRAST),
            ..artwork
        }
    }

    /// Whether `tokens` describe a light theme: the declared `mode`, or, with
    /// none, a background of relative luminance 0.5 or more.
    #[must_use]
    pub(crate) fn is_light_theme(tokens: DeckKeyTokens, fallback: DeckKeyFallbacks) -> bool {
        Self::themed(tokens, fallback).mode == ThemeMode::Light
    }

    /// Resolves ordinary face ink against the pixels it will be drawn on.
    ///
    /// `foreground_bright` and `ink` are the skin's light/dark pair (their
    /// order changes with light themes). The more contrasting member wins.
    /// A malformed or unusually low-contrast skin cannot make deck content
    /// disappear: the neutral endpoint with the stronger contrast is the
    /// final AA fallback. One of black and white always reaches 4.5:1.
    #[must_use]
    pub fn face_ink(&self, background: Color) -> Color {
        self.face_ink_for(&[background])
    }

    /// Resolves one ink which remains readable over every supplied face
    /// colour, such as both endpoints of a face gradient.
    #[must_use]
    pub fn face_ink_for(&self, backgrounds: &[Color]) -> Color {
        let themed = more_contrasting_for(backgrounds, self.foreground_bright, self.ink);
        if minimum_contrast(themed, backgrounds) >= FACE_TEXT_CONTRAST {
            themed
        } else {
            more_contrasting_for(backgrounds, BLACK, WHITE)
        }
    }

    /// Keeps a theme accent when it is readable as face ink; otherwise tones
    /// it hue-preserving by the smallest amount that makes it readable,
    /// and only when no toning can, the face ink.
    #[must_use]
    pub fn face_accent(&self, accent: Color, background: Color) -> Color {
        self.face_accent_for(accent, &[background])
    }

    /// Resolves an accent used as text ink over every supplied face colour.
    #[must_use]
    pub fn face_accent_for(&self, accent: Color, backgrounds: &[Color]) -> Color {
        self.face_role_for(accent, backgrounds, FACE_TEXT_CONTRAST)
    }

    /// A theme role (an accent, or a role a face names as its text or glyph
    /// colour) used as ink over every supplied face colour at `target`:
    /// 4.5:1 for text, 3:1 for a glyph, icon or arc. Kept when it reaches
    /// the target, else toned hue-preserving by the smallest amount that
    /// does; `None` when no toning reaches it.
    #[must_use]
    pub fn toned_role(role: Color, backgrounds: &[Color], target: f64) -> Option<Color> {
        let toned = tone(role, backgrounds, target);
        (minimum_contrast(toned, backgrounds) >= target).then_some(toned)
    }

    /// [`Self::toned_role`], with the face ink where no toning reaches the
    /// target. Authored colours never come here: they stay exact.
    #[must_use]
    pub fn face_role_for(&self, role: Color, backgrounds: &[Color], target: f64) -> Color {
        Self::toned_role(role, backgrounds, target)
            .unwrap_or_else(|| self.face_ink_for(backgrounds))
    }

    /// Resolves default or derived face text (the bright ink, a dimmed mix)
    /// without changing it when it already reaches WCAG AA on the actual
    /// face background, else the face ink. Theme roles a face names go
    /// through [`Self::face_role_for`]; authored colours are kept exactly.
    #[must_use]
    pub fn face_text(&self, requested: Color, background: Color) -> Color {
        self.face_text_for(requested, &[background])
    }

    /// Resolves authored text over every supplied face colour.
    #[must_use]
    pub fn face_text_for(&self, requested: Color, backgrounds: &[Color]) -> Color {
        if minimum_contrast(requested, backgrounds) >= FACE_TEXT_CONTRAST {
            requested
        } else {
            self.face_ink_for(backgrounds)
        }
    }

    /// The skin's light/dark face-ink pair, whose failure over a
    /// wall crop calls for a scrim.
    #[must_use]
    pub const fn ink_pair(&self) -> [Color; 2] {
        [self.foreground_bright, self.ink]
    }
}

/// Retintable bundled-art role, in precedence order.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ArtworkRole {
    Background,
    BackgroundDeeper,
    Foreground,
    ForegroundBright,
    Accent,
    Dim,
    Red,
    Orange,
    Yellow,
    Cyan,
    Hot,
}

pub(crate) const ARTWORK_ROLES: [ArtworkRole; 11] = [
    ArtworkRole::Background,
    ArtworkRole::BackgroundDeeper,
    ArtworkRole::Foreground,
    ArtworkRole::ForegroundBright,
    ArtworkRole::Accent,
    ArtworkRole::Dim,
    ArtworkRole::Red,
    ArtworkRole::Orange,
    ArtworkRole::Yellow,
    ArtworkRole::Cyan,
    ArtworkRole::Hot,
];

/// Parsed bundled-art palette. Missing or malformed roles remain absent.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ArtworkPalette {
    roles: [Option<Color>; ARTWORK_ROLES.len()],
    ramp: Vec<Option<Color>>,
}

/// Resolves a role through one effective deck palette.
///
/// `fg_dim` retains the Infobar's established colour: the artwork
/// foreground mixed 62% towards the deep ground. Defining it here removes
/// the face-local derivation without moving existing pixels.
#[must_use]
pub const fn deck_colour(role: DeckColourRole, keys: &KeyPalette) -> Color {
    match role {
        DeckColourRole::Foreground => keys.foreground_bright,
        DeckColourRole::DimForeground => keys.foreground_dim,
        DeckColourRole::Surface => keys.surface,
        DeckColourRole::KeyGround => keys.key_surface,
        DeckColourRole::DeepGround => keys.background_deep,
        DeckColourRole::Red => keys.red,
        DeckColourRole::Orange => keys.orange,
        DeckColourRole::Yellow => keys.yellow,
        DeckColourRole::Green => keys.green,
        DeckColourRole::Cyan => keys.cyan,
        DeckColourRole::Blue => keys.blue,
        DeckColourRole::Magenta => keys.magenta,
    }
}

impl ArtworkPalette {
    /// Builds a palette from validated roles and a validated gradient ramp.
    #[must_use]
    pub fn new(
        roles: impl IntoIterator<Item = (ArtworkRole, Color)>,
        ramp: impl IntoIterator<Item = Color>,
    ) -> Self {
        let mut result = Self::default();
        for (role, color) in roles {
            if let Some(slot) = result.roles.get_mut(role_index(role)) {
                *slot = Some(color);
            }
        }
        result.ramp = ramp.into_iter().map(Some).collect();
        result
    }

    /// Parses role and ramp strings of a retint palette.
    ///
    /// Surrounding whitespace and an optional leading `#` are accepted;
    /// malformed entries remain absent and therefore cannot create a role pair.
    #[must_use]
    pub fn from_hex<'a>(
        roles: impl IntoIterator<Item = (ArtworkRole, &'a str)>,
        ramp: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let mut result = Self::default();
        for (role, value) in roles {
            if let Some(slot) = result.roles.get_mut(role_index(role)) {
                *slot = parse_color(value);
            }
        }
        result.ramp = ramp.into_iter().map(parse_color).collect();
        result
    }

    /// Completes a palette the way the bundled-art renderer does:
    /// the ten read roles are taken as given, `hot` is always
    /// the half mix of `accent` and `fgb`, and the five-step `ramp` is
    /// `ramp` when supplied, else derived from `accent` towards white and
    /// towards `bgd`.
    ///
    /// The live deck palette is this applied to the theme's
    /// [`DeckArtworkTokens`]: it is the retint target for bundled
    /// art.
    #[must_use]
    pub fn complete(tokens: DeckArtworkTokens, ramp: Option<Vec<Color>>) -> Self {
        let accent = tokens.accent;
        let deeper = tokens.background_deeper;
        let ramp = ramp.unwrap_or_else(|| {
            vec![
                mix(accent, WHITE, 0.6),
                mix(accent, WHITE, 0.3),
                accent,
                mix(accent, deeper, 0.4),
                mix(accent, deeper, 0.7),
            ]
        });
        Self::new(
            [
                (ArtworkRole::Background, tokens.background),
                (ArtworkRole::BackgroundDeeper, deeper),
                (ArtworkRole::Foreground, tokens.foreground),
                (ArtworkRole::ForegroundBright, tokens.foreground_bright),
                (ArtworkRole::Accent, accent),
                (ArtworkRole::Dim, tokens.dim),
                (ArtworkRole::Red, tokens.red),
                (ArtworkRole::Orange, tokens.orange),
                (ArtworkRole::Yellow, tokens.yellow),
                (ArtworkRole::Cyan, tokens.cyan),
                (ArtworkRole::Hot, mix(accent, tokens.foreground_bright, 0.5)),
            ],
            ramp,
        )
    }

    /// The colour of one role, if present.
    #[must_use]
    pub fn color(&self, role: ArtworkRole) -> Option<Color> {
        self.role(role)
    }

    /// The gradient ramp in order; malformed entries are `None`.
    #[must_use]
    pub fn ramp_colors(&self) -> &[Option<Color>] {
        &self.ramp
    }

    /// Returns whether the palette supplies no usable source roles.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.roles.iter().all(Option::is_none) && self.ramp.iter().all(Option::is_none)
    }

    /// Stable semantic identity used by bounded render caches.
    #[must_use]
    pub fn digest(&self) -> Digest {
        let mut bytes = Vec::with_capacity(self.roles.len() * 4 + self.ramp.len() * 4 + 8);
        bytes.extend_from_slice(
            &u64::try_from(self.ramp.len())
                .unwrap_or(u64::MAX)
                .to_le_bytes(),
        );
        for color in self.roles.iter().chain(&self.ramp) {
            if let Some(color) = color {
                bytes.extend_from_slice(&[1, color.red, color.green, color.blue]);
            } else {
                bytes.push(0);
            }
        }
        Digest::of(&bytes)
    }

    pub(crate) fn role(&self, role: ArtworkRole) -> Option<Color> {
        self.roles.get(role_index(role)).copied().flatten()
    }

    pub(crate) fn ramp(&self) -> &[Option<Color>] {
        &self.ramp
    }
}

const fn role_index(role: ArtworkRole) -> usize {
    match role {
        ArtworkRole::Background => 0,
        ArtworkRole::BackgroundDeeper => 1,
        ArtworkRole::Foreground => 2,
        ArtworkRole::ForegroundBright => 3,
        ArtworkRole::Accent => 4,
        ArtworkRole::Dim => 5,
        ArtworkRole::Red => 6,
        ArtworkRole::Orange => 7,
        ArtworkRole::Yellow => 8,
        ArtworkRole::Cyan => 9,
        ArtworkRole::Hot => 10,
    }
}

/// Full-intensity white: the fixed end point of the derived ramp's lighter
/// steps, a formula constant rather than a theme colour.
const BLACK: Color = Color::from_channels(u8::MIN, u8::MIN, u8::MIN);
const WHITE: Color = Color::from_channels(u8::MAX, u8::MAX, u8::MAX);
pub(crate) const FACE_TEXT_CONTRAST: f64 = 4.5;

/// Number of bisection steps used to find a contrasting tone.
const TONE_STEPS: usize = 12;

/// Hue-preserving toning for deck faces: `color` is unchanged
/// when it reaches `target` against every ground; otherwise moved by the
/// smallest amount that reaches it towards white with its saturation
/// dropped, or, when black contrasts more with the grounds, towards black
/// with its saturation kept. When neither end reaches the target the
/// result is that end.
fn tone(color: Color, grounds: &[Color], target: f64) -> Color {
    let meets = |candidate: Color| minimum_contrast(candidate, grounds) >= target;
    if meets(color) {
        return color;
    }
    let (hue, saturation, value) = hsv(color);
    let lighten = minimum_contrast(WHITE, grounds) >= minimum_contrast(BLACK, grounds);
    let toned = |amount: f64| {
        if lighten {
            hsv_color(
                hue,
                saturation * (1.0 - amount),
                value + (1.0 - value) * amount,
            )
        } else {
            hsv_color(hue, saturation, value * (1.0 - amount))
        }
    };
    let (mut low, mut high) = (0.0_f64, 1.0_f64);
    for _ in 0..TONE_STEPS {
        let middle = low.midpoint(high);
        if meets(toned(middle)) {
            high = middle;
        } else {
            low = middle;
        }
    }
    toned(high)
}

/// `color`'s hue, saturation and value (0 to 1 each).
fn hsv(color: Color) -> (f64, f64, f64) {
    let [red, green, blue] =
        [color.red, color.green, color.blue].map(|channel| f64::from(channel) / 255.0);
    let maximum = red.max(green).max(blue);
    let delta = maximum - red.min(green).min(blue);
    let hue = if delta <= f64::EPSILON {
        0.0
    } else if red >= green && red >= blue {
        ((green - blue) / delta).rem_euclid(6.0) / 6.0
    } else if green >= blue {
        (2.0 + (blue - red) / delta) / 6.0
    } else {
        (4.0 + (red - green) / delta) / 6.0
    };
    let saturation = if maximum <= f64::EPSILON {
        0.0
    } else {
        delta / maximum
    };
    (hue, saturation, maximum)
}

/// The colour of hue, saturation and value (0 to 1 each), rounded to bytes.
fn hsv_color(hue: f64, saturation: f64, value: f64) -> Color {
    let sector = (hue.rem_euclid(1.0) * 6.0).floor();
    let fraction = hue.rem_euclid(1.0) * 6.0 - sector;
    let low = value * (1.0 - saturation);
    let descending = value * (1.0 - saturation * fraction);
    let ascending = value * (1.0 - saturation * (1.0 - fraction));
    let (red, green, blue) = if sector < 1.0 {
        (value, ascending, low)
    } else if sector < 2.0 {
        (descending, value, low)
    } else if sector < 3.0 {
        (low, value, ascending)
    } else if sector < 4.0 {
        (low, descending, value)
    } else if sector < 5.0 {
        (ascending, low, value)
    } else {
        (value, low, descending)
    };
    let channel = |unit: f64| byte((unit * 255.0).round_ties_even());
    Color::from_channels(channel(red), channel(green), channel(blue))
}

/// `color`'s hue and saturation at HSV value `value`.
fn with_value(color: Color, value: f64) -> Color {
    let (hue, saturation, _) = hsv(color);
    hsv_color(hue, saturation, value)
}

fn more_contrasting_for(backgrounds: &[Color], first: Color, second: Color) -> Color {
    if minimum_contrast(first, backgrounds) >= minimum_contrast(second, backgrounds) {
        first
    } else {
        second
    }
}

/// The lowest WCAG contrast ratio of `candidate` against every face colour
/// (infinite for none).
#[must_use]
pub fn minimum_contrast(candidate: Color, backgrounds: &[Color]) -> f64 {
    backgrounds
        .iter()
        .map(|background| contrast_ratio(candidate, *background))
        .reduce(f64::min)
        .unwrap_or(f64::INFINITY)
}

fn contrast_ratio(first: Color, second: Color) -> f64 {
    let first = relative_luminance(first);
    let second = relative_luminance(second);
    (first.max(second) + 0.05) / (first.min(second) + 0.05)
}

/// Per channel `round(a + (b - a) × amount)`, half to even, clamped to a
/// byte.
pub(crate) fn mix(first: Color, second: Color, amount: f64) -> Color {
    let channel = |left: u8, right: u8| {
        let left = f64::from(left);
        let value = (left + (f64::from(right) - left) * amount).round_ties_even();
        byte(value)
    };
    Color::from_channels(
        channel(first.red, second.red),
        channel(first.green, second.green),
        channel(first.blue, second.blue),
    )
}

/// The Infobar's original dim foreground: 62 % foreground composited over
/// the deep ground, with Rust's half-away-from-zero rounding.
fn dim_foreground(foreground: Color, background_deep: Color) -> Color {
    let channel = |front: u8, back: u8| {
        let value = f64::from(back) + (f64::from(front) - f64::from(back)) * 0.62;
        byte(value.round())
    };
    Color::from_channels(
        channel(foreground.red, background_deep.red),
        channel(foreground.green, background_deep.green),
        channel(foreground.blue, background_deep.blue),
    )
}

/// Clamps an already-rounded channel value into a byte (`NaN` becomes 0).
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is clamped to 0..=255 first, so the cast is exact"
)]
pub(crate) fn byte(value: f64) -> u8 {
    value.clamp(0.0, f64::from(u8::MAX)) as u8
}

/// WCAG relative luminance of an sRGB colour.
#[must_use]
pub fn relative_luminance(value: Color) -> f64 {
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

fn parse_color(value: &str) -> Option<Color> {
    let value = value.trim().strip_prefix('#').unwrap_or(value.trim());
    let bytes = value.as_bytes();
    if bytes.len() != 6 {
        return None;
    }
    Some(Color::from_channels(
        pair(*bytes.first()?, *bytes.get(1)?)?,
        pair(*bytes.get(2)?, *bytes.get(3)?)?,
        pair(*bytes.get(4)?, *bytes.get(5)?)?,
    ))
}

fn pair(high: u8, low: u8) -> Option<u8> {
    Some(digit(high)? * 16 + digit(low)?)
}

fn digit(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
#[path = "palette_tests.rs"]
mod tests;
