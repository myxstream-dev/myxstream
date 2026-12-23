//! Control editor and responsive inspector host.
//!
//! The editor owns an editable request-form copy of the selected control.
//! Every write is validated against the catalogue schema before it reaches
//! `deck.authoring.liveEdit`; no action UUID appears in this module.
//! `update` owns state transitions and live edits.
//! `screen` owns screen integration and overlays.
//! `view` owns forms and previews.
//! `view_helpers` owns presentation helpers.
//! `library` owns icon-library support.
//! `containers` owns child and route editing.
//! `catalogue` owns action and state lookups.
//! `hotkey_text` owns hotkey rendering.
//! `plugin_child` owns plugin child fields.
//! `route_sheet` owns the route editor model.
//! `schema_form` owns schema-driven forms.
//! `tests` owns focused inline-module tests.

mod catalogue;
mod containers;
mod hotkey_text;
mod library;
mod plugin_child;
pub mod route_sheet;
pub mod schema_form;
mod screen;
mod update;
mod view;
mod view_helpers;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::font::Weight;
use iced::keyboard::Key;
use iced::keyboard::key::Named;
use iced::widget::{Column, Row, Space, container};
use iced::{Alignment, Element, Length, Rectangle, Task};
use myxstream_actions::Settings;
use myxstream_actions::manifest::{ContainerAcceptance, FaceRead};
use myxstream_actions::schema::{FieldTab, FieldType, FieldZone, Schema, Surface, TargetKind};
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::deck::asset::{
    IconList, IconListParams, IconListParts, Import as AssetImport, PackIdParams, PackImport,
    PackRemove,
};
use myxstream_ipc::dto::deck::authoring::{
    AuthoringResult, CommandPathStatus, ControlClear, ControlSet, EditOp, LiveEdit, LiveEditOp,
    LiveEditParams, PreviewKey, PreviewKeyParams, PreviewOptions, PreviewOptionsParams,
    ProbeCommandPaths, ProbeCommandPathsParams, ProbeCommandPathsResult, SettingKey,
    ValidateLiveEdit,
};
use myxstream_ipc::dto::deck::backup::PathParams;
use myxstream_ipc::dto::deck::common::SlotKind;
use myxstream_ipc::dto::deck::common::{
    ContainerDataInput, ContainerSlot, DelayMs, DelaysInput, SetState, SwitchList,
};
use myxstream_ipc::dto::deck::general::{ListDesktopApplications, ListHotkeyPresets};
use myxstream_ipc::dto::deck::layout::{
    ActionRefInput, Alignment as TitleAlignment, Control, ControlInput, ControlSpec, FontFamily,
    FontSize, GestureChoiceSpec, GestureSpec as StoredGesture, GesturesSpec, ImageOffset,
    ImageScale, NestedControlSpec, StateInput, StateText,
};
use myxstream_ipc::dto::deck::sound::{
    FileParams as SoundFileParams, Preview as PreviewSound, PreviewParams as SoundPreviewParams,
    SoundFile, SoundId, SoundParams, StopPreview as StopSoundPreview,
};
use myxstream_ipc::dto::deck::values::View;
use myxstream_ipc::dto::inspector_channel::PageNumber;
use myxstream_ipc::dto::plugin::catalog::{ActionCatalog, BuiltinAction};
use myxstream_ipc::dto::plugin::installed::Plugin;
use myxstream_ipc::types::{
    ActionUuid, BoundedVec, ColorOrTheme, Controller, Count, Id, Int, JsonObject, PackageId, Patch,
    Revision, StateIndex,
};
use myxstream_widgets::deck::{
    FaceImage, GestureEvent, GestureRow, StateRailEvent, StateRow, XGestureList, XKeyStateRail,
};
use myxstream_widgets::fields::{
    AudioTarget, FieldMsg, FieldOutput, FieldSources, FieldState, HotkeyPreset, MenuPart, NamedRow,
    OptionPreviews, PickKind, display_number, select_choices, target_choices,
};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::icons::BundledIcons;
use myxstream_widgets::om::{
    ButtonVariant, MenuEvent, MenuRow, MenuState, NumberRules, OmBadge, OmButton, OmCheckbox,
    OmChip, OmDialog, OmEmptyState, OmMenu, OmNumberField, OmPanel, OmPanelCard, OmScrim,
    OmScrollView, OmSelect, OmTabs, OmTextInput, SelectOption, TabItem, TabsVariant,
    tab_strip_chrome_width,
};
use myxstream_widgets::pickers::colour::ColourOutcome;
use myxstream_widgets::pickers::icon_library::{Preview, decode_preview};
use myxstream_widgets::pickers::{
    ColourEvent, ColourField, ColourPickerState, IconLibraryEvent, IconLibraryState, IconPack,
    IconRow, LibraryEffect, LibrarySize, PackSource, SoundChoice, SoundEffect, SoundEvent,
    SoundLibraryState, SoundOption, XColourPicker, XKeyIconLibrary, XSoundLibrary,
};
use myxstream_widgets::semantics::{Role, SemanticWidget, Semantics};
use myxstream_widgets::style::ChipKind;
use myxstream_widgets::text::{Elide, OmSectionLabel, OmText, TextRole, Wrap, shaped_text_width};

