//! Clock text-stack and fitted tile layout.

use super::clock_digits::shared_clock_text_at_em;
use super::{
    CaptionStyle, ClockFace, ClockInk, ClockWeight, ColonState, Color, Digest, FaceHalo,
    FontFamily, GlyphCacheKey, Raster, RenderError, Renderer, Rgba, ScrollRender, Sha256,
    TextBounds, TimeParts, analogue_strip_time_height, clock_cap_ratio, clock_date_text_at_em,
    clock_key_date_em, clock_secondary_cap, clock_seconds_text_at_em, composite, dot_grid,
    dot_seconds_height, fill_rect, hcat_tiles, main_time_digits, mix, normalised_clock_caption,
    rgba, scrolling_clock_caption_at_em, secondary_time_em, segment_time_tile_with_dot_seconds,
    side_column, square_colon, vcat_tiles, vcat_tiles_with_gaps,
};

#[expect(
    clippy::too_many_arguments,
    reason = "the segment clock layout has independent style inputs"
)]
pub(super) fn draw_segment_clock(
    renderer: &Renderer,
    image: &mut Raster,
    design: &str,
    parts: &TimeParts,
    options: &ClockFace,
    bounds: TextBounds,
    time: Color,
    date: Color,
    caption: Color,
    face: Color,
    background: Color,
    time_halo: Option<Color>,
    date_halo: Option<Color>,
    caption_style: CaptionStyle,
    scroll: &mut ScrollRender,
) -> Result<Option<TextBounds>, RenderError> {
    draw_clock_text_layout(
        renderer,
        image,
        design,
        parts,
        options,
        bounds,
        ClockInk {
            time,
            date,
            caption,
            face,
            background,
            time_halo: time_halo.map(|colour| FaceHalo { colour, radius: 1 }),
            date_halo: date_halo.map(|colour| FaceHalo { colour, radius: 1 }),
        },
        caption_style,
        scroll,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "the clock text layout keeps its face options, box, ink and caption face together"
)]
pub(super) fn draw_clock_text_layout(
    renderer: &Renderer,
    image: &mut Raster,
    design: &str,
    parts: &TimeParts,
    options: &ClockFace,
    bounds: TextBounds,
    ink: ClockInk,
    caption_style: CaptionStyle,
    scroll: &mut ScrollRender,
) -> Result<Option<TextBounds>, RenderError> {
    let strip = image.width() > image.height().saturating_mul(3) / 2;
    let caption_em = clock_secondary_cap(image.width(), image.height());
    let date_em = if strip {
        14
    } else {
        clock_key_date_em(image.width(), image.height())
    };
    let beside = design == "stacked" && bounds.width > bounds.height.saturating_mul(3) / 2;
    let (tile, caption) = if beside {
        clock_text_beside(
            renderer,
            design,
            parts,
            &options.label,
            &parts.date,
            bounds.width,
            bounds.height,
            caption_em,
            date_em,
            ink,
            caption_style,
            strip,
            scroll,
        )?
    } else {
        clock_text_stack(
            renderer,
            design,
            parts,
            &options.label,
            &parts.date,
            bounds.width,
            bounds.height,
            caption_em,
            date_em,
            ink,
            caption_style,
            strip,
            scroll,
        )?
    };
    let centred_left =
        i64::from(bounds.x) + (i64::from(bounds.width) - i64::from(tile.width())).div_euclid(2);
    let right_fitted_left = i64::from(bounds.x) + i64::from(bounds.width) - i64::from(tile.width());
    let left = centred_left.min(right_fitted_left);
    let top =
        i64::from(bounds.y) + (i64::from(bounds.height) - i64::from(tile.height())).div_euclid(2);
    composite(image, &tile, left, top)?;
    // The caption's box on the face, for the authored colour's wall check.
    Ok(caption.map(|caption| TextBounds {
        x: u32::try_from(left + i64::from(caption.x)).unwrap_or(0),
        y: u32::try_from(top + i64::from(caption.y)).unwrap_or(0),
        width: caption.width,
        height: caption.height,
    }))
}

