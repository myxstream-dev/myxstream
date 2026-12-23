//! The wire budgets.
//!
//! The budgets are wire facts: the size of the **compact product encoding**
//! of the DTOs (the encoder that writes frames, without the
//! newline).
//!
//! **One canonical measure** ([`check_model_budgets`]) serves
//! every entry point: the startup load and `check-config`
//! ([`check_mixer_load`], [`check_profiles_load`]),
//! live mutations and `profile.load` ([`BudgetCheckError::mutation_refusal`]),
//! and restores (through the product store decoder and restore mapper). It measures the
//! model with every channel's history members at their start values
//! (`effectsRevision` 0, no undo or redo), so a value is measured the same
//! whether it is checked live or at the next startup: what a live edit
//! accepted always loads again.
//!
//! **Served messages may exceed the measure by a bounded amount.** A served
//! `Channel` carries its real `effectsRevision` (at most 2^53 − 1, 16
//! digits against the measured `0`) and `canUndo`/`canRedo` (`true` is one
//! byte shorter than the measured `false`): at most
//! [`SERVED_SLACK_PER_CHANNEL`] = 15 bytes more per channel, so a served
//! entity is at most 61,455 bytes (under the 64 KiB structural frame) and a
//! served `MixerState` at most 240 bytes more (inside the 282,444-byte
//! margin of the 4 MiB frame). The frame limits absorb it.
//!
//! **Order:** each `Channel`, then each `Mix`, then each `Route`, in display
//! order, against the 61,440-byte entity budget; then the whole
//! `MixerState` against 2,621,440 bytes. The first excess decides,
//! so an entity excess always wins over a whole-state excess.

use myxstream_ipc::codec;
use myxstream_ipc::dto::audio::errors::{ENTITY_BUDGET, MIXER_STATE_BUDGET};
use myxstream_ipc::dto::audio::model::MixerState;
use myxstream_mixer::model::MixerModel;
use myxstream_mixer::profiles::Profiles;
use myxstream_store::FailureReason;
use serde::Serialize;

use super::ConversionError;
use super::entity::{ChainState, mixer_state};
use crate::error::{AudioError, BudgetedEntity};

/// The first budget a `MixerState` exceeds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BudgetExcess {
    /// The entity at `index` (display order) of kind `entity`.
    Entity {
        /// Channel, mix or route.
        entity: BudgetedEntity,
        /// Its index in display order.
        index: usize,
    },
    /// The whole `MixerState`.
    Model,
}

impl BudgetExcess {
    /// The refusal of a mutation, `profile.load` or a restore: the
    /// entity-budget refusal naming the entity kind, or the whole-state one.
    pub(crate) const fn refusal(self) -> AudioError {
        match self {
            Self::Entity { entity, .. } => AudioError::ItemTooLarge(entity),
            Self::Model => AudioError::MixerStateTooLarge,
        }
    }
}

/// The compact encoded size of `value`, measured without building it. A
/// value the encoder refuses is never served, so it measures as over every
/// budget (fail closed).
pub(super) fn encoded_len<T: Serialize + ?Sized>(value: &T) -> u64 {
    codec::encoded_len(value)
        .ok()
        .and_then(|length| u64::try_from(length).ok())
        .unwrap_or(u64::MAX)
}

/// Checks a converted `state` against the entity and model budgets, in the
/// order above. Only [`check_model_budgets`] calls it with production
/// budgets, on the canonical conversion.
///
/// # Errors
///
/// The first excess.
pub(super) fn check_budgets(state: &MixerState) -> Result<(), BudgetExcess> {
    check_within(state, ENTITY_BUDGET, MIXER_STATE_BUDGET)
}

/// [`check_budgets`] with explicit budgets, so the exact boundaries of both
/// comparisons are testable (the whole-state budget cannot be reached by a state that passes
/// the entity budget at the real budgets; see the tests).
pub(super) fn check_within(
    state: &MixerState,
    entity: u64,
    model: u64,
) -> Result<(), BudgetExcess> {
    if state_len(state, entity)? > model {
        return Err(BudgetExcess::Model);
    }
    Ok(())
}

/// The bytes of a `MixerState` encoding outside its entities and the commas
/// between them: `{"channels":[`, `],"mixes":[`, `],"routes":[` and `]}`
/// (the derived member order of `MixerState`, no member skipped).
const STATE_STRUCTURE: u64 = 38;

