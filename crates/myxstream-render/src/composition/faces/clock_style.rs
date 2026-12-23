//! Clock time parts, styles, and analogue and digital drawing.

use super::{
    ClockFace, Color, FaceGround, FaceHalo, FaceTime, FaceWeight, FontFamily, KeyPalette, Raster,
    RenderError, Renderer, Rgba, ScrollRender, SlotStyle, TEXT_TARGET, TextBounds, arc_points,
    clock_stroke, composite, draw_clock_text_layout, fill_disc, fill_polygon, radial_points,
    resize, rgba, stroke_arc, stroke_line, stroke_polyline, sweep_square, working_stroke,
};

/// Composites the RGBA mask `source`, resized to `size`, at (`left`,
/// `top`) in `color` at the mask's alpha.
pub(super) fn composite_tinted(
    raster: &mut Raster,
    source: &Raster,
    left: u32,
    top: u32,
    size: u32,
    color: Color,
) -> Result<(), RenderError> {
    let resized;
    let source = if source.width() == size && source.height() == size {
        source
    } else {
        resized = resize(source, size, size)?;
        &resized
    };
    let mut bytes = Vec::with_capacity(source.as_rgba8().len());
    for pixel in source.as_rgba8().as_chunks::<4>().0 {
        // The resolver contract is an RGBA mask.  RGB is deliberately
        // ignored: bundled glyph rasters commonly retain white RGB in
        // fully transparent pixels.
        let alpha = pixel[3];
        bytes.extend_from_slice(&[color.red, color.green, color.blue, alpha]);
    }
    let tinted = Raster::from_rgba8(size, size, bytes)?;
    composite(raster, &tinted, i64::from(left), i64::from(top))
}

/// The face-glyph id of a mixer channel or device icon: the build-time
/// `channel-*` masks serve every audio face.
pub(super) fn channel_glyph(icon: &str) -> String {
    format!("channel-{icon}")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ColonState {
    On,
    Off,
    None,
}

#[derive(Clone, Debug)]
pub(super) struct TimeParts {
    pub(super) hours: String,
    pub(super) minutes: String,
    pub(super) seconds: Option<String>,
    pub(super) meridiem: Option<&'static str>,
    pub(super) colon: ColonState,
    pub(super) date: String,
    pub(super) secondary_em_floor: u32,
}

impl TimeParts {
    pub(super) fn new(now: FaceTime, options: &ClockFace, strip: bool) -> Self {
        let (hours, meridiem) = if options.hour12 {
            let hour = now.hour % 12;
            (
                (if hour == 0 { 12 } else { hour }).to_string(),
                Some(if now.hour < 12 { "AM" } else { "PM" }),
            )
        } else {
            (format!("{:02}", now.hour), None)
        };
        let colon = if strip {
            ColonState::None
        } else if options.flash_colons && now.second % 2 == 1 {
            ColonState::Off
        } else {
            ColonState::On
        };
        Self {
            hours,
            minutes: format!("{:02}", now.minute),
            seconds: options.show_seconds.then(|| format!("{:02}", now.second)),
            meridiem,
            colon,
            date: date_text(now, options),
            secondary_em_floor: 0,
        }
    }

    pub(super) fn world(now: FaceTime, hour12: bool, seconds: bool) -> Self {
        let (hours, meridiem) = if hour12 {
            let hour = now.hour % 12;
            (
                (if hour == 0 { 12 } else { hour }).to_string(),
                Some(if now.hour < 12 { "AM" } else { "PM" }),
            )
        } else {
            (format!("{:02}", now.hour), None)
        };
        Self {
            hours,
            minutes: format!("{:02}", now.minute),
            seconds: seconds.then(|| format!("{:02}", now.second)),
            meridiem,
            colon: ColonState::On,
            date: String::new(),
            secondary_em_floor: 0,
        }
    }

    pub(super) fn readout(&self) -> String {
        let separator = match self.colon {
            ColonState::On | ColonState::Off => ":",
            ColonState::None => "",
        };
        let mut value = format!("{}{separator}{}", self.hours, self.minutes);
        if let Some(seconds) = &self.seconds {
            value.push_str(separator);
            value.push_str(seconds);
        }
        if let Some(meridiem) = self.meridiem {
            value.push(' ');
            value.push_str(meridiem);
        }
        value
    }
}

pub(super) fn date_text(now: FaceTime, options: &ClockFace) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let weekday = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        .get(usize::from(now.weekday))
        .copied()
        .unwrap_or("Sun");
    let day = usize::from(now.month)
        .checked_sub(1)
        .and_then(|month| MONTHS.get(month))
        .map_or_else(
            || now.day.to_string(),
            |month| format!("{} {month}", now.day),
        );
    match (options.show_weekday, options.show_date) {
        (true, true) => format!("{weekday} {day}"),
        (true, false) => String::from(weekday),
        (false, true) => day,
        (false, false) => String::new(),
    }
}

