//! One appeared built-in context: its validated binding and its runtime
//! memory (per-slot state, never persisted).

use std::collections::HashMap;

use myxstream_actions::presentation::{MemberState, MultimediaState};
use myxstream_actions::{
    ActionUuid, ContextId, Controller, DeviceId, Settings,
    events::{ChildBinding, ContextBinding},
    manifest::{Catalogue, ContainerAcceptance},
};
use myxstream_deck_model::containers::{ChildSlot, ContainerData, SwitchList};
use serde_json::Value;
use tokio::task::AbortHandle;

use crate::{
    Error,
    manifests::{self, ActionKind},
    validators::{TimeZoneCatalog, Validators},
};

use super::services::{ControlRow, DisplayState};

/// Whether stored settings can run.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Validity {
    /// Canonical settings.
    Valid(Settings),
    /// Placed without its required input: shows "Configure action", never
    /// runs. It keeps the stored settings, unvalidated, for the parts of a
    /// face that do not need the missing input.
    Unconfigured(Settings),
    /// Refused by the validators.
    Invalid,
}

impl Validity {
    pub(crate) fn of(
        validators: &Validators,
        uuid: &ActionUuid,
        controller: Controller,
        settings: &Settings,
        zones: &dyn TimeZoneCatalog,
    ) -> Self {
        match validators.validate(uuid, controller, settings, zones) {
            Ok(canonical) => Self::Valid(canonical),
            // clone: the unconfigured control keeps its own copy of the stored settings.
            Err(Error::Unconfigured(_)) => Self::Unconfigured(settings.clone()),
            Err(_) => Self::Invalid,
        }
    }

    pub(crate) fn of_stored(
        validators: &Validators,
        uuid: &ActionUuid,
        controller: Controller,
        settings: &Settings,
        zones: &dyn TimeZoneCatalog,
    ) -> Self {
        match validators.validate_stored(uuid, controller, settings, zones) {
            Ok(canonical) => Self::Valid(canonical),
            // clone: an unconfigured context retains the persisted settings for its face.
            Err(Error::Unconfigured(_)) => Self::Unconfigured(settings.clone()),
            Err(_) => Self::Invalid,
        }
    }

    pub(crate) fn settings(&self) -> Option<&Settings> {
        match self {
            Self::Valid(settings) => Some(settings),
            Self::Unconfigured(_) | Self::Invalid => None,
        }
    }

    /// Settings safe to inspect for presentation, including the choices
    /// already authored on a control that still needs a required input.
    pub(crate) fn face_settings(&self) -> Option<&Settings> {
        match self {
            Self::Valid(settings) | Self::Unconfigured(settings) => Some(settings),
            Self::Invalid => None,
        }
    }
}

/// One control held by a context's control.
#[derive(Clone, Debug)]
pub(crate) struct Child {
    /// The child's persisted control id; keys its own two-state memory.
    pub(crate) id: String,
    pub(crate) uuid: ActionUuid,
    /// `None` for an action this provider does not own.
    pub(crate) kind: Option<ActionKind>,
    /// An admitted child owned by another provider.
    pub(crate) external: bool,
    /// A retired built-in id, distinct from a foreign action this provider
    /// must continue to treat as an invalid container member.
    pub(crate) missing: bool,
    /// The controller the child runs as.
    pub(crate) controller: Controller,
    pub(crate) settings: Validity,
    /// Whether this action satisfies Key Logic's child-admission policy.
    pub(crate) logic_accepted: bool,
    pub(crate) container: ContainerData,
    pub(crate) title: String,
    /// The child's complete authored appearance, one entry per state.
    pub(crate) states: Vec<MemberState>,
    /// The action's manifest state faces (composition identity), already in
    /// the renderer's trusted `glyph:` namespace.
    pub(crate) faces: Vec<String>,
}

impl Child {
    pub(crate) fn face(&self, state: u16) -> &str {
        self.faces
            .get(usize::from(state).min(self.faces.len().saturating_sub(1)))
            .map_or("", String::as_str)
    }

    pub(crate) fn slot(&self) -> Option<ChildSlot> {
        self.container.slot
    }

