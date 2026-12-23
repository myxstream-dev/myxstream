//! Static deck plate construction and painting.

use super::setup::{fade, mix, mix_color};
use super::{
    Canvas, Color, DIAL_EDGE_WIDTH, DIAL_LABEL_MIN, DIAL_LABEL_SCALE, DIAL_POINTER_WIDTH,
    DeckHeroKind, DeckPlate, DeviceFaceColors, DeviceGeometry, Element, Frame, Geometry,
    LANDING_LABEL_INK, LANDING_POINTER_INK, LANDING_RING_WASH, Length, Path, Pixels, Point,
    Rectangle, Role, SemanticWidget, Semantics, Skin, Space, Stroke, canvas, deck_geometry, mouse,
    setup_positioned, stack,
};

impl<'a> DeckPlate<'a> {
    #[must_use]
    pub fn new(kind: DeckHeroKind, width: f32, skin: &'a Skin, device: DeviceFaceColors) -> Self {
        let height = deck_geometry(kind, width).map_or(0.0, |geometry| geometry.chassis.height);
        Self {
            kind,
            skin,
            device,
            width,
            height,
            landing_fraction: 1.0,
            landing_wash: None,
            surface_controls: true,
            touch_tint: [false; 2],
            touch_colour: None,
        }
    }

    /// Cross-fade the set-up hero's physical controls into the authoring
    /// plane. Zero is the exact ready hero; one is the settled workbench.
    #[must_use]
    pub fn landing_fraction(mut self, fraction: f32) -> Self {
        self.landing_fraction = fraction.clamp(0.0, 1.0);
        self
    }

    /// Retains the set-up identity edge while the live workbench plate takes
    /// over, then lets [`Self::landing_fraction`] blend it to neutral.
    #[must_use]
    pub fn landing_wash(mut self, wash: Color) -> Self {
        self.landing_wash = Some(wash);
        self
    }

    /// Model-shaped virtual decks retain the chassis and keys, but have no
    /// hardware displays, sensor windows or encoders.
    #[must_use]
    pub fn surface_controls(mut self, visible: bool) -> Self {
        self.surface_controls = visible;
        self
    }

    /// Whether each of Neo's two touch points has a page in its direction:
    /// lit points take the device accent, others the strip ground. They are
    /// inert on the workbench.
    #[must_use]
    pub fn touch_tint(mut self, tint: [bool; 2]) -> Self {
        self.touch_tint = tint;
        self
    }

    /// The colour the device lights both touch points with, when the deck
    /// reports it; it replaces [`Self::touch_tint`]'s
    /// accent rule.
    #[must_use]
    pub fn touch_colour(mut self, colour: Option<Color>) -> Self {
        self.touch_colour = colour;
        self
    }

    /// The key and strip grounds under the live tiles while the landing
    /// fades them out, with their neutral outlines only when no landing wash
    /// hands the outlines to the tiles.
    fn paint_landing_grounds(
        &self,
        frame: &mut Frame,
        geometry: &DeviceGeometry,
        style: &super::super::style::HeroStyle,
    ) {
        let landing_opacity = 1.0 - self.landing_fraction;
        // During the forward landing the live keys
        // and strip own one outline each, morphing from the set-up wash, so
        // the plate keeps only the grounds. Without a landing wash (the
        // reverse glide's workbench deck) the shared key layer owns key
        // outlines while the plate keeps the strip's neutral outer edge.
        if landing_opacity > 0.0 {
            for key in &geometry.keys {
                let path = Path::rounded_rectangle(
                    key.position(),
                    key.size(),
                    iced::border::Radius::from(style.key_radius),
                );
                frame.fill(&path, fade(self.device.key, landing_opacity));
            }
            if self.surface_controls
                && let Some(strip) = geometry.display
            {
                let path = Path::rounded_rectangle(
                    strip.position(),
                    strip.size(),
                    iced::border::Radius::from(style.key_radius),
                );
                frame.fill(&path, fade(self.device.strip, landing_opacity));
                if self.landing_wash.is_none() {
                    let outline = self.skin.style().key_tile(self.skin).frame;
                    let (edge_box, radius) =
                        super::super::style::outline_centre(strip, outline.width, style.key_radius);
                    frame.stroke(
                        &Path::rounded_rectangle(
                            edge_box.position(),
                            edge_box.size(),
                            iced::border::Radius::from(radius),
                        ),
                        Stroke::default()
                            .with_width(outline.width)
                            .with_color(outline.color),
                    );
                }
            }
        }
    }

    /// Neo's two touch points: the device's own colour
    /// when known, else lit in the accent when a page exists in that
    /// direction and the strip ground otherwise. They are lights, never
    /// outlined.
    fn paint_touch_points(
        &self,
        frame: &mut Frame,
        geometry: &DeviceGeometry,
        style: &super::super::style::HeroStyle,
    ) {
        for (index, sensor) in geometry
            .sensor_displays
            .iter()
            .enumerate()
            .filter(|_| self.surface_controls)
        {
            let path = Path::rounded_rectangle(
                sensor.position(),
                sensor.size(),
                iced::border::Radius::from(style.key_radius),
            );
            let lit = self.touch_tint.get(index).copied().unwrap_or(false);
            frame.fill(
                &path,
                self.touch_colour.unwrap_or(if lit {
                    self.device.accent
                } else {
                    self.device.strip
                }),
            );
        }
    }

