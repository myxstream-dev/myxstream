//! Glyph artwork, raster placement, compositing and coverage effects.

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use image::{ImageBuffer, Rgba as ImageRgba, imageops::FilterType};
use myxstream_artwork::{KeyPalette, Raster, Rgba, tint_current_color};
use myxstream_core::skin::{Color, ThemeMode};
use sha2::{Digest as _, Sha256};

use super::{
    GlyphCacheKey, GlyphMasks, GlyphRequest, GlyphRole, GlyphSource, GlyphStyle, Renderer,
};
use crate::RenderError;

impl Renderer {
    pub(super) fn glyph(
        &self,
        request: GlyphRequest<'_>,
        pixels: u32,
        palette: &KeyPalette,
        authored_field: Option<Color>,
        mask: Option<(Color, Color)>,
    ) -> Result<Arc<Raster>, RenderError> {
        let key = glyph_cache_key(request, pixels, palette, authored_field, mask);
        {
            let mut cache = self.glyphs.lock().map_err(|_| RenderError::Cache)?;
            if let Some(raster) = cache.get(&key) {
                // clone: caller uses the immutable glyph after unlocking.
                return Ok(Arc::clone(raster));
            }
        }
        let raster = Arc::new(match request.source {
            GlyphSource::LetterDisc => {
                self.render_missing_glyph(request, pixels, palette, authored_field, mask)?
            }
            GlyphSource::Svg(_) | GlyphSource::Masks(_) => render_glyph(
                request,
                pixels,
                palette,
                authored_field,
                mask,
                &self.key_glyph_fallbacks,
            )?,
        });
        let bytes = raster.as_rgba8().len();
        let mut cache = self.glyphs.lock().map_err(|_| RenderError::Cache)?;
        // clone: cache and caller share one immutable glyph raster.
        cache.put(key, Arc::clone(&raster), bytes);
        Ok(raster)
    }
}

fn glyph_cache_key(
    request: GlyphRequest<'_>,
    pixels: u32,
    palette: &KeyPalette,
    authored_field: Option<Color>,
    mask: Option<(Color, Color)>,
) -> GlyphCacheKey {
    let mut digest = Sha256::new();
    digest.update(request.id.as_bytes());
    digest.update([0]);
    match request.source {
        GlyphSource::Svg(svg) => digest.update(svg.as_bytes()),
        GlyphSource::Masks(masks) => {
            for mask in masks.key.iter().chain(masks.face) {
                digest.update(mask.size.to_be_bytes());
                digest.update(mask.bytes);
            }
        }
        GlyphSource::LetterDisc => digest.update(b"letter-disc"),
    }
    digest.update(pixels.to_be_bytes());
    digest.update([request.role as u8]);
    match request.style {
        GlyphStyle::Themed => digest.update([0]),
        GlyphStyle::Fixed { field, ink } => {
            digest.update([1, field.red, field.green, field.blue]);
            digest.update([ink.red, ink.green, ink.blue]);
        }
    }
    let field = glyph_field(request, palette, authored_field);
    digest.update([field.red, field.green, field.blue]);
    if let Some((ink, ground)) = mask {
        digest.update([
            ink.red,
            ink.green,
            ink.blue,
            ground.red,
            ground.green,
            ground.blue,
        ]);
    }
    for color in [
        palette.red,
        palette.green,
        palette.blue,
        palette.cyan,
        palette.magenta,
        palette.yellow,
        palette.orange,
        palette.background_deep,
        palette.surface,
        palette.foreground_bright,
        palette.key_surface,
        palette.ink,
    ] {
        digest.update([color.red, color.green, color.blue]);
    }
    digest.update([match palette.mode {
        ThemeMode::Light => 0,
        ThemeMode::Dark => 1,
    }]);
    GlyphCacheKey(digest.finalize().into())
}

