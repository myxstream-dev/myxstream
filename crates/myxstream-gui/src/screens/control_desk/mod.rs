//! Control Desk screen.
//! `carousel` owns focus stops, palettes and face projection.
//! `setup` owns deck set-up transitions and motion.
//! `containers` owns staged actions and drag admission.
//! `desk` owns workbench behaviour.
//! `faces` owns decoded face caching.
//! `geometry` owns desk layout geometry.
//! `update` owns reducer and key handling.
//! `view` owns screen composition.
//! `tests` owns focused inline-module tests.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures::{StreamExt as _, stream};
use iced::advanced::widget::Operation;
use iced::advanced::widget::operation::{Outcome, Scrollable};
use iced::animation::Easing;
use iced::keyboard::{Key, key::Named};
use iced::widget::operation::AbsoluteOffset;
use iced::widget::{Column, Space, container};
use iced::{Element, Length, Point, Rectangle, Size, Task, Vector};
use myxstream_actions::{
    Settings,
    manifest::{
        Children, ChildrenKind, ChildrenRule, ContainerAcceptance, TERMINAL_LAST_OPERATION_KEY,
        TerminalLastAction, terminal_last_action, terminal_last_operation_label,
    },
    provider::AuthoringGeometry,
};
use myxstream_core::deck_geometry::{self, DeckModel};
use myxstream_core::skin::{Neutral, Tokens};
use myxstream_ipc::client::{ClientError, Generation};
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::audio::control::ListResult as ControlListResult;
use myxstream_ipc::dto::audio::target::ControlTargetInput;
use myxstream_ipc::dto::audio::values::AtLeastOne;
use myxstream_ipc::dto::audio::values::TargetId;
use myxstream_ipc::dto::deck::DeckText;
use myxstream_ipc::dto::deck::asset;
use myxstream_ipc::dto::deck::authoring::{
    AppearanceTarget, AuthoringResult, ControlClear, ControlCopy, ControlCopySource,
    ControlRelocate, ControlSet, ControlSetMany, ControlWrite, ControlWrites, DeviceRevisionParams,
    DraftProfile, EditOp, LiveEditOp, LiveEditParams, PageClearAppearance, PageCreate,
    PageDuplicate, PageMove, PageSetAppearance, PageSetAppearanceParts, PreviewContainedParams,
    PreviewContainedParamsParts, PreviewPageParams, PreviewPageResult,
};
use myxstream_ipc::dto::deck::backup::PathParams;
use myxstream_ipc::dto::deck::common::{
    ContainerDataInput, ContainerSlot, DeviceId, SlotIndex, SlotKind, SwitchList,
};
use myxstream_ipc::dto::deck::device::{
    Capabilities, DeviceResult, DeviceStateParts, IdentifySetResult, UpdateSettings,
    UpdateSettingsParams, VirtualSurfacePatch, WashSlot,
};
use myxstream_ipc::dto::deck::layout::{
    ActionRef as StoredActionRef, ActionRefInput, AppearanceInput, BackgroundInput,
    BackgroundInputParts, Control, ControlInput, ControlSpec, DialBankSpec, DialBankSpecParts,
    KeyBackgroundInput, NestedControlSpec, Page, StateInput,
};
use myxstream_ipc::dto::deck::live::FrameSource;
use myxstream_ipc::dto::deck::notifications::DeckCoreNotification;
use myxstream_ipc::dto::deck::profile::RemovalPreview;
use myxstream_ipc::dto::deck::profile::{
    AudioStarterParams, StarterStep, StarterTarget, StarterTargets,
};
use myxstream_ipc::dto::deck::values::{Fit, TouchSource, View};
use myxstream_ipc::dto::deck::{authoring, backup, device, profile};
use myxstream_ipc::dto::plugin::catalog::{
    ActionCatalog, ActionCatalogFields, BuiltinAction, CategoryRole, PluginAction,
    PluginProviderFields,
};
use myxstream_ipc::types::{
    ActionUuid, Asset, BoundedVec, ClientPath, ColorOrTheme, Controller, Count, Digest, Id,
    JsonObject, Name, PackageId, Patch, Revision,
};
use myxstream_widgets::deck::carousel::compose::RasterSource;
use myxstream_widgets::deck::{
    BLOCK_HEIGHT_EXCLUDING_CHASSIS, Carousel, CarouselEffect, CarouselEvent, CarouselStop,
    CurrentOutline, DeckHero, DeckHeroKind, DeckKeyEvent, DeckPlate, DeviceFaceColors, FaceImage,
    FaceInfoBar, FaceKey, FaceRaster, FaceSpec, FaceStrip, FaceZone, KEY_SIZE, PageSlot, RailEvent,
    RailTab, RowKind, Source, StripEvent, TreeEvent, TreeRow, TriggerTileFeedback,
    WIDE_CHASSIS_WIDTH, XActionTree, XActionsRail, XDeckKey, XPageCarousel, XTouchStrip, ZoneSpec,
    branch_open, compose_new_page_slot, compose_page, compose_page_with_base, with_new_page_slot,
    workbench_block_rect, workbench_chassis_width,
};
use myxstream_widgets::drag::{
    ActionRef, DragKind, DragPayload, DragSource, DropOutcome, DropTargetId, SlotRef,
};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::icons::BundledIcons;
use myxstream_widgets::om::{
    ButtonVariant, IconStatus, MenuEvent, MenuRow, MenuState, OmButton, OmCheckbox, OmDialog,
    OmEmptyState, OmMenu, OmPanel, OmPopupSurface, OmProgressMarker, OmScrim, OmScrollView,
    OmSelect, OmSolidSurface, OmTabs, OmTextInput, SelectOption, TabItem, TabsVariant,
};
use myxstream_widgets::pickers::colour::ColourOutcome;
use myxstream_widgets::pickers::{ColourEvent, ColourField, ColourPickerState, XColourPicker};
use myxstream_widgets::semantics::{Node, Role, SemanticWidget, Semantics};
use myxstream_widgets::style::{ScrimKind, ToggleKind};
use myxstream_widgets::text::{OmText, TextRole, shaped_text_width};
use myxstream_widgets::theme::{Motion, Skin};

