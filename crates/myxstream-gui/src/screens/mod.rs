//! Screen slots and the interfaces every screen unit implements.
//!
//! # File ownership
//!
//! - This file owns the slot types and traits, `app.rs`, `models/**` and
//!   `platform/**`.
//! - Each screen owns `screens/<screen>/**` and `vm/<screen>.rs`: `shell`,
//!   `audio_desk`, `control_desk`, `control_editor` (with the inspector) and
//!   `settings`.
//! - A screen **registers** itself: it exposes its message type here
//!   (`pub use shell::Message as ShellMessage;`), has a `Registered(..)`
//!   variant in its slot enum, and has a `Registered` arm in each slot match
//!   in `app.rs`'s slot dispatch block (`update`, `body`, `overlay_entry`,
//!   `screen_key`, `screen_shortcut`, `screen_dismissed`, `drag_cancelled`,
//!   `file_chosen`, `quit_screens`; each arm builds a `RootCtx` with
//!   `ctx(ScreenKey::…)`, calls the trait method, maps the task with the
//!   slot's `Message` variant and processes the context's requests).
//!
//! # The editor host (control desk and control editor)
//!
//! [`EditorSelection`] is what the Control Desk hands the editor when a key
//! or dial is pinned; [`EditorEvent`] is what the editor reports back;
//! [`RouteSheet`] names the B3/B4 surfaces Settings owns and the Control
//! Desk mounts in its route sheet.
//!
//! # Screens never style
//!
//! A screen composes widget primitives and passes semantic state.
//! The skin supplies their appearance.
//!
//! 1. Read the look only through [`ViewCtx::skin`](crate::app::ViewCtx):
//!    the primitives take `ctx.skin`; `skin.roles()` only to pass a role a
//!    widget asks for (a channel icon's tint); `skin.metrics().space(n)` for
//!    layout spacing. Fixed layout values use named constants.
//! 2. No `container::Style`, `Border {`, `Shadow {`, `fill_quad`, `.style(`,
//!    numeric `.padding(`/`.spacing(`, and no iced built-ins that draw with
//!    iced's default look (`text`, `button`, `text_input`, `scrollable`,
//!    `svg`, `image`, `canvas`, …). Layout containers are fine: `container`
//!    without `.style`, `row`, `column`, `stack`, `space`, `pin`,
//!    `mouse_area`. Window layers are `OmWindowSurface`/`OmWindowFrame`, a
//!    dimming layer is `OmScrim`, a bordered box is an `OmChip` of the
//!    right `ChipKind`, a rule is `OmDivider`.
//! 3. Use the primitives' public `Skin`-based APIs for styling.
//! 4. A theme change rebuilds the app's `Skin` (`SkinUpdate`); a screen
//!    holds no `Skin`, `Tokens` or `Roles` in its state.

pub mod settings;
pub mod shell;

use crate::vm::settings::DevicesHost;
use iced::{Element, Point, Task};
use myxstream_ipc::dto::deck::common::{DeviceId, SlotKind, SlotRef};
use myxstream_ipc::dto::deck::layout::{
    ControlSpec, DialBankSpec, DialBankSpecParts, NestedControlSpec,
};
use myxstream_ipc::types::{BoundedVec, Id, Patch, Revision, StateIndex};
use myxstream_widgets::drag::CancelReason;

use std::path::PathBuf;
use std::time::Duration;

use myxstream_widgets::focus::FocusId;

use crate::app::{RootCtx, ViewCtx};

