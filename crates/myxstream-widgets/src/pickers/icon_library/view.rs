//! Library dialogue, pack rows and tile grid.

use std::collections::BTreeSet;
use std::sync::Arc;

use iced::advanced::image::{self as advanced_image, Renderer as _};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse};
use iced::keyboard::key::Named;
use iced::widget::{Space, column, container, row, stack};
use iced::{Element, Event, Length, Padding, Point, Rectangle, Size};

use super::super::style::{PackRowState, TileState, rule};
use crate::focus::FocusId;
use crate::om::control::{
    Click, Control, Decoration, KeyOutcome, KeyPress, Paint, Target, paint_decoration,
};
use crate::om::{
    ButtonVariant, OmButton, OmDialog, OmScrollView, OmTabs, OmTextInput, TabItem, TabsVariant,
};
use crate::semantics::{Role, Semantics};
use crate::style::{Edges, Stroke};
use crate::text::{Align, Elide, OmText, TextRole, Wrap};
use crate::theme::Skin;

use super::{
    BUTTON_GAP, CARET, CONFIRM_HEIGHT, CONFIRM_SIDE, CONFIRM_SPACING, CONFIRM_TOP, CONFIRM_WIDTH,
    EMPTY_SIDE, FAILURE_ROW, FOOTER, GAP, GLYPH, GRID_SIDE, GRID_TOP, HEADER, HEADER_GAP,
    HEADER_ROW_GAP, HEADER_TOP, HEIGHT, INSET, IconLibraryEvent, IconLibraryState, IconPack,
    PACK_ROW, PackSource, Preview, PreviewSlot, ROW_GAP, RULE, SCROLLER_ID, SEARCH_GAP, SIDE,
    WIDTH, count, focus, square_preview_inset,
};

/// The library dialogue for one [`IconLibraryState`].
#[derive(Debug)]
pub struct XKeyIconLibrary<'a> {
    state: &'a IconLibraryState,
    skin: &'a Skin,
    focused: Option<&'a FocusId>,
    ring_visible: bool,
}

impl<'a> XKeyIconLibrary<'a> {
    #[must_use]
    pub fn new(state: &'a IconLibraryState, skin: &'a Skin) -> Self {
        Self {
            state,
            skin,
            focused: None,
            ring_visible: false,
        }
    }

    #[must_use]
    pub fn focused(mut self, focused: Option<&'a FocusId>, ring_visible: bool) -> Self {
        self.focused = focused;
        self.ring_visible = ring_visible;
        self
    }

    fn is_focused(&self, id: &FocusId) -> bool {
        self.focused == Some(id)
    }

