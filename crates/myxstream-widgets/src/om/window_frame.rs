//! The window's surface and frame: [`OmWindowSurface`]
//! paints the window background under the
//! content, [`OmWindowFrame`] the frame layer over it (`windowBorder`: a
//! transparent rectangle with a 2 px accent border at z 100 under the
//! product skin). Their looks are the skin's
//! [`CoreStyle::window_surface`](crate::style::CoreStyle::window_surface)
//! and [`CoreStyle::window_frame`](crate::style::CoreStyle::window_frame).

use iced::widget::container;
use iced::{Color, Element, Length};

use super::chip::Decorated;
use super::control::{Decoration, Paint, Target};
use super::display::Swatch;
use crate::semantics::{Role, SemanticColor, SemanticWidget, Semantics};
use crate::style::SurfaceStyle;
use crate::theme::Skin;

/// The window background: the content fills the window over the skin's
/// surface colour. The supplied skin carries the radius of the window's
/// outline, which shapes the background fill.
pub struct OmWindowSurface<'a, Message> {
    content: Element<'a, Message>,
    style: SurfaceStyle,
    semantics: Option<Semantics>,
}

/// A region carrying text or controls, painted at the theme's Surface
/// alpha.
pub struct OmSurface<'a, Message> {
    content: Element<'a, Message>,
    fill: Color,
}

impl<Message> std::fmt::Debug for OmSurface<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmSurface")
            .field("fill", &self.fill)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmSurface<'a, Message> {
    #[must_use]
    pub fn new(content: impl Into<Element<'a, Message>>, skin: &Skin) -> Self {
        Self {
            content: content.into(),
            fill: skin.surface(skin.roles().bg),
        }
    }
}

impl<'a, Message: 'a> From<OmSurface<'a, Message>> for Element<'a, Message> {
    fn from(surface: OmSurface<'a, Message>) -> Self {
        let body = container(surface.content);
        Decorated::new(
            body,
            Decoration::fill(Target::Whole, Paint::Fixed(surface.fill)),
        )
        .into()
    }
}

/// A background-coloured ground stacked over app content, painted Solid.
pub struct OmSolidSurface<'a, Message> {
    content: Element<'a, Message>,
    fill: Color,
}

impl<Message> std::fmt::Debug for OmSolidSurface<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmSolidSurface")
            .field("fill", &self.fill)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmSolidSurface<'a, Message> {
    #[must_use]
    pub fn new(content: impl Into<Element<'a, Message>>, skin: &Skin) -> Self {
        Self {
            content: content.into(),
            fill: skin.solid(skin.roles().bg),
        }
    }
}

impl<'a, Message: 'a> From<OmSolidSurface<'a, Message>> for Element<'a, Message> {
    fn from(surface: OmSolidSurface<'a, Message>) -> Self {
        let body = container(surface.content)
            .width(Length::Fill)
            .height(Length::Fill);
        Decorated::new(
            body,
            Decoration::fill(Target::Whole, Paint::Fixed(surface.fill)),
        )
        .into()
    }
}

impl<Message> std::fmt::Debug for OmWindowSurface<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmWindowSurface")
            .field("style", &self.style)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmWindowSurface<'a, Message> {
    #[must_use]
    pub fn new(content: impl Into<Element<'a, Message>>, skin: &Skin) -> Self {
        Self {
            content: content.into(),
            style: skin.style().window_surface(skin),
            semantics: None,
        }
    }

    /// Report the radius on the caller's existing window node.
    #[must_use]
    pub fn semantics(mut self, mut semantics: Semantics) -> Self {
        semantics.state.radius = Some(f64::from(self.style.radius));
        self.semantics = Some(semantics);
        self
    }
}

impl<'a, Message: 'a> From<OmWindowSurface<'a, Message>> for Element<'a, Message> {
    fn from(surface: OmWindowSurface<'a, Message>) -> Self {
        let body = container(surface.content)
            .width(Length::Fill)
            .height(Length::Fill);
        let body = Decorated::new(
            body,
            Decoration::fill(Target::Whole, Paint::Fixed(surface.style.fill))
                .radius(surface.style.radius),
        );
        match surface.semantics {
            Some(semantics) => SemanticWidget::new(semantics, body).into(),
            None => body.into(),
        }
    }
}

/// The frame layer: a transparent rectangle with the skin's frame stroke
/// inside its edge, reported as `Rectangle` `windowBorder` at z 100. It
/// draws only.
#[derive(Debug)]
pub struct OmWindowFrame {
    decoration: Decoration,
}

impl OmWindowFrame {
    #[must_use]
    pub fn new(skin: &Skin) -> Self {
        let stroke = skin.style().window_frame(skin);
        Self {
            decoration: Decoration::fill(Target::Whole, Paint::Fixed(Color::TRANSPARENT))
                .radius(skin.style().window_surface(skin).radius)
                .border(stroke.width, stroke.color),
        }
    }
}

impl<'a, Message: 'a> From<OmWindowFrame> for Element<'a, Message> {
    fn from(frame: OmWindowFrame) -> Self {
        let mut semantics = Semantics::new("Rectangle", Role::Generic);
        semantics.object_name = Some("windowBorder".to_owned());
        // `z: 100`: the frozen overlay z-order.
        semantics.state.z = 100.0;
        semantics.state.radius = Some(f64::from(frame.decoration.radius.top_left));
        semantics.state.color = Some(SemanticColor::from_iced(Color::TRANSPARENT));
        Swatch::decorated(Length::Fill, Length::Fill, frame.decoration)
            .semantics(semantics)
            .into()
    }
}