use crate::app::{DeckLinkState, RootCtx, ViewCtx};
use crate::links::deck::Read as DeckRead;
use crate::links::deck_error_text;
use crate::links::scratch;
use crate::model::deck::AuthoringView;
use crate::model::deck::{PaletteChoice, palette_choice};
use crate::models::deck_display_name::deck_display_name;
use crate::models::overlay::{EntryId, OverlayEntry, OverlayKind};
use crate::models::shortcuts::{KeyChord, LiveAction};
use crate::models::toasts::Severity;
use crate::platform::files::FileDialogKind;
use crate::platform::touchstrip_artwork::{preview_key, touch_previews};
use crate::platform::virtual_deck::SurfaceStatus;
use crate::screens::catalogue::{audio_face_signature, catalogue_states};
use crate::screens::control_editor::{
    ChildSources, child_required_summary, child_setting_summary, set_state_names,
};
use crate::screens::shell::TransitionOpacity;
use crate::screens::{
    EditorEvent, EditorSelection, KeyRoute, OverlayContent, Placement, RouteSheet, Screen,
    ScreenKey,
};
use crate::vm::control::{ActionTab, Cover, Dialog, SaveState, Selection};

mod carousel;
mod containers;
mod desk;
mod faces;
pub(crate) mod geometry;
mod setup;
mod update;
mod view;

use faces::{DeadlineChange, FaceCache, FaceSlot, TableContext};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlEntryTab {
    /// Direct keyboard activation uses the tab the editor is showing.
    Shown,
    /// A newly placed control opens ready to configure.
    Placed,
    /// The placement already asked the editor to show Action.
    PlacedAction,
}

#[derive(Clone, Debug)]
pub enum Message {
    ModelChanged,
    /// The desktop skin changed; a following deck applies its plate palette
    /// with deckd's first table under the matching theme digest.
    ThemeFrameChanged {
        previous_skin: Arc<Skin>,
        expected: Digest,
    },
    /// Settings started or failed a device reset. Its target is treated as
    /// the shown deck for the matching prepared-to-unprepared edge.
    SettingsResetStarted(DeviceId),
    SettingsResetFailed(DeviceId),
    EditorFlushCompleted(EditorFlushResult),
    EditorEvent(EditorEvent),
    Timer(ControlTimer),
    Tick(Instant),
    WindowResized,
    /// The root focus model changed without a Control Desk widget event.
    FocusChanged,
    /// The root hid the Control workspace; transient visual holds do not
    /// survive a desk switch.
    WorkspaceLeft,
    MotionChanged,
    PointerReleased,
    PressedMain,
    Swallow,
    SetUp,
    AddVirtual,
    SetupPrevious,
    SetupNext,
    SetupDeck(usize),
    SetupHover(bool),
    SetupPointerMoved,
    /// The chooser became the visible Control surface again.
    SetupEntered,
    SetupNotNow,
    SetupBack,
    SetupChoice(SetupChoice),
    SetupTarget(usize),
    SetupContinue,
    SetupConfirmRestore,
    SetupCancelRestore,
    SetupRetry,
    SetupOpenWorkbench,
    SetupOpenChooser,
    /// The chosen `.myxbackup`, readable by deckd.
    SetupRestorePath(Result<ClientPath, String>),
    /// `deck.backup.inspectDevice` for the chosen backup, made for
    /// `device` as restore request `request`.
    SetupRestoreInspected {
        device: DeviceId,
        request: u64,
        path: ClientPath,
        result: Box<Result<backup::InspectionResult, ClientError>>,
    },
    /// `deck.backup.restoreDevice`.
    SetupRestored(Box<Result<backup::RestoreDeviceResult, ClientError>>),
    /// Settings → Deck Devices' **Add as new deck**.
    SetupAddAsNew(DeviceId),
    SetupNextDeck,
    SetupTransitionBlocked,
    SetupArmed(Box<Result<IdentifySetResult, ClientError>>),
    SetupControls(Box<Result<ControlListResult, ClientError>>),
    SetupAuthoring(
        Generation,
        SetupOperation,
        Box<Result<AuthoringResult, ClientError>>,
    ),
    SetupPublishFailed {
        generation: Generation,
        device: DeviceId,
        error: String,
        discard: Box<Result<AuthoringResult, ClientError>>,
    },
    SetupInspected(Box<Result<backup::ProfileSummaryResult, ClientError>>),
    SetupImportPath(Result<ClientPath, String>),
    Mutation(Generation, Box<Result<AuthoringResult, ClientError>>),
    ProfileDuplicated(Generation, Box<Result<AuthoringResult, ClientError>>),
    /// Re-evaluate the live drag after Ctrl changes without pointer motion.
    ModifiersChanged,
    /// Window-global motion keeps a drag alive after it leaves its clipped
    /// source widget or scroll viewport.
    PointerMoved(Point),
    Navigation(Generation, Box<Result<AuthoringResult, ClientError>>),
    DeletePreview(Box<Result<RemovalPreview, ClientError>>),
    Carousel(CarouselEvent),
    Key(usize, DeckKeyEvent),
    Strip(StripEvent),
    /// The Neo Infobar slot's bar: one display zone.
    Infobar(StripEvent),
    ContainerBack,
    ContainerClose,
    ContainerChild(usize),
    ContainerTrayList(i64),
    ContainerTraySlot(String),
    ContainerSlotContext {
        slot: String,
        anchor: Rectangle,
    },
    /// A key-action face tile in the open container tray.
    ContainerKeyTile(usize, DeckKeyEvent),
    /// A dial-action strip-face tile in the open container tray.
    ContainerDialTile(usize, StripEvent),
    ContainerAddTile(DeckKeyEvent),
    ContainerDialAddTile(StripEvent),
    /// The Audio Desk's model changed while a stage is open: the filtered
    /// panel works out again which target-backed actions it can add.
    ContainerAudioChanged,
    /// deckd's target-appearance mirror advanced; re-pull open-tray faces.
    ContainerFacesChanged,
    Rail(RailEvent),
    CloseActions,
    Undo,
    RequestRemove,
    RequestDeleteProfile,
    ToggleDeviceDrawer,
    SelectDevice(DeviceId),
    DrawerDeviceSettings,
    DrawerPlugins,
    OpenProfilesScreen,
    VirtualSurface(bool),
    /// A status answer for `device`, query sequence number `u64`.
    VirtualSurfaceStatus(DeviceId, u64, SurfaceStatus),
    /// The root's shared five-second status poll (the one Settings uses)
    /// answered for `device`; its observation started at the `Instant`.
    VirtualSurfacePolled(DeviceId, Instant, SurfaceStatus),
    VirtualSurfaceStarted(DeviceId, Arc<Result<SurfaceStatus, String>>),
    VirtualSurfaceWritten(Generation, DeviceId, Arc<Result<DeviceResult, String>>),
    OpenSaveAs,
    CloseDialog,
    ConfirmDialog,
    SaveAsName(String),
    SaveAsAccepted(String),
    ActionSearch(String),
    ActionsTab(String),
    ActionTree(TreeEvent),
    AssignHighlighted,
    OpenDeviceSelect(Rectangle),
    OpenProfileSelect(Rectangle),
    OpenEditMenu(Rectangle),
    EditMenu(MenuEvent),
    SelectMenu(MenuEvent),
    TouchStripChosen(TouchChoice),
    CloseTouchPicker,
    ClearAppearance,
    CopySelection,
    Paste,
    DecodedFaces {
        signature: String,
        current: BTreeSet<Digest>,
        incremental: bool,
        decoded: HashMap<Digest, FaceImage>,
        failed: Vec<(Digest, String, String, DeviceId)>,
    },
    TouchPreviews {
        token: String,
        result: Option<(String, BTreeMap<String, FaceImage>)>,
    },
    AppearanceFit(String),
    OpenColourPicker,
    ColourPicker(ColourEvent),
    ClearAppearanceImage,
    ChooseAppearanceImage,
    AppearancePath(Result<ClientPath, String>),
    AppearanceAsset(Box<Result<asset::AssetResult, ClientError>>),
    ApplyAppearance,
    Previewed(u64, Box<Result<PreviewPageResult, ClientError>>),
    PreviewFaces(u64, BTreeMap<String, FaceImage>),
    /// The tray tiles' faces and the stream revision deckd drew them at.
    ContainerFaces(
        u64,
        Vec<String>,
        Result<(Revision, Vec<Option<FaceImage>>), String>,
    ),
    /// The live tree read after Return on a tray tile, to find the first
    /// control the action's editor draws; `turned` once the editor has
    /// turned to its other tab.
    ContainerChildEntry {
        tree: myxstream_widgets::semantics::SemanticTree,
        requested_at: u64,
        turned: bool,
    },
    ContainerTrayRowScrolled(f32),
    /// The live tree after a slot activation or actions-panel placement.
    ControlEntry {
        tree: myxstream_widgets::semantics::SemanticTree,
        requested_at: u64,
        tab: ControlEntryTab,
    },
    ContainerSwitchScrolled(i64, f32),
    /// One frame of a held drag in a tray's left or right edge zone.
    ContainerAutoScrolled(Option<i64>, f32),
    /// A press on a tray tile's captions: selects the tile and focuses it,
    /// as a click on its face does.
    ContainerTileCaption(usize),
    /// A secondary press on the caption opens the same menu as its face.
    ContainerTileCaptionContext(usize),
    /// A secondary press on an empty named slot's label.
    ContainerSlotLabelContext(String),
    /// A tile's face entered or left: long captions marquee only while the
    /// tile is selected or hovered.
    ContainerTileHovered(usize, bool),
    /// The pointer entered or left the landing tile with this insertion
    /// target: its caption marquees only while hovered.
    ContainerAddHovered(String, bool),
    CarouselRasters {
        generation: u64,
        current: bool,
        result: Option<CarouselRasterBatch>,
    },
}