fn reserve_caption_box(
    caption: Option<Raster>,
    reserved_height: u32,
) -> Result<Option<Raster>, RenderError> {
    caption
        .map(|caption| {
            let height = reserved_height.max(caption.height());
            let mut reserved = Raster::filled(caption.width(), height, Rgba::new(0, 0, 0, 0))?;
            let top = i64::from(height.saturating_sub(caption.height()) / 2);
            composite(&mut reserved, &caption, 0, top)?;
            Ok(reserved)
        })
        .transpose()
}

#[expect(
    clippy::too_many_arguments,
    reason = "the clock text stack has explicit label, date, geometry and ink inputs"
)]
pub(super) fn clock_text_stack(
    renderer: &Renderer,
    design: &str,
    parts: &TimeParts,
    label: &str,
    date: &str,
    width: u32,
    height: u32,
    caption_em: u32,
    date_em: u32,
    ink: ClockInk,
    caption_style: CaptionStyle,
    strip: bool,
    scroll: &mut ScrollRender,
) -> Result<(Raster, Option<TextBounds>), RenderError> {
    let base_gap = (f64::from(date_em) * 0.28).round().max(2.0) as u32;
    let caption = scrolling_clock_caption_at_em(
        renderer,
        label,
        caption_em,
        ink.caption,
        width,
        caption_style,
        strip,
        scroll,
    )?;
    let date = clock_date_text_at_em(
        renderer,
        date,
        date_em,
        mix(ink.date, ink.background, 0.75),
        width,
    )?
    .map(|tile| Renderer::face_text_layer_with_halo(&tile, ink.date_halo))
    .transpose()?;
    let caption_reserved_height = if caption.is_some() {
        clock_caption_reserved_height(renderer, label, caption_em, caption_style)?
    } else {
        0
    };
    let caption = reserve_caption_box(caption, caption_reserved_height)?;
    let date_reserved = date
        .as_ref()
        .map_or(0, |tile| tile.height().saturating_add(base_gap));
    let maximum_with_gap = |gap| {
        height
            .saturating_sub(caption_reserved_height)
            .saturating_sub(u32::from(caption.is_some()).saturating_mul(gap))
            .saturating_sub(date_reserved)
            .max(1)
    };
    let mut caption_gap = base_gap;
    if strip
        && design != "dots"
        && let Some(caption) = caption.as_ref()
    {
        let dot_height = maximum_with_gap(base_gap);
        let dot_time =
            fit_clock_stack_time(renderer, "dots", parts, width, dot_height, ink, strip)?;
        let target = base_gap.saturating_add(vertical_tile_clearance(caption, &dot_time));
        let mut best = (base_gap, u32::MAX);
        for candidate in 0..=target {
            let time = fit_clock_stack_time(
                renderer,
                design,
                parts,
                width,
                maximum_with_gap(candidate),
                ink,
                strip,
            )?;
            let actual = candidate.saturating_add(vertical_tile_clearance(caption, &time));
            let distance = actual.abs_diff(target);
            if distance < best.1 {
                best = (candidate, distance);
            }
            if distance == 0 {
                break;
            }
        }
        caption_gap = best.0;
    }
    let time = fit_clock_stack_time(
        renderer,
        design,
        parts,
        width,
        maximum_with_gap(caption_gap),
        ink,
        strip,
    )?;
    let time = Renderer::face_text_layer_with_halo(&time, ink.time_halo)?;
    let caption_size = caption.as_ref().map(|tile| (tile.width(), tile.height()));
    let mut tiles = Vec::with_capacity(3);
    let mut gaps = Vec::with_capacity(2);
    if let Some(caption) = caption {
        tiles.push(caption);
        gaps.push(caption_gap);
    }
    tiles.push(time);
    if let Some(date) = date {
        gaps.push(base_gap);
        tiles.push(date);
    }
    let stack = vcat_tiles_with_gaps(&tiles, &gaps, false)?;
    // The caption heads the centred column.
    let caption = caption_size.map(|(width, height)| TextBounds {
        x: stack.width().saturating_sub(width) / 2,
        y: 0,
        width,
        height,
    });
    Ok((stack, caption))
}

