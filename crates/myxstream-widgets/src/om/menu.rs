//! `OmMenu` and `OmMenuItem`.
//!
//! The menu's keyboard position and type-ahead buffer are app state
//! ([`MenuState`]), held with the open entry of the overlay stack; the
//! widget publishes [`MenuEvent`]s and the app stores the next state.
//!
//! `list` lays out, scrolls and dispatches events to menu rows.

mod list;

use list::MenuList;

use std::borrow::Cow;
use std::time::Duration;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse};
use iced::keyboard::key::Named;
use iced::time::Instant;
use iced::widget::image::Handle;
use iced::widget::{Space, column, container, row, stack};
use iced::{Alignment, Color, Element, Event, Length, Padding, Rectangle, Size};

use super::control::{Click, Control, Decoration, KeyPress, Paint, Target};
use super::display::{OmDivider, Swatch};
use super::popup::{OmPopupSurface, PopupDismiss};
use super::style_controls::{MenuItemState, MenuPreviewStyle};
use crate::focus::FocusId;
use crate::semantics::{Role, SemanticValue, SemanticWidget, Semantics};
use crate::style::Stroke;
use crate::text::{Align, Elide, OmText, TextRole};
use crate::theme::{Roles, Skin};

/// Between a menu's key and a row's value in the row's focus id.
const ROW_SEPARATOR: &str = ".row.";

/// The type-ahead buffer clears this long after the last letter
/// (650 ms).
pub const TYPEAHEAD_RESET: Duration = Duration::from_millis(650);
/// `rowPadding`: with the 30/34 px row heights
/// ([`MenuRow::height`]) it sets the menu's requested height, which places
/// the popup (captured `keyIconMenu`: 132 px = 2 × 6 + 4 × 30, flipped
/// above its anchor). Placement geometry, not skin.
pub const ROW_PADDING: f32 = 6.0;
const CAPTION_HEIGHT: f32 = 24.0;
const CAPTION_LEFT_INSET: f32 = 28.0;
const CAPTION_RIGHT_INSET: f32 = 8.0;

/// `iconStatus` colours shared by menu rows and the select's icon.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum IconStatus {
    #[default]
    Neutral,
    Success,
    Warning,
    Danger,
    Accent,
}

impl IconStatus {
    #[must_use]
    pub const fn color(self, roles: &Roles) -> Color {
        match self {
            Self::Success => roles.green,
            Self::Warning => roles.yellow,
            Self::Danger => roles.red,
            Self::Accent => roles.accent,
            Self::Neutral => roles.text_secondary,
        }
    }
}

/// A row's rendered preview: the
/// face's native size, which sizes the cell before the raster arrives, and
/// the raster once it has. Decorative: the row's name stays its label. A
/// raster fades in over the skin's fast motion from its first frame (none
/// under reduced motion).
#[derive(Clone, Debug, PartialEq)]
pub struct MenuPreview {
    /// The face's native pixels (the Neo Infobar's 248 × 58).
    pub native: Size<u32>,
    /// The raster; `None` draws the placeholder.
    pub image: Option<Handle>,
    /// The raster's logical source, reported by the dump.
    pub source: String,
    /// A role-colour swatch in place of a raster preview.
    pub colour: Option<Color>,
}

impl MenuPreview {
    /// A placeholder for a face of `native` size.
    #[must_use]
    pub fn placeholder(native: Size<u32>) -> Self {
        Self {
            native,
            image: None,
            source: String::new(),
            colour: None,
        }
    }

    /// The raster `image` of a face of `native` size, from `source`.
    #[must_use]
    pub fn raster(native: Size<u32>, image: Handle, source: impl Into<String>) -> Self {
        Self {
            native,
            image: Some(image),
            source: source.into(),
            colour: None,
        }
    }

    /// A 14 px role-colour swatch.
    #[must_use]
    pub fn colour(colour: Color) -> Self {
        Self {
            native: Size::new(14, 14),
            image: None,
            source: String::new(),
            colour: Some(colour),
        }
    }

    /// The face contained in `cell`, aspect kept, never above 1:1.
    #[must_use]
    pub fn contained(&self, cell: Size) -> Size {
        #[expect(
            clippy::cast_precision_loss,
            reason = "face sizes are at most a few thousand pixels"
        )]
        let (width, height) = (self.native.width as f32, self.native.height as f32);
        if width <= 0.0 || height <= 0.0 {
            return Size::ZERO;
        }
        let scale = (cell.width / width).min(cell.height / height).min(1.0);
        Size::new((width * scale).round(), (height * scale).round())
    }
}

