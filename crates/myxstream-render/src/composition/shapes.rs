//! Face shapes.
//!
//! Every face shape (plates, tracks, arcs, rings, bars, ticks, slashes,
//! arrows, discs) is a `tiny-skia` path filled with analytic anti-aliased
//! coverage at device pixels. Each shape is rasterised to an 8-bit coverage
//! mask the size of its bounds and blended onto the face in its colour, so
//! the colour and its alpha are kept exactly and only the edge coverage is
//! new. Nothing is supersampled or resampled.
//!
//! Straight edges sit on the pixel grid: rectangles take integer edges, and
//! a horizontal or vertical stroke is a rectangle whose edges round to the
//! grid, so a stroke of even width is centred on an integer coordinate and
//! one of odd width on a half-pixel. Arcs, circles, discs, diagonals and
//! polygons are drawn where they fall. Arcs end in butt caps; every other
//! open stroke has round ends and round corners, so its ink at an end never
//! reaches further than half its width from the end point. The Infobar face
//! still sweeps the old square brush ([`sweep_square`]).

use myxstream_artwork::{Raster, Rgba};
use myxstream_core::skin::Color;
use tiny_skia::{FillRule, LineCap, LineJoin, Mask, Path, PathBuilder, Stroke, Transform};

use super::{RenderError, blend_pixel, overlay_mask_at, pixel_offset};

/// A point in device pixels: x to the right, y down.
pub(crate) type Point = (f64, f64);

/// Below this difference two coordinates of a stroke's end points are the
/// same, so the stroke is horizontal or vertical (a radial tick at a
/// quarter hour lands within rounding error of its axis).
const AXIS_TOLERANCE: f64 = 1e-6;

/// Bezier handle length of a quarter circle, as a fraction of its radius.
const QUARTER_HANDLE: f32 = 0.552_284_8;

/// Fills an integer rectangle. Its edges are whole pixels, so every pixel
/// is fully covered and takes `colour` blended at the colour's alpha.
pub(super) fn fill_rect(
    raster: &mut Raster,
    left: u32,
    top: u32,
    width: u32,
    height: u32,
    colour: Rgba,
) -> Result<(), RenderError> {
    let (raster_width, raster_height) = (raster.width(), raster.height());
    let bytes = raster.as_rgba8_mut();
    for y in top..top.saturating_add(height).min(raster_height) {
        for x in left..left.saturating_add(width).min(raster_width) {
            let offset = pixel_offset(raster_width, x, y)?;
            let pixel = bytes
                .get_mut(offset..offset + 4)
                .ok_or(RenderError::ImageTooLarge)?;
            blend_pixel(pixel, [colour.red, colour.green, colour.blue, colour.alpha]);
        }
    }
    Ok(())
}

/// Fills a rectangle with integer edges and corners of `radius` px (at
/// most half the shorter side), anti-aliased at the corners only.
pub(super) fn fill_rounded_rect(
    raster: &mut Raster,
    left: u32,
    top: u32,
    width: u32,
    height: u32,
    radius: f64,
    colour: Rgba,
) -> Result<(), RenderError> {
    let radius = radius
        .min(f64::from(width) / 2.0)
        .min(f64::from(height) / 2.0);
    if radius.is_nan() || radius <= 0.0 {
        return fill_rect(raster, left, top, width, height, colour);
    }
    let (west, north) = (left as f32, top as f32);
    let (east, south) = (west + width as f32, north + height as f32);
    let corner = radius as f32;
    let handle = QUARTER_HANDLE * corner;
    let mut builder = PathBuilder::new();
    builder.move_to(west + corner, north);
    builder.line_to(east - corner, north);
    builder.cubic_to(
        east - corner + handle,
        north,
        east,
        north + corner - handle,
        east,
        north + corner,
    );
    builder.line_to(east, south - corner);
    builder.cubic_to(
        east,
        south - corner + handle,
        east - corner + handle,
        south,
        east - corner,
        south,
    );
    builder.line_to(west + corner, south);
    builder.cubic_to(
        west + corner - handle,
        south,
        west,
        south - corner + handle,
        west,
        south - corner,
    );
    builder.line_to(west, north + corner);
    builder.cubic_to(
        west,
        north + corner - handle,
        west + corner - handle,
        north,
        west + corner,
        north,
    );
    builder.close();
    match builder.finish() {
        Some(path) => fill_path(raster, path, colour),
        None => Ok(()),
    }
}

/// Fills a rectangle with integer edges whose ends are semicircles: a
/// rounded rectangle whose radius is half its shorter side.
pub(crate) fn fill_pill(
    raster: &mut Raster,
    left: u32,
    top: u32,
    width: u32,
    height: u32,
    colour: Rgba,
) -> Result<(), RenderError> {
    fill_rounded_rect(
        raster,
        left,
        top,
        width,
        height,
        f64::from(width.min(height)) / 2.0,
        colour,
    )
}

