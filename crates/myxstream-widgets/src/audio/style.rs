//! [`AudioStyle`]: the style functions of the Audio Desk widgets
//! (fader groove, meter, matrix cell).
//!
//! The product skin's values are in `audio/<skin>_style.rs`, the test
//! skin's in `audio/test_skin_style.rs`. See [`crate::style`] for the rules.
//!
//! # Layout or look
//!
//! Layout, hit targets and behaviour are skin-independent; a
//! style function decides only decoration. Every number of the audio widgets
//! is sorted into one of the two. When a number is unclear it stays layout:
//! a wrongly frozen value costs one line later, a wrongly skinned one moves
//! Tier A geometry.
//!
//! **Fixed layout metrics**
//!
//! | Value | Where | Why layout |
//! |---|---|---|
//! | `FADER_COLUMN_FLOOR` 200, `HEADER_COLUMN_MAX` 232, `OUTPUT_COLUMN_MIN` 220 | `matrix.rs` | column envelope |
//! | `SHORT_MATRIX` 220, `SHORT_HEADER_HEIGHT` 78 | `matrix.rs` | header breakpoint |
//! | `FADER_METRICS_HEIGHT` 17 | `matrix.rs` | the 109 px row of every captured dump |
//! | `CURSOR_MARGIN` 8, `WHEEL_LINE_PIXELS` 60 | `matrix.rs` | `ensureVisible` and the wheel step (behaviour) |
//! | `SIDE_PADDING` 12 and the 12 px default top/bottom inset | `matrix.rs` | the cell's own padding; the row formula counts them |
//! | `FRAME_INSET` 1 | `matrix.rs` | the panes sit at `x: 1; y: 1`; `MatrixGeometry` subtracts 2 |
//! | corner and header paddings 8/14, 8/12; column spacings 6, 5/8, 8, 10; name margins 8; the 22 px title row | `matrix.rs` | the header and row heights add them up |
//! | the kind badge's width rule (0.42, 48, +14, −8) and height (+4) | `matrix.rs` | captured-dump geometry |
//! | the 0.6 em advance (`ADVANCE_EM`, `matrix.rs`, `channel_icon.rs` letter box) | `fader.rs`, `matrix.rs`, `channel_icon.rs` | captured-dump geometry (33.62 px readout) |
//! | `MUTE_SIZE` 30 | `fader.rs` | the `muteSize` property, pinned by the recorded layout dump and counted in the 109 px row |
//! | `GAP` 8 (lane–readout, readout–mute) | `fader.rs` | the dump pins the readout's right edge at `mute.x − 8` |
//! | `LANE_HEIGHT` 16 | `fader.rs` | the hit lane, centred on the row; the drawn lane is the skin's, centred on it, and the row stays `max(16, muteSize)` |
//! | `DRAG_THRESHOLD` 10, `NUDGE_STEP` 2 | `fader.rs` | behaviour |
//! | fixed meter scale knots, absolute warning/clip zones and three-second graph history | `meter.rs`, `effect_graph.rs` | the documented instrument values |
//! | the −80…0 gate clamp | `effect_graph.rs` | daemon bounds through `parameter_specs` |
//! | `LABEL_SIZE` 9, `LABEL_ASCENT` 7 | `effect_graph.rs` | `ctx.font = '9px monospace'`, a fixed canvas font |
//! | `FULL_SCALE_DB` 36, `ROW_HEIGHT` 16, `VALUE_WIDTH` 64, `GAP` 10 | `ducking.rs` | the editor's fixed rows |
//! | label 77, value 57, key 165 widths; spacings 10 and 8 | `loudness.rs` | the panel's fixed columns |
//! | `COLUMNS` 6, `CELL_HEIGHT` 84, `SPACING` 8, `PACK_HEIGHT` 40, `GRID_TOP` 52, `SIDE` 16, `TILE_ICON` 32, `GRID_BOTTOM` 12 | `icon_picker.rs` | the grid (keyboard ±6 and scroll-into-view read them) |
//! | `CELL_HEIGHT` 36, `SPACING` 4 | `swatch.rs` | the row's fixed cells |
//! | `HEADER_ICON_SIZE` 22 | `channel_icon.rs` | the 22 px title row |
//!
//! **Look (this trait):**
//!
//! | Part | Method | Product skin value |
//! |---|---|---|
//! | the drawn lane, the groove (track) inset, height, fill and 1 px hairline, the meter's offset and height, the knob, the mute square's frame and the M's ink | [`AudioStyle::fader`] | lane 16; track 5/6, `bgDeep` + 1 px `borderDivider`; meter 6/4; knob 16 `textBody`; mute `stateFill`/`stateBorder` 1 px, red when muted |
//! | the meter's height and band roles | [`AudioStyle::meter`] | 4 px; green, yellow, red |
//! | a cell's fill, dividers, cursor and selection outlines | [`AudioStyle::matrix_cell`] | `stateFill` when selected; 1 px `borderDivider`; 1 px `textBody` inside; 2 px accent inside |
//! | a header cell (a selected output header takes the cell's selected look), the kind badge, the matrix frame | [`AudioStyle::matrix_header`] | as the cell; badge 1 px `borderDivider`; frame 1 px `stateBorder` |
//! | the graph's frame, grid, guide and curve strokes, the handle square | [`AudioStyle::effect_graph`] | `bgDeeper` + 1 px `borderDivider`; grid and guides 1; curves 1.5; thumbnail 1; handle 10 with a 1 px edge |
//! | the loudness bar's track, fill inset and target marker | [`AudioStyle::loudness`] | 14 px, `bgDeeper` + 1 px `borderDivider`, inset 1, 1 px accent marker |
//! | the gain-reduction track and bar | [`AudioStyle::ducking`] | 6 px `bgDeep` + 1 px `borderDivider`; bar inset 1, 4 px yellow |
//! | a swatch's box and its outline | [`AudioStyle::swatch`] | square; 2 px, 3 px out, accent (chosen) or `textHeading` (keyboard) |
//! | the channel icon's square and its glyph and letter size rules | [`AudioStyle::channel_icon`] | square, no edge; glyph `max(8, round(0.72 × size))`, letter `max(8, round(0.6 × size))` |
//! | an icon tile's frame | [`AudioStyle::audio_icon_tile`] | `bgDeeper`, 2 px accent selected, else 1 px `borderDivider` |
//!
//! Colours are always roles: a style function picks which role, never a
//! literal. Data colours (a channel's colour, a swatch's colour) arrive in
//! the state and the style decides only the box around them.