pub(super) fn render_glyph(
    request: GlyphRequest<'_>,
    pixels: u32,
    palette: &KeyPalette,
    authored_field: Option<Color>,
    mask: Option<(Color, Color)>,
    fallbacks: &AtomicU64,
) -> Result<Raster, RenderError> {
    let source_size = match request.source {
        GlyphSource::Masks(masks) => masks
            .key
            .iter()
            .find(|mask| mask.size >= pixels)
            .or_else(|| masks.key.last())
            .map(|mask| mask.size)
            .ok_or(RenderError::Glyph)?,
        _ => pixels,
    };
    if matches!(request.source, GlyphSource::Masks(_)) && source_size != pixels {
        fallbacks.fetch_add(1, Ordering::Relaxed);
    }
    let field = glyph_field(request, palette, authored_field);
    let original_ink = match request.style {
        GlyphStyle::Fixed { ink, .. } => ink,
        GlyphStyle::Themed => palette.face_ink(field),
    };
    let (ink, field) = mask.unwrap_or((original_ink, field));
    let mut raster = Raster::filled(
        source_size,
        source_size,
        Rgba::new(
            field.red,
            field.green,
            field.blue,
            if mask.is_some() { 0 } else { 255 },
        ),
    )?;
    if mask.is_none() {
        draw_deck_key_band(&mut raster)?;
    }

    let alpha = match request.source {
        GlyphSource::Svg(svg) => svg_mask(svg, ink, source_size)?,
        GlyphSource::Masks(masks) => decode_mask(
            masks
                .key
                .iter()
                .find(|mask| mask.size == source_size)
                .ok_or(RenderError::Glyph)?
                .bytes,
            source_size,
        )?,
        // `Renderer` draws a letter disc itself, so this path has no mask for it.
        GlyphSource::LetterDisc => return Err(RenderError::Glyph),
    };
    overlay_mask(&mut raster, &lowered(&alpha, source_size), ink);
    if source_size == pixels {
        Ok(raster)
    } else {
        resize(&raster, pixels, pixels)
    }
}

pub(super) fn glyph_field(
    request: GlyphRequest<'_>,
    palette: &KeyPalette,
    authored_field: Option<Color>,
) -> Color {
    match request.style {
        GlyphStyle::Fixed { field, .. } => field,
        GlyphStyle::Themed => authored_field.unwrap_or_else(|| role_color(request.role, palette)),
    }
}

/// The top of the glyph box in a full-key alpha mask, in 144ths of its
/// size: the mask format, which
/// the committed masks and deckd's build-time rasterisation keep.
const MASK_GLYPH_TOP: u32 = 22;

/// The top of the glyph box on a composed key, in 144ths of its height
/// for Deck Key tiles, library previews and
/// the M3, K1 and Play Sound faces.
pub(crate) const GLYPH_BOX_TOP: u32 = 26;

/// A `size` full-key alpha mask with its glyph box moved from the mask
/// format's top to the composed key's (`size × 26/144` from
/// `size × 22/144`, each rounded down as the mask format is). The rows it
/// moves into the band lie below the glyph box, which never reaches them.
fn lowered(alpha: &[u8], size: u32) -> Vec<u8> {
    let rows = (size.saturating_mul(GLYPH_BOX_TOP) / 144)
        .saturating_sub(size.saturating_mul(MASK_GLYPH_TOP) / 144);
    let shift = usize::try_from(u64::from(rows) * u64::from(size)).unwrap_or(usize::MAX);
    let mut moved = vec![0; alpha.len()];
    if let (Some(target), Some(source)) = (
        moved.get_mut(shift.min(alpha.len())..),
        alpha.get(..alpha.len().saturating_sub(shift)),
    ) {
        target.copy_from_slice(source);
    }
    moved
}

