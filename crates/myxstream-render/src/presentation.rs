//! Whole-device presentation walls and screensavers.

use myxstream_artwork::{
    ArtworkPalette, ArtworkRole, BrandMark, KeyPalette, Raster, Rgba, retint_raster,
};
use myxstream_core::skin::Color;

use crate::composition::{composite, pixel_offset, resize};
use crate::{ComposeInput, FaceTime, RenderError, Renderer, SlotImage, SlotStyle};

/// Physical slots cut from one logical key wall and touch-strip wall.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PresentationGeometry {
    pub key_columns: u16,
    pub key_rows: u16,
    pub key_width: u16,
    pub key_height: u16,
    pub dial_segments: u16,
    pub strip_width: u16,
    pub strip_height: u16,
}

/// One ready-to-encode raster per key and dial segment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PresentationFrame {
    pub keys: Vec<Raster>,
    pub segments: Vec<Raster>,
}

/// One configured page surface before it is cropped into physical slots.
#[derive(Clone, Copy, Debug)]
pub struct PageSurface<'a> {
    pub image: Option<&'a Raster>,
    pub fit: FitMode,
    pub background: Color,
}

/// Optional key and dial-segment backgrounds for a page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PageBackgroundFrame {
    pub keys: Vec<Option<Raster>>,
    pub segments: Vec<Option<Raster>>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FitMode {
    #[default]
    Fit,
    Fill,
    Stretch,
    Tile,
    Center,
}

/// Builds each configured page surface once, then crops it into the device's
/// physical keys and dial segments. This keeps live and preview composition on
/// the same wall geometry.
///
/// # Errors
///
/// Returns an error for invalid geometry or raster operations.
pub fn render_page_backgrounds(
    geometry: PresentationGeometry,
    keys: Option<PageSurface<'_>>,
    strip: Option<PageSurface<'_>>,
) -> Result<PageBackgroundFrame, RenderError> {
    let (key_width, key_height) = key_wall_size(geometry)?;
    let key_wall = keys
        .map(|surface| render_page_surface(surface, key_width, key_height))
        .transpose()?;
    let strip_wall = strip
        .map(|surface| {
            render_page_surface(
                surface,
                u32::from(geometry.strip_width),
                u32::from(geometry.strip_height),
            )
        })
        .transpose()?;
    split_optional_frame(geometry, key_wall.as_ref(), strip_wall.as_ref())
}

/// Alpha-composites an authored face over its page-wall crop.
///
/// # Errors
///
/// Returns an error when the rasters cannot be composited.
pub fn composite_page_face(background: &mut Raster, face: &Raster) -> Result<(), RenderError> {
    composite(background, face, 0, 0)
}

fn render_page_surface(
    surface: PageSurface<'_>,
    width: u32,
    height: u32,
) -> Result<Raster, RenderError> {
    surface.image.map_or_else(
        || Raster::filled(width, height, rgba(surface.background)).map_err(RenderError::from),
        |image| place_image(image, width, height, surface.fit, surface.background),
    )
}

/// Renders one descriptor-sized surface from the shared page placement
/// policy. This is used for independent windows as well as wall slices.
///
/// # Errors
///
/// Returns an error for invalid dimensions or raster operations.
pub fn render_surface(
    surface: PageSurface<'_>,
    width: u32,
    height: u32,
) -> Result<Raster, RenderError> {
    render_page_surface(surface, width, height)
}

/// A decoded screensaver poster and its optional bundled-art retint metadata.
#[derive(Clone, Copy, Debug)]
pub struct ScreensaverPoster<'a> {
    pub key_wall: Option<&'a Raster>,
    pub strip: Option<&'a Raster>,
    pub fit: FitMode,
    pub source_palette: Option<&'a ArtworkPalette>,
    pub target_palette: Option<&'a ArtworkPalette>,
    /// Policy-selected background colour.
    pub background: Color,
    /// Brand art used for the clock-only key wall.
    pub brand: Option<&'a BrandMark>,
    /// The current page strip retained behind a clock-only source.
    pub page_strip: Option<&'a Raster>,
    /// `Some` overlays the 5×7 `HH:MM` clock on the strip.
    pub clock: Option<FaceTime>,
    pub clock_backdrop: bool,
}

