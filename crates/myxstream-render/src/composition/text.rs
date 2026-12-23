//! Authored text layout, hinted coverage and contrast against the slot.

use std::borrow::Cow;

use myxstream_actions::presentation::NativeFace;
use myxstream_artwork::{Raster, Rgba};
use myxstream_core::skin::Color;

use super::{
    Alignment, ComposeInput, FaceGround, InkBox, READOUT_TITLE_BOTTOM_START, READOUT_TITLE_TOP_END,
    Renderer, SlotImage, SlotStyle, effective_title_position, ground, native_face_has_readout,
    raster_ops::{
        dilate_mask, dilate_raster_horizontal, glyph_field, overlay_mask_at, shear_mask_expanded,
    },
    title_contrast::{TitleContrast, outlined_title_mask, title_layer},
};
use crate::RenderError;
use crate::fonts::{FaceWeight, FontFamily, HintedGlyph, PreparedFonts, pen_origin, run_width};

const TITLE_LIMIT: usize = 512;

impl Renderer {
    #[expect(
        clippy::too_many_lines,
        reason = "the common title/readout composition keeps one layout and contrast decision path"
    )]
    pub(super) fn draw_text(
        &self,
        canvas: &mut Raster,
        input: &ComposeInput<'_>,
        include_title: bool,
        include_readout: bool,
        ground: &mut FaceGround<'_>,
        hide_readout_colons: bool,
    ) -> Result<(), RenderError> {
        let title = if include_title && input.style.show_title {
            truncate(input.title, TITLE_LIMIT)
        } else {
            String::new()
        };
        let readout = if include_readout {
            truncate(input.readout, TITLE_LIMIT)
        } else {
            String::new()
        };
        if title.is_empty() && readout.is_empty() {
            return Ok(());
        }

        let glyph_band = glyph_band(input);
        let readout_face = native_face_has_readout(input.image);
        let title_position = effective_title_position(input);
        let mut bounds = if glyph_band {
            let band_height = canvas.height().saturating_mul(30) / 144;
            TextBounds {
                x: 0,
                y: canvas.height().saturating_sub(band_height),
                width: canvas.width(),
                height: band_height.max(1),
            }
        } else if readout_face && !title.is_empty() && readout.is_empty() {
            let (top, bottom) = match title_position {
                Alignment::Top => (2, READOUT_TITLE_TOP_END),
                Alignment::Middle | Alignment::Bottom => (READOUT_TITLE_BOTTOM_START, 96),
            };
            let y = canvas.height().saturating_mul(top) / 100;
            let end = canvas
                .height()
                .saturating_mul(bottom)
                .div_ceil(100)
                .max(y.saturating_add(1));
            TextBounds {
                x: 0,
                y,
                width: canvas.width(),
                height: end.saturating_sub(y),
            }
        } else {
            TextBounds {
                x: 0,
                y: 0,
                width: canvas.width(),
                height: canvas.height(),
            }
        };
        if ground.is_key()
            && canvas.width() > canvas.height()
            && matches!(input.image, SlotImage::Glyph(_))
        {
            let tile_side = canvas.height().min(canvas.width());
            bounds.x = canvas.width().saturating_sub(tile_side) / 2;
            bounds.width = tile_side.min(canvas.width().saturating_sub(bounds.x));
        }
        let combined = glyph_band_line(input, &title, &readout);
        let prepared_text = if glyph_band {
            combined
        } else if title.is_empty() {
            Cow::Borrowed(readout.as_str())
        } else if readout.is_empty() {
            Cow::Borrowed(title.as_str())
        } else {
            Cow::Owned(format!("{title}\n{readout}"))
        };
        let mut style = input.style;
        if style.failure_band {
            style.alignment = Alignment::Bottom;
            style.font_family = FontFamily::Sans;
            style.bold = false;
            style.italic = false;
        } else if readout_face {
            style.alignment = title_position;
        }
        let fonts = self.fonts.prepare(
            style.font_family,
            FaceWeight::for_title(style.bold),
            style.italic,
            prepared_text.as_ref(),
        )?;
        let mut plan = if glyph_band {
            Self::fit_text(prepared_text.as_ref(), "", bounds, style, true, &fonts)?
        } else {
            Self::fit_text(&title, &readout, bounds, style, false, &fonts)?
        };
        if !glyph_band {
            let text = (title.as_str(), readout.as_str());
            Self::clear_setup_title(canvas, &mut bounds, style, &mut plan, &fonts, text)?;
        }
        if hide_readout_colons {
            plan.hide_readout_colons(&readout, glyph_band);
        }
        Self::draw_layer(
            canvas,
            input,
            glyph_band,
            !title.is_empty()
                && input.style.free_title_contrast
                && input.style.show_image
                && matches!(input.image, SlotImage::Glyph(_) | SlotImage::Raster(_))
                && !glyph_band,
            bounds,
            style,
            &plan,
            &fonts,
            ground,
        )
    }

    /// Draws `plan` in `bounds` in the ink [`text_ink`] resolves for it.
    #[expect(
        clippy::too_many_arguments,
        reason = "one text layer needs its canvas, slot, layout, plan, fonts and ground"
    )]
    fn draw_layer(
        canvas: &mut Raster,
        input: &ComposeInput<'_>,
        glyph_band: bool,
        outlined_title: bool,
        bounds: TextBounds,
        style: SlotStyle,
        plan: &TextPlan,
        fonts: &PreparedFonts,
        ground: &mut FaceGround<'_>,
    ) -> Result<(), RenderError> {
        let (layer, left, top) = Self::text_layer(bounds, style, plan, fonts)?;
        let contrast = if outlined_title {
            let title = title_layer(&layer, plan)?;
            let radius = ((plan.raster_size / 36.0).round() as u32).max(1);
            Some(TitleContrast {
                edge: outlined_title_mask(&title, plan.raster_size, radius)?,
                fill: title,
            })
        } else {
            None
        };
        Self::overlay_layer(
            canvas,
            input,
            glyph_band,
            contrast.as_ref(),
            &layer,
            left,
            top,
            ground,
        )
    }

    /// Overlays a text layer at `(left, top)` in its resolved ink.
    #[expect(
        clippy::too_many_arguments,
        reason = "one text overlay needs its slot, placement, outline and contrast ground"
    )]
    fn overlay_layer(
        canvas: &mut Raster,
        input: &ComposeInput<'_>,
        glyph_band: bool,
        contrast: Option<&TitleContrast>,
        layer: &TextLayer,
        left: i64,
        top: i64,
        ground: &mut FaceGround<'_>,
    ) -> Result<(), RenderError> {
        let area = InkBox::new(
            left as f64,
            top as f64,
            f64::from(layer.width),
            f64::from(layer.height),
        );
        if let Some(contrast) = contrast {
            let outline = &contrast.edge;
            overlay_mask_at(
                canvas,
                &outline.mask,
                outline.width,
                outline.height,
                left - i64::from(outline.radius),
                top - i64::from(outline.radius),
                input.palette.ink,
            )?;
        }
        let color = text_ink(input, glyph_band, ground, area, canvas);
        overlay_mask_at(
            canvas,
            &layer.mask,
            layer.width,
            layer.height,
            left,
            top,
            color,
        )?;
        if let Some(contrast) = contrast {
            overlay_mask_at(
                canvas,
                &contrast.fill.mask,
                contrast.fill.width,
                contrast.fill.height,
                left,
                top,
                input
                    .style
                    .text_color
                    .unwrap_or(input.palette.foreground_bright),
            )?;
        }
        Ok(())
    }

    /// One line of bundled `Sans` text at an exact pixel size in the face
    /// of `weight`, on a layer padded by 2 px (plus any stroke) on every
    /// side with its baseline `font_size` px below the top padding. `stroke`
    /// widens the line to the right by `max(1, font_size / 18)` px, the
    /// plugin-layout weight; face text passes a drawn weight instead.
    #[expect(
        clippy::too_many_arguments,
        reason = "SDK text items expose independent font and overflow attributes"
    )]
    pub(crate) fn render_layout_text(
        &self,
        text: &str,
        font_size: u16,
        color: Color,
        weight: FaceWeight,
        stroke: bool,
        ellipsise: bool,
        maximum_width: u32,
        height: u32,
    ) -> Result<Raster, RenderError> {
        if text.is_empty() {
            return Ok(Raster::filled(1, height.max(1), Rgba::new(0, 0, 0, 0))?);
        }
        let raster_size = f32::from(font_size.max(6));
        let style = SlotStyle {
            show_image: false,
            font_family: FontFamily::Sans,
            font_size,
            alignment: Alignment::Middle,
            ..SlotStyle::default()
        };
        // The line is drawn in the chosen bundled face as it is: a fallback
        // face for a character Aileron lacks takes no faux bold here, and
        // the plugin-layout stroke is applied horizontally below.
        let mut fonts = self.fonts.prepare(FontFamily::Sans, weight, false, text)?;
        fonts.faux_bold = false;
        let stroke: u32 = if stroke {
            (font_size / 18).max(1).into()
        } else {
            0
        };
        let padding = stroke.saturating_add(2);
        let value = if ellipsise {
            Self::ellipsize(text, maximum_width, raster_size, &fonts)?
        } else {
            Self::clip_prefix(text, maximum_width, raster_size, &fonts)?
        };
        let width = Self::measure(&value, raster_size, &fonts)?;
        let line_height = (raster_size * 1.15).ceil() as u32;
        let plan = TextPlan {
            lines: vec![value],
            readout_line_start: 1,
            hidden: vec![Vec::new()],
            widths: vec![width],
            raster_size,
            line_height,
            height: line_height,
            stroke,
            padding,
            fits: true,
        };
        let layer_width = width.saturating_add(padding.saturating_mul(2)).max(1);
        let mut layer = Raster::filled(
            layer_width,
            height.max(line_height.saturating_add(padding * 2)).max(1),
            Rgba::new(0, 0, 0, 0),
        )?;
        let bounds = TextBounds {
            x: 0,
            y: 0,
            width: layer.width(),
            height: layer.height(),
        };
        Self::paint_text(&mut layer, bounds, style, color, &plan, &fonts)?;
        if stroke > 0 {
            dilate_raster_horizontal(&mut layer, stroke)?;
        }
        Ok(layer)
    }

    /// One line of fixed-geometry native-face title text using the state's
    /// stored title styling.
    pub(crate) fn render_face_title_text(
        &self,
        text: &str,
        font_size: u16,
        color: Color,
        weight: FaceWeight,
        maximum_width: u32,
        style: SlotStyle,
    ) -> Result<Raster, RenderError> {
        if text.is_empty() {
            return Ok(Raster::filled(1, 1, Rgba::new(0, 0, 0, 0))?);
        }
        let raster_size = f32::from(font_size.max(6));
        let weight = if style.bold { FaceWeight::Bold } else { weight };
        let mut fonts = self
            .fonts
            .prepare(style.font_family, weight, style.italic, text)?;
        // Native face text uses an available weight as-is. It never grows a
        // synthetic stroke merely because a fallback face lacks that weight.
        fonts.faux_bold = false;
        let value = Self::ellipsize(text, maximum_width, raster_size, &fonts)?;
        let width = Self::measure(&value, raster_size, &fonts)?;
        let line_height = (raster_size * 1.15).ceil() as u32;
        let padding = 2;
        let plan = TextPlan {
            lines: vec![value],
            readout_line_start: 1,
            hidden: vec![Vec::new()],
            widths: vec![width],
            raster_size,
            line_height,
            height: line_height,
            stroke: 0,
            padding,
            fits: true,
        };
        let italic_extra = if fonts.faux_italic {
            ((line_height.saturating_add(padding * 2) as f32) * 0.22)
                .round()
                .max(1.0) as u32
        } else {
            0
        };
        let mut layer = Raster::filled(
            width
                .saturating_add(padding * 2)
                .saturating_add(italic_extra)
                .max(1),
            line_height.saturating_add(padding * 2).max(1),
            Rgba::new(0, 0, 0, 0),
        )?;
        let bounds = TextBounds {
            x: 0,
            y: 0,
            width: layer.width(),
            height: layer.height(),
        };
        Self::paint_text(
            &mut layer,
            bounds,
            SlotStyle {
                alignment: Alignment::Middle,
                ..style
            },
            color,
            &plan,
            &fonts,
        )?;
        Ok(layer)
    }

    /// The measured advance width and the pixel size of one line of bundled
    /// `Sans` text in the face of `weight`: the width
    /// [`Self::render_layout_text`] fits and draws it in.
    pub(crate) fn measure_pixel_text(
        &self,
        text: &str,
        font_size: u16,
        weight: FaceWeight,
    ) -> Result<(u32, u32), RenderError> {
        let size = f32::from(font_size.max(6));
        let fonts = self.fonts.prepare(FontFamily::Sans, weight, false, text)?;
        Ok((Self::measure(text, size, &fonts)?, size.ceil() as u32))
    }

    pub(super) fn fit_text(
        title: &str,
        readout: &str,
        bounds: TextBounds,
        style: SlotStyle,
        one_line: bool,
        fonts: &PreparedFonts,
    ) -> Result<TextPlan, RenderError> {
        let requested = style.font_size.clamp(6, 64);
        for logical in (6..=requested).rev() {
            let plan = Self::plan_at_size(title, readout, bounds, logical, one_line, false, fonts)?;
            if plan.fits {
                return Ok(plan);
            }
        }
        Self::plan_at_size(title, readout, bounds, 6, one_line, true, fonts)
    }

    pub(crate) fn plan_at_size(
        title: &str,
        readout: &str,
        bounds: TextBounds,
        logical: u16,
        one_line: bool,
        force: bool,
        fonts: &PreparedFonts,
    ) -> Result<TextPlan, RenderError> {
        let raster_size = (f32::from(logical) * 1.5).round().max(1.0);
        let stroke = if fonts.faux_bold {
            (raster_size as u32 / 18).max(1)
        } else {
            0
        };
        let padding = stroke.saturating_add(2);
        let maximum_width = bounds.width.saturating_sub(4).max(1);
        let maximum_height = bounds.height.saturating_sub(2).max(1);
        let mut wrap_width = maximum_width
            .saturating_sub(padding.saturating_mul(2))
            .max(1);
        let line_height = (raster_size * 1.15).ceil() as u32;
        // The title line limit is 1 in the band, 2 beside feedback and 3
        // alone; feedback lines come on top of it.
        let title_line_limit = if one_line {
            1
        } else if readout.is_empty() {
            3
        } else {
            2
        };
        let mut title_lines = if title.is_empty() {
            Vec::new()
        } else {
            Self::wrap(title, wrap_width, raster_size, fonts)?
        };
        let mut readout_lines = if readout.is_empty() {
            Vec::new()
        } else {
            readout.split('\n').map(String::from).collect::<Vec<_>>()
        };
        if force {
            // At the minimum size only the excess title lines merge; then
            // title and readout are ellipsised.
            if title_lines.len() > title_line_limit {
                let tail = title_lines.split_off(title_line_limit - 1).join(" ");
                title_lines.push(tail);
            }
            if fonts.faux_italic {
                let line_count = title_lines.len() + readout_lines.len();
                let draft_height = line_height
                    .saturating_mul(u32::try_from(line_count).unwrap_or(u32::MAX))
                    .saturating_add(padding.saturating_mul(2));
                wrap_width = wrap_width
                    .saturating_sub(((draft_height as f32) * 0.22).round().max(1.0) as u32)
                    .max(1);
            }
            for line in &mut title_lines {
                *line = Self::ellipsize(line, wrap_width, raster_size, fonts)?;
            }
            for line in &mut readout_lines {
                *line = Self::ellipsize(line, wrap_width, raster_size, fonts)?;
            }
        }
        let title_line_count = title_lines.len();
        let mut lines = title_lines;
        // Feedback joins the label as further lines, so its embedded
        // newlines add lines.
        lines.extend(readout_lines);
        if lines.is_empty() {
            lines.push(String::new());
        }
        let height = line_height.saturating_mul(u32::try_from(lines.len()).unwrap_or(u32::MAX));
        let widths = lines
            .iter()
            .map(|line| Self::measure(line, raster_size, fonts))
            .collect::<Result<Vec<_>, _>>()?;
        let italic_extra = if fonts.faux_italic {
            ((height.saturating_add(padding.saturating_mul(2)) as f32) * 0.22)
                .round()
                .max(1.0) as u32
        } else {
            0
        };
        let text_width = widths.iter().copied().max().unwrap_or(0);
        let fits = force
            || (title_line_count <= title_line_limit
                && text_width
                    .saturating_add(padding.saturating_mul(2))
                    .saturating_add(italic_extra)
                    <= maximum_width
                && height.saturating_add(padding.saturating_mul(2)) <= maximum_height);
        Ok(TextPlan {
            hidden: vec![Vec::new(); lines.len()],
            lines,
            readout_line_start: title_line_count,
            widths,
            raster_size,
            line_height,
            height,
            stroke,
            padding,
            fits,
        })
    }

    fn wrap(
        text: &str,
        max_width: u32,
        raster_size: f32,
        fonts: &PreparedFonts,
    ) -> Result<Vec<String>, RenderError> {
        let mut lines = Vec::new();
        for explicit in text.split('\n') {
            let mut words = explicit.split_whitespace();
            let Some(first) = words.next() else {
                lines.push(String::new());
                continue;
            };
            let mut current = String::from(first);
            for word in words {
                let previous_len = current.len();
                current.push(' ');
                current.push_str(word);
                if Self::measure(&current, raster_size, fonts)? > max_width {
                    current.truncate(previous_len);
                    lines.push(current);
                    // An overlong word stays intact; smaller sizes are tried
                    // before the minimum-size ellipsis.
                    current = String::from(word);
                }
            }
            lines.push(current);
        }
        Ok(lines)
    }

    pub(super) fn ellipsize(
        text: &str,
        max_width: u32,
        raster_size: f32,
        fonts: &PreparedFonts,
    ) -> Result<String, RenderError> {
        if Self::measure(text, raster_size, fonts)? <= max_width {
            return Ok(String::from(text));
        }
        if Self::measure("…", raster_size, fonts)? > max_width {
            return Ok(String::new());
        }
        let characters = text.chars().collect::<Vec<_>>();
        let mut low = 0;
        let mut high = characters.len();
        let mut candidate = String::new();
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            candidate.clear();
            candidate.extend(characters.iter().take(middle));
            candidate.truncate(candidate.trim_end().len());
            candidate.push('…');
            if Self::measure(&candidate, raster_size, fonts)? <= max_width {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        candidate.clear();
        candidate.extend(characters.iter().take(low));
        candidate.truncate(candidate.trim_end().len());
        candidate.push('…');
        Ok(candidate)
    }

    /// Keeps the visible head plus the first crossing glyph for clip/fade.
    /// The layer is therefore bounded by the cell and one glyph advance,
    /// while ordinary compositing performs the protocol's actual clipping.
    fn clip_prefix(
        text: &str,
        max_width: u32,
        raster_size: f32,
        fonts: &PreparedFonts,
    ) -> Result<String, RenderError> {
        if Self::measure(text, raster_size, fonts)? <= max_width {
            return Ok(String::from(text));
        }
        let ppem = pixel_size(raster_size);
        let mut width = LineWidth::default();
        let mut result = String::new();
        for character in text.chars() {
            let glyph = fonts.select(character).face.hinted_char(character, ppem)?;
            width.push(&glyph);
            result.push(character);
            if width.pixels() > max_width {
                break;
            }
        }
        Ok(result)
    }

    /// The measured width of one line: its hinted advances summed
    /// as fractions and rounded once, the whole pixel its pen ends at,
    /// widened by any glyph ink that reaches before the start or past that
    /// end, so the drawn line never exceeds its measured width.
    pub(super) fn measure(
        text: &str,
        raster_size: f32,
        fonts: &PreparedFonts,
    ) -> Result<u32, RenderError> {
        let ppem = pixel_size(raster_size);
        let mut width = LineWidth::default();
        for character in text.chars() {
            let glyph = fonts.select(character).face.hinted_char(character, ppem)?;
            width.push(&glyph);
        }
        Ok(width.pixels())
    }

    pub(crate) fn paint_text(
        canvas: &mut Raster,
        bounds: TextBounds,
        style: SlotStyle,
        color: Color,
        plan: &TextPlan,
        fonts: &PreparedFonts,
    ) -> Result<(), RenderError> {
        let (layer, left, top) = Self::text_layer(bounds, style, plan, fonts)?;
        overlay_mask_at(
            canvas,
            &layer.mask,
            layer.width,
            layer.height,
            left,
            top,
            color,
        )
    }

    /// The coverage mask of `plan` and where its top-left lands in `bounds`.
    pub(super) fn text_layer(
        bounds: TextBounds,
        style: SlotStyle,
        plan: &TextPlan,
        fonts: &PreparedFonts,
    ) -> Result<(TextLayer, i64, i64), RenderError> {
        let text_width = plan.widths.iter().copied().max().unwrap_or(0);
        let layer_width = text_width
            .saturating_add(plan.padding.saturating_mul(2))
            .max(1);
        let layer_height = plan
            .height
            .saturating_add(plan.padding.saturating_mul(2))
            .max(1);
        let mask_len = usize::try_from(u64::from(layer_width) * u64::from(layer_height))
            .map_err(|_| RenderError::ImageTooLarge)?;
        let mut mask = CoverageMask {
            alpha: vec![0_u8; mask_len],
            width: layer_width,
            height: layer_height,
        };
        let ppem = pixel_size(plan.raster_size);
        for (line_number, (line, width)) in plan.lines.iter().zip(&plan.widths).enumerate() {
            let line_index = u32::try_from(line_number).map_err(|_| RenderError::ImageTooLarge)?;
            let line_top = plan
                .padding
                .saturating_add(line_index.saturating_mul(plan.line_height));
            // Each line starts on a whole pixel, centred in the block.
            let x0 = i64::from(plan.padding) + i64::from(text_width.saturating_sub(*width) / 2);
            let baseline = i64::from(line_top) + i64::from(ppem);
            mask.draw_run(
                line,
                x0,
                baseline,
                ppem,
                fonts,
                plan.hidden.get(line_number).map_or(&[], Vec::as_slice),
            )?;
        }
        let mut mask = mask.alpha;
        if fonts.faux_bold {
            mask = dilate_mask(&mask, layer_width, layer_height, plan.stroke.max(1))?;
        }
        let (mask, layer_width) = if fonts.faux_italic {
            shear_mask_expanded(&mask, layer_width, layer_height, 0.22)?
        } else {
            (mask, layer_width)
        };
        // The expanded layer
        // is sheared forward with linear sampling and then centred, so the
        // slant never clips its top-left.
        let left =
            (i64::from(bounds.width) - i64::from(layer_width)).div_euclid(2) + i64::from(bounds.x);
        let top =
            if bounds.y != 0 {
                i64::from(bounds.y) + i64::from(bounds.height.saturating_sub(layer_height))
            } else {
                match style.alignment {
                    Alignment::Top => i64::from(bounds.y.saturating_add(2)),
                    Alignment::Bottom => i64::from(bounds.y.saturating_add(
                        bounds.height.saturating_sub(layer_height).saturating_sub(2),
                    )),
                    Alignment::Middle => {
                        i64::from(bounds.y)
                            + (i64::from(bounds.height) - i64::from(layer_height)).div_euclid(2)
                    }
                }
            };
        Ok((
            TextLayer {
                mask,
                width: layer_width,
                height: layer_height,
            },
            left,
            top,
        ))
    }
}

