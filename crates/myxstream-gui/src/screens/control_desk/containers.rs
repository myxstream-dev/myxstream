//! Touch-strip choices, container staging, action trees and drag admission.
//! `child_specs` holds nested control specifications, slot metadata and write projection.

mod child_specs;

pub(super) use child_specs::{
    builtin_control_spec, child_container_input, child_list, container_children,
    container_slot_value, input_child_list, nested_control_spec, set_child_destination, slot_label,
    stage_child_metadata, top_level_control_spec,
};

use super::*;

/// One Touch Strip picker row: None, Follow,
/// a packaged pattern or Custom image…; then Copy to all other pages…,
/// an action, never a background.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TouchChoice {
    None,
    Source(TouchSource),
    Custom,
    CopyToPages,
}

impl TouchChoice {
    /// The picker's value spelling (`touchStripValue`).
    pub(super) const fn value(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Source(source) => touch_source_id(source),
            Self::Custom => "custom",
            Self::CopyToPages => "copy-pages",
        }
    }
}

/// The open Touch Strip picker: its overlay, keyboard-current row, and
/// whether Copy to all other pages… is enabled.
#[derive(Clone, Debug)]
pub(super) struct TouchPicker {
    pub(super) entry: EntryId,
    pub(super) current: usize,
    pub(super) copy_enabled: bool,
    pub(super) opener: FocusId,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum EditMenuTarget {
    Deck,
    Tray {
        parent: Selection,
        member: Option<usize>,
    },
}

/// Contextual edit menu for the control selected at invocation time.
#[derive(Clone, Debug)]
pub(super) struct EditMenu {
    pub(super) entry: EntryId,
    pub(super) anchor: Rectangle,
    pub(super) state: MenuState,
    pub(super) enablement: EditMenuEnablement,
}

#[derive(Clone, Copy, Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the edit commands and key-only background command have independent enablement"
)]
pub(super) struct EditMenuEnablement {
    pub(super) copy: bool,
    pub(super) paste_only: bool,
    pub(super) paste: bool,
    /// "Copy to all other pages…", offered on the Infobar only:
    /// enabled with a control there and another page in the profile.
    pub(super) copy_pages: Option<bool>,
    pub(super) remove: bool,
    pub(super) undo: bool,
    pub(super) page_background: bool,
    /// The touch strip's background picker, on a dial's menu: a right-click
    /// on a segment is the dial's, so the picker's pointer route is
    /// this row.
    pub(super) strip_background: bool,
}

impl EditMenuEnablement {
    pub(super) fn rows(self) -> Vec<MenuRow<'static>> {
        let paste = MenuRow::new("Paste", "paste")
            .object_name("editPaste")
            .enabled(self.paste);
        if self.paste_only {
            return vec![paste];
        }
        let mut rows = vec![
            MenuRow::new("Copy", "copy")
                .object_name("editCopy")
                .enabled(self.copy),
            paste,
        ];
        if let Some(enabled) = self.copy_pages {
            // With the other copy verbs, above Remove.
            rows.push(
                MenuRow::new("Copy to all other pages…", "copy.pages")
                    .object_name("editCopyToPages")
                    .enabled(enabled),
            );
        }
        rows.extend([
            MenuRow::new("Remove", "remove")
                .object_name("editRemove")
                .destructive(true)
                .enabled(self.remove),
            MenuRow::new("Undo", "undo")
                .object_name("editUndo")
                .divider_before(true)
                .enabled(self.undo),
        ]);
        if self.page_background {
            rows.push(
                MenuRow::new("Key background…", "page.appearance")
                    .object_name("editPageBackground")
                    .divider_before(true),
            );
        }
        if self.strip_background {
            rows.push(
                MenuRow::new("Touch strip background…", "touch.background")
                    .object_name("editTouchStripBackground")
                    .divider_before(true),
            );
        }
        rows
    }

    pub(super) const fn allows(self, value: &str) -> bool {
        match value.as_bytes() {
            b"copy" => self.copy,
            b"paste" => self.paste,
            b"copy.pages" => matches!(self.copy_pages, Some(true)),
            b"remove" => self.remove,
            b"undo" => self.undo,
            b"page.appearance" => self.page_background,
            b"touch.background" => self.strip_background,
            _ => false,
        }
    }
}

/// The scope of "Copy to all other pages…" on the shown page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct InfobarCopy {
    /// The profile's other pages.
    pub(super) others: usize,
    /// How many of them already hold an Infobar control.
    pub(super) replaced: usize,
    /// The copied control's action name.
    pub(super) name: String,
}

impl InfobarCopy {
    /// The confirmation body.
    pub(super) fn body(&self) -> String {
        infobar_copy_body(self.others, self.replaced, &self.name)
    }
}

/// "Copy to all other pages?"'s body: the other pages first, then how many
/// of them are replaced, with the copied action's name.
/// The progress notice of an Infobar copy.
pub(super) const INFOBAR_COPY_NOTICE: &str = "Copying the Infobar to ";

/// The scope of the touch strip's "Copy to all other pages…" on the
/// shown page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct TouchStripCopy {
    /// The profile's other pages.
    pub(super) others: usize,
    /// How many of them already have a strip background.
    pub(super) replaced: usize,
    /// What the copied background is.
    pub(super) background: CopiedBackground,
}

/// The copied background as the confirmation names it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum CopiedBackground {
    /// A built-in, by the picker's label.
    Named(String),
    /// A custom image.
    Image,
    /// A plain colour (the CLI can set one; the picker cannot).
    Colour,
}

