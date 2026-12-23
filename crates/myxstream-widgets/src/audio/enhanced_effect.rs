//! Tree-owned mix-cell effects.

#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "bounded cell dimensions, row counts, and seeded RNG words become f32 canvas coordinates"
)]

use std::collections::VecDeque;
use std::f32::consts::PI;
use std::time::Instant;

use iced::widget::canvas::{self, Frame, Path, Stroke};
use iced::{Color, Point, Size};

use super::meter::{MeterPacket, meter_scale, unit_db};
use super::scope::{Scope, ScopeFeed};
use super::style::MatrixEffectStyle;

const FLOOR_DB: f32 = -90.0;
const EMBER_CAP: usize = 260;

/// The five selectable effects, in Settings order.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MatrixEffect {
    Embers,
    #[default]
    Aurora,
    Scope,
    Tide,
    Dots,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct EffectConfig {
    pub kind: MatrixEffect,
    pub packet: MeterPacket,
    pub muted: bool,
    pub color: Color,
    pub accent: Color,
    pub foreground: Color,
    pub yellow: Color,
    pub background: Color,
    pub seed: u64,
    pub style: MatrixEffectStyle,
    /// The cell's `meter.scope` slices, which only Scope draws.
    pub scope: ScopeFeed,
}

impl EffectConfig {
    /// Applies the lab's compositing pass count at the single paint boundary
    /// shared by every effect, including foreground-only guide marks.
    fn paint(self, color: Color, alpha: f32) -> Color {
        raw_with_alpha(color, self.style.effect_alpha(alpha))
    }