    /// The library dialog.
    #[must_use]
    pub fn into_dialog(self) -> OmDialog<'a, IconLibraryEvent> {
        OmDialog::new(self.body(), self.skin)
            .title("Icon library")
            .component_type("XKeyIconLibrary")
            .header(self.header())
            .footer(self.footer())
            .width(WIDTH)
            .height(HEIGHT)
            .accent(true)
            .dismiss_on_escape(true)
            .object_name("keyIconLibrary")
            .on_dismiss(IconLibraryEvent::Dismiss)
    }

    /// The "Remove icon pack" confirmation, 420 × 150, while one is asked;
    /// the app stacks it above the library.
    #[must_use]
    pub fn remove_dialog(&self) -> Option<OmDialog<'a, IconLibraryEvent>> {
        let (_, name) = self.state.remove_confirm()?;
        let skin = self.skin;
        let roles = skin.roles();
        let cancel = focus::confirm_cancel();
        let remove = focus::confirm_remove();
        let body = container(
            column![
                OmText::new("Remove icon pack", skin)
                    .role(TextRole::Title)
                    .bold()
                    .color(roles.text_heading),
                OmText::new(
                    format!("Remove {name}? Keys that already use its icons keep them."),
                    skin,
                )
                .color(roles.text_body)
                .wrap(Wrap::Word)
                .width(Length::Fill)
                .object_name("iconPackRemoveMessage"),
                Space::new().height(Length::Fill),
                row![
                    Space::new().width(Length::Fill),
                    OmButton::new("Cancel", skin)
                        .variant(ButtonVariant::Outline)
                        .object_name("iconPackRemoveConfirmCancel")
                        // clone: the focus identity is both reported and compared.
                        .focus(cancel.clone(), self.is_focused(&cancel))
                        .ring_visible(self.ring_visible)
                        .on_press(IconLibraryEvent::CancelRemove),
                    OmButton::new("Remove", skin)
                        .variant(ButtonVariant::Danger)
                        .object_name("iconPackRemoveConfirmRemove")
                        // clone: the focus identity is both reported and compared.
                        .focus(remove.clone(), self.is_focused(&remove))
                        .ring_visible(self.ring_visible)
                        .on_press(IconLibraryEvent::ConfirmRemove),
                ]
                .spacing(BUTTON_GAP),
            ]
            .spacing(CONFIRM_SPACING)
            .height(Length::Fill),
        )
        .padding(
            Padding::ZERO
                .top(CONFIRM_TOP)
                .left(CONFIRM_SIDE)
                .right(CONFIRM_SIDE)
                .bottom(CONFIRM_TOP),
        );
        Some(
            OmDialog::new(body, skin)
                .title("Remove icon pack")
                .width(CONFIRM_WIDTH)
                .height(CONFIRM_HEIGHT)
                .accent(false)
                .object_name("iconPackRemoveConfirm")
                .on_dismiss(IconLibraryEvent::ConfirmDismiss),
        )
    }

    fn header(&self) -> Element<'a, IconLibraryEvent> {
        let skin = self.skin;
        let roles = skin.roles();
        let state = self.state;
        let search_id = focus::search();
        let size_id = focus::size();
        let title = row![
            OmText::new("Icon library", skin)
                .role(TextRole::Title)
                .bold()
                .color(roles.text_heading)
                .object_name("iconLibraryTitle"),
            OmText::new(state.slot_context.as_str(), skin)
                .color(roles.text_secondary)
                .elide(Elide::Right)
                .width(Length::Fill)
                .object_name("iconLibraryContext"),
            OmText::new("Escape closes", skin)
                .color(roles.text_secondary)
                .object_name("iconLibraryEscape"),
        ]
        .spacing(HEADER_GAP)
        .align_y(iced::Alignment::Center);
        let search = OmTextInput::new(state.search.as_str(), skin)
            .placeholder(state.placeholder())
            .quiet(true)
            .app_inset()
            .width(Length::Fill)
            .accessible_name("Search icons")
            .object_name("iconLibrarySearch")
            // clone: the focus identity is reported, compared and published.
            .focus(search_id.clone(), self.is_focused(&search_id))
            .ring_visible(self.ring_visible)
            .on_focus(IconLibraryEvent::Focus(search_id))
            .on_edit(IconLibraryEvent::Search)
            .on_accept(|_| IconLibraryEvent::SearchSubmit);
        let sizes = OmTabs::new(
            [
                TabItem::new("s", "S"),
                TabItem::new("m", "M"),
                TabItem::new("l", "L"),
            ],
            state.size.value(),
            skin,
        )
        .variant(TabsVariant::Joined)
        .compact(true)
        .object_name("iconLibrarySizeTabs")
        // clone: the focus identity is both reported and compared.
        .focus(size_id.clone(), self.is_focused(&size_id))
        .ring_visible(self.ring_visible)
        .on_activate(IconLibraryEvent::Size);
        column![
            container(
                column![
                    title,
                    row![search, container(sizes).width(Length::Shrink)]
                        .spacing(SEARCH_GAP)
                        .align_y(iced::Alignment::Center),
                ]
                .spacing(HEADER_ROW_GAP),
            )
            .padding(
                Padding::ZERO
                    .top(HEADER_TOP)
                    .left(INSET + SIDE)
                    .right(INSET + SIDE),
            )
            .height(HEADER - skin.style().divider(skin).thickness)
            .width(Length::Fill),
            rule(skin),
        ]
        .into()
    }

    fn body(&self) -> Element<'a, IconLibraryEvent> {
        let skin = self.skin;
        let roles = skin.roles();
        let state = self.state;
        let mut packs = column![].width(Length::Fill);
        for pack in &state.packs {
            let shown = state.shown(pack);
            if state.searching() && shown.is_empty() {
                continue;
            }
            packs = packs.push(self.pack_row(pack, &shown));
            if state.failure_visible(pack) {
                packs = packs.push(self.failure_row(pack));
            }
            if state.expanded(pack) && !shown.is_empty() {
                packs = packs.push(self.grid(pack, shown));
            }
        }
        let scroller = OmScrollView::new(packs, skin)
            .id(SCROLLER_ID)
            .object_name("iconLibraryScroller")
            .width(Length::Fill)
            .height(Length::Fill);
        let empty: Element<'a, IconLibraryEvent> = match state.empty_text() {
            Some(text) => container(
                OmText::new(text, skin)
                    .color(roles.text_secondary)
                    .wrap(Wrap::Word)
                    .align(Align::Center)
                    .width(Length::Fill)
                    .object_name("iconLibraryEmpty"),
            )
            .padding(Padding::ZERO.left(EMPTY_SIDE).right(EMPTY_SIDE))
            .center(Length::Fill)
            .into(),
            None => Space::new().into(),
        };
        // The scroller sits inside the 2 px accent edge (`x: library.inset`).
        container(stack![scroller, empty])
            .padding(Padding::ZERO.left(INSET).right(INSET))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one composition keeps the icon pack row's controls together"
    )]
    fn pack_row(&self, pack: &'a IconPack, shown: &[usize]) -> Element<'a, IconLibraryEvent> {
        let skin = self.skin;
        let roles = skin.roles();
        let state = self.state;
        let expanded = state.expanded(pack);
        let row_id = focus::pack(&pack.id);
        let row_focused = self.is_focused(&row_id);
        let remove_id = focus::remove(&pack.id);
        let remove_focused = pack.removable && self.is_focused(&remove_id);
        let look = skin.style().pack_row(
            skin,
            PackRowState {
                focus_shown: row_focused && self.ring_visible,
                remove_focus_shown: remove_focused && self.ring_visible,
            },
        );
        let bundled = pack.source == PackSource::Bundled;
        let first_preview = match state.preview(&pack.id, 0) {
            // clone: an image handle is a shared reference to the decoded pixels.
            Some(PreviewSlot::Ready(preview)) if !bundled => Some(preview.handle.clone()),
            _ => None,
        };
        let glyph: Element<'a, IconLibraryEvent> = match first_preview {
            Some(handle) => iced::widget::image(handle)
                .width(GLYPH)
                .height(GLYPH)
                .content_fit(iced::ContentFit::Contain)
                .into(),
            None => container(
                OmText::new(if bundled { "◆" } else { "◈" }, skin)
                    .color(if bundled {
                        roles.accent
                    } else {
                        roles.text_secondary
                    })
                    .leading(1.0),
            )
            .center(GLYPH)
            .into(),
        };
        let count = if state.searching() {
            shown.len()
        } else {
            pack.icon_count
        };
        let mut content = row![
            Space::new().width(SIDE),
            container(
                OmText::new(if expanded { "▾" } else { "▸" }, skin)
                    .role(TextRole::Caption)
                    .color(roles.text_secondary),
            )
            .width(CARET),
            Space::new().width(ROW_GAP),
            glyph,
            Space::new().width(ROW_GAP),
            OmText::new(pack.name.as_str(), skin)
                .role(TextRole::Subtitle)
                .bold()
                .color(roles.text_heading)
                .elide(Elide::Right),
            OmText::new(format!(" ({count})"), skin)
                .role(TextRole::Subtitle)
                .color(roles.text_secondary),
            Space::new().width(Length::Fill),
            OmText::new(
                if bundled {
                    "bundled"
                } else {
                    "imported · .streamDeckIconPack"
                },
                skin,
            )
            .role(TextRole::BodySmall)
            .color(roles.text_secondary),
        ]
        .align_y(iced::Alignment::Center)
        .height(PACK_ROW - skin.style().divider(skin).thickness);
        if pack.removable {
            let mut semantics = Semantics::new("OmText", Role::Button);
            semantics.object_name = Some(format!("iconPackRemove_{}", pack.id));
            semantics.name = Some(format!("Remove {}", pack.name));
            // clone: the semantics and the comparison each hold the identity.
            semantics.focus = Some(remove_id.clone());
            semantics.actions.focus = true;
            semantics.actions.press = true;
            semantics.state.active_focus = remove_focused;
            // clone: the pack id names the key handler's message.
            let key_id = pack.id.clone();
            let mut remove = Control::new(
                semantics,
                OmText::new("Remove", skin)
                    .role(TextRole::BodySmall)
                    .color(roles.red),
            )
            .focused(remove_focused)
            .on_click(Some(Click::Messages(vec![
                IconLibraryEvent::Focus(remove_id),
                // clone: the click names the pack it removes.
                IconLibraryEvent::AskRemove(pack.id.clone()),
            ])))
            .on_key(move |press| {
                // clone: each key message names the pack.
                press
                    .is_activation()
                    // clone: each key message names the pack.
                    .then(|| KeyOutcome::Publish(IconLibraryEvent::AskRemove(key_id.clone())))
            });
            if let Some(ring) = &look.remove_ring {
                remove = remove.ring(Decoration::ring_styled(Target::Whole, ring));
            }
            content = content.push(Space::new().width(ROW_GAP)).push(remove);
        }
        content = content.push(Space::new().width(SIDE));
        let mut semantics = Semantics::new("Item", Role::Button);
        semantics.object_name = Some(format!("iconPackRow_{}", pack.id));
        semantics.name = Some(format!(
            "{}, {}",
            pack.name,
            if expanded { "open" } else { "closed" }
        ));
        // clone: the semantics and the comparison each hold the identity.
        semantics.focus = Some(row_id.clone());
        semantics.actions.focus = true;
        semantics.actions.press = true;
        semantics.state.active_focus = row_focused;
        // clone: the pack id names the key handler's messages.
        let key_id = pack.id.clone();
        let removable = pack.removable;
        let mut control = Control::new(semantics, column![content, rule(skin)].width(Length::Fill))
            .decoration(
                Decoration::fill(
                    Target::Whole,
                    Paint::Hover {
                        rest: look.fill.rest,
                        hover: look.fill.hover,
                    },
                )
                .tween(look.fill.tween_ms),
            )
            .focused(row_focused)
            .on_click(Some(Click::Messages(vec![
                IconLibraryEvent::Focus(row_id),
                // clone: the click names the pack it toggles.
                IconLibraryEvent::TogglePack(pack.id.clone()),
            ])))
            .on_key(move |press: KeyPress<'_>| {
                // clone: each key message names the pack.
                let id = key_id.clone();
                let event = match press.named()? {
                    Named::Enter | Named::Space => IconLibraryEvent::TogglePack(id),
                    Named::ArrowRight => IconLibraryEvent::OpenPack(id, true),
                    Named::ArrowLeft => IconLibraryEvent::OpenPack(id, false),
                    Named::Delete if removable => IconLibraryEvent::AskRemove(id),
                    _ => return None,
                };
                Some(KeyOutcome::Publish(event))
            });
        if let Some(ring) = &look.ring {
            control = control.ring(Decoration::ring_styled(Target::Whole, ring));
        }
        control.into()
    }

    fn failure_row(&self, pack: &'a IconPack) -> Element<'a, IconLibraryEvent> {
        let skin = self.skin;
        let roles = skin.roles();
        let retry_id = focus::retry(&pack.id);
        column![
            row![
                OmText::new(self.state.pack_error(&pack.id).unwrap_or(""), skin)
                    .role(TextRole::BodySmall)
                    .color(roles.red)
                    .elide(Elide::Right)
                    .width(Length::Fill)
                    .object_name(format!("iconPackError_{}", pack.id)),
                OmButton::new("Retry", skin)
                    .variant(ButtonVariant::Outline)
                    .compact(true)
                    .object_name(format!("iconPackRetry_{}", pack.id))
                    // clone: the focus identity is both reported and compared.
                    .focus(retry_id.clone(), self.is_focused(&retry_id))
                    .ring_visible(self.ring_visible)
                    // clone: the press names the pack it retries.
                    .on_press(IconLibraryEvent::Retry(pack.id.clone())),
            ]
            .spacing(BUTTON_GAP)
            .padding(Padding::ZERO.left(SIDE).right(SIDE))
            .align_y(iced::Alignment::Center)
            .height(FAILURE_ROW - skin.style().divider(skin).thickness),
            rule(skin),
        ]
        .into()
    }

    fn grid(&self, pack: &'a IconPack, shown: Vec<usize>) -> Element<'a, IconLibraryEvent> {
        let state = self.state;
        let grid_id = focus::grid(&pack.id);
        let focused = self.is_focused(&grid_id);
        let tiles = shown
            .into_iter()
            .map(|index| {
                let row = state.icons(&pack.id).get(index);
                let preview = match state.preview(&pack.id, index) {
                    // clone: the tile holds a shared reference to the decoded pixels.
                    Some(PreviewSlot::Ready(preview)) => TilePreview::Ready(preview.clone()),
                    None if row.is_some_and(|row| row.preview.is_some()) => TilePreview::Pending,
                    Some(PreviewSlot::Failed) | None => TilePreview::Failed,
                };
                Tile {
                    index,
                    // clone: the result owns its own copy of the borrowed text or value.
                    name: row.map_or_else(String::new, |row| row.name.clone()),
                    selected: state.selected() == Some((pack.id.as_str(), index)),
                    preview,
                    // clone: the tile shares the preview's wire text.
                    source: row.and_then(|row| row.source.clone()),
                }
            })
            .collect();
        Element::new(PackGrid {
            pack_id: pack.id.as_str(),
            pack_name: pack.name.as_str(),
            generation: state.generation(&pack.id),
            columns: state.size.columns(),
            tiles,
            focused,
            ring_visible: self.ring_visible,
            skin: self.skin,
            focus: grid_id,
        })
    }

    fn footer(&self) -> Element<'a, IconLibraryEvent> {
        let skin = self.skin;
        let roles = skin.roles();
        let state = self.state;
        let install = focus::install();
        let use_icon = focus::use_icon();
        column![
            rule(skin),
            row![
                OmText::new(state.footer_text(), skin)
                    .color(roles.text_secondary)
                    .elide(Elide::Right)
                    .width(Length::Fill)
                    .object_name("iconLibrarySelected"),
                OmButton::new("Install pack…", skin)
                    .variant(ButtonVariant::Outline)
                    .enabled_action(!state.busy)
                    .object_name("iconLibraryInstall")
                    // clone: the focus identity is both reported and compared.
                    .focus(install.clone(), self.is_focused(&install))
                    .ring_visible(self.ring_visible)
                    .on_press(IconLibraryEvent::Install),
                OmButton::new("Use icon", skin)
                    .variant(ButtonVariant::Primary)
                    .enabled_action(state.can_apply())
                    .object_name("iconLibraryUse")
                    // clone: the focus identity is both reported and compared.
                    .focus(use_icon.clone(), self.is_focused(&use_icon))
                    .ring_visible(self.ring_visible)
                    .on_press(IconLibraryEvent::UseIcon),
            ]
            .spacing(BUTTON_GAP)
            .padding(Padding::ZERO.left(INSET + SIDE).right(INSET + SIDE))
            .align_y(iced::Alignment::Center)
            .height(FOOTER - skin.style().divider(skin).thickness),
        ]
        .into()
    }
}