pub(super) fn vertical_tile_clearance(upper: &Raster, lower: &Raster) -> u32 {
    let strong_ink = |raster: &Raster| {
        let mut bounds: Option<(u32, u32, u32, u32)> = None;
        for y in 0..raster.height() {
            for x in 0..raster.width() {
                if raster.pixel(x, y).is_some_and(|pixel| pixel.alpha >= 244) {
                    bounds = Some(bounds.map_or((x, y, x, y), |(left, top, right, bottom)| {
                        (left.min(x), top.min(y), right.max(x), bottom.max(y))
                    }));
                }
            }
        }
        bounds
    };
    let upper_bottom =
        strong_ink(upper).map_or(upper.height().saturating_sub(1), |bounds| bounds.3);
    let lower_top = strong_ink(lower).map_or(0, |bounds| bounds.1);
    upper
        .height()
        .saturating_sub(upper_bottom.saturating_add(1))
        .saturating_add(lower_top)
}

pub(super) fn fit_clock_stack_time(
    renderer: &Renderer,
    design: &str,
    parts: &TimeParts,
    width: u32,
    maximum_height: u32,
    ink: ClockInk,
    strip: bool,
) -> Result<Raster, RenderError> {
    if design == "analogue-strip" {
        let height = analogue_strip_time_height(parts.seconds.is_some());
        let tile = time_tile(renderer, design, parts, height, ink, true, true)?;
        if tile.width() <= width && tile.height() <= maximum_height {
            Ok(tile)
        } else {
            fit_time_tile(
                renderer,
                design,
                parts,
                width,
                maximum_height,
                height,
                ink,
                true,
                true,
            )
        }
    } else {
        fit_time_tile(
            renderer,
            design,
            parts,
            width,
            maximum_height,
            maximum_height,
            ink,
            true,
            strip,
        )
    }
}

pub(super) fn clock_caption_reserved_height(
    renderer: &Renderer,
    label: &str,
    caption_em: u32,
    style: CaptionStyle,
) -> Result<u32, RenderError> {
    let normalised = normalised_clock_caption(label, style);
    let mut digest = Sha256::new();
    digest.update(b"myxstream-clock-caption-reserve-v1\0");
    digest.update(caption_em.to_le_bytes());
    digest.update([match style.family {
        FontFamily::Sans => 0,
        FontFamily::Serif => 1,
        FontFamily::Mono => 2,
    }]);
    digest.update([u8::from(style.italic)]);
    digest.update(style.tracking.to_bits().to_le_bytes());
    digest.update(style.halo.map_or(0, |halo| halo.radius).to_le_bytes());
    digest.update(normalised.len().to_le_bytes());
    digest.update(normalised.as_bytes());
    let key = GlyphCacheKey(digest.finalize().into());
    if let Some(height) = renderer.clock_measurement(key)? {
        return Ok(height);
    }
    #[cfg(test)]
    {
        let mut probes = renderer
            .caption_reserve_probes
            .lock()
            .map_err(|_| RenderError::Cache)?;
        *probes = probes.saturating_add(1);
    }
    let cap_height = (f64::from(caption_em) * clock_cap_ratio(renderer)?)
        .round()
        .max(1.0) as u32;
    let halo_extent = style.halo.map_or(0, |halo| halo.radius.saturating_mul(2));
    // Reserve the typography's cap box and only the halo this caption draws,
    // not the particular string's ink crop.
    let height = cap_height.saturating_add(halo_extent);
    renderer.store_clock_measurement(key, height)?;
    Ok(height)
}

