//! `XHeader`.
//!
//! One 48 px row: the wordmark, the numbered strip tabs `1 Audio · 2
//! Control`, the connection dot and context string right-aligned in the
//! space left, then the outline actions `? Keys` and `Settings`, and a
//! hairline under it. When the row cannot hold them all
//! (`width < 16 + wordmark + 16 + tabs + 16 + dot + 8 + actions + 16`)
//! the actions move to a second row and the header is 88 px
//! (probably unreachable, because the header hides below 560 px: the rule
//! is implemented, not special-cased).
//!
//! [`HeaderBar`] is the anchoring: it measures the tabs and actions at
//! their natural sizes to apply the wrap rule.
//! It draws nothing of its own.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree};
use iced::advanced::{Clipboard, Shell as IcedShell, Widget, mouse, overlay};
use iced::widget::{Space, row};
use iced::{Alignment, Element, Event, Length, Point, Rectangle, Size, Theme, Vector};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::om::{
    ButtonVariant, OmButton, OmDivider, OmSurface, OmTabs, TabItem, TabsVariant, chip_fixed_size,
};
use myxstream_widgets::semantics::{Role, SemanticWidget, Semantics};
use myxstream_widgets::style::ChipKind;
use myxstream_widgets::text::{Elide, OmText};

use super::{Message, chip, ids, wordmark};
use crate::app::{ViewCtx, Workspace};
use crate::vm;

/// The header's height: 48 px, or 88 px when wrapped.
pub const HEIGHT: f32 = 48.0;
/// The wrapped header.
pub const WRAPPED_HEIGHT: f32 = 88.0;
/// The wrapped actions' row (`y: wrappedActions ? 52 : …`).
pub const WRAPPED_ACTIONS_Y: f32 = 52.0;
/// The header's side margins and gaps (`x: 16`, `leftMargin: 16`).
pub const MARGIN: f32 = 16.0;
/// The wordmark box (130 × 26) keeps the drawn wordmark 25 px high.
pub const WORDMARK_WIDTH: f32 = 130.0;
pub const WORDMARK_HEIGHT: f32 = 26.0;
/// The connection dot's gap to the context string
/// (`anchors.rightMargin: 8`). Its size belongs to the skin.
pub const DOT_GAP: f32 = 8.0;
/// The gap between the two actions (`spacing: 8`).
pub const ACTION_GAP: f32 = 8.0;

/// The wrap rule (`wrappedActions`).
#[must_use]
pub fn wraps(width: f32, tabs_width: f32, actions_width: f32, dot_size: f32) -> bool {
    width
        < MARGIN
            + WORDMARK_WIDTH
            + MARGIN
            + tabs_width
            + MARGIN
            + dot_size
            + DOT_GAP
            + actions_width
            + MARGIN
}

/// The header's context string and its accessible description,
/// and whether the shown desk's daemon is connected (the dot).
#[must_use]
pub fn context(ctx: &ViewCtx<'_>) -> (String, String, bool) {
    match ctx.workspace {
        Workspace::Audio => {
            let text = vm::header_context(ctx.audio.model(), ctx.audio_connected);
            // clone: the description is the same string (`context`).
            (text.clone(), text, ctx.audio_connected)
        }
        Workspace::Control => {
            let model = ctx.deck.model();
            (
                vm::deck_header_context(model),
                vm::deck_header_description(model),
                model.is_connected(),
            )
        }
    }
}