/// The touch strip's "Copy to all other pages?" body: the other pages
/// first, then how many of them are replaced.
pub(crate) fn touch_strip_copy_body(
    others: usize,
    replaced: usize,
    background: &CopiedBackground,
) -> String {
    let pages = if others == 1 {
        "the 1 other page".to_owned()
    } else {
        format!("the {others} other pages")
    };
    let gets = match background {
        CopiedBackground::Named(name) => format!("“{name}”"),
        CopiedBackground::Image => "this image".to_owned(),
        CopiedBackground::Colour => "this colour".to_owned(),
    };
    let scope = format!("The touch strip on {pages} gets {gets}.");
    match (replaced, others) {
        (0, _) => scope,
        (1, 1) => format!("{scope} It already has a background, which is replaced."),
        (all, others) if all == others => {
            format!("{scope} All {all} already have a background, which is replaced.")
        }
        (1, _) => format!("{scope} 1 of them already has a background, which is replaced."),
        (some, _) => {
            format!("{scope} {some} of them already have a background, which is replaced.")
        }
    }
}

/// The progress notice of a touch-strip copy.
pub(super) const TOUCH_STRIP_COPY_NOTICE: &str = "Copying the touch strip background to ";

/// A click/Return placement waiting for its 350 ms commit
/// (`placeAction` → `markEdited` → `liveCommitTimer`).
#[derive(Clone, Debug)]
pub(super) struct PendingAssign {
    pub(super) action: ActionRefInput,
    pub(super) controller: Controller,
    pub(super) selection: Selection,
    /// The deck, profile and page the action was placed on: the commit
    /// writes there, whatever is shown 350 ms later.
    pub(super) target: Scope,
}

#[derive(Clone, Debug)]
pub(super) struct Scope {
    pub(super) device: DeviceId,
    pub(super) profile: Id,
    pub(super) page: Id,
    pub(super) revision: Revision,
    pub(super) profile_revision: Revision,
    pub(super) columns: usize,
    pub(super) rows: usize,
    pub(super) dials: usize,
    /// The deck has the Neo Infobar slot.
    pub(super) infobar: bool,
}

#[derive(Clone, Debug)]
pub(super) struct ControlDrag {
    pub(super) device: DeviceId,
    pub(super) profile: Id,
    /// The immutable page whose occupied slot started the drag.
    pub(super) source_page: Id,
    /// The page currently accepting the rebased drag after hold navigation.
    pub(super) page: Id,
    pub(super) revision: Revision,
    pub(super) profile_revision: Revision,
    pub(super) absorbed_revision: bool,
    pub(super) control: Id,
    pub(super) controller: Controller,
    pub(super) source: Selection,
}

#[derive(Clone, Debug)]
pub(super) struct CrossMove {
    /// The source was a top-level page slot rather than a tray child. On
    /// acceptance the target tray owns selection and focus.
    pub(super) source_is_page: bool,
    pub(super) source_parent: Selection,
    pub(super) source_index: usize,
    /// Where the moved tile was drawn, read before the write: its Switch
    /// row (`None` outside a Switch) and its position in that row, or its
    /// Trigger or Key Logic slot. After a move the tile now at that
    /// position, else the row's Add slot (or the emptied slot), takes
    /// focus.
    pub(super) source_row: Option<i64>,
    pub(super) source_position: usize,
    pub(super) source_slot: Option<String>,
    pub(super) source_name: String,
    pub(super) target_name: String,
    pub(super) target: Selection,
    pub(super) close_source_tray: bool,
    /// The deck link generation of the move or copy. `busy` admits one
    /// mutation at a time, so the reply of that generation is this move's.
    pub(super) generation: Generation,
    pub(super) confirmation: String,
    pub(super) remove_source: bool,
    pub(super) source_write: Option<ControlWrite>,
}

#[derive(Clone, Debug)]
pub(super) struct TrayMoveOutHistory {
    pub(super) source_parent: Selection,
    pub(super) source_index: usize,
    pub(super) target: Selection,
    pub(super) undone: bool,
    /// The history entry that reverses the move next (its undo entry, or
    /// once undone its redo entry), by [`ControlDesk::history_head`].
    pub(super) entry: Option<Revision>,
    pub(super) device: DeviceId,
    pub(super) profile: Id,
    pub(super) page: Id,
}

/// A container removed from the page: undoing the removal selects the restored
/// container, which opens its tray; redoing it removes it again.
#[derive(Clone, Debug)]
pub(super) struct ContainerRemovalHistory {
    pub(super) container: Selection,
    pub(super) undone: bool,
    /// The history entry that reverses the removal next, as for
    /// [`TrayMoveOutHistory::entry`].
    pub(super) entry: Option<Revision>,
    pub(super) device: DeviceId,
    pub(super) profile: Id,
    pub(super) page: Id,
}

/// Where a deck key's write leaves the selection once deckd accepts it:
/// the control it acted on (`source`) and the
/// slot the selection follows (`target`). `moves` is set when the control
/// itself moved (Shift+arrows), so an open tray follows its container.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DeckKeyFollow {
    pub(super) source: Selection,
    pub(super) target: Selection,
    pub(super) moves: bool,
}

/// A page control on the clipboard.
#[derive(Clone, Debug)]
pub(super) struct ClipboardControl {
    pub(super) source: ClipboardSource,
    pub(super) controller: Controller,
    /// The control's action name, as the confirmations name it.
    pub(super) name: String,
}

