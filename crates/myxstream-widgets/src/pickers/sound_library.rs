//! The Play Sound library: a bounded catalogue grid plus one local-file row.

use std::path::Path;

use iced::keyboard::key::Named;
use iced::widget::{Space, column, container, mouse_area, row, stack};
use iced::{Alignment, Element, Length};
use myxstream_core::skin::{IconRef, IconSet};

use super::icon_library::PREVIEW_MARGIN;
use super::style::TileState;
use crate::focus::FocusId;
use crate::icons::{IconProvider, sound_mask};
use crate::om::control::{Control, KeyOutcome};
use crate::om::{ButtonVariant, OmButton, OmDialog, OmScrollView, OmTextInput};
use crate::semantics::{Role, Semantics};
use crate::text::{OmSectionLabel, OmText, TextRole};
use crate::theme::Skin;

pub const WIDTH: f32 = 640.0;
const HEIGHT: f32 = 520.0;
const COLUMNS: usize = 5;
const BODY_GAP: f32 = 10.0;
const GRID_GAP: f32 = 8.0;
const TILE_GAP: f32 = 4.0;
const FILE_GAP: f32 = 8.0;
/// A sound glyph's side.
const GLYPH: f32 = 40.0;
/// The glyph's square box at the top of its tile: the glyph with the icon
/// library's square-preview margin ([`PREVIEW_MARGIN`] of the box) on every
/// side, so no glyph ink reaches the tile's edge. The whole-pixel margin is
/// rounded down, so the box is the smallest that keeps the glyph's size.
const GLYPH_BOX: f32 =
    GLYPH + 2.0 * (GLYPH * PREVIEW_MARGIN / (1.0 - 2.0 * PREVIEW_MARGIN)).floor();
/// The body scroller's identity, as the icon library's.
pub const SCROLLER_ID: &str = "soundLibraryScroller";

/// Focus identities of the library's Tab stops (search → sound grid →
/// remembered file row → Choose file… → Use), plus the tiles' assistive-technology anchors.
pub mod focus {
    use crate::focus::FocusId;

