//! Native dynamic faces.
//!
//! `cards` and `native_keys` compose key faces; `clock_faces` and `dial_faces` compose clocks and dials.
//! `text_drawing`, `dial_drawing`, and `glyphs` draw shared face elements.
//! `clock_style`, `clock_layout`, `clock_digits`, and `clock_captions` implement clock rendering.
//! `raster_effects` holds clock raster post-processing; `tests` holds subject-grouped tests.

use std::{
    borrow::Cow,
    collections::VecDeque,
    sync::{Arc, OnceLock},
};

use myxstream_actions::presentation::{
    AudioKeyTarget, AudioKeyTargetKind, ClockFace, DialBackground, GaugeKeyFace, LEVEL_STEPS,
    LevelDialFace, MultimediaFace, MultimediaState, NativeFace, TimerBackground, TimerKeyFace,
    TurnMark, VolumeDialFace, VolumeFace, VolumeKeyAction, WorldClockFace,
};
use myxstream_artwork::{KeyPalette, Raster, Rgba, deck_colour, minimum_contrast};
use myxstream_core::values::DeckColourRole;
use myxstream_core::{limits::MAX_DIMENSION, skin::Color};
use sha2::{Digest, Sha256};

use super::ground::{FaceGround, GLYPH_TARGET, InkBox, TEXT_TARGET};
use super::shapes::{
    arc_points, fill_disc, fill_pill, fill_polygon, fill_rect, fill_rounded_rect, radial_points,
    stroke_arc, stroke_ellipse, stroke_line, stroke_polyline, sweep_square,
};
use super::{
    Alignment, CardSlot, ComposeInput, CoverageMask, FaceWeight, FontFamily, GlyphCacheKey,
    GlyphRequest, GlyphRole, GlyphStyle, READOUT_TITLE_BOTTOM_START, READOUT_TITLE_TOP_END,
    RenderError, Renderer, ScrollRender, SegmentComposition, SlotBackground, SlotImage, SlotStyle,
    TextBounds, TriggerSlot, composite, draw_deck_key_band, draw_deck_key_band_rect,
    effective_title_position, glyph_field, overlay_mask_at, pixel_offset, resize,
    role_color as deck_key_role_color, scrolling_line_offset, shear_mask_expanded,
};

mod cards;
mod clock_captions;
mod clock_digits;
mod clock_faces;
mod clock_layout;
mod clock_style;
mod dial_drawing;
mod dial_faces;
mod glyphs;
mod infobar;
mod native_keys;
mod raster_effects;
#[cfg(test)]
mod tests;
mod text_drawing;

use clock_captions::{
    WorldCaptionSpace, clock_caption_at_em, clock_date_text_at_em,
    fitted_scrolling_world_dial_caption, hcat_tiles, normalised_clock_caption,
    scrolling_clock_caption_at_em, side_column, vcat_tiles, vcat_tiles_with_gaps,
    world_key_caption,
};
#[cfg(test)]
use clock_captions::{clock_caption, tracked_clock_text};
use clock_digits::{
    clock_cap_ratio, clock_face_cache_key, clock_seconds_text_at_em, clock_text_at_em, dot_grid,
    dot_seconds_height, main_time_digits, render_clock_text_tile_in, secondary_time_em,
    segment_time_tile_with_dot_seconds, square_colon, tabular_clock_text_tile,
    tracked_clock_text_at_em,
};
#[cfg(test)]
use clock_digits::{
    render_clock_text_at_em, render_segment_digits, segment_text_seconds_tile, segment_time_tile,
    tabular_clock_text_at_em,
};
#[cfg(test)]
use clock_layout::{
    DotSecondsConstruction, clock_caption_reserved_height, clock_text_beside, clock_text_stack,
    digital_time_tile, fit_dot_time_tile, fit_time_tile_for_dot_seconds, time_tile,
};
use clock_layout::{draw_clock_text_layout, draw_segment_clock, fit_time_tile};
use clock_style::{
    CaptionStyle, ClockInk, ClockWeight, ColonState, TimeParts, analog_style, channel_glyph,
    clock_caption_colour, composite_tinted, date_text, draw_analog, draw_clock_line, draw_digital,
};
use raster_effects::{
    crop_raster, darken, draw_segment_colon, draw_segment_digit, ink_bounds, mix, morph_mask,
    place_ink_centred, thin_device_tile, thin_eroded,
};
#[cfg(test)]
mod strip_tests;
#[cfg(test)]
mod text_tests;

pub use infobar::{InfobarPage, InfobarPalette, infobar_touch_tint};

const INFOBAR_SUPERSAMPLE: u32 = 4;

/// The brush side an Infobar face strokes with on its working raster,
/// which is drawn at `INFOBAR_SUPERSAMPLE` times the face's
/// size and resampled whole, text included. These faces keep the strokes
/// they have always drawn: a square brush of an odd number of working
/// pixels (a requested even width one pixel wider), swept along the stroke
/// by [`sweep_square`], so a diagonal keeps its weight.
fn working_stroke(width: f64) -> f64 {
    f64::from((width.max(0.0) as u32) | 1)
}

