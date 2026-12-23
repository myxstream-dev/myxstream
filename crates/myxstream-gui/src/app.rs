//! The iced application: the root model, `update`, `view` and
//! `subscription`.
//!
//! The root owns what every screen shares: the workspace and the
//! responsive layout, the skin tokens and themed logo, the motion
//! preference, the focus, overlay, shortcut, toast and drag models, the
//! presentation preferences, the platform seams and the daemon links. Each
//! screen lives in a slot (`crate::screens`) and reaches the root models
//! through [`RootCtx`] (update) and [`ViewCtx`] (view).

//!
//! Module map: `state` owns shared data; `dispatch` handles root events; `input` routes keys and accessibility;
//! `screens` calls screen slots; `overlays` owns focus and lifecycle; `instrumentation` serves captures;
//! `view` composes the root; `subscriptions` reports external event interests.
//! `focus_reveal` holds scroll measurement and reveal of focused semantic controls.

mod focus_reveal;

use focus_reveal::focus_reveal_task;
#[cfg(test)]
use focus_reveal::{ScrollMeasure, focus_reveal_bounds};

mod daemons;
mod layout;
pub(crate) mod overlay_host;
mod root_widget;
mod scope_stream;
mod semantics;
mod shutdown;

use std::any::Any;
use std::cell::RefCell;
use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::advanced::widget::operation::scrollable::AbsoluteOffset;
use iced::advanced::widget::operation::{Focusable, Outcome, Scrollable, TextInput, focusable};
use iced::advanced::widget::{Id, Operation};
use iced::keyboard::{self, Key, Modifiers, key::Named, key::Physical};
use iced::widget::{Space, stack};
use iced::{
    Element, Event, Length, Point, Rectangle, Size, Subscription, Task, Theme, event, window,
};
use myxstream_artwork::DeckTheme;
use myxstream_core::roots::Roots;
use myxstream_core::skin::{Color as SkinColor, IconRef, IconSet, Tokens};
use myxstream_ipc::dto::deck::common::DeviceId;
use myxstream_ipc::dto::deck::sound::{
    ReducedMotionParams, SetReducedMotion, SoundId, SoundParams, SystemCue,
};
use myxstream_store::app_settings::{PresentationSettings, WindowMode};
use myxstream_widgets::deck::{DeckDragGhost, GhostKind};
use myxstream_widgets::drag::{DragKind, DragSource, DragState};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::icons::{BundledIcons, IconProvider};
use myxstream_widgets::om::{OmWindowFrame, OmWindowSurface};
use myxstream_widgets::semantics::{
    Bounds as SemanticBounds, Node as SemanticNode, Role, SemanticTree, SemanticWidget, Semantics,
    SemanticsOp,
};
use myxstream_widgets::theme::{Motion, Skin};

use daemons::AudioOutcome;
pub use daemons::{AudioLinkState, DeckLinkState, LinkEvent};
pub use layout::{Layout, Workspace};
pub use root_widget::RootFrame;
pub use semantics::{CollectSemantics, TextEntryFocus};
pub use shutdown::QuitSignal;

use crate::inspector::{self, EditorHostState};
use crate::links::audio::AudioEvent;
use crate::links::deck::DeckEvent;
use crate::links::{Links, scratch};
use crate::models::deck_display_name::deck_display_name;
use crate::models::drag_host::{DragCancelled, DragHost, DragPresentation};
use crate::models::focus::{ArrowOutcome, FocusChange, FocusModel};
use crate::models::overlay::{
    Closed, DismissReason, Dismissal, EntryId, OverlayEntry, OverlayStack, RestorePlan,
};
use crate::models::shortcuts::{
    KeyChord, LiveAction, ScreenShortcutState, ShortcutContext, ShortcutTable,
};
use crate::models::toasts::{Severity, Toasts};
use crate::platform::Platform;
use crate::platform::a11y;
use crate::platform::files::FileDialogKind;
use crate::platform::placement::{
    CONFIRM_DELAY, FullSize, OPEN_FULL_REQUEST, REMEMBER_DEBOUNCE, RESTORE_DELAY, WIDE_MINIMUM,
};
use crate::platform::prefs::{self, Prefs, PresentationChange};
use crate::platform::skin::{Logo, SkinSubscription, SkinUpdate};
use crate::platform::virtual_deck::{self, SurfaceStatus};
use crate::screens::shell::{self, Desks, FooterState, Shell, banner};
use crate::screens::{
    ActivationKey, AudioMessage, AudioSlot, ControlMessage, ControlSlot, Direction, EditorEvent,
    EditorMessage, EditorSelection, EditorSlot, KeyRoute, OverlayContent, Placement, Screen,
    ScreenDue, ScreenKey, Screens, SettingsMessage, SettingsSlot, ShellMessage, ShellSlot,
    control_desk::{ContainerDragIcon, ControlTimer, EditorFlushResult},
};
use crate::vm::LinksConnected;
use crate::vm::control::ActionTab;
use overlay_host::{Blocker, Disabled, EntryFrame, Inert};

/// The window title.
pub const TITLE: &str = "myXstream";
/// The Wayland app-id and X11 class.
pub const APP_ID: &str = "app.myxstream";
/// The default window size.
pub const DEFAULT_SIZE: Size = Size::new(1400.0, 900.0);
/// The measured working minimum, also the client's floating limit.
pub const MIN_SIZE: Size = Size::new(860.0, 672.0);
/// The longest the orderly quit waits for the links (and the inspector)
/// to close.
pub const SHUTDOWN_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
/// A widget operation normally answers in the same iced turn. Bound it so a
/// missing operation result cannot wedge the whole key queue.
const KEY_FOCUS_TIMEOUT: Duration = Duration::from_millis(50);

/// The window settings. A close request runs the orderly
/// quit instead of exiting at once.
#[must_use]
pub fn window_settings() -> window::Settings {
    window::Settings {
        size: DEFAULT_SIZE,
        min_size: Some(MIN_SIZE),
        transparent: true,
        exit_on_close_request: false,
        platform_specific: window::settings::PlatformSpecific {
            application_id: APP_ID.to_owned(),
            ..window::settings::PlatformSpecific::default()
        },
        ..window::Settings::default()
    }
}

/// Where "now" comes from: the system clock, or a test's manual clock
/// whose timers fire only when the test ticks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Clock {
    System,
    Manual(Instant),
}