#[derive(Clone, Debug)]
enum SetupFlow {
    Inactive,
    Choose(SetupChooser),
    Configure(SetupConfigure),
    Progress(SetupProgress),
    Error(SetupProgress),
    Ready {
        device: DeviceId,
        display_name: String,
        profile_name: String,
        restore_status: Option<String>,
        /// Progress's [`SetupProgress::live_since`], so a fill fade still
        /// running when Ready arrives finishes rather than snapping.
        live_since: Option<Instant>,
    },
}

/// One-shot work the root clock returns to the Control Desk. These are
/// deliberately separate from animation frames: an idle dialogue must not
/// keep the window subscribed to display-rate ticks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControlTimer {
    Preview,
    Notice,
    SaveAsNotice,
    Hold,
    /// The placed action's live commit (`liveCommitTimer`, 350 ms).
    Assign,
    /// Activation waits for live frames, bounded by two seconds.
    SetupReady,
    /// Identify-set retry after deckd reports a physically held control.
    SetupArmRetry,
    /// One desk-clock wake-up for a still-incomplete live face table.
    FaceReady,
    /// Carried images expire at their bound.
    CarryExpiry,
    /// A bounded retry after an all-page preview batch failed or timed out.
    CarouselRasterRetry,
    /// A deck selection keeps its preceding front for at most 250 ms.
    DeckSwitch,
    /// A following deck keeps its preceding palette for at most one second.
    ThemeFrame,
    /// The accepted-new-action outline remains for exactly 600 ms.
    NewTileRing,
}

#[derive(Debug)]
struct SaveAsNotice {
    device: DeviceId,
    profile: Id,
    digest: Digest,
    text: String,
    until: Instant,
}

impl SaveAsNotice {
    fn from_result(result: &AuthoringResult, now: Instant) -> Option<Self> {
        if !result.changed {
            return None;
        }
        // clone: the displayed notice owns its profile and device identity.
        let profile = result
            .created
            .profile_id
            .as_ref()
            .or_else(|| {
                result
                    .collection
                    .as_ref()?
                    .parts()
                    .selected_profile_id
                    .as_ref()
            })?
            .clone(); // clone: the notice owns the selected profile id.
        let digest = result
            .head
            .profiles
            .as_slice()
            .iter()
            .find(|entry| entry.id == profile)?
            .digest
            .clone(); // clone: the notice retains the accepted digest.
        let text = result
            .profiles
            .as_slice()
            .iter()
            .find(|entry| entry.parts().id == profile)
            .map_or_else(
                || "Saved".to_owned(),
                |entry| format!("Saved to “{}”", entry.parts().name.as_str()),
            );
        Some(Self {
            device: result.head.device_id.clone(), // clone: the notice owns its device id.
            profile,
            digest,
            text,
            until: now + crate::screens::SAVED_ACTIVITY_DURATION,
        }) // clone: the notice owns its device id.
    }

