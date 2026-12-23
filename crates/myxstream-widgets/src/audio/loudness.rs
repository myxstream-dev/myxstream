//! `XLoudnessPanel` bars and readouts. There is no compact
//! branch: the product never uses one.
//!
//! Momentary, short-term and integrated LUFS bars over −40…0 with a 1 px
//! accent target marker, the `−40 target … 0 LUFS` axis, and the range,
//! true-peak, integrated-vs-target and normalisation readouts. Every value
//! is audiod's measurement (`meter.frame` `loudness`);
//! missing readings print `—`. The section heading, target select,
//! mode tabs and reset button around these are Om primitives the Output
//! inspector assembles.

use iced::advanced::layout::{self, Layout};
use iced::advanced::mouse;
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::widget::{Column, row, space};
use iced::{Color, Element, Length, Rectangle, Size};
use myxstream_core::skin::Tokens;

use super::style::LoudnessStyle;
use super::support::{
    Label, LabelAlign, decorated_semantics, fill_rect, format_graph_number, format_one_decimal,
    item_semantics, paint, rectangle_semantics, to_f32,
};
use crate::semantics::{SemanticValue, SemanticWidget};
use crate::text::{OmText, TextRole};
use crate::theme::Skin;

/// One loudness reading, LUFS/LU/dB.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LoudnessReadings {
    pub momentary_lufs: Option<f64>,
    pub short_term_lufs: Option<f64>,
    pub integrated_lufs: Option<f64>,
    pub range_lu: Option<f64>,
    /// Linear true-peak amplitude.
    pub true_peak: Option<f64>,
    /// The controller's gain; `None` while there is no output meter.
    pub normalization_gain_db: Option<f64>,
}

/// `display(value, suffix)`: one decimal, or `—`.
#[must_use]
pub fn display(value: Option<f64>, suffix: &str) -> String {
    match value {
        Some(value) if value.is_finite() => format!("{}{suffix}", format_one_decimal(value)),
        _ => "—".to_owned(),
    }
}

/// `fraction(value)`: −40…0 LUFS onto 0…1.
#[must_use]
pub fn fraction(value: Option<f64>) -> f64 {
    match value {
        Some(value) if value.is_finite() => ((value + 40.0) / 40.0).clamp(0.0, 1.0),
        _ => 0.0,
    }
}

/// `peakDb()`: the true peak in dBTP when positive. The reading is one
/// value, not a per-channel list.
#[must_use]
pub fn peak_db(true_peak: Option<f64>) -> Option<f64> {
    true_peak
        .filter(|peak| peak.is_finite() && *peak > 0.0)
        .map(|peak| 20.0 * peak.log10())
}

/// The readout rows.
#[must_use]
pub fn readouts(readings: &LoudnessReadings, target_lufs: f64) -> [(&'static str, String); 4] {
    [
        ("Range · LU", display(readings.range_lu, "")),
        (
            "Max true peak",
            display(peak_db(readings.true_peak), " dBTP"),
        ),
        (
            "Integrated vs target",
            match readings.integrated_lufs {
                Some(integrated) => display(Some(integrated - target_lufs), " LU"),
                None => "—".to_owned(),
            },
        ),
        (
            "Normalization gain",
            display(readings.normalization_gain_db, " dB"),
        ),
    ]
}

/// The panel's column spacing, a bar row's spacing and its label, value and
/// readout-key widths: layout.
const PANEL_SPACING: f32 = 10.0;
const ROW_SPACING: f32 = 8.0;
const LABEL_WIDTH: f32 = 77.0;
const VALUE_WIDTH: f32 = 57.0;
const KEY_WIDTH: f32 = 165.0;

/// One bar: the skin's track, fill inset and marker
/// ([`AudioStyle::loudness`](super::style::AudioStyle::loudness)).
#[derive(Debug)]
struct LoudnessBar {
    style: LoudnessStyle,
    value: Option<f64>,
    target_lufs: f64,
    fill: Color,
}

impl LoudnessBar {
    fn rects(&self, bounds: Rectangle) -> (Rectangle, Rectangle) {
        let inset = self.style.fill_inset;
        let fill = Rectangle {
            x: bounds.x + inset,
            y: bounds.y + inset,
            width: (bounds.width - 2.0 * inset) * to_f32(fraction(self.value)),
            height: bounds.height - 2.0 * inset,
        };
        // `x: parent.width * fraction(target)`: the full width, not the
        // inner one.
        let marker = Rectangle {
            x: bounds.x + bounds.width * to_f32(fraction(Some(self.target_lufs))),
            y: bounds.y,
            width: self.style.marker.width,
            height: bounds.height,
        };
        (fill, marker)
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for LoudnessBar {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(self.style.bar_height))
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, Length::Fill, self.style.bar_height)
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let (fill, marker) = self.rects(bounds);
        paint(renderer, bounds, &self.style.track);
        if fill.width > 0.0 {
            fill_rect(renderer, fill, self.fill, None);
        }
        fill_rect(renderer, marker, self.style.marker.color, None);
    }

    fn operate(
        &mut self,
        _tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let bounds = layout.bounds();
        let (fill, marker) = self.rects(bounds);
        let mut semantics = decorated_semantics(None, &self.style.track);
        semantics.role = crate::semantics::Role::ProgressBar;
        semantics.accessible.value = self.value.map(SemanticValue::Number);
        semantics.accessible.min = Some(-40.0);
        semantics.accessible.max = Some(0.0);
        operation.custom(None, bounds, &mut semantics);
        let (fill_color, accent) = (self.fill, self.style.marker.color);
        operation.traverse(&mut |operation| {
            let mut bar = rectangle_semantics(None, fill_color);
            operation.custom(None, fill, &mut bar);
            let mut target = rectangle_semantics(None, accent);
            operation.custom(None, marker, &mut target);
        });
    }
}

