//! Matrix cell state, interaction and painting.

use iced::advanced::graphics::geometry::Renderer as GeometryRenderer;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Renderer as _, Shell, mouse};
use iced::widget::canvas::{self, Frame};
use iced::{Color, Element, Event, Length, Rectangle, Size, Vector};

use super::super::enhanced_effect::{
    EffectConfig, EffectState, MatrixEffect, draw_clear_band, draw_dot_grid,
};
use super::super::fader::MUTE_SIZE;
use super::super::style::{MatrixCellState, MatrixCellStyle};
use super::super::support::{decorated_semantics, decoration_fill, paint};
use super::{CELL_PADDING, ROW_SPACING, SIDE_PADDING, TITLE_HEIGHT};
use crate::focus::FocusId;
use crate::om::control::Target;
use crate::semantics::{Role, SemanticColor, Semantics};
use crate::style::{Decoration, Edges};
use crate::theme::Skin;

// ---------------------------------------------------------------------------
// XMatrixCell

#[derive(Debug, Default)]
pub(super) struct CellState {
    pub(super) pressed: bool,
    pub(super) effect: Option<EffectState>,
    last_frame: Option<std::time::Instant>,
    dots_grid: canvas::Cache,
    dots_grid_foreground: std::cell::Cell<Option<Color>>,
}

/// One matrix cell: 12 px padding, hairline bottom
/// and right dividers, the 1 px `textBody` keyboard cursor and the 2 px
/// accent selection inside a `stateFill`. A click activates the cell
/// when its contents leave the event unhandled. The fill,
/// dividers and outlines are the skin's
/// ([`AudioStyle::matrix_cell`](super::style::AudioStyle::matrix_cell)); the
/// paddings are layout.
#[expect(
    clippy::struct_excessive_bools,
    reason = "selection, focus and the last column and row are independent"
)]
pub struct XMatrixCell<'a, Message> {
    /// The look in each state, resolved when the cell is built (the state
    /// builders run after `new`): unselected or selected, cursor off or on.
    styles: [MatrixCellStyle; 4],
    content: Element<'a, Message>,
    width: f32,
    height: f32,
    top_padding: f32,
    bottom_padding: f32,
    selected: bool,
    focused: bool,
    last_column: bool,
    last_row: bool,
    on_activate: Option<Message>,
    object_name: Option<String>,
    accessible_name: Option<String>,
    focus: Option<FocusId>,
    pub(super) effect: Option<EffectConfig>,
    #[cfg(test)]
    viewport_culling: bool,
    #[cfg(test)]
    draw_count: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
}

impl<Message> std::fmt::Debug for XMatrixCell<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("XMatrixCell")
            .field("object_name", &self.object_name)
            .field("selected", &self.selected)
            .field("focused", &self.focused)
            .finish_non_exhaustive()
    }
}

/// The four states a cell's look is resolved for, in [`XMatrixCell`]'s
/// `styles` order.
const CELL_STATES: [MatrixCellState; 4] = [
    MatrixCellState {
        selected: false,
        focused: false,
        routed_color: None,
    },
    MatrixCellState {
        selected: false,
        focused: true,
        routed_color: None,
    },
    MatrixCellState {
        selected: true,
        focused: false,
        routed_color: None,
    },
    MatrixCellState {
        selected: true,
        focused: true,
        routed_color: None,
    },
];

impl<'a, Message> XMatrixCell<'a, Message> {
    #[must_use]
    pub fn new(content: impl Into<Element<'a, Message>>, skin: &Skin) -> Self {
        Self::with_styles(
            content,
            CELL_STATES.map(|state| skin.style().matrix_cell(skin, state)),
        )
    }

    /// A routed body cell. Only this constructor supplies the input colour,
    /// so headers, the corner, and unrouted cells cannot receive the tint.
    pub(super) fn routed(
        content: impl Into<Element<'a, Message>>,
        skin: &Skin,
        routed_color: Color,
    ) -> Self {
        Self::with_styles(
            content,
            CELL_STATES.map(|state| {
                skin.style().matrix_cell(
                    skin,
                    MatrixCellState {
                        routed_color: Some(routed_color),
                        ..state
                    },
                )
            }),
        )
    }

    /// A header cell (the corner, an input or output header): the skin's
    /// header look ([`AudioStyle::matrix_header`](crate::audio::style::AudioStyle::matrix_header)).
    pub(crate) fn header(content: impl Into<Element<'a, Message>>, skin: &Skin) -> Self {
        Self::with_styles(
            content,
            CELL_STATES.map(|state| skin.style().matrix_header(skin, state).cell),
        )
    }

