//! audiod's error sites: the fixed texts and one constructor
//! per site that builds the (code, kind, text, `data`) row.
//!
//! The kinds are the core's; audiod never raises `refused` or
//! `busy`. Unreported latency names the affected outputs in a list. Physical
//! output volume and mute errors carry the requested target as a flat object.

use std::borrow::Cow;

use super::model::AudioStore;
use crate::error::{Backend, DataList, DataObject, DataValue, RpcError};
use crate::text::fixed_text_set;
use crate::types::{AudioId, Count, StoreFailure};

use super::target::ControlTarget;
use super::values::{NodeName, TargetId};
use crate::types::BoundedVec;

fixed_text_set! {
    /// audiod's per-site texts, in table order.
    pub enum AudioText {
        NoSuchChannel => "No such Input Channel.",
        NoSuchMix => "No such Output Channel.",
        NoSuchRoute => "No such Mix Channel.",
        NoSuchProfile => "No such mixer profile.",
        NoSuchOutputDevice => "No such physical output device.",
        NoSuchInputSource => "No such physical capture source.",
        ChannelExists => "An Input Channel with this id already exists.",
        MixExists => "An Output Channel with this id already exists.",
        TooManyChannels => "The mixer supports at most 16 Input Channels.",
        TooManyMixes => "The mixer supports at most 16 Output Channels.",
        TooManyRoutes => "The mixer supports at most 64 Mix Channels.",
        TooManyProfiles => "At most 64 mixer profiles are supported.",
        ProfileSnapshotTooLarge => "The profile snapshot is too large.",
        MixerStateTooLarge => "The mixer configuration would be too large.",
        RevisionExhausted => "The daemon revision counter is exhausted; restart the audio daemon.",
        ItemTooLarge => "This item would be too large.",
        CloseAboveOpen => "The close threshold cannot be above the open threshold.",
        RequirePhysicalNeedsOutput => "Only an Output Channel target can require a physical output.",
        SystemChannelRemoval => "The System channel cannot be removed.",
        LastMix => "At least one Output Channel is required; create another before deleting this one.",
        SourceAndPins => "An Input Channel cannot have both a device source and assigned applications.",
        AssignToDeviceInput => "Applications cannot be assigned to a device input.",
        NoPhysicalOutput => "This Output Channel has no physical output.",
        OutputTaken => "This physical output is already assigned to another Output Channel.",
        LoudnessNeedsLimiter => "Active loudness normalisation requires an enabled limiter.",
        DuckOwnChannel => "A Mix Channel cannot duck from its own Input Channel.",
        DuckingTriggerRequired => "A ducking trigger channel is required.",
        NothingToUndo => "There is no effect edit to undo.",
        NothingToRedo => "There is no effect edit to redo.",
        IncompleteEffectOrder => "The effect order must list every current effect exactly once.",
        AlignNeedsTwoOutputs => "Assign at least two different physical outputs to align.",
        LatencyUnreported => "PipeWire reports no playback latency for one or more outputs.",
        LatencyOutOfRange => "The reported latency difference exceeds the output delay range.",
        LastProfile => "At least one mixer profile must remain.",
        ProfileWithoutMix => "A mixer profile must contain at least one Output Channel.",
        NoBackup => "This store has no backup to restore.",
        InvalidBackup => "The backup is not valid; nothing was changed.",
        SystemHoldsNoPins => "The System channel holds no pins: unpin the application instead.",
        EffectsChanged => "The Input Channel's effects changed since they were read.",
        ItemChanged => "This item changed since it was read.",
        BackendNotApplied => "The audio backend could not apply the change.",
        EffectsNotApplied => "The effects could not be applied; the previous chain is still active.",
        ProfileNotApplied => "The mixer profile could not be applied.",
        AlignmentFailed => "Output alignment failed.",
        OutputVolumeUnavailable => "Physical output volume is unavailable.",
        OutputVolumeUnconfirmed => "Physical output volume is unconfirmed; the step may have been applied.",
        OutputBindingChanged => "The physical output changed during the operation.",
        OutputMuteUnavailable => "Physical output mute is unavailable.",
        SourceDiscoveryUnavailable => "Physical source discovery is unavailable.",
        SelectedOutputUnavailable => "The selected output device is unavailable.",
        TestClickTimedOut => "The output test click timed out.",
        TestClickUnreachable => "The output test click could not reach the selected device.",
        PausePolicyFailed => "The WirePlumber playback-pause policy could not be updated.",
        HostFailed => "The managed audio host has failed.",
        OutputProcessingNotApplied => "The output processing could not be applied; the previous settings are still active.",
        BackupNotPublished => "The backup could not be published; reread the store.",
        RestoredStoreNotApplied => "The restored store was published, but its live state could not be applied; reread the store.",
    }
}

