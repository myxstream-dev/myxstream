//! Shared, time-driven audio meter presentation.

use std::time::{Duration, Instant};

use iced::advanced::layout::{self, Layout};
use iced::advanced::mouse;
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Renderer as _, Shell};
use iced::{Element, Event, Length, Rectangle, Size, window};

use super::style::MeterStyle;
use super::support::{fill_rect, rectangle_semantics};
use crate::semantics::{Role, SemanticValue, Semantics};
use crate::theme::Skin;

const FLOOR_DB: f32 = -60.0;
const CLIP_DB: f32 = -0.1;
const STALE: Duration = Duration::from_millis(250);
const HOLD_TICK_HOLD: Duration = Duration::from_millis(500);
const HOLD_TICK_RELEASE_DB_PER_SECOND: f32 = 10.0;
const CLIP_HOLD: f32 = 3.0;
const CLIP_FADE: f32 = 0.25;
const FALLBACK_FRAME: Duration = Duration::from_nanos(16_666_667);

/// One unchanged daemon level packet. Values use the wire's normalised
/// 0..1 representation; `sequence` distinguishes a new packet from a redraw.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MeterPacket {
    pub sequence: u64,
    pub peak: f32,
    pub rms: f32,
    pub held_peak: f32,
}

impl MeterPacket {
    #[must_use]
    pub const fn new(sequence: u64, peak: f32, rms: f32, held_peak: f32) -> Self {
        Self {
            sequence,
            peak,
            rms,
            held_peak,
        }
    }

