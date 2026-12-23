//! Clock and World Clock face composition.

use super::{
    Alignment, Arc, CLOCK_DESIGNS, CaptionStyle, ClockFace, ClockInk, ClockWeight, DialBackground,
    Digest, FaceGround, FaceHalo, FaceText, FaceTextLayout, FaceTime, FaceWeight, GLYPH_TARGET,
    GlyphCacheKey, HorizontalAnchor, InkBox, KeyPalette, Raster, RenderError, Renderer, Rgba,
    ScrollRender, Sha256, SlotBackground, Strip, TEXT_TARGET, TextBounds, TimeParts,
    WorldCaptionSpace, WorldClockFace, analog_date_band, analog_style, clock_caption_at_em,
    clock_caption_colour, clock_content_inset, clock_date_text_at_em, clock_face_cache_key,
    clock_key_date_em, clock_secondary_cap, clock_seconds_text_at_em, clock_stroke,
    clock_text_at_em, composite, date_text, dial_face_background, dial_ground, dial_ground_colour,
    draw_analog, draw_clock_line, draw_digital, draw_segment_clock, face_text_regions,
    face_text_regions_in, fill_disc, fit_time_tile, fitted_scrolling_world_dial_caption,
    hcat_tiles, mix, opaque, radial_points, rgba, role_color, stroke_arc, stroke_ellipse,
    stroke_line, vcat_tiles, world_globe_visible, world_key_caption,
};