    pub(crate) fn list(&self) -> SwitchList {
        self.container.list.unwrap_or_default()
    }
}

impl Context {
    pub(super) fn needs_setup(&self) -> bool {
        matches!(self.settings, Validity::Unconfigured(_))
            || self
                .children
                .iter()
                .chain(self.bank.iter())
                .chain(self.double_press.iter())
                .chain(self.hold.iter())
                .any(|child| matches!(child.settings, Validity::Unconfigured(_)))
    }
}

/// A momentary Mute key's progress.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Momentary {
    #[default]
    Idle,
    /// Down, not yet a tap or a hold; the timer carries `token`.
    Pending { token: u64, target: Settings },
    /// Holding `target` muted; release restores `restore`.
    Held(Hold),
}

/// What one held momentary key must put back.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Hold {
    pub(crate) target: Settings,
    pub(crate) restore: bool,
    /// The value came from the rows and the setMute reply may correct it.
    pub(crate) from_rows: bool,
    /// The hold's own mute has been dispatched (or failed).
    pub(crate) settled: bool,
}

/// Key Logic's gesture recogniser, also used by a key whose
/// Double press or Hold is an action.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Logic {
    /// The armed Hold timer.
    pub(crate) hold_token: Option<u64>,
    /// The Hold ran; the release ends the gesture.
    pub(crate) hold_fired: bool,
    /// A Single waiting out the double-press window.
    pub(crate) single_token: Option<u64>,
    /// The second press: Double runs on its release.
    pub(crate) double_armed: bool,
}

/// A running container run (one per slot).
#[derive(Debug)]
pub(crate) struct Run {
    pub(crate) id: u64,
    pub(crate) abort: AbortHandle,
}

/// A running countdown (Timer, or a Clocks dial's timer).
#[derive(Debug)]
pub(crate) struct Countdown {
    /// When it reaches zero.
    pub(crate) deadline: tokio::time::Instant,
    /// The same deadline on the wall clock, stable across provider ticks.
    pub(crate) wall_deadline_unix_millis: i64,
    pub(crate) token: u64,
    pub(crate) ticker: AbortHandle,
    /// What plays at zero.
    pub(crate) sound: Option<Settings>,
    /// Whether expiry shows the Clocks dial's ten-second completion caption.
    pub(crate) show_done: bool,
}

/// A failed audio press whose readout yields back to live feedback.
#[derive(Debug)]
pub(crate) struct AudioFailure {
    pub(crate) token: u64,
    pub(crate) target: Settings,
    pub(crate) observed: Option<ControlRow>,
    pub(crate) connected: bool,
}

/// The target state observed when a live-state action failed. A later host
/// change clears the report only when this exact target changes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LiveFailure {
    Display {
        target: String,
        observed: Option<DisplayState>,
    },
    Virtual {
        target: String,
        observed: Option<bool>,
    },
}

