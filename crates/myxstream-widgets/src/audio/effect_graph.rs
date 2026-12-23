//! `XEffectGraph`: the processor graphs of the effect editor and the output
//! limiter.
//!
//! A `canvas::Program` with two `Cache` layers: the **curve** layer
//! (background, grid, response or transfer curve, handles and labels) is
//! rebuilt only when a parameter, the size or the skin changes; the
//! **trace** layer (the measured timestamped three-second input, output and
//! gain-reduction history) is rebuilt at meter rate. Thumbnails (the 64 × 28 chain rows)
//! draw the simplified curve and take no input.
//!
//! Pointer gestures are mapped to parameter edits from the graph's
//! normalised `pointPressed/Dragged/Reset` and `wheelAdjusted` signals. The
//! screen coalesces the edits (150 ms for inserts, 50 ms for the limiter) and
//! publishes the chain.
//!
//! Only the production paths exist: every product graph sets
//! `exampleSignal: false`, so no fixture spectra or waveforms are drawn.
//!
//! `painting` draws the response curves and signal history.
//! `tests` covers processor data, rendering and gestures.

mod painting;

use painting::log_x;
pub use painting::{compressor_out, eq_band_db};

use std::cell::Cell;
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

use iced::advanced::mouse::{self, ScrollDelta};
use iced::keyboard;
use iced::widget::canvas::{self, Cache, Canvas, Event, Frame, Geometry};
use iced::{Color, Element, Length, Point, Rectangle, Size};

use super::meter::{MeterPacket, MeterState};
use super::style::EffectGraphStyle;
use super::support::{fraction_in, round_ties_up};
use crate::semantics::{Role, SemanticWidget, Semantics};
use crate::theme::{Roles, Skin};

const HISTORY_WINDOW: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq)]
struct SignalSample {
    at: Instant,
    input_db: Option<f32>,
    output_db: Option<f32>,
    gain_reduction_db: Option<f32>,
}

/// The graph vocabulary (`kind`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GraphKind {
    Equalizer,
    HighPass,
    LowPass,
    NoiseGate,
    Compressor,
    DeEsser,
    Limiter,
}

impl GraphKind {
    /// The insert kinds by their wire names (`EffectKind::as_str`).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "equalizer" => Self::Equalizer,
            "high_pass" => Self::HighPass,
            "low_pass" => Self::LowPass,
            "noise_gate" => Self::NoiseGate,
            "compressor" => Self::Compressor,
            "de_esser" => Self::DeEsser,
            "limiter" => Self::Limiter,
            _ => return None,
        })
    }
}

/// `eqKeys`: each band's frequency, gain, Q and
/// type parameter names (`parameter_specs(Equalizer)` order).
pub const EQ_KEYS: [[&str; 4]; 6] = [
    ["lowFreqHz", "lowGainDb", "lowQ", "lowType"],
    ["midFreqHz", "midGainDb", "midQ", "midType"],
    ["highFreqHz", "highGainDb", "highQ", "highType"],
    ["band4FreqHz", "band4GainDb", "band4Q", "band4Type"],
    ["band5FreqHz", "band5GainDb", "band5Q", "band5Type"],
    ["band6FreqHz", "band6GainDb", "band6Q", "band6Type"],
];

/// One equaliser band (`eqBands`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EqBand {
    pub frequency: f64,
    pub gain: f64,
    pub q: f64,
    /// `0` low shelf, `1` bell, `2` high shelf, `3` high-pass, `4` low-pass.
    pub band_type: f64,
}

/// The graph's inputs.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphValues {
    pub cutoff_hz: f64,
    pub focus_hz: f64,
    pub split_hz: f64,
    pub slope_db_oct: f64,
    pub threshold_db: f64,
    pub close_threshold_db: f64,
    pub ceiling_db: f64,
    pub ratio: f64,
    pub knee_db: f64,
    pub makeup_db: f64,
    pub bands: Vec<EqBand>,
    /// The gate's gestures read the raw thresholds. For drawing, a missing,
    /// zero or `NaN` open threshold falls back to −48 dBFS.
    pub open_threshold_dbfs: Option<f64>,
    pub close_threshold_dbfs: Option<f64>,
}

/// Uses the fallback for a missing number, zero or `NaN`.
fn nonzero_number_or(value: Option<f64>, fallback: f64) -> f64 {
    match value {
        Some(value) if value != 0.0 && !value.is_nan() => value,
        _ => fallback,
    }
}

