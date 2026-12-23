//! Clock captions, dates, side columns, and tile concatenation.

use std::borrow::Borrow;

use super::{
    CLOCK_CAPTION_LIMIT, CaptionStyle, ClockWeight, Color, MAX_DIMENSION, Raster, RenderError,
    Renderer, Rgba, ScrollRender, TextBounds, capped_title_size, clock_secondary_cap,
    clock_text_at_em, composite, ink_bounds, scrolling_line_offset, tracked_clock_text_at_em,
};

/// The World Clock key caption: the key's caption size, stepping down to
/// two thirds of it so a city name fits inside the ring whole, and only then
/// elided.
#[derive(Clone, Copy)]
pub(super) struct WorldCaptionSpace {
    pub(super) bounds: TextBounds,
    pub(super) ring_centre_y: f64,
    pub(super) inner_radius: f64,
}

pub(super) fn normalised_clock_caption(text: &str, style: CaptionStyle) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if style.preserve_case {
        collapsed
    } else {
        collapsed.to_uppercase()
    }
}

pub(super) fn world_key_caption(
    renderer: &Renderer,
    text: &str,
    (width, height): (u32, u32),
    color: Color,
    space: WorldCaptionSpace,
    style: CaptionStyle,
    scroll: &mut ScrollRender,
) -> Result<Option<Raster>, RenderError> {
    let available = |tile: &Raster| {
        let (_, ink_top, _, ink_bottom) = ink_bounds(tile).unwrap_or((0, 0, 0, 0));
        let tile_top = i64::from(space.bounds.y)
            + (i64::from(space.bounds.height) - i64::from(tile.height())).div_euclid(2);
        let top = tile_top as f64 + f64::from(ink_top) + 0.5;
        let bottom = tile_top as f64 + f64::from(ink_bottom) + 0.5;
        let farthest = (top - space.ring_centre_y)
            .abs()
            .max((bottom - space.ring_centre_y).abs());
        ((space.inner_radius * space.inner_radius - farthest * farthest)
            .max(0.0)
            .sqrt()
            * 2.0)
            .floor() as u32
    };
    fitted_scrolling_clock_caption(
        renderer,
        text,
        clock_secondary_cap(width, height),
        color,
        style,
        scroll,
        available,
    )
}

/// A World Clock key caption keeps its normal em when it fits, steps down to
/// a two-thirds floor, and registers a marquee only when it still overflows.
/// The key supplies the ring chord available to each rendered tile.
pub(super) fn fitted_scrolling_clock_caption(
    renderer: &Renderer,
    text: &str,
    start: u32,
    color: Color,
    style: CaptionStyle,
    scroll: &mut ScrollRender,
    maximum_width: impl Fn(&Raster) -> u32,
) -> Result<Option<Raster>, RenderError> {
    let floor = start.saturating_mul(2).div_ceil(3).max(2);
    for em in (floor..=start).rev() {
        let tile = clock_caption_at_em(renderer, text, em, color, u32::MAX, style)?;
        if let Some(tile) = tile.filter(|tile| tile.width() <= maximum_width(tile)) {
            return Ok(Some(tile));
        }
    }
    let full = clock_caption_at_em(renderer, text, floor, color, u32::MAX, style)?;
    let maximum_width = full.as_ref().map_or(0, &maximum_width);
    scrolling_clock_caption_at_em(
        renderer,
        text,
        floor,
        color,
        maximum_width,
        style,
        true,
        scroll,
    )
}

