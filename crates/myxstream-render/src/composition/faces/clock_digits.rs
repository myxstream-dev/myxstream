//! Clock digit, segment, dot-grid, and text-tile rendering.

use super::clock_layout::DotSecondsConstruction;
use super::{
    Alignment, Arc, CaptionStyle, ClockFace, ClockInk, ClockWeight, ColonState, Color,
    CoverageMask, Digest, FaceTime, FaceWeight, FontFamily, GlyphCacheKey, KeyPalette, OnceLock,
    Raster, RenderError, Renderer, Rgba, Sha256, TimeParts, crop_raster, draw_segment_colon,
    draw_segment_digit, fill_rect, hcat_tiles, ink_bounds, morph_mask, rgba, segment_ghost,
    segment_seconds_height, shear_mask_expanded, side_column, thin_device_tile, thin_eroded,
};

/// The em of the seconds and AM/PM beside the main time: 14 px on the
/// strip, otherwise about 46 % of the main em and never more than half.
pub(super) fn secondary_time_em(
    renderer: &Renderer,
    design: &str,
    height: u32,
    strip_scale: bool,
) -> Result<u32, RenderError> {
    if strip_scale {
        return Ok(14);
    }
    let main_em = if design == "analogue-strip" {
        height
    } else {
        (f64::from(height) / clock_cap_ratio(renderer)?)
            .round()
            .max(1.0) as u32
    };
    Ok((f64::from(main_em) * 0.46)
        .round()
        .max(1.0)
        .min(f64::from((main_em / 2).max(1))) as u32)
}

/// One run of main-time digits: Thin through the supersampled device path,
/// the analogue strip at an exact em, every other face fitted to its height.
pub(super) fn main_time_digits(
    renderer: &Renderer,
    text: &str,
    height: u32,
    color: Color,
    weight: ClockWeight,
    device_paths: bool,
    analogue_strip: bool,
) -> Result<Raster, RenderError> {
    if device_paths && matches!(weight, ClockWeight::Thin) {
        thin_device_tile(renderer, text, height, color)
    } else if analogue_strip {
        tabular_clock_text_at_em(renderer, text, height, color, weight)
    } else {
        tabular_clock_text_tile(renderer, text, f64::from(height), color, weight)
            .map(Arc::unwrap_or_clone)
    }
}

pub(super) fn square_colon(
    height: u32,
    weight: ClockWeight,
    color: Color,
    state: ColonState,
) -> Result<Raster, RenderError> {
    let fraction = match weight {
        ClockWeight::Regular => 0.12,
        ClockWeight::SemiBold => 0.14,
        ClockWeight::Bold | ClockWeight::Heavy => 0.16,
        ClockWeight::Thin => 0.08,
    };
    let side = (f64::from(height) * fraction).round().max(1.0) as u32;
    let mut tile = Raster::filled(side, height.max(1), Rgba::new(0, 0, 0, 0))?;
    if state == ColonState::On {
        for centre in [0.30, 0.76] {
            let top = (f64::from(height) * centre - f64::from(side) / 2.0)
                .round()
                .max(0.0) as u32;
            fill_rect(&mut tile, 0, top, side, side, rgba(color))?;
        }
    }
    Ok(tile)
}

