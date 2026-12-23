//! Processor response curves, labels and live signal traces.

use std::time::Instant;

use iced::widget::canvas::{self, Frame, LineDash, Path, Stroke};
use iced::{Color, Font, Pixels, Point, Size};

use super::super::meter::meter_scale;
use super::super::support::{format_graph_number, format_one_decimal, round_ties_up, to_f32};
use super::{EqBand, GraphKind, GraphValues, HISTORY_WINDOW, SignalSample, XEffectGraph};
use crate::theme::Roles;

/// Paints in the canvas inset by the 1 px border (`anchors.margins: 1`).
struct Painter<'f> {
    frame: &'f mut Frame,
    w: f64,
    h: f64,
    handle_edge: f32,
    dragging: bool,
}

/// Places 9 px monospace labels by subtracting their 7 px ascent
/// from the requested alphabetic baseline.
pub(super) const LABEL_ASCENT: f64 = 7.0;
pub(super) const LABEL_SIZE: f32 = 9.0;
pub(super) const TRACE_CAPTION_BASELINE: f64 = 11.0;
pub(super) const TRACE_GR_BASELINE: f64 = 23.0;
const TICKS: [f64; 6] = [0.136, 0.233, 0.466, 0.566, 0.799, 0.899];
const TICK_LABELS: [&str; 6] = ["50", "100", "500", "1k", "5k", "10k"];

impl Painter<'_> {
    fn point(x: f64, y: f64) -> Point {
        Point::new(to_f32(x) + 1.0, to_f32(y) + 1.0)
    }

    fn line(
        &mut self,
        from: (f64, f64),
        to: (f64, f64),
        color: Color,
        width: f32,
        dash: Option<&[f32]>,
    ) {
        let path = Path::line(Self::point(from.0, from.1), Self::point(to.0, to.1));
        let mut stroke = Stroke::default().with_color(color).with_width(width);
        if let Some(segments) = dash {
            stroke.line_dash = LineDash {
                segments,
                offset: 0,
            };
        }
        self.frame.stroke(&path, stroke);
    }

    /// A polyline; `None` points break it, as a skipped history sample does.
    fn polyline(
        &mut self,
        points: impl IntoIterator<Item = Option<(f64, f64)>>,
        color: Color,
        width: f32,
    ) {
        let path = Path::new(|builder| {
            let mut started = false;
            for point in points {
                match point {
                    Some((x, y)) if started => builder.line_to(Self::point(x, y)),
                    Some((x, y)) => {
                        builder.move_to(Self::point(x, y));
                        started = true;
                    }
                    None => started = false,
                }
            }
        });
        self.frame
            .stroke(&path, Stroke::default().with_color(color).with_width(width));
    }

    fn fill_polygon(
        &mut self,
        points: impl IntoIterator<Item = (f64, f64)>,
        fill: impl Into<canvas::Fill>,
    ) {
        let path = Path::new(|builder| {
            let mut first = true;
            for (x, y) in points {
                if first {
                    builder.move_to(Self::point(x, y));
                    first = false;
                } else {
                    builder.line_to(Self::point(x, y));
                }
            }
            builder.close();
        });
        self.frame.fill(&path, fill);
    }

    fn fill_rect(&mut self, x: f64, y: f64, width: f64, height: f64, color: Color) {
        self.frame.fill_rectangle(
            Self::point(x, y),
            Size::new(to_f32(width), to_f32(height)),
            color,
        );
    }

    fn text(&mut self, content: String, x: f64, baseline: f64, color: Color) {
        self.frame.fill_text(canvas::Text {
            content,
            position: Self::point(x, baseline - LABEL_ASCENT),
            color,
            size: Pixels(LABEL_SIZE),
            // frozen: Graph labels use generic canvas monospace independently of the product font.
            font: Font::MONOSPACE,
            ..canvas::Text::default()
        });
    }

    /// Circular instrument handle. The interaction target remains the
    /// graph's existing >=16 px hit geometry.
    fn square(&mut self, x: f64, y: f64, selected: bool, roles: &Roles) {
        let center = Self::point(x, y);
        if self.dragging {
            let guide = alpha(roles.accent, 0.55);
            self.line((x, 1.0), (x, self.h - 1.0), guide, 1.0, Some(&[3.0, 3.0]));
            self.line((1.0, y), (self.w - 1.0, y), guide, 1.0, Some(&[3.0, 3.0]));
        }
        if selected {
            let mut halo = roles.accent;
            halo.a *= 0.18;
            self.frame.fill(&Path::circle(center, 10.0), halo);
        }
        let radius = if selected { 5.5 } else { 4.0 };
        self.frame.fill(
            &Path::circle(center, radius),
            if selected { roles.accent } else { roles.bg },
        );
        self.frame.stroke(
            &Path::circle(center, radius),
            Stroke::default()
                .with_color(if selected {
                    roles.accent
                } else {
                    roles.text_body
                })
                .with_width(self.handle_edge),
        );
    }

    fn tick_labels(&mut self, color: Color) {
        for (label, x) in TICK_LABELS.iter().zip(TICKS) {
            self.text((*label).to_owned(), self.w * x - 8.0, self.h - 5.0, color);
        }
    }
}