/// A World Clock strip caption keeps the 14 px design floor. It tries the
/// normal tracking at 16, 15 and 14 px, then removes tracking in whole-pixel
/// steps at 14 px before registering a normal-tracking marquee.
pub(super) fn fitted_scrolling_world_dial_caption(
    renderer: &Renderer,
    text: &str,
    start: u32,
    color: Color,
    style: CaptionStyle,
    scroll: &mut ScrollRender,
    maximum_width: impl Fn(&Raster) -> u32,
) -> Result<Option<Raster>, RenderError> {
    const FLOOR: u32 = 14;
    let floor = start.min(FLOOR);
    for em in (floor..=start).rev() {
        let tile = clock_caption_at_em(renderer, text, em, color, u32::MAX, style)?;
        if let Some(tile) = tile.filter(|tile| tile.width() <= maximum_width(tile)) {
            return Ok(Some(tile));
        }
    }
    let normal_tracking = (style.tracking * f64::from(floor)).round().max(0.0) as u32;
    for pixels in (0..normal_tracking).rev() {
        let tightened = CaptionStyle {
            tracking: f64::from(pixels) / f64::from(floor),
            ..style
        };
        let tile = clock_caption_at_em(renderer, text, floor, color, u32::MAX, tightened)?;
        if let Some(tile) = tile.filter(|tile| tile.width() <= maximum_width(tile)) {
            return Ok(Some(tile));
        }
    }
    let full = clock_caption_at_em(renderer, text, floor, color, u32::MAX, style)?;
    let maximum_width = full.as_ref().map_or(0, &maximum_width);
    scrolling_clock_caption_at_em(
        renderer,
        text,
        floor,
        color,
        maximum_width,
        style,
        true,
        scroll,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "a marked clock caption keeps its typography, box and scroll phase explicit"
)]
pub(super) fn scrolling_clock_caption_at_em(
    renderer: &Renderer,
    text: &str,
    em: u32,
    color: Color,
    maximum_width: u32,
    style: CaptionStyle,
    marked: bool,
    scroll: &mut ScrollRender,
) -> Result<Option<Raster>, RenderError> {
    if !marked {
        return clock_caption_at_em(renderer, text, em, color, maximum_width, style);
    }
    if !style.marquee {
        return clock_caption_at_em(renderer, text, em, color, u32::MAX, style);
    }
    let color = style.color.unwrap_or(color);
    let normalised = normalised_clock_caption(text, style);
    if normalised.is_empty() || em < 2 || maximum_width == 0 {
        return Ok(None);
    }
    let raster_budget = ((f64::from(MAX_DIMENSION.saturating_sub(4)) / (f64::from(em) * 0.15))
        .ceil() as usize)
        .clamp(1, CLOCK_CAPTION_LIMIT);
    let bounded = normalised.chars().take(raster_budget).collect::<String>();
    let full = tracked_clock_text_at_em(renderer, &bounded, em, color, style)?;
    let Some(offset) = scrolling_line_offset(full.width(), maximum_width, scroll.elapsed) else {
        return Ok(Some(full));
    };
    scroll.record_line(
        &normalised,
        em.min(u32::from(u16::MAX)) as u16,
        style.weight.face_weight(),
        maximum_width,
        full.height(),
    );
    if !scroll.enabled {
        return clock_caption_at_em(renderer, text, em, color, maximum_width, style);
    }
    let mut viewport = Raster::filled(
        maximum_width,
        full.height(),
        Rgba::new(color.red, color.green, color.blue, 0),
    )?;
    composite(&mut viewport, &full, -i64::from(offset), 0)?;
    Ok(Some(viewport))
}

pub(super) fn clock_caption_at_em(
    renderer: &Renderer,
    text: &str,
    em: u32,
    color: Color,
    maximum_width: u32,
    style: CaptionStyle,
) -> Result<Option<Raster>, RenderError> {
    let em = u32::from(capped_title_size(
        em.min(u32::from(u16::MAX)) as u16,
        style.size_cap,
    ));
    let color = style.color.unwrap_or(color);
    let normalised = normalised_clock_caption(text, style);
    if normalised.is_empty() || em < 2 || maximum_width == 0 {
        return Ok(None);
    }
    let raster_budget = ((f64::from(maximum_width) / (f64::from(em) * 0.15)).ceil() as usize)
        .clamp(1, CLOCK_CAPTION_LIMIT);
    let all_characters = normalised.chars().collect::<Vec<_>>();
    let forced_truncation = all_characters.len() > raster_budget;
    let characters = all_characters
        .into_iter()
        .take(raster_budget)
        .collect::<Vec<_>>();
    let bounded = characters.iter().collect::<String>();
    if !forced_truncation {
        let tile = tracked_clock_text_at_em(renderer, &bounded, em, color, style)?;
        if tile.width() <= maximum_width {
            return Ok(Some(tile));
        }
    }
    let mut low = 1_usize;
    let mut high = characters.len().saturating_sub(1);
    let mut best = None;
    while low <= high {
        let middle = low + (high - low) / 2;
        let candidate_characters = characters.get(..middle).ok_or(RenderError::ImageTooLarge)?;
        let mut candidate = candidate_characters.iter().collect::<String>();
        candidate.truncate(candidate.trim_end().len());
        candidate.push('…');
        let tile = tracked_clock_text_at_em(renderer, &candidate, em, color, style)?;
        if tile.width() <= maximum_width {
            best = Some(tile);
            low = middle.saturating_add(1);
        } else {
            high = middle.saturating_sub(1);
        }
    }
    Ok(best)
}