#[derive(Default)]
struct LineWidth {
    advance: f64,
    left: i64,
    right: i64,
}

impl LineWidth {
    fn push(&mut self, glyph: &HintedGlyph) {
        if glyph.width > 0 {
            let left = self.advance.round() as i64 + i64::from(glyph.left);
            self.left = self.left.min(left);
            self.right = self.right.max(left + i64::from(glyph.width));
        }
        self.advance += f64::from(glyph.advance);
    }

    fn pixels(&self) -> u32 {
        let end = self.right.max(i64::from(run_width(self.advance)));
        u32::try_from(end - self.left).unwrap_or(u32::MAX)
    }
}

/// A text coverage mask before it is drawn in its colour.
pub(super) struct TextLayer {
    pub(super) mask: Vec<u8>,
    pub(super) width: u32,
    pub(super) height: u32,
}

/// A coverage mask that hinted glyphs are drawn into, each from a
/// whole-pixel origin and combined by maximum coverage.
pub(crate) struct CoverageMask {
    pub(crate) alpha: Vec<u8>,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl CoverageMask {
    /// Draws one line from the whole pixel `x0` on the row `baseline`, each
    /// glyph at its [`pen_origin`] position.
    fn draw_run(
        &mut self,
        text: &str,
        x0: i64,
        baseline: i64,
        ppem: u32,
        fonts: &PreparedFonts,
        hidden: &[usize],
    ) -> Result<(), RenderError> {
        let mut advance = 0.0_f64;
        for (index, character) in text.chars().enumerate() {
            let glyph = fonts.select(character).face.hinted_char(character, ppem)?;
            if !hidden.contains(&index) {
                self.blit(&glyph, pen_origin(x0, advance), baseline);
            }
            advance += f64::from(glyph.advance);
        }
        Ok(())
    }

    /// Draws `glyph` with its origin at column `x` on the row `baseline`;
    /// coverage outside the mask is dropped.
    pub(crate) fn blit(&mut self, glyph: &HintedGlyph, x: i64, baseline: i64) {
        let left = x + i64::from(glyph.left);
        let top = baseline + i64::from(glyph.top);
        for row in 0..glyph.height {
            let target_y = top + i64::from(row);
            if target_y < 0 || target_y >= i64::from(self.height) {
                continue;
            }
            for column in 0..glyph.width {
                let target_x = left + i64::from(column);
                if target_x < 0 || target_x >= i64::from(self.width) {
                    continue;
                }
                let index = usize::try_from(target_y * i64::from(self.width) + target_x).ok();
                if let Some(slot) = index.and_then(|index| self.alpha.get_mut(index)) {
                    *slot = (*slot).max(glyph.coverage(column, row));
                }
            }
        }
    }
}

/// The whole pixels per em of a text size.
pub(crate) fn pixel_size(size: f32) -> u32 {
    size.round().max(1.0) as u32
}

/// The overlay's ink over a yielding ground, judged against what
/// lies beneath the text layer, the face drawn so far over the wall: theme
/// ink resolved, an authored colour kept; else [`overlay_text_color`].
pub(super) fn overlay_text_ink(
    input: &ComposeInput<'_>,
    glyph_band: bool,
    ground: &mut FaceGround<'_>,
    area: InkBox,
    drawn: &Raster,
) -> Color {
    let ground_colour = input.style.field_colour(ground.theme_colour(input.palette));
    // An authored colour stays exactly, with a scrim where it fails;
    // theme ink is resolved.
    let resolved = match input.style.text_color {
        Some(authored) => ground.authored(authored, ground_colour, area, Some(drawn)),
        None => ground.wall_text(
            input.palette,
            input.palette.foreground_bright,
            ground_colour,
            area,
            Some(drawn),
        ),
    };
    resolved.unwrap_or_else(|| overlay_text_color(input, glyph_band, ground_colour))
}

/// The ink of a slot's text layer over `area`: over a shown Deck Key glyph
/// above its band on a solid ground, [`over_glyph_ink`]; otherwise
/// [`overlay_text_ink`], which also resolves text over a strip wall.
fn text_ink(
    input: &ComposeInput<'_>,
    glyph_band: bool,
    ground: &mut FaceGround<'_>,
    area: InkBox,
    canvas: &Raster,
) -> Color {
    if let Some(ink) = ground.explicit_title_ink(input, glyph_band, area, canvas) {
        return ink;
    }
    (!ground.yields())
        .then(|| over_glyph_ink(input, glyph_band, area, canvas))
        .flatten()
        .unwrap_or_else(|| overlay_text_ink(input, glyph_band, ground, area, canvas))
}

/// Whether text uses the shown default Deck-Key glyph's Bottom band. A
/// running Timer keeps its native title band.
pub(super) fn glyph_band(input: &ComposeInput<'_>) -> bool {
    let timer = input.style.show_image
        && matches!(input.image, SlotImage::NativeFace(NativeFace::TimerKey(_)));
    let shown_default = matches!(input.image, SlotImage::Glyph(_))
        && input.style.default_icon
        && input.style.show_image;
    input.style.failure_band
        || ((timer || shown_default) && input.style.alignment == Alignment::Bottom)
}

pub(super) fn glyph_band_line<'a>(
    input: &ComposeInput<'_>,
    title: &'a str,
    readout: &'a str,
) -> Cow<'a, str> {
    if input.style.failure_band {
        Cow::Borrowed(readout)
    } else if !input.style.readout_classified && !title.is_empty() && !readout.is_empty() {
        Cow::Owned(format!("{title} · {readout}"))
    } else if input.style.readout_live && !readout.is_empty() {
        Cow::Borrowed(readout)
    } else if !title.is_empty() {
        Cow::Borrowed(title)
    } else {
        Cow::Borrowed(readout)
    }
}