    #[must_use]
    pub fn search() -> FocusId {
        FocusId("sound.search".to_owned())
    }
    /// The tile grid: one Tab stop, as the icon library's open grid is.
    #[must_use]
    pub fn grid() -> FocusId {
        FocusId("sound.grid".to_owned())
    }
    /// A tile's identity: an anchor for assistive technology only, as the
    /// icon library's tiles are. The tile node offers press but not focus,
    /// so the Tab chain skips it and the grid stays the single stop
    /// ([`super::SoundLibraryState::tile_activation`]).
    #[must_use]
    pub fn tile(id: &str) -> FocusId {
        FocusId(format!("{TILE_PREFIX}{id}"))
    }
    /// The prefix of [`tile`] identities.
    pub(super) const TILE_PREFIX: &str = "sound.tile.";
    #[must_use]
    pub fn choose_file() -> FocusId {
        FocusId("sound.chooseFile".to_owned())
    }
    #[must_use]
    pub fn file() -> FocusId {
        FocusId("sound.file".to_owned())
    }
    #[must_use]
    pub fn apply() -> FocusId {
        FocusId("sound.apply".to_owned())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SoundOption {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SoundChoice {
    BuiltIn(SoundOption),
    File(String),
}

impl SoundChoice {
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::BuiltIn(option) => &option.name,
            Self::File(path) => Path::new(path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(path),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SoundEvent {
    Search(String),
    /// Return in the search field: select and focus the first shown tile,
    /// never apply.
    SearchSubmit,
    Select(usize),
    Preview(usize),
    Activate(usize),
    /// Arrows in the focused grid, by tiles.
    GridMove(isize),
    /// Return in the focused grid: apply the selection.
    GridApply,
    Hover(Option<usize>),
    SelectFile,
    PreviewFile,
    ActivateFile,
    ChooseFile,
    Apply,
    Dismiss,
    Focus(FocusId),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SoundEffect {
    Preview(SoundChoice),
    Apply(SoundChoice),
    ChooseFile,
    StopAndClose,
    Focus(FocusId),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SoundLibraryState {
    context: String,
    options: Vec<SoundOption>,
    file: Option<String>,
    selected: Option<SoundChoice>,
    search: String,
    hovered: Option<usize>,
    preview_error: Option<String>,
}

impl SoundLibraryState {
    #[must_use]
    pub fn open(
        context: String,
        options: Vec<SoundOption>,
        sound: Option<&str>,
        file: Option<&str>,
    ) -> Self {
        let file = file.filter(|path| !path.is_empty());
        let selected = sound
            .and_then(|id| options.iter().find(|option| option.id == id).cloned())
            .map(SoundChoice::BuiltIn)
            .or_else(|| file.map(|path| SoundChoice::File(path.to_owned())));
        Self {
            context,
            options,
            file: file.map(str::to_owned),
            selected,
            search: String::new(),
            hovered: None,
            preview_error: None,
        }
    }

    #[must_use]
    pub fn selected(&self) -> Option<&SoundChoice> {
        self.selected.as_ref()
    }

    pub fn preview_started(&mut self) {
        self.preview_error = None;
    }

    pub fn preview_failed(&mut self, error: String) {
        self.preview_error = Some(error);
    }

    pub fn set_file(&mut self, path: String) -> Vec<SoundEffect> {
        if path.is_empty() {
            self.file = None;
            if matches!(self.selected, Some(SoundChoice::File(_))) {
                self.selected = None;
            }
            return Vec::new();
        }
        // clone: the picker retains the path in both the file row and current choice.
        self.file = Some(path.clone());
        // clone: the preview effect takes the original path below.
        self.selected = Some(SoundChoice::File(path.clone()));
        vec![SoundEffect::Preview(SoundChoice::File(path))]
    }

    pub fn update(&mut self, event: SoundEvent) -> Vec<SoundEffect> {
        match event {
            SoundEvent::Search(search) => {
                self.search = search;
                Vec::new()
            }
            SoundEvent::SearchSubmit => self.focus_first_match(),
            SoundEvent::Select(index) => self.select(index, false),
            SoundEvent::GridMove(delta) => self.grid_move(delta),
            SoundEvent::Preview(index) => self
                .visible_options()
                .get(index)
                // clone: the effect owns the catalogue option after this update returns.
                .map(|option| SoundEffect::Preview(SoundChoice::BuiltIn((*option).clone())))
                .into_iter()
                .collect(),
            SoundEvent::Activate(index) => self.select(index, true),
            SoundEvent::Hover(index) => {
                self.hovered = index;
                Vec::new()
            }
            SoundEvent::SelectFile => self.select_file(false),
            SoundEvent::PreviewFile => self
                .file
                // clone: previewing must not remove the remembered file row.
                .clone()
                .map(SoundChoice::File)
                .map(SoundEffect::Preview)
                .into_iter()
                .collect(),
            SoundEvent::ActivateFile => self.select_file(true),
            SoundEvent::ChooseFile => vec![SoundEffect::ChooseFile],
            SoundEvent::Apply | SoundEvent::GridApply => self
                .selected
                // clone: applying leaves selection intact until the overlay closes.
                .clone()
                .map(SoundEffect::Apply)
                .into_iter()
                .collect(),
            SoundEvent::Dismiss => vec![SoundEffect::StopAndClose],
            SoundEvent::Focus(id) => vec![SoundEffect::Focus(id)],
        }
    }

    fn select(&mut self, index: usize, apply: bool) -> Vec<SoundEffect> {
        let Some(option) = self.visible_options().get(index).copied().cloned() else {
            return Vec::new();
        };
        let choice = SoundChoice::BuiltIn(option);
        // clone: selection and emitted effects independently own the chosen option.
        self.selected = Some(choice.clone());
        // clone: activation may emit both preview and apply effects.
        let mut effects = vec![SoundEffect::Preview(choice.clone())];
        if apply {
            effects.push(SoundEffect::Apply(choice));
        }
        effects
    }

    fn select_file(&mut self, apply: bool) -> Vec<SoundEffect> {
        // clone: selection must retain the file path stored by the file row.
        let Some(path) = self.file.clone() else {
            return Vec::new();
        };
        let choice = SoundChoice::File(path);
        // clone: selection and emitted effects independently own the chosen path.
        self.selected = Some(choice.clone());
        // clone: activation may emit both preview and apply effects.
        let mut effects = vec![SoundEffect::Preview(choice.clone())];
        if apply {
            effects.push(SoundEffect::Apply(choice));
        }
        effects
    }

    /// The position of the selected built-in sound among the shown tiles.
    fn position(&self) -> Option<usize> {
        let Some(SoundChoice::BuiltIn(chosen)) = &self.selected else {
            return None;
        };
        self.visible_options()
            .iter()
            .position(|option| option.id == chosen.id)
    }

    /// Arrows in the focused grid: the icon library's ±1 / ±a
    /// row, clamped to the shown tiles ([`super::grid_step`]). A tile the
    /// selection moves to is selected and previewed, as a click is; a press
    /// held at an edge changes nothing and previews nothing.
    fn grid_move(&mut self, delta: isize) -> Vec<SoundEffect> {
        let at = self.position();
        match super::grid_step(at, delta, self.visible_options().len()) {
            Some(target) if Some(target) != at => self.select(target, false),
            _ => Vec::new(),
        }
    }

    /// Return in the search field: as the icon library's
    /// `focusFirstMatch`, select the first shown tile and focus the grid.
    /// Selecting previews in this picker; it never applies.
    fn focus_first_match(&mut self) -> Vec<SoundEffect> {
        let mut effects = self.select(0, false);
        if !effects.is_empty() {
            effects.push(SoundEffect::Focus(focus::grid()));
        }
        effects
    }

    /// What an assistive-technology Activate on `id` does when `id` is a
    /// shown tile's anchor ([`focus::tile`]): a pointer click's
    /// [`SoundEvent::Select`], as the icon library's `tile_activation`.
    /// `None` for any other id.
    #[must_use]
    pub fn tile_activation(&self, id: &FocusId) -> Option<SoundEvent> {
        let sound = id.0.strip_prefix(focus::TILE_PREFIX)?;
        self.visible_options()
            .iter()
            .position(|option| option.id == sound)
            .map(SoundEvent::Select)
    }

    fn visible_options(&self) -> Vec<&SoundOption> {
        let query = self.search.to_lowercase();
        self.options
            .iter()
            .filter(|option| query.is_empty() || option.name.to_lowercase().contains(&query))
            .collect()
    }
}

pub struct XSoundLibrary<'a> {
    state: &'a SoundLibraryState,
    skin: &'a Skin,
    icons: &'a dyn IconProvider,
    focused: Option<&'a FocusId>,
    ring_visible: bool,
}

impl std::fmt::Debug for XSoundLibrary<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("XSoundLibrary")
            .field("state", self.state)
            .finish_non_exhaustive()
    }
}

impl<'a> XSoundLibrary<'a> {
    #[must_use]
    pub fn new(state: &'a SoundLibraryState, skin: &'a Skin, icons: &'a dyn IconProvider) -> Self {
        Self {
            state,
            skin,
            icons,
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

    #[must_use]
    pub fn into_dialog(self) -> OmDialog<'a, SoundEvent> {
        let apply = focus::apply();
        let label = self.state.selected().map_or_else(
            || "Use sound".to_owned(),
            |choice| format!("Use \"{}\"", choice.name()),
        );
        let footer = OmDialog::standard_footer(
            None::<&'static str>,
            [
                OmButton::new("Cancel", self.skin)
                    .variant(ButtonVariant::Outline)
                    .on_press(SoundEvent::Dismiss)
                    .into(),
                OmButton::new(label, self.skin)
                    .variant(ButtonVariant::Primary)
                    .enabled_action(self.state.selected().is_some())
                    // clone: the button stores focus while the comparison borrows it.
                    .focus(apply.clone(), self.focused == Some(&apply))
                    .ring_visible(self.ring_visible)
                    .on_press(SoundEvent::Apply)
                    .into(),
            ],
            self.skin,
        );
        OmDialog::standard_named(
            self.body(),
            Some(self.state.context.to_uppercase()),
            "Sound library",
            "soundLibraryTitle",
            self.skin,
        )
        .component_type("XSoundLibrary")
        .footer(footer)
        .width(WIDTH)
        .height(HEIGHT)
        .accent(true)
        .dismiss_on_escape(true)
        .object_name("soundLibrary")
        .on_dismiss(|_| SoundEvent::Dismiss)
    }

    /// The search above the packs, which scroll as the icon library's body
    /// does when the dialogue is too short for them.
    fn body(&self) -> Element<'a, SoundEvent> {
        let search = focus::search();
        let mut packs = column![
            OmSectionLabel::new("PACKS", self.skin),
            OmText::new("⌄  myXstream Sounds", self.skin).role(TextRole::Heading),
        ]
        .spacing(BODY_GAP)
        .width(Length::Fill);
        if let Some(grid) = self.grid() {
            packs = packs.push(grid);
        }
        packs = packs
            .push(OmSectionLabel::new("YOUR FILES", self.skin))
            .push(self.file_row());
        if let Some(error) = &self.state.preview_error {
            packs = packs.push(
                OmText::new(format!("Preview unavailable: {error}"), self.skin)
                    .role(TextRole::BodySmall)
                    .color(self.skin.roles().red)
                    .object_name("soundPreviewError"),
            );
        }
        column![
            OmTextInput::new(self.state.search.as_str(), self.skin)
                .placeholder("Search sounds")
                // clone: the input stores focus while its focus event takes the original.
                .focus(search.clone(), self.focused == Some(&search))
                .ring_visible(self.ring_visible)
                .on_focus(SoundEvent::Focus(search))
                .on_accept(|_| SoundEvent::SearchSubmit)
                .on_edit(SoundEvent::Search),
            OmScrollView::new(packs, self.skin)
                .id(SCROLLER_ID)
                .object_name(SCROLLER_ID)
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .spacing(BODY_GAP)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    /// The shown tiles as one Tab stop, as the icon
    /// library's open grid and the colour picker's swatch grid are: the
    /// arrow keys move the selection, Return applies it. `None` when the
    /// search shows no tile, so an empty grid is no stop.
    fn grid(&self) -> Option<Element<'a, SoundEvent>> {
        let shown = self.state.visible_options();
        if shown.is_empty() {
            return None;
        }
        let grid_id = focus::grid();
        let grid_focused = self.focused == Some(&grid_id);
        let mut rows = column![].spacing(BODY_GAP).width(Length::Fill);
        for (row_index, options) in shown.chunks(COLUMNS).enumerate() {
            let mut cells = row![].spacing(GRID_GAP).width(Length::Fill);
            for (column_index, option) in options.iter().enumerate() {
                let index = row_index * COLUMNS + column_index;
                cells = cells.push(self.tile(index, option, grid_focused));
            }
            for _ in options.len()..COLUMNS {
                cells = cells.push(Space::new().width(Length::FillPortion(1)));
            }
            rows = rows.push(cells);
        }
        let mut semantics = Semantics::new("Item", Role::List);
        semantics.object_name = Some("soundGrid".to_owned());
        semantics.name = Some("myXstream Sounds".to_owned());
        semantics.focus = Some(grid_id);
        semantics.actions.focus = true;
        semantics.state.active_focus = grid_focused;
        semantics.accessible.count = i64::try_from(shown.len()).ok();
        semantics.accessible.current_index = self
            .state
            .position()
            .and_then(|position| i64::try_from(position).ok());
        let grid = Control::new(semantics, rows)
            .focused(grid_focused)
            .on_key(|press| {
                let columns = isize::try_from(COLUMNS).unwrap_or(5);
                let event = match press.named()? {
                    Named::ArrowLeft => SoundEvent::GridMove(-1),
                    Named::ArrowRight => SoundEvent::GridMove(1),
                    Named::ArrowUp => SoundEvent::GridMove(-columns),
                    Named::ArrowDown => SoundEvent::GridMove(columns),
                    Named::Enter => SoundEvent::GridApply,
                    _ => return None,
                };
                Some(KeyOutcome::Publish(event))
            });
        Some(grid.into())
    }

    fn tile(
        &self,
        index: usize,
        option: &'a SoundOption,
        grid_focused: bool,
    ) -> Element<'a, SoundEvent> {
        let selected = matches!(self.state.selected(), Some(SoundChoice::BuiltIn(chosen)) if chosen.id == option.id);
        let hovered = self.state.hovered == Some(index);
        // The focus ring follows the selection inside the focused grid, as
        // the icon library's `focus_shown` does; with nothing selected it
        // marks the first tile, where the arrows start.
        let focus_here = selected || (self.state.position().is_none() && index == 0);
        let focused = focus_here && grid_focused && self.ring_visible;
        let handle = self.icons.svg(&IconRef {
            set: IconSet::Glyph,
            // clone: the icon reference owns its id for cache lookup.
            id: option.id.clone(),
            tint: self.skin.tokens().design.text_body,
        });
        let content: Element<'a, SoundEvent> = column![
            container(
                sound_mask(handle, self.skin.tokens().design.text_body)
                    .width(Length::Fixed(GLYPH))
                    .height(Length::Fixed(GLYPH)),
            )
            .center_x(Length::Fill)
            .center_y(Length::Fixed(GLYPH_BOX)),
            OmText::new(option.name.as_str(), self.skin).role(TextRole::BodySmall),
        ]
        .spacing(TILE_GAP)
        .align_x(Alignment::Center)
        .width(Length::Fill)
        .into();
        let content = if hovered {
            stack![
                content,
                row![
                    Space::new().width(Length::Fill),
                    OmButton::new("▶", self.skin)
                        .variant(ButtonVariant::Secondary)
                        .compact(true)
                        .on_press(SoundEvent::Preview(index))
                ]
            ]
            .into()
        } else {
            content
        };
        let mut semantics = Semantics::new("SoundTile", Role::Button);
        semantics.object_name = Some(format!("soundTile_{}", option.id));
        // clone: the semantic node owns its accessible name.
        semantics.name = Some(option.name.clone());
        semantics.accessible.selected = Some(selected);
        // An assistive-technology anchor only: no focus action keeps the
        // tile out of the Tab chain, where the grid is the stop.
        semantics.focus = Some(focus::tile(&option.id));
        semantics.actions.focus = false;
        semantics.actions.press = true;
        // The icon library's tile look, exactly: its frame and hover wash
        // under the tile, its selection edge and focus frame over it.
        let look = self.skin.style().icon_tile(
            self.skin,
            TileState {
                hovered,
                selected,
                focus_shown: focused,
            },
        );
        let mut control = Control::new(semantics, content).decoration(look.frame);
        if let Some(hover) = look.hover {
            control = control.decoration(hover);
        }
        for ring in [look.selection, look.focus].into_iter().flatten() {
            control = control.ring(ring);
        }
        mouse_area(control)
            .on_press(SoundEvent::Select(index))
            .on_double_click(SoundEvent::Activate(index))
            .on_enter(SoundEvent::Hover(Some(index)))
            .on_exit(SoundEvent::Hover(None))
            .into()
    }

    fn file_row(&self) -> Element<'a, SoundEvent> {
        let choose = focus::choose_file();
        let choose_button = || {
            OmButton::new("Choose file…", self.skin)
                .variant(ButtonVariant::Outline)
                // clone: the button stores focus while the comparison borrows it.
                .focus(choose.clone(), self.focused == Some(&choose))
                .ring_visible(self.ring_visible)
                .on_press(SoundEvent::ChooseFile)
        };
        let Some(path) = self.state.file.as_deref() else {
            return row![
                OmText::new("♪", self.skin),
                OmText::new("No file selected", self.skin).width(Length::Fill),
                choose_button(),
            ]
            .spacing(FILE_GAP)
            .align_y(Alignment::Center)
            .into();
        };
        let label = SoundChoice::File(path.to_owned()).name().to_owned();
        let file = focus::file();
        let focused = self.focused == Some(&file);
        let content = row![
            OmText::new("♪", self.skin),
            // clone: the semantic row below also owns its accessible file name.
            OmText::new(label.clone(), self.skin).width(Length::Fill),
            OmButton::new("▶", self.skin)
                .variant(ButtonVariant::Secondary)
                .compact(true)
                .on_press(SoundEvent::PreviewFile),
            choose_button(),
        ]
        .spacing(FILE_GAP)
        .align_y(Alignment::Center);
        let mut semantics = Semantics::new("SoundFile", Role::Button);
        semantics.object_name = Some("soundFileRow".to_owned());
        semantics.name = Some(label);
        semantics.focus = Some(file);
        semantics.actions.focus = true;
        semantics.actions.press = self.state.file.is_some();
        semantics.state.active_focus = focused;
        let control = Control::new(semantics, content)
            .focused(focused)
            .on_key(|press| match press.named()? {
                Named::Enter | Named::Space => Some(KeyOutcome::Publish(SoundEvent::SelectFile)),
                _ => None,
            });
        mouse_area(control)
            .on_press(SoundEvent::SelectFile)
            .on_double_click(SoundEvent::ActivateFile)
            .into()
    }
}

#[cfg(test)]
mod tests;
