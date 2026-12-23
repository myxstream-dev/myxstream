//! The one shared Devices form, with the confirmations of the Settings host
//! and the confirmations in the Control Desk device sheet.
//! `virtual_layout` holds virtual deck placement, monitor and workspace controls.

//!
//! Module map: `lifecycle` loads state; `update` handles events; `settings` mutates fields;
//! `actions` owns commands; `view` composes the form; `dialogs` composes overlays.

mod virtual_layout;

pub(super) use virtual_layout::surface_status_text;
use virtual_layout::{
    FloatingWorkspace, PLACEMENT_HELP, VISIBILITY_HELP, coordinate_stepper, edge_from_key,
    edge_key, edge_options, edge_select_options, floating_workspace, grid_preview, monitor_rows,
    monitor_select_options, placement_from_key, placement_key, placement_tabs, rounded_i64,
    stepper, to_f64, workspace_rows, workspace_select,
};

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use iced::keyboard::Key;
use iced::widget::{Column, Row, Space, column, container, row};
use iced::{Alignment, Element, Length, Point, Rectangle, Task};
use myxstream_core::deck_geometry::MAX_PAGE_KEYS;
use myxstream_core::limits::TOUCH_BRIGHTNESS_FLOOR;
use myxstream_ipc::client::{ClientError, Generation};
use myxstream_ipc::dto::audio::values::AtLeastOne;
use myxstream_ipc::dto::deck::asset::{AssetResult, Import as ImportAsset};
use myxstream_ipc::dto::deck::backup::{
    Compatibility, DevicePathParams, ExportDevice, InspectDevice, InspectionResult, PathParams,
    RestoreDevice, RestoreDeviceParams, RestoreDeviceResult, SummaryResult,
};
use myxstream_ipc::dto::deck::common::DeviceId;
use myxstream_ipc::dto::deck::device::{
    ArtworkClass, BrightnessParams, ColourGain, ColourGamma, ColourTrimPatch, CreateVirtual,
    CreateVirtualParams, CreateVirtualResult, DeviceResult, DeviceState, DisplayPowerParams,
    DisplayState, MonitorName, PowerState, Remove, RemoveParams, Reset, ResetParams,
    ReshapeVirtual, ReshapeVirtualParams, ReshapeVirtualResult, ScreensaverPatch,
    ScreensaverSource, SetBrightness, SetDisplayPower, UpdateSettings, UpdateSettingsParams,
    VirtualCoordinate, VirtualDimension, VirtualEdge, VirtualKeySize, VirtualOpacity,
    VirtualPlacement, VirtualShape, VirtualSurface, VirtualSurfacePatch, WorkspaceName,
};
use myxstream_ipc::dto::deck::notifications::DeckCoreNotification;
use myxstream_ipc::dto::deck::status::DeckStoreStatus;
use myxstream_ipc::dto::deck::values::{
    DeviceTypeId, Fit, Percent, SaverPreset, SleepPreset, ThemeToken,
};
use myxstream_ipc::error::Code;
use myxstream_ipc::types::{
    ClientPath, HexColor, Name, Patch, Revision, StoreName, StoreState, StoreStatus,
};
use myxstream_widgets::deck::FaceImage;
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::om::{
    BadgeStatus, ButtonVariant, MenuEvent, MenuRow, MenuState, OmBadge, OmButton, OmChip, OmDialog,
    OmDivider, OmEmptyState, OmMenu, OmScrim, OmScrollView, OmSelect, OmSlider, OmSwitchRow,
    OmTabs, OmTextInput, SelectOption, TabItem, TabsVariant,
};
use myxstream_widgets::semantics::{Role, SemanticWidget, Semantics};
use myxstream_widgets::style::ChipKind;
use myxstream_widgets::text::{Align, OmSectionLabel, OmText, TextRole, Wrap};

use super::{ADD_VIRTUAL_ENTRY, DEVICE_IMPORT_ENTRY, DEVICE_REMOVE_ENTRY, SETTINGS_ENTRY};
use crate::app::{RootCtx, ViewCtx};
use crate::model::deck::{DeckModel, PaletteChoice, palette_choice};
use crate::models::deck_display_name::{deck_display_name, device_selector_description};
use crate::models::overlay::{DismissReason, EntryId, OverlayEntry, OverlayKind, OverlayStack};
use crate::models::shortcuts::KeyChord;
use crate::platform::files::FileDialogKind;
use crate::platform::virtual_deck::{self, DesktopOutput, SurfaceStatus};
use crate::screens::{OverlayContent, Placement, ScreenDue, ScreenKey};
use crate::vm::settings::{
    BrightnessHold, DevicesHost, FIT_CHOICES, SAVER_CHOICES, SCREENSAVERS, device_count_label,
    relative_last_seen, screensaver_key, valid_background, visible_sleep_choices,
};

/// Device select width.
const DEVICE_SELECT_WIDTH: f32 = 240.0;

/// The restore dialogue `min(470, window − 24)`.
const RESTORE_WIDTH: f32 = 470.0;
/// The remove dialogue `min(480, window − 24)`.
const REMOVE_WIDTH: f32 = 480.0;
/// Restore confirmation width in the Control Desk sheet.
const LEGACY_RESTORE_WIDTH: f32 = 480.0;
/// Horizontal inset subtracted from the Control Desk width for confirmations.
const LEGACY_CONFIRM_INSET: f32 = 40.0;
/// Remove confirmation width in the Control Desk sheet.
const LEGACY_REMOVE_WIDTH: f32 = 440.0;
/// Maximum size of the Control Desk sheet.
const LEGACY_SHEET_WIDTH: f32 = 520.0;
const LEGACY_SHEET_HEIGHT: f32 = 650.0;
/// The poster preview, 96 × 48.
const PREVIEW_WIDTH: u16 = 96;
const PREVIEW_HEIGHT: u16 = 48;
/// Height of the custom-image preview in the Control Desk sheet.
const LEGACY_PREVIEW_HEIGHT: f32 = 104.0;
/// The Add virtual deck dialogue is two form columns wide, 560 px; the
/// 420 px standard width is for confirmations.
const ADD_VIRTUAL_WIDTH: f32 = 560.0;
/// The Grid steppers' `[−] n [+]` box.
const ADD_VIRTUAL_STEPPER_WIDTH: f32 = 120.0;
/// The grid preview's key side (mock-up `design/virtual-deck.html`
/// `.mini`: 14 px keys, 3 px apart).
const GRID_PREVIEW_KEY: f32 = 14.0;
/// Coordinate bounds and keyboard step.
const VIRTUAL_COORDINATE_MAX: i64 = 16_384;
const VIRTUAL_COORDINATE_STEP: i64 = 8;

fn settings_device_name(device: &DeviceState, model: &crate::model::deck::DeckModel) -> String {
    let parts = device.parts();
    if let Some(name) = parts.settings.parts().name.as_ref() {
        return name.as_str().to_owned();
    }
    if parts.name.as_str() != parts.model.as_str() {
        return parts.name.as_str().to_owned();
    }
    let descriptor = match parts.descriptor_id.as_str() {
        "streamdeck-original" => Some(DeviceTypeId::Original),
        "streamdeck-mk2" => Some(DeviceTypeId::Mk2),
        "streamdeck-mini" => Some(DeviceTypeId::Mini),
        "streamdeck-xl" => Some(DeviceTypeId::Xl),
        "streamdeck-plus" => Some(DeviceTypeId::Plus),
        "streamdeck-plus-xl" => Some(DeviceTypeId::PlusXl),
        "streamdeck-neo" => Some(DeviceTypeId::Neo),
        "streamdeck-pedal" => Some(DeviceTypeId::Pedal),
        "streamdeck-studio" => Some(DeviceTypeId::Studio),
        _ => None,
    };
    model
        .device_types
        .iter()
        .find(|kind| Some(kind.id) == descriptor)
        .map_or_else(
            || deck_display_name(device),
            |kind| kind.name.as_str().to_owned(),
        )
}

