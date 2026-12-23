//! Safe-area clipping and placement of text tiles.

use myxstream_artwork::{Raster, Rgba};
use myxstream_core::skin::Color;

use super::{
    Anchor, ClockWeight, DESIGN_HEIGHT, INSET_X, INSET_Y, TEXT_LIMIT, composite, fill_rect,
    render_clock_text_tile_in,
};
use crate::{FontFamily, RenderError, Renderer};

/// Paints the window ground over everything outside the safe area (the
/// insets): the downsample from the working raster spreads each
/// mark's edge by a pixel or two, and that halo must not reach the bezel
/// or the rounded corners either. The ground still fills the window.
pub(super) fn clip_to_safe_area(image: &mut Raster, background: Color) -> Result<(), RenderError> {
    let unit = f64::from(image.height()) / DESIGN_HEIGHT;
    let inset_x = (INSET_X * unit).round() as u32;
    let inset_y = (INSET_Y * unit).round() as u32;
    let (width, height) = (image.width(), image.height());
    let ground = Rgba::new(background.red, background.green, background.blue, 255);
    fill_rect(image, 0, 0, width, inset_y, ground)?;
    fill_rect(
        image,
        0,
        height.saturating_sub(inset_y),
        width,
        inset_y,
        ground,
    )?;
    fill_rect(image, 0, 0, inset_x, height, ground)?;
    fill_rect(
        image,
        width.saturating_sub(inset_x),
        0,
        inset_x,
        height,
        ground,
    )
}

/// Places a tile in a row of the window, vertically centred.
pub(super) fn place_row(
    image: &mut Raster,
    tile: &Raster,
    left: u32,
    width: u32,
    anchor: Anchor,
) -> Result<(), RenderError> {
    let x = match anchor {
        Anchor::Start => left,
        Anchor::Centre => left + width.saturating_sub(tile.width()) / 2,
    };
    let y = image.height().saturating_sub(tile.height()) / 2;
    composite(image, tile, i64::from(x), i64::from(y))
}

/// Places the right-hand block against the right inset: a full-height
/// block (with pips) from the top inset, a text stack centred.
pub(super) fn place_side(
    image: &mut Raster,
    side: &Raster,
    inset_x: u32,
    inset_y: u32,
) -> Result<(), RenderError> {
    let x = image
        .width()
        .saturating_sub(inset_x)
        .saturating_sub(side.width());
    let full = image.height().saturating_sub(inset_y * 2);
    let y = if side.height() >= full {
        inset_y
    } else {
        image.height().saturating_sub(side.height()) / 2
    };
    composite(image, side, i64::from(x), i64::from(y))
}

/// One line of text no wider than `maximum_width`: shrunk a little first,
/// then cut with an ellipsis. `None` for empty text.
pub(super) fn fitted_text(
    renderer: &Renderer,
    family: FontFamily,
    text: &str,
    cap: f64,
    colour: Color,
    weight: ClockWeight,
    maximum_width: u32,
) -> Result<Option<Raster>, RenderError> {
    let normalised = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalised.is_empty() || maximum_width == 0 || cap < 1.0 {
        return Ok(None);
    }
    // A bounded pre-cut keeps a hostile name from building a huge scratch
    // raster, as the key clock's caption does.
    let budget = ((f64::from(maximum_width) / (cap * 0.15)).ceil() as usize).clamp(1, TEXT_LIMIT);
    let characters = normalised.chars().take(budget).collect::<Vec<_>>();
    let tile = |value: &str, scale: f64| {
        render_clock_text_tile_in(
            renderer,
            family,
            false,
            value,
            cap * scale,
            colour,
            weight,
            false,
            0.0,
        )
    };
    if characters.len() == normalised.chars().count() {
        for scale in [1.0, 0.88] {
            let candidate = tile(&normalised, scale)?;
            if candidate.width() <= maximum_width {
                return Ok(Some(candidate));
            }
        }
    }
    let mut low = 1_usize;
    let mut high = characters.len().saturating_sub(1);
    let mut best = None;
    while low <= high {
        let middle = low + (high - low) / 2;
        let mut candidate = characters
            .get(..middle)
            .ok_or(RenderError::ImageTooLarge)?
            .iter()
            .collect::<String>();
        candidate.truncate(candidate.trim_end().len());
        candidate.push('…');
        let shrunk = tile(&candidate, 0.88)?;
        if shrunk.width() <= maximum_width {
            best = Some(shrunk);
            low = middle.saturating_add(1);
        } else {
            high = middle.saturating_sub(1);
        }
    }
    Ok(best)
}
