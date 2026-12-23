//! `XKeyStateRail`: the key editor's preview and states list.
//!
//! One row per state, named by the action manifest's `States[].Name`, else
//! "State n" ([`state_name`]), with what drives the state on a "when" line
//! and, when the editor supplies them, a thumbnail of that state's composed
//! face. On the Appearance tab a row selects the
//! state being edited (filled when chosen); on the Action tab the rows are
//! inert and still take the click. The "active" marker is the state the
//! deck shows now. ↑/↓ on the focused list move the choice, clamped. The
//! rail never changes its model: a choice is reported and the editor
//! applies it.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::keyboard::key::Named;
use iced::widget::{Column, Space, column, container, row};
use iced::{Alignment, Element, Event, Length, Padding, Rectangle, Size, Vector};
use myxstream_core::skin::Tokens;

use super::face::FaceImage;
use super::key::{DeckKeyEvent, FACE_MARGIN, XDeckKey, u32_f32};
use super::nodes::node;
use super::style::{StateRowState, paint};
use crate::focus::FocusId;
use crate::om::OmTiledImage;
use crate::om::control::{Click, Control, Decoration, KeyOutcome, Target};
use crate::semantics::{Role, SemanticWidget, Semantics};
use crate::style::{Edges, Mark, Stroke};
use crate::text::{Elide, OmText, TextRole, Wrap};
use crate::theme::Skin;

/// The preview-to-list gap (`Column { spacing: 10 }`).
const RAIL_GAP: f32 = 10.0;
/// A row's content inset (`content { x: 8; y: 3 }`).
const ROW_INSET_X: f32 = 8.0;
const ROW_INSET_Y: f32 = 3.0;
/// The index-to-name gap (the name at `x: 26` after the 18 px index).
const INDEX_GAP: f32 = 8.0;

/// The name a state row shows: the manifest's `States[].Name`, else
/// "State n" (1-based).
#[must_use]
pub fn state_name(manifest_name: Option<&str>, index: usize) -> String {
    match manifest_name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => name.to_owned(),
        None => format!("State {}", index + 1),
    }
}

/// One state row (`editor.states[i]`).
#[derive(Clone, Copy, Debug, Default)]
pub struct StateRow<'a> {
    /// The row's name ([`state_name`]).
    pub name: &'a str,
    /// What drives the state, shown on the Action tab.
    pub when: &'a str,
    /// The state being edited.
    pub selected: bool,
    /// The state the deck shows now.
    pub active: bool,
    /// The state's composed face, drawn as the row's thumbnail while the
    /// rail shows thumbnails ([`XKeyStateRail::thumbnails`]); an empty box
    /// holds its place until it arrives.
    pub thumbnail: Option<&'a FaceImage>,
}

/// What the rail asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StateRailEvent {
    /// State `index` is chosen. A pointer choice also takes focus for the
    /// list.
    StateChosen { index: usize, pointer: bool },
    /// The preview key is not interactive and publishes nothing; this only
    /// types its element.
    Preview(DeckKeyEvent),
}

/// The rail of one key editor.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the rail's boolean states are independent"
)]
#[derive(Debug)]
pub struct XKeyStateRail<'a> {
    skin: &'a Skin,
    tokens: &'a Tokens,
    states: &'a [StateRow<'a>],
    appearance_tab: bool,
    dialog: bool,
    title: &'a str,
    face: Option<&'a FaceImage>,
    preview_error: bool,
    show_preview: bool,
    key_aspect: f32,
    pixel_scale: Option<f32>,
    stacked: bool,
    band: bool,
    thumbnails: bool,
    list_focus: Option<FocusId>,
    list_focused: bool,
    ring_visible: bool,
}