    /// Adapter for callers that only have the 0..100 display value.
    /// Callers that have the wire values should pass all three.
    #[must_use]
    pub fn from_percent(level: f32) -> Self {
        let unit = if level.is_finite() {
            (level / 100.0).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Self::new(0, unit, unit, unit)
    }

    #[must_use]
    pub fn muted(self) -> Self {
        Self {
            peak: 0.0,
            rms: 0.0,
            held_peak: 0.0,
            ..self
        }
    }
}

#[must_use]
pub fn unit_db(unit: f32) -> f32 {
    if unit.is_finite() {
        60.0 * unit.clamp(0.0, 1.0) - 60.0
    } else {
        FLOOR_DB
    }
}

/// Ardour-inspired display position, linearly joined at the accepted knots.
#[must_use]
pub fn meter_scale(db: f32) -> f32 {
    const KNOTS: [(f32, f32); 11] = [
        (-60.0, 0.0),
        (-50.0, 0.075),
        (-40.0, 0.15),
        (-30.0, 0.30),
        (-20.0, 0.50),
        (-18.0, 0.55),
        (-9.0, 0.775),
        (-6.0, 0.85),
        (-3.0, 0.925),
        (0.0, 1.0),
        (f32::INFINITY, 1.0),
    ];
    if !db.is_finite() || db < FLOOR_DB {
        return 0.0;
    }
    for pair in KNOTS.windows(2) {
        let [first, second] = pair else {
            continue;
        };
        let &(x0, y0) = first;
        let &(x1, y1) = second;
        if db <= x1 {
            let t = (db - x0) / (x1 - x0);
            return y0 + t * (y1 - y0);
        }
    }
    1.0
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeterBands {
    pub width: f32,
    pub accent: (f32, f32),
    pub yellow: (f32, f32),
    pub red: (f32, f32),
}

impl MeterBands {
    /// Absolute colour zones clipped by a displayed dB value.
    #[must_use]
    pub fn from_db(parent_width: f32, db: f32) -> Self {
        let parent_width = parent_width.max(0.0);
        let width = parent_width * meter_scale(db);
        let yellow_x = parent_width * meter_scale(-9.0);
        let red_x = parent_width * meter_scale(-3.0);
        let accent_end = width.min(yellow_x);
        let yellow_end = width.min(red_x).max(accent_end);
        Self {
            width,
            accent: (0.0, accent_end),
            yellow: (accent_end, yellow_end - accent_end),
            red: (yellow_end, width - yellow_end),
        }
    }

    /// Build meter geometry from a percentage level.
    #[must_use]
    pub fn new(parent_width: f32, level: f32) -> Self {
        Self::from_db(parent_width, unit_db((level / 100.0).clamp(0.0, 1.0)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeterDisplay {
    pub peak_db: f32,
    pub rms_db: f32,
    pub held_db: f32,
    pub clip_alpha: f32,
}

impl Default for MeterDisplay {
    fn default() -> Self {
        Self {
            peak_db: FLOOR_DB,
            rms_db: FLOOR_DB,
            held_db: FLOOR_DB,
            clip_alpha: 0.0,
        }
    }
}

/// Pure elapsed-time presentation model, deliberately independent of iced.
#[derive(Clone, Debug)]
pub struct MeterBallistics {
    display: MeterDisplay,
    peak_target: f32,
    rms_target_power: f32,
    previous_wire_held: Option<f32>,
    held_hold_remaining: Duration,
    clip_age: f32,
}

impl Default for MeterBallistics {
    fn default() -> Self {
        Self {
            display: MeterDisplay::default(),
            peak_target: FLOOR_DB,
            rms_target_power: db_power(FLOOR_DB),
            previous_wire_held: None,
            held_hold_remaining: Duration::ZERO,
            clip_age: CLIP_HOLD + CLIP_FADE,
        }
    }
}

fn db_power(db: f32) -> f32 {
    10.0_f32.powf(db / 10.0)
}
fn power_db(power: f32) -> f32 {
    (10.0 * power.max(db_power(FLOOR_DB)).log10()).max(FLOOR_DB)
}

impl MeterBallistics {
    pub fn receive(&mut self, packet: MeterPacket) {
        self.peak_target = unit_db(packet.peak);
        self.rms_target_power = db_power(unit_db(packet.rms));
        let wire_held = unit_db(packet.held_peak);
        let wire_rose = self
            .previous_wire_held
            .is_none_or(|previous| wire_held > previous);
        self.previous_wire_held = Some(wire_held);
        let raised_target = if wire_rose {
            self.peak_target.max(wire_held)
        } else {
            self.peak_target
        };
        if raised_target > self.display.held_db {
            self.display.held_db = raised_target;
            self.held_hold_remaining = HOLD_TICK_HOLD;
        }
        if self.peak_target >= CLIP_DB || wire_held >= CLIP_DB {
            self.clip_age = 0.0;
        }
    }

    fn forget_wire_held(&mut self) {
        self.previous_wire_held = None;
    }

    pub fn advance(&mut self, elapsed: Duration, fresh: bool) {
        let dt = elapsed.as_secs_f32().clamp(0.0, 0.1);
        let peak_target = if fresh { self.peak_target } else { FLOOR_DB };
        let rms_target = if fresh {
            self.rms_target_power
        } else {
            db_power(FLOOR_DB)
        };
        if peak_target >= self.display.peak_db {
            self.display.peak_db = peak_target;
        } else {
            self.display.peak_db = (self.display.peak_db - 20.0 * dt).max(peak_target);
        }
        let current_power = db_power(self.display.rms_db);
        let tau = if rms_target >= current_power {
            0.065
        } else {
            0.250
        };
        let alpha = 1.0 - (-dt / tau).exp();
        self.display.rms_db = power_db(current_power + (rms_target - current_power) * alpha);
        let step = elapsed.min(Duration::from_millis(100));
        let release = step.saturating_sub(self.held_hold_remaining);
        self.held_hold_remaining = self.held_hold_remaining.saturating_sub(step);
        self.display.held_db = (self.display.held_db
            - HOLD_TICK_RELEASE_DB_PER_SECOND * release.as_secs_f32())
        .max(self.display.peak_db);
        self.clip_age += dt;
        self.display.clip_alpha = if self.clip_age <= CLIP_HOLD {
            1.0
        } else {
            (1.0 - (self.clip_age - CLIP_HOLD) / CLIP_FADE).clamp(0.0, 1.0)
        };
    }

    #[must_use]
    pub const fn display(&self) -> MeterDisplay {
        self.display
    }
    pub fn clear_clip(&mut self) {
        self.clip_age = CLIP_HOLD + CLIP_FADE;
        self.display.clip_alpha = 0.0;
    }
    #[must_use]
    pub fn moving(&self, fresh: bool) -> bool {
        fresh
            || self.display.peak_db > FLOOR_DB + 0.01
            || self.display.rms_db > FLOOR_DB + 0.01
            || self.display.held_db > FLOOR_DB + 0.01
            || self.display.clip_alpha > 0.0
    }
}

#[derive(Debug, Default)]
pub(crate) struct MeterState {
    ballistics: MeterBallistics,
    sequence: Option<u64>,
    received_at: Option<Instant>,
    redrawn_at: Option<Instant>,
}

impl MeterState {
    pub(crate) fn tick(&mut self, now: Instant, packet: MeterPacket) -> bool {
        if self.sequence != Some(packet.sequence) {
            if self
                .received_at
                .is_none_or(|at| now.saturating_duration_since(at) > STALE)
            {
                self.ballistics.forget_wire_held();
            }
            self.sequence = Some(packet.sequence);
            self.received_at = Some(now);
            self.ballistics.receive(packet);
        }
        let elapsed = self
            .redrawn_at
            .map_or(Duration::ZERO, |then| now.saturating_duration_since(then));
        self.redrawn_at = Some(now);
        let fresh = self
            .received_at
            .is_some_and(|at| now.saturating_duration_since(at) <= STALE);
        self.ballistics.advance(elapsed, fresh);
        self.ballistics.moving(fresh)
    }
    pub(crate) fn display(&self) -> MeterDisplay {
        self.ballistics.display()
    }
    pub(crate) fn clear_clip(&mut self) {
        self.ballistics.clear_clip();
    }
}

pub fn draw_meter<R: renderer::Renderer>(
    renderer: &mut R,
    style: &MeterStyle,
    bounds: Rectangle,
    display: MeterDisplay,
) -> Rectangle {
    let commands = MeterDrawCommands::new(bounds.width, display);
    fill_rect(renderer, bounds, style.track, None);
    let notch_x = bounds.x + bounds.width * meter_scale(-18.0);
    fill_rect(
        renderer,
        Rectangle {
            x: notch_x,
            width: style.notch_width,
            ..bounds
        },
        style.notch,
        None,
    );
    draw_zones(renderer, style, bounds, commands.peak, style.peak_alpha);
    draw_zones(renderer, style, bounds, commands.rms, 1.0);
    if let Some(hold_x) = commands.hold_x {
        let hold_color = if display.held_db >= -3.0 {
            style.red
        } else {
            style.hold
        };
        fill_rect(
            renderer,
            Rectangle {
                x: bounds.x + hold_x - style.hold_width,
                width: style.hold_width,
                ..bounds
            },
            hold_color,
            None,
        );
    }
    if display.clip_alpha > 0.0 {
        let mut red = style.red;
        red.a *= display.clip_alpha;
        fill_rect(
            renderer,
            Rectangle {
                x: bounds.x + bounds.width + style.clip_gap,
                width: style.clip_width,
                ..bounds
            },
            red,
            None,
        );
    }
    bounds
}

/// The matrix meter's single bar. Its scale is compressed into the
/// track-start-to-thumb span; only the clip cap keeps an absolute track
/// position. Unlike [`draw_meter`], this has no -18 dB notch.
pub(crate) fn draw_lid_meter<R: renderer::Renderer>(
    renderer: &mut R,
    style: &MeterStyle,
    bounds: Rectangle,
    thumb_x: f32,
    display: MeterDisplay,
) -> Rectangle {
    let commands = LidDrawCommands::new(bounds.width, thumb_x - bounds.x, display, style);
    fill_rect(renderer, bounds, style.track, None);
    fill_rect(
        renderer,
        Rectangle {
            y: bounds.center_y() - style.guide.width / 2.0,
            height: style.guide.width,
            ..bounds
        },
        style.guide.color,
        None,
    );
    let span = Rectangle {
        width: commands.span_width,
        ..bounds
    };
    // Cover the guide inside the admitted span before drawing its levels.
    fill_rect(renderer, span, style.track, None);
    draw_zones(renderer, style, span, commands.peak, style.peak_alpha);
    draw_zones(renderer, style, span, commands.rms, 1.0);
    if let Some(hold_x) = commands.hold_x {
        let hold_color = if display.held_db >= -3.0 {
            style.red
        } else {
            style.hold
        };
        fill_rect(
            renderer,
            Rectangle {
                x: bounds.x + hold_x,
                width: style.hold_width.min(commands.span_width),
                ..bounds
            },
            hold_color,
            None,
        );
    }
    if display.clip_alpha > 0.0 {
        let mut red = style.red;
        red.a *= display.clip_alpha;
        fill_rect(
            renderer,
            Rectangle {
                x: bounds.x + commands.clip_x,
                width: style.clip_width.min(bounds.width.max(0.0)),
                ..bounds
            },
            red,
            None,
        );
    }
    bounds
}

/// The level-dependent primitives shared by matrix and strip meters. Keeping
/// this plan separate makes the silent-floor drawing contract directly
/// testable without a renderer-specific pixel oracle.
#[derive(Clone, Copy, Debug, PartialEq)]
struct MeterDrawCommands {
    peak: MeterBands,
    rms: MeterBands,
    hold_x: Option<f32>,
}

/// Meter geometry in track coordinates so the bar and hold follow the
/// fader thumb while the clip cap stays at the end of the track.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LidDrawCommands {
    span_width: f32,
    peak: MeterBands,
    rms: MeterBands,
    hold_x: Option<f32>,
    clip_x: f32,
}

impl LidDrawCommands {
    fn new(width: f32, thumb_x: f32, display: MeterDisplay, style: &MeterStyle) -> Self {
        let width = width.max(0.0);
        let span_width = thumb_x.clamp(0.0, width);
        let hold_x = (display.held_db > FLOOR_DB).then(|| {
            let centre = span_width * meter_scale(display.held_db);
            (centre - style.hold_width / 2.0).clamp(0.0, (span_width - style.hold_width).max(0.0))
        });
        Self {
            span_width,
            peak: MeterBands::from_db(span_width, display.peak_db),
            rms: MeterBands::from_db(span_width, display.rms_db),
            hold_x,
            clip_x: (width - style.clip_width).max(0.0),
        }
    }
}

impl MeterDrawCommands {
    fn new(width: f32, display: MeterDisplay) -> Self {
        Self {
            peak: MeterBands::from_db(width, display.peak_db),
            rms: MeterBands::from_db(width, display.rms_db),
            hold_x: (display.held_db > FLOOR_DB)
                .then(|| width.max(0.0) * meter_scale(display.held_db)),
        }
    }
}

fn draw_zones<R: renderer::Renderer>(
    renderer: &mut R,
    style: &MeterStyle,
    bounds: Rectangle,
    bands: MeterBands,
    alpha: f32,
) {
    for ((x, width), mut color) in [bands.accent, bands.yellow, bands.red].into_iter().zip([
        style.accent,
        style.yellow,
        style.red,
    ]) {
        if width <= 0.0 {
            continue;
        }
        color.a *= alpha;
        renderer.fill_quad(
            Quad {
                bounds: Rectangle {
                    x: bounds.x + x,
                    width,
                    ..bounds
                },
                border: iced::Border::default(),
                shadow: iced::Shadow::default(),
                snap: false,
            },
            color,
        );
    }
}

pub(crate) fn operate_meter(
    operation: &mut dyn Operation,
    style: &MeterStyle,
    object_name: Option<&str>,
    bounds: Rectangle,
    packet: MeterPacket,
    display: MeterDisplay,
) {
    let mut semantics = Semantics::new("XMeter", Role::ProgressBar);
    semantics.object_name = object_name.map(str::to_owned);
    semantics.state.clip = true;
    semantics.accessible.value = Some(SemanticValue::Number(f64::from(packet.rms * 100.0)));
    semantics.accessible.min = Some(0.0);
    semantics.accessible.max = Some(100.0);
    operation.custom(None, bounds, &mut semantics);
    operation.traverse(&mut |operation| {
        let bands = MeterBands::from_db(bounds.width, display.rms_db);
        for ((x, width), color) in [bands.accent, bands.yellow, bands.red].into_iter().zip([
            style.accent,
            style.yellow,
            style.red,
        ]) {
            let mut band = rectangle_semantics(None, color);
            operation.custom(
                None,
                Rectangle {
                    x: bounds.x + x,
                    width,
                    ..bounds
                },
                &mut band,
            );
        }
    });
}

#[derive(Debug)]
pub struct XMeter {
    style: MeterStyle,
    packet: MeterPacket,
    width: Length,
    height: f32,
    object_name: Option<String>,
}

impl XMeter {
    #[must_use]
    pub fn new(level: f32, skin: &Skin) -> Self {
        Self::packet(MeterPacket::from_percent(level), skin)
    }
    #[must_use]
    pub fn packet(packet: MeterPacket, skin: &Skin) -> Self {
        let style = skin.style().meter(skin);
        Self {
            style,
            packet,
            width: Length::Fill,
            height: style.height,
            object_name: None,
        }
    }
    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }
    #[must_use]
    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }
    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for XMeter {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<MeterState>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(MeterState::default())
    }
    fn size(&self) -> Size<Length> {
        Size::new(self.width, Length::Fixed(self.height))
    }
    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, self.width, Length::Fixed(self.height))
    }
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<MeterState>();
        match event {
            Event::Window(window::Event::RedrawRequested(now)) => {
                if state.tick(*now, self.packet) {
                    if matches!(renderer, iced::Renderer::Secondary(_)) {
                        shell.request_redraw_at(*now + FALLBACK_FRAME);
                    } else {
                        shell.request_redraw();
                    }
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if cursor.is_over(layout.bounds()) =>
            {
                state.clear_clip();
                shell.request_redraw();
            }
            _ => {}
        }
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        draw_meter(
            renderer,
            &self.style,
            layout.bounds(),
            tree.state.downcast_ref::<MeterState>().display(),
        );
    }
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        operate_meter(
            operation,
            &self.style,
            self.object_name.as_deref(),
            layout.bounds(),
            self.packet,
            tree.state.downcast_ref::<MeterState>().display(),
        );
    }
}

impl<'a, Message: 'a> From<XMeter> for Element<'a, Message> {
    fn from(meter: XMeter) -> Self {
        Element::new(meter)
    }
}

