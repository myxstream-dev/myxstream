//! Shared cylindrical camera for the set-up and page rings.
//!
//! The camera and its paint factors are fixed. It is deliberately independent
//! of a deck kind: callers choose one front width and the tallest
//! participating chassis height, so changing the selected kind cannot
//! refit the ring.

use std::f32::consts::{PI, TAU};

use iced::widget::canvas::{Frame, Path, gradient};
use iced::{Color, Point, Rectangle, Size};

use super::carousel::projection::Homography;

// Shared cylindrical camera.
const CHOOSER_RADIUS_FACTOR: f32 = 1.05;
const PAGE_RADIUS_FACTOR: f32 = 0.866_025_4;
const PAGE_GAP_FACTOR: f32 = 0.15;
const FOCAL_FACTOR: f32 = 2.6;
const STAGE_WIDTH_FACTOR: f32 = 2.0;
const STAGE_HEIGHT_FACTOR: f32 = 1.3;
const STAGE_HEIGHT_SLACK: f32 = 36.0;
const STAGE_CENTRE_Y_FACTOR: f32 = 0.8;
const STAGE_CENTRE_Y_OFFSET: f32 = 8.0;
const ALPHA_FLOOR: f32 = 0.30;
const ALPHA_RANGE: f32 = 0.70;
const SHADE_MAX: f32 = 0.48;
const SHADOW_HEIGHT_FACTOR: f32 = 0.06;
const SHADOW_ALPHA: f32 = 0.22;
const SHADOW_SIDE_FEATHER_START: f32 = 0.70;
const SHADOW_LATERAL_SLICES: usize = 16;
pub(crate) const SHADOW_TEXTURE_WIDTH: u32 = 128;
pub(crate) const SHADOW_TEXTURE_HEIGHT: u32 = 32;
// The chooser closes its ring up to six decks and caps
// its step at the page ring's π/3 above that, drawing the nearest five
// positions of the repeated deck sequence.
const CHOOSER_STEP_CAP: f32 = PI / 3.0;
const CHOOSER_CLOSED_RING_MAX: usize = 6;
const CHOOSER_DRAWN_HALF_SPAN: f32 = 2.5;
const MIN_CIRCLE_SEGMENTS: usize = 32;
const MAX_CIRCLE_SEGMENTS: usize = 96;
pub(super) const ROUNDED_CORNER_SEGMENTS: usize = 8;

/// A projected point and its perspective scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectedPoint {
    pub point: Point,
    pub scale: f32,
}

/// The floor shadow belonging to one ring slot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RingShadow {
    /// Contact-left, contact-right, far-right, far-left.
    pub corners: [Point; 4],
    pub bounds: Rectangle,
    pub contact: Point,
    pub far: Point,
    /// Screen-space depth of the band below the projected chassis base.
    pub height: f32,
    pub alpha: f32,
}

impl RingShadow {
    /// The shadow's effective alpha at `distance` logical pixels from the
    /// contact edge. The smootherstep complement has zero slope at both ends,
    /// so the field has no visible outer edge.
    #[must_use]
    pub fn alpha_at(self, distance: f32) -> f32 {
        let t = (distance / self.height.max(f32::EPSILON)).clamp(0.0, 1.0);
        self.alpha * (1.0 - smootherstep(t))
    }
}

/// A ring camera placed in its complete stage rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RingCamera {
    stage: Rectangle,
    max_height: f32,
    radius: f32,
    focal: f32,
    centre: Point,
    gap: f32,
    gap_step: f32,
}

impl RingCamera {
    /// Place the stage at `origin`.
    #[must_use]
    pub fn new(origin: Point, front_width: f32, max_height: f32) -> Self {
        Self::with_ring(
            origin,
            front_width,
            max_height,
            CHOOSER_RADIUS_FACTOR,
            0.0,
            1.0,
        )
    }

    /// Place the fixed-step page ring. Its radius and continuous lateral gap
    /// are the regular-hexagon construction.
    #[must_use]
    pub fn page(origin: Point, front_width: f32, max_height: f32) -> Self {
        Self::with_ring(
            origin,
            front_width,
            max_height,
            PAGE_RADIUS_FACTOR,
            PAGE_GAP_FACTOR,
            PI / 3.0,
        )
    }

