//! Native key dispatch and key-face composition.

use myxstream_actions::presentation::LegacyFaceField;

use super::{
    Alignment, AudioKeyTarget, AudioKeyTargetKind, CaptionStyle, ClockWeight, Color, ComposeInput,
    FaceGround, FaceTextLayout, FaceTime, FaceWeight, GaugeKeyFace, InfobarPage, InfobarPalette,
    KeyLabel, KeyPalette, LabelAnchor, NativeFace, Raster, RenderError, Renderer, Rgba,
    ScrollRender, SlotBackground, SlotStyle, TEXT_TARGET, TimerBackground, TimerKeyFace,
    VolumeKeyAction, bar_fill, capped_title_size, channel_glyph, darken, draw_colour_key_band,
    draw_deck_key_band, draw_deck_key_band_rect, draw_pair_arrow, effective_title_position,
    face_text_regions, fill_pill, fill_rect, finite_clamp, key_text_size, mix, mute_word, opaque,
    place_ink_centred, rgba, role_color, scaled, stroke_line, volume_key_value,
};

impl Renderer {
    #[expect(
        clippy::too_many_lines,
        reason = "the exhaustive typed-face dispatch keeps the renderer contract in one place"
    )]
    #[expect(
        clippy::too_many_arguments,
        reason = "face composition keeps geometry, time, ground and scroll state explicit"
    )]
    pub(in crate::composition) fn render_native_face(
        &self,
        width: u32,
        height: u32,
        face: &NativeFace,
        input: &ComposeInput<'_>,
        time: Option<FaceTime>,
        ground: &mut FaceGround<'_>,
        scroll: &mut ScrollRender,
    ) -> Result<Raster, RenderError> {
        let title_position = effective_title_position(input);
        let title_shows = input.style.show_title && !input.title.is_empty();
        match face {
            NativeFace::Text { text, role, fill } => self.render_text_face(
                (width, height),
                text,
                role,
                *fill,
                input.style.text_color,
                input.style.background_color,
                (role == "nav" && !input.readout.is_empty()).then_some(input.readout),
                title_shows.then_some(title_position),
                input.palette,
                ground,
            ),
            NativeFace::TimerKey(face) => self.render_timer_key(width, height, face, input, ground),
            NativeFace::GaugeKey(face) => self.render_gauge_key(
                width,
                height,
                face,
                if !input.style.show_title {
                    ""
                } else if input.title.is_empty() {
                    &face.title
                } else {
                    input.title
                },
                input.palette,
                ground,
                input.style,
            ),
            NativeFace::Clock(options) => {
                let mut options = options.clone(); // clone: the state title is this render's effective caption.
                let mut caption_style =
                    CaptionStyle::from_slot(input.style).with_preserved_case(true);
                // The typed timer state, never its text prefix, owns both the
                // caption slot and its fixed face style.
                options.label = if options.timer.is_some() {
                    options.label.clone() // clone: the scheduler formatted this pass's timer caption.
                } else if options.timer_done {
                    String::from("TIMER DONE")
                } else if !input.style.show_title {
                    String::new()
                } else if input.title.is_empty() {
                    options.label.clone() // clone: the owned render options retain their configured fallback.
                } else {
                    input.title.to_owned()
                };
                if options.timer.is_some() || options.timer_done {
                    caption_style = CaptionStyle::timer(input.style.text_color, ClockWeight::Bold);
                }
                self.render_clock_scrolled(
                    width,
                    height,
                    &options,
                    time.ok_or(RenderError::FaceTimeRequired)?,
                    title_position,
                    false,
                    caption_style,
                    input.palette,
                    ground,
                    scroll,
                )
            }
            NativeFace::WorldClock(options) => {
                let mut options = options.clone(); // clone: the state title is this render's effective caption.
                options.label = if !input.style.show_title {
                    String::new()
                } else if input.title.is_empty() {
                    options.label
                } else {
                    input.title.to_owned()
                };
                self.render_world_clock_scrolled(
                    width,
                    height,
                    &options,
                    time.ok_or(RenderError::FaceTimeRequired)?,
                    title_position,
                    false,
                    CaptionStyle::from_slot(input.style).with_preserved_case(true),
                    input.palette,
                    ground,
                    scroll,
                )
            }
            NativeFace::VolumeDial(face) => self.render_volume_dial(
                width,
                height,
                title_shows.then_some(input.title),
                face,
                true,
                true,
                input,
                ground,
            ),
            NativeFace::LevelDial(face) => self.render_level_dial(
                width,
                height,
                title_shows.then_some(input.title),
                face,
                input,
                ground,
            ),
            NativeFace::Multimedia(face) => {
                self.render_multimedia(width, height, face, input, ground, scroll)
            }
            NativeFace::MuteKey {
                target,
                muted,
                available,
            } => {
                let label = if !input.style.show_title {
                    ""
                } else if input.title.is_empty() {
                    &target.name
                } else {
                    input.title
                };
                self.render_mute_key(
                    width,
                    height,
                    target,
                    label,
                    *muted,
                    *available,
                    input.palette,
                    input.style,
                )
            }
            NativeFace::MutePreview { target } => {
                self.render_mute_preview(width, height, target, input.palette)
            }
            NativeFace::VolumeKey {
                target,
                action,
                amount,
                volume,
                muted,
                available,
            } => self.render_volume_key(
                width,
                height,
                target,
                *action,
                *amount,
                *volume,
                *muted,
                *available,
                if !input.style.show_title {
                    ""
                } else if input.title.is_empty() {
                    &target.name
                } else {
                    input.title
                },
                input.readout,
                input.palette,
                input.style,
            ),
            // Not reached: `compose_face`, this function's only caller,
            // lowers every glyph key to its state glyph first. The arm draws
            // the same glyph layer that path draws, on a transparent ground,
            // so the two cannot diverge.
            NativeFace::GlyphKey { glyph, role, .. } => {
                let mut image = Raster::filled(width, height, Rgba::new(0, 0, 0, 0))?;
                if let super::super::SlotImage::Glyph(request) =
                    self.glyph_key_image(glyph, role.as_deref())
                {
                    let key = self.glyph(
                        request,
                        width.min(height),
                        input.palette,
                        input.style.background_color,
                        None,
                    )?;
                    super::super::place_image(
                        &mut image,
                        &key,
                        input.style.image_scale.clamp(1, 200),
                        0,
                        0,
                    )?;
                }
                Ok(image)
            }
            NativeFace::SoundKey { glyph, name } => self.render_sound_key(
                width,
                height,
                glyph,
                if !input.style.show_title {
                    ""
                } else if input.title.is_empty() {
                    name
                } else {
                    input.title
                },
                input.palette,
                input.style,
            ),
            // Only the Infobar slot carries this face (controller `Neo`);
            // a slot without a page context draws it bare.
            NativeFace::Infobar(face) => self.render_infobar(
                width,
                height,
                face,
                InfobarPage {
                    name: "",
                    position: 0,
                    count: 0,
                },
                time.ok_or(RenderError::FaceTimeRequired)?,
                &InfobarPalette::new(input.palette, &myxstream_artwork::ArtworkPalette::default()),
            ),
        }
    }

    #[expect(
        clippy::too_many_lines,
        clippy::too_many_arguments,
        reason = "the fixed key geometry reads top to bottom with its face, palette and target canvas explicit"
    )]
    pub(super) fn render_gauge_key(
        &self,
        width: u32,
        height: u32,
        face: &GaugeKeyFace,
        title: &str,
        palette: &KeyPalette,
        ground: &mut FaceGround<'_>,
        style: SlotStyle,
    ) -> Result<Raster, RenderError> {
        let plate = role_color(&face.plate_colour, palette);
        let old_plate = matches!(style.face_background, SlotBackground::Legacy)
            && face.background == super::DialBackground::Plate;
        let field = if let Some(field) = ground.flat_surface(palette) {
            field
        } else if old_plate {
            plate
        } else {
            palette.background_deep
        };
        let mut image = ground.ground(width, height, field)?;
        if !matches!(style.face_background, SlotBackground::Transparent(_)) {
            draw_deck_key_band(&mut image)?;
        }
        let side = width.min(height);
        let unit = f64::from(side) / 144.0;
        let compact = side <= 80;
        let ink = match style.face_background {
            SlotBackground::Plate(_) | SlotBackground::Transparent(_) => {
                palette.face_text(palette.foreground_bright, field)
            }
            _ if old_plate => palette.ink,
            _ => palette.foreground_bright,
        };
        let dim_ink = mix(ink, field, 0.45);
        let header_ink = if face.available { ink } else { dim_ink };
        let reading_ink = if !face.available {
            dim_ink
        } else if face.warning && !old_plate {
            palette.red
        } else {
            ink
        };
        let meter_ink = if !face.available {
            dim_ink
        } else if face.warning {
            palette.red
        } else if old_plate {
            ink
        } else {
            ground.action_ink(palette, field).unwrap_or(palette.cyan)
        };
        let band_ink = ink;
        let header_size = if compact { 12 } else { scaled(20, unit) };
        let header_x = scaled(if compact { 5 } else { 10 }, unit);
        let header_y = scaled(if compact { 5 } else { 9 }, unit);
        self.draw_face_glyph(
            &mut image,
            &face.glyph,
            header_x,
            header_y,
            header_size,
            if face.available {
                ground.action_ink(palette, field).unwrap_or(header_ink)
            } else {
                header_ink
            },
        )?;
        if !title.is_empty() {
            let title_x = header_x + header_size + scaled(if compact { 3 } else { 6 }, unit);
            self.draw_key_label(
                &mut image,
                &KeyLabel {
                    text: title,
                    size: capped_title_size(
                        if compact { 10 } else { scaled(16, unit) as u16 },
                        style.font_size,
                    ),
                    minimum_size: capped_title_size(
                        if compact { 8 } else { scaled(13, unit) as u16 },
                        style.font_size,
                    ),
                    colour: header_ink,
                    weight: FaceWeight::SemiBold,
                    x: title_x,
                    anchor: LabelAnchor::Start,
                    maximum_width: width.saturating_sub(title_x + header_x),
                    centre_y: header_y + header_size / 2,
                    ink_centred: true,
                    halo: None,
                },
            )?;
        }
        self.draw_key_label(
            &mut image,
            &KeyLabel {
                text: &face.reading,
                size: key_text_size(side, 46, 28),
                minimum_size: key_text_size(side, 30, 18),
                colour: reading_ink,
                weight: FaceWeight::Bold,
                x: width / 2,
                anchor: LabelAnchor::Middle,
                maximum_width: width.saturating_sub(header_x.saturating_mul(2)),
                centre_y: height.saturating_mul(55) / 100,
                ink_centred: true,
                halo: None,
            },
        )?;
        if style.failure_band {
            return Ok(image);
        }
        let band_top = height.saturating_mul(5) / 6;
        let inset = scaled(if compact { 5 } else { 10 }, unit);
        let bar_y = band_top + scaled(if compact { 5 } else { 10 }, unit);
        let bar_height = scaled(if compact { 4 } else { 7 }, unit).max(2);
        let label_space = if face.meter.is_none() || (face.band.is_empty() && face.detail.is_none())
        {
            0
        } else {
            width.saturating_mul(42) / 100
        };
        let bar_width = face.meter.map_or(0, |_| {
            width
                .saturating_sub(inset.saturating_mul(2))
                .saturating_sub(label_space)
        });
        if let Some(meter) = face.meter {
            fill_pill(
                &mut image,
                inset,
                bar_y,
                bar_width,
                bar_height,
                rgba(mix(ink, field, 0.22)),
            )?;
            let fill = u32::from(meter.min(100)).saturating_mul(bar_width) / 100;
            if fill > 0 {
                fill_pill(&mut image, inset, bar_y, fill, bar_height, rgba(meter_ink))?;
            }
        }
        let band_text = face.detail.as_deref().unwrap_or(&face.band);
        if !band_text.is_empty() {
            let (text_x, anchor, maximum_width) = if face.meter.is_some() {
                let text_left = inset + bar_width + scaled(if compact { 2 } else { 5 }, unit);
                (
                    width.saturating_sub(inset),
                    LabelAnchor::End,
                    width.saturating_sub(inset + text_left),
                )
            } else {
                (
                    width / 2,
                    LabelAnchor::Middle,
                    width.saturating_sub(inset.saturating_mul(2)),
                )
            };
            self.draw_key_label(
                &mut image,
                &KeyLabel {
                    text: band_text,
                    size: key_text_size(side, 12, 8),
                    minimum_size: key_text_size(side, 10, 7),
                    colour: band_ink,
                    weight: FaceWeight::Bold,
                    x: text_x,
                    anchor,
                    maximum_width,
                    centre_y: bar_y + bar_height / 2,
                    ink_centred: true,
                    halo: None,
                },
            )?;
        }
        Ok(image)
    }

    /// Running Timer digits replace the glyph while the ordinary Bottom
    /// title remains in the Deck-Key band.
    fn render_timer_key(
        &self,
        width: u32,
        height: u32,
        face: &TimerKeyFace,
        input: &ComposeInput<'_>,
        ground: &mut FaceGround<'_>,
    ) -> Result<Raster, RenderError> {
        let field = ground.flat_surface(input.palette).unwrap_or_else(|| {
            if let Some(field) = input.style.background_color {
                field
            } else if input.style.face_background == SlotBackground::Legacy
                && face.background == TimerBackground::Plate
            {
                role_color(&face.plate_colour, input.palette)
            } else {
                ground.theme_colour(input.palette)
            }
        });
        let mut image = ground.ground(width, height, field)?;
        let text_height = if input.style.show_image {
            if !matches!(input.style.face_background, SlotBackground::Transparent(_)) {
                draw_deck_key_band_rect(&mut image, 100)?;
            }
            height.saturating_sub(height.saturating_mul(30) / 144)
        } else {
            height
        };
        let ink = if let Some(authored) = input.style.text_color {
            ground
                .authored(
                    authored,
                    field,
                    super::InkBox::new(0.0, 0.0, f64::from(width), f64::from(text_height)),
                    Some(&image),
                )
                .unwrap_or(authored)
        } else if let Some(ink) = ground.action_ink(input.palette, field) {
            ink
        } else {
            ground.text(
                input.palette,
                input.palette.foreground_bright,
                field,
                super::InkBox::new(0.0, 0.0, f64::from(width), f64::from(text_height)),
            )
        };
        let design_size = ((height.saturating_mul(76) / 144).max(8) as u16).min(76);
        let mut size = design_size;
        let layer = loop {
            let layer = self.render_face_title_text(
                &face.reading,
                size,
                ink,
                FaceWeight::Regular,
                u32::MAX,
                input.style,
            )?;
            if (layer.width() <= width && layer.height() <= text_height) || size <= 8 {
                break layer;
            }
            size = size.saturating_sub(2).max(8);
        };
        place_ink_centred(&mut image, &layer, width / 2, text_height / 2)?;
        Ok(image)
    }

    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "M3 composes its field, target row, glyph, dither and status band together"
    )]
    pub(super) fn render_mute_key(
        &self,
        width: u32,
        height: u32,
        target: &AudioKeyTarget,
        label: &str,
        muted: bool,
        available: bool,
        palette: &KeyPalette,
        style: SlotStyle,
    ) -> Result<Raster, RenderError> {
        let role = if !available {
            palette.foreground_bright
        } else if muted {
            palette.red
        } else {
            palette.green
        };
        let live = available && !muted;
        let transparent = live && matches!(style.face_background, SlotBackground::Transparent(_));
        let field = if muted && available {
            role
        } else if live && matches!(style.face_background, SlotBackground::Plate(_)) {
            style.field_colour(palette.key_surface)
        } else {
            palette.key_surface
        };
        let mut image = opaque(width, height, field)?;
        let side = width.min(height);
        let unit = f64::from(side) / 144.0;
        let compact = side <= 80;
        let detail_unit = if compact {
            f64::from(side) / 72.0
        } else {
            unit
        };
        // The live outline is at least 2 px, and
        // the live dither lies inside it.
        let outline = scaled(2, unit).max(2);
        if muted || !available {
            draw_deck_key_band(&mut image)?;
        } else if !transparent {
            draw_colour_key_band(&mut image, role, outline)?;
        }
        let glyph_size = scaled(72, unit);
        let glyph_left = width.saturating_sub(glyph_size) / 2;
        let glyph_top = scaled(super::super::GLYPH_BOX_TOP, unit);
        let ink = if muted && available {
            palette.ink
        } else if live && matches!(style.face_background, SlotBackground::Plate(_)) {
            palette.face_ink(field)
        } else {
            role
        };
        self.draw_face_icon(
            &mut image,
            Some(&target.icon),
            &target.name,
            palette,
            glyph_left,
            glyph_top,
            glyph_size,
            ink,
        )?;
        if muted && available {
            // Draw the mute slash across the large identity glyph, inset by
            // 6 px and 3 px thick at key scale.
            stroke_line(
                &mut image,
                (
                    f64::from(glyph_left + scaled(6, unit)),
                    f64::from(glyph_top + scaled(6, unit)),
                ),
                (
                    f64::from(glyph_left + glyph_size.saturating_sub(scaled(6, unit))),
                    f64::from(glyph_top + glyph_size.saturating_sub(scaled(6, unit))),
                ),
                3.0,
                rgba(palette.red),
            )?;
        }
        // The large glyph is the send's source, so the corner carries the
        // rest of its pair: the arrow and the destination, at every size.
        let destination_right = self.draw_send_destination(&mut image, target, side, ink)?;
        let band_top = height.saturating_mul(5) / 6;
        if live && !transparent {
            let outline_colour = mix(role, palette.key_surface, 0.5);
            fill_rect(&mut image, 0, 0, width, outline, rgba(outline_colour))?;
            fill_rect(
                &mut image,
                0,
                height.saturating_sub(outline),
                width,
                outline,
                rgba(outline_colour),
            )?;
            fill_rect(&mut image, 0, 0, outline, height, rgba(outline_colour))?;
            fill_rect(
                &mut image,
                width.saturating_sub(outline),
                0,
                outline,
                height,
                rgba(outline_colour),
            )?;
        }
        let word = mute_word(muted, available);
        let word_colour = if live
            && matches!(
                style.face_background,
                SlotBackground::Plate(_) | SlotBackground::Transparent(_)
            ) {
            palette.face_text(palette.foreground_bright, field)
        } else if available {
            palette.ink
        } else {
            palette.foreground_bright
        };
        // The word is drawn at its exact size, 15 px at 144 px (9 px at
        // 72 px), with its ink centred in the band, so it never meets the
        // key's bottom edge.
        let inset = scaled(if compact { 3 } else { 6 }, detail_unit);
        self.draw_key_label(
            &mut image,
            &KeyLabel {
                text: word,
                size: scaled(if compact { 9 } else { 15 }, detail_unit) as u16,
                minimum_size: scaled(if compact { 8 } else { 13 }, detail_unit) as u16,
                colour: word_colour,
                weight: FaceWeight::Bold,
                x: width / 2,
                anchor: LabelAnchor::Middle,
                maximum_width: width.saturating_sub(inset.saturating_mul(2)),
                centre_y: band_top.saturating_add(height.saturating_sub(band_top) / 2),
                ink_centred: true,
                halo: None,
            },
        )?;
        if !compact {
            let send = target.kind == AudioKeyTargetKind::Send;
            // A send's name follows its destination mark, 10 px clear.
            let x = destination_right.map_or(scaled(10, unit), |right| right + scaled(10, unit));
            // A send name may shrink from 12 to 11 px before it elides, as
            // the drawing's `nameSize`; a channel name elides at 13 px.
            self.draw_key_title(
                &mut image,
                &KeyLabel {
                    text: label,
                    size: scaled(if send { 12 } else { 13 }, unit) as u16,
                    minimum_size: scaled(if send { 11 } else { 13 }, unit) as u16,
                    colour: if live
                        && matches!(style.face_background, SlotBackground::Transparent(_))
                    {
                        palette.face_text(palette.foreground_bright, field)
                    } else {
                        ink
                    },
                    weight: FaceWeight::SemiBold,
                    x,
                    anchor: LabelAnchor::Start,
                    maximum_width: width.saturating_sub(x + scaled(6, unit)),
                    centre_y: scaled(16, unit),
                    ink_centred: false,
                    halo: None,
                },
                style,
            )?;
        }
        Ok(image)
    }

    /// The one neutral identity mark used for a configured Mute action in a
    /// container tray and editor. Live status belongs only to the control's
    /// own face; the target identity still follows the Volume resolver.
    pub(super) fn render_mute_preview(
        &self,
        width: u32,
        height: u32,
        target: &AudioKeyTarget,
        palette: &KeyPalette,
    ) -> Result<Raster, RenderError> {
        let mut image = opaque(width, height, palette.key_surface)?;
        let side = width.min(height);
        let unit = f64::from(side) / 144.0;
        let glyph_size = scaled(72, unit);
        self.draw_face_icon(
            &mut image,
            Some(&target.icon),
            &target.name,
            palette,
            width.saturating_sub(glyph_size) / 2,
            scaled(super::super::GLYPH_BOX_TOP, unit),
            glyph_size,
            palette.foreground_bright,
        )?;
        self.draw_send_destination(&mut image, target, side, palette.foreground_bright)?;
        Ok(image)
    }

    /// A send Mute's corner mark: the pair's arrow and its
    /// destination icon on the top row. The source is the face's large
    /// glyph, so it is not drawn again here. The row keeps the send pair's
    /// geometry: 16 px icons from 10 px in at
    /// 144 px, or 12 px icons from 6 px in at 80 px and below (scaled from
    /// 72 px), a gap of at least 2 px and an arrow with a shaft of at least
    /// 2 px and a filled head. Returns the mark's right edge, or `None` when
    /// the target is no send or names no destination.
    pub(super) fn draw_send_destination(
        &self,
        image: &mut Raster,
        target: &AudioKeyTarget,
        side: u32,
        colour: Color,
    ) -> Result<Option<u32>, RenderError> {
        let Some(destination) = target
            .destination_icon
            .as_deref()
            .filter(|_| target.kind == AudioKeyTargetKind::Send)
        else {
            return Ok(None);
        };
        let compact = side <= 80;
        let unit = f64::from(side) / if compact { 72.0 } else { 144.0 };
        let icon_size = scaled(if compact { 12 } else { 16 }, unit);
        let left = scaled(if compact { 6 } else { 10 }, unit);
        let top = scaled(if compact { 6 } else { 8 }, unit);
        let gap = scaled(2, unit).max(2);
        let arrow_length = scaled(if compact { 8 } else { 12 }, unit);
        draw_pair_arrow(
            image,
            left,
            arrow_length,
            f64::from(top) + f64::from(icon_size) / 2.0,
            scaled(2, unit).max(2),
            colour,
        )?;
        let destination_left = left + arrow_length + gap;
        self.draw_face_glyph(
            image,
            &channel_glyph(destination),
            destination_left,
            top,
            icon_size,
            colour,
        )?;
        Ok(Some(destination_left + icon_size))
    }

    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "K1 has independent action and live feedback fields"
    )]
    pub(super) fn render_volume_key(
        &self,
        width: u32,
        height: u32,
        target: &AudioKeyTarget,
        action: VolumeKeyAction,
        amount: u8,
        volume: f64,
        muted: bool,
        available: bool,
        label: &str,
        readout: &str,
        palette: &KeyPalette,
        style: SlotStyle,
    ) -> Result<Raster, RenderError> {
        let field = if available {
            match style.face_background {
                SlotBackground::Plate(colour) | SlotBackground::ThemedDial(colour) => colour,
                SlotBackground::Transparent(_) => palette.key_surface,
                SlotBackground::Legacy | SlotBackground::Themed => palette.blue,
            }
        } else {
            palette.key_surface
        };
        let authored_ground = available
            && matches!(
                style.face_background,
                SlotBackground::Plate(_) | SlotBackground::Transparent(_)
            );
        let face_ink = if authored_ground {
            palette.face_ink(field)
        } else if available {
            palette.ink
        } else {
            palette.foreground_bright
        };
        let mut image = opaque(width, height, field)?;
        let side = width.min(height);
        let unit = f64::from(side) / 144.0;
        let compact = side <= 80;
        let compact_unit = f64::from(side) / 72.0;
        let glyph_ink = match style.face_background {
            SlotBackground::Transparent(ink) if available => ink,
            _ => face_ink,
        };
        if !available || !matches!(style.face_background, SlotBackground::Transparent(_)) {
            draw_deck_key_band(&mut image)?;
        }
        let glyph = match action {
            VolumeKeyAction::Increase => "vol-up",
            VolumeKeyAction::Decrease => "vol-down",
            VolumeKeyAction::Set => "set-level",
        };
        self.draw_face_glyph(
            &mut image,
            glyph,
            scaled(36, unit),
            scaled(super::super::GLYPH_BOX_TOP, unit),
            scaled(72, unit),
            glyph_ink,
        )?;
        if muted {
            // The slash crosses the glyph box 6 px inside its corners (at
            // 144 px), so it moves with the box.
            stroke_line(
                &mut image,
                (
                    f64::from(scaled(42, unit)),
                    f64::from(scaled(super::super::GLYPH_BOX_TOP + 6, unit)),
                ),
                (
                    f64::from(scaled(102, unit)),
                    f64::from(scaled(super::super::GLYPH_BOX_TOP + 66, unit)),
                ),
                // Every diagonal is 3 px.
                3.0,
                rgba(palette.red),
            )?;
        }
        // A decrease draws the ASCII hyphen-minus, as the dB readout does.
        let badge = match action {
            VolumeKeyAction::Increase => format!("+{amount}"),
            VolumeKeyAction::Decrease => format!("-{amount}"),
            VolumeKeyAction::Set => format!("{amount}%"),
        };
        let badge_unit = if compact { compact_unit } else { unit };
        let badge_text_size = key_text_size(side, 13, 11);
        let badge_padding = scaled(if compact { 3 } else { 6 }, badge_unit);
        // The badge text is the drawn Bold face.
        let badge_text_width = self
            .measure_pixel_text(&badge, badge_text_size, FaceWeight::Bold)?
            .0
            .saturating_add(badge_padding.saturating_mul(2));
        let badge_width = scaled(
            match (compact, action) {
                (true, VolumeKeyAction::Set) => 34,
                (true, _) => 28,
                (false, VolumeKeyAction::Set) => 40,
                (false, _) => 32,
            },
            badge_unit,
        )
        .max(badge_text_width);
        let badge_inset = scaled(if compact { 4 } else { 8 }, badge_unit);
        let badge_top = scaled(if compact { 4 } else { 8 }, badge_unit);
        let badge_height = scaled(if compact { 16 } else { 20 }, badge_unit);
        let badge_x = width.saturating_sub(badge_width + badge_inset);
        // The drawing's badge: the field darkened by 28 % under the face's
        // own glyph ink, so the badge reads at the glyph's contrast less the
        // darkening.
        fill_pill(
            &mut image,
            badge_x,
            badge_top,
            badge_width,
            badge_height,
            rgba(darken(field, 0.28)),
        )?;
        self.draw_key_label(
            &mut image,
            &KeyLabel {
                text: &badge,
                size: badge_text_size,
                minimum_size: badge_text_size,
                colour: face_ink,
                weight: FaceWeight::Bold,
                x: badge_x.saturating_add(badge_width / 2),
                anchor: LabelAnchor::Middle,
                maximum_width: badge_width.saturating_sub(2),
                centre_y: badge_top.saturating_add(badge_height / 2),
                ink_centred: true,
                halo: None,
            },
        )?;
        let icon_id = channel_glyph(&target.icon);
        self.draw_face_glyph(
            &mut image,
            &icon_id,
            scaled(if compact { 6 } else { 10 }, badge_unit),
            scaled(if compact { 5 } else { 9 }, badge_unit),
            scaled(if compact { 12 } else { 16 }, badge_unit),
            glyph_ink,
        )?;
        if !compact {
            let name_x = scaled(32, unit);
            let name_size = scaled(12, unit) as u16;
            self.draw_key_title(
                &mut image,
                &KeyLabel {
                    text: label,
                    size: name_size,
                    minimum_size: name_size,
                    colour: face_ink,
                    weight: FaceWeight::SemiBold,
                    x: name_x,
                    anchor: LabelAnchor::Start,
                    maximum_width: badge_x.saturating_sub(name_x + scaled(6, unit)),
                    centre_y: scaled(17, unit),
                    ink_centred: false,
                    halo: None,
                },
                style,
            )?;
        }
        let band_top = height.saturating_mul(5) / 6;
        let band_unit = if compact { compact_unit } else { unit };
        let bar_x = scaled(if compact { 5 } else { 10 }, band_unit);
        let bar_width = scaled(if compact { 26 } else { 72 }, band_unit);
        let bar_y = band_top.saturating_add(scaled(if compact { 4 } else { 8 }, band_unit));
        let bar_height = scaled(if compact { 4 } else { 8 }, band_unit);
        // The track is the band with 12 % of the face's ink, so the fill in
        // full ink reads against it.
        fill_pill(
            &mut image,
            bar_x,
            bar_y,
            bar_width,
            bar_height,
            rgba(mix(face_ink, darken(field, 0.28), 0.12)),
        )?;
        let tick = (action == VolumeKeyAction::Set)
            .then(|| bar_x + u32::from(amount).min(100) * bar_width / 100);
        let filled = bar_fill(
            (finite_clamp(volume, 0.0, 1.0) * f64::from(bar_width)).round() as u32,
            bar_width,
            tick.map(|tick| tick.saturating_sub(1).saturating_sub(bar_x)),
        );
        if filled > 0 {
            fill_pill(
                &mut image,
                bar_x,
                bar_y,
                filled,
                bar_height,
                rgba(if muted {
                    palette.red
                } else if authored_ground {
                    glyph_ink
                } else {
                    palette.ink
                }),
            )?;
        }
        if let Some(tick) = tick {
            fill_rect(
                &mut image,
                tick.saturating_sub(1),
                bar_y.saturating_sub(scaled(3, unit)),
                scaled(3, unit),
                bar_height.saturating_add(scaled(6, unit)),
                rgba(palette.foreground_bright),
            )?;
        }
        let value = volume_key_value(readout, volume, muted, available);
        // The value slot runs from just past the bar to the right inset and
        // is sized so that MUTED fits whole at every size.
        let value_right = width.saturating_sub(scaled(if compact { 3 } else { 8 }, band_unit));
        let value_left = bar_x
            .saturating_add(bar_width)
            .saturating_add(scaled(if compact { 2 } else { 4 }, band_unit));
        self.draw_key_label(
            &mut image,
            &KeyLabel {
                text: &value,
                size: key_text_size(side, 12, 9),
                minimum_size: key_text_size(side, 11, 8),
                colour: face_ink,
                weight: FaceWeight::Bold,
                x: value_right,
                anchor: LabelAnchor::End,
                maximum_width: value_right.saturating_sub(value_left),
                centre_y: bar_y.saturating_add(bar_height / 2),
                ink_centred: true,
                halo: None,
            },
        )?;
        Ok(image)
    }

    pub(super) fn render_sound_key(
        &self,
        width: u32,
        height: u32,
        glyph: &str,
        name: &str,
        palette: &KeyPalette,
        style: SlotStyle,
    ) -> Result<Raster, RenderError> {
        let transparent = matches!(style.face_background, SlotBackground::Transparent(_));
        let field = match style.face_background {
            SlotBackground::Plate(colour) | SlotBackground::ThemedDial(colour) => colour,
            SlotBackground::Transparent(_) => palette.key_surface,
            SlotBackground::Legacy | SlotBackground::Themed => palette.orange,
        };
        let (glyph_ink, title_ink) = match style.face_background {
            SlotBackground::Plate(_) => (
                palette.face_ink(field),
                palette.face_text(palette.foreground_bright, field),
            ),
            SlotBackground::Transparent(ink) => {
                (ink, palette.face_text(palette.foreground_bright, field))
            }
            _ => (palette.ink, palette.ink),
        };
        let mut image = opaque(width, height, field)?;
        let side = width.min(height);
        let unit = f64::from(side) / 144.0;
        let compact = side <= 80;
        let detail_unit = if compact {
            f64::from(side) / 72.0
        } else {
            unit
        };
        if !transparent {
            draw_deck_key_band(&mut image)?;
        }
        self.draw_face_glyph(
            &mut image,
            glyph,
            scaled(36, unit),
            scaled(super::super::GLYPH_BOX_TOP, unit),
            scaled(72, unit),
            glyph_ink,
        )?;
        // The name is one bold line in the band at the M3 band word's size:
        // 15 px at 144 px (9 px at 72 px), stepping down to 13 px (8 px)
        // before it elides.
        let band_top = height.saturating_mul(5) / 6;
        let inset = scaled(if compact { 3 } else { 6 }, detail_unit);
        self.draw_key_title(
            &mut image,
            &KeyLabel {
                text: name,
                size: scaled(if compact { 9 } else { 15 }, detail_unit) as u16,
                minimum_size: scaled(if compact { 8 } else { 13 }, detail_unit) as u16,
                colour: title_ink,
                weight: FaceWeight::Bold,
                x: width / 2,
                anchor: LabelAnchor::Middle,
                maximum_width: width.saturating_sub(inset.saturating_mul(2)),
                centre_y: band_top.saturating_add(height.saturating_sub(band_top) / 2),
                ink_centred: false,
                halo: None,
            },
            style,
        )?;
        Ok(image)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the Text face payload, its readout and title band, palette and ground"
    )]
    pub(super) fn render_text_face(
        &self,
        size: (u32, u32),
        text: &str,
        role: &str,
        fill: bool,
        text_color: Option<Color>,
        background_color: Option<Color>,
        secondary: Option<&str>,
        title_position: Option<Alignment>,
        palette: &KeyPalette,
        ground: &mut FaceGround<'_>,
    ) -> Result<Raster, RenderError> {
        let (width, height) = size;
        let nav = role == "nav";
        let field = if let Some(field) = ground.flat_surface(palette) {
            field
        } else if LegacyFaceField::for_text(fill).reads_state(false) {
            background_color.unwrap_or(ground.theme_colour(palette))
        } else if nav {
            palette.surface
        } else {
            role_color(role, palette)
        };
        let mut image = ground.ground(width, height, field)?;
        if width == height && fill && !matches!(ground.background, SlotBackground::Transparent(_)) {
            draw_deck_key_band(&mut image)?;
        }
        let regions = face_text_regions(
            width,
            height,
            FaceTextLayout::TextKey,
            title_position.unwrap_or(Alignment::Middle),
            title_position.is_some(),
        );
        let box_width = regions.value.width;
        let box_height = regions.value.height;
        let ink = if let Some(ink) = ground.action_ink(palette, field).filter(|_| fill) {
            ink
        } else if fill {
            ground.ink(palette, field, regions.value.into(), TEXT_TARGET)
        } else if let Some(authored) = text_color {
            ground
                .authored(authored, field, regions.value.into(), Some(&image))
                .unwrap_or(authored)
        } else {
            ground.text(
                palette,
                palette.foreground_bright,
                field,
                regions.value.into(),
            )
        };
        let maximum = ((height.saturating_mul(76) / 144).max(8) as u16).min(76);
        let size = if fill {
            self.fit_face_text_size(text, maximum, box_width, box_height)?
        } else {
            self.fit_face_layer_size(text, maximum, box_width, box_height, ink)?
        };
        let layer = self.render_layout_text(
            text,
            size,
            ink,
            FaceWeight::Regular,
            false,
            false,
            u32::MAX,
            box_height,
        )?;
        place_ink_centred(
            &mut image,
            &layer,
            regions.value.x.saturating_add(regions.value.width / 2),
            regions.value.y.saturating_add(regions.value.height / 2),
        )?;
        if let Some(secondary) = secondary {
            let ink = ground.ink(palette, field, regions.secondary.into(), TEXT_TARGET);
            let maximum = ((height.saturating_mul(20) / 144).max(8) as u16).min(20);
            let size = self.fit_face_text_size(
                secondary,
                maximum,
                regions.secondary.width,
                regions.secondary.height,
            )?;
            let layer = self.render_layout_text(
                secondary,
                size,
                ink,
                FaceWeight::Regular,
                false,
                false,
                u32::MAX,
                regions.secondary.height,
            )?;
            place_ink_centred(
                &mut image,
                &layer,
                regions
                    .secondary
                    .x
                    .saturating_add(regions.secondary.width / 2),
                regions
                    .secondary
                    .y
                    .saturating_add(regions.secondary.height / 2),
            )?;
        }
        Ok(image)
    }

    pub(super) fn fit_face_text_size(
        &self,
        text: &str,
        maximum: u16,
        box_width: u32,
        box_height: u32,
    ) -> Result<u16, RenderError> {
        let mut size = maximum.max(8);
        loop {
            let measured = self.measure_pixel_text(text, size, FaceWeight::Regular)?;
            if (measured.0 <= box_width && measured.1 <= box_height) || size <= 8 {
                return Ok(size);
            }
            size = size.saturating_sub(2).max(8);
        }
    }

    /// Fits an unfilled Text face against the complete one-line layer it
    /// draws, including the layer's padding.
    pub(super) fn fit_face_layer_size(
        &self,
        text: &str,
        maximum: u16,
        box_width: u32,
        box_height: u32,
        colour: Color,
    ) -> Result<u16, RenderError> {
        let mut size = maximum.max(8);
        loop {
            let line = self.render_layout_text(
                text,
                size,
                colour,
                FaceWeight::Regular,
                false,
                false,
                u32::MAX,
                box_height,
            )?;
            if (line.width() <= box_width && line.height() <= box_height) || size <= 8 {
                return Ok(size);
            }
            size = size.saturating_sub(2).max(8);
        }
    }
}