#[expect(
    clippy::too_many_arguments,
    reason = "segment composition keeps its geometry, ink and Dot Matrix seconds construction explicit"
)]
pub(super) fn segment_time_tile_with_dot_seconds(
    renderer: &Renderer,
    design: &str,
    parts: &TimeParts,
    height: u32,
    ink: ClockInk,
    device_paths: bool,
    strip_scale: bool,
    dot_seconds: DotSecondsConstruction,
) -> Result<Raster, RenderError> {
    let compact_dots = design == "dots" && height < 18;
    let mut cells = if compact_dots {
        Vec::new()
    } else {
        vec![None; 2usize.saturating_sub(parts.hours.len())]
    };
    cells.extend(parts.hours.chars().map(Some));
    let split = cells.len();
    cells.extend(parts.minutes.chars().map(Some));
    let main = segment_digits_tile(
        renderer,
        design,
        &cells,
        height,
        parts.colon,
        split,
        ink,
        device_paths,
    )?;
    let seconds_height = if design == "dots" {
        dot_seconds_height(height, device_paths)
    } else if device_paths {
        segment_seconds_height(height)
    } else {
        (f64::from(height) * 0.42).round().max(7.0) as u32
    };
    let main_ink_height =
        ink_bounds(&main).map_or(main.height(), |(_, top, _, bottom)| bottom - top + 1);
    let finish = |seconds: Option<&Raster>| {
        let meridiem = parts
            .meridiem
            .map(|meridiem| {
                let main_em = (f64::from(height) / clock_cap_ratio(renderer)?)
                    .round()
                    .max(1.0) as u32;
                let em = if strip_scale {
                    14
                } else {
                    ((f64::from(main_em) * 0.46).round() as u32)
                        .min(main_em / 2)
                        .max(1)
                }
                .max(parts.secondary_em_floor);
                shared_clock_text_at_em(renderer, meridiem, em, ink.time, ClockWeight::SemiBold)
            })
            .transpose()?;
        let side = side_column(seconds, meridiem.as_deref(), main.height())?;
        if let Some(side) = side {
            hcat_tiles(
                &[main.as_ref(), &side],
                (f64::from(height) * 0.14).round().max(1.0) as u32,
                false,
            )
        } else {
            Ok(Arc::unwrap_or_clone(main))
        }
    };
    let Some(seconds) = parts.seconds.as_ref() else {
        return finish(None);
    };
    let procedural_floor = if design == "dots" { 18 } else { 14 };
    let procedural = match dot_seconds {
        DotSecondsConstruction::Dots if design == "dots" => true,
        DotSecondsConstruction::Text if design == "dots" => false,
        _ => seconds_height >= procedural_floor,
    };
    if procedural {
        let tile = segment_digits_tile(
            renderer,
            design,
            &seconds.chars().map(Some).collect::<Vec<_>>(),
            seconds_height,
            ColonState::None,
            2,
            ink,
            device_paths,
        )?;
        finish(Some(&tile))
    } else {
        let tile = segment_text_seconds_tile(
            renderer,
            seconds,
            secondary_time_em(renderer, design, height, strip_scale)?,
            parts.secondary_em_floor,
            strip_scale,
            main_ink_height,
            ink.time,
        )?;
        finish(Some(&tile))
    }
}

pub(super) fn dot_seconds_height(height: u32, device_paths: bool) -> u32 {
    if device_paths {
        (f64::from(height) * 0.5).round().max(1.0) as u32
    } else {
        (f64::from(height) * 0.42).round().max(7.0) as u32
    }
}