    fn with_ring(
        origin: Point,
        front_width: f32,
        max_height: f32,
        radius_factor: f32,
        gap_factor: f32,
        gap_step: f32,
    ) -> Self {
        let front_width = finite_non_negative(front_width);
        let max_height = finite_non_negative(max_height);
        let stage = Rectangle::new(
            origin,
            Size::new(
                STAGE_WIDTH_FACTOR * front_width,
                (STAGE_HEIGHT_FACTOR * max_height).ceil() + STAGE_HEIGHT_SLACK,
            ),
        );
        let centre = Point::new(
            stage.x + front_width,
            stage.y + STAGE_CENTRE_Y_FACTOR * max_height + STAGE_CENTRE_Y_OFFSET,
        );
        Self {
            stage,
            max_height,
            radius: radius_factor * front_width,
            focal: FOCAL_FACTOR * front_width,
            centre,
            gap: gap_factor * front_width,
            gap_step,
        }
    }

    #[must_use]
    pub const fn stage(self) -> Rectangle {
        self.stage
    }

    #[must_use]
    pub const fn centre(self) -> Point {
        self.centre
    }

    /// The unprojected front chassis, which is exact at θ=0.
    #[must_use]
    pub fn front_rect(self, chassis: Size) -> Rectangle {
        Rectangle::new(
            Point::new(
                self.centre.x - chassis.width * 0.5,
                self.centre.y - chassis.height * 0.5,
            ),
            chassis,
        )
    }

    /// Project `(u, v)` from a chassis plane whose origin is its centre.
    #[must_use]
    pub fn project(self, theta: f32, local: Point, _chassis: Size) -> ProjectedPoint {
        let (sin, cos) = theta.sin_cos();
        let pz = self.radius * cos - self.radius - local.x * sin;
        let scale = self.focal / (self.focal - pz);
        let gap =
            theta.signum() * self.gap * (theta.abs() / self.gap_step.max(f32::EPSILON)).min(1.0);
        ProjectedPoint {
            point: Point::new(
                self.centre.x + (self.radius * sin + local.x * cos + gap) * scale,
                self.centre.y + local.y * scale,
            ),
            scale,
        }
    }

    /// Project top-left, top-right, bottom-right, bottom-left.
    #[must_use]
    pub fn corners(self, theta: f32, chassis: Size) -> [Point; 4] {
        let half_width = chassis.width * 0.5;
        let half_height = chassis.height * 0.5;
        [
            Point::new(-half_width, -half_height),
            Point::new(half_width, -half_height),
            Point::new(half_width, half_height),
            Point::new(-half_width, half_height),
        ]
        .map(|point| self.project(theta, point, chassis).point)
    }

    /// Axis-aligned bounds of the projected chassis corners.
    #[must_use]
    pub fn projected_bounds(self, theta: f32, chassis: Size) -> Rectangle {
        bounds_of(&self.corners(theta, chassis))
    }

    /// Project a chassis raster into this ring slot.
    #[must_use]
    pub fn ring_homography(self, theta: f32, chassis: Size) -> Option<Homography> {
        Homography::from_corners(Rectangle::with_size(chassis), self.corners(theta, chassis))
    }

    /// Project a rectangle that belongs to the chassis plane. `local` uses
    /// the chassis-centred coordinates accepted by [`Self::project`].
    #[must_use]
    pub fn plane_homography(
        self,
        theta: f32,
        chassis: Size,
        local: Rectangle,
    ) -> Option<Homography> {
        let corners = [
            local.position(),
            Point::new(local.x + local.width, local.y),
            Point::new(local.x + local.width, local.y + local.height),
            Point::new(local.x, local.y + local.height),
        ]
        .map(|point| self.project(theta, point, chassis).point);
        Homography::from_corners(Rectangle::with_size(local.size()), corners)
    }

    /// Slot opacity after the caller's own fade.
    #[must_use]
    pub fn alpha(self, theta: f32, caller_fade: f32) -> f32 {
        let cosine_mix = theta.cos().midpoint(1.0);
        (ALPHA_FLOOR + ALPHA_RANGE * cosine_mix).clamp(ALPHA_FLOOR, 1.0)
            * caller_fade.clamp(0.0, 1.0)
    }