/// Everything the application starts with.
#[derive(Debug)]
pub struct Boot {
    pub platform: Platform,
    pub links: Box<dyn Links>,
    /// The XDG roots; `None` when unresolved (no home), which disables the
    /// preference writes and the hand-off poll.
    pub roots: Option<Arc<Roots>>,
    pub prefs: Prefs,
    pub tokens: Arc<Tokens>,
    pub logo: Logo,
    /// The theme the window follows from its first read
    /// ([`SkinSubscription::first_read`]); `None` follows no theme changes
    /// (no roots, tests).
    pub skin: Option<SkinSubscription>,
    pub clock: Clock,
    #[cfg(feature = "instrument")]
    pub instrument: Option<crate::instrument::Instrument>,
}

/// Root and screen messages.
#[derive(Clone, Debug)]
pub enum Message {
    /// The window mapped.
    WindowOpened(window::Id),
    /// The window's logical size changed.
    WindowResized(Size),
    /// The window's scale factor (`devicePixelRatio`).
    ScaleFactor(f32),
    /// The window gained (`true`) or lost keyboard focus.
    WindowFocus(bool),
    /// The answer to `window::is_minimized`, asked on focus loss (`None`:
    /// the platform cannot tell).
    WindowMinimized(Option<bool>),
    /// The compositor asked the window to close.
    CloseRequested,
    /// A pointer button went down anywhere: rings hide.
    PointerPressed,
    /// A pointer click focused the semantic control under its release.
    PointerFocused(FocusId),
    /// A key event no widget captured (`keyboard::listen`).
    Key(keyboard::Event),
    /// The focus check for the oldest pending key press answered: whether
    /// a text entry holds iced's focus. The
    /// press it resolves is the head of the queue, never carried here, so
    /// presses resolve in arrival order.
    KeyResolved {
        generation: u64,
        text_entry_focused: bool,
    },
    /// Return/Enter was resolved against the current semantic tree because
    /// the visible screen has declared a default action.
    ActivationResolved {
        key: ActivationKey,
        tree: SemanticTree,
    },
    /// Tab / Shift+Tab with the current semantic tree.
    FocusTab {
        backwards: bool,
        tree: SemanticTree,
    },
    /// The turn after an overlay closed: restore its opener.
    FocusRestore {
        plan: RestorePlan,
        tree: SemanticTree,
    },
    /// The turn after a desk switch: the shown desk's remembered control,
    /// or its focus anchor, checked against the tree (03b review, desk
    /// focus items 1 and 3).
    DeskFocusRestore {
        desk: Workspace,
        tree: SemanticTree,
    },
    /// A newly opened dialogue takes its initial focus.
    FocusFirst {
        entry: EntryId,
        tree: SemanticTree,
    },
    /// Widening showed a suspended entry again as the top one: it takes
    /// its initial focus unless focus is already inside it.
    FocusReturned {
        entry: EntryId,
        tree: SemanticTree,
    },
    /// A click on the blocked background.
    OverlayOutside,
    /// One or more timers are due.
    Due(Instant),
    /// The skin source reported a change the window applies.
    SkinChanged(SkinUpdate),
    /// The remembered mode was restored (or not) 250 ms after start.
    PlacementRestored,
    /// The compositor reported the window mode to remember.
    ModeRemembered(Option<WindowMode>),
    /// The compositor answered an "Open full" request.
    OpenFullResult {
        accepted: bool,
        target: FullSize,
    },
    /// The compositor answered the recovery view's restore request.
    RestoreWindowResult {
        accepted: bool,
        target: FullSize,
    },
    /// The window size after the toolkit fallback resize.
    FallbackSize {
        size: Size,
        target: FullSize,
    },
    /// A preference write finished.
    PreferenceWritten(Result<(), String>),
    /// The clipboard holds an image (re-evaluated on focus-in).
    ClipboardImage(bool),
    /// The shared on-screen deck status poll answered for one virtual deck,
    /// with the instant its observation started; the Control Desk toolbar
    /// and Settings both follow it.
    VirtualSurfaceObserved(DeviceId, Instant, SurfaceStatus),
    /// A native file chooser finished.
    FileChosen {
        owner: ScreenKey,
        entry: Option<EntryId>,
        kind: FileDialogKind,
        path: Option<PathBuf>,
        /// The chooser failed: the portal refused or answered with a
        /// non-local URI (not a cancellation).
        refused: bool,
    },
    /// An event of the audio link.
    AudioLink(LinkEvent<AudioEvent>),
    /// An event of the deck link.
    DeckLink(LinkEvent<DeckEvent>),
    /// The audio link's error text changed (`audio.errorChanged`): a call
    /// failed (screens send `links::audio_error_text`), or the link became
    /// unavailable or synchronised.
    AudioError(String),
    /// A change to the Scope stream's subscription and selection finished;
    /// a failure is logged only.
    ScopeSynced(myxstream_ipc::client::Generation, Result<(), String>),
    /// A window-wide message from any surface. The shell owns its only view.
    Notification {
        source: String,
        title: String,
        text: String,
        severity: Severity,
        persistent: bool,
    },
    /// The best-effort System-channel error-toast cue finished; failures are silent.
    ToastCueFinished,
    /// The best-effort deck Trigger motion preference finished.
    DeckMotionSynced,
    /// The audio link connected or disconnected.
    AudioConnection(bool),
    /// SIGTERM or SIGINT.
    Signal(QuitSignal),
    /// The shutdown's window mode was read.
    ShutdownRemembered(Option<WindowMode>),
    /// The shutdown's preference write finished.
    ShutdownPersisted,
    /// The accessibility worker started, assistive technology started or
    /// stopped listening, or it asked for an action.
    A11y(a11y::Event),
    /// The semantic tree collected for the accessibility adapter.
    A11yTree(SemanticTree),
    /// Semantic bounds collected after a view-changing update for drag hit tests.
    DropTargets(SemanticTree),
    /// The tree read for a focused editor control's accessible name, which
    /// the Control footer shows.
    FocusLabel(SemanticTree),
    /// Speak `text` once in the live region (the shell's banner, a screen's
    /// `announce`); an empty text clears the region.
    Announce(String),
    /// The Property Inspector actor's events.
    Inspector(inspector::Event),
    Shell(ShellMessage),
    Audio(AudioMessage),
    Control(ControlMessage),
    Editor(EditorMessage),
    Settings(SettingsMessage),
    #[cfg(feature = "instrument")]
    Instrument(crate::instrument::Event),
    /// Input from test probe content ([`ViewProbe`]); recorded only.
    #[cfg(any(test, feature = "test-support"))]
    Probe(String),
    /// A live-configuration request from test probe content, handled as
    /// [`RootCtx::live_configuration`] handles a screen's.
    #[cfg(any(test, feature = "test-support"))]
    ProbeInspector(inspector::Request),
}

