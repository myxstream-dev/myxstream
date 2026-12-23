//! Animated hero canvas painting.

use super::setup::{draw_face_bands, fade, mix, mix_color, rounded_path};
use super::{
    DIAL_EDGE_WIDTH, DIAL_LABEL_MIN, DIAL_LABEL_SCALE, DIAL_POINTER_WIDTH, DeckHero, DeckHeroKind,
    Frame, Geometry, HeroLayer, HeroPreview, LANDING_LABEL_INK, Path, Pixels, Point, Rectangle,
    Size, Stroke, canvas, deck_geometry, hero_layout, mouse, transition_layout, zone_divider_xs,
};

impl<Message> canvas::Program<Message> for DeckHero<'_> {
    type State = ();

    #[expect(
        clippy::too_many_lines,
        reason = "one bounded 3×2–8×4 physical-deck drawing"
    )]
    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let style = self.skin.style().hero(self.skin);
        let wash = self.wash.unwrap_or(style.ripple);
        // Inside a chassis only the device-face colours
        // and the wash are painted, so a light theme never lights a key.
        let device = self
            .device_faces
            .unwrap_or_else(|| self.skin.device_faces());
        let preview_fraction = self.preview_fraction;
        let face_opacity = self.opacity * self.face_opacity;
        // Canvas geometry is local to the frame. `bounds` carries the
        // widget's position in the parent layout, so only its size belongs
        // in the drawing coordinate space.
        let local_bounds = Rectangle::new(Point::ORIGIN, bounds.size());
        let target_body = self.chassis.unwrap_or_else(|| {
            let from = hero_layout(self.from, local_bounds).body;
            let to = hero_layout(self.to, local_bounds).body;
            Rectangle::new(
                Point::new(mix(from.x, to.x, self.morph), mix(from.y, to.y, self.morph)),
                Size::new(
                    mix(from.width, to.width, self.morph),
                    mix(from.height, to.height, self.morph),
                ),
            )
        });
        let layout = transition_layout(self.from, self.to, target_body, self.morph);
        let endpoint_opacity = layout.controls_opacity;
        let affordances_opacity = self.raster_affordances_alpha.unwrap_or(face_opacity);
        let edges_only = matches!(self.layer, HeroLayer::Edges { .. });
        let faces_only = matches!(self.layer, HeroLayer::Faces { .. });
        let dials_only = matches!(self.layer, HeroLayer::Edges { dials_only: true });
        let face_overlay_info_bar = matches!(self.layer, HeroLayer::Faces { info_bar: true });
        let mut frame = Frame::new(renderer, bounds.size());
        let mut key_faces = Frame::new(renderer, bounds.size());
        let mut key_overlays = Frame::new(renderer, bounds.size());
        let raster_look = self.raster_affordances_alpha.is_some();
        let body_radius = if raster_look {
            deck_geometry(self.to, layout.body.width).map_or(style.chassis_radius, |geometry| {
                geometry.chassis_corner_radius
            })
        } else {
            style.chassis_radius
        };
        let body = rounded_path(layout.body, body_radius, raster_look);
        // Two gates. The device fill (chassis ground) follows the live plate
        // from Progress on; the dials keep the wash until the workbench
        // itself (the keys and panel wear the slot frame throughout).
        let device_fill = matches!(
            self.preview,
            HeroPreview::Progress | HeroPreview::Ready | HeroPreview::Workbench
        ) || self.chassis_blend.is_some();
        let device_edge = self.preview == HeroPreview::Workbench;
        // Every key and the panel wear the resting slot frame at every stage, its
        // width and colour; the wash is a fill only.
        let outline = self.skin.style().key_tile(self.skin).frame;
        let outline_width = outline.width;
        let body_fill = if let Some(chassis_blend) = self.chassis_blend {
            mix_color(style.chassis, device.chassis, chassis_blend)
        } else if device_fill {
            mix_color(
                style.chassis,
                device.chassis,
                preview_fraction * self.device_fill,
            )
        } else {
            style.chassis
        };
        let chooser_body_edge = fade(wash, 0.75);
        let chassis_blend = self.chassis_blend.unwrap_or(0.0);
        let (body_edge_width, body_edge_color, body_edge) =
            if raster_look && self.preview == HeroPreview::Workbench {
                let width = self.skin.style().key_tile(self.skin).plane_width;
                (
                    width,
                    style.chassis_edge,
                    rounded_path(
                        layout.body.expand(width * 0.5),
                        body_radius + width * 0.5,
                        true,
                    ),
                )
            } else {
                (
                    mix(
                        style.carousel_edge_width,
                        style.chassis_edge_width,
                        chassis_blend,
                    ),
                    mix_color(chooser_body_edge, style.chassis_edge, chassis_blend),
                    body.clone(), // clone: the fill and edge geometries share one immutable path.
                )
            };
        if !edges_only && !faces_only {
            frame.fill(&body, fade(body_fill, self.opacity));
        }
        if !dials_only && !faces_only {
            frame.stroke(
                &body_edge,
                Stroke::default()
                    .with_width(body_edge_width)
                    .with_color(fade(body_edge_color, self.opacity)),
            );
        }
        for (index, key_layout) in layout.keys.iter().enumerate() {
            if faces_only && !self.face_overlay_keys.get(index).copied().unwrap_or(false) {
                continue;
            }
            let opacity = key_layout.opacity;
            let side = key_layout.bounds.width.min(key_layout.bounds.height);
            let key_bounds = if faces_only {
                key_layout.bounds.shrink(1.0)
            } else {
                key_layout.bounds
            };
            let paint_radius = if faces_only {
                (style.key_radius - 1.0).max(0.0)
            } else {
                style.key_radius
            };
            let key = rounded_path(key_bounds, paint_radius, raster_look);
            // The Pedal has nothing to light, so its
            // chooser state is outlined (the wash stroke below) over the
            // chassis fill, with no fill and no wave, through the glides and
            // Configure as in the ring.
            let chooser_fill = if self.to == DeckHeroKind::Pedal {
                body_fill
            } else {
                fade(wash, self.wave.clamp(0.72, 1.0))
            };
            let target_fill = match self.preview {
                HeroPreview::Audio { keys, .. } if index < keys => fade(wash, 0.55),
                HeroPreview::None => chooser_fill,
                _ => device.key,
            };
            let fill = fade(
                mix_color(chooser_fill, target_fill, preview_fraction),
                opacity * face_opacity,
            );
            if !edges_only {
                frame.fill(&key, fill);
            }
            if matches!(
                self.preview,
                HeroPreview::Progress | HeroPreview::Ready | HeroPreview::Workbench
            ) && let Some(Some(face)) = self.live_faces.get(index)
            {
                let face_bounds = key_layout.bounds.shrink(1.0);
                draw_face_bands(&mut key_faces, face, face_bounds, opacity * face_opacity);
                // The image primitive is square. Mask its corners with the
                // device chassis, then restore the rounded key edge in a
                // later geometry layer.
                let mask = Path::new(|path| {
                    path.rectangle(key_bounds.position(), key_bounds.size());
                    path.rounded_rectangle(
                        key_bounds.position(),
                        key_bounds.size(),
                        iced::border::Radius::from(paint_radius),
                    );
                });
                key_overlays.fill(
                    &mask,
                    canvas::Fill {
                        style: canvas::Style::Solid(fade(body_fill, opacity * face_opacity)),
                        rule: canvas::fill::Rule::EvenOdd,
                    },
                );
            }
            let (edge_box, edge_radius) = super::super::style::outline_centre(
                key_layout.bounds,
                outline_width,
                style.key_radius,
            );
            if !dials_only && !faces_only {
                key_overlays.stroke(
                    &rounded_path(edge_box, edge_radius, raster_look),
                    Stroke::default()
                        .with_width(outline_width)
                        .with_color(fade(outline.color, opacity * affordances_opacity)),
                );
            }
            if !faces_only
                && let Some((pressed, fraction)) =
                    self.ripple.filter(|(pressed, _)| *pressed == index)
            {
                let _ = pressed;
                let center = key_layout.bounds.center();
                let ring = Path::circle(center, side * mix(0.15, 0.7, fraction));
                key_overlays.stroke(
                    &ring,
                    Stroke::default()
                        .with_width(style.ripple_width)
                        .with_color(fade(wash, (1.0 - fraction) * opacity * face_opacity)),
                );
            }
            if !faces_only && self.preview == HeroPreview::Import && index == 0 {
                key_overlays.fill_text(canvas::Text {
                    content: "?".to_owned(),
                    position: key_layout.bounds.center(),
                    color: fade(device.ink, opacity * preview_fraction * face_opacity),
                    size: Pixels(side * 0.42),
                    align_x: iced::widget::text::Alignment::Center,
                    align_y: iced::alignment::Vertical::Center,
                    ..canvas::Text::default()
                });
            }
        }

        if let Some(strip) = layout.strip.filter(|_| endpoint_opacity > 0.0) {
            if faces_only && layout.dials.is_empty() && !face_overlay_info_bar {
                // The Neo display has no changed face region in this layer.
            } else {
                let display = rounded_path(strip, style.key_radius, raster_look);
                let chooser_strip = fade(wash, 0.22);
                // An assigned dial's segment carries the wash
                // at the key tiles' 0.55 fade, the rest keeps the strip ground;
                // a deck with no dials (the Neo window) carries it whole while
                // keys are assigned.
                let assigned = match self.preview {
                    HeroPreview::Audio { keys, .. } if layout.dials.is_empty() => {
                        usize::from(keys > 0)
                    }
                    HeroPreview::Audio { dials, .. } => dials.min(layout.dials.len()),
                    _ => 0,
                };
                let segments = layout.dials.len().max(1);
                let target_strip = if layout.dials.is_empty() && assigned > 0 {
                    fade(wash, 0.55)
                } else {
                    device.strip
                };
                if !edges_only && !faces_only {
                    frame.fill(
                        &display,
                        fade(
                            mix_color(chooser_strip, target_strip, preview_fraction),
                            endpoint_opacity
                                * if raster_look {
                                    face_opacity
                                } else {
                                    affordances_opacity
                                },
                        ),
                    );
                }
                if !edges_only && !faces_only && !layout.dials.is_empty() && assigned > 0 {
                    let mut edges = vec![strip.x];
                    edges.extend(zone_divider_xs(strip, segments));
                    edges.push(strip.x + strip.width);
                    for (index, zone) in edges.windows(2).enumerate().take(assigned) {
                        if let [left, right] = zone {
                            // The display's rounded corners bound the outer
                            // segments' fills.
                            let outer_left = if index == 0 { style.key_radius } else { 0.0 };
                            let outer_right = if index + 1 == segments {
                                style.key_radius
                            } else {
                                0.0
                            };
                            let segment = Path::rounded_rectangle(
                                Point::new(*left, strip.y),
                                Size::new(right - left, strip.height),
                                iced::border::Radius {
                                    top_left: outer_left,
                                    top_right: outer_right,
                                    bottom_right: outer_right,
                                    bottom_left: outer_left,
                                },
                            );
                            frame.fill(
                                &segment,
                                fade(
                                    mix_color(chooser_strip, fade(wash, 0.55), preview_fraction),
                                    endpoint_opacity * face_opacity,
                                ),
                            );
                        }
                    }
                }
                let zoned = matches!(
                    self.preview,
                    HeroPreview::Progress | HeroPreview::Ready | HeroPreview::Workbench
                );
                // The segment dividers show while dials are assigned.
                let divided = (zoned
                    && (self.preview != HeroPreview::Workbench
                        || self.raster_affordances_alpha.is_some()))
                    || (!layout.dials.is_empty() && assigned > 0);
                if faces_only && !layout.dials.is_empty() {
                    let zone_height =
                        crate::audio::support::round_ties_up_f32(strip.height).max(1.0);
                    let mut edges = vec![strip.x];
                    edges.extend(zone_divider_xs(strip, self.live_strip_faces.len()));
                    edges.push(strip.x + strip.width);
                    for (index, (face, zone)) in self
                        .live_strip_faces
                        .iter()
                        .zip(edges.windows(2))
                        .enumerate()
                    {
                        if !self.face_overlay_zones.get(index).copied().unwrap_or(false) {
                            continue;
                        }
                        let [left, right] = zone else { continue };
                        let zone = Rectangle::new(
                            Point::new(*left, strip.y),
                            Size::new(right - left, zone_height),
                        );
                        let face_bounds = super::super::strip::zone_face_bounds(zone);
                        frame.fill(
                            &Path::rectangle(face_bounds.position(), face_bounds.size()),
                            fade(target_strip, endpoint_opacity * face_opacity),
                        );
                        if let Some(face) = face {
                            draw_face_bands(
                                &mut key_faces,
                                face,
                                face_bounds,
                                endpoint_opacity * face_opacity,
                            );
                        }
                    }
                } else if layout.dials.is_empty()
                    && matches!(
                        self.preview,
                        HeroPreview::Progress | HeroPreview::Ready | HeroPreview::Workbench
                    )
                {
                    if faces_only {
                        frame.fill(
                            &Path::rectangle(strip.position(), strip.size()),
                            fade(target_strip, endpoint_opacity * face_opacity),
                        );
                    }
                    if let Some(face) = self.live_info_bar_face {
                        draw_face_bands(
                            &mut key_faces,
                            face,
                            strip,
                            endpoint_opacity * face_opacity,
                        );
                    }
                } else if zoned && !self.live_strip_faces.is_empty() {
                    // The live strip's zones (rounded edges and display height,
                    // `StripGeometry::new`) and its face inset, so the faces hand
                    // over unchanged at 440 ms.
                    let zone_height =
                        crate::audio::support::round_ties_up_f32(strip.height).max(1.0);
                    let mut edges = vec![strip.x];
                    edges.extend(zone_divider_xs(strip, self.live_strip_faces.len()));
                    edges.push(strip.x + strip.width);
                    for (face, zone) in self.live_strip_faces.iter().zip(edges.windows(2)) {
                        if let (Some(face), [left, right]) = (face, zone) {
                            // Faces go in the image layer so the zone outlines
                            // below are drawn above them, as the live strip
                            // layers them.
                            let zone = Rectangle::new(
                                Point::new(*left, strip.y),
                                Size::new(right - left, zone_height),
                            );
                            let face_bounds = if self.raster_affordances_alpha.is_some() {
                                zone
                            } else {
                                super::super::strip::zone_face_bounds(zone)
                            };
                            draw_face_bands(
                                &mut key_faces,
                                face,
                                face_bounds,
                                endpoint_opacity * face_opacity,
                            );
                        }
                    }
                }
                let strip_edge = fade(outline.color, endpoint_opacity * affordances_opacity);
                let outlines = if zoned { &mut key_overlays } else { &mut frame };
                let (edge_box, edge_radius) =
                    super::super::style::outline_centre(strip, outline_width, style.key_radius);
                if !dials_only && !faces_only {
                    outlines.stroke(
                        &rounded_path(edge_box, edge_radius, raster_look),
                        Stroke::default()
                            .with_width(outline_width)
                            .with_color(strip_edge),
                    );
                }
                if divided && !dials_only && !faces_only {
                    let outlines = if zoned { &mut key_overlays } else { &mut frame };
                    // Each divider is the outline's stroke, centred on the
                    // zone edge the live panel divides at.
                    for x in zone_divider_xs(strip, layout.dials.len()) {
                        outlines.stroke(
                            &Path::line(
                                Point::new(x, strip.y),
                                Point::new(x, strip.y + strip.height),
                            ),
                            Stroke::default()
                                .with_width(outline_width)
                                .with_color(strip_edge),
                        );
                    }
                }
            }
        }
        // Neo's touch points are lights, filled
        // and never outlined.
        for (index, sensor) in layout
            .sensor_displays
            .iter()
            .enumerate()
            .filter(|_| !edges_only && (!faces_only || face_overlay_info_bar))
        {
            let display = Path::rounded_rectangle(
                sensor.position(),
                sensor.size(),
                iced::border::Radius::from(style.key_radius),
            );
            let lit = self.touch_tint.get(index).copied().unwrap_or(false);
            let colour =
                self.touch_colour
                    .unwrap_or(if lit { device.accent } else { device.strip });
            frame.fill(&display, fade(colour, endpoint_opacity * face_opacity));
        }
        for (index, dial) in layout
            .dials
            .iter()
            .enumerate()
            .filter(|_| !faces_only && (!edges_only || dials_only))
        {
            let occupied =
                matches!(self.preview, HeroPreview::Audio { dials, .. } if index < dials);
            let ring_alpha = if occupied { 1.0 } else { 0.45 };
            let ink_alpha = if occupied { 0.7 } else { 0.45 };
            let chooser_ring = fade(wash, 0.85);
            let target_ring = if device_edge {
                device.dial_accent
            } else {
                fade(wash, ring_alpha)
            };
            let chooser_ink = fade(device.ink, 0.7);
            let target_ink = if device_edge {
                device.dial_ink
            } else {
                fade(device.ink, ink_alpha)
            };
            let circle = Path::circle(dial.center, dial.radius);
            if device_edge {
                frame.fill(&circle, fade(device.dial_fill, self.opacity));
            }
            frame.stroke(
                &circle,
                Stroke::default()
                    .with_width(DIAL_EDGE_WIDTH)
                    .with_color(fade(
                        mix_color(chooser_ring, target_ring, preview_fraction),
                        endpoint_opacity * affordances_opacity,
                    )),
            );
            let indicator = Path::line(
                Point::new(dial.center.x, dial.center.y - dial.radius * 0.40),
                Point::new(dial.center.x, dial.center.y - dial.radius * 0.85),
            );
            frame.stroke(
                &indicator,
                Stroke::default()
                    .with_width(DIAL_POINTER_WIDTH)
                    .with_color(fade(
                        mix_color(chooser_ink, target_ink, preview_fraction),
                        endpoint_opacity * affordances_opacity,
                    )),
            );
            if !matches!(self.preview, HeroPreview::None | HeroPreview::Workbench) {
                frame.fill_text(canvas::Text {
                    content: format!("Dial {}", dial.index + 1),
                    position: Point::new(dial.center.x, dial.center.y + dial.radius * 0.30),
                    color: fade(
                        device.ink,
                        endpoint_opacity
                            * LANDING_LABEL_INK
                            * preview_fraction
                            * affordances_opacity,
                    ),
                    size: Pixels((dial.radius * DIAL_LABEL_SCALE).max(DIAL_LABEL_MIN)),
                    align_x: iced::widget::text::Alignment::Center,
                    align_y: iced::alignment::Vertical::Center,
                    ..canvas::Text::default()
                });
            }
        }
        vec![
            frame.into_geometry(),
            key_faces.into_geometry(),
            key_overlays.into_geometry(),
        ]
    }
}
