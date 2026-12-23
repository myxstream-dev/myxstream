//! audiod's domain refusals: one variant per refusal site,
//! carrying domain values only (ids and node names as the model holds them).
//!
//! The engine, controllers and lifecycle raise these; `wire` is the one place
//! that turns them into wire errors ([`myxstream_ipc::error::ToRpc`]).
//! The `Display` texts are for logs: they name ids and reasons,
//! never file contents or request bodies.

use myxstream_core::roots::inventory::Store;
use myxstream_mixer::model::LevelTarget;
use myxstream_store::FailureReason;

/// An entity whose encoding is measured against the entity budget.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum BudgetedEntity {
    /// An Input Channel.
    Channel,
    /// An Output Channel.
    Mix,
    /// A Mix Channel (route).
    Route,
}

/// An item a delete confirm protects.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum ConfirmedItem {
    /// An Input Channel.
    Channel,
    /// An Output Channel.
    Mix,
    /// A mixer profile.
    Profile,
}

/// A managed host that failed twice within 60 s.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum FailedHost {
    /// An Input Channel's strip host.
    Channel,
    /// An Output Channel's host.
    Mix,
}

/// One audiod refusal, or a detected defect ([`Self::Internal`]).
///
/// `wire` maps each variant to exactly one row (code, kind, fixed sentence,
/// `data`).
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub(crate) enum AudioError {
    /// `id` is the requested id, a `TargetId`.
    #[error("no such Input Channel `{id}`")]
    NoSuchChannel { id: String },
    #[error("no such Output Channel `{id}`")]
    NoSuchMix { id: String },
    #[error("no such Mix Channel `{channel_id}` → `{mix_id}`")]
    NoSuchRoute { channel_id: String, mix_id: String },
    #[error("no such mixer profile `{id}`")]
    NoSuchProfile { id: String },
    #[error("no such physical output device")]
    NoSuchOutputDevice { name: String },
    #[error("no such physical capture source")]
    NoSuchInputSource { name: String },
    #[error("Input Channel `{id}` already exists")]
    ChannelExists { id: String },
    #[error("Output Channel `{id}` already exists")]
    MixExists { id: String },
    #[error("Input Channel limit reached")]
    TooManyChannels,
    #[error("Output Channel limit reached")]
    TooManyMixes,
    #[error("Mix Channel limit reached")]
    TooManyRoutes,
    #[error("mixer profile limit reached")]
    TooManyProfiles,
    #[error("profile snapshot over 2 MiB")]
    ProfileSnapshotTooLarge,
    #[error("mixer state over its wire budget")]
    MixerStateTooLarge,
    #[error("daemon revision counter exhausted")]
    RevisionExhausted,
    #[error("{0:?} over the entity budget")]
    ItemTooLarge(BudgetedEntity),
    /// The effect at `effect_index` of the request's chain.
    #[error("noise gate close threshold above open threshold (effect {effect_index})")]
    CloseAboveOpen { effect_index: usize },
    #[error("requirePhysical on a target that is not an Output Channel")]
    RequirePhysicalNeedsOutput,
    #[error("the System channel cannot be removed")]
    SystemChannelRemoval,
    #[error("the last Output Channel cannot be removed")]
    LastMix,
    #[error("an Input Channel cannot have both a device source and pins")]
    SourceAndPins,
    #[error("Input Channel `{channel_id}` has a device source")]
    AssignToDeviceInput { channel_id: String },
    #[error("Output Channel `{mix_id}` has no physical output")]
    NoPhysicalOutput { mix_id: String },
    /// `owner` is the mix the output is attached to.
    #[error("physical output already attached to Output Channel `{owner}`")]
    OutputTaken { name: String, owner: String },
    #[error("active loudness needs an enabled limiter")]
    LoudnessNeedsLimiter,
    #[error("a Mix Channel cannot duck from its own Input Channel")]
    DuckOwnChannel,
    #[error("a new ducking record needs a trigger channel")]
    DuckingTriggerRequired,
    #[error("no effect edit to undo on `{channel_id}`")]
    NothingToUndo { channel_id: String },
    #[error("no effect edit to redo on `{channel_id}`")]
    NothingToRedo { channel_id: String },
    #[error("effect order of `{channel_id}` is not a permutation of its chain")]
    IncompleteEffectOrder { channel_id: String },
    #[error("alignment needs two different physical outputs")]
    AlignNeedsTwoOutputs,
    /// The attached sinks without a complete latency report.
    #[error("{} output(s) report no playback latency", names.len())]
    LatencyUnreported { names: Vec<String> },
    #[error("latency difference exceeds the output delay range")]
    LatencyOutOfRange,
    #[error("the last mixer profile cannot be removed")]
    LastProfile,
    #[error("a mixer profile needs an Output Channel")]
    ProfileWithoutMix,
    #[error("store {store:?} has no backup")]
    NoBackup { store: Store },
    #[error("backup of store {store:?} is invalid ({reason:?})")]
    InvalidBackup { store: Store, reason: FailureReason },
    #[error("the System channel holds no pins")]
    SystemHoldsNoPins,
    /// `current_revision` is the channel's `effectsRevision`.
    #[error("effects of `{channel_id}` changed at revision {current_revision}")]
    EffectsChanged {
        current_revision: u64,
        channel_id: String,
        can_undo: bool,
        can_redo: bool,
    },
    /// `current_revision` is the item's `changedAt`.
    #[error("{entity:?} `{id}` changed at revision {current_revision}")]
    ItemChanged {
        current_revision: u64,
        entity: ConfirmedItem,
        id: String,
    },
    #[error("the audio backend could not apply the change")]
    BackendNotApplied,
    #[error("effects of `{channel_id}` could not be applied (rolled back)")]
    EffectsNotApplied { channel_id: String },
    #[error("mixer profile could not be applied (rolled back: {rolled_back})")]
    ProfileNotApplied { rolled_back: bool },
    #[error("output alignment failed (rolled back: {rolled_back})")]
    AlignmentFailed { rolled_back: bool },
    /// `target` is the request's control target.
    #[error("physical output volume unavailable")]
    OutputVolumeUnavailable { target: LevelTarget },
    #[error("physical output volume unconfirmed")]
    OutputVolumeUnconfirmed { target: LevelTarget },
    #[error("physical output changed during the operation")]
    OutputBindingChanged { target: LevelTarget },
    #[error("physical output mute unavailable")]
    OutputMuteUnavailable { target: LevelTarget },
    #[error("physical source discovery unavailable")]
    SourceDiscoveryUnavailable,
    /// `name` is the mix's attached sink (always a `NodeName`, see
    /// `wire::observed::test_click_device`), no longer listed.
    #[error("selected output device of `{mix_id}` unavailable")]
    SelectedOutputUnavailable { mix_id: String, name: String },
    #[error("output test click timed out")]
    TestClickTimedOut,
    #[error("output test click could not reach the device")]
    TestClickUnreachable,
    #[error("WirePlumber playback-pause policy could not be updated")]
    PausePolicyFailed,
    #[error("managed host of {entity:?} `{id}` failed")]
    HostFailed { entity: FailedHost, id: String },
    #[error("output processing of `{mix_id}` could not be applied (rolled back)")]
    OutputProcessingNotApplied { mix_id: String },
    #[error("backup of store {store:?} could not be published")]
    BackupNotPublished { store: Store },
    /// The bytes are published, but the store's required live
    /// state could not be applied; persistence remains unarmed until a reread.
    #[error("restored store {store:?} could not be applied (rolled back: {rolled_back})")]
    RestoredStoreNotApplied { store: Store, rolled_back: bool },
    /// A detected defect (a value outside its wire type that the domain
    /// should never hold). Replied as the core `-32603 Internal error.`.
    #[error("internal defect: {0}")]
    Internal(&'static str),
}
