//! Audio Desk I: toolbar, routing matrix, compact mixer rows, the inspector
//! frame (rail, wide overlay and drawer) and the auxiliary dialogues.
//!
//! State is kept by stable ids, never by row position, so daemon reordering
//! never moves a selection. Every timer is the root's: the desk asks for
//! one deadline at its earliest need (level flush, write spacing, the echo
//! and mute guards, the meter presentation) and the root fires it as
//! [`Message::Tick`]. Meter frames only fill the root's latest-value slot;
//! a presentation tick re-reads the meters of the existing projection
//! without re-projecting the model.
//!
//! - `dialogs` owns menus, prompts and confirmation transitions.
//! - `projection` builds the view model and its borrowed matrix rows.
//! - `presentation` handles the desk's deadlines and realtime feeds.
//! - `update` routes incoming messages.
//! - `view` composes the screen, `inspector` handles its controls, and
//!   `keys`, `lookup`, `profiles` and `rpc` support those paths.

mod dialogs;
mod inspector;
mod keys;
mod lookup;
mod presentation;
mod profiles;
mod projection;
mod rpc;
mod update;
mod view;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use iced::animation::Easing;
use iced::{Element, Rectangle, Size, Subscription, Task};
use myxstream_ipc::dto::audio::model::LatencyReport;
use myxstream_ipc::dto::audio::values::{ChannelIcon, DeviceIcon, LoudnessMode, SendPoint, Swatch};
use myxstream_ipc::types::Revision;
use myxstream_widgets::audio::matrix::{
    MatrixFocus, MatrixPart, scroll_body_by, scroll_body_to, sync_headers,
};
use myxstream_widgets::audio::{
    GraphEvent, GraphValues, IconGridEvent, MatrixCursor, MatrixEvent, MatrixGeometry, MatrixIds,
    MatrixScroll, MatrixTarget, SignalHistory,
};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::om::MenuEvent;
use myxstream_widgets::semantics::{Node, SemanticTree};
use myxstream_widgets::theme::Skin;

use crate::app::{CollectSemantics, Layout, RootCtx, ViewCtx};
use crate::links::writes::{Coalescer, Dispatch, EchoGuard, LevelFlush};
use crate::model::audio::AudioModel;
use crate::models::overlay::{DismissReason, EntryId, OverlayEntry};
use crate::models::shortcuts::LiveAction;
use crate::screens::shell::{self, AudioHint, InspectorPane, OutputTab as FooterOutputTab};
use crate::screens::{KeyRoute, OverlayContent, Screen};
use crate::vm::audio::UiState;
use crate::vm::effects::EffectRow;
use myxstream_widgets::icons::BundledIcons;

use dialogs::{DestructiveAction, Dialog, OpenDialog, OpenMenu};
use presentation::limiter_history_levels;
use profiles::ProfileLoad;
use projection::MatrixProjection;
#[cfg(test)]
use projection::matrix_projection;

/// The expanded inspector width.
const INSPECTOR_WIDTH: f32 = 400.0;
/// The collapsed inspector width: the wide rail, and the matrix column's
/// right margin beside it.
const INSPECTOR_RAIL_WIDTH: f32 = 52.0;
/// The matrix's margin in the mixer column.
const MATRIX_MARGIN: f32 = 16.0;
/// "Mixer profile" shows only while the toolbar is at least this wide.
const PROFILE_LABEL_MIN_WIDTH: f32 = 960.0;
/// A compact output row's height.
const COMPACT_ROW_HEIGHT: f32 = 48.0;
/// The compact row's name width cap.
const COMPACT_NAME_WIDTH: f32 = 110.0;
/// The height of the "No output channels" row.
const COMPACT_EMPTY_HEIGHT: f32 = 40.0;
/// The prompt dialogue's width.
const PROMPT_WIDTH: f32 = 420.0;
/// The Applications dialogue's width.
const APPLICATIONS_WIDTH: f32 = 560.0;
/// The Applications sheet grows with its rows up to the window height less
/// this.
const APPLICATIONS_WINDOW_MARGIN: f32 = 80.0;
/// The per-stream select's width.
const APPLICATION_SELECT_WIDTH: f32 = 200.0;
/// The toolbar's groups sit 16 px in and 8 px down.
const TOOLBAR_INSET_X: f32 = 16.0;
const TOOLBAR_INSET_Y: f32 = 8.0;
/// Below this measured width the channel-action group moves to a second,
/// right-aligned row.
const TOOLBAR_ONE_ROW_MIN_WIDTH: f32 = 834.0;
/// The source-switch warning's width.
const SOURCE_SWITCH_WIDTH: f32 = 460.0;
/// A sheet's content inset.
const DIALOG_PADDING: f32 = 18.0;
/// The icon library's header and footer region heights.
const ICON_HEADER_HEIGHT: f32 = 89.0;
const ICON_FOOTER_HEIGHT: f32 = 44.0;
/// The icon library's size.
const ICON_DIALOG_WIDTH: f32 = 640.0;
const ICON_DIALOG_HEIGHT: f32 = 600.0;
/// Every keyboard and assistive nudge moves a level by 2 %.
const LEVEL_STEP: f32 = 2.0;
/// A pending mute the model agrees with is dropped only once it is this
/// old.
const MUTE_ACK_MIN: Duration = Duration::from_millis(80);
/// A pending mute is dropped after this long even if the model never
/// confirms it.
const MUTE_GUARD: Duration = Duration::from_millis(1500);