/// The unconfigured/screensaver brand wall: a themed X across the keys and
/// the themed wordmark across the strip, with the shared 4%/1% placement.
/// The X follows the palette's accent; the wordmark's letters take the
/// skin's `wordmark` artwork role, white in the shipped skin.
///
/// # Errors
///
/// Returns an error for invalid geometry or raster operations.
pub fn render_brand_presentation(
    geometry: PresentationGeometry,
    brand: &BrandMark,
    palette: &ArtworkPalette,
    wordmark: Color,
) -> Result<PresentationFrame, RenderError> {
    let (key_width, key_height) = key_wall_size(geometry)?;
    let accent = artwork_role(palette, ArtworkRole::Accent)?;
    let background = artwork_role(palette, ArtworkRole::Background)?;
    let x = brand.themed_x(accent);
    let wordmark = brand.themed_wordmark(accent, wordmark);
    let keys = place_brand(&x, key_width, key_height, background)?;
    let strip = if geometry.dial_segments == 0 {
        None
    } else {
        Some(place_brand(
            &wordmark,
            u32::from(geometry.strip_width),
            u32::from(geometry.strip_height),
            background,
        )?)
    };
    split_frame(geometry, &keys, strip.as_ref())
}

/// Places and optionally retints a decoded screensaver poster. When no strip
/// poster is supplied, a key-only poster is stretched across the strip
/// rather than aspect-filled.
///
/// # Errors
///
/// Returns an error for invalid geometry or raster operations.
pub fn render_screensaver_presentation(
    geometry: PresentationGeometry,
    poster: ScreensaverPoster<'_>,
    palette: &ArtworkPalette,
) -> Result<PresentationFrame, RenderError> {
    let (key_width, key_height) = key_wall_size(geometry)?;
    let key_source = poster
        .key_wall
        .map(|source| retint_raster(source, poster.source_palette, poster.target_palette));
    let key_wall = if let Some(source) = key_source.as_deref() {
        place_image(source, key_width, key_height, poster.fit, poster.background)?
    } else if let Some(brand) = poster.brand {
        let accent = artwork_role(palette, ArtworkRole::Accent)?;
        place_brand(
            &brand.themed_x(accent),
            key_width,
            key_height,
            poster.background,
        )?
    } else {
        Raster::filled(key_width, key_height, rgba(poster.background))?
    };
    let mut strip_wall = if geometry.dial_segments == 0 {
        None
    } else {
        let source = poster.strip.or(poster.key_wall).or(poster.page_strip);
        if let Some(source) = source {
            let source = retint_raster(source, poster.source_palette, poster.target_palette);
            Some(place_image(
                source.as_ref(),
                u32::from(geometry.strip_width),
                u32::from(geometry.strip_height),
                if poster.strip.is_none() {
                    FitMode::Stretch
                } else {
                    poster.fit
                },
                poster.background,
            )?)
        } else {
            Some(Raster::filled(
                u32::from(geometry.strip_width),
                u32::from(geometry.strip_height),
                rgba(poster.background),
            )?)
        }
    };
    if let (Some(strip), Some(time)) = (strip_wall.as_mut(), poster.clock) {
        render_pixel_clock(
            strip,
            time,
            artwork_role(palette, ArtworkRole::Accent)?,
            poster.clock_backdrop,
        )?;
    }
    split_frame(geometry, &key_wall, strip_wall.as_ref())
}

/// Produces the known-but-not-connected preview state with `Offline` in every
/// slot. Deckd does not submit this frame to hardware.
///
/// # Errors
///
/// Returns an error for invalid geometry or text composition.
pub fn render_offline_presentation(
    renderer: &Renderer,
    geometry: PresentationGeometry,
    palette: &KeyPalette,
) -> Result<PresentationFrame, RenderError> {
    let input = ComposeInput {
        state_image: SlotImage::None,
        title: "",
        readout: "Offline",
        image: SlotImage::None,
        style: SlotStyle {
            show_image: false,
            font_size: 18,
            ..SlotStyle::default()
        },
        palette,
    };
    let key = renderer.compose_key_rect(
        u32::from(geometry.key_width),
        u32::from(geometry.key_height),
        &input,
    )?;
    let keys = (0..usize::from(geometry.key_columns) * usize::from(geometry.key_rows))
        .map(|_| key.clone()) // clone: every physical slot owns an independent ready-to-encode raster.
        .collect();
    let segments = if geometry.dial_segments == 0 {
        Vec::new()
    } else {
        let width = u32::from(geometry.strip_width) / u32::from(geometry.dial_segments);
        let segment = renderer.compose_segment(width, u32::from(geometry.strip_height), &input)?;
        (0..geometry.dial_segments)
            .map(|_| segment.clone()) // clone: as above, one owned raster per physical slot.
            .collect()
    };
    Ok(PresentationFrame { keys, segments })
}