fn clock_stroke(width: f64) -> f64 {
    width.max(2.0)
}

fn clock_content_inset(width: u32, height: u32) -> u32 {
    if width > height.saturating_mul(3) / 2 {
        (height.saturating_mul(12) / 100).max(12)
    } else {
        width.min(height) * 8 / 100
    }
}

fn segment_seconds_height(main_height: u32) -> u32 {
    ((f64::from(main_height) * 0.5).round() as u32).clamp(1, 14)
}

fn segment_ghost(ink: ClockInk) -> Color {
    for percent in (1..=50).rev() {
        let candidate = mix(ink.face, ink.background, f64::from(percent) / 100.0);
        if minimum_contrast(ink.time, &[candidate]) >= GLYPH_TARGET {
            return candidate;
        }
    }
    ink.background
}

fn clock_secondary_cap(width: u32, height: u32) -> u32 {
    if width > height.saturating_mul(3) / 2 {
        16
    } else {
        (f64::from(width.min(height)) / 8.5).round().max(1.0) as u32
    }
}

/// The date's em on a key: larger than the caption so a short date keeps
/// the drawn height the accepted faces had (about 8 rows at 72 px), and
/// always smaller than the time.
fn clock_key_date_em(width: u32, height: u32) -> u32 {
    (f64::from(width.min(height)) / 6.5).round().max(1.0) as u32
}

fn analogue_strip_time_height(show_seconds: bool) -> u32 {
    if show_seconds { 28 } else { 32 }
}

fn world_globe_visible(width: u32, height: u32) -> bool {
    width >= 96 && height >= 96
}

fn analog_date_band(side: u32, show_date: bool) -> Option<TextBounds> {
    let bottom = side.saturating_sub(4);
    let height = if side >= 96 {
        side.saturating_mul(30).div_ceil(100)
    } else {
        side * 17 / 100
    };
    let y = bottom.saturating_sub(height);
    show_date.then_some(TextBounds {
        x: 0,
        y,
        width: side,
        height,
    })
}
const CLOCK_CAPTION_LIMIT: usize = 256;
const CLOCK_DESIGNS: [&str; 10] = [
    "classic",
    "minimal",
    "railway",
    "bold",
    "default",
    "thin",
    "heavy",
    "stacked",
    "seg7-rounded",
    "dots",
];

#[derive(Clone, Copy, Debug)]
struct FaceTextRegions {
    caption: TextBounds,
    value: TextBounds,
    secondary: TextBounds,
}

#[derive(Clone, Copy, Debug)]
enum FaceTextLayout {
    TextKey,
    Clock,
    WorldClock,
}

#[derive(Clone, Copy, Debug)]
enum HorizontalAnchor {
    Left,
    Right,
}

/// Shared key/strip text mechanics: every logical line owns a disjoint box,
/// text is fitted to that box, and placement uses the rendered ink bounds.
/// Individual faces may leave a region empty but must not borrow across it.
fn face_text_regions(
    width: u32,
    height: u32,
    layout: FaceTextLayout,
    title_position: Alignment,
    title_shows: bool,
) -> FaceTextRegions {
    let inset = (width.saturating_mul(8) / 144).max(2);
    let inner_width = width.saturating_sub(inset.saturating_mul(2)).max(1);
    let band = |top: u32, bottom: u32| {
        let y = height.saturating_mul(top) / 100;
        let end = (height.saturating_mul(bottom) / 100).max(y.saturating_add(1));
        TextBounds {
            x: inset,
            y,
            width: inner_width,
            height: end.saturating_sub(y),
        }
    };
    let value_width = width.saturating_mul(120).saturating_add(72) / 144;
    let value_height = height.saturating_mul(76).saturating_add(72) / 144;
    let value_centre_y = height.saturating_mul(56).saturating_add(72) / 144;
    let text_key = FaceTextRegions {
        caption: band(2, 12),
        // The value box is 120×76, centred at y=56 on the 144 px working
        // key, and scales with the face.
        value: TextBounds {
            x: width.saturating_sub(value_width) / 2,
            y: value_centre_y.saturating_sub(value_height / 2),
            width: value_width.max(1),
            height: value_height.max(1),
        },
        secondary: band(74, 96),
    };
    match layout {
        FaceTextLayout::TextKey if title_shows => {
            let top = title_position == Alignment::Top;
            FaceTextRegions {
                value: if top {
                    band(READOUT_TITLE_TOP_END, 96)
                } else {
                    band(2, READOUT_TITLE_BOTTOM_START)
                },
                secondary: if top { band(80, 96) } else { band(58, 74) },
                ..text_key
            }
        }
        FaceTextLayout::TextKey => text_key,
        FaceTextLayout::Clock => FaceTextRegions {
            caption: text_key.caption,
            value: if !title_shows {
                TextBounds {
                    x: 0,
                    y: 0,
                    width: width.max(1),
                    height: height.max(1),
                }
            } else if title_position == Alignment::Top {
                band(READOUT_TITLE_TOP_END, 92)
            } else {
                band(8, READOUT_TITLE_BOTTOM_START)
            },
            secondary: text_key.secondary,
        },
        FaceTextLayout::WorldClock => {
            let content = if !title_shows {
                TextBounds {
                    x: 0,
                    y: 0,
                    width: width.max(1),
                    height: height.max(1),
                }
            } else if title_position == Alignment::Top {
                band(READOUT_TITLE_TOP_END, 92)
            } else {
                band(8, READOUT_TITLE_BOTTOM_START)
            };
            let radius = f64::from(content.width.min(content.height)) * 0.43;
            let centre_x = f64::from(width) / 2.0;
            let centre_y = f64::from(content.y) + f64::from(content.height) / 2.0;
            let region = |centre_y: f64, region_width: f64, region_height: f64| {
                let region_width = region_width.round().max(1.0) as u32;
                let region_height = region_height.round().max(1.0) as u32;
                TextBounds {
                    x: (centre_x - f64::from(region_width) / 2.0).round().max(0.0) as u32,
                    y: (centre_y - f64::from(region_height) / 2.0).round().max(0.0) as u32,
                    width: region_width,
                    height: region_height,
                }
            };
            FaceTextRegions {
                caption: region(
                    centre_y + radius * 0.55,
                    f64::from(content.width),
                    f64::from(content.height) * 0.10,
                ),
                value: region(
                    centre_y + radius * 0.05,
                    ((radius * 1.4).floor() - 4.0).max(1.0),
                    f64::from(content.height) * 0.22,
                ),
                secondary: text_key.secondary,
            }
        }
    }
}

