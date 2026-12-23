//! Carousel raster, outline and projected-plane painting helpers.

use super::*;

/// The warp key: the raster, the pose and the frame's accent.
pub(super) fn warp_key(
    raster: &FaceRaster,
    plane: &Plane,
    scale: f32,
    frame: &CarouselFrameStyle,
    frame_visible: bool,
    shade_color: iced::Color,
) -> (u64, [u32; 15]) {
    (
        raster.id(),
        [
            plane.projected.x.to_bits(),
            plane.projected.y.to_bits(),
            plane.projected.width.to_bits(),
            plane.theta.to_bits(),
            plane.accent.to_bits(),
            scale.to_bits(),
            u32::from(plane.new_page),
            // The frame border mixes these two: a skin change repaints.
            u32::from_le_bytes(shade_color.into_rgba8()),
            u32::from_le_bytes(frame.hold_edge.into_rgba8()),
            frame.edge_width.to_bits(),
            u32::from(frame_visible),
            plane.shade.to_bits(),
            u32::from_le_bytes(frame.edge.into_rgba8()),
            u32::from(plane.detailed),
            u32::from_le_bytes(frame.fill.into_rgba8()),
        ],
    )
}

pub(super) fn projected_texture_key(
    raster: &FaceRaster,
    homography: &Homography,
    scale: f32,
) -> (u64, [u64; 10]) {
    let mut geometry = [0_u64; 10];
    for (target, value) in geometry.iter_mut().zip(homography.0.into_iter().flatten()) {
        *target = value.to_bits();
    }
    geometry[9] = u64::from(scale.to_bits());
    (raster.id(), geometry)
}

pub(super) fn map_point(homography: &Homography, point: Point) -> Option<Point> {
    let (x, y) = homography.map(f64::from(point.x), f64::from(point.y))?;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "carousel coordinates are window-sized f32 values"
    )]
    Some(Point::new(x as f32, y as f32))
}

/// Reinforce the New-page ghost in screen space so all four dashed edges and
/// the plus survive the 60-degree side projection. The geometry still follows
/// the projected plane and participates in its back-to-front paint order.
pub(super) fn paint_new_page_ghost(
    frame: &mut Frame,
    plane: &Plane,
    ground: iced::Color,
    dash: DashStyle,
    plus_color: iced::Color,
    opacity: f32,
    paint_projected_plus: bool,
) {
    let ground = iced::Color {
        a: ground.a * opacity,
        ..ground
    };
    let outline = Path::new(|builder| {
        builder.move_to(plane.corners[0]);
        for point in plane.corners.iter().skip(1) {
            builder.line_to(*point);
        }
        builder.close();
    });
    frame.fill(&outline, ground);
    let color = iced::Color {
        a: dash.color.a * opacity,
        ..dash.color
    };
    if color.a <= 0.0 {
        return;
    }
    let segments = [dash.on.max(1.0), dash.off.max(0.0)];
    let mut stroke = CanvasStroke::default()
        .with_width(dash.width.max(2.0))
        .with_color(color);
    stroke.line_dash = LineDash {
        segments: &segments,
        offset: 0,
    };
    for (from, to) in plane
        .corners
        .iter()
        .copied()
        .zip(plane.corners.iter().copied().cycle().skip(1))
        .take(4)
    {
        frame.stroke(&Path::line(from, to), stroke);
    }

    let plus_color = iced::Color {
        a: plus_color.a * opacity,
        ..plus_color
    };
    if paint_projected_plus {
        let plus = CanvasStroke::default()
            .with_width(NEW_PAGE_GHOST_PLUS_WIDTH)
            .with_color(plus_color);
        for line in plane.plus {
            frame.stroke(&Path::line(line[0], line[1]), plus);
        }
    }
}

/// The skin's look for the screen-space outline pass: every slot's outline is the
/// key tile's frame colour at the plane's constant thin width, rounded at
/// the key radius. The settled raster may add the live current stroke.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct OutlineLook {
    pub(super) width: f32,
    pub(super) front_width: f32,
    pub(super) color: iced::Color,
    pub(super) current_width: f32,
    pub(super) current_color: iced::Color,
    pub(super) display_current_color: iced::Color,
    pub(super) drop_candidate_fill: iced::Color,
    pub(super) drop_hot_fill: iced::Color,
    pub(super) radius: f32,
}

