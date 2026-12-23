//! `OmChip`: a bordered, optionally filled box around content whose look is
//! the skin's ([`CoreStyle::chip`](crate::style::CoreStyle::chip)). Badges, keycaps, swatch
//! boxes, field boxes, tooltips, tiles, ghosts and previews are chips, so a screen never
//! hand-builds a `container::Style`.
//!
//! A chip reports no semantic node of its own: the primitive or screen that
//! uses it reports what the box means (`OmBadge` reports an `OmBadge`).

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::widget::container;
use iced::{Element, Event, Length, Rectangle, Size, Vector};

use super::control::{Decoration, paint_decoration, target_bounds};
use crate::style::{ChipKind, ChipState, ChipStyle};
use crate::theme::Skin;

/// The fixed dimensions a skin assigns to `kind`, when both axes are fixed.
#[must_use]
pub fn chip_fixed_size(skin: &Skin, kind: ChipKind) -> Option<Size<f32>> {
    let style = skin.style().chip(skin, kind, ChipState::default());
    style
        .width
        .zip(style.height)
        .map(|(width, height)| Size::new(width, height))
}

/// The width of the border line a skin draws around a chip of `kind` at
/// rest; 0 when it draws none.
#[must_use]
pub fn chip_edge_width(skin: &Skin, kind: ChipKind) -> f32 {
    skin.style()
        .chip(skin, kind, ChipState::default())
        .decoration
        .border
        .map_or(0.0, |(width, _)| width)
}

/// See the module documentation.
pub struct OmChip<'a, Message> {
    content: Element<'a, Message>,
    look: Look<'a>,
}

/// Where a chip's look comes from.
enum Look<'a> {
    /// Asked of the skin when the chip becomes an element.
    Skin {
        skin: &'a Skin,
        kind: ChipKind,
        state: ChipState,
    },
    /// Already asked by the caller, who needed its ink.
    Style(Box<ChipStyle>),
}

impl<Message> std::fmt::Debug for OmChip<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = formatter.debug_struct("OmChip");
        match &self.look {
            Look::Skin { kind, state, .. } => debug.field("kind", kind).field("state", state),
            Look::Style(style) => debug.field("style", style),
        };
        debug.finish_non_exhaustive()
    }
}

impl<'a, Message> OmChip<'a, Message> {
    /// A chip of `kind` around `content`, at rest.
    #[must_use]
    pub fn new(content: impl Into<Element<'a, Message>>, kind: ChipKind, skin: &'a Skin) -> Self {
        Self {
            content: content.into(),
            look: Look::Skin {
                skin,
                kind,
                state: ChipState::default(),
            },
        }
    }

    /// The chip's state (selected, focused, hovered, invalid, enabled).
    #[must_use]
    pub fn state(mut self, new: ChipState) -> Self {
        if let Look::Skin { state, .. } = &mut self.look {
            *state = new;
        }
        self
    }

    /// A chip drawn with a style its caller already asked the skin for (the
    /// caller needed the style's ink for its text).
    pub(crate) fn with_style(content: impl Into<Element<'a, Message>>, style: ChipStyle) -> Self {
        Self {
            content: content.into(),
            look: Look::Style(Box::new(style)),
        }
    }
}

impl<'a, Message: 'a> From<OmChip<'a, Message>> for Element<'a, Message> {
    fn from(chip: OmChip<'a, Message>) -> Self {
        let style = match chip.look {
            Look::Style(style) => *style,
            Look::Skin { skin, kind, state } => skin.style().chip(skin, kind, state),
        };
        let mut body = container(chip.content).padding(style.padding);
        if let Some(width) = style.width {
            body = body.width(width).center_x(width);
        }
        if let Some(height) = style.height {
            body = body.height(height).center_y(height);
        }
        Decorated::new(body, style.decoration).into()
    }
}

/// Content with a [`Decoration`] painted under it (its target is the whole
/// box), forwarding layout, events, operations and overlays to the content
/// unchanged. The decoration paints in the same order a styled iced
/// `container` paints its background: before the content.
pub(crate) struct Decorated<'a, Message> {
    content: Element<'a, Message>,
    decoration: Decoration,
}

impl<'a, Message> Decorated<'a, Message> {
    pub(crate) fn new(content: impl Into<Element<'a, Message>>, decoration: Decoration) -> Self {
        Self {
            content: content.into(),
            decoration,
        }
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for Decorated<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let Some(child) = tree.children.first_mut() else {
            return layout::Node::new(Size::ZERO);
        };
        let node = self.content.as_widget_mut().layout(child, renderer, limits);
        let size = node.size();
        layout::Node::with_children(size, vec![node])
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let (Some(child), Some(child_layout)) =
            (tree.children.first_mut(), layout.children().next())
        {
            self.content
                .as_widget_mut()
                .operate(child, child_layout, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if let (Some(child), Some(child_layout)) =
            (tree.children.first_mut(), layout.children().next())
        {
            self.content.as_widget_mut().update(
                child,
                event,
                child_layout,
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if let Some(bounds) = target_bounds(layout, &self.decoration.target) {
            let fill = self.decoration.fill.map(|paint| paint.color(false));
            paint_decoration(renderer, bounds, &self.decoration, fill, 1.0);
        }
        if let (Some(child), Some(child_layout)) = (tree.children.first(), layout.children().next())
        {
            self.content.as_widget().draw(
                child,
                renderer,
                theme,
                style,
                child_layout,
                cursor,
                viewport,
            );
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        match (tree.children.first(), layout.children().next()) {
            (Some(child), Some(child_layout)) => self.content.as_widget().mouse_interaction(
                child,
                child_layout,
                cursor,
                viewport,
                renderer,
            ),
            _ => mouse::Interaction::None,
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        let child = tree.children.first_mut()?;
        let child_layout = layout.children().next()?;
        self.content
            .as_widget_mut()
            .overlay(child, child_layout, renderer, viewport, translation)
    }
}

impl<'a, Message: 'a> From<Decorated<'a, Message>> for Element<'a, Message> {
    fn from(decorated: Decorated<'a, Message>) -> Self {
        Self::new(decorated)
    }
}