fn face_text_regions_in(
    bounds: TextBounds,
    layout: FaceTextLayout,
    title_position: Alignment,
    title_shows: bool,
) -> FaceTextRegions {
    let mut regions = face_text_regions(
        bounds.width,
        bounds.height,
        layout,
        title_position,
        title_shows,
    );
    for region in [
        &mut regions.caption,
        &mut regions.value,
        &mut regions.secondary,
    ] {
        region.x = region.x.saturating_add(bounds.x);
        region.y = region.y.saturating_add(bounds.y);
    }
    regions
}

/// A caller-supplied, already zone-adjusted wall-clock value.
///
/// The renderer deliberately has no clock or time-zone database. Deckd maps
/// the face's selected zone to this value before entering its render worker.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FaceTime {
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    /// Calendar day, `1..=31`.
    pub day: u8,
    /// Monday = 0 through Sunday = 6.
    pub weekday: u8,
    /// Calendar month, `1..=12`, or 0 when the caller did not supply it.
    pub month: u8,
}

impl FaceTime {
    /// Constructs a bounded wall-clock value. Out-of-range fields are
    /// clamped so a provider bug cannot make rendering panic.
    #[must_use]
    pub const fn new(hour: u8, minute: u8, second: u8, day: u8, weekday: u8) -> Self {
        Self {
            hour: if hour > 23 { 23 } else { hour },
            minute: if minute > 59 { 59 } else { minute },
            second: if second > 59 { 59 } else { second },
            day: if day < 1 {
                1
            } else if day > 31 {
                31
            } else {
                day
            },
            weekday: if weekday > 6 { 6 } else { weekday },
            month: 0,
        }
    }

    /// The same value with its calendar month, `1..=12` (clamped). Faces
    /// that name the month (the Infobar date) need it.
    #[must_use]
    pub const fn with_month(self, month: u8) -> Self {
        Self {
            month: if month < 1 {
                1
            } else if month > 12 {
                12
            } else {
                month
            },
            ..self
        }
    }
}

/// The send-name separator the face font cannot draw.
const SEND_ARROW: char = '\u{2192}';

/// The horizontal space a vector send arrow takes in a line of `size` px:
/// one em, so its head reads as a point rather than a cross.
fn send_arrow_advance(size: u16) -> u32 {
    u32::from(size.max(6))
}

/// A rightward arrow from `left`, `advance` px wide, on the middle of the
/// capitals above `baseline`: a one-stroke shaft and a filled head.
fn draw_send_arrow(
    layer: &mut Raster,
    left: u32,
    advance: u32,
    baseline: u32,
    size: u16,
    colour: Color,
) -> Result<(), RenderError> {
    let size = f32::from(size.max(6));
    let stroke = (size / 12.0).round().max(1.0) as u32;
    let half_head = (size * 0.2).round().max(2.0) as u32;
    let head = half_head * 2;
    let centre = baseline.saturating_sub((size * 0.34).round() as u32);
    let ink = Rgba::new(colour.red, colour.green, colour.blue, 255);
    let shaft_left = left.saturating_add(1);
    let tip = left.saturating_add(advance.saturating_sub(2));
    let head_left = tip.saturating_sub(head);
    fill_rect(
        layer,
        shaft_left,
        centre.saturating_sub(stroke / 2),
        head_left.saturating_sub(shaft_left).saturating_add(1),
        stroke,
        ink,
    )?;
    // The head is a filled triangle: its base spans the rows
    // `centre - half_head` to `centre + half_head` at `head_left`, and it
    // narrows to its point one pixel past the column `head` px to the right,
    // on the middle of row `centre`.
    let (base, centre, half_head) = (
        f64::from(head_left),
        f64::from(centre),
        f64::from(half_head),
    );
    fill_polygon(
        layer,
        &[
            (base, centre - half_head),
            (base + f64::from(head) + 1.0, centre + 0.5),
            (base, centre + half_head + 1.0),
        ],
        ink,
    )
}