impl GraphValues {
    /// The bindings of the focused editor and the chain thumbnail
    /// over an insert's parameters.
    #[must_use]
    pub fn from_parameters(kind: GraphKind, parameter: impl Fn(&str) -> Option<f64>) -> Self {
        let threshold_db = match kind {
            GraphKind::Compressor | GraphKind::DeEsser => {
                parameter("thresholdDbfs").unwrap_or(-48.0)
            }
            _ => nonzero_number_or(parameter("openThresholdDbfs"), -48.0),
        };
        let bands = if kind == GraphKind::Equalizer {
            let count = nonzero_number_or(parameter("bandCount"), 3.0).clamp(0.0, 6.0);
            EQ_KEYS
                .iter()
                .enumerate()
                .take_while(|(index, _)| f64::from(u8::try_from(*index).unwrap_or(u8::MAX)) < count)
                .map(|(index, keys)| {
                    let [frequency, gain, q, band_type] = keys;
                    // The daemon always sends the complete set;
                    // these stand-ins only keep a partial map drawable.
                    EqBand {
                        frequency: parameter(frequency).unwrap_or(1000.0),
                        gain: parameter(gain).unwrap_or(0.0),
                        q: parameter(q).unwrap_or(1.0),
                        band_type: parameter(band_type)
                            .unwrap_or_else(|| f64::from(u8::try_from(index).unwrap_or(u8::MAX))),
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        Self {
            cutoff_hz: nonzero_number_or(parameter("frequencyHz"), 80.0),
            focus_hz: nonzero_number_or(parameter("focusHz"), 4000.0),
            split_hz: nonzero_number_or(parameter("splitHz"), 1500.0),
            slope_db_oct: nonzero_number_or(parameter("slopeDbOct"), 12.0),
            threshold_db,
            close_threshold_db: nonzero_number_or(
                parameter("closeThresholdDbfs"),
                threshold_db - 6.0,
            ),
            ceiling_db: -1.0,
            ratio: nonzero_number_or(parameter("ratio"), 4.0),
            knee_db: nonzero_number_or(parameter("kneeDb"), 0.0),
            makeup_db: nonzero_number_or(parameter("makeupDb"), 0.0),
            bands,
            open_threshold_dbfs: parameter("openThresholdDbfs"),
            close_threshold_dbfs: parameter("closeThresholdDbfs"),
        }
    }

    /// The output limiter's graph: the
    /// active ceiling, else −1.
    #[must_use]
    pub fn limiter(ceiling_dbtp: Option<f64>) -> Self {
        let mut values = Self::from_parameters(GraphKind::Limiter, |_| None);
        values.ceiling_db = ceiling_dbtp.unwrap_or(-1.0);
        values
    }

    fn hash_into(&self, hasher: &mut DefaultHasher) {
        for value in [
            self.cutoff_hz,
            self.focus_hz,
            self.split_hz,
            self.slope_db_oct,
            self.threshold_db,
            self.close_threshold_db,
            self.ceiling_db,
            self.ratio,
            self.knee_db,
            self.makeup_db,
        ] {
            value.to_bits().hash(hasher);
        }
        for band in &self.bands {
            for value in [band.frequency, band.gain, band.q, band.band_type] {
                value.to_bits().hash(hasher);
            }
        }
        self.open_threshold_dbfs.map(f64::to_bits).hash(hasher);
        self.close_threshold_dbfs.map(f64::to_bits).hash(hasher);
    }
}

/// The bounded measured level history a gate or limiter graph traces: the
/// output RMS in dBFS per meter frame, `None` for an explicit gap.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SignalHistory {
    samples: VecDeque<SignalSample>,
    generation: u64,
    synthetic_at: Option<Instant>,
    render_at: Option<Instant>,
}

impl SignalHistory {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends one synthetic 50 ms frame for fixtures and compatibility.
    pub fn push(&mut self, output_db: Option<f32>) {
        let at = self
            .synthetic_at
            .map_or_else(Instant::now, |at| at + Duration::from_millis(50));
        self.synthetic_at = Some(at);
        self.push_at(at, output_db, output_db, None);
    }

    /// Adds one timestamped input/output/reduction sample and keeps the
    /// three-second visible window plus one leading continuity sample.
    pub fn push_at(
        &mut self,
        at: Instant,
        input_db: Option<f32>,
        output_db: Option<f32>,
        gain_reduction_db: Option<f32>,
    ) {
        self.samples.push_back(SignalSample {
            at,
            input_db,
            output_db,
            gain_reduction_db,
        });
        let cutoff = at.checked_sub(HISTORY_WINDOW).unwrap_or(at);
        while self.samples.len() > 2 && self.samples.get(1).is_some_and(|sample| sample.at < cutoff)
        {
            let _ = self.samples.pop_front();
        }
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn set_latest_gain_reduction(&mut self, at: Instant, gain_reduction_db: f32) {
        if let Some(sample) = self.samples.back_mut()
            && sample.at == at
        {
            sample.gain_reduction_db = Some(gain_reduction_db);
            self.generation = self.generation.wrapping_add(1);
        } else {
            self.push_at(at, None, None, Some(gain_reduction_db));
        }
    }

    /// Pins the history clock for deterministic render fixtures only.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pin_render_time(&mut self, at: Instant) {
        self.render_at = Some(at);
        self.generation = self.generation.wrapping_add(1);
    }

    /// Drops the history (a stale or regenerated source).
    pub fn clear(&mut self) {
        self.samples.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = Option<f32>> + '_ {
        self.samples.iter().map(|sample| sample.output_db)
    }
}

/// One parameter write.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParameterEdit {
    pub key: &'static str,
    pub value: f64,
}

/// What a graph gesture asks the screen to do.
#[derive(Clone, Debug, PartialEq)]
pub enum GraphEvent {
    /// `pointPressed`: an EQ press selects the nearest band (`selectedEqBand`);
    /// the screen starts a
    /// drag (`chainView.dragging = true`).
    Pressed { band: Option<usize> },
    /// `pointDragged` / `wheelAdjusted`: coalesced parameter writes.
    Edited(Vec<ParameterEdit>),
    /// `pointReset` (a double-click): the parameter back to its default.
    Reset {
        band: Option<usize>,
        edit: ParameterEdit,
    },
    /// `pointReleased`: flush the coalesced edit.
    Released,
}

/// The pointer's gesture state, kept in the widget tree.
#[derive(Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent pointer, tween and hover facts belong to one canvas state"
)]
pub struct GraphState {
    curve: Cache,
    trace: Cache,
    curve_key: Cell<Option<u64>>,
    trace_key: Cell<Option<u64>>,
    curve_builds: Cell<u64>,
    trace_builds: Cell<u64>,
    pressed: bool,
    band: Option<usize>,
    close_drag: bool,
    modifiers: keyboard::Modifiers,
    last_click: Option<mouse::Click>,
    last_position: Option<Point>,
    now: Option<Instant>,
    meter: MeterState,
    shown: Option<GraphValues>,
    tween_from: Option<GraphValues>,
    tween_target: Option<GraphValues>,
    tween_started: Option<Instant>,
    direct_edit: bool,
    hovered_band: Option<usize>,
    handle_hot: bool,
}