use crate::app::{DeckLinkState, RootCtx, ViewCtx};
use crate::inspector;
use crate::links::deck_error_text;
use crate::links::writes::{LiveEdit as QueuedLiveEdit, LiveEditQueue};
use crate::models::overlay::{DismissReason, EntryId, OverlayEntry, OverlayKind};
use crate::platform::files::FileDialogKind;
use crate::screens::catalogue::{catalogue_states, category_glyph_role};
use crate::screens::{
    EditorEvent, EditorSelection, KeyRoute, OverlayContent, Placement, Screen, ScreenDue, ScreenKey,
};
use route_sheet::{Message as RouteMessage, State as RouteState};

type ApplicationSources =
    Result<(Vec<NamedRow>, Vec<NamedRow>, Vec<NamedRow>, Vec<NamedRow>), String>;
/// The width the standalone and side-hosted editors lay their header and
/// schema fields out against.
pub const KEY_SHEET_WIDTH: f32 = 560.0;
/// The dial editor's decoded 2:1 live-face preview.
/// The confirmation dialogue width.
const CONFIRM_WIDTH: f32 = 420.0;
/// Route-sheet bounds.
const TEXT_COMMIT_DELAY: Duration = Duration::from_millis(350);
const KEY_PREVIEW_DELAY: Duration = Duration::from_millis(75);
/// Inspector width selected by the dock layout; editor content is built
/// against this parameter.
pub const PANEL_WIDTH: f32 = 400.0;
/// The side editor begins at the measured working minimum.
pub const SIDE_EDITOR_MIN_WIDTH: f32 = crate::app::MIN_SIZE.width;

const SIDE_EDITOR_MIN_PANEL_WIDTH: f32 = 380.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppearanceSection {
    Text,
    Icon,
    Face,
}

/// The stable side-editor width: 380 px through 1400 and 400 px from 1600 up.
#[must_use]
pub fn side_editor_width(window_width: f32) -> f32 {
    if window_width < 1_400.0 {
        SIDE_EDITOR_MIN_PANEL_WIDTH
    } else {
        SIDE_EDITOR_MIN_PANEL_WIDTH
            + (PANEL_WIDTH - SIDE_EDITOR_MIN_PANEL_WIDTH)
                * ((window_width - 1_400.0) / 200.0).clamp(0.0, 1.0)
    }
}
/// Width of the compact key gesture selector inside the settings column.
const GESTURE_LIST_WIDTH: f32 = 280.0;
/// The icon menu's `requestedWidth`.
const ICON_MENU_WIDTH: f32 = 180.0;
const COLOUR_ID: &str = "controlEditorColour";
const ROUTE_ID: &str = "controlEditorRoute";
const ICONS_ID: &str = "controlEditorIcons";
const SOUND_ID: &str = "controlEditorSound";
const FIELD_MENU_ID: &str = "controlEditorFieldMenu";
const MENU_ID: &str = "controlEditorMenu";
const ICON_CONFIRM_ID: &str = "controlEditorIconRemove";
const CONFIRM_ID: &str = "controlEditorConfirm";
const ROOT_NAME: &str = "controlInspector";

fn focus(name: &str) -> FocusId {
    FocusId(format!("editor.{name}"))
}