/// Cut the glyph box (an `S/2` square at `(S/4, S×22/144)` in the
/// mask format) out of a bundled Deck Key mask and scale it to `size`, as an
/// RGBA mask: white ink whose alpha is the mask. Native faces draw it through
/// the same tint path as any resolved face glyph, at their own glyph box.
pub(crate) fn face_glyph_from_masks(
    masks: GlyphMasks<'_>,
    size: u32,
    fallbacks: &AtomicU64,
) -> Result<Raster, RenderError> {
    if let Some(mask) = masks.face.iter().find(|mask| mask.size == size) {
        let alpha = decode_mask(mask.bytes, size)?;
        let bytes = alpha
            .into_iter()
            .flat_map(|value| [255, 255, 255, value])
            .collect();
        return Raster::from_rgba8(size, size, bytes).map_err(Into::into);
    }
    let source = masks
        .key
        .iter()
        .find(|mask| mask.size / 2 >= size)
        .or_else(|| masks.key.last())
        .ok_or(RenderError::Glyph)?;
    let source_size = source.size;
    if source_size / 2 != size {
        fallbacks.fetch_add(1, Ordering::Relaxed);
    }
    let alpha = decode_mask(source.bytes, source_size)?;
    glyph_box_mask(&alpha, source_size, size)
}

/// The glyph box of a `source_size` full-key alpha mask, as a white RGBA
/// mask resized to `size`.
fn glyph_box_mask(alpha: &[u8], source_size: u32, size: u32) -> Result<Raster, RenderError> {
    let box_side = source_size / 2;
    let left = source_size / 4;
    let top = source_size.saturating_mul(MASK_GLYPH_TOP) / 144;
    let stride = usize::try_from(source_size).map_err(|_| RenderError::Glyph)?;
    let mut bytes = Vec::with_capacity(alpha.len());
    for y in top..top.saturating_add(box_side) {
        let row = usize::try_from(y).map_err(|_| RenderError::Glyph)?;
        for x in left..left.saturating_add(box_side) {
            let column = usize::try_from(x).map_err(|_| RenderError::Glyph)?;
            let value = alpha
                .get(row.saturating_mul(stride).saturating_add(column))
                .copied()
                .unwrap_or(0);
            bytes.extend_from_slice(&[255, 255, 255, value]);
        }
    }
    let glyph = Raster::from_rgba8(box_side, box_side, bytes)?;
    if box_side == size {
        Ok(glyph)
    } else {
        resize(&glyph, size, size)
    }
}

fn decode_mask(bytes: &[u8], source_size: u32) -> Result<Vec<u8>, RenderError> {
    let mask = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|_| RenderError::Glyph)?
        .into_luma8();
    if mask.width() != source_size || mask.height() != source_size {
        return Err(RenderError::Glyph);
    }
    Ok(mask.into_raw())
}

fn svg_mask(svg: &str, ink: Color, source_size: u32) -> Result<Vec<u8>, RenderError> {
    let tinted = tint_current_color(svg, ink);
    let options = resvg::usvg::Options {
        image_href_resolver: resvg::usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..resvg::usvg::Options::default()
    };
    let tree = resvg::usvg::Tree::from_str(&tinted, &options).map_err(|_| RenderError::Glyph)?;
    // The authored SVG is fitted into the mask format's glyph box, an S/2
    // square at (S/4, 22S/144), not the whole key.
    let glyph_box = source_size / 2;
    let glyph_left = source_size / 4;
    let glyph_top = source_size.saturating_mul(MASK_GLYPH_TOP) / 144;
    let mut pixmap = tiny_skia::Pixmap::new(glyph_box, glyph_box).ok_or(RenderError::Glyph)?;
    let tree_size = tree.size();
    let scale = (glyph_box as f32 / tree_size.width()).min(glyph_box as f32 / tree_size.height());
    let transform = tiny_skia::Transform::from_scale(scale, scale).post_translate(
        (glyph_box as f32 - tree_size.width() * scale) / 2.0,
        (glyph_box as f32 - tree_size.height() * scale) / 2.0,
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    let glyph_alpha = pixmap
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| pixel[3])
        .collect::<Vec<_>>();
    let mut alpha = vec![
        0;
        usize::try_from(u64::from(source_size) * u64::from(source_size))
            .map_err(|_| RenderError::ImageTooLarge)?
    ];
    for y in 0..glyph_box {
        for x in 0..glyph_box {
            let source = usize::try_from(u64::from(y) * u64::from(glyph_box) + u64::from(x))
                .map_err(|_| RenderError::ImageTooLarge)?;
            let target = usize::try_from(
                u64::from(y.saturating_add(glyph_top)) * u64::from(source_size)
                    + u64::from(x.saturating_add(glyph_left)),
            )
            .map_err(|_| RenderError::ImageTooLarge)?;
            if let (Some(source), Some(target)) = (glyph_alpha.get(source), alpha.get_mut(target)) {
                *target = *source;
            }
        }
    }
    Ok(alpha)
}