/// Elapsed-time presentation for a dynamics gain-reduction meter. Positive
/// values mean attenuation in dB: deeper reduction attacks immediately and
/// recovery is capped at 40 dB/s.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GainReductionBallistics {
    displayed_db: f32,
    target_db: f32,
}

impl GainReductionBallistics {
    pub fn receive(&mut self, reduction_db: f32) {
        self.target_db = if reduction_db.is_finite() {
            reduction_db.clamp(0.0, 12.0)
        } else {
            0.0
        };
        self.displayed_db = self.displayed_db.max(self.target_db);
    }

    pub fn advance(&mut self, elapsed: Duration, fresh: bool) {
        let dt = elapsed.as_secs_f32().clamp(0.0, 0.1);
        let target = if fresh { self.target_db } else { 0.0 };
        if target >= self.displayed_db {
            self.displayed_db = target;
        } else {
            self.displayed_db = (self.displayed_db - 40.0 * dt).max(target);
        }
    }

    #[must_use]
    pub const fn displayed_db(self) -> f32 {
        self.displayed_db
    }
}

#[derive(Debug, Default)]
struct GainReductionState {
    ballistics: GainReductionBallistics,
    sequence: Option<u64>,
    received_at: Option<Instant>,
    redrawn_at: Option<Instant>,
}