/// Fills the disc of `radius` px about `centre`.
pub(super) fn fill_disc(
    raster: &mut Raster,
    centre: Point,
    radius: f64,
    colour: Rgba,
) -> Result<(), RenderError> {
    match PathBuilder::from_circle(centre.0 as f32, centre.1 as f32, radius as f32) {
        Some(path) => fill_path(raster, path, colour),
        None => Ok(()),
    }
}

/// Strokes the arc of `radius` px about `centre` from `degrees.0` to
/// `degrees.1` (degrees clockwise from 3 o'clock, y down), `width` px wide,
/// with butt caps. The arc is cubic Béziers of at most 90° each. An empty
/// or reversed sweep draws nothing.
pub(super) fn stroke_arc(
    raster: &mut Raster,
    centre: Point,
    radius: f64,
    degrees: (f64, f64),
    width: f64,
    colour: Rgba,
) -> Result<(), RenderError> {
    let (start, end) = degrees;
    if !(start.is_finite() && end.is_finite() && end > start && radius > 0.0) {
        return Ok(());
    }
    let pieces = ((end - start) / 90.0)
        .ceil()
        .clamp(1.0, f64::from(u16::MAX)) as u16;
    let step = (end - start) / f64::from(pieces);
    let handle = 4.0 / 3.0 * (step.to_radians() / 4.0).tan();
    let (cx, cy) = centre;
    let mut builder = PathBuilder::new();
    for piece in 0..pieces {
        let from = (start + step * f64::from(piece)).to_radians();
        let to = (start + step * f64::from(piece + 1)).to_radians();
        let (cos0, sin0, cos1, sin1) = (from.cos(), from.sin(), to.cos(), to.sin());
        if piece == 0 {
            builder.move_to((cx + radius * cos0) as f32, (cy + radius * sin0) as f32);
        }
        builder.cubic_to(
            (cx + radius * (cos0 - handle * sin0)) as f32,
            (cy + radius * (sin0 + handle * cos0)) as f32,
            (cx + radius * (cos1 + handle * sin1)) as f32,
            (cy + radius * (sin1 - handle * cos1)) as f32,
            (cx + radius * cos1) as f32,
            (cy + radius * sin1) as f32,
        );
    }
    match builder.finish() {
        Some(path) => stroke_path(raster, &path, width, LineCap::Butt, colour),
        None => Ok(()),
    }
}

/// Strokes a line `width` px wide whose ends reach half the width past
/// each end point. A horizontal or vertical line is a rectangle whose edges
/// round to the pixel grid; any other line has round ends.
pub(super) fn stroke_line(
    raster: &mut Raster,
    from: Point,
    to: Point,
    width: f64,
    colour: Rgba,
) -> Result<(), RenderError> {
    if width.is_nan() || width <= 0.0 {
        return Ok(());
    }
    let straight = (from.0 - to.0).abs() < AXIS_TOLERANCE || (from.1 - to.1).abs() < AXIS_TOLERANCE;
    if !straight {
        return stroke_polyline(raster, &[from, to], width, colour);
    }
    let half = width / 2.0;
    let grid = |value: f64| (value + 0.5).floor();
    let left = grid(from.0.min(to.0) - half);
    let right = grid(from.0.max(to.0) + half);
    let top = grid(from.1.min(to.1) - half);
    let bottom = grid(from.1.max(to.1) + half);
    let clamp_x = |value: f64| value.clamp(0.0, f64::from(raster.width())) as u32;
    let clamp_y = |value: f64| value.clamp(0.0, f64::from(raster.height())) as u32;
    let (left, right, top, bottom) = (clamp_x(left), clamp_x(right), clamp_y(top), clamp_y(bottom));
    fill_rect(
        raster,
        left,
        top,
        right.saturating_sub(left),
        bottom.saturating_sub(top),
        colour,
    )
}

/// Strokes a complete ellipse with analytic device-pixel coverage.
pub(super) fn stroke_ellipse(
    raster: &mut Raster,
    centre: Point,
    radii: Point,
    width: f64,
    colour: Rgba,
) -> Result<(), RenderError> {
    let (cx, cy) = (centre.0 as f32, centre.1 as f32);
    let (rx, ry) = (radii.0 as f32, radii.1 as f32);
    if !(rx > 0.0 && ry > 0.0 && width > 0.0) {
        return Ok(());
    }
    let hx = rx * QUARTER_HANDLE;
    let hy = ry * QUARTER_HANDLE;
    let mut builder = PathBuilder::new();
    builder.move_to(cx + rx, cy);
    builder.cubic_to(cx + rx, cy + hy, cx + hx, cy + ry, cx, cy + ry);
    builder.cubic_to(cx - hx, cy + ry, cx - rx, cy + hy, cx - rx, cy);
    builder.cubic_to(cx - rx, cy - hy, cx - hx, cy - ry, cx, cy - ry);
    builder.cubic_to(cx + hx, cy - ry, cx + rx, cy - hy, cx + rx, cy);
    builder.close();
    match builder.finish() {
        Some(path) => stroke_path(raster, &path, width, LineCap::Butt, colour),
        None => Ok(()),
    }
}

