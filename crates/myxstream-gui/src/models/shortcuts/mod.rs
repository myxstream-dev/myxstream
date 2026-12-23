//! `ShortcutTable`: the shortcut registry port and the live bindings.
//!
//! Two tables, deliberately separate:
//!
//! - **The registry** ([`REGISTRY`], 201 rows) is data. It feeds the
//!   keyboard reference. Rows the product never bound or that contradict
//!   the live keys are dropped:
//!   [`ShortcutTable::help_rows`] shows 22 Audio entries as 18 commands and
//!   38 Control entries as 33 commands.
//! - **The live bindings** ([`LIVE_BINDINGS`]) are only what the
//!   application actually binds as window shortcuts, with their guards.
//!   An advertised key with no live binding does nothing.
//!   Focus-scoped keys (a desk's `Keys.onPressed`, dialogue letters) belong to
//!   their screens; Alt mnemonics are routed to the top overlay scope.

mod omarchy_rows;
mod registry;

use iced::keyboard::key::{Named, NativeCode, Physical};
use iced::keyboard::{Key, Modifiers};

use crate::app::Workspace;

pub use registry::REGISTRY;

/// One registry entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Registration {
    pub id: &'static str,
    pub scope: &'static str,
    pub sequences: &'static [&'static str],
    /// The reference's key text (`keys`).
    pub keys: &'static str,
    pub mnemonic: Option<&'static str>,
    /// The reference's label (`action`).
    pub action: &'static str,
    pub group: Option<&'static str>,
    pub workspaces: Option<&'static [Workspace]>,
    pub modes: Option<&'static [EditingMode]>,
    pub reference: Reference,
}

/// The `modes` filter of the reference rows: the retired safe-editing mode or live.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EditingMode {
    Safe,
    Live,
}

/// Whether a row appears in the keyboard reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reference {
    /// Shown (when its scope matches the desk).
    Shown,
    /// `reference: false`: never shown.
    Hidden,
    /// Dropped from the reference.
    Dropped(DropSource),
}

/// Focus scopes whose concise active shortcuts appear in the shell footer.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FooterScope {
    HeaderTabs,
    Workspace,
    AudioGrid,
    AudioCursor,
    AudioSelection,
    AudioToolbar,
    TextField,
    NumberField,
    Dialog,
    #[default]
    Control,
    ControlSetupChoose,
    ControlSetupChooseSingle,
    ControlSetupConfigure,
    ControlSetupAction,
    ControlSetupProgress,
    Settings,
}

impl FooterScope {
    const fn registry_scope(self) -> &'static str {
        match self {
            Self::HeaderTabs => "hint.header.tabs",
            Self::Workspace => "hint.workspace",
            Self::AudioGrid => "hint.audio.grid",
            Self::AudioCursor => "hint.audio.cursor",
            Self::AudioSelection => "hint.audio.selection",
            Self::AudioToolbar => "hint.audio.toolbar",
            Self::TextField => "hint.field.text",
            Self::NumberField => "hint.field.number",
            Self::Dialog => "hint.dialog",
            Self::Control => "hint.control",
            Self::ControlSetupChoose => "hint.control.setup.choose",
            Self::ControlSetupChooseSingle => "hint.control.setup.choose.single",
            Self::ControlSetupConfigure => "hint.control.setup.configure",
            Self::ControlSetupAction => "hint.control.setup.action",
            Self::ControlSetupProgress => "hint.control.setup.progress",
            Self::Settings => "hint.settings",
        }
    }
}

/// Output inspector pane used by the footer binding guards.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FooterOutputTab {
    General,
    Timing,
    Effects,
    Deck,
}

/// Exact UI state against which a footer binding's guard is checked.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FooterState {
    Scope(FooterScope),
    Cell {
        routed: bool,
        ducking_open: bool,
        ducking_bound: bool,
    },
    Input {
        deletable: bool,
    },
    Output {
        tab: FooterOutputTab,
        align_available: bool,
        test_available: bool,
        reset_available: bool,
    },
}

/// The reason a reference entry is dropped.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DropSource {
    /// Bound only in the test host or nowhere.
    ShellUnbound,
    /// An Audio row the live desk does not
    /// bind (the live desk coincides only with the arrows, Ctrl+←/→,
    /// ←/→/D/U, M and the cell inspector's Alt+G/D tabs).
    AudioQa1,
    /// Bound only in dead subtrees.
    ControlEcd4,
    /// Wide-layout Escape only returns
    /// focus to the canvas.
    ControlEcd12,
}

/// One reference line: rows sharing a `group` merge (`helpRows`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HelpRow {
    /// Distinct `keys` of the group joined by `"  /  "`.
    pub keys: String,
    pub action: &'static str,
    pub scope: &'static str,
}

/// A pressed key as iced reports it: `modified_key` (Shift applied, Ctrl
/// not) and the modifier state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyChord {
    pub key: Key,
    pub modifiers: Modifiers,
    /// Physical identity when a test or platform path needs to distinguish
    /// main Return from keypad Enter.
    pub physical_key: Physical,
}

impl KeyChord {
    #[must_use]
    pub fn new(key: Key, modifiers: Modifiers) -> Self {
        Self {
            key,
            modifiers,
            physical_key: Physical::Unidentified(NativeCode::Unidentified),
        }
    }