/// The desk body's focus anchor.
const DESK_FOCUS: &str = "audioDesk";
const PROFILE_FOCUS: &str = "audioProfileSelect";
const SAVE_FOCUS: &str = "audioProfileSave";
/// The Name field's Save button.
const NAME_SAVE_FOCUS: &str = "audioInspectorNameSave";
const SAVE_AS_FOCUS: &str = "audioProfileSaveAs";
const DELETE_PROFILE_FOCUS: &str = "audioProfileDelete";
const DELETE_PROFILE_CANCEL_FOCUS: &str = "audioProfileDeleteCancel";
const DELETE_PROFILE_CONFIRM_FOCUS: &str = "audioProfileDeleteConfirm";
const LOAD_PROFILE_DISCARD_FOCUS: &str = "audioProfileLoadDiscard";
const LOAD_PROFILE_CANCEL_FOCUS: &str = "audioProfileLoadCancel";
const LOAD_PROFILE_SAVE_FOCUS: &str = "audioProfileLoadSave";
const DESTRUCTIVE_CANCEL_FOCUS: &str = "audioDestructiveCancel";
const DESTRUCTIVE_CONFIRM_FOCUS: &str = "audioDestructiveConfirm";
const APPLICATIONS_FOCUS: &str = "audioApplications";
const ADD_INPUT_FOCUS: &str = "audioAddInput";
const ADD_OUTPUT_FOCUS: &str = "audioAddOutput";
const PROMPT_FIELD_FOCUS: &str = "audioPromptField";
const PROMPT_CANCEL_FOCUS: &str = "audioPromptCancel";
const PROMPT_ACCEPT_FOCUS: &str = "audioPromptAccept";
const SOURCE_CANCEL_FOCUS: &str = "sourceSwitchCancel";
const SOURCE_CONFIRM_FOCUS: &str = "sourceSwitchConfirm";
const DIALOG_CLOSE_FOCUS: &str = "audioDialogClose";
const ICON_SEARCH_FOCUS: &str = "audioIconSearch";
const ICON_LETTER_FOCUS: &str = "audioIconUseLetter";
const ICON_USE_FOCUS: &str = "audioIconUseIcon";
/// The prefix of an Applications row's select (`applicationChannel_<app>`).
const APPLICATION_SELECT_PREFIX: &str = "audioApplicationSelect:";
/// Focus prefixes for compact channel rows; sliders and mute squares add
/// `/fader` and `/mute`.
const COMPACT_ROW_PREFIX: &str = "audioCompactOutput:";
const COMPACT_INPUT_ROW_PREFIX: &str = "audioCompactInput:";
const MATRIX_FOCUS_SCOPE: &str = "audioMatrix";
const ICON_PICKER_FOCUS_SCOPE: &str = "audioIconPickerTiles";

/// The inspector selection, by stable ids: only one of
/// cell, input and output is ever selected.
#[derive(Clone, Debug, PartialEq)]
pub enum Selection {
    Input(String),
    Output(String),
    Cell { input: String, output: String },
}