/// The packaged themed screensavers.
const PACKAGED_SAVER_SOURCES: [&str; 10] = [
    "decrypt",
    "rain",
    "beams",
    "synthgrid",
    "waves",
    "burn",
    "matrix",
    "blackhole",
    "spotlights",
    "vhstape",
];

/// Object names of the form's controls.
pub mod ids {
    pub const FORM_SCROLL: &str = "controlDevicesFormScroll";
    pub const SELECT: &str = "controlDevicesSelector";
    pub const COUNT: &str = "controlDevicesCount";
    pub const STATUS: &str = "controlDevicesStatus";
    /// The status line's dot.
    pub const STATUS_DOT: &str = "controlDevicesStatusDot";
    pub const EMPTY: &str = "controlDevicesEmpty";
    pub const NAME: &str = "controlDeviceName";
    pub const IDENTITY: &str = "controlDeviceIdentity";
    pub const OFFLINE: &str = "controlDeviceOfflineNotice";
    pub const UNPREPARED_BANNER: &str = "controlDeviceUnpreparedBanner";
    /// The reduced form's banner while deckd's `deck_state` store has
    /// failed.
    pub const STORE_PROBLEM: &str = "controlDeviceStoreProblem";
    pub const BRIGHTNESS: &str = "controlDeviceBrightness";
    pub const COLOUR_TRIM: &str = "controlDeviceColourTrim";
    pub const COLOUR_TRIM_RED: &str = "controlDeviceColourTrimRed";
    pub const COLOUR_TRIM_GREEN: &str = "controlDeviceColourTrimGreen";
    pub const COLOUR_TRIM_BLUE: &str = "controlDeviceColourTrimBlue";
    pub const COLOUR_TRIM_GAMMA: &str = "controlDeviceColourTrimGamma";
    pub const COLOUR_TRIM_RESET: &str = "controlDeviceColourTrimReset";
    pub const COLOUR_TRIM_HELP: &str = "controlDeviceColourTrimHelp";
    pub const SWIPE: &str = "controlDeviceSwipeChangesPage";
    pub const TOUCH_BRIGHTNESS: &str = "controlDeviceTouchBrightness";
    pub const TOUCH_BRIGHTNESS_HELP: &str = "controlDeviceTouchBrightnessHelp";
    pub const SLEEP: &str = "controlDeviceSleepAfter";
    pub const LOCK_NOTICE: &str = "controlDeviceLockUnavailable";
    pub const SLEEP_HELP: &str = "controlDeviceSleepHelp";
    pub const SLEEP_NOW: &str = "deckSleepNow";
    pub const WAKE: &str = "deckWakeNow";
    pub const SAVER: &str = "controlDeviceScreensaver";
    pub const PREVIEW: &str = "controlDeviceScreensaverPreview";
    pub const SAVER_TIMEOUT: &str = "controlDeviceScreensaverTimeout";
    pub const CUSTOM_PREVIEW: &str = "deckScreensaverPreview";
    pub const IMAGE_STATUS: &str = "deckScreensaverImage";
    pub const CHOOSE_IMAGE: &str = "deckScreensaverChooseImage";
    pub const CLEAR_IMAGE: &str = "deckScreensaverClearImage";
    pub const FIT: &str = "deckScreensaverFit";
    pub const BACKGROUND: &str = "deckScreensaverBackground";
    pub const EXPORT: &str = "controlDeviceExport";
    pub const IMPORT: &str = "controlDeviceImport";
    pub const DIAGNOSTICS: &str = "controlDeviceDiagnostics";
    pub const SCOPE: &str = "controlDeviceBackupScope";
    pub const RESULT: &str = "controlDeviceBackupResult";
    /// BACKUP AND RESTORE's cards and the restore card's copy and result.
    pub const BACKUP_CARD: &str = "controlDeviceBackupCard";
    pub const RESTORE_CARD: &str = "controlDeviceRestoreCard";
    pub const RESTORE_SCOPE: &str = "controlDeviceRestoreScope";
    pub const RESTORE_RESULT: &str = "controlDeviceRestoreResult";
    /// The unprepared banner's **Restore from backup…**.
    pub const BANNER_RESTORE: &str = "controlDeviceBannerRestore";
    /// The unprepared banner's **Add as new deck**.
    pub const ADD_AS_NEW: &str = "controlDeviceAddAsNew";
    pub const REMOVE: &str = "controlDeviceRemove";
    pub const RESET: &str = "controlDeviceReset";
    pub const REMOVE_HELP: &str = "controlDeviceRemoveHelp";
    pub const CONFIRM_CANCEL: &str = "controlDeviceConfirmCancel";
    pub const RESTORE_CONFIRM: &str = "controlDeviceRestoreConfirm";
    pub const REMOVE_CONFIRM: &str = "controlDeviceRemoveConfirm";
    pub const RESET_EXPORT: &str = "controlDeviceResetExport";
    pub const RESET_CONFIRM: &str = "controlDeviceResetConfirm";
    pub const ADD_VIRTUAL: &str = "controlDeviceAddVirtual";
    pub const ADD_VIRTUAL_NAME: &str = "controlDeviceAddVirtualName";
    pub const ADD_VIRTUAL_NAME_ERROR: &str = "controlDeviceAddVirtualNameError";
    pub const ADD_VIRTUAL_COLUMNS: &str = "controlDeviceAddVirtualColumns";
    pub const ADD_VIRTUAL_COLUMNS_DOWN: &str = "controlDeviceAddVirtualColumnsDown";
    pub const ADD_VIRTUAL_COLUMNS_UP: &str = "controlDeviceAddVirtualColumnsUp";
    pub const ADD_VIRTUAL_ROWS: &str = "controlDeviceAddVirtualRows";
    pub const ADD_VIRTUAL_ROWS_DOWN: &str = "controlDeviceAddVirtualRowsDown";
    pub const ADD_VIRTUAL_ROWS_UP: &str = "controlDeviceAddVirtualRowsUp";
    /// The live grid preview beside COLUMNS and ROWS.
    pub const ADD_VIRTUAL_PREVIEW: &str = "controlDeviceAddVirtualPreview";
    /// PLACEMENT's help line.
    pub const ADD_VIRTUAL_PLACEMENT_HELP: &str = "controlDeviceAddVirtualPlacementHelp";
    pub const ADD_VIRTUAL_KEY_SIZE: &str = "controlDeviceAddVirtualKeySize";
    pub const ADD_VIRTUAL_OPACITY: &str = "controlDeviceAddVirtualOpacity";
    pub const ADD_VIRTUAL_PLACEMENT: &str = "controlDeviceAddVirtualPlacement";
    pub const ADD_VIRTUAL_EDGE: &str = "controlDeviceAddVirtualEdge";
    pub const ADD_VIRTUAL_MONITOR: &str = "controlDeviceAddVirtualMonitor";
    pub const ADD_VIRTUAL_WORKSPACE: &str = "controlDeviceAddVirtualWorkspace";
    pub const ADD_VIRTUAL_CANCEL: &str = "controlDeviceAddVirtualCancel";
    pub const ADD_VIRTUAL_CONFIRM: &str = "controlDeviceAddVirtualConfirm";
    pub const ADD_VIRTUAL_ERROR: &str = "controlDeviceAddVirtualError";
    pub const ADD_VIRTUAL_REASON: &str = "controlDeviceAddVirtualReason";
    pub const VIRTUAL_SECTION: &str = "controlDeviceVirtualSurface";
    /// SHAPE's steppers and preview.
    pub const VIRTUAL_COLUMNS: &str = "controlDeviceVirtualColumns";
    pub const VIRTUAL_COLUMNS_DOWN: &str = "controlDeviceVirtualColumnsDown";
    pub const VIRTUAL_COLUMNS_UP: &str = "controlDeviceVirtualColumnsUp";
    pub const VIRTUAL_ROWS: &str = "controlDeviceVirtualRows";
    pub const VIRTUAL_ROWS_DOWN: &str = "controlDeviceVirtualRowsDown";
    pub const VIRTUAL_ROWS_UP: &str = "controlDeviceVirtualRowsUp";
    pub const VIRTUAL_PREVIEW: &str = "controlDeviceVirtualPreview";
    /// A refused reshape under the steppers.
    pub const VIRTUAL_SHAPE_ERROR: &str = "controlDeviceVirtualShapeError";
    /// Show/Hide's help.
    pub const VIRTUAL_VISIBILITY_HELP: &str = "controlDeviceVirtualVisibilityHelp";
    pub const VIRTUAL_KEY_SIZE: &str = "controlDeviceVirtualKeySize";
    pub const VIRTUAL_OPACITY: &str = "controlDeviceVirtualOpacity";
    pub const VIRTUAL_PLACEMENT: &str = "controlDeviceVirtualPlacement";
    pub const VIRTUAL_PLACEMENT_REASON: &str = "controlDeviceVirtualPlacementReason";
    pub const VIRTUAL_EDGE: &str = "controlDeviceVirtualEdge";
    pub const VIRTUAL_MONITOR: &str = "controlDeviceVirtualMonitor";
    pub const VIRTUAL_WORKSPACE: &str = "controlDeviceVirtualWorkspace";
    pub const VIRTUAL_X: &str = "controlDeviceVirtualX";
    pub const VIRTUAL_X_DOWN: &str = "controlDeviceVirtualXDown";
    pub const VIRTUAL_X_UP: &str = "controlDeviceVirtualXUp";
    pub const VIRTUAL_Y: &str = "controlDeviceVirtualY";
    pub const VIRTUAL_Y_DOWN: &str = "controlDeviceVirtualYDown";
    pub const VIRTUAL_Y_UP: &str = "controlDeviceVirtualYUp";
    pub const VIRTUAL_STATUS: &str = "controlDeviceSurfaceStatus";
    pub const VIRTUAL_VISIBILITY: &str = "controlDeviceVirtualVisibility";
    pub const VIRTUAL_BIND: &str = "controlDeviceVirtualBind";
    pub const VIRTUAL_COPY: &str = "controlDeviceVirtualCopy";
    pub const VIRTUAL_ERROR: &str = "controlDeviceVirtualError";
    pub const BADGE: &str = "controlDeviceRestoreBadge";
    pub const ROUTE_CLOSE: &str = "deckDeviceSettingsClose";
    pub const ROUTE: &str = "deckDeviceSettingsDialog";
}