/// Applies one child-list edit without changing whether the container is a
/// sequence or a dial bank. A bank keeps the same selected member when that
/// member survives the edit; an empty bank remains an explicit empty bank.
pub(crate) fn edit_container_children(
    spec: &mut ControlSpec,
    change: impl FnOnce(&mut Vec<NestedControlSpec>) -> bool,
) -> bool {
    let bank = match std::mem::take(&mut spec.dial_bank) {
        Patch::Set(bank) => bank,
        other => {
            spec.dial_bank = other;
            let mut children = spec
                .children
                .take()
                .map_or_else(Vec::new, BoundedVec::into_vec);
            let changed = change(&mut children);
            spec.children = BoundedVec::new(children).ok();
            return changed;
        }
    };
    let original = bank.clone(); // clone: an invalid transformed bank restores the untouched stored value.
    let mut parts = bank.into_parts();
    let mut children = parts.members.into_vec();
    let selected_member = parts
        .selected
        .and_then(|selected| children.get(usize::from(selected.get())))
        .cloned();
    let changed = change(&mut children);
    let selected = selected_member
        .as_ref()
        .and_then(|member| children.iter().position(|candidate| candidate == member))
        .unwrap_or(0)
        .min(children.len().saturating_sub(1));
    parts.selected = u8::try_from(selected).ok().and_then(StateIndex::new);
    let Ok(members) = BoundedVec::new(children) else {
        spec.dial_bank = Patch::Set(original);
        return false;
    };
    let Ok(bank) = DialBankSpec::new(DialBankSpecParts { members, ..parts }) else {
        spec.dial_bank = Patch::Set(original);
        return false;
    };
    spec.dial_bank = Patch::Set(bank);
    changed
}
use crate::models::overlay::{DismissReason, EntryId, OverlayEntry};
use crate::models::shortcuts::{KeyChord, LiveAction};
use crate::platform::files::FileDialogKind;

pub mod audio_desk;
mod backup_text;

pub(crate) mod catalogue;
pub mod control_desk;
pub mod control_editor;
pub(crate) mod control_values;
pub use audio_desk::Message as AudioMessage;
pub use control_editor::Message as EditorMessage;

/// The interface every screen implements. The screen owns its
/// state (`&mut self`) and its message type; root-owned models reach it
/// through [`RootCtx`] (mutable) and [`ViewCtx`] (read-only).
pub trait Screen {
    /// The screen's own message enum, carried in the root
    /// [`crate::app::Message`] by its slot variant.
    type Message: Send + 'static;

    /// Applies one of the screen's own messages.
    fn update(&mut self, message: Self::Message, ctx: &mut RootCtx<'_>) -> Task<Self::Message>;

    /// The screen's element tree. Its root is a `SemanticWidget` whose
    /// object name is [`Screen::semantics_root`].
    fn view<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Self::Message>;

    /// The `objectName` of the screen's semantic root, as the layout dumps
    /// name it (`appHeader`, `audioDesk`, `controlDeskHost`…).
    fn semantics_root(&self) -> &'static str;

    /// A key the root routed to this screen ([`KeyRoute`]): an activation
    /// or arrow on a focused control it owns, an Alt mnemonic in its scope,
    /// or an Escape no overlay consumed.
    fn key(&mut self, route: KeyRoute, ctx: &mut RootCtx<'_>) -> Task<Self::Message> {
        let _ = (route, ctx);
        Task::none()
    }

    /// A live window shortcut this screen owns fired (`ShortcutTable`): the
    /// keyboard reference toggle for the shell, the Control Desk rows, the
    /// Audio Desk drawer Escape.
    fn shortcut(&mut self, action: LiveAction, ctx: &mut RootCtx<'_>) -> Task<Self::Message> {
        let _ = (action, ctx);
        Task::none()
    }

    /// A pointer activation of the shell's workspace tab moved into this
    /// screen. The screen chooses its useful content anchor; unlike Tab,
    /// this must not leave keyboard focus parked in the header.
    fn pointer_enter(&mut self, ctx: &mut RootCtx<'_>) -> Task<Self::Message> {
        let _ = ctx;
        Task::none()
    }

    /// The content of an overlay entry this screen opened. The root stacks
    /// it in the overlay host above the background blocker, in open order,
    /// places the frame and makes it opaque
    /// to the pointer ([`OverlayContent`]). The frame's root must be a
    /// `SemanticWidget` container named `entry.semantics_root`.
    fn overlay<'a>(
        &'a self,
        entry: &OverlayEntry,
        ctx: &ViewCtx<'a>,
    ) -> Option<OverlayContent<'a, Self::Message>> {
        let _ = (entry, ctx);
        None
    }

    /// The overlay host dismissed an entry this screen opened
    /// (`requestHostDismiss`). The root has
    /// already closed the entry; the screen drops its own open state.
    fn overlay_dismissed(
        &mut self,
        entry: &EntryId,
        reason: DismissReason,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Self::Message> {
        let _ = (entry, reason, ctx);
        Task::none()
    }

    /// The root cancelled this screen's visible drag
    /// ([`crate::models::drag_host::DragHost`]).
    fn drag_cancelled(
        &mut self,
        reason: CancelReason,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Self::Message> {
        let _ = (reason, ctx);
        Task::none()
    }

    /// A typed deadline this screen scheduled (`RootCtx::schedule`) is due.
    /// A screen that mounts the shared Devices form (the Control Desk's
    /// device sheet) forwards the `Devices*` deadlines to
    /// `settings::devices::State::due`.
    fn due(&mut self, due: ScreenDue, ctx: &mut RootCtx<'_>) -> Task<Self::Message> {
        let _ = (due, ctx);
        Task::none()
    }

    /// A native file chooser this screen asked for failed: the portal
    /// refused the request or answered with a non-local URI.
    fn file_refused(&mut self, kind: FileDialogKind, ctx: &mut RootCtx<'_>) -> Task<Self::Message> {
        let _ = (kind, ctx);
        Task::none()
    }

    /// A native file chooser this screen asked for (`RootCtx::choose_file`)
    /// finished: `Some(path)`, or `None` when cancelled or unavailable.
    fn file_chosen(
        &mut self,
        kind: FileDialogKind,
        path: Option<PathBuf>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Self::Message> {
        let _ = (kind, path, ctx);
        Task::none()
    }

    /// Orderly quit: release what the screen owns. The control
    /// editor closes the Property Inspector host here.
    fn on_quit(&mut self, ctx: &mut RootCtx<'_>) -> Task<Self::Message> {
        let _ = ctx;
        Task::none()
    }
}

/// Where the overlay host puts an entry's frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placement {
    /// Centred in the window (`OmDialog` with window bounds).
    Centered,
    /// Top-left corner at this window position (a dialogue centred in the
    /// Control Desk body, a popup at its anchor). The screen computes it.
    At(Point),
}

/// An overlay entry's content.
///
/// - `frame`: the dialogue frame or popup surface, sized to itself. The host
///   places it and wraps it so presses, releases and wheel events over it
///   never reach the background blocker.
/// - `backdrop`: an optional visual layer under the frame, such as a
///   dialogue scrim. It is drawn but takes no
///   events: a click on it reaches the blocker, which closes the top entry
///   when it allows outside dismissal, as the scrim did.
pub struct OverlayContent<'a, Message> {
    pub frame: Element<'a, Message>,
    pub placement: Placement,
    pub backdrop: Option<Element<'a, Message>>,
}