impl<'a> XKeyStateRail<'a> {
    #[must_use]
    pub fn new(states: &'a [StateRow<'a>], skin: &'a Skin) -> Self {
        Self {
            skin,
            tokens: skin.tokens(),
            states,
            appearance_tab: true,
            dialog: false,
            title: "",
            face: None,
            preview_error: false,
            show_preview: true,
            key_aspect: 1.0,
            pixel_scale: None,
            stacked: false,
            band: false,
            thumbnails: false,
            list_focus: None,
            list_focused: false,
            ring_visible: false,
        }
    }

    /// `editor.tab === "appearance"`.
    #[must_use]
    pub fn appearance_tab(mut self, appearance: bool) -> Self {
        self.appearance_tab = appearance;
        self
    }

    /// The compact sheet's narrower rail (`dialog`).
    #[must_use]
    pub fn dialog(mut self, dialog: bool) -> Self {
        self.dialog = dialog;
        self
    }

    /// The preview key: the previewed state's face (deckd's key preview),
    /// its title, and whether its artwork failed.
    #[must_use]
    pub fn preview(mut self, face: Option<&'a FaceImage>, title: &'a str, error: bool) -> Self {
        self.face = face;
        self.title = title;
        self.preview_error = error;
        self
    }

    #[must_use]
    pub fn show_preview(mut self, show: bool) -> Self {
        self.show_preview = show;
        self
    }

    /// Width divided by height for the selected device's physical key.
    #[must_use]
    pub fn key_aspect(mut self, aspect: f32) -> Self {
        self.key_aspect = aspect.max(f32::EPSILON);
        self
    }

    /// Draws the preview key's face at one image pixel per display pixel on
    /// a window of logical-to-physical `scale`: the key's face is the face's
    /// pixel size over `scale`, unsmoothed. Without
    /// a face the key keeps the rail's size.
    #[must_use]
    pub fn pixel_exact_at(mut self, scale: f32) -> Self {
        self.pixel_scale = (scale.is_finite() && scale > 0.0).then_some(scale);
        self
    }

    /// Stack the preview over a full-width state list without the
    /// rail divider. Used by the narrow Control Desk inspector panel.
    #[must_use]
    pub fn stacked(mut self, stacked: bool) -> Self {
        self.stacked = stacked;
        self
    }

    /// Use the compact bottom-band preview while retaining the same face as
    /// the full editor preview.
    #[must_use]
    pub fn band(mut self, band: bool) -> Self {
        self.band = band;
        self
    }

    /// Draw each row's thumbnail ([`StateRow::thumbnail`]).
    #[must_use]
    pub fn thumbnails(mut self, thumbnails: bool) -> Self {
        self.thumbnails = thumbnails;
        self
    }

    /// The states list's focus identity and whether it has focus.
    #[must_use]
    pub fn list_focus(mut self, id: FocusId, focused: bool) -> Self {
        self.list_focus = Some(id);
        self.list_focused = focused;
        self
    }

    #[must_use]
    pub fn ring_visible(mut self, visible: bool) -> Self {
        self.ring_visible = visible;
        self
    }

    /// `padding: dialog ? 12 : 16`.
    const fn padding(&self) -> f32 {
        if self.dialog { 12.0 } else { 16.0 }
    }

    /// `implicitWidth: dialog ? 150 : 200`.
    #[must_use]
    pub const fn width(&self) -> f32 {
        if self.dialog { 150.0 } else { 200.0 }
    }

    fn selected_state(&self) -> usize {
        self.states
            .iter()
            .position(|state| state.selected)
            .unwrap_or(0)
    }

    /// The preview key: not interactive, sized for the rail.
    fn preview_key(&self) -> Element<'a, StateRailEvent> {
        let preview_size = if self.band {
            48.0
        } else if self.dialog {
            80.0
        } else {
            96.0
        };
        let exact = (!self.band)
            .then(|| self.face.zip(self.pixel_scale))
            .flatten();
        let (width, height) = exact.map_or(
            (preview_size, preview_size / self.key_aspect),
            |(face, scale)| {
                // The face sits inside the key's margin on each side.
                let margins = 2.0 * FACE_MARGIN;
                (
                    u32_f32(face.width()) / scale + margins,
                    u32_f32(face.height()) / scale + margins,
                )
            },
        );
        XDeckKey::new(0, self.skin)
            .dimensions(width, height)
            .pixel_exact(exact.is_some())
            .interactive(false)
            .drag_enabled(false)
            .title(self.title)
            .face(self.face)
            .preview_error(self.preview_error)
            .object_name("keyPreview")
            .into_element()
            .map(StateRailEvent::Preview)
    }

    #[must_use]
    pub fn into_element(self) -> Element<'a, StateRailEvent> {
        let tokens = self.tokens;
        let skin = self.skin;
        let appearance = self.appearance_tab;
        let preview = self.show_preview.then(|| self.preview_key());
        let thumbnail = self.thumbnails.then_some(self.key_aspect);
        let rows = self.states.iter().enumerate().map(|(index, state)| {
            state_row(
                index,
                state,
                RowLook {
                    appearance,
                    focus_shown: self.list_focused && self.ring_visible,
                    thumbnail,
                },
                skin,
                tokens,
            )
        });
        let count = self.states.len();
        let selected = self.selected_state();
        let mut list_semantics = node("QQuickColumn", Some("keyStateList"));
        list_semantics.role = Role::List;
        list_semantics.name = Some("Key states".to_owned());
        list_semantics.focus.clone_from(&self.list_focus);
        list_semantics.actions.focus = true;
        list_semantics.state.active_focus = self.list_focused;
        list_semantics.accessible.count = i64::try_from(count).ok();
        list_semantics.accessible.current_index = i64::try_from(selected).ok();
        let list = Control::new(
            list_semantics,
            Column::with_children(rows).width(Length::Fill),
        )
        .focused(self.list_focused)
        .on_key(move |press| match press.named() {
            // `moveSelection`: Appearance tab only, clamped; the key is
            // taken either way.
            Some(Named::ArrowUp | Named::ArrowDown) => {
                let step_up = press.named() == Some(Named::ArrowUp);
                let next = if step_up {
                    selected.saturating_sub(1)
                } else {
                    (selected + 1).min(count.saturating_sub(1))
                };
                Some(if appearance && count > 0 && next != selected {
                    KeyOutcome::Publish(StateRailEvent::StateChosen {
                        index: next,
                        pointer: false,
                    })
                } else {
                    KeyOutcome::Swallow
                })
            }
            _ => None,
        });
        let left = if self.stacked {
            0.0
        } else if self.dialog {
            14.0
        } else {
            self.padding()
        };
        // With no rows (one effective state) the rail is the preview alone:
        // no list, so no focus stop.
        let mut content = Column::new().spacing(RAIL_GAP).width(Length::Fill);
        if let Some(preview) = preview {
            content = content.push(container(preview).center_x(Length::Fill));
        }
        if count > 0 {
            content = content.push(list);
        }
        let body = container(content)
            .padding(
                Padding::default()
                    .top(if self.stacked { 0.0 } else { self.padding() })
                    .left(left)
                    .right(left),
            )
            .width(if self.stacked {
                Length::Fill
            } else {
                Length::Fixed(self.width())
            })
            .height(if self.stacked {
                Length::Shrink
            } else {
                Length::Fill
            });
        let rail: Element<'a, StateRailEvent> = if self.stacked {
            body.into()
        } else {
            Element::new(RightDivider {
                content: body.into(),
                stroke: skin.style().state_rail(skin).divider,
            })
        };
        let mut semantics = node("QQuickItem", Some("keyEditorRail"));
        semantics.role = Role::Group;
        SemanticWidget::new(semantics, rail).into()
    }
}

