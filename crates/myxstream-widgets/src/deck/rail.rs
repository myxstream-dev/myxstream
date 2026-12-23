//! `XActionsRail`: the closed actions dock, a 52 px rail with the rotated
//! **Keys N** and **Dials N** tabs.
//!
//! Each tab is as tall as the open panel's header tab is wide (199 px at
//! the 400 px panel), capped so both tabs and their divider fit the rail.
//! A pointer click and a keyboard activation are separate events, so the
//! app can hide the focus ring for one and show it for the other.

use std::f32::consts::FRAC_PI_2;

use iced::advanced::graphics::geometry::Renderer as _;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::text::Alignment as TextAlignment;
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::alignment::Vertical;
use iced::widget::canvas;
use iced::widget::text::{LineHeight, Shaping};
use iced::{Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Size, Vector};
use myxstream_core::skin::Tokens;

use super::nodes::{node, text_node, text_width};
use super::style::{RailStyle, paint};
use crate::audio::support::{rectangle_semantics, round_ties_up_f32};
use crate::focus::FocusId;
use crate::om::control::{Click, Control, Decoration, KeyOutcome, Paint, Target};
use crate::semantics::{Role, Semantics};
use crate::style::HoverPaint;
use crate::text::TextRole;
use crate::theme::Skin;

/// `implicitWidth: 52`, the Audio Desk's collapsed inspector.
pub const RAIL_WIDTH: f32 = 52.0;
/// `tabLength: 199`: the open panel's header tab
/// width.
pub const TAB_LENGTH: f32 = 199.0;
/// The label-to-count gap (`Row { spacing: 10 }`;
/// the captured dump pins the count's position).
const ROW_SPACING: f32 = 10.0;

/// The actions panel tab a rail tab opens.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RailTab {
    Keys,
    Dials,
    /// The Neo's Infobar actions.
    Infobar,
}

impl RailTab {
    const fn label(self) -> &'static str {
        match self {
            Self::Keys => "Keys",
            Self::Dials => "Dials",
            Self::Infobar => "Infobar",
        }
    }

    const fn object_name(self) -> &'static str {
        match self {
            Self::Keys => "actionsRailKeys",
            Self::Dials => "actionsRailDials",
            Self::Infobar => "actionsRailInfobar",
        }
    }
}

/// What a rail tab asks for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RailEvent {
    /// A pointer click (`tabClicked`): open without the focus ring.
    TabClicked(RailTab),
    /// Return, Enter or Space on a focused tab (`tabRequested`): open with
    /// the ring.
    TabRequested(RailTab),
}

/// The rail, built from the action counts and the app's focus.
#[derive(Debug)]
pub struct XActionsRail<'a> {
    skin: &'a Skin,
    tokens: &'a Tokens,
    keys: usize,
    dials: Option<usize>,
    infobar: bool,
    width: f32,
    tab_length: f32,
    focus: [Option<FocusId>; 2],
    focused: Option<RailTab>,
    ring_visible: bool,
}

impl<'a> XActionsRail<'a> {
    #[must_use]
    pub fn new(keys: usize, dials: Option<usize>, skin: &'a Skin) -> Self {
        Self {
            skin,
            tokens: skin.tokens(),
            keys,
            dials,
            infobar: false,
            width: RAIL_WIDTH,
            tab_length: TAB_LENGTH,
            focus: [None, None],
            focused: None,
            ring_visible: false,
        }
    }

    /// On a deck with an Infobar and no dials (the Neo), the second tab is
    /// **Infobar**, without a count: a page has one
    /// Infobar, so its count could only read as a slot index. It takes the second focus identity.
    #[must_use]
    pub fn infobar(mut self, shown: bool) -> Self {
        self.infobar = shown;
        self
    }

    /// `tabLength`: `floor((actionsPanelWidth − 2) / 2)` from the host.
    #[must_use]
    pub fn tab_length(mut self, length: f32) -> Self {
        self.tab_length = length;
        self
    }

    /// Host width for amended layouts which use a narrower actions rail.
    #[must_use]
    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    /// The tabs' focus identities, and which one the app has focused.
    #[must_use]
    pub fn focus(mut self, keys: FocusId, dials: FocusId, focused: Option<RailTab>) -> Self {
        self.focus = [Some(keys), Some(dials)];
        self.focused = focused;
        self
    }

    #[must_use]
    pub fn ring_visible(mut self, visible: bool) -> Self {
        self.ring_visible = visible;
        self
    }

