//! The Neo Infobar faces.
//!
//! One face draws the components of the built-in "Clock and pages" action
//! in one of five styles. The layout is design-led: the time at
//! the left, the page name, the date and the indicator at the right, inside
//! the window's insets; the dot-matrix style centres the time
//! and use the indicator only. Every colour is a palette role of the skin
//! so the Terminal style, the desktop-flavoured one, follows
//! the live theme like the others.
//!
//! - `tests`: Infobar appearance, geometry and timing tests.
//! - `layout`: Safe-area clipping and placement of text tiles.

use std::sync::Arc;

use myxstream_actions::presentation::{ClockFace, InfobarFace, InfobarStyle, PageIndicator};
use myxstream_artwork::{ArtworkPalette, ArtworkRole, KeyPalette, Raster, Rgba, deck_colour};
use myxstream_core::skin::Color;
use myxstream_core::values::DeckColourRole;
use sha2::{Digest, Sha256};

use super::{
    ClockInk, ClockWeight, FaceTime, INFOBAR_SUPERSAMPLE, TimeParts, composite, draw_analog,
    fit_time_tile, hcat_tiles, mix, opaque, render_clock_text_tile_in, resize, rgba,
    working_stroke,
};
use crate::composition::ground::{GLYPH_TARGET, TEXT_TARGET};
use crate::composition::shapes::{fill_disc, fill_rect, sweep_square};
use crate::{
    FontFamily, RenderError, Renderer,
    composition::{ComposeInput, GlyphCacheKey, SlotImage, SlotStyle},
};

/// The window's design height: every length below is in native pixels of
/// a 58 px high window and scales with the height it is drawn at.
const DESIGN_HEIGHT: f64 = 58.0;
/// Side and top/bottom insets: the window's safe area.
/// The physical Neo's bezel hides about 1-2 px at the left, 2-3 px at the
/// right and 1 px at the top and bottom of the 248 × 58 window, and the
/// window's corners are rounded with a radius of about 5 px (measured on the
/// device). Every mark, text and rule stays inside these
/// insets, which also clear the corners; only the ground paints the rest.
const INSET_X: f64 = 13.0;
const INSET_Y: f64 = 6.0;
/// Digit heights of the time: the sans styles, the analogue's digital
/// time beside the dial, and the Terminal's monospace row.
const TIME_HEIGHT: f64 = 30.0;
const ANALOGUE_TIME_HEIGHT: f64 = 24.0;
const TERMINAL_TIME_HEIGHT: f64 = 16.0;
const TERMINAL_SECONDS_HEIGHT: f64 = 10.0;
/// Cap heights of the right-hand lines.
const PRIMARY_CAP: f64 = 8.5;
const SECONDARY_CAP: f64 = 7.5;
const TERMINAL_CAP: f64 = 8.5;
/// Gap between the time and the right-hand block, and between lines.
const BLOCK_GAP: f64 = 10.0;
const LINE_GAP: f64 = 5.0;
/// The right-hand block's widest share of the window.
const SIDE_SHARE: f64 = 0.42;
/// Pips: diameter and gap.
const PIP: f64 = 6.0;
const PIP_GAP: f64 = 4.0;
/// The Terminal progress rule's thickness.
const RULE: f64 = 2.0;
/// How far the date and page-name ink is mixed towards the ground for
/// the dim foreground role.
/// How far the foreground is mixed towards the ground for unlit marks:
/// the other pips, the dial disc and the progress rule's track.
const GHOST: f64 = 0.2;
/// A page name longer than this many glyphs is cut before rasterising.
const TEXT_LIMIT: usize = 256;

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The page an Infobar face describes: its display name (the stored name,
/// or "Page N" by position) and its position among the profile's
/// pages. deckd supplies it at composition time, so a page move redraws
/// the bar without a provider round trip.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InfobarPage<'a> {
    /// The display name.
    pub name: &'a str,
    /// The 1-based position; 0 when there is no page.
    pub position: usize,
    /// How many pages the profile has; 0 when there is no page.
    pub count: usize,
}