impl<Message> std::fmt::Debug for OverlayContent<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OverlayContent")
            .field("placement", &self.placement)
            .field("backdrop", &self.backdrop.is_some())
            .finish_non_exhaustive()
    }
}

impl<'a, Message: 'a> OverlayContent<'a, Message> {
    /// A frame at `placement`, with no backdrop.
    pub fn new(frame: impl Into<Element<'a, Message>>, placement: Placement) -> Self {
        Self {
            frame: frame.into(),
            placement,
            backdrop: None,
        }
    }

    /// Adds a backdrop under the frame.
    #[must_use]
    pub fn backdrop(mut self, backdrop: impl Into<Element<'a, Message>>) -> Self {
        self.backdrop = Some(backdrop.into());
        self
    }

    /// Maps the content's messages (the slot's message variant).
    #[must_use]
    pub fn map<Mapped: 'a>(
        self,
        map: impl Fn(Message) -> Mapped + Clone + 'a,
    ) -> OverlayContent<'a, Mapped> {
        OverlayContent {
            // clone: the frame and the backdrop each own a mapper.
            frame: self.frame.map(map.clone()),
            placement: self.placement,
            backdrop: self.backdrop.map(|backdrop| backdrop.map(map)),
        }
    }
}

/// A key the root hands to a screen after its own bindings declined it.
///
/// While an overlay is open only the screen that owns the top entry gets
/// keys; otherwise the shell and the visible desk do. Each screen acts only
/// on the controls it owns ([`FocusId`]s it rendered) and ignores the rest.
///
/// Assistive technology reaches the screens through the same routes
/// (`platform::a11y`): a Click on a control is its `Activate`
/// (or, without a focus id, its `Mnemonic`), Increment/Decrement are Up/Down
/// as a `Key` on it, and `SetValue` is [`KeyRoute::SetValue`]. A screen
/// therefore answers `Activate` for every pressable control it renders,
/// even one whose widget handles its own Return/Space while focused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActivationKey {
    Return,
    Enter,
    Space,
    Accessibility,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyRoute {
    /// Return, Enter or Space on the focused control,
    /// or an accessibility Click on the control. An accessibility Click
    /// focuses the control first, as a pointer click does, so a field
    /// recording keys (`FieldState::focus_changed`, 02e) has ended its
    /// recording before this route arrives.
    Activate { target: FocusId, key: ActivationKey },
    /// An arrow moved the active member of a focused roving group.
    Roved { group: FocusId, active: FocusId },
    /// Alt + `letter` inside the top overlay scope, or the window when no
    /// overlay is open.
    Mnemonic {
        letter: char,
        scope: Option<EntryId>,
    },
    /// Escape with no overlay to dismiss.
    Escape,
    /// Any other key no binding took, with the focused control. For an
    /// accessibility Increment/Decrement, Up/Down with the action's target.
    Key {
        chord: KeyChord,
        focused: Option<FocusId>,
    },
    /// Assistive technology set a control's value (AccessKit `SetValue`):
    /// the text as if the user typed it into `target` and committed it. A
    /// number arrives in Rust's shortest round-trip form (`0.5`, `50`). The
    /// screen validates it as typed input; a control without a typed value
    /// ignores it.
    SetValue { target: FocusId, text: String },
}

