//! `XActionTree`: the keyboard-roving library of built-in categories and plugin actions.
//!
//! The tree draws the rows its host built and reports what a gesture asks:
//! a tap selects and activates, Up/Down/Home/End move, Left collapses an
//! open branch or goes to the parent, Right expands a closed branch or goes
//! to the first child, Return/Enter/Space activate. Activating a branch asks
//! for a toggle ([`TreeEvent::BranchToggled`]); the actions panel applies it.
//! The key editor's action form has no
//! action tree.
//! Activating a compatible action places it. A row is also the drag source
//! of an action drag, with the row handler's 4 px threshold.
//!
//! The rows are host state (`actionTreeRows`): search forcing every branch
//! open is the host's [`branch_open`] rule, applied when it builds them.
//! Focus is app state: the host passes the focused row and its ring policy.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::keyboard::{self, Modifiers, key::Named};
use iced::widget::{row, space, svg, tooltip};
use iced::{Color, Element, Event, Length, Point, Rectangle, Size, Vector, window};
use myxstream_core::skin::{IconRef, IconSet, Tokens};

use super::canvas::{CONTROL_DRAG_THRESHOLD, DragGesture, GestureStep};
use super::nodes::{image_node, text_node};
use super::style::{TreeRowState, TreeRowStyle, paint, paint_ring};
use crate::audio::support::{count_f32, rectangle_semantics, role_color};
use crate::drag::DragController;
use crate::focus::FocusId;
use crate::icons::IconProvider;
use crate::om::TOOLTIP_DELAY;
use crate::om::control::{Decoration, Paint, Target};
use crate::om::{KeyPress, OmChip};
use crate::semantics::{Role, SemanticColor, SemanticWidget, Semantics};
use crate::style::{ChipKind, Edges};
use crate::text::{Align, Elide, OmText, TextRole};
use crate::theme::{Roles, Skin};
use iced::font::Weight;

/// Compact picker rows.
pub const ROW_HEIGHT: f32 = 28.0;
const LABEL_META_GAP: f32 = 8.0;

/// `branchOpen`: a search forces
/// every branch open; otherwise the user's explicit choice, else the
/// branch's default (the Built-in group and every category open).
#[must_use]
pub const fn branch_open(explicit: Option<bool>, default_open: bool, searching: bool) -> bool {
    if searching {
        return true;
    }
    match explicit {
        Some(open) => open,
        None => default_open,
    }
}

/// A row's level.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RowKind {
    /// A plugin (provider) group.
    Group,
    /// A category inside a group.
    Category,
    Action,
}

impl RowKind {
    /// 16 px per hierarchy level.
    const fn indent(self) -> f32 {
        match self {
            Self::Group => 0.0,
            Self::Category => 16.0,
            Self::Action => 32.0,
        }
    }
}

/// One row the host built (`actionTreeRows`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreeRow<'a> {
    pub kind: RowKind,
    /// The stable row key (`rowKey`, also the toggle key of a branch).
    pub key: &'a str,
    /// The parent branch's key (`parentKey`), empty for a group.
    pub parent: &'a str,
    pub label: &'a str,
    /// Manifest description shown while this action row is hovered.
    pub description: &'a str,
    /// The right-hand count, or "unavailable".
    pub meta: &'a str,
    /// A one- or two-character text glyph, shown when there is no icon.
    pub glyph: &'a str,
    /// A bundled glyph id (`iconName`), tinted with the row's colour.
    pub icon: Option<&'a str>,
    /// The design role of the glyph (`color`).
    pub color: &'a str,
    /// A branch's open state (`open`).
    pub open: bool,
    /// An action the selected slot can take (`compatible`).
    pub compatible: bool,
    /// The selected action's row (`rowSelected`).
    pub selected: bool,
    /// A row that names itself (the key editor's chooser, KE-D18).
    pub object_name: Option<&'a str>,
}

impl TreeRow<'_> {
    /// A compatible, available action.
    #[must_use]
    pub fn actionable(&self) -> bool {
        self.kind == RowKind::Action && self.compatible && self.meta != "unavailable"
    }
}

fn tooltip_description<'a>(row: &TreeRow<'a>) -> Option<&'a str> {
    (row.kind == RowKind::Action && !row.description.is_empty()).then_some(row.description)
}

