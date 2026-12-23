//! Library session, selection and preview loading.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::{
    FAILURE_ROW, GAP, GRID_SIDE, GRID_TOP, IconLibraryEvent, IconPack, IconRow, LibraryEffect,
    LibrarySize, PACK_ROW, PackSource, Preview, PreviewSlot, RULE, RevealTarget, count, focus,
};
use crate::focus::FocusId;

/// The library session, owned by the app.
#[derive(Clone, Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the icon library's session flags are independent"
)]
pub struct IconLibraryState {
    pub(super) packs: Vec<IconPack>,
    pack_icons: BTreeMap<String, Vec<IconRow>>,
    pack_errors: BTreeMap<String, String>,
    status_text: String,
    pub(super) busy: bool,
    pub(super) size: LibrarySize,
    current_reference: String,
    pub(super) slot_context: String,
    opened: bool,
    pub(super) search: String,
    open_packs: BTreeSet<String>,
    requested: BTreeSet<String>,
    selected: Option<(String, usize)>,
    initial_placed: bool,
    selection_touched: bool,
    pending_reveal: Option<String>,
    reveal: Option<RevealTarget>,
    remove_confirm: Option<(String, String)>,
    previews: BTreeMap<(String, usize), PreviewSlot>,
    /// Previews handed to the app for decoding and not yet back.
    in_flight: BTreeSet<(String, usize)>,
    /// Bumped on every icon (re)load of a pack: a grid's widget state and a
    /// pending decode belong to one generation.
    generations: BTreeMap<String, u64>,
}