    /// Supplies the physical key identity carried by the platform event.
    #[must_use]
    pub fn physical(mut self, physical_key: Physical) -> Self {
        self.physical_key = physical_key;
        self
    }

    /// A printable chord, for tests and fixtures: `KeyChord::text("?",
    /// Modifiers::SHIFT)`.
    #[must_use]
    pub fn text(text: &str, modifiers: Modifiers) -> Self {
        Self::new(Key::Character(text.into()), modifiers)
    }

    /// A named-key chord.
    #[must_use]
    pub fn named(named: Named, modifiers: Modifiers) -> Self {
        Self::new(Key::Named(named), modifiers)
    }

    /// The Alt mnemonic letter of this chord, lower case: Alt with no Ctrl
    /// or Logo and one ASCII letter or digit.
    #[must_use]
    pub fn mnemonic(&self) -> Option<char> {
        let modifiers = self.modifiers;
        if !modifiers.alt() || modifiers.control() || modifiers.logo() {
            return None;
        }
        let Key::Character(text) = &self.key else {
            return None;
        };
        let mut chars = text.chars();
        match (chars.next(), chars.next()) {
            (Some(letter), None) if letter.is_ascii_alphanumeric() => {
                Some(letter.to_ascii_lowercase())
            }
            _ => None,
        }
    }
}

/// What a live binding does. The root handles the shell rows; the rest go
/// to the screen that owns them.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LiveAction {
    /// Ctrl+1.
    WorkspaceAudio,
    /// Ctrl+2.
    WorkspaceControl,
    /// `?`: toggle the keyboard reference.
    ToggleKeyboardReference,
    /// Ctrl+O.
    OpenFullWindow,
    /// Ctrl+S.
    AudioSaveProfile,
    /// Ctrl+Shift+S.
    AudioSaveProfileAs,
    /// Ctrl+Shift+D.
    AudioDeleteProfile,
    /// Ctrl+P.
    AudioOpenProfiles,
    /// Ctrl+Shift+A.
    AudioApplications,
    /// Ctrl+Shift+I.
    AudioAddInput,
    /// Ctrl+Shift+O.
    AudioAddOutput,
    /// Ctrl+,.
    AudioSettings,
    /// Ctrl+F: focus the action search.
    ControlSearch,
    /// Alt+←.
    ControlPagePrevious,
    /// Alt+→.
    ControlPageNext,
    /// A: open actions for the selected control kind.
    ControlActionsSelected,
    /// Shift+A.
    ControlActionsDials,
    /// Ctrl+Z.
    ControlUndo,
    /// Ctrl+Shift+Z.
    ControlRedo,
    /// Alt+J: toggle the device rail.
    ControlToggleRail,
    /// Escape in the Audio Desk drawer with inspector content: clear the
    /// selection.
    AudioDrawerClearSelection,
}

/// What the screens report for the live guards (`false` until a screen
/// sets it through `RootCtx::shortcut_state`).
#[expect(
    clippy::struct_excessive_bools,
    reason = "each guard input is an independent condition"
)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ScreenShortcutState {
    /// `controlDeskHost.modalOpen`.
    pub control_modal_open: bool,
    pub undo_available: bool,
    pub redo_available: bool,
    /// `controlDesk.inspectorPinned`.
    pub inspector_pinned: bool,
    /// `XAudioDesk` `drawerMode && inspectorHasContent`.
    pub audio_drawer_inspector: bool,
}

/// The state the live guards read. The root fills the shell fields; the
/// screens supply theirs ([`ScreenShortcutState`]).
#[expect(
    clippy::struct_excessive_bools,
    reason = "each guard input is an independent condition"
)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ShortcutContext {
    pub workspace: Workspace,
    /// `audioSmall`: compact or recovery.
    pub audio_small: bool,
    /// `applicationOverlayHost.backgroundBlocked`.
    pub overlay_open: bool,
    /// `controlDeskHost.visible`.
    pub control_visible: bool,
    /// `controlDeskHost.modalOpen`: one of the Control Desk's own dialogs.
    pub control_modal_open: bool,
    /// `textEntryFocused`.
    pub text_entry_focused: bool,
    /// `controlDeskHost.liveEditDragActive`.
    pub control_drag_active: bool,
    pub undo_available: bool,
    pub redo_available: bool,
    /// `controlDesk.inspectorPinned`.
    pub inspector_pinned: bool,
    /// `XAudioDesk` `drawerMode && inspectorHasContent`. The binding also
    /// stands down under an open overlay.
    pub audio_drawer_inspector: bool,
}

/// When a live binding is enabled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Guard {
    /// None: fires under overlays and in compact/recovery.
    Always,
    /// `!audioSmall`.
    NotAudioSmall,
    /// `audioSmall`.
    AudioSmall,
    /// Audio Desk visible in the wide layout, with no host overlay.
    AudioWideUnblocked,
    /// Control visible, no Control modal, no host overlay.
    ControlUnblocked,
    /// As [`Guard::ControlUnblocked`] and no text entry focused.
    ControlUnblockedNoText,
    /// As [`Guard::ControlUnblocked`], no drag, no text entry focused,
    /// undo available.
    ControlUndo,
    /// As [`Guard::ControlUnblocked`], no drag, no text entry focused,
    /// redo available.
    ControlRedo,
    /// Control Desk visible, no Control modal, inspector not pinned.
    ControlRail,
    /// Audio Desk drawer with inspector content, no host overlay.
    AudioDrawerInspector,
}

