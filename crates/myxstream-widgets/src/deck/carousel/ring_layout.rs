//! Projected planes, pointer targets and pager geometry.

use std::f32::consts::PI;

use iced::{Point, Rectangle, Size};

use super::{
    CELL, CELL_GAP, COUNT_SPACER, CarouselLayout, CarouselState, CarouselWidget, DELETE_SIZE,
    FIRST_CHIP, LabelFit, MOVE_EARLIER_LABEL, MOVE_LATER_LABEL, NEW_PAGE_SLOT_ID,
    PAGE_CONTROL_CELL, PAGE_CONTROL_CENTRE_OFFSET, PAGE_DELETE_GAP, PAGE_RING_STEP, Plane,
    RasterRef, RasterSource, SIDE_IDENTIFIER_ALPHA, caption_pixels, clip_room, compose,
    identifier_room, label_centre, label_in_clip, map_point, page_move_width, rigid_copy_geometry,
    ring_camera, ring_identifier, ring_plane_fade,
};

impl<Message> CarouselWidget<'_, Message> {
    /// The side identifier starts with the skin's opacity. Above the
    /// minimum, it compensates for coverage lost as the glyphs warp.
    /// The result is capped at full opacity.
    pub(super) fn side_identifier_alpha(&self, state: &CarouselState, plane: &Plane) -> f32 {
        let alpha = self.frame.side_identifier_alpha;
        if alpha <= SIDE_IDENTIFIER_ALPHA {
            return alpha;
        }
        // One 8-bit step less than the peak: the composited pixel may round
        // that much towards the page.
        let coverage = state
            .identifier_warps
            .get(&(plane.position, false))
            .map_or(1.0, |texture| {
                f32::from(texture.plane.peak_alpha.saturating_sub(1)) / 255.0
            });
        (alpha / coverage.max(alpha)).min(1.0)
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "the nearest-five distance is bounded to [-2.5, 2.5]"
    )]
    pub(super) fn planes(&self, layout: &CarouselLayout) -> Vec<Plane> {
        let carousel = self.spec.carousel;
        let slots = self.spec.slots;
        let now = self.spec.now;
        let moving = carousel.is_moving();
        if slots.is_empty() {
            return Vec::new();
        }
        let step = PAGE_RING_STEP;
        let camera = ring_camera(layout);
        let fit = LabelFit {
            pixels: caption_pixels(self.spec.skin),
            room: self.identifier_room(layout),
            clip: layout.visuals,
        };
        let identifier_pixels = fit.pixels;
        let mut planes: Vec<Plane> = carousel
            .visual_ring_slots(slots)
            .into_iter()
            .filter_map(|slot| {
                if !self.spec.side_pages && slot.distance.abs() > f64::EPSILON {
                    return None;
                }
                if self.spec.front_hidden && !moving && slot.distance.abs() < f64::EPSILON {
                    return None;
                }
                let theta = slot.distance as f32 * step;
                if theta.abs() > 2.0 * PI / 3.0 + step * 0.5 {
                    return None;
                }
                let homography = camera.ring_homography(theta, layout.face)?;
                let corners = camera.corners(theta, layout.face);
                let projected = camera.projected_bounds(theta, layout.face);
                let mut top_edge = [corners[0], corners[1]];
                let label = fit.label(&ring_identifier(slots, slot.id), slot.distance, top_edge);
                if self.spec.pager_in_label_row && slot.distance.abs() < f64::EPSILON {
                    let target = self.label_centre_x(
                        layout,
                        super::super::nodes::text_width(&label, identifier_pixels),
                    );
                    let current = top_edge[0].x.midpoint(top_edge[1].x);
                    let shift = target - current;
                    top_edge[0].x += shift;
                    top_edge[1].x += shift;
                }
                let centre = Point::new(layout.face.width * 0.5, layout.face.height * 0.5);
                let rigid = rigid_copy_geometry(
                    &label,
                    identifier_pixels,
                    top_edge,
                    map_point(&homography, centre)?,
                )?;
                let plus = [
                    [
                        map_point(&homography, Point::new(centre.x - 9.0, centre.y))?,
                        map_point(&homography, Point::new(centre.x + 9.0, centre.y))?,
                    ],
                    [
                        map_point(&homography, Point::new(centre.x, centre.y - 9.0))?,
                        map_point(&homography, Point::new(centre.x, centre.y + 9.0))?,
                    ],
                ];
                let live = !moving && slot.distance.abs() < f64::EPSILON;
                let hold = carousel.hold_page() == Some(slot.id);
                let new_page = slot.id == NEW_PAGE_SLOT_ID;
                let painted_live = live && self.spec.face_ready && !new_page;
                let fade = ring_plane_fade(theta);
                Some(Plane {
                    page: slot.id.to_owned(),
                    label,
                    new_page,
                    position: slot.position,
                    theta,
                    projected,
                    local_size: layout.face,
                    corners,
                    identifier: rigid.identifier,
                    identifier_size: rigid.identifier_size,
                    identifier_homography: rigid.identifier_homography,
                    ghost_plus_size: rigid.ghost_plus_size,
                    ghost_plus_homography: rigid.ghost_plus_homography,
                    plus,
                    homography,
                    live,
                    painted_live,
                    neighbour: !moving && (slot.distance.abs() - 1.0).abs() < f64::EPSILON,
                    accent: carousel.hold_amount(slot.id, now),
                    opacity: f64::from(if hold {
                        fade
                    } else {
                        camera.alpha(theta, fade)
                    }) * f64::from(self.spec.plane_alpha(theta)),
                    depth: camera.depth(theta),
                    // The New-page slot keeps its dashed, stage-ground-filled
                    // ghost even in a rear position; the angular fade makes
                    // that rear position completely invisible at rest.
                    detailed: new_page || slot.distance.abs() <= 1.0,
                    shade: camera.shade(theta),
                    shadow: camera.shadow(theta, layout.face, fade * self.spec.plane_alpha(theta)),
                })
            })
            .collect();
        planes.sort_by(|left, right| left.depth.total_cmp(&right.depth));
        planes
    }

    pub(super) fn raster(&self, plane: &Plane) -> Option<RasterRef<'_>> {
        if plane.new_page {
            self.spec.rasters.as_ref().and_then(RasterSource::slot)
        } else {
            self.spec
                .rasters
                .as_ref()
                .and_then(|rasters| rasters.page(&plane.page))
        }
    }

    /// `neighbourPageAt`: a settled side page (never the
    /// current page or the slot) under `point`, carousel coordinates.
    pub(super) fn neighbour_at(
        &self,
        layout: &CarouselLayout,
        planes: &[Plane],
        point: Point,
    ) -> Option<String> {
        if self.spec.carousel.is_moving() || !layout.visuals.contains(point) {
            return None;
        }
        planes
            .iter()
            .rev()
            .find(|plane| {
                plane.neighbour
                    && !plane.new_page
                    && plane.homography.inverse_contains(point, layout.face)
            })
            // clone: the owned page id outlives the borrowed projected plane.
            .map(|plane| plane.page.clone())
    }

    /// The tappable plane under `point`: a neighbour face (`neighbourFace`)
    /// or the current New page slot, topmost first.
    pub(super) fn tap_target(
        layout: &CarouselLayout,
        planes: &[Plane],
        point: Point,
    ) -> Option<Plane> {
        if !layout.visuals.contains(point) {
            return None;
        }
        planes
            .iter()
            .rev()
            .find(|plane| plane.homography.inverse_contains(point, layout.face))
            .filter(|plane| plane.neighbour || (plane.new_page && plane.live))
            .cloned()
    }

    /// The pager's row: the cells' x positions, the chip strip's box and
    /// its scroll offset.
    pub(super) fn pager(&self, layout: &CarouselLayout) -> Pager {
        let chips = self.children.len().saturating_sub(FIRST_CHIP);
        let content = if chips == 0 {
            0.0
        } else {
            crate::audio::support::count_f32(chips) * (CELL + CELL_GAP) - CELL_GAP
        };
        // `width: Math.min(contentWidth, Math.max(26, root.width - 240))`.
        let strip_width = content.min((layout.size.width - 240.0).max(CELL));
        let group_width = 3.0 * CELL + strip_width + 3.0 * CELL_GAP;
        let mut x = if self.spec.pager_in_label_row {
            self.page_controls(layout).delete.x + DELETE_SIZE + PAGE_DELETE_GAP
        } else {
            layout.front.center_x() - group_width / 2.0
        };
        let y = if self.spec.pager_in_label_row {
            (layout.front.y - PAGE_CONTROL_CENTRE_OFFSET - CELL * 0.5).max(0.0)
        } else {
            layout.pager_y
        };
        let mut place = |width: f32| {
            let start = x;
            x += width + CELL_GAP;
            Point::new(start, y)
        };
        let previous = place(CELL);
        let strip = Rectangle::new(place(strip_width), Size::new(strip_width, CELL));
        let new_page = place(CELL);
        let next = Point::new(x, y);
        let group_right = next.x + CELL;
        let spacer = Point::new(group_right, y);
        let count = Point::new(group_right + COUNT_SPACER, y);
        // `positionViewAtIndex(currentIndex, ListView.Contain)`.
        let current = self.spec.carousel.pager_page();
        let current = self
            .spec
            .slots
            .iter()
            .position(|slot| slot.id == current)
            .filter(|index| *index < chips);
        let offset = current.map_or(0.0, |index| {
            let end = crate::audio::support::count_f32(index) * (CELL + CELL_GAP) + CELL;
            (end - strip_width).max(0.0)
        });
        Pager {
            previous,
            strip,
            new_page,
            next,
            spacer,
            count,
            offset,
        }
    }

    pub(super) fn page_controls_visible(&self) -> bool {
        self.spec.page_controls
            && !self.spec.front_hidden
            && !self.spec.carousel.is_moving()
            && !self.spec.carousel.new_page_current()
    }

    /// One bound for every plane's label, so a label keeps its text through
    /// a flight: the front header's room, and the room each side plane's
    /// label has inside the carousel's clip at its rest position, turned
    /// with that plane. While the side pages are hidden only the
    /// front label is drawn, so only the header bounds it.
    fn identifier_room(&self, layout: &CarouselLayout) -> f32 {
        let camera = ring_camera(layout);
        let pixels = caption_pixels(self.spec.skin);
        let label_row_width = if self.spec.pager_in_label_row {
            layout.size.width
        } else {
            layout.front.width
        };
        let mut header = identifier_room(
            label_row_width,
            page_move_width(self.spec.tokens, MOVE_EARLIER_LABEL),
            page_move_width(self.spec.tokens, MOVE_LATER_LABEL),
        );
        if self.spec.pager_in_label_row {
            let earlier = page_move_width(self.spec.tokens, MOVE_EARLIER_LABEL);
            let later = page_move_width(self.spec.tokens, MOVE_LATER_LABEL);
            header = header.min(
                (label_row_width
                    - earlier
                    - later
                    - self.pager_group_width(layout)
                    - DELETE_SIZE
                    - 3.0 * PAGE_DELETE_GAP)
                    .max(1.0),
            );
        }
        if !self.spec.side_pages {
            return header;
        }
        [-PAGE_RING_STEP, PAGE_RING_STEP]
            .into_iter()
            .filter_map(|theta| {
                let corners = camera.corners(theta, layout.face);
                let top_edge = [corners[0], corners[1]];
                // A side label centred outside the visuals is not drawn, so
                // it leaves the room to the labels that are: with the
                // editor and the actions panel both docked the side pages
                // reach past the canvas, and would elide every label away.
                let centre = label_centre(top_edge, pixels)?;
                label_in_clip(centre, layout.visuals)
                    .then(|| clip_room(centre, top_edge, layout.visuals))
            })
            .fold(header, f32::min)
    }

    pub(super) fn page_controls(&self, layout: &CarouselLayout) -> PageControls {
        let pixels = caption_pixels(self.spec.skin);
        let label = compose::elide_to(
            &ring_identifier(self.spec.slots, self.spec.carousel.pager_page()),
            pixels,
            self.identifier_room(layout),
        );
        let label_width = super::super::nodes::text_width(&label, pixels);
        let centre_y = layout.front.y - PAGE_CONTROL_CENTRE_OFFSET;
        let earlier_width = page_move_width(self.spec.tokens, MOVE_EARLIER_LABEL);
        let later_width = page_move_width(self.spec.tokens, MOVE_LATER_LABEL);
        let label_centre = self.label_centre_x(layout, label_width);
        let row_x = if self.spec.pager_in_label_row {
            0.0
        } else {
            layout.front.x
        };
        let row_width = if self.spec.pager_in_label_row {
            layout.size.width
        } else {
            layout.front.width
        };
        PageControls {
            earlier: Point::new(row_x, centre_y - PAGE_CONTROL_CELL * 0.5),
            delete: Point::new(
                label_centre + label_width * 0.5 + PAGE_DELETE_GAP,
                centre_y - DELETE_SIZE * 0.5,
            ),
            later: Point::new(
                row_x + row_width - later_width,
                centre_y - PAGE_CONTROL_CELL * 0.5,
            ),
            earlier_width,
            later_width,
        }
    }

    fn pager_group_width(&self, layout: &CarouselLayout) -> f32 {
        let chips = self.children.len().saturating_sub(FIRST_CHIP);
        let content = if chips == 0 {
            0.0
        } else {
            crate::audio::support::count_f32(chips) * (CELL + CELL_GAP) - CELL_GAP
        };
        let strip = content.min((layout.size.width - 240.0).max(CELL));
        3.0 * CELL + strip + 3.0 * CELL_GAP
    }

    fn label_centre_x(&self, layout: &CarouselLayout, label_width: f32) -> f32 {
        if self.spec.pager_in_label_row {
            page_move_width(self.spec.tokens, MOVE_EARLIER_LABEL)
                + PAGE_DELETE_GAP
                + label_width * 0.5
        } else {
            layout.front.center_x()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Pager {
    pub(super) previous: Point,
    pub(super) strip: Rectangle,
    pub(super) new_page: Point,
    pub(super) next: Point,
    pub(super) spacer: Point,
    pub(super) count: Point,
    pub(super) offset: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PageControls {
    pub(super) earlier: Point,
    pub(super) delete: Point,
    pub(super) later: Point,
    pub(super) earlier_width: f32,
    pub(super) later_width: f32,
}