impl<'a, Message: 'a> From<LoudnessBar> for Element<'a, Message> {
    fn from(bar: LoudnessBar) -> Self {
        Element::new(bar)
    }
}

/// The bars, axis and readouts of the Output inspector's loudness section.
#[derive(Debug)]
pub struct LoudnessBars<'a> {
    skin: &'a Skin,
    tokens: &'a Tokens,
    readings: LoudnessReadings,
    target_lufs: f64,
}

impl<'a> LoudnessBars<'a> {
    /// `target_lufs` is `current.targetLufs` (pending-aware).
    #[must_use]
    pub fn new(readings: LoudnessReadings, target_lufs: f64, skin: &'a Skin) -> Self {
        Self {
            skin,
            tokens: skin.tokens(),
            readings,
            target_lufs,
        }
    }

    #[must_use]
    pub fn into_element<Message: 'a>(self) -> Element<'a, Message> {
        let tokens = self.tokens;
        let skin = self.skin;
        let roles = skin.roles();
        let style = skin.style().loudness(skin);
        let list_style = skin.style().key_value_list(skin, false);
        let body = TextRole::Body.pixels(tokens);
        let mut panel = Column::new().spacing(PANEL_SPACING).width(Length::Fill);
        for (label, value, fill) in [
            ("Momentary", self.readings.momentary_lufs, roles.yellow),
            ("Short-term", self.readings.short_term_lufs, roles.green),
            ("Integrated", self.readings.integrated_lufs, roles.green),
        ] {
            panel = panel.push(
                row![
                    OmText::new(label, skin)
                        .color(roles.text_secondary)
                        .width(LABEL_WIDTH),
                    LoudnessBar {
                        // clone: each bar owns its copy of the skin's look.
                        style: style.clone(),
                        value,
                        target_lufs: self.target_lufs,
                        fill,
                    },
                    Label::new(
                        display(value, ""),
                        body,
                        roles.text_body,
                        &tokens.typography,
                    )
                    .align(LabelAlign::Right)
                    .width(VALUE_WIDTH)
                    .into_element(),
                ]
                .spacing(ROW_SPACING)
                .align_y(iced::alignment::Vertical::Center),
            );
        }
        panel = panel.push(
            OmText::new(
                format!(
                    "−40 target {} 0 LUFS",
                    format_graph_number(self.target_lufs)
                ),
                skin,
            )
            .role(TextRole::Caption)
            .color(roles.text_secondary),
        );
        // A local key-value list (`labelWidth: 165`), spaced as the skin
        // spaces `OmKeyValueList`.
        let mut list = Column::new()
            .spacing(list_style.row_gap)
            .width(Length::Fill);
        for (key, value) in readouts(&self.readings, self.target_lufs) {
            list = list.push(row![
                OmText::new(key, skin)
                    .leading(1.3)
                    .color(roles.text_secondary)
                    .width(KEY_WIDTH),
                space().width(list_style.column_gap),
                OmText::new(value, skin)
                    .leading(1.3)
                    .color(roles.text_heading),
            ]);
        }
        panel = panel.push(list);
        SemanticWidget::new(item_semantics(Some("loudnessBars")), panel).into()
    }
}

#[cfg(test)]
mod tests;