/// One model row.
#[derive(Clone, Debug, Default, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the menu row's boolean states are independent"
)]
pub struct MenuRow<'a> {
    pub label: Cow<'a, str>,
    pub value: Cow<'a, str>,
    pub description: Cow<'a, str>,
    pub accessible_description: Cow<'a, str>,
    pub icon: Cow<'a, str>,
    pub icon_status: IconStatus,
    pub selected: bool,
    pub checked: bool,
    pub checkable: bool,
    pub destructive: bool,
    pub divider_before: bool,
    pub enabled: bool,
    pub object_name: Option<Cow<'a, str>>,
    /// A rendered preview in place of the icon cell.
    pub preview: Option<MenuPreview>,
}

impl<'a> MenuRow<'a> {
    #[must_use]
    pub fn new(label: impl Into<Cow<'a, str>>, value: impl Into<Cow<'a, str>>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            enabled: true,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn description(mut self, description: impl Into<Cow<'a, str>>) -> Self {
        self.description = description.into();
        self
    }

    #[must_use]
    pub fn icon(mut self, icon: impl Into<Cow<'a, str>>, status: IconStatus) -> Self {
        self.icon = icon.into();
        self.icon_status = status;
        self
    }

    #[must_use]
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self.checkable = true;
        self
    }

    #[must_use]
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    #[must_use]
    pub fn destructive(mut self, destructive: bool) -> Self {
        self.destructive = destructive;
        self
    }

    /// Draw a non-interactive section divider immediately above this row.
    #[must_use]
    pub fn divider_before(mut self, divider: bool) -> Self {
        self.divider_before = divider;
        self
    }

    #[must_use]
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<Cow<'a, str>>) -> Self {
        self.object_name = Some(name.into());
        self
    }

    /// A rendered preview in place of the icon cell.
    #[must_use]
    pub fn preview(mut self, preview: MenuPreview) -> Self {
        self.preview = Some(preview);
        self
    }

    /// 34 px with a description, 30 otherwise, or the
    /// skin's preview row, plus a section divider with the skin's
    /// ground gap above and below.
    #[must_use]
    pub fn height(&self, skin: &Skin) -> f32 {
        self.item_height(skin)
            + if self.divider_before {
                divider_extent(skin)
            } else {
                0.0
            }
    }

    fn item_height(&self, skin: &Skin) -> f32 {
        if self.preview.is_some() {
            skin.style().menu_preview(skin).row_height
        } else if self.description.is_empty() {
            30.0
        } else {
            34.0
        }
    }
}

/// The leading cells of an om menu row, for a custom row that must align
/// with every `OmMenu` item: the mark cell's inset and
/// width, the gap before the icon (or swatch) cell, and the gap from that
/// cell to the label (the icon gap plus the text column's left padding).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuRowCells {
    pub mark_inset: f32,
    pub cell_width: f32,
    pub icon_gap: f32,
    pub label_gap: f32,
}

/// [`MenuRowCells`] from the skin's menu item style.
#[must_use]
pub fn menu_row_cells(skin: &Skin) -> MenuRowCells {
    let style = menu_row_style(skin);
    MenuRowCells {
        mark_inset: style.mark_inset,
        cell_width: style.cell_width,
        icon_gap: style.icon_gap,
        label_gap: style.icon_gap + style.text_padding.left,
    }
}

/// A section divider's height: the skin's `OmDivider` rule and the menu
/// ground the menu item style keeps on each side of it.
#[must_use]
pub fn divider_extent(skin: &Skin) -> f32 {
    skin.style().divider(skin).thickness + 2.0 * menu_row_style(skin).divider_gap
}

/// The section divider `OmMenu` draws above a `divider_before` row, for a
/// list that lays out its own rows in a popup (the Touch Strip
/// picker's action row): the dialogue rule's token, inset `mark_inset` on
/// both sides, with menu ground above and below.
#[must_use]
pub fn menu_divider<'a, Message: 'a>(skin: &'a Skin) -> Element<'a, Message> {
    let style = menu_row_style(skin);
    container(OmDivider::new(skin).unreported())
        .padding(
            Padding::default()
                .top(style.divider_gap)
                .bottom(style.divider_gap)
                .left(style.mark_inset)
                .right(style.mark_inset),
        )
        .into()
}

fn menu_row_style(skin: &Skin) -> super::style_controls::MenuItemStyle {
    skin.style().menu_item(
        skin,
        MenuItemState {
            marked: false,
            keyboard_current: false,
            destructive: false,
            enabled: true,
        },
    )
}

/// What a key did to the menu.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MenuAction {
    /// Accepted; only the state changed (or nothing did).
    Handled,
    /// Close the menu, then trigger this row.
    Choose(usize),
    Close,
    /// Tab/Shift+Tab: close and let the key move focus on (not accepted).
    CloseAndPassTab,
    /// Not a menu key (not accepted).
    Ignored,
}

