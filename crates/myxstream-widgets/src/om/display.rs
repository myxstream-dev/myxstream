//! Display-only composites: `OmBadge`, `OmKeycap`, `OmKeyValueList`,
//! `OmEmptyState` and `OmDivider`.

use std::borrow::Cow;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{mouse, overlay};
use iced::font::Weight;
use iced::widget::{Column, Row, column, container, row, stack};
use iced::{Alignment, Color, Element, Length, Padding, Rectangle, Size, Vector};

use super::chip::OmChip;
use super::control::{Decoration, Paint, Target, paint_decoration};
use crate::semantics::{Role, SemanticColor, SemanticWidget, Semantics};
use crate::style::{ChipKind, ChipState};
use crate::text::{OmText, TextRole, Wrap};
use crate::theme::{Roles, Skin};

/// A decorated quad leaf: a plain rectangle (rules, swatches, the
/// radio's inner square, the divider, the scrim, the window frame), drawn by
/// the shared [`paint_decoration`]. Optionally semantic.
#[derive(Debug)]
pub(crate) struct Swatch {
    width: Length,
    height: Length,
    decoration: Decoration,
    /// Plain rectangles bypass the general decoration painter. This keeps
    /// full-window scrims to exactly one renderer quad.
    solid: Option<Color>,
    semantics: Option<Semantics>,
}

impl Swatch {
    /// A solid fill of `color`.
    pub(crate) fn new(width: impl Into<Length>, height: impl Into<Length>, color: Color) -> Self {
        Self {
            width: width.into(),
            height: height.into(),
            decoration: Decoration::fill(Target::Whole, Paint::Fixed(color)),
            solid: Some(color),
            semantics: None,
        }
    }

    /// Any decoration over the leaf's box (its target is the whole box).
    pub(crate) fn decorated(
        width: impl Into<Length>,
        height: impl Into<Length>,
        decoration: Decoration,
    ) -> Self {
        Self {
            width: width.into(),
            height: height.into(),
            decoration,
            solid: None,
            semantics: None,
        }
    }

    pub(crate) fn semantics(mut self, semantics: Semantics) -> Self {
        self.semantics = Some(semantics);
        self
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for Swatch {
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
        if let Some(color) = self.solid {
            if color.a == 0.0 {
                return;
            }
            renderer::Renderer::fill_quad(
                renderer,
                Quad {
                    bounds: layout.bounds(),
                    ..Quad::default()
                },
                color,
            );
            return;
        }
        let fill = self.decoration.fill.map(|paint| paint.color(false));
        paint_decoration(renderer, layout.bounds(), &self.decoration, fill, 1.0);
    }

    fn operate(
        &mut self,
        _tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        // A semantic leaf calls only `custom` (`semantics.rs` contract).
        if let Some(semantics) = &mut self.semantics {
            operation.custom(None, layout.bounds(), semantics);
        }
    }
}

impl<'a, Message: 'a> From<Swatch> for Element<'a, Message> {
    fn from(swatch: Swatch) -> Self {
        Self::new(swatch)
    }
}

/// A fixed box whose child is centred on it at its natural size, even when
/// larger (the child may overflow the box).
pub(crate) struct CenterIn<'a, Message> {
    size: Size,
    child: Element<'a, Message>,
}