/// A context's runtime memory.
#[derive(Debug, Default)]
pub(crate) struct Memory {
    /// The slot's own state (handler built-ins, Switch, clocks).
    pub(crate) state: u16,
    /// The last gesture report.
    pub(crate) report: Option<String>,
    /// Whether `report` is a failure (a handler error or a container refusing
    /// the gesture) rather than a successful action's status.
    pub(crate) report_failed: bool,
    /// The Trigger slot currently running and its transient feedback frame.
    pub(crate) trigger_feedback: Option<myxstream_actions::presentation::TriggerFeedback>,
    pub(crate) trigger_feedback_generation: u64,
    /// The expiry token for a successful container completion report.
    pub(crate) completion_token: Option<u64>,
    /// The child chosen by the previous Random Action run.
    pub(crate) last_random_child: Option<usize>,
    /// Presses ignored while this container is already running.
    pub(crate) busy_presses: u64,
    /// A transient audio failure report and the row image it outranks.
    pub(crate) audio_failure: Option<AudioFailure>,
    /// A failed Sleep or Toggle Virtual Deck write and its observed target.
    pub(crate) live_failure: Option<LiveFailure>,
    /// The timer token and display mode of a transient action report.
    pub(crate) face_failure: Option<FaceFailure>,
    /// A key press is down.
    pub(crate) key_down: bool,
    /// The armed repeat timer for an increase/decrease Volume key.
    pub(crate) volume_repeat: Option<u64>,
    /// A 600 ms next/previous chip on a Multimedia encoder.
    pub(crate) media_flash: Option<(MultimediaState, u64)>,
    /// The last changed Brightness value and the one-shot expiry token.
    pub(crate) brightness_feedback: Option<(u8, u64)>,
    /// The brightness and display state this appeared context last observed.
    pub(crate) brightness_snapshot: Option<(Option<u8>, DisplayState)>,
    /// A dial press is down; `true` once a turn or tap consumed it.
    pub(crate) dial: Option<bool>,
    pub(crate) momentary: Momentary,
    pub(crate) logic: Logic,
    pub(crate) run: Option<Run>,
    /// A composition's selection.
    pub(crate) active_child: usize,
    /// Children's own two-state memory, by child id.
    pub(crate) child_state: HashMap<String, u16>,
    /// Countdowns by owner: `""` for the slot, else the child id.
    pub(crate) countdowns: HashMap<String, Countdown>,
    /// A Timer expiry has queued its sound and is awaiting the host answer.
    pub(crate) pending_timer_sound: bool,
    /// Expired Clocks dial captions by owner, holding their expiry tokens.
    pub(crate) clock_timer_done: HashMap<String, u64>,
    /// The latest path probe by owner (`""` for the slot). The token fences
    /// replies from a replaced binding.
    pub(crate) probes: HashMap<String, (u64, Option<super::system::PathProbe>)>,
}

/// One bounded action report timer and its presentation mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FaceFailure {
    /// The ordinary action face remains behind the transient report.
    Overlay(u64),
    /// A successful result that takes the live readout's place in the band.
    OneShot(u64),
    /// A short failure result in the band, independent of the full report.
    FailureBand(u64),
}

impl FaceFailure {
    pub(crate) const fn token(self) -> u64 {
        match self {
            Self::Overlay(token) | Self::OneShot(token) | Self::FailureBand(token) => token,
        }
    }

    pub(crate) const fn readout_live(self) -> bool {
        matches!(self, Self::OneShot(_) | Self::FailureBand(_))
    }
}

/// One appeared context.
#[derive(Debug)]
pub(crate) struct Context {
    /// The exact stored deployment this context was built from.
    pub(crate) binding: ContextBinding,
    /// Hidden retained contexts run background work but emit no presentation.
    pub(crate) visible: bool,
    pub(crate) uuid: ActionUuid,
    pub(crate) kind: ActionKind,
    pub(crate) controller: Controller,
    pub(crate) device: DeviceId,
    pub(crate) settings: Validity,
    pub(crate) children: Vec<Child>,
    pub(crate) double_press: Option<Child>,
    pub(crate) hold: Option<Child>,
    pub(crate) bank: Vec<Child>,
    /// The authored initial state, shown by actions without live state.
    pub(crate) initial_state: u16,
    /// Key Logic, or a key with gesture actions, runs only when every
    /// control it would run is a valid Key Logic child (the whole list is
    /// validated before any run).
    pub(crate) logic_valid: bool,
    /// The only reason `logic_valid` is false is a retired built-in child.
    /// Presentation can then name the missing step without weakening the
    /// fail-closed gesture preflight.
    pub(crate) logic_missing: bool,
    pub(crate) memory: Memory,
}