use iced::Color;

use crate::style::{Decoration, RingStyle, Stroke};
use crate::theme::{Roles, Skin};

/// `XFaderRow`'s state as its look reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FaderState {
    pub muted: bool,
    pub enhanced: bool,
    pub focused: bool,
    /// Effective routed-cell background for background-coloured plates.
    /// Headers and standalone faders leave it absent.
    pub cell_background: Option<Color>,
}

/// `XFaderRow`'s decoration.
#[derive(Clone, Debug, PartialEq)]
pub struct FaderStyle {
    /// The drawn lane's height; the track, meter and knob are laid out in
    /// it, centred on the 16 px hit lane. The hit lane and the row height
    /// are layout and do not follow it.
    pub lane_height: f32,
    /// The groove: its fill and hairline.
    pub track: Decoration,
    /// The groove's top inside the lane, and its height.
    pub track_offset: f32,
    pub track_height: f32,
    /// The meter's top inside the lane, and its height.
    pub meter_offset: f32,
    pub meter_height: f32,
    /// The knob's box and its side (centred on the value).
    pub knob: Decoration,
    pub knob_size: f32,
    /// Optional inner disc and outer keyboard ring used by the halo
    /// thumb. Sizes remain style, while the hit lane remains layout.
    pub knob_inner: Option<Decoration>,
    pub knob_inner_size: f32,
    pub knob_focus: Option<Decoration>,
    pub knob_focus_size: f32,
    /// The width of an optional scale-reference mark.
    pub scale_mark_width: f32,
    /// The mute square's frame (its size is the layout's `muteSize`).
    pub mute: Decoration,
    /// The M's ink.
    pub mute_ink: Color,
}

/// The shared meter instrument decoration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeterStyle {
    pub height: f32,
    pub track: Color,
    /// The fader guide, visible on the empty track after the thumb.
    pub guide: Stroke,
    pub notch: Color,
    pub accent: Color,
    pub yellow: Color,
    pub red: Color,
    pub hold: Color,
    pub muted: Color,
    pub peak_alpha: f32,
    pub muted_alpha: f32,
    pub hold_width: f32,
    pub clip_width: f32,
    pub clip_gap: f32,
    pub notch_width: f32,
}

