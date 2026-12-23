//! Face text measurement, fitting, and drawing.

use super::{
    Color, Digest, FaceHalo, FaceText, FaceWeight, FontFamily, GlyphCacheKey, HorizontalAnchor,
    KeyLabel, LabelAnchor, MAX_DIMENSION, Raster, RenderError, Renderer, Rgba, SEND_ARROW,
    ScrollRender, Sha256, SlotStyle, capped_title_size, composite, draw_send_arrow, ink_bounds,
    morph_mask, overlay_mask_at, scrolling_line_offset, send_arrow_advance,
};

#[cfg(test)]
use super::DrawnText;

impl Renderer {
    /// Draws one line of face text in its box: the
    /// [`Self::draw_key_label`] rules, anchored to one side of the box and
    /// centred on the box's middle row.
    pub(super) fn draw_face_text(
        &self,
        canvas: &mut Raster,
        text: &FaceText<'_>,
    ) -> Result<(), RenderError> {
        let bounds = text.bounds;
        let (x, anchor) = match text.anchor {
            HorizontalAnchor::Left => (bounds.x, LabelAnchor::Start),
            HorizontalAnchor::Right => (bounds.x.saturating_add(bounds.width), LabelAnchor::End),
        };
        self.draw_key_label(
            canvas,
            &KeyLabel {
                text: text.text,
                size: text.size,
                minimum_size: text.minimum_size,
                colour: text.colour,
                weight: text.weight,
                x,
                anchor,
                maximum_width: bounds.width,
                centre_y: bounds.y.saturating_add(bounds.height / 2),
                ink_centred: text.ink_centred,
                halo: text.halo,
            },
        )
    }

    /// Draws a marked line at its phase offset, clipped to its own box. A
    /// line that fits follows the ordinary face-text path unchanged.
    pub(super) fn draw_scrolling_face_text(
        &self,
        canvas: &mut Raster,
        text: &FaceText<'_>,
        marked: bool,
        scroll: &mut ScrollRender,
    ) -> Result<(), RenderError> {
        if !marked || text.text.is_empty() || text.bounds.width == 0 || text.bounds.height == 0 {
            return self.draw_face_text(canvas, text);
        }
        // The raster guard is 4096 px per side. Keep the four padding pixels
        // inside it; the remainder is an elided marquee track.
        let layer = self.render_arrow_line(
            text.text,
            text.size,
            text.colour,
            text.weight,
            MAX_DIMENSION.saturating_sub(4),
        )?;
        let Some((left, top, right, bottom)) = ink_bounds(&layer) else {
            return self.draw_face_text(canvas, text);
        };
        let ink_width = right.saturating_sub(left).saturating_add(1);
        let Some(offset) = scrolling_line_offset(ink_width, text.bounds.width, scroll.elapsed)
        else {
            return self.draw_face_text(canvas, text);
        };
        scroll.record_line(
            text.text,
            text.size,
            text.weight,
            text.bounds.width,
            text.bounds.height,
        );
        if !scroll.enabled {
            return self.draw_face_text(canvas, text);
        }
        let ink_left = match text.anchor {
            HorizontalAnchor::Left => 0_i64,
            HorizontalAnchor::Right => i64::from(text.bounds.width.saturating_sub(ink_width)),
        };
        let ink_height = bottom.saturating_sub(top).saturating_add(1);
        let layer_top = if text.ink_centred {
            i64::from(text.bounds.height / 2) - i64::from(ink_height / 2) - i64::from(top)
        } else {
            i64::from(text.bounds.height / 2) - i64::from(layer.height() / 2)
        };
        let halo_margin = text.halo.map_or(0, |halo| halo.radius);
        let display_layer = Self::face_text_layer_with_halo(&layer, text.halo)?;
        let mut clipped = Raster::filled(
            text.bounds.width,
            text.bounds
                .height
                .saturating_add(halo_margin.saturating_mul(2)),
            Rgba::new(0, 0, 0, 0),
        )?;
        composite(
            &mut clipped,
            &display_layer,
            ink_left - i64::from(left) - i64::from(offset) - i64::from(halo_margin),
            layer_top,
        )?;
        composite(
            canvas,
            &clipped,
            i64::from(text.bounds.x),
            i64::from(text.bounds.y) - i64::from(halo_margin),
        )
    }