impl Context {
    /// Builds a context from its binding, or `None` for an action this
    /// provider does not own.
    pub(crate) fn new(
        binding: &ContextBinding,
        catalogue: &Catalogue,
        validators: &Validators,
        zones: &dyn TimeZoneCatalog,
    ) -> Option<Self> {
        if binding.action.plugin.as_str() != manifests::ids::PROVIDER {
            return None;
        }
        let kind = manifests::classify(&binding.action.action)?;
        let settings = Validity::of_stored(
            validators,
            &binding.action.action,
            binding.controller,
            &binding.settings,
            zones,
        );
        let child = |binding: &ChildBinding, controller: Controller| {
            Child::new(binding, controller, catalogue, validators, zones)
        };
        // A container child runs as its parent declares: Encoder for a Dial
        // Stack, Keypad otherwise.
        let composition = &binding.composition;
        let gesture = |entry: &Option<ChildBinding>| {
            entry.as_ref().map(|entry| child(entry, Controller::Keypad))
        };
        let double_press = gesture(&composition.double_press);
        let hold = gesture(&composition.hold);
        let mut children: Vec<Child> = composition
            .children
            .iter()
            .map(|entry| child(entry, Controller::Keypad))
            .collect();
        if kind == ActionKind::KeyLogic {
            for entry in &mut children {
                entry.logic_accepted = logic_child_valid(catalogue, entry);
            }
        }
        let (logic_valid, logic_missing) = if kind == ActionKind::KeyLogic {
            logic_validity(catalogue, &children, false)
        } else if double_press.is_some() || hold.is_some() {
            let top_valid =
                logic_action_valid(catalogue, &binding.action.action, Some(kind), &settings);
            let any_missing = double_press
                .iter()
                .chain(hold.iter())
                .any(|entry| entry.missing);
            let any_invalid = !top_valid
                || double_press
                    .iter()
                    .chain(hold.iter())
                    .filter(|entry| !entry.missing)
                    .any(|entry| !logic_child_valid(catalogue, entry));
            (!any_missing && !any_invalid, any_missing && !any_invalid)
        } else {
            (true, false)
        };
        // A Switch starts on the list deckd hands it; with both lists empty
        // it is on First press.
        let state = match kind {
            ActionKind::Switch if !children.is_empty() => binding.state.unwrap_or(0).min(1),
            ActionKind::HotkeySwitch => binding.state.unwrap_or(0).min(1),
            _ => 0,
        };
        Some(Self {
            // clone: the context retains the exact deployment for background-lifetime comparison.
            binding: binding.clone(),
            visible: true,
            // clone: the context keeps its own copy of the binding value.
            uuid: binding.action.action.clone(),
            kind,
            controller: binding.controller,
            // clone: the context keeps its own copy of the binding value.
            device: binding.device.clone(),
            settings,
            children,
            double_press,
            hold,
            bank: composition
                .bank
                .iter()
                .map(|entry| child(entry, Controller::Encoder))
                .collect(),
            initial_state: binding.state.unwrap_or(0),
            logic_valid,
            logic_missing,
            // A fresh selection starts at the first member; `Actor::appear`
            // restores same-control redeploys by child id.
            memory: Memory {
                state,
                ..Memory::default()
            },
        })
    }

    /// Whether the key runs Key Logic: a Key Logic control, or a key whose
    /// Double press or Hold is an action.
    pub(crate) fn has_logic(&self) -> bool {
        self.kind == ActionKind::KeyLogic || self.double_press.is_some() || self.hold.is_some()
    }

    /// A composition's children: Dial Stack members, else `children`.
    pub(crate) fn composition_children(&self) -> &[Child] {
        if self.kind == ActionKind::DialBank && !self.bank.is_empty() {
            &self.bank
        } else {
            &self.children
        }
    }

    /// Whether `owner` names a Timer action inside this deployed context.
    pub(crate) fn timer_owner(&self, owner: &str) -> bool {
        if owner.is_empty() {
            return self.kind == ActionKind::Timer;
        }
        self.children
            .iter()
            .chain(self.bank.iter())
            .chain(self.double_press.iter())
            .chain(self.hold.iter())
            .any(|child| child.id == owner && child.kind == Some(ActionKind::Timer))
    }

    /// Why a fail-closed key container cannot run. A genuine validation
    /// failure deliberately outranks a missing child when both are present.
    pub(crate) fn key_container_issue(&self) -> Option<ContainerIssue> {
        if !matches!(self.settings, Validity::Valid(_)) {
            return Some(ContainerIssue::Invalid);
        }
        children_issue(self.kind, &self.children)
    }

    /// Why a Key Logic slot cannot run. An empty slot has no issue and
    /// performs no action.
    pub(crate) fn logic_slot_issue(&self, slot: ChildSlot) -> Option<ContainerIssue> {
        let child = self
            .children
            .iter()
            .find(|child| child.slot() == Some(slot))?;
        child_issue(child, !child.logic_accepted)
    }