pub(super) fn role_color(role: GlyphRole, palette: &KeyPalette) -> Color {
    match role {
        GlyphRole::Red => palette.red,
        GlyphRole::Green => palette.green,
        GlyphRole::Blue => palette.blue,
        GlyphRole::Cyan => palette.cyan,
        GlyphRole::Magenta => palette.magenta,
        GlyphRole::Yellow => palette.yellow,
        GlyphRole::Orange => palette.orange,
        GlyphRole::Nav => palette.surface,
    }
}

pub(super) fn draw_deck_key_band(raster: &mut Raster) -> Result<(), RenderError> {
    let size = raster.width();
    let band_top = size.saturating_mul(120) / 144;
    let dither_top = size.saturating_mul(114) / 144;
    let block = (size.saturating_mul(6) / 144).max(1);
    let step = (size.saturating_mul(12) / 144).max(1);
    // The band is drawn on square key faces only; a non-square raster is
    // refused untouched, a short one as out of range and a tall one as a
    // buffer of the wrong length for its `size × size` face.
    match raster.height().cmp(&size) {
        std::cmp::Ordering::Less => return Err(RenderError::ImageTooLarge),
        std::cmp::Ordering::Greater => {
            return Err(myxstream_artwork::RasterError::BufferLength.into());
        }
        std::cmp::Ordering::Equal => {}
    }
    let bytes = raster.as_rgba8_mut();
    for y in band_top..size {
        for x in 0..size {
            darken_pixel(bytes, size, x, y, 71)?;
        }
    }
    let mut x = 0;
    while x < size {
        for y in dither_top..band_top {
            for block_x in x..x.saturating_add(block).min(size) {
                darken_pixel(bytes, size, block_x, y, 71)?;
            }
        }
        x = x.saturating_add(step);
    }
    Ok(())
}

/// Draws the band of a square Deck-Key tile placed at `scale_percent` (as
/// `place_image` places it) across every column of a rectangular ground: the
/// tile's dither and band rows, extended sideways. Glyph offsets are ignored,
/// so the field always spans the full segment with one stable dither phase.
pub(super) fn draw_deck_key_band_rect(
    raster: &mut Raster,
    scale_percent: u16,
) -> Result<(), RenderError> {
    let (width, height) = (raster.width(), raster.height());
    if width < height {
        return Err(RenderError::ImageTooLarge);
    }
    let (left, top, factor) = placement(width, height, height, height, scale_percent);
    let tile = (f64::from(height) * factor).round().max(1.0) as i64;
    let field_left = 0;
    let field_right = i64::from(width);
    let band_top = top as i64 + tile * 120 / 144;
    let dither_top = top as i64 + tile * 114 / 144;
    let bottom = (top as i64 + tile).min(i64::from(height));
    let block = (tile * 6 / 144).max(1);
    let step = (tile * 12 / 144).max(1);
    let bytes = raster.as_rgba8_mut();
    for y in dither_top.max(0)..bottom {
        let row = u32::try_from(y).map_err(|_| RenderError::ImageTooLarge)?;
        for x in field_left..field_right {
            let in_band = y >= band_top;
            let in_dither = !in_band && (x - left as i64).rem_euclid(step) < block;
            if in_band || in_dither {
                darken_pixel(
                    bytes,
                    width,
                    u32::try_from(x).map_err(|_| RenderError::ImageTooLarge)?,
                    row,
                    71,
                )?;
            }
        }
    }
    Ok(())
}