/// Whether `focused` is one of the editor's own controls: its host-owned
/// appearance and composition controls (`editor.`) or a schema field
/// (`field.`, [`myxstream_widgets::fields::field_focus`]).
#[must_use]
pub(crate) fn owns_focus(focused: &FocusId) -> bool {
    focused.0.starts_with("editor.")
        || focused.0.starts_with("field.")
        || focused.0.starts_with("route.")
}

/// The footer hint while an editor control has focus: the control's own
/// `label`, then the
/// tabs' and the states list's keys, "Esc leaves the field" for the live
/// title field. A schema control outside a tray displays its label alone
/// because a field can consume Escape before the desk's close route.
/// `label` is the control's accessible name from the live semantic tree (the tabs' is
/// their tab names), so a schema field shows
/// its schema label and no second list of labels exists to
/// drift. A control whose name is not known yet
/// shows the keys alone. `None` outside the editor.
#[must_use]
///
/// `in_tray_action` is set while the editor shows an action selected in a
/// container's tray: there the first Escape from any of its controls returns
/// focus to the action's tile, so it leaves the
/// field rather than closing the editor.
pub(crate) fn footer_hint(
    focused: &FocusId,
    label: Option<&str>,
    in_tray_action: bool,
    pending_draft: bool,
) -> Option<String> {
    if !owns_focus(focused) {
        return None;
    }
    let keys = if *focused == focus("tabs") || *focused == focus("child-tabs") {
        "1 · 2 switch tabs"
    } else if *focused == focus("states") {
        "↑ ↓ choose a state"
    } else if pending_draft {
        "Esc cancels the draft"
    } else if *focused == focus("title") || in_tray_action {
        "Esc leaves the field"
    } else {
        "Esc closes the editor"
    };
    Some(
        label
            .filter(|label| !label.is_empty())
            .map_or_else(|| keys.to_owned(), |label| format!("{label} · {keys}")),
    )
}

fn state_rail_projection(vm: StateRailVm) -> StateRailProjection {
    StateRailProjection::new(vm, |vm| {
        StateRailRows(
            vm.rows
                .iter()
                .map(|row| StateRow {
                    name: &row.name,
                    when: &row.when,
                    selected: row.selected,
                    active: row.active,
                    thumbnail: row.thumbnail.as_deref(),
                })
                .collect(),
        )
    })
}

fn gesture_projection(vm: GestureVm) -> GestureProjection {
    GestureProjection::new(vm, |vm| {
        GestureRows(
            vm.rows
                .iter()
                .map(|row| GestureRow {
                    slot: &row.slot,
                    label: &row.label,
                    action_name: &row.action_name,
                    meta: &row.meta,
                    empty: row.empty,
                    selectable: row.selectable,
                })
                .collect(),
        )
    })
}

/// The two editor modes. Selecting a different control opens Appearance;
/// a reload of the same control keeps the tab.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Tab {
    #[default]
    Appearance,
    Action,
}

impl Tab {
    const fn value(self) -> &'static str {
        match self {
            Self::Appearance => "appearance",
            Self::Action => "action",
        }
    }

    fn parse(value: &str) -> Self {
        if value == "action" {
            Self::Action
        } else {
            Self::Appearance
        }
    }
}

/// Visible save state. Ordering is encoded by [`State::footer_text`]: an
/// invalid form always outranks a stale revision.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum SaveState {
    #[default]
    Clean,
    Editing,
    Saving,
    AwaitingEcho,
    Invalid(String),
    Conflict,
    Offline,
    Error(String),
}