impl Guard {
    #[must_use]
    pub const fn enabled(self, context: &ShortcutContext) -> bool {
        let control = matches!(context.workspace, Workspace::Control)
            && context.control_visible
            && !context.control_modal_open
            && !context.overlay_open;
        match self {
            Self::Always => true,
            Self::NotAudioSmall => !context.audio_small,
            Self::AudioSmall => context.audio_small,
            Self::AudioWideUnblocked => {
                matches!(context.workspace, Workspace::Audio)
                    && !context.audio_small
                    && !context.overlay_open
            }
            Self::ControlUnblocked => control,
            Self::ControlUnblockedNoText => {
                control && !context.control_drag_active && !context.text_entry_focused
            }
            // iced's `text_input` claims only C/X/V/A, not Ctrl+Z /
            // Ctrl+Shift+Z, so the guard stands down while a field has focus.
            Self::ControlUndo => {
                control
                    && !context.control_drag_active
                    && !context.text_entry_focused
                    && context.undo_available
            }
            Self::ControlRedo => {
                control
                    && !context.control_drag_active
                    && !context.text_entry_focused
                    && context.redo_available
            }
            Self::ControlRail => {
                context.control_visible && !context.control_modal_open && !context.inspector_pinned
            }
            // The binding has an overlay guard, so Escape
            // under an open dialogue closes it instead of clearing the drawer
            // selection.
            Self::AudioDrawerInspector => context.audio_drawer_inspector && !context.overlay_open,
        }
    }
}

/// One window shortcut the product binds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LiveBinding {
    /// The key sequences that trigger the action.
    pub sequences: &'static [&'static str],
    pub guard: Guard,
    pub action: LiveAction,
}

/// The live window shortcuts.
pub const LIVE_BINDINGS: &[LiveBinding] = &[
    LiveBinding {
        sequences: &["Ctrl+1"],
        guard: Guard::Always,
        action: LiveAction::WorkspaceAudio,
    },
    LiveBinding {
        sequences: &["Ctrl+2"],
        guard: Guard::Always,
        action: LiveAction::WorkspaceControl,
    },
    LiveBinding {
        sequences: &["?"],
        guard: Guard::NotAudioSmall,
        action: LiveAction::ToggleKeyboardReference,
    },
    LiveBinding {
        sequences: &["Ctrl+O"],
        guard: Guard::AudioSmall,
        action: LiveAction::OpenFullWindow,
    },
    LiveBinding {
        sequences: &["Ctrl+S"],
        guard: Guard::AudioWideUnblocked,
        action: LiveAction::AudioSaveProfile,
    },
    LiveBinding {
        sequences: &["Ctrl+Shift+S"],
        guard: Guard::AudioWideUnblocked,
        action: LiveAction::AudioSaveProfileAs,
    },
    LiveBinding {
        sequences: &["Ctrl+Shift+D"],
        guard: Guard::AudioWideUnblocked,
        action: LiveAction::AudioDeleteProfile,
    },
    LiveBinding {
        sequences: &["Ctrl+P"],
        guard: Guard::AudioWideUnblocked,
        action: LiveAction::AudioOpenProfiles,
    },
    LiveBinding {
        sequences: &["Ctrl+Shift+A"],
        guard: Guard::AudioWideUnblocked,
        action: LiveAction::AudioApplications,
    },
    LiveBinding {
        sequences: &["Ctrl+Shift+I"],
        guard: Guard::AudioWideUnblocked,
        action: LiveAction::AudioAddInput,
    },
    LiveBinding {
        sequences: &["Ctrl+Shift+O"],
        guard: Guard::AudioWideUnblocked,
        action: LiveAction::AudioAddOutput,
    },
    LiveBinding {
        sequences: &["Ctrl+,"],
        guard: Guard::AudioWideUnblocked,
        action: LiveAction::AudioSettings,
    },
    LiveBinding {
        sequences: &["Ctrl+F"],
        guard: Guard::ControlUnblocked,
        action: LiveAction::ControlSearch,
    },
    LiveBinding {
        sequences: &["Alt+Left"],
        guard: Guard::ControlUnblockedNoText,
        action: LiveAction::ControlPagePrevious,
    },
    LiveBinding {
        sequences: &["Alt+Right"],
        guard: Guard::ControlUnblockedNoText,
        action: LiveAction::ControlPageNext,
    },
    LiveBinding {
        sequences: &["A"],
        guard: Guard::ControlUnblockedNoText,
        action: LiveAction::ControlActionsSelected,
    },
    LiveBinding {
        sequences: &["Shift+A"],
        guard: Guard::ControlUnblockedNoText,
        action: LiveAction::ControlActionsDials,
    },
    LiveBinding {
        sequences: &["Ctrl+Z"],
        guard: Guard::ControlUndo,
        action: LiveAction::ControlUndo,
    },
    LiveBinding {
        sequences: &["Ctrl+Shift+Z"],
        guard: Guard::ControlRedo,
        action: LiveAction::ControlRedo,
    },
    LiveBinding {
        sequences: &["Alt+J"],
        guard: Guard::ControlRail,
        action: LiveAction::ControlToggleRail,
    },
    LiveBinding {
        sequences: &["Escape"],
        guard: Guard::AudioDrawerInspector,
        action: LiveAction::AudioDrawerClearSelection,
    },
];