fn darken_pixel(
    bytes: &mut [u8],
    width: u32,
    x: u32,
    y: u32,
    black_alpha: u8,
) -> Result<(), RenderError> {
    let index = pixel_offset(width, x, y)?;
    let pixel = bytes
        .get_mut(index..index + 4)
        .ok_or(RenderError::ImageTooLarge)?;
    let keep = u16::from(255 - black_alpha);
    for channel in pixel.iter_mut().take(3) {
        *channel = u8::try_from((u16::from(*channel) * keep + 127) / 255)
            .map_err(|_| RenderError::ImageTooLarge)?;
    }
    Ok(())
}

fn overlay_mask(raster: &mut Raster, mask: &[u8], color: Color) {
    let pixels = raster.as_rgba8_mut().as_chunks_mut::<4>().0;
    for (pixel, alpha) in pixels.iter_mut().zip(mask) {
        blend_pixel(pixel, [color.red, color.green, color.blue, *alpha]);
    }
}

pub(super) fn overlay_mask_at(
    raster: &mut Raster,
    mask: &[u8],
    mask_width: u32,
    mask_height: u32,
    left: i64,
    top: i64,
    color: Color,
) -> Result<(), RenderError> {
    let (width, height) = (raster.width(), raster.height());
    let bytes = raster.as_rgba8_mut();
    for y in 0..mask_height {
        for x in 0..mask_width {
            let target_x = left + i64::from(x);
            let target_y = top + i64::from(y);
            if target_x < 0
                || target_y < 0
                || target_x >= i64::from(width)
                || target_y >= i64::from(height)
            {
                continue;
            }
            let source_index = usize::try_from(u64::from(y) * u64::from(mask_width) + u64::from(x))
                .map_err(|_| RenderError::ImageTooLarge)?;
            let target_index = pixel_offset(
                width,
                u32::try_from(target_x).map_err(|_| RenderError::ImageTooLarge)?,
                u32::try_from(target_y).map_err(|_| RenderError::ImageTooLarge)?,
            )?;
            let alpha = mask.get(source_index).copied().unwrap_or(0);
            let target = bytes
                .get_mut(target_index..target_index + 4)
                .ok_or(RenderError::ImageTooLarge)?;
            blend_pixel(target, [color.red, color.green, color.blue, alpha]);
        }
    }
    Ok(())
}

/// Places `image` scaled and centred.
pub(super) fn place_image(
    canvas: &mut Raster,
    image: &Raster,
    scale_percent: u16,
    horizontal_percent: i16,
    vertical_percent: i16,
) -> Result<(), RenderError> {
    let (x0, y0, scale) = placement(
        canvas.width(),
        canvas.height(),
        image.width(),
        image.height(),
        scale_percent,
    );
    let width = (f64::from(image.width()) * scale).round().max(1.0) as u32;
    let height = (f64::from(image.height()) * scale).round().max(1.0) as u32;
    let left = x0 as i64 + percentage_offset(canvas.width(), horizontal_percent);
    let top = y0 as i64 + percentage_offset(canvas.height(), vertical_percent);
    if (width, height) == (image.width(), image.height()) {
        composite(canvas, image, left, top)
    } else {
        let resized = resize(image, width, height)?;
        composite(canvas, &resized, left, top)
    }
}

pub(super) fn percentage_offset(extent: u32, percent: i16) -> i64 {
    (i64::from(extent) * i64::from(percent.clamp(-100, 100))).div_euclid(100)
}