impl<'a, Message> CenterIn<'a, Message> {
    pub(crate) fn new(size: Size, child: impl Into<Element<'a, Message>>) -> Self {
        Self {
            size,
            child: child.into(),
        }
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for CenterIn<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.child)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.child));
    }

    fn size(&self) -> Size<Length> {
        Size::new(
            Length::Fixed(self.size.width),
            Length::Fixed(self.size.height),
        )
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        _limits: &layout::Limits,
    ) -> layout::Node {
        let child = tree.children.first_mut().map(|child| {
            let node = self.child.as_widget_mut().layout(
                child,
                renderer,
                &layout::Limits::new(Size::ZERO, Size::INFINITE),
            );
            let natural = node.size();
            node.move_to(iced::Point::new(
                (self.size.width - natural.width) / 2.0,
                (self.size.height - natural.height) / 2.0,
            ))
        });
        layout::Node::with_children(self.size, child.into_iter().collect())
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
            self.child
                .as_widget_mut()
                .operate(child, child_layout, renderer, operation);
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
        if let (Some(child), Some(child_layout)) = (tree.children.first(), layout.children().next())
        {
            self.child.as_widget().draw(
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
        self.child
            .as_widget_mut()
            .overlay(child, child_layout, renderer, viewport, translation)
    }
}

impl<'a, Message: 'a> From<CenterIn<'a, Message>> for Element<'a, Message> {
    fn from(center: CenterIn<'a, Message>) -> Self {
        Self::new(center)
    }
}

/// The status of an `OmBadge`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BadgeStatus {
    #[default]
    Neutral,
    Success,
    Warning,
    Danger,
    Accent,
}

impl BadgeStatus {
    /// `tone`: the status colour; neutral is `stateBorder`.
    #[must_use]
    pub const fn tone(self, roles: &Roles) -> Color {
        match self {
            Self::Success => roles.green,
            Self::Warning => roles.yellow,
            Self::Danger => roles.red,
            Self::Accent => roles.accent,
            Self::Neutral => roles.state_border,
        }
    }
}

/// A bordered status chip: 11 px text, 20 px tall, `ceil(text) + 14` wide,
/// 1 px border in the status tone, no fill; ink is body for neutral and the
/// tone otherwise. An [`OmChip`] of
/// [`ChipKind::Badge`].
#[derive(Debug)]
pub struct OmBadge<'a> {
    text: Cow<'a, str>,
    skin: &'a Skin,
    status: BadgeStatus,
    object_name: Option<String>,
}

impl<'a> OmBadge<'a> {
    #[must_use]
    pub fn new(text: impl Into<Cow<'a, str>>, skin: &'a Skin) -> Self {
        Self {
            text: text.into(),
            skin,
            status: BadgeStatus::Neutral,
            object_name: None,
        }
    }

    #[must_use]
    pub fn status(mut self, status: BadgeStatus) -> Self {
        self.status = status;
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }
}

impl<'a, Message: 'a> From<OmBadge<'a>> for Element<'a, Message> {
    fn from(badge: OmBadge<'a>) -> Self {
        let skin = badge.skin;
        let style = skin
            .style()
            .chip(skin, ChipKind::Badge(badge.status), ChipState::default());
        // clone: the semantics and the messages each own the field's text.
        let caption = OmText::new(badge.text.clone(), skin)
            .leading(skin.typography().control_leading)
            .role(TextRole::BodySmall)
            .color(style.ink);
        let radius = style.decoration.radius.top_left;
        // The node reports the chip's fill as the badge rectangle's `color`
        // (transparent under the product skin).
        let fill = style
            .decoration
            .fill
            .map_or(Color::TRANSPARENT, |paint| paint.color(false));
        let chip = OmChip::with_style(caption, style);
        let mut semantics = Semantics::new("OmBadge", Role::Generic);
        semantics.object_name = badge.object_name;
        semantics.name = Some(badge.text.to_string());
        semantics.state.text = Some(badge.text.to_string());
        semantics.state.color = Some(SemanticColor::from_iced(fill));
        semantics.state.radius = Some(f64::from(radius));
        SemanticWidget::new(semantics, chip).into()
    }
}

/// One or more keycaps joined by a muted `+`: `keys` is a chord string split
/// on the spaced plus (`"Ctrl + 1"`) or a list of caps.
/// Each cap is an [`OmChip`] of [`ChipKind::Keycap`].
#[derive(Debug)]
pub struct OmKeycap<'a> {
    parts: Vec<Cow<'a, str>>,
    skin: &'a Skin,
    object_name: Option<String>,
}