pub const MENU_ENTRY: &str = "controlDeviceSelectMenu";

/// The Forget confirmation's body for a physical deck.
const FORGET_PHYSICAL: &str = "myXstream forgets this deck and its settings. It returns to set-up while connected, and comes back as a new deck if reconnected later. Profiles that use it stay in Deck Profiles.";
/// The Forget confirmation's body for a virtual deck.
const FORGET_VIRTUAL: &str =
    "myXstream forgets this deck and its settings and closes its on-screen panel.";

/// The Settings-host copy of the backup scope, kept in both hosts.
const SCOPE_COPY: &str = "Back up this device's profiles, layouts, unplaced controls, preferences, history and image resources. Backups can be restored to another identical device type.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuTarget {
    Device,
    Sleep,
    SaverTimeout,
    Saver,
    Fit,
    AddEdge,
    AddMonitor,
    AddWorkspace,
    VirtualEdge,
    VirtualMonitor,
    VirtualWorkspace,
}

#[derive(Clone, Debug)]
struct AddVirtualDraft {
    name: String,
    columns: i64,
    rows: i64,
    key_size: i64,
    opacity: i64,
    placement: VirtualPlacement,
    edge: VirtualEdge,
    monitor: String,
    /// The floating deck's workspace on `monitor`.
    workspace: String,
    /// Whether the key size was moved: until then it fits the monitor.
    key_size_chosen: bool,
    /// Whether NAME was edited or Add attempted: until then its refusal
    /// is not shown, though it still disables Add.
    name_refusal_shown: bool,
}

/// The touch light slider's optimistic hold: the knob's
/// value while it moves, and the value committed through
/// `deck.device.updateSettings` until deckd reports it or 1000 ms pass (the
/// same rule as [`BrightnessHold`]). Unlike brightness it never throttles
/// a drag: it sends only what the slider commits.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct TouchHold {
    shown: Option<i64>,
    sent: Option<(i64, Instant)>,
}

impl TouchHold {
    fn moved(&mut self, value: i64) {
        self.shown = Some(value);
    }

    fn committed(&mut self, value: i64, now: Instant) {
        self.shown = Some(value);
        self.sent = Some((value, now));
    }

    fn value(&mut self, daemon: i64, now: Instant) -> i64 {
        if let Some((sent, at)) = self.sent
            && (daemon == sent
                || now.saturating_duration_since(at) >= BrightnessHold::SETTLE_TIMEOUT)
        {
            self.sent = None;
            self.shown = None;
        }
        self.shown.unwrap_or(daemon)
    }

    fn shown(self, daemon: i64) -> i64 {
        self.shown.unwrap_or(daemon)
    }

    fn clear(&mut self) {
        *self = Self::default();
    }
}

/// A slider value as a whole percent, 0 to 100; `None` when not finite.
fn whole_percent(value: f64) -> Option<i64> {
    if !value.is_finite() {
        return None;
    }
    format!("{:.0}", value.clamp(0.0, 100.0))
        .parse::<i64>()
        .ok()
}

/// Optimistic hold and throttle for one virtual surface slider. It mirrors
/// [`BrightnessHold`] but retains the surface fields' wider value range.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct VirtualValueHold {
    shown: Option<i64>,
    queued: Option<i64>,
    sent: Option<(i64, Instant)>,
    last_send: Option<Instant>,
}

impl VirtualValueHold {
    fn moved(&mut self, value: i64, now: Instant) -> Option<i64> {
        self.shown = Some(value);
        self.queued = Some(value);
        if self
            .last_send
            .is_none_or(|sent| now.saturating_duration_since(sent) >= BrightnessHold::SEND_INTERVAL)
        {
            return self.take_queued(now);
        }
        None
    }