fn action_tooltip<'a>(row: &TreeRow<'a>, skin: &'a Skin) -> Element<'a, TreeEvent> {
    let Some(description) = tooltip_description(row) else {
        return space().into();
    };
    let mut semantics = Semantics::new("OmTooltip", Role::ToolTip);
    semantics.object_name = Some("actionTooltip".to_owned());
    semantics.name = Some(description.to_owned());
    let popup = SemanticWidget::new(
        semantics,
        OmChip::new(
            iced::widget::container(
                OmText::new(description, skin)
                    .role(TextRole::BodySmall)
                    .wrap(crate::text::Wrap::WordOrGlyph)
                    .width(Length::Shrink)
                    .object_name("actionTooltipText"),
            )
            .max_width(skin.metrics().space(320.0)),
            ChipKind::Tooltip,
            skin,
        ),
    );
    tooltip::Tooltip::new(
        space().width(Length::Fill).height(Length::Fill),
        popup,
        tooltip::Position::Bottom,
    )
    .delay(TOOLTIP_DELAY)
    .padding(skin.metrics().space(0.0))
    .gap(skin.metrics().space(4.0))
    .into()
}

/// What a tree gesture asks for; `usize` values are row indices.
#[derive(Clone, Debug, PartialEq)]
pub enum TreeEvent {
    /// A row takes focus: a tap (`pointer`, no ring) or a keyboard move.
    Focused {
        index: usize,
        pointer: bool,
    },
    /// Up on the first row (`topBoundaryReached`): the host focuses search.
    TopBoundary,
    /// A branch row was activated, or Left/Right toggled it (`branchToggled`).
    BranchToggled(String),
    /// A compatible action row was activated (`placed`).
    Placed(usize),
    /// An action row's drag passed 4 px; window-logical positions.
    DragStarted {
        index: usize,
        origin: Point,
        position: Point,
    },
    /// `dragMoved`; `copy` is Ctrl held (`copyDrag`).
    DragMoved {
        position: Point,
        copy: bool,
    },
    DragFinished,
}

/// The tree over the host's rows.
pub struct XActionTree<'a> {
    roles: Roles,
    skin: &'a Skin,
    tokens: &'a Tokens,
    icons: &'a dyn IconProvider,
    rows: &'a [TreeRow<'a>],
    focused: Option<usize>,
    ring_visible: bool,
    focus_ids: Option<&'a dyn Fn(usize) -> FocusId>,
    focus_id_values: Option<&'a [FocusId]>,
    drag_enabled: bool,
    ignore_alt: bool,
    object_name: Option<String>,
    drop_target_prefix: Option<String>,
    insertion: Option<usize>,
}

impl std::fmt::Debug for XActionTree<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("XActionTree")
            .field("rows", &self.rows.len())
            .field("focused", &self.focused)
            .finish_non_exhaustive()
    }
}