impl IconLibraryState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The dialogue opens: a fresh session
    /// for this slot, keeping the host's packs and icons.
    pub fn open(
        &mut self,
        slot_context: impl Into<String>,
        current_reference: impl Into<String>,
        size: LibrarySize,
    ) -> Vec<LibraryEffect> {
        self.opened = true;
        self.slot_context = slot_context.into();
        self.current_reference = current_reference.into();
        self.size = size;
        self.search.clear();
        self.open_packs.clear();
        self.requested.clear();
        self.selected = None;
        self.initial_placed = false;
        self.selection_touched = false;
        self.pending_reveal = None;
        self.reveal = None;
        self.remove_confirm = None;
        // A decode handed out before the dialogue closed may never come back;
        // the new session asks again. A late result for the same
        // generation is still accepted by `insert_preview`.
        self.in_flight.clear();
        self.sync_packs()
    }

    pub fn close(&mut self) {
        self.opened = false;
        self.remove_confirm = None;
    }

    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.opened
    }

    /// The host listed its packs (`onPacksChanged`).
    pub fn set_packs(&mut self, packs: Vec<IconPack>) -> Vec<LibraryEffect> {
        self.packs = packs;
        let ids: BTreeSet<&str> = self.packs.iter().map(|pack| pack.id.as_str()).collect();
        self.pack_icons.retain(|id, _| ids.contains(id.as_str()));
        self.previews.retain(|(id, _), _| ids.contains(id.as_str()));
        self.sync_packs()
    }

    /// One pack's icons arrived (`onPackIconsChanged`). An imported pack's
    /// row shows its first icon as the pack glyph, so that preview is
    /// requested at once.
    pub fn set_pack_icons(&mut self, pack_id: &str, rows: Vec<IconRow>) -> Vec<LibraryEffect> {
        self.previews.retain(|(id, _), _| id != pack_id);
        self.in_flight.retain(|(id, _)| id != pack_id);
        *self.generations.entry(pack_id.to_owned()).or_default() += 1;
        self.pack_errors.remove(pack_id);
        self.pack_icons.insert(pack_id.to_owned(), rows);
        self.place_current_reference();
        let imported = self
            .packs
            .iter()
            .any(|pack| pack.id == pack_id && pack.source == PackSource::Imported);
        if imported {
            self.request_previews(pack_id, &[0])
        } else {
            Vec::new()
        }
    }

    /// A pack's current icon generation.
    #[must_use]
    pub fn generation(&self, pack_id: &str) -> u64 {
        self.generations.get(pack_id).copied().unwrap_or_default()
    }

    /// One pack's icon load failed (`packErrors`, `onPackErrorsChanged`):
    /// it may be asked for again (`forgetFailedRequests`).
    pub fn set_pack_error(&mut self, pack_id: &str, message: impl Into<String>) {
        self.pack_errors.insert(pack_id.to_owned(), message.into());
        self.requested.remove(pack_id);
    }

    /// The palette deckd draws library previews in has changed: every pack the open dialogue shows (an open pack, or
    /// any pack read for a search) is read again, and every other pack's
    /// rows, previews and read mark are dropped, so it is read again when
    /// it is next shown.
    pub fn theme_changed(&mut self) -> Vec<LibraryEffect> {
        let shown: Vec<String> = if self.opened {
            self.requested
                .iter()
                .filter(|id| self.searching() || self.open_packs.contains(*id))
                .cloned() // clone: the reload list owns the ids beyond the set's borrow.
                .collect()
        } else {
            Vec::new()
        };
        let stale: Vec<String> = self
            .pack_icons
            .keys()
            .chain(&self.requested)
            .filter(|id| !shown.contains(id))
            .cloned() // clone: the drop list owns the ids beyond the maps' borrow.
            .collect();
        for id in &stale {
            self.pack_icons.remove(id);
            self.requested.remove(id);
            self.previews.retain(|(pack, _), _| pack != id);
            self.in_flight.retain(|(pack, _)| pack != id);
            *self.generations.entry(id.to_owned()).or_default() += 1;
        }
        shown
            .iter()
            .flat_map(|id| self.request_pack(id, true))
            .collect()
    }

    /// A host error shown when no pack can be listed (`statusText`).
    pub fn set_status(&mut self, text: impl Into<String>) {
        self.status_text = text.into();
    }

    /// The host is saving or loading: nothing applies or installs.
    pub fn set_busy(&mut self, busy: bool) {
        self.busy = busy;
    }

    /// The host fed back the session size (`sizeValue`).
    pub fn set_size(&mut self, size: LibrarySize) {
        self.size = size;
    }

    #[must_use]
    pub fn packs(&self) -> &[IconPack] {
        &self.packs
    }

    #[must_use]
    pub const fn size(&self) -> LibrarySize {
        self.size
    }

    #[must_use]
    pub fn search(&self) -> &str {
        &self.search
    }

    /// `searchText`: trimmed, lower-cased.
    fn search_text(&self) -> String {
        self.search.trim().to_lowercase()
    }

    #[must_use]
    pub fn searching(&self) -> bool {
        !self.search_text().is_empty()
    }

    #[must_use]
    pub fn is_pack_open(&self, pack_id: &str) -> bool {
        self.open_packs.contains(pack_id)
    }

    #[must_use]
    pub fn icons(&self, pack_id: &str) -> &[IconRow] {
        self.pack_icons.get(pack_id).map_or(&[], Vec::as_slice)
    }

    #[must_use]
    pub fn pack_error(&self, pack_id: &str) -> Option<&str> {
        self.pack_errors.get(pack_id).map(String::as_str)
    }

    #[must_use]
    pub fn selected(&self) -> Option<(&str, usize)> {
        self.selected
            .as_ref()
            .map(|(pack, index)| (pack.as_str(), *index))
    }

    /// The selected icon row (`selectedRow`).
    #[must_use]
    pub fn selected_row(&self) -> Option<&IconRow> {
        let (pack, index) = self.selected.as_ref()?;
        self.pack_icons.get(pack)?.get(*index)
    }

    fn pack_name(&self, pack_id: &str) -> &str {
        self.packs
            .iter()
            .find(|pack| pack.id == pack_id)
            .map_or("", |pack| pack.name.as_str())
    }

    /// The icon count over all packs (`totalIcons`).
    #[must_use]
    pub fn total_icons(&self) -> usize {
        self.packs.iter().map(|pack| pack.icon_count).sum()
    }

    /// The packs requested and not yet loaded or failed (`pendingPacks`).
    #[must_use]
    pub fn pending_packs(&self) -> usize {
        self.packs
            .iter()
            .filter(|pack| {
                self.requested.contains(&pack.id)
                    && !self.pack_icons.contains_key(&pack.id)
                    && !self.pack_errors.contains_key(&pack.id)
            })
            .count()
    }

    /// `iconMatches`: name, tags and pack name contain the
    /// search text.
    fn matches(&self, row: &IconRow, pack: &IconPack) -> bool {
        let needle = self.search_text();
        if needle.is_empty() {
            return true;
        }
        let text = format!("{} {} {}", row.name, row.tags.join(" "), pack.name).to_lowercase();
        text.contains(&needle)
    }

    /// The icon indexes a pack shows: every icon, or the search matches
    /// (`shown`).
    #[must_use]
    pub fn shown(&self, pack: &IconPack) -> Vec<usize> {
        self.icons(&pack.id)
            .iter()
            .enumerate()
            .filter(|(_, row)| self.matches(row, pack))
            .map(|(index, _)| index)
            .collect()
    }

    /// Whether the pack's grid shows (`expanded`).
    #[must_use]
    pub fn expanded(&self, pack: &IconPack) -> bool {
        if self.searching() {
            !self.shown(pack).is_empty()
        } else {
            self.is_pack_open(&pack.id)
        }
    }

    /// `visibleMatches`: `None` while not searching.
    #[must_use]
    pub fn visible_matches(&self) -> Option<usize> {
        self.searching()
            .then(|| self.packs.iter().map(|pack| self.shown(pack).len()).sum())
    }

    /// The centred empty text.
    #[must_use]
    pub fn empty_text(&self) -> Option<String> {
        if self.packs.is_empty() {
            return Some(if self.status_text.is_empty() {
                "Loading icon packs…".to_owned()
            } else {
                // clone: the result owns its own copy of the borrowed text or value.
                self.status_text.clone()
            });
        }
        (self.visible_matches() == Some(0)).then(|| {
            if self.pending_packs() > 0 {
                "Searching icon packs…".to_owned()
            } else {
                "No icons match this search".to_owned()
            }
        })
    }

    /// The search placeholder.
    #[must_use]
    pub fn placeholder(&self) -> String {
        let packs = self.packs.len();
        let icons = self.total_icons();
        format!(
            "Search icons · {packs}{}{icons}{}",
            if packs == 1 {
                " pack · "
            } else {
                " packs · "
            },
            if icons == 1 { " icon" } else { " icons" }
        )
    }

    /// The footer text.
    #[must_use]
    pub fn footer_text(&self) -> String {
        match (self.selected_row(), self.selected.as_ref()) {
            (Some(row), Some((pack, _))) => {
                format!("Selected · {} · {}", row.name, self.pack_name(pack))
            }
            _ => "No icon selected".to_owned(),
        }
    }

    #[must_use]
    pub fn can_apply(&self) -> bool {
        !self.busy
            && self
                .selected_row()
                .is_some_and(|row| !row.reference.is_empty())
    }

    #[must_use]
    pub const fn busy(&self) -> bool {
        self.busy
    }

    /// The pack under removal confirmation, `(id, name)`.
    #[must_use]
    pub fn remove_confirm(&self) -> Option<(&str, &str)> {
        self.remove_confirm
            .as_ref()
            .map(|(id, name)| (id.as_str(), name.as_str()))
    }

    /// The pending scroll-into-view request (the app turns it into a
    /// `scroll_to` with [`Self::reveal_offset`]).
    pub fn take_reveal(&mut self) -> Option<RevealTarget> {
        self.reveal.take()
    }

    fn request_pack(&mut self, pack_id: &str, force: bool) -> Vec<LibraryEffect> {
        if pack_id.is_empty() || (self.requested.contains(pack_id) && !force) {
            return Vec::new();
        }
        self.requested.insert(pack_id.to_owned());
        vec![LibraryEffect::RequestPack(pack_id.to_owned())]
    }

    fn request_all(&mut self) -> Vec<LibraryEffect> {
        // clone: the result owns its own copy of the borrowed text or value.
        let ids: Vec<String> = self.packs.iter().map(|pack| pack.id.clone()).collect();
        ids.iter()
            .flat_map(|id| self.request_pack(id, false))
            .collect()
    }

    fn set_pack_open(&mut self, pack_id: &str, open: bool) -> Vec<LibraryEffect> {
        if open {
            self.open_packs.insert(pack_id.to_owned());
            self.request_pack(pack_id, false)
        } else {
            self.open_packs.remove(pack_id);
            Vec::new()
        }
    }

    /// `userSetPackOpen`: a user's open or close; nothing
    /// while searching.
    pub fn user_set_pack_open(&mut self, pack_id: &str, open: bool) -> Vec<LibraryEffect> {
        if self.searching() {
            return Vec::new();
        }
        self.selection_touched = true;
        self.set_pack_open(pack_id, open)
    }

    /// Opens a closed pack and closes an open one (`togglePack`).
    pub fn toggle_pack(&mut self, pack_id: &str) -> Vec<LibraryEffect> {
        let open = !self.is_pack_open(pack_id);
        self.user_set_pack_open(pack_id, open)
    }

    /// Selects the icon at `index` of the pack.
    pub fn select(&mut self, pack_id: &str, index: usize) {
        self.selected = Some((pack_id.to_owned(), index));
        self.selection_touched = true;
    }

    /// Applies the selection: never while busy or without a reference.
    pub fn apply(&self) -> Option<LibraryEffect> {
        if !self.can_apply() {
            return None;
        }
        self.selected_row().cloned().map(LibraryEffect::Apply)
    }

    /// The search text changed (`onSearchingChanged`): a search needs every
    /// pack's rows.
    pub fn set_search(&mut self, text: impl Into<String>) -> Vec<LibraryEffect> {
        let was = self.searching();
        self.search = text.into();
        if self.searching() && !was {
            self.request_all()
        } else {
            Vec::new()
        }
    }

    /// Return in search (`focusFirstMatch`): select and focus
    /// the first shown tile in pack order. Never applies.
    pub fn focus_first_match(&mut self) -> Vec<LibraryEffect> {
        let searching = self.searching();
        let found = self.packs.iter().find_map(|pack| {
            if !searching && !self.is_pack_open(&pack.id) {
                return None;
            }
            let shown = self.shown(pack);
            // clone: the result owns its own copy of the borrowed text or value.
            shown.first().map(|index| (pack.id.clone(), *index))
        });
        let Some((pack_id, index)) = found else {
            return Vec::new();
        };
        self.select(&pack_id, index);
        // clone: the reveal and the focus both name the pack.
        self.reveal = Some(RevealTarget::Tile(pack_id.clone(), 0));
        vec![LibraryEffect::Focus(focus::grid(&pack_id))]
    }

    /// The position of the selected tile in a pack's shown list.
    fn position(&self, pack: &IconPack) -> Option<usize> {
        let (selected_pack, index) = self.selected.as_ref()?;
        if *selected_pack != pack.id {
            return None;
        }
        self.shown(pack).iter().position(|shown| shown == index)
    }

    /// `moveTo(position)` in a pack's grid, clamped
    /// ([`super::grid_step`]).
    fn move_to(&mut self, pack_id: &str, position: Option<usize>, delta: isize) {
        let Some(pack) = self.packs.iter().find(|pack| pack.id == pack_id) else {
            return;
        };
        let shown = self.shown(pack);
        let Some(position) = super::grid_step(position, delta, shown.len()) else {
            return;
        };
        if let Some(index) = shown.get(position).copied() {
            self.select(pack_id, index);
            self.reveal = Some(RevealTarget::Tile(pack_id.to_owned(), position));
        }
    }

    /// Arrows in a focused grid: ±1, ±a row, clamped; from no
    /// selection the first tile counts as the start.
    pub fn grid_move(&mut self, pack_id: &str, delta: isize) {
        let at = self
            .packs
            .iter()
            .find(|pack| pack.id == pack_id)
            .and_then(|pack| self.position(pack));
        self.move_to(pack_id, at, delta);
    }

    /// A grid gained focus (`onActiveFocusChanged: if (activeFocus &&
    /// position < 0) moveTo(0)`): the app calls this when its focus
    /// model lands on [`focus::grid`].
    pub fn grid_focused(&mut self, pack_id: &str) {
        let has_position = self
            .packs
            .iter()
            .find(|pack| pack.id == pack_id)
            .and_then(|pack| self.position(pack))
            .is_some();
        if !has_position {
            self.move_to(pack_id, Some(0), 0);
        }
    }

    /// `askRemove`: imported packs only.
    pub fn ask_remove(&mut self, pack_id: &str) {
        let Some(pack) = self.packs.iter().find(|pack| pack.id == pack_id) else {
            return;
        };
        if !pack.removable {
            return;
        }
        let name = if pack.name.is_empty() {
            // clone: the result owns its own copy of the borrowed text or value.
            pack.id.clone()
        } else {
            // clone: the result owns its own copy of the borrowed text or value.
            pack.name.clone()
        };
        // clone: the result owns its own copy of the borrowed text or value.
        self.remove_confirm = Some((pack.id.clone(), name));
    }

    /// `revealPack`: open and load a pack once listed (after
    /// an install).
    pub fn reveal_pack(&mut self, pack_id: &str) -> Vec<LibraryEffect> {
        self.pending_reveal = Some(pack_id.to_owned());
        self.sync_packs()
    }

    /// Reconciles the session with the host's pack list (`syncPacks`).
    fn sync_packs(&mut self) -> Vec<LibraryEffect> {
        let mut effects = Vec::new();
        if !self.opened || self.packs.is_empty() {
            return effects;
        }
        if !self.initial_placed {
            self.initial_placed = true;
            // clone: the result owns its own copy of the borrowed text or value.
            if let Some(first) = self.packs.first().map(|pack| pack.id.clone()) {
                effects.extend(self.set_pack_open(&first, true));
            }
            // Finding the key's current icon needs every pack's rows.
            if !self.current_reference.is_empty() {
                effects.extend(self.request_all());
            }
        }
        if let Some(target) = self.pending_reveal.take() {
            if self.packs.iter().any(|pack| pack.id == target) {
                effects.extend(self.set_pack_open(&target, true));
                effects.extend(self.request_pack(&target, true));
            } else {
                self.pending_reveal = Some(target);
            }
        }
        if let Some((pack, _)) = &self.selected
            && !self.packs.iter().any(|row| row.id == *pack)
        {
            self.selected = None;
        }
        if self.searching() {
            effects.extend(self.request_all());
        }
        self.place_current_reference();
        effects
    }

    /// `placeCurrentReference`: before the user chooses
    /// anything, open the pack holding the key's current icon, selected.
    fn place_current_reference(&mut self) {
        if !self.opened || self.current_reference.is_empty() || self.selection_touched {
            return;
        }
        let found = self.packs.iter().find_map(|pack| {
            self.icons(&pack.id)
                .iter()
                .position(|row| row.reference == self.current_reference)
                // clone: the result owns its own copy of the borrowed text or value.
                .map(|index| (pack.id.clone(), index))
        });
        if let Some((pack_id, index)) = found {
            self.open_packs.clear();
            // clone: the result owns its own copy of the borrowed text or value.
            self.open_packs.insert(pack_id.clone());
            // `select()` marks the session touched: a later pack
            // batch never re-places the selection or closes the packs opened
            // since, such as a pack revealed after an install.
            self.select(&pack_id, index);
        }
    }

    /// Applies one event and returns the host's effects.
    pub fn update(&mut self, event: IconLibraryEvent) -> Vec<LibraryEffect> {
        match event {
            IconLibraryEvent::Search(text) => self.set_search(text),
            IconLibraryEvent::SearchSubmit => self.focus_first_match(),
            IconLibraryEvent::Size(value) => {
                let Some(size) = LibrarySize::from_value(&value) else {
                    return Vec::new();
                };
                self.size = size;
                vec![LibraryEffect::Size(size)]
            }
            IconLibraryEvent::TogglePack(id) => {
                // clone: the result owns its own copy of the borrowed text or value.
                self.reveal = Some(RevealTarget::PackRow(id.clone()));
                self.toggle_pack(&id)
            }
            IconLibraryEvent::OpenPack(id, open) => self.user_set_pack_open(&id, open),
            IconLibraryEvent::AskRemove(id) => {
                self.ask_remove(&id);
                if self.remove_confirm.is_some() {
                    vec![LibraryEffect::Focus(focus::confirm_cancel())]
                } else {
                    Vec::new()
                }
            }
            IconLibraryEvent::ConfirmRemove => self
                .remove_confirm
                .take()
                .map(|(id, _)| vec![LibraryEffect::Remove(id)])
                .unwrap_or_default(),
            IconLibraryEvent::CancelRemove | IconLibraryEvent::ConfirmDismiss(_) => {
                let pack = self.remove_confirm.take();
                pack.map(|(id, _)| vec![LibraryEffect::Focus(focus::pack(&id))])
                    .unwrap_or_default()
            }
            IconLibraryEvent::Retry(id) => self.request_pack(&id, true),
            IconLibraryEvent::Select(id, index) => {
                self.select(&id, index);
                vec![LibraryEffect::Focus(focus::grid(&id))]
            }
            IconLibraryEvent::Activate(id, index) => {
                self.select(&id, index);
                self.apply().into_iter().collect()
            }
            IconLibraryEvent::GridMove(id, delta) => {
                self.grid_move(&id, delta);
                Vec::new()
            }
            IconLibraryEvent::GridApply | IconLibraryEvent::UseIcon => {
                self.apply().into_iter().collect()
            }
            IconLibraryEvent::Install => {
                if self.busy {
                    Vec::new()
                } else {
                    vec![LibraryEffect::Install]
                }
            }
            IconLibraryEvent::Dismiss(_) => vec![LibraryEffect::Close],
            IconLibraryEvent::Focus(id) => vec![LibraryEffect::Focus(id)],
            IconLibraryEvent::NeedPreviews(id, indexes) => self.request_previews(&id, &indexes),
        }
    }

    /// Whether a tile's preview was decoded or refused already.
    #[must_use]
    pub fn preview(&self, pack_id: &str, index: usize) -> Option<&PreviewSlot> {
        self.previews.get(&(pack_id.to_owned(), index))
    }

    /// The tiles of `indexes` whose preview is still undecoded.
    #[must_use]
    pub fn missing_previews(&self, pack_id: &str, indexes: &[usize]) -> Vec<usize> {
        indexes
            .iter()
            .copied()
            .filter(|index| self.preview(pack_id, *index).is_none())
            .collect()
    }

    /// The decode request for these tiles: every preview neither decoded
    /// nor already in flight. A tile without preview bytes is settled as
    /// empty at once.
    pub fn request_previews(&mut self, pack_id: &str, indexes: &[usize]) -> Vec<LibraryEffect> {
        let mut previews = Vec::new();
        for index in self.missing_previews(pack_id, indexes) {
            let key = (pack_id.to_owned(), index);
            if self.in_flight.contains(&key) {
                continue;
            }
            let bytes = self
                .icons(pack_id)
                .get(index)
                .and_then(|row| row.preview.as_ref())
                .map(Arc::clone); // clone: the decode task shares the untrusted bytes.
            match bytes {
                Some(bytes) => {
                    self.in_flight.insert(key);
                    previews.push((index, bytes));
                }
                None => {
                    self.previews.insert(key, PreviewSlot::Failed);
                }
            }
        }
        if previews.is_empty() {
            return Vec::new();
        }
        vec![LibraryEffect::DecodePreviews {
            pack: pack_id.to_owned(),
            generation: self.generation(pack_id),
            previews,
        }]
    }

    /// Stores a decode result from the app's blocking task; a result for an
    /// older generation of the pack is dropped.
    pub fn insert_preview(
        &mut self,
        pack_id: &str,
        generation: u64,
        index: usize,
        preview: Option<Preview>,
    ) {
        let key = (pack_id.to_owned(), index);
        if generation != self.generation(pack_id) {
            return;
        }
        self.in_flight.remove(&key);
        self.previews
            .insert(key, preview.map_or(PreviewSlot::Failed, PreviewSlot::Ready));
    }

    /// The square tile side for a scroller width (`tileSize`).
    #[must_use]
    pub fn tile_size(&self, width: f32) -> f32 {
        let columns = self.size.columns();
        let gaps = count(columns - 1) * GAP;
        ((width - 2.0 * GRID_SIDE - gaps) / count(columns))
            .floor()
            .max(8.0)
    }

    /// The scroll offset that brings `target` into view with 8 px of air
    /// (`reveal(item)`), or `None` when it already shows.
    /// `width` is the scroller's width: the dialogue's minus its 2 px edges.
    #[must_use]
    pub fn reveal_offset(
        &self,
        target: &RevealTarget,
        scroll_y: f32,
        viewport_height: f32,
        width: f32,
    ) -> Option<f32> {
        let (top, height) = self.item_box(target, width)?;
        let bottom = top + height;
        let content = self.content_height(width);
        if top < scroll_y {
            Some((top - 8.0).max(0.0))
        } else if bottom > scroll_y + viewport_height {
            Some(
                (bottom - viewport_height + 8.0)
                    .min(content - viewport_height)
                    .max(0.0),
            )
        } else {
            None
        }
    }

    fn grid_height(&self, shown: usize, width: f32) -> f32 {
        let rows = shown.div_ceil(self.size.columns());
        if rows == 0 {
            return 0.0;
        }
        let tile = self.tile_size(width);
        count(rows) * tile + count(rows - 1) * GAP + 2.0 * GRID_TOP + RULE
    }

    /// What an assistive-technology Activate on `id` does when `id` is a
    /// tile this session shows ([`focus::tile`]): a pointer click's
    /// [`IconLibraryEvent::Select`], which focuses the pack's grid and
    /// selects the tile (`onClicked`). The screen
    /// applies it for `KeyRoute::Activate(id)`. `None` for any other id.
    #[must_use]
    pub fn tile_activation(&self, id: &FocusId) -> Option<IconLibraryEvent> {
        let (index, pack_id) = id.0.strip_prefix(focus::TILE_PREFIX)?.split_once('.')?;
        let index = index.parse::<usize>().ok()?;
        let pack = self.packs.iter().find(|pack| pack.id == pack_id)?;
        (self.expanded(pack) && self.shown(pack).contains(&index))
            // clone: the event owns the pack's id.
            .then(|| IconLibraryEvent::Select(pack.id.clone(), index))
    }

    pub(super) fn failure_visible(&self, pack: &IconPack) -> bool {
        self.pack_errors.contains_key(&pack.id)
            && self.icons(&pack.id).is_empty()
            && !self.searching()
            && self.is_pack_open(&pack.id)
    }

    /// The content height of the pack column at `width`.
    #[must_use]
    pub fn content_height(&self, width: f32) -> f32 {
        self.packs
            .iter()
            .map(|pack| self.pack_height(pack, width))
            .sum()
    }

    fn pack_height(&self, pack: &IconPack, width: f32) -> f32 {
        let shown = self.shown(pack);
        if self.searching() && shown.is_empty() {
            return 0.0;
        }
        let mut height = PACK_ROW;
        if self.failure_visible(pack) {
            height += FAILURE_ROW;
        }
        if self.expanded(pack) && !shown.is_empty() {
            height += self.grid_height(shown.len(), width);
        }
        height
    }

    fn item_box(&self, target: &RevealTarget, width: f32) -> Option<(f32, f32)> {
        let mut y = 0.0;
        for pack in &self.packs {
            let pack_id = match target {
                RevealTarget::PackRow(id) | RevealTarget::Tile(id, _) => id,
            };
            if pack.id == *pack_id {
                return Some(match target {
                    RevealTarget::PackRow(_) => (y, PACK_ROW),
                    RevealTarget::Tile(_, position) => {
                        let mut top = y + PACK_ROW + GRID_TOP;
                        if self.failure_visible(pack) {
                            top += FAILURE_ROW;
                        }
                        let tile = self.tile_size(width);
                        let row = position / self.size.columns();
                        (top + count(row) * (tile + GAP), tile)
                    }
                });
            }
            y += self.pack_height(pack, width);
        }
        None
    }
}

#[cfg(test)]
mod impl_tests;