    fn tick(&mut self, now: Instant) -> Option<i64> {
        if self.queued.is_some()
            && self.last_send.is_none_or(|sent| {
                now.saturating_duration_since(sent) >= BrightnessHold::SEND_INTERVAL
            })
        {
            return self.take_queued(now);
        }
        None
    }

    fn take_queued(&mut self, now: Instant) -> Option<i64> {
        let value = self.queued.take()?;
        self.last_send = Some(now);
        self.sent = Some((value, now));
        Some(value)
    }

    fn value(&mut self, daemon: i64, now: Instant) -> i64 {
        if let Some((sent, at)) = self.sent
            && (daemon == sent
                || now.saturating_duration_since(at) >= BrightnessHold::SETTLE_TIMEOUT)
        {
            self.sent = None;
            self.shown = None;
        }
        self.shown.unwrap_or(daemon)
    }

    fn shown(self, daemon: i64) -> i64 {
        if self.sent.is_some_and(|(sent, _)| daemon == sent) {
            daemon
        } else if let Some(shown) = self.shown {
            shown
        } else {
            daemon
        }
    }

    fn clear(&mut self) {
        *self = Self::default();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum VirtualValue {
    KeySize,
    Opacity,
    X,
    Y,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ColourTrimChannel {
    Red,
    Green,
    Blue,
    Gamma,
}

impl ColourTrimChannel {
    const ALL: [Self; 4] = [Self::Red, Self::Green, Self::Blue, Self::Gamma];

    const fn range(self) -> (i64, i64) {
        match self {
            Self::Red | Self::Green | Self::Blue => (myxstream_core::limits::COLOUR_GAIN_MIN, 100),
            Self::Gamma => (70, 130),
        }
    }
}

impl Default for AddVirtualDraft {
    fn default() -> Self {
        Self {
            name: String::new(),
            columns: 4,
            rows: 2,
            key_size: 96,
            opacity: 100,
            placement: VirtualPlacement::Docked,
            edge: VirtualEdge::Bottom,
            monitor: String::new(),
            workspace: String::new(),
            key_size_chosen: false,
            name_refusal_shown: false,
        }
    }
}

#[derive(Clone, Debug)]
struct OpenMenu {
    target: MenuTarget,
    anchor: Rectangle,
    state: MenuState,
}

#[derive(Clone, Debug)]
pub enum Event {
    /// A click gave a field iced's focus; the focus model follows
    /// (`OmTextInput::on_focus`).
    FieldFocused(&'static str),
    Entered,
    OpenMenu(MenuTarget, Rectangle),
    /// The open select's menu; the target travels with the event because
    /// the select's close arrives before the row's trigger.
    Menu(MenuTarget, MenuEvent),
    NameEdited(String),
    NameCommit(String),
    Brightness(f64),
    BrightnessTick,
    BrightnessSettle,
    ColourTrim(ColourTrimChannel, f64),
    ColourTrimTick,
    ColourTrimSettle,
    ColourTrimReset,
    /// The touch light slider moved: the readout follows.
    TouchBrightness(f64),
    /// The touch light slider settled: store it.
    TouchBrightnessCommit(f64),
    TouchBrightnessSettle,
    ToggleSwipe(bool),
    DisplayPower(PowerState),
    BackgroundEdited(String),
    BackgroundCommit(String),
    ChooseImage,
    ClearImage,
    Export,
    Import,
    /// The unprepared banner's **Restore from backup…**: the
    /// restore that also sets the deck up.
    RestoreFromBackup,
    /// The unprepared banner's primary **Add as new deck**.
    AddAsNewDeck,
    Diagnostics,
    Remove,
    Reset,
    ResetExport,
    OpenAddVirtual,
    AddVirtualName(String),
    AddVirtualColumns(i32),
    AddVirtualRows(i32),
    /// SHAPE's steppers.
    VirtualColumns(i32),
    VirtualRows(i32),
    /// `deck.device.reshapeVirtual` answered on link `Generation` for the
    /// device: the reply, or the refusal as the panel words it.
    Reshaped(
        Generation,
        DeviceId,
        Arc<Result<ReshapeVirtualResult, String>>,
    ),
    AddVirtualKeySize(f64),
    AddVirtualOpacity(f64),
    AddVirtualPlacement(String),
    AddVirtualCancel,
    AddVirtualConfirm,
    MonitorsLoaded(Vec<String>, Vec<DesktopOutput>),
    VirtualKeySize(f64),
    VirtualKeySizeTick,
    VirtualKeySizeSettle,
    VirtualOpacity(f64),
    VirtualOpacityTick,
    VirtualOpacitySettle,
    VirtualX(i32),
    VirtualXTick,
    VirtualXSettle,
    VirtualY(i32),
    VirtualYTick,
    VirtualYSettle,
    VirtualPlacement(String),
    VirtualVisibility(bool),
    VirtualStarted(DeviceId, Arc<Result<SurfaceStatus, String>>),
    /// The answer to the form's own surface status query.
    VirtualStatus(DeviceId, SurfaceStatus),
    CopyVirtualBind,
    VirtualCreated(Generation, Arc<Result<CreateVirtualResult, String>>),
    CancelConfirmation,
    ConfirmImport,
    ConfirmRemove,
    ConfirmReset,
    /// A write that answers with the device (`updateSettings`,
    /// `setDisplayPower`): the reply reconciles the mirror.
    DeviceWritten(Arc<Result<DeviceResult, String>>),
    /// A write whose reply carries nothing the form shows.
    WriteFinished(Result<(), Arc<str>>),
    /// `deck.device.remove` answered on link `Generation`: the reply's
    /// `catalogRevision` is the new CAS scope.
    Removed(Generation, Result<Revision, Arc<str>>),
    Exported(DeviceId, Arc<Result<SummaryResult, String>>),
    Restored(DeviceId, Arc<Result<RestoreDeviceResult, String>>),
    Inspected(Arc<Result<InspectionResult, String>>),
    AssetImported(Arc<Result<AssetResult, String>>),
    PosterLoaded {
        class: ArtworkClass,
        source: &'static str,
        /// The deck projection's digest the poster was retinted for.
        art: Arc<str>,
        result: Arc<Result<PosterImages, String>>,
    },
    BrandingLoaded {
        /// The deck projection's digest the branding was composed for.
        art: Arc<str>,
        result: Arc<Result<FaceImage, String>>,
    },
    CustomPreviewLoaded(Arc<Result<FaceImage, String>>),
    CloseRoute,
}

#[derive(Clone, Debug)]
pub struct PosterImages {
    keys: FaceImage,
    strip: Option<FaceImage>,
}

/// A device-import path waiting for its inspection, bound to the device it
/// was chosen for.
#[derive(Clone, Debug)]
struct PendingImport {
    device: DeviceId,
    path: ClientPath,
}

/// What a removal confirmation was opened for (confirmations are
/// bound to their target when they open).
#[derive(Clone, Debug)]
struct RemoveTarget {
    device: DeviceId,
    name: String,
    catalog_revision: Revision,
    is_virtual: bool,
}

/// The last backup or restore result, for the device it belongs to; it
/// shows under its own card.
#[derive(Clone, Debug)]
struct BackupStatus {
    device: DeviceId,
    restore: bool,
    text: String,
}

#[derive(Clone, Debug)]
pub struct State {
    host: DevicesHost,
    screen: ScreenKey,
    owner_entry: EntryId,
    selected: Option<DeviceId>,
    name_draft: Option<String>,
    background_draft: Option<String>,
    brightness: BrightnessHold,
    colour_trim_red: VirtualValueHold,
    colour_trim_green: VirtualValueHold,
    colour_trim_blue: VirtualValueHold,
    colour_trim_gamma: VirtualValueHold,
    touch_brightness: TouchHold,
    virtual_key_size: VirtualValueHold,
    virtual_opacity: VirtualValueHold,
    virtual_x: VirtualValueHold,
    virtual_y: VirtualValueHold,
    virtual_status: Option<(DeviceId, SurfaceStatus)>,
    /// When the form last queried or started a surface: a poll answer whose
    /// observation started no later is older and is dropped.
    virtual_status_asked_at: Option<(DeviceId, Instant)>,
    virtual_visibility_write: bool,
    pending_import: Option<PendingImport>,
    /// The deck whose restore chooser the unprepared banner opened: its
    /// file may restore a deck that is not set up.
    banner_restore: Option<DeviceId>,
    inspection: Option<InspectionResult>,
    remove_target: Option<RemoveTarget>,
    reset_target: Option<RemoveTarget>,
    /// The Settings-owned reset request whose failure must clear Control's
    /// matching reset intent.
    reset_in_flight: Option<DeviceId>,
    busy: bool,
    status: Option<BackupStatus>,
    /// The deck bridge's error for this form's last failed write, shown in
    /// the Settings footer; cleared by a success.
    error: Option<String>,
    add_virtual_error: Option<String>,
    virtual_error: Option<String>,
    /// The last refused reshape, for the deck it was asked for.
    shape_error: Option<(DeviceId, String)>,
    posters: HashMap<(ArtworkClass, &'static str), PosterImages>,
    /// The effective palette the installed poster previews were drawn in.
    posters_palette: Option<PaletteChoice>,
    /// The effective deck projection requested for the branding preview.
    branding_art: Option<Arc<str>>,
    branding: Option<FaceImage>,
    custom_preview: Option<FaceImage>,
    menu: Option<OpenMenu>,
    add_virtual: Option<AddVirtualDraft>,
    monitors: Vec<String>,
    /// The desktop's outputs with their sizes and workspaces;
    /// empty when the desktop cannot say.
    outputs: Vec<DesktopOutput>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            host: DevicesHost::Settings,
            screen: ScreenKey::Settings,
            owner_entry: EntryId::new(SETTINGS_ENTRY),
            selected: None,
            name_draft: None,
            background_draft: None,
            brightness: BrightnessHold::default(),
            colour_trim_red: VirtualValueHold::default(),
            colour_trim_green: VirtualValueHold::default(),
            colour_trim_blue: VirtualValueHold::default(),
            colour_trim_gamma: VirtualValueHold::default(),
            touch_brightness: TouchHold::default(),
            virtual_key_size: VirtualValueHold::default(),
            virtual_opacity: VirtualValueHold::default(),
            virtual_x: VirtualValueHold::default(),
            virtual_y: VirtualValueHold::default(),
            virtual_status: None,
            virtual_status_asked_at: None,
            virtual_visibility_write: false,
            pending_import: None,
            banner_restore: None,
            inspection: None,
            remove_target: None,
            reset_target: None,
            reset_in_flight: None,
            busy: false,
            status: None,
            error: None,
            add_virtual_error: None,
            virtual_error: None,
            shape_error: None,
            posters: HashMap::new(),
            posters_palette: None,
            branding_art: None,
            branding: None,
            custom_preview: None,
            menu: None,
            add_virtual: None,
            monitors: Vec::new(),
            outputs: Vec::new(),
        }
    }
}

impl State {
    fn colour_trim_hold(&mut self, channel: ColourTrimChannel) -> &mut VirtualValueHold {
        match channel {
            ColourTrimChannel::Red => &mut self.colour_trim_red,
            ColourTrimChannel::Green => &mut self.colour_trim_green,
            ColourTrimChannel::Blue => &mut self.colour_trim_blue,
            ColourTrimChannel::Gamma => &mut self.colour_trim_gamma,
        }
    }

    fn colour_trim_shown(&self, channel: ColourTrimChannel, daemon: i64) -> i64 {
        match channel {
            ColourTrimChannel::Red => self.colour_trim_red.shown(daemon),
            ColourTrimChannel::Green => self.colour_trim_green.shown(daemon),
            ColourTrimChannel::Blue => self.colour_trim_blue.shown(daemon),
            ColourTrimChannel::Gamma => self.colour_trim_gamma.shown(daemon),
        }
    }
}

/// Whether `target` is a value control of this form (AT `SetValue`).
pub fn accepts_value(target: &str) -> bool {
    matches!(
        target,
        ids::NAME
            | ids::BACKGROUND
            | ids::BRIGHTNESS
            | ids::ADD_VIRTUAL_NAME
            | ids::ADD_VIRTUAL_KEY_SIZE
            | ids::ADD_VIRTUAL_OPACITY
            | ids::VIRTUAL_KEY_SIZE
            | ids::VIRTUAL_OPACITY
    )
}

/// Whether a connected and supported device can reset a rejected settings
/// file or collection from the reduced settings form.
fn can_reset_invalid(device: &DeviceState) -> bool {
    use myxstream_ipc::dto::deck::common::StoredIssueLevel;
    let parts = device.parts();
    parts.supported
        && parts.connected
        && parts.stored_issues.as_slice().iter().any(|issue| {
            matches!(
                issue.level,
                StoredIssueLevel::Device | StoredIssueLevel::Collection
            )
        })
}

/// Whether `device` is a supported deck nothing has set up yet: it keeps
/// its row (removal, its on-screen surface) but shows the reduced
/// unprepared form.
fn awaiting_setup(device: &DeviceState) -> bool {
    device.parts().supported && !device.parts().prepared
}

/// The device selector's menu rows, connected first, every known device
/// selectable. The shared description includes "Not set up" for a supported
/// deck awaiting set-up.
fn device_menu_rows(model: &crate::model::deck::DeckModel) -> Vec<MenuRow<'static>> {
    ordered(&model.devices)
        .into_iter()
        .map(|device| {
            MenuRow::new(
                settings_device_name(device, model),
                device.parts().device_id.to_string(),
            )
            .description(device_selector_description(device, &model.devices, true))
        })
        .collect()
}

/// The Settings host's device order: connected first, then by name. Virtual
/// decks are first-class rows in the same selector.
fn ordered(devices: &[DeviceState]) -> Vec<&DeviceState> {
    let mut rows: Vec<&DeviceState> = devices.iter().collect();
    rows.sort_by(|left, right| {
        right
            .parts()
            .connected
            .cmp(&left.parts().connected)
            .then_with(|| left.parts().name.as_str().cmp(right.parts().name.as_str()))
    });
    rows
}

mod actions;
mod dialogs;
mod lifecycle;
mod settings;
mod update;
mod view;
/// Two aligned columns, stacked at compact width ("Compact width
/// stacks the two columns and the two cards").
fn columns<'a>(
    skin: &'a myxstream_widgets::theme::Skin,
    compact: bool,
    left: Element<'a, Event>,
    right: Element<'a, Event>,
) -> Element<'a, Event> {
    if compact {
        column![left, right]
            .spacing(skin.metrics().space(14.0))
            .width(Length::Fill)
            .into()
    } else {
        row![
            container(left).width(Length::FillPortion(1)),
            container(right).width(Length::FillPortion(1)),
        ]
        .spacing(skin.metrics().space(18.0))
        .align_y(Alignment::Start)
        .into()
    }
}

