//! `DeckDragGhost`: the tile that follows the pointer during an action or
//! control drag (the `tile` variant).
//!
//! A 64×64 key tile or an 80×40 dial tile with the dragged glyph and a "+"
//! badge for a copy. It never shows visible text: the action name and any
//! refusal reason exist only in the `label` variant, whose one caller is the
//! unused authoring subtree, so the
//! drag's cancel reasons stay invisible. The ghost
//! has no pointer handling and is never a drop target: it is drawn
//! with `pin` above the workbench, clamped inside it.

use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path, Stroke};
use iced::widget::{container, pin, space, stack, svg};
use iced::{Color, Element, Length, Point, Rectangle, Size, mouse};

use super::nodes::{image_node, node};
use crate::om::chip::Decorated;
use crate::semantics::{Role, SemanticColor, SemanticWidget, Semantics};
use crate::text::OmText;
use crate::theme::Skin;

/// Offset of the drag tile from the pointer on both axes.
pub const GHOST_POINTER_OFFSET: f32 = 12.0;
/// Diameter of the drag status badge.
const DRAG_BADGE_SIZE: f32 = 18.0;

#[derive(Clone, Copy, Debug)]
struct BadgeProgram {
    badge: DragBadge,
    ground: Color,
    ink: Color,
    edge: crate::style::Stroke,
    mark_width: f32,
}

impl<Message> canvas::Program<Message> for BadgeProgram {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let centre = Point::new(bounds.width / 2.0, bounds.height / 2.0);
        let radius = bounds.width.min(bounds.height) / 2.0 - self.edge.width / 2.0;
        let circle = Path::circle(centre, radius);
        frame.fill(&circle, self.ground);
        if self.edge.width > 0.0 {
            frame.stroke(
                &circle,
                Stroke::default()
                    .with_width(self.edge.width)
                    .with_color(self.edge.color),
            );
        }
        let stroke = Stroke::default()
            .with_width(self.mark_width)
            .with_color(self.ink)
            .with_line_cap(canvas::LineCap::Round)
            .with_line_join(canvas::LineJoin::Round);
        let span = bounds.width / 4.0;
        match self.badge {
            DragBadge::Move => {
                frame.stroke(
                    &Path::line(
                        Point::new(centre.x - span, centre.y),
                        Point::new(centre.x + span, centre.y),
                    ),
                    stroke,
                );
                for y in [-span, span] {
                    frame.stroke(
                        &Path::line(
                            Point::new(centre.x + span, centre.y),
                            Point::new(centre.x, centre.y + y),
                        ),
                        stroke,
                    );
                }
            }
            DragBadge::Copy => {
                for ((from_x, from_y), (to_x, to_y)) in
                    [((-span, 0.0), (span, 0.0)), ((0.0, -span), (0.0, span))]
                {
                    frame.stroke(
                        &Path::line(
                            Point::new(centre.x + from_x, centre.y + from_y),
                            Point::new(centre.x + to_x, centre.y + to_y),
                        ),
                        stroke,
                    );
                }
            }
            DragBadge::Refused => {
                for y in [-span, span] {
                    frame.stroke(
                        &Path::line(
                            Point::new(centre.x - span, centre.y + y),
                            Point::new(centre.x + span, centre.y - y),
                        ),
                        stroke,
                    );
                }
            }
        }
        vec![frame.into_geometry()]
    }
}

/// Which slots the drag places on: the tile's size (`kind`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GhostKind {
    /// 64 × 64.
    #[default]
    Keys,
    /// 80 × 40.
    Dials,
}

/// The one fixed-corner status badge carried by a page-control or tray-tile
/// drag.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DragBadge {
    Move,
    Copy,
    Refused,
}

impl GhostKind {
    #[must_use]
    pub const fn size(self) -> Size {
        match self {
            Self::Keys => Size::new(64.0, 64.0),
            Self::Dials => Size::new(80.0, 40.0),
        }
    }
}

/// The ghost of one drag.
#[derive(Debug)]
pub struct DeckDragGhost<'a> {
    skin: &'a Skin,
    kind: GhostKind,
    glyph: String,
    icon: Option<(svg::Handle, String)>,
    label: String,
    copy: bool,
    badge: Option<DragBadge>,
    acceptable: bool,
    reason: String,
}

impl<'a> DeckDragGhost<'a> {
    /// A move of `label` (`visibleDragLabel`, "Control" when empty).
    #[must_use]
    pub fn new(kind: GhostKind, label: impl Into<String>, skin: &'a Skin) -> Self {
        let label = label.into();
        Self {
            skin,
            kind,
            glyph: String::new(),
            icon: None,
            label: if label.is_empty() {
                "Control".to_owned()
            } else {
                label
            },
            copy: false,
            badge: None,
            acceptable: true,
            reason: String::new(),
        }
    }

    #[must_use]
    pub fn glyph(mut self, glyph: impl Into<String>) -> Self {
        self.glyph = glyph.into();
        self
    }

    /// A resolved bundled action icon and its stable semantic source.
    #[must_use]
    pub fn icon(mut self, handle: svg::Handle, source: impl Into<String>) -> Self {
        self.icon = Some((handle, source.into()));
        self
    }

    /// `copy`: the drag copies (every action drag; a Ctrl control drag).
    #[must_use]
    pub fn copy(mut self, copy: bool) -> Self {
        self.copy = copy;
        self
    }