/// One line of face text in a box; see
/// [`Renderer::draw_face_text`].
#[derive(Clone, Copy, Debug)]
struct FaceText<'a> {
    text: &'a str,
    bounds: TextBounds,
    /// Pixel size of the font's em.
    size: u16,
    /// The smallest size tried before the line is elided.
    minimum_size: u16,
    colour: Color,
    /// The bundled face the line is drawn in.
    weight: FaceWeight,
    anchor: HorizontalAnchor,
    /// Centres the drawn ink (digits and capitals) instead of the line box.
    ink_centred: bool,
    halo: Option<FaceHalo>,
}

#[derive(Clone, Copy, Debug)]
struct FaceHalo {
    colour: Color,
    radius: u32,
}

impl<'a> FaceText<'a> {
    /// A semibold line at one exact size, elided when it does not fit: a
    /// name, label or secondary text.
    const fn new(
        text: &'a str,
        bounds: TextBounds,
        size: u16,
        colour: Color,
        anchor: HorizontalAnchor,
    ) -> Self {
        Self {
            text,
            bounds,
            size,
            minimum_size: size,
            colour,
            weight: FaceWeight::SemiBold,
            anchor,
            ink_centred: false,
            halo: None,
        }
    }

    const fn halo(mut self, colour: Option<Color>) -> Self {
        self.halo = match colour {
            Some(colour) => Some(FaceHalo {
                colour,
                radius: if self.size >= 18 { 2 } else { 1 },
            }),
            None => None,
        };
        self
    }

    /// Bold, with the line box centred: a title or a status word.
    const fn bold(mut self) -> Self {
        self.weight = FaceWeight::Bold;
        self
    }

    /// Bold, with its ink centred: a value or a status word.
    const fn value(mut self) -> Self {
        self.weight = FaceWeight::Bold;
        self.ink_centred = true;
        self
    }
}

/// Which end of a key label's ink its `x` names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LabelAnchor {
    Start,
    Middle,
    End,
}

/// One line of key-face text and its slot.
#[derive(Clone, Copy, Debug)]
struct KeyLabel<'a> {
    text: &'a str,
    /// Pixel size of the font's em.
    size: u16,
    /// The smallest size tried before the line is elided.
    minimum_size: u16,
    colour: Color,
    /// The bundled face the line is drawn in.
    weight: FaceWeight,
    x: u32,
    anchor: LabelAnchor,
    maximum_width: u32,
    centre_y: u32,
    /// Centres the drawn ink (digits and capitals) instead of the line box.
    ink_centred: bool,
    halo: Option<FaceHalo>,
}

/// The space between an icon box (or the send pair) and the name, and
/// between the name box and the value's ink, in segment pixels.
const NAME_ICON_GAP: f64 = 8.0;
const NAME_VALUE_GAP: f64 = 8.0;
/// A send pair's width: two 20 px icons and a 12 px arrow with 6 px either
/// side of it.
const SEND_PAIR_WIDTH: f64 = 64.0;
/// The first hot level step: the top three of 24.
const HOT_STEP: u8 = 21;
/// The share of an unavailable face's content kept over its ground: the
/// face is mixed 58 % towards it.
const UNAVAILABLE_KEEP: f64 = 0.42;

/// The Wheel card and Trigger strip segment.
const CARD_WIDTH: u32 = 200;
const CARD_HEIGHT: u32 = 100;
/// A Trigger column's caption box width and its centre row.
const TRIGGER_COLUMN: u32 = 56;
const TRIGGER_CAPTION_Y: u32 = 74;
/// A Trigger turn mark: its gap after the word and its size
/// (`faces/mock/trigger-strip-all-empty.png`).
const TURN_GAP: u32 = 3;
const TURN_WIDTH: u32 = 9;
const TURN_HEIGHT: u32 = 10;

/// The touch-strip geometry, given on the 200 × 100
/// segment and scaled to the face: x with its width, y with its height and
/// sizes with the smaller of the two. At 200 × 100 every value is exact.
#[derive(Clone, Copy, Debug)]
struct Strip {
    scale_x: f64,
    scale_y: f64,
    unit: f64,
}

impl Strip {
    fn new(width: u32, height: u32) -> Self {
        let scale_x = f64::from(width) / 200.0;
        let scale_y = f64::from(height) / 100.0;
        Self {
            scale_x,
            scale_y,
            unit: scale_x.min(scale_y),
        }
    }

    /// A segment x on the device pixel grid.
    fn x(self, x: f64) -> u32 {
        (x * self.scale_x).round().max(0.0) as u32
    }