/// A matrix cell's state as its look reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MatrixCellState {
    pub selected: bool,
    /// The keyboard cursor is on it.
    pub focused: bool,
    /// The routed input colour; absent for headers and unrouted cells.
    pub routed_color: Option<Color>,
}

/// `XMatrixCell`'s decoration.
#[derive(Clone, Debug, PartialEq)]
pub struct MatrixCellStyle {
    /// The routed-cell ground, below selection state fill.
    pub background: Option<Decoration>,
    /// The cell's fill (none at rest).
    pub fill: Decoration,
    /// The bottom and right dividers (left out on the last row or column).
    pub divider: Stroke,
    /// The keyboard cursor's outline, when it shows.
    pub cursor: Option<Decoration>,
    /// The selection's outline, when it shows.
    pub selection: Option<Decoration>,
}

/// A matrix header cell and the frame around the matrix.
#[derive(Clone, Debug, PartialEq)]
pub struct MatrixHeaderStyle {
    /// The header cell itself (02c D2: a selected header looks selected).
    pub cell: MatrixCellStyle,
    /// The output header's kind badge.
    pub kind_badge: Decoration,
    /// The frame around the whole matrix.
    pub frame: Decoration,
}

/// Decoration metrics for the matrix-cell effects.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MatrixEffectStyle {
    pub ember_radius_min: f32,
    pub ember_radius_span: f32,
    /// The Scope centre line and ghost strokes.
    pub scope_width: f32,
    /// The Scope's current-frame stroke.
    pub scope_trace_width: f32,
    pub tide_edge_width: f32,
    /// The routed background's tint; zero is the dark identity.
    pub routed_tint: f32,
    /// The contrast an effect pigment reaches against the cell background.
    pub pigment_target: f64,
    /// Every effect alpha `a` becomes `a^alpha_exponent`; one is the dark
    /// identity.
    pub alpha_exponent: f32,
}

impl MatrixEffectStyle {
    pub(crate) fn ember_radius(self, unit: f32) -> f32 {
        self.ember_radius_min + unit * self.ember_radius_span
    }

    /// The effective background. The tint is capped only when needed
    /// to preserve the existing text (4.5:1) and instrument (3:1) targets.
    pub(crate) fn routed_background(self, roles: &Roles, input: Color) -> Option<Color> {
        if self.routed_tint <= 0.0 {
            return None;
        }
        let passes = [
            (roles.text_heading, 4.5),
            (roles.text_secondary, 4.5),
            (roles.text_body, 3.0),
            (roles.red, 3.0),
            (roles.accent, 3.0),
        ];
        let safe = |amount| {
            let background = mix_color(roles.bg, input, amount);
            passes.iter().all(|(ink, minimum)| {
                super::channel_icon::contrast_ratio(background, *ink) >= *minimum
            })
        };
        let amount = if safe(self.routed_tint) {
            self.routed_tint
        } else {
            let (mut low, mut high) = (0.0_f32, self.routed_tint);
            for _ in 0..16 {
                let middle = low.midpoint(high);
                if safe(middle) {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            low
        };
        Some(mix_color(roles.bg, input, amount))
    }

    /// The pigment: `input` toned hue-preserving, as meter
    /// colours are, by the smallest amount that reaches the style's
    /// target against `background`, the cell's effective background;
    /// lightened where `foreground` is the lighter of the two.
    pub(crate) fn pigment(self, input: Color, background: Color, foreground: Color) -> Color {
        super::tone::contrast_correct(
            input,
            background,
            self.pigment_target,
            super::tone::lightens_on(foreground, background),
        )
    }

    pub(crate) fn effect_alpha(self, alpha: f32) -> f32 {
        let alpha = alpha.clamp(0.0, 1.0);
        if (self.alpha_exponent - 1.0).abs() < f32::EPSILON {
            // Keep the dark-theme path bit-identical.
            alpha
        } else {
            alpha.powf(self.alpha_exponent)
        }
    }
}

fn mix_color(a: Color, b: Color, amount: f32) -> Color {
    Color::from([
        a.r + (b.r - a.r) * amount,
        a.g + (b.g - a.g) * amount,
        a.b + (b.b - a.b) * amount,
        a.a + (b.a - a.a) * amount,
    ])
}

/// `XEffectGraph`'s decoration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectGraphStyle {
    /// The background fill and its frame stroke.
    pub background: Color,
    pub frame: Stroke,
    /// The frequency and level grid.
    pub grid: Stroke,
    /// Guide lines (the 0 dB line, thresholds, the ceiling, the split).
    pub guide_width: f32,
    /// The response or transfer curve, the focus line and the measured trace.
    pub curve_width: f32,
    /// A chain thumbnail's curve.
    pub thumbnail_width: f32,
    /// The handle square's side and its edge width.
    pub handle: f32,
    pub handle_edge: f32,
}

/// The loudness bars' decoration.
#[derive(Clone, Debug, PartialEq)]
pub struct LoudnessStyle {
    pub bar_height: f32,
    /// The bar's track.
    pub track: Decoration,
    /// The reading's fill inset inside the track.
    pub fill_inset: f32,
    /// The target marker's width and colour.
    pub marker: Stroke,
}

/// The ducking gain-reduction row's decoration.
#[derive(Clone, Debug, PartialEq)]
pub struct DuckingStyle {
    pub track: Decoration,
    pub track_height: f32,
    /// The reduction bar's inset from the track's top, its height and colour.
    pub bar_inset: f32,
    pub bar_height: f32,
    pub bar: Color,
}

/// One swatch's state: its colour (data) and how it is marked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwatchState {
    pub colour: Color,
    /// The chosen colour.
    pub selected: bool,
    /// The row has focus with the keyboard on this swatch.
    pub keyboard: bool,
}

