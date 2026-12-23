//! Contrast-derived colour toning shared by the skin's style functions
//! (the meter toning, the deck frame, effect pigment, hairline
//! and muted meter). Every function is pure colour
//! arithmetic on the theme roles it is given; the targets are the caller's.

use iced::Color;

use super::channel_icon::{contrast_ratio, luminance};

/// The bisection steps every search takes.
const STEPS: usize = 12;

pub(crate) fn hsv(color: Color) -> (f32, f32, f32) {
    let maximum = color.r.max(color.g).max(color.b);
    let minimum = color.r.min(color.g).min(color.b);
    let delta = maximum - minimum;
    let mut hue = if delta <= f32::EPSILON {
        0.0
    } else if color.r >= color.g && color.r >= color.b {
        (color.g - color.b) / delta
    } else if color.g >= color.b {
        2.0 + (color.b - color.r) / delta
    } else {
        4.0 + (color.r - color.g) / delta
    } / 6.0;
    if hue < 0.0 {
        hue += 1.0;
    }
    let saturation = if maximum <= f32::EPSILON {
        0.0
    } else {
        delta / maximum
    };
    (hue, saturation, maximum)
}

fn hsv_color(hue: f32, saturation: f32, value: f32, alpha: f32) -> Color {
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
    Color::from([red, green, blue, alpha])
}

/// `a` moved `amount` of the way to `b`, alpha included.
pub(crate) fn mix(a: Color, b: Color, amount: f32) -> Color {
    Color::from([
        a.r + (b.r - a.r) * amount,
        a.g + (b.g - a.g) * amount,
        a.b + (b.b - a.b) * amount,
        a.a + (b.a - a.a) * amount,
    ])
}

/// `ink` at `alpha` composited over the opaque `ground`.
pub(crate) fn over(ink: Color, alpha: f32, ground: Color) -> Color {
    Color {
        a: ground.a,
        ..mix(ground, Color { a: ground.a, ..ink }, alpha)
    }
}

/// The smallest `amount` in `0..=1` for which `meets(amount)` holds, by
/// bisection, assuming `meets` turns true once and stays true; 1 when it
/// never holds.
fn least(meets: impl Fn(f32) -> bool) -> f32 {
    let (mut low, mut high) = (0.0_f32, 1.0_f32);
    for _ in 0..STEPS {
        let middle = low.midpoint(high);
        if meets(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    high
}

/// Hue-preserving toning: `color` unchanged when it already
/// reaches `target` against `ground`; otherwise moved, by the smallest
/// amount that reaches it, towards white with its saturation dropped
/// (`lighten`) or towards black with its saturation kept. When the chosen
/// direction cannot reach the target the other extreme is used if it
/// contrasts more.
pub(crate) fn contrast_correct(color: Color, ground: Color, target: f64, lighten: bool) -> Color {
    if contrast_ratio(color, ground) >= target {
        return color;
    }
    let (hue, saturation, value) = hsv(color);
    let toned = |target_saturation: f32, target_value: f32, amount: f32| {
        hsv_color(
            hue,
            saturation + (target_saturation - saturation) * amount,
            value + (target_value - value) * amount,
            color.a,
        )
    };
    let (mut target_saturation, mut target_value) = if lighten {
        (0.0, 1.0)
    } else {
        (saturation, 0.0)
    };
    if contrast_ratio(toned(target_saturation, target_value, 1.0), ground) < target {
        let dark = hsv_color(hue, saturation, 0.0, color.a);
        let light = hsv_color(hue, 0.0, 1.0, color.a);
        if contrast_ratio(dark, ground) >= contrast_ratio(light, ground) {
            target_saturation = saturation;
            target_value = 0.0;
        } else {
            target_saturation = 0.0;
            target_value = 1.0;
        }
    }
    let amount = least(|amount| {
        contrast_ratio(toned(target_saturation, target_value, amount), ground) >= target
    });
    toned(target_saturation, target_value, amount)
}

/// Whether a dark ground calls for lightening: `foreground` is at least as
/// light as `ground`.
pub(crate) fn lightens_on(foreground: Color, ground: Color) -> bool {
    luminance(foreground) >= luminance(ground)
}

/// `color` unchanged when `meets` already holds for it; otherwise its RGB
/// mixed towards `toward` by the smallest amount for which it holds, its
/// alpha kept.
pub(crate) fn tone_towards(color: Color, toward: Color, meets: impl Fn(Color) -> bool) -> Color {
    if meets(color) {
        return color;
    }
    let toned = |amount| Color {
        a: color.a,
        ..mix(color, toward, amount)
    };
    toned(least(|amount| meets(toned(amount))))
}

/// The smallest alpha in `floor..=1` at which `ink` composited over every
/// one of `grounds` reaches `target` against that ground; `floor` itself
/// when it already does.
pub(crate) fn least_alpha(ink: Color, floor: f32, target: f64, grounds: &[Color]) -> f32 {
    let meets = |alpha: f32| {
        grounds
            .iter()
            .all(|&ground| contrast_ratio(over(ink, alpha, ground), ground) >= target)
    };
    if meets(floor) {
        return floor;
    }
    floor + (1.0 - floor) * least(|amount| meets(floor + (1.0 - floor) * amount))
}

/// `ink` at `alpha` composited over the opaque `ground` in linear light,
/// as a renderer blending into an sRGB target does (wgpu); [`over`] mixes
/// the encoded values, as tiny-skia does.
pub(crate) fn over_linear(ink: Color, alpha: f32, ground: Color) -> Color {
    let decode = |channel: f32| {
        if channel <= 0.040_45 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };
    let encode = |channel: f32| {
        if channel <= 0.003_130_8 {
            channel * 12.92
        } else {
            1.055 * channel.powf(1.0 / 2.4) - 0.055
        }
    };
    let blend =
        |ink: f32, ground: f32| encode(decode(ground) + (decode(ink) - decode(ground)) * alpha);
    Color::from([
        blend(ink.r, ground.r),
        blend(ink.g, ground.g),
        blend(ink.b, ground.b),
        ground.a,
    ])
}

/// The smallest alpha in `floor..=1` at which `ink` composited over
/// `ground` reaches `target` against it whether the renderer blends in
/// sRGB ([`over`]) or in linear light ([`over_linear`]); `floor` itself when
/// it already does.
pub(crate) fn least_alpha_either_blend(ink: Color, floor: f32, target: f64, ground: Color) -> f32 {
    let meets = |alpha: f32| {
        contrast_ratio(over(ink, alpha, ground), ground) >= target
            && contrast_ratio(over_linear(ink, alpha, ground), ground) >= target
    };
    if meets(floor) {
        return floor;
    }
    floor + (1.0 - floor) * least(|amount| meets(floor + (1.0 - floor) * amount))
}

#[cfg(test)]
mod tests;
