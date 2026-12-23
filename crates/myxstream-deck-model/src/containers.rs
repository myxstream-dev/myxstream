//! Provider-neutral container, gesture, and dial-bank rules.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{ContainerViolation, Error};

/// Controller surface used by an action.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Controller {
    /// Keypad action.
    Keypad,
    /// Encoder action.
    Encoder,
    /// Neo Infobar action: display only, only in a page's `infobar` slot.
    Neo,
}

/// Capabilities supplied by an action provider manifest.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent provider-manifest capability flags form the persisted policy input"
)]
pub struct ChildCapabilities {
    /// The child may appear in a multi-action sequence.
    pub multi_action: bool,
    /// The child may appear in a dial stack.
    pub dial_stack: bool,
    /// The child may appear in an action wheel.
    pub action_wheel: bool,
    /// The child is a momentary mute and therefore unsafe in containers.
    pub momentary_mute: bool,
    /// The child itself owns children.
    pub has_children: bool,
}

/// One provider-neutral container child.
#[derive(Clone, Debug, PartialEq)]
pub struct Child<T> {
    /// Opaque provider-owned value.
    pub value: T,
    /// Child capabilities from the provider manifest.
    pub capabilities: ChildCapabilities,
    /// Controller kind.
    pub controller: Controller,
    /// The child's `container.slot`, when its parent owns slots.
    pub slot: Option<ChildSlot>,
    /// The child's stored `container.delays`.
    ///
    /// `None` runs with [`DelayMs::RUNTIME_DEFAULT`] for both delays but adds
    /// nothing to the wait budget.
    pub delays: Option<Delays>,
    /// Explicit wait the provider says this step performs (a Delay step's
    /// duration), counted toward the wait budget. Zero for other steps.
    pub wait_ms: u32,
}

/// A container child's gesture or trigger slot (`container.slot`).
///
/// Stored and sent in `snake_case`: `rotate_ccw`, `press`, `rotate_cw`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildSlot {
    /// Key Logic single press.
    Single,
    /// Key Logic double press.
    Double,
    /// Key Logic hold.
    Hold,
    /// Action Trigger counter-clockwise dial turn.
    RotateCcw,
    /// Action Trigger dial press.
    Press,
    /// Action Trigger clockwise dial turn.
    RotateCw,
}

/// A Multi Action Switch child's list (`container.list`).
///
/// Stored as the integer 0 or 1. An absent `list` reads as [`Self::First`]
/// (a missing `$state` reads as 0).
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(try_from = "u8", into = "u8")]
pub enum SwitchList {
    /// 0: the "First press" list.
    #[default]
    First,
    /// 1: the "Second press" list.
    Second,
}

/// A contained action's set state (`container.state`).
///
/// Stored as an index from 0 to 15. Absence means Toggle.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct SetState(u8);

impl SetState {
    /// Index of the first state.
    pub const FIRST: Self = Self(0);
    /// Index of the second state.
    pub const SECOND: Self = Self(1);
}

impl TryFrom<u8> for SetState {
    type Error = &'static str;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        if usize::from(value) < crate::codec::deck_state::MAX_STATES {
            Ok(Self(value))
        } else {
            Err("container state must be 0 to 15")
        }
    }
}

impl From<SetState> for u8 {
    fn from(value: SetState) -> Self {
        value.0
    }
}

impl TryFrom<u8> for SwitchList {
    type Error = &'static str;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::First),
            1 => Ok(Self::Second),
            _ => Err("container list must be 0 or 1"),
        }
    }
}

impl From<SwitchList> for u8 {
    fn from(value: SwitchList) -> Self {
        match value {
            SwitchList::First => 0,
            SwitchList::Second => 1,
        }
    }
}

/// One container-owned step delay in milliseconds, 0…1000.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct DelayMs(u16);

impl DelayMs {
    /// The largest stored delay.
    /// Consumer: deckd's wire-to-storage conversion of `ContainerData`.
    pub const MAX: u16 = 1_000;
    /// What a step without stored `delays` runs with, for each delay.
    /// Consumer: deckd's Multi Action runtime.
    pub const RUNTIME_DEFAULT: Self = Self(100);

    /// A delay, or `None` above [`Self::MAX`].
    /// Consumer: deckd, filling an omitted wire member with 100 before storing.
    #[must_use]
    pub const fn new(milliseconds: u16) -> Option<Self> {
        if milliseconds <= Self::MAX {
            Some(Self(milliseconds))
        } else {
            None
        }
    }

    /// The delay in milliseconds.
    /// Consumer: deckd's runtime timers and its wire replies.
    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }
}