#[derive(Clone, Debug)]
pub(super) enum ClipboardSource {
    /// A copied control still on the page: a paste copies it with fresh
    /// ids (`control.copy`).
    Placed {
        device: DeviceId,
        profile: Id,
        control: Id,
    },
    /// A cut control: its slot is empty, so a paste writes it back as it
    /// was (`control.set`).
    Cut(Box<ControlSpec>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum ActionChoice {
    Builtin(usize),
    Plugin { provider: usize, action: usize },
}

#[derive(Clone, Debug)]
pub(super) struct ActionRowVm {
    pub(super) kind: RowKind,
    pub(super) key: String,
    pub(super) parent: String,
    pub(super) label: String,
    pub(super) description: String,
    pub(super) meta: String,
    pub(super) glyph: String,
    pub(super) icon: Option<String>,
    pub(super) color: String,
    pub(super) open: bool,
    pub(super) compatible: bool,
    pub(super) choice: Option<ActionChoice>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct ActionTreeVm {
    pub(super) rows: Vec<ActionRowVm>,
}

#[derive(Clone, Debug)]
pub(super) struct ContainerTileVm {
    pub(super) stored_index: usize,
    /// Stable within the authored container, unlike the stored position.
    pub(super) face_key: String,
    pub(super) label: String,
    /// Exact first caption line drawn under this tile.
    pub(super) caption: String,
    pub(super) summary: String,
    pub(super) summary_warning: bool,
    pub(super) timing: String,
    pub(super) glyph: String,
    /// The contained action, for its catalogue glyph when its face names
    /// none.
    pub(super) action: StoredActionRef,
    pub(super) controller: Controller,
    pub(super) list: Option<i64>,
    pub(super) slot: Option<String>,
    pub(super) missing: bool,
    pub(super) missing_plugin: String,
}

#[derive(Debug)]
pub(super) struct ActionTreeRows<'a>(pub(super) Vec<TreeRow<'a>>);

self_cell::self_cell!(
    pub(super) struct ActionTreeProjection {
        owner: ActionTreeVm,

        #[covariant]
        dependent: ActionTreeRows,
    }

    impl {Debug}
);

#[derive(Clone, Debug)]
pub(super) struct ActionDrag {
    pub(super) device: DeviceId,
    pub(super) profile: Id,
    pub(super) page: Id,
    pub(super) revision: Revision,
    pub(super) profile_revision: Revision,
    pub(super) absorbed_revision: bool,
    pub(super) action: ActionChoice,
    pub(super) controller: Controller,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SelectKind {
    Device,
    Profile,
}

#[derive(Clone, Debug)]
pub(super) struct SelectMenu {
    pub(super) entry: EntryId,
    pub(super) kind: SelectKind,
    pub(super) anchor: Rectangle,
    pub(super) state: MenuState,
}

/// The product root installs its editor host here. A dirty form may allow the pending
/// navigation only after it has synchronously staged/submitted the current
/// value; `false` keeps the current device/profile and loses nothing.
pub trait EditorFlushHook: std::fmt::Debug + Send {
    fn flush_dirty_editor(&mut self) -> EditorFlushResult;
}

/// Result of asking the product editor host to commit before navigation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditorFlushResult {
    /// The product host must ask the registered editor to stage its edit.
    Requested,
    Staged,
    /// The form can leave immediately.
    Departed,
    /// The form can leave immediately, with a write still in flight.
    Writing,
    Refused,
}

#[derive(Debug, Default)]
pub(super) struct UnwiredEditorFlush;

impl EditorFlushHook for UnwiredEditorFlush {
    fn flush_dirty_editor(&mut self) -> EditorFlushResult {
        EditorFlushResult::Requested
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum PendingNavigation {
    SetupChooser,
    Device(DeviceId),
    Profile(Id),
    Page(String),
    Slot {
        selection: Selection,
        menu: Option<Rectangle>,
    },
    EnterSlot(Selection),
    /// An arrow from the focused canvas stop: the slot is
    /// selected, a docked editor follows it, and focus moves onto it.
    Rove(Selection),
    AudioTarget {
        channel_id: Option<String>,
        mix_id: Option<String>,
    },
    Actions {
        tab: ActionTab,
        pointer: bool,
    },
    Container(ContainerCommand),
}

impl PendingNavigation {
    pub(super) const fn mutates_catalogue(&self) -> bool {
        matches!(
            self,
            Self::Profile(_)
                | Self::Page(_)
                | Self::Container(
                    ContainerCommand::Insert { .. }
                        | ContainerCommand::Move(_)
                        | ContainerCommand::MoveList(_)
                        | ContainerCommand::MoveSlot(_)
                        | ContainerCommand::Remove
                        | ContainerCommand::Cut
                        | ContainerCommand::Duplicate
                        | ContainerCommand::Paste
                )
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ContainerCommand {
    Back,
    Close,
    /// The tray's Close button: closes the tray with the closed line.
    CloseButton,
    Select(usize),
    SelectTile {
        index: usize,
        menu: Option<Rectangle>,
    },
    SelectInList {
        list: i64,
        index: usize,
    },
    List(i64),
    Slot(String),
    ContextSlot {
        slot: String,
        anchor: Rectangle,
    },
    Insert {
        choice: ActionChoice,
        at: Option<usize>,
        focus_tile: bool,
    },
    Move(isize),
    MoveList(isize),
    MoveSlot(isize),
    Remove,
    Cut,
    Duplicate,
    Copy,
    Paste,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag mirrors one independent editor host event; they combine freely"
)]
pub(super) struct EditorStatus {
    pub(super) dirty: bool,
    pub(super) invalid: bool,
    pub(super) awaiting_echo: bool,
    /// The editor holds a form-edit conflict (the footer's "Conflict").
    pub(super) conflict: bool,
}

/// Where a Control Desk operation is allowed to surface.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum NoticeClass {
    /// The changed deck and save state are the confirmation.
    Routine,
    /// Short-lived page/profile navigation belongs in the footer status.
    Progress,
    /// A stage confirmation stays in the footer, with no timeout, until the
    /// next stage command or the stage closes; it is announced politely.
    Status,
    /// A declined user request is a warning toast.
    Refusal,
}

pub(super) fn notice_class(text: &str) -> NoticeClass {
    if text.starts_with("Showing “")
        || text.starts_with("Switching to “")
        || text.starts_with(INFOBAR_COPY_NOTICE)
        || text.starts_with(TOUCH_STRIP_COPY_NOTICE)
    {
        NoticeClass::Progress
    } else if text.ends_with(" · Ctrl+Z undoes")
        || (text.starts_with("Copied ")
            && text.ends_with(" · Ctrl+V pastes it after the selection"))
        // A page control's copy: `Copied Mute`.
        || (text.starts_with("Copied ") && !text.contains(" · "))
    {
        NoticeClass::Status
    } else if matches!(
        text,
        "Action prepared for this control."
            | "Adding the action…"
            | "Pasting the action…"
            | "Creating the control live…"
            | "Copying the control live…"
            | "Moving the control live…"
            | "Removing assignment live…"
    ) {
        NoticeClass::Routine
    } else {
        NoticeClass::Refusal
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DropAddress {
    pub(super) page: Id,
    pub(super) kind: SlotKind,
    pub(super) index: usize,
}

pub(super) fn parse_drop_target(target: &DropTargetId) -> Option<DropAddress> {
    let mut fields = target.0.rsplitn(3, ':');
    let index = fields.next()?.parse().ok()?;
    let kind = match fields.next()? {
        "key" => SlotKind::Key,
        "dial" => SlotKind::Dial,
        "infobar" => SlotKind::Infobar,
        _ => return None,
    };
    let page = Id::new(fields.next()?.to_owned()).ok()?;
    Some(DropAddress { page, kind, index })
}

pub(super) fn compatible_slot(controller: Controller, kind: SlotKind) -> bool {
    matches!(
        (controller, kind),
        (Controller::Keypad, SlotKind::Key)
            | (Controller::Encoder, SlotKind::Dial)
            | (Controller::Neo, SlotKind::Infobar)
    )
}

impl ControlDesk {
    /// The virtual deck whose surface the toolbar's Show on screen / Hide
    /// reflects: the shown deck, when it is virtual. While the Control
    /// workspace is up the root polls it with Settings' five-second poll.
    pub(crate) fn watched_virtual_surface(deck: &DeckLinkState) -> Option<DeviceId> {
        let shown = deck.shown()?;
        deck.model()
            .device(shown)
            .is_some_and(|device| device.parts().is_virtual)
            .then(|| shown.clone()) // clone: the poll owns the watched id.
    }
}

/// The device options: every drawable deck,
/// connected or remembered, with its state. The trigger
/// keeps the shown deck in this set even while it is waiting for set-up; the
/// menu applies the prepared-only policy below.
pub(super) fn device_options(deck: &DeckLinkState) -> Vec<(SelectOption<'_>, &'static str)> {
    deck.model()
        .devices
        .iter()
        .map(|device| {
            let parts = device.parts();
            let (state, status) = if parts.connected {
                ("Connected", IconStatus::Success)
            } else {
                ("Disconnected", IconStatus::Neutral)
            };
            let name = deck_display_name(device);
            let description = crate::models::deck_display_name::device_selector_description(
                device,
                &deck.model().devices,
                false,
            );
            let option = SelectOption::new(parts.device_id.as_str(), name)
                .description(description)
                .icon("▦", status);
            (option, state)
        })
        .collect()
}

pub(super) fn device_selector_name(deck: &DeckLinkState) -> &'static str {
    if deck.shown().is_some_and(|shown| {
        deck.model().devices.iter().any(|device| {
            let parts = device.parts();
            parts.device_id == *shown && parts.is_virtual
        })
    }) {
        "Known virtual deck"
    } else {
        "Known physical deck"
    }
}

/// The profile options: ordinary profiles only, with the configured default
/// carried as its description.
pub(super) fn profile_options(deck: &DeckLinkState) -> Vec<SelectOption<'_>> {
    profile_options_for(deck, deck.shown())
}

pub(super) fn profile_options_for<'a>(
    deck: &'a DeckLinkState,
    device: Option<&DeviceId>,
) -> Vec<SelectOption<'a>> {
    profile_options_from_view(device.and_then(|device| deck.model().authoring.get(device)))
}

pub(super) fn profile_options_from_view(view: Option<&AuthoringView>) -> Vec<SelectOption<'_>> {
    let Some(view) = view else {
        return Vec::new();
    };
    let Some(collection) = view.collection.as_ref() else {
        return Vec::new();
    };
    let collection = collection.parts();
    let default = collection.context.parts().default_profile_id.as_ref();
    collection
        .profile_order
        .as_slice()
        .iter()
        .filter_map(|id| view.profile(id))
        .map(|profile| {
            let parts = profile.parts();
            let option = SelectOption::new(parts.id.as_str(), parts.name.as_str());
            if Some(&parts.id) == default {
                option.description("Default")
            } else {
                option
            }
        })
        .collect()
}

pub(super) const fn selection_kind(selection: Selection) -> SlotKind {
    match selection {
        Selection::Key(_) => SlotKind::Key,
        Selection::Dial(_) => SlotKind::Dial,
        Selection::Infobar => SlotKind::Infobar,
    }
}

pub(super) fn slot_index(selection: Selection) -> Option<SlotIndex> {
    SlotIndex::new(i64::try_from(selection.index()).ok()?)
}

pub(super) fn page_control(page: &Page, selection: Selection) -> Option<&Control> {
    match selection {
        Selection::Key(index) => page.keys.as_slice().get(index).and_then(Option::as_ref),
        Selection::Dial(index) => page.dials.as_slice().get(index).and_then(Option::as_ref),
        Selection::Infobar => match &page.infobar {
            Patch::Set(control) => Some(control),
            Patch::Absent | Patch::Clear => None,
        },
    }
}

/// Where an add into a container goes.
#[derive(Clone, Debug)]
pub(super) struct TrayInsertTarget {
    pub(super) parent: Selection,
    /// A Switch's list.
    pub(super) list: Option<i64>,
    /// A Trigger's or Key Logic's slot.
    pub(super) slot: Option<String>,
    /// The actions shown in the list, against its share of the cap; `None`
    /// counts every action.
    pub(super) shown: Option<usize>,
    /// An add goes after this action, else at the end.
    pub(super) selected: Option<usize>,
}

/// The icon of a dragged tile's ghost.
#[derive(Debug)]
pub(crate) enum ContainerDragIcon<'a> {
    /// A `glyph:<id>:<role>` reference, without its prefix.
    Glyph(&'a str),
    /// The action, whose catalogue entry names its glyph.
    Action(&'a StoredActionRef),
}

#[derive(Clone, Debug)]
pub(super) struct ContainerTray {
    pub(super) parent: Selection,
    pub(super) page: Id,
    /// The selected tile within the open tray.
    pub(super) selected: Option<usize>,
    /// The row a sent stage write selects once deckd accepts it; a refused
    /// write leaves `selected` as it was.
    pub(super) pending_selected: Option<TraySelection>,
    pub(super) list: Option<i64>,
    pub(super) slot: Option<String>,
    pub(super) visible_children: Vec<usize>,
    pub(super) layout: ContainerTrayLayout,
    /// The tile viewport keeps this band width during the closing capture.
    pub(super) captured_width: Option<f32>,
}

impl ContainerTray {
    /// A selected action that sits in a named slot selects that slot too,
    /// so a Trigger's highlighted slot and its F6 entry always follow the
    /// selected tile, whichever write moved it. A slot chosen with no action selected is kept.
    pub(super) fn follow_selected_slot(&mut self, tiles: &[ContainerTileVm]) {
        let slot = self
            .selected
            .and_then(|index| tiles.iter().find(|tile| tile.stored_index == index))
            .and_then(|tile| tile.slot.as_deref());
        if let Some(slot) = slot
            && self.slot.as_deref() != Some(slot)
        {
            self.slot = Some(slot.to_owned());
        }
    }
}

/// A focus region of the Control Desk, in F6 order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FocusRegion {
    Toolbar,
    Deck,
    Tray,
    Editor,
    Panel,
    StatusBar,
}

/// The horizontal geometry of one tray row at rest.
#[derive(Clone, Copy, Debug)]
pub(super) struct TrayRowGeometry {
    pub(super) leading: f32,
    pub(super) gap: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ContainerTrayLayout {
    Grid,
    Lists,
    Slots,
}

impl ContainerTrayLayout {
    /// Every container uses the same one-row tray height. The row is
    /// tall enough for the named slot captions and the two-tab column.
    pub(super) fn height(self, window_size: Size, insertion_clearance: f32) -> f32 {
        let _ = self;
        let scale = (((window_size.width - 1_400.0) / 200.0)
            .max((window_size.height - 780.0) / 120.0))
        .clamp(0.0, 1.0);
        let slot = CONTAINER_COMPACT_SLOT_TILE_HEIGHT
            + (CONTAINER_SLOT_TILE_HEIGHT - CONTAINER_COMPACT_SLOT_TILE_HEIGHT) * scale;
        CONTAINER_TRAY_HEADER_HEIGHT
            + slot
            + insertion_clearance
            + CONTAINER_TRAY_OUTER_GAPS
            + 2.0 * CONTAINER_TRAY_PADDING
            + 2.0 * CONTAINER_TRAY_EDGE_PADDING
    }
}

/// What a stage write selects once it is accepted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TraySelection {
    /// The parent container itself.
    Parent,
    /// The child at this stored index.
    Child(usize),
}

#[derive(Clone, Debug)]
pub(super) struct ContainerContext {
    pub(super) name: String,
    pub(super) declaration: Children,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ContainerKind {
    MultiAction,
    Switch,
    Random,
    KeyLogic,
    DialStack,
    Wheel,
    Trigger,
}

impl ContainerKind {
    pub(super) fn of(declaration: &Children) -> Self {
        match declaration.accepts {
            ContainerAcceptance::KeyLogic => Self::KeyLogic,
            ContainerAcceptance::DialStack => Self::DialStack,
            ContainerAcceptance::ActionWheel => Self::Wheel,
            ContainerAcceptance::ActionTrigger => Self::Trigger,
            ContainerAcceptance::MultiAction if declaration.lists.is_some() => Self::Switch,
            ContainerAcceptance::MultiAction if declaration.kind == ChildrenKind::Composition => {
                Self::Random
            }
            ContainerAcceptance::MultiAction => Self::MultiAction,
        }
    }

    pub(super) const fn how(self) -> &'static str {
        match self {
            Self::MultiAction => "Runs left to right.",
            Self::Switch => "Each press runs the active state, then flips.",
            Self::Random => "Runs one at random.",
            Self::KeyLogic => "One action per press gesture.",
            Self::DialStack => "Push for the next dial. Turn or touch controls it.",
            Self::Wheel => "Turn to pick, press to run.",
            Self::Trigger => "One action per gesture. A touch runs Press.",
        }
    }

    pub(super) const fn missing_runs_nothing(self) -> bool {
        !matches!(self, Self::DialStack | Self::Wheel)
    }
}

pub(super) fn category_role(role: CategoryRole) -> &'static str {
    match role {
        CategoryRole::Red => "red",
        CategoryRole::Green => "green",
        CategoryRole::Blue => "blue",
        CategoryRole::Cyan => "cyan",
        CategoryRole::Magenta => "magenta",
        CategoryRole::Yellow => "yellow",
        CategoryRole::Orange => "orange",
        CategoryRole::Nav => "accent",
    }
}

pub(super) fn container_accepts(action: &BuiltinAction, declaration: &Children) -> bool {
    action.children.is_none()
        && !declaration
            .exclude
            .iter()
            .any(|uuid| uuid.as_str() == action.uuid.as_str())
        && (declaration
            .extra_actions
            .iter()
            .any(|uuid| uuid.as_str() == action.uuid.as_str())
            || action.containers.as_slice().contains(&declaration.accepts))
}

/// The catalogue action a container admits as a child.
#[derive(Clone, Copy, Debug)]
pub(super) enum ChildAdmission<'c> {
    Builtin(&'c BuiltinAction),
    Plugin {
        provider: &'c PluginProviderFields,
        action: &'c PluginAction,
    },
}

/// The one admission rule of the filtered panel, the add path and Paste:
/// the catalogue action `plugin`/`uuid` when a container with
/// `declaration` takes it as a child. A built-in action qualifies when the
/// declaration accepts it and it runs on the child controller; a plugin
/// action when its manifest allows containers (`SupportedInMultiActions`)
/// and it runs on the child controller. `None` for anything else,
/// including an action the catalogue does not list.
pub(super) fn child_admission<'c>(
    catalog: &'c ActionCatalogFields,
    plugin: &PackageId,
    uuid: &ActionUuid,
    declaration: &Children,
) -> Option<ChildAdmission<'c>> {
    let builtin = catalog.builtin.get();
    if builtin.plugin == *plugin {
        return builtin
            .actions
            .as_slice()
            .iter()
            .find(|action| action.uuid == *uuid)
            .filter(|action| {
                action.controllers.contains(declaration.controller)
                    && container_accepts(action, declaration)
            })
            .map(ChildAdmission::Builtin);
    }
    let provider = catalog
        .plugins
        .as_slice()
        .iter()
        .map(myxstream_ipc::dto::plugin::values::Checked::get)
        .find(|provider| provider.plugin == *plugin)?;
    provider
        .actions
        .as_slice()
        .iter()
        .find(|action| action.uuid == *uuid)
        .filter(|action| {
            action.supported_in_multi_actions && action.controllers.contains(declaration.controller)
        })
        .map(|action| ChildAdmission::Plugin { provider, action })
}