/// Test content for the root's body and overlay host, standing in for the
/// screens of later units (test support only; never in a product build).
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug, Default)]
pub struct ViewProbe {
    /// Drawn as the body.
    pub body: Option<for<'a> fn(&ViewCtx<'a>) -> Element<'a, Message>>,
    /// The content of every open overlay entry.
    pub overlay: Option<for<'a> fn(&OverlayEntry, &ViewCtx<'a>) -> OverlayContent<'a, Message>>,
}

/// The process lifecycle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Lifecycle {
    Running,
    ShuttingDown,
}

/// The on-screen deck status cadence:
/// Settings and the Control Desk toolbar share this one poll.
const VIRTUAL_SURFACE_POLL: Duration = Duration::from_secs(5);

/// A timer the root keeps.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Due {
    /// Restore the remembered window mode (250 ms after the first map).
    PlacementRestore,
    /// Remember the window mode (350 ms after the last resize).
    PlacementRemember,
    /// Check an "Open full" request (180 ms after it was sent).
    OpenFullConfirm(FullSize),
    /// Hide the audio error toast (6 s).
    ToastExpire,
    /// Collect the semantic tree for the accessibility adapter (the 50 ms
    /// cap).
    A11yCollect,
    /// A text-focus widget operation did not answer in its bounded turn.
    KeyFocusTimeout(u64),
    /// Debounced control-editor write; owned by the root clock so headless
    /// tests advance it deterministically.
    EditorCommit(u64),
    /// Debounced control-editor preview.
    EditorPreview(u64),
    /// A Control Desk deadline; each kind replaces only its own deadline.
    Control(ControlTimer),
    /// The Audio Desk's next deadline (level flush and write spacing, the
    /// echo and mute guards, the meter presentation): one timer the desk
    /// re-arms at its earliest need, so headless tests drive it with
    /// `run_tick`.
    AudioTick,
    /// The Property Inspector's one registration deadline for host session
    /// `attempt`.
    InspectorDeadline(u64),
    /// The one on-screen deck status poll ([`VIRTUAL_SURFACE_POLL`]).
    VirtualSurfacePoll,
    /// A deadline owned by a registered screen.
    Screen(ScreenKey, ScreenDue),
}

#[derive(Debug)]
struct Deadline {
    at: Instant,
    due: Due,
    wake: Option<iced::task::Handle>,
}

impl Drop for Deadline {
    fn drop(&mut self) {
        if let Some(wake) = &self.wake {
            wake.abort();
        }
    }
}

impl Due {
    /// Timers of one kind replace each other. The Audio Desk always asks
    /// for its earliest need, so its one timer replaces the last.
    fn same_kind(self, other: Self) -> bool {
        match (self, other) {
            (Self::Screen(left_screen, left), Self::Screen(right_screen, right)) => {
                left_screen == right_screen && left == right
            }
            (Self::PlacementRestore, Self::PlacementRestore)
            | (Self::PlacementRemember, Self::PlacementRemember)
            | (Self::OpenFullConfirm(_), Self::OpenFullConfirm(_))
            | (Self::ToastExpire, Self::ToastExpire)
            | (Self::A11yCollect, Self::A11yCollect)
            | (Self::KeyFocusTimeout(_), Self::KeyFocusTimeout(_))
            | (Self::EditorCommit(_), Self::EditorCommit(_))
            | (Self::EditorPreview(_), Self::EditorPreview(_))
            | (Self::Control(ControlTimer::Preview), Self::Control(ControlTimer::Preview))
            | (Self::Control(ControlTimer::Notice), Self::Control(ControlTimer::Notice))
            | (
                Self::Control(ControlTimer::SaveAsNotice),
                Self::Control(ControlTimer::SaveAsNotice),
            )
            | (Self::Control(ControlTimer::Hold), Self::Control(ControlTimer::Hold))
            | (Self::Control(ControlTimer::Assign), Self::Control(ControlTimer::Assign))
            | (Self::Control(ControlTimer::SetupReady), Self::Control(ControlTimer::SetupReady))
            | (Self::Control(ControlTimer::FaceReady), Self::Control(ControlTimer::FaceReady))
            | (Self::Control(ControlTimer::DeckSwitch), Self::Control(ControlTimer::DeckSwitch))
            | (Self::Control(ControlTimer::ThemeFrame), Self::Control(ControlTimer::ThemeFrame))
            | (
                Self::Control(ControlTimer::CarryExpiry),
                Self::Control(ControlTimer::CarryExpiry),
            )
            | (
                Self::Control(ControlTimer::SetupArmRetry),
                Self::Control(ControlTimer::SetupArmRetry),
            )
            | (
                Self::Control(ControlTimer::CarouselRasterRetry),
                Self::Control(ControlTimer::CarouselRasterRetry),
            )
            | (
                Self::Control(ControlTimer::NewTileRing),
                Self::Control(ControlTimer::NewTileRing),
            )
            | (Self::AudioTick, Self::AudioTick)
            | (Self::InspectorDeadline(_), Self::InspectorDeadline(_))
            | (Self::VirtualSurfacePoll, Self::VirtualSurfacePoll) => true,
            _ => false,
        }
    }
}

