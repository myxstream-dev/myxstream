//! The ducking editor's live gain-reduction row.
//!
//! A 16 px row: a 6 px `bgDeep` track with a 12 % hairline, the yellow
//! reduction bar right-aligned inside it at `(width − 2) × clamp(dB / 36)`,
//! then 10 px and a 64 px right-aligned `−N dB` readout in `textHeading`.
//! The track and bar are the skin's
//! ([`AudioStyle::ducking`](super::style::AudioStyle::ducking)); the row,
//! gap, readout width and full scale are layout.
//! The reduction comes from the meter plane (`meter.frame` `ducking` rows);
//! the row never computes one.

use iced::advanced::layout::{self, Layout};
use iced::advanced::mouse;
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::widget::row;
use iced::{Element, Length, Rectangle, Size};
use myxstream_core::skin::Typography;

use super::style::DuckingStyle;
use super::support::{
    Label, LabelAlign, decorated_semantics, fill_rect, item_semantics, paint, rectangle_semantics,
    round_ties_up_f32,
};
use crate::semantics::{SemanticValue, SemanticWidget};
use crate::text::TextRole;
use crate::theme::{Roles, Skin};
use crate::value::{MinusSign, format_db};

/// The attenuation ceiling the bar spans (the
/// `attenuationDb` bound).
pub const FULL_SCALE_DB: f32 = 36.0;
/// The row's height, the readout's width and the gap
/// before it: layout.
const ROW_HEIGHT: f32 = 16.0;
const VALUE_WIDTH: f32 = 64.0;
const GAP: f32 = 10.0;

/// The reduction as `−N dB`, rounded to whole decibels, with U+2212.
#[must_use]
pub fn reduction_text(reduction_db: f32) -> String {
    format_db(-f64::from(reduction_db), 0, "dB", MinusSign::Unicode)
}

/// The bar width inside a track `track_width` wide.
#[must_use]
pub fn bar_width(track_width: f32, reduction_db: f32) -> f32 {
    let fraction = if reduction_db.is_finite() {
        (reduction_db / FULL_SCALE_DB).clamp(0.0, 1.0)
    } else {
        0.0
    };
    round_ties_up_f32((track_width - 2.0) * fraction)
}

/// The track and its bar.
#[derive(Debug)]
struct ReductionTrack {
    style: DuckingStyle,
    reduction_db: f32,
}

impl ReductionTrack {
    fn rects(&self, bounds: Rectangle) -> (Rectangle, Rectangle) {
        let style = &self.style;
        let track = Rectangle {
            y: bounds.y + (bounds.height - style.track_height) / 2.0,
            height: style.track_height,
            ..bounds
        };
        let width = bar_width(track.width, self.reduction_db);
        // `anchors.right: parent.right; y: 1; height: 4`.
        let bar = Rectangle {
            x: track.x + track.width - width,
            y: track.y + style.bar_inset,
            width,
            height: style.bar_height,
        };
        (track, bar)
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for ReductionTrack {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(ROW_HEIGHT))
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, Length::Fill, ROW_HEIGHT)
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
        let (track, bar) = self.rects(layout.bounds());
        paint(renderer, track, &self.style.track);
        if bar.width > 0.0 {
            fill_rect(renderer, bar, self.style.bar, None);
        }
    }

    fn operate(
        &mut self,
        _tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let (track, bar) = self.rects(layout.bounds());
        let mut semantics = decorated_semantics(None, &self.style.track);
        operation.custom(None, track, &mut semantics);
        let bar_color = self.style.bar;
        let reduction = self.reduction_db;
        operation.traverse(&mut |operation| {
            let mut fill = rectangle_semantics(Some("duckingReductionBar"), bar_color);
            fill.role = crate::semantics::Role::ProgressBar;
            fill.accessible.value = Some(SemanticValue::Number(f64::from(reduction)));
            fill.accessible.min = Some(0.0);
            fill.accessible.max = Some(f64::from(FULL_SCALE_DB));
            operation.custom(None, bar, &mut fill);
        });
    }
}

/// The "Live gain reduction" row.
#[derive(Debug)]
pub struct DuckingGrBar {
    roles: Roles,
    style: DuckingStyle,
    reduction_db: f32,
    value_pixels: u32,
    typography: Typography,
}

impl DuckingGrBar {
    /// `reduction_db` is the envelope's current reduction, 0…36 dB.
    #[must_use]
    pub fn new(reduction_db: f32, skin: &Skin) -> Self {
        let tokens = skin.tokens();
        Self {
            typography: tokens.typography,
            roles: *skin.roles(),
            style: skin.style().ducking(skin),
            reduction_db,
            // An unsized OmText: `fsBody`, the body role.
            value_pixels: TextRole::Body.pixels(tokens),
        }
    }

    #[must_use]
    pub fn into_element<'a, Message: 'a>(self) -> Element<'a, Message> {
        let value = Label::new(
            reduction_text(self.reduction_db),
            self.value_pixels,
            self.roles.text_heading,
            &self.typography,
        )
        .align(LabelAlign::Right)
        .width(VALUE_WIDTH)
        .object_name("duckingReductionValue")
        .into_element();
        let content = row![
            ReductionTrack {
                style: self.style,
                reduction_db: self.reduction_db,
            },
            value
        ]
        .spacing(GAP)
        .height(ROW_HEIGHT)
        .align_y(iced::alignment::Vertical::Center)
        .width(Length::Fill);
        SemanticWidget::new(item_semantics(None), content).into()
    }
}

impl<'a, Message: 'a> From<ReductionTrack> for Element<'a, Message> {
    fn from(track: ReductionTrack) -> Self {
        Element::new(track)
    }
}

#[cfg(test)]
mod tests;