    /// A segment y on the device pixel grid.
    fn y(self, y: f64) -> u32 {
        (y * self.scale_y).round().max(0.0) as u32
    }

    /// A segment point where it falls, for arcs and diagonals.
    fn point(self, x: f64, y: f64) -> (f64, f64) {
        (x * self.scale_x, y * self.scale_y)
    }

    /// A segment length: a radius or a stroke width.
    fn len(self, length: f64) -> f64 {
        length * self.unit
    }

    /// A segment side in whole device pixels, at least 1.
    fn side(self, side: f64) -> u32 {
        (side * self.unit).round().max(1.0) as u32
    }

    /// A text size in device pixels.
    fn size(self, size: u16) -> u16 {
        text_size(size, self.unit)
    }

    /// A segment box `(x, y, width, height)` whose four edges round to the
    /// grid, as `(left, top, width, height)`.
    fn rect(self, area: (f64, f64, f64, f64)) -> (u32, u32, u32, u32) {
        let (x, y, width, height) = area;
        let (left, top) = (self.x(x), self.y(y));
        let (right, bottom) = (self.x(x + width), self.y(y + height));
        (
            left,
            top,
            right.saturating_sub(left),
            bottom.saturating_sub(top),
        )
    }

    fn bounds(self, area: (f64, f64, f64, f64)) -> TextBounds {
        let (x, y, width, height) = self.rect(area);
        TextBounds {
            x,
            y,
            width,
            height,
        }
    }
}

/// The colours of a Volume face's name row: the channel icon, the send
/// pair, the name or title, and the mute slash when muted.
#[derive(Clone, Copy, Debug)]
struct RowColours {
    icon: Color,
    pair: Color,
    name: Color,
    slash: Option<Color>,
}

/// What identifies a Volume face's target on its name row: the channel's
/// (or a send source's) icon, a send's destination icon, and the target's
/// name, whose first letter stands in for a missing icon mask.
#[derive(Clone, Copy, Debug)]
struct Identity<'a> {
    icon: Option<&'a str>,
    destination: Option<&'a str>,
    name: &'a str,
}

/// The effective panel colour: the stored role for Plate and the default key
/// ground for Transparent.
fn dial_ground_colour(
    background: DialBackground,
    plate_colour: &str,
    palette: &KeyPalette,
) -> Color {
    if background == DialBackground::Plate {
        role_color(plate_colour, palette)
    } else {
        // A transparent dial's wall panel is part of the strip ground, not
        // its stored plate. Keeping this at the default key ground also makes
        // all later contrast and halo choices resolve against that panel.
        palette.key_surface
    }
}

/// Use a native action's default treatment when the state explicitly chose
/// Themed. Plate and Transparent share the flat drawing path.
fn dial_face_background(
    ground: &FaceGround<'_>,
    stored: DialBackground,
    default: DialBackground,
) -> DialBackground {
    match ground.background {
        SlotBackground::Legacy => stored,
        SlotBackground::Themed => default,
        SlotBackground::Plate(_)
        | SlotBackground::ThemedDial(_)
        | SlotBackground::Transparent(_) => DialBackground::Transparent,
    }
}

/// A dial face's ground: the opaque
/// plate with its 1 px edge at 12 % ink, or, for a transparent face over a
/// strip wall, the wall panel at the opacity `ground` gives it (45 % to 75 %),
/// which `ground` then resolves every later ink
/// against. Text still short at the cap is outlined by the face text path. A
/// transparent face without a wall draws no ground: the state ground beneath
/// it shows.
fn dial_ground(
    width: u32,
    height: u32,
    strip: Strip,
    background: DialBackground,
    plate: Color,
    palette: &KeyPalette,
    ground: &mut FaceGround<'_>,
) -> Result<Raster, RenderError> {
    if let Some(surface) = ground.flat_surface(palette) {
        return ground.ground(width, height, surface);
    }
    let mut image = Raster::filled(
        width,
        height,
        Rgba::new(plate.red, plate.green, plate.blue, 0),
    )?;
    if background == DialBackground::Plate {
        let edge = mix(palette.face_ink(plate), plate, 0.12);
        fill_round_box(&mut image, strip, (4.0, 4.0, 192.0, 92.0), 8.0, edge)?;
        fill_round_box(&mut image, strip, (5.0, 5.0, 190.0, 90.0), 7.0, plate)?;
    } else if ground.yields() {
        let (left, top, panel_width, panel_height) = strip.rect((4.0, 4.0, 192.0, 92.0));
        fill_rounded_rect(
            &mut image,
            left,
            top,
            panel_width,
            panel_height,
            strip.len(8.0),
            Rgba::new(plate.red, plate.green, plate.blue, ground.panel_alpha()),
        )?;
        // The ground samples the panel alone; the face draws over this copy.
        // clone: the ground keeps the panel layer the face then draws over.
        ground.lay_panel(image.clone());
    }
    Ok(image)
}

