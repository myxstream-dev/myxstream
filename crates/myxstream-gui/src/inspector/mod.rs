//! The Property Inspector GUI client: the one host, its helper
//! process.
//!
//! **One actor** ([`run`], wrapped as an iced subscription by
//! [`subscription`]) owns everything of a session: the dedicated deck
//! connection (`links::inspector`), the helper process and its channel, the
//! fallback cache ([`look`]). The app reaches it
//! through the cheap [`Handle`] the actor sends first ([`Event::Started`]),
//! and hears back through [`Event`]s: the editor area's state, the host's
//! creation (the root starts the one 10 s registration deadline, which it
//! keeps on its own clock, [`REGISTRATION_DEADLINE`]), registration, and the
//! close (focus returns to **Configure action…**).
//!
//! **Order**: the dedicated connection and
//! `plugin.inspector.open {slot}` → spawn the helper ([`crate::platform::inspector`])
//! → `inspector.ready` → `inspector.open` and dock through the desktop seam
//! → `inspector.loaded` and deckd’s registered progress notification
//! with `registered: true`, within the deadline from the host's creation.
//! A new selection drains and closes the old deck session before replacing
//! the document in the same helper window.
//!
//! **Ends**: `closed`, `load-failed` and
//! `registration-failed` send `plugin.inspector.close {sessionId,
//! blockedRequests}`; `connection-lost` and deckd's own closes send nothing.
//! The closed state is published before the helper is released. A load or
//! registration failure leaves the helper window up with **Property Inspector
//! host unavailable**, **Retry** and **Close**; when no helper window exists
//! the editor area shows that state instead. Launch failures explain whether
//! the helper was missing or failed to start. The GUI's quit sends `closed` as the last
//! RPC of the close path.
//!
//! **Secrets**: the session handle lives in the
//! dedicated connection's sender as a `Secret`, travels only on that
//! connection, and never reaches the helper, argv, the environment or a log.
//! The dedicated connection subscribes to no topic (page-minted
//! URL requests arrive on the main link).

mod area;
mod look;
mod session;

#[cfg(test)]
mod tests;

use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::Duration;

use futures::SinkExt as _;
use iced::Subscription;
use myxstream_ipc::client::Endpoint;
use myxstream_ipc::dto::deck::common::{SlotRef, SlotRefInput};
use myxstream_ipc::dto::inspector_channel::{InspectorTokens, LogicalSize, PageNumber};
use myxstream_widgets::focus::FocusId;
use tokio::sync::{mpsc, watch};

pub use area::{
    AREA, AREA_CLOSE, AREA_RETRY, AREA_TEXT, CLOSE, HOST_UNAVAILABLE, LIVE_CONFIGURATION_OPEN,
    RETRY, live_configuration,
};
pub use look::tokens;

use crate::platform::inspector::HelperLauncher;
use crate::platform::placement::WindowPlacement;

/// The one registration deadline, from the host's creation: twice
/// the 5 s registration budget.
pub const REGISTRATION_DEADLINE: Duration = Duration::from_secs(10);

/// The helper window class used by the desktop seam.
pub const HELPER_CLASS: &str = "myxstream-inspector";
/// The settings companion column width in logical pixels.
pub(crate) const COMPANION_WIDTH: u32 = 440;
/// The settings companion opening and minimum height.
pub(crate) const COMPANION_MIN_HEIGHT: u32 = 160;

/// Commands queued for the actor at most.
const COMMAND_CAPACITY: usize = 32;

/// Events buffered between the actor and iced.
const EVENT_BUFFER: usize = 64;

/// What the control editor's live-configuration area shows.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EditorHostState {
    /// No host: the editor shows **Configure action…** as usual.
    #[default]
    Closed,
    /// A host is being opened (deck session, helper start).
    Opening,
    /// The helper window exists: **Live configuration open**.
    LiveConfigurationOpen,
    /// No helper window after a spawn or helper failure:
    /// An unavailable message with **Retry** and **Close**.
    Unavailable,
}

impl EditorHostState {
    /// Whether a host is opening or open.
    #[must_use]
    pub const fn host_exists(self) -> bool {
        matches!(self, Self::Opening | Self::LiveConfigurationOpen)
    }
}

/// The control the editor configures live.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Target {
    /// The control.
    pub slot: SlotRef,
    /// Its 1-based page (the header's `Page N`).
    pub page: PageNumber,
    /// A selected container child's persisted live context.
    pub context: Option<myxstream_ipc::types::Id>,
    /// The profile and page the editor expects to be live.
    pub deployment: myxstream_ipc::dto::plugin::inspector::InspectorDeployment,
    /// **Configure action…**: focus returns here when the host closes.
    pub opener: FocusId,
}

/// What a screen asks of the host (`RootCtx::live_configuration`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Request {
    /// **Configure action…** is ignored while a host exists.
    Open(Target),
    /// Follow the editor selection while a companion is active.
    Retarget(Target),
    /// The area's or the editor's **Close**, or leaving the editor: closes
    /// both sides.
    Close,
    /// **Retry** in the unavailable area.
    Retry,
    /// Activating **Configure action…** or the area while a host exists:
    /// present the helper window (`inspector.focus {state: "in"}`).
    Present,
}

/// One open, as the root builds it.
#[derive(Clone, Debug)]
pub struct OpenRequest {
    pub target: Target,
    pub logical_size: LogicalSize,
    /// The skin's values; `None` only for an unusable family, when the page
    /// keeps its own styling.
    pub tokens: Option<InspectorTokens>,
}