/// Where `place_image` puts an `image_width × image_height` image on the
/// canvas: its top-left and its scale.
pub(super) fn placement(
    canvas_width: u32,
    canvas_height: u32,
    image_width: u32,
    image_height: u32,
    scale_percent: u16,
) -> (f64, f64, f64) {
    let fit = (f64::from(canvas_width) / f64::from(image_width))
        .min(f64::from(canvas_height) / f64::from(image_height));
    let scale = fit * f64::from(scale_percent) / 100.0;
    let width = (f64::from(image_width) * scale).round().max(1.0) as u32;
    let height = (f64::from(image_height) * scale).round().max(1.0) as u32;
    (
        center_offset(canvas_width, width) as f64,
        center_offset(canvas_height, height) as f64,
        scale,
    )
}

pub(super) fn center_offset(outer: u32, inner: u32) -> i64 {
    (i64::from(outer) - i64::from(inner)).div_euclid(2)
}

pub(crate) fn resize(raster: &Raster, width: u32, height: u32) -> Result<Raster, RenderError> {
    let image = ImageBuffer::<ImageRgba<u8>, _>::from_raw(
        raster.width(),
        raster.height(),
        raster.as_rgba8(),
    )
    .ok_or(RenderError::ImageTooLarge)?;
    let resized = image::imageops::resize(&image, width, height, FilterType::Lanczos3);
    Ok(Raster::from_rgba8(width, height, resized.into_raw())?)
}

pub(crate) fn composite(
    canvas: &mut Raster,
    overlay: &Raster,
    left: i64,
    top: i64,
) -> Result<(), RenderError> {
    let (width, height) = (canvas.width(), canvas.height());
    let bytes = canvas.as_rgba8_mut();
    for y in 0..overlay.height() {
        for x in 0..overlay.width() {
            let target_x = left + i64::from(x);
            let target_y = top + i64::from(y);
            if target_x < 0
                || target_y < 0
                || target_x >= i64::from(width)
                || target_y >= i64::from(height)
            {
                continue;
            }
            let offset = pixel_offset(
                width,
                u32::try_from(target_x).map_err(|_| RenderError::ImageTooLarge)?,
                u32::try_from(target_y).map_err(|_| RenderError::ImageTooLarge)?,
            )?;
            let target = bytes
                .get_mut(offset..offset + 4)
                .ok_or(RenderError::ImageTooLarge)?;
            let source = overlay.pixel(x, y).ok_or(RenderError::ImageTooLarge)?;
            blend_pixel(
                target,
                [source.red, source.green, source.blue, source.alpha],
            );
        }
    }
    Ok(())
}

pub(super) fn dilate_raster_horizontal(
    raster: &mut Raster,
    radius: u32,
) -> Result<(), RenderError> {
    if radius == 0 {
        return Ok(());
    }
    let width = raster.width();
    // Each output row samples only its own source row, so one saved row
    // stands in for a copy of the whole source.
    let mut source = vec![0; pixel_offset(width, 0, 1)?];
    for row in raster.as_rgba8_mut().chunks_exact_mut(source.len()) {
        source.copy_from_slice(row);
        for x in 0..width {
            let left = x.saturating_sub(radius);
            let right = x.saturating_add(radius).min(width.saturating_sub(1));
            let mut selected = None;
            for sample_x in left..=right {
                let offset = pixel_offset(width, sample_x, 0)?;
                let alpha = *source.get(offset + 3).ok_or(RenderError::ImageTooLarge)?;
                if selected.is_none_or(|(_, best)| alpha > best) {
                    selected = Some((offset, alpha));
                }
            }
            if let Some((source_offset, _alpha)) = selected {
                let target_offset = pixel_offset(width, x, 0)?;
                let source_pixel = source
                    .get(source_offset..source_offset + 4)
                    .ok_or(RenderError::ImageTooLarge)?;
                let target = row
                    .get_mut(target_offset..target_offset + 4)
                    .ok_or(RenderError::ImageTooLarge)?;
                target.copy_from_slice(source_pixel);
            }
        }
    }
    Ok(())
}

