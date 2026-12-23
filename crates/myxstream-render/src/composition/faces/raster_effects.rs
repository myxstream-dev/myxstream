//! Clock raster cropping, segment paths, erosion, and placement.

use super::{
    ClockWeight, Color, Raster, RenderError, Renderer, VecDeque, clock_stroke, composite, dot_grid,
    fill_disc, fill_rect, pixel_offset, resize_transparent, rgba, stroke_line, sweep_square,
    tabular_clock_text_tile, working_stroke,
};

pub(super) fn crop_raster(
    layer: &Raster,
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
) -> Result<Raster, RenderError> {
    let left = left.min(layer.width().saturating_sub(1));
    let top = top.min(layer.height().saturating_sub(1));
    let right = right.min(layer.width()).max(left.saturating_add(1));
    let bottom = bottom.min(layer.height()).max(top.saturating_add(1));
    let width = right.saturating_sub(left);
    let height = bottom.saturating_sub(top);
    let mut bytes = Vec::with_capacity(
        usize::try_from(u64::from(width) * u64::from(height) * 4)
            .map_err(|_| RenderError::ImageTooLarge)?,
    );
    for y in top..bottom {
        for x in left..right {
            let offset = pixel_offset(layer.width(), x, y)?;
            bytes.extend_from_slice(
                layer
                    .as_rgba8()
                    .get(offset..offset + 4)
                    .ok_or(RenderError::ImageTooLarge)?,
            );
        }
    }
    Ok(Raster::from_rgba8(width, height, bytes)?)
}

pub(super) fn draw_segment_colon(
    image: &mut Raster,
    design: &str,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    color: Color,
) -> Result<(), RenderError> {
    if design == "dots" {
        let grid = dot_grid(height);
        let top = y + height.saturating_sub(grid.height) / 2;
        for row in [2_u32, 4] {
            fill_rect(
                image,
                x,
                top + row * grid.pitch,
                grid.cell_width,
                grid.cell_height,
                rgba(color),
            )?;
        }
        return Ok(());
    }
    let radius = f64::from(width.max(2)) / 2.0;
    for fraction in [0.3, 0.7] {
        let cy = f64::from(y) + f64::from(height) * fraction;
        fill_disc(image, (f64::from(x) + radius, cy), radius, rgba(color))?;
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "one procedural digit needs bounds and lit/ghost colours"
)]
pub(super) fn draw_segment_digit(
    image: &mut Raster,
    design: &str,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    digit: Option<char>,
    lit: Color,
    ghost: Color,
    device_paths: bool,
) -> Result<(), RenderError> {
    const SEGMENTS: [(&str, &str); 10] = [
        ("0", "abcdef"),
        ("1", "bc"),
        ("2", "abged"),
        ("3", "abgcd"),
        ("4", "fgbc"),
        ("5", "afgcd"),
        ("6", "afgedc"),
        ("7", "abc"),
        ("8", "abcdefg"),
        ("9", "abcdfg"),
    ];
    const DOTS: [[&str; 7]; 10] = [
        [
            ".###.", "#...#", "#...#", "#...#", "#...#", "#...#", ".###.",
        ],
        [
            "..#..", ".##..", "..#..", "..#..", "..#..", "..#..", ".###.",
        ],
        [
            ".###.", "#...#", "....#", "...#.", "..#..", ".#...", "#####",
        ],
        [
            "####.", "....#", "....#", ".###.", "....#", "....#", "####.",
        ],
        [
            "...#.", "..##.", ".#.#.", "#..#.", "#####", "...#.", "...#.",
        ],
        [
            "#####", "#....", "####.", "....#", "....#", "#...#", ".###.",
        ],
        [
            ".###.", "#....", "#....", "####.", "#...#", "#...#", ".###.",
        ],
        [
            "#####", "....#", "...#.", "..#..", ".#...", ".#...", ".#...",
        ],
        [
            ".###.", "#...#", "#...#", ".###.", "#...#", "#...#", ".###.",
        ],
        [
            ".###.", "#...#", "#...#", ".####", "....#", "....#", ".###.",
        ],
    ];
    if design == "dots" {
        let rows = digit
            .and_then(|value| value.to_digit(10))
            .and_then(|value| DOTS.get(value as usize));
        let grid = dot_grid(height);
        let left = x + width.saturating_sub(grid.width) / 2;
        let top = y + height.saturating_sub(grid.height) / 2;
        for row in 0..7 {
            for column in 0..5 {
                let on = rows.is_some_and(|rows| {
                    rows.get(row)
                        .and_then(|line| line.as_bytes().get(column))
                        .copied()
                        == Some(b'#')
                });
                fill_rect(
                    image,
                    left + u32::try_from(column).unwrap_or(0) * grid.pitch,
                    top + u32::try_from(row).unwrap_or(0) * grid.pitch,
                    grid.cell_width,
                    grid.cell_height,
                    rgba(if on { lit } else { ghost }),
                )?;
            }
        }
        return Ok(());
    }
    let active = digit
        .and_then(|value| value.to_digit(10))
        .and_then(|value| SEGMENTS.get(value as usize))
        .map_or("", |(_, segments)| *segments);
    let thickness = (height * 15 / 100).max(1);
    let half = thickness / 2;
    let left = x + half;
    let right = x + width.saturating_sub(half + 1);
    let top = y + half;
    let middle = y + height / 2;
    let bottom = y + height.saturating_sub(half + 1);
    let segments = [
        ('a', x, top, x + width.saturating_sub(1), top),
        ('g', left, middle, right, middle),
        ('d', left, bottom, right, bottom),
        ('f', left, top, left, middle),
        ('b', right, top, right, middle),
        ('e', left, middle, left, bottom),
        ('c', right, middle, right, bottom),
    ];
    // Ghosts go down first. Lit segments then own their junctions, so an
    // unlit left stem cannot erase the 7's top bar at its corner.
    for lit_pass in [false, true] {
        for (name, x0, y0, x1, y1) in segments {
            if active.contains(name) != lit_pass {
                continue;
            }
            let color = if lit_pass { lit } else { ghost };
            if device_paths {
                stroke_line(
                    image,
                    (f64::from(x0), f64::from(y0)),
                    (f64::from(x1), f64::from(y1)),
                    clock_stroke(f64::from(thickness)),
                    rgba(color),
                )?;
            } else {
                sweep_square(
                    image,
                    &[
                        (f64::from(x0), f64::from(y0)),
                        (f64::from(x1), f64::from(y1)),
                    ],
                    working_stroke(f64::from(thickness)),
                    rgba(color),
                )?;
            }
            for end in [(x0, y0), (x1, y1)] {
                fill_disc(
                    image,
                    (f64::from(end.0), f64::from(end.1)),
                    f64::from(thickness) / 2.0,
                    rgba(color),
                )?;
            }
        }
    }
    Ok(())
}