/// The open menu's keyboard position and type-ahead buffer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuState {
    current: Option<usize>,
    typeahead: String,
    typed_at: Option<Instant>,
}

impl MenuState {
    /// `onShown`: start on the selected row, else the first enabled one
    #[must_use]
    pub fn shown(rows: &[MenuRow<'_>], selected_value: Option<&str>) -> Self {
        let selected = rows
            .iter()
            .position(|row| selected_value.is_some_and(|value| row.value == value))
            .unwrap_or(0);
        Self {
            current: nearest_enabled(rows, selected, 1),
            typeahead: String::new(),
            typed_at: None,
        }
    }

    /// `currentIndex` (`None` is -1).
    #[must_use]
    pub const fn current(&self) -> Option<usize> {
        self.current
    }

    /// The type-ahead buffer as of `now`.
    #[must_use]
    pub fn typeahead(&self, now: Instant) -> &str {
        match self.typed_at {
            Some(at) if now.saturating_duration_since(at) < TYPEAHEAD_RESET => &self.typeahead,
            _ => "",
        }
    }

    /// Handles one key press.
    pub fn handle_key(
        &mut self,
        rows: &[MenuRow<'_>],
        press: KeyPress<'_>,
        now: Instant,
    ) -> MenuAction {
        let count = rows.len();
        match press.named() {
            Some(Named::ArrowDown) => self.step(rows, 1),
            Some(Named::ArrowUp) => self.step(rows, -1),
            Some(Named::Home) => {
                self.current = nearest_enabled(rows, 0, 1);
                MenuAction::Handled
            }
            Some(Named::End) => {
                self.current = nearest_enabled(rows, count.saturating_sub(1), -1);
                MenuAction::Handled
            }
            Some(Named::Enter | Named::Space) => self.choose(rows),
            Some(Named::Escape) => MenuAction::Close,
            Some(Named::Tab) => MenuAction::CloseAndPassTab,
            _ => match press.text {
                Some(text) if text.chars().count() == 1 && press.modifiers.is_empty() => {
                    self.type_ahead(rows, text, now);
                    MenuAction::Handled
                }
                _ => MenuAction::Ignored,
            },
        }
    }

    /// `move(direction)`: wraps, skipping disabled rows.
    fn step(&mut self, rows: &[MenuRow<'_>], direction: isize) -> MenuAction {
        let count = rows.len();
        if count == 0 {
            self.current = None;
            return MenuAction::Handled;
        }
        let start = match self.current {
            None if direction > 0 => 0,
            None => count - 1,
            Some(current) => wrap(current, direction, count),
        };
        self.current = nearest_enabled(rows, start, direction);
        MenuAction::Handled
    }

    /// `chooseCurrent()`: a disabled or missing row does nothing.
    fn choose(&self, rows: &[MenuRow<'_>]) -> MenuAction {
        match self.current {
            Some(index) if rows.get(index).is_some_and(|row| row.enabled) => {
                MenuAction::Choose(index)
            }
            _ => MenuAction::Handled,
        }
    }

    /// Type-ahead: the buffer grows until 650 ms of quiet; the
    /// search starts after the current row.
    fn type_ahead(&mut self, rows: &[MenuRow<'_>], text: &str, now: Instant) {
        let kept = self.typeahead(now).to_owned();
        self.typeahead = kept + &text.to_lowercase();
        self.typed_at = Some(now);
        let count = rows.len();
        if count == 0 {
            return;
        }
        let from = self.current.map_or(0, |current| current + 1);
        let found = (0..count)
            .map(|offset| (from + offset) % count)
            .find(|index| {
                rows.get(*index).is_some_and(|row| {
                    row.enabled && row.label.to_lowercase().starts_with(&self.typeahead)
                })
            });
        if let Some(found) = found {
            self.current = Some(found);
        }
    }
}

fn wrap(index: usize, direction: isize, count: usize) -> usize {
    let count = isize::try_from(count).unwrap_or(isize::MAX);
    let index = isize::try_from(index).unwrap_or_default();
    usize::try_from((index + direction).rem_euclid(count)).unwrap_or_default()
}

/// The nearest enabled row from `start` in `direction`.
fn nearest_enabled(rows: &[MenuRow<'_>], start: usize, direction: isize) -> Option<usize> {
    let count = rows.len();
    if count == 0 {
        return None;
    }
    let mut index = start.min(count - 1);
    for _ in 0..count {
        if rows.get(index).is_some_and(|row| row.enabled) {
            return Some(index);
        }
        index = wrap(index, direction, count);
    }
    None
}

/// What the menu publishes.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuEvent {
    /// The next keyboard state, for the app to store.
    State(MenuState),
    /// Close the menu. A choice always closes first.
    Close,
    /// `triggered(index, value)`, after `Close`.
    Triggered { index: usize, value: String },
}

/// A bounded keyboard-accessible menu in an [`OmPopupSurface`].
///
/// - Clicking a row closes the menu first, then triggers it.
/// - ↑/↓ move (wrapping, skipping disabled rows), Home/End, Return/Enter/
///   Space choose, Escape closes, Tab/Shift+Tab close and pass the key on,
///   single unmodified characters type ahead (cleared after 650 ms).
/// - Rows: ✓ when selected or checked, hover or keyboard-current fill,
///   destructive rows in red, disabled at 0.45.
///   Every row carries its own [`row_focus_id`](OmMenu::row_focus_id) with
///   the press action but not the focus action (`activeFocusOnTab: false`):
///   assistive technology can activate it (the app
///   routes `KeyRoute::Activate(id)` to the owner, who triggers the row),
///   and it reports whether it is the selected row (`Accessible.selected`).
///   A row's look is the skin's
///   [`ControlStyle::menu_item`](crate::style::ControlStyle::menu_item),
///   the surface's [`ControlStyle::popup_surface`](crate::style::ControlStyle::popup_surface).
pub struct OmMenu<'a, Message> {
    rows: Vec<MenuRow<'a>>,
    state: &'a MenuState,
    skin: &'a Skin,
    available: Rectangle,
    anchor: Option<Rectangle>,
    width: f32,
    selected_value: Option<Cow<'a, str>>,
    caption: Option<Cow<'a, str>>,
    accessible_name: String,
    object_name: Option<String>,
    owner: Option<FocusId>,
    native_child: bool,
    on_event: Option<Box<dyn Fn(MenuEvent) -> Message + 'a>>,
}

impl<Message> std::fmt::Debug for OmMenu<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmMenu")
            .field("rows", &self.rows)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmMenu<'a, Message> {
    #[must_use]
    pub fn new(
        rows: impl IntoIterator<Item = MenuRow<'a>>,
        state: &'a MenuState,
        skin: &'a Skin,
        available: Rectangle,
    ) -> Self {
        Self {
            rows: rows.into_iter().collect(),
            state,
            skin,
            available,
            anchor: None,
            width: 280.0,
            selected_value: None,
            caption: None,
            accessible_name: "Menu".to_owned(),
            object_name: None,
            owner: None,
            native_child: false,
            on_event: None,
        }
    }

    #[must_use]
    pub fn anchor(mut self, anchor: Rectangle) -> Self {
        self.anchor = Some(anchor);
        self
    }

    /// `requestedWidth` (280 by default).
    #[must_use]
    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    /// Grows the requested width so every row's label and description fit
    /// without eliding (one 0.6 em advance per character of the product
    /// face), never narrower than the width already requested; the popup
    /// still clamps to the window. A disabled row's reason stays readable.
    #[must_use]
    pub fn fit_rows(mut self) -> Self {
        self.width = self.width.max(self.rows_width());
        self
    }

    /// The widest row's natural width inside the popup's edge: the mark
    /// cell, the icon cell when any row has an icon, the text padding and
    /// the longer of the label and the description.
    fn rows_width(&self) -> f32 {
        let skin = self.skin;
        let style = skin.style().menu_item(
            skin,
            MenuItemState {
                marked: false,
                keyboard_current: false,
                destructive: false,
                enabled: true,
            },
        );
        let tokens = skin.tokens();
        let pixels = |role: TextRole| {
            u16::try_from(role.pixels(tokens)).map_or(f32::from(u16::MAX), f32::from)
        };
        let label_pixels = pixels(TextRole::Body);
        let description_pixels = pixels(style.description_role);
        let text = self
            .rows
            .iter()
            .map(|row| {
                crate::deck::nodes::text_width(&row.label, label_pixels).max(
                    crate::deck::nodes::text_width(&row.description, description_pixels),
                )
            })
            .fold(0.0_f32, f32::max);
        let icon = match preview_cell(&self.rows, skin) {
            Some(cell) => style.icon_gap + cell.width,
            None if self.rows.iter().any(|row| !row.icon.is_empty()) => {
                style.icon_gap + style.cell_width
            }
            None => 0.0,
        };
        let inset = skin.style().popup_surface(skin).inset;
        (style.mark_inset
            + style.cell_width
            + icon
            + style.text_padding.left
            + style.text_padding.right
            + text
            + inset * 2.0)
            .ceil()
    }

    /// `selectedValue`: the row whose value matches shows ✓.
    #[must_use]
    pub fn selected_value(mut self, value: impl Into<Cow<'a, str>>) -> Self {
        self.selected_value = Some(value.into());
        self
    }

    /// One non-interactive explanation below the menu rows.
    #[must_use]
    pub fn caption(mut self, caption: impl Into<Cow<'a, str>>) -> Self {
        self.caption = Some(caption.into());
        self
    }

    #[must_use]
    pub fn accessible_name(mut self, name: impl Into<String>) -> Self {
        self.accessible_name = name.into();
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }

    /// The focus id of the control that opened the menu (a select's
    /// trigger): unique by construction, it keys the rows' ids before the
    /// object name or the accessible name ([`OmMenu::row_focus_id`]).
    #[must_use]
    pub fn owner(mut self, owner: FocusId) -> Self {
        self.owner = Some(owner);
        self
    }

    #[must_use]
    pub fn native_child(mut self, active: bool) -> Self {
        self.native_child = active;
        self
    }

    #[must_use]
    pub fn on_event(mut self, build: impl Fn(MenuEvent) -> Message + 'a) -> Self {
        self.on_event = Some(Box::new(build));
        self
    }

    /// The focus identity the row of `value` reports in the menu keyed
    /// `menu`: its [`owner`](OmMenu::owner)'s focus id, else its object
    /// name, else its accessible name. It is the id an accessibility click
    /// on that row arrives with.
    #[must_use]
    pub fn row_focus_id(menu: &str, value: &str) -> FocusId {
        FocusId(format!("{menu}{ROW_SEPARATOR}{value}"))
    }

    /// The row value an id from [`OmMenu::row_focus_id`] names in the menu
    /// keyed `menu`, so an owner maps `KeyRoute::Activate(id)` back to its
    /// row without parsing ids.
    #[must_use]
    pub fn row_value<'i>(menu: &str, id: &'i FocusId) -> Option<&'i str> {
        id.0.strip_prefix(menu)?.strip_prefix(ROW_SEPARATOR)
    }

    /// `contentRowsHeight`: padding plus 30 or 34 per row.
    #[must_use]
    pub fn content_height(&self) -> f32 {
        ROW_PADDING * 2.0
            + self
                .rows
                .iter()
                .map(|row| row.height(self.skin))
                .sum::<f32>()
            + self.caption.as_ref().map_or(0.0, |_| CAPTION_HEIGHT)
    }
}

/// One `OmMenuItem` row as a [`Control`].
#[expect(
    clippy::too_many_lines,
    reason = "one row keeps its content, semantics, interaction and optional section divider together"
)]
fn item<'a, Message: Clone + 'a>(
    row: &MenuRow<'a>,
    skin: &'a Skin,
    lead: LeadCell,
    selected: bool,
    keyboard_current: bool,
    on_click: Option<Click<'a, Message>>,
    focus: FocusId,
) -> Element<'a, Message> {
    let marked = row.checked || selected;
    let style = skin.style().menu_item(
        skin,
        MenuItemState {
            marked,
            keyboard_current,
            destructive: row.destructive,
            enabled: row.enabled,
        },
    );
    let opacity = style.opacity;
    let cell = style.cell_width;
    let mark = super::toggle::mark(
        &style.mark,
        marked,
        style.mark_ink,
        opacity,
        Some(cell),
        skin,
    );
    let mut line = row![container(mark).padding(Padding::default().left(style.mark_inset))]
        .align_y(Alignment::Center);
    if let LeadCell::Preview(cell) = lead {
        line = line.push(
            container(preview(row, cell, opacity, skin))
                .padding(Padding::default().left(style.icon_gap)),
        );
    } else if lead == LeadCell::Icon {
        let icon: Element<'a, Message> = if row.icon.is_empty() {
            Space::new().width(cell).into()
        } else {
            // clone: a `Cow` clone re-borrows (or copies a short label) for the text node.
            OmText::new(row.icon.clone(), skin)
                .color(row.icon_status.color(skin.roles()))
                .width(cell)
                .align(Align::Center)
                .opacity(opacity)
                .into()
        };
        line = line.push(container(icon).padding(Padding::default().left(style.icon_gap)));
    }
    let mut text = column![
        // clone: a `Cow` clone re-borrows (or copies a short label) for the text node.
        OmText::new(row.label.clone(), skin)
            .color(style.ink)
            .elide(Elide::Right)
            .width(Length::Fill)
            .opacity(opacity)
    ];
    if !row.description.is_empty() {
        text = text.push(
            // clone: a `Cow` clone re-borrows (or copies a short label) for the text node.
            OmText::new(row.description.clone(), skin)
                .role(style.description_role)
                .color(style.description_ink)
                .elide(Elide::Right)
                .width(Length::Fill)
                .opacity(opacity),
        );
    }
    line = line.push(
        container(text)
            .padding(style.text_padding)
            .width(Length::Fill),
    );
    let mut semantics = Semantics::new("OmMenuItem", Role::MenuItem);
    semantics.object_name = row.object_name.as_ref().map(ToString::to_string);
    semantics.name = Some(row.label.to_string());
    semantics.description = Some(if row.accessible_description.is_empty() {
        row.description.to_string()
    } else {
        row.accessible_description.to_string()
    })
    .filter(|description| !description.is_empty());
    semantics.state.text = Some(row.label.to_string());
    semantics.state.value = Some(SemanticValue::Text(row.value.to_string()));
    semantics.state.checked = Some(row.checked);
    semantics.state.radius = Some(f64::from(style.radius.top_left));
    if let LeadCell::Preview(_) = lead {
        semantics.state.preview = Some(
            row.preview
                .as_ref()
                .is_some_and(|preview| preview.image.is_some()),
        );
    }
    semantics.state.opacity = f64::from(opacity);
    semantics.state.active_focus = keyboard_current;
    semantics.actions.press = row.enabled;
    semantics.focus = Some(focus);
    semantics.accessible.selected = Some(selected);
    let height = row.item_height(skin);
    let item: Element<'a, Message> = Control::new(
        semantics,
        container(line)
            .height(height)
            .width(Length::Fill)
            .center_y(height),
    )
    .semantic_fill()
    .decoration(
        Decoration::fill(
            Target::Whole,
            Paint::Hover {
                rest: style.fill.rest,
                hover: style.fill.hover,
            },
        )
        .corners(style.radius)
        .tween(style.fill.tween_ms),
    )
    .interactive(row.enabled)
    .opacity(opacity)
    .on_click(on_click)
    .into();
    if row.divider_before {
        // The dialogue rule's token, inset
        // `mark_inset` on both sides, with menu ground above and below so a
        // highlighted row never touches the rule and swallows it.
        let mut semantics = Semantics::new("OmDivider", Role::Generic);
        semantics.object_name = Some(format!("omMenuDivider_{}", row.value));
        semantics.accessible.hidden = true;
        column![SemanticWidget::new(semantics, menu_divider(skin)), item].into()
    } else {
        item
    }
}