/// The identity facts line: a physical deck's serial,
/// firmware and controls; a virtual deck's grid and its one identifier,
/// the id the bind snippet and the CLI use.
fn facts_line(device: &DeviceState) -> String {
    let parts = device.parts();
    let capabilities = &parts.capabilities;
    if parts.is_virtual {
        let (columns, rows) = (capabilities.key_columns.get(), capabilities.key_rows.get());
        return format!(
            "Virtual deck · {columns} × {rows} {} · ID {}",
            if columns.saturating_mul(rows) == 1 {
                "key"
            } else {
                "keys"
            },
            parts.device_id
        );
    }
    let firmware = parts
        .firmware
        .as_ref()
        .map_or("unavailable", |firmware| firmware.as_str());
    if parts.descriptor_id.as_str() == "streamdeck-neo" {
        return format!(
            "{} · Firmware {firmware} · 8 keys · Infobar · 2 touch points",
            parts.serial
        );
    }
    let mut facts = format!(
        "{} · Firmware {firmware} · {}",
        parts.serial,
        counted(capabilities.key_count.get(), "key")
    );
    let dials = capabilities.dial_count.get();
    if dials > 0 {
        let _ = write!(facts, " · {}", counted(dials, "dial"));
    }
    if capabilities.touch_strip {
        facts.push_str(" · touch strip");
    }
    facts
}

