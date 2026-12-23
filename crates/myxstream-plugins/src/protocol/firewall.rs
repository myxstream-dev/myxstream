//! The per-session ingress firewall.
//!
//! `Firewall::inspect` turns one decoded WebSocket outcome into exactly one
//! [`Verdict`]:
//! - **`Registered`** for the one exact registration (token-free, so no
//!   verdict ever carries the credential into a log);
//! - **`Accept`** carries the typed command;
//! - **`Drop`** for anything a conforming host could silently ignore:
//!   malformed or over-limit JSON, unknown events, extra-strict shapes,
//!   stale or foreign contexts, a state out of range, a closed Property
//!   Inspector, binary and oversized messages;
//! - **`EndSession`** only for a failed or missing registration and the
//!   frame errors a conforming WebSocket server also closes on.
//!
//! Every `Drop` is counted per session (counters only grow)
//! and warnings are limited to once per event and reason, without payloads or tokens.
//!
//! **Cross-installation writes are impossible by structure:** the
//! context table is owned by this session's firewall, so a context minted
//! for another installation never resolves here, whatever the frame says.
//! `setFeedback`/`setFeedbackLayout` use the same table as every other
//! action command.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Instant;

use myxstream_actions::Controller;
use myxstream_core::secret::Secret;
use myxstream_core::values::PackageId;

use crate::capabilities::{Kind, Status};

use super::inbound::{Inbound, command_capability};
use super::json::{JsonError, parse_message};
use super::limits::{MAX_MESSAGE_BYTES, REGISTRATION_WINDOW, RETIRED_CONTEXT_MEMORY};
use super::ws::{HandshakeError, WsDrop, WsEnd};

/// Why a message was dropped. The spelling of [`DropReason::as_str`] is the
/// log and diagnostics token.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum DropReason {
    /// Not strict JSON.
    JsonSyntax,
    /// A repeated member name.
    JsonDuplicateMember,
    /// An unpaired surrogate escape.
    JsonSurrogate,
    /// A number overflowing binary64.
    JsonNonFinite,
    /// Deeper than 32 levels.
    JsonTooDeep,
    /// More than 2048 containers.
    JsonTooManyContainers,
    /// A string over its limit.
    JsonStringTooLong,
    /// The top-level value is not an object.
    JsonNotObject,
    /// `event` missing or not a string, or a required member missing or of
    /// the wrong type.
    MalformedEnvelope,
    /// An event this host does not implement (includes `getSecrets`).
    UnsupportedEvent,
    /// A member value outside its rule (text length, control characters,
    /// type).
    InvalidField,
    /// `target` not 0, 1 or 2.
    InvalidTarget,
    /// `state` not a non-negative integer ≤ 65535.
    InvalidState,
    /// A `setTriggerDescription` member that is not `null` or a short text.
    InvalidTriggerDescription,
    /// An image data URI above the image limit.
    ImageTooLarge,
    /// Settings refused by `JsonObject` admission.
    SettingsRefused,
    /// A forwarded or consumed payload the encoder cannot write: an integer
    /// outside ±(2^53−1) or a `$serde_json::private::` member name.
    UnencodablePayload,
    /// A message above the 8 MiB message limit.
    MessageTooLarge,
    /// A binary message.
    BinaryMessage,
    /// A control frame above 125 bytes.
    ControlFrameTooLong,
    /// A control frame without FIN.
    FragmentedControlFrame,
    /// A reserved opcode.
    UnknownOpcode,
    /// A continuation frame with no message in progress.
    UnexpectedContinuation,
    /// A fragmented message interrupted by a new data frame.
    InterruptedMessage,
    /// A context this session never minted.
    ForeignContext,
    /// A context this session retired.
    StaleContext,
    /// A global command whose context is not the registration token.
    GlobalContextMismatch,
    /// A dial-only command on a keypad context.
    ControllerMismatch,
    /// A `state` at or past the action's state count.
    StateOutOfRange,
    /// A `switchToProfile` naming another device.
    DeviceMismatch,
    /// `sendToPropertyInspector` with no open, registered PI.
    InspectorNotOpen,
    /// A second `registerPlugin`.
    DuplicateRegistration,
    /// A visible-only command for a stored, hidden control.
    HiddenContext,
}