    #[must_use]
    pub fn into_element(self) -> Element<'a, RailEvent> {
        let skin = self.skin;
        let tab_style = skin.style().rail_tab(skin);
        let [keys_focus, dials_focus] = self.focus;
        let mut tab_specs = vec![(RailTab::Keys, Some(self.keys), keys_focus)];
        if let Some(dials) = self.dials {
            tab_specs.push((RailTab::Dials, Some(dials), dials_focus));
        } else if self.infobar {
            tab_specs.push((RailTab::Infobar, None, dials_focus));
        }
        let tabs = tab_specs
            .into_iter()
            .map(|(tab, count, focus)| {
                let focused = self.focused == Some(tab);
                let mut semantics = Semantics::new("RailHalf", Role::Button);
                semantics.object_name = Some(tab.object_name().to_owned());
                let name = match tab {
                    RailTab::Keys => "Key actions",
                    RailTab::Dials => "Dial actions",
                    RailTab::Infobar => "Infobar actions",
                };
                semantics.name =
                    Some(count.map_or_else(|| name.to_owned(), |count| format!("{name}, {count}")));
                semantics.state.label = Some(tab.label().to_owned());
                semantics.state.count = count.and_then(|count| i64::try_from(count).ok());
                semantics.state.active_focus = focused;
                semantics.actions.press = true;
                semantics.actions.focus = true;
                semantics.focus = focus;
                let row = RotatedRow {
                    tab,
                    count,
                    label_ink: tab_style.label_ink,
                    count_ink: tab_style.count_ink,
                    title: TextRole::Title.pixels(self.tokens),
                    small: TextRole::BodySmall.pixels(self.tokens),
                    font: self.skin.font(iced::font::Weight::Normal),
                    family: self.tokens.typography.family,
                    leading: self.tokens.typography.leading,
                };
                let mut control = Control::new(semantics, Element::new(row))
                    .focused(focused)
                    .on_click(Some(Click::Message(RailEvent::TabClicked(tab))))
                    .on_key(move |press| {
                        press
                            .is_activation()
                            .then_some(KeyOutcome::Publish(RailEvent::TabRequested(tab)))
                    });
                if focused && self.ring_visible {
                    // `anchors.margins: 2`, 2 px accent.
                    control = control.ring(Decoration::ring_styled(Target::Whole, &tab_style.ring));
                }
                Element::from(control)
            })
            .collect();
        Element::new(RailWidget {
            style: skin.style().rail(skin),
            width: self.width,
            tab_length: self.tab_length,
            tabs,
        })
    }
}

struct RailWidget<'a> {
    style: RailStyle,
    width: f32,
    tab_length: f32,
    tabs: Vec<Element<'a, RailEvent>>,
}

impl RailWidget<'_> {
    /// `railTabLength`: `min(tabLength, max(0, floor((height − 2) / 2)))`.
    fn length(&self, height: f32) -> f32 {
        let count = u16::try_from(self.tabs.len()).map_or(1.0, f32::from);
        self.tab_length
            .min(((height - count) / count).floor().max(0.0))
    }
}