impl OutlineLook {
    pub(super) fn of(skin: &Skin) -> Self {
        let key = skin.style().key_tile(skin);
        let display = skin
            .style()
            .strip_zone(skin, super::super::style::StripZoneState::default());
        Self {
            width: key.plane_width,
            front_width: key.frame.width,
            color: key.frame.color,
            current_width: key.current.width,
            current_color: key.current.color,
            display_current_color: display.current_divider,
            drop_candidate_fill: key.drop_candidate_fill,
            drop_hot_fill: key.drop_hot_fill,
            radius: skin.style().hero(skin).key_radius,
        }
    }

    /// Every value, for the outline cache's signature.
    pub(super) fn bits(self) -> [u32; 24] {
        [
            self.width,
            self.front_width,
            self.color.r,
            self.color.g,
            self.color.b,
            self.color.a,
            self.current_width,
            self.current_color.r,
            self.current_color.g,
            self.current_color.b,
            self.current_color.a,
            self.display_current_color.r,
            self.display_current_color.g,
            self.display_current_color.b,
            self.display_current_color.a,
            self.drop_candidate_fill.r,
            self.drop_candidate_fill.g,
            self.drop_candidate_fill.b,
            self.drop_candidate_fill.a,
            self.drop_hot_fill.r,
            self.drop_hot_fill.g,
            self.drop_hot_fill.b,
            self.drop_hot_fill.a,
            self.radius,
        ]
        .map(f32::to_bits)
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the settled raster copies the live controls' exact quad decorations"
)]
pub(super) fn paint_front_affordances(
    renderer: &mut iced::Renderer,
    plane: &Plane,
    outlines: &PlaneOutlines,
    page: Size,
    look: OutlineLook,
    current: Option<CurrentOutline>,
    opacity: f32,
    drops: &[RasterDropAffordance],
) {
    let scale_x = if page.width > 0.0 {
        plane.local_size.width / page.width
    } else {
        1.0
    };
    let scale_y = if page.height > 0.0 {
        plane.local_size.height / page.height
    } else {
        1.0
    };
    let scale = scale_x.min(scale_y);
    let map_rect = |rectangle: Rectangle| {
        plane.homography.map_rect(Rectangle::new(
            Point::new(rectangle.x * scale_x, rectangle.y * scale_y),
            Size::new(rectangle.width * scale_x, rectangle.height * scale_y),
        ))
    };
    for drop in drops {
        paint_front_drop(renderer, outlines, drop, opacity, look, &map_rect);
    }
    let mut marked = current.into_iter().collect::<Vec<_>>();
    marked.extend(
        drops
            .iter()
            .filter(|drop| drop.hot && Some(drop.control) != current)
            .map(|drop| drop.control),
    );
    for control in marked {
        paint_front_current(renderer, outlines, control, opacity, look, scale, &map_rect);
    }
}

pub(super) fn paint_front_drop(
    renderer: &mut iced::Renderer,
    outlines: &PlaneOutlines,
    drop: &RasterDropAffordance,
    opacity: f32,
    look: OutlineLook,
    map_rect: &impl Fn(Rectangle) -> Option<Rectangle>,
) {
    let color = if drop.hot {
        look.drop_hot_fill
    } else {
        look.drop_candidate_fill
    };
    let (bounds, corners) = match drop.control {
        CurrentOutline::Key(index) => {
            let Some(bounds) = outlines.keys.get(index).copied() else {
                return;
            };
            (bounds, iced::border::Radius::from(look.radius))
        }
        CurrentOutline::Infobar => {
            let Some(bounds) = outlines.info_bar else {
                return;
            };
            (bounds, iced::border::Radius::from(look.radius))
        }
        CurrentOutline::Dial(index) => {
            let Some((display, dividers)) = outlines.strip.as_ref() else {
                return;
            };
            if index > dividers.len() {
                return;
            }
            let left = index
                .checked_sub(1)
                .and_then(|previous| dividers.get(previous))
                .copied()
                .unwrap_or(display.x);
            let right = dividers
                .get(index)
                .copied()
                .unwrap_or(display.x + display.width);
            let last = index == dividers.len();
            (
                Rectangle::new(
                    Point::new(left, display.y),
                    Size::new(right - left, display.height),
                ),
                iced::border::Radius {
                    top_left: if index == 0 { look.radius } else { 0.0 },
                    top_right: if last { look.radius } else { 0.0 },
                    bottom_right: if last { look.radius } else { 0.0 },
                    bottom_left: if index == 0 { look.radius } else { 0.0 },
                },
            )
        }
        CurrentOutline::TouchStrip => return,
    };
    let Some(bounds) = map_rect(bounds) else {
        return;
    };
    super::super::style::paint_opacity(
        renderer,
        bounds,
        &Decoration::fill(Target::Whole, crate::om::control::Paint::Fixed(color)).corners(corners),
        opacity,
    );
}