/// `XSwatchRow`'s decoration for one swatch.
#[derive(Clone, Debug, PartialEq)]
pub struct SwatchStyle {
    /// The swatch box, filled with its colour.
    pub square: Decoration,
    /// The selection or keyboard outline, when it shows.
    pub outline: Option<RingStyle>,
}

/// A channel icon's state: its fill (the channel's colour, data).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChannelIconState {
    pub fill: Color,
    pub interactive: bool,
}

/// `XChannelIcon`'s decoration.
#[derive(Clone, Debug, PartialEq)]
pub struct ChannelIconStyle {
    /// The square, filled with the channel's colour.
    pub square: Decoration,
    /// The glyph's side: `max(minimum, round(size × glyph_scale))`.
    pub glyph_scale: f32,
    /// The letter's pixel size: `max(minimum, round(size × letter_scale))`.
    pub letter_scale: f32,
    pub minimum: f32,
}

/// An icon picker tile's state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct IconTileState {
    pub selected: bool,
    pub focused: bool,
}

/// An icon picker tile's frame.
#[derive(Clone, Debug, PartialEq)]
pub struct IconTileStyle {
    pub frame: Decoration,
}

/// The style functions of the audio widgets.
pub trait AudioStyle {
    /// `XFaderRow` in `state`.
    fn fader(&self, skin: &Skin, state: FaderState) -> FaderStyle;

    /// `XMeter`.
    fn meter(&self, skin: &Skin) -> MeterStyle;

    /// A matrix body cell (and the corner) in `state`.
    fn matrix_cell(&self, skin: &Skin, state: MatrixCellState) -> MatrixCellStyle;

    /// A matrix input or output header in `state`, the kind badge and the
    /// matrix frame.
    fn matrix_header(&self, skin: &Skin, state: MatrixCellState) -> MatrixHeaderStyle;

    /// The five matrix-cell effects.
    fn matrix_effect(&self, skin: &Skin) -> MatrixEffectStyle;

    /// The opacity of the 1 px `text_body` hairlines (the enhanced fader
    /// track and the matrix Lid's guide). [`Skin::new`]
    /// resolves it once and [`Skin::hairline_opacity`] returns it, so the
    /// per-widget style functions read the stored value.
    fn hairline_opacity(&self, skin: &Skin) -> f32;

    /// `XEffectGraph`.
    fn effect_graph(&self, skin: &Skin) -> EffectGraphStyle;

    /// The loudness bars.
    fn loudness(&self, skin: &Skin) -> LoudnessStyle;

    /// The ducking gain-reduction row.
    fn ducking(&self, skin: &Skin) -> DuckingStyle;

    /// One swatch of `XSwatchRow` in `state`.
    fn swatch(&self, skin: &Skin, state: SwatchState) -> SwatchStyle;

    /// `XChannelIcon` in `state`.
    fn channel_icon(&self, skin: &Skin, state: ChannelIconState) -> ChannelIconStyle;

    /// One icon picker tile in `state`.
    fn audio_icon_tile(&self, skin: &Skin, state: IconTileState) -> IconTileStyle;
}