#[derive(Clone, Copy)]
pub(super) struct AnalogStyle {
    pub(super) disc: bool,
    pub(super) ring: f64,
    pub(super) tick_every: u8,
    pub(super) tick_inner: f64,
    pub(super) tick_outer: f64,
    pub(super) tick_width: f64,
    pub(super) hour: (f64, f64, f64),
    pub(super) minute: (f64, f64, f64),
    pub(super) second: (f64, f64, f64),
    pub(super) second_disc: f64,
    pub(super) hub: f64,
}

pub(super) fn analog_style(design: &str) -> AnalogStyle {
    match design {
        "minimal" => AnalogStyle {
            disc: false,
            ring: 0.035,
            tick_every: 3,
            tick_inner: 0.80,
            tick_outer: 0.90,
            tick_width: 0.035,
            hour: (0.50, 0.0, 0.04),
            minute: (0.80, 0.0, 0.03),
            second: (0.84, 0.0, 0.018),
            second_disc: 0.0,
            hub: 0.045,
        },
        "railway" => AnalogStyle {
            disc: true,
            ring: 0.0,
            tick_every: 1,
            tick_inner: 0.74,
            tick_outer: 1.0,
            tick_width: 0.07,
            hour: (0.52, 0.14, 0.11),
            minute: (0.82, 0.14, 0.075),
            second: (0.60, 0.22, 0.026),
            second_disc: 0.10,
            hub: 0.07,
        },
        "bold" => AnalogStyle {
            disc: true,
            ring: 0.0,
            tick_every: 3,
            tick_inner: 0.72,
            tick_outer: 0.92,
            tick_width: 0.13,
            hour: (0.50, 0.0, 0.16),
            minute: (0.78, 0.0, 0.12),
            second: (0.80, 0.0, 0.03),
            second_disc: 0.0,
            hub: 0.12,
        },
        _ => AnalogStyle {
            disc: true,
            ring: 0.0,
            tick_every: 1,
            tick_inner: 0.80,
            tick_outer: 0.92,
            tick_width: 0.035,
            hour: (0.50, 0.10, 0.085),
            minute: (0.78, 0.12, 0.055),
            second: (0.86, 0.20, 0.022),
            second_disc: 0.0,
            hub: 0.08,
        },
    }
}

/// One railway hour tick at `angle` (clockwise from 12): a bar `width`
/// px wide from `radii.0` out to the dial circle `radii.1`, its two outer
/// corners on that circle.
pub(super) fn railway_tick(
    image: &mut Raster,
    centre: (f64, f64),
    angle: f64,
    radii: (f64, f64),
    width: f64,
    colour: Rgba,
) -> Result<(), RenderError> {
    let half = width / 2.0;
    let spread = (half / radii.1).clamp(-1.0, 1.0).asin();
    let at = |radius: f64, angle: f64| {
        (
            centre.0 + angle.sin() * radius,
            centre.1 - angle.cos() * radius,
        )
    };
    let (sin, cos) = (angle.sin(), angle.cos());
    let inner = at(radii.0, angle);
    fill_polygon(
        image,
        &[
            (inner.0 - cos * half, inner.1 - sin * half),
            at(radii.1, angle - spread),
            at(radii.1, angle + spread),
            (inner.0 + cos * half, inner.1 + sin * half),
        ],
        colour,
    )
}

pub(super) fn draw_clock_line(
    image: &mut Raster,
    points: &[(f64, f64)],
    width: f64,
    colour: Rgba,
    device_paths: bool,
) -> Result<(), RenderError> {
    if device_paths {
        if let [from, to] = points {
            stroke_line(image, *from, *to, clock_stroke(width), colour)
        } else {
            stroke_polyline(image, points, clock_stroke(width), colour)
        }
    } else {
        sweep_square(image, points, working_stroke(width), colour)
    }
}