#[expect(
    clippy::too_many_lines,
    reason = "the exact live decoration needs the recorded control, projection and look"
)]
pub(super) fn paint_front_current(
    renderer: &mut iced::Renderer,
    outlines: &PlaneOutlines,
    current: CurrentOutline,
    opacity: f32,
    look: OutlineLook,
    scale: f32,
    map_rect: &impl Fn(Rectangle) -> Option<Rectangle>,
) {
    let paint_outline = |renderer: &mut iced::Renderer, bounds: Rectangle, color: iced::Color| {
        let stroke = crate::style::Stroke::new(look.current_width, color);
        let (quad, outline) = super::super::style::outline_quad(bounds, stroke, look.radius);
        super::super::style::paint_opacity(renderer, quad, &outline, opacity);
    };
    match current {
        CurrentOutline::Key(index) => {
            if let Some(bounds) = outlines.keys.get(index).copied().and_then(map_rect) {
                paint_outline(renderer, bounds, look.current_color);
            }
        }
        CurrentOutline::Infobar => {
            if let Some(bounds) = outlines.info_bar.and_then(map_rect) {
                paint_outline(renderer, bounds, look.current_color);
            }
        }
        CurrentOutline::TouchStrip => {
            let Some((display, dividers)) = &outlines.strip else {
                return;
            };
            let Some(bounds) = map_rect(*display) else {
                return;
            };
            paint_outline(renderer, bounds, look.current_color);
            let divider = Decoration::fill(
                Target::Whole,
                crate::om::control::Paint::Fixed(look.display_current_color),
            );
            for x in dividers {
                if let Some(line) = map_rect(Rectangle::new(
                    Point::new(*x - look.current_width * 0.5 / scale, display.y),
                    Size::new(look.current_width / scale, display.height),
                )) {
                    super::super::style::paint_opacity(renderer, line, &divider, opacity);
                }
            }
        }
        CurrentOutline::Dial(index) => {
            if let Some((display, dividers)) = &outlines.strip {
                if index > dividers.len() {
                    return;
                }
                let Some(panel) = map_rect(*display) else {
                    return;
                };
                let left = index
                    .checked_sub(1)
                    .and_then(|previous| dividers.get(previous))
                    .copied()
                    .unwrap_or(display.x);
                let right = dividers
                    .get(index)
                    .copied()
                    .unwrap_or(display.x + display.width);
                let Some(column) = map_rect(Rectangle::new(
                    Point::new(left, display.y),
                    Size::new(right - left, display.height),
                )) else {
                    return;
                };
                let panel_quad = panel.expand(look.current_width - super::super::style::FACE_INSET);
                let half = look.current_width * 0.5;
                let clip_left = if index == 0 {
                    panel_quad.x
                } else {
                    column.x - half
                };
                let clip_right = if index == dividers.len() {
                    panel_quad.x + panel_quad.width
                } else {
                    column.x + column.width + half
                };
                let clip = Rectangle::new(
                    Point::new(clip_left, panel_quad.y),
                    Size::new(clip_right - clip_left, panel_quad.height),
                );
                renderer.with_layer(clip, |renderer| {
                    paint_outline(renderer, panel, look.current_color);
                    let divider = Decoration::fill(
                        Target::Whole,
                        crate::om::control::Paint::Fixed(look.display_current_color),
                    );
                    for x in [
                        index.checked_sub(1).and_then(|i| dividers.get(i)),
                        dividers.get(index),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        if let Some(line) = map_rect(Rectangle::new(
                            Point::new(*x - look.current_width * 0.5 / scale, display.y),
                            Size::new(look.current_width / scale, display.height),
                        )) {
                            super::super::style::paint_opacity(renderer, line, &divider, opacity);
                        }
                    }
                });
            } else if let Some(bounds) = outlines.dials.get(index).copied().and_then(map_rect) {
                let stroke = crate::style::Stroke::new(look.current_width, look.current_color);
                super::super::style::paint_opacity(
                    renderer,
                    bounds,
                    &Decoration::empty(Target::Whole)
                        .border(stroke.width, stroke.color)
                        .radius(bounds.width * 0.5),
                    opacity,
                );
            }
        }
    }
}