/// The inspector mode's primary control, focused by the
/// `focusInspector` request on the turn after a selection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditorFocusTarget {
    CellGeneral,
    InputIdentity,
    OutputIdentity,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CellTab {
    #[default]
    General,
    Ducking,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum InputTab {
    #[default]
    General,
    Effects,
    Deck,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OutputTab {
    #[default]
    General,
    Timing,
    Effects,
    Deck,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputEffect {
    Limiter,
    Loudness,
}

impl OutputEffect {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Limiter => "limiter",
            Self::Loudness => "loudness",
        }
    }

    fn from_str(value: &str) -> Option<Self> {
        match value {
            "limiter" => Some(Self::Limiter),
            "loudness" => Some(Self::Loudness),
            _ => None,
        }
    }
}

/// The whole envelope every ducking edit publishes.
#[derive(Clone, Debug, PartialEq)]
pub struct DuckingDraft {
    pub enabled: bool,
    pub trigger_id: String,
    pub threshold_dbfs: f64,
    pub attenuation_db: f64,
    pub attack_ms: i64,
    pub hold_ms: i64,
    pub release_ms: i64,
}

impl DuckingDraft {
    /// The defaults of an editor with no trigger bound.
    fn with_trigger(trigger_id: String) -> Self {
        Self {
            enabled: false,
            trigger_id,
            threshold_dbfs: -40.0,
            attenuation_db: 12.0,
            attack_ms: 100,
            hold_ms: 750,
            release_ms: 750,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LimiterDraft {
    pub ceiling_dbtp: f64,
    pub release_ms: f64,
    pub true_peak: bool,
    pub enabled: bool,
}

impl Default for LimiterDraft {
    fn default() -> Self {
        Self {
            ceiling_dbtp: -1.0,
            release_ms: 60.0,
            true_peak: true,
            enabled: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoudnessDraft {
    pub target_lufs: f64,
    pub mode: LoudnessMode,
}

impl Default for LoudnessDraft {
    fn default() -> Self {
        Self {
            target_lufs: -16.0,
            mode: LoudnessMode::Off,
        }
    }
}

#[derive(Debug, Default)]
struct InspectorState {
    cell_tab: CellTab,
    input_tab: InputTab,
    output_tab: OutputTab,
    output_tab_id: String,
    name_draft: String,
    name_id: String,
    ducking: Option<(DuckingDraft, Instant)>,
    boost: Option<(String, f64, Instant, bool)>,
    /// Channel, optimistic rows, first dirty/send time, dirty, sent revision.
    effects: Option<PendingEffects>,
    open_effect: Option<String>,
    effect_graphs: BTreeMap<String, GraphValues>,
    selected_eq_bands: BTreeMap<String, usize>,
    add_effect_kind: Option<myxstream_mixer::model::EffectKind>,
    open_output_effect: Option<OutputEffect>,
    add_output_effect: Option<OutputEffect>,
    /// Output, optimistic limiter, first dirty/send time, dirty.
    limiter: Option<(String, LimiterDraft, Instant, bool)>,
    limiter_graph: Option<GraphValues>,
    loudness: Option<(String, LoudnessDraft, Instant)>,
}

/// Channel, optimistic rows, first dirty/send time, dirty, sent revision.
type PendingEffects = (String, Vec<EffectRow>, Instant, bool, Option<Revision>);

/// Which "give it a name" asked (`XPromptDialog.intent`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PromptIntent {
    Input,
    Output,
    Profile,
}

/// What a level or mute gesture addresses: a header or a cell.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum LevelTarget {
    Input(String),
    Output(String),
    Cell { input: String, output: String },
}

/// The icon library's channel.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IconTarget {
    Input(String),
    Output(String),
}

/// The select whose menu is open.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MenuKind {
    /// The toolbar's "Mixer profile" select.
    Profile,
    /// An Applications row's channel select.
    Application(String),
    /// The selected input's source.
    InputSource,
    /// The selected output's device.
    OutputDevice,
    /// The selected route's pre/post-fader send point.
    CellSendPoint,
    /// The effect-chain add kind.
    EffectAdd,
    /// The output processing add kind.
    OutputEffectAdd,
    DuckingTrigger,
}

/// The profile operation in flight.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProfileBusy {
    Saving,
    Loading,
}

impl ProfileBusy {
    const fn label(self) -> &'static str {
        match self {
            Self::Saving => "Saving",
            Self::Loading => "Loading",
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PendingMute {
    value: bool,
    at: Instant,
}

/// The inspector's sidebar motion: 700 ms
/// `OutCubic`, or the 150 ms reduced transition.
#[derive(Debug)]
struct InspectorMotion {
    animation: iced::Animation<bool>,
    animating: bool,
    /// 0 is the 52 px rail, 1 the expanded panel.
    progress: f32,
}

impl InspectorMotion {
    fn settled(open: bool) -> Self {
        Self {
            animation: iced::Animation::new(open),
            animating: false,
            progress: if open { 1.0 } else { 0.0 },
        }
    }
}

#[derive(Clone, Debug)]
pub enum Message {
    /// The audio mirror changed (any link event but a meter frame).
    Refresh,
    /// A `meter.frame` waits in the root's latest-value slot.
    MeterFrame,
    /// The desk's root deadline fired.
    Tick,
    /// The root hands a pending output here after switching to the Audio
    /// desk.
    ShowRequestedOutput(String),
    /// A Control Desk dial asks to reveal its native audio target.
    ShowRequestedTarget {
        channel_id: Option<String>,
        mix_id: Option<String>,
    },
    Matrix(MatrixEvent),
    /// The matrix's laid-out size, read for the cursor's ensure-visible.
    MatrixMeasured(Option<Size>),
    ClearSelection,
    Level(LevelTarget, f32),
    ToggleMute(LevelTarget),
    /// A control took focus by a pointer (select triggers).
    Focus(FocusId),
    /// The current inspector tree is ready to resolve its requested primary
    /// control, or its first live scoped fallback.
    InspectorFocus {
        root: &'static str,
        target: FocusId,
        requested_at: u64,
        tree: SemanticTree,
    },
    OpenProfiles(Rectangle),
    OpenApplicationSelect {
        app: String,
        bounds: Rectangle,
    },
    OpenInputSources(Rectangle),
    OpenOutputDevices(Rectangle),
    OpenCellSendPoints(Rectangle),
    OpenEffectKinds(Rectangle),
    OpenOutputEffectKinds(Rectangle),
    OpenDuckingTriggers(Rectangle),
    /// An assistive Click on a select: its trigger's bounds, from the
    /// semantic tree, to open the menu the pointer would.
    AnchorFound {
        menu: MenuKind,
        bounds: Option<Rectangle>,
    },
    Menu(MenuEvent),
    SaveProfile,
    DeleteProfile,
    ConfirmDeleteProfile,
    ConfirmProfileLoadSave,
    ConfirmProfileLoadDiscard,
    ConfirmDestructive,
    OpenPrompt(PromptIntent),
    PromptEdited(String),
    PromptAccept,
    OpenApplications,
    OpenApplicationsForInput(String),
    AssignApplication {
        app: String,
        channel: Option<String>,
    },
    OpenIcon(IconTarget),
    IconSearch(String),
    IconReturn,
    IconGrid(IconGridEvent),
    IconUseLetter,
    IconUseSelected,
    RequestSourceSwitch {
        channel: String,
        source: String,
        apps: Vec<String>,
    },
    ConfirmSource,
    CloseDialog,
    CellTab(CellTab),
    InputTab(InputTab),
    OutputTab(OutputTab),
    RouteCell,
    UnrouteCell,
    CellBalance(i64),
    CellSendPoint(SendPoint),
    OpenDucking,
    Ducking(DuckingDraft),
    DuckingTrigger(String),
    ClearDucking,
    NameEdited(String),
    CommitName,
    PickColour(Swatch),
    InputSource(String),
    Boost(f64),
    RemoveInput,
    RemoveOutput,
    Unpin(String),
    Pin(String),
    EffectOpen(Option<String>),
    EffectAdd(myxstream_mixer::model::EffectKind),
    EffectMove {
        effect_id: String,
        direction: i32,
    },
    EffectToggle(String),
    EffectRemove(String),
    EffectParameter {
        effect_id: String,
        name: &'static str,
        value: f64,
        coalesced: bool,
    },
    EffectReset(String),
    EffectPreset {
        effect_id: String,
        preset: &'static str,
    },
    EffectEqAdd(String),
    EffectEqRemove(String),
    EffectEqSelect {
        effect_id: String,
        band: usize,
    },
    EffectKind {
        effect_id: String,
        kind: myxstream_mixer::model::EffectKind,
    },
    EffectUndo(bool),
    EffectGraph {
        effect_id: String,
        event: GraphEvent,
    },
    EffectReorder {
        effect_id: String,
        to: usize,
    },
    EffectAddKind(myxstream_mixer::model::EffectKind),
    EffectAddSelected,
    OutputEffectOpen(Option<OutputEffect>),
    OutputEffectAddKind(OutputEffect),
    OutputEffectAddSelected,
    OutputDevice(String),
    OutputDelay(i64),
    AlignOutputs,
    PlayTestClick,
    Limiter(Option<LimiterDraft>, bool),
    RemoveLimiter,
    LimiterGraph(GraphEvent),
    Loudness(LoudnessDraft),
    RemoveLoudness,
    ResetLoudness,
    OpenControlDesk,
    InspectorFrame(iced::time::Instant),
    /// A press the drawer scrim or the inspector ground takes and drops.
    Swallow,
    LevelRpc {
        target: LevelTarget,
        result: Result<(), String>,
    },
    ProfileRpc {
        serial: u64,
        result: Result<(), String>,
    },
    Rpc(Result<(), String>),
    InspectorRpc {
        write: InspectorWrite,
        result: Result<(), InspectorFailure>,
    },
    Latencies(Result<BTreeMap<String, LatencyReport>, String>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InspectorWrite {
    Ducking,
    Boost,
    Effects,
    Limiter,
    Loudness,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InspectorFailure {
    text: String,
    current_revision: Option<Revision>,
}

#[derive(Debug)]
pub struct AudioDesk {
    pub(crate) selection: Option<Selection>,
    /// The Output Channel header under the pointer (its unavailable reason
    /// shows in the status bar).
    hovered_output: Option<String>,
    /// `(focusRow, focusColumn)`: row −1 is the output header band, column
    /// −1 the input header column; `None` is the unplaced cursor (−2, −2).
    pub(crate) cursor: Option<(i32, i32)>,
    dialog: Option<OpenDialog>,
    menu: Option<OpenMenu>,
    /// The menu a row click just closed: `OmMenu` closes before it
    /// triggers, so the trigger names it here.
    closed_menu: Option<MenuKind>,
    serial: u64,
    busy: Option<ProfileBusy>,
    busy_serial: u64,
    /// Present only while the Save branch waits to continue with Load.
    pending_profile_load: Option<Box<ProfileLoad>>,
    icons: BundledIcons,
    ui: UiState,
    flush: LevelFlush<LevelTarget, f32>,
    writes: Coalescer<LevelTarget, f32>,
    echo: EchoGuard<LevelTarget>,
    pending_mutes: BTreeMap<LevelTarget, PendingMute>,
    matrix: MatrixProjection,
    matrix_ids: MatrixIds,
    matrix_scroll: MatrixScroll,
    inspector: InspectorMotion,
    /// Owned reduced-motion inspector skin, borrowed by returned view trees.
    inspector_skin: Option<Box<Skin>>,
    /// Last inspector content retained while the panel closes to its rail.
    closing_selection: Option<Box<Selection>>,
    inspector_state: InspectorState,
    /// `outputLatenciesByNode`, for the Timing tab.
    latencies: BTreeMap<String, LatencyReport>,
    /// Four-second graph traces, appended only by the 50 ms presentation clock.
    channel_histories: BTreeMap<String, SignalHistory>,
    output_histories: BTreeMap<String, SignalHistory>,
    presented_at: Option<Instant>,
    /// The root deadline last asked for.
    scheduled: Option<Instant>,
}

impl Default for AudioDesk {
    fn default() -> Self {
        Self {
            selection: None,
            hovered_output: None,
            cursor: None,
            dialog: None,
            menu: None,
            closed_menu: None,
            serial: 0,
            busy: None,
            busy_serial: 0,
            pending_profile_load: None,
            icons: BundledIcons::default(),
            ui: UiState::default(),
            flush: LevelFlush::default(),
            writes: Coalescer::default(),
            echo: EchoGuard::default(),
            pending_mutes: BTreeMap::new(),
            matrix: MatrixProjection::default(),
            matrix_ids: MatrixIds::unique(),
            matrix_scroll: MatrixScroll::default(),
            inspector: InspectorMotion::settled(false),
            inspector_skin: None,
            closing_selection: None,
            inspector_state: InspectorState::default(),
            latencies: BTreeMap::new(),
            channel_histories: BTreeMap::new(),
            output_histories: BTreeMap::new(),
            presented_at: None,
            scheduled: None,
        }
    }
}

impl AudioDesk {
    /// Instrument-only capture blockers. Meter presentation is deliberately
    /// excluded: the harness supplies a continuous 20 Hz stream.
    #[cfg(feature = "instrument")]
    pub(crate) fn capture_pending(&self, now: Instant) -> (usize, usize, usize) {
        let animations =
            usize::from(self.inspector.animating && self.inspector.animation.is_animating(now));
        let replies = usize::from(self.busy.is_some()) + self.writes.pending_len();
        let queued = usize::from(self.flush.deadline().is_some())
            + usize::from(self.echo.deadline().is_some())
            + self.pending_mutes.len();
        (animations, replies, queued)
    }

    /// The selection, by stable ids.
    #[must_use]
    pub const fn selection(&self) -> Option<&Selection> {
        self.selection.as_ref()
    }

    /// The keyboard cursor.
    #[must_use]
    pub const fn cursor(&self) -> Option<(i32, i32)> {
        self.cursor
    }

    /// The last `device.latencies` reports, by sink (the Timing tab).
    #[must_use]
    pub const fn latencies(&self) -> &BTreeMap<String, LatencyReport> {
        &self.latencies
    }

    /// The footer's Audio Desk hint for the selection; the inspector
    /// reports the inspector-focused variant.
    #[must_use]
    pub fn footer_hint(&self, model: &AudioModel) -> AudioHint {
        // An unavailable Output Channel, hovered or selected, reports
        // its desired node; the hovered one first.
        let selected_output = self
            .selection
            .as_ref()
            .and_then(|selection| match selection {
                Selection::Output(id) => Some(id.as_str()),
                Selection::Input(_) | Selection::Cell { .. } => None,
            });
        if let Some(node) = [self.hovered_output.as_deref(), selected_output]
            .into_iter()
            .flatten()
            .find_map(|output| lookup::unavailable_output_node(model, output))
        {
            return AudioHint::Unavailable {
                node: node.to_owned(),
            };
        }
        match &self.selection {
            Some(Selection::Input(id)) => AudioHint::Inspector {
                name: lookup::input_name(model, id).to_owned(),
                pane: InspectorPane::Input {
                    deletable: id != "system",
                },
            },
            Some(Selection::Output(id)) => AudioHint::Inspector {
                name: lookup::output_name(model, id).to_owned(),
                pane: InspectorPane::Output {
                    tab: match self.inspector_state.output_tab {
                        OutputTab::General => FooterOutputTab::General,
                        OutputTab::Timing => FooterOutputTab::Timing,
                        OutputTab::Effects => FooterOutputTab::Effects,
                        OutputTab::Deck => FooterOutputTab::Deck,
                    },
                    align_available: self.outputs_alignable(model),
                    test_available: model
                        .mixes
                        .iter()
                        .find(|row| row.id.as_str() == id)
                        .is_some_and(|row| !row.desired_output.as_str().is_empty()),
                    reset_available: model
                        .mixes
                        .iter()
                        .find(|row| row.id.as_str() == id)
                        .is_some_and(|row| row.loudness.is_some())
                        && self.loudness_reading(id).is_some(),
                },
            },
            Some(Selection::Cell { input, output }) => AudioHint::Inspector {
                name: format!(
                    "{} → {}",
                    lookup::input_name(model, input),
                    lookup::output_name(model, output)
                ),
                pane: InspectorPane::Cell {
                    ducking_open: self.inspector_state.cell_tab == CellTab::Ducking,
                    routed: lookup::is_routed(model, input, output),
                    ducking_bound: model.routes.iter().any(|row| {
                        row.channel_id.as_str() == input
                            && row.mix_id.as_str() == output
                            && row.ducking.is_some()
                    }),
                },
            },
            None => match self
                .cursor
                .and_then(|cursor| cursor_selection(model, cursor))
            {
                Some(Selection::Input(id)) => AudioHint::Channel {
                    name: lookup::input_name(model, &id).to_owned(),
                },
                Some(Selection::Output(id)) => lookup::unavailable_output_node(model, &id)
                    .map_or_else(
                        || AudioHint::Channel {
                            name: lookup::output_name(model, &id).to_owned(),
                        },
                        |node| AudioHint::Unavailable {
                            node: node.to_owned(),
                        },
                    ),
                Some(Selection::Cell { input, output }) => AudioHint::Cell {
                    input: lookup::input_name(model, &input).to_owned(),
                    output: lookup::output_name(model, &output).to_owned(),
                },
                None => AudioHint::Grid,
            },
        }
    }

    /// The compact presentation's rows for the shell's compact frame
    /// One 48 px row per output channel,
    /// or "No output channels". The frame itself is the shell's.
    pub fn compact_rows<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        view::compact_rows(self, ctx)
    }

    /// The window's animation frames while the inspector width animates.
    pub fn subscription(&self) -> Subscription<Message> {
        if self.inspector.animating {
            iced::window::frames().map(Message::InspectorFrame)
        } else {
            Subscription::none()
        }
    }

    // ---- daemon model -------------------------------------------------

    /// The mirror changed: the selection follows
    /// its ids and clears when its rows are gone, the cursor is clamped,
    /// the pending level and mutes reconcile, the view re-projects.
    fn refresh(&mut self, ctx: &mut RootCtx<'_>) {
        let now = ctx.now();
        if !ctx.audio_connected() {
            self.clear_meter_presentation();
        }
        let previous_cursor = self.cursor;
        let matrix_holds_focus = ctx
            .focus()
            .focused()
            .is_some_and(|id| MatrixFocus::parse(MATRIX_FOCUS_SCOPE, id).is_some());
        let model = ctx.audio().model();
        let load_dialog_valid = self.dialog.as_ref().and_then(|open| match &open.dialog {
            Dialog::ProfileLoad(load) => Some(Self::profile_load_is_current(model, load)),
            _ => None,
        });
        self.channel_histories.retain(|id, _| {
            model
                .channels
                .iter()
                .any(|channel| channel.id.as_str() == id)
        });
        self.output_histories
            .retain(|id, _| model.mixes.iter().any(|output| output.id.as_str() == id));
        let cleared = self
            .selection
            .as_ref()
            .is_some_and(|selection| !lookup::selection_exists(model, selection));
        if let Some(target) = self.echo.key() {
            let current = lookup::target_level(model, target).map(f64::from);
            let _echo = self.echo.reconcile(now.into(), current);
        }
        // Drop pending mutes the model has acknowledged.
        self.pending_mutes.retain(|target, pending| {
            now.saturating_duration_since(pending.at) < MUTE_ACK_MIN
                || lookup::target_muted(model, target) != Some(pending.value)
        });
        self.cursor = self.cursor.map(|cursor| clamp_cursor(model, cursor));
        let clamped_focus = (matrix_holds_focus && self.cursor != previous_cursor)
            .then(|| self.cursor.and_then(|cursor| cursor_focus(model, cursor)))
            .flatten();
        let cleared_focus = cleared.then(|| {
            self.cursor
                .and_then(|cursor| cursor_focus(model, cursor))
                .unwrap_or_else(|| focus(DESK_FOCUS))
        });
        if cleared {
            self.closing_selection = self.selection.take().map(Box::new);
            ctx.focus().leave_scope();
            self.animate_inspector(false, ctx);
            if let Some(target) = cleared_focus {
                ctx.focus_control(target);
            }
        } else if let Some(target) = clamped_focus {
            ctx.focus_control(target);
        }
        self.reconcile_inspector(ctx);
        self.rebuild(ctx);
        if load_dialog_valid == Some(false) {
            self.close_dialog(ctx);
        }
        self.sync_selection(ctx);
    }

    // ---- selection ----------------------------------------------------

    /// Replace the selection; the inspector
    /// opens from the rail; an output reads its latencies.
    fn select(&mut self, selection: Selection, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let opened = self.selection.is_none();
        let output = matches!(selection, Selection::Output(_));
        self.closing_selection = None;
        self.selection = Some(selection);
        self.sync_inspector(ctx);
        if opened {
            self.animate_inspector(true, ctx);
        }
        self.sync_selection(ctx);
        let focus = self.focus_primary(ctx);
        if output {
            Task::batch([focus, rpc::latencies(ctx.audio().handle())])
        } else {
            focus
        }
    }

    /// Clears the selection: the inspector collapses and
    /// focus returns to a live anchor in the current presentation.
    fn clear_selection(&mut self, ctx: &mut RootCtx<'_>) {
        self.closing_selection = self.selection.take().map(Box::new);
        let had_selection = self.closing_selection.is_some();
        if had_selection {
            self.animate_inspector(false, ctx);
        }
        self.sync_selection(ctx);
        ctx.focus().leave_scope();
        // The full desk's matrix and body are absent from compact and
        // recovery. Never leave model focus on one of those hidden ids:
        // park it on the root that the current layout actually renders.
        let target = match ctx.layout() {
            Layout::Full => if had_selection {
                self.cursor
                    .and_then(|cursor| cursor_focus(ctx.audio().model(), cursor))
            } else {
                None
            }
            .unwrap_or_else(|| focus(DESK_FOCUS)),
            Layout::Compact => focus(shell::ids::COMPACT_VIEW),
            Layout::Recovery => focus(shell::ids::RECOVERY_VIEW),
        };
        ctx.focus_control(target);
    }

    /// The footer hint and the drawer's Escape guard follow the selection.
    fn sync_selection(&self, ctx: &mut RootCtx<'_>) {
        let hint = self.footer_hint(ctx.audio().model());
        let activity = self.vm().unsaved_profile.as_ref().map(|profile| {
            crate::screens::shell::footer::AudioActivity::UnsavedChanges {
                profile: profile.clone(), // clone: the root footer retains the projected profile name.
            }
        });
        let footer = ctx.footer();
        footer.audio = hint;
        footer.audio_activity = activity;
        ctx.shortcut_state().audio_drawer_inspector = false;
    }

    /// The inspector width animates both ways in the wide desk, opening
    /// only in the drawer (the drawer hides at once when its content goes).
    fn animate_inspector(&mut self, open: bool, ctx: &RootCtx<'_>) {
        let now = ctx.now();
        // clone: retiming keeps the interpolated position of a run.
        let from = self.inspector.animation.clone();
        self.inspector.animation = if ctx.skin().motion().reduced {
            from.duration(crate::screens::control_desk::TRAY_REDUCED_MOTION)
                .go(open, now)
        } else {
            from.easing(Easing::EaseOutCubic)
                .duration(crate::screens::control_desk::TRAY_MOTION)
                .go(open, now)
        };
        self.inspector.animating = true;
    }

    pub(crate) fn refresh_inspector_skin(&mut self, skin: &Skin) {
        self.inspector_skin =
            skin.motion().reduced.then(|| {
                Box::new(skin.with_paint_opacity(
                    skin.paint_opacity() * self.inspector.progress.clamp(0.0, 1.0),
                ))
            });
    }

    pub(crate) fn inspector_skin<'a>(&'a self, fallback: &'a Skin) -> &'a Skin {
        if self.selection.is_some() || self.closing_selection.is_some() {
            self.inspector_skin.as_deref().unwrap_or(fallback)
        } else {
            fallback
        }
    }

    // ---- matrix -------------------------------------------------------

    fn matrix_target(&self, target: MatrixTarget) -> Option<LevelTarget> {
        let vm = self.vm();
        match target {
            MatrixTarget::Input(row) => vm
                .inputs
                .get(row)
                .map(|input| LevelTarget::Input(input.id.clone())), // clone: the target owns its stable id.
            MatrixTarget::Output(column) => vm
                .outputs
                .get(column)
                .map(|output| LevelTarget::Output(output.id.clone())), // clone: the target owns its stable id.
            MatrixTarget::Cell { row, column } => vm
                .inputs
                .get(row)
                .zip(vm.outputs.get(column))
                .map(|(input, output)| LevelTarget::Cell {
                    input: input.id.clone(),   // clone: the target owns its stable ids.
                    output: output.id.clone(), // clone: the target owns its stable ids.
                }),
        }
    }

    fn matrix_event(&mut self, event: MatrixEvent, ctx: &mut RootCtx<'_>) -> Task<Message> {
        match event {
            MatrixEvent::CellActivated { row, column } => {
                self.activate_at(cursor_of(row), cursor_of(column), ctx)
            }
            MatrixEvent::InputActivated(row) => self.activate_at(cursor_of(row), -1, ctx),
            MatrixEvent::OutputActivated(column) => self.activate_at(-1, cursor_of(column), ctx),
            MatrixEvent::Level { target, level } => self
                .matrix_target(target)
                .map_or_else(Task::none, |target| self.request_level(target, level, ctx)),
            MatrixEvent::MuteToggled(target) => self
                .matrix_target(target)
                .map_or_else(Task::none, |target| self.toggle_mute(target, ctx)),
            MatrixEvent::IconRequested(target) => match self.matrix_target(target) {
                Some(LevelTarget::Input(id)) => self.open_icon(IconTarget::Input(id), ctx),
                Some(LevelTarget::Output(id)) => self.open_icon(IconTarget::Output(id), ctx),
                Some(LevelTarget::Cell { .. }) | None => Task::none(),
            },
            MatrixEvent::BackgroundActivated => {
                self.clear_selection(ctx);
                Task::none()
            }
            MatrixEvent::BodyScrolled(scroll) => {
                self.matrix_scroll = scroll;
                sync_headers(&self.matrix_ids, scroll)
            }
            MatrixEvent::HeaderWheel(delta) => scroll_body_by(&self.matrix_ids, delta),
            MatrixEvent::OutputHovered { column, entered } => {
                let id = self
                    .vm()
                    .outputs
                    .get(column)
                    .map(|output| output.id.clone()); // clone: the desk keeps the hovered row's stable id.
                if entered {
                    self.hovered_output = id;
                } else if self.hovered_output == id {
                    // Only leaving the header it holds clears it: the entry
                    // of an adjacent header may come first.
                    self.hovered_output = None;
                }
                self.sync_selection(ctx);
                Task::none()
            }
        }
    }

    /// A click on a header or cell: place the cursor there, then select it.
    fn activate_at(&mut self, row: i32, column: i32, ctx: &mut RootCtx<'_>) -> Task<Message> {
        self.cursor = Some((row, column));
        let selection = cursor_selection(ctx.audio().model(), (row, column));
        let select = selection.map_or_else(Task::none, |selection| self.select(selection, ctx));
        Task::batch([select, measure_matrix()])
    }

    /// Scrolls the cursor into view at the matrix's measured size, with an
    /// 8 px margin.
    fn scroll_to_cursor(&mut self, size: Option<Size>, ctx: &RootCtx<'_>) -> Task<Message> {
        let (Some(size), Some((row, column))) = (size, self.cursor) else {
            return Task::none();
        };
        let vm = self.vm();
        let geometry =
            MatrixGeometry::new(size, vm.inputs.len(), vm.outputs.len(), ctx.skin().tokens());
        let scroll = geometry.ensure_visible(self.matrix_scroll, MatrixCursor { row, column });
        if scroll == self.matrix_scroll {
            return Task::none();
        }
        self.matrix_scroll = scroll;
        Task::batch([
            scroll_body_to(&self.matrix_ids, scroll),
            sync_headers(&self.matrix_ids, scroll),
        ])
    }

    /// Selects and reveals an output.
    fn show_output(&mut self, output: &str, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(column) = lookup::output_column(ctx.audio().model(), output) else {
            return Task::none();
        };
        self.activate_at(-1, cursor_of(column), ctx)
    }

    /// Selects the input header,
    /// output header, or routed cell, reveal it in the matrix, and put
    /// keyboard/AT focus on that exact target.
    fn show_target(
        &mut self,
        channel_id: Option<String>,
        mix_id: Option<String>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let resolved = {
            let model = ctx.audio().model();
            match (channel_id, mix_id) {
                (Some(channel), None) => lookup::input_row(model, &channel).map(|row| {
                    (
                        cursor_of(row),
                        -1,
                        Selection::Input(channel),
                        MatrixTarget::Input(row),
                    )
                }),
                (None, Some(mix)) => lookup::output_column(model, &mix).map(|column| {
                    (
                        -1,
                        cursor_of(column),
                        Selection::Output(mix),
                        MatrixTarget::Output(column),
                    )
                }),
                (Some(channel), Some(mix)) if lookup::is_routed(model, &channel, &mix) => {
                    lookup::input_row(model, &channel)
                        .zip(lookup::output_column(model, &mix))
                        .map(|(row, column)| {
                            (
                                cursor_of(row),
                                cursor_of(column),
                                Selection::Cell {
                                    input: channel,
                                    output: mix,
                                },
                                MatrixTarget::Cell { row, column },
                            )
                        })
                }
                (Some(_), Some(_)) | (None, None) => None,
            }
        };
        let Some((row, column, selection, target)) = resolved else {
            return Task::none();
        };
        self.cursor = Some((row, column));
        ctx.focus()
            .focus(MatrixFocus::new(target, MatrixPart::Cell).id(MATRIX_FOCUS_SCOPE));
        Task::batch([self.select(selection, ctx), measure_matrix()])
    }

    // ---- levels and mutes ---------------------------------------------

    /// Remembers the asked value for the echo rule, shows it at once and
    /// flushes it after 50 ms (a different target flushing the previous one).
    fn request_level(
        &mut self,
        target: LevelTarget,
        level: f32,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if !level.is_finite() {
            return Task::none();
        }
        let level = level.clamp(0.0, level_maximum(&target));
        let now = ctx.now();
        let base = lookup::target_level(ctx.audio().model(), &target).map(f64::from);
        let _shown = self.echo.request(
            now.into(),
            target.clone(), // clone: the echo guard and the flush both key the gesture.
            f64::from(level),
            base,
        );
        let flushed = self.flush.apply(now.into(), target, level);
        self.rebuild(ctx);
        flushed.map_or_else(Task::none, |dispatch| self.queue_write(dispatch, ctx))
    }

    /// The level the desk shows for `target`: the pending one, else the
    /// model's.
    fn shown_level(&self, model: &AudioModel, target: &LevelTarget) -> Option<f32> {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "pending levels are clamped f32 percentages widened to f64"
        )]
        let pending = self.echo.resolve(target).map(|level| level as f32);
        pending.or_else(|| lookup::target_level(model, target))
    }

    /// The optimistic mute used by both the matrix and inspector. Reading
    /// `mix.muted` directly would be wrong for a physical output whose mute
    /// is projected from its device.
    fn shown_muted(&self, model: &AudioModel, target: &LevelTarget) -> Option<bool> {
        self.pending_mutes
            .get(target)
            .map(|pending| pending.value)
            .or_else(|| lookup::target_muted(model, target))
    }

    /// One 2 % step from the shown level, clamped, and nothing when the
    /// clamp leaves it unchanged.
    fn nudge(
        &mut self,
        target: LevelTarget,
        direction: f32,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(base) = self.shown_level(ctx.audio().model(), &target) else {
            return Task::none();
        };
        let next = (base + direction * LEVEL_STEP).clamp(0.0, level_maximum(&target));
        if (next - base).abs() <= f32::EPSILON {
            return Task::none();
        }
        self.request_level(target, next, ctx)
    }

    fn queue_write(
        &mut self,
        dispatch: Dispatch<LevelTarget, f32>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        self.writes
            .queue(ctx.now().into(), dispatch.target, dispatch.value)
            .map_or_else(Task::none, |ready| Self::write(ready, ctx))
    }

    fn write(ready: Dispatch<LevelTarget, f32>, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let physical = match &ready.target {
            LevelTarget::Output(id) => lookup::is_physical(ctx.audio().model(), id),
            LevelTarget::Input(_) | LevelTarget::Cell { .. } => false,
        };
        rpc::level(ctx.audio().handle(), ready.target, ready.value, physical)
    }

    /// Send the inverse of
    /// the shown state and show it at once until the model agrees.
    fn toggle_mute(&mut self, target: LevelTarget, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(observed) = lookup::target_muted(ctx.audio().model(), &target) else {
            return Task::none();
        };
        let shown = self
            .pending_mutes
            .get(&target)
            .map_or(observed, |pending| pending.value);
        let requested = !shown;
        self.pending_mutes.insert(
            target.clone(), // clone: the guard keys the target the call consumes.
            PendingMute {
                value: requested,
                at: ctx.now(),
            },
        );
        self.rebuild(ctx);
        rpc::mute(ctx.audio().handle(), target, requested)
    }
}

impl Screen for AudioDesk {
    type Message = Message;

    fn update(&mut self, message: Message, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let task = self.dispatch(message, ctx);
        self.refresh_inspector_skin(ctx.skin());
        self.schedule(ctx);
        task
    }

    fn view<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        view::desk(self, ctx)
    }

    fn semantics_root(&self) -> &'static str {
        DESK_FOCUS
    }

    fn key(&mut self, route: KeyRoute, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let task = self.route(route, ctx);
        self.refresh_inspector_skin(ctx.skin());
        self.schedule(ctx);
        task
    }

    fn pointer_enter(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let first = clamp_cursor(ctx.audio().model(), (0, -1));
        self.cursor = Some(first);
        self.sync_selection(ctx);
        let target = cursor_focus(ctx.audio().model(), first).unwrap_or_else(|| focus(DESK_FOCUS));
        ctx.focus_control(target);
        measure_matrix()
    }

    fn shortcut(&mut self, action: LiveAction, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let task = match action {
            LiveAction::AudioSaveProfile => self.activate(&focus(SAVE_FOCUS), ctx),
            LiveAction::AudioSaveProfileAs => self.activate(&focus(SAVE_AS_FOCUS), ctx),
            LiveAction::AudioDeleteProfile => self.activate(&focus(DELETE_PROFILE_FOCUS), ctx),
            LiveAction::AudioOpenProfiles => {
                let target = focus(PROFILE_FOCUS);
                ctx.focus_control(target.clone()); // clone: focus and activation share the trigger.
                self.activate(&target, ctx)
            }
            LiveAction::AudioApplications => self.activate(&focus(APPLICATIONS_FOCUS), ctx),
            LiveAction::AudioAddInput => self.activate(&focus(ADD_INPUT_FOCUS), ctx),
            LiveAction::AudioAddOutput => self.activate(&focus(ADD_OUTPUT_FOCUS), ctx),
            LiveAction::AudioDrawerClearSelection => {
                self.clear_selection(ctx);
                Task::none()
            }
            _ => Task::none(),
        };
        self.schedule(ctx);
        task
    }

    fn overlay<'a>(
        &'a self,
        entry: &OverlayEntry,
        ctx: &ViewCtx<'a>,
    ) -> Option<OverlayContent<'a, Message>> {
        view::overlay(self, entry, ctx)
    }

    fn overlay_dismissed(
        &mut self,
        entry: &EntryId,
        _reason: DismissReason,
        _ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.menu.as_ref().is_some_and(|menu| &menu.entry == entry) {
            self.menu = None;
        } else if self
            .dialog
            .as_ref()
            .is_some_and(|open| &open.entry == entry)
        {
            self.menu = None;
            self.dialog = None;
        }
        Task::none()
    }
}