/// The provider and action an actions-panel choice names in `catalog`.
pub(super) fn choice_identity<'c>(
    catalog: &'c ActionCatalogFields,
    choice: &ActionChoice,
) -> Option<(&'c PackageId, &'c ActionUuid)> {
    match *choice {
        ActionChoice::Builtin(index) => {
            let builtin = catalog.builtin.get();
            let action = builtin.actions.as_slice().get(index)?;
            Some((&builtin.plugin, &action.uuid))
        }
        ActionChoice::Plugin { provider, action } => {
            let provider = catalog.plugins.as_slice().get(provider)?.get();
            let action = provider.actions.as_slice().get(action)?;
            Some((&provider.plugin, &action.uuid))
        }
    }
}

pub(super) fn choice_name<'c>(
    catalog: &'c ActionCatalogFields,
    choice: &ActionChoice,
) -> Option<&'c str> {
    match *choice {
        ActionChoice::Builtin(index) => catalog
            .builtin
            .get()
            .actions
            .as_slice()
            .get(index)
            .map(|action| action.name.as_str()),
        ActionChoice::Plugin { provider, action } => catalog
            .plugins
            .as_slice()
            .get(provider)?
            .get()
            .actions
            .as_slice()
            .get(action)
            .map(|action| action.name.as_str()),
    }
}

