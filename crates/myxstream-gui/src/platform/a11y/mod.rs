//! The accessibility adapter.
//!
//! iced 0.14 has no accessibility, so the GUI exports its own semantic tree
//! (`myxstream_widgets::semantics`) to AT-SPI through AccessKit:
//!
//! - [`Adapter`] (in the root model) turns each collected
//!   [`SemanticTree`] into AccessKit nodes ([`tree::build`]), diffs them
//!   against what the transport already holds and pushes the change as one
//!   `TreeUpdate`: new and changed nodes plus the focus, which follows
//!   `FocusModel::focused`. Nothing is pushed when nothing changed.
//! - The live region: [`Adapter::announce`] puts a text in a polite
//!   status node, which assistive technology speaks once per new text
//!   (the store-failure banner and the screens' `announce`
//!   calls).
//! - Action requests ([`Event::Action`]) come back as messages; the root's
//!   key router turns each into what the same click or key sends
//!   ([`Adapter::request`] → `KeyRoute`).
//! - The transport is a trait ([`Transport`]): [`atspi`] owns the real
//!   `accesskit_unix` adapter in a subscription worker that starts only
//!   when the session bus is reachable; tests record the updates.
//!
//! The adapter collects the tree only while assistive technology is
//! listening (AT-SPI reports `IsEnabled`): with no screen reader running
//! it costs nothing. While it listens, collections are coalesced to the
//! 50 ms presentation clock, latest value wins ([`COLLECT_INTERVAL`]), so
//! meter traffic cannot drive more than 20 a second. An announcement is
//! pushed at once, outside the cap.
//!
//! While a dialogue traps focus, nodes outside its subtree are disabled in
//! the exported tree and their action requests are refused, as the
//! keyboard and pointer are.

pub mod atspi;
pub mod tree;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fmt;
use std::time::{Duration, Instant};

use accesskit::{Action, ActionData, ActionRequest, Node, NodeId, TreeId, TreeInfo, TreeUpdate};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::semantics::SemanticTree;
use tokio::sync::mpsc;

pub use atspi::subscription;
pub use tree::{FRAME, LIVE_REGION, Target, View};

/// The toolkit name the tree reports.
const TOOLKIT_NAME: &str = "myxstream-gui";

/// The longest text a `SetValue` request may carry (bytes); longer ones
/// are refused as malformed input.
pub const MAX_SET_VALUE_BYTES: usize = 64 * 1024;

/// The shortest time between two tree collections: the 50 ms presentation
/// clock.
pub const COLLECT_INTERVAL: Duration = Duration::from_millis(50);

/// What became of a pushed update.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Delivery {
    /// The transport took it.
    Taken,
    /// It was lost (a full queue); the next update is a complete tree.
    Lost,
    /// The transport is gone for good (the worker stopped).
    Closed,
}

/// Whether, and when, the application should collect the tree.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refresh {
    /// Not now: nobody listens, or a collection is already in flight or
    /// scheduled.
    None,
    /// Collect now.
    Now,
    /// Collect at this instant (`Due` → [`Adapter::collect_due`]).
    At(Instant),
}

/// Where updates go: the AT-SPI worker, or a test's recorder.
pub trait Transport: fmt::Debug {
    /// Hands `update` to the adapter.
    fn push(&mut self, update: TreeUpdate) -> Delivery;

    /// The window gained (`true`) or lost keyboard focus.
    fn window_focus(&mut self, focused: bool);
}

/// A command for the AT-SPI worker ([`atspi`]).
#[derive(Debug)]
pub enum Command {
    Update(TreeUpdate),
    WindowFocus(bool),
}

/// The worker's command channel: the product [`Transport`].
#[derive(Clone, Debug)]
pub struct Commands(mpsc::Sender<Command>);