impl<'a> OmKeycap<'a> {
    /// `keys` as a chord string: `String(keys).split(" + ")` minus empties.
    #[must_use]
    pub fn chord(keys: &'a str, skin: &'a Skin) -> Self {
        Self::caps(
            keys.split(" + ")
                .filter(|part| !part.is_empty())
                .map(Cow::Borrowed),
            skin,
        )
    }

    /// `keys` as a list of separate caps.
    #[must_use]
    pub fn caps(parts: impl IntoIterator<Item = Cow<'a, str>>, skin: &'a Skin) -> Self {
        Self {
            parts: parts.into_iter().collect(),
            skin,
            object_name: None,
        }
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }
}

impl<'a, Message: 'a> From<OmKeycap<'a>> for Element<'a, Message> {
    fn from(keycap: OmKeycap<'a>) -> Self {
        let skin = keycap.skin;
        let leading = skin.typography().control_leading;
        let layout = skin.style().keycap(skin);
        let count = keycap.parts.len();
        let mut caps = Row::new().spacing(layout.gap).align_y(Alignment::Center);
        for (index, part) in keycap.parts.into_iter().enumerate() {
            let style = skin
                .style()
                .chip(skin, ChipKind::Keycap, ChipState::default());
            let caption = OmText::new(part, skin)
                .leading(leading)
                .role(TextRole::BodySmall)
                .weight(Weight::Bold)
                .color(style.ink);
            let cap = OmChip::with_style(caption, style);
            let mut group = row![cap].spacing(layout.gap).align_y(Alignment::Center);
            if index + 1 < count {
                group = group.push(
                    OmText::new("+", skin)
                        .leading(leading)
                        .role(TextRole::BodySmall)
                        .color(layout.joiner_ink),
                );
            }
            caps = caps.push(group);
        }
        let mut semantics = Semantics::new("OmKeycap", Role::Group);
        semantics.object_name = keycap.object_name;
        SemanticWidget::new(semantics, caps).into()
    }
}

/// A two-column key → value list: keys secondary in a `label_width` column
/// (word-wrapped), values heading-coloured 14 px further right, wrapped
/// anywhere; rows 8 px apart, 4 when `dense`.
#[derive(Debug)]
pub struct OmKeyValueList<'a> {
    items: Vec<(Cow<'a, str>, Cow<'a, str>)>,
    skin: &'a Skin,
    label_width: f32,
    dense: bool,
    object_name: Option<String>,
}

impl<'a> OmKeyValueList<'a> {
    #[must_use]
    pub fn new(
        items: impl IntoIterator<Item = (Cow<'a, str>, Cow<'a, str>)>,
        skin: &'a Skin,
    ) -> Self {
        Self {
            items: items.into_iter().collect(),
            skin,
            label_width: 150.0,
            dense: false,
            object_name: None,
        }
    }

    #[must_use]
    pub fn label_width(mut self, width: f32) -> Self {
        self.label_width = width;
        self
    }

    #[must_use]
    pub fn dense(mut self, dense: bool) -> Self {
        self.dense = dense;
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }
}

impl<'a, Message: 'a> From<OmKeyValueList<'a>> for Element<'a, Message> {
    fn from(list: OmKeyValueList<'a>) -> Self {
        let skin = list.skin;
        let roles = skin.roles();
        let leading = skin.typography().control_leading;
        let style = skin.style().key_value_list(skin, list.dense);
        let rows = list.items.into_iter().map(|(key, value)| {
            row![
                OmText::new(key, skin)
                    .leading(leading)
                    .color(roles.text_secondary)
                    .width(list.label_width)
                    .wrap(Wrap::Word),
                OmText::new(value, skin)
                    .leading(leading)
                    .color(roles.text_heading)
                    .width(Length::Fill)
                    .wrap(Wrap::Anywhere),
            ]
            .spacing(style.column_gap)
            .into()
        });
        let column = Column::with_children(rows)
            .spacing(style.row_gap)
            .width(Length::Fill);
        let mut semantics = Semantics::new("OmKeyValueList", Role::List);
        semantics.object_name = list.object_name;
        SemanticWidget::new(semantics, column).into()
    }
}