#[expect(
    clippy::too_many_arguments,
    reason = "the beside clock layout has explicit label, date, geometry and ink inputs"
)]
pub(super) fn clock_text_beside(
    renderer: &Renderer,
    design: &str,
    parts: &TimeParts,
    label: &str,
    date: &str,
    width: u32,
    height: u32,
    caption_em: u32,
    date_em: u32,
    ink: ClockInk,
    caption_style: CaptionStyle,
    strip: bool,
    scroll: &mut ScrollRender,
) -> Result<(Raster, Option<TextBounds>), RenderError> {
    let gap = (f64::from(date_em) * 1.2).round().max(1.0) as u32;
    // Preserve the established time fit, then give the side column every
    // pixel it leaves behind rather than eliding at the old two-fifths cap.
    let reserved_side = width * 2 / 5;
    let time = fit_time_tile(
        renderer,
        design,
        parts,
        width
            .saturating_sub(reserved_side.saturating_add(gap))
            .max(1),
        height,
        height,
        ink,
        true,
        strip,
    )?;
    let time = Renderer::face_text_layer_with_halo(&time, ink.time_halo)?;
    let side_width = width.saturating_sub(time.width().saturating_add(gap));
    let caption = scrolling_clock_caption_at_em(
        renderer,
        label,
        caption_em,
        ink.caption,
        side_width,
        caption_style,
        strip,
        scroll,
    )?;
    let date = clock_date_text_at_em(
        renderer,
        date,
        date_em,
        mix(ink.date, ink.background, 0.75),
        side_width,
    )?
    .map(|tile| Renderer::face_text_layer_with_halo(&tile, ink.date_halo))
    .transpose()?;
    let caption_size = caption.as_ref().map(|tile| (tile.width(), tile.height()));
    let side = match (caption, date) {
        (None, None) => None,
        (caption, date) => {
            let mut tiles = Vec::with_capacity(2);
            if let Some(caption) = caption {
                tiles.push(caption);
            }
            if let Some(date) = date {
                tiles.push(date);
            }
            Some(vcat_tiles(
                &tiles,
                (f64::from(date_em) * 0.7).round().max(1.0) as u32,
                true,
            )?)
        }
    };
    let Some(side) = side else {
        return Ok((time, None));
    };
    // The caption heads the left-aligned side column, centred beside the time.
    let (side_x, side_height) = (time.width().saturating_add(gap), side.height());
    let row = hcat_tiles(&[time, side], gap, true)?;
    let caption = caption_size.map(|(width, height)| TextBounds {
        x: side_x,
        y: row.height().saturating_sub(side_height) / 2,
        width,
        height,
    });
    Ok((row, caption))
}