/// An arrow key.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

/// Which screen a route goes to.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ScreenKey {
    Shell,
    Audio,
    Control,
    Editor,
    Settings,
}

/// A typed deadline requested by a screen and delivered back through that
/// screen's registered message slot. Root owns the clock and cancellation;
/// screens own only these finite transition names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScreenDue {
    /// The shared Devices form's brightness send window, for the form of
    /// that host (the Settings pane, or the Control Desk's device sheet).
    DevicesBrightnessSend(DevicesHost),
    /// The brightness settle timeout of that host's form.
    DevicesBrightnessSettle(DevicesHost),
    /// The colour-trim sliders' shared send window for that host.
    DevicesColourTrimSend(DevicesHost),
    /// The colour-trim sliders' shared optimistic settle timeout.
    DevicesColourTrimSettle(DevicesHost),
    /// The touch light brightness settle timeout of that host's form.
    DevicesTouchBrightnessSettle(DevicesHost),
    /// The virtual key-size send window of that host's form.
    DevicesVirtualKeySizeSend(DevicesHost),
    /// The virtual key-size settle timeout of that host's form.
    DevicesVirtualKeySizeSettle(DevicesHost),
    /// The virtual opacity send window of that host's form.
    DevicesVirtualOpacitySend(DevicesHost),
    /// The virtual opacity settle timeout of that host's form.
    DevicesVirtualOpacitySettle(DevicesHost),
    SettingsDiagnosticsMinimum,
    SettingsProfileDefaultFocus,
    /// Deck Profiles applies its content-first entry focus after the
    /// opening pointer/overlay focus turn has settled.
    SettingsProfilesInitialFocus,
    /// The control editor's live-edit wait backstop: 400 ms after the
    /// edit's echo.
    EditorLiveWaitBound,
}

/// Duration of the explicit Save As confirmation.
pub(crate) const SAVED_ACTIVITY_DURATION: Duration = Duration::from_secs(5);

/// The shell (header, footer, responsive frames, keyboard reference,
/// toast, store banner).
pub use shell::Message as ShellMessage;

/// The Control Desk body.
pub use control_desk::Message as ControlMessage;

/// Settings.
pub use settings::Message as SettingsMessage;

/// The shell slot. `Unregistered` is the bare
/// root, which only the root's own tests use (they probe the window without
/// its chrome).
#[derive(Debug)]
pub enum ShellSlot {
    Unregistered,
    Registered(Box<shell::Shell>),
}

impl Default for ShellSlot {
    fn default() -> Self {
        Self::Registered(Box::default())
    }
}

/// The Audio Desk slot.
#[derive(Debug)]
pub enum AudioSlot {
    Registered(audio_desk::AudioDesk),
}

impl Default for AudioSlot {
    fn default() -> Self {
        Self::Registered(audio_desk::AudioDesk::default())
    }
}

/// The Control Desk slot.
#[derive(Debug)]
pub enum ControlSlot {
    Unregistered,
    Registered(Box<control_desk::ControlDesk>),
}