/// Theme ink for text drawn over a shown Deck Key glyph above its band (a
/// Top or Middle title), or for a band line over a raster (a chosen image on
/// a native key face, which has no band field),
/// resolved against the pixels under the text box: the 10th and
/// 90th percentile of relative luminance of the composed key under the box
/// grown by 2 px. `None` everywhere else, and for an authored colour, which
/// is kept exactly.
pub(super) fn over_glyph_ink(
    input: &ComposeInput<'_>,
    glyph_band: bool,
    area: InkBox,
    canvas: &Raster,
) -> Option<Color> {
    let over_image = match input.image {
        SlotImage::Glyph(_) => !glyph_band,
        SlotImage::Raster(_) => glyph_band,
        SlotImage::None | SlotImage::NativeFace(_) => false,
    };
    if !over_image || !input.style.show_image || input.style.text_color.is_some() {
        return None;
    }
    match input.image {
        SlotImage::Glyph(request) => Some(input.palette.face_text(
            input.palette.foreground_bright,
            glyph_field(request, input.palette, input.style.background_color),
        )),
        SlotImage::Raster(_) => {
            let endpoints = ground::canvas_endpoints(canvas, area, 2)?;
            Some(
                input
                    .palette
                    .face_text_for(input.palette.foreground_bright, &endpoints),
            )
        }
        SlotImage::None | SlotImage::NativeFace(_) => None,
    }
}