impl<'a> XActionTree<'a> {
    #[must_use]
    pub fn new(rows: &'a [TreeRow<'a>], skin: &'a Skin, icons: &'a dyn IconProvider) -> Self {
        let tokens = skin.tokens();
        Self {
            roles: Roles::from_tokens(tokens),
            skin,
            tokens: skin.tokens(),
            icons,
            rows,
            focused: None,
            ring_visible: false,
            focus_ids: None,
            focus_id_values: None,
            drag_enabled: true,
            ignore_alt: false,
            object_name: None,
            drop_target_prefix: None,
            insertion: None,
        }
    }

    /// The focused row (`activeFocus`), if focus is in the tree.
    #[must_use]
    pub fn focused(mut self, row: Option<usize>) -> Self {
        self.focused = row;
        self
    }

    #[must_use]
    pub fn ring_visible(mut self, visible: bool) -> Self {
        self.ring_visible = visible;
        self
    }

    /// Each row's focus identity (the tree's roving stop is the current row).
    #[must_use]
    pub fn focus_ids(mut self, ids: &'a dyn Fn(usize) -> FocusId) -> Self {
        self.focus_ids = Some(ids);
        self
    }

    /// Stable focus identities supplied alongside the rows. Values take
    /// precedence over the positional callback when both are present.
    #[must_use]
    pub fn focus_id_values(mut self, ids: &'a [FocusId]) -> Self {
        self.focus_id_values = Some(ids);
        self
    }

    /// `dragEnabled` (false in the key editor's chooser).
    #[must_use]
    pub fn drag_enabled(mut self, enabled: bool) -> Self {
        self.drag_enabled = enabled;
        self
    }

    /// Keep stage-local Alt+Arrow reordering in the host instead of
    /// interpreting the chord as tree navigation.
    #[must_use]
    pub fn ignore_alt(mut self, ignore: bool) -> Self {
        self.ignore_alt = ignore;
        self
    }

    #[must_use]
    pub fn object_name(mut self, object_name: impl Into<String>) -> Self {
        self.object_name = Some(object_name.into());
        self
    }

    /// Makes every row a drop target whose id is `prefix` followed by the
    /// row index. Container stages use this for before-row insertion.
    #[must_use]
    pub fn drop_target_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.drop_target_prefix = Some(prefix.into());
        self
    }

    /// The insertion line a drag over the host's drop targets shows: on
    /// the top edge of row `index`, or under the last row when `index` is
    /// the row count.
    #[must_use]
    pub fn insertion(mut self, index: Option<usize>) -> Self {
        self.insertion = index;
        self
    }

    #[must_use]
    pub fn into_element(self) -> Element<'a, TreeEvent> {
        let tokens = self.tokens;
        let skin = self.skin;
        let roles = self.roles;
        let mut children: Vec<Element<'a, TreeEvent>> = Vec::with_capacity(4 * self.rows.len());
        for row in self.rows {
            let caret = match (row.kind, row.open) {
                (RowKind::Action, _) => "",
                (_, false) => "▸",
                (_, true) => "▾",
            };
            children.push(
                OmText::new(caret, skin)
                    .role(TextRole::Caption)
                    .color(roles.text_secondary)
                    .object_name("actionCaret")
                    .into(),
            );
            let ink = role_color(&roles, row.color).unwrap_or(roles.text_secondary);
            let glyph: Element<'a, TreeEvent> = match row.icon.filter(|icon| !icon.is_empty()) {
                Some(icon) => {
                    let tint = super::glyph_color(skin, row.color);
                    let source = format!(
                        "image://myxicon/glyph/{icon}/{:02x}{:02x}{:02x}",
                        tint.red, tint.green, tint.blue
                    );
                    let handle = self.icons.svg(&IconRef {
                        set: IconSet::Glyph,
                        id: icon.to_owned(),
                        tint,
                    });
                    let mut cell = text_node(
                        "",
                        ink,
                        TextRole::Body.pixels(tokens),
                        false,
                        None,
                        tokens.typography.family,
                    );
                    cell.state.text = None;
                    cell.state.clip = true;
                    SemanticWidget::new(
                        cell,
                        SemanticWidget::new(
                            image_node(Some("actionIcon"), &source),
                            svg(handle).width(16).height(16),
                        ),
                    )
                    .into()
                }
                None => OmText::new(row.glyph, skin)
                    .color(ink)
                    .elide(Elide::Right)
                    .align(Align::Center)
                    .width(16)
                    .into(),
            };
            children.push(glyph);
            let mut label = OmText::new(row.label, skin)
                .elide(Elide::Right)
                .color(if row.kind == RowKind::Group {
                    roles.text_heading
                } else {
                    roles.text_body
                })
                .object_name("actionLabel");
            if row.kind == RowKind::Group || row.selected {
                label = label.weight(Weight::Bold);
            }
            let meta: Element<'a, TreeEvent> = if row.meta.is_empty() {
                space().into()
            } else {
                OmText::new(row.meta, skin)
                    .role(TextRole::BodySmall)
                    .color(roles.text_secondary)
                    .elide(Elide::Right)
                    .object_name("actionMeta")
                    .into()
            };
            children.push(
                row![label.width(Length::Shrink), meta]
                    .spacing(LABEL_META_GAP)
                    .align_y(iced::Alignment::Center)
                    .width(Length::Fill)
                    .into(),
            );
            children.push(action_tooltip(row, skin));
        }
        Element::new(TreeWidget {
            tree: self,
            children,
        })
    }
}

/// One row's boxes in tree coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RowBoxes {
    row: Rectangle,
    caret: Rectangle,
    glyph: Rectangle,
    label: Rectangle,
    meta: Option<Rectangle>,
}

/// The row under `point`, if any.
fn row_at(bounds: Rectangle, point: Point, rows: usize) -> Option<usize> {
    if !bounds.contains(point) {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a non-negative offset over 28 px rows, far below usize::MAX"
    )]
    let index = ((point.y - bounds.y) / ROW_HEIGHT).floor().max(0.0) as usize;
    (index < rows).then_some(index)
}