/// Fills a segment box with grid edges.
fn fill_box(
    raster: &mut Raster,
    strip: Strip,
    area: (f64, f64, f64, f64),
    colour: Color,
) -> Result<(), RenderError> {
    let (left, top, width, height) = strip.rect(area);
    fill_rect(raster, left, top, width, height, rgba(colour))
}

/// A one-pixel dashed square whose outside bounds are `side` pixels.
fn draw_dashed_square(
    raster: &mut Raster,
    left: u32,
    top: u32,
    side: u32,
    colour: Color,
) -> Result<(), RenderError> {
    let last = side.saturating_sub(1);
    let ink = rgba(colour);
    for offset in (0..side).step_by(8) {
        let length = side.saturating_sub(offset).min(4);
        fill_rect(raster, left + offset, top, length, 1, ink)?;
        fill_rect(raster, left + offset, top + last, length, 1, ink)?;
        fill_rect(raster, left, top + offset, 1, length, ink)?;
        fill_rect(raster, left + last, top + offset, 1, length, ink)?;
    }
    Ok(())
}

/// Fills a segment box with grid edges and corners of `radius`.
fn fill_round_box(
    raster: &mut Raster,
    strip: Strip,
    area: (f64, f64, f64, f64),
    radius: f64,
    colour: Color,
) -> Result<(), RenderError> {
    let (left, top, width, height) = strip.rect(area);
    fill_rounded_rect(
        raster,
        left,
        top,
        width,
        height,
        strip.len(radius),
        rgba(colour),
    )
}

/// The lit length of a V1 or V4 level meter from x 12, 176 px long:
/// `level` of 24 steps, rounded to the grid, in the role colour to step 21
/// and in `hot` above it. `track` is the meter's top, height and radius.
fn draw_meter_level(
    raster: &mut Raster,
    strip: Strip,
    level: u8,
    track: (f64, f64, f64),
    role: Color,
    hot: Color,
) -> Result<(), RenderError> {
    if level == 0 {
        return Ok(());
    }
    let (top, height, radius) = track;
    let lit = |steps: u8| 12.0 + (176.0 * f64::from(steps) / f64::from(LEVEL_STEPS)).round();
    let (end, hot_start) = (lit(level), lit(HOT_STEP));
    // With a hot part the role part runs `radius` under it, so the square
    // hot part covers the role part's rounded right end and the joint has
    // no notch of unlit track.
    let role_end = if end > hot_start {
        hot_start + radius
    } else {
        end
    };
    fill_round_box(
        raster,
        strip,
        (12.0, top, role_end - 12.0, height),
        radius,
        role,
    )?;
    if end > hot_start {
        fill_box(
            raster,
            strip,
            (hot_start, top, end - hot_start, height),
            hot,
        )?;
    }
    Ok(())
}

/// The 3 px mute slash across an icon box `(left, top, side)`, from 2.5 px
/// inside its bottom-left corner to 2.5 px inside its top-right.
fn draw_icon_slash(
    raster: &mut Raster,
    strip: Strip,
    icon: (f64, f64, f64),
    colour: Color,
) -> Result<(), RenderError> {
    let (left, top, side) = icon;
    stroke_line(
        raster,
        strip.point(left + 2.5, top + side - 2.5),
        strip.point(left + side - 2.5, top + 2.5),
        strip.len(3.0),
        rgba(colour),
    )
}

/// Scales every pixel's alpha by `keep`, so the layer lands `keep` of the
/// way from its ground to itself.
fn fade(raster: &mut Raster, keep: f64) {
    for pixel in raster.as_rgba8_mut().as_chunks_mut::<4>().0 {
        pixel[3] = (f64::from(pixel[3]) * keep).round().clamp(0.0, 255.0) as u8;
    }
}

/// The letters a face line keeps after elision.
fn kept_letters(line: &str) -> usize {
    line.trim_end_matches('…')
        .chars()
        .filter(|character| character.is_alphanumeric())
        .count()
}

/// The theme colour a face's stored colour role names: a dial's
/// `plateColour`, and its icon, level, time and date colours. An unknown
/// role reads as bright ink.
#[must_use]
pub fn role_color(role: &str, palette: &KeyPalette) -> Color {
    if let Some(role) = DeckColourRole::parse(role) {
        return deck_colour(role, palette);
    }
    match role {
        "accent" => palette.blue,
        "nav" => palette.surface,
        "ink" => palette.ink,
        _ => palette.foreground_bright,
    }
}

fn rgba(color: Color) -> Rgba {
    Rgba::new(color.red, color.green, color.blue, 255)
}

/// Shrinks a face whose ground is transparent: the resampling
/// runs on premultiplied pixels, so the colour stored under transparent
/// pixels does not tint the anti-aliased edges.
fn resize_transparent(raster: &Raster, width: u32, height: u32) -> Result<Raster, RenderError> {
    let mut premultiplied = raster.as_rgba8().to_vec();
    for pixel in premultiplied.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        for channel in pixel.iter_mut().take(3) {
            *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
        }
    }
    let premultiplied = Raster::from_rgba8(raster.width(), raster.height(), premultiplied)?;
    let mut shrunk = resize(&premultiplied, width, height)?;
    for pixel in shrunk.as_rgba8_mut().as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if alpha == 0 {
            continue;
        }
        for channel in pixel.iter_mut().take(3) {
            *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
        }
    }
    Ok(shrunk)
}