    fn is_current(&self, link: &DeckLinkState) -> bool {
        link.shown() == Some(&self.device)
            && link
                .model()
                .authoring
                .get(&self.device)
                .is_some_and(|view| ControlDesk::write_profile_id(view) == Some(&self.profile))
            && link
                .latest_authoring_head(&self.device)
                .is_some_and(|head| {
                    head.profiles
                        .as_slice()
                        .iter()
                        .any(|entry| entry.id == self.profile && entry.digest == self.digest)
                })
    }
}

#[derive(Clone, Debug)]
struct DeckSwitchFront {
    source: DeviceId,
    target: DeviceId,
    authoring: Option<AuthoringView>,
    kind: DeckHeroKind,
    carousel: Carousel,
    slots: Vec<PageSlot>,
    rasters: Arc<HashMap<String, Arc<FaceRaster>>>,
    new_page_raster: Option<Arc<FaceRaster>>,
    skin: Skin,
    device_colors: DeviceFaceColors,
    current_outline: Option<CurrentOutline>,
    focused_stop: Option<CarouselStop>,
    profile: String,
    footer_hint: String,
}

#[derive(Clone, Debug)]
struct ThemeFrameHold {
    device: DeviceId,
    expected: Digest,
    previous_skin: Arc<Skin>,
    page: String,
    skin_ready: bool,
    table_waiting: bool,
    previous_raster: Option<Arc<FaceRaster>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ThemeFrameStatus {
    device: DeviceId,
    digest: Digest,
}

/// The page background dialogue's draft.
#[derive(Clone, Debug)]
struct AppearanceDraft {
    target: AppearanceTarget,
    fit: Fit,
    /// A role or custom colour for the selected page surface.
    colour: ColorOrTheme,
    asset: Option<Asset>,
    /// The page already saves this surface (`surfaceSet`).
    surface_set: bool,
    /// "Page N" beside the title.
    context: String,
    preview_at: Option<Instant>,
}

impl Default for AppearanceDraft {
    fn default() -> Self {
        Self {
            target: AppearanceTarget::Keys,
            fit: Fit::Fill,
            colour: ColorOrTheme::Hex(Neutral::black()),
            asset: None,
            surface_set: false,
            context: String::new(),
            preview_at: None,
        }
    }
}

pub(crate) fn infobar_copy_body(others: usize, replaced: usize, name: &str) -> String {
    let pages = if others == 1 {
        "the 1 other page".to_owned()
    } else {
        format!("the {others} other pages")
    };
    let scope = format!("The Infobar on {pages} gets “{name}” with these settings.");
    match (replaced, others) {
        (0, _) => scope,
        (1, 1) => format!("{scope} It already has an Infobar control, which is replaced."),
        (all, others) if all == others => {
            format!("{scope} All {all} already have an Infobar control, which is replaced.")
        }
        (1, _) => format!("{scope} 1 of them already has an Infobar control, which is replaced."),
        (some, _) => {
            format!("{scope} {some} of them already have an Infobar control, which is replaced.")
        }
    }
}
#[derive(Debug)]
enum CreatedRasterSeed {
    Empty,
    Duplicate(String),
}

#[derive(Debug, Default)]
struct CarouselCounters {
    raster_generation: Arc<AtomicU64>,
    current_raster_generation: Arc<AtomicU64>,
    #[cfg(test)]
    compose_calls: Arc<AtomicU64>,
    #[cfg(test)]
    batch_page_specs: AtomicU64,
    #[cfg(test)]
    compose_failure: Arc<AtomicBool>,
    #[cfg(test)]
    compose_regression: Arc<AtomicBool>,
    #[cfg(test)]
    retry_debug_log_decisions: AtomicU64,
    #[cfg(test)]
    retry_warn_log_decisions: AtomicU64,
}

#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent authoring, drawer, URL-consent and modifier states"
)]
pub struct ControlDesk {
    cover: Cover,
    setup: SetupFlow,
    setup_transition: Option<SetupTransition>,
    deck_switch: Option<DeckSwitchFront>,
    deck_switch_fallback: Option<DeviceId>,
    deck_switch_footer_snapshot: Option<String>,
    theme_frame_hold: Option<ThemeFrameHold>,
    theme_frame_status: Option<ThemeFrameStatus>,
    theme_frame_skin: Option<ThemeFrameStatus>,
    theme_frame_timed_out: Option<ThemeFrameStatus>,
    /// Skin roles under the active landing/reverse chrome opacity.
    chrome_skin: Option<Skin>,
    chrome_opacity: TransitionOpacity,
    setup_disconnect_notice: Option<String>,
    /// Devices already offered by the automatic per-session set-up prompt.
    setup_offered: BTreeSet<DeviceId>,
    /// The last restore inspection request number.
    restore_requests: u64,
    /// Rows which were prepared at the preceding synchronisation. This
    /// records the row edge without mistaking an initially split row/head
    /// snapshot for a reset.
    setup_prepared_rows: BTreeSet<DeviceId>,
    /// Falling row edges retained until the matching head edge arrives.
    setup_reset_waiting: BTreeSet<DeviceId>,
    /// Reset intent owned by Settings until the matching edge is consumed or
    /// its RPC fails. External clients never populate this override.
    settings_reset_device: Option<DeviceId>,
    /// Whether at least one connected inventory has already been synchronised.
    setup_inventory_seen: bool,
    /// A prepared-deck hot-plug waits behind a dialogue or guarded editor
    /// flush, then opens the chooser on the first clear update turn.
    setup_offer_deferred: bool,
    /// A chooser opened while Control is hidden exposes a dedicated entry
    /// anchor until the user returns to the workspace.
    setup_entry_focus_pending: bool,
    /// Prepared workbench deck shown before the current set-up flow began.
    setup_origin_device: Option<DeviceId>,
    /// The identify set's request state. Each `armIdentifySet` mints a new
    /// shared token and deckd answers in request order, so only one arm is
    /// ever in flight: a later request waits as `rearm` and is sent with the
    /// waiting set current when the reply arrives. It belongs to the
    /// desk, not a chooser, because a reply can outlive the chooser that
    /// asked.
    setup_arm: SetupArm,
    /// The daemon-assigned identity colour retained after preparation drops
    /// `washSlot` from the live device row.
    setup_washes: BTreeMap<DeviceId, WashSlot>,
    setup_wash_clocks: BTreeMap<DeviceId, SetupWashClock>,
    setup_reduced: bool,
    setup_not_now_from: f32,
    setup_not_now_to: f32,
    setup_not_now_changed_at: Instant,
    #[cfg(test)]
    setup_review_hide_front: bool,
    selection: Selection,
    container_tray: Option<ContainerTray>,
    container_tiles: Vec<ContainerTileVm>,
    container_faces: BTreeMap<String, FaceImage>,
    /// The stream revision `container_faces` were drawn at: the editor's
    /// preview compares it with its edit's echo.
    container_faces_revision: Revision,
    container_face_generation: u64,
    container_face_signature: Option<String>,
    container_tray_scroll_x: f32,
    container_switch_scroll_x: BTreeMap<i64, f32>,
    /// The tile under the pointer, and since when.
    container_caption_hover: Option<Box<(usize, Instant)>>,
    /// The selected tile, and since when its caption has had attention.
    container_caption_attention: Option<Box<(usize, Instant)>>,
    /// The landing tile under the pointer, by insertion target, and since
    /// when.
    container_add_hover: Option<Box<(String, Instant)>>,
    last_slot_activation: Option<(Selection, Instant)>,
    /// Whether the retained roving anchor is visibly selected.
    selection_active: bool,
    /// Device and settled page to which the retained roving anchor belongs.
    selection_scope: Option<(DeviceId, String)>,
    action_tab: ActionTab,
    /// The next editor unmount exchanges the editor for the actions
    /// panel, not the editor's Close door out of the container.
    release_editor_for_actions: bool,
    /// The editor column's and the actions panel's slide.
    dock_motion: DockMotion,
    /// Owned reduced-motion actions-panel skin, borrowed by returned view
    /// trees.
    sidebar_skin: Option<Box<Skin>>,
    /// Owned reduced-motion editor skin, borrowed by returned view trees.
    editor_skin: Option<Box<Skin>>,
    /// Editor selection retained only while the sidebar leaves the window.
    closing_pinned: Option<Box<EditorSelection>>,
    /// Action tab retained only while its panel leaves the window.
    closing_action_tab: Option<ActionTab>,
    /// The last editor selection the sidebars showed: the closing editor's
    /// content once its pin is released.
    dock_pinned: Option<Box<EditorSelection>>,
    /// The last open tab the sidebars showed: the closing panel's content.
    dock_tab: ActionTab,
    container_motion: ContainerMotion,
    /// [`DeckPlaceInputs`] as the current message arrived.
    place_before: DeckPlaceInputs,
    /// The deck key write in flight, and where its selection goes.
    deck_key_follow: Option<DeckKeyFollow>,
    /// A cut in flight: the control the clipboard takes once deckd accepts.
    pending_cut: Option<(Control, ClipboardSource, String)>,
    /// The tray drawn while its 140 ms close runs. It is drawing only: the
    /// selection, editor, actions dock and focus were restored when it
    /// closed, and it takes no input.
    closing_container_tray: Option<ContainerTray>,
    /// The parent as it was when a close began. Removal and a device page
    /// change can erase it from the live model before the 700 ms drawing
    /// has finished.
    closing_container_control: Option<Box<Control>>,
    /// The open tray's last live parent. A model change can remove or replace
    /// the page before the close route is able to capture it.
    container_control_snapshot: Option<Box<Control>>,
    part_motion: PartMotion,
    new_tile_motion: Option<NewTileMotion>,
    dialog: Option<(Dialog, EntryId)>,
    slots: Vec<PageSlot>,
    carousel: Carousel,
    carousel_scope: Option<(DeviceId, Id)>,
    /// Deckd's page as last presented to the carousel. `currentPageId`
    /// reaches the carousel only when it changes.
    carousel_host: Option<String>,
    now: Instant,
    busy: bool,
    error: String,
    virtual_surface_status: Option<(DeviceId, SurfaceStatus)>,
    /// The one status query whose answer is accepted: its device and
    /// sequence number.
    virtual_surface_status_pending: Option<(DeviceId, u64)>,
    virtual_surface_status_seq: u64,
    /// When the desk last queried or acted on a surface: a poll answer
    /// whose observation started no later is older and is dropped.
    virtual_surface_asked_at: Option<(DeviceId, Instant)>,
    ctrl_held: bool,
    save_as_name: String,
    delete_preview: Option<RemovalPreview>,
    route_sheet: Option<RouteSheet>,
    device_drawer_open: bool,
    action_search: String,
    clipboard: Option<ClipboardControl>,
    /// The complete stored stage child last copied with Ctrl+C. This is
    /// separate from the page clipboard, whose bindings stay unchanged.
    container_clipboard: Option<NestedControlSpec>,
    /// The shown deck for which the action-picker search and highlight apply.
    action_picker_device: Option<DeviceId>,
    control_drag: Option<ControlDrag>,
    action_drag: Option<ActionDrag>,
    action_tree: ActionTreeProjection,
    container_drag: Option<usize>,
    drag_refused: bool,
    pending_cross_move: Option<Box<CrossMove>>,
    tray_move_out_history: Option<Box<TrayMoveOutHistory>>,
    pending_tray_history: Option<Box<(bool, TrayMoveOutHistory)>>,
    container_removal_history: Option<Box<ContainerRemovalHistory>>,
    pending_removal_history: Option<Box<(bool, ContainerRemovalHistory)>>,
    /// A local container removal whose closing editor is retained through the close motion.
    retain_container_removal_editor: bool,
    /// A dispatched removal whose reply may start a retained editor close.
    pending_container_removal_close: bool,
    /// The accepted reply is being settled and may promote the close.
    promote_container_removal_close: bool,
    /// A container removal in flight: the container it removes.
    pending_container_removal: Option<Selection>,
    /// Direction of the accepted history request currently in flight.
    pending_drop_refusal: Option<(Selection, Generation)>,
    /// Exact status-bar confirmation published only after deckd accepts the
    /// corresponding whole-container write.
    pending_container_confirmation: Option<String>,
    /// Whether an accepted tray write should move focus to its selected
    /// tile before actions-panel placement enters that tile's editor.
    pending_container_focus_tile: bool,
    /// An actions-panel insertion enters the selected child's first editor
    /// control once deckd has accepted and echoed the write.
    pending_container_enter_editor: bool,
    /// The stage panel row a pointer tap just focused.
    stage_pointer_tap: Option<usize>,
    /// The stage panel row last tapped, and when, for its double-click.
    last_stage_tap: Option<(usize, Instant)>,
    /// The stage panel's unavailable rows, by row key, with their reasons.
    stage_unavailable: BTreeMap<String, String>,
    action_branches: BTreeMap<String, bool>,
    action_focus: Option<usize>,
    icons: BundledIcons,
    /// A plain actions-panel placement enters the new control's editor once
    /// deckd accepts and echoes the write.
    pending_placement_enter_editor: bool,
    /// A placed control whose editor was not mounted on the first semantic
    /// pass retries on the next animation frame.
    pending_control_entry: Option<(u64, ControlEntryTab)>,
    /// A newly created container enters its stage after deckd echoes it.
    open_stage_after_save: Option<Selection>,
    open_stage_child_after_save: Option<usize>,
    /// Whether the desk hosted the editor at the last footer refresh, so a
    /// release of its pin is seen once (`park_orphaned_editor_focus`).
    editor_was_pinned: bool,
    select_menu: Option<SelectMenu>,
    edit_menu: Option<EditMenu>,
    /// The open "Copy to all other pages?" body, taken when it opened.
    infobar_copy_body: String,
    /// The deck, profile, page and catalogue revision the open copy
    /// confirmation describes; Copy writes at that revision, so a change in
    /// between is refused.
    infobar_copy_scope: Option<Scope>,
    /// The touch-strip copy's confirmation body and scope.
    touch_strip_copy_body: String,
    touch_strip_copy_scope: Option<Scope>,
    /// The menu a row click just closed, for the trigger that follows.
    closed_menu: Option<SelectKind>,
    editor_status: EditorStatus,
    /// Whether the stale-draft warning is up (`refresh_stale_draft_notice`).
    stale_draft_notice: bool,
    editor_flush: Box<dyn EditorFlushHook>,
    editor_flush_requested: bool,
    pending_navigation: Option<PendingNavigation>,
    navigation_after_editor_write: Option<Box<(DeviceId, PendingNavigation)>>,
    editor_writing: bool,
    /// A navigation that committed a placed action first; it runs when the
    /// commit's reply lands (`flushPresentationEdits`).
    navigation_after_commit: Option<PendingNavigation>,
    /// Page-navigation start retained beyond the 280 ms flight so the
    /// settled face affordances can fade from 440 to 600 ms.
    page_affordances_started: Option<Instant>,
    created_raster_seed: Option<CreatedRasterSeed>,
    faces: FaceCache,
    cold_page_handoff_pending: bool,
    /// Authored identities used to guard live faces independently of raster composition.
    authored_face_ids: BTreeMap<String, BTreeMap<String, Id>>,
    /// The layout the desk last compared: its pages by id,
    /// and the deck, profile and authoring revision it was read at.
    authored_pages: BTreeMap<String, Page>,
    authored_key: Option<(DeviceId, Id, Revision)>,
    /// The palette inputs last compared for this deck/profile scope.
    carousel_palette_identity: Option<CarouselPaletteIdentity>,
    preview_faces: Option<BTreeMap<String, FaceImage>>,
    carousel_raster_signature: Option<CarouselRasterSignature>,
    /// Render inputs used by each installed page raster.
    carousel_raster_inputs: BTreeMap<String, CarouselRasterInputs>,
    /// The page, render inputs and live table owned by the newest
    /// current-page composition.
    carousel_current_raster_pending: Option<CarouselCurrentRasterPending>,
    carousel_raster_pending: Option<CarouselRasterSignature>,
    /// Missing pages and reported outcomes for the bounded all-page retry.
    carousel_raster_retry: Option<CarouselRasterRetry>,
    carousel_counters: CarouselCounters,
    carousel_rasters: Arc<HashMap<String, Arc<FaceRaster>>>,
    /// Live pages whose cheap slot update is newer than their composed
    /// carousel plane. Readers refresh these pages on demand, never by timer.
    dirty_carousel_rasters: BTreeSet<String>,
    /// A move held until its departing page plane has consumed the newest
    /// live slot images.
    dirty_carousel_event: Option<CarouselEvent>,
    #[cfg(test)]
    carousel_seeded_raster: Option<(String, Arc<FaceRaster>)>,
    new_page_raster: Option<Arc<FaceRaster>>,
    appearance: AppearanceDraft,
    appearance_opener: Option<FocusId>,
    appearance_preview_generation: u64,
    /// Packaged strip previews by picker value, and the deck theme digest
    /// they were retinted for (never rebuilt per frame).
    touch_previews: BTreeMap<String, FaceImage>,
    touch_previews_digest: Option<String>,
    touch_previews_token: Option<String>,
    touch_picker: Option<TouchPicker>,
    touch_copy_opener: Option<FocusId>,
    colour: Option<(ColourPickerState, EntryId)>,
    pending_assign: Option<PendingAssign>,
    /// The control the editor is pinned on (08 → 09 hand-off).
    pinned: Option<EditorSelection>,
    /// The slot the open remove confirmation names: the focused control,
    /// which with a docked editor need not be the selection.
    remove_target: Option<Selection>,
    /// Keep a newly placed pin through the mutation reply's synchronisation.
    preserve_pin_on_sync: bool,
    settings_request: Option<SettingsRequest>,
    /// A page or profile change sent and not yet live (`pendingLivePage`,
    /// `pendingLiveProfile`): its progress notice clears when it lands.
    pending_live_page: Option<String>,
    pending_live_profile: Option<Id>,
    operation_notice: String,
    save_as_notice: Option<Box<SaveAsNotice>>,
    notice_until: Option<Instant>,
    busy_press_baseline: Option<BusyPressBaseline>,
    footer_hint: String,
    footer_status: String,
    /// The window is below the 960 px drawer breakpoint.
    narrow: bool,
    /// A placement's live edit is in flight (`submittedForm`).
    submitted: bool,
    /// An in-flight `DraftUndo` whose unchanged reply needs explicit feedback.
    undo_pending: bool,
    /// Why Delete is disabled; exposed to assistive technology.
    delete_reason: Option<&'static str>,
    /// `canLiveEdit`: the live, writable profile.
    can_live_edit: bool,
    /// The page's Touch Strip value: `none`, `custom` or a source id.
    touch_value: String,
    follow_label: &'static str,
    touch_anchor: Rectangle,
    /// The anchor and target outlive the edit menu. The menu closes before
    /// dispatching its chosen command, which can open a popup at the anchor.
    edit_menu_invocation: (Rectangle, EditMenuTarget),
    /// Where the touch display last lay, as its strip reports it.
    touch_display_anchor: Option<Rectangle>,
}