fn row_boxes(bounds: Rectangle, index: usize, kind: RowKind, meta_width: Option<f32>) -> RowBoxes {
    let row = Rectangle::new(
        Point::new(bounds.x, bounds.y + count_f32(index) * ROW_HEIGHT),
        Size::new(bounds.width, ROW_HEIGHT),
    );
    let indent = kind.indent();
    let caret = Rectangle::new(
        Point::new(row.x + indent, row.y),
        Size::new(14.0, ROW_HEIGHT),
    );
    let glyph = Rectangle::new(
        Point::new(caret.x + 14.0 + 6.0, row.y),
        Size::new(16.0, ROW_HEIGHT),
    );
    // `width: Math.min(implicitWidth, Math.max(0, parent.width * 0.30))`,
    // 14 px from the right.
    let meta = meta_width.map(|width| {
        let width = width.min((row.width * 0.30).max(0.0));
        Rectangle::new(
            Point::new(row.x + row.width - 14.0 - width, row.y),
            Size::new(width, ROW_HEIGHT),
        )
    });
    let label_x = glyph.x + 16.0 + 8.0;
    let label_right = meta.map_or(row.x + row.width, |meta| meta.x) - 8.0;
    let label = Rectangle::new(
        Point::new(label_x, row.y),
        Size::new((label_right - label_x).max(0.0), ROW_HEIGHT),
    );
    RowBoxes {
        row,
        caret,
        glyph,
        label,
        meta,
    }
}

#[derive(Debug, Default)]
struct TreeState {
    gesture: DragGesture,
    pressed_row: Option<usize>,
    hovered_row: Option<usize>,
    modifiers: Modifiers,
    translation: Vector,
}

/// iced's tooltip overlay paints its popup but does not visit it for widget
/// operations. Mirror the real overlay's semantic nodes so instrumentation
/// and accessibility observe the same popup that is on screen.
struct ActionTooltipOverlay<'a> {
    content: overlay::Element<'a, TreeEvent, iced::Theme, iced::Renderer>,
    description: &'a str,
    horizontal_padding: f32,
    vertical_padding: f32,
}

impl overlay::Overlay<TreeEvent, iced::Theme, iced::Renderer> for ActionTooltipOverlay<'_> {
    fn layout(&mut self, renderer: &iced::Renderer, bounds: Size) -> layout::Node {
        self.content.as_overlay_mut().layout(renderer, bounds)
    }

    fn draw(
        &self,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
    ) {
        self.content
            .as_overlay()
            .draw(renderer, theme, style, layout, cursor);
    }

    fn operate(
        &mut self,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_overlay_mut()
            .operate(layout, renderer, operation);
        let popup_bounds = layout
            .children()
            .last()
            .map_or_else(|| layout.bounds(), |popup| popup.bounds());
        let mut tooltip = Semantics::new("OmTooltip", Role::ToolTip);
        tooltip.object_name = Some("actionTooltip".to_owned());
        tooltip.name = Some(self.description.to_owned());
        operation.custom(None, popup_bounds, &mut tooltip);
        operation.traverse(&mut |operation| {
            let mut text = Semantics::new("OmText", Role::Text);
            text.object_name = Some("actionTooltipText".to_owned());
            text.state.text = Some(self.description.to_owned());
            operation.custom(
                None,
                Rectangle {
                    x: popup_bounds.x + self.horizontal_padding,
                    y: popup_bounds.y + self.vertical_padding,
                    width: (popup_bounds.width - 2.0 * self.horizontal_padding).max(0.0),
                    height: (popup_bounds.height - 2.0 * self.vertical_padding).max(0.0),
                },
                &mut text,
            );
        });
    }

    fn index(&self) -> f32 {
        self.content.as_overlay().index()
    }
}

struct TreeWidget<'a> {
    tree: XActionTree<'a>,
    /// Per row: caret, glyph cell, label, meta (or a placeholder).
    children: Vec<Element<'a, TreeEvent>>,
}

