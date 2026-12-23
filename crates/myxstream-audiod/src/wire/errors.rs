//! [`AudioError`] → its fixed wire row.
//!
//! Each variant maps to exactly one `myxstream-ipc` site constructor, so
//! code, kind, sentence and `data` members are the table's by construction.
//! The not-found rows for a channel, mix or route carry the requested
//! `TargetId`, which includes ids that are
//! not `AudioId`s. Any other domain value outside its
//! wire type (an entity id that is not an `AudioId`, a node name that is not
//! a `NodeName`) is a defect: it becomes the core
//! `-32603 Internal error.` and is logged at `error` without the value.

use myxstream_ipc::dto::audio::errors::{self as site, BudgetEntity, HostEntity, ItemEntity};
use myxstream_ipc::dto::audio::target::ControlTarget;
use myxstream_ipc::dto::audio::values::{NodeName, TargetId};
use myxstream_ipc::error::{RpcError, ToRpc};
use myxstream_ipc::types::{AudioId, BoundedVec, Count};
use myxstream_mixer::model::LevelTarget;

use super::FieldError;
use super::state::{own_store, store_failure};
use crate::error::{AudioError, BudgetedEntity, ConfirmedItem, FailedHost};

fn id(value: &str) -> Result<AudioId, FieldError> {
    AudioId::new(value).map_err(|_| FieldError("id"))
}

fn node(value: &str) -> Result<NodeName, FieldError> {
    NodeName::new(value).map_err(|_| FieldError("name"))
}

fn revision(value: u64) -> Result<Count, FieldError> {
    Count::new(value).ok_or(FieldError("currentRevision"))
}

fn target_id(value: &str) -> Result<TargetId, FieldError> {
    TargetId::new(value).map_err(|_| FieldError("target"))
}

/// The request's control target as the wire carries it in the output volume and mute refusals.
fn target(value: &LevelTarget) -> Result<ControlTarget, FieldError> {
    Ok(match value {
        LevelTarget::Input { channel_id } => ControlTarget::Input {
            channel_id: target_id(channel_id)?,
        },
        LevelTarget::Output { mix_id } => ControlTarget::Output {
            mix_id: target_id(mix_id)?,
        },
        LevelTarget::Send { channel_id, mix_id } => ControlTarget::Mix {
            channel_id: target_id(channel_id)?,
            mix_id: target_id(mix_id)?,
        },
    })
}

const fn budget_entity(entity: BudgetedEntity) -> BudgetEntity {
    match entity {
        BudgetedEntity::Channel => BudgetEntity::Channel,
        BudgetedEntity::Mix => BudgetEntity::Mix,
        BudgetedEntity::Route => BudgetEntity::Route,
    }
}

const fn item_entity(entity: ConfirmedItem) -> ItemEntity {
    match entity {
        ConfirmedItem::Channel => ItemEntity::Channel,
        ConfirmedItem::Mix => ItemEntity::Mix,
        ConfirmedItem::Profile => ItemEntity::Profile,
    }
}

const fn host_entity(entity: FailedHost) -> HostEntity {
    match entity {
        FailedHost::Channel => HostEntity::Channel,
        FailedHost::Mix => HostEntity::Mix,
    }
}