fn opaque(width: u32, height: u32, color: Color) -> Result<Raster, RenderError> {
    Ok(Raster::filled(width, height, rgba(color))?)
}

/// The Deck Key band and dither row painted in `colour` (M3 live). The
/// dither lies between `inset` px from either side, where the live outline
/// runs: a block that would end within 2 px of the right inset is widened
/// to it, and a remainder under 2 px is dropped, so no block or gap is
/// under 2 px.
fn draw_colour_key_band(raster: &mut Raster, colour: Color, inset: u32) -> Result<(), RenderError> {
    let size = raster.width();
    let band_top = size.saturating_mul(120) / 144;
    let dither_top = size.saturating_mul(114) / 144;
    let block = (size.saturating_mul(6) / 144).max(2);
    let step = (size.saturating_mul(12) / 144).max(block + 2);
    fill_rect(
        raster,
        0,
        band_top,
        size,
        size.saturating_sub(band_top),
        rgba(colour),
    )?;
    let right = size.saturating_sub(inset);
    let mut x = inset;
    while x < right {
        let mut width = block.min(right - x);
        if width < 2 {
            break;
        }
        let rest = right - x - width;
        if rest > 0 && rest < 2 {
            width += rest;
        }
        fill_rect(
            raster,
            x,
            dither_top,
            width,
            band_top.saturating_sub(dither_top),
            rgba(colour),
        )?;
        x = x.saturating_add(step);
    }
    Ok(())
}

/// The arrow of an M3 send's corner mark: a shaft `thickness` px thick on
/// the row centred at `centre`, from `left`, and a filled triangular head,
/// `length` px in all.
fn draw_pair_arrow(
    raster: &mut Raster,
    left: u32,
    length: u32,
    centre: f64,
    thickness: u32,
    colour: Color,
) -> Result<(), RenderError> {
    let head = (f64::from(length) * 0.45).round().max(3.0) as u32;
    let shaft = length.saturating_sub(head);
    let top = (centre - f64::from(thickness) / 2.0).round().max(0.0) as u32;
    fill_rect(raster, left, top, shaft, thickness, rgba(colour))?;
    let base = f64::from(left + shaft);
    let half = (f64::from(thickness) + 4.0).max(f64::from(length) * 0.6) / 2.0;
    fill_polygon(
        raster,
        &[
            (base, centre - half),
            (f64::from(left + length), centre),
            (base, centre + half),
        ],
        rgba(colour),
    )
}

/// K1's fill length in px of a `width` px bar: never 1 px (a fill under
/// 2 px is drawn 2 px wide), and never leaving a sliver of track under
/// 2 px before the bar's end or before the Set tick at `tick` px.
fn bar_fill(filled: u32, width: u32, tick: Option<u32>) -> u32 {
    let mut filled = match filled {
        0 => 0,
        1 => 2,
        filled => filled.min(width),
    };
    for end in tick.into_iter().chain([width]) {
        if filled < end && end - filled < 2 {
            filled = end;
        }
    }
    filled
}

fn finite_clamp(value: f64, minimum: f64, maximum: f64) -> f64 {
    if value.is_finite() {
        value.clamp(minimum, maximum)
    } else {
        minimum
    }
}

/// A key face's text size: `large` px at 144 px keys, `compact`
/// px at 72 px keys, scaled by S/144 above 80 px and by S/72 at 80 px and
/// below. Above 80 px it never falls below its 80 px size, so the text never
/// shrinks as the key grows.
fn key_text_size(side: u32, large: u32, compact: u32) -> u16 {
    let floor = scaled(compact, 80.0 / 72.0);
    let pixels = if side <= 80 {
        scaled(compact, f64::from(side) / 72.0)
    } else {
        scaled(large, f64::from(side) / 144.0).max(floor)
    };
    u16::try_from(pixels).unwrap_or(u16::MAX)
}

/// A face's design text size scaled with the face, never below 6 px.
fn text_size(size: u16, scale: f64) -> u16 {
    (f64::from(size) * scale).round().clamp(6.0, 64.0) as u16
}

/// Cap one face-owned title size with the stored Appearance Size. The
/// longstanding default 18 means `Auto` and preserves the face exactly.
fn capped_title_size(size: u16, cap: u16) -> u16 {
    if cap == 18 {
        size
    } else {
        size.min((f64::from(cap) * 1.5).round() as u16)
    }
}