pub(super) fn container_context_of(
    control: &Control,
    catalog: &ActionCatalog,
) -> Option<ContainerContext> {
    let action_ref = &control.parts().action;
    let builtin = catalog.get().builtin.get();
    let action = (builtin.plugin == action_ref.plugin)
        .then(|| {
            builtin
                .actions
                .as_slice()
                .iter()
                .find(|candidate| candidate.uuid == action_ref.uuid)
        })
        .flatten()?;
    Some(ContainerContext {
        name: action.name.as_str().to_owned(),
        // clone: stage context owns the declaration beyond this catalogue borrow.
        declaration: action.children.as_ref()?.children().clone(),
    })
}

pub(super) const fn touch_source_id(source: TouchSource) -> &'static str {
    match source {
        TouchSource::Follow => "follow",
        TouchSource::Grid => "grid",
        TouchSource::Dither => "dither",
        TouchSource::Ramp => "ramp",
        TouchSource::Scanlines => "scanlines",
        TouchSource::Dotmatrix => "dotmatrix",
        TouchSource::Tiles => "tiles",
        TouchSource::Hatch => "hatch",
        TouchSource::Bricks => "bricks",
        TouchSource::Stars => "stars",
        TouchSource::Synthgrid => "synthgrid",
    }
}

/// Builds the initial settings for one catalogue row.
pub(super) fn catalogue_settings(
    action: &BuiltinAction,
    controller: Controller,
    overrides: Option<&serde_json::Value>,
) -> Option<JsonObject> {
    let schema = action.settings.schema();
    let mut settings = schema.defaults(controller);
    if let Some(explicit) = overrides.and_then(serde_json::Value::as_object) {
        for (key, value) in explicit {
            settings.insert(key.clone(), value.clone()); // clone: the request owns every explicit manifest override.
        }
    }
    JsonObject::from_serialize(&serde_json::Value::Object(settings)).ok()
}