impl TreeWidget<'_> {
    fn row(&self, index: usize) -> Option<&TreeRow<'_>> {
        self.tree.rows.get(index)
    }

    /// Activates a row: a branch toggles, an actionable action is placed.
    fn activate(&self, index: usize, shell: &mut Shell<'_, TreeEvent>) {
        let Some(row) = self.row(index) else {
            return;
        };
        if row.kind != RowKind::Action {
            shell.publish(TreeEvent::BranchToggled(row.key.to_owned()));
        } else if row.actionable() {
            shell.publish(TreeEvent::Placed(index));
        }
    }

    /// The nearest parent row of `index`.
    fn nearest_parent(&self, index: usize) -> Option<usize> {
        let parent = self.row(index)?.parent;
        if parent.is_empty() {
            return None;
        }
        (0..index)
            .rev()
            .find(|candidate| self.row(*candidate).is_some_and(|row| row.key == parent))
    }

    /// Handles a key for the focused row; `true` when accepted.
    fn handle_key(&self, index: usize, named: Named, shell: &mut Shell<'_, TreeEvent>) -> bool {
        let count = self.tree.rows.len();
        let focus = |target: usize, shell: &mut Shell<'_, TreeEvent>| {
            shell.publish(TreeEvent::Focused {
                index: target.min(count.saturating_sub(1)),
                pointer: false,
            });
        };
        let Some(row) = self.row(index) else {
            return false;
        };
        match named {
            Named::ArrowUp if index == 0 => shell.publish(TreeEvent::TopBoundary),
            Named::ArrowUp => focus(index - 1, shell),
            Named::ArrowDown => focus(index + 1, shell),
            Named::Home => focus(0, shell),
            Named::End => focus(count.saturating_sub(1), shell),
            Named::ArrowLeft => {
                if row.kind != RowKind::Action && row.open {
                    shell.publish(TreeEvent::BranchToggled(row.key.to_owned()));
                } else if let Some(parent) = self.nearest_parent(index) {
                    focus(parent, shell);
                }
            }
            Named::ArrowRight => {
                if row.kind != RowKind::Action && !row.open {
                    shell.publish(TreeEvent::BranchToggled(row.key.to_owned()));
                } else if self
                    .row(index + 1)
                    .is_some_and(|next| next.parent == row.key)
                {
                    focus(index + 1, shell);
                }
            }
            Named::Enter | Named::Space => self.activate(index, shell),
            _ => return false,
        }
        true
    }

    fn focus_shown(&self, index: usize) -> bool {
        self.tree.focused == Some(index) && self.tree.ring_visible
    }

    /// The tree is one roving Tab stop: the current row, or the first row
    /// before keyboard navigation has made one current.
    fn roving_focus(&self, index: usize) -> (bool, Option<FocusId>) {
        let stop = self
            .tree
            .focused
            .map_or(index == 0, |focused| focused == index);
        let id = stop
            .then(|| {
                self.tree
                    .focus_id_values
                    .and_then(|ids| ids.get(index).cloned())
                    .or_else(|| self.tree.focus_ids.map(|ids| ids(index)))
            })
            .flatten();
        (stop, id)
    }

    /// The skin's look of row `index`.
    fn row_style(&self, index: usize, hovered: bool) -> TreeRowStyle {
        let row = self.row(index);
        let skin = self.tree.skin;
        skin.style().tree_row(
            skin,
            TreeRowState {
                selected: row.is_some_and(|row| row.selected),
                hovered,
                shows_focus: self.focus_shown(index),
                group: row.is_some_and(|row| row.kind == RowKind::Group),
            },
        )
    }

    fn fill(&self, index: usize, hovered: bool) -> Color {
        self.row_style(index, hovered).fill
    }

    /// The insertion line's semantic node, named after the tree.
    fn insertion_node(&self, bounds: Rectangle) -> Option<(Rectangle, Semantics)> {
        let line = self.insertion_line(bounds)?;
        let mut node = rectangle_semantics(None, self.row_style(0, false).insertion.color);
        node.object_name = self
            .tree
            .object_name
            .as_ref()
            .map(|name| format!("{name}Insertion"));
        Some((line, node))
    }

    /// The insertion line's box: centred on the top edge of the target row,
    /// or on the bottom edge of the last row, inside the tree.
    fn insertion_line(&self, bounds: Rectangle) -> Option<Rectangle> {
        let index = self.tree.insertion?.min(self.tree.rows.len());
        let width = self.row_style(0, false).insertion.width;
        let edge = bounds.y + count_f32(index) * ROW_HEIGHT;
        let top = (edge - width / 2.0)
            .max(bounds.y)
            .min(bounds.y + bounds.height - width);
        Some(Rectangle::new(
            Point::new(bounds.x, top),
            Size::new(bounds.width, width),
        ))
    }
}