    pub(super) fn paint_color(self, color: Color, alpha: f32) -> Color {
        self.paint(color, alpha)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct FeedFrame {
    level: f32,
    peak: f32,
    onset: bool,
}

#[derive(Clone, Debug)]
struct CellFeed {
    peak_db: f32,
    rms_power: f32,
    held_db: f32,
    hold: f32,
    slow_db: f32,
    sequence: Option<u64>,
    last_packet: Option<Instant>,
    last_onset: Option<Instant>,
}

impl Default for CellFeed {
    fn default() -> Self {
        Self {
            peak_db: FLOOR_DB,
            rms_power: 1.0e-9,
            held_db: FLOOR_DB,
            hold: 0.0,
            slow_db: -60.0,
            sequence: None,
            last_packet: None,
            last_onset: None,
        }
    }
}

impl CellFeed {
    fn db(unit: f32) -> f32 {
        if unit > 0.0 { unit_db(unit) } else { FLOOR_DB }
    }

    /// Prototype `CellFeed.step`: 20 dB/s peak release, RMS power-domain
    /// 65/250 ms, held peak, and packet-edge transient detection.
    fn step(&mut self, packet: MeterPacket, muted: bool, dt: f32, now: Instant) -> FeedFrame {
        let changed = self.sequence != Some(packet.sequence);
        if changed {
            self.sequence = Some(packet.sequence);
            self.last_packet = Some(now);
        }
        let fresh = !muted
            && self
                .last_packet
                .is_some_and(|last| now.saturating_duration_since(last).as_millis() <= 250);
        let target_peak = if fresh {
            Self::db(packet.peak)
        } else {
            FLOOR_DB
        };
        let target_rms = if fresh {
            Self::db(packet.rms)
        } else {
            FLOOR_DB
        };
        self.peak_db = if target_peak >= self.peak_db {
            target_peak
        } else {
            target_peak.max(self.peak_db - 20.0 * dt)
        };
        let power = 10.0_f32.powf(target_rms / 10.0);
        let tau = if power > self.rms_power { 0.065 } else { 0.25 };
        self.rms_power += (power - self.rms_power) * (1.0 - (-dt / tau).exp());
        if target_peak >= self.held_db {
            self.held_db = target_peak;
            self.hold = 1.0;
        } else {
            self.hold -= dt;
            if self.hold <= 0.0 {
                self.held_db -= 12.0 * dt;
            }
        }
        let mut onset = false;
        if fresh && changed {
            let refractory = self
                .last_onset
                .is_none_or(|last| now.saturating_duration_since(last).as_millis() > 140);
            if target_peak > -40.0 && target_peak - self.slow_db > 6.0 && refractory {
                onset = true;
                self.last_onset = Some(now);
            }
            self.slow_db += (target_rms - self.slow_db) * 0.08;
        }
        let rms_db = (10.0 * self.rms_power.max(1.0e-9).log10()).max(FLOOR_DB);
        FeedFrame {
            level: meter_scale(rms_db),
            peak: meter_scale(self.peak_db),
            onset,
        }
    }

    fn at_floor(&self) -> bool {
        self.peak_db <= -89.5 && self.rms_power <= 1.2e-9
    }
}

#[derive(Clone, Debug)]
struct Ember {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    life: f32,
    age: f32,
    radius: f32,
    hot: bool,
    seed: f32,
}

/// A cell's seeded wave motion: its own starting phases and rate,
/// so cells never move in lockstep.
#[derive(Clone, Copy, Debug)]
struct Motion {
    phases: [f32; 2],
    rate: f32,
}

impl Motion {
    fn new(rng: &mut Rng) -> Self {
        Self {
            phases: [rng.unit() * 2.0 * PI, rng.unit() * 2.0 * PI],
            rate: 0.8 + 0.45 * rng.unit(),
        }
    }
}

#[derive(Clone, Debug)]
enum Simulation {
    Embers {
        particles: Vec<Ember>,
        accumulator: f32,
    },
    Aurora {
        energy: f32,
    },
    Scope(Scope),
    Tide,
    Dots {
        history: VecDeque<f32>,
        accumulator: f32,
    },
}

impl Simulation {
    /// Scope's carrier starts at the cell's first seeded phase and runs at
    /// its seeded rate.
    fn new(kind: MatrixEffect, motion: Motion) -> Self {
        match kind {
            MatrixEffect::Embers => Self::Embers {
                particles: Vec::new(),
                accumulator: 0.0,
            },
            MatrixEffect::Aurora => Self::Aurora { energy: 0.0 },
            MatrixEffect::Scope => Self::Scope(Scope::new(motion.phases[0], motion.rate)),
            MatrixEffect::Tide => Self::Tide,
            MatrixEffect::Dots => Self::Dots {
                history: VecDeque::new(),
                accumulator: 0.0,
            },
        }
    }
}

#[derive(Clone, Debug)]
struct Rng(u64);

impl Rng {
    /// Scrambles the cell seed first (the `SplitMix64` finaliser): the
    /// matrix's seeds differ in a few bits, and raw xorshift would then give
    /// neighbouring cells nearly the same first draws.
    fn new(seed: u64) -> Self {
        let mut value = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        Self((value ^ (value >> 31)).max(1))
    }
    fn unit(&mut self) -> f32 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        (value as u32) as f32 / u32::MAX as f32
    }
}

/// One cell's persistent feed, RNG, and selected simulation.
#[derive(Clone, Debug)]
pub(super) struct EffectState {
    kind: MatrixEffect,
    seed: u64,
    rng: Rng,
    motion: Motion,
    feed: CellFeed,
    shown: FeedFrame,
    simulation: Simulation,
    /// Seconds of simulation, kept in `f64` so the waves still advance
    /// frame by frame after days open (an `f32` clock stops at 10^6 s).
    elapsed: f64,
}

impl EffectState {
    pub fn new(kind: MatrixEffect, seed: u64) -> Self {
        let mut rng = Rng::new(seed);
        let motion = Motion::new(&mut rng);
        Self {
            kind,
            seed,
            rng,
            motion,
            feed: CellFeed::default(),
            shown: FeedFrame {
                level: 0.0,
                peak: 0.0,
                onset: false,
            },
            simulation: Simulation::new(kind, motion),
            elapsed: 0.0,
        }
    }