pub(super) fn clock_date_text_at_em(
    renderer: &Renderer,
    text: &str,
    em: u32,
    color: Color,
    maximum_width: u32,
) -> Result<Option<Raster>, RenderError> {
    if text.is_empty() || maximum_width == 0 {
        return Ok(None);
    }
    let render = |value: &str| clock_text_at_em(renderer, value, em, color, ClockWeight::SemiBold);
    let full = render(text)?;
    if full.width() <= maximum_width {
        return Ok(Some(full));
    }
    let without_weekday = text
        .char_indices()
        .nth(3)
        .filter(|(_, character)| character.is_whitespace())
        .map(|(index, _)| text[index..].trim_start());
    without_weekday
        .map(render)
        .transpose()
        .map(|tile| tile.filter(|tile| tile.width() <= maximum_width))
}

pub(super) fn side_column(
    top: Option<&Raster>,
    bottom: Option<&Raster>,
    height: u32,
) -> Result<Option<Raster>, RenderError> {
    if top.is_none() && bottom.is_none() {
        return Ok(None);
    }
    let width = top
        .map_or(0, Raster::width)
        .max(bottom.map_or(0, Raster::width))
        .max(1);
    let items_height = top
        .map_or(0, Raster::height)
        .saturating_add(bottom.map_or(0, Raster::height))
        .saturating_add(u32::from(top.is_some() && bottom.is_some()).saturating_mul(2));
    let mut column = Raster::filled(
        width,
        height.max(items_height).max(1),
        Rgba::new(0, 0, 0, 0),
    )?;
    if let Some(top) = top {
        composite(&mut column, top, 0, 0)?;
    }
    if let Some(bottom) = bottom {
        let y = if top.is_some() {
            column.height().saturating_sub(bottom.height())
        } else {
            0
        };
        composite(&mut column, bottom, 0, i64::from(y))?;
    }
    Ok(Some(column))
}

pub(super) fn hcat_tiles(
    tiles: &[impl Borrow<Raster>],
    gap: u32,
    centre: bool,
) -> Result<Raster, RenderError> {
    let width = tiles
        .iter()
        .map(|tile| tile.borrow().width())
        .fold(0_u32, u32::saturating_add)
        .saturating_add(gap.saturating_mul(tiles.len().saturating_sub(1) as u32))
        .max(1);
    let height = tiles
        .iter()
        .map(|tile| tile.borrow().height())
        .max()
        .unwrap_or(1)
        .max(1);
    let mut row = Raster::filled(width, height, Rgba::new(0, 0, 0, 0))?;
    let mut x = 0_u32;
    for tile in tiles {
        let tile = tile.borrow();
        let y = if centre {
            height.saturating_sub(tile.height()) / 2
        } else {
            0
        };
        composite(&mut row, tile, i64::from(x), i64::from(y))?;
        x = x.saturating_add(tile.width()).saturating_add(gap);
    }
    Ok(row)
}

pub(super) fn vcat_tiles(tiles: &[Raster], gap: u32, left: bool) -> Result<Raster, RenderError> {
    let gaps = vec![gap; tiles.len().saturating_sub(1)];
    vcat_tiles_with_gaps(tiles, &gaps, left)
}

pub(super) fn vcat_tiles_with_gaps(
    tiles: &[Raster],
    gaps: &[u32],
    left: bool,
) -> Result<Raster, RenderError> {
    let width = tiles.iter().map(Raster::width).max().unwrap_or(1).max(1);
    let height = tiles
        .iter()
        .map(Raster::height)
        .fold(0_u32, u32::saturating_add)
        .saturating_add(gaps.iter().copied().fold(0_u32, u32::saturating_add))
        .max(1);
    let mut column = Raster::filled(width, height, Rgba::new(0, 0, 0, 0))?;
    let mut y = 0_u32;
    for (index, tile) in tiles.iter().enumerate() {
        let x = if left {
            0
        } else {
            width.saturating_sub(tile.width()) / 2
        };
        composite(&mut column, tile, i64::from(x), i64::from(y))?;
        y = y
            .saturating_add(tile.height())
            .saturating_add(gaps.get(index).copied().unwrap_or(0));
    }
    Ok(column)
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(super) use fixture_tests::{clock_caption, tracked_clock_text};
