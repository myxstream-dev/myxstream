//! The plugin wire's local value types and the helpers that enforce a DTO's
//! cross-member rules and encoded-size cap.
//!
//! - [`Checked`] wraps a DTO whose [`Rules`] (declared order, uniqueness,
//!   invariants) hold and whose compact encoding fits its cap. Its
//!   constructor and its decoder apply the same checks, so a daemon cannot
//!   build an entity a client would refuse, and a client refuses one that
//!   breaks a rule (`InvalidReply`).
//! - [`Controllers`] and [`Containers`] are the "unique" (and "sorted")
//!   arrays of external vocabularies whose Rust enums have no ordering.

use std::cmp::Ordering;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::codec::{self, reject, reject_item};
use crate::error::Reason;
use crate::types::{BoundedVec, Controller, DataUri, ValueError};
use myxstream_actions::manifest::ContainerAcceptance;

/// The cross-member rules of a DTO: the order and uniqueness its arrays
/// declare and its invariants. A reply that breaks one is `InvalidReply`.
pub trait Rules {
    /// Checks every rule.
    ///
    /// # Errors
    ///
    /// Returns the reason a decoder reports for the first broken rule:
    /// `duplicate` for a repeated key, `bad_format` for an order or an
    /// invariant.
    fn check(&self) -> Result<(), Reason>;
}

/// A DTO whose [`Rules`] hold and whose compact UTF-8 encoding, as this
/// crate encodes it, is at most `MAX_BYTES` (no cap when `usize::MAX`).
///
/// The cap is an entity's encoded-byte limit, enforced
/// where the entity is created ([`Checked::new`]) and again on decoding,
/// where a value over it is `too_long` at the entity's own path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Checked<T, const MAX_BYTES: usize = { usize::MAX }>(T);

impl<T: Rules + Serialize, const MAX_BYTES: usize> Checked<T, MAX_BYTES> {
    /// `value`, if its rules hold and it fits the cap.
    ///
    /// # Errors
    ///
    /// Returns the broken rule's reason, or `too_long` over the cap.
    pub fn new(value: T) -> Result<Self, ValueError> {
        admit::<T, MAX_BYTES>(&value).map_err(ValueError::new)?;
        Ok(Self(value))
    }
}

impl<T, const MAX_BYTES: usize> Checked<T, MAX_BYTES> {
    /// The entity's encoded-byte cap (`usize::MAX`: none).
    pub const MAX_BYTES: usize = MAX_BYTES;

    /// The value.
    #[must_use]
    pub const fn get(&self) -> &T {
        &self.0
    }

    /// The value, by value.
    #[must_use]
    pub fn into_inner(self) -> T {
        self.0
    }
}

fn admit<T: Rules + Serialize, const MAX_BYTES: usize>(value: &T) -> Result<(), Reason> {
    value.check()?;
    if MAX_BYTES != usize::MAX && encoded_len(value)? > MAX_BYTES {
        return Err(Reason::TooLong);
    }
    Ok(())
}

/// The compact encoding's length in bytes, as this crate encodes it.
pub(crate) fn encoded_len<T: Serialize + ?Sized>(value: &T) -> Result<usize, Reason> {
    codec::encoded_len(value).map_err(|_| Reason::BadFormat)
}

impl<T: Serialize, const MAX_BYTES: usize> Serialize for Checked<T, MAX_BYTES> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de, T, const MAX_BYTES: usize> Deserialize<'de> for Checked<T, MAX_BYTES>
where
    T: Deserialize<'de> + Rules + Serialize,
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = T::deserialize(deserializer)?;
        admit::<T, MAX_BYTES>(&value).map_err(reject)?;
        Ok(Self(value))
    }
}

/// Whether `items` are strictly increasing under `compare` (sorted, and
/// unique by the compared key).
pub(crate) fn strictly_increasing<T>(items: &[T], compare: impl Fn(&T, &T) -> Ordering) -> bool {
    items
        .windows(2)
        .all(|pair| matches!(pair, [first, second] if compare(first, second) == Ordering::Less))
}

/// Whether no two of `items` are equal under `compare`, in any order.
pub(crate) fn unique_by<T>(items: &[T], compare: impl Fn(&T, &T) -> Ordering) -> bool {
    let mut sorted: Vec<&T> = items.iter().collect();
    sorted.sort_unstable_by(|first, second| compare(first, second));
    sorted
        .windows(2)
        .all(|pair| matches!(pair, [first, second] if compare(first, second) != Ordering::Equal))
}

/// `Ok` when `holds`, else `reason`.
pub(crate) const fn rule(holds: bool, reason: Reason) -> Result<(), Reason> {
    if holds { Ok(()) } else { Err(reason) }
}

/// Checks a non-empty ASCII token of at most `max` bytes, each `allowed`.
pub(crate) fn ascii_token(
    text: &str,
    max: usize,
    allowed: impl Fn(u8) -> bool,
) -> Result<(), ValueError> {
    if text.is_empty() {
        return Err(ValueError::new(Reason::TooShort));
    }
    if text.len() > max {
        return Err(ValueError::new(Reason::TooLong));
    }
    if text.bytes().all(allowed) {
        Ok(())
    } else {
        Err(ValueError::new(Reason::BadFormat))
    }
}

/// The decoded byte cap of a [`PluginIcon`]: 16 KiB.
pub const PLUGIN_ICON_MAX_BYTES: usize = 16 * 1_024;