pub(super) fn segment_text_seconds_tile(
    renderer: &Renderer,
    seconds: &str,
    preferred_em: u32,
    minimum_em: u32,
    strip_scale: bool,
    main_ink_height: u32,
    color: Color,
) -> Result<Raster, RenderError> {
    if strip_scale {
        return clock_seconds_text_at_em(
            renderer,
            seconds,
            preferred_em.max(minimum_em).max(1),
            color,
        );
    }
    let minimum_height = main_ink_height.saturating_mul(45).div_ceil(100);
    let maximum_height = main_ink_height.saturating_mul(55) / 100;
    if minimum_em == 0 {
        let target = f64::from(main_ink_height) * 0.5;
        let mut quarter_ems = (4..=main_ink_height.saturating_mul(8))
            .map(|quarter| f64::from(quarter) / 4.0)
            .collect::<Vec<_>>();
        quarter_ems.sort_by(|left, right| {
            (left - target)
                .abs()
                .partial_cmp(&(right - target).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for em in quarter_ems {
            let tile = clock_seconds_text_tile(renderer, seconds, em, color)?;
            if (minimum_height..=maximum_height).contains(&tile.height()) {
                return Ok(tile);
            }
        }
    }
    let first_em = minimum_em.max(1);
    let last_em = main_ink_height
        .saturating_mul(2)
        .max(preferred_em)
        .max(first_em);
    let mut best = None;
    for em in first_em..=last_em {
        let tile = clock_seconds_text_at_em(renderer, seconds, em, color)?;
        if !(minimum_height..=maximum_height).contains(&tile.height()) {
            continue;
        }
        let score = (
            tile.height().saturating_mul(2).abs_diff(main_ink_height),
            em.abs_diff(preferred_em),
        );
        if best
            .as_ref()
            .is_none_or(|(best_score, _): &((u32, u32), Raster)| score < *best_score)
        {
            best = Some((score, tile));
        }
    }
    if let Some((_, tile)) = best {
        return Ok(tile);
    }
    // No whole size lands inside 45-55 %: take the hinted size nearest half
    // the time that stays at or below 55 %, never a resampled bitmap.
    let mut nearest: Option<(u32, Raster)> = None;
    for em in 1..=last_em {
        let tile = clock_seconds_text_at_em(renderer, seconds, em, color)?;
        if tile.height() > maximum_height.max(1) {
            continue;
        }
        let distance = tile.height().saturating_mul(2).abs_diff(main_ink_height);
        if nearest.as_ref().is_none_or(|(best, _)| distance < *best) {
            nearest = Some((distance, tile));
        }
    }
    match nearest {
        Some((_, tile)) => Ok(tile),
        None => clock_seconds_text_at_em(renderer, seconds, 1, color),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "a cached segment tile includes its cells, colon split, ink and raster path"
)]
fn segment_digits_tile(
    renderer: &Renderer,
    design: &str,
    cells: &[Option<char>],
    height: u32,
    colon: ColonState,
    split: usize,
    ink: ClockInk,
    device_paths: bool,
) -> Result<Arc<Raster>, RenderError> {
    let key = segment_tile_cache_key(design, cells, height, colon, split, ink, device_paths);
    {
        let mut cache = renderer.glyphs.lock().map_err(|_| RenderError::Cache)?;
        if let Some(tile) = cache.get(&key) {
            // clone: the caller shares the immutable tile after the cache lock is released.
            return Ok(Arc::clone(tile));
        }
    }
    let tile = render_segment_digits(
        design,
        cells,
        height.max(1),
        colon,
        split,
        ink,
        device_paths,
    )?;
    let tile = Arc::new(tile);
    let bytes = tile.as_rgba8().len();
    let mut cache = renderer.glyphs.lock().map_err(|_| RenderError::Cache)?;
    // clone: cache and caller share the immutable tile.
    cache.put(key, Arc::clone(&tile), bytes);
    Ok(tile)
}

pub(super) fn segment_tile_cache_key(
    design: &str,
    cells: &[Option<char>],
    height: u32,
    colon: ColonState,
    split: usize,
    ink: ClockInk,
    device_paths: bool,
) -> GlyphCacheKey {
    let mut digest = Sha256::new();
    digest.update(b"clock-segments-v2\0");
    digest.update(design.as_bytes());
    digest.update(height.to_le_bytes());
    digest.update([colon as u8]);
    digest.update(split.to_le_bytes());
    digest.update([u8::from(device_paths)]);
    for cell in cells {
        digest.update([cell.map_or(0, |value| value as u8)]);
    }
    for color in [ink.time, ink.date, ink.face, ink.background] {
        digest.update([color.red, color.green, color.blue]);
    }
    GlyphCacheKey(digest.finalize().into())
}

#[derive(Clone, Copy)]
pub(super) struct DotGrid {
    pub(super) pitch: u32,
    pub(super) cell_width: u32,
    pub(super) cell_height: u32,
    pub(super) width: u32,
    pub(super) height: u32,
}

pub(super) fn dot_grid(height: u32) -> DotGrid {
    let (pitch, cell_width, cell_height) = if height >= 18 {
        let pitch = (height / 7).max(2);
        let cell = pitch.saturating_sub(1).max(2).min(pitch);
        (pitch, cell, cell)
    } else if height >= 14 {
        // Compact main digits draw contiguous 2 px cells (14 px tall), so
        // the time keeps the weight of the text seconds beside it.
        (2, 2, 2)
    } else if height >= 9 {
        // The explicit 13 px fallback keeps two-pixel-wide cells on a 2 px
        // pitch and one-pixel-high rows. It is denser than a 1 px grid while
        // remaining exactly 13 px tall.
        (2, 2, 1)
    } else {
        (1, 1, 1)
    };
    DotGrid {
        pitch,
        cell_width,
        cell_height,
        width: pitch * 4 + cell_width,
        height: pitch * 6 + cell_height,
    }
}

pub(super) fn render_segment_digits(
    design: &str,
    cells: &[Option<char>],
    height: u32,
    colon: ColonState,
    split: usize,
    ink: ClockInk,
    device_paths: bool,
) -> Result<Raster, RenderError> {
    let h = f64::from(height.max(1));
    let dots = design == "dots";
    let dot_grid = dot_grid(height.max(1));
    let digit_width = if dots {
        f64::from(dot_grid.width)
    } else {
        h * 0.56
    };
    let gap = if dots && dot_grid.cell_width == dot_grid.pitch && height < 18 {
        // Contiguous compact cells: a 1 px gap between digits still parts
        // them and lets a 12-hour two-digit hour fit a 72 px key.
        1.0
    } else if dots {
        f64::from(dot_grid.pitch)
    } else {
        h * 0.13
    };
    let colon_width = if colon == ColonState::None {
        0.0
    } else if dots {
        f64::from(dot_grid.cell_width)
    } else {
        h * 0.15
    };
    let width = digit_width * cells.len() as f64
        + gap * cells.len().saturating_sub(1) as f64
        + if colon == ColonState::None {
            0.0
        } else {
            colon_width + gap
        };
    let mut tile = Raster::filled(
        width.ceil().max(1.0) as u32,
        height.max(1),
        Rgba::new(0, 0, 0, 0),
    )?;
    let ghost = segment_ghost(ink);
    let mut x = 0.0_f64;
    for (index, digit) in cells.iter().copied().enumerate() {
        if index == split && colon != ColonState::None {
            draw_segment_colon(
                &mut tile,
                design,
                x.round() as u32,
                0,
                colon_width.round().max(1.0) as u32,
                height.max(1),
                if colon == ColonState::On {
                    ink.time
                } else {
                    ghost
                },
            )?;
            x += colon_width + gap;
        }
        draw_segment_digit(
            &mut tile,
            design,
            x.round() as u32,
            0,
            digit_width.round().max(1.0) as u32,
            height.max(1),
            digit,
            ink.time,
            ghost,
            device_paths,
        )?;
        x += digit_width + gap;
    }
    Ok(tile)
}

pub(super) fn tabular_clock_text_tile(
    renderer: &Renderer,
    text: &str,
    cap_height: f64,
    color: Color,
    weight: ClockWeight,
) -> Result<Arc<Raster>, RenderError> {
    shared_clock_text_tile_in(
        renderer,
        FontFamily::Sans,
        false,
        text,
        cap_height,
        color,
        weight,
        true,
        0.0,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "one cached text tile is defined by its family, text, size, ink, weight and spacing"
)]
pub(super) fn render_clock_text_tile_in(
    renderer: &Renderer,
    family: FontFamily,
    italic: bool,
    text: &str,
    cap_height: f64,
    color: Color,
    weight: ClockWeight,
    tabular: bool,
    tracking: f64,
) -> Result<Raster, RenderError> {
    shared_clock_text_tile_in(
        renderer, family, italic, text, cap_height, color, weight, tabular, tracking,
    )
    .map(Arc::unwrap_or_clone)
}

#[expect(
    clippy::too_many_arguments,
    reason = "one cached text tile is defined by its family, text, size, ink, weight and spacing"
)]
fn shared_clock_text_tile_in(
    renderer: &Renderer,
    family: FontFamily,
    italic: bool,
    text: &str,
    cap_height: f64,
    color: Color,
    weight: ClockWeight,
    tabular: bool,
    tracking: f64,
) -> Result<Arc<Raster>, RenderError> {
    if text.is_empty() {
        return Ok(Arc::new(Raster::filled(1, 1, Rgba::new(0, 0, 0, 0))?));
    }
    let em = (cap_height.max(1.0) / clock_cap_ratio(renderer)?)
        .round()
        .max(1.0) as u32;
    render_clock_text_at_em_cached_in(
        renderer, family, italic, text, em, color, weight, tabular, tracking,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "one cached text tile is defined by its family, text, em, ink, weight and spacing"
)]
fn render_clock_text_at_em_cached_in(
    renderer: &Renderer,
    family: FontFamily,
    italic: bool,
    text: &str,
    em: u32,
    color: Color,
    weight: ClockWeight,
    tabular: bool,
    tracking: f64,
) -> Result<Arc<Raster>, RenderError> {
    if text.is_empty() {
        return Ok(Arc::new(Raster::filled(1, 1, Rgba::new(0, 0, 0, 0))?));
    }
    let key = clock_text_cache_key(family, italic, text, em, color, weight, tabular, tracking);
    {
        let mut cache = renderer.glyphs.lock().map_err(|_| RenderError::Cache)?;
        if let Some(tile) = cache.get(&key) {
            // clone: the caller shares the immutable tile after the cache lock is released.
            return Ok(Arc::clone(tile));
        }
    }
    let tile = render_clock_text_at_em_in(
        renderer, family, italic, text, em, color, weight, tabular, tracking,
    )?;
    let tile = Arc::new(tile);
    let bytes = tile.as_rgba8().len();
    let mut cache = renderer.glyphs.lock().map_err(|_| RenderError::Cache)?;
    // clone: cache and caller share the immutable tile.
    cache.put(key, Arc::clone(&tile), bytes);
    Ok(tile)
}

pub(super) fn clock_cap_ratio(renderer: &Renderer) -> Result<f64, RenderError> {
    static RATIO: OnceLock<f64> = OnceLock::new();
    if let Some(ratio) = RATIO.get() {
        return Ok(*ratio);
    }
    let fonts = renderer
        .fonts
        .prepare(FontFamily::Sans, FaceWeight::Regular, false, "H")?;
    let mut cap_top: Option<i32> = None;
    for character in ['H', '0'] {
        let glyph = fonts.select(character).face.hinted_char(character, 200)?;
        if glyph.height > 0 {
            cap_top = Some(cap_top.map_or(glyph.top, |top| top.min(glyph.top)));
        }
    }
    let ratio = cap_top.map_or(0.7, |top| f64::from(-top) / 200.0);
    let ratio = ratio.clamp(0.1, 1.0);
    let _ = RATIO.set(ratio);
    Ok(ratio)
}

#[expect(
    clippy::too_many_arguments,
    reason = "the cache key includes every independent font and layout input"
)]
pub(super) fn clock_text_cache_key(
    family: FontFamily,
    italic: bool,
    text: &str,
    em: u32,
    color: Color,
    weight: ClockWeight,
    tabular: bool,
    tracking: f64,
) -> GlyphCacheKey {
    let mut digest = Sha256::new();
    digest.update(b"clock-text-v1\0");
    digest.update([match family {
        FontFamily::Sans => 0,
        FontFamily::Serif => 1,
        FontFamily::Mono => 2,
    }]);
    digest.update([u8::from(italic)]);
    digest.update(text.as_bytes());
    digest.update(em.to_be_bytes());
    digest.update([color.red, color.green, color.blue]);
    digest.update([match weight {
        ClockWeight::Regular => 0,
        ClockWeight::SemiBold => 1,
        ClockWeight::Bold => 2,
        ClockWeight::Thin => 3,
        ClockWeight::Heavy => 4,
    }]);
    digest.update([u8::from(tabular)]);
    digest.update(tracking.to_bits().to_be_bytes());
    GlyphCacheKey(digest.finalize().into())
}