#[expect(
    clippy::too_many_arguments,
    reason = "fitting needs both box bounds, its first height, ink and the raster path"
)]
pub(super) fn fit_time_tile(
    renderer: &Renderer,
    design: &str,
    parts: &TimeParts,
    maximum_width: u32,
    maximum_height: u32,
    initial_height: u32,
    ink: ClockInk,
    device_paths: bool,
    strip_scale: bool,
) -> Result<Raster, RenderError> {
    if design == "dots" && parts.seconds.is_some() {
        return Ok(fit_dot_time_tile(
            renderer,
            parts,
            maximum_width,
            maximum_height,
            initial_height,
            ink,
            device_paths,
            strip_scale,
        )?
        .0
        .tile);
    }
    fit_time_tile_for_dot_seconds(
        renderer,
        design,
        parts,
        maximum_width,
        maximum_height,
        initial_height,
        ink,
        device_paths,
        strip_scale,
        DotSecondsConstruction::Automatic,
        1,
    )?
    .map(|fitted| fitted.tile)
    .ok_or(RenderError::ImageTooLarge)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DotSecondsConstruction {
    Automatic,
    Dots,
    Text,
}

pub(super) struct FittedTimeTile {
    pub(super) tile: Raster,
    pub(super) height: u32,
    /// False when the correction steps ran out before the tile fitted; the
    /// general fit still draws it, as before, but a seconds-construction
    /// comparison treats it as no fit.
    pub(super) fits: bool,
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the stable Dot Matrix fit is keyed by the complete rendered geometry and settings"
)]
pub(super) fn fit_dot_time_tile(
    renderer: &Renderer,
    parts: &TimeParts,
    maximum_width: u32,
    maximum_height: u32,
    initial_height: u32,
    ink: ClockInk,
    device_paths: bool,
    strip_scale: bool,
) -> Result<(FittedTimeTile, DotSecondsConstruction), RenderError> {
    let key = dot_time_fit_cache_key(
        parts,
        maximum_width,
        maximum_height,
        initial_height,
        device_paths,
        strip_scale,
    );
    if let Some(packed) = renderer.clock_measurement(key)? {
        let dot_seconds = if packed & 1 == 0 {
            DotSecondsConstruction::Dots
        } else {
            DotSecondsConstruction::Text
        };
        let height = (packed / 2).max(1);
        return Ok((
            FittedTimeTile {
                tile: time_tile_with_dot_seconds(
                    renderer,
                    "dots",
                    parts,
                    height,
                    ink,
                    device_paths,
                    strip_scale,
                    dot_seconds,
                )?,
                height,
                // The stored and chosen heights both come from fitting references.
                fits: true,
            },
            dot_seconds,
        ));
    }
    #[cfg(test)]
    {
        let mut probes = renderer
            .dot_fit_probes
            .lock()
            .map_err(|_| RenderError::Cache)?;
        *probes = probes.saturating_add(1);
    }

    let meridiems: &[Option<&str>] = if parts.meridiem.is_some() {
        &[Some("AM"), Some("PM")]
    } else {
        &[None]
    };
    let fit_construction = |construction, minimum_height| {
        let mut stable_height = None;
        for meridiem in meridiems {
            let reference = TimeParts {
                hours: String::from("00"),
                minutes: String::from("00"),
                seconds: Some(String::from("00")),
                meridiem: *meridiem,
                colon: parts.colon,
                date: String::new(),
                secondary_em_floor: parts.secondary_em_floor,
            };
            let Some(fitted) = fit_time_tile_for_dot_seconds(
                renderer,
                "dots",
                &reference,
                maximum_width,
                maximum_height,
                initial_height,
                ink,
                device_paths,
                strip_scale,
                construction,
                minimum_height,
            )?
            .filter(|fitted| fitted.fits) else {
                return Ok::<Option<u32>, RenderError>(None);
            };
            stable_height =
                Some(stable_height.map_or(fitted.height, |height: u32| height.min(fitted.height)));
        }
        Ok(stable_height)
    };
    let minimum_dot_height = (1..=initial_height.max(1))
        .find(|height| dot_seconds_height(*height, device_paths) >= 18)
        .unwrap_or(initial_height.saturating_add(1));
    let dots = fit_construction(DotSecondsConstruction::Dots, minimum_dot_height)?;
    let text = fit_construction(DotSecondsConstruction::Text, 1)?;
    let automatic = fit_construction(DotSecondsConstruction::Automatic, 1)?;
    let (mut height, mut dot_seconds) = match (dots, text) {
        (Some(dots), Some(text)) if dot_grid(text).height > dot_grid(dots).height => {
            (text, DotSecondsConstruction::Text)
        }
        (Some(dots), _) => (dots, DotSecondsConstruction::Dots),
        (None, Some(text)) => (text, DotSecondsConstruction::Text),
        (None, None) => return Err(RenderError::ImageTooLarge),
    };
    if let Some(automatic) = automatic {
        let automatic_construction = if dot_seconds_height(automatic, device_paths) >= 18 {
            DotSecondsConstruction::Dots
        } else {
            DotSecondsConstruction::Text
        };
        if automatic_construction == dot_seconds
            && dot_grid(automatic).height == dot_grid(height).height
        {
            height = automatic;
            dot_seconds = automatic_construction;
        }
    }
    let packed = height
        .saturating_mul(2)
        .saturating_add(u32::from(dot_seconds == DotSecondsConstruction::Text));
    renderer.store_clock_measurement(key, packed)?;
    Ok((
        FittedTimeTile {
            tile: time_tile_with_dot_seconds(
                renderer,
                "dots",
                parts,
                height,
                ink,
                device_paths,
                strip_scale,
                dot_seconds,
            )?,
            height,
            // The stored and chosen heights both come from fitting references.
            fits: true,
        },
        dot_seconds,
    ))
}