/// The header.
pub fn view<'a>(ctx: &ViewCtx<'a>, focused_segment: Workspace) -> Element<'a, Message> {
    let skin = ctx.skin;
    let roles = skin.roles();
    let (context, description, connected) = context(ctx);

    let wordmark = wordmark(ctx, "headerWordmark", WORDMARK_WIDTH, WORDMARK_HEIGHT);

    let tabs_id = FocusId(ids::HEADER_TABS.to_owned());
    let tabs = OmTabs::new(
        [
            TabItem::new(Workspace::Audio.as_str(), "Audio"),
            TabItem::new(Workspace::Control.as_str(), "Control"),
        ],
        ctx.workspace.as_str(),
        skin,
    )
    .variant(TabsVariant::Strip)
    .numbered(true)
    .object_name(ids::HEADER_TABS)
    .alt_arrows(ctx.workspace != Workspace::Control)
    .focus(tabs_id.clone(), ctx.focus.is_focused(&tabs_id)) // clone: the widget and the ring query each take the id.
    .focus_value(focused_segment.as_str())
    .ring_visible(ctx.focus.shows_ring(&tabs_id))
    .on_activate(Message::SelectDesk);
    let dot_color = if connected { roles.green } else { roles.red };
    let dot_size =
        chip_fixed_size(skin, ChipKind::StatusDot(dot_color)).map_or(0.0, |size| size.width);
    let mut dot = Semantics::new("Rectangle", Role::Generic);
    dot.object_name = Some("headerConnectionDot".to_owned());
    dot.state.color = Some(myxstream_widgets::semantics::SemanticColor::from_iced(
        dot_color,
    ));
    let dot = SemanticWidget::new(
        dot,
        chip(Space::new(), ChipKind::StatusDot(dot_color), skin),
    );
    let context_text = OmText::new(context, skin)
        .elide(Elide::Middle)
        .color(roles.text_secondary)
        .role(myxstream_widgets::text::TextRole::Subtitle)
        .accessible_name(description.clone()) // clone: the containing AT node keeps the name too.
        .object_name("headerContext");
    let mut connection = Semantics::new("Item", Role::Generic);
    connection.object_name = Some("headerConnection".to_owned());
    // The accessible name is the context's accessible description.
    connection.name = Some(description);
    let connection = SemanticWidget::new(
        connection,
        row![
            Space::new().width(Length::Fill),
            dot,
            Space::new().width(Length::Fixed(DOT_GAP)),
            context_text
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .height(Length::Fixed(HEIGHT)),
    );

    let keys_id = FocusId(ids::HEADER_KEYS.to_owned());
    let settings_id = FocusId(ids::HEADER_SETTINGS.to_owned());
    let actions = row![
        OmButton::new("? Keys", skin)
            .variant(ButtonVariant::Outline)
            .object_name(ids::HEADER_KEYS)
            .focus(keys_id.clone(), ctx.focus.is_focused(&keys_id)) // clone: as above.
            .ring_visible(ctx.focus.shows_ring(&keys_id))
            .on_press(Message::KeysPressed),
        OmButton::new("Settings", skin)
            .variant(ButtonVariant::Outline)
            .object_name(ids::HEADER_SETTINGS)
            .focus(settings_id.clone(), ctx.focus.is_focused(&settings_id)) // clone: as above.
            .ring_visible(ctx.focus.shows_ring(&settings_id))
            .on_press(Message::SettingsPressed),
    ]
    .spacing(ACTION_GAP)
    .align_y(Alignment::Center);

    let bar = HeaderBar {
        children: [
            wordmark.into(),
            tabs.into(),
            connection.into(),
            actions.into(),
            OmDivider::new(skin).into(),
        ],
        dot_size,
    };
    let mut semantics = Semantics::new("XHeader", Role::Group);
    semantics.object_name = Some("appHeader".to_owned());
    semantics.state.clip = true;
    OmSurface::new(SemanticWidget::new(semantics, bar), skin).into()
}

/// The header's anchoring (see the module docs). Children, in order: the
/// wordmark, the tabs, the connection region, the actions and the bottom
/// hairline.
struct HeaderBar<'a, Message> {
    children: [Element<'a, Message>; 5],
    dot_size: f32,
}

/// Lays `element` out within `limits` and moves it to `at`.
fn place<Message>(
    element: &mut Element<'_, Message>,
    tree: &mut Tree,
    renderer: &iced::Renderer,
    limits: &layout::Limits,
    at: Point,
) -> layout::Node {
    element
        .as_widget_mut()
        .layout(tree, renderer, limits)
        .move_to(at)
}

/// Centres a child in the 48 px row and rounds its offset to a whole pixel.
fn centred(height: f32) -> f32 {
    ((HEIGHT - height) / 2.0).round()
}

