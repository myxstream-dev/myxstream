//! `OverlayStack`: the one application-owned overlay stack.
//!
//! Entries are stacked in open order: z = 100 + 10·i, and only the top entry
//! is enabled. While any entry is open the background is blocked: a press is
//! eaten, a click requests an `outside` dismissal of the top entry, the
//! wheel is eaten. Escape asks the top entry for an `escape` dismissal. A
//! native file dialogue owned by the top entry swallows every key until it
//! ends. Closing the top entry restores focus to its opener on
//! the next turn unless a newer entry opened meanwhile; [`RestorePlan`]
//! carries that decision to the focus model.
//!
//! The entries' openers are the application's opener stack: each entry
//! records the focused control that opened it and the `objectName` key to
//! resolve it by when that control is gone.

use myxstream_widgets::focus::FocusId;

use crate::screens::ScreenKey;

/// The first entry's z (`item.z = 100 + i * 10`).
pub const BASE_Z: u32 = 100;
/// The z step between stacked entries.
pub const Z_STEP: u32 = 10;

/// An entry's identity (`entryId`).
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct EntryId(pub String);

impl EntryId {
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The entry kind: `OmDialog` is `dialog`, `OmPopupSurface` is `popup`,
/// other surfaces `surface`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum OverlayKind {
    /// Modal, focus trapped.
    Dialog,
    /// A menu, select or picker popup.
    Popup,
    /// Any other host entry.
    Surface,
}

impl OverlayKind {
    /// Whether Tab is trapped inside the entry.
    #[must_use]
    pub const fn traps_focus(self) -> bool {
        matches!(self, Self::Dialog)
    }
}

/// `boundsScope`: the rectangle an entry centres or clamps in.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum BoundsScope {
    #[default]
    Window,
    ControlBody,
}

/// Why the host asks the top entry to close (`requestDismissTop(reason)`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DismissReason {
    /// A click on the blocked background or the dialogue scrim.
    Outside,
    /// The Escape key.
    Escape,
}

/// One host entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OverlayEntry {
    pub id: EntryId,
    /// `routeId`, e.g. `modal.help`.
    pub route: String,
    /// The screen that opened the entry; dismissals go back to it.
    pub owner: ScreenKey,
    /// `ownerEntryId`: the entry this one belongs to (a menu inside a
    /// dialogue).
    pub owner_entry: Option<EntryId>,
    pub kind: OverlayKind,
    /// The control focused when the entry opened.
    pub opener: Option<FocusId>,
    /// `openerKey`: the opener's `objectName`, resolved again when the
    /// opener itself is gone.
    pub opener_key: Option<String>,
    pub bounds: BoundsScope,
    pub dismiss_on_outside: bool,
    pub dismiss_on_escape: bool,
    /// `restoreOpenerFocus`.
    pub restore_opener_focus: bool,
    pub initial_focus: Option<FocusId>,
    /// The `objectName` of the entry's semantic container: the root of the
    /// Tab trap for a dialog.
    pub semantics_root: String,
}

impl OverlayEntry {
    /// An entry with the `OmDialog`/`OmPopupSurface` defaults: dismissable
    /// on outside click and Escape, restoring its opener, window bounds.
    #[must_use]
    pub fn new(id: EntryId, owner: ScreenKey, kind: OverlayKind) -> Self {
        Self {
            semantics_root: id.0.clone(), // clone: the trap root defaults to the entry's own name.
            id,
            route: String::new(),
            owner,
            owner_entry: None,
            kind,
            opener: None,
            opener_key: None,
            bounds: BoundsScope::Window,
            dismiss_on_outside: true,
            dismiss_on_escape: true,
            restore_opener_focus: true,
            initial_focus: None,
        }
    }

    #[must_use]
    pub fn route(mut self, route: impl Into<String>) -> Self {
        self.route = route.into();
        self
    }

    #[must_use]
    pub fn opener(mut self, opener: Option<FocusId>, opener_key: Option<String>) -> Self {
        self.opener = opener;
        self.opener_key = opener_key;
        self
    }

    #[must_use]
    pub const fn dismiss_on_outside(mut self, dismiss: bool) -> Self {
        self.dismiss_on_outside = dismiss;
        self
    }