pub(super) fn dot_time_fit_cache_key(
    parts: &TimeParts,
    maximum_width: u32,
    maximum_height: u32,
    initial_height: u32,
    device_paths: bool,
    strip_scale: bool,
) -> GlyphCacheKey {
    let mut digest = Sha256::new();
    digest.update(b"myxstream-dot-time-fit-v1\0");
    digest.update(maximum_width.to_le_bytes());
    digest.update(maximum_height.to_le_bytes());
    digest.update(initial_height.to_le_bytes());
    digest.update(parts.secondary_em_floor.to_le_bytes());
    digest.update([
        parts.colon as u8,
        u8::from(parts.meridiem.is_some()),
        u8::from(device_paths),
        u8::from(strip_scale),
    ]);
    GlyphCacheKey(digest.finalize().into())
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the fitter keeps its geometry, ink, raster path and seconds construction explicit"
)]
pub(super) fn fit_time_tile_for_dot_seconds(
    renderer: &Renderer,
    design: &str,
    parts: &TimeParts,
    maximum_width: u32,
    maximum_height: u32,
    initial_height: u32,
    ink: ClockInk,
    device_paths: bool,
    strip_scale: bool,
    dot_seconds: DotSecondsConstruction,
    minimum_height: u32,
) -> Result<Option<FittedTimeTile>, RenderError> {
    // One bounded probe predicts the proportional height, followed by at
    // most six rounding corrections. This fits the clock to its region
    // without a binary-search ladder of supersampled text.
    let minimum_height = minimum_height.max(1);
    let mut height = initial_height.max(1);
    // A construction whose smallest size is above the starting size cannot
    // be drawn here at all, even when a smaller tile would fit.
    if minimum_height > height {
        return Ok(None);
    }
    let probe_height = height.min(96);
    let probe = time_tile_with_dot_seconds(
        renderer,
        design,
        parts,
        probe_height,
        ink,
        device_paths,
        strip_scale,
        dot_seconds,
    )?;
    let width_scale = f64::from(maximum_width) / f64::from(probe.width().max(1));
    let height_scale = f64::from(maximum_height) / f64::from(probe.height().max(1));
    let scale = width_scale.min(height_scale) * f64::from(probe_height) / f64::from(height);
    let predicted_height = (f64::from(height) * scale).floor().max(1.0) as u32;
    if predicted_height < minimum_height {
        let candidate = time_tile_with_dot_seconds(
            renderer,
            design,
            parts,
            minimum_height,
            ink,
            device_paths,
            strip_scale,
            dot_seconds,
        )?;
        return Ok(
            (candidate.width() <= maximum_width && candidate.height() <= maximum_height).then_some(
                FittedTimeTile {
                    tile: candidate,
                    height: minimum_height,
                    fits: true,
                },
            ),
        );
    }
    // The compact Dot Matrix grid changes topology at these two sizes.
    // A proportional jump can skip both, so try the contiguous 14 px grid
    // and then the 13 px grid with one clear row between 2 px-wide cells.
    if design == "dots" && predicted_height < 14 && initial_height >= 13 {
        for candidate_height in [14, 13] {
            if candidate_height > initial_height {
                continue;
            }
            let candidate = time_tile_with_dot_seconds(
                renderer,
                design,
                parts,
                candidate_height,
                ink,
                device_paths,
                strip_scale,
                dot_seconds,
            )?;
            if candidate.width() <= maximum_width && candidate.height() <= maximum_height {
                return Ok(Some(FittedTimeTile {
                    tile: candidate,
                    height: candidate_height,
                    fits: true,
                }));
            }
        }
    }
    if scale < 1.0 {
        height = predicted_height;
    }
    let mut tile = if height == probe_height {
        probe
    } else {
        time_tile_with_dot_seconds(
            renderer,
            design,
            parts,
            height,
            ink,
            device_paths,
            strip_scale,
            dot_seconds,
        )?
    };
    for _ in 0..6 {
        let scale = (f64::from(maximum_width) / f64::from(tile.width().max(1)))
            .min(f64::from(maximum_height) / f64::from(tile.height().max(1)));
        if scale >= 1.0 || height == minimum_height {
            break;
        }
        let next_height = height
            .saturating_sub(1)
            .min(
                (f64::from(height) * scale)
                    .floor()
                    .max(f64::from(minimum_height)) as u32,
            )
            .max(minimum_height);
        if design == "dots" && height >= 14 && next_height < 14 && initial_height >= 13 {
            for candidate_height in [14, 13] {
                let candidate = time_tile_with_dot_seconds(
                    renderer,
                    design,
                    parts,
                    candidate_height,
                    ink,
                    device_paths,
                    strip_scale,
                    dot_seconds,
                )?;
                if candidate.width() <= maximum_width && candidate.height() <= maximum_height {
                    return Ok(Some(FittedTimeTile {
                        tile: candidate,
                        height: candidate_height,
                        fits: true,
                    }));
                }
            }
        }
        height = next_height;
        tile = time_tile_with_dot_seconds(
            renderer,
            design,
            parts,
            height,
            ink,
            device_paths,
            strip_scale,
            dot_seconds,
        )?;
    }
    let fits = tile.width() <= maximum_width && tile.height() <= maximum_height;
    Ok(Some(FittedTimeTile { tile, height, fits }))
}