impl GainReductionState {
    fn tick(&mut self, now: Instant, sequence: u64, reduction_db: f32) -> bool {
        if self.sequence != Some(sequence) {
            self.sequence = Some(sequence);
            self.received_at = Some(now);
            self.ballistics.receive(reduction_db);
        }
        let elapsed = self
            .redrawn_at
            .map_or(Duration::ZERO, |then| now.saturating_duration_since(then));
        self.redrawn_at = Some(now);
        let fresh = self
            .received_at
            .is_some_and(|at| now.saturating_duration_since(at) <= STALE);
        self.ballistics.advance(elapsed, fresh);
        fresh || self.ballistics.displayed_db() > 0.01
    }
}

/// The limiter's compact gain-reduction instrument. It shares the meter
/// track/red tokens but fills right-to-left over the accepted 0..12 dB range.
#[derive(Debug)]
pub struct XGainReductionMeter {
    style: MeterStyle,
    sequence: u64,
    reduction_db: f32,
    width: Length,
    height: f32,
    object_name: Option<String>,
}

impl XGainReductionMeter {
    #[must_use]
    pub fn new(sequence: u64, reduction_db: f32, skin: &Skin) -> Self {
        Self {
            style: skin.style().meter(skin),
            sequence,
            reduction_db,
            width: Length::Fill,
            height: 6.0,
            object_name: None,
        }
    }

    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for XGainReductionMeter {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<GainReductionState>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(GainReductionState::default())
    }
    fn size(&self) -> Size<Length> {
        Size::new(self.width, Length::Fixed(self.height))
    }
    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, self.width, Length::Fixed(self.height))
    }
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        if let Event::Window(window::Event::RedrawRequested(now)) = event
            && tree.state.downcast_mut::<GainReductionState>().tick(
                *now,
                self.sequence,
                self.reduction_db,
            )
        {
            if matches!(renderer, iced::Renderer::Secondary(_)) {
                shell.request_redraw_at(*now + FALLBACK_FRAME);
            } else {
                shell.request_redraw();
            }
        }
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        fill_rect(renderer, bounds, self.style.track, None);
        let reduction = tree
            .state
            .downcast_ref::<GainReductionState>()
            .ballistics
            .displayed_db();
        let width = bounds.width * (reduction / 12.0).clamp(0.0, 1.0);
        renderer.fill_quad(
            Quad {
                bounds: Rectangle {
                    x: bounds.x + bounds.width - width,
                    width,
                    ..bounds
                },
                border: iced::Border::default(),
                shadow: iced::Shadow::default(),
                snap: false,
            },
            self.style.red,
        );
    }
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let mut semantics = Semantics::new("Limiter gain reduction", Role::ProgressBar);
        semantics.object_name.clone_from(&self.object_name);
        semantics.accessible.value = Some(SemanticValue::Number(f64::from(
            tree.state
                .downcast_ref::<GainReductionState>()
                .ballistics
                .displayed_db(),
        )));
        semantics.accessible.min = Some(0.0);
        semantics.accessible.max = Some(12.0);
        operation.custom(None, layout.bounds(), &mut semantics);
    }
}

impl<'a, Message: 'a> From<XGainReductionMeter> for Element<'a, Message> {
    fn from(meter: XGainReductionMeter) -> Self {
        Element::new(meter)
    }
}

#[cfg(test)]
mod tests;