impl AudioError {
    /// The wire row, or the member that could not be expressed.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per error site; splitting the table would hide its order"
    )]
    fn row(&self) -> Result<RpcError, FieldError> {
        Ok(match self {
            Self::NoSuchChannel { id: channel } => site::no_such_channel(&target_id(channel)?),
            Self::NoSuchMix { id: mix } => site::no_such_mix(&target_id(mix)?),
            Self::NoSuchRoute { channel_id, mix_id } => {
                site::no_such_route(&target_id(channel_id)?, &target_id(mix_id)?)
            }
            Self::NoSuchProfile { id: profile } => site::no_such_profile(&id(profile)?),
            Self::NoSuchOutputDevice { name } => site::no_such_output_device(&node(name)?),
            Self::NoSuchInputSource { name } => site::no_such_input_source(&node(name)?),
            Self::ChannelExists { id: channel } => site::channel_exists(&id(channel)?),
            Self::MixExists { id: mix } => site::mix_exists(&id(mix)?),
            Self::TooManyChannels => site::too_many_channels(),
            Self::TooManyMixes => site::too_many_mixes(),
            Self::TooManyRoutes => site::too_many_routes(),
            Self::TooManyProfiles => site::too_many_profiles(),
            Self::ProfileSnapshotTooLarge => site::profile_snapshot_too_large(),
            Self::MixerStateTooLarge => site::mixer_state_too_large(),
            Self::RevisionExhausted => site::revision_exhausted(),
            Self::ItemTooLarge(entity) => site::item_too_large(budget_entity(*entity)),
            Self::CloseAboveOpen { effect_index } => site::close_above_open(*effect_index),
            Self::RequirePhysicalNeedsOutput => site::require_physical_needs_output(),
            Self::SystemChannelRemoval => site::system_channel_removal(),
            Self::LastMix => site::last_mix(),
            Self::SourceAndPins => site::source_and_pins(),
            Self::AssignToDeviceInput { channel_id } => {
                site::assign_to_device_input(&id(channel_id)?)
            }
            Self::NoPhysicalOutput { mix_id } => site::no_physical_output(&id(mix_id)?),
            Self::OutputTaken { name, owner } => site::output_taken(&node(name)?, &id(owner)?),
            Self::LoudnessNeedsLimiter => site::loudness_needs_limiter(),
            Self::DuckOwnChannel => site::duck_own_channel(),
            Self::DuckingTriggerRequired => site::ducking_trigger_required(),
            Self::NothingToUndo { channel_id } => site::nothing_to_undo(&id(channel_id)?),
            Self::NothingToRedo { channel_id } => site::nothing_to_redo(&id(channel_id)?),
            Self::IncompleteEffectOrder { channel_id } => {
                site::incomplete_effect_order(&id(channel_id)?)
            }
            Self::AlignNeedsTwoOutputs => site::align_needs_two_outputs(),
            Self::LatencyUnreported { names } => {
                let names = names
                    .iter()
                    .map(|name| node(name))
                    .collect::<Result<Vec<_>, _>>()?;
                let names: BoundedVec<NodeName, 1, 16> =
                    BoundedVec::new(names).map_err(|_| FieldError("names"))?;
                site::latency_unreported(&names)
            }
            Self::LatencyOutOfRange => site::latency_out_of_range(),
            Self::LastProfile => site::last_profile(),
            Self::ProfileWithoutMix => site::profile_without_mix(),
            Self::NoBackup { store } => site::no_backup(own_store(*store)?),
            Self::InvalidBackup { store, reason } => {
                site::invalid_backup(own_store(*store)?, store_failure(*reason))
            }
            Self::SystemHoldsNoPins => site::system_holds_no_pins(),
            Self::EffectsChanged {
                current_revision,
                channel_id,
                can_undo,
                can_redo,
            } => site::effects_changed(
                revision(*current_revision)?,
                &id(channel_id)?,
                *can_undo,
                *can_redo,
            ),
            Self::ItemChanged {
                current_revision,
                entity,
                id: item,
            } => site::item_changed(
                revision(*current_revision)?,
                item_entity(*entity),
                &id(item)?,
            ),
            Self::BackendNotApplied => site::backend_not_applied(),
            Self::EffectsNotApplied { channel_id } => site::effects_not_applied(&id(channel_id)?),
            Self::ProfileNotApplied { rolled_back } => site::profile_not_applied(*rolled_back),
            Self::AlignmentFailed { rolled_back } => site::alignment_failed(*rolled_back),
            Self::OutputVolumeUnavailable { target: control } => {
                site::output_volume_unavailable(&target(control)?)
            }
            Self::OutputVolumeUnconfirmed { target: control } => {
                site::output_volume_unconfirmed(&target(control)?)
            }
            Self::OutputBindingChanged { target: control } => {
                site::output_binding_changed(&target(control)?)
            }
            Self::OutputMuteUnavailable { target: control } => {
                site::output_mute_unavailable(&target(control)?)
            }
            Self::SourceDiscoveryUnavailable => site::source_discovery_unavailable(),
            Self::SelectedOutputUnavailable { mix_id, name } => {
                site::selected_output_unavailable(&id(mix_id)?, &node(name)?)
            }
            Self::TestClickTimedOut => site::test_click_timed_out(),
            Self::TestClickUnreachable => site::test_click_unreachable(),
            Self::PausePolicyFailed => site::pause_policy_failed(),
            Self::HostFailed { entity, id: host } => {
                site::host_failed(host_entity(*entity), &id(host)?)
            }
            Self::OutputProcessingNotApplied { mix_id } => {
                site::output_processing_not_applied(&id(mix_id)?)
            }
            Self::BackupNotPublished { store } => site::backup_not_published(own_store(*store)?),
            Self::RestoredStoreNotApplied { store, rolled_back } => {
                site::restored_store_not_applied(own_store(*store)?, *rolled_back)
            }
            Self::Internal(_) => RpcError::internal(),
        })
    }
}

impl ToRpc for AudioError {
    fn to_rpc(&self) -> RpcError {
        if let Self::Internal(defect) = self {
            tracing::error!(defect, "audiod internal defect");
        }
        self.row().unwrap_or_else(|FieldError(field)| {
            tracing::error!(
                field,
                error = %self,
                "an audiod refusal carries a value outside its wire type"
            );
            RpcError::internal()
        })
    }
}