    /// `dt` is clamped so a long frame gap does not jump the animation.
    pub fn step(&mut self, config: EffectConfig, dt: f32, now: Instant, size: Size) -> bool {
        if self.kind != config.kind || self.seed != config.seed {
            *self = Self::new(config.kind, config.seed);
        }
        let dt = dt.clamp(0.0, 0.1);
        self.elapsed += f64::from(dt);
        self.shown = self.feed.step(config.packet, config.muted, dt, now);
        let shown = self.shown;
        match &mut self.simulation {
            Simulation::Embers {
                particles,
                accumulator,
            } => {
                if shown.level > 0.02 {
                    *accumulator += dt * (2.0 + 55.0 * shown.level);
                }
                if shown.onset {
                    *accumulator += 10.0;
                }
                while *accumulator >= 1.0 && particles.len() < EMBER_CAP {
                    *accumulator -= 1.0;
                    particles.push(Ember {
                        x: self.rng.unit() * size.width,
                        y: size.height + 2.0,
                        vx: (self.rng.unit() - 0.5) * 12.0,
                        vy: -(16.0 + 50.0 * self.rng.unit()) * (0.6 + shown.level),
                        life: 1.3 + self.rng.unit() * 1.8,
                        age: 0.0,
                        radius: config.style.ember_radius(self.rng.unit()),
                        hot: self.rng.unit() < 0.2 + 0.5 * shown.peak,
                        seed: self.rng.unit() * 6.0,
                    });
                }
                *accumulator = accumulator.min(12.0);
                for particle in &mut *particles {
                    particle.age += dt;
                    particle.x +=
                        (particle.vx + (particle.age * 3.0 + particle.seed).sin() * 8.0) * dt;
                    particle.y += particle.vy * dt;
                }
                particles.retain(|particle| particle.age < particle.life && particle.y > -4.0);
                !particles.is_empty() || *accumulator >= 1.0 || !self.feed.at_floor()
            }
            Simulation::Aurora { energy } => {
                *energy += (shown.level - *energy) * (1.0 - (-dt / 0.35).exp());
                *energy > 0.001 || !self.feed.at_floor()
            }
            Simulation::Scope(scope) => scope.step(&config.scope, dt, size),
            Simulation::Tide => shown.level >= 0.005 || !self.feed.at_floor(),
            Simulation::Dots {
                history,
                accumulator,
            } => {
                let columns = (size.width / 7.0).floor().max(0.0) as usize;
                *accumulator += dt;
                while *accumulator > 0.05 {
                    *accumulator -= 0.05;
                    history.push_back(shown.peak);
                    while history.len() > columns {
                        history.pop_front();
                    }
                }
                if self.feed.at_floor() && history.iter().all(|value| *value <= 0.001) {
                    history.clear();
                }
                !history.is_empty() || !self.feed.at_floor()
            }
        }
    }

    pub fn draw(&self, frame: &mut Frame, config: EffectConfig, size: Size) {
        match &self.simulation {
            Simulation::Embers { particles, .. } => {
                for particle in particles {
                    let alpha = (1.0 - particle.age / particle.life) * 0.75;
                    if alpha > 0.0 {
                        let color = if particle.hot {
                            mix(config.color, config.yellow, 0.55)
                        } else {
                            config.color
                        };
                        frame.fill(
                            &Path::circle(Point::new(particle.x, particle.y), particle.radius),
                            config.paint(color, alpha),
                        );
                    }
                }
            }
            Simulation::Aurora { energy } => self.draw_aurora(frame, config, size, *energy),
            Simulation::Scope(scope) => scope.draw(frame, config, size),
            Simulation::Tide => self.draw_tide(frame, config, size),
            Simulation::Dots { history, .. } => draw_lit_dots(frame, config, size, history),
        }
    }

    fn draw_aurora(&self, frame: &mut Frame, config: EffectConfig, size: Size, energy: f32) {
        let colors = [
            config.color,
            config.accent,
            mix(config.color, config.accent, 0.5),
        ];
        for (index, color) in colors.into_iter().enumerate() {
            let thickness = 8.0 + 30.0 * energy;
            let y = |x: f32| self.aurora_y(index, x, size, energy);
            let path = Path::new(|builder| {
                builder.move_to(Point::new(0.0, y(0.0)));
                let mut x = 0.0;
                while x <= size.width {
                    builder.line_to(Point::new(x, y(x)));
                    x += 4.0;
                }
                x = size.width;
                while x >= 0.0 {
                    builder.line_to(Point::new(x, y(x) + thickness));
                    x -= 4.0;
                }
                builder.close();
            });
            frame.fill(
                &path,
                canvas::gradient::Linear::new(
                    Point::new(0.0, size.height * 0.15),
                    Point::new(0.0, size.height),
                )
                .add_stop(0.0, config.paint(color, (0.05 + 0.22 * energy).min(0.42)))
                .add_stop(1.0, config.paint(color, 0.0)),
            );
        }
    }

