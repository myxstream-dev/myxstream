//! `XDashedOutline`: a dashed rectangular outline inside the item's bounds.
//!
//! The outline is the rectangle `(0.5, 0.5, w − 1, h − 1)` stroked with a
//! dash pattern. Here every dash is an axis-aligned quad on the
//! pixel grid, walked clockwise from the top-left corner with the dash
//! phase carried round the corners, as the canvas path is: crisp on both
//! renderers, with no tessellation. The pattern, the stroke width and the
//! default colour are the skin's ([`DeckStyle::dashed_outline`]).

use iced::advanced::layout::{self, Layout};
use iced::advanced::mouse;
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::{Color, Element, Length, Rectangle, Size};

use super::style::DashStyle;
use crate::semantics::{Role, Semantics};
use crate::theme::Skin;

/// The dash quads of an outline over `bounds` in `dash`'s pattern, in
/// drawing order.
///
/// The path runs along the pixel row/column just inside each edge: across
/// the top, down the right, back along the bottom and up the left, each
/// edge `side − width` long (the canvas path's corner-to-corner lengths).
/// A dash that crosses a corner continues on the next edge. A pattern with
/// no drawn length or no width draws nothing.
#[must_use]
pub fn dash_quads(bounds: Rectangle, dash: &DashStyle) -> Vec<Rectangle> {
    let mut quads = Vec::new();
    for_each_dash_quad(bounds, dash, |quad| quads.push(quad));
    quads
}

fn for_each_dash_quad(bounds: Rectangle, dash: &DashStyle, mut emit: impl FnMut(Rectangle)) {
    let line = dash.width;
    let width = bounds.width.floor();
    let height = bounds.height.floor();
    if width < 1.0
        || height < 1.0
        || dash.on.is_nan()
        || dash.on <= 0.0
        || line.is_nan()
        || line <= 0.0
    {
        return;
    }
    let horizontal = (width - line).max(0.0);
    let vertical = (height - line).max(0.0);
    let (left, top) = (bounds.x, bounds.y);
    let (right, bottom) = (left + width - line, top + height - line);
    // Each edge: its start offset along the perimeter and its length; a run
    // [a, b) of distance along it becomes one quad.
    let edges = [
        (0.0, horizontal),
        (horizontal, vertical),
        (horizontal + vertical, horizontal),
        (2.0 * horizontal + vertical, vertical),
    ];
    let quad = |edge: usize, a: f32, b: f32| match edge {
        0 => Rectangle::new((left + a, top).into(), Size::new(b - a, line)),
        1 => Rectangle::new((right, top + a).into(), Size::new(line, b - a)),
        2 => Rectangle::new((right + line - b, bottom).into(), Size::new(b - a, line)),
        _ => Rectangle::new((left, bottom + line - b).into(), Size::new(line, b - a)),
    };
    let perimeter = 2.0 * (horizontal + vertical);
    let period = dash.on + dash.off.max(0.0);
    if !period.is_finite() || period < 1.0 {
        // A pattern finer than a pixel (or not a number) is a solid line,
        // and walking it would never end.
        solid_quads(bounds, width, height, line)
            .into_iter()
            .for_each(emit);
        return;
    }
    let mut drawn = false;
    let mut start = 0.0;
    while start < perimeter {
        let end = (start + dash.on).min(perimeter);
        for (edge, (offset, length)) in edges.iter().enumerate() {
            let a = (start - offset).max(0.0);
            let b = (end - offset).min(*length);
            if b > a {
                drawn = true;
                emit(quad(edge, a, b));
            }
        }
        start += period;
    }
    if !drawn {
        // A box no wider than the stroke: the stroke still covers it.
        emit(Rectangle::new(bounds.position(), Size::new(width, height)));
    }
}

/// The four sides of a solid outline `line` thick inside a `width × height`
/// box at `bounds`' origin, clockwise from the top.
fn solid_quads(bounds: Rectangle, width: f32, height: f32, line: f32) -> [Rectangle; 4] {
    let (left, top) = (bounds.x, bounds.y);
    let line_w = line.min(width);
    let line_h = line.min(height);
    [
        Rectangle::new((left, top).into(), Size::new(width, line_h)),
        Rectangle::new(
            (left + width - line_w, top).into(),
            Size::new(line_w, height),
        ),
        Rectangle::new(
            (left, top + height - line_h).into(),
            Size::new(width, line_h),
        ),
        Rectangle::new((left, top).into(), Size::new(line_w, height)),
    ]
}

/// Draws the outline of `bounds` in `dash`.
pub fn draw_dashed<R: renderer::Renderer>(renderer: &mut R, bounds: Rectangle, dash: &DashStyle) {
    let color = dash.color;
    if color.a <= 0.0 {
        return;
    }
    for_each_dash_quad(bounds, dash, |bounds| {
        renderer.fill_quad(
            Quad {
                bounds,
                ..Quad::default()
            },
            color,
        );
    });
}

/// The semantic node reported for an outline (`XDashedOutline`, no
/// objectName unless the user names it).
#[must_use]
pub fn outline_semantics(object_name: Option<&str>) -> Semantics {
    let mut semantics = Semantics::new("XDashedOutline", Role::Generic);
    semantics.object_name = object_name.map(str::to_owned);
    semantics
}

/// A standalone outline filling its box (`anchors.fill: parent`).
#[derive(Debug)]
pub struct XDashedOutline {
    dash: DashStyle,
    width: Length,
    height: Length,
    object_name: Option<String>,
}

impl XDashedOutline {
    /// An outline in `stroke`, a role colour from `Roles`, in the skin's pattern.
    #[must_use]
    pub fn new(stroke: Color, skin: &Skin) -> Self {
        Self {
            dash: skin.style().dashed_outline(skin).with_color(stroke),
            width: Length::Fill,
            height: Length::Fill,
            object_name: None,
        }
    }

    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    #[must_use]
    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.height = height.into();
        self
    }

    #[must_use]
    pub fn object_name(mut self, object_name: impl Into<String>) -> Self {
        self.object_name = Some(object_name.into());
        self
    }

    /// Draws one continuous inside-edge stroke with the same width as the
    /// skin's dashed outline. Drop targets use this for their accepted
    /// accent outline and the ordinary pattern for refusal.
    #[must_use]
    pub fn solid(mut self) -> Self {
        self.dash.on = f32::MAX;
        self.dash.off = 0.0;
        self
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for XDashedOutline {
    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, self.width, self.height)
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
        draw_dashed(renderer, layout.bounds(), &self.dash);
    }

    fn operate(
        &mut self,
        _tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let mut semantics = outline_semantics(self.object_name.as_deref());
        operation.custom(None, layout.bounds(), &mut semantics);
    }
}

impl<'a, Message: 'a> From<XDashedOutline> for Element<'a, Message> {
    fn from(outline: XDashedOutline) -> Self {
        Element::new(outline)
    }
}

#[cfg(test)]
mod tests;