impl DropReason {
    /// Every reason, in counter order.
    pub(crate) const ALL: [Self; 33] = [
        Self::JsonSyntax,
        Self::JsonDuplicateMember,
        Self::JsonSurrogate,
        Self::JsonNonFinite,
        Self::JsonTooDeep,
        Self::JsonTooManyContainers,
        Self::JsonStringTooLong,
        Self::JsonNotObject,
        Self::MalformedEnvelope,
        Self::UnsupportedEvent,
        Self::InvalidField,
        Self::InvalidTarget,
        Self::InvalidState,
        Self::InvalidTriggerDescription,
        Self::ImageTooLarge,
        Self::SettingsRefused,
        Self::UnencodablePayload,
        Self::MessageTooLarge,
        Self::BinaryMessage,
        Self::ControlFrameTooLong,
        Self::FragmentedControlFrame,
        Self::UnknownOpcode,
        Self::UnexpectedContinuation,
        Self::InterruptedMessage,
        Self::ForeignContext,
        Self::StaleContext,
        Self::GlobalContextMismatch,
        Self::ControllerMismatch,
        Self::StateOutOfRange,
        Self::DeviceMismatch,
        Self::InspectorNotOpen,
        Self::DuplicateRegistration,
        Self::HiddenContext,
    ];

    /// The log and diagnostics token.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::JsonSyntax => "json-syntax",
            Self::JsonDuplicateMember => "json-duplicate-member",
            Self::JsonSurrogate => "json-unpaired-surrogate",
            Self::JsonNonFinite => "json-non-finite-number",
            Self::JsonTooDeep => "json-depth-limit",
            Self::JsonTooManyContainers => "json-container-limit",
            Self::JsonStringTooLong => "json-string-limit",
            Self::JsonNotObject => "json-object-required",
            Self::MalformedEnvelope => "malformed-envelope",
            Self::UnsupportedEvent => "unsupported-event",
            Self::InvalidField => "invalid-field",
            Self::InvalidTarget => "invalid-target",
            Self::InvalidState => "invalid-state",
            Self::InvalidTriggerDescription => "invalid-trigger-description",
            Self::ImageTooLarge => "image-size-limit",
            Self::SettingsRefused => "settings-refused",
            Self::UnencodablePayload => "unencodable-payload",
            Self::MessageTooLarge => "message-size-limit",
            Self::BinaryMessage => "binary-message",
            Self::ControlFrameTooLong => "control-frame-size-limit",
            Self::FragmentedControlFrame => "fragmented-control-frame",
            Self::UnknownOpcode => "unknown-opcode",
            Self::UnexpectedContinuation => "unexpected-continuation",
            Self::InterruptedMessage => "interrupted-message",
            Self::ForeignContext => "foreign-context",
            Self::StaleContext => "stale-context",
            Self::GlobalContextMismatch => "global-context-mismatch",
            Self::ControllerMismatch => "controller-mismatch",
            Self::StateOutOfRange => "state-out-of-range",
            Self::DeviceMismatch => "device-mismatch",
            Self::InspectorNotOpen => "inspector-not-open",
            Self::DuplicateRegistration => "duplicate-registration",
            Self::HiddenContext => "hidden-context",
        }
    }

    fn index(self) -> usize {
        self as usize
    }

    const fn from_json(error: JsonError) -> Self {
        match error {
            JsonError::Syntax => Self::JsonSyntax,
            JsonError::DuplicateMember => Self::JsonDuplicateMember,
            JsonError::UnpairedSurrogate => Self::JsonSurrogate,
            JsonError::NonFinite => Self::JsonNonFinite,
            JsonError::TooDeep => Self::JsonTooDeep,
            JsonError::TooManyContainers => Self::JsonTooManyContainers,
            JsonError::StringTooLong => Self::JsonStringTooLong,
            JsonError::NotAnObject => Self::JsonNotObject,
        }
    }

    const fn from_ws(drop: WsDrop) -> Self {
        match drop {
            WsDrop::BinaryMessage => Self::BinaryMessage,
            WsDrop::OversizeMessage => Self::MessageTooLarge,
            WsDrop::ControlTooLong => Self::ControlFrameTooLong,
            WsDrop::FragmentedControl => Self::FragmentedControlFrame,
            WsDrop::UnknownOpcode => Self::UnknownOpcode,
            WsDrop::UnexpectedContinuation => Self::UnexpectedContinuation,
            WsDrop::InterruptedMessage => Self::InterruptedMessage,
        }
    }
}