/// The cell between a row's mark and its label: none, the icon cell (when
/// any row has an icon), or the common preview cell.
#[derive(Clone, Copy, Debug, PartialEq)]
enum LeadCell {
    None,
    Icon,
    Preview(Size),
}

/// The common preview cell of a menu whose rows carry previews:
/// the largest contained face, so every label starts in one column.
fn preview_cell(rows: &[MenuRow<'_>], skin: &Skin) -> Option<Size> {
    let cell = skin.style().menu_preview(skin).cell;
    rows.iter()
        .filter_map(|row| row.preview.as_ref())
        .map(|preview| preview.contained(cell))
        .reduce(|a, b| Size::new(a.width.max(b.width), a.height.max(b.height)))
}

/// One row's preview cell: its raster (or the placeholder) contained in
/// `cell`, centred, inside the skin's hairline. The raster is never tinted:
/// the row's hover fill sits behind it, and a disabled row draws it at the
/// row's opacity. A row without a preview keeps an empty cell.
fn preview<'a, Message: 'a>(
    row: &MenuRow<'a>,
    cell: Size,
    opacity: f32,
    skin: &Skin,
) -> Element<'a, Message> {
    let Some(preview) = &row.preview else {
        return Space::new().width(cell.width).height(cell.height).into();
    };
    let look: MenuPreviewStyle = skin.style().menu_preview(skin);
    let size = preview.contained(look.cell);
    let fade = |color: Color| Color {
        a: color.a * opacity,
        ..color
    };
    let edge = Swatch::decorated(
        size.width,
        size.height,
        Decoration::boxed(
            None,
            Stroke::new(look.edge.width, fade(look.edge.color)),
            look.radius,
        ),
    );
    let body: Element<'a, Message> = if let Some(colour) = preview.colour {
        let mut semantics = Semantics::new("Rectangle", Role::Generic);
        semantics.object_name = Some(format!("omMenuSwatch_{}", row.value));
        semantics.state.color = Some(crate::semantics::SemanticColor::from_iced(colour));
        semantics.accessible.hidden = true;
        Swatch::new(size.width, size.height, fade(colour))
            .semantics(semantics)
            .into()
    } else if let Some(handle) = &preview.image {
        let mut semantics = Semantics::new("Image", Role::Image);
        semantics.object_name = Some(format!("omMenuPreview_{}", row.value));
        // clone: the dump reports the raster's source.
        semantics.state.source = Some(preview.source.clone());
        semantics.state.opacity = f64::from(opacity);
        // Decorative: the row's name is its label.
        semantics.accessible.hidden = true;
        Element::new(PreviewRaster {
            // clone: the raster owns a reference to the upload.
            handle: handle.clone(),
            size,
            radius: look.radius,
            opacity,
            fade_ms: skin.motion().duration(skin.motion().fast_ms),
            semantics,
        })
    } else {
        let mut semantics = Semantics::new("Rectangle", Role::Generic);
        semantics.object_name = Some(format!("omMenuPreviewPlaceholder_{}", row.value));
        semantics.accessible.hidden = true;
        Swatch::decorated(
            size.width,
            size.height,
            Decoration::boxed(Some(fade(look.placeholder)), Stroke::NONE, look.radius),
        )
        .semantics(semantics)
        .into()
    };
    container(stack![body, edge])
        .center_x(cell.width)
        .center_y(cell.height)
        .into()
}