#[derive(Clone, Debug)]
enum TilePreview {
    Ready(Preview),
    /// Bytes not decoded yet: drawn empty until the app decodes them.
    Pending,
    /// No bytes, or refused by the decoder: drawn empty.
    Failed,
}

#[derive(Clone, Debug)]
struct Tile {
    index: usize,
    name: String,
    selected: bool,
    preview: TilePreview,
    source: Option<Arc<str>>,
}

/// One open pack's tile grid (`gridStop`): a single Tab stop
/// whose arrows move the selection, with every tile drawn here so a pack of
/// hundreds of icons is one widget.
struct PackGrid<'a> {
    pack_id: &'a str,
    pack_name: &'a str,
    /// The pack's icon generation: the widget state of another pack or an
    /// older load is never reused.
    generation: u64,
    columns: usize,
    tiles: Vec<Tile>,
    focused: bool,
    ring_visible: bool,
    skin: &'a Skin,
    focus: FocusId,
}

#[derive(Debug, Default)]
struct GridState {
    /// The pack and icon generation this state belongs to. iced keys widget
    /// state by position, so a search hiding one pack hands its grid state
    /// to the next pack's grid.
    owner: Option<(String, u64)>,
    hovered: Option<usize>,
    pressed: Option<usize>,
    last_click: Option<mouse::Click>,
    /// Tiles already reported as needing a preview.
    reported: BTreeSet<usize>,
    #[cfg(test)]
    draw_all_tiles: bool,
}