/// What a screen asked the root for during its update.
#[derive(Debug)]
enum RootRequest {
    SelectWorkspace(Workspace),
    ShowAudioTarget {
        channel_id: Option<String>,
        mix_id: Option<String>,
    },
    OpenFullWindow,
    RestoreWindow,
    CloseOverlay {
        entry: EntryId,
        restore_focus: bool,
        focus_revision: u64,
    },
    FocusFirst(EntryId),
    FocusTextInput(FocusId),
    FocusControl(FocusId),
    /// Turn the docked editor to its tab named `appearance` or `action`.
    EditorTab(String),
    RevealFocusedSelection(FocusId),
    ChooseFile {
        owner: ScreenKey,
        entry: Option<EntryId>,
        kind: FileDialogKind,
    },
    SetPreference(PresentationChange),
    RefreshClipboard,
    Announce(String),
    ScheduleEditorCommit {
        at: Instant,
        generation: u64,
    },
    ScheduleEditorPreview {
        at: Instant,
        generation: u64,
    },
    ScheduleControl {
        at: Instant,
        timer: ControlTimer,
    },
    CancelControl(ControlTimer),
    /// Arm (`Some`) or cancel (`None`) the Audio Desk's timer.
    ScheduleAudioTick(Option<Instant>),
    /// A screen's call failed: `audio.errorChanged` with this text.
    AudioError(String),
    Notification {
        source: String,
        title: String,
        text: String,
        severity: Severity,
        persistent: bool,
    },
    Inspector(inspector::Request),
    Schedule(Instant, ScreenKey, ScreenDue),
    /// Open B10 Diagnostics above `owner` (the hosting entry of the Devices
    /// form that asked: the Settings sheet or a Control Desk device sheet).
    OpenDiagnostics(EntryId),
    /// Settings → Deck Devices' **Add as new deck**: the
    /// Control Desk sets this deck up through its captured-press route.
    AddAsNewDeck(DeviceId),
    /// Settings owns this reset, so Control opens its target's chooser even
    /// when another deck supplies the visible workbench.
    SettingsResetStarted(DeviceId),
    SettingsResetFailed(DeviceId),
    /// Open Settings on Deck Profiles.
    OpenProfilesScreen {
        device: Option<DeviceId>,
        profile: Option<myxstream_ipc::types::Id>,
        opener: Option<FocusId>,
    },
}

/// Return/Enter fallbacks declared by screens. A declaration is inert while
/// its screen is hidden or an overlay blocks the workspace.
#[derive(Debug, Default)]
struct ScreenDefaultActions {
    shell: Option<FocusId>,
    audio: Option<FocusId>,
    control: Option<FocusId>,
    editor: Option<FocusId>,
    settings: Option<FocusId>,
}

impl ScreenDefaultActions {
    fn slot(&self, screen: ScreenKey) -> Option<&FocusId> {
        match screen {
            ScreenKey::Shell => self.shell.as_ref(),
            ScreenKey::Audio => self.audio.as_ref(),
            ScreenKey::Control => self.control.as_ref(),
            ScreenKey::Editor => self.editor.as_ref(),
            ScreenKey::Settings => self.settings.as_ref(),
        }
    }

    fn slot_mut(&mut self, screen: ScreenKey) -> &mut Option<FocusId> {
        match screen {
            ScreenKey::Shell => &mut self.shell,
            ScreenKey::Audio => &mut self.audio,
            ScreenKey::Control => &mut self.control,
            ScreenKey::Editor => &mut self.editor,
            ScreenKey::Settings => &mut self.settings,
        }
    }

    fn set(&mut self, screen: ScreenKey, target: Option<FocusId>) {
        *self.slot_mut(screen) = target;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InspectorContext {
    OtherDesk,
    Editor,
    ActionsPanel,
    Overlay,
}

/// The root model.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent root flags: text focus, link state, clipboard, polls in flight, tracking"
)]
#[derive(Debug)]
pub struct App {
    workspace: Workspace,
    layout: Layout,
    window: Option<window::Id>,
    window_size: Size,
    scale_factor: f32,
    /// The skin every view reads: tokens, roles, the motion
    /// preference, the iced theme and the style functions.
    skin: Skin,
    logo: Logo,
    /// The skin's deck projection: the deck theme slug and the
    /// live art palette the Settings poster previews retint to.
    deck_art: Arc<DeckTheme>,
    focus: FocusModel,
    modifiers: keyboard::Modifiers,
    /// The focused control is an iced text input with iced's own focus.
    text_input_focused: bool,
    overlays: OverlayStack,
    /// Native choosers launched by the app, including ones without a stack entry.
    file_dialogs_open: usize,
    shortcuts: ShortcutTable,
    /// Key presses waiting for their focus check, oldest first.
    pending_keys: VecDeque<keyboard::Event>,
    /// The generation of the head's running focus check.
    key_check_in_flight: Option<u64>,
    /// Monotonic identity for focus checks, so a late answer cannot resolve
    /// a newer queued key.
    key_check_generation: u64,
    toasts: Toasts,
    audio_connected: bool,
    audio: AudioLinkState,
    deck: DeckLinkState,
    /// The Property Inspector actor's inputs (its subscription).
    inspector_spec: inspector::Spec,
    /// Its handle, once the actor runs ([`inspector::Event::Started`]).
    inspector: Option<inspector::Handle>,
    inspector_context: InspectorContext,
    inspector_state: EditorHostState,
    inspector_refusal: Option<String>,
    #[cfg(any(test, feature = "test-support"))]
    inspector_requests: Vec<inspector::Request>,
    drag: DragHost,
    drag_icons: BundledIcons,
    prefs: Prefs,
    platform: Platform,
    links: Box<dyn Links>,
    roots: Option<Arc<Roots>>,
    /// The theme the window follows (its subscription), if any.
    skin_follow: Option<SkinSubscription>,
    clipboard_has_image: bool,
    placement_tracking: bool,
    deadlines: Vec<Deadline>,
    /// The virtual decks whose poll observation is unanswered: a slow seam
    /// is never asked again before it answers.
    virtual_surface_polls: BTreeSet<DeviceId>,
    /// The Audio Desk's Scope stream state.
    scope_stream: scope_stream::ScopeStream,
    /// iced reported the window minimised or zero-sized; the Scope stream
    /// stops until it is restored.
    window_hidden: bool,
    clock: Clock,
    lifecycle: Lifecycle,
    screens: Screens,
    /// Whether the Control Desk, rather than a standalone harness/host, owns
    /// the registered editor's current selection.
    control_editor_owned: bool,
    /// The editor notice last announced to the root toast model. A standing
    /// save error stays in the footer without being re-announced after its
    /// toast expires.
    editor_notice: Option<(String, Severity, bool)>,
    screen_shortcuts: ScreenShortcutState,
    /// Screen-declared Return/Enter fallbacks for an unfocused or
    /// non-activating semantic node.
    default_actions: ScreenDefaultActions,
    /// What the desks report to the shell's footer.
    footer: FooterState,
    /// Each desk's focused control while it is hidden.
    desk_focus: DeskFocus,
    /// The desk shown when the desks were first switched under a blocking
    /// overlay: its opener belongs to that desk (desk focus item 2).
    overlay_desk: Option<Workspace>,
    /// The accessibility adapter.
    a11y: a11y::Adapter,
    #[cfg(feature = "instrument")]
    instrument: Option<crate::instrument::Instrument>,
    #[cfg(any(test, feature = "test-support"))]
    probe: ViewProbe,
    /// Test content standing in for the Control Desk's control editor.
    #[cfg(any(test, feature = "test-support"))]
    control_probe: Option<for<'a> fn(&ViewCtx<'a>) -> Element<'a, Message>>,
    /// The live shortcuts that fired, in order (tests).
    #[cfg(any(test, feature = "test-support"))]
    fired: Vec<LiveAction>,
    /// The key routes handed to the screens, in order (tests).
    #[cfg(any(test, feature = "test-support"))]
    routed: Vec<KeyRoute>,
    /// The probe messages received, in order (tests).
    #[cfg(any(test, feature = "test-support"))]
    probe_inputs: Vec<String>,
}