pub(super) fn mix(foreground: Color, background: Color, alpha: f64) -> Color {
    let channel = |front: u8, back: u8| {
        (f64::from(back) + (f64::from(front) - f64::from(back)) * alpha)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color::from_channels(
        channel(foreground.red, background.red),
        channel(foreground.green, background.green),
        channel(foreground.blue, background.blue),
    )
}

/// `colour` with each channel scaled down by `amount` (0 to 1), as the
/// face drawings' `darken`.
pub(super) fn darken(colour: Color, amount: f64) -> Color {
    let keep = 1.0 - amount.clamp(0.0, 1.0);
    let channel = |value: u8| (f64::from(value) * keep).round().clamp(0.0, 255.0) as u8;
    Color::from_channels(
        channel(colour.red),
        channel(colour.green),
        channel(colour.blue),
    )
}

pub(super) fn thin_eroded(
    mut layer: Raster,
    weight: ClockWeight,
    em: f32,
) -> Result<Raster, RenderError> {
    if matches!(weight, ClockWeight::Thin) {
        erode_alpha(&mut layer, (em * 0.022).round().max(1.0) as u32)?;
    }
    Ok(layer)
}

pub(super) fn erode_alpha(raster: &mut Raster, radius: u32) -> Result<(), RenderError> {
    if radius == 0 {
        return Ok(());
    }
    let mut bytes = raster.as_rgba8().to_vec();
    let alpha = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| pixel[3])
        .collect::<Vec<_>>();
    let eroded = morph_mask(&alpha, raster.width(), raster.height(), radius, false)?;
    for (pixel, alpha) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(eroded) {
        pixel[3] = alpha;
    }
    *raster = Raster::from_rgba8(raster.width(), raster.height(), bytes)?;
    Ok(())
}