    /// Alpha of the carousel-shade overlay.
    #[must_use]
    pub fn shade(self, theta: f32) -> f32 {
        SHADE_MAX * (1.0 - theta.cos()) * 0.5
    }

    /// The soft screen-space contact-shadow field below a projected chassis.
    /// Its contact edge is the projected chassis base and its far edge hangs
    /// vertically below it, forming a parallelogram.
    #[must_use]
    pub fn shadow(self, theta: f32, chassis: Size, caller_fade: f32) -> RingShadow {
        let projected = self.corners(theta, chassis);
        let base_left = projected[3];
        let base_right = projected[2];
        let base_middle = midpoint(base_left, base_right);
        let height = bounds_of(&projected).height * SHADOW_HEIGHT_FACTOR;
        let far_middle = Point::new(base_middle.x, base_middle.y + height);
        let corners = [
            base_left,
            base_right,
            Point::new(base_right.x, base_right.y + height),
            Point::new(base_left.x, base_left.y + height),
        ];
        RingShadow {
            corners,
            bounds: bounds_of(&corners),
            contact: base_middle,
            far: far_middle,
            height,
            alpha: SHADOW_ALPHA * self.alpha(theta, caller_fade),
        }
    }

    /// Depth key for back-to-front sorting (ascending values first).
    #[must_use]
    pub fn depth(self, theta: f32) -> f32 {
        theta.cos()
    }

    #[must_use]
    pub const fn max_height(self) -> f32 {
        self.max_height
    }
}

/// Paint the shared screen-space contact shadow into either ring's canvas.
pub fn paint_contact_shadow(frame: &mut Frame, shadow: RingShadow, color: Color) {
    if shadow.alpha <= 0.0 {
        return;
    }
    for slice in 0..SHADOW_LATERAL_SLICES {
        #[expect(
            clippy::cast_precision_loss,
            reason = "the fixed 16-slice canvas feather is exactly representable enough"
        )]
        let left = slice as f32 / SHADOW_LATERAL_SLICES as f32;
        #[expect(
            clippy::cast_precision_loss,
            reason = "the fixed 16-slice canvas feather is exactly representable enough"
        )]
        let right = (slice + 1) as f32 / SHADOW_LATERAL_SLICES as f32;
        let side_alpha = shadow_side_alpha(left.midpoint(right));
        let corners = [
            lerp_point(shadow.corners[0], shadow.corners[1], left),
            lerp_point(shadow.corners[0], shadow.corners[1], right),
            lerp_point(shadow.corners[3], shadow.corners[2], right),
            lerp_point(shadow.corners[3], shadow.corners[2], left),
        ];
        let path = Path::new(|builder| {
            builder.move_to(corners[0]);
            for point in corners.iter().skip(1) {
                builder.line_to(*point);
            }
            builder.close();
        });
        let at = |distance: f32| Color {
            a: color.a * shadow.alpha_at(distance) * side_alpha,
            ..color
        };
        let contact = lerp_point(shadow.corners[0], shadow.corners[1], left.midpoint(right));
        let far = Point::new(contact.x, contact.y + shadow.height);
        frame.fill(
            &path,
            gradient::Linear::new(contact, far)
                .add_stop(0.0, at(0.0))
                .add_stop(0.25, at(shadow.height * 0.25))
                .add_stop(0.5, at(shadow.height * 0.5))
                .add_stop(0.75, at(shadow.height * 0.75))
                .add_stop(0.9375, at(shadow.height * 0.9375))
                .add_stop(1.0, at(shadow.height)),
        );
    }
}