impl TryFrom<u16> for DelayMs {
    type Error = &'static str;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        Self::new(value).ok_or("container delay must be 0 to 1000 ms")
    }
}

impl From<DelayMs> for u16 {
    fn from(value: DelayMs) -> Self {
        value.0
    }
}

/// A container child's stored step delays (`container.delays`).
///
/// Storage always holds both members; deckd fills a member the wire omitted
/// with 100 before storing.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Delays {
    /// Milliseconds between the step's synthetic press and release.
    pub press_release_ms: DelayMs,
    /// Milliseconds after the step (not after the last step).
    pub after_ms: DelayMs,
    /// Unknown members, preserved without meaning.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Delays {
    /// Stored delays with no unknown members.
    /// Consumer: deckd's wire-to-storage conversion of `ContainerData`.
    #[must_use]
    pub fn new(press_release_ms: DelayMs, after_ms: DelayMs) -> Self {
        Self {
            press_release_ms,
            after_ms,
            extra: Map::new(),
        }
    }

    /// What these stored delays add to the wait budget.
    #[must_use]
    pub fn budget_ms(&self) -> u32 {
        u32::from(self.press_release_ms.get()) + u32::from(self.after_ms.get())
    }
}

/// What a parent container owns about one child (`container`;
/// wire `ContainerData`).
///
/// This is the storage form: `snake_case` keys and absent members left out.
/// `null` members decode as absent.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct ContainerData {
    /// Stored step delays; parents declaring `delays: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delays: Option<Delays>,
    /// Switch list; parents declaring `lists`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<SwitchList>,
    /// Gesture or trigger slot; parents declaring `slots`, where it is required.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<ChildSlot>,
    /// The named state the child is run to; absent means Toggle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<SetState>,
    /// Unknown members, preserved without meaning.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ContainerData {
    /// Whether every member, unknown members included, is absent.
    /// Consumer: deckd's storage writer, with [`Self::into_stored`].
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.delays.is_none()
            && self.list.is_none()
            && self.slot.is_none()
            && self.state.is_none()
            && self.extra.is_empty()
    }

    /// The stored form: a `container` whose members are all absent (or all
    /// null on the wire) is not stored, so every writer produces
    /// the same bytes.
    /// Consumer: deckd's storage writer and wire-to-storage conversion.
    #[must_use]
    pub fn into_stored(self) -> Option<Self> {
        (!self.is_empty()).then_some(self)
    }

    /// Read a control's `container` member in its stored form: absent, `null`
    /// and all-absent read as `None`.
    ///
    /// # Errors
    ///
    /// [`ContainerViolation::Malformed`] when the member is not a well-formed
    /// `ContainerData`.
    pub fn from_control(control: &Value) -> Result<Option<Self>, ContainerViolation> {
        match control.get("container") {
            None | Some(Value::Null) => Ok(None),
            Some(container) => Self::deserialize(container)
                .map(Self::into_stored)
                .map_err(|_| ContainerViolation::Malformed),
        }
    }
}

/// The `container` members a parent owns, derived from the parent's manifest
/// `children` declaration (`delays: true`, `lists`, `slots`), so this crate
/// names no action.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ContainerOwner {
    /// The parent declares `delays: true`.
    pub delays: bool,
    /// The parent's declared `lists` options; empty when it owns no list.
    pub lists: Vec<SwitchList>,
    /// The parent's declared `slots` options; empty when it owns no slot.
    /// A parent that owns slots requires one on every child.
    pub slots: Vec<ChildSlot>,
    /// The parent owns a contained action's set state.
    pub state: bool,
}

/// Check one container child's `container` against what its parent owns.
///
/// # Errors
///
/// [`ContainerViolation::Member`] for a member the parent does not own, a
/// value outside its declared options, or any present `container` (unknown
/// members included, as [`ContainerData::is_empty`] counts them) under a
/// parent that owns nothing; [`ContainerViolation::Required`] for a missing
/// `slot` the parent requires.
pub fn check_container_child(
    container: Option<&ContainerData>,
    owner: &ContainerOwner,
) -> Result<(), ContainerViolation> {
    let empty = ContainerData::default();
    let container = container.unwrap_or(&empty);
    let owns_nothing =
        !owner.delays && owner.lists.is_empty() && owner.slots.is_empty() && !owner.state;
    if (owns_nothing && !container.is_empty())
        || (container.delays.is_some() && !owner.delays)
        || container
            .list
            .is_some_and(|list| !owner.lists.contains(&list))
        || container
            .slot
            .is_some_and(|slot| !owner.slots.contains(&slot))
        || (container.state.is_some() && !owner.state)
    {
        return Err(ContainerViolation::Member);
    }
    if !owner.slots.is_empty() && container.slot.is_none() {
        return Err(ContainerViolation::Required);
    }
    Ok(())
}