impl PackGrid<'_> {
    fn tile_size(&self, width: f32) -> f32 {
        let gaps = count(self.columns.saturating_sub(1)) * GAP;
        ((width - 2.0 * GRID_SIDE - gaps) / count(self.columns.max(1)))
            .floor()
            .max(8.0)
    }

    fn tile_bounds(&self, bounds: Rectangle, position: usize) -> Rectangle {
        let tile = self.tile_size(bounds.width);
        let columns = self.columns.max(1);
        let (row, column) = (position / columns, position % columns);
        Rectangle::new(
            Point::new(
                bounds.x + GRID_SIDE + count(column) * (tile + GAP),
                bounds.y + GRID_TOP + count(row) * (tile + GAP),
            ),
            Size::new(tile, tile),
        )
    }

    fn tile_at(&self, bounds: Rectangle, point: Point) -> Option<usize> {
        (0..self.tiles.len()).find(|position| self.tile_bounds(bounds, *position).contains(point))
    }

    /// The row envelope includes every paint style's outsets. The draw still
    /// checks each candidate tile against its own decoration and the viewport.
    fn visible_tiles(
        &self,
        bounds: Rectangle,
        viewport: Rectangle,
        outsets: [f32; 4],
    ) -> std::ops::Range<usize> {
        let columns = self.columns.max(1);
        let rows = self.tiles.len().div_ceil(columns);
        if rows <= 1 {
            return 0..self.tiles.len();
        }
        let viewport_bottom = viewport.y + viewport.height;
        let edges = |row| {
            let tile = self.tile_bounds(bounds, row * columns);
            outsets.into_iter().fold(
                (f32::INFINITY, f32::NEG_INFINITY),
                |(top, bottom), reach| {
                    let expanded = tile.expand(reach);
                    (
                        top.min(expanded.y),
                        bottom.max(expanded.y + expanded.height),
                    )
                },
            )
        };
        let (first_top, _) = edges(0);
        let (_, final_bottom) = edges(rows.saturating_sub(1));
        if ![first_top, final_bottom, viewport.y, viewport_bottom]
            .into_iter()
            .all(f32::is_finite)
        {
            return 0..self.tiles.len();
        }
        let first = first_row_where(rows, |row| edges(row).1 > viewport.y);
        let end = first_row_where(rows, |row| edges(row).0 >= viewport_bottom);
        let end = (end * columns).min(self.tiles.len());
        (first * columns).min(end)..end
    }
}