/// Messages owned by the editor screen.
#[derive(Clone, Debug)]
pub enum Message {
    Select(EditorSelection),
    /// Root authoring/catalog/link state changed.
    ModelChanged,
    /// The Audio Desk's model changed: audio-backed sources, and the add
    /// choices that depend on them, are worked out again.
    AudioChanged,
    /// Deck-theme tokens/art changed: refresh hardware and icon previews.
    ThemeChanged,
    /// Window crossed (or may have crossed) the inline threshold.
    Rehost,
    /// Test support: the editor is hosted in the Control Desk's dock, as
    /// `mount_from_host` hosts it, for a bench that has no desk to pin it.
    #[cfg(test)]
    DockHosted,
    Close,
    /// Return from a tray action to its container without closing the tray.
    BackToContainer,
    Reload,
    Retry,
    Tab(String),
    StateChosen(usize),
    GestureChosen(usize),
    StateRail(StateRailEvent),
    GestureList(GestureEvent),
    GestureField(FieldMsg),
    ChooseGestureChoice {
        slot: usize,
        choice: String,
    },
    RemoveGesture(usize),
    RequestRemove,
    RequestReplace,
    RequestDuplicate,
    ShowInAudioDesk,
    /// The embedded live-configuration area's root request.
    LiveConfiguration(inspector::Request),
    ConfirmCancel,
    ConfirmAccept,
    /// Open the selected plugin settings page.
    ConfigurePlugin,
    TitleEdited(String),
    TitleCommitted,
    /// Reset one Appearance heading's authored values in one undo step.
    ResetAppearance(AppearanceSection),
    ToggleTitle(bool),
    ToggleImage(bool),
    ToggleReadout(bool),
    Alignment(String),
    Font(String),
    FontSize(f64),
    ToggleBold(bool),
    ToggleItalic(bool),
    ImageScale(f64),
    ImageOffsetX(f64),
    ImageOffsetY(f64),
    ToggleInheritBackground(bool),
    Field(FieldMsg),
    OpenColour(ColourField),
    Colour(ColourEvent),
    /// An appearance select or the Icon button opened its menu; the anchor
    /// is the opener's bounds (pointer or keyboard), `None` for an AT Click.
    OpenMenu(MenuKind, Option<Rectangle>),
    Menu(MenuKind, MenuEvent),
    OpenIcons,
    ChooseImage,
    PasteImage,
    Icons(IconLibraryEvent),
    Sound(SoundEvent),
    SoundPreviewed(Result<(), String>),
    IconRows(String, Result<Vec<IconRow>, String>),
    /// Every library row's reference and name (no previews), for the read
    /// numbered first.
    LibraryNames(u64, Result<Vec<(String, String, bool)>, String>),
    IconPreview {
        pack: String,
        generation: u64,
        index: usize,
        preview: Option<Preview>,
    },
    IconPackImported(Result<String, String>),
    IconPackRemoved(Result<String, String>),
    Route(RouteMessage),
    CommitDue(u64),
    PreviewDue(u64),
    Previewed(u64, Result<(Option<FaceImage>, Option<u16>), String>),
    CommandPathsProbed {
        generation: u64,
        executable: String,
        start_in: String,
        result: Result<ProbeCommandPathsResult, String>,
    },
    /// One rail row's thumbnail answered: the edit generation it was asked
    /// at, the state and the decoded face.
    Thumbnail(u64, usize, Result<Option<FaceImage>, String>),
    /// `deck.authoring.previewOptions` answered: the
    /// request's identity and each declared option's decoded face, in
    /// declared option order (`None` where the provider gives none).
    OptionPreviews(
        PreviewIdentity,
        Result<(Revision, Vec<Option<FaceImage>>), String>,
    ),
    Written {
        connection: Option<myxstream_ipc::client::Generation>,
        key: String,
        generation: u64,
        result: Result<Box<AuthoringResult>, WriteFailure>,
    },
    Removed(Result<Box<AuthoringResult>, WriteFailure>),
    ImageImported {
        identity: u64,
        result: Result<String, String>,
    },
    ApplicationsLoaded(ApplicationSources),
    PresetsLoaded(Result<Vec<HotkeyPreset>, String>),
    Focus(FocusId),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum NativeTitleLimit {
    #[default]
    Pending,
    Known(Option<u16>),
}

impl NativeTitleLimit {
    const fn value_or_legacy(self) -> Option<u16> {
        match self {
            Self::Pending => Some(18),
            Self::Known(limit) => limit,
        }
    }
}

/// App-owned editor state. It intentionally retains no skin/tokens/roles.
#[derive(Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent editor protocol flags are not a single state machine"
)]
pub struct State {
    selection: Option<EditorSelection>,
    dock_hosted: bool,
    source_control: Option<Control>,
    /// The mounted slot's control as the editor last read it from the model
    /// (mount, reload or a model change, whatever it then did): [`State::behind`]
    /// compares against it, so one change is delivered once.
    model_seen: Option<Control>,
    draft: Option<ControlSpec>,
    tab: Tab,
    /// The tab last chosen for each container during this app session.
    container_tabs: BTreeMap<Id, Tab>,
    selected_index: usize,
    selected_gesture: usize,
    rail_projection: Option<StateRailProjection>,
    /// What the action's native face reads of a state's L1 appearance on
    /// the control's controller (`x-myxstream.faces`); `None`
    /// shows the full L1 set.
    face_reads: Option<Vec<FaceRead>>,
    /// Each rail row's composed face, its thumbnail, from the latest request
    /// batch.
    thumbnail_faces: Vec<Option<Arc<FaceImage>>>,
    /// The edit generation the thumbnails in flight or answered were asked
    /// at. Generations never repeat, so a reply for a replaced form is
    /// dropped.
    thumbnails: Option<u64>,
    gesture_list: Option<GestureProjection>,
    tree_icons: BundledIcons,
    double_press_note: String,
    // Boxed so the additional gesture-child editor state does not inflate every
    // root update future, including tests that never select a stored gesture.
    gesture_fields: Box<FieldState>,
    gesture_canonical: Settings,
    fields: FieldState,
    sources: FieldSources,
    /// What the option previews in `sources` were answered for, and
    /// deckd's revision they were composed at: an open `optionPreview`
    /// select fetches unless they match and the slot's profile has not
    /// moved past that revision. Set only by a successful
    /// reply, so a failed fetch is asked again; a theme change drops them.
    option_previews_for: Option<(PreviewIdentity, Revision)>,
    /// The `previewOptions` request in flight; its reply is matched to it.
    option_previews_asked: Option<PreviewIdentity>,
    canonical: Settings,
    /// The target placeholder shown while an otherwise editable control has
    /// not yet been bound to a channel.
    unconfigured_hint: Option<String>,
    save: SaveState,
    /// The form has local edits awaiting a write.
    dirty: bool,
    /// A draft field has finished and its zero-delay write must accompany
    /// any form replacement even when both messages share an input batch.
    draft_commit_pending: bool,
    /// The accepted field commit represented by the next live write.
    last_committed_field: Option<String>,
    close_after_write: bool,
    remove_after_write: bool,
    conflict: bool,
    generation: u64,
    /// The generation at which this form was loaded.
    form_generation: u64,
    image_request_identity: u64,
    writes: LiveEditQueue<String, QueuedEdit>,
    colour: Option<(EntryId, ColourPickerState)>,
    route: Option<(EntryId, RouteState)>,
    icons: IconLibraryState,
    /// Library row names by reference, for the Icon button's label.
    library_names: LibraryNames,
    /// deckd's palette digest (`DeckStatus.themeDigest`) when the library
    /// last saw it: library previews are drawn in that palette.
    library_theme: Option<myxstream_ipc::types::Digest>,
    icon_entry: Option<EntryId>,
    /// The library's "Remove icon pack" confirmation entry.
    icon_confirm: Option<EntryId>,
    sound: Option<SoundSession>,
    sound_file_pending: bool,
    field_entry: Option<EntryId>,
    field_file: Option<(FieldOwner, String)>,
    confirm: Option<(EntryId, Confirmation)>,
    menu: Option<AppearanceMenu>,
    /// Last decoded `previewKey` raster. It stays visible while its
    /// replacement is in flight.
    preview_face: Option<FaceImage>,
    /// Whether `previewKey` has answered, and the selected native face's
    /// title-size ceiling when that face owns a title.
    native_title_limit: NativeTitleLimit,
    /// The selected slot's decoded live face, retained while an authored
    /// state preview is in flight.
    host_live_face: Option<FaceImage>,
    /// The `composedRevision` of the table that published `host_live_face`.
    host_face_revision: Option<Revision>,
    /// After an edit's wait ended at its backstop, the tile shows no face
    /// composed before that edit's revision.
    face_floor: Option<Revision>,
    /// Keeps an authored preview visible until a face composed at or after
    /// the edit's revision arrives, or the backstop.
    live_preview_wait: Option<LivePreviewWait>,
    /// The zero-delay preview armed by `mount` while the host face is
    /// unknown. The host can supply that face before the deadline runs.
    mount_preview_generation: Option<u64>,
    /// The edit generation whose committed Run Command path change should
    /// run an advisory probe when its shared preview deadline arrives.
    command_probe_generation: Option<u64>,
    preview_error: bool,
    /// The live state last seen (`liveKeyStateIndex`).
    last_live: Option<usize>,
    /// Controls dispatched to deckd whose resulting catalogue state has not
    /// yet been observed, in dispatch order.
    submitted: Vec<SubmittedEdit>,
    /// Writes from a tab that has been left settle without field feedback.
    departed_through: Option<u64>,
    /// The save state an image import replaced with "Saving…".
    import_save: Option<SaveState>,
    /// The control's removal is in flight.
    removing: bool,
    /// This editor has requested a live configuration whose asynchronous
    /// host state may not have reached the root yet.
    live_configuration_requested: bool,
    events: Vec<EditorEvent>,
    /// Status line held until the corresponding route write is accepted.
    pending_container_confirmation: Option<String>,
}