pub(super) fn dilate_mask(
    source: &[u8],
    width: u32,
    height: u32,
    radius: u32,
) -> Result<Vec<u8>, RenderError> {
    let mut output = source.to_vec();
    for y in 0..height {
        for x in 0..width {
            let mut value = 0;
            let y_start = y.saturating_sub(radius);
            let y_end = y.saturating_add(radius).saturating_add(1).min(height);
            let x_start = x.saturating_sub(radius);
            let x_end = x.saturating_add(radius).saturating_add(1).min(width);
            for sample_y in y_start..y_end {
                for sample_x in x_start..x_end {
                    let index = usize::try_from(
                        u64::from(sample_y) * u64::from(width) + u64::from(sample_x),
                    )
                    .map_err(|_| RenderError::ImageTooLarge)?;
                    value = value.max(source.get(index).copied().unwrap_or(0));
                }
            }
            let index = usize::try_from(u64::from(y) * u64::from(width) + u64::from(x))
                .map_err(|_| RenderError::ImageTooLarge)?;
            if let Some(slot) = output.get_mut(index) {
                *slot = value;
            }
        }
    }
    Ok(output)
}

pub(super) fn shear_mask_expanded(
    source: &[u8],
    width: u32,
    height: u32,
    amount: f32,
) -> Result<(Vec<u8>, u32), RenderError> {
    let extra = ((height as f32) * amount).round().max(1.0) as u32;
    let output_width = width.saturating_add(extra);
    let len = usize::try_from(u64::from(output_width) * u64::from(height))
        .map_err(|_| RenderError::ImageTooLarge)?;
    let mut output = vec![0; len];
    for y in 0..height {
        let shift = height.saturating_sub(1).saturating_sub(y) as f32 * amount;
        for target_x in 0..output_width {
            let source_x = target_x as f32 - shift;
            let left = source_x.floor() as i64;
            let fraction = source_x - left as f32;
            let sample = |x: i64| -> u8 {
                if x < 0 || x >= i64::from(width) {
                    return 0;
                }
                let index = u64::from(y) * u64::from(width) + u64::try_from(x).unwrap_or(0);
                usize::try_from(index)
                    .ok()
                    .and_then(|index| source.get(index))
                    .copied()
                    .unwrap_or(0)
            };
            let value = (f32::from(sample(left)) * (1.0 - fraction)
                + f32::from(sample(left + 1)) * fraction)
                .round()
                .clamp(0.0, 255.0) as u8;
            let target_index =
                usize::try_from(u64::from(y) * u64::from(output_width) + u64::from(target_x))
                    .map_err(|_| RenderError::ImageTooLarge)?;
            if let Some(slot) = output.get_mut(target_index) {
                *slot = value;
            }
        }
    }
    Ok((output, output_width))
}

pub(crate) fn pixel_offset(width: u32, x: u32, y: u32) -> Result<usize, RenderError> {
    usize::try_from((u64::from(y) * u64::from(width) + u64::from(x)) * 4)
        .map_err(|_| RenderError::ImageTooLarge)
}

pub(crate) fn blend_pixel(target: &mut [u8], source: [u8; 4]) {
    let source_alpha = u32::from(source[3]);
    let target_alpha = u32::from(target.get(3).copied().unwrap_or(0));
    let inverse = 255 - source_alpha;
    let output_alpha = source_alpha + (target_alpha * inverse + 127) / 255;
    for (channel, source_value) in source.iter().copied().take(3).enumerate() {
        let source_part = u32::from(source_value) * source_alpha;
        let target_part =
            u32::from(target.get(channel).copied().unwrap_or(0)) * target_alpha * inverse / 255;
        let value = (source_part + target_part + output_alpha / 2)
            .checked_div(output_alpha)
            .unwrap_or(0);
        if let Some(slot) = target.get_mut(channel) {
            *slot = value.min(255) as u8;
        }
    }
    if let Some(alpha) = target.get_mut(3) {
        *alpha = output_alpha.min(255) as u8;
    }
}
