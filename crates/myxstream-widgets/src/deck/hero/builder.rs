//! Animated hero builder and face-overlay layer.

#[cfg(any(test, feature = "test-support"))]
use super::SemanticValue;
use super::{
    Canvas, Color, DEFAULT_HERO_HEIGHT, DeckHero, DeckHeroKind, DeviceFaceColors, Element,
    FaceImage, Geometry, HeroLayer, HeroPreview, Length, Rectangle, Role, SemanticWidget,
    Semantics, Skin, canvas, mouse,
};
use iced::widget::stack;

impl<'a> DeckHero<'a> {
    #[must_use]
    pub fn new(kind: DeckHeroKind, skin: &'a Skin) -> Self {
        Self {
            skin,
            from: kind,
            to: kind,
            morph: 1.0,
            wave: 0.0,
            ripple: None,
            preview: HeroPreview::None,
            progress: 0.0,
            preview_fraction: 1.0,
            device_fill: 1.0,
            chassis_blend: None,
            opacity: 1.0,
            face_opacity: 1.0,
            raster_affordances_alpha: None,
            layer: HeroLayer::Full,
            width: Length::Fill,
            height: Length::Fixed(DEFAULT_HERO_HEIGHT),
            name: "Stream Deck".to_owned(),
            wash: None,
            live_faces: Vec::new(),
            live_strip_faces: Vec::new(),
            live_info_bar_face: None,
            touch_tint: [false; 2],
            touch_colour: None,
            face_overlay_keys: Vec::new(),
            face_overlay_zones: Vec::new(),
            chassis: None,
            device_faces: None,
        }
    }

    #[must_use]
    pub fn morph(mut self, from: DeckHeroKind, fraction: f32) -> Self {
        self.from = from;
        self.morph = fraction.clamp(0.0, 1.0);
        self
    }

    #[must_use]
    pub fn wave(mut self, phase: f32) -> Self {
        self.wave = phase;
        self
    }

    #[must_use]
    pub fn ripple(mut self, key: usize, fraction: f32) -> Self {
        self.ripple = Some((key, fraction.clamp(0.0, 1.0)));
        self
    }

    #[must_use]
    pub fn preview(mut self, preview: HeroPreview) -> Self {
        self.preview = preview;
        self
    }

    #[must_use]
    pub fn progress(mut self, fraction: f32) -> Self {
        self.progress = fraction.clamp(0.0, 1.0);
        self
    }

    /// Interpolates the lit chooser face into the requested preview without
    /// layering two chassis drawings.
    #[must_use]
    pub fn preview_fraction(mut self, fraction: f32) -> Self {
        self.preview_fraction = fraction.clamp(0.0, 1.0);
        self
    }

    /// How far the chassis fill has moved from the set-up black to the
    /// device plate once Progress, Ready or the workbench paints it (the
    /// screen fades it in rather than stepping it in one frame).
    /// Defaults to 1.
    #[must_use]
    pub fn device_fill(mut self, fraction: f32) -> Self {
        self.device_fill = fraction.clamp(0.0, 1.0);
        self
    }

    /// Blends the chassis from the lit chooser treatment to the mounted
    /// workbench treatment independently of either endpoint face.
    #[must_use]
    pub fn chassis_blend(mut self, fraction: f32) -> Self {
        self.chassis_blend = Some(fraction.clamp(0.0, 1.0));
        self
    }