/// The skin colours an Infobar face and the touch points use, resolved
/// once from the deck's key palette and its artwork palette.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InfobarPalette {
    background: Color,
    foreground_bright: Color,
    accent: Color,
    dim: Color,
    ghost: Color,
    /// The deck palette, which resolves a role used as ink over its ground.
    keys: KeyPalette,
}

impl InfobarPalette {
    /// Resolves the roles from the skin: the artwork roles where the skin
    /// has them (accent, dim, bright foreground, the warm colours), the key
    /// palette for the rest, and the window ground of the Neo bar.
    #[must_use]
    pub fn new(keys: &KeyPalette, art: &ArtworkPalette) -> Self {
        let pick = |role, fallback| art.color(role).unwrap_or(fallback);
        let background = keys.background_deep;
        let foreground = pick(ArtworkRole::Foreground, keys.foreground_bright);
        Self {
            background,
            foreground_bright: pick(ArtworkRole::ForegroundBright, keys.foreground_bright),
            accent: pick(ArtworkRole::Accent, keys.cyan),
            dim: pick(ArtworkRole::Dim, keys.surface),
            ghost: mix(foreground, background, GHOST),
            keys: *keys,
        }
    }

    /// The colour of a palette role;
    /// an unknown role reads as the bright foreground.
    #[must_use]
    pub fn role(&self, role: &str) -> Color {
        if let Some(role) = DeckColourRole::parse(role) {
            return deck_colour(role, &self.keys);
        }
        match role {
            "accent" => self.accent,
            "dim" => self.dim,
            _ => self.foreground_bright,
        }
    }

    /// `colour`, a theme role, used as ink over `grounds` at `target`: 4.5:1
    /// for text, 3:1 for a glyph;
    /// kept when it reaches the target, else toned hue-preserving, else
    /// the face ink. The Infobar's colours are all theme roles; none is
    /// authored.
    fn role_over(&self, colour: Color, grounds: &[Color], target: f64) -> Color {
        self.keys.face_role_for(colour, grounds, target)
    }

    /// The named role used as ink on the window ground at `target`.
    fn role_ink(&self, role: &str, target: f64) -> Color {
        self.role_over(self.role(role), &[self.background], target)
    }

    /// The window ground.
    #[must_use]
    pub const fn background(&self) -> Color {
        self.background
    }

    /// The colour of unlit marks: the other pips, the dial disc, the
    /// progress rule's track and (at half strength) unlit segments.
    #[must_use]
    pub const fn ghost(&self) -> Color {
        self.ghost
    }
}

/// The colour of both Neo touch points: the face's touch tint,
/// scaled to 35 % per channel when the profile has one page. Without a face
/// (a provider fault) the accent rule applies before the same
/// one-page scaling.
#[must_use]
pub fn infobar_touch_tint(
    face: Option<&InfobarFace>,
    pages: usize,
    palette: &InfobarPalette,
) -> Color {
    let tint = face.map_or(palette.accent, |face| palette.role(&face.touch_tint));
    if pages <= 1 {
        Color::from_channels(
            one_page_channel(tint.red),
            one_page_channel(tint.green),
            one_page_channel(tint.blue),
        )
    } else {
        tint
    }
}

const fn one_page_channel(channel: u8) -> u8 {
    channel / 20 * 7 + (channel % 20 * 7 + 10) / 20
}

impl Renderer {
    /// Draw the ordinary unavailable readout over the window ground.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid dimensions or text composition.
    pub fn render_infobar_diagnostic(
        &self,
        size: [u16; 2],
        caption: &str,
        palette: &InfobarPalette,
    ) -> Result<Raster, RenderError> {
        let input = ComposeInput {
            state_image: SlotImage::None,
            title: "",
            readout: caption,
            image: SlotImage::None,
            style: SlotStyle {
                background_color: Some(palette.background),
                ..SlotStyle::default()
            },
            palette: &palette.keys,
        };
        self.compose_key_rect(u32::from(size[0]), u32::from(size[1]), &input)
    }