/// Why a registration failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "constructed by test peers before host wiring")
)]
pub(crate) enum RegistrationFailure {
    /// The opening handshake was refused.
    Handshake(HandshakeError),
    /// The first message is not a registration (including a dropped or
    /// unparsable first message).
    NotRegistration,
    /// The registration `uuid` is not this session's token, or the envelope
    /// is not exactly `{event, uuid}`.
    Mismatch,
    /// Nothing registered within the 60 s window.
    Timeout,
}

/// Why a session ends (only these).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EndReason {
    /// A failed or missing registration.
    Registration(RegistrationFailure),
    /// A frame error a conforming WebSocket server also closes on.
    Frame(WsEnd),
}

/// The firewall's decision on one message.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Verdict {
    /// The registration was accepted; carries no token.
    Registered,
    /// Admitted: the session routes the command.
    Accept(Inbound),
    /// A known command with no effect.
    Ignored,
    /// Dropped and counted; nothing is sent back.
    Drop(DropReason),
    /// An unprovided command. The id never contains plugin-supplied data.
    NotProvided(&'static str),
    /// The session ends (an expected stop, never counted toward the restart
    /// budget).
    EndSession(EndReason),
}

/// One decoded WebSocket outcome handed to the firewall.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Message<'a> {
    /// A complete text message.
    Text(&'a str),
    /// A frame or message the codec dropped.
    Dropped(WsDrop),
    /// A fatal frame error.
    FrameError(WsEnd),
}

/// What the firewall knows about a live context.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ContextEntry {
    /// The slot's controller.
    pub(crate) controller: Controller,
    /// The device id the context lives on.
    pub(crate) device: String,
    /// The action's state count (`States[]`, 1…16).
    pub(crate) states: u16,
    /// Whether a Property Inspector is open and registered for it
    /// (the closed-PI rule).
    pub(crate) inspector_open: bool,
}

/// Monotonic per-session counters (never reset while the session lives).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Counters {
    accepted: u64,
    dropped: [u64; DropReason::ALL.len()],
}

impl Default for Counters {
    fn default() -> Self {
        Self {
            accepted: 0,
            dropped: [0; DropReason::ALL.len()],
        }
    }
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "counter accessors are consumed by pending host wiring"
    )
)]
impl Counters {
    /// Admitted messages.
    pub(crate) const fn accepted(&self) -> u64 {
        self.accepted
    }

    /// Messages dropped for `reason`.
    pub(crate) fn dropped(&self, reason: DropReason) -> u64 {
        self.dropped.get(reason.index()).copied().unwrap_or(0)
    }

    /// All dropped messages.
    pub(crate) fn dropped_total(&self) -> u64 {
        self.dropped
            .iter()
            .fold(0_u64, |total, count| total.saturating_add(*count))
    }
}

/// One plugin session's ingress firewall.
#[derive(Debug)]
pub(crate) struct Firewall {
    package: Option<PackageId>,
    token: Secret<String>,
    started: Instant,
    registered: bool,
    contexts: HashMap<String, ContextEntry>,
    retired: VecDeque<String>,
    stored: HashSet<String>,
    warned: HashSet<(&'static str, usize)>,
    reported_capabilities: HashSet<&'static str>,
    counters: Counters,
}

impl Firewall {
    /// A firewall for a session spawned at `started` with its registration
    /// token.
    pub(crate) fn new(token: Secret<String>, started: Instant) -> Self {
        Self {
            package: None,
            token,
            started,
            registered: false,
            contexts: HashMap::new(),
            retired: VecDeque::new(),
            stored: HashSet::new(),
            warned: HashSet::new(),
            reported_capabilities: HashSet::new(),
            counters: Counters::default(),
        }
    }

    pub(crate) fn set_package(&mut self, package: Option<PackageId>) {
        self.package = package;
    }