pub(super) fn time_tile(
    renderer: &Renderer,
    design: &str,
    parts: &TimeParts,
    height: u32,
    ink: ClockInk,
    device_paths: bool,
    strip_scale: bool,
) -> Result<Raster, RenderError> {
    time_tile_with_dot_seconds(
        renderer,
        design,
        parts,
        height,
        ink,
        device_paths,
        strip_scale,
        DotSecondsConstruction::Automatic,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "the time tile keeps the Dot Matrix seconds construction beside its existing inputs"
)]
pub(super) fn time_tile_with_dot_seconds(
    renderer: &Renderer,
    design: &str,
    parts: &TimeParts,
    height: u32,
    ink: ClockInk,
    device_paths: bool,
    strip_scale: bool,
    dot_seconds: DotSecondsConstruction,
) -> Result<Raster, RenderError> {
    if matches!(design, "seg7-rounded" | "dots") {
        segment_time_tile_with_dot_seconds(
            renderer,
            design,
            parts,
            height,
            ink,
            device_paths,
            strip_scale,
            dot_seconds,
        )
    } else {
        digital_time_tile(
            renderer,
            design,
            parts,
            height,
            ink,
            device_paths,
            strip_scale,
        )
    }
}

pub(super) fn digital_time_tile(
    renderer: &Renderer,
    design: &str,
    parts: &TimeParts,
    height: u32,
    ink: ClockInk,
    device_paths: bool,
    strip_scale: bool,
) -> Result<Raster, RenderError> {
    let weight = match design {
        "thin" => ClockWeight::Thin,
        "heavy" | "stacked" | "analogue-strip" => ClockWeight::Bold,
        _ => ClockWeight::Regular,
    };
    let secondary_em =
        secondary_time_em(renderer, design, height, strip_scale)?.max(parts.secondary_em_floor);
    let seconds = parts
        .seconds
        .as_deref()
        .map(|seconds| clock_seconds_text_at_em(renderer, seconds, secondary_em, ink.time))
        .transpose()?;
    let meridiem = parts
        .meridiem
        .map(|meridiem| {
            shared_clock_text_at_em(
                renderer,
                meridiem,
                secondary_em,
                ink.time,
                ClockWeight::SemiBold,
            )
        })
        .transpose()?;
    let analogue_strip = strip_scale && design == "analogue-strip";
    let tabular_main = |text: &str| {
        main_time_digits(
            renderer,
            text,
            height,
            ink.time,
            weight,
            device_paths,
            analogue_strip,
        )
    };
    if design == "stacked" {
        let top = tabular_main(&parts.hours)?;
        let bottom = tabular_main(&parts.minutes)?;
        let bar_height = (f64::from(height) * 0.07).round().max(1.0) as u32;
        let mut bar = Raster::filled(
            top.width().max(bottom.width()),
            bar_height,
            Rgba::new(0, 0, 0, 0),
        )?;
        if parts.colon == ColonState::On {
            let (bar_width, bar_height) = (bar.width(), bar.height());
            fill_rect(&mut bar, 0, 0, bar_width, bar_height, rgba(ink.time))?;
        }
        let gap = (f64::from(height) * 0.14).round().max(1.0) as u32;
        let stack = if parts.colon == ColonState::None {
            vcat_tiles(&[top, bottom], gap.saturating_mul(2), false)?
        } else {
            vcat_tiles(&[top, bar, bottom], gap, false)?
        };
        let side = side_column(meridiem.as_deref(), seconds.as_ref(), stack.height())?;
        return if let Some(side) = side {
            hcat_tiles(
                &[stack, side],
                (f64::from(height) * 0.12).round().max(1.0) as u32,
                false,
            )
        } else {
            Ok(stack)
        };
    }
    let hours = tabular_main(&parts.hours)?;
    let minutes = tabular_main(&parts.minutes)?;
    let colon = square_colon(hours.height(), weight, ink.time, parts.colon)?;
    let main = hcat_tiles(
        &[hours, colon, minutes],
        (f64::from(height) * 0.10).round().max(1.0) as u32,
        false,
    )?;
    let side = side_column(seconds.as_ref(), meridiem.as_deref(), main.height())?;
    if let Some(side) = side {
        hcat_tiles(
            &[main, side],
            (f64::from(height) * 0.12).round().max(1.0) as u32,
            false,
        )
    } else {
        Ok(main)
    }
}