    #[must_use]
    pub const fn dismiss_on_escape(mut self, dismiss: bool) -> Self {
        self.dismiss_on_escape = dismiss;
        self
    }

    #[must_use]
    pub fn semantics_root(mut self, root: impl Into<String>) -> Self {
        self.semantics_root = root.into();
        self
    }

    #[must_use]
    pub fn initial_focus(mut self, focus: FocusId) -> Self {
        self.initial_focus = Some(focus);
        self
    }

    #[must_use]
    pub const fn bounds(mut self, bounds: BoundsScope) -> Self {
        self.bounds = bounds;
        self
    }

    #[must_use]
    pub fn owner_entry(mut self, owner: EntryId) -> Self {
        self.owner_entry = Some(owner);
        self
    }
}

/// Focus to restore on the next turn after the top entry closed
/// (`_restoreFocusLater`): it applies only if the top entry is still
/// `top_after_close` by then.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RestorePlan {
    pub opener: Option<FocusId>,
    pub opener_key: Option<String>,
    pub top_after_close: Option<EntryId>,
    /// Focus generation captured when the host closes the entry. A focus
    /// request made before the deferred restore runs supersedes this plan.
    pub focus_revision: u64,
}

/// The result of closing an entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Closed {
    pub entry: OverlayEntry,
    pub was_top: bool,
    /// Set when focus goes back to the opener next turn.
    pub restore: Option<RestorePlan>,
}

/// A permitted dismissal of the top entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Dismissal {
    pub entry: EntryId,
    pub owner: ScreenKey,
    pub reason: DismissReason,
}

/// The application overlay host.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct OverlayStack {
    entries: Vec<OverlayEntry>,
    /// `nativeOwnerEntryId`: the entry whose native file dialogue is open.
    native_owner: Option<EntryId>,
    /// Owners whose screen is not shown (the
    /// Control Desk and its editor while the shell is compact or recovery).
    /// Their entries stay open but are neither drawn nor block, and take
    /// no keys or pointer, until the owner is shown again.
    suspended: Vec<ScreenKey>,
}

impl OverlayStack {
    /// The entries, bottom to top, suspended ones included.
    #[must_use]
    pub fn entries(&self) -> &[OverlayEntry] {
        &self.entries
    }

    /// The entries the host shows, bottom to top: every entry whose owner
    /// is not suspended.
    #[must_use]
    pub fn shown(&self) -> impl DoubleEndedIterator<Item = &OverlayEntry> {
        self.entries
            .iter()
            .filter(|entry| !self.suspended.contains(&entry.owner))
    }

