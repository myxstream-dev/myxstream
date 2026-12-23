//! A dial face's ground over the page's touch-strip wall.
//!
//! A face that yields its ground draws on a transparent canvas, and the wall
//! crop beneath it shows through. Its text and glyph ink are then resolved
//! against the crop under each box instead of against one solid colour: the
//! box grown by 2 px is sampled, and the pixels at the 10th and 90th
//! percentile of relative luminance are the endpoints of the contrast rule.
//! A face with a wall panel (the Volume and Multimedia dials) takes its legibility from that one panel: when a colour
//! it draws fails its target over the panel, the whole panel's opacity
//! rises to the next of [`PANEL_STEPS`] and the face is drawn again, up to
//! 75 %. Text that still misses its target at the cap takes an opposite-ink
//! outline. Any other yielding face lays a scrim
//! (the face's ground colour at 0.60 alpha, the box grown by 4 px, radius
//! 4 px) under a box when neither member of the skin's ink pair reaches the
//! target over both endpoints; overlapping scrims merge. The scrims go on
//! the wall, beneath the face, when the face is finished.
//!
//! A face that keeps its ground (no wall) resolves exactly as before.
//!
//! - `tests`: Wall sampling, ink contrast and scrim tests.
//! - `sampling`: Wall sampling and luminance-based ink selection.

#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "segment-sized coordinates: float-to-int casts saturate, and every index is range-checked against the crop before use"
)]

use myxstream_artwork::{KeyPalette, Raster, Rgba, minimum_contrast};
use myxstream_core::skin::Color;
use sha2::{Digest as _, Sha256};

use super::{
    ComposeInput, GLYPH_BOX_TOP, GlyphRequest, GlyphStyle, SlotStyle, TextBounds, blend_pixel,
    composite, draw_deck_key_band, overlay_text_ink, percentage_offset, pixel_offset, placement,
};
use crate::RenderError;

/// The contrast target for text ink.
/// The relative luminance at which white and black contrast equally with a
/// colour, `sqrt(1.05 * 0.05) - 0.05`; darker text takes a light halo.
const DARK_TEXT_LUMINANCE: f64 = 0.179_129;

pub(crate) const TEXT_TARGET: f64 = 4.5;
/// The contrast target for a glyph, icon or arc colour.
pub(crate) const GLYPH_TARGET: f64 = 3.0;

/// The 200 × 100 segment the dimensions are given at.
const SEGMENT_WIDTH: f64 = 200.0;
const SEGMENT_HEIGHT: f64 = 100.0;
/// Sampling margin, scrim margin and scrim radius at the segment size.
const SAMPLE_GROWTH: f64 = 2.0;
const SCRIM_GROWTH: f64 = 4.0;
const SCRIM_RADIUS: f64 = 4.0;
/// The scrim's alpha, 0.60 of opaque.
const SCRIM_ALPHA: u8 = 153;
/// The wall panel's opacities, in order: 45 %, 60 % and 75 %. The panel
/// starts at the first and takes the next while any colour the face draws
/// fails its target over it, but never rises beyond the last.
pub(crate) const PANEL_STEPS: [u8; 3] = [115, 153, 191];

/// A box a face lays out, in the face's own pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InkBox {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

impl InkBox {
    pub(crate) fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// The square around a circle of `radius` at (`cx`, `cy`).
    pub(crate) fn circle(cx: f64, cy: f64, radius: f64) -> Self {
        Self::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0)
    }
}

impl From<TextBounds> for InkBox {
    fn from(bounds: TextBounds) -> Self {
        Self::new(
            f64::from(bounds.x),
            f64::from(bounds.y),
            f64::from(bounds.width),
            f64::from(bounds.height),
        )
    }
}

/// The placed Deck-Key mask's visible box.
fn glyph_box(width: u32, height: u32, style: SlotStyle) -> InkBox {
    let side = width.min(height);
    let (x, y, scale) = placement(width, height, side, side, style.image_scale.clamp(1, 200));
    let side = f64::from(side);
    let span = side * scale;
    InkBox::new(
        x + percentage_offset(width, style.image_offset_x) as f64 + span / 4.0,
        y + percentage_offset(height, style.image_offset_y) as f64
            + span * f64::from(GLYPH_BOX_TOP) / 144.0,
        span / 2.0,
        span / 2.0,
    )
}

/// A wall-pixel rectangle, right and bottom exclusive.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Rect {
    left: i64,
    top: i64,
    right: i64,
    bottom: i64,
}