/// The two cards' copy (mock-up `design/deck-devices.html`): what a
/// backup holds and what a restore replaces, for a virtual deck, an
/// offline deck and a connected one.
fn backup_card_copy(device: &DeviceState) -> (&'static str, &'static str) {
    let parts = device.parts();
    if parts.is_virtual {
        (
            "Saves its profiles, layouts, preferences and images to a .myxbackup file.",
            "Replaces this deck's configuration from a .myxbackup with the same grid.",
        )
    } else if parts.connected {
        (
            "Saves its profiles, layouts, unplaced controls, preferences, history and images to a .myxbackup file.",
            "Replaces this deck's configuration from a .myxbackup made on the same model. The live layout may change.",
        )
    } else {
        (
            "Works while the deck is offline: the backup is its stored configuration.",
            "Reconnect the deck to restore.",
        )
    }
}

/// One BACKUP AND RESTORE card.
struct BackupCard<'a> {
    title: &'static str,
    copy: &'static str,
    copy_id: &'static str,
    card_id: &'static str,
    action: (&'static str, &'static str, Event),
    enabled: bool,
    result: Option<(&'a str, &'static str)>,
}

/// A bordered card: the title, the copy, then the action and, after a
/// backup or restore, its result line.
fn backup_card<'a>(ctx: &ViewCtx<'a>, card: BackupCard<'a>) -> Element<'a, Event> {
    let skin = ctx.skin;
    let BackupCard {
        title,
        copy,
        copy_id,
        card_id,
        action: (label, action_id, event),
        enabled,
        result,
    } = card;
    let mut body = column![
        OmText::new(title, skin).bold(),
        OmText::new(copy, skin)
            .role(TextRole::BodySmall)
            .color(skin.roles().text_secondary)
            .object_name(copy_id)
            .wrap(Wrap::Word),
        row![focus_button(
            ctx,
            label,
            action_id,
            ButtonVariant::Outline,
            enabled,
            event
        )],
    ]
    .spacing(skin.metrics().space(6.0))
    .width(Length::Fill);
    if let Some((text, id)) = result {
        body = body.push(
            OmText::new(text, skin)
                .role(TextRole::BodySmall)
                .object_name(id)
                .wrap(Wrap::Word),
        );
    }
    let mut semantics = Semantics::new("XDeviceBackupCard", Role::Group);
    semantics.object_name = Some(card_id.to_owned());
    semantics.name = Some(title.to_owned());
    SemanticWidget::new(
        semantics,
        OmChip::new(
            container(body)
                .padding([skin.metrics().space(12.0), skin.metrics().space(14.0)])
                .width(Length::Fill),
            ChipKind::OverlayPanel,
            skin,
        ),
    )
    .into()
}

/// The Fit select's values in `FIT_CHOICES` order.
const FITS: [Fit; 5] = [Fit::Fit, Fit::Fill, Fit::Stretch, Fit::Tile, Fit::Center];

const fn fit_value(fit: Fit) -> &'static str {
    match fit {
        Fit::Fit => "fit",
        Fit::Fill => "fill",
        Fit::Stretch => "stretch",
        Fit::Tile => "tile",
        Fit::Center => "center",
    }
}

/// The SLEEP AFTER value.
fn sleep_value(device: &DeviceState) -> String {
    let settings = device.parts().settings.parts();
    if settings.sleep_on_lock {
        "lock".to_owned()
    } else {
        settings.sleep_after_minutes.minutes().to_string()
    }
}

/// `sleepOptions()`: filtered above
/// the screensaver timeout unless the screensaver is Off or Never.
fn sleep_options(device: &DeviceState) -> Vec<(&'static str, &'static str)> {
    let saver = &device.parts().settings.parts().screensaver;
    visible_sleep_choices(saver.timeout_minutes.minutes().into(), saver.enabled)
        .into_iter()
        .map(|choice| (choice.key, choice.label))
        .collect()
}