#[expect(
    clippy::too_many_arguments,
    reason = "the face cache key includes geometry, time, title layout and palette"
)]
pub(super) fn clock_face_cache_key(
    width: u32,
    height: u32,
    options: &ClockFace,
    now: FaceTime,
    title_position: Alignment,
    title_shows: bool,
    caption_style: CaptionStyle,
    palette: &KeyPalette,
) -> GlyphCacheKey {
    let mut digest = Sha256::new();
    digest.update(b"clock-face-v1\0");
    digest.update(width.to_be_bytes());
    digest.update(height.to_be_bytes());
    digest.update([match title_position {
        Alignment::Top => 0,
        Alignment::Middle => 1,
        Alignment::Bottom => 2,
    }]);
    digest.update([u8::from(title_shows)]);
    digest.update(format!("{options:?}\0{now:?}\0{caption_style:?}\0{palette:?}").as_bytes());
    GlyphCacheKey(digest.finalize().into())
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "single-baseline clock text is one bounded measure, crop and draw sequence"
)]
pub(super) fn render_clock_text_at_em_in(
    renderer: &Renderer,
    family: FontFamily,
    italic: bool,
    text: &str,
    em: u32,
    color: Color,
    weight: ClockWeight,
    tabular: bool,
    tracking: f64,
) -> Result<Raster, RenderError> {
    let prepared = format!("H0123456789{text}");
    let fonts = renderer
        .fonts
        .prepare(family, weight.face_weight(), italic, &prepared)?;
    let ppem = em.max(1);
    let em = ppem as f32;
    let stroke = if matches!(weight, ClockWeight::Heavy) {
        (em * 0.04).round().max(1.0) as u32
    } else {
        0
    };
    let padding = stroke.saturating_add(2);
    let metrics = fonts.select('H').face.line_metrics(ppem)?;
    let ascent = metrics.ascent.ceil().max(1.0) as u32;
    let descent = (-metrics.descent).ceil().max(0.0) as u32;
    let baseline = padding.saturating_add(ascent);
    let glyph = |character: char| fonts.select(character).face.hinted_char(character, ppem);
    let mut digit_advance = 0.0_f32;
    for digit in "0123456789".chars() {
        digit_advance = digit_advance.max(glyph(digit)?.advance);
    }
    let mut digit_left_overhang = 0_u32;
    let mut digit_right_overhang = 0_u32;
    if tabular {
        for digit in "0123456789".chars() {
            let digit = glyph(digit)?;
            let offset = (digit_advance - digit.advance) / 2.0;
            let left = offset + digit.left as f32;
            let right = left + digit.width as f32;
            digit_left_overhang = digit_left_overhang.max((-left).ceil().max(0.0) as u32);
            digit_right_overhang =
                digit_right_overhang.max((right - digit_advance).ceil().max(0.0) as u32);
        }
    }
    let track = (tracking as f32) * em;
    let glyphs = text.chars().map(glyph).collect::<Result<Vec<_>, _>>()?;
    let advances = text
        .chars()
        .zip(&glyphs)
        .map(|(character, glyph)| {
            if tabular && character.is_ascii_digit() {
                digit_advance
            } else {
                glyph.advance
            }
        })
        .collect::<Vec<_>>();
    let width = advances.iter().sum::<f32>() + track * advances.len().saturating_sub(1) as f32;
    let layer_width = (width.ceil() as u32)
        .saturating_add(padding.saturating_mul(2))
        .max(1);
    let layer_height = ascent
        .saturating_add(descent)
        .saturating_add(padding.saturating_mul(2))
        .max(1);
    let mask_len = usize::try_from(u64::from(layer_width) * u64::from(layer_height))
        .map_err(|_| RenderError::ImageTooLarge)?;
    let mut coverage = CoverageMask {
        alpha: vec![0_u8; mask_len],
        width: layer_width,
        height: layer_height,
    };
    // Each glyph sits on a whole pixel: the advances and tracking before it,
    // plus half its tabular slack, summed as fractions and rounded once.
    let mut cursor = 0.0_f64;
    for (glyph, advance) in glyphs.iter().zip(&advances) {
        let offset = cursor + f64::from((advance - glyph.advance) / 2.0);
        coverage.blit(
            glyph,
            i64::from(padding) + offset.round() as i64,
            i64::from(baseline),
        );
        cursor += f64::from(advance + track);
    }
    let mut mask = coverage.alpha;
    if stroke > 0 {
        mask = morph_mask(&mask, layer_width, layer_height, stroke, true)?;
    }
    let (mask, layer_width) = if fonts.faux_italic {
        shear_mask_expanded(&mask, layer_width, layer_height, 0.22)?
    } else {
        (mask, layer_width)
    };
    let mut bytes = Vec::with_capacity(mask.len().saturating_mul(4));
    for alpha in mask {
        bytes.extend_from_slice(&[color.red, color.green, color.blue, alpha]);
    }
    // `Thin` is the regular face eroded by about 2 % of its em. Device-pixel
    // faces request it at four times their size and reduce it
    // (`thin_device_tile`), so the erosion stays below one device pixel.
    let layer = thin_eroded(
        Raster::from_rgba8(layer_width, layer_height, bytes)?,
        weight,
        em,
    )?;
    let Some((ink_left, _ink_top, ink_right, ink_bottom)) = ink_bounds(&layer) else {
        return Ok(Raster::filled(1, 1, Rgba::new(0, 0, 0, 0))?);
    };
    // The crop origin is a property of the font size, not of this particular
    // clock value. Include every clock digit as well as the cap reference so
    // rounded overshoot is retained without making `10` and `11` acquire
    // different coordinate systems (and therefore different baselines).
    // Tracked captions keep the cap-height (`H`) crop; only tabular
    // clock-number rows need the digit-wide coordinate system.
    let crop_reference = if tabular { "H0123456789" } else { "H" };
    let common_top = crop_reference
        .chars()
        .filter_map(|character| glyph(character).ok().filter(|glyph| glyph.height > 0))
        .map(|glyph| (i64::from(baseline) + i64::from(glyph.top) - i64::from(stroke)).max(0) as u32)
        .min()
        .unwrap_or(0);
    let bottom = baseline
        .saturating_add(stroke)
        .max(ink_bottom.saturating_add(1))
        .min(layer.height());
    let (left, right) = if tabular {
        let advance_left = padding.saturating_sub(stroke);
        let advance_right = padding
            .saturating_add(width.ceil() as u32)
            .saturating_add(stroke);
        let left_overhang = text
            .chars()
            .next()
            .filter(char::is_ascii_digit)
            .map_or(0, |_| digit_left_overhang);
        let right_overhang = text
            .chars()
            .next_back()
            .filter(char::is_ascii_digit)
            .map_or(0, |_| digit_right_overhang);
        (
            advance_left.saturating_sub(left_overhang),
            advance_right
                .saturating_add(right_overhang)
                .min(layer.width()),
        )
    } else {
        (ink_left, ink_right.saturating_add(1))
    };
    crop_raster(&layer, left, common_top, right, bottom)
}