    /// Renders one Infobar face at `width` × `height` (248 × 58 on the
    /// Neo). A cache hit hashes the render inputs and returns an owned
    /// copy of the cached pixels without repeating layout and drawing.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid dimensions or text composition.
    pub fn render_infobar(
        &self,
        width: u32,
        height: u32,
        face: &InfobarFace,
        page: InfobarPage<'_>,
        now: FaceTime,
        palette: &InfobarPalette,
    ) -> Result<Raster, RenderError> {
        let now = visible_time(face, now);
        let key = cache_key(width, height, face, page, now, palette);
        {
            let mut cache = self.glyphs.lock().map_err(|_| RenderError::Cache)?;
            if let Some(raster) = cache.get(&key) {
                // clone: the caller owns its raster after the cache lock is released.
                return Ok(raster.as_ref().clone());
            }
        }
        let mut raster = self.compose_infobar(width, height, face, page, now, palette)?;
        clip_to_safe_area(&mut raster, palette.background)?;
        let raster = Arc::new(raster);
        let bytes = raster.as_rgba8().len();
        // clone: cache and caller retain independent handles to immutable pixels.
        let result = raster.as_ref().clone();
        let mut cache = self.glyphs.lock().map_err(|_| RenderError::Cache)?;
        cache.put(key, raster, bytes);
        Ok(result)
    }
}

impl Renderer {
    /// The face drawn on the supersampled working raster and scaled to the
    /// window, before the safe-area clip.
    fn compose_infobar(
        &self,
        width: u32,
        height: u32,
        face: &InfobarFace,
        page: InfobarPage<'_>,
        now: FaceTime,
        palette: &InfobarPalette,
    ) -> Result<Raster, RenderError> {
        let working_width = width
            .checked_mul(INFOBAR_SUPERSAMPLE)
            .ok_or(RenderError::ImageTooLarge)?;
        let working_height = height
            .checked_mul(INFOBAR_SUPERSAMPLE)
            .ok_or(RenderError::ImageTooLarge)?;
        let mut working = opaque(working_width, working_height, palette.background)?;
        let canvas = Canvas {
            renderer: self,
            face,
            page,
            now,
            palette,
            unit: f64::from(working_height) / DESIGN_HEIGHT,
        };
        match face.style {
            InfobarStyle::Digital | InfobarStyle::Thin => canvas.digital(&mut working)?,
            InfobarStyle::Dots => canvas.segments(&mut working)?,
            InfobarStyle::Analogue => canvas.analogue(&mut working)?,
            InfobarStyle::Terminal => canvas.terminal(&mut working)?,
        }
        resize(&working, width, height)
    }
}

/// Drops the clock fields a face does not show, so equal pictures share
/// one cache entry (and one fingerprint) for the whole minute.
fn visible_time(face: &InfobarFace, now: FaceTime) -> FaceTime {
    let dated = face.show_date && face.style.shows_date();
    let (hour, minute) = if face.show_time {
        (now.hour, now.minute)
    } else {
        (0, 0)
    };
    let second = if face.show_time && face.show_seconds {
        now.second
    } else {
        0
    };
    let (day, weekday, month) = if dated {
        (now.day, now.weekday, now.month)
    } else {
        (1, 0, 0)
    };
    let time = FaceTime::new(hour, minute, second, day, weekday);
    if month == 0 {
        time
    } else {
        time.with_month(month)
    }
}

fn cache_key(
    width: u32,
    height: u32,
    face: &InfobarFace,
    page: InfobarPage<'_>,
    now: FaceTime,
    palette: &InfobarPalette,
) -> GlyphCacheKey {
    let mut digest = Sha256::new();
    digest.update(b"infobar-face-v1\0");
    digest.update(width.to_be_bytes());
    digest.update(height.to_be_bytes());
    digest.update(
        format!(
            "{face:?}\0{}\0{}\0{now:?}\0{palette:?}",
            page.position, page.count
        )
        .as_bytes(),
    );
    digest.update(page.name.as_bytes());
    GlyphCacheKey(digest.finalize().into())
}

/// One face being drawn on the supersampled working raster.
struct Canvas<'a> {
    renderer: &'a Renderer,
    face: &'a InfobarFace,
    page: InfobarPage<'a>,
    now: FaceTime,
    palette: &'a InfobarPalette,
    /// Working pixels per design pixel.
    unit: f64,
}