pub(super) fn child_action_summary(
    control: &Control,
    catalog: Option<&ActionCatalog>,
    sources: &myxstream_widgets::fields::FieldSources,
) -> String {
    catalog
        .and_then(|catalog| {
            let action_ref = &control.parts().action;
            let builtin = catalog.get().builtin.get();
            (builtin.plugin == action_ref.plugin).then(|| {
                builtin
                    .actions
                    .as_slice()
                    .iter()
                    .find(|action| action.uuid == action_ref.uuid)
            })?
        })
        .map_or_else(String::new, |action| {
            let stored: Settings = control
                .parts()
                .settings
                .to_serde_value()
                .as_object()
                .cloned()
                .unwrap_or_default();
            child_setting_summary(action, control.parts().controller, &stored, sources)
        })
}

fn child_set_state_name(control: &Control, catalog: Option<&ActionCatalog>) -> Option<String> {
    let state = usize::try_from(control.parts().container.as_ref()?.state?.get()).ok()?;
    let action = &control.parts().action;
    set_state_names(&action.plugin, &action.uuid, catalog)?
        .into_iter()
        .nth(state)
}

pub(super) fn child_summary_with_set_state(
    mut summary: String,
    control: &Control,
    catalog: Option<&ActionCatalog>,
) -> String {
    if let Some(state) = child_set_state_name(control, catalog) {
        summary.push_str(" → ");
        summary.push_str(&state);
    }
    summary
}