impl Rect {
    fn grown(self, by: i64) -> Self {
        Self {
            left: self.left - by,
            top: self.top - by,
            right: self.right + by,
            bottom: self.bottom + by,
        }
    }

    fn overlaps(self, other: Self) -> bool {
        self.left < other.right
            && other.left < self.right
            && self.top < other.bottom
            && other.top < self.bottom
    }

    fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }
}

/// Face pixel (x, y) lies at wall pixel (`x0 + x × scale`, `y0 + y × scale`).
#[derive(Clone, Copy, Debug)]
struct Transform {
    x0: f64,
    y0: f64,
    scale: f64,
}

impl Transform {
    const IDENTITY: Self = Self {
        x0: 0.0,
        y0: 0.0,
        scale: 1.0,
    };

    fn rect(self, area: InkBox) -> Rect {
        Rect {
            left: (self.x0 + area.x * self.scale).floor() as i64,
            top: (self.y0 + area.y * self.scale).floor() as i64,
            right: (self.x0 + (area.x + area.width) * self.scale).ceil() as i64,
            bottom: (self.y0 + (area.y + area.height) * self.scale).ceil() as i64,
        }
    }
}

#[derive(Debug)]
struct Wall<'a> {
    crop: &'a Raster,
    transform: Transform,
    /// Wall pixels per segment pixel.
    unit: f64,
    /// Scrims laid in the first pass.
    scrims: Vec<(Rect, Color)>,
    /// Every box resolved in the first pass.
    boxes: Vec<Rect>,
    /// The scrims settled after the first pass: each grown over
    /// every box it reaches, to a fixed point. The second pass resolves
    /// each box under one against it and lays no more.
    settled: Option<Vec<(Rect, Color)>>,
    /// The current face's wall panel, in the
    /// face's own pixels: every later sample is the panel over the wall.
    panel: Option<Raster>,
    /// The panel's opacity, an index into [`PANEL_STEPS`].
    panel_step: usize,
    /// Whether a colour resolved in this pass failed its target over the
    /// panel.
    panel_short: bool,
}

/// How far the first pass had got: scrims laid and boxes resolved.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Mark {
    scrims: usize,
    boxes: usize,
    #[cfg(test)]
    resolutions: usize,
}

/// A face drawn over the wall, kept with the scrims it laid, so a face
/// that is drawn again over the same crop at the same place (a clock
/// redrawn on every live pass) replays them instead of drawing again.
#[derive(Debug)]
pub(crate) struct YieldedFace {
    pub(crate) face: Raster,
    scrims: Vec<(Rect, Color)>,
    boxes: Vec<Rect>,
    #[cfg(test)]
    resolutions: Vec<Resolution>,
}

impl YieldedFace {
    /// The bytes the face and its scrims hold, for the cache's accounting.
    pub(crate) fn bytes(&self) -> usize {
        let bytes = self
            .face
            .as_rgba8()
            .len()
            .saturating_add(
                self.scrims
                    .len()
                    .saturating_mul(std::mem::size_of::<(Rect, Color)>()),
            )
            .saturating_add(self.boxes.len().saturating_mul(std::mem::size_of::<Rect>()));
        #[cfg(test)]
        let bytes = bytes.saturating_add(
            self.resolutions
                .len()
                .saturating_mul(std::mem::size_of::<Resolution>()),
        );
        bytes
    }
}

/// The palette colour a face that follows the theme stands on: a
/// key's key surface, or on a touch-strip segment the strip display's
/// ground, the deep background. Colour choices a face names (a dial's
/// `plateColour` `key_ground` or `bg_deep`) resolve to their own tokens on
/// both.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ThemeGround {
    Key,
    Strip,
}

/// Per-state ground override for the Face section.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SlotBackground {
    /// Preserve the original renderer's state and action settings.
    #[default]
    Legacy,
    /// Use the action's default drawing.
    Themed,
    /// The dial action's solid full-segment theme ground.
    ThemedDial(Color),
    Plate(Color),
    /// Clear the field, carrying the action's ink colour.
    Transparent(Color),
}

