//! First-run deck carousel construction and painting.

use super::setup::{fade, mix, mix_color};
use super::{
    CAROUSEL_HERO_HEIGHT, Canvas, Color, DIAL_EDGE_WIDTH, DIAL_POINTER_WIDTH, DeckHeroKind,
    Element, Frame, Geometry, Length, Path, Point, Rectangle, RingCamera, Role, SemanticValue,
    SemanticWidget, Semantics, Skin, Stroke, Vector, canvas, chooser_slot_size, chooser_slots,
    hero_layout_on_body, mouse, paint_contact_shadow, tessellate_circle, tessellate_rounded_rect,
};

/// One physical deck shown on the cylindrical first-run chooser.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CarouselDeck {
    pub kind: DeckHeroKind,
    pub wash: Color,
    pub wash_strength: f32,
}

pub(super) fn opaque_mix_color(from: Color, to: Color, fraction: f32) -> Color {
    Color {
        a: 1.0,
        ..mix_color(from, to, fraction)
    }
}

pub(super) fn wash_over_chassis(wash: Color, chassis: Color, strength: f32) -> Color {
    let amount = wash.a * strength.clamp(0.0, 1.0);
    opaque_mix_color(chassis, wash, amount)
}

/// The approved cylindrical chooser. All deck primitives are built in the
/// deck plane and perspective-projected point-by-point before becoming iced
/// canvas paths; no affine transform can flatten identical devices together.
#[derive(Debug)]
pub struct DeckCarousel<'a> {
    skin: &'a Skin,
    decks: Vec<CarouselDeck>,
    position: f32,
    focused: Option<(usize, usize, f32)>,
    hidden: Option<usize>,
    opacity: f32,
    reduced: bool,
    front_width: Option<f32>,
    front_index: Option<usize>,
    width: Length,
    height: Length,
}

impl<'a> DeckCarousel<'a> {
    #[must_use]
    pub fn new(decks: Vec<CarouselDeck>, skin: &'a Skin) -> Self {
        Self {
            skin,
            decks,
            position: 0.0,
            focused: None,
            hidden: None,
            opacity: 1.0,
            reduced: false,
            front_width: None,
            front_index: None,
            width: Length::Fill,
            height: Length::Fixed(CAROUSEL_HERO_HEIGHT),
        }
    }

    #[must_use]
    pub fn position(mut self, position: f32) -> Self {
        self.position = position;
        self
    }

    #[must_use]
    pub fn focused(mut self, deck: usize, key: usize, zoom: f32) -> Self {
        self.focused = Some((deck, key, zoom.clamp(0.0, 1.0)));
        self
    }

    /// Omits the picked deck while the screen draws that same physical deck
    /// once at its explicit stage-transition rectangle.
    #[must_use]
    pub fn hidden(mut self, deck: usize) -> Self {
        self.hidden = Some(deck);
        self
    }

    /// Multiplies every ring colour, including floor shadows, by the stage
    /// transition's unselected-deck opacity.
    #[must_use]
    pub fn fade(mut self, opacity: f32) -> Self {
        self.opacity = opacity.clamp(0.0, 1.0);
        self
    }

    #[must_use]
    pub fn reduced_motion(mut self, reduced: bool) -> Self {
        self.reduced = reduced;
        self
    }

    /// Fixes every slot to the shared ring width. Each deck keeps its own
    /// measured aspect inside that kind-independent slot box.
    #[must_use]
    pub fn front_width(mut self, width: f32) -> Self {
        self.front_width = Some(width.max(0.0));
        self
    }

    /// Identifies the captioned slot for semantic/evidence consistency.
    #[must_use]
    pub fn front_index(mut self, index: usize) -> Self {
        self.front_index = Some(index);
        self
    }

    #[must_use]
    pub fn width(mut self, width: Length) -> Self {
        self.width = width;
        self
    }

    #[must_use]
    pub fn height(mut self, height: Length) -> Self {
        self.height = height;
        self
    }