/// The pixel side cap of a [`PluginIcon`]: 64.
pub const PLUGIN_ICON_MAX_SIDE: u32 = 64;

/// `PluginIcon`: a PNG `DataUri` of at most 16 KiB decoded
/// and 64 px per side, re-encoded by deckd from package art. A member that
/// may have no art is nullable (`Option<PluginIcon>`).
pub type PluginIcon = DataUri<PLUGIN_ICON_MAX_BYTES, PLUGIN_ICON_MAX_SIDE>;

/// The wire order of the controller vocabulary: `Encoder`, `Keypad`, then
/// `Neo`, the order of their names.
const fn controller_rank(controller: Controller) -> u8 {
    match controller {
        Controller::Encoder => 0,
        Controller::Keypad => 1,
        Controller::Neo => 2,
    }
}

/// Compares two controllers in wire order.
pub(crate) fn compare_controllers(first: Controller, second: Controller) -> Ordering {
    controller_rank(first).cmp(&controller_rank(second))
}

/// An array of distinct `Controller` values, `MIN…2` long;
/// with `SORTED`, in wire order (`Encoder` before `Keypad`). `Neo` is
/// admitted only with `NEO`: the built-in catalogue's Infobar action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Controllers<const MIN: usize, const SORTED: bool, const NEO: bool = false>(
    Vec<Controller>,
);

impl<const MIN: usize, const SORTED: bool, const NEO: bool> Controllers<MIN, SORTED, NEO> {
    /// The controllers, if their count, uniqueness and order hold.
    ///
    /// # Errors
    ///
    /// Returns `too_few`, `too_many`, `duplicate`, `bad_format` (order) or
    /// `unknown_value` (`Neo` without `NEO`, not yet a plugin controller).
    pub fn new(controllers: Vec<Controller>) -> Result<Self, ValueError> {
        let controllers = BoundedVec::<Controller, MIN, 2>::new(controllers)?.into_vec();
        check_controllers::<SORTED, NEO>(&controllers)
            .map_err(|(reason, _)| ValueError::new(reason))?;
        Ok(Self(controllers))
    }

    /// The controllers, in input order.
    #[must_use]
    pub fn as_slice(&self) -> &[Controller] {
        &self.0
    }

    /// Whether `controller` is listed.
    #[must_use]
    pub fn contains(&self, controller: Controller) -> bool {
        self.0.contains(&controller)
    }
}

fn check_controllers<const SORTED: bool, const NEO: bool>(
    controllers: &[Controller],
) -> Result<(), (Reason, usize)> {
    // `Neo` is admitted only where `NEO` is set: the deck slot and the
    // built-in Infobar action.
    if let Some(index) = controllers
        .iter()
        .position(|controller| !NEO && *controller == Controller::Neo)
    {
        return Err((Reason::UnknownValue, index));
    }
    for (index, pair) in controllers.windows(2).enumerate() {
        let [first, second] = pair else { continue };
        let order = compare_controllers(*first, *second);
        if order == Ordering::Equal {
            return Err((Reason::Duplicate, index.saturating_add(1)));
        }
        if SORTED && order == Ordering::Greater {
            return Err((Reason::BadFormat, index.saturating_add(1)));
        }
    }
    Ok(())
}

impl<const MIN: usize, const SORTED: bool, const NEO: bool> Serialize
    for Controllers<MIN, SORTED, NEO>
{
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de, const MIN: usize, const SORTED: bool, const NEO: bool> Deserialize<'de>
    for Controllers<MIN, SORTED, NEO>
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let controllers = BoundedVec::<Controller, MIN, 2>::deserialize(deserializer)?.into_vec();
        check_controllers::<SORTED, NEO>(&controllers)
            .map_err(|(reason, index)| reject_item(reason, index))?;
        Ok(Self(controllers))
    }
}

/// The container families a built-in action may sit in
/// (`BuiltinAction.containers`): the built-in manifest values verbatim
/// (`multiAction`, `keyLogic`, `dialStack`, `actionWheel`,
/// `actionTrigger`), parsed by the shared `myxstream-actions` type, unique.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Containers(Vec<ContainerAcceptance>);

impl Containers {
    /// The containers, if none repeats (at most the five families).
    ///
    /// # Errors
    ///
    /// Returns `too_many` or `duplicate`.
    pub fn new(containers: Vec<ContainerAcceptance>) -> Result<Self, ValueError> {
        let containers = BoundedVec::<ContainerAcceptance, 0, 5>::new(containers)?.into_vec();
        if first_repeat(&containers).is_some() {
            return Err(ValueError::new(Reason::Duplicate));
        }
        Ok(Self(containers))
    }

    /// The containers, in manifest order.
    #[must_use]
    pub fn as_slice(&self) -> &[ContainerAcceptance] {
        &self.0
    }
}

/// The index of the first item equal to an earlier one.
fn first_repeat<T: PartialEq>(items: &[T]) -> Option<usize> {
    items.iter().enumerate().find_map(|(index, item)| {
        items
            .get(..index)
            .is_some_and(|earlier| earlier.contains(item))
            .then_some(index)
    })
}

impl Serialize for Containers {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Containers {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let containers =
            BoundedVec::<ContainerAcceptance, 0, 5>::deserialize(deserializer)?.into_vec();
        if let Some(index) = first_repeat(&containers) {
            return Err(reject_item(Reason::Duplicate, index));
        }
        Ok(Self(containers))
    }
}