impl Default for ControlSlot {
    fn default() -> Self {
        Self::Registered(Box::default())
    }
}

/// The control editor slot.
#[derive(Debug, Default)]
pub enum EditorSlot {
    #[default]
    Unregistered,
    /// The in-process control editor.
    Registered(Box<control_editor::State>),
}

/// The Settings slot.
#[derive(Debug)]
pub enum SettingsSlot {
    Unregistered,
    Registered(Box<settings::Settings>),
}

impl Default for SettingsSlot {
    fn default() -> Self {
        Self::Registered(Box::default())
    }
}

/// Every screen slot.
#[derive(Debug, Default)]
pub struct Screens {
    pub shell: ShellSlot,
    pub audio: AudioSlot,
    pub control: ControlSlot,
    pub editor: EditorSlot,
    pub settings: SettingsSlot,
}

impl Screens {
    /// Whether `key`'s screen is registered (its slot holds a screen).
    #[must_use]
    pub const fn is_registered(&self, key: ScreenKey) -> bool {
        match key {
            ScreenKey::Shell => matches!(self.shell, ShellSlot::Registered(_)),
            ScreenKey::Audio => matches!(self.audio, AudioSlot::Registered(_)),
            ScreenKey::Control => !matches!(self.control, ControlSlot::Unregistered),
            ScreenKey::Editor => !matches!(self.editor, EditorSlot::Unregistered),
            ScreenKey::Settings => matches!(self.settings, SettingsSlot::Registered(_)),
        }
    }
}

/// The pinned control the Control Desk hands the editor (08 → 09).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EditorSelection {
    pub device: DeviceId,
    pub profile: Id,
    pub page: Id,
    pub slot: SlotRef,
    /// A child row selected within an open container stage. `None` names
    /// the parent control itself.
    pub child: Option<usize>,
    /// Whether a container stage is open for this control. While it is, the
    /// editor stays inline beside the stage at every window size.
    pub stage: bool,
    /// The authoring revision the selection was read at; the editor's
    /// `deck.authoring.liveEdit` rebases on it.
    pub revision: Revision,
}

/// What the editor reports to its host (09 → 08).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EditorEvent {
    /// The form has unsaved edits (true) or is clean (false).
    Dirty(bool),
    /// The form fails the shared validator (`presentationInputsValid`).
    Invalid(bool),
    /// The editor has submitted its form and is waiting for the model echo.
    AwaitingEcho(bool),
    /// An editor write for the shown device is awaiting its RPC reply.
    Writing(bool),
    /// The form's control changed elsewhere while dirty, deckd answered
    /// a write with a revision conflict, or the conflict cleared.
    Conflict(bool),
    /// The editor closed (Escape, Close or the selection went away).
    Closed,
    /// A control asked the host to open a route sheet.
    RouteRequested(RouteSheet),
    /// A container's Steps zone asks the Control Desk to enter its inline stage.
    OpenContainer(SlotRef),
    /// Open the Actions panel for a retained invalid assignment.
    ReplaceInvalidAction(SlotKind),
    /// The inline child editor asks its guarded Control Desk stage to remove
    /// the selected child.
    RemoveContainerChild,
    /// The inline child editor asks the guarded stage to copy the selected
    /// child immediately after itself.
    DuplicateContainerChild,
    /// A Switch parent state was selected in Appearance; its matching tray
    /// row becomes the insertion target without authoring a change.
    ContainerStateSelected(usize),
    /// A container operation's settled confirmation, including removal or
    /// an accepted child State/Gesture destination change.
    ContainerConfirmation(String),
    /// Escape reached the editor while its container stage is open: the
    /// stage's Back handles it.
    LeaveContainer,
    /// "Configure live…": open the Property Inspector for this slot.
    OpenLiveConfiguration(SlotRef),
    /// A dial's native audio target asks the shell to reveal Audio Desk.
    ShowInAudioDesk {
        channel_id: Option<String>,
        mix_id: Option<String>,
    },
}

/// The route-sheet surfaces Settings owns and the Control Desk mounts
/// (Tier B B3/B4).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RouteSheet {
    /// B3: the shared device settings form for one device.
    DeviceSettings(DeviceId),
    /// B4: the shared plugin package manager.
    Plugins,
}