    fn with_styles(content: impl Into<Element<'a, Message>>, styles: [MatrixCellStyle; 4]) -> Self {
        Self {
            styles,
            content: content.into(),
            width: 0.0,
            height: 0.0,
            top_padding: CELL_PADDING,
            bottom_padding: CELL_PADDING,
            selected: false,
            focused: false,
            last_column: false,
            last_row: false,
            on_activate: None,
            object_name: None,
            accessible_name: None,
            focus: None,
            effect: None,
            #[cfg(test)]
            viewport_culling: true,
            #[cfg(test)]
            draw_count: None,
        }
    }

    /// The cell's focus id, so assistive technology can activate it: an AT
    /// anchor, not a Tab stop (`actions.focus` stays false).
    #[must_use]
    pub fn focus_id(mut self, id: FocusId) -> Self {
        self.focus = Some(id);
        self
    }

    #[must_use]
    pub fn size(mut self, width: f32, height: f32) -> Self {
        self.width = width;
        self.height = height;
        self
    }

    #[must_use]
    pub fn padding(mut self, top: f32, bottom: f32) -> Self {
        self.top_padding = top;
        self.bottom_padding = bottom;
        self
    }

    #[must_use]
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    #[must_use]
    pub fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    #[must_use]
    pub fn last_column(mut self, last: bool) -> Self {
        self.last_column = last;
        self
    }

    #[must_use]
    pub fn last_row(mut self, last: bool) -> Self {
        self.last_row = last;
        self
    }

    #[must_use]
    pub fn on_activate(mut self, message: Message) -> Self {
        self.on_activate = Some(message);
        self
    }

    #[must_use]
    pub fn object_name(mut self, object_name: String) -> Self {
        self.object_name = Some(object_name);
        self
    }

    pub(super) fn effect(mut self, effect: Option<EffectConfig>) -> Self {
        self.effect = effect;
        self
    }

    /// The assistive name supplied by the owning matrix from its visible
    /// source and destination labels and routing state.
    #[must_use]
    pub fn accessible_name(mut self, name: impl Into<String>) -> Self {
        self.accessible_name = Some(name.into());
        self
    }

    /// The look of the cell's current state.
    fn look(&self) -> &MatrixCellStyle {
        let index = usize::from(self.selected) * 2 + usize::from(self.focused);
        // The index is at most 3; the array has four states.
        let [rest, cursor, selected, selected_cursor] = &self.styles;
        match index {
            0 => rest,
            1 => cursor,
            2 => selected,
            _ => selected_cursor,
        }
    }
}