impl Renderer {
    #[expect(
        clippy::too_many_arguments,
        reason = "clock composition receives target geometry, time, title, palette and scroll phase"
    )]
    pub(super) fn render_clock_scrolled(
        &self,
        width: u32,
        height: u32,
        options: &ClockFace,
        now: FaceTime,
        title_position: Alignment,
        title_shows: bool,
        caption_style: CaptionStyle,
        palette: &KeyPalette,
        ground: &mut FaceGround<'_>,
        scroll: &mut ScrollRender,
    ) -> Result<Raster, RenderError> {
        let key = clock_face_cache_key(
            width,
            height,
            options,
            now,
            title_position,
            title_shows,
            caption_style,
            palette,
        );
        let key = match ground.background {
            SlotBackground::Legacy => key,
            mode => {
                let mut digest = Sha256::new();
                digest.update(key.0);
                match mode {
                    SlotBackground::Legacy => {}
                    SlotBackground::Themed => digest.update([0]),
                    SlotBackground::ThemedDial(colour) => {
                        digest.update([3, colour.red, colour.green, colour.blue]);
                    }
                    SlotBackground::Plate(colour) => {
                        digest.update([1, colour.red, colour.green, colour.blue]);
                    }
                    SlotBackground::Transparent(ink) => {
                        digest.update([2, ink.red, ink.green, ink.blue]);
                    }
                }
                GlyphCacheKey(digest.finalize().into())
            }
        };
        // A face over the wall depends on the wall's pixels and lays scrims
        // as it draws: it is cached with them, under the wall's key too.
        let yielded_key = ground.wall_key().map(|wall| {
            let mut digest = Sha256::new();
            digest.update(key.0);
            digest.update(wall);
            GlyphCacheKey(digest.finalize().into())
        });
        if let Some(yielded_key) = yielded_key {
            let hit = self
                .yielded
                .lock()
                .map_err(|_| RenderError::Cache)?
                .get(&yielded_key)
                // clone: the cached face outlives the cache lock.
                .map(Arc::clone);
            if let Some(hit) = hit {
                ground.replay(&hit);
                // clone: the caller owns its raster.
                return Ok(hit.face.clone());
            }
        } else {
            let mut cache = self.glyphs.lock().map_err(|_| RenderError::Cache)?;
            if let Some(face) = cache.get(&key) {
                // clone: the caller owns its raster after the cache lock is released.
                return Ok(face.as_ref().clone());
            }
        }
        let mark = ground.progress();
        let face = self.render_clock_working(
            width,
            height,
            options,
            now,
            title_position,
            title_shows,
            caption_style,
            palette,
            ground,
            scroll,
        )?;
        // A moving caption owns phase-specific pixels and is never cached.
        // A fitting caption reaches this point once, is cached normally,
        // and subsequent scrolled compositions reuse the immutable face.
        if scroll.overflow {
            return Ok(face);
        }
        if let Some(yielded_key) = yielded_key {
            // clone: the cache keeps the face the caller also receives.
            let yielded = Arc::new(ground.yielded(face.clone(), mark));
            let bytes = yielded.bytes();
            self.yielded
                .lock()
                .map_err(|_| RenderError::Cache)?
                .put(yielded_key, yielded, bytes);
            return Ok(face);
        }
        let face = Arc::new(face);
        let bytes = face.as_rgba8().len();
        // clone: cache and caller retain independent handles to immutable pixels.
        let result = face.as_ref().clone();
        let mut cache = self.glyphs.lock().map_err(|_| RenderError::Cache)?;
        cache.put(key, face, bytes);
        Ok(result)
    }

    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "clock design dispatch keeps geometry, time and the effective title band on one shared palette"
    )]
    pub(super) fn render_clock_working(
        &self,
        width: u32,
        height: u32,
        options: &ClockFace,
        now: FaceTime,
        title_position: Alignment,
        title_shows: bool,
        caption_style: CaptionStyle,
        palette: &KeyPalette,
        ground: &mut FaceGround<'_>,
        scroll: &mut ScrollRender,
    ) -> Result<Raster, RenderError> {
        let dial = width > height.saturating_mul(3) / 2;
        let background =
            dial_face_background(ground, options.background, DialBackground::Transparent);
        let plate = dial_ground_colour(background, &options.plate_colour, palette);
        let mut solid = FaceGround::solid();
        let own_plate = background == DialBackground::Plate;
        let ground = if own_plate { &mut solid } else { ground };
        let ground_colour = ground.flat_surface(palette).unwrap_or_else(|| {
            if own_plate || dial && ground.yields() {
                plate
            } else {
                palette.background_deep
            }
        });
        let mut image = if dial && background == DialBackground::Transparent && !ground.yields() {
            ground.ground(width, height, ground_colour)?
        } else if dial {
            dial_ground(
                width,
                height,
                Strip::new(width, height),
                background,
                plate,
                palette,
                ground,
            )?
        } else {
            ground.ground(width, height, ground_colour)?
        };
        let design = if CLOCK_DESIGNS.contains(&options.design.as_str()) {
            options.design.as_str()
        } else {
            "default"
        };
        let requested_time = match ground.background {
            SlotBackground::Transparent(ink) => ink,
            _ => role_color(&options.time_colour, palette),
        };
        let requested_date = match ground.background {
            SlotBackground::Transparent(ink) => ink,
            _ => role_color(&options.date_colour, palette),
        };
        let face_colour = role_color(&options.face_colour, palette);
        let regions = face_text_regions(
            width,
            height,
            FaceTextLayout::Clock,
            title_position,
            title_shows,
        );
        // An authored caption colour is kept exactly; its contrast against
        // the wall is checked over the caption's placed box once drawn.
        let authored = caption_style.color.filter(|_| !options.label.is_empty());
        let unlettered = authored.map(|_| image.clone()); // clone: the wall check samples the face before its text.
        let mut caption_box = None;
        if matches!(design, "classic" | "minimal" | "railway" | "bold") {
            let disc = options.show_face && analog_style(design).disc;
            let strip = width > height.saturating_mul(3) / 2;
            let margin = f64::from(clock_content_inset(width, height));
            let date = date_text(now, options);
            let square_band = analog_date_band(
                regions.value.height,
                !strip && (!options.label.is_empty() || !date.is_empty()),
            );
            let dial_height = square_band.map_or(regions.value.height, |band| band.y);
            let content_height = f64::from(if strip {
                regions.value.height
            } else {
                dial_height
            });
            let radius = if strip {
                (content_height / 2.0 - margin - 1.0).min(f64::from(width) * 0.25)
            } else {
                (f64::from(regions.value.width.min(dial_height)) / 2.0 - margin).max(2.0)
            };
            let cx = if strip {
                margin + radius + 1.0
            } else {
                f64::from(regions.value.x) + f64::from(regions.value.width) / 2.0
            };
            let cy = f64::from(regions.value.y) + content_height / 2.0;
            // The hands draw on the face's disc when it has one, which is
            // its own drawn content; without one they draw on the ground.
            // The time colour draws only the hands and ticks: glyphs, 3:1;
            // the date and caption are text, 4.5:1.
            let (analog_time, analog_accent) = if disc {
                (
                    palette.face_role_for(requested_time, &[face_colour], GLYPH_TARGET),
                    palette.face_role_for(palette.red, &[face_colour], GLYPH_TARGET),
                )
            } else {
                let dial = InkBox::circle(cx, cy, radius);
                (
                    ground.accent(palette, requested_time, ground_colour, dial, GLYPH_TARGET),
                    ground.accent(palette, palette.red, ground_colour, dial, GLYPH_TARGET),
                )
            };
            draw_analog(
                &mut image,
                design,
                now,
                options,
                cx,
                cy,
                radius,
                analog_time,
                face_colour,
                analog_accent,
                ground_colour,
                true,
            )?;
            if let Some(mut band) = square_band {
                band.x = regions.value.x;
                band.y = band.y.saturating_add(regions.value.y);
                band.width = regions.value.width;
                let available = band.width.saturating_sub(8);
                let em = clock_secondary_cap(width, height);
                let band_ink = ground.ink(palette, ground_colour, band.into(), TEXT_TARGET);
                let dim_date_ink = ground.accent(
                    palette,
                    mix(requested_date, ground_colour, 0.75),
                    ground_colour,
                    band.into(),
                    TEXT_TARGET,
                );
                let date_tile = clock_date_text_at_em(
                    self,
                    &date,
                    clock_key_date_em(width, height),
                    dim_date_ink,
                    available,
                )?;
                let label_tile = clock_caption_at_em(
                    self,
                    &options.label,
                    em,
                    band_ink,
                    available,
                    caption_style,
                )?;
                let tile = match (label_tile, date_tile) {
                    (Some(_label), Some(date)) if width < 96 => Some(date),
                    (Some(label), Some(date)) => Some(vcat_tiles(&[label, date], 4, false)?),
                    (Some(label), None) => Some(label),
                    (None, Some(date)) => Some(date),
                    (None, None) => None,
                };
                if let Some(tile) = tile {
                    let left = band
                        .x
                        .saturating_add(band.width.saturating_sub(tile.width()) / 2);
                    let top = if width >= 96 {
                        band.y.saturating_sub(width.saturating_mul(5) / 100)
                    } else {
                        band.y
                    };
                    composite(&mut image, &tile, i64::from(left), i64::from(top))?;
                }
            }
            if strip {
                let text_left = (cx + radius + 8.0).round().max(0.0) as u32;
                let text_right = width.saturating_sub(margin.round().max(0.0) as u32);
                let bounds = TextBounds {
                    x: text_left,
                    y: margin.round() as u32,
                    width: text_right.saturating_sub(text_left),
                    height: height.saturating_sub((margin * 2.0).round() as u32),
                };
                let regions = face_text_regions_in(
                    bounds,
                    FaceTextLayout::Clock,
                    title_position,
                    title_shows,
                );
                let time_colour = ground.accent(
                    palette,
                    requested_time,
                    ground_colour,
                    regions.value.into(),
                    TEXT_TARGET,
                );
                let date_colour = ground.accent(
                    palette,
                    requested_date,
                    ground_colour,
                    regions.value.into(),
                    TEXT_TARGET,
                );
                let time_halo =
                    ground.text_halo(palette, time_colour, regions.value.into(), TEXT_TARGET);
                let date_halo =
                    ground.text_halo(palette, date_colour, regions.value.into(), TEXT_TARGET);
                let caption_colour = clock_caption_colour(
                    ground,
                    palette,
                    ground_colour,
                    regions.value,
                    &options.label,
                    caption_style,
                );
                let caption_style = caption_style.with_halo(ground.text_halo(
                    palette,
                    caption_style.color.unwrap_or(caption_colour),
                    regions.value.into(),
                    TEXT_TARGET,
                ));
                let parts = TimeParts::new(now, options, false);
                caption_box = draw_digital(
                    self,
                    &mut image,
                    "analogue-strip",
                    &parts,
                    options,
                    regions.value,
                    time_colour,
                    date_colour,
                    caption_colour,
                    ground_colour,
                    time_halo,
                    date_halo,
                    caption_style,
                    scroll,
                )?;
            }
        } else {
            let segments = matches!(design, "seg7-rounded" | "dots");
            let parts = TimeParts::new(now, options, options.strip_colons && segments);
            // A 72 px 12-hour Dot Matrix key needs 64 px for a two-digit
            // hour with its seconds and AM/PM column, so it keeps a 4 px
            // inset at every time of day and never changes grid.
            let margin = clock_content_inset(width, height);
            let bounds = TextBounds {
                x: margin,
                y: margin,
                width: width.saturating_sub(margin * 2),
                height: height.saturating_sub(margin * 2),
            };
            let regions =
                face_text_regions_in(bounds, FaceTextLayout::Clock, title_position, title_shows);
            let time_colour = ground.accent(
                palette,
                requested_time,
                ground_colour,
                regions.value.into(),
                TEXT_TARGET,
            );
            let date_colour = ground.accent(
                palette,
                requested_date,
                ground_colour,
                regions.value.into(),
                TEXT_TARGET,
            );
            let time_halo =
                ground.text_halo(palette, time_colour, regions.value.into(), TEXT_TARGET);
            let date_halo =
                ground.text_halo(palette, date_colour, regions.value.into(), TEXT_TARGET);
            let caption_colour = clock_caption_colour(
                ground,
                palette,
                ground_colour,
                regions.value,
                &options.label,
                caption_style,
            );
            let caption_style = caption_style.with_halo(ground.text_halo(
                palette,
                caption_style.color.unwrap_or(caption_colour),
                regions.value.into(),
                TEXT_TARGET,
            ));
            caption_box = if segments {
                draw_segment_clock(
                    self,
                    &mut image,
                    design,
                    &parts,
                    options,
                    regions.value,
                    time_colour,
                    date_colour,
                    caption_colour,
                    face_colour,
                    ground_colour,
                    time_halo,
                    date_halo,
                    caption_style,
                    scroll,
                )?
            } else {
                draw_digital(
                    self,
                    &mut image,
                    design,
                    &parts,
                    options,
                    regions.value,
                    time_colour,
                    date_colour,
                    caption_colour,
                    ground_colour,
                    time_halo,
                    date_halo,
                    caption_style,
                    scroll,
                )?
            };
        }
        if let (Some(authored), Some(caption_box)) = (authored, caption_box) {
            // The authored colour stays as drawn; a failing wall gets its
            // scrim, recorded by the ground, so the resolved colour is unused.
            let _kept = ground.authored(
                authored,
                ground_colour,
                caption_box.into(),
                unlettered.as_ref(),
            );
        }
        Ok(image)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "world-clock composition receives geometry, time, title, palette and scroll phase"
    )]
    pub(super) fn render_world_clock_scrolled(
        &self,
        width: u32,
        height: u32,
        options: &WorldClockFace,
        now: FaceTime,
        title_position: Alignment,
        title_shows: bool,
        caption_style: CaptionStyle,
        palette: &KeyPalette,
        ground: &mut FaceGround<'_>,
        scroll: &mut ScrollRender,
    ) -> Result<Raster, RenderError> {
        self.render_world_clock_working(
            width,
            height,
            options,
            now,
            title_position,
            title_shows,
            caption_style,
            palette,
            ground,
            scroll,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "the world clock keeps its geometry, title band, ring, globe, time and caption together"
    )]
    pub(super) fn render_world_clock_working(
        &self,
        width: u32,
        height: u32,
        options: &WorldClockFace,
        now: FaceTime,
        title_position: Alignment,
        title_shows: bool,
        caption_style: CaptionStyle,
        palette: &KeyPalette,
        ground: &mut FaceGround<'_>,
        scroll: &mut ScrollRender,
    ) -> Result<Raster, RenderError> {
        if width > height.saturating_mul(3) / 2 {
            return self.render_world_clock_dial(
                width,
                height,
                options,
                now,
                caption_style,
                palette,
                ground,
                scroll,
            );
        }
        // The square face is a key face, which keeps its ground.
        let stored_mode =
            dial_face_background(ground, options.background, DialBackground::Transparent);
        let background = ground.flat_surface(palette).unwrap_or_else(|| {
            if stored_mode == DialBackground::Plate {
                role_color(&options.plate_colour, palette)
            } else {
                palette.background_deep
            }
        });
        let mut image = opaque(width, height, background)?;
        let icon = palette.face_role_for(
            ground
                .action_ink(palette, background)
                .unwrap_or_else(|| role_color(&options.icon_colour, palette)),
            &[background],
            GLYPH_TARGET,
        );
        let content = face_text_regions(
            width,
            height,
            FaceTextLayout::Clock,
            title_position,
            title_shows,
        )
        .value;
        let radius = f64::from(content.width.min(content.height)) * 0.43;
        let cx = f64::from(width) / 2.0;
        let cy = f64::from(content.y) + f64::from(content.height) / 2.0;
        stroke_arc(
            &mut image,
            (cx, cy),
            radius,
            (0.0, 360.0),
            clock_stroke(radius * 0.07),
            rgba(palette.surface),
        )?;
        let seconds = if options.long_time { now.second } else { 0 };
        let fraction =
            (f64::from(now.hour) * 3600.0 + f64::from(now.minute) * 60.0 + f64::from(seconds))
                / 86_400.0;
        stroke_arc(
            &mut image,
            (cx, cy),
            radius,
            (90.0, 90.0 + fraction * 360.0),
            clock_stroke(radius * 0.07),
            rgba(icon),
        )?;
        let angle = std::f64::consts::PI + fraction * std::f64::consts::TAU;
        let marker = (cx + angle.sin() * radius, cy - angle.cos() * radius);
        fill_disc(
            &mut image,
            marker,
            (radius * 0.065).max(2.0),
            rgba(palette.background_deep),
        )?;
        fill_disc(
            &mut image,
            marker,
            (radius * 0.048).max(1.0),
            rgba(if (6..18).contains(&now.hour) {
                palette.yellow
            } else {
                palette.blue
            }),
        )?;
        let regions = face_text_regions(
            width,
            height,
            FaceTextLayout::WorldClock,
            title_position,
            title_shows,
        );
        let time_colour = ground.accent(
            palette,
            palette.foreground_bright,
            background,
            regions.value.into(),
            TEXT_TARGET,
        );
        let date_colour = ground.accent(
            palette,
            palette.foreground_bright,
            background,
            regions.value.into(),
            TEXT_TARGET,
        );
        let caption_colour = clock_caption_colour(
            ground,
            palette,
            background,
            regions.caption,
            &options.label,
            caption_style,
        );
        let ink = ClockInk {
            time: time_colour,
            date: date_colour,
            caption: caption_colour,
            face: palette.surface,
            background,
            time_halo: ground
                .text_halo(palette, time_colour, regions.value.into(), TEXT_TARGET)
                .map(|colour| FaceHalo { colour, radius: 1 }),
            date_halo: ground
                .text_halo(palette, date_colour, regions.value.into(), TEXT_TARGET)
                .map(|colour| FaceHalo { colour, radius: 1 }),
        };
        // A suffix never participates in fitting the main time. The main row
        // is therefore byte-identical to the no-suffix face; seconds and the
        // meridiem share their own caption-sized row below it.
        let mut main_parts = TimeParts::world(now, options.hour12, options.long_time);
        let seconds = main_parts.seconds.take();
        let meridiem = main_parts.meridiem.take();
        // The size and the tick box come from the widest time this mode can
        // show (a two-digit hour), so neither changes when a 12-hour hour
        // gains or loses a digit at 1:00 and 10:00.
        let widest = TimeParts {
            hours: String::from("00"),
            minutes: String::from("00"),
            // clone: the widest reference keeps the live colon and date.
            ..main_parts.clone()
        };
        let reference = fit_time_tile(
            self,
            "heavy",
            &widest,
            regions.value.width,
            regions.value.height,
            regions.value.height,
            ink,
            true,
            false,
        )?;
        let time_tile = fit_time_tile(
            self,
            "heavy",
            &main_parts,
            reference.width(),
            reference.height(),
            reference.height(),
            ink,
            true,
            false,
        )?;
        let suffix_em = clock_secondary_cap(width, height);
        let suffix_tiles = [
            seconds
                .as_deref()
                .map(|text| clock_seconds_text_at_em(self, text, suffix_em, time_colour))
                .transpose()?,
            meridiem
                .map(|text| {
                    clock_text_at_em(self, text, suffix_em, time_colour, ClockWeight::SemiBold)
                })
                .transpose()?,
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let measured_space = self.face_line_width(
            " ",
            suffix_em.min(u32::from(u16::MAX)) as u16,
            FaceWeight::SemiBold,
        )?;
        // A word gap of at least three quarters of the suffix em, so the
        // clear advance retained around each whole seconds glyph cannot make
        // `59 PM` read as one tracked word.
        let word_gap = measured_space.max((f64::from(suffix_em) * 0.75).round().max(1.0) as u32);
        let suffix_tile = (!suffix_tiles.is_empty())
            .then(|| hcat_tiles(&suffix_tiles, word_gap, false))
            .transpose()?;
        let row_gap = 2_u32;
        let default_time_top = regions
            .value
            .y
            .saturating_add(regions.value.height.saturating_sub(time_tile.height()) / 2);
        let (time_top, suffix_top, caption_bounds) = if let Some(suffix) = &suffix_tile {
            // The caption keeps exactly its no-suffix box and therefore its
            // no-suffix em. Make the two new rows fit by moving the suffix
            // and main time upwards.
            let suffix_top = regions
                .caption
                .y
                .saturating_sub(row_gap.saturating_add(suffix.height()));
            let time_top = suffix_top.saturating_sub(row_gap.saturating_add(time_tile.height()));
            (time_top, Some(suffix_top), regions.caption)
        } else {
            (default_time_top, None, regions.caption)
        };
        let caption_inner = radius - clock_stroke(radius * 0.07) / 2.0 - 2.0;
        let caption = world_key_caption(
            self,
            &options.label,
            (width, height),
            caption_colour,
            WorldCaptionSpace {
                bounds: caption_bounds,
                ring_centre_y: cy,
                inner_radius: caption_inner,
            },
            caption_style,
            scroll,
        )?;
        // The ticks leave both secondary rows open, including two clear
        // pixels around the actual tiles rather than their nominal em boxes.
        let mut open_rows = Vec::with_capacity(2);
        if let (Some(suffix), Some(top)) = (&suffix_tile, suffix_top) {
            open_rows.push((
                f64::from(top) - 2.0,
                f64::from(top.saturating_add(suffix.height())) + 2.0,
            ));
        }
        if let Some(caption) = &caption {
            let top = caption_bounds
                .y
                .saturating_add(caption_bounds.height.saturating_sub(caption.height()) / 2);
            open_rows.push((
                f64::from(top) - 2.0,
                f64::from(top.saturating_add(caption.height())) + 2.0,
            ));
        }
        // Tick ownership follows the widest time's digit cells, never the
        // live ink or the live digit count, so the 3 and 9 o'clock ticks
        // cannot change with the time.
        let time_left = i64::from(regions.value.x)
            + (i64::from(regions.value.width) - i64::from(time_tile.width())).div_euclid(2);
        let box_left = i64::from(regions.value.x)
            + (i64::from(regions.value.width) - i64::from(reference.width())).div_euclid(2);
        let time_box = (
            box_left as f64 - 2.0,
            f64::from(time_top) - 2.0,
            box_left as f64 + f64::from(reference.width()) + 1.0,
            f64::from(time_top.saturating_add(reference.height())) + 1.0,
        );
        let globe_radius = radius * 0.15;
        let globe = world_globe_visible(width, height).then(|| {
            let moved_up = f64::from(default_time_top.saturating_sub(time_top));
            (
                cx,
                (cy - radius * 0.43 - moved_up).max(cy - radius + globe_radius + 2.0),
            )
        });
        if options.show_ticks {
            for hour in 0..24 {
                let angle = std::f64::consts::PI + f64::from(hour) * std::f64::consts::PI / 12.0;
                let reach = (
                    radius * if hour % 6 == 0 { 0.70 } else { 0.78 },
                    radius * 0.86,
                );
                let rows = [reach.0, reach.1].map(|distance| cy - angle.cos() * distance);
                let columns = [reach.0, reach.1].map(|distance| cx + angle.sin() * distance);
                let extent = clock_stroke(1.0) / 2.0 + 1.0;
                let (top, bottom) = (rows[0].min(rows[1]) - extent, rows[0].max(rows[1]) + extent);
                let (left, right) = (
                    columns[0].min(columns[1]) - extent,
                    columns[0].max(columns[1]) + extent,
                );
                if open_rows
                    .iter()
                    .any(|(first, last)| bottom >= *first && top <= *last)
                {
                    continue;
                }
                let (first_x, first_y, last_x, last_y) = time_box;
                if right >= first_x && left <= last_x && bottom >= first_y && top <= last_y {
                    continue;
                }
                // A tick never touches the globe: its drawn box keeps 2 px
                // clear of the globe's stroked box.
                if let Some((globe_x, globe_y)) = globe {
                    let reach = globe_radius + 1.0 + 2.0;
                    if right >= globe_x - reach
                        && left <= globe_x + reach
                        && bottom >= globe_y - reach
                        && top <= globe_y + reach
                    {
                        continue;
                    }
                }
                draw_clock_line(
                    &mut image,
                    &radial_points((cx, cy), angle, reach),
                    1.0,
                    rgba(icon),
                    true,
                )?;
            }
        }
        if let Some((_, globe_y)) = globe {
            stroke_arc(
                &mut image,
                (cx, globe_y),
                globe_radius,
                (0.0, 360.0),
                2.0,
                rgba(icon),
            )?;
            stroke_line(
                &mut image,
                (cx - globe_radius, globe_y),
                (cx + globe_radius, globe_y),
                2.0,
                rgba(icon),
            )?;
            stroke_ellipse(
                &mut image,
                (cx, globe_y),
                (globe_radius * 0.45, globe_radius),
                2.0,
                rgba(icon),
            )?;
        }
        composite(&mut image, &time_tile, time_left, i64::from(time_top))?;
        if let (Some(suffix), Some(top)) = (&suffix_tile, suffix_top) {
            composite(
                &mut image,
                suffix,
                (i64::from(width) - i64::from(suffix.width())).div_euclid(2),
                i64::from(top),
            )?;
        }
        // The World Clock key face never shows the date: show_date affects
        // only the dial. Its tracked caption is uppercase
        // foreground ink. It fits inside the ring across the rows it
        // occupies, with 2 px clear; the ticks leave those rows open.
        if let Some(caption) = caption {
            composite(
                &mut image,
                &caption,
                i64::from(caption_bounds.x)
                    + (i64::from(caption_bounds.width) - i64::from(caption.width())).div_euclid(2),
                i64::from(caption_bounds.y)
                    + (i64::from(caption_bounds.height) - i64::from(caption.height()))
                        .div_euclid(2),
            )?;
        }
        Ok(image)
    }

    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "the V2 dial keeps its panel, day ring, globe and fixed text column together"
    )]
    pub(super) fn render_world_clock_dial(
        &self,
        width: u32,
        height: u32,
        options: &WorldClockFace,
        now: FaceTime,
        caption_style: CaptionStyle,
        palette: &KeyPalette,
        ground: &mut FaceGround<'_>,
        scroll: &mut ScrollRender,
    ) -> Result<Raster, RenderError> {
        let strip = Strip::new(width, height);
        let background =
            dial_face_background(ground, options.background, DialBackground::Transparent);
        let plate = dial_ground_colour(background, &options.plate_colour, palette);
        let surface = ground.flat_surface(palette).unwrap_or_else(|| {
            if background == DialBackground::Plate {
                plate
            } else {
                ground.theme_colour(palette)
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
        let mut image = if background == DialBackground::Transparent && !paint_ground.yields() {
            paint_ground.ground(width, height, base)?
        } else {
            dial_ground(
                width,
                height,
                strip,
                background,
                plate,
                palette,
                paint_ground,
            )?
        };
        let mut content =
            Raster::filled(width, height, Rgba::new(base.red, base.green, base.blue, 0))?;
        let ring_box = InkBox::circle(50.0, 50.0, 39.0);
        let column_box = InkBox::new(100.0, 8.0, 88.0, 84.0);
        let icon = paint_ground.accent(
            palette,
            role_color(&options.icon_colour, palette),
            surface,
            ring_box,
            GLYPH_TARGET,
        );
        let ink = paint_ground.ink(palette, surface, column_box, TEXT_TARGET);
        let track = paint_ground.accent(palette, palette.surface, surface, ring_box, GLYPH_TARGET);
        let centre = (f64::from(strip.x(50.0)), f64::from(strip.y(50.0)));
        let radius = strip.len(34.0);
        stroke_arc(
            &mut content,
            centre,
            radius,
            (0.0, 360.0),
            strip.len(10.0),
            rgba(track),
        )?;
        let seconds = if options.long_time { now.second } else { 0 };
        let fraction =
            (f64::from(now.hour) * 3600.0 + f64::from(now.minute) * 60.0 + f64::from(seconds))
                / 86_400.0;
        stroke_arc(
            &mut content,
            centre,
            radius,
            (90.0, 90.0 + fraction * 360.0),
            strip.len(10.0),
            rgba(icon),
        )?;
        if options.show_ticks {
            for hour in 0..24 {
                let angle = std::f64::consts::PI + f64::from(hour) * std::f64::consts::PI / 12.0;
                draw_clock_line(
                    &mut content,
                    &radial_points(centre, angle, (strip.len(22.0), strip.len(27.0))),
                    strip.len(if hour % 6 == 0 { 2.0 } else { 1.0 }),
                    rgba(icon),
                    true,
                )?;
            }
        }
        let globe_radius = strip.len(11.0);
        stroke_arc(
            &mut content,
            centre,
            globe_radius,
            (0.0, 360.0),
            strip.len(2.0),
            rgba(icon),
        )?;
        stroke_line(
            &mut content,
            (centre.0 - globe_radius, centre.1),
            (centre.0 + globe_radius, centre.1),
            strip.len(2.0),
            rgba(icon),
        )?;
        stroke_ellipse(
            &mut content,
            centre,
            (globe_radius * 0.45, globe_radius),
            strip.len(2.0),
            rgba(icon),
        )?;

        let caption_bounds = strip.bounds((100.0, 8.0, 88.0, 22.0));
        let caption_style = caption_style.with_halo(paint_ground.text_halo(
            palette,
            caption_style.color.unwrap_or(ink),
            column_box,
            TEXT_TARGET,
        ));
        if let Some(caption) = fitted_scrolling_world_dial_caption(
            self,
            &options.label,
            u32::from(strip.size(16)),
            ink,
            caption_style,
            scroll,
            |_| caption_bounds.width,
        )? {
            composite(
                &mut content,
                &caption,
                i64::from(caption_bounds.x),
                i64::from(caption_bounds.y)
                    + (i64::from(caption_bounds.height) - i64::from(caption.height()))
                        .div_euclid(2),
            )?;
        }
        let displayed_hour = if options.hour12 {
            let hour = now.hour % 12;
            if hour == 0 { 12 } else { hour }
        } else {
            now.hour
        };
        let shown_hour = if options.hour12 {
            displayed_hour.to_string()
        } else {
            format!("{displayed_hour:02}")
        };
        let time = format!("{shown_hour}:{:02}", now.minute);
        let mut time_size = strip.size(if options.long_time { 28 } else { 32 });
        let halo = paint_ground.text_halo(palette, ink, column_box, TEXT_TARGET);
        let suffixes = [
            options.long_time.then(|| format!("{:02}", now.second)),
            options
                .hour12
                .then(|| String::from(if now.hour < 12 { "AM" } else { "PM" })),
        ];
        let fitting_suffix_width = [
            options
                .long_time
                .then(|| self.face_line_ink_width("00", strip.size(14), FaceWeight::SemiBold, ink))
                .transpose()?,
            options
                .hour12
                .then(|| {
                    ["AM", "PM"]
                        .into_iter()
                        .map(|text| {
                            self.face_line_ink_width(
                                text,
                                strip.size(14),
                                FaceWeight::SemiBold,
                                ink,
                            )
                        })
                        .collect::<Result<Vec<_>, _>>()
                        .map(|widths| widths.into_iter().max().unwrap_or(0))
                })
                .transpose()?,
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(0);
        let suffix_advance = suffixes
            .iter()
            .flatten()
            .map(|text| self.face_line_width(text, strip.size(14), FaceWeight::SemiBold))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .max()
            .unwrap_or(0);
        let column_left = strip.x(100.0);
        let column_right = strip.x(188.0);
        // The ink remains aligned with the caption and date at x 100. A
        // possible two-pixel halo is reserved only at the far column edge.
        let halo_margin = u32::from(halo.is_some()).saturating_mul(2);
        let text_left = column_left;
        let text_right = column_right.saturating_sub(halo_margin);
        let suffix_gap = if fitting_suffix_width == 0 {
            0
        } else {
            strip.x(2.0).max(2)
        };
        let maximum_time_width = text_right
            .saturating_sub(text_left)
            .saturating_sub(fitting_suffix_width)
            .saturating_sub(suffix_gap);
        let mut fitting_time_width =
            self.world_dial_time_ink_width(time_size, options.hour12, ink)?;
        while fitting_time_width > maximum_time_width && time_size > 8 {
            time_size -= 1;
            fitting_time_width = self.world_dial_time_ink_width(time_size, options.hour12, ink)?;
        }
        let time_width = self.face_line_ink_width(&time, time_size, FaceWeight::Bold, ink)?;
        let suffix_x = text_left
            .saturating_add(time_width)
            .saturating_add(suffix_gap);
        let time_advance = self.face_line_width(&time, time_size, FaceWeight::Bold)?;
        self.draw_face_text(
            &mut content,
            &FaceText::new(
                &time,
                TextBounds {
                    x: text_left,
                    y: strip.y(31.0),
                    // Fitting is against actual ink, but the text renderer's
                    // box must admit the hinted advance so it does not elide
                    // a line whose ink fits beside the suffix.
                    width: time_advance,
                    height: strip.y(37.0),
                },
                time_size,
                ink,
                HorizontalAnchor::Left,
            )
            .value()
            .halo(halo),
        )?;
        if let Some(seconds) = suffixes[0].as_deref() {
            self.draw_face_text(
                &mut content,
                &FaceText::new(
                    seconds,
                    TextBounds {
                        x: suffix_x,
                        y: strip.y(28.0),
                        // As for the main line, fitting uses actual ink but
                        // the text box admits the full hinted advance.
                        width: suffix_advance,
                        height: strip.y(20.0),
                    },
                    strip.size(14),
                    ink,
                    HorizontalAnchor::Left,
                )
                .halo(halo),
            )?;
        }
        if let Some(meridiem) = suffixes[1].as_deref() {
            self.draw_face_text(
                &mut content,
                &FaceText::new(
                    meridiem,
                    TextBounds {
                        x: suffix_x,
                        y: strip.y(if options.long_time { 46.0 } else { 35.0 }),
                        width: suffix_advance,
                        height: strip.y(20.0),
                    },
                    strip.size(14),
                    ink,
                    HorizontalAnchor::Left,
                )
                .halo(halo),
            )?;
        }
        let month = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ]
        .get(usize::from(now.month).saturating_sub(1))
        .copied();
        let date = month.map_or_else(
            || now.day.to_string(),
            |month| format!("{} {month}", now.day),
        );
        if options.show_date {
            self.draw_face_text(
                &mut content,
                &FaceText::new(
                    &date,
                    strip.bounds((100.0, 70.0, 88.0, 20.0)),
                    strip.size(14),
                    ink,
                    HorizontalAnchor::Left,
                )
                .halo(halo),
            )?;
        }
        composite(&mut image, &content, 0, 0)?;
        Ok(image)
    }
}

#[cfg(test)]
mod impl_tests;