/// Refuse `container` on a control that is not a container child: a page
/// slot's control, an unplaced row's control, a gesture's action control or a
/// `dial_bank` member.
///
/// # Errors
///
/// [`ContainerViolation::NotChild`] when a non-empty `container` is present.
pub fn check_not_container_child(
    container: Option<&ContainerData>,
) -> Result<(), ContainerViolation> {
    if container.is_some_and(|container| !container.is_empty()) {
        Err(ContainerViolation::NotChild)
    } else {
        Ok(())
    }
}

/// A container child (wire `ControlSpec` child form) in its storage form,
/// which the container policy reads: `dialBank` → `dial_bank`; `container.delays` with `snake_case`
/// members, an omitted one filled with 100 as deckd stores it; `null`
/// container members dropped, and a container left empty not stored.
/// Every other member is carried as given, so the policy refuses what is
/// malformed. Shared by deckd's `wire.rs` and the CLI's local pre-check.
#[must_use]
pub fn stored_child(child: &Value) -> Value {
    let Some(object) = child.as_object() else {
        // clone: a non-object child is passed on for the policy to refuse.
        return child.clone();
    };
    let mut stored = Map::new();
    for (key, value) in object {
        match key.as_str() {
            "dialBank" => {
                // clone: the stored form is a separate value; the wire form stays borrowed.
                stored.insert(String::from("dial_bank"), value.clone());
            }
            "container" => {
                if let Some(container) = stored_container(value) {
                    stored.insert(key.to_owned(), container);
                }
            }
            _ => {
                // clone: as above.
                stored.insert(key.to_owned(), value.clone());
            }
        }
    }
    Value::Object(stored)
}

/// A wire `ContainerData` in its storage form; `None` when nothing is left.
fn stored_container(value: &Value) -> Option<Value> {
    let object = match value {
        Value::Null => return None,
        Value::Object(object) => object,
        // clone: a malformed container is passed on for the policy to refuse.
        other => return Some(other.clone()),
    };
    let mut stored = Map::new();
    for (key, member) in object {
        match (key.as_str(), member) {
            (_, Value::Null) => {}
            ("delays", Value::Object(delays)) => {
                let filled = |name: &str| {
                    // clone: the stored delay is a separate value.
                    delays.get(name).cloned().unwrap_or(Value::from(100))
                };
                let mut snake = Map::new();
                snake.insert(String::from("press_release_ms"), filled("pressReleaseMs"));
                snake.insert(String::from("after_ms"), filled("afterMs"));
                stored.insert(key.to_owned(), Value::Object(snake));
            }
            _ => {
                // clone: list, slot and anything else are carried as given.
                stored.insert(key.to_owned(), member.clone());
            }
        }
    }
    (!stored.is_empty()).then_some(Value::Object(stored))
}

/// Multi-action step timing behaviour.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SequenceOptions {
    /// Per-step timeout.
    pub timeout_ms: u16,
}

impl Default for SequenceOptions {
    fn default() -> Self {
        Self { timeout_ms: 5_000 }
    }
}

/// The wait budget of one Multi Action, or of each Switch list.
/// Consumer: the deckd/GUI delay counter (`n/32 · d/30000 ms delay`).
pub const MAX_TOTAL_WAIT_MS: u32 = 30_000;

/// Validate a multi-action sequence or switch branch.
///
/// # Errors
///
/// Rejects invalid counts, timing, wait budget, nesting, controller, or
/// capabilities.
pub fn validate_sequence<T>(children: &[Child<T>], options: SequenceOptions) -> Result<(), Error> {
    if children.len() > 32
        || !valid_timeout(options)
        || wait_budget_ms(children) > MAX_TOTAL_WAIT_MS
    {
        return Err(Error::Invalid("invalid multi action"));
    }
    validate_children(children, Controller::Keypad, |capabilities| {
        capabilities.multi_action
    })
}

/// Validate both lists of a multi-action switch.
///
/// Either list may be empty; each is capped at 32 and has its own wait
/// budget, and their combined count must be at most 64.
///
/// # Errors
///
/// Rejects invalid combined or per-list counts, timing, wait budget, nesting,
/// controller, or capabilities.
pub fn validate_switch<T>(
    first: &[Child<T>],
    second: &[Child<T>],
    options: SequenceOptions,
) -> Result<(), Error> {
    let total = first.len().saturating_add(second.len());
    if first.len() > 32
        || second.len() > 32
        || total > 64
        || !valid_timeout(options)
        || wait_budget_ms(first) > MAX_TOTAL_WAIT_MS
        || wait_budget_ms(second) > MAX_TOTAL_WAIT_MS
    {
        return Err(Error::Invalid("invalid multi action switch"));
    }
    validate_children(first, Controller::Keypad, |capabilities| {
        capabilities.multi_action
    })?;
    validate_children(second, Controller::Keypad, |capabilities| {
        capabilities.multi_action
    })
}