/// A request for the Settings sheet. The Profiles button
/// opens Settings on Deck Profiles with this deck and profile;
/// the shell opens the sheet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SettingsRequest {
    DeckProfiles {
        device: DeviceId,
        profile: Option<Id>,
    },
    AddVirtual,
}

async fn preview_container_faces(
    handle: crate::links::deck::Handle,
    params: PreviewContainedParams,
) -> Result<(Revision, Vec<Option<FaceImage>>), String> {
    let result = handle
        .call::<authoring::PreviewContained>(params)
        .await
        .map_err(|error| deck_error_text(&error))?;
    let revision = result.revision;
    let faces = tokio::task::spawn_blocking(move || {
        result
            .faces
            .into_vec()
            .into_iter()
            .map(|image| {
                image
                    .map(|image| FaceImage::decode(image.png(), image.to_wire()))
                    .transpose()
                    .map_err(|error| error.to_string())
            })
            .collect::<Result<Vec<_>, String>>()
    })
    .await
    .map_err(|error| error.to_string())??;
    Ok((revision, faces))
}

/// Whether a container admits the panel `choice` (`child_admission`, the
/// stage's one rule) and still has room: `None` when it does not admit it.
/// Both the page wash and the drop guard use this projection so they cannot
/// advertise different targets.
fn container_action_room(
    catalog: &ActionCatalogFields,
    choice: &ActionChoice,
    declaration: &Children,
    children: &[&Control],
) -> Option<bool> {
    let (plugin, uuid) = choice_identity(catalog, choice)?;
    child_admission(catalog, plugin, uuid, declaration)?;
    let room = if let Some(slots) = &declaration.slots {
        slots.options.iter().any(|option| {
            option.value.as_str().is_some_and(|value| {
                !children
                    .iter()
                    .any(|child| child_slot(child) == Some(value))
            })
        })
    } else if let Some(first) = declaration
        .lists
        .as_ref()
        .and_then(|selector| selector.options.first())
        .and_then(|option| option.value.as_i64())
    {
        children
            .iter()
            .filter(|child| child_list(child).unwrap_or(0) == first)
            .count()
            < ControlDesk::stage_capacity(declaration)
    } else {
        true
    };
    Some(room && children.len() < declaration.max)
}