impl SlotBackground {
    /// Translate a stored state to the base colour and its explicit
    /// face mode using the palette of the rendered deck.
    #[must_use]
    pub fn resolve(
        background: myxstream_core::values::FaceBackground,
        palette: &KeyPalette,
        action_ink: Color,
    ) -> (Option<Color>, Self) {
        use myxstream_core::values::{ColorOrTheme, FaceBackground, PlateColour};

        let pick_role = |role| myxstream_artwork::deck_colour(role, palette);
        match background {
            FaceBackground::Legacy(colour) => {
                let ground = match colour {
                    ColorOrTheme::Theme => None,
                    ColorOrTheme::Hex(hex) => Some(hex.rgb()),
                    ColorOrTheme::Role(role) => Some(pick_role(role)),
                };
                (ground, Self::Legacy)
            }
            FaceBackground::Themed => (None, Self::Themed),
            FaceBackground::Transparent => (None, Self::Transparent(action_ink)),
            FaceBackground::Plate(plate) => {
                let colour = match plate {
                    PlateColour::Custom(hex) => hex.rgb(),
                    PlateColour::Role(role) => pick_role(role),
                };
                (None, Self::Plate(colour))
            }
        }
    }
}

impl SlotStyle {
    pub(super) fn field_colour(self, ground: Color) -> Color {
        match self.face_background {
            SlotBackground::ThemedDial(colour) => colour,
            SlotBackground::Plate(colour) if !self.inherit_background => colour,
            SlotBackground::Plate(_) | SlotBackground::Transparent(_) => ground,
            SlotBackground::Legacy | SlotBackground::Themed => {
                self.background_color.unwrap_or(ground)
            }
        }
    }
}

/// What lies beneath a face: its own solid ground, or the wall it yields to.
#[derive(Debug)]
pub(crate) struct FaceGround<'a> {
    wall: Option<Wall<'a>>,
    theme: ThemeGround,
    pub(super) background: SlotBackground,
    /// Every ink resolved over the wall, for tests.
    #[cfg(test)]
    pub(crate) resolutions: Vec<Resolution>,
    #[cfg(test)]
    pending: Option<Resolution>,
}

impl<'a> FaceGround<'a> {
    /// A key face that paints its own ground.
    pub(crate) const fn solid() -> Self {
        Self {
            wall: None,
            theme: ThemeGround::Key,
            background: SlotBackground::Legacy,
            #[cfg(test)]
            resolutions: Vec::new(),
            #[cfg(test)]
            pending: None,
        }
    }

    /// A touch-strip segment face that paints its own ground.
    pub(crate) const fn strip() -> Self {
        Self {
            wall: None,
            theme: ThemeGround::Strip,
            background: SlotBackground::Legacy,
            #[cfg(test)]
            resolutions: Vec::new(),
            #[cfg(test)]
            pending: None,
        }
    }

    /// Whether this composition is a hardware key rather than a strip slot.
    pub(crate) const fn is_key(&self) -> bool {
        matches!(self.theme, ThemeGround::Key)
    }

    /// The colour a face that follows the theme stands on: the key surface
    /// on a key, the deep background on a touch-strip segment.
    pub(crate) const fn theme_colour(&self, palette: &KeyPalette) -> Color {
        match self.theme {
            ThemeGround::Key => palette.key_surface,
            ThemeGround::Strip => palette.background_deep,
        }
    }

    /// The authored field uses the wall where a strip segment reveals it.
    pub(super) fn flat_surface(&self, palette: &KeyPalette) -> Option<Color> {
        match self.background {
            SlotBackground::ThemedDial(colour) => Some(colour),
            SlotBackground::Plate(colour) if !self.yields() => Some(colour),
            SlotBackground::Plate(_) | SlotBackground::Transparent(_) => {
                Some(self.theme_colour(palette))
            }
            SlotBackground::Legacy | SlotBackground::Themed => None,
        }
    }

    pub(super) fn mask_ink(
        &mut self,
        input: &ComposeInput<'_>,
        request: GlyphRequest<'_>,
        canvas: &Raster,
    ) -> Option<(Color, Color)> {
        let base = self.theme_colour(input.palette);
        match (input.style.face_background, request.style) {
            (
                SlotBackground::Plate(_) | SlotBackground::Transparent(_),
                GlyphStyle::Fixed { field, ink },
            ) => {
                let surface = input.style.field_colour(base);
                let endpoints = self
                    .resolve(
                        Some(input.palette),
                        &[field, ink],
                        surface,
                        glyph_box(canvas.width(), canvas.height(), input.style),
                        GLYPH_TARGET,
                        Some(canvas),
                    )
                    .unwrap_or([surface; 2]);
                let field_contrast = minimum_contrast(field, &endpoints);
                let ink_contrast = minimum_contrast(ink, &endpoints);
                let chosen = if field_contrast >= GLYPH_TARGET
                    || (ink_contrast < GLYPH_TARGET && field_contrast >= ink_contrast)
                {
                    field
                } else {
                    ink
                };
                Some((self.noted(chosen), surface))
            }
            (SlotBackground::Transparent(ink), GlyphStyle::Themed) => Some((ink, base)),
            (SlotBackground::ThemedDial(_), GlyphStyle::Fixed { ink, .. }) => {
                Some((ink, input.style.field_colour(base)))
            }
            (SlotBackground::Plate(_) | SlotBackground::ThemedDial(_), GlyphStyle::Themed) => {
                let field = input.style.field_colour(base);
                Some((input.palette.face_ink(field), field))
            }
            _ => None,
        }
    }

