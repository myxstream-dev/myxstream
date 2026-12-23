//! The icon library's tile grid and its model.
//!
//! [`IconPickerState`] is the picker's application-owned state: the search
//! query, the highlighted index, whether the user has moved it, and every
//! rule of the picker (filter, arrows ±1/±6, Return keeping letter
//! mode, Use icon / Use letter, footer text, scroll-into-view).
//! [`IconPickerGrid`] draws the scroll content: the "Channel icons (12)" /
//! "Device icons (14)" pack row and the 6-column grid of 84 px tiles, each
//! the channel's square in its own colour with the glyph and its label.
//! The dialogue chrome (title, search field, footer buttons, scroll view) is
//! assembled by the screen that hosts the picker.

use std::time::Duration;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse};
use iced::keyboard::{self, key};
use iced::time::Instant;
use iced::widget::{Column, Row, column, container, row, space};
use iced::{Element, Event, Length, Padding, Point, Rectangle, Size};
use myxstream_core::skin::IconSet;

use super::channel_icon::{
    ChannelIconSpec, IconEntry, LETTER_ICON, XChannelIcon, grid_index, icons_for, is_device,
    is_letter, label_for,
};
use super::style::{IconTileState, IconTileStyle};
use super::support::{Label, LabelAlign, count_f32, decorated_semantics, paint};
use crate::focus::FocusId;
use crate::icons::IconProvider;
use crate::semantics::Role;
use crate::text::{OmText, TextRole};
use crate::theme::Skin;

/// `columns: 6`.
pub const COLUMNS: usize = 6;
/// `cellHeight: 84`.
pub const CELL_HEIGHT: f32 = 84.0;
/// `spacing: 8`, grid at `x: 16, y: 52` under a 40 px pack row.
const SPACING: f32 = 8.0;
const PACK_HEIGHT: f32 = 40.0;
const GRID_TOP: f32 = 52.0;
const SIDE: f32 = 16.0;
/// The tile's glyph is always medium (`size: 32`).
const TILE_ICON: f32 = 32.0;
/// The space under the grid: `contentHeight` adds 24, 12 above
/// the grid (`GRID_TOP − PACK_HEIGHT`) and 12 below it.
const GRID_BOTTOM: f32 = 12.0;

/// Timestamp source used to classify consecutive tile clicks. Production
/// uses [`Instant::now`]; tests can inject a deterministic clock.
pub type DoubleClickClock = fn() -> Instant;

/// The focus id of the tile of `icon_id` under `scope`
/// (`<scope>/<icon id>`, [`IconPickerGrid::focus_scope`]).
#[must_use]
pub fn tile_focus_id(scope: &str, icon_id: &str) -> FocusId {
    FocusId(format!("{scope}/{icon_id}"))
}

/// A key the picker handles.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PickerKey {
    Left,
    Right,
    Up,
    Down,
    Return,
}

/// What the dialogue should do next.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PickerOutcome {
    None,
    /// The highlight moved; scroll it into view.
    Moved,
    /// `picked(mode, id, iconId)` then close.
    Use(&'static str),
    /// Return in letter mode before any move: close, keep the letter.
    KeepLetter,
}

/// The picker's state, owned by the application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IconPickerState {
    set: IconSet,
    current_icon: String,
    query: String,
    /// The index stored by `move_to` is kept as is, including −1 after ↓ on an
    /// empty filter; the selection then reads as none.
    selected_index: i64,
    highlight_moved: bool,
}

impl IconPickerState {
    /// Opening: the host clears the search first; the
    /// highlight starts on the icon the channel shows (letter mode: the
    /// first).
    #[must_use]
    pub fn open(set: IconSet, current_icon: &str) -> Self {
        let set = if is_device(set) {
            IconSet::Device
        } else {
            IconSet::Channel
        };
        let all: Vec<&IconEntry> = icons_for(set).iter().collect();
        Self {
            set,
            current_icon: current_icon.to_owned(),
            query: String::new(),
            selected_index: i64::try_from(grid_index(set, current_icon, &all)).unwrap_or(0),
            highlight_moved: false,
        }
    }