/// Draws the exact 5×7 screensaver `HH:MM` pixel clock on an existing strip.
///
/// # Errors
///
/// Returns an error if the raster buffer cannot be rebuilt.
pub fn render_pixel_clock(
    surface: &mut Raster,
    time: FaceTime,
    foreground: Color,
    backdrop: bool,
) -> Result<(), RenderError> {
    const GLYPHS: [[&str; 7]; 11] = [
        [
            "01110", "10001", "10011", "10101", "11001", "10001", "01110",
        ],
        [
            "00100", "01100", "00100", "00100", "00100", "00100", "01110",
        ],
        [
            "01110", "10001", "00001", "00010", "00100", "01000", "11111",
        ],
        [
            "11110", "00001", "00001", "01110", "00001", "00001", "11110",
        ],
        [
            "00010", "00110", "01010", "10010", "11111", "00010", "00010",
        ],
        [
            "11111", "10000", "11110", "00001", "00001", "10001", "01110",
        ],
        [
            "00110", "01000", "10000", "11110", "10001", "10001", "01110",
        ],
        [
            "11111", "00001", "00010", "00100", "01000", "01000", "01000",
        ],
        [
            "01110", "10001", "10001", "01110", "10001", "10001", "01110",
        ],
        [
            "01110", "10001", "10001", "01111", "00001", "00010", "01100",
        ],
        [
            "00000", "00100", "00100", "00000", "00100", "00100", "00000",
        ],
    ];
    let text = format!("{:02}:{:02}", time.hour, time.minute);
    let scale = (surface.width() / 35).min(surface.height() / 11).max(1);
    let width = 29 * scale;
    let height = 7 * scale;
    let left = surface.width().saturating_sub(width) / 2;
    let top = surface.height().saturating_sub(height) / 2;
    let (surface_width, surface_height) = (surface.width(), surface.height());
    let background = if backdrop {
        Some(surface.pixel(0, 0).ok_or(RenderError::ImageTooLarge)?)
    } else {
        None
    };
    let bytes = surface.as_rgba8_mut();
    if let Some(background) = background {
        let padding = scale * 2;
        overwrite_rect(
            bytes,
            surface_width,
            surface_height,
            left.saturating_sub(padding),
            top.saturating_sub(padding),
            width.saturating_add(padding * 2),
            height.saturating_add(padding * 2),
            background,
        )?;
    }
    for (character_index, character) in text.chars().enumerate() {
        let glyph_index = if character == ':' {
            10
        } else {
            usize::try_from(character.to_digit(10).unwrap_or(0)).unwrap_or(0)
        };
        let glyph = GLYPHS.get(glyph_index).unwrap_or(&GLYPHS[0]);
        let origin = left + u32::try_from(character_index).unwrap_or(0) * 6 * scale;
        for (row, bits) in glyph.iter().enumerate() {
            for (column, bit) in bits.bytes().enumerate() {
                if bit == b'1' {
                    overwrite_rect(
                        bytes,
                        surface_width,
                        surface_height,
                        origin + u32::try_from(column).unwrap_or(0) * scale,
                        top + u32::try_from(row).unwrap_or(0) * scale,
                        scale.saturating_sub(1).max(1),
                        scale.saturating_sub(1).max(1),
                        rgba(foreground),
                    )?;
                }
            }
        }
    }
    Ok(())
}

fn key_wall_size(geometry: PresentationGeometry) -> Result<(u32, u32), RenderError> {
    let width = u32::from(geometry.key_columns)
        .checked_mul(u32::from(geometry.key_width))
        .ok_or(RenderError::ImageTooLarge)?;
    let height = u32::from(geometry.key_rows)
        .checked_mul(u32::from(geometry.key_height))
        .ok_or(RenderError::ImageTooLarge)?;
    if width == 0 || height == 0 {
        return Err(RenderError::ImageTooLarge);
    }
    Ok((width, height))
}