/// Thin digits for a device-pixel face: drawn and eroded at four times the
/// cap height, then reduced on premultiplied pixels, so the strokes thin
/// without losing a stem or crossbar at small sizes.
pub(super) fn thin_device_tile(
    renderer: &Renderer,
    text: &str,
    height: u32,
    color: Color,
) -> Result<Raster, RenderError> {
    let large = tabular_clock_text_tile(
        renderer,
        text,
        f64::from(height) * 4.0,
        color,
        ClockWeight::Thin,
    )?;
    let width = large.width().saturating_add(2) / 4;
    let tall = large.height().saturating_add(2) / 4;
    resize_transparent(&large, width.max(1), tall.max(1))
}

pub(super) fn morph_mask(
    source: &[u8],
    width: u32,
    height: u32,
    radius: u32,
    maximum: bool,
) -> Result<Vec<u8>, RenderError> {
    if radius == 0 {
        return Ok(source.to_vec());
    }
    let width = usize::try_from(width).map_err(|_| RenderError::ImageTooLarge)?;
    let height = usize::try_from(height).map_err(|_| RenderError::ImageTooLarge)?;
    let radius = usize::try_from(radius).map_err(|_| RenderError::ImageTooLarge)?;
    let length = width
        .checked_mul(height)
        .ok_or(RenderError::ImageTooLarge)?;
    if source.len() != length {
        return Err(RenderError::ImageTooLarge);
    }
    let mut horizontal = vec![0; length];
    for y in 0..height {
        let start = y.checked_mul(width).ok_or(RenderError::ImageTooLarge)?;
        let end = start.checked_add(width).ok_or(RenderError::ImageTooLarge)?;
        let line = sliding_extrema(
            source.get(start..end).ok_or(RenderError::ImageTooLarge)?,
            radius,
            maximum,
        );
        horizontal
            .get_mut(start..end)
            .ok_or(RenderError::ImageTooLarge)?
            .copy_from_slice(&line);
    }
    let mut output = vec![0; length];
    let mut column = vec![0; height];
    for x in 0..width {
        for (y, value) in column.iter_mut().enumerate() {
            *value = *horizontal
                .get(y.saturating_mul(width).saturating_add(x))
                .ok_or(RenderError::ImageTooLarge)?;
        }
        let line = sliding_extrema(&column, radius, maximum);
        for (y, value) in line.into_iter().enumerate() {
            *output
                .get_mut(y.saturating_mul(width).saturating_add(x))
                .ok_or(RenderError::ImageTooLarge)? = value;
        }
    }
    Ok(output)
}

pub(super) fn sliding_extrema(source: &[u8], radius: usize, maximum: bool) -> Vec<u8> {
    let window = radius.saturating_mul(2).saturating_add(1);
    let padded = source.len().saturating_add(radius.saturating_mul(2));
    let mut queue = VecDeque::<(usize, u8)>::with_capacity(window);
    let mut output = Vec::with_capacity(source.len());
    for index in 0..padded {
        let value = if index < radius || index >= radius.saturating_add(source.len()) {
            0
        } else {
            source.get(index - radius).copied().unwrap_or(0)
        };
        while queue.back().is_some_and(|(_, previous)| {
            if maximum {
                *previous <= value
            } else {
                *previous >= value
            }
        }) {
            queue.pop_back();
        }
        queue.push_back((index, value));
        if index.saturating_add(1) >= window {
            let start = index.saturating_add(1).saturating_sub(window);
            while queue.front().is_some_and(|(at, _)| *at < start) {
                queue.pop_front();
            }
            if let Some((_, value)) = queue.front() {
                output.push(*value);
            }
        }
    }
    output
}

pub(super) fn ink_bounds(raster: &Raster) -> Option<(u32, u32, u32, u32)> {
    let mut bounds: Option<(u32, u32, u32, u32)> = None;
    for y in 0..raster.height() {
        for x in 0..raster.width() {
            if raster.pixel(x, y).is_some_and(|pixel| pixel.alpha != 0) {
                bounds = Some(bounds.map_or((x, y, x, y), |(left, top, right, bottom)| {
                    (left.min(x), top.min(y), right.max(x), bottom.max(y))
                }));
            }
        }
    }
    bounds
}

pub(super) fn place_ink_centred(
    canvas: &mut Raster,
    layer: &Raster,
    centre_x: u32,
    centre_y: u32,
) -> Result<(), RenderError> {
    let Some((left, top, right, bottom)) = ink_bounds(layer) else {
        return Ok(());
    };
    let width = right.saturating_sub(left).saturating_add(1);
    let height = bottom.saturating_sub(top).saturating_add(1);
    composite(
        canvas,
        layer,
        i64::from(centre_x) - i64::from(width / 2) - i64::from(left),
        i64::from(centre_y) - i64::from(height / 2) - i64::from(top),
    )
}