/// What every row of one rail shares.
#[derive(Clone, Copy)]
struct RowLook {
    /// The Appearance tab: rows choose.
    appearance: bool,
    /// The list has focus and the ring policy shows it.
    focus_shown: bool,
    /// The key aspect (width over height) when rows show thumbnails.
    thumbnail: Option<f32>,
}

/// One state row.
fn state_row<'a>(
    index: usize,
    state: &StateRow<'a>,
    look: RowLook,
    skin: &'a Skin,
    tokens: &'a Tokens,
) -> Element<'a, StateRailEvent> {
    let RowLook {
        appearance,
        focus_shown,
        thumbnail,
    } = look;
    let chosen = appearance && state.selected;
    let style = skin.style().state_row(
        skin,
        StateRowState {
            chosen,
            choosable: appearance,
            shows_focus: focus_shown,
        },
    );
    let index_text = OmText::new((index + 1).to_string(), skin)
        .role(TextRole::BodySmall)
        .leading(1.3)
        .color(style.index_ink)
        .width(18)
        .object_name(format!("keyStateIndex_{index}"));
    let name = OmText::new(state.name, skin)
        .leading(1.3)
        .wrap(Wrap::Word)
        .elide(Elide::Right)
        .color(style.name_ink)
        .width(Length::Fill)
        .object_name(format!("keyStateName_{index}"));
    let line = 1.3 * f32::from(u16::try_from(tokens.metrics.body).unwrap_or(u16::MAX));
    // `maximumLineCount: 2`.
    let mut block = column![container(name).max_height(2.0 * line).clip(true)].width(Length::Fill);
    if !state.when.is_empty() {
        block = block.push(
            OmText::new(state.when, skin)
                .role(TextRole::BodySmall)
                .leading(1.3)
                .elide(Elide::Right)
                .color(style.when_ink)
                .width(Length::Fill)
                .object_name(format!("keyStateWhen_{index}")),
        );
    }
    let mut content = row![index_text]
        .spacing(INDEX_GAP)
        .align_y(Alignment::Center);
    if let Some(aspect) = thumbnail {
        content = content.push(thumbnail_cell(
            index,
            state.thumbnail,
            style.thumbnail,
            aspect,
        ));
    }
    content = content.push(block);
    if state.active {
        content = content.push(
            OmText::new("active", skin)
                .pixels(style.active_pixels)
                .leading(1.3)
                .color(style.active_ink)
                .object_name(format!("keyStateActive_{index}")),
        );
    }
    let body = Element::new(MinHeight {
        content: container(content)
            .padding(
                Padding::default()
                    .top(ROW_INSET_Y)
                    .bottom(ROW_INSET_Y)
                    .left(ROW_INSET_X)
                    .right(ROW_INSET_X),
            )
            .width(Length::Fill)
            .into(),
        min: 30.0,
    });
    let mut semantics = Semantics::new("QQuickRectangle", Role::ListItem);
    semantics.object_name = Some(format!("keyStateRow_{index}"));
    // clone: the node owns the row's name.
    semantics.name = Some(state.name.to_owned());
    semantics.state.radius = Some(0.0);
    semantics.accessible.selected = Some(chosen);
    // `border.width: stateList.activeFocus && chosen ? 1 : 0`
    // is in the style's decoration.
    let decoration = style.decoration;
    let click = if appearance {
        Click::Message(StateRailEvent::StateChosen {
            index,
            pointer: true,
        })
    } else {
        // Inert on the Action tab, but it still takes the click.
        Click::Messages(Vec::new())
    };
    Control::new(semantics, body)
        .semantic_fill()
        .decoration(decoration)
        .on_click(Some(click))
        .into()
}