pub(super) fn child_unconfigured_summary(
    control: &Control,
    catalog: Option<&ActionCatalog>,
) -> Option<String> {
    let catalog = catalog?;
    let action_ref = &control.parts().action;
    let builtin = catalog.get().builtin.get();
    let action = (builtin.plugin == action_ref.plugin).then(|| {
        builtin
            .actions
            .as_slice()
            .iter()
            .find(|action| action.uuid == action_ref.uuid)
    })??;
    let stored = control.parts().settings.to_serde_value();
    child_required_summary(action, |key| stored.get(key).is_some())
}

pub(super) fn child_timing(control: &Control) -> String {
    let Some(delays) = control
        .parts()
        .container
        .as_ref()
        .and_then(|container| container.delays)
    else {
        return String::new();
    };
    let press = delays.press_release_ms.get();
    let after = delays.after_ms.get();
    let mut parts = Vec::new();
    if after != 100 {
        parts.push(format!("then {after} ms"));
    }
    if press != 100 {
        parts.push(format!("held {press} ms"));
    }
    parts.join(" · ")
}

/// The contained action's terminal-last class and the subject its refusal
/// names (`terminalLast`), read through the provider's shared
/// predicate from the catalogue row's declaration.
pub(super) fn terminal_action(
    control: &NestedControlSpec,
    catalog: &ActionCatalogFields,
) -> Option<TerminalLastRefusal> {
    (control.action.plugin == catalog.builtin.get().plugin).then_some(())?;
    let settings = control.settings.as_ref().map(JsonObject::to_serde_value);
    let operation = settings
        .as_ref()
        .and_then(|settings| settings.get(TERMINAL_LAST_OPERATION_KEY))
        .and_then(serde_json::Value::as_str);
    let action = catalog
        .builtin
        .get()
        .actions
        .as_slice()
        .iter()
        .find(|action| action.uuid == control.action.uuid)?;
    Some(
        match terminal_last_action(action.terminal_last(), operation)? {
            TerminalLastAction::Page => TerminalLastRefusal::Page,
            TerminalLastAction::Action => {
                TerminalLastRefusal::Named(action.name.as_str().to_owned())
            }
            TerminalLastAction::Operation => TerminalLastRefusal::Named(
                operation
                    .and_then(|operation| {
                        terminal_last_operation_label(action.settings.schema(), operation)
                    })
                    .unwrap_or(action.name.as_str())
                    .to_owned(),
            ),
        },
    )
}

/// How a terminal-last refusal names the action that must be last.
#[derive(Debug)]
pub(super) enum TerminalLastRefusal {
    /// `A page action must be the last action.`
    Page,
    /// `<subject> must be the last action.`: the action's name, or the
    /// option label of the operation that makes it terminal.
    Named(String),
}

impl TerminalLastRefusal {
    pub(super) fn body(&self) -> String {
        match self {
            Self::Page => TERMINAL_LAST_BODY.to_owned(),
            Self::Named(subject) => format!("{subject} must be the last action."),
        }
    }
}

/// The preflight: every terminal action is last in the sequence
/// it belongs to. A Switch's two stored lists are independent sequences.
pub(super) fn container_terminal_last_violation(
    children: &[NestedControlSpec],
    catalog: &ActionCatalogFields,
) -> Option<TerminalLastRefusal> {
    children.iter().enumerate().find_map(|(index, child)| {
        children
            .iter()
            .skip(index.saturating_add(1))
            .any(|later| input_child_list(later) == input_child_list(child))
            .then(|| terminal_action(child, catalog))
            .flatten()
    })
}

/// `container-insert:<position>` for an ordinary container, or
/// `container-insert:<switch-list>:<position>` for a Switch row.
pub(super) fn container_insertion(value: &str) -> Option<(Option<i64>, usize)> {
    let value = value.strip_prefix("container-insert:")?;
    if let Some((list, position)) = value.split_once(':') {
        return Some((Some(list.parse().ok()?), position.parse().ok()?));
    }
    Some((None, value.parse().ok()?))
}