impl Widget<RailEvent, iced::Theme, iced::Renderer> for RailWidget<'_> {
    fn children(&self) -> Vec<Tree> {
        self.tabs.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&self.tabs);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.width), Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = limits.resolve(
            Length::Fixed(self.width),
            Length::Fill,
            Size::new(self.width, 0.0),
        );
        let length = self.length(size.height);
        let tab = layout::Limits::new(Size::ZERO, Size::new(self.width, length));
        let nodes = self
            .tabs
            .iter_mut()
            .zip(tree.children.iter_mut())
            .enumerate()
            .map(|(index, (child, child_tree))| {
                let index = u16::try_from(index).map_or(f32::from(u16::MAX), f32::from);
                let y = index * (length + 1.0);
                child
                    .as_widget_mut()
                    .layout(child_tree, renderer, &tab)
                    .move_to(Point::new(0.0, y))
            })
            .collect();
        layout::Node::with_children(size, nodes)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, RailEvent>,
        viewport: &Rectangle,
    ) {
        for ((child, child_tree), child_layout) in self
            .tabs
            .iter_mut()
            .zip(tree.children.iter_mut())
            .zip(layout.children())
        {
            child.as_widget_mut().update(
                child_tree,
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
        let bounds = layout.bounds();
        let length = self.length(bounds.height);
        for (rectangle, color) in rail_rectangles(bounds, length, self.tabs.len(), &self.style) {
            paint(
                renderer,
                rectangle,
                &Decoration::empty(Target::Whole).paint(Some(Paint::Fixed(color))),
            );
        }
        for ((child, child_tree), child_layout) in
            self.tabs.iter().zip(&tree.children).zip(layout.children())
        {
            child.as_widget().draw(
                child_tree,
                renderer,
                theme,
                style,
                child_layout,
                cursor,
                viewport,
            );
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let bounds = layout.bounds();
        let length = self.length(bounds.height);
        let mut rail = node("XActionsRail", Some("controlActionsRail"));
        rail.role = Role::TabList;
        operation.custom(None, bounds, &mut rail);
        let tab_count = self.tabs.len();
        let mut rectangles = rail_rectangles(bounds, length, tab_count, &self.style).into_iter();
        let Some(ground) = rectangles.next() else {
            return;
        };
        let Some(hairline) = rectangles.next() else {
            return;
        };
        let rules: Vec<_> = rectangles.collect();
        let layouts: Vec<Layout<'_>> = layout.children().collect();
        let mut tabs = self
            .tabs
            .iter_mut()
            .zip(tree.children.iter_mut())
            .zip(layouts);
        operation.traverse(&mut |operation| {
            operation.custom(None, ground.0, &mut rectangle_semantics(None, ground.1));
            operation.custom(
                None,
                hairline.0,
                &mut rectangle_semantics(Some("actionsRailHairline"), hairline.1),
            );
            if let Some(((child, child_tree), child_layout)) = tabs.next() {
                child
                    .as_widget_mut()
                    .operate(child_tree, child_layout, renderer, operation);
            }
            for (index, rule) in rules.iter().copied().enumerate() {
                if index > 0
                    && let Some(((child, child_tree), child_layout)) = tabs.next()
                {
                    child
                        .as_widget_mut()
                        .operate(child_tree, child_layout, renderer, operation);
                }
                let name = (index + 1 < tab_count).then_some("actionsRailDivider");
                let name = name.or(Some("actionsRailEnd"));
                operation.custom(None, rule.0, &mut rectangle_semantics(name, rule.1));
            }
        });
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        // Each tab shows the pointing-hand cursor.
        let over_tab = layout.children().any(|tab| cursor.is_over(tab.bounds()));
        if over_tab {
            return mouse::Interaction::Pointer;
        }
        self.tabs
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .map(|((child, child_tree), child_layout)| {
                child.as_widget().mouse_interaction(
                    child_tree,
                    child_layout,
                    cursor,
                    viewport,
                    renderer,
                )
            })
            .max()
            .unwrap_or_default()
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, RailEvent, iced::Theme, iced::Renderer>> {
        // The tabs record their window translation here.
        overlay::from_children(
            &mut self.tabs,
            tree,
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

/// The rail's ground, left hairline, tab divider and end rule, with their
/// colours. The rules' positions are layout (the tabs sit 1 px apart); their
/// thickness and the hairline's are the skin's strokes.
fn rail_rectangles(
    bounds: Rectangle,
    length: f32,
    tab_count: usize,
    style: &RailStyle,
) -> Vec<(Rectangle, Color)> {
    let edge = style.edge.width;
    let rule = |y: f32| {
        (
            Rectangle::new(
                Point::new(bounds.x + edge, bounds.y + y),
                Size::new(bounds.width - edge, style.rule.width),
            ),
            style.rule.color,
        )
    };
    let mut rectangles = vec![
        (bounds, style.ground),
        (
            Rectangle::new(bounds.position(), Size::new(edge, bounds.height)),
            style.edge.color,
        ),
    ];
    rectangles.extend((0..tab_count).map(|index| {
        let index = u16::try_from(index).map_or(f32::from(u16::MAX), f32::from);
        rule((index + 1.0) * length + index)
    }));
    rectangles
}

/// One tab's rotated `Row { label; count }`: rotated 90°
/// about its top-left, which sends it down the rail, and centred both ways.
struct RotatedRow {
    tab: RailTab,
    /// The action count beside the label; none on the Infobar tab.
    count: Option<usize>,
    /// The label's ink at rest and hovered, and the count's.
    label_ink: HoverPaint,
    count_ink: Color,
    title: u32,
    small: u32,
    /// The skin's resolved product font for the canvas text, the family the
    /// nodes report, and the text leading.
    font: Font,
    family: &'static str,
    leading: f32,
}

/// The rotated row's parts in tab coordinates: the row's origin (its
/// top-left before rotation) and the unrotated sizes of the label, count
/// and row.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RowParts {
    origin: Point,
    label: Size,
    count: Size,
    row: Size,
}

impl RotatedRow {
    fn parts(&self, tab: Size) -> RowParts {
        let title = pixels(self.title);
        let small = pixels(self.small);
        let label = Size::new(text_width(self.tab.label(), title), self.leading * title);
        let (count, spacing) = self.count.map_or((Size::ZERO, 0.0), |count| {
            (
                Size::new(text_width(&count.to_string(), small), self.leading * small),
                ROW_SPACING,
            )
        });
        let row = Size::new(
            label.width + spacing + count.width,
            label.height.max(count.height),
        );
        // Round the origin to whole pixels after positioning the rotated row.
        RowParts {
            origin: Point::new(
                round_ties_up_f32(f32::midpoint(tab.width, row.height)),
                round_ties_up_f32((tab.height - row.width) / 2.0),
            ),
            label,
            count,
            row,
        }
    }

    /// A rectangle in unrotated row coordinates, rotated 90° clockwise about
    /// the row's origin into tab coordinates.
    fn rotate(origin: Point, rectangle: Rectangle) -> Rectangle {
        Rectangle::new(
            Point::new(
                origin.x - rectangle.y - rectangle.height,
                origin.y + rectangle.x,
            ),
            Size::new(rectangle.height, rectangle.width),
        )
    }
}

fn pixels(value: u32) -> f32 {
    f32::from(u16::try_from(value).unwrap_or(u16::MAX))
}

impl Widget<RailEvent, iced::Theme, iced::Renderer> for RotatedRow {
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
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let parts = self.parts(bounds.size());
        // `color: hover.hovered ? textHeading : textBody`.
        let label_ink = if cursor.is_over(bounds) {
            self.label_ink.hover
        } else {
            self.label_ink.rest
        };
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        frame.translate(Vector::new(parts.origin.x, parts.origin.y));
        frame.rotate(FRAC_PI_2);
        let line = |content: String, x: f32, y: f32, size: f32, color: Color| canvas::Text {
            content,
            position: Point::new(x, y),
            color,
            size: Pixels(size),
            line_height: LineHeight::Absolute(Pixels(self.leading * size)),
            font: self.font,
            align_x: TextAlignment::Left,
            align_y: Vertical::Top,
            shaping: Shaping::Basic,
            ..canvas::Text::default()
        };
        frame.fill_text(line(
            self.tab.label().to_owned(),
            0.0,
            (parts.row.height - parts.label.height) / 2.0,
            pixels(self.title),
            label_ink,
        ));
        if let Some(count) = self.count {
            frame.fill_text(line(
                count.to_string(),
                parts.label.width + ROW_SPACING,
                (parts.row.height - parts.count.height) / 2.0,
                pixels(self.small),
                self.count_ink,
            ));
        }
        let geometry = frame.into_geometry();
        renderer.with_translation(Vector::new(bounds.x, bounds.y), |renderer| {
            renderer.draw_geometry(geometry);
        });
    }

    fn operate(
        &mut self,
        _tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let bounds = layout.bounds();
        let parts = self.parts(bounds.size());
        let offset = Vector::new(bounds.x, bounds.y);
        let row = Self::rotate(parts.origin, Rectangle::with_size(parts.row)) + offset;
        let label = Self::rotate(
            parts.origin,
            Rectangle::new(
                Point::new(0.0, (parts.row.height - parts.label.height) / 2.0),
                parts.label,
            ),
        ) + offset;
        let count = Self::rotate(
            parts.origin,
            Rectangle::new(
                Point::new(
                    parts.label.width + ROW_SPACING,
                    (parts.row.height - parts.count.height) / 2.0,
                ),
                parts.count,
            ),
        ) + offset;
        let name = self.tab.object_name();
        let (title, small, label_ink, count_ink, tab, count_text) = (
            self.title,
            self.small,
            self.label_ink.rest,
            self.count_ink,
            self.tab,
            self.count.map(|count| count.to_string()),
        );
        operation.custom(None, row, &mut node("QQuickRow", None));
        operation.traverse(&mut |operation| {
            operation.custom(
                None,
                label,
                &mut text_node(
                    tab.label(),
                    label_ink,
                    title,
                    false,
                    Some(&format!("{name}Label")),
                    self.family,
                ),
            );
            if let Some(count_text) = &count_text {
                operation.custom(
                    None,
                    count,
                    &mut text_node(
                        count_text,
                        count_ink,
                        small,
                        false,
                        Some(&format!("{name}Count")),
                        self.family,
                    ),
                );
            }
        });
    }
}

#[cfg(test)]
mod tests;