    #[must_use]
    pub const fn set(&self) -> IconSet {
        self.set
    }

    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The filtered icons: label or id contains the trimmed, lower-cased
    /// query.
    #[must_use]
    pub fn filtered(&self) -> Vec<&'static IconEntry> {
        let needle = self.query.trim().to_lowercase();
        icons_for(self.set)
            .iter()
            .filter(|icon| {
                needle.is_empty()
                    || icon.label.to_lowercase().contains(&needle)
                    || icon.id.to_lowercase().contains(&needle)
            })
            .collect()
    }

    /// The highlighted index into [`Self::filtered`], when it names one.
    #[must_use]
    pub fn selected_index(&self) -> Option<usize> {
        let filtered = self.filtered();
        let last = i64::try_from(filtered.len()).ok()?.checked_sub(1)?;
        usize::try_from(self.selected_index.min(last)).ok()
    }

    /// The highlighted icon.
    #[must_use]
    pub fn selected(&self) -> Option<&'static IconEntry> {
        let index = self.selected_index()?;
        self.filtered().get(index).copied()
    }

    #[must_use]
    pub const fn highlight_moved(&self) -> bool {
        self.highlight_moved
    }

    /// Moves the highlight to `index`.
    pub fn move_to(&mut self, index: i64) {
        self.selected_index = index;
        self.highlight_moved = true;
    }

    /// Typing in "Search icons…" moves the highlight to the first match.
    pub fn set_query(&mut self, query: &str) {
        query.clone_into(&mut self.query);
        self.move_to(0);
    }

    /// Arrows move the highlight ±1 / ±6, clamped to the filtered list;
    /// Return applies or keeps the letter.
    pub fn key(&mut self, key: PickerKey) -> PickerOutcome {
        let last = i64::try_from(self.filtered().len()).unwrap_or(0) - 1;
        let columns = i64::try_from(COLUMNS).unwrap_or(6);
        let index = self.selected_index;
        match key {
            PickerKey::Return => return self.return_pressed(),
            PickerKey::Down => self.move_to(last.min(index + columns)),
            PickerKey::Up => self.move_to(0.max(index - columns)),
            PickerKey::Right => self.move_to(last.min(index + 1)),
            PickerKey::Left => self.move_to(0.max(index - 1)),
        }
        PickerOutcome::Moved
    }

    /// Return pressed in the search field.
    #[must_use]
    pub fn return_pressed(&self) -> PickerOutcome {
        if is_letter(&self.current_icon) && !self.highlight_moved {
            return PickerOutcome::KeepLetter;
        }
        self.use_selected()
    }

    /// Uses the highlighted icon: nothing without one.
    #[must_use]
    pub fn use_selected(&self) -> PickerOutcome {
        self.selected()
            .map_or(PickerOutcome::None, |icon| PickerOutcome::Use(icon.id))
    }

    /// A tile's double-click or Enter/Return/Space:
    /// highlight it, then use it.
    pub fn apply(&mut self, index: usize) -> PickerOutcome {
        self.move_to(i64::try_from(index).unwrap_or(i64::MAX));
        self.use_selected()
    }

    /// "Use letter".
    #[must_use]
    pub const fn use_letter(&self) -> PickerOutcome {
        PickerOutcome::Use(LETTER_ICON)
    }

    /// The pack row's title.
    #[must_use]
    pub fn pack_title(&self) -> String {
        format!(
            "{} ({})",
            if is_device(self.set) {
                "Device icons"
            } else {
                "Channel icons"
            },
            icons_for(self.set).len()
        )
    }

    /// The footer text.
    #[must_use]
    pub fn footer(&self) -> String {
        format!(
            "Current · {}   {}",
            label_for(self.set, &self.current_icon),
            self.selected().map_or_else(
                || "No matching icons".to_owned(),
                |icon| format!("Selected · {}", icon.label)
            )
        )
    }

    /// The footer preview's icon: the highlighted one, else the current
    /// value.
    #[must_use]
    pub fn preview_icon(&self) -> &str {
        self.selected()
            .map_or(self.current_icon.as_str(), |icon| icon.id)
    }

    /// The filtered index of the tile `id` names under `scope`: what the
    /// screen applies on an assistive-technology activation, as Enter on
    /// the focused tile applies it ([`IconGridEvent::Apply`]).
    #[must_use]
    pub fn tile_for_focus(&self, scope: &str, id: &FocusId) -> Option<usize> {
        let icon_id = id.0.strip_prefix(scope)?.strip_prefix('/')?;
        self.filtered().iter().position(|icon| icon.id == icon_id)
    }

    /// "Use icon" is enabled only with a highlighted icon.
    #[must_use]
    pub fn can_use_icon(&self) -> bool {
        self.selected().is_some()
    }

    /// The content height: pack row height + grid height + 24.
    #[must_use]
    pub fn content_height(&self) -> f32 {
        let count = self.filtered().len();
        let rows = count.div_ceil(COLUMNS);
        let grid = if rows == 0 {
            0.0
        } else {
            count_f32(rows) * CELL_HEIGHT + count_f32(rows - 1) * SPACING
        };
        PACK_HEIGHT + grid + 24.0
    }

    /// The scroll offset that shows the
    /// highlighted tile, given the current offset and viewport height.
    #[must_use]
    pub fn ensure_visible(&self, scroll_y: f32, viewport_height: f32) -> f32 {
        let Some(index) = self.selected_index() else {
            return scroll_y;
        };
        let row = count_f32(index / COLUMNS);
        let top = GRID_TOP + row * (CELL_HEIGHT + SPACING);
        let bottom = top + CELL_HEIGHT;
        let mut target = scroll_y;
        if top < target {
            target = top;
        } else if bottom > target + viewport_height {
            target = bottom - viewport_height;
        }
        target.min(self.content_height() - viewport_height).max(0.0)
    }
}

