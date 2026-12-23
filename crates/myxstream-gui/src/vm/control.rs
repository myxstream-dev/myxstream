//! Pure Control Desk presentation state.
//!
//! This module deliberately contains no iced state and no daemon handle. It
//! is the deterministic boundary used by the screen and by the headless
//! transition tests.

/// The opaque cover shown instead of the authoring workbench.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cover {
    Hidden,
    DeckdUnavailable,
    NoDevice,
    Unprepared,
    SettingUp,
    Preparing,
}

impl Cover {
    /// The cover card copy: the heading and the contract sentence. The
    /// unprepared card's caption is the selected deck's name, which the screen
    /// supplies.
    #[must_use]
    pub const fn copy(self) -> (&'static str, &'static str) {
        match self {
            Self::Hidden => ("", ""),
            Self::DeckdUnavailable => (
                "Control service unavailable",
                "No Stream Deck found. Plug one in and it appears here.",
            ),
            Self::NoDevice => (
                "No Stream Deck found",
                "No Stream Deck found. Plug one in and it appears here.",
            ),
            Self::Unprepared | Self::SettingUp => (
                "",
                "This deck has not been set up for the Control Desk yet.",
            ),
            Self::Preparing => ("", "Preparing Control Desk…"),
        }
    }

    /// Whether the card shows the bounded progress marker (setting-up
    /// and preparing).
    #[must_use]
    pub const fn in_progress(self) -> bool {
        matches!(self, Self::SettingUp | Self::Preparing)
    }

    #[must_use]
    pub const fn blocks_input(self) -> bool {
        !matches!(self, Self::Hidden)
    }
}

/// The canvas selection. There is intentionally no unselected workbench
/// state: the first key is selected on entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Selection {
    Key(usize),
    Dial(usize),
    /// The Neo's Infobar slot, display-only.
    Infobar,
}

impl Default for Selection {
    fn default() -> Self {
        Self::Key(0)
    }
}