/// `count` and `noun`, plural unless the count is exactly one
/// ("1 profile", "0 image resources").
fn counted(count: u64, noun: &str) -> String {
    if count == 1 {
        format!("{count} {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// A connected virtual deck's status:
/// "Hidden" when stored hidden, "Waiting
/// for <monitor>" when its stored monitor is not among the connected
/// outputs, "On screen · <monitor>" while the surface runs (with ",
/// workspace <name>" for a floating deck's stored workspace), otherwise
/// (stopped, unavailable or not yet answered) "Virtual". `monitors` is
/// empty while the outputs are unknown; nothing then waits.
pub(super) fn virtual_status_line(
    status: Option<&SurfaceStatus>,
    surface: &VirtualSurface,
    monitors: &[String],
) -> String {
    let monitor = surface.monitor.as_str();
    if !surface.visible {
        "Connected · Hidden".to_owned()
    } else if !monitor.is_empty()
        && !monitors.is_empty()
        && !monitors.iter().any(|output| output == monitor)
    {
        format!("Connected · Waiting for {monitor}")
    } else if status.is_some_and(SurfaceStatus::is_running) {
        let workspace = surface.workspace.as_str();
        match (monitor.is_empty(), surface.placement, workspace.is_empty()) {
            (true, _, _) => "Connected · On screen".to_owned(),
            // A floating deck lives on its stored workspace.
            (false, VirtualPlacement::Floating, false) => {
                format!("Connected · On screen · {monitor}, workspace {workspace}")
            }
            (false, _, _) => format!("Connected · On screen · {monitor}"),
        }
    } else {
        "Connected · Virtual".to_owned()
    }
}

/// The status line under the facts line: "Connected ·
/// USB" / "Remembered · last seen …"; a connected virtual deck reads its observed `surface`
/// ([`virtual_status_line`]); a deck nothing has set up adds " · Not set
/// up".
fn status_line(
    device: &DeviceState,
    surface: Option<&SurfaceStatus>,
    monitors: &[String],
) -> String {
    let parts = device.parts();
    let mut line = if parts.connected {
        match parts.settings.parts().virtual_surface.as_ref() {
            Some(settings) if parts.is_virtual => virtual_status_line(surface, settings, monitors),
            _ if parts.is_virtual => "Connected · Virtual".to_owned(),
            _ => "Connected · USB".to_owned(),
        }
    } else {
        format!(
            "Remembered · last seen {}",
            relative_last_seen(
                parts.last_seen_at.map(|seen| seen.get().as_datetime()),
                time::OffsetDateTime::now_utc(),
            )
        )
    };
    if awaiting_setup(device) {
        line.push_str(" · Not set up");
    }
    line
}

const fn artwork_class_name(class: ArtworkClass) -> &'static str {
    match class {
        ArtworkClass::Mini => "mini",
        ArtworkClass::Mk2 => "mk2",
        ArtworkClass::Neo => "neo",
        ArtworkClass::Xl => "xl",
        ArtworkClass::Plus => "plus",
        ArtworkClass::None => "none",
    }
}

fn poster_art_token(choice: PaletteChoice, theme: &myxstream_artwork::DeckTheme) -> String {
    let choice = match choice {
        PaletteChoice::Themed => "themed",
        PaletteChoice::Neutral => "neutral",
    };
    format!("{choice}:{}", theme.digest())
}

fn preview_art_token(
    choice: PaletteChoice,
    theme: &myxstream_artwork::DeckTheme,
    background: HexColor,
) -> String {
    format!("{}:{background}", poster_art_token(choice, theme))
}

fn empty_settings(device_id: DeviceId) -> UpdateSettingsParams {
    UpdateSettingsParams {
        device_id,
        name: Patch::Absent,
        sleep_after_minutes: None,
        sleep_on_lock: None,
        swipe_changes_page: None,
        touch_brightness: None,
        colour_trim: Patch::Absent,
        screensaver: Patch::Absent,
        virtual_surface: None,
    }
}

/// Black, the background the form writes.
fn black_background() -> Option<HexColor> {
    HexColor::parse(&format!("#{:06x}", 0)).ok()
}

/// `safeTheme()`: the deck theme slug; when the skin names
/// none, or a slug that is not a theme token, the palette the posters were
/// drawn in (packaged data, `tokyo-night`).
pub(super) fn poster_theme(deck_theme: &str) -> String {
    if !deck_theme.is_empty() && ThemeToken::new(deck_theme).is_ok() {
        deck_theme.to_owned()
    } else {
        myxstream_artwork::packaged::screensaver_base()
            .unwrap_or_default()
            .to_owned()
    }
}

/// The shaded wordmark fitted and centred on the preview's ground.
fn themed_branding_face(
    palette: &myxstream_artwork::ArtworkPalette,
    wordmark: myxstream_core::skin::Color,
    background: myxstream_core::skin::Color,
    source: String,
) -> Result<FaceImage, String> {
    use image::imageops::{FilterType, replace};
    use image::{DynamicImage, Rgba, RgbaImage};
    use myxstream_artwork::{ArtworkRole, Raster};

    let decoded = myxstream_artwork::decode_untrusted(myxstream_artwork::screensaver_branding())
        .map_err(|error| error.to_string())?
        .into_raster();
    let brand =
        myxstream_artwork::BrandMark::from_wordmark(&decoded).map_err(|error| error.to_string())?;
    let accent = palette
        .color(ArtworkRole::Accent)
        .ok_or_else(|| "branding palette has no accent".to_owned())?;
    let preview = brand.themed_preview(accent, wordmark, background);
    let image = RgbaImage::from_raw(preview.width(), preview.height(), preview.into_rgba8())
        .ok_or_else(|| "branding preview pixels have invalid dimensions".to_owned())?;
    let (width, height) = (u32::from(PREVIEW_WIDTH), u32::from(PREVIEW_HEIGHT));
    let fitted = DynamicImage::ImageRgba8(image)
        .resize(width, height, FilterType::Lanczos3)
        .into_rgba8();
    let mut tile = RgbaImage::from_pixel(
        width,
        height,
        Rgba([background.red, background.green, background.blue, u8::MAX]),
    );
    let left = (width - fitted.width()) / 2;
    let top = (height - fitted.height()) / 2;
    replace(&mut tile, &fitted, i64::from(left), i64::from(top));
    let tile =
        Raster::from_rgba8(width, height, tile.into_raw()).map_err(|error| error.to_string())?;
    Ok(FaceImage::from_raster(tile, source))
}

/// A packaged poster decoded, recoloured from `drawn_in` to the live
/// `target` palette and prepared as a face (blocking; one worker).
fn retinted_face(
    png: &[u8],
    drawn_in: Option<&myxstream_artwork::ArtworkPalette>,
    target: &myxstream_artwork::ArtworkPalette,
    source: String,
) -> Result<FaceImage, String> {
    let raster = myxstream_artwork::decode_untrusted(png)
        .map_err(|error| error.to_string())?
        .into_raster();
    let raster = myxstream_artwork::retint_raster(&raster, drawn_in, Some(target));
    Ok(FaceImage::from_raster(raster.into_owned(), source))
}

fn token_patch(token: &str) -> Patch<ThemeToken> {
    ThemeToken::new(token).map_or(Patch::Clear, Patch::Set)
}

/// A content image (a poster is
/// content, not style), sized by the frozen layout and retaining the
/// app-owned raster's logical source for AT.
fn content_image(image: &FaceImage, width: f32, height: f32) -> Element<'_, Event> {
    let width = if width.is_finite() {
        Length::Fixed(width)
    } else {
        Length::Fill
    };
    myxstream_widgets::om::OmTiledImage::new(image, image.source())
        .width(width)
        .height(Length::Fixed(height))
        .into()
}

/// The poster frame: the skin's preview chip (any frame
/// around the poster uses an existing primitive).
fn frame<'a>(
    skin: &'a myxstream_widgets::theme::Skin,
    content: impl Into<Element<'a, Event>>,
    object_name: &'static str,
) -> Element<'a, Event> {
    let mut semantics = myxstream_widgets::semantics::Semantics::new(
        "Rectangle",
        myxstream_widgets::semantics::Role::Image,
    );
    semantics.object_name = Some(object_name.to_owned());
    myxstream_widgets::semantics::SemanticWidget::new(
        semantics,
        OmChip::new(
            container(content)
                .width(Length::Fixed(f32::from(PREVIEW_WIDTH)))
                .height(Length::Fixed(f32::from(PREVIEW_HEIGHT)))
                .center_x(Length::Fixed(f32::from(PREVIEW_WIDTH)))
                .center_y(Length::Fixed(f32::from(PREVIEW_HEIGHT))),
            ChipKind::Preview,
            skin,
        ),
    )
    .into()
}

fn focus_button<'a>(
    ctx: &ViewCtx<'a>,
    label: &'static str,
    id: &'static str,
    variant: ButtonVariant,
    enabled: bool,
    event: Event,
) -> OmButton<'a, Event> {
    let focus = FocusId(id.to_owned());
    OmButton::new(label, ctx.skin)
        .compact(true)
        .variant(variant)
        .enabled_action(enabled)
        .object_name(id)
        .focus(focus.clone(), ctx.focus.is_focused(&focus)) // clone: the widget owns its focus id.
        .ring_visible(ctx.focus.shows_ring(&focus))
        .on_press(event)
}