    /// Why Key Logic or a key's gesture slots cannot run.
    pub(crate) fn logic_issue(&self) -> Option<ContainerIssue> {
        if !self.logic_valid && self.logic_missing {
            Some(ContainerIssue::Missing)
        } else if !self.logic_valid {
            Some(ContainerIssue::Invalid)
        } else if self.kind == ActionKind::KeyLogic {
            children_issue(self.kind, &self.children)
        } else {
            None
        }
    }

    /// Why one Action Trigger slot cannot run. Other slots do not
    /// participate in this preflight.
    pub(crate) fn trigger_slot_issue(&self, slot: ChildSlot) -> Option<ContainerIssue> {
        let child = self
            .children
            .iter()
            .find(|child| child.slot() == Some(slot))?;
        child_issue(child, false)
    }
}

/// A built-in container's static presentation diagnosis.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ContainerIssue {
    Missing,
    Invalid,
    ConfigureStep(usize),
    ConfigureSlot(&'static str),
}

impl ContainerIssue {
    pub(crate) fn text(self) -> String {
        match self {
            Self::Missing => String::from(super::outcome::MISSING_ACTION),
            Self::Invalid => String::from(super::outcome::INVALID_SEQUENCE),
            Self::ConfigureStep(position) => format!("Set up action {position}"),
            Self::ConfigureSlot(label) => format!("Configure {label}"),
        }
    }

    pub(crate) const fn is_missing(self) -> bool {
        matches!(self, Self::Missing)
    }
}

fn children_issue(kind: ActionKind, children: &[Child]) -> Option<ContainerIssue> {
    let invalid = children.iter().any(|child| {
        !child.missing
            && (!child.external && child.kind.is_none() || child.settings == Validity::Invalid)
    });
    if invalid {
        Some(ContainerIssue::Invalid)
    } else if children.iter().any(|child| child.missing) {
        Some(ContainerIssue::Missing)
    } else {
        children.iter().enumerate().find_map(|(position, child)| {
            matches!(child.settings, Validity::Unconfigured(_)).then(|| match kind {
                ActionKind::Switch => {
                    let list = child.list();
                    let position = children
                        .iter()
                        .take(position + 1)
                        .filter(|candidate| candidate.list() == list)
                        .count();
                    ContainerIssue::ConfigureStep(position)
                }
                ActionKind::KeyLogic | ActionKind::DialTrigger => child
                    .slot()
                    .map_or(ContainerIssue::ConfigureStep(position + 1), |slot| {
                        ContainerIssue::ConfigureSlot(slot_label(slot))
                    }),
                _ => ContainerIssue::ConfigureStep(position + 1),
            })
        })
    }
}

fn child_issue(child: &Child, policy_invalid: bool) -> Option<ContainerIssue> {
    if child.missing {
        Some(ContainerIssue::Missing)
    } else if policy_invalid
        || !child.external && child.kind.is_none()
        || child.settings == Validity::Invalid
    {
        Some(ContainerIssue::Invalid)
    } else if matches!(child.settings, Validity::Unconfigured(_)) {
        child
            .slot()
            .map_or(Some(ContainerIssue::ConfigureStep(1)), |slot| {
                Some(ContainerIssue::ConfigureSlot(slot_label(slot)))
            })
    } else {
        None
    }
}

const fn slot_label(slot: ChildSlot) -> &'static str {
    match slot {
        ChildSlot::Single => "Single press",
        ChildSlot::Double => "Double press",
        ChildSlot::Hold => "Hold",
        ChildSlot::RotateCcw => "Turn left",
        ChildSlot::Press => "Press",
        ChildSlot::RotateCw => "Turn right",
    }
}