impl<Message> Widget<Message, Theme, iced::Renderer> for HeaderBar<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&self.children);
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
        let width = limits.max().width;
        let loose = layout::Limits::new(Size::ZERO, Size::new(width, HEIGHT));
        let [wordmark, tabs, connection, actions, divider] = &mut self.children;
        let mut trees = tree.children.iter_mut();
        let (
            Some(wordmark_tree),
            Some(tabs_tree),
            Some(connection_tree),
            Some(actions_tree),
            Some(divider_tree),
        ) = (
            trees.next(),
            trees.next(),
            trees.next(),
            trees.next(),
            trees.next(),
        )
        else {
            return layout::Node::new(Size::new(width, HEIGHT));
        };
        // Natural sizes first (`implicitWidth`).
        let tabs_node = tabs.as_widget_mut().layout(tabs_tree, renderer, &loose);
        let actions_node = actions
            .as_widget_mut()
            .layout(actions_tree, renderer, &loose);
        let (tabs_size, actions_size) = (tabs_node.size(), actions_node.size());
        let wrapped = wraps(width, tabs_size.width, actions_size.width, self.dot_size);
        let height = if wrapped { WRAPPED_HEIGHT } else { HEIGHT };

        let wordmark_box = Size::new(WORDMARK_WIDTH, WORDMARK_HEIGHT);
        let wordmark_node = place(
            wordmark,
            wordmark_tree,
            renderer,
            &layout::Limits::new(wordmark_box, wordmark_box),
            Point::new(MARGIN, centred(WORDMARK_HEIGHT)),
        );
        let tabs_x = MARGIN + WORDMARK_WIDTH + MARGIN;
        let tabs_node = tabs_node.move_to(Point::new(tabs_x, centred(tabs_size.height)));
        // `headerConnection`: from the tabs' right edge + 16 to the actions
        // (the right margin is 16 when wrapped, else the actions' width + 32).
        let left = tabs_x + tabs_size.width + MARGIN;
        let right = if wrapped {
            MARGIN
        } else {
            actions_size.width + 2.0 * MARGIN
        };
        let region = Size::new((width - left - right).max(0.0), HEIGHT);
        let connection_node = place(
            connection,
            connection_tree,
            renderer,
            &layout::Limits::new(region, region),
            Point::new(left, 0.0),
        );
        let actions_y = if wrapped {
            WRAPPED_ACTIONS_Y
        } else {
            centred(actions_size.height)
        };
        let actions_node = actions_node.move_to(Point::new(
            (width - MARGIN - actions_size.width).max(0.0),
            actions_y,
        ));
        let line = layout::Limits::new(Size::ZERO, Size::new(width, height));
        let divider_node = divider
            .as_widget_mut()
            .layout(divider_tree, renderer, &line);
        let divider_y = height - divider_node.size().height;
        let divider_node = divider_node.move_to(Point::new(0.0, divider_y));
        layout::Node::with_children(
            Size::new(width, height),
            vec![
                wordmark_node,
                tabs_node,
                connection_node,
                actions_node,
                divider_node,
            ],
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        for ((child, state), child_layout) in self
            .children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
        {
            child.as_widget().draw(
                state,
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
        operation.container(None, layout.bounds());
        operation.traverse(&mut |operation| {
            for ((child, state), child_layout) in self
                .children
                .iter_mut()
                .zip(&mut tree.children)
                .zip(layout.children())
            {
                child
                    .as_widget_mut()
                    .operate(state, child_layout, renderer, operation);
            }
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut IcedShell<'_, Message>,
        viewport: &Rectangle,
    ) {
        for ((child, state), child_layout) in self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
        {
            child.as_widget_mut().update(
                state,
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

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .map(|((child, state), child_layout)| {
                child
                    .as_widget()
                    .mouse_interaction(state, child_layout, cursor, viewport, renderer)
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
    ) -> Option<overlay::Element<'b, Message, Theme, iced::Renderer>> {
        overlay::from_children(
            &mut self.children,
            tree,
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message: 'a> From<HeaderBar<'a, Message>> for Element<'a, Message> {
    fn from(bar: HeaderBar<'a, Message>) -> Self {
        Self::new(bar)
    }
}