/// deckd's failed `deck_state` store, when its status reports one.
fn deck_store_failure(deck: &DeckModel) -> Option<&StoreStatus> {
    deck.status
        .as_ref()?
        .parts()
        .store_problems
        .as_slice()
        .iter()
        .map(DeckStoreStatus::get)
        .find(|status| {
            status.store() == StoreName::DeckState && status.state() == StoreState::Failed
        })
}

/// How a refused reshape is worded to `wanted` (columns, rows):
/// A blocked reshape names the first assigned slot outside the smaller grid,
/// by column when cut off horizontally and by row otherwise. A revision conflict asks for a retry.
fn reshape_refusal(error: &ClientError, wanted: (i64, i64)) -> String {
    use myxstream_ipc::error::DataValue;
    let ClientError::Rpc(rpc) = error else {
        return error.to_string();
    };
    if rpc.code() == Code::Conflict {
        return "Devices changed; try again.".to_owned();
    }
    let data = rpc.data();
    let int = |name: &str| match data.get(name) {
        Some(DataValue::Int(value)) => Some(*value),
        _ => None,
    };
    let occupied = matches!(
        data.get("state"),
        Some(DataValue::Text(state)) if state == "virtual_shape_occupied"
    );
    match (
        occupied,
        data.get("profileName"),
        int("pageIndex"),
        int("column"),
        int("row"),
    ) {
        (true, Some(DataValue::Text(profile)), Some(page), Some(column), Some(row)) => {
            if column > wanted.0 {
                format!("Column {column} has keys on {profile}, page {page}.")
            } else {
                format!("Row {row} has keys on {profile}, page {page}.")
            }
        }
        _ => rpc.message_text().to_owned(),
    }
}

fn backup_export_error(error: &ClientError) -> String {
    use myxstream_core::roots::inventory::package_settings_stem;
    use myxstream_core::values::PackageId;
    use myxstream_ipc::dto::deck::DeckText;
    use myxstream_ipc::error::DataValue;

    let ClientError::Rpc(rpc) = error else {
        return error.to_string();
    };
    if rpc.message_text() != DeckText::PluginSettingsUnreadable.as_str() {
        return error.to_string();
    }
    if let (Some(DataValue::Text(package)), Some(DataValue::Text(stem))) =
        (rpc.data().get("pluginId"), rpc.data().get("itemId"))
        && let Ok(package) = PackageId::new(package.as_ref())
        && package_settings_stem(&package) == stem.as_ref()
    {
        return format!(
            "{package}. {}",
            rpc.message_text().replace("<itemId>", stem.as_ref())
        );
    }
    error.to_string()
}

fn virtual_create_error(error: &ClientError) -> String {
    if matches!(&error, ClientError::Rpc(rpc) if rpc.code() == Code::Conflict) {
        "Devices changed; try again.".to_owned()
    } else {
        error.to_string()
    }
}

/// The Name field's refusal, shown on the field.
fn add_virtual_name_refusal(draft: &AddVirtualDraft) -> Option<&'static str> {
    let name = draft.name.trim();
    if name.is_empty() {
        return Some("Name is required.");
    }
    if name.chars().nth(256).is_some() {
        return Some("Name must be 256 characters or fewer.");
    }
    if Name::new(name.to_owned()).is_err() {
        return Some("Name must be a single line without NUL characters.");
    }
    None
}

/// A refusal that is not the name's: it disables Add and shows as the
/// footer caption.
fn add_virtual_form_refusal(
    draft: &AddVirtualDraft,
    catalog_revision: Option<Revision>,
    outputs: &[DesktopOutput],
) -> Option<String> {
    if catalog_revision.is_none() {
        return Some("Device catalogue is unavailable.".to_owned());
    }
    // With no output to name there is nothing to add;
    // a desktop that answers with bare names cannot say which outputs it
    // has or which workspaces they show.
    if draft.monitor.is_empty() || outputs.is_empty() {
        return Some("Monitors unavailable".to_owned());
    }
    // A floating deck lives on one workspace of its monitor.
    if draft.placement == VirtualPlacement::Floating && draft.workspace.is_empty() {
        return Some("Workspaces unavailable".to_owned());
    }
    if draft.columns.saturating_mul(draft.rows) > i64::try_from(MAX_PAGE_KEYS).unwrap_or(i64::MAX) {
        return Some(format!(
            "A virtual deck can have at most {MAX_PAGE_KEYS} keys."
        ));
    }
    None
}

/// Why Add is disabled, if it is.
fn add_virtual_refusal(
    draft: &AddVirtualDraft,
    catalog_revision: Option<Revision>,
    outputs: &[DesktopOutput],
) -> Option<String> {
    add_virtual_name_refusal(draft)
        .map(str::to_owned)
        .or_else(|| add_virtual_form_refusal(draft, catalog_revision, outputs))
}

/// One confirmation dialogue's contract.
struct Confirm<'a> {
    entry: &'static str,
    width: f32,
    title: std::borrow::Cow<'a, str>,
    body: Column<'a, Event>,
    affirmative: &'static str,
    affirmative_id: &'static str,
    variant: ButtonVariant,
    enabled: bool,
    event: Event,
    /// An optional left-aligned action before the flexible spacer.
    secondary: Option<(&'static str, &'static str, Event)>,
    /// The Control Desk sheet's keyboard hint.
    legacy_keys: Option<&'static str>,
}

/// Cancel first and focused, then the affirmative action.
fn confirm_dialog<'a>(ctx: &ViewCtx<'a>, confirm: Confirm<'a>) -> OverlayContent<'a, Event> {
    let skin = ctx.skin;
    let Confirm {
        entry,
        width,
        title,
        body,
        affirmative,
        affirmative_id,
        variant,
        enabled,
        event,
        secondary,
        legacy_keys,
    } = confirm;
    let leading = if let Some((label, id, event)) = secondary {
        Some(focus_button(ctx, label, id, ButtonVariant::Outline, true, event).into())
    } else {
        legacy_keys.map(|keys| {
            OmText::new(keys, skin)
                .role(TextRole::BodySmall)
                .color(skin.roles().text_secondary)
                .into()
        })
    };
    let actions: [Element<'a, Event>; 2] = [
        focus_button(
            ctx,
            "Cancel",
            ids::CONFIRM_CANCEL,
            ButtonVariant::Outline,
            true,
            Event::CancelConfirmation,
        )
        .into(),
        focus_button(ctx, affirmative, affirmative_id, variant, enabled, event).into(),
    ];
    let footer = OmDialog::standard_footer_split(leading, actions, skin);
    let dialog = OmDialog::standard(body, Some("DEVICE"), title, skin)
        .object_name(entry)
        // Clamp the confirmation to the window width, with a wider
        // inset when it belongs to the Control Desk sheet.
        .width(
            width.min(
                (ctx.window_size.width
                    - if legacy_keys.is_some() {
                        LEGACY_CONFIRM_INSET
                    } else {
                        super::WINDOW_INSET
                    })
                .max(0.0),
            ),
        )
        .footer(footer)
        .dismiss_on_outside(legacy_keys.is_none())
        .native_child(ctx.overlays.swallows_keys())
        .on_dismiss(|_| Event::CancelConfirmation);
    OverlayContent::new(dialog, Placement::Centered).backdrop(OmScrim::new(skin))
}