impl std::fmt::Debug for GraphState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GraphState")
            .field("pressed", &self.pressed)
            .field("band", &self.band)
            .field("close_drag", &self.close_drag)
            .field("curve_builds", &self.curve_builds.get())
            .field("trace_builds", &self.trace_builds.get())
            .finish_non_exhaustive()
    }
}

impl GraphState {
    /// How often each layer has been rebuilt (cache verification).
    #[must_use]
    pub fn builds(&self) -> (u64, u64) {
        (self.curve_builds.get(), self.trace_builds.get())
    }

    fn animate_values(&mut self, target: &GraphValues, now: Instant, immediate: bool) -> bool {
        // clone: the widget state owns the displayed parameter snapshot across frames.
        let shown = self.shown.get_or_insert_with(|| target.clone());
        if self.tween_target.as_ref() != Some(target) && shown != target {
            if immediate {
                // clone: the displayed snapshot remains owned after the borrowed update returns.
                *shown = target.clone();
                self.tween_from = None;
                // clone: the state retains the latest target to detect future external changes.
                self.tween_target = Some(target.clone());
                self.tween_started = None;
                return false;
            }
            // clone: a tween retains its independent starting parameter snapshot.
            self.tween_from = Some(shown.clone());
            // clone: a tween retains its independent target parameter snapshot.
            self.tween_target = Some(target.clone());
            self.tween_started = Some(now);
        }
        let (Some(from), Some(to), Some(started)) =
            (&self.tween_from, &self.tween_target, self.tween_started)
        else {
            return false;
        };
        let linear = now.saturating_duration_since(started).as_secs_f64() / 0.160;
        if linear >= 1.0 {
            // clone: the displayed snapshot must survive clearing the borrowed tween source.
            self.shown = Some(to.clone());
            self.tween_from = None;
            self.tween_started = None;
            false
        } else {
            let eased = 1.0 - (1.0 - linear.clamp(0.0, 1.0)).powi(3);
            self.shown = Some(interpolate_values(from, to, eased));
            true
        }
    }
}

fn interpolate_values(from: &GraphValues, to: &GraphValues, t: f64) -> GraphValues {
    let lerp = |a: f64, b: f64| a + (b - a) * t;
    let bands = if from.bands.len() == to.bands.len() {
        from.bands
            .iter()
            .zip(&to.bands)
            .map(|(a, b)| EqBand {
                frequency: lerp(a.frequency, b.frequency),
                gain: lerp(a.gain, b.gain),
                q: lerp(a.q, b.q),
                band_type: b.band_type,
            })
            .collect()
    } else {
        // clone: a shape change takes the complete target band collection.
        to.bands.clone()
    };
    GraphValues {
        cutoff_hz: lerp(from.cutoff_hz, to.cutoff_hz),
        focus_hz: lerp(from.focus_hz, to.focus_hz),
        split_hz: lerp(from.split_hz, to.split_hz),
        slope_db_oct: lerp(from.slope_db_oct, to.slope_db_oct),
        threshold_db: lerp(from.threshold_db, to.threshold_db),
        close_threshold_db: lerp(from.close_threshold_db, to.close_threshold_db),
        ceiling_db: lerp(from.ceiling_db, to.ceiling_db),
        ratio: lerp(from.ratio, to.ratio),
        knee_db: lerp(from.knee_db, to.knee_db),
        makeup_db: lerp(from.makeup_db, to.makeup_db),
        bands,
        open_threshold_dbfs: to.open_threshold_dbfs,
        close_threshold_dbfs: to.close_threshold_dbfs,
    }
}