/// Strokes a face's recorded outlines along the plane's projected edges in
/// screen pixels: every key's rounded box, the strip box
/// and its dividers, and Neo's Infobar window, all in the frame colour at
/// the plane's opacity.
///
/// The outlines are in the coordinates of the raster's `page`. A raster
/// composed for another face size (held across a window resize until the
/// recompose for the new size lands) is warped onto the plane scaled, so
/// its outlines are scaled by the same factor to stay on its pixels.
#[expect(
    clippy::too_many_arguments,
    reason = "one cached pass receives the projected plane and every live overlay input"
)]
pub(super) fn paint_plane_outlines(
    frame: &mut Frame,
    plane: &Plane,
    outlines: &PlaneOutlines,
    page: Size,
    opacity: f32,
    look: OutlineLook,
    current: Option<CurrentOutline>,
    affordances_alpha: f32,
    landing_morph: bool,
    drops: &[RasterDropAffordance],
) {
    let scale_x = if page.width > 0.0 {
        plane.local_size.width / page.width
    } else {
        1.0
    };
    let scale_y = if page.height > 0.0 {
        plane.local_size.height / page.height
    } else {
        1.0
    };
    let to_plane = |point: Point| Point::new(point.x * scale_x, point.y * scale_y);
    let to_plane_rect = |rect: Rectangle| {
        Rectangle::new(
            to_plane(rect.position()),
            Size::new(rect.width * scale_x, rect.height * scale_y),
        )
    };
    let stroke = CanvasStroke::default()
        .with_width(look.width)
        .with_color(iced::Color {
            a: look.color.a * opacity,
            ..look.color
        });
    let rounded = |rect: Rectangle| -> Option<Path> {
        let rect = to_plane_rect(rect);
        let radius = look.radius * scale_x.min(scale_y);
        let (rect, radius) = if plane.live {
            super::super::style::outline_centre(rect, look.width, radius)
        } else {
            (rect, radius)
        };
        let points = tessellate_rounded_rect(rect, radius)
            .into_iter()
            .map(|point| map_point(&plane.homography, point))
            .collect::<Option<Vec<_>>>()?;
        let (first, trailing_points) = points.split_first()?;
        Some(Path::new(|builder| {
            builder.move_to(*first);
            for point in trailing_points {
                builder.line_to(*point);
            }
            builder.close();
        }))
    };
    for rect in outlines
        .keys
        .iter()
        .chain(outlines.strip.as_ref().map(|(display, _)| display))
        .chain(&outlines.info_bar)
    {
        if let Some(path) = rounded(*rect) {
            frame.stroke(&path, stroke);
        }
    }
    if let Some((display, dividers)) = &outlines.strip {
        for x in dividers {
            if let (Some(top), Some(bottom)) = (
                map_point(&plane.homography, to_plane(Point::new(*x, display.y))),
                map_point(
                    &plane.homography,
                    to_plane(Point::new(*x, display.y + display.height)),
                ),
            ) {
                frame.stroke(&Path::line(top, bottom), stroke);
            }
        }
    }
    let overlay_opacity = if plane.live { 1.0 } else { opacity };
    paint_drop_affordances(frame, plane, outlines, page, overlay_opacity, look, drops);
    paint_current_outline(
        frame,
        plane,
        outlines,
        page,
        overlay_opacity,
        look,
        current,
        affordances_alpha,
        landing_morph,
    );
    for hot in drops.iter().filter(|drop| drop.hot) {
        if Some(hot.control) != current {
            paint_current_outline(
                frame,
                plane,
                outlines,
                page,
                overlay_opacity,
                look,
                Some(hot.control),
                affordances_alpha,
                landing_morph,
            );
        }
    }
}