/// A reusable straight-alpha image of the two-dimensional shadow profile.
/// The renderer stretches it over a slot's [`RingShadow::bounds`] and applies
/// the slot alpha without rebuilding or overpainting the field each frame.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "the fixed 128 by 32 texture and clamped colour channels fit exactly"
)]
pub(crate) fn contact_shadow_texture(color: Color) -> Vec<u8> {
    let [red, green, blue, color_alpha] = color.into_rgba8();
    let capacity = (SHADOW_TEXTURE_WIDTH * SHADOW_TEXTURE_HEIGHT * 4) as usize;
    let mut pixels = Vec::with_capacity(capacity);
    for y in 0..SHADOW_TEXTURE_HEIGHT {
        let down = (y as f32 + 0.5) / SHADOW_TEXTURE_HEIGHT as f32;
        let vertical = 1.0 - smootherstep(down);
        for x in 0..SHADOW_TEXTURE_WIDTH {
            let across = (x as f32 + 0.5) / SHADOW_TEXTURE_WIDTH as f32;
            let alpha = (f32::from(color_alpha) * vertical * shadow_side_alpha(across))
                .round()
                .clamp(0.0, 255.0) as u8;
            pixels.extend_from_slice(&[red, green, blue, alpha]);
        }
    }
    pixels
}

/// `θ(z) = (z - position) step`.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "ring positions stay small on screen"
)]
pub fn slot_angle(position_on_ring: i32, position: f32, step: f32) -> f32 {
    (position_on_ring as f32 - position) * step
}

/// One drawn chooser slot: which deck it shows, at which ring angle, and the
/// caller fade the far-slot ramp applies to it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChooserSlot {
    pub deck: usize,
    pub theta: f32,
    pub fade: f32,
}

/// The chooser's angular step: `2π / N` for a closed ring of up to six
/// decks, never less than the page ring's π/3. The rules (N ≤ 6 unchanged,
/// N ≥ 7 capped, an uncapped N = 9 at 40°) make it a `max`, not a
/// `min(2π / N, π / 3)`.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "the chooser contains at most 64 slots"
)]
pub fn chooser_step(count: usize) -> f32 {
    if count == 0 {
        return 0.0;
    }
    (TAU / count as f32).max(CHOOSER_STEP_CAP)
}

/// Far-slot ramp shared by both rings: the full value up to 60°,
/// zero from 120°.
#[must_use]
pub fn far_slot_fade(theta: f32) -> f32 {
    ((2.0 * CHOOSER_STEP_CAP - theta.abs()) / CHOOSER_STEP_CAP).clamp(0.0, 1.0)
}

/// The decks the chooser draws at a continuous `position`.
///
/// Up to six decks form a closed ring: every deck once, at its angle wrapped
/// into `(−π, π]`, so a settled front is exactly θ = 0 after any number of
/// turns. From seven decks the step is capped and the chooser draws the
/// nearest five positions `z` of the repeated sequence `decks[z mod N]`
/// (`|z − position| < 2.5`) with the far-slot ramp; with N ≥ 7 those five
/// are always distinct decks.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "chooser positions and the at most 64 slots stay small on screen"
)]
pub fn chooser_slots(count: usize, position: f32) -> Vec<ChooserSlot> {
    if count == 0 || !position.is_finite() {
        return Vec::new();
    }
    let step = chooser_step(count);
    if count <= CHOOSER_CLOSED_RING_MAX {
        return (0..count)
            .map(|deck| {
                let raw = slot_angle(i32::try_from(deck).unwrap_or_default(), position, step);
                ChooserSlot {
                    deck,
                    theta: PI - (PI - raw).rem_euclid(TAU),
                    fade: 1.0,
                }
            })
            .collect();
    }
    let Ok(modulus) = i32::try_from(count) else {
        return Vec::new();
    };
    let start = (position - CHOOSER_DRAWN_HALF_SPAN).floor() as i32 + 1;
    let end = (position + CHOOSER_DRAWN_HALF_SPAN).ceil() as i32 - 1;
    (start..=end)
        .filter(|z| (*z as f32 - position).abs() < CHOOSER_DRAWN_HALF_SPAN)
        .filter_map(|z| {
            let deck = usize::try_from(z.rem_euclid(modulus)).ok()?;
            let theta = slot_angle(z, position, step);
            Some(ChooserSlot {
                deck,
                theta,
                fade: far_slot_fade(theta),
            })
        })
        .collect()
}

/// The chooser's slot box: every deck's plane
/// fits a `width` × `width` square, so only decks taller than wide shrink.
#[must_use]
pub fn chooser_slot_size(width: f32, aspect: f32) -> Size {
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        1.0
    };
    let slot_width = finite_non_negative(width) / aspect.max(1.0);
    Size::new(slot_width, slot_width * aspect)
}