fn split_frame(
    geometry: PresentationGeometry,
    key_wall: &Raster,
    strip_wall: Option<&Raster>,
) -> Result<PresentationFrame, RenderError> {
    let mut keys =
        Vec::with_capacity(usize::from(geometry.key_columns) * usize::from(geometry.key_rows));
    let key_width = u32::from(geometry.key_width);
    let key_height = u32::from(geometry.key_height);
    for row in 0..u32::from(geometry.key_rows) {
        for column in 0..u32::from(geometry.key_columns) {
            keys.push(crop(
                key_wall,
                column * key_width,
                row * key_height,
                key_width,
                key_height,
            )?);
        }
    }
    let mut segments = Vec::new();
    if let Some(strip) = strip_wall
        && geometry.dial_segments > 0
    {
        let segment_width = u32::from(geometry.strip_width) / u32::from(geometry.dial_segments);
        segments.reserve(usize::from(geometry.dial_segments));
        for segment in 0..u32::from(geometry.dial_segments) {
            segments.push(crop(
                strip,
                segment * segment_width,
                0,
                segment_width,
                u32::from(geometry.strip_height),
            )?);
        }
    }
    Ok(PresentationFrame { keys, segments })
}

fn split_optional_frame(
    geometry: PresentationGeometry,
    key_wall: Option<&Raster>,
    strip_wall: Option<&Raster>,
) -> Result<PageBackgroundFrame, RenderError> {
    let key_width = u32::from(geometry.key_width);
    let key_height = u32::from(geometry.key_height);
    let mut keys =
        Vec::with_capacity(usize::from(geometry.key_columns) * usize::from(geometry.key_rows));
    for row in 0..u32::from(geometry.key_rows) {
        for column in 0..u32::from(geometry.key_columns) {
            keys.push(
                key_wall
                    .map(|wall| {
                        crop(
                            wall,
                            column * key_width,
                            row * key_height,
                            key_width,
                            key_height,
                        )
                    })
                    .transpose()?,
            );
        }
    }
    let mut segments = Vec::with_capacity(usize::from(geometry.dial_segments));
    if geometry.dial_segments > 0 {
        let segment_width = u32::from(geometry.strip_width) / u32::from(geometry.dial_segments);
        for segment in 0..u32::from(geometry.dial_segments) {
            segments.push(
                strip_wall
                    .map(|wall| {
                        crop(
                            wall,
                            segment * segment_width,
                            0,
                            segment_width,
                            u32::from(geometry.strip_height),
                        )
                    })
                    .transpose()?,
            );
        }
    }
    Ok(PageBackgroundFrame { keys, segments })
}

fn place_brand(
    source: &Raster,
    width: u32,
    height: u32,
    background: Color,
) -> Result<Raster, RenderError> {
    let inset = rounded_dimension(f64::from(width.min(height)) * 0.04);
    let shift = rounded_dimension(f64::from(width.min(height)) * 0.01);
    let inner_width = width.saturating_sub(inset * 2).max(1);
    let inner_height = height.saturating_sub(inset * 2).max(1);
    let inner = place_image(source, inner_width, inner_height, FitMode::Fit, background)?;
    let mut canvas = Raster::filled(width, height, rgba(background))?;
    composite(
        &mut canvas,
        &inner,
        i64::from(inset),
        i64::from(inset.saturating_sub(shift)),
    )?;
    Ok(canvas)
}

fn place_image(
    source: &Raster,
    width: u32,
    height: u32,
    mode: FitMode,
    background: Color,
) -> Result<Raster, RenderError> {
    let mut canvas = Raster::filled(width, height, rgba(background))?;
    match mode {
        FitMode::Stretch => {
            let image = resize(source, width, height)?;
            composite(&mut canvas, &image, 0, 0)?;
        }
        FitMode::Tile => {
            canvas = tiled(source, width, height, background)?;
        }
        FitMode::Center => composite(
            &mut canvas,
            source,
            (i64::from(width) - i64::from(source.width())).div_euclid(2),
            (i64::from(height) - i64::from(source.height())).div_euclid(2),
        )?,
        FitMode::Fit | FitMode::Fill => {
            let horizontal = f64::from(width) / f64::from(source.width());
            let vertical = f64::from(height) / f64::from(source.height());
            let factor = if mode == FitMode::Fill {
                horizontal.max(vertical)
            } else {
                horizontal.min(vertical)
            };
            let image_width = rounded_dimension(f64::from(source.width()) * factor);
            let image_height = rounded_dimension(f64::from(source.height()) * factor);
            let image = resize(source, image_width, image_height)?;
            composite(
                &mut canvas,
                &image,
                (i64::from(width) - i64::from(image_width)).div_euclid(2),
                (i64::from(height) - i64::from(image_height)).div_euclid(2),
            )?;
        }
    }
    Ok(canvas)
}

