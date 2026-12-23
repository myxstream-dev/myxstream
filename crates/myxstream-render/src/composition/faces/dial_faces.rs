//! Volume, level, and multimedia dial-face composition.

use super::{
    ComposeInput, DialBackground, FaceGround, FaceText, GLYPH_TARGET, GlyphRole, HOT_STEP,
    HorizontalAnchor, Identity, InkBox, LEVEL_STEPS, LevelDialFace, MultimediaFace,
    MultimediaState, NAME_ICON_GAP, NAME_VALUE_GAP, Raster, RenderError, Renderer, Rgba,
    RowColours, SEND_PAIR_WIDTH, ScrollRender, Strip, TEXT_TARGET, UNAVAILABLE_KEEP,
    VolumeDialFace, VolumeFace, composite, deck_key_role_color, dial_face_background, dial_ground,
    dial_ground_colour, draw_icon_slash, draw_meter_level, fade, fill_box, fill_round_box,
    finite_clamp, minimum_contrast, mix, rgba, role_color, stroke_arc,
};

fn volume_value_halo_box(value_left: f64) -> InkBox {
    InkBox::new(value_left, 10.0, 188.0 - value_left, 24.0)
}

fn multimedia_line_area(y: f64, width: f64) -> InkBox {
    InkBox::new(86.0, y - 12.0, width, 24.0)
}