/// A preview raster that fades in from its first frame: the
/// fade is decorative motion, kept in the widget tree like `Control`'s
/// colour tweens, and a tree without frames (a headless dump) draws it
/// settled.
struct PreviewRaster {
    handle: Handle,
    size: Size,
    radius: iced::border::Radius,
    /// The row's opacity (the disabled look).
    opacity: f32,
    /// The fade's length; 0 under reduced motion.
    fade_ms: u64,
    semantics: Semantics,
}

#[derive(Debug, Default)]
struct FadeState {
    started: Option<Instant>,
    now: Option<Instant>,
}

impl PreviewRaster {
    fn fade(&self, state: &FadeState) -> f32 {
        let (Some(started), Some(now)) = (state.started, state.now) else {
            return 1.0;
        };
        if self.fade_ms == 0 {
            return 1.0;
        }
        #[expect(
            clippy::cast_precision_loss,
            reason = "a fade of a few hundred milliseconds"
        )]
        let progress =
            now.saturating_duration_since(started).as_millis() as f32 / self.fade_ms as f32;
        progress.clamp(0.0, 1.0)
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for PreviewRaster {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<FadeState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(FadeState::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(
            Length::Fixed(self.size.width),
            Length::Fixed(self.size.height),
        )
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, self.size.width, self.size.height)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        if let Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            let state = tree.state.downcast_mut::<FadeState>();
            state.now = Some(*now);
            let _started = state.started.get_or_insert(*now);
            if self.fade(state) < 1.0 {
                shell.request_redraw();
            }
        }
    }

    fn operate(
        &mut self,
        _tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        // A semantic leaf calls only `custom` (`semantics.rs` contract).
        operation.custom(None, layout.bounds(), &mut self.semantics);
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
        let Some(clip) = bounds.intersection(viewport) else {
            return;
        };
        let fade = self.fade(tree.state.downcast_ref::<FadeState>());
        iced::advanced::image::Renderer::draw_image(
            renderer,
            iced::advanced::image::Image {
                // clone: the renderer takes the handle by value; the widget keeps its own.
                handle: self.handle.clone(),
                filter_method: iced::advanced::image::FilterMethod::Linear,
                rotation: iced::Radians(0.0),
                border_radius: self.radius,
                opacity: self.opacity * fade,
                snap: true,
            },
            bounds,
            clip,
        );
    }
}