fn focus(id: &str) -> FocusId {
    FocusId(id.to_owned())
}

/// A matrix index as a cursor coordinate.
fn cursor_of(index: usize) -> i32 {
    i32::try_from(index).unwrap_or(i32::MAX)
}

/// Clamps the cursor: row into −1…inputs−1,
/// column into −1…outputs−1, and the corner, a label, moves to column 0.
fn clamp_cursor(model: &AudioModel, (row, column): (i32, i32)) -> (i32, i32) {
    let rows = cursor_of(model.channels.len());
    let columns = cursor_of(model.mixes.len());
    let row = row.min(rows - 1).max(-1);
    let column = column.min(columns - 1).max(-1);
    if row == -1 && column == -1 {
        (row, 0)
    } else {
        (row, column)
    }
}

/// What a cursor position selects: the
/// output header, the input header, or the cell, routed or not.
fn cursor_selection(model: &AudioModel, (row, column): (i32, i32)) -> Option<Selection> {
    let input = usize::try_from(row)
        .ok()
        .and_then(|row| lookup::input_at(model, row));
    let output = usize::try_from(column)
        .ok()
        .and_then(|column| lookup::output_at(model, column));
    match (row, column) {
        (-1, _) => output.map(|output| Selection::Output(output.id.as_str().to_owned())),
        (_, -1) => input.map(|input| Selection::Input(input.id.as_str().to_owned())),
        _ => input.zip(output).map(|(input, output)| Selection::Cell {
            input: input.id.as_str().to_owned(),
            output: output.id.as_str().to_owned(),
        }),
    }
}