/// Circle vertices with the requested chord target.
#[must_use]
pub fn tessellate_circle(centre: Point, radius: f32, max_chord: f32) -> Vec<Point> {
    if !radius.is_finite() || radius <= 0.0 || !max_chord.is_finite() || max_chord <= 0.0 {
        return Vec::new();
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the finite positive segment estimate is clamped to 32..=96"
    )]
    let segments = (TAU * radius / max_chord).ceil() as usize;
    let segments = segments.clamp(MIN_CIRCLE_SEGMENTS, MAX_CIRCLE_SEGMENTS);
    polygon_on_circle(centre, radius, segments)
}

/// A rounded rectangle with eight segments per quarter-circle (36 points).
#[must_use]
pub fn tessellate_rounded_rect(rectangle: Rectangle, radius: f32) -> Vec<Point> {
    if rectangle.width <= 0.0 || rectangle.height <= 0.0 || !radius.is_finite() {
        return Vec::new();
    }
    let radius = radius
        .max(0.0)
        .min(rectangle.width * 0.5)
        .min(rectangle.height * 0.5);
    let corners = [
        (
            Point::new(rectangle.x + radius, rectangle.y + radius),
            PI,
            1.5 * PI,
        ),
        (
            Point::new(rectangle.x + rectangle.width - radius, rectangle.y + radius),
            1.5 * PI,
            TAU,
        ),
        (
            Point::new(
                rectangle.x + rectangle.width - radius,
                rectangle.y + rectangle.height - radius,
            ),
            0.0,
            0.5 * PI,
        ),
        (
            Point::new(
                rectangle.x + radius,
                rectangle.y + rectangle.height - radius,
            ),
            0.5 * PI,
            PI,
        ),
    ];
    let mut points = Vec::with_capacity(4 * (ROUNDED_CORNER_SEGMENTS + 1));
    for (centre, start, end) in corners {
        for segment in 0..=ROUNDED_CORNER_SEGMENTS {
            #[expect(
                clippy::cast_precision_loss,
                reason = "the fixed eight-segment corner is exactly representable enough"
            )]
            let fraction = segment as f32 / ROUNDED_CORNER_SEGMENTS as f32;
            let angle = start + (end - start) * fraction;
            points.push(Point::new(
                centre.x + radius * angle.cos(),
                centre.y + radius * angle.sin(),
            ));
        }
    }
    points
}

fn finite_non_negative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn midpoint(left: Point, right: Point) -> Point {
    Point::new(left.x.midpoint(right.x), left.y.midpoint(right.y))
}

fn lerp_point(from: Point, to: Point, fraction: f32) -> Point {
    Point::new(
        from.x + (to.x - from.x) * fraction,
        from.y + (to.y - from.y) * fraction,
    )
}

fn shadow_side_alpha(fraction: f32) -> f32 {
    let side = (2.0 * fraction - 1.0).abs();
    1.0 - smootherstep(
        ((side - SHADOW_SIDE_FEATHER_START) / (1.0 - SHADOW_SIDE_FEATHER_START)).clamp(0.0, 1.0),
    )
}

fn smootherstep(value: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    value * value * value * (value * (value * 6.0 - 15.0) + 10.0)
}

fn polygon_on_circle(centre: Point, radius: f32, segments: usize) -> Vec<Point> {
    (0..segments)
        .map(|segment| {
            #[expect(
                clippy::cast_precision_loss,
                reason = "the tessellation cap is 96 segments"
            )]
            let angle = TAU * segment as f32 / segments as f32;
            Point::new(
                centre.x + radius * angle.cos(),
                centre.y + radius * angle.sin(),
            )
        })
        .collect()
}

fn bounds_of(points: &[Point]) -> Rectangle {
    let (mut left, mut top, mut right, mut bottom) = (
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    );
    for point in points {
        left = left.min(point.x);
        top = top.min(point.y);
        right = right.max(point.x);
        bottom = bottom.max(point.y);
    }
    Rectangle::new(
        Point::new(left, top),
        Size::new((right - left).max(0.0), (bottom - top).max(0.0)),
    )
}

#[cfg(test)]
mod tests;