pub(super) fn draw_clock_arc(
    image: &mut Raster,
    centre: (f64, f64),
    radius: f64,
    degrees: (f64, f64),
    width: f64,
    colour: Rgba,
    device_paths: bool,
) -> Result<(), RenderError> {
    if device_paths {
        stroke_arc(image, centre, radius, degrees, clock_stroke(width), colour)
    } else {
        sweep_square(
            image,
            &arc_points(centre, radius, degrees),
            working_stroke(width),
            colour,
        )
    }
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the analogue clock keeps its style, palette, geometry and retained Infobar path together"
)]
pub(super) fn draw_analog(
    image: &mut Raster,
    design: &str,
    now: FaceTime,
    options: &ClockFace,
    cx: f64,
    cy: f64,
    radius: f64,
    time: Color,
    face: Color,
    accent: Color,
    background: Color,
    device_paths: bool,
) -> Result<(), RenderError> {
    let style = analog_style(design);
    if options.show_face {
        if style.disc {
            fill_disc(image, (cx, cy), radius, rgba(face))?;
        }
        if style.ring > 0.0 {
            draw_clock_arc(
                image,
                (cx, cy),
                radius,
                (0.0, 360.0),
                (radius * style.ring).max(1.0),
                rgba(face),
                device_paths,
            )?;
        }
    }
    for mark in (0..12).step_by(usize::from(style.tick_every)) {
        let angle = f64::from(mark) * std::f64::consts::PI / 6.0;
        if design == "railway" {
            // The railway dial's large ticks run out to its circle: each is
            // a filled bar whose outer corners lie on the disc's edge, so
            // the ticks sit on the round dial rather than outlining a
            // 12-sided shape.
            railway_tick(
                image,
                (cx, cy),
                angle,
                (radius * style.tick_inner, radius),
                if device_paths {
                    clock_stroke((radius * style.tick_width).round().max(1.0))
                } else {
                    working_stroke((radius * style.tick_width).round().max(1.0))
                },
                rgba(time),
            )?;
            continue;
        }
        draw_clock_line(
            image,
            &radial_points(
                (cx, cy),
                angle,
                (radius * style.tick_inner, radius * style.tick_outer),
            ),
            (radius * style.tick_width).round().max(1.0),
            rgba(time),
            device_paths,
        )?;
    }
    if design == "classic" {
        for mark in (0..12).step_by(3) {
            draw_clock_line(
                image,
                &radial_points(
                    (cx, cy),
                    f64::from(mark) * std::f64::consts::PI / 6.0,
                    (radius * 0.70, radius * 0.92),
                ),
                (radius * 0.075).round().max(1.0),
                rgba(time),
                device_paths,
            )?;
        }
    }
    if design == "railway" {
        for mark in 0..60 {
            if mark % 5 != 0 {
                draw_clock_line(
                    image,
                    &radial_points(
                        (cx, cy),
                        f64::from(mark) * std::f64::consts::PI / 30.0,
                        (radius * 0.86, radius * 0.92),
                    ),
                    (radius * 0.022).round().max(1.0),
                    rgba(time),
                    device_paths,
                )?;
            }
        }
    }
    let seconds = if options.show_seconds {
        f64::from(now.second)
    } else {
        0.0
    };
    let minute = f64::from(now.minute) + seconds / 60.0;
    let hour = f64::from(now.hour % 12) + minute / 60.0;
    for (position, (length, tail, width)) in
        [(hour / 12.0, style.hour), (minute / 60.0, style.minute)]
    {
        draw_clock_line(
            image,
            &radial_points(
                (cx, cy),
                position * std::f64::consts::TAU,
                (-radius * tail, radius * length),
            ),
            (radius * width).round().max(1.0),
            rgba(time),
            device_paths,
        )?;
    }
    fill_disc(image, (cx, cy), radius * style.hub, rgba(time))?;
    if options.show_seconds {
        let angle = f64::from(now.second) * std::f64::consts::PI / 30.0;
        let (length, tail, width) = style.second;
        draw_clock_line(
            image,
            &radial_points((cx, cy), angle, (-radius * tail, radius * length)),
            (radius * width).round().max(1.0),
            rgba(accent),
            device_paths,
        )?;
        if style.second_disc > 0.0 {
            fill_disc(
                image,
                (
                    cx + angle.sin() * radius * length,
                    cy - angle.cos() * radius * length,
                ),
                radius * style.second_disc,
                rgba(accent),
            )?;
        }
        fill_disc(image, (cx, cy), radius * style.hub * 0.6, rgba(accent))?;
    }
    fill_disc(image, (cx, cy), radius * style.hub * 0.35, rgba(background))
}