/// The registry and the live bindings.
#[derive(Clone, Copy, Debug, Default)]
pub struct ShortcutTable;

impl ShortcutTable {
    /// Every registry row.
    #[must_use]
    pub const fn registry(self) -> &'static [Registration] {
        REGISTRY
    }

    /// The registry row with the identifier `id`, if any.
    #[must_use]
    pub fn registration(self, id: &str) -> Option<&'static Registration> {
        REGISTRY
            .iter()
            .chain(OWNER_AUDIO_ROWS)
            .chain(CONTEXT_HINT_ROWS)
            .find(|row| row.id == id)
    }

    /// Footer copy for the currently focused scope, from the same shortcut
    /// registry model as the `? Keys` reference.
    #[must_use]
    pub fn footer_hint(self, scope: FooterScope) -> String {
        self.footer_hint_state(FooterState::Scope(scope))
    }

    /// Footer copy after applying each advertised binding's exact-state
    /// guard. Hidden panes and disabled actions therefore contribute no row.
    #[must_use]
    pub fn footer_hint_state(self, state: FooterState) -> String {
        footer_text(self.footer_rows(state).into_iter())
    }

    /// Registry rows whose binding guard passes in `state`.
    #[must_use]
    pub fn footer_rows(self, state: FooterState) -> Vec<&'static Registration> {
        CONTEXT_HINT_ROWS
            .iter()
            .filter(|row| footer_guard_passes(row.id, state))
            .collect()
    }

    /// The key sequences registered for an identifier.
    #[must_use]
    pub fn sequences_for(self, id: &str) -> &'static [&'static str] {
        self.registration(id).map_or(&[], |row| row.sequences)
    }

    /// The mnemonic registered for an identifier.
    #[must_use]
    pub fn mnemonic_for(self, id: &str) -> &'static str {
        self.registration(id)
            .and_then(|row| row.mnemonic)
            .unwrap_or_default()
    }

    /// The keyboard reference rows: the registry rows
    /// without the dropped ones.
    #[must_use]
    pub fn help_rows(self, workspace: Workspace) -> Vec<HelpRow> {
        help_rows(workspace, OWNER_AUDIO_ROWS, |row| {
            row.reference == Reference::Shown
        })
    }

    /// How many registry entries feed a reference (before grouping).
    #[must_use]
    pub fn help_entry_count(self, workspace: Workspace) -> usize {
        REGISTRY
            .iter()
            .chain(OWNER_AUDIO_ROWS)
            .filter(|row| row.reference == Reference::Shown && help_visible(row, workspace))
            .count()
    }

    /// The registry test the
    /// Control Desk's own key handlers use: exact Ctrl/Alt/Shift/Meta set,
    /// then the key.
    #[must_use]
    pub fn matches(self, id: &str, chord: &KeyChord) -> bool {
        self.sequences_for(id)
            .iter()
            .any(|sequence| registry_match(sequence, chord))
    }

    /// The live binding a key triggers in `context`, if any.
    #[must_use]
    pub fn resolve(self, chord: &KeyChord, context: &ShortcutContext) -> Option<LiveAction> {
        LIVE_BINDINGS
            .iter()
            .find(|binding| {
                binding.guard.enabled(context)
                    && binding
                        .sequences
                        .iter()
                        .any(|sequence| shortcut_match(sequence, chord))
            })
            .map(|binding| binding.action)
    }

    /// Checks a candidate registry: ids unique and non-empty; no
    /// sequence repeated (or empty) within a scope.
    ///
    /// # Errors
    ///
    /// The message for the first violation.
    pub fn validate(rows: &[Registration]) -> Result<(), String> {
        let mut ids = std::collections::BTreeSet::new();
        let mut scoped = std::collections::BTreeSet::new();
        for row in rows {
            if row.id.is_empty() || !ids.insert(row.id) {
                let shown = if row.id.is_empty() { "<empty>" } else { row.id };
                return Err(format!("Duplicate or missing shortcut id: {shown}"));
            }
            for sequence in row.sequences {
                let normalized = normalize(sequence);
                if normalized.is_empty() || !scoped.insert((row.scope, normalized)) {
                    let scope = if row.scope.is_empty() {
                        "<empty>"
                    } else {
                        row.scope
                    };
                    return Err(format!(
                        "Duplicate or empty shortcut in scope {scope}: {sequence}"
                    ));
                }
            }
        }
        Ok(())
    }
}

