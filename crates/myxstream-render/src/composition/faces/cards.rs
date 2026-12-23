//! Action Wheel and Action Trigger card composition.

use super::{
    CARD_HEIGHT, CARD_WIDTH, CardSlot, Color, ComposeInput, Cow, DialBackground, FaceGround,
    FaceText, FaceWeight, HorizontalAnchor, KeyLabel, LabelAnchor, Raster, RenderError, Renderer,
    Rgba, ScrollRender, SegmentComposition, SlotImage, Strip, TRIGGER_CAPTION_Y, TRIGGER_COLUMN,
    TURN_GAP, TURN_HEIGHT, TURN_WIDTH, TriggerSlot, TurnMark, UNAVAILABLE_KEEP, composite,
    dial_ground, draw_dashed_square, fill_polygon, ink_bounds, mix, resize, rgba,
};

impl Renderer {
    /// Composes the Action Wheel's selected-key card into `slot`.
    ///
    /// The card has the Multimedia card's geometry: the child's 64 px tile at
    /// (12, 18) and the text column from x 86 to x 188. A name too long for
    /// that column scrolls exactly as the Multimedia title does, at
    /// `elapsed`; `None` draws it at rest, elided. Either way the result
    /// reports whether the name overflows and its scroll identity, so deckd
    /// paces the scroll frames as it paces every other marked line.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] when the fixed-size raster or one of its
    /// text/image layers cannot be composed, or
    /// [`RenderError::ImageTooLarge`] when the wall crop is not 200 × 100.
    pub fn compose_wheel_card(
        &self,
        face: Option<&Raster>,
        name: &str,
        readout: &str,
        slot: CardSlot<'_>,
        elapsed: Option<std::time::Duration>,
    ) -> Result<SegmentComposition, RenderError> {
        let strip = Strip::new(CARD_WIDTH, CARD_HEIGHT);
        let (mut image, plate) = Self::card_layer(slot, strip)?;
        let mut scroll = elapsed.map_or_else(ScrollRender::default, ScrollRender::at);
        if let Some(face) = face {
            let ink = slot.palette.face_ink(plate);
            let dim = mix(ink, plate, UNAVAILABLE_KEEP);
            let tile = if face.width() == 64 && face.height() == 64 {
                Cow::Borrowed(face)
            } else {
                Cow::Owned(resize(face, 64, 64)?)
            };
            composite(&mut image, tile.as_ref(), 12, 18)?;
            self.draw_scrolling_face_text(
                &mut image,
                &FaceText::new(
                    name,
                    strip.bounds((86.0, 18.0, 102.0, 24.0)),
                    strip.size(18),
                    ink,
                    HorizontalAnchor::Left,
                )
                .bold(),
                true,
                &mut scroll,
            )?;
            self.draw_face_text(
                &mut image,
                &FaceText::new(
                    readout,
                    strip.bounds((86.0, 44.0, 102.0, 24.0)),
                    strip.size(14),
                    dim,
                    HorizontalAnchor::Left,
                ),
            )?;
        }
        Ok(SegmentComposition {
            raster: Self::card_on_slot(slot, &image)?,
            scrolling: scroll.overflow,
            scroll_key: scroll.scroll_key(),
        })
    }

