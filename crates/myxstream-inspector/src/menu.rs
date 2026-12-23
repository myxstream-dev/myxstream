//! The editable-field context menu in the Property Inspector.
//!
//! Over an editable field the `WebKit` menu is rebuilt to exactly Undo, Redo,
//! separator, Cut, Copy, Paste, Paste and match style, separator, Select
//! all; anywhere else no menu is shown. This module is the plan; `ui`
//! turns it into `WebKit` items. Cut, Copy, Paste, Paste and match style and
//! Select all are `WebKit`'s stock actions with the inspector's labels (`PasteAsPlainText`
//! for Paste and match style). `WebKitGTK` has no stock Undo or Redo action,
//! so those two run `WebKit`'s `Undo`/`Redo` editing commands. Enabled state
//! follows `WebKit`'s editor state for the focused field (undo/redo history,
//! selection, clipboard); Select all stays enabled because `WebKit` exposes
//! no synchronous "field has content" state.

/// One command of the menu.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuAction {
    /// The `Undo` editing command.
    Undo,
    /// The `Redo` editing command.
    Redo,
    /// Stock `Cut`.
    Cut,
    /// Stock `Copy`.
    Copy,
    /// Stock `Paste`.
    Paste,
    /// Stock `PasteAsPlainText`.
    PasteAsPlainText,
    /// Stock `SelectAll`.
    SelectAll,
}

/// One menu entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuEntry {
    /// A command.
    Item {
        /// The B6 label.
        label: &'static str,
        /// What it does.
        action: MenuAction,
        /// Whether it is enabled.
        enabled: bool,
    },
    /// A separator.
    Separator,
}

/// What `WebKit` reports for the focused editable field.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "a direct mirror of WebKitEditorState's five availability flags"
)]
pub struct EditorFlags {
    /// Undo history exists.
    pub undo: bool,
    /// Redo history exists.
    pub redo: bool,
    /// A selection can be cut.
    pub cut: bool,
    /// A selection can be copied.
    pub copy: bool,
    /// The clipboard holds pasteable content.
    pub paste: bool,
}

/// The menu for an editable field, in B6 order.
#[must_use]
pub const fn editable_menu(flags: EditorFlags) -> [MenuEntry; 9] {
    [
        item("Undo", MenuAction::Undo, flags.undo),
        item("Redo", MenuAction::Redo, flags.redo),
        MenuEntry::Separator,
        item("Cut", MenuAction::Cut, flags.cut),
        item("Copy", MenuAction::Copy, flags.copy),
        item("Paste", MenuAction::Paste, flags.paste),
        item(
            "Paste and match style",
            MenuAction::PasteAsPlainText,
            flags.paste,
        ),
        MenuEntry::Separator,
        item("Select all", MenuAction::SelectAll, true),
    ]
}

const fn item(label: &'static str, action: MenuAction, enabled: bool) -> MenuEntry {
    MenuEntry::Item {
        label,
        action,
        enabled,
    }
}

/// Whether a menu is shown at all: only over an editable field.
#[must_use]
pub const fn shows_menu(editable: bool) -> bool {
    editable
}

#[cfg(test)]
mod tests;