const fn absent_infobar_action_name(
    catalogue_loaded: bool,
    package_inventory_known: bool,
    plugin_installed: bool,
) -> &'static str {
    if catalogue_loaded && package_inventory_known && !plugin_installed {
        "Missing action"
    } else {
        "Unknown action"
    }
}

fn identify_ripple_key(index: u64, key_count: u64) -> usize {
    let last = key_count.saturating_sub(1);
    usize::try_from(index.min(last)).unwrap_or(usize::MAX)
}

struct Projection<'a> {
    profile_name: &'a str,
    page: &'a myxstream_ipc::dto::deck::layout::Page,
    drawn: DrawnSlots,
    page_number: usize,
    page_count: usize,
    dials: usize,
    kind: DeckHeroKind,
    model: Option<DeckModel>,
    virtual_device: bool,
}

/// Each dialogue's semantic root and route (object names).
const fn dialog_metadata(dialog: Dialog) -> (&'static str, &'static str) {
    match dialog {
        Dialog::SaveAs => ("saveAsDialog", "save-as"),
        Dialog::DeleteProfile => ("deleteProfileDialog", "delete-profile"),
        Dialog::PageBackground => ("authoringPageAppearanceDialog", "page.appearance"),
        Dialog::RemoveControl => ("removeControlDialog", "remove-control"),
        Dialog::RemovePage => ("removePageDialog", "remove-page"),
        Dialog::CopyInfobar => ("copyInfobarDialog", "copy-infobar"),
        Dialog::CopyTouchStrip => ("copyTouchStripDialog", "copy-touch-strip"),
    }
}