impl Renderer {
    /// A Volume dial face. `title`
    /// is the dial's shown `Title`: it replaces a channel's name, and on a
    /// send it follows the icon pair.
    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "the four faces share their target, content switches, colours, rows and band"
    )]
    pub(super) fn render_volume_dial(
        &self,
        width: u32,
        height: u32,
        title: Option<&str>,
        face: &VolumeDialFace,
        has_measured_level: bool,
        channel_icon: bool,
        input: &ComposeInput<'_>,
        ground: &mut FaceGround<'_>,
    ) -> Result<Raster, RenderError> {
        let strip = Strip::new(width, height);
        let palette = input.palette;
        let background = dial_face_background(ground, face.background, DialBackground::Plate);
        let plate = if ground.background == super::SlotBackground::Themed {
            palette.key_surface
        } else {
            dial_ground_colour(background, &face.plate_colour, palette)
        };
        let surface = ground.flat_surface(palette).unwrap_or_else(|| {
            if background == DialBackground::Plate {
                plate
            } else {
                input
                    .style
                    .background_color
                    .unwrap_or(ground.theme_colour(palette))
            }
        });
        let mut solid = FaceGround::solid();
        let paint_ground = if background == DialBackground::Plate {
            &mut solid
        } else {
            ground
        };
        let base = if paint_ground.flat_surface(palette).is_none()
            && (background == DialBackground::Plate || paint_ground.yields())
        {
            plate
        } else {
            surface
        };
        let mut image = dial_ground(
            width,
            height,
            strip,
            background,
            plate,
            palette,
            paint_ground,
        )?;
        let mut content =
            Raster::filled(width, height, Rgba::new(base.red, base.green, base.blue, 0))?;

        let available = face.available;
        let muted = face.muted;
        let volume = finite_clamp(face.volume.unwrap_or(0.0), 0.0, 1.0);
        // An unavailable target never invents a level, a readout or a set
        // volume: the dimmed face shows none of them.
        let level = if muted || !available {
            0
        } else {
            face.level.unwrap_or(0).min(LEVEL_STEPS)
        };
        let role_requested = face
            .role
            .as_deref()
            .map_or(palette.blue, |role| role_color(role, palette));
        let send = face.destination_icon.as_deref();
        // Each colour is resolved over the box it is drawn in, so
        // a text colour's scrim never reaches the graphic band: the name row,
        // the readout's box (the name row on V1 and V3), the icon or pair
        // box, and the graphic band (V2's gauge).
        let v2 = face.face == VolumeFace::V2;
        let row = if v2 {
            InkBox::new(100.0, 10.0, 88.0, 24.0)
        } else {
            InkBox::new(12.0, 10.0, 176.0, 24.0)
        };
        let readout_box = match face.face {
            VolumeFace::V2 => InkBox::new(100.0, 46.0, 88.0, 24.0),
            VolumeFace::V4 => InkBox::new(12.0, 46.0, 176.0, 24.0),
            VolumeFace::V1 | VolumeFace::V3 => row,
        };
        let band = if v2 {
            InkBox::circle(50.0, 56.0, 39.0)
        } else {
            InkBox::new(12.0, 42.0, 176.0, 50.0)
        };
        let icon_box = match (face.face, send.is_some()) {
            (VolumeFace::V2, _) => InkBox::new(39.0, 45.0, 22.0, 22.0),
            (VolumeFace::V4, true) => {
                InkBox::new(188.0 - SEND_PAIR_WIDTH, 12.0, SEND_PAIR_WIDTH, 20.0)
            }
            (VolumeFace::V4, false) => InkBox::new(160.0, 8.0, 28.0, 28.0),
            (_, true) => InkBox::new(12.0, 12.0, SEND_PAIR_WIDTH, 20.0),
            (_, false) => InkBox::new(12.0, 10.0, 24.0, 24.0),
        };
        // A level dial's unavailable treatment is the single final 58%
        // ground mix. Volume keeps its established muted/missing pre-tones.
        let quiet = muted || (!available && has_measured_level);
        // The name row's text ink, and the readout's where it has a box of
        // its own.
        let ink = paint_ground.ink(palette, surface, row, TEXT_TARGET);
        // An authored name colour participates in transparent-wall panel
        // settling even though the title renderer retains that exact ink.
        // At the panel cap, `text_halo` below supplies the opposite ink.
        if let Some(requested) = input.style.text_color {
            let _ = paint_ground.authored(requested, surface, row, None);
        }
        let readout_ink = if readout_box == row || !available {
            ink
        } else {
            paint_ground.ink(palette, surface, readout_box, TEXT_TARGET)
        };
        // The set marks, ticks and tracks: bright ink over the band at 3:1.
        let bright = paint_ground.ink(palette, surface, band, GLYPH_TARGET);
        let role = paint_ground
            .action_ink_at(palette, surface, band)
            .unwrap_or_else(|| {
                paint_ground.accent(palette, role_requested, surface, band, GLYPH_TARGET)
            });
        // A face resolves only the colours its current state draws: the red
        // for the hot steps and the muted marks.
        let red = if muted || (level > HOT_STEP && role_requested != palette.red) {
            paint_ground.accent(palette, palette.red, surface, band, GLYPH_TARGET)
        } else {
            palette.red
        };
        // The top three steps are red, or the ink on a channel whose role
        // colour is the theme red.
        let hot = if !has_measured_level {
            role
        } else if role_requested == palette.red {
            bright
        } else {
            red
        };
        let dim = if quiet {
            paint_ground.text(palette, mix(ink, base, 0.55), surface, row)
        } else {
            ink
        };
        let icon_colour = if quiet && v2 {
            paint_ground.text(palette, mix(bright, base, 0.55), surface, icon_box)
        } else if quiet {
            dim
        } else if v2 {
            role
        } else {
            paint_ground
                .action_ink_at(palette, surface, icon_box)
                .unwrap_or_else(|| {
                    paint_ground.accent(palette, role_requested, surface, icon_box, GLYPH_TARGET)
                })
        };
        // On a solid ground where the theme red cannot reach 3:1, the muted
        // readout and set marks take the ground's ink and only the icon
        // slash stays red. Over a wall each red is resolved
        // against what lies beneath its box.
        let red_fails =
            !paint_ground.yields() && minimum_contrast(palette.red, &[surface]) < GLYPH_TARGET;
        let mark = match (muted, red_fails) {
            (false, _) | (true, true) => bright,
            (true, false) => red,
        };
        let value_colour = match (muted && available, red_fails) {
            (false, _) | (true, true) => readout_ink,
            (true, false) => {
                paint_ground.accent(palette, palette.red, surface, readout_box, GLYPH_TARGET)
            }
        };
        let value_target = if muted && available && !red_fails {
            GLYPH_TARGET
        } else {
            TEXT_TARGET
        };
        let slash = if muted && !v2 {
            paint_ground.accent(palette, palette.red, surface, icon_box, GLYPH_TARGET)
        } else {
            red
        };
        let colours = RowColours {
            icon: icon_colour,
            pair: if quiet { dim } else { ink },
            name: if available { ink } else { dim },
            slash: muted.then_some(slash),
        };
        let readout = available.then(|| {
            if muted {
                String::from("MUTED")
            } else {
                format!("{}", (volume * 100.0).round() as i64)
            }
        });
        // A channel shows its name, or the shown title in its place; a send
        // shows its icon pair, and the title only after it.
        let name = if send.is_some() {
            title
        } else {
            Some(title.unwrap_or(&face.name))
        };
        let identity = Identity {
            icon: face.icon.as_deref(),
            destination: send,
            name: &face.name,
        };
        let unlit =
            |paint_ground: &FaceGround<'_>, area: InkBox| paint_ground.unlit(bright, surface, area);
        let set = 12.0 + (176.0 * volume).round();

        match face.face {
            VolumeFace::V1 | VolumeFace::V3 => {
                let value_size = if muted { 18 } else { 28 };
                let value_left = match readout.as_deref() {
                    Some(value) => {
                        self.readout_ink_left(strip, value, value_size, value_colour, 188.0)?
                    }
                    None => 196.0,
                };
                if let Some(value) = readout.as_deref() {
                    let readout_halo = paint_ground.text_halo(
                        palette,
                        value_colour,
                        volume_value_halo_box(value_left),
                        value_target,
                    );
                    self.draw_readout(
                        &mut content,
                        strip,
                        value,
                        value_size,
                        value_colour,
                        readout_halo,
                        188.0,
                        22.0,
                        true,
                    )?;
                }
                let name_left = self.draw_row_identity(
                    &mut content,
                    strip,
                    &identity,
                    palette,
                    12.0,
                    &colours,
                    channel_icon,
                )?;
                let right = value_left - NAME_VALUE_GAP;
                let name_right = right.min(188.0);
                let name_halo = paint_ground.text_halo(
                    palette,
                    input.style.text_color.unwrap_or(colours.name),
                    InkBox::new(name_left, 10.0, (name_right - name_left).max(0.0), 24.0),
                    TEXT_TARGET,
                );
                self.draw_row_name(
                    &mut content,
                    strip,
                    name,
                    send.is_some(),
                    name_left,
                    name_right,
                    colours.name,
                    name_halo,
                    input.style,
                )?;
            }
            VolumeFace::V2 => {
                let centre = strip.point(50.0, 56.0);
                let arc = (strip.len(34.0), strip.len(10.0));
                let ring = (strip.len(22.0), strip.len(8.0));
                let arc_track = unlit(paint_ground, InkBox::circle(50.0, 56.0, 39.0));
                stroke_arc(
                    &mut content,
                    centre,
                    arc.0,
                    (135.0, 405.0),
                    arc.1,
                    rgba(arc_track),
                )?;
                if available && volume > 0.0 {
                    stroke_arc(
                        &mut content,
                        centre,
                        arc.0,
                        (135.0, 135.0 + 270.0 * volume),
                        arc.1,
                        rgba(if has_measured_level { mark } else { role }),
                    )?;
                }
                if has_measured_level {
                    let ring_track = unlit(paint_ground, InkBox::circle(50.0, 56.0, 26.0));
                    stroke_arc(
                        &mut content,
                        centre,
                        ring.0,
                        (135.0, 405.0),
                        ring.1,
                        rgba(ring_track),
                    )?;
                }
                if has_measured_level && level > 0 {
                    let sweep =
                        |steps: u8| 135.0 + 270.0 * f64::from(steps) / f64::from(LEVEL_STEPS);
                    stroke_arc(
                        &mut content,
                        centre,
                        ring.0,
                        (135.0, sweep(level.min(HOT_STEP))),
                        ring.1,
                        rgba(role),
                    )?;
                    if level > HOT_STEP {
                        stroke_arc(
                            &mut content,
                            centre,
                            ring.0,
                            (sweep(HOT_STEP), sweep(level)),
                            ring.1,
                            rgba(hot),
                        )?;
                    }
                }
                // The gauge carries the channel's icon, or a send's source.
                self.draw_dial_icon(
                    &mut content,
                    face.icon.as_deref(),
                    &face.name,
                    palette,
                    strip.x(39.0),
                    strip.y(45.0),
                    strip.side(22.0),
                    colours.icon,
                    channel_icon,
                )?;
                if muted && face.icon.is_some() {
                    draw_icon_slash(&mut content, strip, (39.0, 45.0, 22.0), red)?;
                }
                let mut name_left = 100.0;
                if let Some(destination) = send {
                    self.draw_send_pair(
                        &mut content,
                        strip,
                        &identity,
                        destination,
                        palette,
                        100.0,
                        colours.pair,
                    )?;
                    name_left = 100.0 + SEND_PAIR_WIDTH + NAME_ICON_GAP;
                }
                self.draw_row_name(
                    &mut content,
                    strip,
                    name,
                    send.is_some(),
                    name_left,
                    188.0,
                    colours.name,
                    paint_ground.text_halo(
                        palette,
                        input.style.text_color.unwrap_or(colours.name),
                        InkBox::new(name_left, 10.0, 188.0 - name_left, 24.0),
                        TEXT_TARGET,
                    ),
                    input.style,
                )?;
                if let Some(value) = readout.as_deref() {
                    let size = if muted { 24 } else { 32 };
                    let readout_halo =
                        paint_ground.text_halo(palette, value_colour, readout_box, value_target);
                    self.draw_readout(
                        &mut content,
                        strip,
                        value,
                        size,
                        value_colour,
                        readout_halo,
                        100.0,
                        58.0,
                        false,
                    )?;
                }
            }
            VolumeFace::V4 => {}
        }

        match face.face {
            VolumeFace::V1 => {
                let track_y = if has_measured_level { 50.0 } else { 63.0 };
                let thumb_y = if has_measured_level { 42.0 } else { 55.0 };
                let track = unlit(paint_ground, InkBox::new(12.0, track_y, 176.0, 8.0));
                fill_round_box(&mut content, strip, (12.0, track_y, 176.0, 8.0), 4.0, track)?;
                // The fill runs from x 12 to the thumb's centre, so a volume
                // of 0 draws none (the corner radius shrinks to fit a
                // narrow fill).
                let filled = set - 12.0;
                if available && !muted && filled > 0.0 {
                    let fill = if has_measured_level {
                        mix(bright, base, 0.5)
                    } else {
                        role
                    };
                    fill_round_box(&mut content, strip, (12.0, track_y, filled, 8.0), 4.0, fill)?;
                }
                if has_measured_level {
                    let meter = unlit(paint_ground, InkBox::new(12.0, 76.0, 176.0, 8.0));
                    fill_round_box(&mut content, strip, (12.0, 76.0, 176.0, 8.0), 2.0, meter)?;
                    draw_meter_level(&mut content, strip, level, (76.0, 8.0, 2.0), role, hot)?;
                }
                if has_measured_level && level > 0 {
                    let peak_steps = (level + 2).min(LEVEL_STEPS);
                    let peak =
                        12.0 + (176.0 * f64::from(peak_steps) / f64::from(LEVEL_STEPS)).round();
                    fill_box(&mut content, strip, (peak - 1.0, 74.0, 2.0, 12.0), bright)?;
                }
                if available {
                    fill_round_box(
                        &mut content,
                        strip,
                        (set - 6.0, thumb_y, 12.0, 24.0),
                        3.0,
                        mark,
                    )?;
                    fill_box(&mut content, strip, (set, thumb_y + 6.0, 1.0, 12.0), base)?;
                }
            }
            VolumeFace::V3 => {
                for step in 0..LEVEL_STEPS {
                    let left = 16.0 + 7.0 * f64::from(step);
                    let colour = if step < level {
                        if step >= HOT_STEP { hot } else { role }
                    } else {
                        unlit(paint_ground, InkBox::new(left, 46.0, 5.0, 40.0))
                    };
                    fill_box(&mut content, strip, (left, 46.0, 5.0, 40.0), colour)?;
                }
                if available && has_measured_level {
                    let notch = 16.0 + (168.0 * volume).round();
                    fill_box(&mut content, strip, (notch - 2.0, 42.0, 4.0, 48.0), mark)?;
                    fill_box(&mut content, strip, (notch - 6.0, 42.0, 12.0, 2.0), mark)?;
                    fill_box(&mut content, strip, (notch - 6.0, 88.0, 12.0, 2.0), mark)?;
                }
            }
            VolumeFace::V4 => {
                let name_colour = if available {
                    paint_ground.text(
                        palette,
                        mix(ink, base, 0.75),
                        surface,
                        InkBox::new(12.0, 10.0, 140.0, 24.0),
                    )
                } else {
                    dim
                };
                let name_right = if let Some(destination) = send {
                    let left = 188.0 - SEND_PAIR_WIDTH;
                    self.draw_send_pair(
                        &mut content,
                        strip,
                        &identity,
                        destination,
                        palette,
                        left,
                        colours.pair,
                    )?;
                    if muted {
                        draw_icon_slash(&mut content, strip, (left, 12.0, 20.0), slash)?;
                    }
                    left - NAME_ICON_GAP
                } else {
                    if face.icon.is_some() {
                        self.draw_dial_icon(
                            &mut content,
                            face.icon.as_deref(),
                            &face.name,
                            palette,
                            strip.x(160.0),
                            strip.y(8.0),
                            strip.side(28.0),
                            colours.icon,
                            channel_icon,
                        )?;
                        if muted {
                            draw_icon_slash(&mut content, strip, (160.0, 8.0, 28.0), slash)?;
                        }
                    }
                    160.0 - NAME_ICON_GAP
                };
                self.draw_row_name(
                    &mut content,
                    strip,
                    name,
                    send.is_some(),
                    12.0,
                    name_right,
                    name_colour,
                    paint_ground.text_halo(
                        palette,
                        input.style.text_color.unwrap_or(name_colour),
                        InkBox::new(12.0, 10.0, (name_right - 12.0).max(0.0), 24.0),
                        TEXT_TARGET,
                    ),
                    input.style,
                )?;
                if let Some(value) = readout.as_deref() {
                    let size = if muted { 32 } else { 44 };
                    let readout_halo =
                        paint_ground.text_halo(palette, value_colour, readout_box, value_target);
                    self.draw_readout(
                        &mut content,
                        strip,
                        value,
                        size,
                        value_colour,
                        readout_halo,
                        12.0,
                        58.0,
                        false,
                    )?;
                }
                let meter = unlit(paint_ground, InkBox::new(12.0, 82.0, 176.0, 6.0));
                fill_round_box(&mut content, strip, (12.0, 82.0, 176.0, 6.0), 3.0, meter)?;
                draw_meter_level(&mut content, strip, level, (82.0, 6.0, 3.0), role, hot)?;
                if available && has_measured_level {
                    fill_box(&mut content, strip, (set - 1.0, 79.0, 3.0, 12.0), mark)?;
                }
            }
            VolumeFace::V2 => {}
        }
        if !available {
            fade(&mut content, UNAVAILABLE_KEEP);
        }
        composite(&mut image, &content, 0, 0)?;
        Ok(image)
    }

    /// A level dial shares the Volume family while deliberately omitting
    /// every measured-level element.
    pub(super) fn render_level_dial(
        &self,
        width: u32,
        height: u32,
        title: Option<&str>,
        face: &LevelDialFace,
        input: &ComposeInput<'_>,
        ground: &mut FaceGround<'_>,
    ) -> Result<Raster, RenderError> {
        let value = face.value.filter(|_| face.available);
        let dial = VolumeDialFace {
            name: face.name.clone(), // clone: the shared Volume renderer owns its adapted payload.
            icon: face.icon.clone(), // clone: the shared Volume renderer owns its adapted payload.
            destination_icon: None,
            role: Some(face.level_colour.clone()), // clone: the adapted payload owns its palette role.
            volume: value.map(|value| f64::from(value.min(100)) / 100.0),
            muted: false,
            available: value.is_some(),
            level: value.map(|value| {
                ((u16::from(value.min(100)) * u16::from(LEVEL_STEPS) + 50) / 100) as u8
            }),
            face: face.face,
            background: face.background,
            plate_colour: face.plate_colour.clone(), // clone: the adapted payload owns its palette role.
        };
        self.render_volume_dial(width, height, title, &dial, false, false, input, ground)
    }

    /// The Multimedia dial's now-playing card: a miniature on-key tile and a text column.
    #[expect(
        clippy::too_many_lines,
        reason = "the P3(ii) card's tile and its five states form one 200 by 100 design"
    )]
    pub(super) fn render_multimedia(
        &self,
        width: u32,
        height: u32,
        face: &MultimediaFace,
        input: &ComposeInput<'_>,
        ground: &mut FaceGround<'_>,
        scroll: &mut ScrollRender,
    ) -> Result<Raster, RenderError> {
        let strip = Strip::new(width, height);
        let palette = input.palette;
        let background = dial_face_background(ground, face.background, DialBackground::Plate);
        let plate = if ground.background == super::SlotBackground::Themed {
            palette.key_surface
        } else {
            dial_ground_colour(background, &face.plate_colour, palette)
        };
        let surface = ground.flat_surface(palette).unwrap_or_else(|| {
            if background == DialBackground::Plate {
                plate
            } else {
                input
                    .style
                    .background_color
                    .unwrap_or(ground.theme_colour(palette))
            }
        });
        let mut solid = FaceGround::solid();
        let paint_ground = if background == DialBackground::Plate {
            &mut solid
        } else {
            ground
        };
        let base = if paint_ground.flat_surface(palette).is_none()
            && (background == DialBackground::Plate || paint_ground.yields())
        {
            plate
        } else {
            surface
        };
        let mut image = dial_ground(
            width,
            height,
            strip,
            background,
            plate,
            palette,
            paint_ground,
        )?;
        let mut content =
            Raster::filled(width, height, Rgba::new(base.red, base.green, base.blue, 0))?;
        let column = InkBox::new(86.0, 18.0, 102.0, 64.0);
        let ink = paint_ground.ink(palette, surface, column, TEXT_TARGET);
        let dim = paint_ground.text(palette, mix(ink, base, 0.55), surface, column);

        let present = face.state != MultimediaState::None;
        let glyph = match face.state {
            MultimediaState::None => "note",
            MultimediaState::Playing => "play",
            MultimediaState::Paused => "pause",
            MultimediaState::Next => "media-next",
            MultimediaState::Previous => "media-prev",
        };
        // The on-key's field and glyph ink; with no player only the field
        // is mixed 50 % to the ground, so the tile reads as dimmed.
        let on_key = deck_key_role_color(GlyphRole::Blue, palette);
        let field = if present {
            on_key
        } else {
            mix(on_key, base, 0.5)
        };
        let icon_box = InkBox::new(28.0, 28.0, 32.0, 32.0);
        if let Some(ink) = paint_ground.action_ink_at(palette, surface, icon_box) {
            let _drew = self.draw_face_glyph(
                &mut content,
                glyph,
                strip.x(28.0),
                strip.y(28.0),
                strip.side(32.0),
                ink,
            )?;
        } else {
            let tile = self.multimedia_tile(strip, field, glyph, palette.face_ink(on_key))?;
            composite(
                &mut content,
                &tile,
                i64::from(strip.x(12.0)),
                i64::from(strip.y(18.0)),
            )?;
        }

        // A text line's box in the column from x 86, centred on `y`.
        let line_area = multimedia_line_area;
        let line = |y: f64, width: f64| strip.bounds((86.0, y - 12.0, width, 24.0));
        let left = HorizontalAnchor::Left;
        if present {
            self.draw_scrolling_face_text(
                &mut content,
                &FaceText::new(
                    &face.title.text,
                    line(30.0, 102.0),
                    strip.size(18),
                    ink,
                    left,
                )
                .bold()
                .halo(paint_ground.text_halo(
                    palette,
                    ink,
                    line_area(30.0, 102.0),
                    TEXT_TARGET,
                )),
                face.title.scrolling,
                scroll,
            )?;
            self.draw_scrolling_face_text(
                &mut content,
                &FaceText::new(
                    &face.artist.text,
                    line(52.0, 102.0),
                    strip.size(14),
                    dim,
                    left,
                )
                .halo(paint_ground.text_halo(
                    palette,
                    dim,
                    line_area(52.0, 102.0),
                    TEXT_TARGET,
                )),
                face.artist.scrolling,
                scroll,
            )?;
            let word = match face.state {
                MultimediaState::Paused => "Paused",
                MultimediaState::Next => "Next",
                MultimediaState::Previous => "Previous",
                MultimediaState::Playing | MultimediaState::None => "Playing",
            };
            let _drew = self.draw_face_glyph(
                &mut content,
                glyph,
                strip.x(86.0),
                strip.y(65.0),
                strip.side(14.0),
                dim,
            )?;
            self.draw_face_text(
                &mut content,
                &FaceText::new(
                    word,
                    strip.bounds((106.0, 60.0, 82.0, 24.0)),
                    strip.size(14),
                    dim,
                    HorizontalAnchor::Left,
                )
                .halo(paint_ground.text_halo(
                    palette,
                    dim,
                    InkBox::new(106.0, 60.0, 82.0, 24.0),
                    TEXT_TARGET,
                )),
            )?;
        } else {
            // Both lines fit their column at these sizes, so neither is
            // ever elided: each may run to the face's right edge.
            self.draw_face_text(
                &mut content,
                &FaceText::new("Multimedia", line(40.0, 114.0), strip.size(14), dim, left).halo(
                    paint_ground.text_halo(palette, dim, line_area(40.0, 114.0), TEXT_TARGET),
                ),
            )?;
            self.draw_face_text(
                &mut content,
                &FaceText::new("No player", line(62.0, 114.0), strip.size(20), dim, left)
                    .bold()
                    .halo(paint_ground.text_halo(
                        palette,
                        dim,
                        line_area(62.0, 114.0),
                        TEXT_TARGET,
                    )),
            )?;
        }
        composite(&mut image, &content, 0, 0)?;
        Ok(image)
    }
}

#[cfg(test)]
mod tests;