impl AudioText {
    /// The error-table site identifier of this text, used by catalogue
    /// tests. Replies carry the message text.
    #[must_use]
    pub const fn site(self) -> &'static str {
        match self {
            Self::NoSuchChannel => "NF-1",
            Self::NoSuchMix => "NF-2",
            Self::NoSuchRoute => "NF-3",
            Self::NoSuchProfile => "NF-4",
            Self::NoSuchOutputDevice => "NF-5",
            Self::NoSuchInputSource => "NF-6",
            Self::ChannelExists => "AE-1",
            Self::MixExists => "AE-2",
            Self::TooManyChannels => "LE-1",
            Self::TooManyMixes => "LE-2",
            Self::TooManyRoutes => "LE-3",
            Self::TooManyProfiles => "LE-4",
            Self::ProfileSnapshotTooLarge => "LE-5",
            Self::MixerStateTooLarge => "LE-6",
            Self::RevisionExhausted => "LE-7",
            Self::ItemTooLarge => "LE-8",
            Self::CloseAboveOpen => "IV-1",
            Self::RequirePhysicalNeedsOutput => "IV-2",
            Self::SystemChannelRemoval => "IS-1",
            Self::LastMix => "IS-2",
            Self::SourceAndPins => "IS-3",
            Self::AssignToDeviceInput => "IS-4",
            Self::NoPhysicalOutput => "IS-5",
            Self::OutputTaken => "IS-6",
            Self::LoudnessNeedsLimiter => "IS-7",
            Self::DuckOwnChannel => "IS-8",
            Self::DuckingTriggerRequired => "IS-9",
            Self::NothingToUndo => "IS-10",
            Self::NothingToRedo => "IS-11",
            Self::IncompleteEffectOrder => "IS-12",
            Self::AlignNeedsTwoOutputs => "IS-13",
            Self::LatencyUnreported => "IS-14",
            Self::LatencyOutOfRange => "IS-15",
            Self::LastProfile => "IS-16",
            Self::ProfileWithoutMix => "IS-17",
            Self::NoBackup => "IS-18",
            Self::InvalidBackup => "IS-19",
            Self::SystemHoldsNoPins => "IS-20",
            Self::EffectsChanged => "CF-1",
            Self::ItemChanged => "CF-2",
            Self::BackendNotApplied => "UN-1",
            Self::EffectsNotApplied => "UN-2",
            Self::ProfileNotApplied => "UN-3",
            Self::AlignmentFailed => "UN-4",
            Self::OutputVolumeUnavailable => "UN-5",
            Self::OutputVolumeUnconfirmed => "UN-6",
            Self::OutputBindingChanged => "UN-7",
            Self::OutputMuteUnavailable => "UN-8",
            Self::SourceDiscoveryUnavailable => "UN-9",
            Self::SelectedOutputUnavailable => "UN-10",
            Self::TestClickTimedOut => "UN-11",
            Self::TestClickUnreachable => "UN-12",
            Self::PausePolicyFailed => "UN-13",
            Self::HostFailed => "UN-14",
            Self::OutputProcessingNotApplied => "UN-15",
            Self::BackupNotPublished => "UN-16",
            Self::RestoredStoreNotApplied => "UN-17",
        }
    }
}

/// An entity whose encoding can exceed the entity budget.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BudgetEntity {
    /// A `Channel`.
    Channel,
    /// A `Mix`.
    Mix,
    /// A `Route`.
    Route,
}

/// A managed host that failed: a channel strip or a mix.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HostEntity {
    /// An Input Channel's host.
    Channel,
    /// An Output Channel's host.
    Mix,
}