    /// Suspends exactly `owners`: their entries
    /// stay open and come back, in place, when they are no longer named.
    pub fn suspend_owners(&mut self, owners: &[ScreenKey]) {
        self.suspended = owners.to_vec();
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// `backgroundBlocked`: any shown entry open.
    #[must_use]
    pub fn background_blocked(&self) -> bool {
        self.shown().next().is_some()
    }

    /// `topEntry`: the top shown entry.
    #[must_use]
    pub fn top(&self) -> Option<&OverlayEntry> {
        self.shown().next_back()
    }

    /// `topEntryId`.
    #[must_use]
    pub fn top_id(&self) -> Option<&EntryId> {
        self.top().map(|entry| &entry.id)
    }

    #[must_use]
    pub fn get(&self, id: &EntryId) -> Option<&OverlayEntry> {
        self.entries.iter().find(|entry| &entry.id == id)
    }

    #[must_use]
    pub fn contains(&self, id: &EntryId) -> bool {
        self.position(id).is_some()
    }

    fn position(&self, id: &EntryId) -> Option<usize> {
        self.entries.iter().position(|entry| &entry.id == id)
    }

    /// `item.z = 100 + i * 10`.
    #[must_use]
    pub fn z(&self, id: &EntryId) -> Option<u32> {
        let index = u32::try_from(self.position(id)?).ok()?;
        Some(BASE_Z.saturating_add(index.saturating_mul(Z_STEP)))
    }

    /// `_hostTop`: only the top entry takes input.
    #[must_use]
    pub fn is_enabled(&self, id: &EntryId) -> bool {
        self.top_id() == Some(id)
    }

    /// `nativeChildActive`.
    #[must_use]
    pub fn native_child_active(&self) -> bool {
        self.native_owner.is_some()
    }

    /// The entry whose native dialogue is open.
    #[must_use]
    pub fn native_owner(&self) -> Option<&EntryId> {
        self.native_owner.as_ref()
    }

    /// Whether the host swallows every key.
    #[must_use]
    pub fn swallows_keys(&self) -> bool {
        self.native_child_active()
    }

    /// A new entry goes on top; reopening an open
    /// entry raises it with its original metadata. Returns its id.
    pub fn open(&mut self, entry: OverlayEntry) -> EntryId {
        if let Some(index) = self.position(&entry.id) {
            let existing = self.entries.remove(index);
            // clone: the caller keeps the id of the raised entry.
            let id = existing.id.clone();
            self.entries.push(existing);
            return id;
        }
        // clone: the caller keeps the id; the stack owns the entry.
        let id = entry.id.clone();
        self.entries.push(entry);
        id
    }

    /// Closes an entry. `restore_focus` false
    /// skips the opener restore (a transition, or `restoreOpenerFocus:
    /// false`). `None` when the entry is not open.
    pub fn close(&mut self, id: &EntryId, restore_focus: bool) -> Option<Closed> {
        let index = self.position(id)?;
        // The top the host shows: a suspended entry above it takes no focus.
        let was_top = self.top_id() == Some(id);
        let entry = self.entries.remove(index);
        let restore =
            (restore_focus && entry.restore_opener_focus && was_top && !self.native_child_active())
                .then(|| self.restore_plan(&entry));
        Some(Closed {
            entry,
            was_top,
            restore,
        })
    }

    /// The surface died while open. It
    /// also ends a native child the entry owned, and restores the opener
    /// when it was the top entry.
    pub fn release(&mut self, id: &EntryId) -> Option<Closed> {
        let index = self.position(id)?;
        let was_top = self.top_id() == Some(id);
        let entry = self.entries.remove(index);
        if self.native_owner.as_ref() == Some(&entry.id) {
            self.native_owner = None;
        }
        let restore = (was_top && !self.native_child_active()).then(|| self.restore_plan(&entry));
        Some(Closed {
            entry,
            was_top,
            restore,
        })
    }

    /// The new entry
    /// inherits the old one's opener when it names none, the old entry
    /// closes without restoring focus, the new one opens on top.
    pub fn transition(&mut self, from: &EntryId, mut to: OverlayEntry) -> EntryId {
        if let Some(previous) = self.get(from) {
            if to.opener.is_none() {
                to.opener.clone_from(&previous.opener);
            }
            if to.opener_key.is_none() {
                to.opener_key.clone_from(&previous.opener_key);
            }
            let _closed = self.close(from, false);
        }
        self.open(to)
    }

    /// The top entry, if any and
    /// no native child is open, and only if its flag allows `reason`.
    #[must_use]
    pub fn request_dismiss_top(&self, reason: DismissReason) -> Option<Dismissal> {
        if self.native_child_active() {
            return None;
        }
        let top = self.top()?;
        let permitted = match reason {
            DismissReason::Outside => top.dismiss_on_outside,
            DismissReason::Escape => top.dismiss_on_escape,
        };
        permitted.then(|| Dismissal {
            // clone: the dismissal names the entry the owner must drop.
            entry: top.id.clone(),
            owner: top.owner,
            reason,
        })
    }

    /// Only the top entry may open
    /// a native file dialog.
    pub fn begin_native_child(&mut self, owner: &EntryId) -> bool {
        if self.top_id() != Some(owner) {
            return false;
        }
        // clone: the host records which entry owns the native child.
        self.native_owner = Some(owner.clone());
        true
    }

    /// Ends the native child that `owner` opened.
    pub fn end_native_child(&mut self, owner: &EntryId) -> bool {
        if self.native_owner.as_ref() != Some(owner) {
            return false;
        }
        self.native_owner = None;
        true
    }

    fn restore_plan(&self, entry: &OverlayEntry) -> RestorePlan {
        RestorePlan {
            // clone: the plan outlives the closed entry until the next turn.
            opener: entry.opener.clone(),
            // clone: as above.
            opener_key: entry.opener_key.clone(),
            top_after_close: self.top_id().cloned(), // clone: compared next turn.
            // The application stamps the current generation at close time.
            focus_revision: 0,
        }
    }
}

#[cfg(test)]
mod tests;