    pub(super) fn draw_plate_band(
        style: SlotStyle,
        canvas: &mut Raster,
    ) -> Result<(), RenderError> {
        if matches!(style.face_background, SlotBackground::Plate(_))
            && !style.inherit_background
            && canvas.width() == canvas.height()
        {
            draw_deck_key_band(canvas)?;
        }
        Ok(())
    }

    pub(super) fn explicit_title_ink(
        &mut self,
        input: &ComposeInput<'_>,
        glyph_band: bool,
        area: InkBox,
        canvas: &Raster,
    ) -> Option<Color> {
        if !matches!(
            input.style.face_background,
            SlotBackground::Plate(_)
                | SlotBackground::ThemedDial(_)
                | SlotBackground::Transparent(_)
        ) {
            return None;
        }
        if !self.yields() && input.style.text_color.is_none() {
            return Some(input.palette.face_text(
                input.palette.foreground_bright,
                input.style.field_colour(self.theme_colour(input.palette)),
            ));
        }
        Some(overlay_text_ink(input, glyph_band, self, area, canvas))
    }

    pub(super) fn action_ink(&self, palette: &KeyPalette, surface: Color) -> Option<Color> {
        match self.background {
            SlotBackground::Plate(_) => Some(palette.face_ink(surface)),
            SlotBackground::Transparent(ink) => Some(ink),
            SlotBackground::Legacy | SlotBackground::Themed | SlotBackground::ThemedDial(_) => None,
        }
    }

    pub(super) fn action_ink_at(
        &mut self,
        palette: &KeyPalette,
        surface: Color,
        area: InkBox,
    ) -> Option<Color> {
        if self.yields() && matches!(self.background, SlotBackground::Plate(_)) {
            Some(self.ink(palette, surface, area, GLYPH_TARGET))
        } else {
            self.action_ink(palette, surface)
        }
    }

    /// A face that yields its ground to `crop`, the wall slice of its size.
    pub(crate) fn over(crop: &'a Raster) -> Self {
        let unit = (f64::from(crop.width()) / SEGMENT_WIDTH)
            .min(f64::from(crop.height()) / SEGMENT_HEIGHT)
            .max(f64::MIN_POSITIVE);
        Self {
            wall: Some(Wall {
                crop,
                transform: Transform::IDENTITY,
                unit,
                scrims: Vec::new(),
                boxes: Vec::new(),
                settled: None,
                panel: None,
                panel_step: 0,
                panel_short: false,
            }),
            theme: ThemeGround::Strip,
            background: SlotBackground::Legacy,
            #[cfg(test)]
            resolutions: Vec::new(),
            #[cfg(test)]
            pending: None,
        }
    }