fn artwork_role(palette: &ArtworkPalette, role: ArtworkRole) -> Result<Color, RenderError> {
    palette
        .color(role)
        .ok_or(RenderError::ArtworkPaletteRequired)
}

fn tiled(
    source: &Raster,
    width: u32,
    height: u32,
    background: Color,
) -> Result<Raster, RenderError> {
    let mut bytes = vec![
        0_u8;
        usize::try_from(u64::from(width) * u64::from(height) * 4)
            .map_err(|_| RenderError::ImageTooLarge)?
    ];
    for y in 0..height {
        for x in 0..width {
            let source_pixel = source
                .pixel(x % source.width(), y % source.height())
                .ok_or(RenderError::ImageTooLarge)?;
            let offset = pixel_offset(width, x, y)?;
            let alpha = u16::from(source_pixel.alpha);
            for (index, (front, back)) in [source_pixel.red, source_pixel.green, source_pixel.blue]
                .into_iter()
                .zip([background.red, background.green, background.blue])
                .enumerate()
            {
                *bytes
                    .get_mut(offset + index)
                    .ok_or(RenderError::ImageTooLarge)? = u8::try_from(
                    (u16::from(front) * alpha + u16::from(back) * (255 - alpha) + 127) / 255,
                )
                .unwrap_or(u8::MAX);
            }
            *bytes
                .get_mut(offset + 3)
                .ok_or(RenderError::ImageTooLarge)? = 255;
        }
    }
    Ok(Raster::from_rgba8(width, height, bytes)?)
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the finite raster dimension is rounded and clamped to the complete u32 range"
)]
fn rounded_dimension(value: f64) -> u32 {
    value.round_ties_even().clamp(1.0, f64::from(u32::MAX)) as u32
}

fn crop(
    source: &Raster,
    left: u32,
    top: u32,
    width: u32,
    height: u32,
) -> Result<Raster, RenderError> {
    let mut bytes = Vec::with_capacity(
        usize::try_from(u64::from(width) * u64::from(height) * 4)
            .map_err(|_| RenderError::ImageTooLarge)?,
    );
    // The span is saturated at `u32::MAX`; a crop that reaches outside the
    // source is refused, and an empty span copies nothing.
    let (right, bottom) = (left.saturating_add(width), top.saturating_add(height));
    if left < right && top < bottom {
        if right > source.width() || bottom > source.height() {
            return Err(RenderError::ImageTooLarge);
        }
        let to_usize = |value: u32| usize::try_from(value).map_err(|_| RenderError::ImageTooLarge);
        let stride = pixel_offset(source.width(), 0, 1)?;
        let (start, end) = (to_usize(left)? * 4, to_usize(right)? * 4);
        let rows = source
            .as_rgba8()
            .chunks_exact(stride)
            .skip(to_usize(top)?)
            .take(to_usize(bottom - top)?);
        for row in rows {
            bytes.extend_from_slice(row.get(start..end).ok_or(RenderError::ImageTooLarge)?);
        }
    }
    Ok(Raster::from_rgba8(width, height, bytes)?)
}

#[expect(
    clippy::too_many_arguments,
    reason = "bounded rectangle painting carries the destination buffer geometry and rectangle"
)]
fn overwrite_rect(
    bytes: &mut [u8],
    canvas_width: u32,
    canvas_height: u32,
    left: u32,
    top: u32,
    width: u32,
    height: u32,
    color: Rgba,
) -> Result<(), RenderError> {
    for y in top..top.saturating_add(height).min(canvas_height) {
        for x in left..left.saturating_add(width).min(canvas_width) {
            let index = pixel_offset(canvas_width, x, y)?;
            bytes
                .get_mut(index..index + 4)
                .ok_or(RenderError::ImageTooLarge)?
                .copy_from_slice(&[color.red, color.green, color.blue, color.alpha]);
        }
    }
    Ok(())
}

fn rgba(color: Color) -> Rgba {
    Rgba::new(color.red, color.green, color.blue, 255)
}

#[cfg(test)]
mod crop_tests;