/// One processor graph.
#[expect(
    clippy::struct_excessive_bools,
    reason = "orthogonal display, motion and interaction inputs mirror widget properties"
)]
pub struct XEffectGraph<'a> {
    kind: GraphKind,
    values: &'a GraphValues,
    defaults: &'a [(&'a str, f64, f64, f64)],
    history: Option<&'a SignalHistory>,
    signal: Option<MeterPacket>,
    selected_band: usize,
    thumbnail: bool,
    curve_color: Color,
    roles: Roles,
    /// The skin's frame, strokes and handle.
    style: EffectGraphStyle,
    width: Length,
    height: Length,
    pub(super) semantic_names: (Option<String>, Option<String>),
    reduced_motion: bool,
    hovered_band: Option<usize>,
    handle_hot: bool,
    handle_pressed: bool,
}

impl std::fmt::Debug for XEffectGraph<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("XEffectGraph")
            .field("kind", &self.kind)
            .field("values", self.values)
            .field("thumbnail", &self.thumbnail)
            .field("selected_band", &self.selected_band)
            .finish_non_exhaustive()
    }
}

impl<'a> XEffectGraph<'a> {
    /// `defaults` must be `myxstream_mixer::parameter_specs(kind)`:
    /// `(name, min, max, default)` rows; the graph restates no bounds
    /// The screen has to pass it for every editor graph:
    /// double-click resets read the defaults from it, and the gate's drags
    /// clamp to its min/max (the daemon's −80…0). With
    /// an empty slice no reset is published and a gate drag can reach the
    /// −90, which audiod rejects. Only thumbnails and the limiter
    /// (whose reset is the literal −1) may pass `&[]`.
    #[must_use]
    pub fn new(
        kind: GraphKind,
        values: &'a GraphValues,
        defaults: &'a [(&'a str, f64, f64, f64)],
        skin: &Skin,
    ) -> Self {
        let roles = *skin.roles();
        Self {
            kind,
            values,
            defaults,
            history: None,
            signal: None,
            selected_band: 1,
            thumbnail: false,
            curve_color: roles.accent,
            roles,
            style: skin.style().effect_graph(skin),
            width: Length::Fill,
            height: Length::Fixed(128.0),
            semantic_names: (None, None),
            reduced_motion: skin.motion().reduced,
            hovered_band: None,
            handle_hot: false,
            handle_pressed: false,
        }
    }

    /// `signalHistory` (gate: the channel's pre/strip RMS; limiter: the
    /// output's virt RMS).
    #[must_use]
    pub fn history(mut self, history: &'a SignalHistory) -> Self {
        self.history = Some(history);
        self
    }

    /// Supplies the same live packet as the associated strip meter.
    #[must_use]
    pub fn signal(mut self, signal: MeterPacket) -> Self {
        self.signal = Some(signal);
        self
    }

    /// The selected band (default 1).
    #[must_use]
    pub fn selected_band(mut self, band: usize) -> Self {
        self.selected_band = band;
        self
    }

    /// A 64 × 28 chain thumbnail: simplified curve, no input.
    #[must_use]
    pub fn thumbnail(mut self, thumbnail: bool) -> Self {
        self.thumbnail = thumbnail;
        if thumbnail {
            self.width = Length::Fixed(64.0);
            self.height = Length::Fixed(28.0);
        }
        self
    }

    /// `curveColor` (thumbnails: accent when the row is selected, else
    /// `textBody`).
    #[must_use]
    pub fn curve_color(mut self, color: Color) -> Self {
        self.curve_color = color;
        self
    }

    #[must_use]
    pub fn size(mut self, width: impl Into<Length>, height: impl Into<Length>) -> Self {
        self.width = width.into();
        self.height = height.into();
        self
    }

    #[must_use]
    pub fn object_name(mut self, object_name: impl Into<String>) -> Self {
        self.semantic_names.0 = Some(object_name.into());
        self
    }

    /// `selectedEqKey`: the band index clamped
    /// to the band count.
    fn eq_band(&self, band: usize) -> usize {
        band.min(self.values.bands.len().saturating_sub(1))
    }

    /// `value` clamped to `key`'s `parameter_specs` bounds, when the screen
    /// passed that row.
    fn spec_clamp(&self, key: &str, value: f64) -> f64 {
        self.defaults
            .iter()
            .find(|(name, ..)| *name == key)
            .map_or(value, |(_, min, max, _)| value.clamp(*min, *max))
    }

    fn default_of(&self, key: &str) -> Option<f64> {
        self.defaults
            .iter()
            .find(|(name, ..)| *name == key)
            .map(|(.., default)| *default)
    }

    /// The parameter a key currently holds, for the unchanged-value skip of
    /// `setParameterCoalesced`.
    fn current(&self, key: &str) -> Option<f64> {
        if let Some((band, field)) = EQ_KEYS.iter().enumerate().find_map(|(band, keys)| {
            keys.iter()
                .position(|name| *name == key)
                .map(|field| (band, field))
        }) {
            let band = self.values.bands.get(band)?;
            return Some(match field {
                0 => band.frequency,
                1 => band.gain,
                2 => band.q,
                _ => band.band_type,
            });
        }
        Some(match key {
            "frequencyHz" => self.values.cutoff_hz,
            "openThresholdDbfs" => return self.values.open_threshold_dbfs,
            "closeThresholdDbfs" => return self.values.close_threshold_dbfs,
            "thresholdDbfs" => self.values.threshold_db,
            "focusHz" => self.values.focus_hz,
            "ceilingDbtp" => self.values.ceiling_db,
            _ => return None,
        })
    }

    #[expect(
        clippy::float_cmp,
        reason = "numeric equality treats the two signs of zero as equal"
    )]
    fn edit(&self, key: &'static str, value: f64) -> Option<ParameterEdit> {
        let unchanged = self.current(key).is_some_and(|current| current == value);
        (!unchanged).then_some(ParameterEdit { key, value })
    }

    /// `onPointPressed`: the nearest EQ band,
    /// and whether a gate press grabs the close threshold.
    #[must_use]
    pub fn press(&self, x: f64, y: f64, height: f64) -> (Option<usize>, bool) {
        match self.kind {
            GraphKind::NoiseGate => {
                // The raw parameters: a missing value becomes `NaN`, so
                // the comparison is false and the open threshold is dragged.
                let line = |db: f64| (8.0 + (height - 16.0) * (-db / 90.0)) / height;
                let open = line(self.values.open_threshold_dbfs.unwrap_or(f64::NAN));
                let close = line(self.values.close_threshold_dbfs.unwrap_or(f64::NAN));
                (None, (y - close).abs() < (y - open).abs())
            }
            GraphKind::Equalizer => {
                let (mut best, mut distance) = (0, 2.0);
                for (index, band) in self.values.bands.iter().enumerate() {
                    let band_x = (band.frequency.max(20.0) / 20.0).ln() / 1000.0_f64.ln();
                    let delta = (x - band_x).abs();
                    if delta < distance {
                        distance = delta;
                        best = index;
                    }
                }
                (Some(best), false)
            }
            _ => (None, false),
        }
    }

    fn hovered_handle(&self, bounds: Rectangle, position: Point) -> (Option<usize>, bool) {
        let (w, h) = (
            f64::from(bounds.width) - 2.0,
            f64::from(bounds.height) - 2.0,
        );
        let px = f64::from(position.x - bounds.x) - 1.0;
        let py = f64::from(position.y - bounds.y) - 1.0;
        let near = |x: f64, y: f64| (px - x).hypot(py - y) <= 8.0;
        match self.kind {
            GraphKind::Equalizer => {
                let mut nearest = None;
                let mut distance = 8.0;
                for (index, band) in self.values.bands.iter().enumerate() {
                    let x = w * log_x(band.frequency.max(20.0));
                    let y = self.eq_response(x / w, h);
                    let candidate = (px - x).hypot(py - y);
                    if candidate <= distance {
                        nearest = Some(index);
                        distance = candidate;
                    }
                }
                (nearest, nearest.is_some())
            }
            GraphKind::HighPass | GraphKind::LowPass => {
                let t = log_x(self.values.cutoff_hz);
                let frequency = 20.0 * 1000.0_f64.powf(t);
                let ratio = if self.kind == GraphKind::HighPass {
                    self.values.cutoff_hz / frequency
                } else {
                    frequency / self.values.cutoff_hz
                };
                let db = -10.0
                    * (1.0 + ratio.powf(2.0 * (self.values.slope_db_oct / 6.0).max(1.0))).log10();
                (
                    None,
                    near(w * t, h * (0.37 + 0.48 * (-db).min(42.0) / 42.0)),
                )
            }
            GraphKind::DeEsser => (None, near(w * log_x(self.values.focus_hz), h * 0.5)),
            GraphKind::Compressor => {
                let x = w * (self.values.threshold_db + 60.0) / 60.0;
                let output = compressor_out(self.values, self.values.threshold_db);
                (None, near(x, h - h * (output + 60.0) / 60.0))
            }
            GraphKind::NoiseGate | GraphKind::Limiter => (None, false),
        }
    }

    /// `onPointDragged`. `x`, `y` are the pointer as a
    /// fraction of the graph, `height` its height in pixels.
    #[must_use]
    pub fn drag(
        &self,
        x: f64,
        y: f64,
        fine: bool,
        band: usize,
        close_drag: bool,
        height: f64,
    ) -> Vec<ParameterEdit> {
        let snap = |value: f64, step: f64| round_ties_up(value / step) * step;
        let mut edits = Vec::with_capacity(2);
        match self.kind {
            GraphKind::Equalizer => {
                let band = self.eq_band(band);
                let Some(keys) = EQ_KEYS.get(band) else {
                    return edits;
                };
                let hz = (20.0 * 1000.0_f64.powf(x)).clamp(20.0, 20_000.0);
                // `low` 40–400, `mid` 200–8000, `high` 2000–16000, others
                // 20–20000.
                let (low, high) = match band {
                    0 => (40.0, 400.0),
                    1 => (200.0, 8000.0),
                    2 => (2000.0, 16_000.0),
                    _ => (20.0, 20_000.0),
                };
                let hz = hz.clamp(low, high);
                let db = ((0.5 - y) * 36.0).clamp(-18.0, 18.0);
                edits.extend(self.edit(keys[0], snap(hz, if fine { 1.0 } else { 5.0 })));
                let band_type = self
                    .values
                    .bands
                    .get(band)
                    .map_or(0.0, |band| band.band_type);
                if band_type < 3.0 {
                    edits.extend(self.edit(keys[1], snap(db, if fine { 0.1 } else { 0.5 })));
                }
            }
            GraphKind::HighPass | GraphKind::LowPass => {
                let value = snap(
                    20.0 * 1000.0_f64.powf(x.clamp(0.0, 1.0)),
                    if fine { 1.0 } else { 5.0 },
                );
                let value = if self.kind == GraphKind::HighPass {
                    value.clamp(20.0, 1000.0)
                } else {
                    value.clamp(1000.0, 20_000.0)
                };
                edits.extend(self.edit("frequencyHz", value));
            }
            GraphKind::NoiseGate => {
                let value = snap(
                    -90.0 * (y * height - 8.0) / (height - 16.0),
                    if fine { 0.1 } else { 1.0 },
                );
                // Each threshold stays on its side of the other;
                // a missing raw bound suppresses the write.
                let (key, bounded) = if close_drag {
                    (
                        "closeThresholdDbfs",
                        self.values
                            .open_threshold_dbfs
                            .map(|open| value.min(open).max(-90.0)),
                    )
                } else {
                    (
                        "openThresholdDbfs",
                        self.values
                            .close_threshold_dbfs
                            .map(|close| value.min(0.0).max(close)),
                    )
                };
                // A −90 floor would lie outside the daemon's
                // −80…0 (`parameter_specs`), and a drag below −80 would
                // publish a chain audiod rejects. Clamp to the parameter
                // row's bounds.
                if let Some(value) = bounded {
                    edits.extend(self.edit(key, self.spec_clamp(key, value)));
                }
            }
            GraphKind::DeEsser => {
                let value = (20.0 * 1000.0_f64.powf(x)).clamp(1000.0, 10_000.0);
                edits.extend(self.edit("focusHz", snap(value, if fine { 1.0 } else { 10.0 })));
            }
            GraphKind::Compressor => {
                let value = snap(-60.0 + 60.0 * x, if fine { 0.1 } else { 1.0 }).clamp(-60.0, 0.0);
                edits.extend(self.edit("thresholdDbfs", value));
            }
            GraphKind::Limiter => {
                let amplitude = (height / 2.0 - y * height).abs() / (height / 2.0 - 6.0);
                let db = 20.0 * amplitude.max(0.001).log10();
                let value = snap(db, if fine { 0.01 } else { 0.1 }).clamp(-6.0, 0.0);
                edits.extend(self.edit("ceilingDbtp", value));
            }
        }
        edits
    }

    /// `onPointReset` (the limiter's −1). `None` when the parameter has no
    /// default (`resetParameter` returns without writing).
    #[must_use]
    pub fn reset(&self, band: usize, close_drag: bool) -> Option<ParameterEdit> {
        let key = match self.kind {
            GraphKind::Equalizer => EQ_KEYS.get(self.eq_band(band))?[1],
            GraphKind::DeEsser => "focusHz",
            GraphKind::NoiseGate if close_drag => "closeThresholdDbfs",
            GraphKind::NoiseGate => "openThresholdDbfs",
            GraphKind::Compressor => "thresholdDbfs",
            GraphKind::HighPass | GraphKind::LowPass => "frequencyHz",
            GraphKind::Limiter => {
                return Some(ParameterEdit {
                    key: "ceilingDbtp",
                    value: -1.0,
                });
            }
        };
        self.default_of(key)
            .map(|value| ParameterEdit { key, value })
    }

    /// `onWheelAdjusted`: the selected band's
    /// Q by ±0.1 (Shift ±0.01), 0.1…10, rounded to 0.01.
    #[must_use]
    pub fn wheel(&self, steps: f64, fine: bool) -> Option<ParameterEdit> {
        if self.kind != GraphKind::Equalizer {
            return None;
        }
        let band = self.eq_band(self.selected_band);
        let keys = EQ_KEYS.get(band)?;
        let old = nonzero_number_or(self.values.bands.get(band).map(|band| band.q), 1.0);
        let step = if fine { 0.01 } else { 0.1 };
        let value = (round_ties_up((old + steps * step) * 100.0) / 100.0).clamp(0.1, 10.0);
        self.edit(keys[2], value)
    }

    fn curve_key(&self, size: Size) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.kind.hash(&mut hasher);
        self.thumbnail.hash(&mut hasher);
        self.selected_band.hash(&mut hasher);
        size.width.to_bits().hash(&mut hasher);
        size.height.to_bits().hash(&mut hasher);
        for color in [
            self.curve_color,
            self.roles.accent,
            self.roles.green,
            self.roles.red,
            self.roles.bg,
            self.roles.bg_deeper,
            self.roles.text_body,
            self.roles.text_secondary,
            self.roles.border_divider,
            self.roles.state_fill,
            self.style.background,
            self.style.frame.color,
            self.style.grid.color,
        ] {
            color.into_rgba8().hash(&mut hasher);
        }
        for width in [
            self.style.frame.width,
            self.style.grid.width,
            self.style.guide_width,
            self.style.curve_width,
            self.style.thumbnail_width,
            self.style.handle,
            self.style.handle_edge,
        ] {
            width.to_bits().hash(&mut hasher);
        }
        self.values.hash_into(&mut hasher);
        hasher.finish()
    }

    fn has_trace(&self) -> bool {
        !self.thumbnail
            && matches!(self.kind, GraphKind::NoiseGate | GraphKind::Limiter)
            && self.history.is_some_and(|history| history.len() > 1)
    }

    fn trace_key(&self, size: Size) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.kind.hash(&mut hasher);
        size.width.to_bits().hash(&mut hasher);
        size.height.to_bits().hash(&mut hasher);
        self.roles.green.into_rgba8().hash(&mut hasher);
        self.roles.text_secondary.into_rgba8().hash(&mut hasher);
        self.style.curve_width.to_bits().hash(&mut hasher);
        if let Some(history) = self.history {
            history.generation.hash(&mut hasher);
            history.len().hash(&mut hasher);
        }
        hasher.finish()
    }

    #[must_use]
    pub fn into_element(self) -> Element<'a, GraphEvent> {
        let mut semantics = Semantics::new("XEffectGraph", Role::Image);
        super::effect_graph_accessibility::populate(&mut semantics, &self.semantic_names);
        if self.kind == GraphKind::Equalizer {
            semantics.accessible.current_index =
                Some(i64::try_from(self.eq_band(self.selected_band)).unwrap_or(i64::MAX));
        }
        // A thumbnail's pointer handling is disabled, not the item.
        semantics.actions.press = !self.thumbnail;
        let (width, height) = (self.width, self.height);
        SemanticWidget::new(semantics, Canvas::new(self).width(width).height(height)).into()
    }
}