/// The empty state: 24 px glyph, title, a description capped at 420 px,
/// a hint list and one action row; 18 px padding, 8 px gaps, left aligned.
pub struct OmEmptyState<'a, Message> {
    skin: &'a Skin,
    glyph: Cow<'a, str>,
    title: Cow<'a, str>,
    description: Cow<'a, str>,
    hints: Vec<(Cow<'a, str>, Cow<'a, str>)>,
    actions: Vec<Element<'a, Message>>,
    object_name: Option<String>,
}

impl<Message> std::fmt::Debug for OmEmptyState<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmEmptyState")
            .field("title", &self.title)
            .field("actions", &self.actions.len())
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmEmptyState<'a, Message> {
    #[must_use]
    pub fn new(title: impl Into<Cow<'a, str>>, skin: &'a Skin) -> Self {
        Self {
            skin,
            glyph: Cow::Borrowed(""),
            title: title.into(),
            description: Cow::Borrowed(""),
            hints: Vec::new(),
            actions: Vec::new(),
            object_name: None,
        }
    }

    #[must_use]
    pub fn glyph(mut self, glyph: impl Into<Cow<'a, str>>) -> Self {
        self.glyph = glyph.into();
        self
    }

    #[must_use]
    pub fn description(mut self, description: impl Into<Cow<'a, str>>) -> Self {
        self.description = description.into();
        self
    }

    /// `[keys, label]` hint rows.
    #[must_use]
    pub fn hints(mut self, hints: impl IntoIterator<Item = (Cow<'a, str>, Cow<'a, str>)>) -> Self {
        self.hints = hints.into_iter().collect();
        self
    }

    /// The action row's controls, in order.
    #[must_use]
    pub fn action(mut self, action: impl Into<Element<'a, Message>>) -> Self {
        self.actions.push(action.into());
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }
}

impl<'a, Message: 'a> From<OmEmptyState<'a, Message>> for Element<'a, Message> {
    fn from(state: OmEmptyState<'a, Message>) -> Self {
        let skin = state.skin;
        let roles = skin.roles();
        let style = skin.style().empty_state(skin);
        let mut body = column![].spacing(style.gap).padding(style.padding);
        if !state.glyph.is_empty() {
            body = body.push(
                OmText::new(state.glyph, skin)
                    .pixels(style.glyph_pixels)
                    .color(roles.text_secondary),
            );
        }
        // clone: the semantics keeps the title the column also renders.
        let title = state.title.clone();
        body = body.push(
            OmText::new(state.title, skin)
                .role(TextRole::Title)
                .weight(Weight::Bold)
                .color(roles.text_heading),
        );
        if !state.description.is_empty() {
            body = body.push(
                container(
                    OmText::new(state.description, skin)
                        .color(roles.text_secondary)
                        .width(Length::Fill)
                        .wrap(Wrap::Word),
                )
                .max_width(style.description_width),
            );
        }
        if !state.hints.is_empty() {
            let hints = state.hints.into_iter().map(|(keys, label)| {
                row![
                    OmText::new(keys, skin).role(TextRole::BodySmall),
                    OmText::new(label, skin)
                        .role(TextRole::BodySmall)
                        .color(roles.text_secondary),
                ]
                .spacing(style.hint_gap)
                .into()
            });
            body = body.push(
                Column::with_children(hints)
                    .spacing(style.hint_row_gap)
                    .padding(Padding::ZERO.top(style.group_top)),
            );
        }
        body = body.push(
            Row::with_children(state.actions)
                .spacing(style.action_gap)
                .padding(Padding::ZERO.top(style.group_top)),
        );
        let mut semantics = Semantics::new("OmEmptyState", Role::Group);
        semantics.object_name = state.object_name;
        semantics.state.title = Some(title.to_string());
        semantics.name = Some(title.into_owned());
        SemanticWidget::new(semantics, body).into()
    }
}