mod dispatch;
mod input;
mod instrumentation;
mod overlays;
mod screens;
mod state;
mod subscriptions;
mod view;
/// The Control Desk's animation frames.
pub(crate) fn control_frames() -> Subscription<Message> {
    window::frames().map(|now| Message::Control(ControlMessage::Tick(now)))
}

/// A `DragMoved` event never changes layout: it only relocates the ghost
/// against the already collected semantic bounds. Recollect after every other interface-changing message
/// (notably drag start, page hold/navigation and resize), avoiding a full
/// semantic-tree walk on every pointer frame under the 20 ms
/// frame budget.
fn drop_targets_may_change(message: &Message) -> bool {
    !matches!(
        message,
        Message::Control(
            ControlMessage::Key(_, myxstream_widgets::deck::DeckKeyEvent::DragMoved { .. },)
                | ControlMessage::Strip(myxstream_widgets::deck::StripEvent::DragMoved { .. })
                | ControlMessage::ActionTree(myxstream_widgets::deck::TreeEvent::DragMoved { .. },)
                | ControlMessage::Carousel(myxstream_widgets::deck::CarouselEvent::DragMoved(_),)
                | ControlMessage::PointerMoved(_),
        )
    )
}

/// Whether `message` can change what the window shows, and so the
/// accessibility tree. The adapter's own messages and the bare poll ticks
/// (their results are messages of their own) cannot.
fn changes_interface(message: &Message) -> bool {
    !matches!(
        message,
        Message::A11y(a11y::Event::Ready(_) | a11y::Event::Active(_))
            | Message::A11yTree(_)
            | Message::DropTargets(_)
            | Message::Announce(_)
    )
}

/// Messages that reset the instrument capture's two-poll queue barrier.
/// Continuous meter delivery/presentation and housekeeping polls are modelled
/// separately and must not make a structurally settled GUI wait forever.
#[cfg(feature = "instrument")]
fn capture_activity(message: &Message) -> bool {
    !matches!(
        message,
        Message::Instrument(_)
            | Message::AudioLink(_)
            | Message::DeckLink(_)
            | Message::Audio(AudioMessage::MeterFrame | AudioMessage::Tick)
            | Message::Due(_)
            | Message::A11y(_)
            | Message::A11yTree(_)
            | Message::DropTargets(_)
            | Message::Announce(_)
            | Message::VirtualSurfaceObserved(..)
    )
}

/// Collects the semantic tree for the accessibility adapter.
fn collect_for_a11y() -> Task<Message> {
    CollectSemantics::task().map(Message::A11yTree)
}

/// What the accessibility adapter reads besides the tree.
fn a11y_view<'a>(
    focus: &'a FocusModel,
    overlays: &'a OverlayStack,
    scale_factor: f32,
) -> a11y::View<'a> {
    a11y::View {
        title: TITLE,
        focused: focus.focused(),
        overlays,
        scale_factor,
        reachable: FocusModel::reachable_roots(overlays),
    }
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the signature `event::listen_with` requires"
)]
fn pointer_pressed(event: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    pointer_listener(&event)
}

/// The root's pointer listener: any press (the focus model's pointer
/// modality), and a left release, which ends a Control Desk drag wherever
/// it lands (a source key can leave the tree after hold-to-page; brief
/// lead addition, 02d build).
pub(crate) const fn pointer_listener(event: &Event) -> Option<Message> {
    match event {
        Event::Mouse(iced::mouse::Event::ButtonPressed(_)) => Some(Message::PointerPressed),
        Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => {
            Some(Message::Control(ControlMessage::PointerReleased))
        }
        _ => None,
    }
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the signature `event::listen_with` requires"
)]
pub(crate) fn pointer_moved(
    event: Event,
    _status: event::Status,
    _window: window::Id,
) -> Option<Message> {
    pointer_motion(&event)
}

/// The drag's motion listener, subscribed only while a Control Desk drag
/// is live ([`App::wants_pointer_motion`]): the pointer anywhere in the
/// window, so a drag follows it where no widget reports it.
pub(crate) const fn pointer_motion(event: &Event) -> Option<Message> {
    match event {
        Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
            Some(Message::Control(ControlMessage::PointerMoved(*position)))
        }
        _ => None,
    }
}

/// A window size in logical pixels (at most 4096 here) as iced's `f32`.
fn px(value: u32) -> f32 {
    f32::from(u16::try_from(value).unwrap_or(u16::MAX))
}

/// A logical length rounded to whole pixels, as a toolkit reports `width()`.
#[cfg(any(test, feature = "instrument", feature = "test-support"))]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to 0..=u32::MAX in f64 before the cast"
)]
pub(crate) fn logical_px(value: f32) -> u32 {
    f64::from(value).round().clamp(0.0, f64::from(u32::MAX)) as u32
}

/// Runs blocking work on tokio's blocking pool; `None`
/// only if the worker stopped.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    match tokio::task::spawn_blocking(work).await {
        Ok(value) => Some(value),
        Err(error) => {
            tracing::error!(%error, "blocking worker stopped");
            None
        }
    }
}

fn semantic<'a>(
    component_type: &'static str,
    object_name: &str,
    role: Role,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    let mut semantics = Semantics::new(component_type, role);
    semantics.object_name = Some(object_name.to_owned());
    SemanticWidget::new(semantics, content).into()
}