impl canvas::Program<GraphEvent> for XEffectGraph<'_> {
    type State = GraphState;

    #[expect(
        clippy::too_many_lines,
        reason = "one event dispatcher keeps the canvas gesture state transitions together"
    )]
    fn update(
        &self,
        state: &mut GraphState,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<GraphEvent>> {
        if let Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            state.now = Some(*now);
            let direct = std::mem::take(&mut state.direct_edit);
            let tween_active =
                state.animate_values(self.values, *now, self.reduced_motion || direct);
            if tween_active {
                state.curve.clear();
            }
            let trace_active = self
                .history
                .and_then(|history| history.samples.back())
                .is_some_and(|sample| now.saturating_duration_since(sample.at) <= HISTORY_WINDOW);
            if trace_active {
                state.trace.clear();
            }
            let meter_active = self
                .signal
                .is_some_and(|signal| state.meter.tick(*now, signal));
            if trace_active || meter_active || tween_active {
                return Some(canvas::Action::request_redraw());
            }
        }
        if let Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) = event {
            state.modifiers = *modifiers;
            return None;
        }
        // A thumbnail takes no pointer input.
        if self.thumbnail {
            return None;
        }
        let height = f64::from(bounds.height);
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let position = cursor.position_over(bounds)?;
                let (hovered_band, handle_hot) = self.hovered_handle(bounds, position);
                state.hovered_band = hovered_band;
                state.handle_hot = handle_hot;
                let (x, y) = fraction_in(bounds, position.x, position.y);
                let (band, close_drag) = self.press(x, y, height);
                state.pressed = true;
                state.last_position = Some(position);
                state.band = band;
                state.close_drag = close_drag;
                let click = mouse::Click::new(position, mouse::Button::Left, state.last_click);
                state.last_click = Some(click);
                let message = if click.kind() == mouse::click::Kind::Double {
                    // The press is handled first, then the double click.
                    match self.reset(band.unwrap_or(self.selected_band), close_drag) {
                        Some(edit) => GraphEvent::Reset { band, edit },
                        None => GraphEvent::Pressed { band },
                    }
                } else {
                    GraphEvent::Pressed { band }
                };
                Some(canvas::Action::publish(message).and_capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.pressed => {
                // The event's position is window space; a scrollable parent
                // translates only `cursor`, which leaves it levitating
                // outside its viewport.
                let position = cursor.land().position()?;
                // `onPositionChanged` fires on a change only.
                if state.last_position == Some(position) {
                    return Some(canvas::Action::capture());
                }
                state.last_position = Some(position);
                let (hovered_band, handle_hot) = self.hovered_handle(bounds, position);
                state.hovered_band = hovered_band;
                state.handle_hot = handle_hot;
                state.curve.clear();
                let (x, y) = fraction_in(bounds, position.x, position.y);
                let edits = self.drag(
                    x,
                    y,
                    state.modifiers.shift(),
                    state.band.unwrap_or(self.selected_band),
                    state.close_drag,
                    height,
                );
                state.direct_edit = true;
                Some(if edits.is_empty() {
                    canvas::Action::capture()
                } else {
                    canvas::Action::publish(GraphEvent::Edited(edits)).and_capture()
                })
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.pressed => {
                state.pressed = false;
                state.curve.clear();
                Some(canvas::Action::publish(GraphEvent::Released).and_capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let next = cursor
                    .position_over(bounds)
                    .map_or((None, false), |position| {
                        self.hovered_handle(bounds, position)
                    });
                if (state.hovered_band, state.handle_hot) == next {
                    None
                } else {
                    state.hovered_band = next.0;
                    state.handle_hot = next.1;
                    state.curve.clear();
                    Some(canvas::Action::request_redraw())
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                state.hovered_band = None;
                state.handle_hot = false;
                state.curve.clear();
                Some(canvas::Action::request_redraw())
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if cursor.is_over(bounds) => {
                state.direct_edit = true;
                // `angleDelta.y / 120` notches; a pixel delta counts 60 px a
                // notch, the matrix's rule.
                let steps = match delta {
                    ScrollDelta::Lines { y, .. } => f64::from(*y),
                    ScrollDelta::Pixels { y, .. } => f64::from(*y) / 60.0,
                };
                // The wheel is accepted for every editor kind;
                // only the EQ turns it into a Q edit.
                Some(match self.wheel(steps, state.modifiers.shift()) {
                    Some(edit) => {
                        canvas::Action::publish(GraphEvent::Edited(vec![edit])).and_capture()
                    }
                    None => canvas::Action::capture(),
                })
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &GraphState,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let values = state.shown.as_ref().unwrap_or(self.values);
        let graph = XEffectGraph {
            kind: self.kind,
            values,
            defaults: self.defaults,
            history: self.history,
            signal: self.signal,
            selected_band: self.selected_band,
            thumbnail: self.thumbnail,
            curve_color: self.curve_color,
            roles: self.roles,
            style: self.style,
            width: self.width,
            height: self.height,
            semantic_names: (None, None),
            reduced_motion: self.reduced_motion,
            hovered_band: state.hovered_band,
            handle_hot: state.handle_hot || state.pressed,
            handle_pressed: state.pressed,
        };
        let size = bounds.size();
        let curve_key = graph.curve_key(size);
        if state.curve_key.get() != Some(curve_key) {
            state.curve.clear();
            state.curve_key.set(Some(curve_key));
        }
        let curve = state.curve.draw(renderer, size, |frame| {
            state.curve_builds.set(state.curve_builds.get() + 1);
            graph.draw_curve(frame);
        });
        if !graph.has_trace() {
            if graph.signal.is_none() {
                return vec![curve];
            }
            let mut live = Frame::new(renderer, size);
            graph.draw_live(&mut live, state.meter.display());
            return vec![curve, live.into_geometry()];
        }
        let trace_key = graph.trace_key(size);
        if state.trace_key.get() != Some(trace_key) {
            state.trace.clear();
            state.trace_key.set(Some(trace_key));
        }
        let trace = state.trace.draw(renderer, size, |frame| {
            state.trace_builds.set(state.trace_builds.get() + 1);
            graph.draw_trace(frame, state.now);
        });
        if graph.signal.is_some() {
            let mut live = Frame::new(renderer, size);
            graph.draw_live(&mut live, state.meter.display());
            vec![curve, trace, live.into_geometry()]
        } else {
            vec![curve, trace]
        }
    }
}

#[cfg(test)]
mod tests;