    #[must_use]
    pub fn into_element<Message: 'a>(self) -> Element<'a, Message> {
        let (width, height) = (self.width, self.height);
        let touch_points = deck_geometry(self.kind, width)
            .filter(|_| self.surface_controls)
            .map(|geometry| geometry.sensor_displays)
            .unwrap_or_default();
        let canvas: Element<'a, Message> = Canvas::new(self)
            .width(Length::Fixed(width))
            .height(Length::Fixed(height))
            .into();
        if touch_points.is_empty() {
            return canvas;
        }
        let mut layers = vec![canvas];
        for (index, rect) in touch_points.into_iter().enumerate() {
            let mut semantics = Semantics::new("NeoTouchPoint", Role::Image);
            semantics.object_name = Some(format!("neoTouchPoint_{index}"));
            semantics.name = Some(format!("Touch point {}", index + 1));
            let node: Element<'a, Message> = SemanticWidget::new(
                semantics,
                Space::new()
                    .width(Length::Fixed(rect.width))
                    .height(Length::Fixed(rect.height)),
            )
            .into();
            layers.push(setup_positioned(node, rect));
        }
        stack(layers)
            .width(Length::Fixed(width))
            .height(Length::Fixed(height))
            .into()
    }
}

impl<Message> canvas::Program<Message> for DeckPlate<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let Some(geometry) = deck_geometry(self.kind, bounds.width) else {
            return Vec::new();
        };
        let style = self.skin.style().hero(self.skin);
        let mut frame = Frame::new(renderer, bounds.size());
        let chassis = Path::rounded_rectangle(
            Point::ORIGIN,
            geometry.chassis.size(),
            iced::border::Radius::from(geometry.chassis_corner_radius),
        );
        frame.fill(&chassis, self.device.chassis);
        let (chassis_edge, chassis_edge_width) =
            self.landing_wash
                .map_or((style.chassis_edge, style.chassis_edge_width), |wash| {
                    (
                        mix_color(fade(wash, 0.75), style.chassis_edge, self.landing_fraction),
                        mix(
                            style.carousel_edge_width,
                            style.chassis_edge_width,
                            self.landing_fraction,
                        ),
                    )
                });
        frame.stroke(
            &chassis,
            Stroke::default()
                .with_width(chassis_edge_width)
                .with_color(chassis_edge),
        );
        self.paint_landing_grounds(&mut frame, &geometry, &style);
        self.paint_touch_points(&mut frame, &geometry, &style);
        let (ring, pointer) =
            self.landing_wash
                .map_or((self.device.dial_accent, self.device.dial_ink), |wash| {
                    (
                        mix_color(
                            fade(wash, LANDING_RING_WASH),
                            self.device.dial_accent,
                            self.landing_fraction,
                        ),
                        mix_color(
                            fade(self.device.dial_ink, LANDING_POINTER_INK),
                            self.device.dial_ink,
                            self.landing_fraction,
                        ),
                    )
                });
        for (index, dial) in geometry
            .dials
            .iter()
            .enumerate()
            .filter(|_| self.surface_controls)
        {
            let circle = Path::circle(dial.centre, dial.radius);
            let fill = self.landing_wash.map_or(self.device.dial_fill, |_| {
                mix_color(
                    self.device.chassis,
                    self.device.dial_fill,
                    self.landing_fraction,
                )
            });
            frame.fill(&circle, fill);
            frame.stroke(
                &circle,
                Stroke::default()
                    .with_width(DIAL_EDGE_WIDTH)
                    .with_color(ring),
            );
            frame.stroke(
                &Path::line(
                    Point::new(dial.centre.x, dial.centre.y - dial.radius * 0.40),
                    Point::new(dial.centre.x, dial.centre.y - dial.radius * 0.85),
                ),
                Stroke::default()
                    .with_width(DIAL_POINTER_WIDTH)
                    .with_color(pointer),
            );
            let label = self.landing_wash.map_or_else(
                || fade(self.device.dial_ink, self.landing_fraction),
                |_| {
                    mix_color(
                        fade(self.device.dial_ink, LANDING_LABEL_INK),
                        self.device.dial_ink,
                        self.landing_fraction,
                    )
                },
            );
            frame.fill_text(canvas::Text {
                content: format!("Dial {}", index + 1),
                position: Point::new(dial.centre.x, dial.centre.y + dial.radius * 0.30),
                color: label,
                size: Pixels((dial.radius * DIAL_LABEL_SCALE).max(DIAL_LABEL_MIN)),
                align_x: iced::widget::text::Alignment::Center,
                align_y: iced::alignment::Vertical::Center,
                ..canvas::Text::default()
            });
        }
        vec![frame.into_geometry()]
    }
}