/// `helpRows`' visibility: scope `global`, `<desk>.*` or `modal.help`; the
/// row's `workspaces` includes the desk; its `modes` include live.
fn help_visible(row: &Registration, workspace: Workspace) -> bool {
    let desk = workspace.as_str();
    let scoped = row.scope == "global"
        || row
            .scope
            .strip_prefix(desk)
            .is_some_and(|rest| rest.starts_with('.'))
        || row.scope == "modal.help";
    let in_workspace = row
        .workspaces
        .is_none_or(|workspaces| workspaces.contains(&workspace));
    let live = row
        .modes
        .is_none_or(|modes| modes.contains(&EditingMode::Live));
    scoped && in_workspace && live
}

fn help_rows(
    workspace: Workspace,
    additional: &'static [Registration],
    shown: impl Fn(&Registration) -> bool,
) -> Vec<HelpRow> {
    let mut rows: Vec<(&'static str, Vec<&'static str>, &'static str, &'static str)> = Vec::new();
    for row in REGISTRY.iter().chain(additional) {
        if !shown(row) || !help_visible(row, workspace) {
            continue;
        }
        let group = row.group.unwrap_or(row.id);
        let position = if let Some(position) = rows.iter().position(|(name, ..)| *name == group) {
            position
        } else {
            rows.push((group, Vec::new(), row.action, row.scope));
            rows.len() - 1
        };
        if let Some((_, keys, ..)) = rows.get_mut(position)
            && !row.keys.is_empty()
            && !keys.contains(&row.keys)
        {
            keys.push(row.keys);
        }
    }
    rows.into_iter()
        .map(|(_, keys, action, scope)| HelpRow {
            keys: keys.join("  /  "),
            action,
            scope,
        })
        .collect()
}

/// The Audio Desk accelerators are intentionally separate from the 201-row
/// frozen registry. They are live contract, shown only in the reference.
const OWNER_AUDIO_ROWS: &[Registration] = &[
    Registration {
        id: "audio.owner.save",
        scope: "audio.workspace",
        sequences: &["Ctrl+S"],
        keys: "Ctrl + S",
        mnemonic: None,
        action: "Save mixer profile",
        group: None,
        workspaces: None,
        modes: None,
        reference: Reference::Shown,
    },
    Registration {
        id: "audio.owner.save-as",
        scope: "audio.workspace",
        sequences: &["Ctrl+Shift+S"],
        keys: "Ctrl + Shift + S",
        mnemonic: None,
        action: "Save mixer profile as",
        group: None,
        workspaces: None,
        modes: None,
        reference: Reference::Shown,
    },
    Registration {
        id: "audio.owner.delete",
        scope: "audio.workspace",
        sequences: &["Ctrl+Shift+D"],
        keys: "Ctrl + Shift + D",
        mnemonic: None,
        action: "Delete mixer profile",
        group: None,
        workspaces: None,
        modes: None,
        reference: Reference::Shown,
    },
    Registration {
        id: "audio.owner.profiles",
        scope: "audio.workspace",
        sequences: &["Ctrl+P"],
        keys: "Ctrl + P",
        mnemonic: None,
        action: "Open mixer profile menu",
        group: None,
        workspaces: None,
        modes: None,
        reference: Reference::Shown,
    },
    Registration {
        id: "audio.owner.applications",
        scope: "audio.workspace",
        sequences: &["Ctrl+Shift+A"],
        keys: "Ctrl + Shift + A",
        mnemonic: None,
        action: "Open Applications",
        group: None,
        workspaces: None,
        modes: None,
        reference: Reference::Shown,
    },
    Registration {
        id: "audio.owner.input",
        scope: "audio.workspace",
        sequences: &["Ctrl+Shift+I"],
        keys: "Ctrl + Shift + I",
        mnemonic: None,
        action: "Create an Input Channel",
        group: None,
        workspaces: None,
        modes: None,
        reference: Reference::Shown,
    },
    Registration {
        id: "audio.owner.output",
        scope: "audio.workspace",
        sequences: &["Ctrl+Shift+O"],
        keys: "Ctrl + Shift + O",
        mnemonic: None,
        action: "Create an Output Channel",
        group: None,
        workspaces: None,
        modes: None,
        reference: Reference::Shown,
    },
    Registration {
        id: "audio.owner.settings",
        scope: "audio.workspace",
        sequences: &["Ctrl+,"],
        keys: "Ctrl + ,",
        mnemonic: None,
        action: "Open Settings",
        group: None,
        workspaces: None,
        modes: None,
        reference: Reference::Shown,
    },
];