/// Every explicit wait plus every stored `delays`; a step without stored
/// delays adds nothing.
fn wait_budget_ms<T>(children: &[Child<T>]) -> u32 {
    children.iter().fold(0_u32, |total, child| {
        total
            .saturating_add(child.wait_ms)
            .saturating_add(child.delays.as_ref().map_or(0, Delays::budget_ms))
    })
}

fn valid_timeout(options: SequenceOptions) -> bool {
    (100..=10_000).contains(&options.timeout_ms)
}

/// Validate a random-action child list.
///
/// # Errors
///
/// Rejects invalid count, nesting, controller, or capabilities.
pub fn validate_random<T>(children: &[Child<T>]) -> Result<(), Error> {
    if children.len() > 32 {
        return Err(Error::Invalid("invalid random action"));
    }
    validate_children(children, Controller::Keypad, |capabilities| {
        capabilities.multi_action
    })
}

/// Validate key-logic single/double/hold slots.
///
/// # Errors
///
/// Rejects duplicates, invalid slots, count, nesting, or capabilities.
pub fn validate_key_logic<T>(children: &[Child<T>]) -> Result<(), Error> {
    validate_unique_slots(
        children,
        &[ChildSlot::Single, ChildSlot::Double, ChildSlot::Hold],
        3,
    )?;
    validate_children(children, Controller::Keypad, |capabilities| {
        capabilities.multi_action
    })
}

/// Validate a 1–16 child dial stack.
///
/// # Errors
///
/// Rejects invalid count, nesting, controller, or capabilities.
pub fn validate_dial_stack<T>(children: &[Child<T>]) -> Result<(), Error> {
    if children.len() > 16 {
        return Err(Error::Invalid("invalid dial stack"));
    }
    validate_children(children, Controller::Encoder, |capabilities| {
        capabilities.dial_stack
    })
}

/// Validate a 1–16 child action wheel.
///
/// # Errors
///
/// Rejects invalid count, nesting, controller, or capabilities.
pub fn validate_action_wheel<T>(children: &[Child<T>]) -> Result<(), Error> {
    if children.len() > 16 {
        return Err(Error::Invalid("invalid action wheel"));
    }
    validate_children(children, Controller::Keypad, |capabilities| {
        capabilities.action_wheel
    })
}

/// Validate action-trigger rotate/press slots.
///
/// # Errors
///
/// Rejects duplicates, invalid slots, count, nesting, or capabilities.
pub fn validate_action_trigger<T>(children: &[Child<T>]) -> Result<(), Error> {
    validate_unique_slots(
        children,
        &[ChildSlot::RotateCcw, ChildSlot::Press, ChildSlot::RotateCw],
        3,
    )?;
    validate_children(children, Controller::Keypad, |capabilities| {
        capabilities.action_wheel
    })
}

fn validate_children<T>(
    children: &[Child<T>],
    controller: Controller,
    allowed: impl Fn(ChildCapabilities) -> bool,
) -> Result<(), Error> {
    if children.iter().any(|child| {
        child.controller != controller
            || !allowed(child.capabilities)
            || child.capabilities.has_children
            || child.capabilities.momentary_mute
    }) {
        return Err(Error::Invalid("unsupported container child"));
    }
    Ok(())
}

fn validate_unique_slots<T>(
    children: &[Child<T>],
    allowed: &[ChildSlot],
    maximum: usize,
) -> Result<(), Error> {
    if children.len() > maximum {
        return Err(Error::Invalid("invalid container slots"));
    }
    let mut seen = Vec::new();
    for child in children {
        let Some(slot) = child.slot else {
            return Err(Error::Invalid("missing container slot"));
        };
        if !allowed.contains(&slot) || seen.contains(&slot) {
            return Err(Error::Invalid("invalid container slot"));
        }
        seen.push(slot);
    }
    Ok(())
}

/// Advance a runtime-only dial-bank selection, wrapping in either direction.
#[must_use]
pub fn rotate_selection(current: usize, delta: i32, child_count: usize) -> usize {
    if child_count == 0 {
        return 0;
    }
    let count = i64::try_from(child_count).unwrap_or(i64::MAX);
    let current = i64::try_from(current % child_count).unwrap_or_default();
    let next = (current + i64::from(delta)).rem_euclid(count);
    usize::try_from(next).unwrap_or_default()
}

#[cfg(test)]
mod tests;