    /// `copyBadge`: the "+" is shown for a control drag that copies only.
    #[must_use]
    pub fn copy_badge(mut self, badge: bool) -> Self {
        self.badge = badge.then_some(DragBadge::Copy);
        self
    }

    #[must_use]
    pub fn badge(mut self, badge: Option<DragBadge>) -> Self {
        self.badge = badge;
        self
    }

    /// Whether the pointer is over a valid target, and the validator's
    /// reason: both reach accessibility only.
    #[must_use]
    pub fn acceptance(mut self, acceptable: bool, reason: impl Into<String>) -> Self {
        self.acceptable = acceptable;
        self.reason = reason.into();
        self
    }

    /// `Accessible.name`.
    #[must_use]
    pub fn accessible_name(&self) -> String {
        let verb = if self.copy { "Copy" } else { "Move" };
        let tail = if !self.reason.is_empty() {
            format!(", {}", self.reason)
        } else if self.acceptable {
            ", valid target".to_owned()
        } else {
            ", invalid target".to_owned()
        };
        format!("{verb} {}{tail}", self.label)
    }

    /// The tile alone.
    #[must_use]
    pub fn into_element<Message: 'a>(self) -> Element<'a, Message> {
        let skin = self.skin;
        let style = skin.style().ghost(skin, self.kind);
        let opacity = style.opacity;
        let size = self.kind.size();
        let glyph_pixels = u16::try_from(style.glyph_pixels).map_or(f32::from(u16::MAX), f32::from);
        let glyph: Element<'a, Message> = if let Some((handle, source)) = self.icon.as_ref() {
            SemanticWidget::new(
                image_node(Some("dragGhostGlyph"), source),
                // clone: the SVG widget owns the cached catalogue handle.
                svg(handle.clone())
                    .width(Length::Fixed(glyph_pixels))
                    .height(Length::Fixed(glyph_pixels))
                    .opacity(opacity),
            )
            .into()
        } else {
            // clone: the text widget owns its glyph; the ghost keeps its own.
            OmText::new(self.glyph.clone(), skin)
                .pixels(style.glyph_pixels)
                .leading(1.0)
                .color(style.glyph_ink)
                .opacity(opacity)
                .object_name("dragGhostGlyph")
                .into()
        };
        let ground = style
            .body
            .fill
            .map_or(Color::TRANSPARENT, |paint| paint.color(false));
        let tile = SemanticWidget::new(
            node("QQuickItem", Some("dragGhostTile")),
            Decorated::new(
                container(glyph)
                    .width(size.width)
                    .height(size.height)
                    .center_x(size.width)
                    .center_y(size.height),
                style.body,
            ),
        );
        let badge: Element<'a, Message> = if let Some(badge) = self.badge {
            let roles = skin.roles();
            let (mark, color, object) = match badge {
                DragBadge::Move => ("→", roles.blue, "dragGhostMoveBadge"),
                DragBadge::Copy => ("+", roles.green, "dragGhostCopyBadge"),
                DragBadge::Refused => ("×", roles.red, "dragGhostRefusedBadge"),
            };
            let dot = Canvas::new(BadgeProgram {
                badge,
                ground: color,
                ink: skin.style().ink_on_status(skin, color),
                edge: style.badge_edge,
                mark_width: style.badge_mark_width,
            })
            .width(DRAG_BADGE_SIZE)
            .height(DRAG_BADGE_SIZE);
            let mut badge_semantics = Semantics::new("DragBadge", Role::Image);
            badge_semantics.object_name = Some(object.to_owned());
            badge_semantics.state.text = Some(mark.to_owned());
            let dot = SemanticWidget::new(badge_semantics, dot);
            container(dot)
                .padding(style.badge_inset)
                .width(size.width)
                .align_right(size.width)
                .into()
        } else {
            space().into()
        };
        let tile: Element<'a, Message> = stack![tile, badge]
            .width(size.width)
            .height(size.height)
            .into();
        let mut semantics = Semantics::new("DeckDragGhost", Role::ToolTip);
        semantics.object_name = Some("visibleDeckDragGhost".to_owned());
        semantics.name = Some(self.accessible_name());
        semantics.state.label = Some(self.label);
        semantics.state.color = Some(SemanticColor::from_iced(Color { a: 1.0, ..ground }));
        semantics.state.opacity = f64::from(opacity);
        semantics.state.z = 2000.0;
        semantics.state.enabled = false;
        SemanticWidget::new(semantics, tile).into()
    }

    /// The tile pinned 12 px down and right of the pointer, clamped inside the
    /// `surface` the pointer is relative to.
    #[must_use]
    pub fn pinned<Message: 'a>(self, pointer: Point, surface: Size) -> Element<'a, Message> {
        let envelope = self.kind.size();
        let at = ghost_position(pointer, envelope, surface);
        pin(self.into_element())
            .position(at)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

/// `x: max(0, min(surface.width − width, dragX + 12))`, and the same for y.
#[must_use]
pub fn ghost_position(pointer: Point, size: Size, surface: Size) -> Point {
    let clamp = |value: f32, extent: f32, room: f32| value.min(room - extent).max(0.0);
    Point::new(
        clamp(pointer.x + GHOST_POINTER_OFFSET, size.width, surface.width),
        clamp(
            pointer.y + GHOST_POINTER_OFFSET,
            size.height,
            surface.height,
        ),
    )
}

#[cfg(test)]
mod tests;