/// The semantic matrix anchor for the cursor. Matrix anchors are not Tab
/// stops, but Escape restores the exact header or cell that opened the
/// inspector.
fn cursor_focus(model: &AudioModel, cursor: (i32, i32)) -> Option<FocusId> {
    let (row, column) = cursor;
    let _selection = cursor_selection(model, cursor)?;
    let target = match (row, column) {
        (-1, column) => MatrixTarget::Output(usize::try_from(column).ok()?),
        (row, -1) => MatrixTarget::Input(usize::try_from(row).ok()?),
        (row, column) => MatrixTarget::Cell {
            row: usize::try_from(row).ok()?,
            column: usize::try_from(column).ok()?,
        },
    };
    Some(MatrixFocus::new(target, MatrixPart::Cell).id(MATRIX_FOCUS_SCOPE))
}

/// What a cursor position addresses for M and Ctrl+←/→; a cell only while
/// routed.
fn cursor_target(model: &AudioModel, cursor: (i32, i32)) -> Option<LevelTarget> {
    match cursor_selection(model, cursor)? {
        Selection::Input(id) => Some(LevelTarget::Input(id)),
        Selection::Output(id) => Some(LevelTarget::Output(id)),
        Selection::Cell { input, output } => {
            lookup::is_routed(model, &input, &output).then_some(LevelTarget::Cell { input, output })
        }
    }
}

