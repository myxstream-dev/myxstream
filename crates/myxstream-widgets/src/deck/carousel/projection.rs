//! Projective maps and explicit page-ring layout.
//!
//! The shared cylindrical camera in `deck::ring` supplies every plane
//! homography; this module holds only the generic projective map and the
//! pager/front placement.

use iced::{Point, Rectangle, Size};

/// Non-device face inset used by the compositor. Physical page
/// rings compose the chassis itself without this frame.
pub const FRAME_PADDING: f32 = 14.0;
/// Page-ring chassis bottom to pager top.
pub const CHASSIS_TO_PAGER: f32 = 36.0;
pub const PAGER_HEIGHT: f32 = 26.0;

/// A 3 × 3 projective map, row-major, acting on `(x, y, 1)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Homography(pub [[f64; 3]; 3]);

#[expect(
    clippy::indexing_slicing,
    reason = "3 × 3 arrays indexed by constants and loop counters below 3"
)]
impl Homography {
    pub const IDENTITY: Self = Self([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);

    /// Build the projective map from `source` to four target corners.
    ///
    /// Corners are ordered top-left, top-right, bottom-right, bottom-left.
    /// Returns `None` for an empty source or a degenerate target quadrilateral.
    #[must_use]
    pub fn from_corners(source: Rectangle, corners: [Point; 4]) -> Option<Self> {
        if source.width <= 0.0 || source.height <= 0.0 {
            return None;
        }
        let [(x0, y0), (x1, y1), (x2, y2), (x3, y3)] =
            corners.map(|point| (f64::from(point.x), f64::from(point.y)));
        let (dx1, dy1) = (x1 - x2, y1 - y2);
        let (dx2, dy2) = (x3 - x2, y3 - y2);
        let (dx3, dy3) = (x0 - x1 + x2 - x3, y0 - y1 + y2 - y3);
        let unit_to_quad = if dx3.abs() < 1e-12 && dy3.abs() < 1e-12 {
            Self([
                [x1 - x0, x3 - x0, x0],
                [y1 - y0, y3 - y0, y0],
                [0.0, 0.0, 1.0],
            ])
        } else {
            let determinant = dx1 * dy2 - dx2 * dy1;
            if determinant.abs() < 1e-12 {
                return None;
            }
            let g = (dx3 * dy2 - dx2 * dy3) / determinant;
            let h = (dx1 * dy3 - dx3 * dy1) / determinant;
            Self([
                [x1 - x0 + g * x1, x3 - x0 + h * x3, x0],
                [y1 - y0 + g * y1, y3 - y0 + h * y3, y0],
                [g, h, 1.0],
            ])
        };
        let source_to_unit = Self([
            [
                1.0 / f64::from(source.width),
                0.0,
                -f64::from(source.x) / f64::from(source.width),
            ],
            [
                0.0,
                1.0 / f64::from(source.height),
                -f64::from(source.y) / f64::from(source.height),
            ],
            [0.0, 0.0, 1.0],
        ]);
        let result = unit_to_quad.then_after(source_to_unit);
        result.inverse().map(|_| result)
    }

    /// `self ∘ other`: apply `other` first.
    #[must_use]
    pub fn then_after(self, other: Self) -> Self {
        let (a, b) = (self.0, other.0);
        let mut out = [[0.0; 3]; 3];
        for (row, out_row) in out.iter_mut().enumerate() {
            for (column, cell) in out_row.iter_mut().enumerate() {
                *cell = (0..3).map(|k| a[row][k] * b[k][column]).sum();
            }
        }
        Self(out)
    }

    /// Maps a point; `None` when it lands at or behind the eye (w ≤ 0).
    #[must_use]
    pub fn map(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let m = &self.0;
        let w = m[2][0] * x + m[2][1] * y + m[2][2];
        if w <= f64::EPSILON {
            return None;
        }
        Some((
            (m[0][0] * x + m[0][1] * y + m[0][2]) / w,
            (m[1][0] * x + m[1][1] * y + m[1][2]) / w,
        ))
    }

    /// The inverse map, if the matrix is invertible.
    #[must_use]
    pub fn inverse(&self) -> Option<Self> {
        let m = &self.0;
        let cofactor = |r0: usize, r1: usize, c0: usize, c1: usize| {
            m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0]
        };
        let adjugate = [
            [
                cofactor(1, 2, 1, 2),
                -cofactor(0, 2, 1, 2),
                cofactor(0, 1, 1, 2),
            ],
            [
                -cofactor(1, 2, 0, 2),
                cofactor(0, 2, 0, 2),
                -cofactor(0, 1, 0, 2),
            ],
            [
                cofactor(1, 2, 0, 1),
                -cofactor(0, 2, 0, 1),
                cofactor(0, 1, 0, 1),
            ],
        ];
        let determinant =
            m[0][0] * adjugate[0][0] + m[0][1] * adjugate[1][0] + m[0][2] * adjugate[2][0];
        if determinant.abs() < 1e-12 {
            return None;
        }
        Some(Self(
            adjugate.map(|row| row.map(|value| value / determinant)),
        ))
    }

