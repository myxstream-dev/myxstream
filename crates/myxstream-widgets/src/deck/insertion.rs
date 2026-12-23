//! `XInsertionMark`: where a container tray drag will insert the action.
//!
//! A bar along the face's height, reaching past it at both ends, with a
//! round head on its top end. The mark is an
//! overlay laid out over the tile it belongs to; its bar is centred on a
//! horizontal offset the caller measures (the middle of the gap between
//! two faces), so it may be drawn outside the overlay's own bounds. The
//! width, reach, head and colour are the skin's
//! ([`DeckStyle::insertion_mark`](super::style::DeckStyle::insertion_mark)).

use iced::advanced::layout::{self, Layout};
use iced::advanced::mouse;
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::{Border, Element, Length, Rectangle, Size};

use super::style::InsertionMarkStyle;
use crate::audio::support::rectangle_semantics;
use crate::theme::Skin;

/// The mark's two shapes in window coordinates: the bar, then the head.
#[must_use]
pub fn mark_shapes(
    bounds: Rectangle,
    centre_x: f32,
    face_top: f32,
    face_height: f32,
    style: &InsertionMarkStyle,
) -> (Rectangle, Rectangle) {
    // The bar starts on a whole pixel, so a 2 px bar paints 2 full columns.
    let left = (bounds.x + centre_x - style.width / 2.0).round();
    let centre = left + style.width / 2.0;
    let top = bounds.y + face_top - style.overhang;
    let bar = Rectangle::new(
        (left, top).into(),
        Size::new(style.width, face_height + 2.0 * style.overhang),
    );
    let head = Rectangle::new(
        (centre - style.head / 2.0, top - style.head / 2.0).into(),
        Size::new(style.head, style.head),
    );
    (bar, head)
}

/// The insertion mark over one tile.
#[derive(Debug)]
pub struct XInsertionMark {
    style: InsertionMarkStyle,
    centre_x: f32,
    face_top: f32,
    face_height: f32,
    object_name: Option<String>,
}

impl XInsertionMark {
    /// Space above a face that keeps the mark's round head inside its
    /// containing scroll viewport.
    #[must_use]
    pub fn top_clearance(skin: &Skin) -> f32 {
        let style = skin.style().insertion_mark(skin);
        style.overhang + style.head / 2.0
    }

    /// A mark whose bar is centred `centre_x` from the overlay's left edge,
    /// along a face `face_height` tall whose top is `face_top` below the
    /// overlay's top edge.
    #[must_use]
    pub fn new(centre_x: f32, face_top: f32, face_height: f32, skin: &Skin) -> Self {
        Self {
            style: skin.style().insertion_mark(skin),
            centre_x,
            face_top,
            face_height,
            object_name: None,
        }
    }

    #[must_use]
    pub fn object_name(mut self, object_name: impl Into<String>) -> Self {
        self.object_name = Some(object_name.into());
        self
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for XInsertionMark {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, Length::Fill, Length::Fill)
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
        use iced::advanced::Renderer as _;

        let (bar, head) = mark_shapes(
            layout.bounds(),
            self.centre_x,
            self.face_top,
            self.face_height,
            &self.style,
        );
        for (bounds, radius) in [(bar, self.style.width / 2.0), (head, self.style.head / 2.0)] {
            renderer.fill_quad(
                Quad {
                    bounds,
                    border: Border {
                        radius: radius.into(),
                        ..Border::default()
                    },
                    snap: false,
                    ..Quad::default()
                },
                self.style.color,
            );
        }
    }

    fn operate(
        &mut self,
        _tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let (bar, _head) = mark_shapes(
            layout.bounds(),
            self.centre_x,
            self.face_top,
            self.face_height,
            &self.style,
        );
        let mut semantics = rectangle_semantics(self.object_name.as_deref(), self.style.color);
        operation.custom(None, bar, &mut semantics);
    }
}

impl<'a, Message: 'a> From<XInsertionMark> for Element<'a, Message> {
    fn from(mark: XInsertionMark) -> Self {
        Element::new(mark)
    }
}

#[cfg(test)]
mod tests;