/// `x` of `hz` on the 20 Hz–20 kHz log axis, 0…1.
pub(super) fn log_x(hz: f64) -> f64 {
    (hz / 20.0).ln() / 1000.0_f64.ln()
}

fn is_type(band_type: f64, value: f64) -> bool {
    (band_type - value).abs() < f64::EPSILON
}

fn alpha(mut color: Color, value: f32) -> Color {
    color.a = value;
    color
}

/// The RBJ biquad response of one band at `frequency`.
#[must_use]
pub fn eq_band_db(band: &EqBand, frequency: f64) -> f64 {
    use std::f64::consts::PI;
    let omega = 2.0 * PI * band.frequency / 48_000.0;
    let (s, c) = omega.sin_cos();
    let q = band.q.max(0.1);
    let a = 10.0_f64.powf(band.gain / 40.0);
    let alpha = s / (2.0 * q);
    let beta = 2.0 * a.sqrt() * alpha;
    let (b0, b1, b2, a0, a1, a2) = if is_type(band.band_type, 0.0) {
        (
            a * ((a + 1.0) - (a - 1.0) * c + beta),
            2.0 * a * ((a - 1.0) - (a + 1.0) * c),
            a * ((a + 1.0) - (a - 1.0) * c - beta),
            (a + 1.0) + (a - 1.0) * c + beta,
            -2.0 * ((a - 1.0) + (a + 1.0) * c),
            (a + 1.0) + (a - 1.0) * c - beta,
        )
    } else if is_type(band.band_type, 2.0) {
        (
            a * ((a + 1.0) + (a - 1.0) * c + beta),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
            a * ((a + 1.0) + (a - 1.0) * c - beta),
            (a + 1.0) - (a - 1.0) * c + beta,
            2.0 * ((a - 1.0) - (a + 1.0) * c),
            (a + 1.0) - (a - 1.0) * c - beta,
        )
    } else if is_type(band.band_type, 3.0) || is_type(band.band_type, 4.0) {
        let high_pass = is_type(band.band_type, 3.0);
        let b0 = f64::midpoint(1.0, if high_pass { c } else { -c });
        (
            b0,
            if high_pass { -(1.0 + c) } else { 1.0 - c },
            b0,
            1.0 + alpha,
            -2.0 * c,
            1.0 - alpha,
        )
    } else {
        (
            1.0 + alpha * a,
            -2.0 * c,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * c,
            1.0 - alpha / a,
        )
    };
    let phase = 2.0 * PI * frequency / 48_000.0;
    let (s1, c1) = phase.sin_cos();
    let (s2, c2) = (2.0 * phase).sin_cos();
    let nr = b0 + b1 * c1 + b2 * c2;
    let ni = -b1 * s1 - b2 * s2;
    let dr = a0 + a1 * c1 + a2 * c2;
    let di = -a1 * s1 - a2 * s2;
    10.0 * ((nr * nr + ni * ni).max(1e-12) / (dr * dr + di * di).max(1e-12)).log10()
}

/// The compressor's static curve with a soft knee.
#[must_use]
pub fn compressor_out(values: &GraphValues, db: f64) -> f64 {
    let threshold = values.threshold_db;
    let knee = values.knee_db.max(0.0);
    let half = knee / 2.0;
    if db < threshold - half {
        return db + values.makeup_db;
    }
    if knee == 0.0 || db > threshold + half {
        return threshold + (db - threshold) / values.ratio + values.makeup_db;
    }
    let d = db - threshold + half;
    db + (1.0 / values.ratio - 1.0) * d * d / (2.0 * knee) + values.makeup_db
}

