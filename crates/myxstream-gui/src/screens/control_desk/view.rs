//! The Control Desk's element tree: the cover and drawer, the
//! workbench (title row, carousel, contextual editing, actions dock), its dialogues,
//! menus and the Touch Strip picker. Screens never style:
//! everything here is a primitive given `ctx.skin` and semantic state.
//! `layout` holds workbench sizing, chassis and tray layout methods.
//! `setup` holds set-up columns, transitions and landing views.
//! `canvas` holds cover, canvas, strip, infobar and action-picker views.
//! `controls` holds toolbar and container tray control views.
//! `workbench` holds workbench, dialogues, menus and picker overlays.

use std::borrow::Cow;

use crate::screens::control_editor::milliseconds_as_seconds;

use super::{
    Controller, Element, FocusId, Length, Message, Point, Projection, Rectangle, Role,
    SETUP_ENTRY_FOCUS, SemanticWidget, Semantics, Size, Space, ViewCtx, container_action_room,
    dialog_metadata,
};
use myxstream_widgets::deck::{
    CarouselDeck, DeckCarousel, DialGeometry, HeroPreview, RasterDropAffordance, SetupStepState,
    SetupTone, XDashedOutline, XInsertionMark, deck_geometry as deck_face_geometry, fade_veil,
    neo_info_bar_with, plane_width, setup_actions_fit, setup_body, setup_card_error,
    setup_card_veil, setup_error_box, setup_eyebrow, setup_positioned, setup_soft, setup_step,
    setup_veil,
};
use myxstream_widgets::drag::DragState;
use myxstream_widgets::text::{Elide, OmSectionLabel, Wrap};

use iced::widget::{Row, mouse_area, row, stack};
use iced::{Alignment, Padding, mouse};
use myxstream_widgets::om::{OmChip, OmPanelCard, button_fade};
use myxstream_widgets::style::ChipKind;
use myxstream_widgets::theme::Roles;

const ACTION_RAIL_BORDER_INSET: u16 = 1;
/// The workbench main column's left inset and its spacing before the
/// actions column.
const WORKBENCH_MAIN_INSET: f32 = 16.0;
/// Standard confirmation and Save As width.
const STANDARD_DIALOG_WIDTH: f32 = 420.0;

/// Page-background editor width.
const APPEARANCE_DIALOG_WIDTH: f32 = 480.0;
/// Page-background colour chip edge.
const APPEARANCE_SWATCH_EDGE: f32 = 20.0;

/// Where a tray cell sits in its row of tiles.
#[derive(Clone, Copy, Debug)]
struct TilePlace {
    /// The cell begins its row, so nothing sits before it in the row.
    row_start: bool,
    /// Another cell follows it in the same row, across a gap.
    next_in_row: bool,
    /// The width of the space between two cells.
    gap_width: f32,
}

/// The drop target id of insertion point `position` in a tray, or in a
/// Switch tray's `row`.
fn container_insert_target(row: Option<&str>, position: usize) -> String {
    row.map_or_else(
        || format!("container-insert:{position}"),
        |row| format!("container-insert:{row}:{position}"),
    )
}