/// An item named by a delete confirmation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ItemEntity {
    /// An Input Channel.
    Channel,
    /// An Output Channel.
    Mix,
    /// A mixer profile.
    Profile,
}

impl ItemEntity {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Channel => "channel",
            Self::Mix => "mix",
            Self::Profile => "profile",
        }
    }
}

const fn failure_token(reason: StoreFailure) -> &'static str {
    match reason {
        StoreFailure::Syntax => "syntax",
        StoreFailure::Version => "version",
        StoreFailure::Size => "size",
        StoreFailure::Bounds => "bounds",
        StoreFailure::Identity => "identity",
        StoreFailure::Reference => "reference",
        StoreFailure::Permissions => "permissions",
        StoreFailure::Ownership => "ownership",
        StoreFailure::Io => "io",
        StoreFailure::Conflict => "conflict",
        StoreFailure::RecoveryNeeded => "recovery_needed",
    }
}

fn id(value: &AudioId) -> DataValue {
    DataValue::from(value.as_str().to_owned())
}

/// A requested id: a `TargetId`, which includes every
/// `AudioId`. A target id that is not an `AudioId` names no entity, so it is
/// `not_found` with the id as received.
fn target_id(value: &TargetId) -> DataValue {
    DataValue::from(value.as_str().to_owned())
}

fn name(value: &NodeName) -> DataValue {
    DataValue::from(value.as_str().to_owned())
}

/// A `limit` that is a model constant (always ≤ 2^53 − 1).
fn limit(value: u64) -> Count {
    Count::new(value).unwrap_or(Count::MAX)
}

/// The error names the requested channel's `TargetId`.
#[must_use]
pub fn no_such_channel(channel_id: &TargetId) -> RpcError {
    RpcError::not_found(AudioText::NoSuchChannel, "channel").with("id", target_id(channel_id))
}

/// The error names the requested mix's `TargetId`.
#[must_use]
pub fn no_such_mix(mix_id: &TargetId) -> RpcError {
    RpcError::not_found(AudioText::NoSuchMix, "mix").with("id", target_id(mix_id))
}

/// The error names the requested channel and mix by `TargetId`.
#[must_use]
pub fn no_such_route(channel_id: &TargetId, mix_id: &TargetId) -> RpcError {
    RpcError::not_found(AudioText::NoSuchRoute, "route")
        .with("channelId", target_id(channel_id))
        .with("mixId", target_id(mix_id))
}

#[must_use]
pub fn no_such_profile(profile_id: &AudioId) -> RpcError {
    RpcError::not_found(AudioText::NoSuchProfile, "profile").with("id", id(profile_id))
}

#[must_use]
pub fn no_such_output_device(device: &NodeName) -> RpcError {
    RpcError::not_found(AudioText::NoSuchOutputDevice, "output_device").with("name", name(device))
}

#[must_use]
pub fn no_such_input_source(source: &NodeName) -> RpcError {
    RpcError::not_found(AudioText::NoSuchInputSource, "input_source").with("name", name(source))
}

#[must_use]
pub fn channel_exists(channel_id: &AudioId) -> RpcError {
    RpcError::already_exists(AudioText::ChannelExists, "channel").with("id", id(channel_id))
}

#[must_use]
pub fn mix_exists(mix_id: &AudioId) -> RpcError {
    RpcError::already_exists(AudioText::MixExists, "mix").with("id", id(mix_id))
}

#[must_use]
pub fn too_many_channels() -> RpcError {
    RpcError::limit_exceeded(AudioText::TooManyChannels, "channel", limit(16))
}

#[must_use]
pub fn too_many_mixes() -> RpcError {
    RpcError::limit_exceeded(AudioText::TooManyMixes, "mix", limit(16))
}

#[must_use]
pub fn too_many_routes() -> RpcError {
    RpcError::limit_exceeded(AudioText::TooManyRoutes, "route", limit(64))
}

#[must_use]
pub fn too_many_profiles() -> RpcError {
    RpcError::limit_exceeded(AudioText::TooManyProfiles, "profile", limit(64))
}