/// `ground` is the slot's solid ground: the authored background colour, or
/// the colour a face that follows the theme stands on.
pub(super) fn overlay_text_color(
    input: &ComposeInput<'_>,
    glyph_band: bool,
    ground: Color,
) -> Color {
    let default = input.palette.foreground_bright;
    // User and plugin colours are authored content. Preserve them exactly,
    // even when imagery covers the configured solid fill.
    if let Some(authored) = input.style.text_color {
        return authored;
    }
    if glyph_band && input.style.show_image {
        match input.image {
            SlotImage::Glyph(request) => input.palette.face_text(
                default,
                glyph_field(request, input.palette, input.style.background_color),
            ),
            SlotImage::NativeFace(NativeFace::TimerKey(_)) => {
                input.palette.face_text(default, ground)
            }
            SlotImage::None | SlotImage::Raster(_) | SlotImage::NativeFace(_) => default,
        }
    } else if !input.style.inherit_background
        && (!input.style.show_image || matches!(input.image, SlotImage::None))
    {
        input.palette.face_text(default, ground)
    } else {
        // Raster, native-face and inherited surfaces do not expose one solid
        // background against which a default can be contrast-corrected.
        default
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TextBounds {
    pub(super) x: u32,
    pub(super) y: u32,
    pub(super) width: u32,
    pub(super) height: u32,
}

#[derive(Debug)]
pub(crate) struct TextPlan {
    pub(super) lines: Vec<String>,
    pub(super) readout_line_start: usize,
    /// Character indices whose advances are kept while their ink is hidden.
    hidden: Vec<Vec<usize>>,
    /// Each line's measured width in whole pixels.
    pub(super) widths: Vec<u32>,
    pub(super) raster_size: f32,
    pub(super) line_height: u32,
    pub(super) height: u32,
    stroke: u32,
    pub(super) padding: u32,
    pub(super) fits: bool,
}

impl TextPlan {
    fn hide_readout_colons(&mut self, readout: &str, combined: bool) {
        if combined {
            for (line, hidden) in self.lines.iter().zip(&mut self.hidden) {
                let Some(byte_start) = line.rfind(readout) else {
                    continue;
                };
                let start = line[..byte_start].chars().count();
                let end = start.saturating_add(readout.chars().count());
                hidden.extend(line.chars().enumerate().filter_map(|(index, character)| {
                    (index >= start && index < end && character == ':').then_some(index)
                }));
            }
            return;
        }
        for (line, hidden) in self
            .lines
            .iter()
            .zip(&mut self.hidden)
            .skip(self.readout_line_start)
        {
            hidden.extend(
                line.chars()
                    .enumerate()
                    .filter_map(|(index, character)| (character == ':').then_some(index)),
            );
        }
    }
}

fn truncate(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}