    /// Draws one line of face text at an exact pixel size.
    ///
    /// The size steps down from `size` to `minimum_size` until the line fits
    /// `maximum_width`; at the floor the line is elided. It never wraps.
    /// The line is drawn in the bundled face of its weight, hinted on a
    /// whole-pixel pen, and is measured with the same advances,
    /// so a fitted line draws within its measured width. A U+2192 between
    /// two names is drawn as a vector arrow, since the face font has none.
    pub(super) fn draw_key_label(
        &self,
        canvas: &mut Raster,
        label: &KeyLabel<'_>,
    ) -> Result<(), RenderError> {
        if label.text.is_empty() || label.maximum_width == 0 {
            return Ok(());
        }
        let floor = label.minimum_size.clamp(6, label.size.max(6));
        let mut size = label.size.max(floor);
        while size > floor
            && self.face_line_width(label.text, size, label.weight)? > label.maximum_width
        {
            size -= 1;
        }
        let layer = if label.text.contains(SEND_ARROW) {
            self.render_arrow_line(
                label.text,
                size,
                label.colour,
                label.weight,
                label.maximum_width,
            )?
        } else {
            self.render_layout_text(
                label.text,
                size,
                label.colour,
                label.weight,
                false,
                true,
                label.maximum_width,
                0,
            )?
        };
        let Some((left, top, right, bottom)) = ink_bounds(&layer) else {
            return Ok(());
        };
        let ink_width = right.saturating_sub(left).saturating_add(1);
        let ink_left = match label.anchor {
            LabelAnchor::Start => i64::from(label.x),
            LabelAnchor::Middle => i64::from(label.x) - i64::from(ink_width / 2),
            LabelAnchor::End => i64::from(label.x) - i64::from(ink_width),
        };
        let layer_top = if label.ink_centred {
            let ink_height = bottom.saturating_sub(top).saturating_add(1);
            i64::from(label.centre_y) - i64::from(ink_height / 2) - i64::from(top)
        } else {
            // The line box is centred, so a descender never moves the line.
            i64::from(label.centre_y) - i64::from(layer.height() / 2)
        };
        #[cfg(test)]
        if let Ok(mut log) = self.face_text.lock() {
            log.push(DrawnText {
                text: self.elide_face_line(label.text, size, label.weight, label.maximum_width)?,
                size,
                weight: label.weight,
                ink: (
                    ink_left,
                    layer_top + i64::from(top),
                    ink_left + i64::from(ink_width) - 1,
                    layer_top + i64::from(bottom),
                ),
            });
        }
        Self::composite_face_text_layer(
            canvas,
            &layer,
            ink_left - i64::from(left),
            layer_top,
            label.halo,
        )
    }