impl<Message: Clone> Widget<Message, iced::Theme, iced::Renderer> for XMatrixCell<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<CellState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(CellState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.width), Length::Fixed(self.height))
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = limits.resolve(
            Length::Fixed(self.width),
            Length::Fixed(self.height),
            Size::new(self.width, self.height),
        );
        let inner = Size::new(
            (size.width - SIDE_PADDING * 2.0).max(0.0),
            (size.height - self.top_padding - self.bottom_padding).max(0.0),
        );
        let Some(child_tree) = tree.children.first_mut() else {
            return layout::Node::new(size);
        };
        let child = self
            .content
            .as_widget_mut()
            .layout(
                child_tree,
                renderer,
                &layout::Limits::new(Size::ZERO, inner),
            )
            .move_to((SIDE_PADDING, self.top_padding));
        layout::Node::with_children(size, vec![child])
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
        let state = tree.state.downcast_mut::<CellState>();
        if let Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            if let Some(config) = self.effect {
                let effect = state
                    .effect
                    .get_or_insert_with(|| EffectState::new(config.kind, config.seed));
                let dt = state.last_frame.map_or(1.0 / 60.0, |last| {
                    now.saturating_duration_since(last).as_secs_f32()
                });
                state.last_frame = Some(*now);
                if effect.step(config, dt, *now, layout.bounds().size()) {
                    if matches!(renderer, iced::Renderer::Secondary(_)) {
                        shell.request_redraw_at(*now + std::time::Duration::from_nanos(16_666_667));
                    } else {
                        shell.request_redraw();
                    }
                }
            } else {
                state.effect = None;
                state.last_frame = None;
            }
        }
        if shell.is_event_captured() {
            if matches!(
                event,
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            ) {
                state.pressed = false;
            }
            return;
        }
        // The background `MouseArea`: behind the content, so it
        // sees only the clicks nothing in the cell took.
        let over = cursor.is_over(layout.bounds());
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) if over => {
                state.pressed = self.on_activate.is_some();
                if state.pressed {
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.pressed => {
                state.pressed = false;
                if over && let Some(message) = &self.on_activate {
                    // clone: each click publishes its own copy of the message.
                    shell.publish(message.clone());
                }
                shell.capture_event();
            }
            _ => {}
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
        let clip = bounds.intersection(viewport);
        // A 16x16 matrix is much larger than its two-dimensional viewport.
        // Scrollable still visits every child, so stop before resolving
        // styles or drawing the cell subtree when this cell is clipped.
        #[cfg(test)]
        let viewport_culling = self.viewport_culling;
        #[cfg(not(test))]
        let viewport_culling = true;
        if viewport_culling && clip.is_none() {
            return;
        }
        #[cfg(test)]
        if let Some(count) = &self.draw_count {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let look = self.look();
        if let Some(background) = &look.background {
            paint(renderer, bounds, background);
        }
        // `color: selected ? stateFill : "transparent"`.
        paint(renderer, bounds, &look.fill);
        if let (Some(config), Some(clip)) = (self.effect, clip) {
            let state = tree.state.downcast_ref::<CellState>();
            if let Some(effect) = state.effect.as_ref() {
                renderer.with_layer(clip, |renderer| {
                    renderer.with_translation(Vector::new(bounds.x, bounds.y), |renderer| {
                        if config.kind == MatrixEffect::Dots {
                            let grid_color = config.paint_color(config.foreground, 0.05);
                            if state.dots_grid_foreground.get() != Some(grid_color) {
                                state.dots_grid.clear();
                                state.dots_grid_foreground.set(Some(grid_color));
                            }
                            let grid = state.dots_grid.draw(renderer, bounds.size(), |frame| {
                                draw_dot_grid(frame, config, bounds.size());
                            });
                            renderer.draw_geometry(grid);
                        }
                        let mut frame = Frame::new(renderer, bounds.size());
                        effect.draw(&mut frame, config, bounds.size());
                        // 12 px top inset + 22 px title spacer + 8 px gap + the
                        // 30 px fader row's centre: the send track centre line.
                        draw_clear_band(
                            &mut frame,
                            config.background,
                            bounds.size(),
                            CELL_PADDING + TITLE_HEIGHT + ROW_SPACING + MUTE_SIZE / 2.0,
                        );
                        renderer.draw_geometry(frame.into_geometry());
                    });
                });
            }
        }
        let draw_controls = |renderer: &mut iced::Renderer| {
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
            // Hairline dividers, the bottom one first: two
            // decorations, so the shared corner pixel blends in this
            // order at fractional scales.
            let dividers = [
                (!self.last_row).then_some(Edges {
                    bottom: Some(look.divider),
                    ..Edges::NONE
                }),
                (!self.last_column).then_some(Edges {
                    right: Some(look.divider),
                    ..Edges::NONE
                }),
            ];
            for edges in dividers.into_iter().flatten() {
                paint(
                    renderer,
                    bounds,
                    &Decoration::empty(Target::Whole).edges(edges),
                );
            }
            // The cursor moves without selecting; selection is drawn inside.
            if let Some(cursor) = &look.cursor {
                paint(renderer, bounds, cursor);
            }
            if let Some(selection) = &look.selection {
                paint(renderer, bounds, selection);
            }
        };
        match (self.effect, clip) {
            // A separate layer puts controls above the effect geometry.
            (Some(_), Some(clip)) => renderer.with_layer(clip, draw_controls),
            (None, _) => draw_controls(renderer),
            (Some(_), None) => {}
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
        let look = self.look();
        let mut semantics = Semantics::new("XMatrixCell", Role::ListItem);
        semantics.object_name.clone_from(&self.object_name);
        semantics.name.clone_from(&self.accessible_name);
        let semantic_fill = look
            .background
            .as_ref()
            .map_or_else(|| decoration_fill(&look.fill), decoration_fill);
        semantics.state.color = Some(SemanticColor::from_iced(semantic_fill));
        semantics.state.radius = Some(f64::from(look.fill.radius.top_left));
        semantics.accessible.selected = Some(self.selected);
        semantics.accessible.current = Some(self.focused);
        semantics.actions.press = self.on_activate.is_some();
        semantics.focus.clone_from(&self.focus);
        // An AT anchor, not a Tab stop.
        semantics.actions.focus = false;
        operation.custom(None, bounds, &mut semantics);
        let selected = self.selected;
        // clone: the traversal closure owns the selection's decoration.
        let selection = look.selection.clone();
        let content = &mut self.content;
        operation.traverse(&mut |operation| {
            if let (Some(child_tree), Some(child_layout)) =
                (tree.children.first_mut(), layout.children().next())
            {
                content
                    .as_widget_mut()
                    .operate(child_tree, child_layout, renderer, operation);
            }
            if selected && let Some(selection) = &selection {
                let mut node = decorated_semantics(Some("cellSelection"), selection);
                operation.custom(None, bounds, &mut node);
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
}

impl<'a, Message: Clone + 'a> From<XMatrixCell<'a, Message>> for Element<'a, Message> {
    fn from(cell: XMatrixCell<'a, Message>) -> Self {
        Element::new(cell)
    }
}

#[cfg(test)]
mod impl_tests;