impl Child {
    fn new(
        binding: &ChildBinding,
        controller: Controller,
        catalogue: &Catalogue,
        validators: &Validators,
        zones: &dyn TimeZoneCatalog,
    ) -> Self {
        let owned = binding.action.plugin.as_str() == manifests::ids::PROVIDER;
        let kind = owned
            .then(|| manifests::classify(&binding.action.action))
            .flatten();
        let external = !owned && binding.available;
        let missing = (owned && kind.is_none()) || (!owned && !binding.available);
        // The built-in default face is applied at display time.
        // Composition children therefore carry a glyph
        // reference, not the manifest's bare icon name (which is otherwise
        // indistinguishable from an authored asset reference).
        let faces = owned
            .then(|| {
                catalogue.manifests.iter().find_map(|category| {
                    let action = category
                        .actions
                        .iter()
                        .find(|action| action.uuid == binding.action.action)?;
                    let role = category.extension.as_ref()?.role.as_str();
                    Some(
                        action
                            .states
                            .iter()
                            .map(|state| {
                                if state.image.is_empty() {
                                    String::new()
                                } else if role == "nav" {
                                    format!("glyph:{}:{role}:nav", state.image)
                                } else {
                                    format!("glyph:{}:{role}", state.image)
                                }
                            })
                            .collect(),
                    )
                })
            })
            .flatten()
            .unwrap_or_default();
        let settings = if external {
            // clone: the opaque provider settings belong to this child context.
            Validity::Valid(binding.settings.clone())
        } else if kind.is_some() {
            Validity::of_stored(
                validators,
                &binding.action.action,
                controller,
                &binding.settings,
                zones,
            )
        } else {
            Validity::Invalid
        };
        let container =
            // clone: the context keeps its own copy of the binding value.
            serde_json::from_value::<ContainerData>(Value::Object(binding.container.clone()))
                .unwrap_or_default();
        Self {
            // clone: the context keeps its own copy of the binding value.
            id: binding.id.clone(),
            // clone: the child keeps its own copy of the binding value.
            uuid: binding.action.action.clone(),
            kind,
            external,
            missing,
            controller,
            settings,
            logic_accepted: true,
            container,
            // clone: the context keeps its own copy of the binding value.
            title: binding.title.clone(),
            // clone: the child owns the complete authored state catalogue.
            states: binding.states.clone(),
            faces,
        }
    }
}

impl Child {
    pub(crate) fn state(
        &self,
        state: u16,
        fallback_title: String,
        fallback_image: String,
    ) -> MemberState {
        self.states
            .get(usize::from(state).min(self.states.len().saturating_sub(1)))
            .cloned()
            .unwrap_or_else(|| MemberState {
                title: myxstream_actions::presentation::MemberTitle {
                    text: fallback_title,
                    ..myxstream_actions::presentation::MemberTitle::default()
                },
                image: fallback_image,
                ..MemberState::default()
            })
    }
}

/// Whether a Key Logic child (or gesture action) is acceptable: a built-in
/// action the Key Logic declaration accepts, not invalid, Mute toggle-only.
fn logic_child_valid(catalogue: &Catalogue, entry: &Child) -> bool {
    entry.external
        || entry.settings != Validity::Invalid
            && logic_action_valid(catalogue, &entry.uuid, entry.kind, &entry.settings)
}

fn logic_validity(catalogue: &Catalogue, entries: &[Child], require_child: bool) -> (bool, bool) {
    if require_child && entries.is_empty() {
        return (false, false);
    }
    let any_missing = entries.iter().any(|entry| entry.missing);
    let any_invalid = entries
        .iter()
        .filter(|entry| !entry.missing)
        .any(|entry| !logic_child_valid(catalogue, entry));
    (!any_missing && !any_invalid, any_missing && !any_invalid)
}

fn logic_action_valid(
    catalogue: &Catalogue,
    uuid: &ActionUuid,
    kind: Option<ActionKind>,
    settings: &Validity,
) -> bool {
    let accepted = manifests::find_action(catalogue, uuid)
        .and_then(|action| action.extension.as_ref())
        .is_some_and(|extension| {
            extension
                .containers
                .contains(&ContainerAcceptance::KeyLogic)
        });
    let momentary = kind == Some(ActionKind::AudioMute)
        && settings
            .settings()
            .and_then(|settings| settings.get("behaviour"))
            .and_then(Value::as_str)
            == Some("momentary");
    kind.is_some() && accepted && !momentary
}

/// Unused contexts are dropped by id.
pub(crate) type Contexts = HashMap<ContextId, Context>;