    /// The top edge of Aurora band `band` at `x`: the sum of waves,
    /// from the cell's seeded phases at its seeded rate.
    fn aurora_y(&self, band: usize, x: f32, size: Size, energy: f32) -> f32 {
        let index = band as f32;
        let frequency = 0.006 + 0.003 * index;
        let speed = 0.35 + 0.2 * index;
        let amplitude = size.height * (0.10 + 0.26 * energy);
        size.height * 0.52
            + (x * frequency + self.wave_phase(speed) + index * 2.1 + self.motion.phases[0]).sin()
                * amplitude
            + (x * frequency * 2.3 - self.wave_phase(speed * 1.7) + self.motion.phases[1]).sin()
                * amplitude
                * 0.4
    }

    /// Tide's edge at height `y`, for a fill `length` wide: the sum of
    /// waves, from the cell's seeded phases at its seeded rate.
    fn tide_edge(&self, y: f32, length: f32, amplitude: f32) -> f32 {
        length
            + (y * 0.09 + self.wave_phase(2.2) + self.motion.phases[0]).sin() * amplitude
            + (y * 0.23 - self.wave_phase(3.7) + self.motion.phases[1]).sin() * amplitude * 0.45
    }

    /// The phase a wave of angular `speed` (rad/s at the unit rate)
    /// has reached on the cell's clock, wrapped to one turn in `f64` before
    /// it becomes `f32`.
    fn wave_phase(&self, speed: f32) -> f32 {
        (self.elapsed * f64::from(self.motion.rate) * f64::from(speed))
            .rem_euclid(std::f64::consts::TAU) as f32
    }

