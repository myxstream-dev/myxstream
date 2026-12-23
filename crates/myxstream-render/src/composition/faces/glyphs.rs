//! Native face glyph resolution and fallback drawing.

use super::{
    Color, FaceWeight, GlyphRequest, GlyphStyle, KeyLabel, KeyPalette, LabelAnchor, Raster,
    RenderError, Renderer, Rgba, channel_glyph, composite_tinted, draw_deck_key_band, fill_disc,
    glyph_field, rgba,
};

impl Renderer {
    /// The identity fallback for a stored Deck-Key glyph: a
    /// disc carrying the missing glyph id's first letter.
    pub(in crate::composition) fn render_missing_glyph(
        &self,
        request: GlyphRequest<'_>,
        pixels: u32,
        palette: &KeyPalette,
        authored_field: Option<Color>,
        mask: Option<(Color, Color)>,
    ) -> Result<Raster, RenderError> {
        let field = glyph_field(request, palette, authored_field);
        let original_ink = match request.style {
            GlyphStyle::Fixed { ink, .. } => ink,
            GlyphStyle::Themed => palette.face_ink(field),
        };
        let (ink, field) = mask.unwrap_or((original_ink, field));
        let mut raster = Raster::filled(
            pixels,
            pixels,
            Rgba::new(
                field.red,
                field.green,
                field.blue,
                if mask.is_some() { 0 } else { 255 },
            ),
        )?;
        if mask.is_none() {
            draw_deck_key_band(&mut raster)?;
        }
        let radius = f64::from(pixels) / 4.0;
        fill_disc(
            &mut raster,
            (f64::from(pixels) / 2.0, f64::from(pixels) * 29.0 / 72.0),
            radius,
            rgba(ink),
        )?;
        let letter = request
            .id
            .chars()
            .find(|character| character.is_alphanumeric())
            .unwrap_or('?')
            .to_uppercase()
            .collect::<String>();
        self.draw_key_label(
            &mut raster,
            &KeyLabel {
                text: &letter,
                size: u16::try_from(pixels.saturating_mul(3) / 8).unwrap_or(u16::MAX),
                minimum_size: 6,
                colour: field,
                weight: FaceWeight::Bold,
                x: pixels / 2,
                anchor: LabelAnchor::Middle,
                maximum_width: pixels / 2,
                centre_y: pixels.saturating_mul(29) / 72,
                ink_centred: true,
                halo: None,
            },
        )?;
        Ok(raster)
    }

    /// Draw a dial identity from either the mixer channel namespace or a
    /// face-owned glyph id. Missing ids keep the established letter disc.
    #[expect(
        clippy::too_many_arguments,
        reason = "the icon needs its target identity, palette and scaled box"
    )]
    pub(super) fn draw_dial_icon(
        &self,
        raster: &mut Raster,
        icon: Option<&str>,
        name: &str,
        palette: &KeyPalette,
        left: u32,
        top: u32,
        size: u32,
        colour: Color,
        channel: bool,
    ) -> Result<(), RenderError> {
        if !channel
            && let Some(icon) = icon
            && self.draw_face_glyph(raster, icon, left, top, size, colour)?
        {
            return Ok(());
        }
        self.draw_face_icon(raster, icon, name, palette, left, top, size, colour)
    }

    /// Draw a Volume face's channel icon from the `channel-{icon}` mask, as
    /// the M3 and K1 keys do. When the target names an icon that has no
    /// mask, a disc carrying the target name's first letter stands in, so a
    /// configured dial never loses its identity mark.
    #[expect(
        clippy::too_many_arguments,
        reason = "the icon needs its target identity, palette and scaled box"
    )]
    pub(super) fn draw_face_icon(
        &self,
        raster: &mut Raster,
        icon: Option<&str>,
        name: &str,
        palette: &KeyPalette,
        left: u32,
        top: u32,
        size: u32,
        colour: Color,
    ) -> Result<(), RenderError> {
        let Some(icon) = icon else {
            return Ok(());
        };
        if self.draw_face_glyph(raster, &channel_glyph(icon), left, top, size, colour)? {
            return Ok(());
        }
        let radius = f64::from(size) / 2.0;
        fill_disc(
            raster,
            (f64::from(left) + radius, f64::from(top) + radius),
            radius,
            rgba(colour),
        )?;
        let letter = name
            .chars()
            .find(|character| character.is_alphanumeric())
            .unwrap_or('?')
            .to_uppercase()
            .collect::<String>();
        // The stand-in letter is a bold capital whose ink is centred on the
        // disc, sized to fit inside it.
        self.draw_key_label(
            raster,
            &KeyLabel {
                text: &letter,
                size: u16::try_from(size.saturating_mul(3) / 4).unwrap_or(u16::MAX),
                minimum_size: 6,
                colour: palette.face_ink(colour),
                weight: FaceWeight::Bold,
                x: left.saturating_add(size / 2),
                anchor: LabelAnchor::Middle,
                maximum_width: size,
                centre_y: top.saturating_add(size / 2),
                ink_centred: true,
                halo: None,
            },
        )
    }

    pub(super) fn draw_face_glyph(
        &self,
        raster: &mut Raster,
        glyph: &str,
        left: u32,
        top: u32,
        size: u32,
        color: Color,
    ) -> Result<bool, RenderError> {
        // A resolver's own raster wins; otherwise the bundled Deck Key mask of
        // the same id supplies the glyph.
        let source = match self.face_glyphs.resolve(glyph, size) {
            Some(source) => source,
            None => match self.face_glyphs.resolve_masks(glyph) {
                Some(masks) => {
                    super::super::face_glyph_from_masks(masks, size, &self.face_glyph_fallbacks)?
                }
                None => return Ok(false),
            },
        };
        composite_tinted(raster, &source, left, top, size, color)?;
        Ok(true)
    }
}