fn first_row_where(rows: usize, predicate: impl Fn(usize) -> bool) -> usize {
    let (mut low, mut high) = (0, rows);
    while low < high {
        let row = usize::midpoint(low, high);
        if predicate(row) {
            high = row;
        } else {
            low = row + 1;
        }
    }
    low
}

impl Widget<IconLibraryEvent, iced::Theme, iced::Renderer> for PackGrid<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<GridState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(GridState::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let width = limits.max().width;
        let rows = self.tiles.len().div_ceil(self.columns.max(1));
        let tile = self.tile_size(width);
        let height = if rows == 0 {
            0.0
        } else {
            count(rows) * tile + count(rows - 1) * GAP + 2.0 * GRID_TOP + RULE
        };
        layout::Node::new(Size::new(width, height))
    }

    fn operate(
        &mut self,
        _tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let bounds = layout.bounds();
        let mut semantics = Semantics::new("Item", Role::List);
        semantics.object_name = Some(format!("iconPackGrid_{}", self.pack_id));
        semantics.name = Some(format!("{} icons", self.pack_name));
        // clone: the reported node owns its identity.
        semantics.focus = Some(self.focus.clone());
        semantics.actions.focus = true;
        semantics.state.active_focus = self.focused;
        semantics.accessible.count = i64::try_from(self.tiles.len()).ok();
        semantics.accessible.current_index = self
            .tiles
            .iter()
            .position(|tile| tile.selected)
            .and_then(|position| i64::try_from(position).ok());
        operation.custom(None, bounds, &mut semantics);
        operation.traverse(&mut |operation| {
            for (position, tile) in self.tiles.iter().enumerate() {
                let mut node = Semantics::new("Rectangle", Role::ListItem);
                node.object_name = Some(format!("iconTile_{}_{}", self.pack_id, tile.index));
                // clone: the reported node owns the icon name.
                node.name = Some(tile.name.clone());
                node.accessible.selected = Some(tile.selected);
                // An AT-only anchor: the focus id lets an
                // accessibility Click reach the tile (the screen maps it
                // with `tile_activation`); offering no focus action keeps
                // the tile out of the Tab chain, where the grid is the stop.
                node.actions.press = true;
                node.actions.focus = false;
                node.focus = Some(focus::tile(self.pack_id, tile.index));
                let tile_bounds = self.tile_bounds(bounds, position);
                operation.custom(None, tile_bounds, &mut node);
                // The preview `Image` and its source, as the
                // layout dump reports it.
                if let Some(source) = &tile.source {
                    operation.traverse(&mut |operation| {
                        let mut image = Semantics::new("Image", Role::Image);
                        image.state.source = Some(source.to_string());
                        let area = tile_bounds.shrink(preview_margin(&tile.preview, tile_bounds));
                        operation.custom(None, area, &mut image);
                    });
                }
            }
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, IconLibraryEvent>,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let state = tree.state.downcast_mut::<GridState>();
        let owner = (self.pack_id.to_owned(), self.generation);
        if state.owner.as_ref() != Some(&owner) {
            *state = GridState {
                owner: Some(owner),
                ..GridState::default()
            };
        }
        // Lazy previews: the tiles of every row in view that still need one.
        if let Some(visible) = bounds.intersection(viewport) {
            let needed: Vec<usize> = self
                .tiles
                .iter()
                .enumerate()
                .filter(|(position, tile)| {
                    matches!(tile.preview, TilePreview::Pending)
                        && !state.reported.contains(&tile.index)
                        && self.tile_bounds(bounds, *position).intersects(&visible)
                })
                .map(|(_, tile)| tile.index)
                .collect();
            if !needed.is_empty() {
                state.reported.extend(needed.iter().copied());
                shell.publish(IconLibraryEvent::NeedPreviews(
                    self.pack_id.to_owned(),
                    needed,
                ));
            }
        }
        // Pointer positions come from the cursor iced translated for the
        // scroller, never from the event.
        let over = cursor
            .position_over(bounds)
            .and_then(|point| self.tile_at(bounds, point));
        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if over != state.hovered {
                    state.hovered = over;
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                if state.hovered.take().is_some() {
                    shell.request_redraw();
                }
            }
            Event::Window(iced::window::Event::Unfocused) => state.pressed = None,
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let (Some(position), Some(point)) = (over, cursor.position_over(bounds)) else {
                    return;
                };
                let click = mouse::Click::new(point, mouse::Button::Left, state.last_click);
                state.last_click = Some(click);
                shell.capture_event();
                let Some(tile) = self.tiles.get(position) else {
                    return;
                };
                if click.kind() == mouse::click::Kind::Double && state.pressed.is_none() {
                    // `onDoubleClicked`: select and apply.
                    shell.publish(IconLibraryEvent::Activate(
                        self.pack_id.to_owned(),
                        tile.index,
                    ));
                } else {
                    state.pressed = Some(position);
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let Some(pressed) = state.pressed.take() else {
                    return;
                };
                shell.capture_event();
                if over == Some(pressed)
                    && let Some(tile) = self.tiles.get(pressed)
                {
                    // `onClicked`: focus the grid, select the tile.
                    // clone: the focus message owns the grid's identity.
                    shell.publish(IconLibraryEvent::Focus(self.focus.clone()));
                    shell.publish(IconLibraryEvent::Select(
                        self.pack_id.to_owned(),
                        tile.index,
                    ));
                }
            }
            Event::Keyboard(_) if self.focused => {
                let Some(press) = KeyPress::from_event(event) else {
                    return;
                };
                let columns = isize::try_from(self.columns).unwrap_or(10);
                let pack = self.pack_id.to_owned();
                let message = match press.named() {
                    Some(Named::ArrowLeft) => IconLibraryEvent::GridMove(pack, -1),
                    Some(Named::ArrowRight) => IconLibraryEvent::GridMove(pack, 1),
                    Some(Named::ArrowUp) => IconLibraryEvent::GridMove(pack, -columns),
                    Some(Named::ArrowDown) => IconLibraryEvent::GridMove(pack, columns),
                    Some(Named::Enter) => IconLibraryEvent::GridApply,
                    _ => return,
                };
                shell.publish(message);
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let state = tree.state.downcast_ref::<GridState>();
        let skin = self.skin;
        let style = skin.style();
        let tile_look = |hovered, selected| {
            let look = style.icon_tile(
                skin,
                TileState {
                    hovered,
                    selected,
                    focus_shown: selected && self.focused && self.ring_visible,
                },
            );
            let reach = look.reach();
            (look, reach)
        };
        let looks = [
            tile_look(false, false),
            tile_look(true, false),
            tile_look(false, true),
            tile_look(true, true),
        ];
        let outsets = looks.each_ref().map(|(_, reach)| *reach);
        let [rest, hovered, selected, selected_hovered] = &looks;
        let paint = |renderer: &mut iced::Renderer, bounds: Rectangle, decoration: &Decoration| {
            let fill = decoration.fill.map(|paint| paint.color(false));
            paint_decoration(renderer, bounds, decoration, fill, 1.0);
        };
        let visible = self.visible_tiles(bounds, *viewport, outsets);
        #[cfg(test)]
        let visible = if state.draw_all_tiles {
            0..self.tiles.len()
        } else {
            visible
        };
        for (position, tile) in self
            .tiles
            .iter()
            .enumerate()
            .skip(visible.start)
            .take(visible.len())
        {
            let (look, reach) = match (tile.selected, state.hovered == Some(position)) {
                (false, false) => rest,
                (false, true) => hovered,
                (true, false) => selected,
                (true, true) => selected_hovered,
            };
            let tile_bounds = self.tile_bounds(bounds, position);
            if !tile_bounds.expand(*reach).intersects(viewport) {
                continue;
            }
            paint(renderer, tile_bounds, &look.frame);
            if let Some(hover) = &look.hover {
                paint(renderer, tile_bounds, hover);
            }
            if let TilePreview::Ready(preview) = &tile.preview {
                let area = tile_bounds.shrink(preview_margin(&tile.preview, tile_bounds));
                let image_bounds = fit(area, preview.width, preview.height);
                // clone: an image handle is a shared reference to the decoded pixels.
                let mut image = advanced_image::Image::new(preview.handle.clone());
                image.filter_method = advanced_image::FilterMethod::Linear;
                renderer.draw_image(image, image_bounds, tile_bounds);
            }
            for decoration in [&look.selection, &look.focus].into_iter().flatten() {
                paint(renderer, tile_bounds, decoration);
            }
        }
        // The bottom hairline: the skin's divider.
        let divider = style.divider(skin);
        paint(
            renderer,
            bounds,
            &Decoration::empty(Target::Whole).edges(Edges {
                bottom: Some(Stroke::new(divider.thickness, divider.color)),
                ..Edges::NONE
            }),
        );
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
        if cursor
            .position_over(bounds)
            .and_then(|point| self.tile_at(bounds, point))
            .is_some()
        {
            mouse::Interaction::Idle
        } else {
            mouse::Interaction::None
        }
    }
}

/// A wide preview (a touch strip) fits the tile's width with 3 px of air; a
/// square one keeps [`PREVIEW_MARGIN`].
fn preview_margin(preview: &TilePreview, tile: Rectangle) -> f32 {
    let wide = matches!(preview, TilePreview::Ready(preview)
        if preview.height > 0 && f64::from(preview.width) / f64::from(preview.height) >= 2.0);
    if wide {
        3.0
    } else {
        square_preview_inset(tile.width)
    }
}

/// `PreserveAspectFit` of a `width × height` image centred in `area`.
fn fit(area: Rectangle, width: u32, height: u32) -> Rectangle {
    if width == 0 || height == 0 || area.width <= 0.0 || area.height <= 0.0 {
        return area;
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "preview sides are at most 256 px"
    )]
    let (width, height) = (width as f32, height as f32);
    let scale = (area.width / width).min(area.height / height);
    let size = Size::new(width * scale, height * scale);
    Rectangle::new(
        Point::new(
            area.x + (area.width - size.width) / 2.0,
            area.y + (area.height - size.height) / 2.0,
        ),
        size,
    )
}

#[cfg(test)]
mod tests;