/// A tile gesture or a key the grid forwards to [`IconPickerState::key`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IconGridEvent {
    /// A click: `moveTo(index)`.
    Highlight(usize),
    /// A double-click, or Return/Enter/Space on the focused tile
    /// [`IconPickerState::apply`].
    Apply(usize),
    /// An arrow with a tile focused bubbles to the dialog.
    Key(PickerKey),
}

/// The grid and pack row.
pub struct IconPickerGrid<'a> {
    skin: &'a Skin,
    icons: &'a dyn IconProvider,
    state: &'a IconPickerState,
    target_role: &'a str,
    focused_tile: Option<usize>,
    focus_scope: Option<&'a str>,
    double_click_clock: DoubleClickClock,
}

impl std::fmt::Debug for IconPickerGrid<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IconPickerGrid")
            .field("state", self.state)
            .field("target_role", &self.target_role)
            .field("focused_tile", &self.focused_tile)
            .finish_non_exhaustive()
    }
}

impl<'a> IconPickerGrid<'a> {
    /// `target_role` is the channel's colour role: every tile previews the
    /// channel's own square.
    #[must_use]
    pub fn new(
        state: &'a IconPickerState,
        target_role: &'a str,
        skin: &'a Skin,
        icons: &'a dyn IconProvider,
    ) -> Self {
        Self {
            skin,
            icons,
            state,
            target_role,
            focused_tile: None,
            focus_scope: None,
            double_click_clock: Instant::now,
        }
    }

    /// Gives each tile the focus id [`tile_focus_id`]`(scope, icon id)`,
    /// so assistive technology can apply it. The tiles are Tab stops
    /// (`activeFocusOnTab`), so the anchored tiles also set `actions.focus`.
    #[must_use]
    pub fn focus_scope(mut self, scope: &'a str) -> Self {
        self.focus_scope = Some(scope);
        self
    }

    /// A tile has keyboard focus (Tab into the grid; app state).
    #[must_use]
    pub fn focused_tile(mut self, tile: Option<usize>) -> Self {
        self.focused_tile = tile;
        self
    }

    /// Replaces the wall clock used by the 300 ms double-click rule.
    #[must_use]
    pub fn double_click_clock(mut self, clock: DoubleClickClock) -> Self {
        self.double_click_clock = clock;
        self
    }

