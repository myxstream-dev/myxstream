//! Provider-neutral incomplete-control warning overlay.

use myxstream_artwork::{KeyPalette, Raster, Rgba};
use myxstream_core::skin::Color;

use super::{
    Alignment, Renderer, SlotStyle, TextBounds, TextPlan,
    shapes::{fill_disc, fill_rect, stroke_polyline},
};
use crate::RenderError;
use crate::fonts::PreparedFonts;

impl Renderer {
    /// Draws the common incomplete-control mark at a fixed proportion of a
    /// slot's shorter side. It is public so provider-owned dial composition
    /// cards can receive the same final z-order overlay.
    ///
    /// # Errors
    ///
    /// Returns a render error when the mark cannot be rasterised into the
    /// supplied canvas.
    pub fn draw_needs_setup_mark(
        &self,
        canvas: &mut Raster,
        palette: &KeyPalette,
    ) -> Result<(), RenderError> {
        let (centre, radius) = mark_disc(canvas, palette.ink, palette.yellow)?;
        let stroke = (radius * 0.25).round().max(2.0) as u32;
        let stem_height = (radius * 0.9).round().max(3.0) as u32;
        let left = (centre.0 - f64::from(stroke) / 2.0).round().max(0.0) as u32;
        let top = (centre.1 - radius * 0.7).round().max(0.0) as u32;
        fill_rect(
            canvas,
            left,
            top,
            stroke,
            stem_height,
            color_rgba(palette.ink),
        )?;
        fill_disc(
            canvas,
            (centre.0, centre.1 + radius * 0.48),
            f64::from(stroke) * 0.58,
            color_rgba(palette.ink),
        )
    }

    /// Draws the green result check at the same position and size as
    /// the warning mark.
    ///
    /// # Errors
    ///
    /// Returns a render error if the mark cannot be drawn into the canvas.
    pub fn draw_result_check_mark(
        &self,
        canvas: &mut Raster,
        palette: &KeyPalette,
    ) -> Result<(), RenderError> {
        let ((x, y), radius) = mark_disc(canvas, palette.ink, palette.green)?;
        stroke_polyline(
            canvas,
            &[
                (x - radius * 0.46, y),
                (x - radius * 0.12, y + radius * 0.34),
                (x + radius * 0.48, y - radius * 0.36),
            ],
            (radius * 0.24).max(1.0),
            color_rgba(palette.ink),
        )
    }

    pub(super) fn clear_setup_title(
        canvas: &Raster,
        bounds: &mut TextBounds,
        style: SlotStyle,
        plan: &mut TextPlan,
        fonts: &PreparedFonts,
        text: (&str, &str),
    ) -> Result<(), RenderError> {
        if !style.needs_setup || style.alignment != Alignment::Top {
            return Ok(());
        }
        let side = canvas.width().min(canvas.height()).max(1);
        let radius = (f64::from(side) * 0.09).max(5.0);
        let inset = (f64::from(side) * 0.05).max(3.0);
        let gap = (f64::from(side) * 0.03).ceil().max(2.0);
        let mark_left = f64::from(canvas.width()) - inset - radius * 2.0;
        let (layer, left, _) = Self::text_layer(*bounds, style, plan, fonts)?;
        let right = left + i64::from(layer.width);
        let limit = (mark_left - gap).floor() as i64;
        if right <= limit {
            return Ok(());
        }
        let reduction = u32::try_from((right - limit).saturating_mul(2)).unwrap_or(u32::MAX);
        bounds.width = bounds.width.saturating_sub(reduction).max(1);
        *plan = Self::fit_text(text.0, text.1, *bounds, style, false, fonts)?;
        Ok(())
    }
}

fn mark_disc(
    canvas: &mut Raster,
    ink: Color,
    fill: Color,
) -> Result<((f64, f64), f64), RenderError> {
    let side = canvas.width().min(canvas.height()).max(1);
    let radius = (f64::from(side) * 0.09).max(5.0);
    let inset = (f64::from(side) * 0.05).max(3.0);
    let centre = (f64::from(canvas.width()) - inset - radius, inset + radius);
    let outline = (f64::from(side) * 0.015).round().max(1.0);
    fill_disc(canvas, centre, radius, color_rgba(ink))?;
    fill_disc(
        canvas,
        centre,
        (radius - outline).max(1.0),
        color_rgba(fill),
    )?;
    Ok((centre, radius))
}

fn color_rgba(color: Color) -> Rgba {
    Rgba::new(color.red, color.green, color.blue, 255)
}