/// One entry in the overlay host: its backdrop (drawn only), then its frame
/// at its placement. The top entry's frame is opaque to the pointer; an
/// entry below it is disabled as a whole (`enabled: opened && _hostTop`),
/// so a click on it reaches the blocker.
fn place_entry(content: OverlayContent<'_, Message>, top: bool) -> Element<'_, Message> {
    let OverlayContent {
        frame,
        placement,
        backdrop,
    } = content;
    let frame: Element<'_, Message> = if top {
        EntryFrame::new(frame).into()
    } else {
        frame
    };
    let placed: Element<'_, Message> = match placement {
        Placement::Centered => iced::widget::center(frame).into(),
        Placement::At(point) => iced::widget::pin(frame).position(point).into(),
    };
    let entry: Element<'_, Message> = match backdrop {
        Some(backdrop) => stack![Inert::new(backdrop), placed].into(),
        None => placed,
    };
    if top {
        entry
    } else {
        Disabled::new(entry).into()
    }
}

/// Whether a link event is a `meter.frame` (realtime, topic `meters`).
fn is_meter_frame(event: &AudioEvent) -> bool {
    use myxstream_ipc::dto::audio::notifications::AudioNotification as N;
    matches!(
        event,
        AudioEvent::Notification(notification)
            if matches!(**notification, N::MeterFrame(_) | N::MeterScope(_))
    )
}

/// Each desk's remembered focus while hidden: the control and whether it
/// is an iced text input.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct DeskFocus {
    audio: Option<(FocusId, bool)>,
    control: Option<(FocusId, bool)>,
}

impl DeskFocus {
    fn slot(&mut self, desk: Workspace) -> &mut Option<(FocusId, bool)> {
        match desk {
            Workspace::Audio => &mut self.audio,
            Workspace::Control => &mut self.control,
        }
    }

    fn set(&mut self, desk: Workspace, focus: Option<(FocusId, bool)>) {
        *self.slot(desk) = focus;
    }

    fn take(&mut self, desk: Workspace) -> Option<(FocusId, bool)> {
        self.slot(desk).take()
    }
}

/// Where focus goes on a desk with no usable remembered control, in order
/// the Audio Desk's body and the Control Desk's canvas, else its focus
/// scope.
fn desk_focus_anchors(desk: Workspace) -> &'static [&'static str] {
    match desk {
        Workspace::Audio => &[shell::ids::AUDIO_DESK],
        Workspace::Control => &crate::screens::control_desk::FOCUS_ANCHORS,
    }
}

/// The node carrying `id`, when it and every ancestor are visible and
/// enabled.
fn usable_node<'t>(
    nodes: &'t [myxstream_widgets::semantics::Node],
    id: &FocusId,
) -> Option<&'t myxstream_widgets::semantics::Node> {
    nodes.iter().find_map(|node| {
        if !node.semantics.state.visible || !node.semantics.state.enabled {
            return None;
        }
        if node.semantics.focus.as_ref() == Some(id) {
            return Some(node);
        }
        usable_node(&node.children, id)
    })
}

/// Which screens' overlay entries the host can draw: the registered ones.
#[expect(clippy::struct_excessive_bools, reason = "one flag per screen slot")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct OverlayOwners {
    shell: bool,
    audio: bool,
    control: bool,
    editor: bool,
    settings: bool,
}

impl OverlayOwners {
    /// Every owner (the test probe stands in for unregistered screens).
    #[cfg(any(test, feature = "test-support"))]
    const ALL: Self = Self {
        shell: true,
        audio: true,
        control: true,
        editor: true,
        settings: true,
    };

    const fn of(screens: &Screens) -> Self {
        Self {
            shell: screens.is_registered(ScreenKey::Shell),
            audio: screens.is_registered(ScreenKey::Audio),
            control: screens.is_registered(ScreenKey::Control),
            editor: screens.is_registered(ScreenKey::Editor),
            settings: screens.is_registered(ScreenKey::Settings),
        }
    }

    const fn allows(self, owner: ScreenKey) -> bool {
        match owner {
            ScreenKey::Shell => self.shell,
            ScreenKey::Audio => self.audio,
            ScreenKey::Control => self.control,
            ScreenKey::Editor => self.editor,
            ScreenKey::Settings => self.settings,
        }
    }
}

/// The root models a screen's `update` reaches.
#[derive(Debug)]
pub struct RootCtx<'a> {
    screen: ScreenKey,
    owners: OverlayOwners,
    workspace: Workspace,
    layout: Layout,
    window_size: Size,
    scale_factor: f32,
    now: Instant,
    modifiers: keyboard::Modifiers,
    audio_connected: bool,
    focused_editor_draft: bool,
    skin: &'a Skin,
    deck_art: &'a DeckTheme,
    focus: &'a mut FocusModel,
    overlays: &'a mut OverlayStack,
    toasts: &'a mut Toasts,
    drag: &'a mut DragHost,
    audio: &'a mut AudioLinkState,
    deck: &'a mut DeckLinkState,
    shortcuts: &'a mut ScreenShortcutState,
    default_actions: &'a mut ScreenDefaultActions,
    footer: &'a mut FooterState,
    prefs: &'a PresentationSettings,
    platform: &'a Platform,
    roots: Option<&'a Roots>,
    inspector: EditorHostState,
    requests: Vec<RootRequest>,
}