    /// Records the ink chosen for the last wall resolution (tests only).
    #[cfg_attr(
        not(test),
        expect(clippy::unused_self, reason = "records only in tests")
    )]
    fn noted(&mut self, ink: Color) -> Color {
        #[cfg(test)]
        if let Some(mut resolution) = self.pending.take() {
            resolution.ink = ink;
            self.resolutions.push(resolution);
        }
        ink
    }

    /// A digest of the wall crop and the current frame's placement on it,
    /// `None` for a face that keeps its ground: with a face's own key it
    /// identifies a [`YieldedFace`].
    pub(crate) fn wall_key(&self) -> Option<[u8; 32]> {
        let wall = self.wall.as_ref()?;
        let mut digest = Sha256::new();
        digest.update(wall.crop.width().to_be_bytes());
        digest.update(wall.crop.height().to_be_bytes());
        digest.update(wall.crop.as_rgba8());
        for value in [wall.transform.x0, wall.transform.y0, wall.transform.scale] {
            digest.update(value.to_bits().to_be_bytes());
        }
        // In the second pass the inks also depend on the settled scrims.
        for (rect, colour) in wall.settled.iter().flatten() {
            for edge in [rect.left, rect.top, rect.right, rect.bottom] {
                digest.update(edge.to_be_bytes());
            }
            digest.update([colour.red, colour.green, colour.blue]);
        }
        digest.update([u8::from(wall.settled.is_some())]);
        digest.update(wall.panel_step.to_be_bytes());
        Some(digest.finalize().into())
    }

    /// How far the first pass has got.
    pub(crate) fn progress(&self) -> Mark {
        self.wall.as_ref().map_or(
            Mark {
                scrims: 0,
                boxes: 0,
                #[cfg(test)]
                resolutions: 0,
            },
            |wall| Mark {
                scrims: wall.scrims.len(),
                boxes: wall.boxes.len(),
                #[cfg(test)]
                resolutions: self.resolutions.len(),
            },
        )
    }

    /// `face` with the scrims laid and boxes resolved since `mark`.
    pub(crate) fn yielded(&self, face: Raster, mark: Mark) -> YieldedFace {
        let wall = self.wall.as_ref();
        YieldedFace {
            face,
            scrims: wall
                .and_then(|wall| wall.scrims.get(mark.scrims..))
                .map(<[_]>::to_vec)
                .unwrap_or_default(),
            boxes: wall
                .and_then(|wall| wall.boxes.get(mark.boxes..))
                .map(<[_]>::to_vec)
                .unwrap_or_default(),
            #[cfg(test)]
            resolutions: self
                .resolutions
                .get(mark.resolutions..)
                .map(<[_]>::to_vec)
                .unwrap_or_default(),
        }
    }

    /// Lays a cached face's scrims and boxes again.
    pub(crate) fn replay(&mut self, yielded: &YieldedFace) {
        if let Some(wall) = self.wall.as_mut() {
            wall.scrims.extend_from_slice(&yielded.scrims);
            wall.boxes.extend_from_slice(&yielded.boxes);
        }
        #[cfg(test)]
        self.resolutions.extend_from_slice(&yielded.resolutions);
    }

    /// Ends a pass. When a colour failed over the face's wall panel and the
    /// panel is below 75 %, the panel takes its next opacity.
    /// Otherwise, when the first pass laid any
    /// scrim, each is grown over every box it reaches, to a fixed point.
    /// Either way `true` asks the caller to draw the face
    /// again; `false` when the pass just drawn is final. The panel's
    /// opacity only rises and scrims settle once, so the passes end.
    pub(crate) fn settle(&mut self) -> bool {
        let Some(wall) = self.wall.as_mut() else {
            return false;
        };
        if wall.panel_short {
            wall.panel_short = false;
            if wall.panel_step + 1 >= PANEL_STEPS.len() {
                return false;
            }
            wall.panel_step += 1;
            wall.boxes.clear();
            #[cfg(test)]
            self.resolutions.clear();
            return true;
        }
        if wall.settled.is_some() || wall.scrims.is_empty() {
            return false;
        }
        let margin = (SCRIM_GROWTH * wall.unit).round() as i64;
        let scrims = std::mem::take(&mut wall.scrims);
        let boxes = std::mem::take(&mut wall.boxes);
        wall.settled = Some(settled(scrims, &boxes, margin));
        #[cfg(test)]
        self.resolutions.clear();
        true
    }

    /// Whether the face yields its ground.
    pub(crate) const fn yields(&self) -> bool {
        self.wall.is_some()
    }

    /// The opacity the face's wall panel is drawn at in this pass:
    /// 45 % until a colour fails over it, capped at 75 %.
    pub(crate) fn panel_alpha(&self) -> u8 {
        let step = self.wall.as_ref().map_or(0, |wall| wall.panel_step);
        PANEL_STEPS
            .get(step)
            .copied()
            .or_else(|| PANEL_STEPS.last().copied())
            .unwrap_or(0)
    }

    /// Lays the current face's wall panel, a face-sized layer the face has
    /// drawn before anything else: every ink,
    /// accent and unlit mark resolved after it is resolved against the
    /// panel over the wall, and no box under it lays a scrim. A face that
    /// keeps its ground has no wall to lay it on, so the call does nothing.
    pub(crate) fn lay_panel(&mut self, panel: Raster) {
        if let Some(wall) = self.wall.as_mut() {
            wall.panel = Some(panel);
        }
    }

    /// The opposite ink for a line that still misses its own target over
    /// the capped wall panel. Dark ink takes the theme's light member and
    /// light ink its dark member; pure white or black respectively replaces
    /// that member when it does not reach the line's target against the
    /// drawn ink. A line that already passes, a panel below the cap, and
    /// every panel-less face have no halo.
    pub(crate) fn text_halo(
        &self,
        palette: &KeyPalette,
        ink: Color,
        area: InkBox,
        target: f64,
    ) -> Option<Color> {
        let wall = self.wall.as_ref()?;
        if wall.panel.is_none() || wall.panel_step + 1 != PANEL_STEPS.len() {
            return None;
        }
        let rect = wall.transform.rect(area);
        let against = sample(
            wall,
            rect.grown((SAMPLE_GROWTH * wall.unit).round() as i64),
            None,
        )?;
        if minimum_contrast(ink, &against) >= target {
            return None;
        }
        let [first, second] = palette.ink_pair();
        let (light, dark) = if luminance(first) >= luminance(second) {
            (first, second)
        } else {
            (second, first)
        };
        // Dark text is text that contrasts more with white than with black:
        // below the relative luminance where the two are equal.
        let dark_ink = luminance(ink) < DARK_TEXT_LUMINANCE;
        let themed = if dark_ink { light } else { dark };
        if minimum_contrast(themed, &[ink]) >= target {
            Some(themed)
        } else {
            // Formula endpoints, not skin colours: the fallback keeps the
            // same light/dark direction as the failed theme member.
            let channel = if dark_ink { u8::MAX } else { u8::MIN };
            Some(Color::from_channels(channel, channel, channel))
        }
    }

    /// An unlit face mark mixed 12% towards `ink`. A yielding face samples
    /// the wall under that mark, so the result stays visible on light and
    /// dark strip walls.
    pub(crate) fn unlit(&self, ink: Color, solid: Color, area: InkBox) -> Color {
        let Some(wall) = self.wall.as_ref() else {
            return mix_colour(ink, solid, 0.88);
        };
        let rect = wall.transform.rect(area);
        let sampled = sample(wall, rect, None).unwrap_or([solid, solid]);
        let beneath = Color::from_channels(
            sampled[0].red.midpoint(sampled[1].red),
            sampled[0].green.midpoint(sampled[1].green),
            sampled[0].blue.midpoint(sampled[1].blue),
        );
        mix_colour(beneath, ink, 0.12)
    }

    /// The face's ground: `colour`, or transparent when the face yields.
    pub(crate) fn ground(
        &self,
        width: u32,
        height: u32,
        colour: Color,
    ) -> Result<Raster, RenderError> {
        let alpha = if self.yields() { 0 } else { u8::MAX };
        Ok(Raster::filled(
            width,
            height,
            Rgba::new(colour.red, colour.green, colour.blue, alpha),
        )?)
    }

    /// Runs `draw` for a face raster that lands on the canvas scaled by
    /// `scale` with its origin at (`x0`, `y0`) in the current frame.
    pub(crate) fn placed<R>(
        &mut self,
        x0: f64,
        y0: f64,
        scale: f64,
        draw: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let Some(saved) = self.wall.as_ref().map(|wall| wall.transform) else {
            return draw(self);
        };
        // A panel belongs to the face it was laid for, in that face's frame.
        let saved_panel = self.wall.as_mut().and_then(|wall| wall.panel.take());
        if let Some(wall) = self.wall.as_mut() {
            wall.transform = Transform {
                x0: saved.x0 + x0 * saved.scale,
                y0: saved.y0 + y0 * saved.scale,
                scale: saved.scale * scale,
            };
        }
        let result = draw(self);
        if let Some(wall) = self.wall.as_mut() {
            wall.transform = saved;
            wall.panel = saved_panel;
        }
        result
    }

    /// Authored or theme text over `area`.
    pub(crate) fn text(
        &mut self,
        palette: &KeyPalette,
        requested: Color,
        ground: Color,
        area: InkBox,
    ) -> Color {
        self.wall_text(palette, requested, ground, area, None)
            .unwrap_or_else(|| palette.face_text(requested, ground))
    }

    /// Text resolved over what lies beneath `area`: the wall, with `drawn`
    /// (the face drawn so far in the current frame) over it. `None` where the
    /// caller's own solid rule applies: a face that keeps its ground, or a
    /// box whose every pixel `drawn` covers opaquely (the rule
    /// for the pixels an image covers).
    pub(crate) fn wall_text(
        &mut self,
        palette: &KeyPalette,
        requested: Color,
        ground: Color,
        area: InkBox,
        drawn: Option<&Raster>,
    ) -> Option<Color> {
        let endpoints = self.resolve(
            Some(palette),
            &[requested],
            ground,
            area,
            TEXT_TARGET,
            drawn,
        )?;
        Some(self.noted(palette.face_text_for(requested, &endpoints)))
    }

    /// An authored text colour, a user's (`State.colour`) or a plugin's,
    /// over what lies beneath `area` (as [`Self::wall_text`]): kept exactly;
    /// where it fails [`TEXT_TARGET`] against the endpoints a scrim is laid
    /// under its box, and the colour still stays.
    /// `None` where the caller's solid rule applies.
    pub(crate) fn authored(
        &mut self,
        colour: Color,
        ground: Color,
        area: InkBox,
        drawn: Option<&Raster>,
    ) -> Option<Color> {
        self.resolve(None, &[colour], ground, area, TEXT_TARGET, drawn)?;
        Some(self.noted(colour))
    }

    /// Default face ink over `area`; `target` is
    /// [`TEXT_TARGET`] for text, [`GLYPH_TARGET`] for a glyph, icon or arc.
    pub(crate) fn ink(
        &mut self,
        palette: &KeyPalette,
        ground: Color,
        area: InkBox,
        target: f64,
    ) -> Color {
        match self.resolve(Some(palette), &[], ground, area, target, None) {
            Some(endpoints) => {
                let glyph = (target < TEXT_TARGET)
                    .then(|| glyph_ink(palette, None, endpoints))
                    .flatten();
                let ink = glyph.unwrap_or_else(|| palette.face_ink_for(&endpoints));
                self.noted(ink)
            }
            None => palette.face_ink(ground),
        }
    }

    /// A theme role used as ink over `area`: an accent, or a role a face
    /// names as its text or glyph colour;
    /// `target` is [`TEXT_TARGET`] for text, [`GLYPH_TARGET`] for a glyph,
    /// icon or arc. The role is kept or toned hue-preserving to the target;
    /// only where no toning reaches it does a glyph take the better member
    /// of the ink pair, and then the face ink.
    pub(crate) fn accent(
        &mut self,
        palette: &KeyPalette,
        accent: Color,
        ground: Color,
        area: InkBox,
        target: f64,
    ) -> Color {
        match self.resolve(Some(palette), &[accent], ground, area, target, None) {
            Some(endpoints) => {
                let ink = KeyPalette::toned_role(accent, &endpoints, target)
                    .or_else(|| {
                        (target < TEXT_TARGET)
                            .then(|| glyph_ink(palette, None, endpoints))
                            .flatten()
                    })
                    .unwrap_or_else(|| palette.face_ink_for(&endpoints));
                self.noted(ink)
            }
            None => palette.face_role_for(accent, &[ground], target),
        }
    }

    /// The colours the ink is resolved against, or `None` for the solid
    /// rule (see [`Self::wall_text`]). Lays a scrim under the box when no
    /// candidate reaches `target`, nor (with a `palette`) any member of its
    /// ink pair; an authored colour passes no palette, as only it is drawn.
    fn resolve(
        &mut self,
        palette: Option<&KeyPalette>,
        candidates: &[Color],
        ground: Color,
        area: InkBox,
        target: f64,
        drawn: Option<&Raster>,
    ) -> Option<[Color; 2]> {
        let wall = self.wall.as_mut()?;
        let rect = wall.transform.rect(area);
        let sampled = sample(
            wall,
            rect.grown((SAMPLE_GROWTH * wall.unit).round() as i64),
            drawn,
        )?;
        let (against, scrimmed) = if let Some(settled) = wall.settled.as_ref() {
            // Second pass: a box under a settled scrim lies wholly under it.
            match settled.iter().find(|(scrim, _)| scrim.overlaps(rect)) {
                Some((_, colour)) => (
                    sampled.map(|beneath| over(*colour, SCRIM_ALPHA, beneath)),
                    true,
                ),
                None => (sampled, false),
            }
        } else {
            wall.boxes.push(rect);
            let pair = palette.map(KeyPalette::ink_pair);
            let face_ink = palette
                .filter(|_| wall.panel.is_some())
                .map(|palette| palette.face_ink_for(&sampled));
            let reaches = candidates
                .iter()
                .chain(pair.iter().flatten())
                .chain(face_ink.iter())
                .any(|ink| minimum_contrast(*ink, &sampled) >= target);
            if reaches {
                (sampled, false)
            } else if wall.panel.is_some() {
                // The face's one panel gives the legibility: the whole panel
                // rises to its 75 % cap, not a scrim under this box. Text
                // still short at the cap takes a halo when it is drawn.
                wall.panel_short = true;
                (sampled, false)
            } else {
                let scrim = rect.grown((SCRIM_GROWTH * wall.unit).round() as i64);
                wall.scrims.push((scrim, ground));
                (
                    sampled.map(|colour| over(ground, SCRIM_ALPHA, colour)),
                    true,
                )
            }
        };
        #[cfg(not(test))]
        let _ = scrimmed;
        #[cfg(test)]
        {
            self.pending = Some(Resolution {
                area,
                ink: ground,
                against,
                target,
                scrim: scrimmed,
            });
        }
        Some(against)
    }

    /// The finished slot: `face` as it is when it keeps its ground,
    /// otherwise the wall crop, the merged scrims, then `face`.
    pub(crate) fn finish(self, face: Raster) -> Result<Raster, RenderError> {
        let Some(wall) = self.wall else {
            return Ok(face);
        };
        // clone: the slot owns its own copy of the wall slice it is drawn on.
        let mut slot = wall.crop.clone();
        let scrims = wall.settled.unwrap_or_else(|| merged(wall.scrims));
        for (rect, colour) in scrims {
            paint_scrim(&mut slot, rect, colour, SCRIM_RADIUS * wall.unit)?;
        }
        composite(&mut slot, &face, 0, 0)?;
        Ok(slot)
    }
}