impl Commands {
    /// A command channel whose receiver the caller drains (the worker, or
    /// a test standing in for it).
    #[must_use]
    pub fn channel(capacity: usize) -> (Self, mpsc::Receiver<Command>) {
        let (sender, receiver) = mpsc::channel(capacity.max(1));
        (Self(sender), receiver)
    }
}

impl Transport for Commands {
    fn push(&mut self, update: TreeUpdate) -> Delivery {
        // Never waits: a full channel loses this update, and the adapter
        // resends the whole tree next time; a closed one means the worker
        // stopped.
        match self.0.try_send(Command::Update(update)) {
            Ok(()) => Delivery::Taken,
            Err(mpsc::error::TrySendError::Full(_)) => Delivery::Lost,
            Err(mpsc::error::TrySendError::Closed(_)) => Delivery::Closed,
        }
    }

    fn window_focus(&mut self, focused: bool) {
        if self.0.try_send(Command::WindowFocus(focused)).is_err() {
            tracing::debug!(focused, "accessibility: window focus change not delivered");
        }
    }
}

/// What the AT-SPI worker tells the application.
#[derive(Clone, Debug)]
pub enum Event {
    /// The adapter started: updates go to these commands.
    Ready(Commands),
    /// Assistive technology started (`true`) or stopped listening.
    Active(bool),
    /// Assistive technology asked for an action on a node.
    Action(ActionRequest),
    /// The worker stopped (the adapter's thread or the bus went away):
    /// collection ends for the rest of the process.
    Stopped,
}

/// What an action request asks the application to do, in the terms of its
/// key router.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Focus this control (iced's focus too when it is a text entry).
    Focus { id: FocusId, text_input: bool },
    /// Activate the control (Return/Enter/Space on it). A Tab stop
    /// (`takes_focus`: it offers the focus action) takes focus first, as a
    /// pointer click does; an activation-only anchor (a tab, a menu row, a
    /// toast's close button) activates without moving focus.
    Activate {
        id: FocusId,
        text_input: bool,
        takes_focus: bool,
    },
    /// The control answers to Alt + this letter.
    Mnemonic(char),
    /// Up (`true`) or Down on the control: one step.
    Step { target: FocusId, up: bool },
    /// Set the control's value as if typed.
    SetValue { target: FocusId, text: String },
}

/// The tree collection the adapter asked the application for.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Collection {
    #[default]
    Idle,
    InFlight,
    /// In flight, and the interface changed meanwhile: collect again.
    InFlightStale,
    /// Deferred to the end of the interval; a `Due` is scheduled.
    Waiting,
}

/// What the transport holds: every node by id, and the focus.
#[derive(Debug)]
struct Pushed {
    nodes: HashMap<NodeId, Node>,
    focus: NodeId,
}

/// The root model's accessibility state.
#[derive(Debug, Default)]
pub struct Adapter {
    transport: Option<Box<dyn Transport>>,
    /// Assistive technology is listening.
    active: bool,
    collection: Collection,
    /// When the last collection started (the cap's reference).
    last_collect: Option<Instant>,
    window_focused: bool,
    ids: tree::NodeIds,
    /// What the transport holds; `None` before the first push or after a
    /// lost one, so the next push is a complete tree.
    pushed: Option<Pushed>,
    /// The last collected tree.
    tree: Option<SemanticTree>,
    /// The action targets of the last build.
    targets: HashMap<NodeId, Target>,
    /// The live region's text.
    announcement: Option<String>,
    /// How many times the worker stopped while the GUI ran (each logs a
    /// warning); tests read it, as log capture races across test threads.
    #[cfg(test)]
    unexpected_stops: usize,
}

impl Adapter {
    /// Connects the transport (the worker's [`Event::Ready`]). The next
    /// push is a complete tree.
    pub fn attach(&mut self, mut transport: Box<dyn Transport>) {
        transport.window_focus(self.window_focused);
        self.transport = Some(transport);
        self.pushed = None;
    }

    /// Whether updates are being pushed.
    #[must_use]
    pub fn is_live(&self) -> bool {
        self.active && self.transport.is_some()
    }