/// The matrix's laid-out size, measured from the semantic tree.
fn measure_matrix() -> Task<Message> {
    CollectSemantics::task().map(|tree: SemanticTree| {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "window sizes are bounded f32 values widened for the dump"
        )]
        let size = find_object(&tree.roots, MATRIX_FOCUS_SCOPE)
            .map(|node| Size::new(node.bounds.w as f32, node.bounds.h as f32));
        Message::MatrixMeasured(size)
    })
}

fn find_object<'t>(nodes: &'t [Node], name: &str) -> Option<&'t Node> {
    nodes.iter().find_map(|node| {
        if node.semantics.object_name.as_deref() == Some(name) {
            Some(node)
        } else {
            find_object(&node.children, name)
        }
    })
}

fn find_focus<'t>(nodes: &'t [Node], id: &FocusId) -> Option<&'t Node> {
    nodes.iter().find_map(|node| {
        if node.semantics.focus.as_ref() == Some(id) {
            Some(node)
        } else {
            find_focus(&node.children, id)
        }
    })
}

fn level_maximum(target: &LevelTarget) -> f32 {
    match target {
        LevelTarget::Cell { .. } | LevelTarget::Input(_) | LevelTarget::Output(_) => 100.0,
    }
}

const fn input_icon(icon: ChannelIcon) -> &'static str {
    match icon {
        ChannelIcon::Music => "music",
        ChannelIcon::Voice => "voice",
        ChannelIcon::Chat => "chat",
        ChannelIcon::Game => "game",
        ChannelIcon::System => "system",
        ChannelIcon::Browser => "browser",
        ChannelIcon::Media => "media",
        ChannelIcon::Call => "call",
        ChannelIcon::Stream => "stream",
        ChannelIcon::Sfx => "sfx",
        ChannelIcon::Alerts => "alerts",
        ChannelIcon::General => "general",
        ChannelIcon::Letter => "letter",
    }
}

const fn output_icon(icon: DeviceIcon) -> &'static str {
    match icon {
        DeviceIcon::Speaker => "speaker",
        DeviceIcon::SpeakersStereo => "speakers-stereo",
        DeviceIcon::Headphones => "headphones",
        DeviceIcon::Headset => "headset",
        DeviceIcon::Microphone => "microphone",
        DeviceIcon::Earbuds => "earbuds",
        DeviceIcon::Interface => "interface",
        DeviceIcon::Display => "display",
        DeviceIcon::Bluetooth => "bluetooth",
        DeviceIcon::Webcam => "webcam",
        DeviceIcon::Phone => "phone",
        DeviceIcon::Line => "line",
        DeviceIcon::Capture => "capture",
        DeviceIcon::Virtual => "virtual",
        DeviceIcon::Letter => "letter",
    }
}

#[cfg(test)]
mod impl_tests;