pub(super) fn paint_drop_affordances(
    frame: &mut Frame,
    plane: &Plane,
    outlines: &PlaneOutlines,
    page: Size,
    opacity: f32,
    look: OutlineLook,
    drops: &[RasterDropAffordance],
) {
    for drop in drops {
        let Some((points, _)) = current_outline_geometry(
            outlines,
            drop.control,
            page,
            plane.local_size,
            look.current_width,
            look.radius,
        ) else {
            continue;
        };
        if matches!(drop.control, CurrentOutline::Dial(_)) && outlines.strip.is_none() {
            continue;
        }
        let Some(path) = projected_path(&plane.homography, points) else {
            continue;
        };
        let mut color = if drop.hot {
            look.drop_hot_fill
        } else {
            look.drop_candidate_fill
        };
        color.a *= opacity;
        frame.fill(&path, color);
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the current overlay shares the plane, recorded control and live transition state"
)]
pub(super) fn paint_current_outline(
    frame: &mut Frame,
    plane: &Plane,
    outlines: &PlaneOutlines,
    page: Size,
    opacity: f32,
    look: OutlineLook,
    current: Option<CurrentOutline>,
    affordances_alpha: f32,
    landing_morph: bool,
) {
    let Some(current) = current else {
        return;
    };
    let Some((color, divider_color)) = current_outline_color(
        look,
        current,
        opacity,
        affordances_alpha,
        landing_morph,
        outlines.strip.is_some(),
    ) else {
        return;
    };
    let Some((points, dividers)) = current_outline_geometry(
        outlines,
        current,
        page,
        plane.local_size,
        look.current_width,
        look.radius,
    ) else {
        return;
    };
    let Some(path) = projected_path(&plane.homography, points) else {
        return;
    };
    let stroke = CanvasStroke::default()
        .with_width(look.current_width)
        .with_color(color);
    frame.stroke(&path, stroke);
    let divider = CanvasStroke::default()
        .with_width(look.current_width)
        .with_color(divider_color);
    for [from, to] in dividers {
        if let (Some(from), Some(to)) = (
            map_point(&plane.homography, from),
            map_point(&plane.homography, to),
        ) {
            frame.stroke(&Path::line(from, to), divider);
        }
    }
}

pub(super) fn current_outline_color(
    look: OutlineLook,
    current: CurrentOutline,
    opacity: f32,
    affordances_alpha: f32,
    landing_morph: bool,
    has_touch_display: bool,
) -> Option<(iced::Color, iced::Color)> {
    if landing_morph
        && has_touch_display
        && matches!(
            current,
            CurrentOutline::TouchStrip | CurrentOutline::Dial(_)
        )
    {
        return None;
    }
    let display_mark = matches!(
        current,
        CurrentOutline::Infobar | CurrentOutline::TouchStrip
    ) || has_touch_display && matches!(current, CurrentOutline::Dial(_));
    // The outline lies on the chassis; dividers lie inside the display.
    let mut color = look.current_color;
    let mut divider = if display_mark {
        look.display_current_color
    } else {
        look.current_color
    };
    let alpha = if landing_morph && matches!(current, CurrentOutline::Key(_)) {
        color = super::super::hero::landing_edge(look.color, look.current_color, affordances_alpha);
        opacity
    } else {
        opacity * affordances_alpha
    };
    color.a *= alpha;
    divider.a *= alpha;
    Some((color, divider))
}

pub(super) fn projected_path(homography: &Homography, points: Vec<Point>) -> Option<Path> {
    let points = points
        .into_iter()
        .map(|point| map_point(homography, point))
        .collect::<Option<Vec<_>>>()?;
    let (first, rest) = points.split_first()?;
    Some(Path::new(|builder| {
        builder.move_to(*first);
        for point in rest {
            builder.line_to(*point);
        }
        builder.close();
    }))
}

pub(super) type CurrentOutlineGeometry = (Vec<Point>, Vec<[Point; 2]>);