#[derive(Clone, Copy)]
pub(super) struct ClockInk {
    pub(super) time: Color,
    pub(super) date: Color,
    pub(super) caption: Color,
    pub(super) face: Color,
    pub(super) background: Color,
    pub(super) time_halo: Option<FaceHalo>,
    pub(super) date_halo: Option<FaceHalo>,
}

pub(super) fn clock_caption_colour(
    ground: &mut FaceGround<'_>,
    palette: &KeyPalette,
    ground_colour: Color,
    area: TextBounds,
    label: &str,
    style: CaptionStyle,
) -> Color {
    style.color.unwrap_or_else(|| {
        if label.is_empty() {
            palette.face_ink(ground_colour)
        } else {
            ground.ink(palette, ground_colour, area.into(), TEXT_TARGET)
        }
    })
}

#[derive(Clone, Copy, Debug)]
pub(super) enum ClockWeight {
    Regular,
    SemiBold,
    Bold,
    Thin,
    Heavy,
}

impl ClockWeight {
    /// The bundled face each weight draws with: Thin is eroded and Heavy
    /// dilated from Regular.
    pub(super) const fn face_weight(self) -> FaceWeight {
        match self {
            Self::SemiBold => FaceWeight::SemiBold,
            Self::Bold => FaceWeight::Bold,
            Self::Regular | Self::Thin | Self::Heavy => FaceWeight::Regular,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct CaptionStyle {
    pub(super) family: FontFamily,
    pub(super) weight: ClockWeight,
    pub(super) italic: bool,
    pub(super) color: Option<Color>,
    pub(super) halo: Option<FaceHalo>,
    pub(super) tracking: f64,
    pub(super) marquee: bool,
    pub(super) preserve_case: bool,
    pub(super) size_cap: u16,
}

impl CaptionStyle {
    pub(super) const fn from_slot(style: SlotStyle) -> Self {
        Self {
            family: style.font_family,
            weight: if style.bold {
                ClockWeight::Bold
            } else {
                ClockWeight::SemiBold
            },
            italic: style.italic,
            color: style.text_color,
            halo: None,
            tracking: 0.06,
            marquee: true,
            preserve_case: false,
            size_cap: style.font_size,
        }
    }

    pub(super) const fn timer(color: Option<Color>, weight: ClockWeight) -> Self {
        Self {
            family: FontFamily::Sans,
            weight,
            italic: false,
            color,
            halo: None,
            tracking: 0.0,
            marquee: false,
            preserve_case: false,
            size_cap: 18,
        }
    }

    pub(super) const fn with_preserved_case(mut self, preserve_case: bool) -> Self {
        self.preserve_case = preserve_case;
        self
    }

    pub(super) const fn with_halo(mut self, colour: Option<Color>) -> Self {
        self.halo = match colour {
            Some(colour) => Some(FaceHalo { colour, radius: 1 }),
            None => None,
        };
        self
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the digital clock layout has independent face and caption inputs"
)]
pub(super) fn draw_digital(
    renderer: &Renderer,
    image: &mut Raster,
    design: &str,
    parts: &TimeParts,
    options: &ClockFace,
    bounds: TextBounds,
    time: Color,
    date: Color,
    caption: Color,
    background: Color,
    time_halo: Option<Color>,
    date_halo: Option<Color>,
    caption_style: CaptionStyle,
    scroll: &mut ScrollRender,
) -> Result<Option<TextBounds>, RenderError> {
    // `background` is the face's ground role, as for the segment clock; the
    // text designs never mix ink against it (only segment ghosts do).
    let ink = ClockInk {
        time,
        date,
        caption,
        face: date,
        background,
        time_halo: time_halo.map(|colour| FaceHalo { colour, radius: 1 }),
        date_halo: date_halo.map(|colour| FaceHalo { colour, radius: 1 }),
    };
    draw_clock_text_layout(
        renderer,
        image,
        design,
        parts,
        options,
        bounds,
        ink,
        caption_style,
        scroll,
    )
}