#[must_use]
pub fn profile_snapshot_too_large() -> RpcError {
    RpcError::limit_exceeded(
        AudioText::ProfileSnapshotTooLarge,
        "profile_snapshot",
        limit(2_097_152),
    )
}

/// The mixer configuration budget in bytes.
pub const MIXER_STATE_BUDGET: u64 = 2_621_440;
/// The channel, mix and route budget in bytes per item.
pub const ENTITY_BUDGET: u64 = 61_440;

#[must_use]
pub fn mixer_state_too_large() -> RpcError {
    RpcError::limit_exceeded(
        AudioText::MixerStateTooLarge,
        "mixer_state",
        limit(MIXER_STATE_BUDGET),
    )
}

#[must_use]
pub fn revision_exhausted() -> RpcError {
    RpcError::limit_exceeded(AudioText::RevisionExhausted, "revision", Count::MAX)
}

#[must_use]
pub fn item_too_large(entity: BudgetEntity) -> RpcError {
    let entity = match entity {
        BudgetEntity::Channel => "channel",
        BudgetEntity::Mix => "mix",
        BudgetEntity::Route => "route",
    };
    RpcError::limit_exceeded(AudioText::ItemTooLarge, entity, limit(ENTITY_BUDGET))
}

/// For a gate whose close threshold is above its open threshold, `path`
/// points at the effect's `closeThresholdDbfs`, for example
/// `/effects/2/parameters/closeThresholdDbfs`.
#[must_use]
pub fn close_above_open(effect_index: usize) -> RpcError {
    let path = crate::codec::JsonPointer::root()
        .key("effects")
        .index(effect_index)
        .key("parameters")
        .key("closeThresholdDbfs");
    RpcError::invalid_value(AudioText::CloseAboveOpen, "close_above_open").with_path(&path)
}

/// Only an output target can require a physical device. The error points to `/requirePhysical`.
#[must_use]
pub fn require_physical_needs_output() -> RpcError {
    let path = crate::codec::JsonPointer::root().key("requirePhysical");
    RpcError::invalid_value(
        AudioText::RequirePhysicalNeedsOutput,
        "require_physical_needs_output",
    )
    .with_path(&path)
}

fn invalid_state(text: AudioText) -> RpcError {
    RpcError::invalid_state(text)
}

fn invalid_state_for_channel(text: AudioText, channel_id: &AudioId) -> RpcError {
    RpcError::invalid_state(text).with("channelId", id(channel_id))
}

#[must_use]
pub fn system_channel_removal() -> RpcError {
    invalid_state(AudioText::SystemChannelRemoval)
}

#[must_use]
pub fn last_mix() -> RpcError {
    invalid_state(AudioText::LastMix)
}

#[must_use]
pub fn source_and_pins() -> RpcError {
    invalid_state(AudioText::SourceAndPins)
}

#[must_use]
pub fn assign_to_device_input(channel_id: &AudioId) -> RpcError {
    invalid_state_for_channel(AudioText::AssignToDeviceInput, channel_id)
}

#[must_use]
pub fn no_physical_output(mix_id: &AudioId) -> RpcError {
    RpcError::invalid_state(AudioText::NoPhysicalOutput).with("mixId", id(mix_id))
}

/// The error names the physical output and the mix that currently owns it.
#[must_use]
pub fn output_taken(device: &NodeName, owner: &AudioId) -> RpcError {
    RpcError::invalid_state(AudioText::OutputTaken)
        .with("name", name(device))
        .with("mixId", id(owner))
}

#[must_use]
pub fn loudness_needs_limiter() -> RpcError {
    invalid_state(AudioText::LoudnessNeedsLimiter)
}

#[must_use]
pub fn duck_own_channel() -> RpcError {
    invalid_state(AudioText::DuckOwnChannel)
}

#[must_use]
pub fn ducking_trigger_required() -> RpcError {
    invalid_state(AudioText::DuckingTriggerRequired)
}

#[must_use]
pub fn nothing_to_undo(channel_id: &AudioId) -> RpcError {
    invalid_state_for_channel(AudioText::NothingToUndo, channel_id)
}