pub(super) fn tabular_clock_text_at_em(
    renderer: &Renderer,
    text: &str,
    em: u32,
    color: Color,
    weight: ClockWeight,
) -> Result<Raster, RenderError> {
    shared_tabular_clock_text_at_em(renderer, text, em, color, weight).map(Arc::unwrap_or_clone)
}

fn shared_tabular_clock_text_at_em(
    renderer: &Renderer,
    text: &str,
    em: u32,
    color: Color,
    weight: ClockWeight,
) -> Result<Arc<Raster>, RenderError> {
    render_clock_text_at_em_cached_in(
        renderer,
        FontFamily::Sans,
        false,
        text,
        em,
        color,
        weight,
        true,
        0.0,
    )
}

pub(super) fn clock_seconds_text_at_em(
    renderer: &Renderer,
    text: &str,
    em: u32,
    color: Color,
) -> Result<Raster, RenderError> {
    let digits = text
        .chars()
        .map(|digit| {
            shared_tabular_clock_text_at_em(
                renderer,
                &digit.to_string(),
                em,
                color,
                ClockWeight::SemiBold,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    hcat_tiles(&digits, 1, false)
}

pub(super) fn clock_seconds_text_tile(
    renderer: &Renderer,
    text: &str,
    cap_height: f64,
    color: Color,
) -> Result<Raster, RenderError> {
    let digits = text
        .chars()
        .map(|digit| {
            tabular_clock_text_tile(
                renderer,
                &digit.to_string(),
                cap_height,
                color,
                ClockWeight::SemiBold,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    hcat_tiles(&digits, 1, false)
}

pub(super) fn clock_text_at_em(
    renderer: &Renderer,
    text: &str,
    em: u32,
    color: Color,
    weight: ClockWeight,
) -> Result<Raster, RenderError> {
    shared_clock_text_at_em(renderer, text, em, color, weight).map(Arc::unwrap_or_clone)
}

pub(super) fn shared_clock_text_at_em(
    renderer: &Renderer,
    text: &str,
    em: u32,
    color: Color,
    weight: ClockWeight,
) -> Result<Arc<Raster>, RenderError> {
    render_clock_text_at_em_cached_in(
        renderer,
        FontFamily::Sans,
        false,
        text,
        em,
        color,
        weight,
        false,
        0.0,
    )
}

pub(super) fn tracked_clock_text_at_em(
    renderer: &Renderer,
    text: &str,
    em: u32,
    color: Color,
    style: CaptionStyle,
) -> Result<Raster, RenderError> {
    let tile = render_clock_text_at_em_cached_in(
        renderer,
        style.family,
        style.italic,
        text,
        em,
        color,
        style.weight,
        false,
        style.tracking,
    )?;
    Renderer::face_text_layer_with_halo(&tile, style.halo)
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(super) use fixture_tests::{render_clock_text_at_em, segment_time_tile};