    /// The worker stopped, or its channel closed: drop the transport and
    /// stop collecting.
    pub fn detach(&mut self) {
        if self.transport.take().is_some() {
            tracing::warn!(
                "accessibility: the AT-SPI adapter stopped; the tree is no longer exported"
            );
            #[cfg(test)]
            {
                self.unexpected_stops += 1;
            }
        }
        self.pushed = None;
        self.collection = Collection::Idle;
        self.announcement = None;
    }

    /// The orderly quit started: drop the transport quietly (the worker
    /// ending now is expected, not a failure) and collect nothing more
    /// (review 2, nit 1).
    pub fn shut_down(&mut self) {
        if self.transport.take().is_some() {
            tracing::debug!("accessibility: the AT-SPI adapter is released for the quit");
        }
        self.pushed = None;
        self.collection = Collection::Idle;
        self.announcement = None;
    }

    /// Assistive technology started or stopped listening.
    pub fn set_active(&mut self, active: bool, now: Instant) -> Refresh {
        self.active = active;
        if !active {
            // A text announced while nobody listened is never spoken late.
            self.announcement = None;
            if self.collection == Collection::Waiting {
                self.collection = Collection::Idle;
            }
            return Refresh::None;
        }
        self.wants_refresh(now)
    }

    /// The interface may have changed. Collect only while live, one
    /// collection at a time, at most one per [`COLLECT_INTERVAL`] (a change
    /// meanwhile defers one collection to the interval's end).
    pub fn wants_refresh(&mut self, now: Instant) -> Refresh {
        if !self.is_live() {
            return Refresh::None;
        }
        match self.collection {
            Collection::InFlight => {
                self.collection = Collection::InFlightStale;
                Refresh::None
            }
            Collection::InFlightStale | Collection::Waiting => Refresh::None,
            Collection::Idle => {
                let next = self.last_collect.map(|last| last + COLLECT_INTERVAL);
                match next {
                    Some(at) if now < at => {
                        self.collection = Collection::Waiting;
                        Refresh::At(at)
                    }
                    _ => {
                        self.collection = Collection::InFlight;
                        self.last_collect = Some(now);
                        Refresh::Now
                    }
                }
            }
        }
    }

    /// The deferred collection is due. Returns whether to collect now.
    pub fn collect_due(&mut self, now: Instant) -> bool {
        if self.collection != Collection::Waiting {
            return false;
        }
        if !self.is_live() {
            self.collection = Collection::Idle;
            return false;
        }
        self.collection = Collection::InFlight;
        self.last_collect = Some(now);
        true
    }

    /// A collected tree arrived: push what changed. A change meanwhile
    /// asks for one more collection, inside the cap.
    pub fn tree_collected(&mut self, tree: SemanticTree, view: &View<'_>, now: Instant) -> Refresh {
        let again = self.collection == Collection::InFlightStale;
        if matches!(
            self.collection,
            Collection::InFlight | Collection::InFlightStale
        ) {
            self.collection = Collection::Idle;
        }
        self.tree = Some(tree);
        self.push(view);
        if again {
            self.wants_refresh(now)
        } else {
            Refresh::None
        }
    }

    /// The harness dropped the collection task (`TestApp::drive`).
    pub fn forget_collect(&mut self) {
        if matches!(
            self.collection,
            Collection::InFlight | Collection::InFlightStale
        ) {
            self.collection = Collection::Idle;
        }
    }

    /// `announce(text)`: the live region speaks `text` once. The same text
    /// again says nothing; an empty text clears the region, so that a
    /// later identical text is spoken again.
    pub fn announce(&mut self, text: &str, view: &View<'_>) {
        if !self.is_live() {
            return;
        }
        let next = (!text.is_empty()).then(|| text.to_owned());
        if next == self.announcement {
            return;
        }
        self.announcement = next;
        self.push(view);
    }