fn setup_ready_detail(waiting_count: usize, profile_name: &str) -> String {
    match waiting_count {
        0 => format!("The workbench opens on {profile_name} · Page 1."),
        1 => format!("The workbench opens on {profile_name} · Page 1. Another deck is waiting."),
        count => {
            format!(
                "The workbench opens on {profile_name} · Page 1. {count} more decks are waiting."
            )
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SetupChooserFrame {
    hidden: Option<usize>,
    ring_opacity: f32,
    caption_opacity: f32,
    controls_opacity: f32,
}

#[derive(Clone, Copy, Debug)]
struct TouchPickerRowState {
    checked: bool,
    selected: bool,
    enabled: bool,
}

/// Measures the complete child column, but keeps a short column aligned to
/// the bottom of the hero lane. The parent's maximum height is still passed
/// to the child, so its cards-only scroll view absorbs genuine overflow.
struct MinimumHeightBottom<'a, Message> {
    content: Element<'a, Message>,
    minimum: f32,
}

impl<Message> iced::advanced::Widget<Message, iced::Theme, iced::Renderer>
    for MinimumHeightBottom<'_, Message>
{
    fn children(&self) -> Vec<iced::advanced::widget::Tree> {
        vec![iced::advanced::widget::Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut iced::advanced::widget::Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        renderer: &iced::Renderer,
        limits: &iced::advanced::layout::Limits,
    ) -> iced::advanced::layout::Node {
        let Some(child_tree) = tree.children.first_mut() else {
            return iced::advanced::layout::Node::new(Size::ZERO);
        };
        let child = self
            .content
            .as_widget_mut()
            .layout(child_tree, renderer, limits);
        let child_size = child.size();
        let height = child_size.height.max(self.minimum).min(limits.max().height);
        iced::advanced::layout::Node::with_children(
            Size::new(child_size.width, height),
            vec![child.move_to(Point::new(0.0, (height - child_size.height).max(0.0)))],
        )
    }

    fn draw(
        &self,
        tree: &iced::advanced::widget::Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &iced::advanced::renderer::Style,
        layout: iced::advanced::Layout<'_>,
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
        tree: &mut iced::advanced::widget::Tree,
        event: &iced::Event,
        layout: iced::advanced::Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn iced::advanced::Clipboard,
        shell: &mut iced::advanced::Shell<'_, Message>,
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
        tree: &mut iced::advanced::widget::Tree,
        layout: iced::advanced::Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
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
        tree: &iced::advanced::widget::Tree,
        layout: iced::advanced::Layout<'_>,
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
        tree: &'b mut iced::advanced::widget::Tree,
        layout: iced::advanced::Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: iced::Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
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

impl SetupChooserFrame {
    const SETTLED: Self = Self {
        hidden: None,
        ring_opacity: 1.0,
        caption_opacity: 1.0,
        controls_opacity: 1.0,
    };
}

fn setup_entry_focus_anchor<'a>(ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    let mut semantics = Semantics::new("SetUpThisDeck", Role::Button);
    semantics.object_name = Some(SETUP_ENTRY_FOCUS.to_owned());
    semantics.name = Some("Set up this deck".to_owned());
    semantics.focus = Some(FocusId(SETUP_ENTRY_FOCUS.to_owned()));
    SemanticWidget::new(
        semantics,
        Space::new()
            .width(Length::Fixed(ctx.skin.metrics().space(1.0)))
            .height(Length::Fixed(ctx.skin.metrics().space(1.0))),
    )
    .into()
}

fn action_count(ctx: &ViewCtx<'_>, controller: Controller) -> usize {
    ctx.deck.plugins().catalog.as_ref().map_or(0, |catalog| {
        let catalog = catalog.get();
        let builtin = catalog.builtin.get();
        builtin
            .actions
            .as_slice()
            .iter()
            .filter(|action| action.visible && action.controllers.contains(controller))
            .count()
            + catalog
                .plugins
                .as_slice()
                .iter()
                .map(|provider| {
                    provider
                        .get()
                        .actions
                        .as_slice()
                        .iter()
                        .filter(|action| action.controllers.contains(controller))
                        .count()
                })
                .sum::<usize>()
    })
}

/// Consume every pointer button and wheel event over a floating dock.
pub(super) fn swallow<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    mouse_area(content)
        .on_press(Message::Swallow)
        .on_right_press(Message::Swallow)
        .on_middle_press(Message::Swallow)
        .on_scroll(|_| Message::Swallow)
        .interaction(mouse::Interaction::Idle)
        .into()
}

mod canvas;
mod controls;
mod layout;
mod setup;
mod workbench;

pub(super) fn setup_chooser_ripple(
    chooser: &super::SetupChooser,
    now: std::time::Instant,
) -> Option<(usize, usize, f32)> {
    chooser.focus.as_ref().map(|(_, at, key)| {
        let elapsed = now.saturating_duration_since(*at).as_secs_f32();
        let visible = (elapsed * 30.0).floor() / 30.0;
        (chooser.target_index, *key, visible / 0.5)
    })
}

#[cfg(test)]
mod tests;