    /// Composes the Action Trigger's three fixed columns into
    /// `slot`. `status` replaces the three captions with one centred line.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] when a child tile cannot be resized or a
    /// raster, text or vector layer cannot be composed, or
    /// [`RenderError::ImageTooLarge`] when the wall crop is not 200 × 100.
    pub fn compose_trigger_strip(
        &self,
        slots: [TriggerSlot<'_>; 3],
        status: Option<&str>,
        slot: CardSlot<'_>,
    ) -> Result<Raster, RenderError> {
        let strip = Strip::new(CARD_WIDTH, CARD_HEIGHT);
        let (mut image, plate) = Self::card_layer(slot, strip)?;
        let ink = slot.palette.face_ink(plate);
        let dim = mix(ink, plate, 0.25);
        for (centre, column) in [40_u32, 100, 160].into_iter().zip(slots) {
            let occupied = column.face.is_some();
            if let Some(slot_face) = column.face {
                let side = (40_u32 * u32::from(column.scale.clamp(80, 120)) + 50) / 100;
                let face = if slot_face.width() == side && slot_face.height() == side {
                    Cow::Borrowed(slot_face)
                } else {
                    Cow::Owned(resize(slot_face, side, side)?)
                };
                let left = i64::from(centre) - i64::from(side / 2) + i64::from(column.offset_x);
                let top = 18_i64 + (40_i64 - i64::from(side)) / 2;
                composite(&mut image, face.as_ref(), left, top)?;
            } else {
                draw_dashed_square(&mut image, centre - 20, 18, 40, dim)?;
            }
            if status.is_some() {
                continue;
            }
            let colour = if occupied { ink } else { dim };
            if let Some(mark) = column.mark {
                self.draw_marked_caption(&mut image, column.caption, mark, centre, colour)?;
            } else {
                self.draw_key_label(
                    &mut image,
                    &KeyLabel {
                        text: column.caption,
                        size: 14,
                        minimum_size: 14,
                        colour,
                        weight: FaceWeight::SemiBold,
                        x: centre,
                        anchor: LabelAnchor::Middle,
                        maximum_width: TRIGGER_COLUMN,
                        centre_y: TRIGGER_CAPTION_Y,
                        ink_centred: true,
                        halo: None,
                    },
                )?;
            }
        }
        if let Some(status) = status {
            self.draw_key_label(
                &mut image,
                &KeyLabel {
                    text: status,
                    size: 14,
                    minimum_size: 14,
                    colour: ink,
                    weight: FaceWeight::SemiBold,
                    x: 100,
                    anchor: LabelAnchor::Middle,
                    maximum_width: 176,
                    centre_y: TRIGGER_CAPTION_Y,
                    ink_centred: true,
                    halo: None,
                },
            )?;
        }
        Self::card_on_slot(slot, &image)
    }

    fn card_layer(slot: CardSlot<'_>, strip: Strip) -> Result<(Raster, Color), RenderError> {
        use super::SlotBackground;

        let palette = slot.palette;
        if matches!(
            slot.style.face_background,
            SlotBackground::Plate(_)
                | SlotBackground::ThemedDial(_)
                | SlotBackground::Transparent(_)
        ) {
            let surface = slot.style.field_colour(palette.background_deep);
            let canvas = Raster::filled(
                CARD_WIDTH,
                CARD_HEIGHT,
                Rgba::new(surface.red, surface.green, surface.blue, 0),
            )?;
            return Ok((canvas, surface));
        }
        let plate = palette.key_surface;
        let canvas = dial_ground(
            CARD_WIDTH,
            CARD_HEIGHT,
            strip,
            DialBackground::Plate,
            plate,
            palette,
            &mut FaceGround::solid(),
        )?;
        Ok((canvas, plate))
    }

    /// A turn slot's caption: its word, a 3 px gap and the 9 × 10 px
    /// triangle, centred together in the 56 px column, as
    /// `faces/mock/trigger-strip-all-empty.png` spaces `Turn ◀`. The face
    /// font has no triangle glyph, so the mark is a device-pixel vector.
    pub(super) fn draw_marked_caption(
        &self,
        canvas: &mut Raster,
        text: &str,
        mark: TurnMark,
        centre: u32,
        colour: Color,
    ) -> Result<(), RenderError> {
        let mut layer = Raster::filled(canvas.width(), canvas.height(), Rgba::new(0, 0, 0, 0))?;
        self.draw_key_label(
            &mut layer,
            &KeyLabel {
                text,
                size: 14,
                minimum_size: 14,
                colour,
                weight: FaceWeight::SemiBold,
                x: 0,
                anchor: LabelAnchor::Start,
                maximum_width: TRIGGER_COLUMN - TURN_GAP - TURN_WIDTH,
                centre_y: TRIGGER_CAPTION_Y,
                ink_centred: true,
                halo: None,
            },
        )?;
        let (ink_left, text_width) = ink_bounds(&layer).map_or((0, 0), |(left, _, right, _)| {
            (left, right.saturating_sub(left).saturating_add(1))
        });
        let gap = if text_width == 0 { 0 } else { TURN_GAP };
        let group = text_width + gap + TURN_WIDTH;
        let start = centre.saturating_sub(group / 2);
        composite(canvas, &layer, i64::from(start) - i64::from(ink_left), 0)?;
        let near = f64::from(start + text_width + gap);
        let far = near + f64::from(TURN_WIDTH);
        let middle = f64::from(TRIGGER_CAPTION_Y);
        let half = f64::from(TURN_HEIGHT) / 2.0;
        let points = match mark {
            TurnMark::Left => [(far, middle - half), (near, middle), (far, middle + half)],
            TurnMark::Right => [(near, middle - half), (far, middle), (near, middle + half)],
        };
        fill_polygon(canvas, &points, rgba(colour))
    }

    /// `card` on its slot's ground: the stored Background colour,
    /// else the page's touch-strip crop the slot yields to, else the strip's
    /// theme ground, exactly as a Multimedia card's plate stands on it.
    pub(super) fn card_on_slot(slot: CardSlot<'_>, card: &Raster) -> Result<Raster, RenderError> {
        if slot
            .wall
            .is_some_and(|wall| wall.width() != card.width() || wall.height() != card.height())
        {
            return Err(RenderError::ImageTooLarge);
        }
        let input = ComposeInput {
            title: "",
            readout: "",
            image: SlotImage::None,
            state_image: SlotImage::None,
            style: *slot.style,
            palette: slot.palette,
        };
        let ground = slot.wall.map_or_else(FaceGround::strip, FaceGround::over);
        let mut canvas = Self::face_canvas(card.width(), card.height(), &input, &ground)?;
        if slot.style.full_deck_key_band
            && !slot.style.inherit_background
            && !matches!(
                slot.style.face_background,
                super::SlotBackground::Transparent(_)
            )
        {
            super::super::draw_deck_key_band_rect(&mut canvas, 100)?;
        }
        composite(&mut canvas, card, 0, 0)?;
        ground.finish(canvas)
    }
}
