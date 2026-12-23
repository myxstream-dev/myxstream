//! Wall sampling and luminance-based ink selection.

use std::sync::LazyLock;

use myxstream_artwork::{KeyPalette, Raster, Rgba, minimum_contrast};
use myxstream_core::skin::Color;

use super::{GLYPH_TARGET, InkBox, Rect, Transform, Wall, blend_pixel};

/// At [`GLYPH_TARGET`]: `first` when it reaches the target, else the better
/// member of the skin's ink pair when that does; `None` when neither does.
pub(super) fn glyph_ink(
    palette: &KeyPalette,
    first: Option<Color>,
    endpoints: [Color; 2],
) -> Option<Color> {
    let pair = palette.ink_pair();
    let [light, dark] = pair;
    let better = if minimum_contrast(light, &endpoints) >= minimum_contrast(dark, &endpoints) {
        light
    } else {
        dark
    };
    first
        .into_iter()
        .chain([better])
        .find(|ink| minimum_contrast(*ink, &endpoints) >= GLYPH_TARGET)
}

pub(super) fn mix_colour(first: Color, second: Color, amount: f64) -> Color {
    let channel = |left: u8, right: u8| {
        let left = f64::from(left);
        (left + (f64::from(right) - left) * amount)
            .round_ties_even()
            .clamp(0.0, 255.0) as u8
    };
    Color::from_channels(
        channel(first.red, second.red),
        channel(first.green, second.green),
        channel(first.blue, second.blue),
    )
}

/// The 10th and 90th luminance-percentile pixels beneath `rect`: the wall,
/// with the face's panel and then `drawn` (in the current frame) composited
/// over it. `None` when the rect misses the wall, or when `drawn` covers
/// every pixel opaquely.
pub(super) fn sample(wall: &Wall<'_>, rect: Rect, drawn: Option<&Raster>) -> Option<[Color; 2]> {
    let width = i64::from(wall.crop.width());
    let height = i64::from(wall.crop.height());
    let columns = rect.left.max(0)..rect.right.min(width);
    let rows = rect.top.max(0)..rect.bottom.min(height);
    if columns.is_empty() || rows.is_empty() {
        return None;
    }
    let size = usize::try_from((columns.end - columns.start) * (rows.end - rows.start)).ok()?;
    let mut pixels = Vec::with_capacity(size);
    let mut uncovered = false;
    let over = |colour: Color, layer: Rgba| {
        let mut blended = [colour.red, colour.green, colour.blue, u8::MAX];
        blend_pixel(
            &mut blended,
            [layer.red, layer.green, layer.blue, layer.alpha],
        );
        Color::from_channels(blended[0], blended[1], blended[2])
    };
    for y in rows {
        for x in columns.start..columns.end {
            let pixel = wall
                .crop
                .pixel(u32::try_from(x).ok()?, u32::try_from(y).ok()?)?;
            let mut colour = Color::from_channels(pixel.red, pixel.green, pixel.blue);
            let in_face = |layer: &Raster| {
                let t = wall.transform;
                let face_x = ((x as f64 + 0.5 - t.x0) / t.scale).floor();
                let face_y = ((y as f64 + 0.5 - t.y0) / t.scale).floor();
                (face_x >= 0.0 && face_y >= 0.0)
                    .then(|| layer.pixel(face_x as u32, face_y as u32))
                    .flatten()
            };
            if let Some(panel) = wall.panel.as_ref().and_then(in_face) {
                colour = over(colour, panel);
            }
            let above = drawn.and_then(in_face);
            match above {
                Some(above) => {
                    uncovered |= above.alpha < u8::MAX;
                    colour = over(colour, above);
                }
                None => uncovered = true,
            }
            pixels.push((luminance(colour), colour));
        }
    }
    if !uncovered {
        return None;
    }
    sample_endpoints(&mut pixels)
}

/// The colours text over `area` of an opaque `canvas` is resolved against
/// the pixels at the 10th and 90th percentile of
/// relative luminance under the box grown by `growth` px, as a strip wall is
/// sampled. `None` when the box lies off the canvas.
pub(crate) fn canvas_endpoints(canvas: &Raster, area: InkBox, growth: i64) -> Option<[Color; 2]> {
    let rect = Transform::IDENTITY.rect(area).grown(growth);
    let mut pixels = Vec::new();
    for y in rect.top.max(0)..rect.bottom.min(i64::from(canvas.height())) {
        for x in rect.left.max(0)..rect.right.min(i64::from(canvas.width())) {
            let pixel = canvas.pixel(u32::try_from(x).ok()?, u32::try_from(y).ok()?)?;
            let colour = Color::from_channels(pixel.red, pixel.green, pixel.blue);
            pixels.push((luminance(colour), colour));
        }
    }
    sample_endpoints(&mut pixels)
}

fn sample_endpoints(pixels: &mut [(f64, Color)]) -> Option<[Color; 2]> {
    let last = pixels.len().checked_sub(1)?;
    let mut at = |fraction: f64| {
        let rank = ((last as f64 * fraction).round() as usize).min(last);
        let (_, pixel, _) =
            pixels.select_nth_unstable_by(rank, |left, right| left.0.total_cmp(&right.0));
        pixel.1
    };
    Some([at(0.1), at(0.9)])
}

/// WCAG relative luminance (`myxstream_artwork::relative_luminance`) from
/// a table of the 256 linearised channel values, as sampling reads
/// thousands of pixels per box.
pub(super) fn luminance(colour: Color) -> f64 {
    static LINEAR: LazyLock<[f64; 256]> = LazyLock::new(|| {
        std::array::from_fn(|value| {
            let channel = value as f64 / 255.0;
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        })
    });
    let linear = |channel: u8| LINEAR.get(usize::from(channel)).copied().unwrap_or(0.0);
    0.2126 * linear(colour.red) + 0.7152 * linear(colour.green) + 0.0722 * linear(colour.blue)
}

/// `colour` at `alpha` over the opaque `beneath`.
pub(super) fn over(colour: Color, alpha: u8, beneath: Color) -> Color {
    let mut pixel = [beneath.red, beneath.green, beneath.blue, u8::MAX];
    blend_pixel(&mut pixel, [colour.red, colour.green, colour.blue, alpha]);
    Color::from_channels(pixel[0], pixel[1], pixel[2])
}