#[must_use]
pub fn nothing_to_redo(channel_id: &AudioId) -> RpcError {
    invalid_state_for_channel(AudioText::NothingToRedo, channel_id)
}

#[must_use]
pub fn incomplete_effect_order(channel_id: &AudioId) -> RpcError {
    invalid_state_for_channel(AudioText::IncompleteEffectOrder, channel_id)
}

#[must_use]
pub fn align_needs_two_outputs() -> RpcError {
    invalid_state(AudioText::AlignNeedsTwoOutputs)
}

/// The error lists the attached sinks without a complete
/// report (at most one per attached mix, so at most 16).
#[must_use]
pub fn latency_unreported(names: &BoundedVec<NodeName, 1, 16>) -> RpcError {
    let items = names.as_slice().iter().map(name).collect();
    // At most 16 scalar items by type, inside the 64-item list bound.
    let names = DataList::new(items).map_or(DataValue::Null, DataValue::List);
    RpcError::invalid_state(AudioText::LatencyUnreported).with("names", names)
}

#[must_use]
pub fn latency_out_of_range() -> RpcError {
    RpcError::invalid_state(AudioText::LatencyOutOfRange).with("limitMs", limit(500))
}

#[must_use]
pub fn last_profile() -> RpcError {
    invalid_state(AudioText::LastProfile)
}

#[must_use]
pub fn profile_without_mix() -> RpcError {
    invalid_state(AudioText::ProfileWithoutMix)
}

#[must_use]
pub fn no_backup(store: AudioStore) -> RpcError {
    RpcError::invalid_state(AudioText::NoBackup).with("store", store.as_str())
}

#[must_use]
pub fn invalid_backup(store: AudioStore, reason: StoreFailure) -> RpcError {
    RpcError::invalid_state(AudioText::InvalidBackup)
        .with("store", store.as_str())
        .with("reason", failure_token(reason))
}

/// The System channel's `pins` is always empty.
#[must_use]
pub fn system_holds_no_pins() -> RpcError {
    invalid_state(AudioText::SystemHoldsNoPins)
}

/// The effects conflict returns the channel's current revision and history flags. The revision
/// is the channel's `effectsRevision`.
#[must_use]
pub fn effects_changed(
    current_revision: Count,
    channel_id: &AudioId,
    can_undo: bool,
    can_redo: bool,
) -> RpcError {
    RpcError::conflict(AudioText::EffectsChanged, current_revision)
        .with("channelId", id(channel_id))
        .with("canUndo", can_undo)
        .with("canRedo", can_redo)
}

/// The delete conflict returns the item's current revision, which is the item's
/// `changedAt`.
#[must_use]
pub fn item_changed(current_revision: Count, entity: ItemEntity, item_id: &AudioId) -> RpcError {
    RpcError::conflict(AudioText::ItemChanged, current_revision)
        .with("entity", entity.as_str())
        .with("id", id(item_id))
}

fn unavailable(text: AudioText, backend: Backend) -> RpcError {
    RpcError::unavailable(text).with_backend(backend)
}

/// The backend failed to apply the change and the model retains it.
#[must_use]
pub fn backend_not_applied() -> RpcError {
    unavailable(AudioText::BackendNotApplied, Backend::Pipewire).with("rolledBack", false)
}

/// The backend failed to apply the effects and kept the previous chain.
#[must_use]
pub fn effects_not_applied(channel_id: &AudioId) -> RpcError {
    unavailable(AudioText::EffectsNotApplied, Backend::Pipewire)
        .with("rolledBack", true)
        .with("channelId", id(channel_id))
}

#[must_use]
pub fn profile_not_applied(rolled_back: bool) -> RpcError {
    unavailable(AudioText::ProfileNotApplied, Backend::Pipewire).with("rolledBack", rolled_back)
}

#[must_use]
pub fn alignment_failed(rolled_back: bool) -> RpcError {
    unavailable(AudioText::AlignmentFailed, Backend::Pipewire).with("rolledBack", rolled_back)
}

#[must_use]
pub fn source_discovery_unavailable() -> RpcError {
    unavailable(AudioText::SourceDiscoveryUnavailable, Backend::Pipewire)
}