    /// The bounding box of `rectangle`'s four mapped corners
    /// (`QQuickItem::mapRectToScene`); `None` if a corner is behind the eye.
    #[must_use]
    pub fn map_rect(&self, rectangle: Rectangle) -> Option<Rectangle> {
        let (x0, y0) = (f64::from(rectangle.x), f64::from(rectangle.y));
        let (x1, y1) = (
            x0 + f64::from(rectangle.width),
            y0 + f64::from(rectangle.height),
        );
        let corners = [
            self.map(x0, y0)?,
            self.map(x1, y0)?,
            self.map(x0, y1)?,
            self.map(x1, y1)?,
        ];
        let (mut left, mut top, mut right, mut bottom) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (x, y) in corners {
            left = left.min(x);
            top = top.min(y);
            right = right.max(x);
            bottom = bottom.max(y);
        }
        Some(Rectangle::new(
            Point::new(narrow(left), narrow(top)),
            Size::new(narrow(right - left), narrow(bottom - top)),
        ))
    }

    /// Whether `point` (target space) maps back inside `size` (source
    /// space): the inverse mapping, then the item's own bounds.
    #[must_use]
    pub fn inverse_contains(&self, point: Point, size: Size) -> bool {
        let Some(inverse) = self.inverse() else {
            return false;
        };
        inverse
            .map(f64::from(point.x), f64::from(point.y))
            .is_some_and(|(x, y)| {
                x >= 0.0 && y >= 0.0 && x <= f64::from(size.width) && y <= f64::from(size.height)
            })
    }
}

/// An `f64` coordinate back to iced's `f32` (geometry is window-sized).
#[expect(
    clippy::cast_possible_truncation,
    reason = "window coordinates fit an f32"
)]
fn narrow(value: f64) -> f32 {
    value as f32
}

/// The carousel's explicit front chassis and pager layout. The caller's
/// shared workbench geometry supplies `front`; this type never re-centres it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CarouselLayout {
    pub size: Size,
    pub face: Size,
    pub page: Size,
    pub front: Rectangle,
    pub pager_y: f32,
    /// Ring paint is clipped to the whole main column.
    pub visuals: Rectangle,
}

impl CarouselLayout {
    #[must_use]
    pub fn new(size: Size, face: Size, front: Rectangle) -> Self {
        let pager_y =
            (front.y + front.height + CHASSIS_TO_PAGER).min((size.height - PAGER_HEIGHT).max(0.0));
        Self {
            size,
            face,
            page: face,
            front,
            pager_y,
            visuals: Rectangle::with_size(size),
        }
    }

    /// Conservative intrinsic size for non-screen test/bench callers.
    #[must_use]
    pub fn implicit(face: Size) -> Size {
        Size::new(
            face.width * 2.0,
            face.height + CHASSIS_TO_PAGER + PAGER_HEIGHT,
        )
    }
}

#[cfg(test)]
mod tests;