pub(super) fn current_outline_geometry(
    outlines: &PlaneOutlines,
    current: CurrentOutline,
    page: Size,
    plane: Size,
    width: f32,
    radius: f32,
) -> Option<CurrentOutlineGeometry> {
    let scale_x = if page.width > 0.0 {
        plane.width / page.width
    } else {
        1.0
    };
    let scale_y = if page.height > 0.0 {
        plane.height / page.height
    } else {
        1.0
    };
    let scale = scale_x.min(scale_y);
    let point = |point: Point| Point::new(point.x * scale_x, point.y * scale_y);
    let rectangle = |rectangle: Rectangle| {
        Rectangle::new(
            point(rectangle.position()),
            Size::new(rectangle.width * scale_x, rectangle.height * scale_y),
        )
    };
    let rounded = |bounds: Rectangle| {
        let (centre, centre_radius) =
            super::super::style::outline_centre(rectangle(bounds), width, radius * scale);
        tessellate_current_rect(centre, centre_radius)
    };
    match current {
        CurrentOutline::Key(index) => Some((rounded(*outlines.keys.get(index)?), Vec::new())),
        CurrentOutline::Infobar => Some((rounded(outlines.info_bar?), Vec::new())),
        CurrentOutline::TouchStrip => {
            let (display, dividers) = outlines.strip.as_ref()?;
            let lines = dividers
                .iter()
                .map(|x| {
                    [
                        point(Point::new(*x, display.y)),
                        point(Point::new(*x, display.y + display.height)),
                    ]
                })
                .collect();
            Some((rounded(*display), lines))
        }
        CurrentOutline::Dial(index) => {
            if let Some((display, dividers)) = &outlines.strip {
                if index > dividers.len() {
                    return None;
                }
                let display = rectangle(*display);
                let left = index
                    .checked_sub(1)
                    .and_then(|previous| dividers.get(previous))
                    .map_or(display.x, |x| x * scale_x);
                let right = dividers
                    .get(index)
                    .map_or(display.x + display.width, |x| x * scale_x);
                if left >= right || left < display.x || right > display.x + display.width {
                    return None;
                }
                let (centre, centre_radius) =
                    super::super::style::outline_centre(display, width, radius * scale);
                let zone = Rectangle::new(
                    Point::new(left, centre.y),
                    Size::new(right - left, centre.height),
                );
                let mut lines = Vec::new();
                if index > 0 {
                    lines.push([
                        Point::new(left, display.y),
                        Point::new(left, display.y + display.height),
                    ]);
                }
                if index < dividers.len() {
                    lines.push([
                        Point::new(right, display.y),
                        Point::new(right, display.y + display.height),
                    ]);
                }
                return Some((
                    strip_zone_outline(zone, centre_radius, index == 0, index == dividers.len()),
                    lines,
                ));
            }
            let dial = rectangle(*outlines.dials.get(index)?);
            Some((
                tessellate_circle(
                    dial.center(),
                    (dial.width.min(dial.height) * 0.5 - width * 0.5).max(0.0),
                    2.0,
                ),
                Vec::new(),
            ))
        }
    }
}

/// Tessellate from one shared quarter-circle so opposite landing-morph
/// corners remain exact reflections after the control is scaled to its plane.
pub(super) fn tessellate_current_rect(rectangle: Rectangle, radius: f32) -> Vec<Point> {
    let radius = radius
        .max(0.0)
        .min(rectangle.width * 0.5)
        .min(rectangle.height * 0.5);
    let left = rectangle.x;
    let top = rectangle.y;
    let right = rectangle.x + rectangle.width;
    let bottom = rectangle.y + rectangle.height;
    let mut quarter = Vec::with_capacity(ROUNDED_CORNER_SEGMENTS + 1);
    for segment in 0..=ROUNDED_CORNER_SEGMENTS {
        #[expect(
            clippy::cast_precision_loss,
            reason = "the fixed eight-segment corner is exactly representable enough"
        )]
        let angle = segment as f32 / ROUNDED_CORNER_SEGMENTS as f32 * 0.5 * PI;
        quarter.push((radius * angle.cos(), radius * angle.sin()));
    }
    let mut points = Vec::with_capacity(4 * (ROUNDED_CORNER_SEGMENTS + 1));
    points.extend(
        quarter
            .iter()
            .map(|(x, y)| Point::new(left + radius - x, top + radius - y)),
    );
    points.extend(
        quarter
            .iter()
            .map(|(x, y)| Point::new(right - radius + y, top + radius - x)),
    );
    points.extend(
        quarter
            .iter()
            .map(|(x, y)| Point::new(right - radius + x, bottom - radius + y)),
    );
    points.extend(
        quarter
            .iter()
            .map(|(x, y)| Point::new(left + radius - y, bottom - radius + x)),
    );
    points
}