impl RootCtx<'_> {
    #[must_use]
    pub const fn workspace(&self) -> Workspace {
        self.workspace
    }

    #[must_use]
    pub const fn layout(&self) -> Layout {
        self.layout
    }

    #[must_use]
    pub const fn window_size(&self) -> Size {
        self.window_size
    }

    /// The window's logical-to-physical pixel scale.
    #[must_use]
    pub const fn scale_factor(&self) -> f32 {
        self.scale_factor
    }

    #[must_use]
    pub const fn now(&self) -> Instant {
        self.now
    }

    #[must_use]
    pub const fn modifiers(&self) -> keyboard::Modifiers {
        self.modifiers
    }

    /// Whether the audio link is connected (`audio.connected`): an RPC
    /// error does not change it (audio Q-A3).
    #[must_use]
    pub const fn audio_connected(&self) -> bool {
        self.audio_connected
    }

    /// The skin: the only look source (screens never style).
    #[must_use]
    pub const fn skin(&self) -> &Skin {
        self.skin
    }

    #[must_use]
    pub const fn prefs(&self) -> &PresentationSettings {
        self.prefs
    }

    #[must_use]
    pub const fn platform(&self) -> &Platform {
        self.platform
    }

    /// Resolved private roots used by screen-owned scratch staging.
    #[must_use]
    pub const fn roots(&self) -> Option<&Roots> {
        self.roots
    }

    /// The skin's deck projection: the deck theme slug and the live art
    /// palette.
    #[must_use]
    pub const fn deck_art(&self) -> &DeckTheme {
        self.deck_art
    }

    pub fn focus(&mut self) -> &mut FocusModel {
        self.focus
    }

    /// Whether the focused editor field has an uncommitted text draft.
    #[must_use]
    pub const fn focused_editor_draft(&self) -> bool {
        self.focused_editor_draft
    }

    /// The focused control and its accessible name, when the root has read
    /// it from the live semantic tree.
    #[must_use]
    pub fn focused_label(&self) -> (Option<&FocusId>, Option<&str>) {
        let focused = self.focus.focused();
        (focused, focused.and_then(|id| self.footer.focus_label(id)))
    }

    pub fn overlays(&mut self) -> &mut OverlayStack {
        self.overlays
    }

    pub fn toasts(&mut self) -> &mut Toasts {
        self.toasts
    }

    pub fn drag(&mut self) -> &mut DragHost {
        self.drag
    }

    /// The audio link: mirror, meters and the handle for RPCs
    /// (`Task::perform(handle.call::<M>(..))`).
    pub fn audio(&mut self) -> &mut AudioLinkState {
        self.audio
    }

    /// The deck link: mirrors and the handle for RPCs. Change the shown
    /// device with [`RootCtx::show_device`].
    pub fn deck(&mut self) -> &mut DeckLinkState {
        self.deck
    }

    /// Reads the deck mirror alongside other root inputs.
    pub(crate) const fn deck_ref(&self) -> &DeckLinkState {
        self.deck
    }

    /// The screen-supplied inputs of the live shortcut guards:
    /// the Control Desk's modal, undo/redo and pinned-inspector state, the
    /// Audio Desk drawer's inspector content.
    pub fn shortcut_state(&mut self) -> &mut ScreenShortcutState {
        self.shortcuts
    }

    /// Declares this screen's fallback for Return/Enter. Pass `None` when
    /// the current screen state has no default. The root invokes the target
    /// only when no text entry is focused and semantic focus is absent or
    /// rests on a node without an activation action.
    pub fn set_default_action(&mut self, target: Option<FocusId>) {
        self.default_actions.set(self.screen, target);
    }

    /// What the desk reports to the shell's footer: the Audio
    /// Desk its selection and inspector state, the Control Desk its hint
    /// and status.
    pub fn footer(&mut self) -> &mut FooterState {
        self.footer
    }

    /// Shows `device` on the Control Desk link; the selection is re-sent on
    /// every new connection.
    pub fn show_device(&mut self, device: Option<DeviceId>) {
        self.deck.show_device(device);
    }

    /// Switches to Audio Desk and reveals a native dial target after the
    /// Control Desk's guarded editor flush has completed.
    pub fn show_audio_target(&mut self, channel_id: Option<String>, mix_id: Option<String>) {
        self.requests
            .push(RootRequest::ShowAudioTarget { channel_id, mix_id });
    }

    /// Opens an overlay entry: the
    /// opener defaults to the focused control; a dialogue takes its initial
    /// focus on the next turn.
    ///
    /// An entry whose owning screen is not registered is not opened: no
    /// screen would draw it, and it would block the window as an invisible
    /// modal. **A refused open still
    /// returns the entry's id, which is then not in the stack**; a caller
    /// that needs to know uses [`RootCtx::try_open_overlay`].
    pub fn open_overlay(&mut self, entry: OverlayEntry) -> EntryId {
        // clone: a refused open still hands the caller the entry's id.
        let id = entry.id.clone();
        self.try_open_overlay(entry).unwrap_or(id)
    }

    /// [`RootCtx::open_overlay`], returning `None` when the entry was
    /// refused because its owning screen is not registered.
    pub fn try_open_overlay(&mut self, mut entry: OverlayEntry) -> Option<EntryId> {
        if !self.owners.allows(entry.owner) {
            tracing::debug!(owner = ?entry.owner, entry = entry.id.as_str(), "overlay owner not registered; entry not opened");
            return None;
        }
        if entry.opener.is_none() {
            entry.opener = self.focus.focused().cloned(); // clone: the entry records its opener.
        }
        let dialog = entry.kind.traps_focus();
        let id = self.overlays.open(entry);
        if dialog {
            // clone: the request names the entry; the caller keeps the id.
            self.requests.push(RootRequest::FocusFirst(id.clone()));
        }
        Some(id)
    }

    /// Closes an entry this screen opened; focus returns to its opener on
    /// the next turn (`closeEntry`).
    pub fn close_overlay(&mut self, entry: EntryId) {
        self.requests.push(RootRequest::CloseOverlay {
            entry,
            restore_focus: true,
            focus_revision: self.focus.revision(),
        });
    }

    /// Closes an entry without restoring focus (a transition).
    pub fn close_overlay_quietly(&mut self, entry: EntryId) {
        self.requests.push(RootRequest::CloseOverlay {
            entry,
            restore_focus: false,
            focus_revision: self.focus.revision(),
        });
    }

    /// Switches the desk (the "open Control Desk" affordances).
    pub fn select_workspace(&mut self, workspace: Workspace) {
        self.requests.push(RootRequest::SelectWorkspace(workspace));
    }

    /// "Open full".
    pub fn open_full_window(&mut self) {
        self.requests.push(RootRequest::OpenFullWindow);
    }

    /// Restore the too-small window to the wide layout's minimum.
    pub fn restore_window(&mut self) {
        self.requests.push(RootRequest::RestoreWindow);
    }

    /// Focuses an iced text input the screen owns.
    pub fn focus_text_input(&mut self, id: FocusId) {
        self.focus.focus(id.clone()); // clone: the model and the request each keep the id.
        self.requests.push(RootRequest::FocusTextInput(id));
    }

    /// Focuses a non-text control and releases any iced text input first.
    pub fn focus_control(&mut self, id: FocusId) {
        self.focus.focus(id.clone()); // clone: the model and the request each keep the id.
        self.requests.push(RootRequest::FocusControl(id));
    }

    /// Turns the docked editor to its tab named `appearance` or `action`,
    /// as its `1` and `2` keys do.
    pub fn show_editor_tab(&mut self, tab: &str) {
        self.requests.push(RootRequest::EditorTab(tab.to_owned()));
    }

    /// Reveals a newly selected item inside the focused list after its
    /// keyboard selection changes. The root applies the same absolute-scroll
    /// measurement used when focus first enters the list.
    pub fn reveal_focused_selection(&mut self) {
        if let Some(id) = self.focus.focused().cloned() {
            // clone: the request retains the current focus after the model borrow ends.
            self.requests.push(RootRequest::RevealFocusedSelection(id));
        }
    }

    /// Opens a native file chooser owned by overlay `entry` (or none); the
    /// result arrives at `Screen::file_chosen`.
    pub fn choose_file(&mut self, kind: FileDialogKind, entry: Option<EntryId>) {
        self.requests.push(RootRequest::ChooseFile {
            owner: self.screen,
            entry,
            kind,
        });
    }

    /// Changes a presentation preference (`app.toml [presentation]`).
    pub fn set_preference(&mut self, change: PresentationChange) {
        self.requests.push(RootRequest::SetPreference(change));
    }

    /// Re-evaluates whether the clipboard holds an image (the icon menu
    /// opened).
    pub fn refresh_clipboard(&mut self) {
        self.requests.push(RootRequest::RefreshClipboard);
    }

    /// Arms the Audio Desk's one timer at `at` (its earliest need), or
    /// cancels it with `None`; it fires as the desk's `Tick`. Manual-clock
    /// tests drive it through `TestApp::run_tick`.
    pub fn schedule_audio_tick(&mut self, at: Option<Instant>) {
        self.requests.push(RootRequest::ScheduleAudioTick(at));
    }

    /// A call the desk made failed: the root shows `text` as the audio
    /// error toast with its 6 s deadline and keeps it as the footer
    /// activity. The link stays
    /// connected (audio Q-A3).
    pub fn report_audio_error(&mut self, text: impl Into<String>) {
        self.requests.push(RootRequest::AudioError(text.into()));
    }

    pub fn notify(
        &mut self,
        source: impl Into<String>,
        title: impl Into<String>,
        text: impl Into<String>,
        severity: Severity,
        persistent: bool,
    ) {
        self.requests.push(RootRequest::Notification {
            source: source.into(),
            title: title.into(),
            text: text.into(),
            severity,
            persistent,
        });
    }

    /// `Accessible.announce(text)`: the live region speaks `text` once
    /// (e.g. the carousel's page announcement
    /// and the store banner's first entry). An empty text clears the region.
    pub fn announce(&mut self, text: impl Into<String>) {
        self.requests.push(RootRequest::Announce(text.into()));
    }

    /// Schedules the editor's debounced write on the root deadline clock.
    pub fn schedule_editor_commit(&mut self, after: Duration, generation: u64) {
        self.requests.push(RootRequest::ScheduleEditorCommit {
            at: self.now + after,
            generation,
        });
    }

    /// Schedules the editor's debounced hardware preview on the root clock.
    pub fn schedule_editor_preview(&mut self, after: Duration, generation: u64) {
        self.requests.push(RootRequest::ScheduleEditorPreview {
            at: self.now + after,
            generation,
        });
    }

    /// Arms one Control Desk deadline in the root's one-shot clock.
    pub fn schedule_control(&mut self, at: Instant, timer: ControlTimer) {
        self.requests
            .push(RootRequest::ScheduleControl { at, timer });
    }

    /// Cancels one pending Control Desk deadline.
    pub fn cancel_control(&mut self, timer: ControlTimer) {
        self.requests.push(RootRequest::CancelControl(timer));
    }

    /// The control editor's live configuration:
    /// open the one Property Inspector host for a control (ignored while
    /// one exists), close it (both sides; also when the editor closes),
    /// retry after a failure, or present its window. The root adds the
    /// window size and the skin.
    pub fn live_configuration(&mut self, request: inspector::Request) {
        self.requests.push(RootRequest::Inspector(request));
    }

    /// The live-configuration state the editor's area shows
    /// ([`inspector::live_configuration`]).
    #[must_use]
    pub const fn inspector_state(&self) -> EditorHostState {
        self.inspector
    }

    /// Schedules a typed screen deadline on the root's clock. A newer
    /// deadline of the same kind replaces the older one.
    pub fn schedule(&mut self, at: Instant, due: ScreenDue) {
        self.requests
            .push(RootRequest::Schedule(at, self.screen, due));
    }

    /// Opens B10 Diagnostics above `owner`, whichever screen hosts the
    /// Devices form that asked (**Diagnostics…** in both hosts).
    pub fn open_diagnostics(&mut self, owner: EntryId) {
        self.requests.push(RootRequest::OpenDiagnostics(owner));
    }

    /// Hands `device` to the Control Desk's set-up.
    pub fn add_as_new_deck(&mut self, device: DeviceId) {
        self.requests.push(RootRequest::AddAsNewDeck(device));
    }

    /// Records Settings' reset target before deckd can publish its N4/N2
    /// edge. Control consumes it only for that device.
    pub fn settings_reset_started(&mut self, device: DeviceId) {
        self.requests
            .push(RootRequest::SettingsResetStarted(device));
    }

    /// Clears reset intent when the Settings-owned RPC fails.
    pub fn settings_reset_failed(&mut self, device: DeviceId) {
        self.requests.push(RootRequest::SettingsResetFailed(device));
    }

    pub fn open_deck_profiles(
        &mut self,
        device: Option<DeviceId>,
        profile: Option<myxstream_ipc::types::Id>,
        opener: Option<FocusId>,
    ) {
        self.requests.push(RootRequest::OpenProfilesScreen {
            device,
            profile,
            opener,
        });
    }
}