/// A row's thumbnail box, `width` wide and the key's aspect tall: the
/// state's composed face, or an empty box until it arrives.
fn thumbnail_cell<'a>(
    index: usize,
    face: Option<&'a FaceImage>,
    width: f32,
    aspect: f32,
) -> Element<'a, StateRailEvent> {
    let image: Element<'a, StateRailEvent> = face.map_or_else(
        || Space::new().into(),
        |face| {
            OmTiledImage::new(face, face.source().to_owned())
                .object_name(format!("keyStateThumbnail_{index}"))
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        },
    );
    container(image)
        .width(Length::Fixed(width))
        .height(Length::Fixed(width / aspect.max(f32::EPSILON)))
        .into()
}

/// A [`Mark`] as text: a glyph mark is its text at its pixel size; the
/// other marks have no text form here, so they show nothing.
pub(super) fn mark_text<'a>(mark: &Mark, skin: &Skin) -> OmText<'a> {
    match mark {
        Mark::Glyph(text, pixels) => OmText::new(*text, skin).pixels(*pixels),
        Mark::Square(_) | Mark::Dot(_) | Mark::Icon(_) => OmText::new("", skin),
    }
}

/// Lays its content out and grows to at least `min` tall, centring the
/// content (`height: Math.max(30, content.implicitHeight + 6)` with the
/// row's content centred on it).
struct MinHeight<'a, Message> {
    content: Element<'a, Message>,
    min: f32,
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for MinHeight<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let Some(child_tree) = tree.children.first_mut() else {
            return layout::Node::new(Size::ZERO);
        };
        let child = self
            .content
            .as_widget_mut()
            .layout(child_tree, renderer, limits);
        let size = child.size();
        let height = size.height.max(self.min);
        layout::Node::with_children(
            Size::new(size.width, height),
            vec![child.move_to(iced::Point::new(0.0, (height - size.height) / 2.0))],
        )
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
        if let (Some(child_tree), Some(child_layout)) =
            (tree.children.first(), layout.children().next())
        {
            self.content.as_widget().draw(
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
        if let (Some(child_tree), Some(child_layout)) =
            (tree.children.first_mut(), layout.children().next())
        {
            self.content.as_widget_mut().update(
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

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let (Some(child_tree), Some(child_layout)) =
            (tree.children.first_mut(), layout.children().next())
        {
            self.content
                .as_widget_mut()
                .operate(child_tree, child_layout, renderer, operation);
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
            (Some(child_tree), Some(child_layout)) => self.content.as_widget().mouse_interaction(
                child_tree,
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
        let child_tree = tree.children.first_mut()?;
        let child_layout = layout.children().next()?;
        self.content.as_widget_mut().overlay(
            child_tree,
            child_layout,
            renderer,
            viewport,
            translation,
        )
    }
}

/// The rail's right hairline, drawn over its content.
struct RightDivider<'a, Message> {
    content: Element<'a, Message>,
    stroke: Stroke,
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for RightDivider<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let Some(child_tree) = tree.children.first_mut() else {
            return layout::Node::new(Size::ZERO);
        };
        let child = self
            .content
            .as_widget_mut()
            .layout(child_tree, renderer, limits);
        layout::Node::with_children(child.size(), vec![child])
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
        if let (Some(child_tree), Some(child_layout)) =
            (tree.children.first(), layout.children().next())
        {
            self.content.as_widget().draw(
                child_tree,
                renderer,
                theme,
                style,
                child_layout,
                cursor,
                viewport,
            );
        }
        paint(
            renderer,
            layout.bounds(),
            &Decoration::empty(Target::Whole).edges(Edges {
                right: Some(self.stroke),
                ..Edges::NONE
            }),
        );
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
        if let (Some(child_tree), Some(child_layout)) =
            (tree.children.first_mut(), layout.children().next())
        {
            self.content.as_widget_mut().update(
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

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let (Some(child_tree), Some(child_layout)) =
            (tree.children.first_mut(), layout.children().next())
        {
            self.content
                .as_widget_mut()
                .operate(child_tree, child_layout, renderer, operation);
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
            (Some(child_tree), Some(child_layout)) => self.content.as_widget().mouse_interaction(
                child_tree,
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
        let child_tree = tree.children.first_mut()?;
        let child_layout = layout.children().next()?;
        self.content.as_widget_mut().overlay(
            child_tree,
            child_layout,
            renderer,
            viewport,
            translation,
        )
    }
}

#[cfg(test)]
mod tests;