/// The scrims merged, then each grown over the whole of every box
/// it overlaps (the box plus the scrim margin) and merged again, until none
/// grows. Each round only grows a scrim, inside the union of the boxes'
/// covers, so the loop ends.
fn settled(scrims: Vec<(Rect, Color)>, boxes: &[Rect], margin: i64) -> Vec<(Rect, Color)> {
    let mut scrims = merged(scrims);
    loop {
        let mut grown = false;
        for (scrim, _) in &mut scrims {
            for area in boxes {
                let cover = scrim.union(area.grown(margin));
                if scrim.overlaps(*area) && cover != *scrim {
                    *scrim = cover;
                    grown = true;
                }
            }
        }
        scrims = merged(scrims);
        if !grown {
            return scrims;
        }
    }
}

/// Scrims that overlap become one scrim covering their union, in the colour
/// of the first.
fn merged(mut scrims: Vec<(Rect, Color)>) -> Vec<(Rect, Color)> {
    let mut changed = true;
    while changed {
        changed = false;
        let mut index = 0;
        while index < scrims.len() {
            let mut other = index + 1;
            while other < scrims.len() {
                let (Some(first), Some(second)) = (scrims.get(index), scrims.get(other)) else {
                    break;
                };
                if first.0.overlaps(second.0) {
                    let union = first.0.union(second.0);
                    if let Some(first) = scrims.get_mut(index) {
                        first.0 = union;
                    }
                    scrims.remove(other);
                    changed = true;
                } else {
                    other += 1;
                }
            }
            index += 1;
        }
    }
    scrims
}