    #[must_use]
    pub fn into_element(self) -> Element<'a, IconGridEvent> {
        let skin = self.skin;
        let roles = skin.roles();
        let divider = skin.style().divider(skin);
        let side = Padding::ZERO.left(SIDE).right(SIDE);
        let pack = column![
            row![
                OmText::new(self.state.pack_title(), skin)
                    .bold()
                    .color(roles.text_heading),
                space().width(Length::Fill),
                OmText::new("bundled", skin).color(roles.text_secondary),
            ]
            .padding(side)
            .height(PACK_HEIGHT - divider.thickness)
            .align_y(iced::alignment::Vertical::Center),
            // The pack row's bottom rule, the skin's divider.
            container(space().width(Length::Fill).height(divider.thickness)).style(move |_| {
                container::Style {
                    background: Some(divider.color.into()),
                    ..container::Style::default()
                }
            }),
        ];
        let filtered = self.state.filtered();
        let selected = self.state.selected_index();
        let mut grid = Column::new().spacing(SPACING).width(Length::Fill);
        for (row_index, chunk) in filtered.chunks(COLUMNS).enumerate() {
            let mut tiles = Row::new().spacing(SPACING).width(Length::Fill);
            for (offset, icon) in chunk.iter().enumerate() {
                let index = row_index * COLUMNS + offset;
                tiles = tiles.push(IconTile::new(
                    icon,
                    index,
                    selected == Some(index),
                    self.focused_tile == Some(index),
                    self.state.set(),
                    self.target_role,
                    skin,
                    self.icons,
                    self.focus_scope.map(|scope| tile_focus_id(scope, icon.id)),
                    self.double_click_clock,
                ));
            }
            // A short last row keeps the grid's cell width (`Grid`).
            for _ in chunk.len()..COLUMNS {
                tiles = tiles.push(space().width(Length::Fill));
            }
            grid = grid.push(tiles);
        }
        column![
            pack,
            space().height(GRID_TOP - PACK_HEIGHT),
            container(grid).padding(side),
            space().height(GRID_BOTTOM),
        ]
        .width(Length::Fill)
        .into()
    }
}

#[derive(Debug, Default)]
struct TileState {
    pressed: bool,
    last_click: Option<ClickRecord>,
}

#[derive(Clone, Copy, Debug)]
struct ClickRecord {
    position: Point,
    button: mouse::Button,
    at: Instant,
    count: u8,
}

/// One 84 px tile.
struct IconTile<'a> {
    style: IconTileStyle,
    focus: Option<FocusId>,
    icon_id: &'static str,
    label: &'static str,
    index: usize,
    selected: bool,
    focused: bool,
    glyph: Element<'a, IconGridEvent>,
    caption: Element<'a, IconGridEvent>,
    #[cfg(test)]
    viewport_culling: bool,
    #[cfg(test)]
    draw_count: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
    double_click_clock: DoubleClickClock,
}

impl<'a> IconTile<'a> {
    #[expect(
        clippy::too_many_arguments,
        reason = "one tile's model, position and skin, all needed per frame"
    )]
    fn new(
        icon: &'static IconEntry,
        index: usize,
        selected: bool,
        focused: bool,
        set: IconSet,
        role: &'a str,
        skin: &Skin,
        icons: &dyn IconProvider,
        focus: Option<FocusId>,
        double_click_clock: DoubleClickClock,
    ) -> Self {
        let tokens = skin.tokens();
        let roles = skin.roles();
        let style = skin
            .style()
            .audio_icon_tile(skin, IconTileState { selected, focused });
        let glyph = XChannelIcon::sized(
            ChannelIconSpec {
                set,
                icon: icon.id,
                role,
                letter: "",
            },
            TILE_ICON,
            skin,
            icons,
        )
        .interactive(false)
        .object_name("audioIconChoiceIcon")
        .into_element()
        .map(move |_| IconGridEvent::Highlight(index));
        let caption = Label::new(
            icon.label,
            TextRole::BodySmall.pixels(tokens),
            roles.text_secondary,
            &tokens.typography,
        )
        .leading(1.1)
        .align(LabelAlign::Center)
        .wrap(Some(2))
        .width(Length::Fill)
        .object_name("audioIconChoiceLabel")
        .into_element();
        Self {
            style,
            focus,
            icon_id: icon.id,
            label: icon.label,
            index,
            selected,
            focused,
            glyph,
            caption,
            #[cfg(test)]
            viewport_culling: true,
            #[cfg(test)]
            draw_count: None,
            double_click_clock,
        }
    }
}