/// The encoded length of `state`, derived from its entities' lengths,
/// which are measured first against the `entity` budget in the order
/// above: the first excess is returned. Each entity encodes inside the
/// state exactly as on its own (same encoder, nesting far under 128), so
/// this is the length of the whole encoding without encoding it again. An
/// entity the encoder refuses measures as `u64::MAX` and the sum
/// saturates, so a refused state still measures over every budget.
///
/// # Errors
///
/// The first entity over `entity`, as an entity excess.
pub(super) fn state_len(state: &MixerState, entity: u64) -> Result<u64, BudgetExcess> {
    let channels = list_len(BudgetedEntity::Channel, state.channels.as_slice(), entity)?;
    let mixes = list_len(BudgetedEntity::Mix, state.mixes.as_slice(), entity)?;
    let routes = list_len(BudgetedEntity::Route, state.routes.as_slice(), entity)?;
    Ok(STATE_STRUCTURE
        .saturating_add(channels)
        .saturating_add(mixes)
        .saturating_add(routes))
}

/// The encoded length of `items` inside a JSON array, without the brackets:
/// each item's length plus one comma between adjacent items. The first item
/// over `budget` is an entity excess.
fn list_len<T: Serialize>(
    kind: BudgetedEntity,
    items: &[T],
    budget: u64,
) -> Result<u64, BudgetExcess> {
    let commas = u64::try_from(items.len().saturating_sub(1)).unwrap_or(u64::MAX);
    items
        .iter()
        .enumerate()
        .try_fold(commas, |total, (index, item)| {
            let length = encoded_len(item);
            if length > budget {
                return Err(BudgetExcess::Entity {
                    entity: kind,
                    index,
                });
            }
            Ok(total.saturating_add(length))
        })
}

/// Why a model failed the canonical budget measure (at
/// a load, or for a mutation).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BudgetCheckError {
    /// Over a wire budget: reason `size`.
    Budget(BudgetExcess),
    /// A model value the DTO conversion refused: a defect (the codecs and
    /// the request DTOs share the wire's bounds), reason `bounds` at a load,
    /// logged at `error`.
    Conversion(ConversionError),
}

impl BudgetCheckError {
    /// The `StoreStatus.reason` of this failure.
    pub(crate) const fn reason(self) -> FailureReason {
        match self {
            Self::Budget(_) => FailureReason::Size,
            Self::Conversion(_) => FailureReason::Bounds,
        }
    }

    /// The refusal of a live mutation or `profile.load` whose resulting
    /// model failed: the entity-budget refusal naming the entity kind, the
    /// whole-state refusal, or the core
    /// `Internal error.` for a conversion defect.
    pub(crate) const fn mutation_refusal(self) -> AudioError {
        match self {
            Self::Budget(excess) => excess.refusal(),
            Self::Conversion(_) => AudioError::Internal("a model value failed its wire conversion"),
        }
    }
}

/// The canonical measure of `model` (see the module docs): converted
/// with every chain at [`ChainState::AT_START`], then [`check_budgets`].
/// The engine calls this for every mutation and `profile.load` on the
/// resulting model; the loads call it through [`check_mixer_load`] and
/// [`check_profiles_load`].
///
/// # Errors
///
/// The first budget excess, or a conversion defect (logged at `error`).
pub(crate) fn check_model_budgets(model: &MixerModel) -> Result<(), BudgetCheckError> {
    let state = mixer_state(model, |_| ChainState::AT_START).map_err(|error| {
        tracing::error!(
            item = ?error.item,
            index = error.index,
            field = error.field,
            "a mixer model value failed its wire conversion"
        );
        BudgetCheckError::Conversion(error)
    })?;
    check_budgets(&state).map_err(BudgetCheckError::Budget)
}

/// The budget check for `mixer.toml`: the decoded model's `MixerState`.
///
/// # Errors
///
/// The first failure; [`BudgetCheckError::reason`] is the load's reason.
pub(crate) fn check_mixer_load(model: &MixerModel) -> Result<(), BudgetCheckError> {
    check_model_budgets(model)
}

/// A `mixer-profiles.toml` failure at step 7: the first failing snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ProfileCheckError {
    /// The profile's index in file order.
    pub(crate) profile: usize,
    /// What failed in its snapshot.
    pub(crate) error: BudgetCheckError,
}

/// The budget check for `mixer-profiles.toml`: every snapshot in file
/// order. The first failing snapshot fails the whole file (no row
/// skipping).
///
/// # Errors
///
/// The first failing snapshot and its failure.
pub(crate) fn check_profiles_load(profiles: &Profiles) -> Result<(), ProfileCheckError> {
    profiles
        .profiles
        .iter()
        .enumerate()
        .try_for_each(|(profile, item)| {
            check_model_budgets(&item.snapshot)
                .map_err(|error| ProfileCheckError { profile, error })
        })
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::SERVED_SLACK_PER_CHANNEL;