/// Integer steps `0..=w` (`for (x = 0; x <= w; ++x)`), bounded far above
/// any graph width.
fn steps(w: f64) -> impl Iterator<Item = f64> {
    (0_u16..=u16::MAX)
        .map(f64::from)
        .take_while(move |x| *x <= w)
}

impl XEffectGraph<'_> {
    pub(super) fn draw_curve(&self, frame: &mut Frame) {
        let size = frame.size();
        let style = self.style;
        // `Rectangle { color: bgDeeper; border: 1 px borderDivider }`: the
        // stroke centred half its width inside the box.
        frame.fill_rectangle(Point::ORIGIN, size, style.background);
        let edge = style.frame.width;
        frame.stroke_rectangle(
            Point::new(edge / 2.0, edge / 2.0),
            Size::new((size.width - edge).max(0.0), (size.height - edge).max(0.0)),
            Stroke::default()
                .with_color(style.frame.color)
                .with_width(edge),
        );
        let (w, h) = (f64::from(size.width) - 2.0, f64::from(size.height) - 2.0);
        if w <= 2.0 || h <= 2.0 {
            return;
        }
        let mut painter = self.painter(frame, w, h);
        if self.thumbnail {
            self.draw_thumbnail(&mut painter);
            return;
        }
        for (index, x) in TICKS.into_iter().enumerate() {
            let x = round_ties_up(w * x) + 0.5;
            painter.line(
                (x, 1.0),
                (x, h - 1.0),
                if index % 2 == 1 {
                    alpha(self.roles.text_body, 0.10)
                } else {
                    style.grid.color
                },
                style.grid.width,
                None,
            );
        }
        for step in 1..4 {
            let y = round_ties_up(h * f64::from(step) / 4.0) + 0.5;
            painter.line(
                (1.0, y),
                (w - 1.0, y),
                style.grid.color,
                style.grid.width,
                None,
            );
        }
        match self.kind {
            GraphKind::Equalizer => self.draw_equalizer(&mut painter),
            GraphKind::DeEsser => self.draw_de_esser(&mut painter),
            GraphKind::HighPass | GraphKind::LowPass => self.draw_filter(&mut painter),
            GraphKind::NoiseGate => self.draw_gate(&mut painter),
            GraphKind::Compressor => self.draw_compressor(&mut painter),
            GraphKind::Limiter => self.draw_limiter(&mut painter),
        }
    }

    /// The equalizer thumbnail.
    fn draw_thumbnail(&self, painter: &mut Painter<'_>) {
        let (w, h) = (painter.w, painter.h);
        let values = self.values;
        let gain = |index: usize, fallback: f64| {
            values.bands.get(index).map_or(fallback, |band| band.gain)
        };
        let points: Vec<Option<(f64, f64)>> = steps(w)
            .map(|tx| {
                let tv = tx / w;
                let ty = match self.kind {
                    GraphKind::HighPass | GraphKind::LowPass => {
                        let cutoff = values.cutoff_hz.clamp(20.0, 20_000.0);
                        let pivot =
                            (0.15 + (cutoff / 80.0).ln() / 1000.0_f64.ln() * 0.7).clamp(0.04, 0.96);
                        let position = if self.kind == GraphKind::LowPass {
                            1.0 - tv
                        } else {
                            tv
                        };
                        let progress = (position / pivot).clamp(0.0, 1.0);
                        h * (0.5
                            + 0.35 * (1.0 - progress.powf((values.slope_db_oct / 12.0).max(0.5))))
                    }
                    GraphKind::NoiseGate => {
                        let pivot = (0.4 + (values.threshold_db + 48.0) / 90.0).clamp(0.1, 0.9);
                        h * if tv < pivot { 0.85 } else { 0.5 }
                    }
                    GraphKind::Equalizer => {
                        h * (0.5
                            - 0.07 * gain(0, 2.0) / 2.0 * (-((tv - 0.2) / 0.14).powi(2)).exp()
                            - 0.12 * gain(1, -3.0) / 3.0 * (-((tv - 0.67) / 0.1).powi(2)).exp()
                            - 0.07 * gain(2, 1.5) / 1.5 * (-((tv - 0.88) / 0.1).powi(2)).exp())
                    }
                    GraphKind::Compressor => {
                        let threshold = ((values.threshold_db + 60.0) / 60.0).clamp(0.05, 0.95);
                        let slope = if tv <= threshold {
                            tv
                        } else {
                            threshold + (tv - threshold) / values.ratio.max(1.0)
                        };
                        h * (0.85 - 0.62 * slope - values.makeup_db / 36.0)
                    }
                    GraphKind::DeEsser => {
                        let center = log_x(values.focus_hz.max(20.0));
                        h * (0.5 + 0.12 * (-((tv - center) / 0.09).powi(2)).exp())
                    }
                    GraphKind::Limiter => h / 2.0,
                };
                Some((tx, ty))
            })
            .collect();
        painter.polyline(points, self.curve_color, self.style.thumbnail_width);
    }

    fn painter<'f>(&self, frame: &'f mut Frame, w: f64, h: f64) -> Painter<'f> {
        Painter {
            frame,
            w,
            h,
            handle_edge: self.style.handle_edge,
            dragging: self.handle_pressed,
        }
    }

    pub(super) fn eq_response(&self, t: f64, h: f64) -> f64 {
        let frequency = 20.0 * 1000.0_f64.powf(t);
        let db: f64 = self
            .values
            .bands
            .iter()
            .map(|band| eq_band_db(band, frequency))
            .sum();
        (h / 2.0 - db * h / 36.0).clamp(2.0, (h - 2.0).max(2.0))
    }

    /// The equalizer, production (`exampleSignal: false`, bands present).
    fn draw_equalizer(&self, painter: &mut Painter<'_>) {
        let (w, h) = (painter.w, painter.h);
        let roles = self.roles;
        let mid = h / 2.0;
        painter.line(
            (1.0, mid + 0.5),
            (w - 1.0, mid + 0.5),
            alpha(roles.text_body, 0.16),
            self.style.guide_width,
            None,
        );
        let curve: Vec<(f64, f64)> = steps(w)
            .map(|i| {
                let t = i / w;
                let y = if self.values.bands.is_empty() {
                    mid - h * 0.07 * (-((t - 0.26) / 0.10).powi(2)).exp()
                        + h * 0.11 * (-((t - 0.70) / 0.07).powi(2)).exp()
                        - h * 0.07 * (-((t - 0.88) / 0.10).powi(2)).exp()
                } else {
                    self.eq_response(t, h)
                };
                (i, y)
            })
            .collect();
        let selected = self.eq_band(self.selected_band);
        for (index, band) in self.values.bands.iter().enumerate() {
            let mut isolated = roles.text_body;
            isolated.a *= 0.18;
            let points = steps(w).map(|x| {
                let db = eq_band_db(band, 20.0 * 1000.0_f64.powf(x / w));
                Some((x, (mid - db * h / 36.0).clamp(2.0, h - 2.0)))
            });
            painter.polyline(points, isolated, 1.0);
            if index == selected {
                let mut fill = roles.accent;
                fill.a *= 0.14;
                painter.fill_polygon(
                    std::iter::once((0.0, mid))
                        .chain(curve.iter().copied())
                        .chain(std::iter::once((w, mid))),
                    canvas::gradient::Linear::new(
                        Point::new(1.0, 1.0),
                        Point::new(1.0, to_f32(mid + 1.0)),
                    )
                    .add_stop(0.0, fill)
                    .add_stop(1.0, alpha(roles.accent, 0.0)),
                );
            }
        }
        painter.polyline(
            curve.iter().copied().map(Some),
            roles.accent,
            self.style.curve_width,
        );
        for (index, band) in self.values.bands.iter().enumerate() {
            let x = w * log_x(band.frequency.max(20.0));
            painter.square(
                x,
                self.eq_response(x / w, h),
                self.hovered_band == Some(index),
                &roles,
            );
        }
        painter.tick_labels(roles.text_secondary);
        painter.text("+12".to_owned(), w - 23.0, 11.0, roles.text_secondary);
        painter.text("−12".to_owned(), w - 23.0, h - 18.0, roles.text_secondary);
        for band in &self.values.bands {
            let x = w * log_x(band.frequency.max(20.0));
            let frequency = if band.frequency >= 1000.0 {
                format!("{}k", format_graph_number(band.frequency / 1000.0))
            } else {
                format_graph_number(round_ties_up(band.frequency))
            };
            let gain = if band.gain > 0.0 {
                format!("+{}", format_graph_number(band.gain))
            } else {
                format_graph_number(band.gain).replacen('-', "−", 1)
            };
            painter.text(
                format!("{frequency} · {gain}"),
                (x - 22.0).min(w - 62.0).max(4.0),
                self.eq_response(x / w, h) + if band.gain < 0.0 { 26.0 } else { -17.0 },
                roles.text_secondary,
            );
        }
    }

    /// The de-esser.
    fn draw_de_esser(&self, painter: &mut Painter<'_>) {
        let (w, h) = (painter.w, painter.h);
        let roles = self.roles;
        let split_x = w * log_x(self.values.split_hz);
        let focus_x = w * log_x(self.values.focus_hz);
        let focus_width = w * 0.09;
        painter.fill_rect(
            (focus_x - focus_width).max(1.0),
            1.0,
            (focus_width * 2.0).min(w),
            h - 2.0,
            roles.state_fill,
        );
        painter.line(
            (split_x, 1.0),
            (split_x, h - 1.0),
            alpha(roles.text_body, 0.16),
            self.style.guide_width,
            Some(&[3.0, 3.0]),
        );
        painter.line(
            (1.0, h * 0.5),
            (w - 1.0, h * 0.5),
            alpha(roles.text_body, 0.16),
            self.style.guide_width,
            None,
        );
        painter.line(
            (focus_x, 1.0),
            (focus_x, h - 1.0),
            roles.accent,
            self.style.curve_width,
            None,
        );
        painter.square(focus_x, h * 0.5, self.handle_hot, &roles);
        painter.text(
            format!(
                "split {} Hz",
                format_graph_number(round_ties_up(self.values.split_hz))
            ),
            5.0,
            12.0,
            roles.text_secondary,
        );
        painter.text(
            format!(
                "focus {} Hz",
                format_graph_number(round_ties_up(self.values.focus_hz))
            ),
            (focus_x - 35.0).min(w - 110.0).max(6.0),
            h - 7.0,
            roles.accent,
        );
    }

    /// The high-pass and low-pass filters.
    fn draw_filter(&self, painter: &mut Painter<'_>) {
        let (w, h) = (painter.w, painter.h);
        let roles = self.roles;
        let rise = self.kind != GraphKind::LowPass;
        let cutoff = self.values.cutoff_hz;
        let order = (self.values.slope_db_oct / 6.0).max(1.0);
        let response = |t: f64| {
            let frequency = 20.0 * 1000.0_f64.powf(t);
            let ratio = if rise {
                cutoff / frequency
            } else {
                frequency / cutoff
            };
            let db = -10.0 * (1.0 + ratio.powf(2.0 * order)).log10();
            h * (0.37 + 0.48 * (-db).min(42.0) / 42.0)
        };
        let curve: Vec<(f64, f64)> = steps(w).map(|x| (x, response(x / w))).collect();
        painter.fill_polygon(
            std::iter::once((0.0, h - 1.0))
                .chain(curve.iter().copied())
                .chain(std::iter::once((w, h - 1.0))),
            canvas::gradient::Linear::new(Point::new(1.0, 1.0), Point::new(1.0, to_f32(h + 1.0)))
                .add_stop(0.0, alpha(roles.accent, 0.20))
                .add_stop(1.0, alpha(roles.accent, 0.0)),
        );
        painter.polyline(
            curve.into_iter().map(Some),
            roles.accent,
            self.style.curve_width,
        );
        let pivot = log_x(cutoff);
        painter.square(w * pivot, response(pivot), self.handle_hot, &roles);
        painter.text(
            format!("{} Hz · −3 dB", format_graph_number(round_ties_up(cutoff))),
            39.0,
            18.0,
            roles.text_secondary,
        );
        painter.tick_labels(roles.text_secondary);
    }

    fn gate_y(h: f64, db: f64) -> f64 {
        8.0 + (h - 16.0) * (-db / 90.0)
    }

    /// The noise gate, production (`exampleSignal: false`); the trace is the
    /// trace layer.
    fn draw_gate(&self, painter: &mut Painter<'_>) {
        let (w, h) = (painter.w, painter.h);
        let roles = self.roles;
        let threshold_y = Self::gate_y(h, self.values.threshold_db);
        painter.line(
            (1.0, threshold_y),
            (w - 1.0, threshold_y),
            roles.accent,
            self.style.guide_width,
            Some(&[3.0, 3.0]),
        );
        let close_y = Self::gate_y(h, self.values.close_threshold_db);
        painter.line(
            (1.0, close_y),
            (w - 1.0, close_y),
            roles.accent,
            self.style.guide_width,
            Some(&[2.0, 3.0]),
        );
        painter.text(
            format!(
                "{} dBFS",
                format_graph_number(round_ties_up(self.values.threshold_db))
            ),
            4.0,
            threshold_y - 11.0,
            roles.accent,
        );
    }

    /// The compressor.
    fn draw_compressor(&self, painter: &mut Painter<'_>) {
        let (w, h) = (painter.w, painter.h);
        let roles = self.roles;
        let values = self.values;
        let x_of = |db: f64| w * (db + 60.0) / 60.0;
        let y_of = |db: f64| h - h * (db + 60.0) / 60.0;
        let knee_start = x_of(values.threshold_db - values.knee_db / 2.0);
        painter.fill_rect(
            knee_start,
            1.0,
            x_of(values.threshold_db + values.knee_db / 2.0) - knee_start,
            h - 2.0,
            roles.state_fill,
        );
        painter.line(
            (0.0, h),
            (w, 0.0),
            roles.text_secondary,
            self.style.guide_width,
            Some(&[3.0, 3.0]),
        );
        let response: Vec<(f64, f64)> = (0..=60)
            .map(|step| {
                let input = -60.0 + f64::from(step);
                (x_of(input), y_of(compressor_out(values, input)))
            })
            .collect();
        let mut fill = roles.accent;
        fill.a *= 0.20;
        painter.fill_polygon(
            response.iter().copied().chain((0..=60).rev().map(|step| {
                let input = -60.0 + f64::from(step);
                (x_of(input), y_of(input))
            })),
            canvas::gradient::Linear::new(Point::new(1.0, 1.0), Point::new(1.0, to_f32(h + 1.0)))
                .add_stop(0.0, fill)
                .add_stop(1.0, alpha(roles.accent, 0.0)),
        );
        painter.polyline(
            response.into_iter().map(Some),
            roles.accent,
            self.style.curve_width,
        );
        let handle = (
            x_of(values.threshold_db),
            y_of(compressor_out(values, values.threshold_db)),
        );
        painter.square(handle.0, handle.1, self.handle_hot, &roles);
        painter.text("out dB".to_owned(), 5.0, 11.0, roles.text_secondary);
        painter.text("in dB".to_owned(), w - 25.0, h - 6.0, roles.text_secondary);
        painter.text(
            format!(
                "{} · {}:1",
                format_graph_number(round_ties_up(values.threshold_db)),
                format_graph_number(values.ratio)
            ),
            handle.0 + 6.0,
            handle.1 + 18.0,
            roles.text_secondary,
        );
    }

    /// The limiter, production (`exampleSignal: false`).
    fn draw_limiter(&self, painter: &mut Painter<'_>) {
        let (w, h) = (painter.w, painter.h);
        let roles = self.roles;
        let ceiling_y = h * (1.0 - f64::from(meter_scale(to_f32(self.values.ceiling_db))));
        painter.line(
            (0.0, ceiling_y),
            (w, ceiling_y),
            roles.accent,
            self.style.guide_width,
            Some(&[4.0, 3.0]),
        );
        painter.text(
            format!(
                "ceiling {} dBTP",
                format_one_decimal(self.values.ceiling_db)
            ),
            w - 130.0,
            (ceiling_y - 4.0).max(9.0),
            roles.accent,
        );
    }

    pub(super) fn draw_live(&self, frame: &mut Frame, display: super::super::meter::MeterDisplay) {
        if self.thumbnail || !matches!(self.kind, GraphKind::Compressor) {
            return;
        }
        let size = frame.size();
        let (w, h) = (f64::from(size.width) - 2.0, f64::from(size.height) - 2.0);
        if w <= 2.0 || h <= 2.0 || display.peak_db <= -60.0 {
            return;
        }
        let input = f64::from(display.peak_db.clamp(-60.0, 0.0));
        let output = compressor_out(self.values, input).clamp(-60.0, 0.0);
        let x = w * (input + 60.0) / 60.0;
        let unity_y = h - h * (input + 60.0) / 60.0;
        let y = h - h * (output + 60.0) / 60.0;
        let mut painter = self.painter(frame, w, h);
        let mut guide = self.roles.text_body;
        guide.a *= 0.45;
        painter.line((x, h), (x, y), guide, 1.0, Some(&[3.0, 3.0]));
        painter.line((0.0, y), (x, y), guide, 1.0, Some(&[3.0, 3.0]));
        painter.line((x, unity_y), (x, y), self.roles.red, 1.5, None);
        let center = Painter::point(x, y);
        frame.fill(&Path::circle(center, 4.5), self.roles.bg);
        frame.fill(&Path::circle(center, 3.5), self.roles.accent);
    }

    /// The measured history.
    pub(super) fn draw_trace(&self, frame: &mut Frame, now: Option<Instant>) {
        let Some(history) = self.history else {
            return;
        };
        let size = frame.size();
        let (w, h) = (f64::from(size.width) - 2.0, f64::from(size.height) - 2.0);
        if w <= 2.0 || h <= 2.0 || history.len() < 2 {
            return;
        }
        let roles = self.roles;
        let now = history
            .render_at
            .or(now)
            .or_else(|| history.samples.back().map(|sample| sample.at))
            .unwrap_or_else(Instant::now);
        let mut painter = self.painter(frame, w, h);
        let position = |at: Instant, db: f32| {
            let age = now.saturating_duration_since(at).as_secs_f64();
            (
                w - age * w / HISTORY_WINDOW.as_secs_f64(),
                h * (1.0 - f64::from(meter_scale(db.clamp(-90.0, 0.0)))),
            )
        };
        let area_points = |value: fn(&SignalSample) -> Option<f32>| {
            history
                .samples
                .iter()
                .filter_map(|sample| {
                    value(sample)
                        .filter(|db| db.is_finite())
                        .map(|db| position(sample.at, db))
                })
                .collect::<Vec<_>>()
        };
        let mut input = roles.text_body;
        input.a *= 0.10;
        let mut output = roles.text_body;
        output.a *= 0.22;
        for (points, fill) in [
            (area_points(|sample| sample.input_db), input),
            (area_points(|sample| sample.output_db), output),
        ] {
            if let (Some(first), Some(last)) = (points.first(), points.last()) {
                painter.fill_polygon(
                    std::iter::once((first.0, h))
                        .chain(points.iter().copied())
                        .chain([(w, last.1), (w, h)]),
                    fill,
                );
            }
        }
        let reduction_points = history
            .samples
            .iter()
            .filter_map(|sample| {
                let reduction = sample.gain_reduction_db?.abs().clamp(0.0, 12.0);
                let age = now.saturating_duration_since(sample.at).as_secs_f64();
                Some((
                    w - age * w / HISTORY_WINDOW.as_secs_f64(),
                    f64::from(reduction / 12.0) * h * 0.45,
                ))
            })
            .collect::<Vec<_>>();
        let mut reduction = roles.red;
        reduction.a *= 0.45;
        if let (Some(first), Some(last)) = (reduction_points.first(), reduction_points.last()) {
            painter.fill_polygon(
                std::iter::once((first.0, 0.0))
                    .chain(reduction_points.iter().copied())
                    .chain([(w, last.1), (w, 0.0)]),
                reduction,
            );
            painter.polyline(
                reduction_points
                    .iter()
                    .copied()
                    .chain(std::iter::once((w, last.1)))
                    .map(Some),
                roles.red,
                1.0,
            );
        }
        let label = if self.kind == GraphKind::Limiter {
            "bus signal · last 3 s"
        } else {
            "channel signal · last 3 s"
        };
        painter.text(
            label.to_owned(),
            5.0,
            TRACE_CAPTION_BASELINE,
            roles.text_secondary,
        );
        painter.text("IN".to_owned(), 5.0, h - 6.0, roles.text_secondary);
        painter.text("GR".to_owned(), 5.0, TRACE_GR_BASELINE, roles.red);
    }
}