pub(super) fn child_slot(control: &Control) -> Option<&'static str> {
    control
        .parts()
        .container
        .as_ref()
        .and_then(|container| container.slot)
        .map(container_slot_value)
}

/// How many actions a container holds: `empty`, `1 action`, `5 actions`.
pub(super) fn action_count_words(count: usize) -> String {
    match count {
        0 => "empty".to_owned(),
        1 => "1 action".to_owned(),
        count => format!("{count} actions"),
    }
}

pub(super) fn parse_container_slot(value: &str) -> Option<ContainerSlot> {
    serde_json::from_value(serde_json::json!(value)).ok()
}

pub(super) fn action_tree_projection(vm: ActionTreeVm) -> ActionTreeProjection {
    ActionTreeProjection::new(vm, |vm| {
        ActionTreeRows(
            vm.rows
                .iter()
                .map(|row| TreeRow {
                    kind: row.kind,
                    key: &row.key,
                    parent: &row.parent,
                    label: &row.label,
                    description: &row.description,
                    meta: &row.meta,
                    glyph: &row.glyph,
                    icon: row.icon.as_deref(),
                    color: &row.color,
                    open: row.open,
                    compatible: row.compatible,
                    selected: false,
                    object_name: Some(&row.key),
                })
                .collect(),
        )
    })
}

/// The refusal of an add to a full container (`Not added`'s body):
/// `container` is its name and place as the tray header writes it.
pub(super) fn container_full_body(container: &str, count: usize, of: usize) -> String {
    format!("{container} is full ({count} of {of}). Remove an action to add another.")
}

pub(super) fn nested_action_name(
    child: &NestedControlSpec,
    catalog: Option<&ActionCatalog>,
) -> String {
    let Some(catalog) = catalog.map(ActionCatalog::get) else {
        return "Action".to_owned();
    };
    let builtin = catalog.builtin.get();
    if child.action.plugin == builtin.plugin {
        return builtin
            .actions
            .as_slice()
            .iter()
            .find(|action| action.uuid == child.action.uuid)
            .map_or_else(
                || "Action".to_owned(),
                |action| action.name.as_str().to_owned(),
            );
    }
    catalog
        .plugins
        .as_slice()
        .iter()
        .find_map(|provider| {
            let provider = provider.get();
            (provider.plugin == child.action.plugin)
                .then(|| {
                    provider
                        .actions
                        .as_slice()
                        .iter()
                        .find(|action| action.uuid == child.action.uuid)
                })
                .flatten()
                .map(|action| action.name.as_str().to_owned())
        })
        .unwrap_or_else(|| "Action".to_owned())
}

pub(super) fn plugin_display_name(
    action: &StoredActionRef,
    catalog: Option<&ActionCatalog>,
    packages: &[myxstream_ipc::dto::plugin::installed::Plugin],
) -> String {
    if let Some(provider) = catalog
        .map(ActionCatalog::get)
        .into_iter()
        .flat_map(|catalog| catalog.plugins.as_slice())
        .map(myxstream_ipc::dto::plugin::values::Checked::get)
        .find(|provider| provider.plugin == action.plugin)
    {
        return provider.name.as_str().to_owned();
    }
    packages
        .iter()
        .find(|package| package.id == action.plugin)
        .map_or_else(
            || {
                let mut name = action
                    .plugin
                    .as_str()
                    .rsplit('.')
                    .next()
                    .unwrap_or("plugin")
                    .to_owned();
                if let Some(first) = name.get_mut(0..1) {
                    first.make_ascii_uppercase();
                }
                name
            },
            |package| package.name.clone(), // clone: the label owns the plugin name.
        ) // clone: the displayed label owns the installed name.
}

/// Whether the shown deck has a touch strip over its dials (the Plus
/// family; Studio's encoders have none).
pub(super) fn shown_deck_has_touch_strip(link: &DeckLinkState) -> bool {
    let Some(shown) = link.shown() else {
        return false;
    };
    link.model()
        .devices
        .iter()
        .find(|device| &device.parts().device_id == shown)
        .is_some_and(|device| {
            let capabilities = &device.parts().capabilities;
            capabilities.touch_strip && capabilities.dial_count.get() > 0
        })
}

pub(super) fn shown_deck_has_dials(link: &DeckLinkState) -> bool {
    let Some(shown) = link.shown() else {
        return false;
    };
    link.model()
        .devices
        .iter()
        .find(|device| &device.parts().device_id == shown)
        .is_some_and(|device| device.parts().capabilities.dial_count.get() > 0)
}

/// Whether `device`'s descriptor has a window, the Neo's Infobar slot
/// (a physical deck whose display is not a dial strip).
pub(super) fn deck_has_infobar(device: &myxstream_ipc::dto::deck::device::DeviceState) -> bool {
    let parts = device.parts();
    !parts.is_virtual
        && myxstream_core::deck_geometry::DeckModel::from_descriptor_id(
            parts.descriptor_id.as_str(),
        )
        .map(myxstream_core::deck_geometry::geometry)
        .is_some_and(|geometry| geometry.display.is_some() && geometry.dial_count == 0)
}

pub(super) fn shown_deck_has_infobar(link: &DeckLinkState) -> bool {
    link.shown()
        .and_then(|shown| link.model().device(shown))
        .is_some_and(deck_has_infobar)
}

pub(super) fn drop_revision_matches(drag: &ControlDrag, revision: Revision) -> bool {
    revision == drag.revision
        || (drag.absorbed_revision
            && drag
                .revision
                .get()
                .checked_add(1)
                .is_some_and(|next| next == revision.get()))
}