/// Blends a rounded scrim rectangle onto `slot`, anti-aliased at its corners.
fn paint_scrim(
    slot: &mut Raster,
    rect: Rect,
    colour: Color,
    radius: f64,
) -> Result<(), RenderError> {
    let width = slot.width();
    let height = slot.height();
    let left = rect.left as f64;
    let top = rect.top as f64;
    let right = rect.right as f64;
    let bottom = rect.bottom as f64;
    let radius = radius
        .min((right - left) / 2.0)
        .min((bottom - top) / 2.0)
        .max(0.0);
    let bytes = slot.as_rgba8_mut();
    for y in rect.top.max(0)..rect.bottom.min(i64::from(height)) {
        for x in rect.left.max(0)..rect.right.min(i64::from(width)) {
            let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
            let cx = px.clamp(left + radius, right - radius);
            let cy = py.clamp(top + radius, bottom - radius);
            let distance = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
            let coverage = (radius + 0.5 - distance).clamp(0.0, 1.0);
            if coverage <= 0.0 {
                continue;
            }
            let alpha = (f64::from(SCRIM_ALPHA) * coverage).round() as u8;
            let offset = pixel_offset(width, x as u32, y as u32)?;
            if let Some(target) = bytes.get_mut(offset..offset + 4) {
                blend_pixel(target, [colour.red, colour.green, colour.blue, alpha]);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;

mod sampling;
pub(crate) use sampling::canvas_endpoints;
use sampling::{glyph_ink, luminance, mix_colour, over, sample};

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::Resolution;