    /// Whether the plugin has registered.
    pub(crate) const fn is_registered(&self) -> bool {
        self.registered
    }

    /// The counters.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "consumed by pending host diagnostics wiring")
    )]
    pub(crate) const fn counters(&self) -> &Counters {
        &self.counters
    }

    /// Whether the registration window has passed with nothing registered
    /// (the session's timer asks; `inspect` also checks).
    pub(crate) fn registration_expired(&self, now: Instant) -> bool {
        !self.registered && now.saturating_duration_since(self.started) > REGISTRATION_WINDOW
    }

    /// Records the visible deployment of a context.
    pub(crate) fn admit_context(&mut self, context: String, entry: ContextEntry) {
        self.retired.retain(|retired| *retired != context);
        self.contexts.insert(context, entry);
    }

    /// Reconciles the package's stored contexts, including hidden controls.
    pub(crate) fn set_stored_contexts(&mut self, stored: HashSet<String>) {
        let removed: Vec<_> = self
            .contexts
            .keys()
            .filter(|context| !stored.contains(*context))
            .cloned() // clone: the removed keys outlive the context table borrow.
            .collect();
        for context in removed {
            self.retire_context(&context);
        }
        self.stored = stored;
    }

    /// Ends visibility. Stored controls keep settings access.
    pub(crate) fn retire_context(&mut self, context: &str) -> bool {
        let Some((context, _)) = self.contexts.remove_entry(context) else {
            return false;
        };
        if self.retired.len() >= RETIRED_CONTEXT_MEMORY {
            self.retired.pop_front();
        }
        self.retired.push_back(context);
        true
    }

    /// Ends visibility for the overflow reset. The provider
    /// re-announces the same stored contexts after the queue drains.
    pub(crate) fn retire_all(&mut self) {
        // clone: the keys are collected so the table can change while each
        // context is retired.
        let contexts: Vec<String> = self.contexts.keys().cloned().collect();
        for context in contexts {
            self.retire_context(&context);
        }
    }

    /// Marks the Property Inspector of `context` open (after
    /// `propertyInspectorDidAppear` and the page's registration) or closed.
    pub(crate) fn set_inspector_open(&mut self, context: &str, open: bool) -> bool {
        self.contexts
            .get_mut(context)
            .map(|entry| entry.inspector_open = open)
            .is_some()
    }

    /// The verdict on one message received at `now`.
    pub(crate) fn inspect(&mut self, message: Message<'_>, now: Instant) -> Verdict {
        if !self.registered {
            return self.inspect_registration(message, now);
        }
        let text = match message {
            Message::Text(text) => text,
            Message::Dropped(drop) => {
                return self.dropped(DropReason::from_ws(drop), "unclassified");
            }
            Message::FrameError(end) => return Verdict::EndSession(EndReason::Frame(end)),
        };
        if text.len() > MAX_MESSAGE_BYTES {
            return self.dropped(DropReason::MessageTooLarge, "unclassified");
        }
        let value = match parse_message(text) {
            Ok(value) => value,
            Err(error) => return self.dropped(DropReason::from_json(error), "unclassified"),
        };
        let capability = match command_capability(&value, Kind::PluginCommand) {
            Ok(capability) => capability,
            Err(reason) => return self.dropped(reason, "unclassified"),
        };
        match capability.status {
            Status::Provided => {}
            Status::Ignored => {
                self.counters.accepted = self.counters.accepted.saturating_add(1);
                return Verdict::Ignored;
            }
            Status::NotProvided => {
                let reason = DropReason::UnsupportedEvent;
                if let Some(count) = self.counters.dropped.get_mut(reason.index()) {
                    *count = count.saturating_add(1);
                }
                return if self.reported_capabilities.insert(capability.id) {
                    Verdict::NotProvided(capability.id)
                } else {
                    Verdict::Drop(reason)
                };
            }
        }
        let command = match Inbound::decode_command(&value, capability) {
            Ok(command) => command,
            Err(reason) => return self.dropped(reason, "unclassified"),
        };
        match self.route(&command) {
            Ok(()) => {
                self.counters.accepted = self.counters.accepted.saturating_add(1);
                Verdict::Accept(command)
            }
            Err(reason) => self.dropped(reason, command.event()),
        }
    }

    fn inspect_registration(&mut self, message: Message<'_>, now: Instant) -> Verdict {
        let failure = |failure| Verdict::EndSession(EndReason::Registration(failure));
        if self.registration_expired(now) {
            return failure(RegistrationFailure::Timeout);
        }
        let text = match message {
            Message::Text(text) => text,
            Message::Dropped(_) => return failure(RegistrationFailure::NotRegistration),
            Message::FrameError(end) => return Verdict::EndSession(EndReason::Frame(end)),
        };
        let Ok(value) = parse_message(text) else {
            return failure(RegistrationFailure::NotRegistration);
        };
        // Exactly `{event, uuid}`.
        let exact =
            matches!(&value, myxstream_ipc::codec::Value::Object(members) if members.len() == 2);
        match Inbound::decode(&value) {
            Ok(Inbound::RegisterPlugin { uuid }) => {
                if exact
                    && constant_time_eq(uuid.expose().as_bytes(), self.token.expose().as_bytes())
                {
                    self.registered = true;
                    self.counters.accepted = self.counters.accepted.saturating_add(1);
                    Verdict::Registered
                } else {
                    failure(RegistrationFailure::Mismatch)
                }
            }
            _ => failure(RegistrationFailure::NotRegistration),
        }
    }

    /// Context, ownership and range checks after shape decoding.
    fn route(&self, command: &Inbound) -> Result<(), DropReason> {
        match command {
            Inbound::RegisterPlugin { .. } => return Err(DropReason::DuplicateRegistration),
            Inbound::SetGlobalSettings { context, .. } | Inbound::GetGlobalSettings { context } => {
                return if constant_time_eq(
                    context.expose().as_bytes(),
                    self.token.expose().as_bytes(),
                ) {
                    Ok(())
                } else {
                    Err(DropReason::GlobalContextMismatch)
                };
            }
            _ => {}
        }
        let Some(context) = command.action_context() else {
            // `openUrl`, `logMessage`: not context-scoped.
            return Ok(());
        };
        let Some(entry) = self.contexts.get(context) else {
            if self.stored.contains(context) {
                return match command {
                    Inbound::SetSettings { .. } | Inbound::GetSettings { .. } => Ok(()),
                    _ => Err(DropReason::HiddenContext),
                };
            }
            return Err(if self.retired.iter().any(|retired| retired == context) {
                DropReason::StaleContext
            } else {
                DropReason::ForeignContext
            });
        };
        match command {
            Inbound::SetFeedback { .. }
            | Inbound::SetFeedbackLayout { .. }
            | Inbound::SetTriggerDescription { .. }
                if entry.controller != Controller::Encoder =>
            {
                Err(DropReason::ControllerMismatch)
            }
            Inbound::SetState { state, .. }
            | Inbound::SetTitle {
                state: Some(state), ..
            }
            | Inbound::SetImage {
                state: Some(state), ..
            } if *state >= entry.states => Err(DropReason::StateOutOfRange),
            Inbound::SwitchToProfile { device, .. } if *device != entry.device => {
                Err(DropReason::DeviceMismatch)
            }
            Inbound::SendToPropertyInspector { .. } if !entry.inspector_open => {
                Err(DropReason::InspectorNotOpen)
            }
            _ => Ok(()),
        }
    }

    fn dropped(&mut self, reason: DropReason, event: &'static str) -> Verdict {
        let plugin = self
            .package
            .as_ref()
            .map_or("unclassified", PackageId::as_str);
        if let Some(count) = self.counters.dropped.get_mut(reason.index()) {
            *count = count.saturating_add(1);
            if reason == DropReason::StateOutOfRange {
                tracing::debug!(
                    %plugin,
                    event,
                    reason = reason.as_str(),
                    "plugin display state out of range"
                );
            } else if reason != DropReason::HiddenContext
                && self.warned.insert((event, reason.index()))
            {
                tracing::warn!(%plugin, event, reason = reason.as_str(), "plugin message dropped");
            }
        }
        Verdict::Drop(reason)
    }
}

/// Compares a received token with the session's without an early exit.
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0_u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

#[cfg(test)]
pub(crate) mod tests;