/// The slot, settings key and edit generation one set of option previews
/// belongs to (they show the control's
/// current settings, so an edit or another slot needs fresh ones).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreviewIdentity {
    slot: (
        myxstream_ipc::dto::deck::common::DeviceId,
        myxstream_ipc::types::Id,
        myxstream_ipc::types::Id,
        SlotKind,
        i64,
    ),
    child: Option<myxstream_ipc::types::Id>,
    key: String,
    generation: u64,
}

/// One edit's wait for its own face.
#[derive(Debug)]
struct LivePreviewWait {
    /// The structural revision the edit produced: the live-edit reply's, or
    /// until it lands the echo's merged revision (at or above it).
    edit_revision: Option<Revision>,
    /// The edit's echo has arrived.
    echo_received: bool,
    /// The desk clock at the echo: the backstop ends the wait 400 ms later.
    echo_at: Option<Instant>,
}

/// The bound on the live-edit wait, as its backstop.
const LIVE_WAIT_BOUND: Duration = Duration::from_millis(400);

/// The editor popups: the icon menu, the Position/Font selects and the
/// declared gesture-choice selects.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuKind {
    Icon,
    Position,
    Font,
    Background,
    PlateColour,
    DialMore,
    /// The Double press choice select.
    GestureDouble,
    /// The Hold choice select.
    GestureHold,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FieldOwner {
    Main,
    RouteChild,
    Gesture,
}