impl<'a, Message: Clone + 'a> From<OmMenu<'a, Message>> for Element<'a, Message> {
    #[expect(
        clippy::too_many_lines,
        reason = "menu rows, keyboard handling and surface wiring share one composition"
    )]
    fn from(menu: OmMenu<'a, Message>) -> Self {
        let content_height = menu.content_height();
        let skin = menu.skin;
        let selected_value = menu.selected_value.as_deref().or_else(|| {
            menu.rows
                .iter()
                .find(|row| row.selected)
                .map(|row| row.value.as_ref())
        });
        let state = if menu.state.current().is_none() {
            MenuState::shown(&menu.rows, selected_value)
        } else {
            // clone: the widget owns a stable copy of the caller's open-menu state.
            menu.state.clone()
        };
        let menu_name = menu
            .owner
            .as_ref()
            .map(|owner| owner.0.as_str())
            .or(menu.object_name.as_deref())
            .unwrap_or(&menu.accessible_name);
        let current = state.current();
        let lead = match preview_cell(&menu.rows, skin) {
            Some(cell) => LeadCell::Preview(cell),
            None if menu.rows.iter().any(|row| !row.icon.is_empty()) => LeadCell::Icon,
            None => LeadCell::None,
        };
        let on_event = menu.on_event;
        let close = on_event.as_ref().map(|build| build(MenuEvent::Close));
        let mut release_messages = menu
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                if !row.enabled {
                    return Vec::new();
                }
                on_event.as_ref().map_or_else(Vec::new, |build| {
                    vec![
                        build(MenuEvent::Close),
                        build(MenuEvent::Triggered {
                            index,
                            value: row.value.to_string(),
                        }),
                    ]
                })
            })
            .collect::<Vec<_>>();
        let mut rows: Vec<Element<'a, Message>> = menu
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let selected = row.selected
                    || menu
                        .selected_value
                        .as_deref()
                        .is_some_and(|value| row.value == value);
                // Close first, then trigger.
                let click = on_event.as_ref().map(|build| {
                    Click::Messages(vec![
                        build(MenuEvent::Close),
                        build(MenuEvent::Triggered {
                            index,
                            value: row.value.to_string(),
                        }),
                    ])
                });
                let focus = OmMenu::<Message>::row_focus_id(menu_name, &row.value);
                item(
                    row,
                    skin,
                    lead,
                    selected,
                    current == Some(index),
                    click,
                    focus,
                )
            })
            .collect();
        let mut heights: Vec<f32> = menu.rows.iter().map(|row| row.height(skin)).collect();
        if let Some(caption) = menu.caption {
            rows.push(
                container(
                    OmText::new(caption, skin)
                        .role(TextRole::Caption)
                        .color(skin.roles().text_secondary)
                        .object_name("omMenuCaption"),
                )
                .padding(
                    Padding::default()
                        .left(CAPTION_LEFT_INSET)
                        .right(CAPTION_RIGHT_INSET),
                )
                .height(CAPTION_HEIGHT)
                .center_y(CAPTION_HEIGHT)
                .into(),
            );
            heights.push(CAPTION_HEIGHT);
            release_messages.push(Vec::new());
        }
        let key_rows: Vec<MenuRow<'static>> = menu
            .rows
            .iter()
            .map(|row| MenuRow {
                label: Cow::Owned(row.label.to_string()),
                value: Cow::Owned(row.value.to_string()),
                enabled: row.enabled,
                ..MenuRow::default()
            })
            .collect();
        let keys = move |press: KeyPress<'_>, now: Instant| {
            // clone: the next state is published for the app to store.
            let mut next = state.clone();
            let action = next.handle_key(&key_rows, press, now);
            let Some(build) = on_event.as_ref() else {
                return (Vec::new(), action != MenuAction::Ignored);
            };
            let mut messages = Vec::new();
            if next != state {
                messages.push(build(MenuEvent::State(next)));
            }
            let accepted = match action {
                MenuAction::Handled => true,
                MenuAction::Ignored => false,
                MenuAction::Close => {
                    messages.push(build(MenuEvent::Close));
                    true
                }
                MenuAction::CloseAndPassTab => {
                    messages.push(build(MenuEvent::Close));
                    false
                }
                MenuAction::Choose(index) => {
                    messages.push(build(MenuEvent::Close));
                    messages.push(build(MenuEvent::Triggered {
                        index,
                        value: key_rows
                            .get(index)
                            .map(|row| row.value.to_string())
                            .unwrap_or_default(),
                    }));
                    true
                }
            };
            (messages, accepted)
        };
        let count = i64::try_from(menu.rows.len()).unwrap_or(i64::MAX);
        let current_index = current
            .and_then(|index| i64::try_from(index).ok())
            .unwrap_or(-1);
        let mut list_semantics = Semantics::new("ListView", Role::Menu);
        list_semantics.object_name = Some("omMenuList".to_owned());
        // clone: the list and the menu each report the name.
        list_semantics.name = Some(menu.accessible_name.clone());
        list_semantics.description = Some(format!("{count} items"));
        list_semantics.state.current_index = Some(current_index);
        list_semantics.state.count = Some(count);
        list_semantics.state.clip = true;
        list_semantics.state.active_focus = true;
        let list = MenuList {
            rows,
            heights,
            release_messages,
            current,
            semantics: list_semantics,
            keys: Box::new(keys),
        };
        let mut semantics = Semantics::new("OmMenu", Role::Menu);
        semantics.name = Some(menu.accessible_name);
        semantics.state.current_index = Some(current_index);
        semantics.state.count = Some(count);
        semantics.state.active_focus = true;
        let mut surface =
            OmPopupSurface::new(Element::new(list), skin, menu.available, content_height)
                .width(menu.width)
                .native_child(menu.native_child)
                .semantics(semantics);
        if let Some(close) = close {
            // clone: every dismissal publishes the same close message.
            surface = surface.on_dismiss(move |_: PopupDismiss| close.clone());
        }
        if let Some(anchor) = menu.anchor {
            surface = surface.anchor(anchor);
        }
        if let Some(name) = menu.object_name {
            surface = surface.object_name(name);
        }
        surface.into()
    }
}

#[cfg(test)]
mod tests;