/// Strokes the open path through `points`, `width` px wide, with round
/// ends and round corners.
pub(super) fn stroke_polyline(
    raster: &mut Raster,
    points: &[Point],
    width: f64,
    colour: Rgba,
) -> Result<(), RenderError> {
    let [first, rest @ ..] = points else {
        return Ok(());
    };
    if rest.is_empty() {
        return Ok(());
    }
    let mut builder = PathBuilder::new();
    builder.move_to(first.0 as f32, first.1 as f32);
    for point in rest {
        builder.line_to(point.0 as f32, point.1 as f32);
    }
    match builder.finish() {
        Some(path) => stroke_path(raster, &path, width, LineCap::Round, colour),
        None => Ok(()),
    }
}

/// The end points of a radial line at `angle` (radians clockwise from 12
/// o'clock), `radii.0` and `radii.1` px out from `centre`.
pub(super) fn radial_points(centre: Point, angle: f64, radii: (f64, f64)) -> [Point; 2] {
    let (sin, cos) = (angle.sin(), angle.cos());
    [
        (centre.0 + sin * radii.0, centre.1 - cos * radii.0),
        (centre.0 + sin * radii.1, centre.1 - cos * radii.1),
    ]
}

/// Points along the arc of `radius` px about `centre` from `degrees.0` to
/// `degrees.1` (clockwise from 3 o'clock, y down), at most 1 px apart, both
/// ends included. An empty or reversed sweep has no points.
pub(super) fn arc_points(centre: Point, radius: f64, degrees: (f64, f64)) -> Vec<Point> {
    let (start, end) = degrees;
    if !(start.is_finite() && end.is_finite() && end > start && radius > 0.0) {
        return Vec::new();
    }
    let steps = ((end - start).to_radians() * radius)
        .ceil()
        .clamp(1.0, f64::from(u16::MAX)) as u16;
    (0..=steps)
        .map(|step| {
            let angle = (start + (end - start) * f64::from(step) / f64::from(steps)).to_radians();
            (
                centre.0 + radius * angle.cos(),
                centre.1 + radius * angle.sin(),
            )
        })
        .collect()
}

/// Fills the footprint of the integer brush, a square of side `side` held
/// square to the axes and stamped at each pixel of a Bresenham line, along
/// the open path through `points`. Between stamps the staircase leaves
/// notches, so across a line at angle θ the footprint covers
/// `side·max(|cos θ|, |sin θ|) + (side - 1)·min(|cos θ|, |sin θ|)`: each
/// segment sweeps a rectangle `side` across its minor axis and `side - 1`
/// along its major axis, and the path's two ends are whole squares. A point
/// names the pixel it rounds to, as the integer primitives took it, and the
/// brush is centred on that pixel's centre, `(round(x) + 0.5,
/// round(y) + 0.5)`; one horizontal or vertical segment is therefore whole
/// pixels. Infobar draws its retained strokes with it.
pub(super) fn sweep_square(
    raster: &mut Raster,
    points: &[Point],
    side: f64,
    colour: Rgba,
) -> Result<(), RenderError> {
    if side.is_nan() || side <= 0.0 {
        return Ok(());
    }
    let centres = points
        .iter()
        .map(|point| (point.0.round() + 0.5, point.1.round() + 0.5))
        .collect::<Vec<_>>();
    if let [from, to] = centres.as_slice()
        && ((from.0 - to.0).abs() < AXIS_TOLERANCE || (from.1 - to.1).abs() < AXIS_TOLERANCE)
    {
        return stroke_line(raster, *from, *to, side, colour);
    }
    let (Some(first), Some(last)) = (centres.first(), centres.last()) else {
        return Ok(());
    };
    let half = side / 2.0;
    let narrow = (side - 1.0).max(0.0) / 2.0;
    let mut builder = PathBuilder::new();
    let mut push_hull = |corners: Vec<Point>| {
        let hull = convex_hull(corners);
        let [start, rest @ ..] = hull.as_slice() else {
            return;
        };
        builder.move_to(start.0 as f32, start.1 as f32);
        for corner in rest {
            builder.line_to(corner.0 as f32, corner.1 as f32);
        }
        builder.close();
    };
    let box_corners = |centre: Point, (across_x, across_y): (f64, f64)| {
        [
            (centre.0 - across_x, centre.1 - across_y),
            (centre.0 + across_x, centre.1 - across_y),
            (centre.0 + across_x, centre.1 + across_y),
            (centre.0 - across_x, centre.1 + across_y),
        ]
    };
    for end in [*first, *last] {
        push_hull(box_corners(end, (half, half)).to_vec());
    }
    for pair in centres.windows(2) {
        let [from, to] = pair else {
            continue;
        };
        // The brush steps one pixel along the major axis at a time, so its
        // stamps overlap by `side - 1` there and by `side` across it.
        let extents = if (to.0 - from.0).abs() >= (to.1 - from.1).abs() {
            (narrow, half)
        } else {
            (half, narrow)
        };
        let mut corners = box_corners(*from, extents).to_vec();
        corners.extend(box_corners(*to, extents));
        push_hull(corners);
    }
    match builder.finish() {
        Some(path) => fill_path(raster, path, colour),
        None => Ok(()),
    }
}