    #[must_use]
    pub fn into_element<Message: 'a>(self) -> Element<'a, Message> {
        let width = self.width;
        let height = self.height;
        let mut semantics = Semantics::new("DeckCarousel", Role::Image);
        semantics.object_name = Some("controlSetupDeckCarousel".to_owned());
        semantics.name = Some(match self.decks.len() {
            1 => "1 deck waiting for set-up".to_owned(),
            count => format!("{count} decks waiting for set-up"),
        });
        semantics.state.value = self
            .front_index
            .and_then(|index| self.decks.get(index))
            .map(|deck| SemanticValue::Text(format!("{:?}", deck.kind)));
        SemanticWidget::new(semantics, Canvas::new(self).width(width).height(height)).into()
    }
}

fn polygon(points: &[Point]) -> Path {
    Path::new(|builder| {
        if let Some(first) = points.first() {
            builder.move_to(*first);
            for point in points.iter().skip(1) {
                builder.line_to(*point);
            }
            builder.close();
        }
    })
}

impl<Message> canvas::Program<Message> for DeckCarousel<'_> {
    type State = ();

    #[expect(
        clippy::too_many_lines,
        reason = "one draw pass keeps the layers of the bounded 1–64 deck carousel together"
    )]
    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        if self.decks.is_empty() {
            return Vec::new();
        }
        let style = self.skin.style().hero(self.skin);
        // The projected ring keeps the plane width; its keys and panel wear
        // the slot frame, the wash staying their fill.
        let key_tile = self.skin.style().key_tile(self.skin);
        let plane_width = key_tile.plane_width;
        let device = self.skin.device_faces();
        let mut frame = Frame::new(renderer, bounds.size());
        let front_width = self.front_width.unwrap_or((bounds.width * 0.5).max(0.0));
        // Every slot fits a W × W box, so the stage is
        // sized for H = W whichever decks are waiting.
        let camera = RingCamera::new(Point::ORIGIN, front_width, front_width);
        let stage_ground = self.skin.roles().bg;
        let mut visible = chooser_slots(self.decks.len(), self.position)
            .into_iter()
            .filter(|slot| self.hidden != Some(slot.deck))
            .filter_map(|slot| {
                let deck = *self.decks.get(slot.deck)?;
                Some((
                    slot.deck,
                    deck,
                    slot.theta,
                    slot.fade,
                    camera.depth(slot.theta),
                ))
            })
            .collect::<Vec<_>>();
        visible.sort_by(|left, right| left.4.total_cmp(&right.4));
        for (_, deck, angle, slot_fade, _) in &visible {
            let chassis = chooser_slot_size(front_width, deck.kind.aspect());
            paint_contact_shadow(
                &mut frame,
                camera.shadow(*angle, chassis, self.opacity * slot_fade),
                style.carousel_shadow,
            );
        }
        for (index, deck, angle, slot_fade, depth) in visible {
            let angular_alpha = camera.alpha(angle, slot_fade);
            let fade_amount = angular_alpha * self.opacity;
            let chassis = chooser_slot_size(front_width, deck.kind.aspect());
            let local = Rectangle::new(
                Point::new(-chassis.width * 0.5, -chassis.height * 0.5),
                chassis,
            );
            let layout = hero_layout_on_body(deck.kind, local);
            let settled = angle.abs() < 1.0e-3;
            let projected_path = |rect: Rectangle, radius: f32| {
                if settled {
                    Path::rounded_rectangle(
                        rect.position() + Vector::new(camera.centre().x, camera.centre().y),
                        rect.size(),
                        iced::border::Radius::from(radius),
                    )
                } else {
                    let points = tessellate_rounded_rect(rect, radius)
                        .into_iter()
                        .map(|point| camera.project(angle, point, chassis).point)
                        .collect::<Vec<_>>();
                    polygon(&points)
                }
            };
            let body = projected_path(layout.body, style.chassis_radius);
            let key_front = if deck.kind == DeckHeroKind::Pedal {
                style.chassis
            } else {
                wash_over_chassis(
                    deck.wash,
                    style.chassis,
                    if self.reduced {
                        0.86
                    } else {
                        deck.wash_strength.clamp(0.72, 1.0)
                    },
                )
            };
            let strip_front = wash_over_chassis(deck.wash, style.chassis, 0.22);
            frame.fill(
                &body,
                fade(
                    opaque_mix_color(style.chassis, stage_ground, 1.0 - angular_alpha),
                    self.opacity,
                ),
            );
            frame.stroke(
                &body,
                Stroke::default()
                    .with_width(style.carousel_edge_width)
                    .with_color(fade(deck.wash, fade_amount * (0.35 + 0.4 * depth))),
            );
            for (key_index, key) in layout.keys.iter().enumerate() {
                let path = projected_path(key.bounds, style.key_radius);
                frame.fill(
                    &path,
                    fade(
                        opaque_mix_color(key_front, stage_ground, 1.0 - angular_alpha),
                        self.opacity,
                    ),
                );
                frame.stroke(
                    &path,
                    Stroke::default()
                        .with_width(plane_width)
                        .with_color(fade(key_tile.frame.color, fade_amount)),
                );
                if let Some((focused, pressed, fraction)) = self.focused
                    && focused == index
                    && pressed == key_index
                {
                    let radius = key.bounds.width * mix(0.15, 0.7, fraction);
                    let ripple = if settled {
                        Path::circle(
                            camera.centre()
                                + Vector::new(key.bounds.center_x(), key.bounds.center_y()),
                            radius,
                        )
                    } else {
                        let points = tessellate_circle(key.bounds.center(), radius, 2.0)
                            .into_iter()
                            .map(|point| camera.project(angle, point, chassis).point)
                            .collect::<Vec<_>>();
                        polygon(&points)
                    };
                    frame.stroke(
                        &ripple,
                        Stroke::default()
                            .with_width(style.ripple_width)
                            .with_color(fade(deck.wash, fade_amount * (1.0 - fraction))),
                    );
                }
            }
            if let Some(strip) = layout.strip {
                let path = projected_path(strip, style.key_radius);
                frame.fill(
                    &path,
                    fade(
                        opaque_mix_color(strip_front, stage_ground, 1.0 - angular_alpha),
                        self.opacity,
                    ),
                );
                frame.stroke(
                    &path,
                    Stroke::default()
                        .with_width(plane_width)
                        .with_color(fade(key_tile.frame.color, fade_amount)),
                );
            }
            // Neo's touch points are lights with no outline.
            for sensor in &layout.sensor_displays {
                let path = projected_path(*sensor, style.key_radius);
                frame.fill(
                    &path,
                    fade(
                        opaque_mix_color(device.strip, stage_ground, 1.0 - angular_alpha),
                        self.opacity,
                    ),
                );
            }
            for dial in &layout.dials {
                let path = if settled {
                    Path::circle(
                        camera.centre() + Vector::new(dial.center.x, dial.center.y),
                        dial.radius,
                    )
                } else {
                    let points = tessellate_circle(dial.center, dial.radius, 2.0)
                        .into_iter()
                        .map(|point| camera.project(angle, point, chassis).point)
                        .collect::<Vec<_>>();
                    polygon(&points)
                };
                frame.stroke(
                    &path,
                    Stroke::default()
                        .with_width(DIAL_EDGE_WIDTH)
                        .with_color(fade(deck.wash, fade_amount * 0.85)),
                );
                let indicator = [
                    Point::new(dial.center.x, dial.center.y - dial.radius * 0.40),
                    Point::new(dial.center.x, dial.center.y - dial.radius * 0.85),
                ]
                .map(|point| camera.project(angle, point, chassis).point);
                frame.stroke(
                    &Path::line(indicator[0], indicator[1]),
                    Stroke::default()
                        .with_width(DIAL_POINTER_WIDTH)
                        .with_color(fade(device.ink, fade_amount * 0.7)),
                );
            }
            frame.fill(
                &body,
                fade(style.carousel_shade, fade_amount * camera.shade(angle)),
            );
        }
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(super) use fixture_tests::projected_ring_center;