    /// The window gained or lost keyboard focus.
    pub fn window_focus(&mut self, focused: bool) {
        self.window_focused = focused;
        if let Some(transport) = self.transport.as_mut() {
            transport.window_focus(focused);
        }
    }

    /// The action target of `node` in the last build.
    #[must_use]
    pub fn target(&self, node: NodeId) -> Option<&Target> {
        self.targets.get(&node)
    }

    /// Maps an action request to what the key router does for it; `None`
    /// for a request on an unknown or disabled node, an action the node
    /// does not offer, or malformed data.
    #[must_use]
    pub fn request(&self, request: &ActionRequest) -> Option<Request> {
        if request.target_tree != TreeId::ROOT {
            return None;
        }
        let target = self.target(request.target_node)?;
        // A node outside the trapping dialogue is unreachable, as it is for
        // the keyboard and pointer.
        if !target.enabled || !target.in_scope || !target.offers(request.action) {
            return None;
        }
        // clone: the request carries the control's id out of the table.
        let anchor = target.focus.clone();
        match request.action {
            Action::Focus => anchor.map(|id| Request::Focus {
                id,
                text_input: target.text_input,
            }),
            Action::Click => anchor
                .map(|id| Request::Activate {
                    id,
                    text_input: target.text_input,
                    takes_focus: target.offers(Action::Focus),
                })
                .or_else(|| target.access_key.map(Request::Mnemonic)),
            Action::Increment => anchor.map(|target| Request::Step { target, up: true }),
            Action::Decrement => anchor.map(|target| Request::Step { target, up: false }),
            Action::SetValue => {
                let text = set_value_text(request.data.as_ref())?;
                anchor.map(|target| Request::SetValue { target, text })
            }
            _ => None,
        }
    }

    /// Builds the current tree, diffs it against what the transport holds
    /// and pushes the change.
    fn push(&mut self, view: &View<'_>) {
        if !self.is_live() {
            return;
        }
        let (Some(tree), Some(transport)) = (self.tree.as_ref(), self.transport.as_mut()) else {
            return;
        };
        let built = tree::build(tree, view, self.announcement.as_deref(), &mut self.ids);
        self.targets = built.targets;
        let previous = self.pushed.take();
        let full = previous.is_none();
        let mut changed = Vec::new();
        let mut nodes = HashMap::with_capacity(built.nodes.len());
        for (id, node) in built.nodes {
            let same = previous
                .as_ref()
                .and_then(|previous| previous.nodes.get(&id))
                .is_some_and(|before| *before == node);
            if !same {
                // clone: the update carries the node; the mirror keeps it to diff the next build.
                changed.push((id, node.clone()));
            }
            nodes.insert(id, node);
        }
        if let Some(previous) = previous
            && changed.is_empty()
            && previous.focus == built.focus
        {
            self.pushed = Some(previous);
            return;
        }
        let update = TreeUpdate {
            nodes: changed,
            tree: full.then(|| TreeInfo {
                root: FRAME,
                toolkit_name: Some(TOOLKIT_NAME.to_owned()),
                toolkit_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
            }),
            tree_id: TreeId::ROOT,
            focus: built.focus,
        };
        match transport.push(update) {
            Delivery::Taken => {
                self.pushed = Some(Pushed {
                    nodes,
                    focus: built.focus,
                });
            }
            Delivery::Lost => {
                tracing::debug!("accessibility: update not delivered; the next one is a full tree");
            }
            Delivery::Closed => self.detach(),
        }
    }
}

/// The text of a `SetValue` request: a finite number in Rust's shortest
/// round-trip form, or a string of at most [`MAX_SET_VALUE_BYTES`].
fn set_value_text(data: Option<&ActionData>) -> Option<String> {
    match data? {
        ActionData::NumericValue(value) if value.is_finite() => Some(value.to_string()),
        ActionData::Value(text) if text.len() <= MAX_SET_VALUE_BYTES => Some(text.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod impl_tests;
