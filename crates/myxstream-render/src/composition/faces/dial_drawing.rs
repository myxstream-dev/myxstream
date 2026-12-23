//! Dial readout, identity-row, and multimedia-tile drawing.

use super::{
    Color, FaceHalo, FaceText, FaceWeight, FontFamily, HorizontalAnchor, Identity, KeyLabel,
    KeyPalette, LabelAnchor, NAME_ICON_GAP, Raster, RenderError, Renderer, Rgba, RowColours,
    SEND_ARROW, SEND_PAIR_WIDTH, SlotStyle, Strip, capped_title_size, darken, draw_icon_slash,
    fill_box, fill_polygon, fill_rect, fill_rounded_rect, ink_bounds, kept_letters, rgba,
};

impl Renderer {
    /// Draws a Volume readout, Bold, its ink centred on `centre_y` and
    /// anchored at `x`: its ink's right edge there when `right`, else its
    /// left edge.
    #[expect(
        clippy::too_many_arguments,
        reason = "a readout needs its raster, geometry, text, size, colour and anchor"
    )]
    pub(super) fn draw_readout(
        &self,
        raster: &mut Raster,
        strip: Strip,
        value: &str,
        size: u16,
        colour: Color,
        halo: Option<Color>,
        x: f64,
        centre_y: f64,
        right: bool,
    ) -> Result<(), RenderError> {
        let size = strip.size(size);
        let (area, anchor) = if right {
            (
                (12.0, centre_y - 12.0, x - 12.0, 24.0),
                HorizontalAnchor::Right,
            )
        } else {
            (
                (x, centre_y - 12.0, 188.0 - x, 24.0),
                HorizontalAnchor::Left,
            )
        };
        self.draw_face_text(
            raster,
            &FaceText::new(value, strip.bounds(area), size, colour, anchor)
                .value()
                .halo(halo),
        )
    }

    /// The left edge of a right-aligned readout's drawn ink, in segment
    /// coordinates. Halo sampling uses this exact line area.
    pub(super) fn readout_ink_left(
        &self,
        strip: Strip,
        value: &str,
        size: u16,
        colour: Color,
        right: f64,
    ) -> Result<f64, RenderError> {
        let size = strip.size(size);
        let layer = self.render_layout_text(
            value,
            size,
            colour,
            FaceWeight::Bold,
            false,
            true,
            u32::MAX,
            0,
        )?;
        let ink_width = ink_bounds(&layer).map_or(0, |(left, _, right, _)| {
            right.saturating_sub(left).saturating_add(1)
        });
        Ok(f64::from(strip.x(right).saturating_sub(ink_width)) / strip.scale_x)
    }

    /// Draws a V1 or V3 name row's identity from `left`: a send's icon
    /// pair, or the channel's 24 px icon, with the mute slash when muted.
    /// Returns where the name starts: 8 px after it, or at `left` when
    /// there is no icon (an unconfigured dial).
    #[expect(
        clippy::too_many_arguments,
        reason = "identity drawing needs its scaled box, palette, colours and glyph namespace"
    )]
    pub(super) fn draw_row_identity(
        &self,
        raster: &mut Raster,
        strip: Strip,
        identity: &Identity<'_>,
        palette: &KeyPalette,
        left: f64,
        colours: &RowColours,
        channel_icon: bool,
    ) -> Result<f64, RenderError> {
        if let Some(destination) = identity.destination {
            self.draw_send_pair(
                raster,
                strip,
                identity,
                destination,
                palette,
                left,
                colours.pair,
            )?;
            if let Some(slash) = colours.slash {
                draw_icon_slash(raster, strip, (left, 12.0, 20.0), slash)?;
            }
            return Ok(left + SEND_PAIR_WIDTH + NAME_ICON_GAP);
        }
        if identity.icon.is_none() {
            return Ok(left);
        }
        self.draw_dial_icon(
            raster,
            identity.icon,
            identity.name,
            palette,
            strip.x(left),
            strip.y(10.0),
            strip.side(24.0),
            colours.icon,
            channel_icon,
        )?;
        if let Some(slash) = colours.slash {
            draw_icon_slash(raster, strip, (left, 10.0, 24.0), slash)?;
        }
        Ok(left + 24.0 + NAME_ICON_GAP)
    }

    /// Draws a send's source → destination pair from `left` on the name
    /// row: 20 px icons centred on y 22 and a 12 px
    /// arrow, a 2 px shaft and a filled head, 6 px from each.
    #[expect(
        clippy::too_many_arguments,
        reason = "the pair needs its raster, geometry, both icons, palette, position and colour"
    )]
    pub(super) fn draw_send_pair(
        &self,
        raster: &mut Raster,
        strip: Strip,
        identity: &Identity<'_>,
        destination: &str,
        palette: &KeyPalette,
        left: f64,
        colour: Color,
    ) -> Result<(), RenderError> {
        let destination_name = identity
            .name
            .split(SEND_ARROW)
            .nth(1)
            .map_or(identity.name, str::trim);
        self.draw_face_icon(
            raster,
            identity.icon,
            identity.name,
            palette,
            strip.x(left),
            strip.y(12.0),
            strip.side(20.0),
            colour,
        )?;
        let arrow = left + 26.0;
        fill_box(raster, strip, (arrow, 21.0, 8.0, 2.0), colour)?;
        fill_polygon(
            raster,
            &[
                strip.point(arrow + 6.0, 17.5),
                strip.point(arrow + 12.0, 22.0),
                strip.point(arrow + 6.0, 26.5),
            ],
            rgba(colour),
        )?;
        self.draw_face_icon(
            raster,
            Some(destination),
            destination_name,
            palette,
            strip.x(left + 44.0),
            strip.y(12.0),
            strip.side(20.0),
            colour,
        )
    }

    /// Draws a name, title or placeholder on the name row (y 10 to 34) from
    /// `left` to `right`, 16 px semibold, elided. A send's title is drawn
    /// only where it keeps at least four letters.
    #[expect(
        clippy::too_many_arguments,
        reason = "the name needs its raster, geometry, text, send rule, box and colour"
    )]
    pub(super) fn draw_row_name(
        &self,
        raster: &mut Raster,
        strip: Strip,
        name: Option<&str>,
        send: bool,
        left: f64,
        right: f64,
        colour: Color,
        halo: Option<Color>,
        style: SlotStyle,
    ) -> Result<(), RenderError> {
        let Some(name) = name.filter(|name| !name.is_empty()) else {
            return Ok(());
        };
        let bounds = strip.bounds((left, 10.0, right - left, 24.0));
        if bounds.width == 0 {
            return Ok(());
        }
        let size = capped_title_size(strip.size(16), style.font_size);
        if send
            && kept_letters(&self.elide_face_line(
                name,
                size,
                FaceWeight::SemiBold,
                bounds.width,
            )?) < 4
        {
            return Ok(());
        }
        let unstyled = style.font_family == FontFamily::Sans && !style.bold && !style.italic;
        if unstyled {
            return self.draw_face_text(
                raster,
                &FaceText::new(
                    name,
                    bounds,
                    size,
                    style.text_color.unwrap_or(colour),
                    HorizontalAnchor::Left,
                )
                .halo(halo),
            );
        }
        self.draw_key_title(
            raster,
            &KeyLabel {
                text: name,
                x: bounds.x,
                centre_y: bounds.y + bounds.height / 2,
                maximum_width: bounds.width,
                size,
                // Native dial names elide at their designed size. Authored
                // typography must not turn a caption into tiny fitted text.
                minimum_size: size,
                weight: FaceWeight::SemiBold,
                colour,
                halo: halo.map(|colour| FaceHalo {
                    colour,
                    radius: if size >= 18 { 2 } else { 1 },
                }),
                anchor: LabelAnchor::Start,
                ink_centred: false,
            },
            style,
        )
    }

    /// The Multimedia card's tile: a 64 px
    /// miniature on-key with radius 6 corners, the `field`, the dark band
    /// from 53 px down, a dither row of 3 px squares every 6 px above it,
    /// and `glyph` in `ink` in a 32 px box at (16, 10), all in tile pixels.
    pub(super) fn multimedia_tile(
        &self,
        strip: Strip,
        field: Color,
        glyph: &str,
        ink: Color,
    ) -> Result<Raster, RenderError> {
        let side = strip.side(64.0);
        let at = |value: f64| (value * strip.unit).round().max(0.0) as u32;
        let mut tile = Raster::filled(side, side, rgba(field))?;
        let band = rgba(darken(field, 0.28));
        let band_top = at(53.0);
        fill_rect(
            &mut tile,
            0,
            band_top,
            side,
            side.saturating_sub(band_top),
            band,
        )?;
        let (block, pitch) = (at(3.0).max(1), at(6.0).max(1));
        let mut left = at(1.0);
        while left.saturating_add(block) <= side {
            fill_rect(
                &mut tile,
                left,
                band_top.saturating_sub(block),
                block,
                block,
                band,
            )?;
            left = left.saturating_add(pitch);
        }
        let _drew =
            self.draw_face_glyph(&mut tile, glyph, at(16.0), at(10.0), strip.side(32.0), ink)?;
        let mut corners = Raster::filled(side, side, Rgba::new(0, 0, 0, 0))?;
        fill_rounded_rect(&mut corners, 0, 0, side, side, strip.len(6.0), band)?;
        for (pixel, corner) in tile
            .as_rgba8_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(corners.as_rgba8().as_chunks::<4>().0)
        {
            pixel[3] = ((u16::from(pixel[3]) * u16::from(corner[3]) + 127) / 255) as u8;
        }
        Ok(tile)
    }
}