#[derive(Debug)]
struct SoundSession {
    entry: EntryId,
    state: SoundLibraryState,
    owner: FieldOwner,
    sound_key: String,
    file_key: String,
}

impl MenuKind {
    const fn opener(self) -> &'static str {
        match self {
            Self::Icon => "icon",
            Self::Position => "position",
            Self::Font => "font",
            Self::Background => "face-background",
            Self::PlateColour => "plate-colour",
            Self::DialMore => "dial-more",
            Self::GestureDouble => "gesture-double",
            Self::GestureHold => "gesture-hold",
        }
    }

    const fn object_name(self) -> &'static str {
        match self {
            Self::Icon => "keyIconMenu",
            Self::Position => "keyPositionMenu",
            Self::Font => "keyFontMenu",
            Self::Background => "appearanceBackgroundMenu",
            Self::PlateColour => "appearancePlateColourMenu",
            Self::DialMore => "dialMoreMenu",
            Self::GestureDouble => "keyGestureDoubleMenu",
            Self::GestureHold => "keyGestureHoldMenu",
        }
    }

    /// The gesture slot a choice select edits (1 Double press, 2 Hold).
    const fn gesture_slot(self) -> Option<usize> {
        match self {
            Self::GestureDouble => Some(1),
            Self::GestureHold => Some(2),
            Self::Icon
            | Self::Position
            | Self::Font
            | Self::DialMore
            | Self::Background
            | Self::PlateColour => None,
        }
    }
}

#[derive(Debug)]
struct AppearanceMenu {
    entry: EntryId,
    kind: MenuKind,
    anchor: Option<Rectangle>,
    state: MenuState,
}

#[derive(Clone, Debug)]
enum Confirmation {
    DirtySelect(EditorSelection),
    Gesture { slot: usize, choice: String },
    RemoveControl,
}

#[derive(Clone, Debug, Default)]
struct StateRailVm {
    rows: Vec<StateRailRowVm>,
}