    /// Whole-face opacity used only while two different endpoint models
    /// exchange ownership during the workbench-to-chooser glide.
    #[must_use]
    pub fn transition_opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity.clamp(0.0, 1.0);
        self
    }

    /// Fades the controls while retaining the chassis. Mixed-model reverse
    /// glides use this to pass through one empty moving chassis.
    #[must_use]
    pub fn face_opacity(mut self, opacity: f32) -> Self {
        self.face_opacity = opacity.clamp(0.0, 1.0);
        self
    }

    /// Uses the authoring raster's alpha for its outlines, dial chrome and
    /// strip ground while retaining opaque grounds and decoded faces.
    #[must_use]
    pub fn raster_affordances_alpha(mut self, alpha: f32) -> Self {
        self.raster_affordances_alpha = Some(alpha.clamp(0.0, 1.0));
        self
    }

    /// Draw only the physical frame edges used while a raster remains the
    /// reverse-glide surface owner.
    #[must_use]
    pub fn edges_only(mut self, edges_only: bool) -> Self {
        self.layer = if edges_only {
            HeroLayer::Edges { dials_only: false }
        } else {
            HeroLayer::Full
        };
        self
    }

    /// Draw only decoded face regions for a set-up landing hand-over.
    #[must_use]
    pub fn faces_only(mut self, faces_only: bool) -> Self {
        self.layer = if faces_only {
            HeroLayer::Faces { info_bar: false }
        } else {
            HeroLayer::Full
        };
        self
    }

    /// Limits a face-only layer to slots whose pinned Ready content differs
    /// from the front which became available during the glide.
    #[must_use]
    pub fn face_overlay_mask(mut self, keys: Vec<bool>, zones: Vec<bool>, info_bar: bool) -> Self {
        self.face_overlay_keys = keys;
        self.face_overlay_zones = zones;
        if matches!(self.layer, HeroLayer::Faces { .. }) {
            self.layer = HeroLayer::Faces { info_bar };
        }
        self
    }

    /// Restrict an edge-only layer to physical dial rings and pointers.
    #[must_use]
    pub fn dials_only(mut self, dials_only: bool) -> Self {
        if matches!(self.layer, HeroLayer::Edges { .. }) {
            self.layer = HeroLayer::Edges { dials_only };
        }
        self
    }

    /// Physical face colours shared with the mounted workbench.
    #[must_use]
    pub fn device_colors(mut self, colors: DeviceFaceColors) -> Self {
        self.device_faces = Some(colors);
        self
    }

    #[must_use]
    pub fn accessible_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Colour which links this drawing to the matching physical deck.
    #[must_use]
    pub fn wash(mut self, wash: Color) -> Self {
        self.wash = Some(wash);
        self
    }

    /// Uses the same decoded live images supplied to the workbench preview.
    #[must_use]
    pub fn live_faces(mut self, faces: Vec<Option<&'a FaceImage>>) -> Self {
        self.live_faces = faces;
        self
    }

    /// Live touch-strip segments from the same `deck.device.frames` feed
    /// used by the workbench. Stream Deck + publishes one image per dial
    /// region, so the hero lays those images back across the physical strip.
    #[must_use]
    pub fn live_strip_faces(mut self, faces: Vec<Option<&'a FaceImage>>) -> Self {
        self.live_strip_faces = faces;
        self
    }

    /// Neo Infobar image and touch lights from the same selected front.
    #[must_use]
    pub fn live_info_bar(
        mut self,
        face: Option<&'a FaceImage>,
        touch_tint: [bool; 2],
        touch_colour: Option<Color>,
    ) -> Self {
        self.live_info_bar_face = face;
        self.touch_tint = touch_tint;
        self.touch_colour = touch_colour;
        self
    }

    /// Uses an explicit local chassis rectangle instead of fitting one into
    /// the canvas. Set-up transitions use this to preserve rectangle identity
    /// with the chooser and workbench endpoints.
    #[must_use]
    pub fn chassis_rect(mut self, rect: Rectangle) -> Self {
        self.chassis = Some(rect);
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
        let mut semantics = Semantics::new("DeckHero", Role::Image);
        semantics.object_name = Some("controlSetupDeckHero".to_owned());
        semantics.name = Some(self.name.clone()); // clone: the semantic image owns its AT name beside the canvas.
        #[cfg(any(test, feature = "test-support"))]
        {
            semantics.state.value = Some(SemanticValue::Text(format!(
                "infobar={};touch={},{}",
                self.live_info_bar_face.is_some(),
                self.touch_tint[0],
                self.touch_tint[1]
            )));
        }
        let base: Element<'a, Message> = Canvas::new(DeckHeroLayer {
            // clone: each renderer layer owns the same immutable hero description.
            hero: self.clone(),
            index: 0,
        })
        .width(width)
        .height(height)
        .into();
        let faces: Element<'a, Message> = Canvas::new(DeckHeroLayer {
            // clone: the face and overlay layers outlive this builder call independently.
            hero: self.clone(),
            index: 1,
        })
        .width(width)
        .height(height)
        .into();
        let overlays: Element<'a, Message> = Canvas::new(DeckHeroLayer {
            hero: self,
            index: 2,
        })
        .width(width)
        .height(height)
        .into();
        // `Stack` renders every child after the first in a fresh renderer
        // layer. iced otherwise batches a canvas's images above its paths.
        SemanticWidget::new(semantics, stack![base, faces, overlays]).into()
    }

    /// Paints a face-only landing layer without adding a second deck image
    /// to the accessibility tree.
    #[must_use]
    pub fn into_face_overlay_element<Message: 'a>(self) -> Element<'a, Message> {
        let width = self.width;
        let height = self.height;
        let base: Element<'a, Message> = Canvas::new(DeckHeroLayer {
            // clone: each independently rendered canvas layer owns the same hero description.
            hero: self.clone(),
            index: 0,
        })
        .width(width)
        .height(height)
        .into();
        let faces: Element<'a, Message> = Canvas::new(DeckHeroLayer {
            // clone: the face canvas and following overlay canvas need separate owned descriptions.
            hero: self.clone(),
            index: 1,
        })
        .width(width)
        .height(height)
        .into();
        let overlays: Element<'a, Message> = Canvas::new(DeckHeroLayer {
            hero: self,
            index: 2,
        })
        .width(width)
        .height(height)
        .into();
        stack![base, faces, overlays].into()
    }
}

/// Selects one geometry group from [`DeckHero`]. The surrounding [`stack`]
/// gives the face and decoration groups real renderer-layer boundaries.
struct DeckHeroLayer<'a> {
    hero: DeckHero<'a>,
    index: usize,
}

impl<Message> canvas::Program<Message> for DeckHeroLayer<'_> {
    type State = ();

    fn draw(
        &self,
        state: &(),
        renderer: &iced::Renderer,
        theme: &iced::Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        <DeckHero<'_> as canvas::Program<Message>>::draw(
            &self.hero, state, renderer, theme, bounds, cursor,
        )
        .into_iter()
        .nth(self.index)
        .into_iter()
        .collect()
    }
}