impl Selection {
    #[must_use]
    pub const fn kind_name(self) -> &'static str {
        match self {
            Self::Key(_) => "Key",
            Self::Dial(_) => "Dial",
            Self::Infobar => "Infobar",
        }
    }

    /// The slot as the GUI names it: "Key 3", "Dial 1", or "Infobar", the
    /// Neo's one window, which carries no number.
    #[must_use]
    pub fn slot_name(self) -> String {
        match self {
            Self::Key(index) | Self::Dial(index) => {
                format!("{} {}", self.kind_name(), index.saturating_add(1))
            }
            Self::Infobar => self.kind_name().to_owned(),
        }
    }

    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Key(index) | Self::Dial(index) => index,
            Self::Infobar => 0,
        }
    }

    /// Roves through a key grid and its touch-strip zones as
    /// `moveCanvasFocus` does: a horizontal step moves by one index (across
    /// rows), a vertical one by a row; Down from the last key row enters the strip at
    /// `min(dials - 1, index % columns)`, Up from the strip returns to the
    /// last row at the same column. A step off the canvas selects nothing
    /// new (`selectedTargetByKind` finds no target), so the selection stays.
    #[must_use]
    pub fn rove(
        self,
        horizontal: i32,
        vertical: i32,
        columns: usize,
        rows: usize,
        dials: usize,
    ) -> Self {
        self.rove_with_infobar(horizontal, vertical, columns, rows, dials, false)
    }

    /// [`Self::rove`] on a deck whose window is an Infobar slot:
    /// Down from the last key row enters the bar, and Up from the bar
    /// returns to the last row's first key; Left and Right stay on it.
    #[must_use]
    pub fn rove_with_infobar(
        self,
        horizontal: i32,
        vertical: i32,
        columns: usize,
        rows: usize,
        dials: usize,
        infobar: bool,
    ) -> Self {
        let keys = columns.saturating_mul(rows);
        if let Self::Key(index) = self
            && infobar
            && dials == 0
            && vertical > 0
            && index.saturating_add(columns) >= keys
        {
            return Self::Infobar;
        }
        let columns_i = i64::try_from(columns).unwrap_or(i64::MAX);
        match self {
            Self::Key(index) => {
                if vertical > 0 && index.saturating_add(columns) >= keys && dials > 0 {
                    return Self::Dial((index % columns.max(1)).min(dials - 1));
                }
                let next = i64::try_from(index).unwrap_or(i64::MAX)
                    + i64::from(horizontal)
                    + i64::from(vertical) * columns_i;
                usize::try_from(next)
                    .ok()
                    .filter(|next| *next < keys)
                    .map_or(self, Self::Key)
            }
            Self::Dial(index) => {
                if vertical < 0 && keys > 0 {
                    return Self::Key(keys - columns + index.min(columns.saturating_sub(1)));
                }
                let next = i64::try_from(index).unwrap_or(i64::MAX) + i64::from(horizontal);
                let last = i64::try_from(dials.saturating_sub(1)).unwrap_or(0);
                usize::try_from(next.clamp(0, last)).map_or(self, Self::Dial)
            }
            Self::Infobar => {
                if vertical < 0 && keys > 0 {
                    Self::Key(keys.saturating_sub(columns))
                } else {
                    self
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ActionTab {
    #[default]
    Closed,
    Keys,
    Dials,
    /// The Infobar tab, on a deck with a window.
    Infobar,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Dialog {
    SaveAs,
    DeleteProfile,
    PageBackground,
    RemoveControl,
    RemovePage,
    /// "Copy to all other pages?" for the Neo Infobar.
    CopyInfobar,
    /// "Copy to all other pages?" for the touch-strip background.
    CopyTouchStrip,
}

/// The state inventory. Compound states are kept as
/// distinct entries because the trace harness addresses them independently.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum State {
    CoverHiddenOverview,
    CoverNoDeckd,
    CoverNoDevice,
    CoverUnprepared,
    CoverSettingUp,
    CoverPreparing,
    DeviceDrawer,
    Workbench,
    WorkbenchWide,
    WorkbenchCompact,
    SelectionNone,
    SelectionKey,
    SelectionDial,
    SelectionInfobar,
    CarouselMoving,
    CarouselNewPageSlot,
    CarouselSettled,
    CarouselPageControls,
    StripFace,
    ActionsRail,
    ActionsKeys,
    ActionsDials,
    ActionsInfobar,
    ActionsSearching,
    DragAction,
    DragControl,
    DragHold,
    MenuDevice,
    MenuProfile,
    MenuTouchStrip,
    DialogPageBackground,
    DialogRemoveControl,
    DialogRemovePage,
    DialogSaveAs,
    DialogDeleteProfile,
    DialogCopyInfobar,
    DialogCopyTouchStrip,
    SaveClean,
    SaveSaved,
    SaveEditing,
    SaveInvalid,
    SaveSaving,
    SaveAwaiting,
    SaveConflict,
    SaveError,
    SaveOffline,
    Busy,
    LegacyRailClosed,
    LegacyRailOpen,
    ColourPicker,
    DeviceSettings,
    DeviceSettingsFilePicker,
    DeviceSettingsRemoveConfirm,
    DeviceSettingsRestoreConfirm,
    Packages,
    PackagesConfirm,
}

impl State {
    pub const ALL: [Self; 56] = [
        Self::CoverHiddenOverview,
        Self::CoverNoDeckd,
        Self::CoverNoDevice,
        Self::CoverUnprepared,
        Self::CoverSettingUp,
        Self::CoverPreparing,
        Self::DeviceDrawer,
        Self::Workbench,
        Self::WorkbenchWide,
        Self::WorkbenchCompact,
        Self::SelectionNone,
        Self::SelectionKey,
        Self::SelectionDial,
        Self::SelectionInfobar,
        Self::CarouselMoving,
        Self::CarouselNewPageSlot,
        Self::CarouselSettled,
        Self::CarouselPageControls,
        Self::StripFace,
        Self::ActionsRail,
        Self::ActionsKeys,
        Self::ActionsDials,
        Self::ActionsInfobar,
        Self::ActionsSearching,
        Self::DragAction,
        Self::DragControl,
        Self::DragHold,
        Self::MenuDevice,
        Self::MenuProfile,
        Self::MenuTouchStrip,
        Self::DialogPageBackground,
        Self::DialogRemoveControl,
        Self::DialogRemovePage,
        Self::DialogSaveAs,
        Self::DialogDeleteProfile,
        Self::DialogCopyInfobar,
        Self::DialogCopyTouchStrip,
        Self::SaveClean,
        Self::SaveSaved,
        Self::SaveEditing,
        Self::SaveInvalid,
        Self::SaveSaving,
        Self::SaveAwaiting,
        Self::SaveConflict,
        Self::SaveError,
        Self::SaveOffline,
        Self::Busy,
        Self::LegacyRailClosed,
        Self::LegacyRailOpen,
        Self::ColourPicker,
        Self::DeviceSettings,
        Self::DeviceSettingsFilePicker,
        Self::DeviceSettingsRemoveConfirm,
        Self::DeviceSettingsRestoreConfirm,
        Self::Packages,
        Self::PackagesConfirm,
    ];
}

/// Footer/save state, in priority order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SaveState {
    Clean,
    Editing,
    Invalid,
    Saving,
    AwaitingEcho,
    Conflict,
    Error(String),
    Offline,
}

impl SaveState {
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::Clean => String::new(),
            Self::Editing => "Editing…".to_owned(),
            Self::Invalid => "Invalid".to_owned(),
            Self::Saving => "Saving…".to_owned(),
            Self::AwaitingEcho => "Awaiting echo…".to_owned(),
            Self::Conflict => "Conflict".to_owned(),
            Self::Error(error) => format!("Error · {error}"),
            Self::Offline => "Offline".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests;