/// Where a tile sits on its row.
#[derive(Clone, Copy)]
enum Anchor {
    Start,
    Centre,
}

impl Canvas<'_> {
    fn px(&self, design: f64) -> u32 {
        (design * self.unit).round().max(1.0) as u32
    }

    /// The time role as text.
    fn time_colour(&self) -> Color {
        self.palette.role_ink(&self.face.time_colour, TEXT_TARGET)
    }

    /// The time role as the analogue dial's hands and ticks: glyphs on the
    /// dial's ghost disc.
    fn dial_time(&self) -> Color {
        let disc = self.palette.ghost;
        self.palette.role_over(
            self.palette.role(&self.face.time_colour),
            &[disc],
            GLYPH_TARGET,
        )
    }

    /// The red second hand on the dial's ghost disc: a glyph.
    fn dial_seconds(&self) -> Color {
        let disc = self.palette.ghost;
        self.palette
            .role_over(self.palette.role("red"), &[disc], GLYPH_TARGET)
    }

    /// The accent drawn as a mark (the current pip, the Terminal chevron)
    /// on the window ground: a glyph.
    fn accent_mark(&self) -> Color {
        self.palette.role_ink("accent", GLYPH_TARGET)
    }

    /// The date role, the page lines and the count: text.
    fn text_colour(&self) -> Color {
        self.palette.role_ink(&self.face.date_colour, TEXT_TARGET)
    }

    fn ink(&self) -> ClockInk {
        ClockInk {
            time: self.time_colour(),
            date: self.text_colour(),
            caption: self.text_colour(),
            // The segment tiles draw unlit segments half-way between this
            // and the ground.
            face: self.palette.ghost,
            background: self.palette.background,
            time_halo: None,
            date_halo: None,
        }
    }

    /// The key clock's options that the shared time tiles read.
    fn clock(&self, design: &str) -> ClockFace {
        ClockFace {
            timer_done: false,
            background: myxstream_actions::presentation::DialBackground::Transparent,
            plate_colour: String::from("key_ground"),
            design: String::from(design),
            zone: None,
            label: String::new(),
            timer: None,
            show_date: false,
            show_seconds: self.face.show_seconds,
            show_face: true,
            flash_colons: false,
            strip_colons: false,
            show_weekday: false,
            hour12: !self.face.hour24,
            // The shared tiles take their ink from `ClockInk`.
            time_colour: String::new(),
            date_colour: String::new(),
            face_colour: String::from("surface_2"),
        }
    }

    fn page_shown(&self) -> bool {
        self.page.count > 0 && self.page.position > 0
    }

    fn date_shown(&self) -> bool {
        self.face.show_date && self.face.style.shows_date()
    }

    /// `Wed 22 Oct` (the month only when the clock supplied it).
    fn date_line(&self) -> String {
        let weekday = WEEKDAYS
            .get(usize::from(self.now.weekday))
            .copied()
            .unwrap_or("Sun");
        match MONTHS.get(usize::from(self.now.month).wrapping_sub(1)) {
            Some(month) => format!("{weekday} {} {month}", self.now.day),
            None => format!("{weekday} {}", self.now.day),
        }
    }

    fn count_line(&self) -> String {
        format!("{} of {}", self.page.position, self.page.count)
    }

    /// Whether pips fit in `width` working pixels.
    fn pips_fit(&self, width: u32) -> bool {
        let needed = self.page.count as f64 * (PIP + PIP_GAP) - PIP_GAP;
        needed * self.unit <= f64::from(width)
    }

    fn text(
        &self,
        family: FontFamily,
        text: &str,
        cap: f64,
        colour: Color,
        weight: ClockWeight,
        maximum_width: u32,
    ) -> Result<Option<Raster>, RenderError> {
        fitted_text(
            self.renderer,
            family,
            text,
            cap * self.unit,
            colour,
            weight,
            maximum_width,
        )
    }

    fn time_tile(
        &self,
        design: &str,
        height: f64,
        maximum_width: u32,
        maximum_height: u32,
    ) -> Result<Raster, RenderError> {
        let options = self.clock(design);
        let parts = TimeParts::new(self.now, &options, false);
        let initial = self.px(height).min(maximum_height.max(1));
        fit_time_tile(
            self.renderer,
            design,
            &parts,
            maximum_width.max(1),
            maximum_height.max(1),
            initial,
            self.ink(),
            false,
            false,
        )
    }

    /// The right-hand block: page name, date and count lines, then the
    /// pips. `None` when it holds nothing.
    fn side_block(&self, maximum_width: u32) -> Result<Option<Raster>, RenderError> {
        let pips = self.face.page_indicator == PageIndicator::Pips
            && self.page_shown()
            && self.pips_fit(maximum_width);
        let count = self.page_shown()
            && (self.face.page_indicator == PageIndicator::Count
                || (self.face.page_indicator == PageIndicator::Pips && !pips));
        let mut lines = Vec::with_capacity(3);
        if self.face.show_page_name && self.page_shown() {
            lines.push(self.page.name.to_owned());
        }
        if self.date_shown() {
            lines.push(self.date_line());
        }
        if count {
            lines.push(self.count_line());
        }
        // Two text lines and the pips, or three lines, fill the height.
        lines.truncate(if pips { 2 } else { 3 });
        // The first line is bold in the bright foreground,
        // the lines under it in the date colour.
        let mut tiles = Vec::with_capacity(lines.len() + 1);
        for (index, line) in lines.iter().enumerate() {
            let (cap, weight, colour) = if index == 0 {
                (
                    PRIMARY_CAP,
                    ClockWeight::Heavy,
                    self.palette.foreground_bright,
                )
            } else {
                (SECONDARY_CAP, ClockWeight::Regular, self.text_colour())
            };
            if let Some(tile) =
                self.text(FontFamily::Sans, line, cap, colour, weight, maximum_width)?
            {
                tiles.push(tile);
            }
        }
        let pip_row = pips.then(|| self.pip_row()).transpose()?;
        if tiles.is_empty() && pip_row.is_none() {
            return Ok(None);
        }
        let width = tiles
            .iter()
            .chain(pip_row.iter())
            .map(Raster::width)
            .max()
            .unwrap_or(1);
        let gap = self.px(LINE_GAP);
        let text_height = tiles
            .iter()
            .map(Raster::height)
            .fold(0_u32, u32::saturating_add)
            .saturating_add(gap.saturating_mul(tiles.len().saturating_sub(1) as u32));
        // With pips the text hangs from the top and the pips sit on the
        // bottom inset; without them the lines are centred as one stack.
        let full = self.px(DESIGN_HEIGHT - INSET_Y * 2.0);
        let height = if pip_row.is_some() {
            full
        } else {
            text_height.max(1)
        };
        let mut block = Raster::filled(width, height, Rgba::new(0, 0, 0, 0))?;
        let mut y = if pip_row.is_some() { self.px(2.0) } else { 0 };
        for tile in &tiles {
            composite(
                &mut block,
                tile,
                i64::from(width.saturating_sub(tile.width())),
                i64::from(y),
            )?;
            y = y.saturating_add(tile.height()).saturating_add(gap);
        }
        if let Some(row) = pip_row {
            composite(
                &mut block,
                &row,
                i64::from(width.saturating_sub(row.width())),
                i64::from(height.saturating_sub(row.height())),
            )?;
        }
        Ok(Some(block))
    }

    /// One pip per page, the current one in the accent.
    fn pip_row(&self) -> Result<Raster, RenderError> {
        let diameter = PIP * self.unit;
        let step = (PIP + PIP_GAP) * self.unit;
        let count = self.page.count;
        let width = (step * count as f64 - PIP_GAP * self.unit).ceil().max(1.0) as u32;
        let mut row = Raster::filled(
            width,
            diameter.ceil().max(1.0) as u32,
            Rgba::new(0, 0, 0, 0),
        )?;
        for index in 0..count {
            let colour = if index + 1 == self.page.position {
                self.accent_mark()
            } else {
                self.palette.ghost
            };
            fill_disc(
                &mut row,
                (step * index as f64 + diameter / 2.0, diameter / 2.0),
                diameter / 2.0,
                rgba(colour),
            )?;
        }
        Ok(row)
    }

    /// The time at the left and the block at the right; the time alone is
    /// centred (Digital and Digital Thin).
    fn digital(&self, image: &mut Raster) -> Result<(), RenderError> {
        let design = if self.face.style == InfobarStyle::Thin {
            "thin"
        } else {
            "default"
        };
        let inset_x = self.px(INSET_X);
        let inner = image.width().saturating_sub(inset_x * 2);
        let side = self.side_block((f64::from(inner) * SIDE_SHARE) as u32)?;
        let side_width = side
            .as_ref()
            .map_or(0, |side| side.width().saturating_add(self.px(BLOCK_GAP)));
        if self.face.show_time {
            let tile = self.time_tile(
                design,
                TIME_HEIGHT,
                inner.saturating_sub(side_width),
                self.px(DESIGN_HEIGHT - INSET_Y * 2.0),
            )?;
            let anchor = if side.is_some() {
                Anchor::Start
            } else {
                Anchor::Centre
            };
            place_row(image, &tile, inset_x, inner, anchor)?;
        }
        if let Some(side) = side {
            place_side(image, &side, inset_x, self.px(INSET_Y))?;
        }
        Ok(())
    }

    /// The dot-matrix style: the time centred, the indicator under it.
    fn segments(&self, image: &mut Raster) -> Result<(), RenderError> {
        let design = "dots";
        let inset_x = self.px(INSET_X);
        let inset_y = self.px(INSET_Y);
        let inner = image.width().saturating_sub(inset_x * 2);
        let indicator = self.indicator_row(inner)?;
        let reserved = indicator
            .as_ref()
            .map_or(0, |row| row.height().saturating_add(self.px(LINE_GAP)));
        let box_height = image
            .height()
            .saturating_sub(inset_y * 2)
            .saturating_sub(reserved);
        if self.face.show_time {
            let tile = self.time_tile(design, DESIGN_HEIGHT, inner, box_height)?;
            let x = inset_x + inner.saturating_sub(tile.width()) / 2;
            let y = inset_y + box_height.saturating_sub(tile.height()) / 2;
            composite(image, &tile, i64::from(x), i64::from(y))?;
        }
        if let Some(row) = indicator {
            let x = inset_x + inner.saturating_sub(row.width()) / 2;
            let y = if self.face.show_time {
                image
                    .height()
                    .saturating_sub(inset_y)
                    .saturating_sub(row.height())
            } else {
                image.height().saturating_sub(row.height()) / 2
            };
            composite(image, &row, i64::from(x), i64::from(y))?;
        }
        Ok(())
    }

    /// The indicator alone: pips, or `N of M` where pips are chosen but do
    /// not fit, or the count.
    fn indicator_row(&self, maximum_width: u32) -> Result<Option<Raster>, RenderError> {
        if !self.page_shown() {
            return Ok(None);
        }
        match self.face.page_indicator {
            PageIndicator::None => Ok(None),
            PageIndicator::Pips if self.pips_fit(maximum_width) => self.pip_row().map(Some),
            PageIndicator::Pips | PageIndicator::Count => self.text(
                FontFamily::Sans,
                &self.count_line(),
                SECONDARY_CAP,
                self.text_colour(),
                ClockWeight::Regular,
                maximum_width,
            ),
        }
    }

    /// A dial at the left, the digital time beside it and the block at
    /// the right.
    fn analogue(&self, image: &mut Raster) -> Result<(), RenderError> {
        let inset_x = self.px(INSET_X);
        let inset_y = self.px(INSET_Y);
        let inner = image.width().saturating_sub(inset_x * 2);
        let side = self.side_block((f64::from(inner) * SIDE_SHARE) as u32)?;
        let side_width = side
            .as_ref()
            .map_or(0, |side| side.width().saturating_add(self.px(BLOCK_GAP)));
        if self.face.show_time {
            let radius = f64::from(image.height().saturating_sub(inset_y * 2)) / 2.0;
            let cx = f64::from(inset_x) + radius;
            let cy = f64::from(image.height()) / 2.0;
            let options = self.clock("classic");
            draw_analog(
                image,
                "classic",
                self.now,
                &options,
                cx,
                cy,
                radius,
                self.dial_time(),
                self.palette.ghost,
                self.dial_seconds(),
                self.palette.background,
                false,
            )?;
            let left = inset_x
                .saturating_add((radius * 2.0) as u32)
                .saturating_add(self.px(BLOCK_GAP));
            let room = (inset_x + inner)
                .saturating_sub(left)
                .saturating_sub(side_width);
            if room > self.px(ANALOGUE_TIME_HEIGHT * 2.0) {
                let tile = self.time_tile(
                    "default",
                    ANALOGUE_TIME_HEIGHT,
                    room,
                    self.px(ANALOGUE_TIME_HEIGHT),
                )?;
                place_row(image, &tile, left, room, Anchor::Start)?;
            }
        }
        if let Some(side) = side {
            place_side(image, &side, inset_x, inset_y)?;
        }
        Ok(())
    }

    /// The desktop-flavoured style: monospace, an accent chevron before
    /// the time, the page in lower case with its number in the accent at
    /// the right, and a progress rule for the pips.
    #[expect(
        clippy::too_many_lines,
        reason = "the Terminal style is one row, one block and one rule composed in order"
    )]
    fn terminal(&self, image: &mut Raster) -> Result<(), RenderError> {
        let inset_x = self.px(INSET_X);
        let inset_y = self.px(INSET_Y);
        let inner = image.width().saturating_sub(inset_x * 2);
        let rule = self.face.page_indicator == PageIndicator::Pips && self.page_shown();
        let rule_room = if rule { self.px(RULE + LINE_GAP) } else { 0 };
        let row_top = inset_y;
        let row_height = image
            .height()
            .saturating_sub(inset_y * 2)
            .saturating_sub(rule_room);
        let centre = f64::from(row_top) + f64::from(row_height) / 2.0;
        let accent = self.accent_mark();
        let dim = self.text_colour();
        let mut cursor = inset_x;
        if self.face.show_time {
            let height = TERMINAL_TIME_HEIGHT * self.unit;
            let width = height * 0.55;
            let stroke = (2.4 * self.unit).round().max(1.0) as u32;
            // The stroke is centred on the chevron's lines: start half a
            // stroke inside the inset so its ink does too.
            let half = stroke.div_ceil(2);
            cursor = cursor.saturating_add(half);
            let left = i64::from(cursor);
            let right = left + width.round() as i64;
            let top = (centre - height / 2.0).round() as i64;
            let bottom = (centre + height / 2.0).round() as i64;
            let middle = centre.round() as i64;
            // The chevron's two strokes meet in one point.
            sweep_square(
                image,
                &[
                    (left as f64, top as f64),
                    (right as f64, middle as f64),
                    (left as f64, bottom as f64),
                ],
                working_stroke(f64::from(stroke)),
                rgba(accent),
            )?;
            cursor = cursor
                .saturating_add(width.round() as u32)
                .saturating_add(self.px(7.0));
            let options = self.clock("default");
            let parts = TimeParts::new(self.now, &options, false);
            let clock_text = format!("{}:{}", parts.hours, parts.minutes);
            let tile = render_clock_text_tile_in(
                self.renderer,
                FontFamily::Mono,
                false,
                &clock_text,
                height,
                self.time_colour(),
                ClockWeight::Regular,
                true,
                0.0,
            )?;
            let baseline = (centre + f64::from(tile.height()) / 2.0).round() as i64;
            composite(
                image,
                &tile,
                i64::from(cursor),
                baseline - i64::from(tile.height()),
            )?;
            cursor = cursor.saturating_add(tile.width());
            // Seconds, then the meridiem, small and dim on the baseline.
            for small in parts
                .seconds
                .iter()
                .map(String::as_str)
                .chain(parts.meridiem)
            {
                cursor = cursor.saturating_add(self.px(4.0));
                let tile = render_clock_text_tile_in(
                    self.renderer,
                    FontFamily::Mono,
                    false,
                    small,
                    TERMINAL_SECONDS_HEIGHT * self.unit,
                    dim,
                    ClockWeight::Regular,
                    true,
                    0.0,
                )?;
                composite(
                    image,
                    &tile,
                    i64::from(cursor),
                    baseline - i64::from(tile.height()),
                )?;
                cursor = cursor.saturating_add(tile.width());
            }
        }
        let room = (inset_x + inner)
            .saturating_sub(cursor)
            .saturating_sub(self.px(BLOCK_GAP));
        let mut lines = Vec::with_capacity(2);
        let count = self.face.page_indicator == PageIndicator::Count && self.page_shown();
        let name = self.face.show_page_name && self.page_shown();
        if name || count {
            // The count first: the name is fitted into the room the count
            // leaves, so a long name elides before it instead of running
            // into the time.
            let number = if count {
                let current = self.text(
                    FontFamily::Mono,
                    &self.page.position.to_string(),
                    TERMINAL_CAP,
                    self.palette.role_ink("accent", TEXT_TARGET),
                    ClockWeight::Regular,
                    room,
                )?;
                let total = self.text(
                    FontFamily::Mono,
                    &format!("/{}", self.page.count),
                    TERMINAL_CAP,
                    dim,
                    ClockWeight::Regular,
                    room,
                )?;
                let tiles = current.into_iter().chain(total).collect::<Vec<_>>();
                (!tiles.is_empty())
                    .then(|| hcat_tiles(&tiles, self.px(1.0), false))
                    .transpose()?
            } else {
                None
            };
            let gap = self.px(5.0);
            let name_room = number.as_ref().map_or(room, |number| {
                room.saturating_sub(number.width()).saturating_sub(gap)
            });
            let mut parts = Vec::with_capacity(2);
            if name {
                // The stored name as stored.
                if let Some(tile) = self.text(
                    FontFamily::Mono,
                    self.page.name,
                    TERMINAL_CAP,
                    dim,
                    ClockWeight::Regular,
                    name_room,
                )? {
                    parts.push(tile);
                }
            }
            parts.extend(number);
            if !parts.is_empty() {
                // Tiles of one cap height share their cap line at the top.
                lines.push(hcat_tiles(&parts, gap, false)?);
            }
        }
        if self.date_shown() {
            let text = self.date_line().to_lowercase();
            if let Some(tile) = self.text(
                FontFamily::Mono,
                &text,
                TERMINAL_CAP,
                dim,
                ClockWeight::Regular,
                room,
            )? {
                lines.push(tile);
            }
        }
        if !lines.is_empty() {
            let gap = self.px(LINE_GAP);
            let height = lines
                .iter()
                .map(Raster::height)
                .fold(0_u32, u32::saturating_add)
                .saturating_add(gap.saturating_mul(lines.len().saturating_sub(1) as u32));
            let mut y = (centre - f64::from(height) / 2.0).round().max(0.0) as u32;
            let right = inset_x + inner;
            for line in &lines {
                composite(
                    image,
                    line,
                    i64::from(right.saturating_sub(line.width())),
                    i64::from(y),
                )?;
                y = y.saturating_add(line.height()).saturating_add(gap);
            }
        }
        if rule {
            let thickness = self.px(RULE);
            let top = image
                .height()
                .saturating_sub(inset_y)
                .saturating_sub(thickness);
            let surface = self.palette.ghost;
            // The current segment, a glyph, lies on the track and the
            // window ground.
            let accent = self.palette.role_over(
                self.palette.accent,
                &[self.palette.background, surface],
                GLYPH_TARGET,
            );
            fill_rect(
                image,
                inset_x,
                top,
                inner,
                thickness,
                Rgba::new(surface.red, surface.green, surface.blue, 255),
            )?;
            let count = self.page.count.max(1) as f64;
            let start = f64::from(inner) * (self.page.position.saturating_sub(1)) as f64 / count;
            let width = (f64::from(inner) / count).round().max(1.0) as u32;
            fill_rect(
                image,
                inset_x + start.round() as u32,
                top,
                width,
                thickness,
                Rgba::new(accent.red, accent.green, accent.blue, 255),
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

mod layout;
use layout::{clip_to_safe_area, fitted_text, place_row, place_side};