#[must_use]
pub fn selected_output_unavailable(mix_id: &AudioId, device: &NodeName) -> RpcError {
    unavailable(AudioText::SelectedOutputUnavailable, Backend::Pipewire)
        .with("mixId", id(mix_id))
        .with("name", name(device))
}

#[must_use]
pub fn test_click_timed_out() -> RpcError {
    unavailable(AudioText::TestClickTimedOut, Backend::Pipewire)
}

#[must_use]
pub fn test_click_unreachable() -> RpcError {
    unavailable(AudioText::TestClickUnreachable, Backend::Pipewire)
}

#[must_use]
pub fn pause_policy_failed() -> RpcError {
    unavailable(AudioText::PausePolicyFailed, Backend::Wireplumber)
}

#[must_use]
pub fn host_failed(entity: HostEntity, item_id: &AudioId) -> RpcError {
    let entity = match entity {
        HostEntity::Channel => "channel",
        HostEntity::Mix => "mix",
    };
    unavailable(AudioText::HostFailed, Backend::Pipewire)
        .with("entity", entity)
        .with("id", id(item_id))
}

/// Output processing could not be applied and the previous settings remain live.
#[must_use]
pub fn output_processing_not_applied(mix_id: &AudioId) -> RpcError {
    unavailable(AudioText::OutputProcessingNotApplied, Backend::Pipewire)
        .with("rolledBack", true)
        .with("mixId", id(mix_id))
}

#[must_use]
pub fn backup_not_published(store: AudioStore) -> RpcError {
    unavailable(AudioText::BackupNotPublished, Backend::Storage).with("store", store.as_str())
}

/// The store restore was published but its live state could not be applied.
#[must_use]
pub fn restored_store_not_applied(store: AudioStore, rolled_back: bool) -> RpcError {
    unavailable(AudioText::RestoredStoreNotApplied, Backend::Pipewire)
        .with("rolledBack", rolled_back)
        .with("store", store.as_str())
}

/// Physical-output control failures include the request's `ControlTarget` as a flat
/// object (for `mix.setOutput*`, `{kind: "output", mixId}`).
fn target(target: &ControlTarget) -> DataValue {
    let text = |value: &str| DataValue::from(value.to_owned());
    let members: Vec<(Cow<'static, str>, DataValue)> = match target {
        ControlTarget::Input { channel_id } => vec![
            (Cow::Borrowed("kind"), DataValue::from("input")),
            (Cow::Borrowed("channelId"), text(channel_id.as_str())),
        ],
        ControlTarget::Output { mix_id } => vec![
            (Cow::Borrowed("kind"), DataValue::from("output")),
            (Cow::Borrowed("mixId"), text(mix_id.as_str())),
        ],
        ControlTarget::Mix { channel_id, mix_id } => vec![
            (Cow::Borrowed("kind"), DataValue::from("mix")),
            (Cow::Borrowed("channelId"), text(channel_id.as_str())),
            (Cow::Borrowed("mixId"), text(mix_id.as_str())),
        ],
    };
    // At most three fixed member names with scalar values: always valid.
    DataObject::new(members).map_or(DataValue::Null, DataValue::Object)
}

fn wireplumber(text: AudioText, control: &ControlTarget, status: &'static str) -> RpcError {
    unavailable(text, Backend::Wireplumber)
        .with("target", target(control))
        .with("status", status)
}

#[must_use]
pub fn output_volume_unavailable(control: &ControlTarget) -> RpcError {
    wireplumber(AudioText::OutputVolumeUnavailable, control, "unavailable")
}

/// The physical volume change is unconfirmed: the
/// step may have been applied.
#[must_use]
pub fn output_volume_unconfirmed(control: &ControlTarget) -> RpcError {
    wireplumber(AudioText::OutputVolumeUnconfirmed, control, "unconfirmed")
}

#[must_use]
pub fn output_binding_changed(control: &ControlTarget) -> RpcError {
    wireplumber(AudioText::OutputBindingChanged, control, "binding_changed")
}

#[must_use]
pub fn output_mute_unavailable(control: &ControlTarget) -> RpcError {
    wireplumber(AudioText::OutputMuteUnavailable, control, "unavailable")
}