pub(super) fn strip_zone_outline(
    rectangle: Rectangle,
    radius: f32,
    round_left: bool,
    round_right: bool,
) -> Vec<Point> {
    let radius = radius
        .max(0.0)
        .min(rectangle.width * 0.5)
        .min(rectangle.height * 0.5);
    let corners = [
        (
            Point::new(rectangle.x + radius, rectangle.y + radius),
            PI,
            1.5 * PI,
            round_left,
            Point::new(rectangle.x, rectangle.y),
        ),
        (
            Point::new(rectangle.x + rectangle.width - radius, rectangle.y + radius),
            1.5 * PI,
            2.0 * PI,
            round_right,
            Point::new(rectangle.x + rectangle.width, rectangle.y),
        ),
        (
            Point::new(
                rectangle.x + rectangle.width - radius,
                rectangle.y + rectangle.height - radius,
            ),
            0.0,
            0.5 * PI,
            round_right,
            Point::new(
                rectangle.x + rectangle.width,
                rectangle.y + rectangle.height,
            ),
        ),
        (
            Point::new(
                rectangle.x + radius,
                rectangle.y + rectangle.height - radius,
            ),
            0.5 * PI,
            PI,
            round_left,
            Point::new(rectangle.x, rectangle.y + rectangle.height),
        ),
    ];
    let mut points = Vec::with_capacity(4 * (ROUNDED_CORNER_SEGMENTS + 1));
    for (centre, start, end, rounded, square) in corners {
        if !rounded || radius == 0.0 {
            points.push(square);
            continue;
        }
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

#[expect(
    clippy::too_many_arguments,
    reason = "one projected chassis carries its geometry, palette and opacity"
)]
pub(super) fn paint_plane_chassis(
    frame: &mut Frame,
    plane: &Plane,
    corner_radius: f32,
    fill: iced::Color,
    edge: iced::Color,
    shade: iced::Color,
    edge_width: f32,
    opacity: f32,
) {
    let local = Rectangle::with_size(plane.local_size);
    let points = tessellate_rounded_rect(local, corner_radius)
        .into_iter()
        .filter_map(|point| map_point(&plane.homography, point))
        .collect::<Vec<_>>();
    let path = Path::new(|builder| {
        let mut points = points.iter();
        if let Some(first) = points.next() {
            builder.move_to(*first);
        }
        for point in points {
            builder.line_to(*point);
        }
        builder.close();
    });
    frame.fill(
        &path,
        iced::Color {
            a: fill.a * opacity,
            ..fill
        },
    );
    frame.fill(
        &path,
        iced::Color {
            a: shade.a * opacity * plane.shade,
            ..shade
        },
    );
    frame.stroke(
        &path,
        CanvasStroke::default()
            .with_width(edge_width)
            .with_color(iced::Color {
                a: edge.a * opacity,
                ..edge
            }),
    );
}

pub(super) fn paint_plane_dial_fills(
    frame: &mut Frame,
    plane: &Plane,
    dials: &[DialGeometry],
    fill: iced::Color,
    opacity: f32,
) {
    for dial in dials {
        let points = tessellate_circle(dial.centre, dial.radius, 2.0)
            .into_iter()
            .filter_map(|point| map_point(&plane.homography, point))
            .collect::<Vec<_>>();
        let path = Path::new(|builder| {
            let mut points = points.iter();
            if let Some(first) = points.next() {
                builder.move_to(*first);
            }
            for point in points {
                builder.line_to(*point);
            }
            builder.close();
        });
        frame.fill(
            &path,
            iced::Color {
                a: fill.a * opacity,
                ..fill
            },
        );
    }
}