#[cfg(test)]
pub(crate) use carousel::deck_wash_colour;
use carousel::{
    ACTION_SCROLL_ID, ACTION_SEARCH_FOCUS, ACTIONS_PANEL_MIN_WIDTH, ACTIONS_PANEL_WIDTH,
    APPEARANCE_CLEAR_FOCUS, APPEARANCE_CLEAR_IMAGE_FOCUS, APPEARANCE_COLOUR_FOCUS,
    APPEARANCE_FIT_FOCUS, APPEARANCE_IMAGE_FOCUS, ASSIGN_MILLIS, BUSY_NOTICE, CANVAS_FOCUS,
    CAROUSEL_RASTER_BATCH_DEADLINE, CAROUSEL_RASTER_MAX_ATTEMPTS, CAROUSEL_RASTER_RETRY_DELAY,
    COMPACT_DRAWER_WIDTH, CONTAINER_ADD_FOCUS, CONTAINER_COMPACT_SLOT_TILE_HEIGHT,
    CONTAINER_COMPACT_TILE_HEIGHT, CONTAINER_DRAG_SCROLL_CELLS_PER_SECOND,
    CONTAINER_SLOT_TILE_HEIGHT, CONTAINER_SWITCH_TAB_WIDTH, CONTAINER_TILE_GAP,
    CONTAINER_TILE_HEIGHT, CONTAINER_TILE_PARTING, CONTAINER_TRAY_EDGE_PADDING,
    CONTAINER_TRAY_HEADER_HEIGHT, CONTAINER_TRAY_OUTER_GAPS, CONTAINER_TRAY_PADDING,
    CONTROL_EDITOR, CONTROL_HEIGHT, CarouselCurrentRasterPending, CarouselPaletteIdentity,
    CarouselRasterInputs, CarouselRasterRetry, DELETE_FOCUS, DESK_FOCUS, DIALOG_ACCEPT_FOCUS,
    DIALOG_CANCEL_FOCUS, DOUBLE_ACTIVATION_MILLIS, DRAWER_BACK, DRAWER_DEVICE_PREFIX,
    DRAWER_PLUGINS, DRAWER_PREPARE, DRAWER_SETTINGS, DRAWER_TOGGLE, DrawnSlots, EDIT_MENU_FOCUS,
    INFOBAR_EDITOR, INFOBAR_FOCUS, LANDING_TILE_ACCESSIBLE_NAME, MENU_REFUSED_NOTICE,
    MISSING_STEP_COPY_NOTICE, MISSING_TILE_CAPTION, MOVE_NOT_VALID, NOTICE_MILLIS,
    PAGE_DELETE_FOCUS, PAGE_MOVE_EARLIER_FOCUS, PAGE_MOVE_LATER_FOCUS, PANEL_TABS_FOCUS,
    PLUGIN_UNAVAILABLE_NOTICE, PREVIEW_MILLIS, PreviewSlots, RAIL_DIALS_FOCUS, RAIL_KEYS_FOCUS,
    ROOT, SAVE_AS_FOCUS, SAVE_AS_NAME_FOCUS, SELECT_WIDTH, SETUP_ANOTHER, SETUP_AUDIO, SETUP_BACK,
    SETUP_BLANK, SETUP_CAPTION_HEIGHT, SETUP_COLUMN_CHANGE, SETUP_COLUMN_MAX, SETUP_DECK_PREFIX,
    SETUP_DWELL, SETUP_ENTER, SETUP_ENTER_REDUCED, SETUP_ENTRY_FOCUS, SETUP_EXIT, SETUP_FOCUS,
    SETUP_HERO_WIDTH, SETUP_IMPORT, SETUP_LIVE_STEP, SETUP_MIX_LIST_HEIGHT, SETUP_NEXT,
    SETUP_NOT_NOW, SETUP_OPEN, SETUP_PREVIOUS, SETUP_PRIMARY, SETUP_PRIMARY_WIDTH, SETUP_RESTORE,
    SETUP_RESUME, SETUP_RETRY, SETUP_ROTATION, SETUP_SELECTOR_VALUE, SETUP_STAGE_INSET,
    SETUP_STAGE_MAX, SETUP_STAGE_MIN, SLOT_REFUSED_NOTICE, STALE_DRAFT_SOURCE, STRIP_ZONE_PREFIX,
    SlotKey, TERMINAL_LAST_BODY, TOUCH_CHOICES, TOUCH_PICKER_ROW_HEIGHT, TOUCH_PICKER_ROW_PADDING,
    TOUCH_PICKER_WIDTH, TOUCH_PREVIEW_WIDTH, TOUCH_ROWS, TOUCH_STRIP_FOCUS, TRAY_BUSY_NOTICE,
    TrayEdgeScroll, VIRTUAL_SURFACE_FOCUS, WIDE_ACTIONS_RAIL_WIDTH, action_row_focus,
    action_row_index, apply_page_preview, canvas_stop_focus, carousel_face_spec,
    carousel_palette_identity, carousel_stop_id, changed_slots, child_tab_first_stop,
    container_row_focus, control_editor_first_stop, control_title, decode_faces, desk_button,
    drawer_device_id, fit_value, focus_in_actions_panel, focused_carousel_stop, frames_signature,
    infobar_zone_id, is_landing, is_waiting, key_stop_index, landing_list, light_touch_points,
    named_node, one_page_touch_colour, page_display_name, page_position, palette_live_page,
    parse_fit, select_trigger, shown_device_face_colors, shown_palette_choice, strip_stop_index,
    strip_zone_id, strip_zone_index, supersede_palette_pages, table_context, touch_choice_of,
    touch_label, touch_option_id, unselected_child_tab,
};
pub(crate) use carousel::{ADD_VIRTUAL_FOCUS, device_face_colors};
pub use carousel::{
    CarouselRasterBatch, CarouselRasterFailure, CarouselRasterSignature, FOCUS_ANCHORS,
};
pub(crate) use carousel::{DEVICE_SELECT_FOCUS, PROFILE_SELECT_FOCUS, PROFILES_FOCUS};
use containers::{
    ActionChoice, ActionDrag, ActionRowVm, ActionTreeProjection, ActionTreeVm, ChildAdmission,
    ClipboardControl, ClipboardSource, ContainerCommand, ContainerContext, ContainerKind,
    ContainerRemovalHistory, ContainerTileVm, ContainerTray, ContainerTrayLayout, ControlDrag,
    CrossMove, DeckKeyFollow, DropAddress, EditMenu, EditMenuEnablement, EditMenuTarget,
    EditorStatus, FocusRegion, INFOBAR_COPY_NOTICE, InfobarCopy, NoticeClass, PendingAssign,
    PendingNavigation, Scope, SelectKind, SelectMenu, TOUCH_STRIP_COPY_NOTICE, TouchPicker,
    TouchStripCopy, TrayInsertTarget, TrayMoveOutHistory, TrayRowGeometry, TraySelection,
    UnwiredEditorFlush, action_count_words, action_tree_projection, builtin_control_spec,
    category_role, child_action_summary, child_admission, child_container_input, child_list,
    child_slot, child_summary_with_set_state, child_timing, child_unconfigured_summary,
    choice_identity, choice_name, compatible_slot, container_accepts, container_children,
    container_context_of, container_full_body, container_insertion, container_slot_value,
    container_terminal_last_violation, deck_has_infobar, device_options, device_selector_name,
    drop_revision_matches, nested_action_name, nested_control_spec, notice_class, page_control,
    parse_container_slot, parse_drop_target, plugin_display_name, profile_options,
    profile_options_for, profile_options_from_view, selection_kind, set_child_destination,
    shown_deck_has_dials, shown_deck_has_infobar, shown_deck_has_touch_strip, slot_index,
    slot_label, stage_child_metadata, top_level_control_spec, touch_source_id,
};
pub(crate) use containers::{ContainerDragIcon, CopiedBackground, touch_strip_copy_body};
pub use containers::{EditorFlushHook, EditorFlushResult, TouchChoice};
use setup::{
    BusyPressBaseline, ContainerMotion, DeckPlaceInputs, DockMotion, DockTiming, NewTileMotion,
    PartMotion, SetupArm, SetupChooser, SetupConfigure, SetupLandingFaceOverlay, SetupLandingFaces,
    SetupLandingFacesSnapshot, SetupProgress, SetupRotationSource, SetupTarget, SetupTargetGroup,
    SetupTransition, SetupTransitionRoute, SetupWashClock, SidebarPresence, TrayStage,
    WorkbenchFront, WorkbenchLandingState, ease_out_cubic, mix_rect, setup_back_frame,
    setup_enter_frame, setup_exit_frame, setup_return_face_opacities, setup_return_frame,
    tray_stage, unit_between,
};
pub use setup::{SetupChoice, SetupOperation};
pub(crate) use setup::{TRAY_MOTION, TRAY_REDUCED_MOTION};

#[cfg(test)]
mod tests;