/// A 1 px hairline at 12 % foreground alpha: horizontal
/// by default (fills the width), or vertical (fills the height). Its
/// thickness and colour are the skin's [`DividerStyle`](crate::style::DividerStyle).
#[derive(Debug)]
pub struct OmDivider<'a> {
    skin: &'a Skin,
    vertical: bool,
    length: Length,
    reported: bool,
}

impl<'a> OmDivider<'a> {
    #[must_use]
    pub fn new(skin: &'a Skin) -> Self {
        Self {
            skin,
            vertical: false,
            length: Length::Fill,
            reported: true,
        }
    }

    #[must_use]
    pub fn vertical(mut self, vertical: bool) -> Self {
        self.vertical = vertical;
        self
    }

    /// The length along the divider (`implicitWidth`/`Height` 100 when the
    /// caller does not anchor it).
    #[must_use]
    pub fn length(mut self, length: impl Into<Length>) -> Self {
        self.length = length.into();
        self
    }

    /// Omits the decorative rule from the semantic tree. Pickers use this
    /// when the divider is only visual structure inside another control.
    #[must_use]
    pub fn unreported(mut self) -> Self {
        self.reported = false;
        self
    }
}

impl<'a, Message: 'a> From<OmDivider<'a>> for Element<'a, Message> {
    fn from(divider: OmDivider<'a>) -> Self {
        let skin = divider.skin;
        let style = skin.style().divider(skin);
        let color = style.color;
        let mut semantics = Semantics::new("OmDivider", Role::Generic);
        semantics.state.color = Some(SemanticColor::from_iced(color));
        semantics.state.radius = Some(0.0);
        let swatch = if divider.vertical {
            Swatch::new(style.thickness, divider.length, color)
        } else {
            Swatch::new(divider.length, style.thickness, color)
        };
        if divider.reported {
            swatch.semantics(semantics).into()
        } else {
            swatch.into()
        }
    }
}

/// The Control Desk cover's bounded progress marker, or its error dot.
/// Its geometry and decoration come entirely from the skin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ProgressMarker {
    Progress(f32),
    Error,
}

#[derive(Debug)]
pub struct OmProgressMarker<'a> {
    skin: &'a Skin,
    marker: ProgressMarker,
    object_name: Option<String>,
}

impl<'a> OmProgressMarker<'a> {
    #[must_use]
    pub fn new(progress: f32, skin: &'a Skin) -> Self {
        Self {
            skin,
            marker: if progress.is_finite() {
                ProgressMarker::Progress(progress.clamp(0.0, 1.0))
            } else {
                ProgressMarker::Error
            },
            object_name: None,
        }
    }

    #[must_use]
    pub fn error(skin: &'a Skin) -> Self {
        Self {
            skin,
            marker: ProgressMarker::Error,
            object_name: None,
        }
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }
}

impl<'a, Message: 'a> From<OmProgressMarker<'a>> for Element<'a, Message> {
    fn from(marker: OmProgressMarker<'a>) -> Self {
        let style = marker.skin.style().progress_marker(marker.skin);
        let mut semantics = Semantics::new("OmProgressMarker", Role::ProgressBar);
        semantics.object_name = marker.object_name;
        let body: Element<'a, Message> = match marker.marker {
            ProgressMarker::Progress(value) => {
                semantics.accessible.value =
                    Some(crate::semantics::SemanticValue::Number(f64::from(value)));
                semantics.accessible.min = Some(0.0);
                semantics.accessible.max = Some(1.0);
                stack![
                    Swatch::decorated(style.width, style.height, style.track),
                    Swatch::decorated(style.width * value, style.height, style.fill),
                ]
                .width(style.width)
                .height(style.height)
                .into()
            }
            ProgressMarker::Error => {
                semantics.role = Role::Generic;
                semantics.name = Some("Error".to_owned());
                OmChip::new(
                    iced::widget::Space::new()
                        .width(style.error_size)
                        .height(style.error_size),
                    ChipKind::StatusDot(marker.skin.roles().red),
                    marker.skin,
                )
                .into()
            }
        };
        SemanticWidget::new(semantics, body).into()
    }
}

#[cfg(test)]
mod tests;