impl Widget<IconGridEvent, iced::Theme, iced::Renderer> for IconTile<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<TileState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(TileState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.glyph), Tree::new(&self.caption)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&[&self.glyph, &self.caption]);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(CELL_HEIGHT))
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = limits.resolve(Length::Fill, Length::Fixed(CELL_HEIGHT), Size::ZERO);
        let [glyph_tree, caption_tree] = tree.children.as_mut_slice() else {
            return layout::Node::new(size);
        };
        // Centre the icon in the space above its 34 px caption and apply the inset.
        let glyph_y = (((CELL_HEIGHT - 34.0 - TILE_ICON) / 2.0).round() + 4.0).max(6.0);
        let glyph = self
            .glyph
            .as_widget_mut()
            .layout(glyph_tree, renderer, &layout::Limits::new(Size::ZERO, size))
            .move_to(Point::new((size.width - TILE_ICON) / 2.0, glyph_y));
        let caption = self.caption.as_widget_mut().layout(
            caption_tree,
            renderer,
            &layout::Limits::new(
                Size::ZERO,
                Size::new((size.width - 8.0).max(0.0), CELL_HEIGHT),
            ),
        );
        // `x: 4; anchors.bottom: parent.bottom; anchors.bottomMargin: 6`.
        let caption_height = caption.size().height;
        let caption = caption.move_to(Point::new(4.0, CELL_HEIGHT - 6.0 - caption_height));
        layout::Node::with_children(size, vec![glyph, caption])
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, IconGridEvent>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<TileState>();
        let bounds = layout.bounds();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let Some(position) = cursor.position_over(bounds) else {
                    return;
                };
                let now = (self.double_click_clock)();
                let count = state.last_click.map_or(1, |previous| {
                    if previous.button == mouse::Button::Left
                        && previous.position.distance(position) < 6.0
                        && now.saturating_duration_since(previous.at) <= Duration::from_millis(300)
                    {
                        match previous.count {
                            2 => 3,
                            _ => 2,
                        }
                    } else {
                        1
                    }
                });
                state.last_click = Some(ClickRecord {
                    position,
                    button: mouse::Button::Left,
                    at: now,
                    count,
                });
                if count == 2 {
                    // `onDoubleClicked` fires on the second press.
                    state.pressed = false;
                    shell.publish(IconGridEvent::Apply(self.index));
                } else {
                    state.pressed = true;
                }
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.pressed => {
                state.pressed = false;
                if cursor.is_over(bounds) {
                    shell.publish(IconGridEvent::Highlight(self.index));
                }
                shell.capture_event();
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(named),
                ..
            }) if self.focused => {
                let forwarded = match named {
                    key::Named::Enter | key::Named::Space => Some(IconGridEvent::Apply(self.index)),
                    key::Named::ArrowLeft => Some(IconGridEvent::Key(PickerKey::Left)),
                    key::Named::ArrowRight => Some(IconGridEvent::Key(PickerKey::Right)),
                    key::Named::ArrowUp => Some(IconGridEvent::Key(PickerKey::Up)),
                    key::Named::ArrowDown => Some(IconGridEvent::Key(PickerKey::Down)),
                    _ => None,
                };
                if let Some(event) = forwarded {
                    shell.publish(event);
                    shell.capture_event();
                }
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
        // The picker may contain hundreds of tiles. Iced's scrollable clips
        // pixels but still calls each child's draw method; avoid all tile,
        // SVG and caption work outside that clip.
        #[cfg(test)]
        let viewport_culling = self.viewport_culling;
        #[cfg(not(test))]
        let viewport_culling = true;
        if viewport_culling && !bounds.intersects(viewport) {
            return;
        }
        #[cfg(test)]
        if let Some(count) = &self.draw_count {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        // A 2 px accent border when selected, else a 1 px divider border.
        paint(renderer, bounds, &self.style.frame);
        for ((child, child_tree), child_layout) in [&self.glyph, &self.caption]
            .into_iter()
            .zip(&tree.children)
            .zip(layout.children())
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
        let mut semantics = decorated_semantics(
            Some(&format!("audioIconChoice_{}", self.icon_id)),
            &self.style.frame,
        );
        semantics.focus.clone_from(&self.focus);
        // Tiles are Tab stops (`activeFocusOnTab`).
        semantics.actions.focus = self.focus.is_some();
        semantics.role = Role::Button;
        semantics.name = Some(self.label.to_owned());
        semantics.accessible.selected = Some(self.selected);
        semantics.state.active_focus = self.focused;
        semantics.actions.press = true;
        operation.custom(None, layout.bounds(), &mut semantics);
        let (glyph, caption) = (&mut self.glyph, &mut self.caption);
        operation.traverse(&mut |operation| {
            for ((child, child_tree), child_layout) in [&mut *glyph, &mut *caption]
                .into_iter()
                .zip(tree.children.iter_mut())
                .zip(layout.children())
            {
                child
                    .as_widget_mut()
                    .operate(child_tree, child_layout, renderer, operation);
            }
        });
    }
}

impl<'a> From<IconTile<'a>> for Element<'a, IconGridEvent> {
    fn from(tile: IconTile<'a>) -> Self {
        Element::new(tile)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;