fn footer_text<'a>(rows: impl Iterator<Item = &'a Registration>) -> String {
    rows.map(|row| format!("{} {}", row.keys, row.action))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Concise footer projections. Each advertised chord is a separate hidden
/// registry row, rather than a preformatted second shortcut list.
const CONTEXT_HINT_ROWS: &[Registration] = &[
    hint(
        "footer.header.tabs.move",
        "hint.header.tabs",
        &["Left", "Right"],
        "←/→",
        "choose",
    ),
    hint(
        "footer.header.tabs.activate",
        "hint.header.tabs",
        &["Return", "Space"],
        "Return/Space",
        "switches",
    ),
    hint(
        "footer.header.tabs.digits",
        "hint.header.tabs",
        &["1", "2"],
        "1/2",
        "switches",
    ),
    hint(
        "footer.workspace.switch",
        "hint.workspace",
        &["Ctrl+1", "Ctrl+2"],
        "Ctrl+1/2",
        "desks",
    ),
    hint(
        "footer.audio.grid.move",
        "hint.audio.grid",
        &["Up", "Down", "Left", "Right"],
        "arrows",
        "move",
    ),
    hint(
        "footer.audio.grid.help",
        "hint.audio.grid",
        &["?"],
        "?",
        "keys",
    ),
    hint(
        "footer.audio.cursor.move",
        "hint.audio.cursor",
        &["Up", "Down", "Left", "Right"],
        "arrows",
        "move",
    ),
    hint(
        "footer.audio.cursor.level",
        "hint.audio.cursor",
        &["Ctrl+Left", "Ctrl+Right"],
        "Ctrl+←/→",
        "level",
    ),
    hint(
        "footer.audio.cursor.mute",
        "hint.audio.cursor",
        &["M"],
        "M",
        "mute",
    ),
    hint(
        "footer.audio.cursor.open",
        "hint.audio.cursor",
        &["Space", "Return"],
        "Space/Return",
        "opens",
    ),
    hint(
        "footer.audio.selection.level",
        "hint.audio.selection",
        &["Left", "Right", "D", "U"],
        "←/→/D/U",
        "level",
    ),
    hint(
        "footer.audio.selection.mute",
        "hint.audio.selection",
        &["M"],
        "M",
        "mute",
    ),
    hint(
        "footer.audio.selection.open",
        "hint.audio.selection",
        &["Space", "Return"],
        "Space/Return",
        "opens",
    ),
    hint(
        "footer.audio.selection.escape",
        "hint.audio.selection",
        &["Escape"],
        "Esc",
        "back to grid",
    ),
    hint(
        "footer.audio.toolbar.save",
        "hint.audio.toolbar",
        &["Ctrl+S"],
        "Ctrl+S",
        "save",
    ),
    hint(
        "footer.audio.toolbar.save-as",
        "hint.audio.toolbar",
        &["Ctrl+Shift+S"],
        "Ctrl+Shift+S",
        "save as",
    ),
    hint(
        "footer.audio.toolbar.profiles",
        "hint.audio.toolbar",
        &["Ctrl+P"],
        "Ctrl+P",
        "profiles",
    ),
    hint(
        "footer.audio.toolbar.apps",
        "hint.audio.toolbar",
        &["Ctrl+Shift+A"],
        "Ctrl+Shift+A",
        "apps",
    ),
    hint(
        "footer.audio.toolbar.add-input",
        "hint.audio.toolbar",
        &["Ctrl+Shift+I"],
        "Ctrl+Shift+I",
        "add input",
    ),
    hint(
        "footer.audio.toolbar.add-output",
        "hint.audio.toolbar",
        &["Ctrl+Shift+O"],
        "Ctrl+Shift+O",
        "add output",
    ),
    hint(
        "footer.audio.toolbar.settings",
        "hint.audio.toolbar",
        &["Ctrl+,"],
        "Ctrl+,",
        "settings",
    ),
    hint(
        "footer.field.text.apply",
        "hint.field.text",
        &["Return"],
        "Return",
        "applies",
    ),
    hint(
        "footer.field.text.close",
        "hint.field.text",
        &["Escape"],
        "Esc",
        "closes",
    ),
    hint(
        "footer.field.number.step",
        "hint.field.number",
        &["Up", "Down"],
        "↑/↓",
        "step",
    ),
    hint(
        "footer.field.number.apply",
        "hint.field.number",
        &["Return"],
        "Return",
        "applies",
    ),
    hint(
        "footer.field.number.close",
        "hint.field.number",
        &["Escape"],
        "Esc",
        "closes",
    ),
    hint(
        "footer.dialog.choose",
        "hint.dialog",
        &["Tab", "Left", "Right"],
        "Tab/← →",
        "choose",
    ),
    hint(
        "footer.dialog.activate",
        "hint.dialog",
        &["Return"],
        "Return",
        "activates",
    ),
    hint(
        "footer.dialog.cancel",
        "hint.dialog",
        &["Escape"],
        "Esc",
        "cancels",
    ),
    hint(
        "footer.control.move",
        "hint.control",
        &["Up", "Down", "Left", "Right"],
        "arrows",
        "move",
    ),
    hint(
        "footer.control.open",
        "hint.control",
        &["Return", "Space"],
        "Return/Space",
        "opens",
    ),
    hint(
        "footer.control.pages",
        "hint.control",
        &["Alt+Left", "Alt+Right"],
        "Alt+←/→",
        "pages",
    ),
    hint(
        "footer.control.search",
        "hint.control",
        &["Ctrl+F"],
        "Ctrl+F",
        "actions",
    ),
    hint(
        "footer.control.panels",
        "hint.control",
        &["A", "Shift+A"],
        "A/Shift+A",
        "panels",
    ),
    hint(
        "footer.control.close",
        "hint.control",
        &["Escape"],
        "Esc",
        "closes",
    ),
    hint(
        "footer.control.setup.choose.move",
        "hint.control.setup.choose",
        &["Left", "Right"],
        "←/→",
        "decks",
    ),
    hint(
        "footer.control.setup.choose.accept",
        "hint.control.setup.choose",
        &["Return"],
        "Return",
        "sets up",
    ),
    hint(
        "footer.control.setup.choose.single.accept",
        "hint.control.setup.choose.single",
        &["Return"],
        "Return",
        "sets up",
    ),
    hint(
        "footer.control.setup.action.back",
        "hint.control.setup.configure",
        &["Escape"],
        "Esc",
        "back",
    ),
    hint(
        "footer.control.setup.configure.activate",
        "hint.control.setup.configure",
        &["Return"],
        "Return",
        "activates",
    ),
    hint(
        "footer.control.setup.action.activate",
        "hint.control.setup.action",
        &["Return"],
        "Return",
        "activates",
    ),
    hint(
        "footer.settings.move",
        "hint.settings",
        &["Tab"],
        "Tab",
        "moves",
    ),
    hint(
        "footer.settings.toggle",
        "hint.settings",
        &["Space"],
        "Space",
        "toggles",
    ),
    hint(
        "footer.settings.close",
        "hint.settings",
        &["Escape"],
        "Esc",
        "closes",
    ),
    hint(
        "footer.inspector.cell.tabs",
        "hint.audio.inspector.cell",
        &["Alt+G", "Alt+D"],
        "Alt+G/D",
        "tabs",
    ),
    hint(
        "footer.inspector.cell.general-tab",
        "hint.audio.inspector.cell.unrouted",
        &["Alt+G"],
        "Alt+G",
        "tab",
    ),
    hint(
        "footer.inspector.input.tabs",
        "hint.audio.inspector.input",
        &["Alt+G", "Alt+E", "Alt+D"],
        "Alt+G/E/D",
        "tabs",
    ),
    hint(
        "footer.inspector.output.tabs",
        "hint.audio.inspector.output",
        &["Alt+G", "Alt+T", "Alt+E", "Alt+D"],
        "Alt+G/T/E/D",
        "tabs",
    ),
    hint(
        "footer.inspector.cell.ducking",
        "hint.audio.inspector.cell",
        &["Alt+A"],
        "Alt+A",
        "ducking",
    ),
    hint(
        "footer.inspector.cell.edit-ducking",
        "hint.audio.inspector.cell",
        &["Alt+E"],
        "Alt+E",
        "ducking",
    ),
    hint(
        "footer.inspector.cell.route",
        "hint.audio.inspector.cell",
        &["Alt+O"],
        "Alt+O",
        "route",
    ),
    hint(
        "footer.inspector.cell.unroute",
        "hint.audio.inspector.cell",
        &["Alt+U"],
        "Alt+U",
        "unroute",
    ),
    hint(
        "footer.inspector.cell.unbind",
        "hint.audio.inspector.cell.ducking",
        &["Alt+U"],
        "Alt+U",
        "unbind",
    ),
    hint(
        "footer.inspector.cell.done",
        "hint.audio.inspector.cell",
        &["Alt+N"],
        "Alt+N",
        "done",
    ),
    hint(
        "footer.inspector.output.align",
        "hint.audio.inspector.output",
        &["Alt+A"],
        "Alt+A",
        "align",
    ),
    hint(
        "footer.inspector.output.test",
        "hint.audio.inspector.output",
        &["Alt+P"],
        "Alt+P",
        "test",
    ),
    hint(
        "footer.inspector.output.reset",
        "hint.audio.inspector.output",
        &["Alt+R"],
        "Alt+R",
        "reset",
    ),
    hint(
        "footer.inspector.output.desk",
        "hint.audio.inspector.output",
        &["Alt+C"],
        "Alt+C",
        "desk",
    ),
    hint(
        "footer.inspector.input.delete",
        "hint.audio.inspector.input",
        &["Alt+L"],
        "Alt+L",
        "delete",
    ),
    hint(
        "footer.inspector.output.delete",
        "hint.audio.inspector.output",
        &["Alt+L"],
        "Alt+L",
        "delete",
    ),
    hint(
        "footer.inspector.tab",
        "hint.audio.inspector",
        &["Tab"],
        "Tab",
        "fields",
    ),
    hint(
        "footer.inspector.escape",
        "hint.audio.inspector",
        &["Escape"],
        "Esc",
        "closes",
    ),
];

fn footer_guard_passes(id: &str, state: FooterState) -> bool {
    match state {
        FooterState::Scope(scope) => CONTEXT_HINT_ROWS
            .iter()
            .find(|row| row.id == id)
            .is_some_and(|row| row.scope == scope.registry_scope()),
        FooterState::Cell {
            routed,
            ducking_open,
            ducking_bound,
        } => match id {
            "footer.inspector.cell.tabs" => routed,
            "footer.inspector.cell.general-tab" | "footer.inspector.cell.route" => !routed,
            "footer.inspector.cell.ducking" => routed && !ducking_open && !ducking_bound,
            "footer.inspector.cell.edit-ducking" => routed && !ducking_open && ducking_bound,
            "footer.inspector.cell.unroute" => routed && !ducking_open,
            "footer.inspector.cell.unbind" => routed && ducking_open && ducking_bound,
            "footer.inspector.cell.done" => routed && ducking_open,
            "footer.inspector.tab" | "footer.inspector.escape" => true,
            _ => false,
        },
        FooterState::Input { deletable } => match id {
            "footer.inspector.input.tabs" | "footer.inspector.tab" | "footer.inspector.escape" => {
                true
            }
            "footer.inspector.input.delete" => deletable,
            _ => false,
        },
        FooterState::Output {
            tab,
            align_available,
            test_available,
            reset_available,
        } => match id {
            "footer.inspector.output.tabs"
            | "footer.inspector.output.delete"
            | "footer.inspector.tab"
            | "footer.inspector.escape" => true,
            "footer.inspector.output.align" => tab == FooterOutputTab::Timing && align_available,
            "footer.inspector.output.test" => tab == FooterOutputTab::Timing && test_available,
            "footer.inspector.output.reset" => tab == FooterOutputTab::Effects && reset_available,
            "footer.inspector.output.desk" => tab == FooterOutputTab::Deck,
            _ => false,
        },
    }
}

const fn hint(
    id: &'static str,
    scope: &'static str,
    sequences: &'static [&'static str],
    keys: &'static str,
    action: &'static str,
) -> Registration {
    Registration {
        id,
        scope,
        sequences,
        keys,
        mnemonic: None,
        action,
        group: None,
        workspaces: None,
        modes: None,
        reference: Reference::Hidden,
    }
}