impl Widget<TreeEvent, iced::Theme, iced::Renderer> for TreeWidget<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<TreeState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(TreeState::default())
    }

    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&self.children);
    }

    fn size(&self) -> Size<Length> {
        Size::new(
            Length::Fill,
            Length::Fixed(count_f32(self.tree.rows.len()) * ROW_HEIGHT),
        )
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let height = count_f32(self.tree.rows.len()) * ROW_HEIGHT;
        let size = limits.resolve(Length::Fill, Length::Fixed(height), Size::new(0.0, height));
        let bounds = Rectangle::with_size(size);
        let mut nodes = Vec::with_capacity(self.children.len());
        let mut parts = self.children.chunks_mut(4).zip(tree.children.chunks_mut(4));
        for (index, row) in self.tree.rows.iter().enumerate() {
            let Some((elements, trees)) = parts.next() else {
                break;
            };
            let ([caret, glyph, label, hover], [caret_tree, glyph_tree, label_tree, hover_tree]) =
                (elements, trees)
            else {
                break;
            };
            // The label child now owns the visible meta text. Retain the
            // original empty implicit-width reservation without storing dead
            // per-layout measurements for the tooltip child.
            let meta_width = (!row.meta.is_empty()).then_some(0.0);
            let boxes = row_boxes(bounds, index, row.kind, meta_width);
            let centred = |node: layout::Node, area: Rectangle, align_right: bool| {
                let size = node.size();
                let x = if align_right {
                    area.x + area.width - size.width
                } else {
                    area.x
                };
                node.move_to(Point::new(x, area.y + (area.height - size.height) / 2.0))
            };
            let caret_node = caret.as_widget_mut().layout(
                caret_tree,
                renderer,
                &layout::Limits::new(Size::ZERO, boxes.caret.size()),
            );
            nodes.push(centred(caret_node, boxes.caret, false));
            let glyph_node = glyph.as_widget_mut().layout(
                glyph_tree,
                renderer,
                &layout::Limits::new(Size::ZERO, boxes.glyph.size()),
            );
            let glyph_size = glyph_node.size();
            nodes.push(glyph_node.move_to(Point::new(
                boxes.glyph.x + (boxes.glyph.width - glyph_size.width) / 2.0,
                boxes.glyph.y + (boxes.glyph.height - glyph_size.height) / 2.0,
            )));
            let label_node = label.as_widget_mut().layout(
                label_tree,
                renderer,
                &layout::Limits::new(Size::ZERO, boxes.label.size()),
            );
            nodes.push(centred(label_node, boxes.label, false));
            let hover_node = hover.as_widget_mut().layout(
                hover_tree,
                renderer,
                &layout::Limits::new(Size::ZERO, boxes.row.size()),
            );
            nodes.push(hover_node.move_to(boxes.row.position()));
        }
        layout::Node::with_children(size, nodes)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the event handler keeps one drag gesture state machine in event order"
    )]
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, TreeEvent>,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let count = self.tree.rows.len();
        let over = cursor
            .position_over(*viewport)
            .and_then(|point| row_at(bounds, point, count));
        let state = tree.state.downcast_mut::<TreeState>();
        // A scrollable translates both its cursor and the child viewport by
        // the scroll offset. `overlay` normally records the inverse window
        // translation, but an input-only/headless frame may not run overlay
        // between a programmatic scroll and the next press. Derive the same
        // inverse from the viewport in that case so a below-fold drag still
        // publishes window-logical positions.
        let translation = if state.translation == Vector::ZERO {
            Vector::new(bounds.x - viewport.x, bounds.y - viewport.y)
        } else {
            state.translation
        };
        if matches!(event, Event::Mouse(_)) && state.hovered_row != over {
            state.hovered_row = over;
            shell.request_redraw();
        }
        let copy = state.modifiers.control();
        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
                state.modifiers = *modifiers;
            }
            Event::Mouse(mouse::Event::CursorLeft) => state.hovered_row = None,
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if !shell.is_event_captured() =>
            {
                if let (Some(index), Some(position)) = (over, cursor.position()) {
                    state.gesture.press(position);
                    state.pressed_row = Some(index);
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.gesture.is_pressed() => {
                let (Some(position), Some(index)) = (cursor.land().position(), state.pressed_row)
                else {
                    return;
                };
                let can_drag = self.tree.drag_enabled
                    && self.tree.rows.get(index).is_some_and(TreeRow::actionable);
                // The row's drag threshold: 4 px. A row that cannot
                // drag keeps its tap to the tap distance.
                let threshold = if can_drag {
                    DragController::THRESHOLD
                } else {
                    CONTROL_DRAG_THRESHOLD
                };
                match state
                    .gesture
                    .moved(position, threshold, can_drag, translation)
                {
                    GestureStep::Started { origin, position } => {
                        shell.publish(TreeEvent::DragStarted {
                            index,
                            origin,
                            position,
                        });
                    }
                    GestureStep::Moved(position) => {
                        shell.publish(TreeEvent::DragMoved { position, copy });
                    }
                    GestureStep::Nothing | GestureStep::Tap | GestureStep::Finished => {}
                }
                if state.gesture.is_dragging() {
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.gesture.is_pressed() =>
            {
                let pressed = state.pressed_row.take();
                let still_over = pressed.is_some() && over == pressed;
                match (state.gesture.release(still_over), pressed) {
                    (GestureStep::Finished, _) => shell.publish(TreeEvent::DragFinished),
                    (GestureStep::Tap, Some(index)) => {
                        shell.publish(TreeEvent::Focused {
                            index,
                            pointer: true,
                        });
                        self.activate(index, shell);
                    }
                    _ => {}
                }
                shell.capture_event();
            }
            Event::Window(window::Event::Unfocused) => {
                state.pressed_row = None;
                if state.gesture.cancel() == GestureStep::Finished {
                    shell.publish(TreeEvent::DragFinished);
                }
            }
            Event::Keyboard(keyboard::Event::KeyPressed { .. }) if !shell.is_event_captured() => {
                if self.tree.ignore_alt && state.modifiers.alt() {
                    return;
                }
                let (Some(index), Some(named)) = (
                    self.tree.focused,
                    KeyPress::from_event(event).and_then(|press| press.named()),
                ) else {
                    return;
                };
                if self.handle_key(index, named, shell) {
                    shell.capture_event();
                }
            }
            _ => {}
        }
        let tooltip_cursor = if state.gesture.is_pressed() {
            mouse::Cursor::Unavailable
        } else {
            cursor
        };
        for (index, ((child_layout, child_tree), child)) in layout
            .children()
            .zip(tree.children.iter_mut())
            .zip(self.children.iter_mut())
            .enumerate()
        {
            if index % 4 == 3 {
                child.as_widget_mut().update(
                    child_tree,
                    event,
                    child_layout,
                    tooltip_cursor,
                    renderer,
                    clipboard,
                    shell,
                    viewport,
                );
            }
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
        let state = tree.state.downcast_ref::<TreeState>();
        let mut children = layout.children().zip(&tree.children).zip(&self.children);
        // The tree and its rows clip: every row lies
        // inside the tree and every line is elided inside its box, so only
        // the rows in view are drawn and no clip layer (a full-frame mask on
        // tiny-skia) is needed.
        let Some(visible) = bounds.intersection(viewport) else {
            return;
        };
        {
            for (index, row) in self.tree.rows.iter().enumerate() {
                let meta = (!row.meta.is_empty()).then_some(0.0);
                let boxes = row_boxes(bounds, index, row.kind, meta);
                let parts: Vec<_> = children.by_ref().take(4).collect();
                if boxes.row.intersection(&visible).is_none() {
                    continue;
                }
                {
                    let look = self.row_style(index, state.hovered_row == Some(index));
                    paint(
                        renderer,
                        boxes.row,
                        &Decoration::empty(Target::Whole).paint(Some(Paint::Fixed(look.fill))),
                    );
                    for ((child_layout, child_tree), child) in parts {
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
                    if let Some(rule) = look.group_rule {
                        paint(
                            renderer,
                            boxes.row,
                            &Decoration::empty(Target::Whole).edges(Edges {
                                bottom: Some(rule),
                                ..Edges::NONE
                            }),
                        );
                    }
                    if self.focus_shown(index) {
                        paint_ring(renderer, boxes.row, &look.ring);
                    }
                }
            }
            if let Some(line) = self.insertion_line(bounds) {
                let stroke = self.row_style(0, false).insertion;
                paint(
                    renderer,
                    line,
                    &Decoration::empty(Target::Whole).paint(Some(Paint::Fixed(stroke.color))),
                );
            }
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
        let mut semantics = Semantics::new("XActionTree", Role::List);
        semantics.object_name.clone_from(&self.tree.object_name);
        semantics.state.clip = true;
        semantics.accessible.count = i64::try_from(self.tree.rows.len()).ok();
        semantics.accessible.current_index = self
            .tree
            .focused
            .and_then(|index| i64::try_from(index).ok());
        operation.custom(None, bounds, &mut semantics);
        let rows: Vec<(RowBoxes, Semantics, Option<crate::style::Stroke>)> = self
            .tree
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let meta = (!row.meta.is_empty()).then_some(0.0);
                let boxes = row_boxes(bounds, index, row.kind, meta);
                let actionable = row.actionable();
                let mut node = Semantics::new(
                    "QQuickRectangle",
                    if actionable {
                        Role::ListItem
                    } else {
                        Role::Group
                    },
                );
                node.object_name = Some(
                    row.object_name
                        .map_or_else(|| format!("actionRow_{}", row.key), str::to_owned),
                );
                node.drop_target = self
                    .tree
                    .drop_target_prefix
                    .as_ref()
                    .map(|prefix| crate::drag::DropTargetId(format!("{prefix}{index}")));
                node.name = Some(if actionable {
                    row.label.to_owned()
                } else {
                    format!("{}, group", row.label)
                });
                node.state.color = Some(SemanticColor::from_iced(self.fill(index, false)));
                node.state.radius = Some(0.0);
                node.state.clip = true;
                node.state.active_focus = self.tree.focused == Some(index);
                node.actions.press = true;
                (node.actions.focus, node.focus) = self.roving_focus(index);
                node.accessible.selected = Some(self.tree.focused == Some(index));
                (boxes, node, self.row_style(index, false).group_rule)
            })
            .collect();
        let insertion = self.insertion_node(bounds);
        let layouts: Vec<Layout<'_>> = layout.children().collect();
        let mut children = layouts
            .iter()
            .zip(tree.children.iter_mut())
            .zip(self.children.iter_mut());
        operation.traverse(&mut |operation| {
            for (boxes, node, group) in &rows {
                let mut parts: Vec<_> = children.by_ref().take(4).collect();
                // clone: the operation reads a node it may keep.
                let mut row_node = node.clone();
                operation.custom(None, boxes.row, &mut row_node);
                operation.traverse(&mut |operation| {
                    for ((child_layout, child_tree), child) in &mut parts {
                        child.as_widget_mut().operate(
                            child_tree,
                            **child_layout,
                            renderer,
                            operation,
                        );
                    }
                    if let Some(rule) = group {
                        let divider = Rectangle::new(
                            Point::new(boxes.row.x, boxes.row.y + ROW_HEIGHT - rule.width),
                            Size::new(boxes.row.width, rule.width),
                        );
                        operation.custom(None, divider, &mut rectangle_semantics(None, rule.color));
                    }
                    operation.custom(
                        None,
                        boxes.row,
                        &mut rectangle_semantics(None, Color::TRANSPARENT),
                    );
                });
            }
            if let Some((line, node)) = &insertion {
                // clone: the operation reads a node it may keep.
                operation.custom(None, *line, &mut node.clone());
            }
        });
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let bounds = layout.bounds();
        let Some(index) = cursor
            .position_over(bounds)
            .and_then(|point| row_at(bounds, point, self.tree.rows.len()))
        else {
            return mouse::Interaction::None;
        };
        let actionable = self.tree.rows.get(index).is_some_and(TreeRow::actionable);
        // An actionable row shows the open-hand cursor, others the pointing hand.
        if actionable {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::Pointer
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, TreeEvent, iced::Theme, iced::Renderer>> {
        let state = tree.state.downcast_mut::<TreeState>();
        state.translation = translation;
        if state.gesture.is_pressed() {
            return None;
        }
        let rows = self.tree.rows;
        let overlays = layout
            .children()
            .zip(tree.children.iter_mut())
            .zip(self.children.iter_mut())
            .enumerate()
            .filter(|(index, _)| index % 4 == 3)
            .filter_map(|(child_index, ((child_layout, child_tree), child))| {
                let content = child.as_widget_mut().overlay(
                    child_tree,
                    child_layout,
                    renderer,
                    viewport,
                    translation,
                )?;
                let description = rows.get(child_index / 4)?.description;
                Some(overlay::Element::new(Box::new(ActionTooltipOverlay {
                    content,
                    description,
                    horizontal_padding: self.tree.skin.metrics().space(8.0),
                    vertical_padding: self.tree.skin.metrics().space(4.0),
                })))
            })
            .collect::<Vec<_>>();
        (!overlays.is_empty()).then(|| overlay::Group::with_children(overlays).overlay())
    }
}

#[cfg(test)]
#[path = "action_tree_tests.rs"]
mod tests;