/// The root models a screen's `view` reads.
#[derive(Clone, Copy, Debug)]
pub struct ViewCtx<'a> {
    pub workspace: Workspace,
    pub layout: Layout,
    pub window_size: Size,
    /// The window's logical-to-physical pixel scale.
    pub scale_factor: f32,
    pub modifiers: keyboard::Modifiers,
    /// The skin: the only look source a screen reads.
    pub skin: &'a Skin,
    pub logo: &'a Logo,
    pub focus: &'a FocusModel,
    pub overlays: &'a OverlayStack,
    pub toasts: &'a Toasts,
    pub audio_connected: bool,
    pub audio: &'a AudioLinkState,
    pub deck: &'a DeckLinkState,
    pub drag: &'a DragHost,
    /// The desks' footer reports.
    pub footer: &'a FooterState,
    pub prefs: &'a PresentationSettings,
    pub platform: &'a Platform,
    pub clipboard_has_image: bool,
    pub inspector: EditorHostState,
    pub inspector_refusal: Option<&'a str>,
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod link_tests;

#[cfg(test)]
mod input_tests;

#[cfg(test)]
mod a11y_tests;

// The icon library Tab order.
#[cfg(test)]
mod picker_focus_tests;

#[cfg(test)]
pub(crate) mod control_tests;