/// The convex hull of `points`, every hull in the same turning order, so a
/// union of hulls fills under the non-zero rule (Andrew's monotone chain).
fn convex_hull(mut points: Vec<Point>) -> Vec<Point> {
    points.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let turn = |o: Point, a: Point, b: Point| (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0);
    let mut hull: Vec<Point> = Vec::with_capacity(points.len() * 2);
    for pass in [false, true] {
        let floor = hull.len();
        let ordered: Box<dyn Iterator<Item = &Point>> = if pass {
            Box::new(points.iter().rev())
        } else {
            Box::new(points.iter())
        };
        for point in ordered {
            while hull.len() >= floor + 2 {
                let (Some(a), Some(b)) = (hull.get(hull.len() - 2), hull.last()) else {
                    break;
                };
                if turn(*a, *b, *point) > 0.0 {
                    break;
                }
                hull.pop();
            }
            hull.push(*point);
        }
        hull.pop();
    }
    hull
}

/// Fills the closed polygon through `points` (non-zero winding).
pub(crate) fn fill_polygon(
    raster: &mut Raster,
    points: &[Point],
    colour: Rgba,
) -> Result<(), RenderError> {
    let [first, rest @ ..] = points else {
        return Ok(());
    };
    if rest.len() < 2 {
        return Ok(());
    }
    let mut builder = PathBuilder::new();
    builder.move_to(first.0 as f32, first.1 as f32);
    for point in rest {
        builder.line_to(point.0 as f32, point.1 as f32);
    }
    builder.close();
    match builder.finish() {
        Some(path) => fill_path(raster, path, colour),
        None => Ok(()),
    }
}

fn stroke_path(
    raster: &mut Raster,
    path: &Path,
    width: f64,
    cap: LineCap,
    colour: Rgba,
) -> Result<(), RenderError> {
    if width.is_nan() || width <= 0.0 {
        return Ok(());
    }
    let stroke = Stroke {
        width: width as f32,
        line_cap: cap,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    match path.stroke(&stroke, 1.0) {
        Some(outline) => fill_path(raster, outline, colour),
        None => Ok(()),
    }
}

/// Rasterises `path` to an anti-aliased coverage mask over its pixel
/// bounds within the raster, then blends `colour` through it, the
/// colour's alpha scaling the coverage.
fn fill_path(raster: &mut Raster, path: Path, colour: Rgba) -> Result<(), RenderError> {
    if colour.alpha == 0 {
        return Ok(());
    }
    let bounds = path.bounds();
    let left = (f64::from(bounds.left()).floor().max(0.0)) as i64;
    let top = (f64::from(bounds.top()).floor().max(0.0)) as i64;
    let right = (f64::from(bounds.right()).ceil() as i64).min(i64::from(raster.width()));
    let bottom = (f64::from(bounds.bottom()).ceil() as i64).min(i64::from(raster.height()));
    if right <= left || bottom <= top {
        return Ok(());
    }
    let width = u32::try_from(right - left).map_err(|_| RenderError::ImageTooLarge)?;
    let height = u32::try_from(bottom - top).map_err(|_| RenderError::ImageTooLarge)?;
    let mut mask = Mask::new(width, height).ok_or(RenderError::ImageTooLarge)?;
    let Some(path) = path.transform(Transform::from_translate(-(left as f32), -(top as f32)))
    else {
        return Ok(());
    };
    mask.fill_path(&path, FillRule::Winding, true, Transform::identity());
    let coverage = mask
        .data()
        .iter()
        .map(|covered| ((u16::from(*covered) * u16::from(colour.alpha) + 127) / 255) as u8)
        .collect::<Vec<_>>();
    overlay_mask_at(
        raster,
        &coverage,
        width,
        height,
        left,
        top,
        Color::from_channels(colour.red, colour.green, colour.blue),
    )
}

#[cfg(test)]
mod tests;