/// The native face's own title size at one device geometry. `None` means the
/// face has no title at that size, so Appearance Size is disabled. Stored 18
/// remains the `Auto` sentinel even where this size is larger.
#[must_use]
pub fn native_title_size(face: &NativeFace, width: u32, height: u32) -> Option<u16> {
    let side = width.min(height);
    let unit = f64::from(side) / 144.0;
    let compact = side <= 80;
    let sized = |value| u16::try_from(scaled(value, unit)).unwrap_or(u16::MAX);
    match face {
        NativeFace::GaugeKey(_) => Some(if compact { 10 } else { sized(16) }),
        NativeFace::Clock(_) | NativeFace::WorldClock(_) => {
            Some(u16::try_from(clock_secondary_cap(width, height)).unwrap_or(u16::MAX))
        }
        NativeFace::MuteKey { .. } => (!compact).then(|| sized(13)),
        NativeFace::VolumeKey { .. } => (!compact).then(|| sized(12)),
        NativeFace::SoundKey { .. } => Some(if compact { 9 } else { sized(15) }),
        NativeFace::VolumeDial(_) | NativeFace::LevelDial(_) => {
            Some(Strip::new(width, height).size(16))
        }
        NativeFace::Text { .. }
        | NativeFace::TimerKey(_)
        | NativeFace::Multimedia(_)
        | NativeFace::MutePreview { .. }
        | NativeFace::GlyphKey { .. }
        | NativeFace::Infobar(_) => None,
    }
}

/// M3's status word: `UNAVAILABLE`, `MUTED` or `LIVE`.
const fn mute_word(muted: bool, available: bool) -> &'static str {
    if !available {
        "UNAVAILABLE"
    } else if muted {
        "MUTED"
    } else {
        "LIVE"
    }
}

/// K1's value: `UNAVAILABLE`, `MUTED`, or the volume as a whole
/// percentage.
fn volume_value(volume: f64, muted: bool, available: bool) -> String {
    if !available {
        String::from("UNAVAILABLE")
    } else if muted {
        String::from("MUTED")
    } else {
        format!(
            "{}%",
            (finite_clamp(volume, 0.0, 1.0) * 100.0).round() as u8
        )
    }
}

fn volume_key_value(readout: &str, volume: f64, muted: bool, available: bool) -> Cow<'_, str> {
    if available && !muted && readout.starts_with(['+', '-', '=']) {
        Cow::Borrowed(readout)
    } else {
        Cow::Owned(volume_value(volume, muted, available))
    }
}

/// Whether a native key face yields to an authored chosen image.
pub(super) const fn supports_chosen_key_image(face: &NativeFace) -> bool {
    matches!(
        face,
        NativeFace::GaugeKey(_)
            | NativeFace::Clock(_)
            | NativeFace::WorldClock(_)
            | NativeFace::MuteKey { .. }
            | NativeFace::MutePreview { .. }
            | NativeFace::VolumeKey { .. }
            | NativeFace::SoundKey { .. }
    )
}

pub(super) fn chosen_key_title<'a>(face: &'a NativeFace, title: &'a str) -> Cow<'a, str> {
    if !title.is_empty() {
        return Cow::Borrowed(title);
    }
    match face {
        NativeFace::GaugeKey(face) => Cow::Borrowed(&face.title),
        NativeFace::Clock(face) => Cow::Borrowed(&face.label),
        NativeFace::WorldClock(face) => Cow::Borrowed(&face.label),
        NativeFace::SoundKey { name, .. } => Cow::Borrowed(name),
        _ => Cow::Borrowed(""),
    }
}

pub(super) struct ChosenKeyStatus<'a> {
    pub(super) text: Cow<'a, str>,
    pub(super) hide_colons: bool,
}

pub(super) fn chosen_key_status<'a>(
    face: &'a NativeFace,
    readout: &'a str,
    time: Option<FaceTime>,
) -> Result<ChosenKeyStatus<'a>, RenderError> {
    let (text, hide_colons) = match face {
        NativeFace::Clock(face) => {
            let segments = matches!(face.design.as_str(), "seg7-rounded" | "dots");
            let parts = TimeParts::new(
                time.ok_or(RenderError::FaceTimeRequired)?,
                face,
                face.strip_colons && segments,
            );
            (Cow::Owned(parts.readout()), parts.colon == ColonState::Off)
        }
        NativeFace::WorldClock(face) => (
            Cow::Owned(
                TimeParts::world(
                    time.ok_or(RenderError::FaceTimeRequired)?,
                    face.hour12,
                    face.long_time,
                )
                .readout(),
            ),
            false,
        ),
        NativeFace::MuteKey {
            muted, available, ..
        } => (Cow::Borrowed(mute_word(*muted, *available)), false),
        NativeFace::VolumeKey {
            volume,
            muted,
            available,
            ..
        } => (
            volume_key_value(readout, *volume, *muted, *available),
            false,
        ),
        NativeFace::GaugeKey(face) => (
            Cow::Borrowed(if face.available {
                face.reading.as_str()
            } else {
                face.band.as_str()
            }),
            false,
        ),
        _ => (Cow::Borrowed(""), false),
    };
    Ok(ChosenKeyStatus { text, hide_colons })
}

fn scaled(value: u32, scale: f64) -> u32 {
    (f64::from(value) * scale).round().max(1.0) as u32
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::DrawnText;