/// What the actor reports to the root.
#[derive(Clone, Debug)]
pub enum Event {
    /// The actor runs; the app keeps the handle.
    Started(Handle),
    /// The editor area's state.
    State(EditorHostState),
    /// The daemon refused the session or the helper failed to start, with a plain reason.
    Refused(String),
    /// deckd created host session `attempt`: start the one deadline.
    HostCreated(u64),
    /// Session `attempt` loaded and registered: stop the deadline.
    Registered(u64),
    /// The host closed: focus returns to `opener`.
    Closed { opener: FocusId },
}

#[derive(Debug)]
enum Command {
    Open(Box<OpenRequest>),
    Retarget(Box<Target>),
    Close,
    Retry,
    Present,
    Place,
    Deadline(u64),
    ConnectionLost,
    Restyle(Option<Box<InspectorTokens>>),
    Quit,
}

/// The app's handle on the actor. Every call is non-blocking; a full queue
/// drops the command with a debug log (a user can repeat it).
#[derive(Clone, Debug)]
pub struct Handle {
    commands: mpsc::Sender<Command>,
    running: watch::Receiver<()>,
    editor_pane: watch::Sender<Option<iced::Rectangle<i32>>>,
}

impl Handle {
    fn send(&self, command: Command) {
        if self.commands.try_send(command).is_err() {
            tracing::debug!("Property Inspector command queue full; command dropped");
        }
    }

    /// Opens a host (ignored while one exists).
    pub fn open(&self, request: OpenRequest) {
        self.send(Command::Open(Box::new(request)));
    }

    /// Follow a new selection without opening a second window.
    pub fn retarget(&self, target: Target) {
        self.send(Command::Retarget(Box::new(target)));
    }

    /// Closes the host (both sides), or leaves the unavailable state.
    pub fn close(&self) {
        self.send(Command::Close);
    }

    /// Retries after a failure.
    pub fn retry(&self) {
        self.send(Command::Retry);
    }

    /// Presents the helper window.
    pub fn present(&self) {
        self.send(Command::Present);
    }

    /// The root's deadline for host session `attempt` expired.
    pub fn deadline(&self, attempt: u64) {
        self.send(Command::Deadline(attempt));
    }

    /// The main deck link was lost (`connection-lost`).
    pub fn connection_lost(&self) {
        self.send(Command::ConnectionLost);
    }

    /// The skin changed: restyle the helper's chrome and page.
    pub fn restyle(&self, tokens: Option<InspectorTokens>) {
        self.send(Command::Restyle(tokens.map(Box::new)));
    }

    /// Repair stacking after a click on an already-active app window.
    pub(crate) fn place(&self) {
        self.send(Command::Place);
    }

    /// Publish opening, closing, resize and settled positions only.
    pub(crate) fn editor_pane(&self, pane: Option<iced::Rectangle<i32>>, using_slide_target: bool) {
        self.editor_pane.send_if_modified(|previous| {
            if *previous == pane || (using_slide_target && previous.is_some() && pane.is_some()) {
                return false;
            }
            *previous = pane;
            true
        });
    }

    /// The GUI quits: close any host with `closed` and stop.
    pub fn quit(&self) {
        self.send(Command::Quit);
    }

    /// Resolves once the actor has stopped.
    pub fn stopped(&self) -> impl Future<Output = ()> + Send + 'static {
        // clone: the future owns its handle on the channel.
        let mut running = self.running.clone();
        async move { while running.changed().await.is_ok() {} }
    }
}

/// What the actor needs: the deck socket and the two platform seams.
#[derive(Clone, Debug)]
pub struct Spec {
    pub endpoint: Endpoint,
    pub launcher: Arc<dyn HelperLauncher>,
    pub placement: Arc<dyn WindowPlacement>,
}

impl Hash for Spec {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // The subscription's identity is the deck socket; the seams are
        // inputs.
        self.endpoint.path().hash(state);
    }
}

/// The actor as an iced subscription.
pub fn subscription(spec: Spec) -> Subscription<Event> {
    Subscription::run_with(spec, |spec| {
        // clone: the stream owns its inputs for the subscription's lifetime.
        let spec = spec.clone();
        iced::stream::channel(EVENT_BUFFER, async move |output| run(spec, output).await)
    })
}

/// The actor: sends [`Event::Started`], then serves commands until
/// [`Handle::quit`] or every handle is gone.
pub async fn run(spec: Spec, mut output: futures::channel::mpsc::Sender<Event>) {
    let (commands, receiver) = mpsc::channel(COMMAND_CAPACITY);
    let (running, running_rx) = watch::channel(());
    let (editor_pane, editor_pane_rx) = watch::channel(None);
    let handle = Handle {
        commands,
        running: running_rx,
        editor_pane,
    };
    if output.send(Event::Started(handle)).await.is_err() {
        return;
    }
    session::Actor::new(spec, output, receiver, editor_pane_rx)
        .run()
        .await;
    drop(running);
}

/// The settings window requests this starting size. The helper fits it to the monitor.
#[must_use]
pub fn logical_size() -> Option<LogicalSize> {
    Some(LogicalSize {
        width: myxstream_ipc::types::Int::new(i64::from(COMPANION_WIDTH))?,
        height: myxstream_ipc::types::Int::new(i64::from(COMPANION_MIN_HEIGHT))?,
    })
}

/// The wire form of `slot`.
fn slot_input(slot: &SlotRef) -> SlotRefInput {
    SlotRefInput {
        // clone: the request owns its device id.
        device_id: slot.device_id.clone(),
        kind: slot.kind,
        index: slot.index,
    }
}

#[cfg(test)]
mod impl_tests;