    fn draw_tide(&self, frame: &mut Frame, config: EffectConfig, size: Size) {
        let level = self.shown.level;
        if level < 0.005 {
            return;
        }
        let length = level * size.width;
        let amplitude = 3.0 + 12.0 * self.shown.peak;
        let edge = |y: f32| self.tide_edge(y, length, amplitude);
        let fill = Path::new(|builder| {
            builder.move_to(Point::ORIGIN);
            let mut y = 0.0;
            while y <= size.height {
                builder.line_to(Point::new(edge(y), y));
                y += 3.0;
            }
            builder.line_to(Point::new(0.0, size.height));
            builder.close();
        });
        frame.fill(
            &fill,
            canvas::gradient::Linear::new(Point::ORIGIN, Point::new(length + amplitude, 0.0))
                .add_stop(0.0, config.paint(config.color, 0.0))
                .add_stop(1.0, config.paint(config.color, 0.18)),
        );
        let edge_path = Path::new(|builder| {
            builder.move_to(Point::new(edge(0.0), 0.0));
            let mut y = 0.0;
            while y <= size.height {
                builder.line_to(Point::new(edge(y), y));
                y += 3.0;
            }
        });
        frame.stroke(
            &edge_path,
            Stroke::default()
                .with_color(config.paint(config.color, 0.45))
                .with_width(config.style.tide_edge_width),
        );
    }
}

/// Static Dot field geometry. The owning matrix cell caches this geometry by
/// size and foreground colour; only the lit history is rebuilt per frame.
pub(super) fn draw_dot_grid(frame: &mut Frame, config: EffectConfig, size: Size) {
    let grid = 7.0;
    let columns = (size.width / grid).floor() as usize;
    let rows = (size.height / grid).floor() as usize;
    let ox = (size.width - columns as f32 * grid) / 2.0 + grid / 2.0;
    let oy = (size.height - rows as f32 * grid) / 2.0 + grid / 2.0;
    let path = Path::new(|builder| {
        for column in 0..columns {
            for row in 0..rows {
                builder.rectangle(
                    Point::new(
                        ox + column as f32 * grid - 1.2,
                        oy + (rows - 1 - row) as f32 * grid - 1.2,
                    ),
                    Size::new(2.4, 2.4),
                );
            }
        }
    });
    frame.fill(&path, config.paint(config.foreground, 0.05));
}

fn draw_lit_dots(frame: &mut Frame, config: EffectConfig, size: Size, history: &VecDeque<f32>) {
    let grid = 7.0;
    let columns = (size.width / grid).floor() as usize;
    let rows = (size.height / grid).floor() as usize;
    let ox = (size.width - columns as f32 * grid) / 2.0 + grid / 2.0;
    let oy = (size.height - rows as f32 * grid) / 2.0 + grid / 2.0;
    let mut lit_dots = Vec::new();
    let mut top_dots = Vec::new();
    for column in 0..columns {
        // A partial history is right-aligned. Once full, new samples scroll right-to-left.
        let value = dot_value(history, columns, column);
        let lit = (value * rows as f32).round() as usize;
        for row in 0..lit.min(rows) {
            let dot = (
                Point::new(
                    ox + column as f32 * grid - 1.2,
                    oy + (rows - 1 - row) as f32 * grid - 1.2,
                ),
                Size::new(2.4, 2.4),
            );
            if row + 1 == lit {
                top_dots.push(dot);
            } else {
                lit_dots.push(dot);
            }
        }
    }
    let path = |dots: &[(Point, Size)]| {
        Path::new(|builder| {
            for (point, size) in dots {
                builder.rectangle(*point, *size);
            }
        })
    };
    // Compensate the overlay colour for the cached 5% foreground dot below
    // it. This produces the final 50%/90% composite without an
    // extra erase path per frame.
    frame.fill(&path(&lit_dots), dot_overlay(config, config.color, 0.5));
    frame.fill(
        &path(&top_dots),
        dot_overlay(config, mix(config.color, config.foreground, 0.4), 0.9),
    );
}

fn dot_overlay(config: EffectConfig, target: Color, source_alpha: f32) -> Color {
    let alpha = config.style.effect_alpha(source_alpha);
    let grid_alpha = config.style.effect_alpha(0.05);
    let correction = (1.0 - alpha) / alpha * grid_alpha;
    let mut result = target;
    result.r =
        (target.r + correction * (config.background.r - config.foreground.r)).clamp(0.0, 1.0);
    result.g =
        (target.g + correction * (config.background.g - config.foreground.g)).clamp(0.0, 1.0);
    result.b =
        (target.b + correction * (config.background.b - config.foreground.b)).clamp(0.0, 1.0);
    result.a = alpha;
    result
}

fn dot_value(history: &VecDeque<f32>, columns: usize, column: usize) -> f32 {
    let visible = history.len().min(columns);
    let first_column = columns.saturating_sub(visible);
    let first_sample = history.len().saturating_sub(visible);
    column
        .checked_sub(first_column)
        .and_then(|offset| history.get(first_sample + offset))
        .copied()
        .unwrap_or(0.0)
}

pub(super) fn draw_clear_band(frame: &mut Frame, background: Color, size: Size, center_y: f32) {
    let top = center_y - 32.0;
    let path = Path::rectangle(Point::new(0.0, top), Size::new(size.width, 64.0));
    frame.fill(
        &path,
        canvas::gradient::Linear::new(Point::new(0.0, top), Point::new(0.0, top + 64.0))
            .add_stop(0.0, raw_with_alpha(background, 0.0))
            .add_stop(0.32, raw_with_alpha(background, 0.92))
            .add_stop(0.68, raw_with_alpha(background, 0.92))
            .add_stop(1.0, raw_with_alpha(background, 0.0)),
    );
}

fn raw_with_alpha(mut color: Color, alpha: f32) -> Color {
    color.a *= alpha.clamp(0.0, 1.0);
    color
}

fn mix(a: Color, b: Color, amount: f32) -> Color {
    let mut result = a;
    result.r += (b.r - a.r) * amount;
    result.g += (b.g - a.g) * amount;
    result.b += (b.b - a.b) * amount;
    result.a += (b.a - a.a) * amount;
    result
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;