/// `String(sequence).toLowerCase().replace(/\s+/g, "")`.
fn normalize(sequence: &str) -> String {
    sequence
        .chars()
        .filter(|character| !character.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// A parsed key sequence: required modifiers and the key token.
struct Sequence {
    control: bool,
    alt: bool,
    shift: bool,
    key: String,
}

/// The modifier prefixes of a sequence, in any order, then the key.
///
/// Stripping `ctrl+`, then `alt+`, then `shift+` in a
/// fixed order would leave a sequence written `Shift+Alt+…` (the
/// `control.move.*` rows) with `alt+left` as its key, which never matches.
/// Each modifier is taken once, wherever it stands.
fn parse(sequence: &str) -> Sequence {
    let mut rest = normalize(sequence);
    let (mut control, mut alt, mut shift) = (false, false, false);
    loop {
        let flag = if rest.starts_with("ctrl+") && !control {
            &mut control
        } else if rest.starts_with("alt+") && !alt {
            &mut alt
        } else if rest.starts_with("shift+") && !shift {
            &mut shift
        } else {
            break;
        };
        *flag = true;
        let end = rest.find('+').map_or(rest.len(), |plus| plus + 1);
        rest.replace_range(..end, "");
    }
    Sequence {
        control,
        alt,
        shift,
        key: rest,
    }
}

/// The named keys the registry spells, plus `delete` and
/// `tab` for the live table.
fn named_key(token: &str) -> Option<Named> {
    Some(match token {
        "left" => Named::ArrowLeft,
        "right" => Named::ArrowRight,
        "up" => Named::ArrowUp,
        "down" => Named::ArrowDown,
        "return" | "enter" => Named::Enter,
        "escape" => Named::Escape,
        "space" => Named::Space,
        "delete" => Named::Delete,
        "tab" => Named::Tab,
        _ => return None,
    })
}

fn key_matches(token: &str, key: &Key) -> bool {
    if let Some(named) = named_key(token) {
        return match key {
            Key::Named(pressed) => *pressed == named,
            // winit reports Space as a character on some layouts.
            Key::Character(text) => named == Named::Space && text.as_str() == " ",
            Key::Unidentified => false,
        };
    }
    let mut chars = token.chars();
    let (Some(expected), None) = (chars.next(), chars.next()) else {
        return false;
    };
    match key {
        Key::Character(text) => {
            let mut pressed = text.chars();
            match (pressed.next(), pressed.next()) {
                (Some(pressed), None) => pressed.to_uppercase().eq(expected.to_uppercase()),
                _ => false,
            }
        }
        Key::Named(Named::Space) => expected == ' ',
        Key::Named(_) | Key::Unidentified => false,
    }
}

/// The registry's `matches`: the exact Ctrl/Alt/Shift/Meta set.
fn registry_match(sequence: &str, chord: &KeyChord) -> bool {
    let parsed = parse(sequence);
    let modifiers = chord.modifiers;
    modifiers.control() == parsed.control
        && modifiers.alt() == parsed.alt
        && modifiers.shift() == parsed.shift
        && !modifiers.logo()
        && key_matches(&parsed.key, &chord.key)
}

/// A window shortcut match: the exact modifier set, except that a
/// punctuation key matches whatever Shift produced it (`"?"` is Shift+/ on
/// a US layout).
fn shortcut_match(sequence: &str, chord: &KeyChord) -> bool {
    let parsed = parse(sequence);
    let modifiers = chord.modifiers;
    let symbol = parsed.key.chars().count() == 1
        && parsed
            .key
            .chars()
            .all(|character| !character.is_alphanumeric());
    let shift_ok = modifiers.shift() == parsed.shift || (symbol && !parsed.shift);
    modifiers.control() == parsed.control
        && modifiers.alt() == parsed.alt
        && shift_ok
        && !modifiers.logo()
        && key_matches(&parsed.key, &chord.key)
}

#[cfg(test)]
mod tests;