#[derive(Clone, Debug)]
struct StateRailRowVm {
    name: String,
    when: String,
    selected: bool,
    active: bool,
    /// Shared with the editor's cache, so a projection refresh copies no
    /// pixels.
    thumbnail: Option<Arc<FaceImage>>,
}

#[derive(Debug)]
struct StateRailRows<'a>(Vec<StateRow<'a>>);

self_cell::self_cell!(
    struct StateRailProjection {
        owner: StateRailVm,

        #[covariant]
        dependent: StateRailRows,
    }

    impl {Debug}
);

#[derive(Clone, Debug, Default)]
struct GestureVm {
    rows: Vec<GestureRowVm>,
}

#[derive(Clone, Debug)]
struct GestureRowVm {
    gesture: usize,
    slot: String,
    label: String,
    action_name: String,
    meta: String,
    empty: bool,
    selectable: bool,
}

#[derive(Debug)]
struct GestureRows<'a>(Vec<GestureRow<'a>>);

self_cell::self_cell!(
    struct GestureProjection {
        owner: GestureVm,

        #[covariant]
        dependent: GestureRows,
    }

    impl {Debug}
);

/// Why a live write failed. A catalogue revision conflict gets its own
/// state. Other failures are shown as `Error · <text>`.
#[derive(Clone, Debug)]
pub enum WriteFailure {
    Conflict,
    Invalid {
        sentence: String,
        field: Option<String>,
    },
    Failed(String),
}

#[derive(Debug)]
struct QueuedEdit {
    device_id: myxstream_ipc::dto::deck::common::DeviceId,
    op: LiveEditOp,
    generation: u64,
    submitted: ControlSpec,
    field: Option<String>,
    identity: WriteIdentity,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct WriteIdentity {
    key: String,
    generation: u64,
    child: Option<usize>,
    state: usize,
    field: Option<String>,
}

#[derive(Debug)]
struct SubmittedEdit {
    control: ControlSpec,
    generation: u64,
    revision: Option<Revision>,
    echoed: bool,
    identity: WriteIdentity,
}

pub(crate) use catalogue::set_state_names;
use catalogue::{
    ActionLabelKind, action_badge, action_labels, action_ref_description, action_ref_labels,
    builtin_action, builtin_for_action, editor_schema, effective_states, face_reads,
    option_preview_native, plugin_action, plugin_action_for_ref, state_names,
};
pub(crate) use containers::{
    ChildSources, child_required_summary, child_setting_summary, container_child_defaults,
};
use containers::{
    apply_route_message, column_gutter, dial_action_head, dial_gesture_rows, gesture_action,
    label_gap, nested_settings, route_child_row, route_children, same_parent_control,
    selected_control, stored_settings, update_gesture_action, update_route_child,
};
pub(crate) use library::milliseconds_as_seconds;
use library::{LibraryNames, load_icon_rows, load_library_names, send_live_edit, write_key};
use view_helpers::{
    CheckboxSpec, action_zone, alignment_value, appearance_pair, appearance_zone, bounded_integer,
    category_role, cell, checkbox_enabled, compact_header_wraps, content_row, declared_choice,
    double_press_note, editor_action_name, editor_header, field_dialog, font_value, glyph_id,
    menu_options, menu_rows, preview_key_details, preview_key_face, provider_name,
    secondary_gesture_rows, toggle_button, zone_header,
};

#[cfg(test)]
mod action_description_tests;
#[cfg(test)]
pub(crate) mod bench;
#[cfg(test)]
mod child_host_and_save_feedback_tests;
#[cfg(test)]
mod clocks_tests;
#[cfg(test)]
mod dial_styles_and_icon_library_tests;
#[cfg(test)]
mod editor_artwork_and_sound_tests;
#[cfg(test)]
mod editor_reset_and_viewport_tests;
#[cfg(test)]
mod editor_spacing_tests;
#[cfg(test)]
mod evidence_tests;
#[cfg(test)]
mod image_transform_reset_tests;
#[cfg(test)]
mod key_and_dial_face_fields_tests;
#[cfg(test)]
mod native_face_and_scroll_tests;
#[cfg(test)]
mod path_and_sound_settings_tests;
#[cfg(test)]
mod rebase_at_tests;
#[cfg(test)]
mod review_fix_tests;
#[cfg(test)]
mod route_at_tests;
#[cfg(test)]
mod state_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod website_draft_tests;