    pub(super) fn composite_face_text_layer(
        canvas: &mut Raster,
        layer: &Raster,
        left: i64,
        top: i64,
        halo: Option<FaceHalo>,
    ) -> Result<(), RenderError> {
        if let Some(halo) = halo {
            let margin = halo.radius;
            let width = layer.width().saturating_add(margin.saturating_mul(2));
            let height = layer.height().saturating_add(margin.saturating_mul(2));
            let mut padded = Raster::filled(width, height, Rgba::new(0, 0, 0, 0))?;
            composite(&mut padded, layer, i64::from(margin), i64::from(margin))?;
            let alpha = padded
                .as_rgba8()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| pixel[3])
                .collect::<Vec<_>>();
            let outline = morph_mask(&alpha, width, height, halo.radius, true)?;
            overlay_mask_at(
                canvas,
                &outline,
                width,
                height,
                left - i64::from(margin),
                top - i64::from(margin),
                halo.colour,
            )?;
        }
        composite(canvas, layer, left, top)
    }

    pub(super) fn face_text_layer_with_halo(
        layer: &Raster,
        halo: Option<FaceHalo>,
    ) -> Result<Raster, RenderError> {
        let Some(halo) = halo else {
            // clone: a scrolling line owns the layer that is clipped into its box.
            return Ok(layer.clone());
        };
        let margin = halo.radius;
        let mut haloed = Raster::filled(
            layer.width().saturating_add(margin.saturating_mul(2)),
            layer.height().saturating_add(margin.saturating_mul(2)),
            Rgba::new(0, 0, 0, 0),
        )?;
        Self::composite_face_text_layer(
            &mut haloed,
            layer,
            i64::from(margin),
            i64::from(margin),
            Some(halo),
        )?;
        Ok(haloed)
    }

    /// Draws a native audio face's title at its face-owned geometry while
    /// applying the state's stored title family, ink and emphasis.
    pub(super) fn draw_key_title(
        &self,
        canvas: &mut Raster,
        label: &KeyLabel<'_>,
        style: SlotStyle,
    ) -> Result<(), RenderError> {
        let mut capped = *label;
        capped.size = capped_title_size(label.size, style.font_size);
        capped.minimum_size =
            capped_title_size(label.minimum_size, style.font_size).min(capped.size);
        let label = &capped;
        let unstyled = style.font_family == FontFamily::Sans
            && style.text_color.is_none()
            && !style.bold
            && !style.italic;
        if unstyled {
            return self.draw_key_label(canvas, label);
        }
        if label.text.is_empty() || label.maximum_width == 0 {
            return Ok(());
        }

        let weight = if style.bold {
            FaceWeight::Bold
        } else {
            label.weight
        };
        let colour = style.text_color.unwrap_or(label.colour);
        let vector_arrow = label.text.contains(SEND_ARROW)
            && style.font_family == FontFamily::Sans
            && !style.italic;
        let floor = label.minimum_size.clamp(6, label.size.max(6));
        let mut size = label.size.max(floor);
        while size > floor
            && self.face_title_line_width(label.text, size, weight, style, vector_arrow)?
                > label.maximum_width
        {
            size -= 1;
        }
        let layer = if vector_arrow {
            self.render_arrow_line(label.text, size, colour, weight, label.maximum_width)?
        } else {
            self.render_face_title_text(
                label.text,
                size,
                colour,
                weight,
                label.maximum_width,
                style,
            )?
        };
        let Some((left, top, right, bottom)) = ink_bounds(&layer) else {
            return Ok(());
        };
        let ink_width = right.saturating_sub(left).saturating_add(1);
        let ink_left = match label.anchor {
            LabelAnchor::Start => i64::from(label.x),
            LabelAnchor::Middle => i64::from(label.x) - i64::from(ink_width / 2),
            LabelAnchor::End => i64::from(label.x) - i64::from(ink_width),
        };
        let layer_top = if label.ink_centred {
            let ink_height = bottom.saturating_sub(top).saturating_add(1);
            i64::from(label.centre_y) - i64::from(ink_height / 2) - i64::from(top)
        } else {
            i64::from(label.centre_y) - i64::from(layer.height() / 2)
        };
        #[cfg(test)]
        if let Ok(mut log) = self.face_text.lock() {
            let text = if vector_arrow {
                self.elide_face_line(label.text, size, weight, label.maximum_width)?
            } else {
                let mut fonts =
                    self.fonts
                        .prepare(style.font_family, weight, style.italic, label.text)?;
                fonts.faux_bold = false;
                Self::ellipsize(
                    label.text,
                    label.maximum_width,
                    f32::from(size.max(6)),
                    &fonts,
                )?
            };
            log.push(DrawnText {
                text,
                size,
                weight,
                ink: (
                    ink_left,
                    layer_top + i64::from(top),
                    ink_left + i64::from(ink_width) - 1,
                    layer_top + i64::from(bottom),
                ),
            });
        }
        Self::composite_face_text_layer(
            canvas,
            &layer,
            ink_left - i64::from(left),
            layer_top,
            label.halo,
        )
    }

    pub(super) fn face_title_line_width(
        &self,
        text: &str,
        size: u16,
        weight: FaceWeight,
        style: SlotStyle,
        vector_arrow: bool,
    ) -> Result<u32, RenderError> {
        if vector_arrow {
            return self.face_line_width(text, size, weight);
        }
        let mut fonts = self
            .fonts
            .prepare(style.font_family, weight, style.italic, text)?;
        fonts.faux_bold = false;
        let width = Self::measure(text, f32::from(size.max(6)), &fonts)?;
        let italic_extra = if fonts.faux_italic {
            let line_height = (f32::from(size.max(6)) * 1.15).ceil() as u32;
            ((line_height.saturating_add(4) as f32) * 0.22)
                .round()
                .max(1.0) as u32
        } else {
            0
        };
        Ok(width.saturating_add(italic_extra))
    }

    /// The measured width of one line of face text at `size` in the face of
    /// `weight`: its runs' hinted advances plus each vector send arrow.
    pub(super) fn face_line_width(
        &self,
        text: &str,
        size: u16,
        weight: FaceWeight,
    ) -> Result<u32, RenderError> {
        let mut width = 0_u32;
        for (index, run) in text.split(SEND_ARROW).enumerate() {
            if index > 0 {
                width = width.saturating_add(send_arrow_advance(size));
            }
            if !run.is_empty() {
                width = width.saturating_add(self.measure_pixel_text(run, size, weight)?.0);
            }
        }
        Ok(width)
    }

    /// The inclusive ink width of a face-text line at one exact size.
    ///
    /// Column fitting uses this rather than the hinted advance: side
    /// bearings are empty pixels and cannot make an otherwise contained
    /// World Clock line overflow.
    pub(super) fn face_line_ink_width(
        &self,
        text: &str,
        size: u16,
        weight: FaceWeight,
        colour: Color,
    ) -> Result<u32, RenderError> {
        let layer =
            self.render_layout_text(text, size, colour, weight, false, false, u32::MAX, 0)?;
        Ok(ink_bounds(&layer).map_or(0, |(left, _, right, _)| {
            right.saturating_sub(left).saturating_add(1)
        }))
    }

    /// Widest possible World Clock hh:mm ink for one hour mode and em.
    /// Minutes use the widest digit in both positions; the hour ranges only
    /// over values that mode can actually display.
    pub(super) fn world_dial_time_ink_width(
        &self,
        size: u16,
        hour12: bool,
        colour: Color,
    ) -> Result<u32, RenderError> {
        let mut digest = Sha256::new();
        digest.update(b"myxstream-world-dial-time-width-v1\0");
        digest.update(size.to_le_bytes());
        digest.update([u8::from(hour12)]);
        let key = GlyphCacheKey(digest.finalize().into());
        if let Some(width) = self.clock_measurement(key)? {
            return Ok(width);
        }
        #[cfg(test)]
        {
            let mut probes = self
                .world_fit_probes
                .lock()
                .map_err(|_| RenderError::Cache)?;
            *probes = probes.saturating_add(1);
        }
        let mut widest_digit = '0';
        let mut widest_digit_width = 0;
        for digit in '0'..='9' {
            let width =
                self.face_line_ink_width(&digit.to_string(), size, FaceWeight::Bold, colour)?;
            if width > widest_digit_width {
                widest_digit = digit;
                widest_digit_width = width;
            }
        }
        let minutes = format!("{widest_digit}{widest_digit}");
        let hours = if hour12 { 1..=12 } else { 0..=23 };
        let mut maximum = 0;
        for hour in hours {
            let shown_hour = if hour12 {
                hour.to_string()
            } else {
                format!("{hour:02}")
            };
            maximum = maximum.max(self.face_line_ink_width(
                &format!("{shown_hour}:{minutes}"),
                size,
                FaceWeight::Bold,
                colour,
            )?);
        }
        self.store_clock_measurement(key, maximum)?;
        Ok(maximum)
    }

    pub(super) fn clock_measurement(&self, key: GlyphCacheKey) -> Result<Option<u32>, RenderError> {
        let mut cache = self
            .clock_measurements
            .lock()
            .map_err(|_| RenderError::Cache)?;
        let Some(index) = cache.iter().position(|(stored, _)| *stored == key) else {
            return Ok(None);
        };
        let (_, value) = cache.remove(index).ok_or(RenderError::Cache)?;
        cache.push_back((key, value));
        Ok(Some(value))
    }

    pub(super) fn store_clock_measurement(
        &self,
        key: GlyphCacheKey,
        value: u32,
    ) -> Result<(), RenderError> {
        let mut cache = self
            .clock_measurements
            .lock()
            .map_err(|_| RenderError::Cache)?;
        if let Some(index) = cache.iter().position(|(stored, _)| *stored == key) {
            cache.remove(index);
        }
        while cache.len() >= super::super::CLOCK_MEASUREMENT_CACHE_ENTRIES {
            cache.pop_front();
        }
        cache.push_back((key, value));
        Ok(())
    }

    /// `text` cut to fit `maximum_width` with a trailing ellipsis, measured
    /// with its vector arrows, as `Renderer::ellipsize` cuts plain text.
    pub(super) fn elide_face_line(
        &self,
        text: &str,
        size: u16,
        weight: FaceWeight,
        maximum_width: u32,
    ) -> Result<String, RenderError> {
        if self.face_line_width(text, size, weight)? <= maximum_width {
            return Ok(String::from(text));
        }
        if self.face_line_width("…", size, weight)? > maximum_width {
            return Ok(String::new());
        }
        let characters = text.chars().collect::<Vec<_>>();
        let candidate = |count: usize| {
            let mut candidate = characters.iter().take(count).collect::<String>();
            candidate.truncate(candidate.trim_end().len());
            candidate.push('…');
            candidate
        };
        let (mut low, mut high) = (0, characters.len());
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            if self.face_line_width(&candidate(middle), size, weight)? <= maximum_width {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        Ok(candidate(low))
    }

    /// One line of face text whose U+2192 characters are vector arrows
    /// each run is the font's, on one shared baseline, and the
    /// arrow sits on the middle of the capitals.
    pub(super) fn render_arrow_line(
        &self,
        text: &str,
        size: u16,
        colour: Color,
        weight: FaceWeight,
        maximum_width: u32,
    ) -> Result<Raster, RenderError> {
        let line = self.elide_face_line(text, size, weight, maximum_width)?;
        // `render_layout_text` pads a line by 2 px on every side and puts
        // its baseline `size` px below the top padding.
        let padding = 2_u32;
        let pixel_size = u32::from(size.max(6));
        let line_height = (f32::from(size.max(6)) * 1.15).ceil() as u32;
        let width = self
            .face_line_width(&line, size, weight)?
            .saturating_add(padding * 2)
            .max(1);
        let height = line_height.saturating_add(padding * 2).max(1);
        let mut layer = Raster::filled(width, height, Rgba::new(0, 0, 0, 0))?;
        let baseline = padding.saturating_add(pixel_size);
        let mut cursor = padding;
        for (index, run) in line.split(SEND_ARROW).enumerate() {
            if index > 0 {
                let advance = send_arrow_advance(size);
                draw_send_arrow(&mut layer, cursor, advance, baseline, size, colour)?;
                cursor = cursor.saturating_add(advance);
            }
            if run.is_empty() {
                continue;
            }
            let run_layer =
                self.render_layout_text(run, size, colour, weight, false, false, u32::MAX, 0)?;
            composite(
                &mut layer,
                &run_layer,
                i64::from(cursor) - i64::from(padding),
                0,
            )?;
            cursor = cursor.saturating_add(self.measure_pixel_text(run, size, weight)?.0);
        }
        Ok(layer)
    }
}
