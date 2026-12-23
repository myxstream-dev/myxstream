//! The audiod single mutation slot.
//!
//! The actor is the sole owner of committed mixer/settings state.  A
//! dedicated worker owns `AudioBackend`; while it awaits a host or control
//! operation the actor continues accepting reads and queues mutations FIFO.
//! Backend observations use the cloneable `AudioReader`, so they never wait
//! for that worker.

//!
//! Child modules:
//! - `handle`: supervisor and request-handle API.
//! - `backend`: backend work, pinning, and observations.
//! - `actor`: mutation actor loop and publication.
//! - `queue`: queue coalescing and prepared-operation types.
//! - `prepare`: mutation preparation and validation.
//! - `transitions`: controller transitions and commit completion.
//! - `tests`: subject-grouped tests and shared fixtures.
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt;
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use myxstream_core::roots::inventory::Store;
use myxstream_ipc::dto::audio::channel;
use myxstream_ipc::dto::audio::control;
use myxstream_ipc::dto::audio::device;
use myxstream_ipc::dto::audio::ducking;
use myxstream_ipc::dto::audio::effect;
use myxstream_ipc::dto::audio::mix;
use myxstream_ipc::dto::audio::model::Persistence;
use myxstream_ipc::dto::audio::profile;
use myxstream_ipc::dto::audio::route;
use myxstream_ipc::dto::audio::settings;
use myxstream_ipc::dto::audio::stream;
use myxstream_ipc::dto::audio::target::ControlTarget;
use myxstream_ipc::server::ConnectionId;
use myxstream_ipc::types::Revision;
use myxstream_mixer::backend::{
    AppStream, AudioBackend, AudioReader, BackendEvent, BackendEventSink, DeviceState, ManagedHost,
    SinkLatency, channel_input_node, managed_host,
};
use myxstream_mixer::codec::ProfilesDocument;
use myxstream_mixer::gain::{StereoGain, adopted_channel_volume};
use myxstream_mixer::model::{
    Change, MixerModel, Operation, OutputTarget, least_used_colour, least_used_swatch,
};
use myxstream_mixer::profiles::Profiles;
use myxstream_mixer::transition::{
    BackendOperation, Plan, channel_update_with_loudness, transition as profile_transition,
    transition_with_loudness,
};
use myxstream_store::app_settings::{
    AppSettingsDocument, AudioSettings, BarSettings, HiddenEntry, HiddenKind, SeenDevice,
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::controllers::{CellKey, DuckingController, LoudnessController, LoudnessSample};
use crate::error::{AudioError, ConfirmedItem, FailedHost};
use crate::wire;

mod actor;
mod backend;
mod effects;
mod handle;
pub(crate) mod persist;
mod prepare;
mod queue;
#[cfg(feature = "bench")]
pub(crate) use queue::benchmark_held_volume_batch;
mod transitions;
mod wholesale;

use actor::{actor, commit_sink_now, publish_store_event, update_persistence_status};
#[cfg(any(test, feature = "bench"))]
pub(crate) use backend::spawn;
#[cfg(test)]
use backend::spawn_inner;
#[cfg(test)]
pub(crate) use backend::spawn_with_persistence;
use backend::{
    DeviceRead, DeviceReadMark, DeviceReadOrder, OutputRead, OutputReadRequest, SinkDefault,
    aligned_delay, engine_seconds, mute_unavailable, observe_devices, quiesce_activity,
    realise_startup_outputs, resolve_named_sink, schedule_output_read, sort_stream_rows,
    spawn_device_read, startup_error, stop_background_reads, visible_names, visible_sinks,
    volume_unavailable,
};
pub(crate) use backend::{PinIndex, canonical_stream_rows, spawn_for_serve};
use prepare::prepare;
use queue::{
    EntityKey, Prepared, accurate_sum, enqueue, is_controller_edit, pop_controller, pop_next,
};
use transitions::{
    apply_checked, binding_changed, channel_update_transition, check_bound, close_above_open,
    commit_pending, confirm_unchanged, device_membership_changes, edit_transition, effect_conflict,
    effect_transition_action, failed_host, finish_job, immediate, input_membership_changes, no_op,
    no_op_with_previous_muted, output_owner_changes, prepare_ducking_gain, prepare_loudness_gain,
    reapply_for, record_host_exit, transition_with_loudness_reset,
};

use effects::EffectHistories;

const COMMAND_CAPACITY: usize = 128;
const BACKEND_CAPACITY: usize = 1;
const ENGINE_EVENT_CAPACITY: usize = 128;
const METER_COMMAND_CAPACITY: usize = 16;
/// One latest reading for each of the at-most 16 channels and 16 mixes.
/// `watch` replaces the complete bounded image, so meter producers can never
/// grow the mutation queue while the backend slot is occupied.
const METER_INPUT_CELL_BOUND: usize = 32;
const HOST_REAPPLY_DELAY: Duration = Duration::from_millis(500);
const HOST_FAILURE_WINDOW: Duration = Duration::from_secs(60);
const STOP_DISPATCH_WAIT: Duration = Duration::from_secs(1);
const QUIESCE_ACTIVITY_WAIT: Duration = Duration::from_secs(5);
const PIN_RELEASE_WAIT: Duration = Duration::from_secs(3);
/// A channel-sink read within this distance of unity is the sink's own
/// model-owned level (`PipeWire` carries 32-bit floats).
const ADOPTION_UNITY_TOLERANCE: f64 = 1e-6;
const BACKEND_TEARDOWN_WAIT: Duration = Duration::from_secs(16);
const BACKEND_STOP_WAIT: Duration = Duration::from_secs(3);
/// The stop path's bound: the stop dispatch, the pin release
/// that a stop reaching an engine not yet quiesced still owes, the backend
/// teardown (hosts, config sweep, default-sink restore) and the backend
/// stop. A backend action already running ahead of the stop is not counted:
/// the teardown finishes within 15 s of its 16 s bound, and that slack and
/// the backend stop absorb it. Lifecycle reserves this tail of its budget.
pub(crate) const ENGINE_STOP_WAIT: Duration = STOP_DISPATCH_WAIT
    .saturating_add(PIN_RELEASE_WAIT)
    .saturating_add(BACKEND_TEARDOWN_WAIT)
    .saturating_add(BACKEND_STOP_WAIT);
/// Registry events are primary. This bounded poll only repairs a missed
/// event while a client observes devices or controls.
const DEVICE_SAFETY_POLL: Duration = Duration::from_millis(500);

fn profiles_differ(before: &Arc<Profiles>, after: &Arc<Profiles>) -> bool {
    if Arc::ptr_eq(before, after) {
        return false;
    }
    #[cfg(test)]
    record_profile_deep_comparison(before, after);
    before != after
}

/// Whether two model images differ. Every model the engine holds passed
/// `MixerModel::validate`, which admits only finite reals, so a model
/// equals itself and one shared image needs no deep comparison.
fn models_differ(before: &Arc<MixerModel>, after: &Arc<MixerModel>) -> bool {
    !Arc::ptr_eq(before, after) && before != after
}

fn profiles_need_scan(before: &Arc<Profiles>, after: &Arc<Profiles>) -> bool {
    if Arc::ptr_eq(before, after) {
        return false;
    }
    #[cfg(test)]
    record_profile_deep_comparison(before, after);
    true
}

/// A committed, read-only engine view. Readers obtain it from a watch
/// channel; no mutex is held while converting or querying the backend.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Snapshot {
    pub(crate) revision: Revision,
    pub(crate) model: Arc<MixerModel>,
    pub(crate) profiles: Arc<Profiles>,
    pub(crate) audio: AudioSettings,
    pub(crate) bar: BarSettings,
    pub(crate) observed_streams: Arc<Vec<PublishedStream>>,
    pub(crate) effect_histories: Arc<EffectHistories>,
    pub(crate) observed_devices: Vec<PublishedDevice>,
    pub(crate) observed_inputs: Vec<PublishedInput>,
    /// The desktop default sink currently captured/tracked by audiod.
    pub(crate) default_sink: Option<String>,
    /// `audio.hidden_devices`: the physical devices the user
    /// switched off, in stored order. The observation caches above still
    /// hold them; the wire and the output policy leave them out.
    pub(crate) hidden_devices: Arc<[String]>,
    /// What audiod last saw of each hidden device while it was connected
    /// (`audio.hidden_devices` entries): only names
    /// in `hidden_devices`, and only while the list as written fits its
    /// share of the file. [`Self::refresh_hidden_seen`] keeps it.
    pub(crate) hidden_seen: Arc<BTreeMap<String, SeenDevice>>,
}

impl Snapshot {
    /// Initial state after the three stores have loaded successfully (or
    /// after lifecycle selected validated first-run defaults).
    pub(crate) fn new(
        model: MixerModel,
        profiles: Profiles,
        audio: AudioSettings,
        bar: BarSettings,
    ) -> Self {
        let effect_histories = EffectHistories::new(&model, 0);
        Self {
            revision: Revision::ZERO,
            model: Arc::new(model),
            profiles: Arc::new(profiles),
            audio,
            bar,
            observed_streams: Arc::new(Vec::new()),
            effect_histories: Arc::new(effect_histories),
            observed_devices: Vec::new(),
            observed_inputs: Vec::new(),
            default_sink: None,
            hidden_devices: Arc::from(Vec::new()),
            hidden_seen: Arc::default(),
        }
    }

    /// The snapshot with `audio.hidden_devices` entries set (startup load):
    /// the names, and what was last seen of each.
    pub(crate) fn with_hidden_entries(mut self, entries: &[HiddenEntry]) -> Self {
        self.set_hidden_entries(entries);
        self
    }

    /// Sets `audio.hidden_devices` entries: the names, and what was last
    /// seen of each (startup load and `store.restoreBackup {app_settings}`).
    pub(crate) fn set_hidden_entries(&mut self, entries: &[HiddenEntry]) {
        // clone: the snapshot owns the stored names.
        self.hidden_devices = entries.iter().map(|entry| entry.name.clone()).collect();
        self.hidden_seen = Arc::new(
            entries
                .iter()
                .filter_map(|entry| {
                    // clone: the snapshot owns what was last seen.
                    Some((entry.name.clone(), entry.seen.clone()?))
                })
                .collect(),
        );
    }

    /// The snapshot with another snapshot's hidden state, when it is rebuilt.
    pub(crate) fn with_hidden(
        mut self,
        names: Arc<[String]>,
        seen: Arc<BTreeMap<String, SeenDevice>>,
    ) -> Self {
        self.hidden_devices = names;
        self.hidden_seen = seen;
        self
    }

    /// `audio.hidden_devices` as stored: each name with what was last seen
    /// of it.
    pub(crate) fn hidden_entries(&self) -> Vec<HiddenEntry> {
        self.hidden_devices
            .iter()
            .map(|name| HiddenEntry {
                // clone: each entry owns its name.
                name: name.clone(),
                // clone: each entry owns what was last seen.
                seen: self.hidden_seen.get(name).cloned(),
            })
            .collect()
    }

    /// What is seen now of the device `name`: its sink, else its capture
    /// source.
    fn observed_hidden(&self, name: &str) -> Option<SeenDevice> {
        if let Some(device) = self
            .observed_devices
            .iter()
            .find(|device| device.name == name)
        {
            return Some(SeenDevice {
                // clone: the remembered text outlives the observation.
                description: device.description.clone(),
                kind: HiddenKind::Output,
            });
        }
        self.observed_inputs
            .iter()
            .find(|source| source.name == name)
            .map(|source| SeenDevice {
                // clone: the remembered text outlives the observation.
                description: source.description.clone(),
                kind: HiddenKind::Input,
            })
    }

    /// Remembers what is seen now of each connected hidden device and
    /// forgets names that are no longer hidden.
    /// Descriptions are kept in list order only while the list as written
    /// still fits its share of the file and their rows, encoded, fit their
    /// share of the reply; later ones are dropped. Returns whether anything
    /// changed.
    pub(crate) fn refresh_hidden_seen(&mut self) -> bool {
        if self.hidden_devices.is_empty() && self.hidden_seen.is_empty() {
            return false;
        }
        let mut entries: Vec<HiddenEntry> = self
            .hidden_devices
            .iter()
            .map(|name| HiddenEntry {
                // clone: each entry owns its name.
                name: name.clone(),
                seen: self
                    .observed_hidden(name)
                    // clone: an entry not seen now keeps what was remembered.
                    .or_else(|| self.hidden_seen.get(name).cloned()),
            })
            .collect();
        let remembered = |entries: &[HiddenEntry]| -> BTreeMap<String, SeenDevice> {
            entries
                .iter()
                // clone: the map owns its names and texts.
                .filter_map(|entry| Some((entry.name.clone(), entry.seen.clone()?)))
                .collect()
        };
        if remembered(&entries) == *self.hidden_seen {
            return false;
        }
        while AppSettingsDocument::hidden_entries_toml_len(&entries).is_err()
            || crate::wire::observed::remembered_rows_len(&entries)
                > crate::wire::observed::REMEMBERED_ROWS_MAX_BYTES
        {
            let Some(last) = entries.iter_mut().rev().find(|entry| entry.seen.is_some()) else {
                break;
            };
            last.seen = None;
        }
        let trimmed = remembered(&entries);
        if trimmed == *self.hidden_seen {
            return false;
        }
        self.hidden_seen = Arc::new(trimmed);
        true
    }

    /// Whether the user switched the device `name` off.
    pub(crate) fn is_hidden(&self, name: &str) -> bool {
        self.hidden_devices.iter().any(|hidden| hidden == name)
    }

    pub(crate) fn chain_state(&self, channel_id: &str) -> crate::wire::entity::ChainState {
        self.effect_histories.state(channel_id)
    }
}

/// One canonical row from the last stream observation published to clients.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PublishedStream {
    pub(crate) app: String,
    pub(crate) name: String,
    pub(crate) channel_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PublishedDevice {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) state: Option<DeviceState>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PublishedInput {
    pub(crate) name: String,
    pub(crate) description: String,
}

/// The observable result of a serialised commit. RPC handlers turn only
/// this value into DTOs, then enqueue notifications before returning it.
#[derive(Clone, Debug)]
pub(crate) struct CommitResult {
    pub(crate) before: Arc<Snapshot>,
    pub(crate) after: Arc<Snapshot>,
    pub(crate) changes: Vec<Change>,
    pub(crate) device: Option<DeviceObservation>,
    pub(crate) alignment: Option<AlignmentObservation>,
    pub(crate) streams: Vec<AppStream>,
    pub(crate) device_changes: Vec<DeviceChange>,
    pub(crate) kind: MutationKind,
    pub(crate) fallback_profiles: Option<Arc<Profiles>>,
    pub(crate) previous_muted: Option<bool>,
}

/// One output row whose ownership changed as part of a structural commit.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DeviceChange {
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) state: Option<DeviceState>,
    pub(crate) removed: bool,
    pub(crate) input: bool,
}

/// The kind of change that determines notification order for a commit.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum MutationKind {
    #[default]
    None,
    ChannelAdd,
    ChannelUpdate,
    ChannelRemove,
    MixCreate,
    MixUpdate {
        target: String,
    },
    MixRemove,
    MixSetOutput,
    MixSetOutputDelay,
    MixSetOutputMuted,
    MixSetLimiter,
    MixSetLoudness,
    DeviceWrite,
    AlignOutputs,
    OutputPolicy,
    RouteSet,
    RouteClear,
    DuckingSet,
    DuckingClear,
    EffectChange,
    ProfileSave,
    ProfileLoad,
    ProfileRename,
    ProfileRemove,
    StreamAssign,
    StreamsChanged,
    SettingsUpdate,
    DevicesChanged,
    StoreRestore(persist::StoreEvent),
}

/// Synchronous commit boundary. Implementations must not await: the actor
/// invokes this after publishing state and before completing the request.
pub(crate) trait CommitSink: Send + Sync + fmt::Debug {
    fn publish(&self, result: &CommitResult);

    /// Publishes the typed control projection (`control.*`). Keeping this
    /// hook at the ordered commit boundary prevents a later controller from
    /// racing the mixer notifications.
    fn publish_controls(&self, _result: &CommitResult) {}

    fn store_changed(&self, _event: &persist::StoreEvent, _revision: Revision) {}
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AlignmentObservation {
    pub(crate) delays: Vec<(String, i64)>,
    pub(crate) reports: Vec<SinkLatency>,
    bindings: HashMap<String, String>,
}

/// A confirmed physical-device state returned by a mutation.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DeviceObservation {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) state: DeviceState,
    pub(crate) previous: DeviceState,
}

/// Why the engine task could not accept or finish a request.
#[derive(Debug)]
struct Reply(Vec<oneshot::Sender<Result<CommitResult, AudioError>>>);

impl Reply {
    fn one(reply: oneshot::Sender<Result<CommitResult, AudioError>>) -> Self {
        Self(vec![reply])
    }

    fn append(&mut self, mut other: Self) {
        self.0.append(&mut other.0);
    }

    fn send(self, result: Result<CommitResult, AudioError>) -> Result<(), ()> {
        let mut replies = self.0;
        let Some(last) = replies.pop() else {
            return Err(());
        };
        let mut delivered = false;
        for reply in replies {
            delivered |= reply
                .send(result.clone()) // clone: preceding waiters receive the same batch result as the last.
                .is_ok();
        }
        delivered |= last.send(result).is_ok();
        delivered.then_some(()).ok_or(())
    }
}

#[derive(Debug)]
enum Edit {
    AddChannel(channel::AddParams, Vec<AppStream>),
    UpdateChannel(channel::UpdateParams, SourceObservation, Vec<AppStream>),
    RemoveChannel(channel::RemoveParams, Vec<AppStream>),
    CreateMix(mix::CreateParams),
    UpdateMix(mix::UpdateParams),
    RemoveMix(channel::RemoveParams),
    SetOutput(
        mix::SetOutputParams,
        Vec<myxstream_mixer::backend::Sink>,
        Vec<AppStream>,
        Vec<PublishedDevice>,
    ),
    SetOutputDelay(mix::SetOutputDelayParams),
    SetOutputVolume(mix::SetOutputVolumeParams, ResolvedSink),
    SetOutputMuted(mix::SetOutputMutedParams, Option<ResolvedSink>),
    SetLimiter(mix::SetLimiterParams),
    SetLoudness(mix::SetLoudnessParams),
    AlignOutputs(AlignmentObservation),
    SetRoute(route::SetParams),
    ClearRoute(route::RouteKeyParams),
    SetDucking(ducking::SetParams),
    ClearDucking(route::RouteKeyParams),
    SetEffectChain(effect::SetChainParams, Vec<AppStream>),
    ReorderEffects(effect::ReorderParams, Vec<AppStream>),
    TravelEffects(effect::HistoryParams, HistoryDirection, Vec<AppStream>),
    SaveProfile(profile::NameParams, String),
    LoadProfile(
        profile::IdParams,
        Vec<myxstream_mixer::backend::Sink>,
        BTreeSet<String>,
        Vec<AppStream>,
    ),
    RenameProfile(profile::NameParams),
    RemoveProfile(
        channel::RemoveParams,
        Vec<myxstream_mixer::backend::Sink>,
        Vec<AppStream>,
    ),
    AssignStream(stream::AssignParams, Vec<AppStream>),
    UpdateSettings(settings::UpdateParams),
    ControlAdjust {
        params: control::AdjustParams,
        sink: Option<ResolvedSink>,
        deltas: Vec<f64>,
    },
    ControlSetVolume {
        params: control::SetVolumeParams,
        sink: Option<ResolvedSink>,
    },
    /// `control.setMute` sets `muted`; `control.toggleMute` has `None`.
    ControlMute {
        target: ControlTarget,
        muted: Option<bool>,
        sink: Option<ResolvedSink>,
    },
    DeviceKeyStep(ResolvedSink, f64),
    DeviceKeyToggleMute(ResolvedSink),
    ControlToggleRoute(control::ToggleRouteParams),
    ReapplyHost(String),
    ReconcilePins(Vec<AppStream>),
    ReconcileOutputs(OutputObservation),
    SetDuckingGain(CellKey, f64),
    SetLoudnessGain(String, f64),
    /// Adopt the settled external level read from a managed
    /// Input Channel sink (`myxstream_in_<id>`).
    AdoptChannelVolume {
        sink: String,
        gain: StereoGain,
    },
    ObserveDevices(DeviceRead),
    RestoreBackup(
        myxstream_ipc::dto::audio::model::AudioStore,
        persist::RestoreHandle,
        RestoreObservation,
    ),
    #[cfg(test)]
    BlockPreparation {
        entered: Arc<std::sync::Barrier>,
        release: Arc<std::sync::Barrier>,
    },
}

#[derive(Clone, Copy, Debug)]
enum HistoryDirection {
    Undo,
    Redo,
}

impl HistoryDirection {
    const fn offset(self) -> i8 {
        match self {
            Self::Undo => -1,
            Self::Redo => 1,
        }
    }
}

#[derive(Clone, Debug)]
struct OutputObservation {
    previous_default: Option<String>,
    default: Option<String>,
    sinks: Vec<myxstream_mixer::backend::Sink>,
    streams: Vec<AppStream>,
    sources: Option<BTreeSet<String>>,
    known_sink_names: BTreeSet<String>,
    /// Epoch-guarded membership/state read started at the same graph edge.
    /// When present it is committed with ownership so clients see one row.
    device_read: Option<DeviceRead>,
}

#[derive(Clone, Copy, Debug)]
struct DuckingInput {
    rms_dbfs: f64,
    muted: bool,
    at: f64,
}

#[derive(Clone, Copy, Debug)]
struct LoudnessInput {
    reading: LoudnessSample,
    at: f64,
}

#[derive(Clone, Debug, Default)]
struct MeterInputs {
    ducking: HashMap<String, DuckingInput>,
    loudness: HashMap<String, LoudnessInput>,
}

#[derive(Debug)]
enum SourceObservation {
    NotRequested,
    Unavailable,
    Names(BTreeSet<String>),
}

#[derive(Clone, Debug)]
struct ResolvedSink {
    name: String,
    description: String,
    id: u32,
    serial: String,
}

#[derive(Clone, Debug)]
struct RestoreObservation {
    sinks: Vec<myxstream_mixer::backend::Sink>,
    sources: BTreeSet<String>,
    streams: Vec<AppStream>,
}

#[derive(Debug)]
struct Command {
    edit: Edit,
    reply: Option<Reply>,
}

#[derive(Debug)]
enum ActorMessage {
    Request(Command),
    Startup {
        command: StartupCommand,
        reply: oneshot::Sender<Result<(), myxstream_mixer::Error>>,
    },
    FlushPersistence(oneshot::Sender<()>),
    FreezeBackground(oneshot::Sender<()>),
    Quiesce(oneshot::Sender<()>),
    SchedulePinFollowup(oneshot::Sender<()>),
    ResetLoudness {
        mix_id: String,
        reply: oneshot::Sender<Result<(), AudioError>>,
    },
    Stop {
        accepted: oneshot::Sender<()>,
        reply: oneshot::Sender<bool>,
    },
    #[cfg(test)]
    QueueBarrier(oneshot::Sender<()>),
}

#[derive(Debug)]
enum StartupCommand {
    Backend(Box<BackendAction>),
    SeedDevices {
        read: DeviceRead,
        captured_default: Option<String>,
        first_launch: bool,
    },
    SeedStreams(Vec<AppStream>),
    StartControllers,
    StartOutputPolicy,
}

#[derive(Clone, Debug)]
enum BackendAction {
    Plan(Plan),
    PausePolicy(bool),
    SetDeviceVolume {
        sink: ResolvedSink,
        volume: f64,
        unchanged_is_noop: bool,
    },
    SetDeviceMute {
        sink: ResolvedSink,
        muted: bool,
    },
    ToggleDeviceMute {
        sink: ResolvedSink,
    },
    StepDeviceVolume {
        sink: ResolvedSink,
        delta: f64,
    },
    DeviceKeyStep {
        sink: ResolvedSink,
        delta: f64,
    },
    Restore {
        store: Store,
        restore: persist::RestoreHandle,
        current: Arc<MixerModel>,
        observation: RestoreObservation,
        current_pause_policy: bool,
    },
    Reapply(Reapply),
    Align {
        changes: Vec<(myxstream_mixer::model::Mix, myxstream_mixer::model::Mix)>,
    },
    ProfileTransition {
        forward: Plan,
        rollback: Plan,
        model: Arc<MixerModel>,
        streams: Vec<AppStream>,
    },
    EffectTransition {
        forward: Plan,
        rollback: Plan,
        model: Arc<MixerModel>,
        rollback_model: Arc<MixerModel>,
        streams: Vec<AppStream>,
        reconcile_pins: bool,
    },
    MixTransition {
        forward: Plan,
        rollback: Plan,
    },
    SetDuckingGain {
        cell: myxstream_mixer::model::Cell,
        reduction_db: f64,
    },
    SetLoudnessGain {
        mix: myxstream_mixer::model::Mix,
        gain_db: f64,
    },
    /// Write the adopted strip and return the input sink to
    /// unity, resetting the input first when its original read exceeded unity.
    /// On failure the committed `previous` channel is re-applied, so the
    /// model-owned stages never keep an uncommitted level.
    AdoptChannelGain {
        previous: myxstream_mixer::model::Channel,
        adopted: myxstream_mixer::model::Channel,
        input_sink: StereoGain,
    },
    ReconcilePins {
        model: Arc<MixerModel>,
        streams: Vec<AppStream>,
        invalidate: bool,
    },
    PlanAndPins {
        plan: Plan,
        model: Arc<MixerModel>,
        streams: Vec<AppStream>,
        pins_first: bool,
        invalidate: bool,
    },
    ReconcileOutputs {
        plan: Plan,
        model: Arc<MixerModel>,
        streams: Vec<AppStream>,
        sources: Option<BTreeSet<String>>,
        invalidate: bool,
    },
}

#[derive(Clone, Debug)]
enum Reapply {
    Channel(
        myxstream_mixer::model::Channel,
        Vec<myxstream_mixer::model::Cell>,
    ),
    Mix(
        myxstream_mixer::model::Mix,
        Vec<myxstream_mixer::model::Cell>,
    ),
    Cell(myxstream_mixer::model::Cell),
    Output(myxstream_mixer::model::Mix),
    Source(myxstream_mixer::model::Channel),
}

#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "the bounded backend queue owns exactly one rich action at a time"
)]
enum BackendJob {
    Action {
        action: BackendAction,
        direct: Option<oneshot::Sender<Result<ActionOutput, ActionError>>>,
    },
    ReleasePins(oneshot::Sender<()>),
    Stop(oneshot::Sender<bool>),
}

#[derive(Debug)]
struct BackendDone {
    result: Result<ActionOutput, ActionError>,
}

#[derive(Debug, Default)]
struct ActionOutput {
    device: Option<DeviceObservation>,
    restored: Option<persist::RestoreApplied>,
    wholesale: Option<wholesale::Prepared>,
}

#[derive(Debug)]
enum ActionError {
    Backend(myxstream_mixer::Error),
    OutputVolumeUnconfirmed,
    OutputBindingChanged,
    Alignment {
        rolled_back: bool,
    },
    Profile {
        rolled_back: bool,
    },
    MixTransition {
        rolled_back: bool,
    },
    Restore(AudioError),
    RestoreApply {
        rolled_back: bool,
        event: persist::StoreEvent,
    },
}

impl From<myxstream_mixer::Error> for ActionError {
    fn from(error: myxstream_mixer::Error) -> Self {
        Self::Backend(error)
    }
}

#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag records an independent phase of the serialized mutation protocol"
)]
struct Pending {
    before: Arc<Snapshot>,
    /// The candidate image. It is unique until it is committed, so the
    /// commit and the completion steps write it through `Arc::make_mut`
    /// without a copy and publish it by reference count.
    next: Arc<Snapshot>,
    changes: Vec<Change>,
    reply: Option<Reply>,
    failure: AudioError,
    force_revision: bool,
    clear_failed: Vec<String>,
    alignment: Option<AlignmentObservation>,
    commit_before_action: bool,
    precommitted: bool,
    streams: Vec<AppStream>,
    device_changes: Vec<DeviceChange>,
    kind: MutationKind,
    profile_document: Option<ProfilesDocument>,
    controller_retry: Option<ControllerRetry>,
    reset_loudness: bool,
    force_unity: Option<String>,
    fallback_profiles: Option<Arc<Profiles>>,
    previous_muted: Option<bool>,
    metric_kind: MetricKind,
    metric_started: Instant,
    /// The admitted device read's mark, recorded once this edit commits.
    device_read: Option<DeviceReadMark>,
}

impl Pending {
    /// Takes back the result fields that a commit before the backend action
    /// moved into its publication, so the reply sent once the action
    /// completes carries the same values.
    fn restore_published(&mut self, published: CommitResult) {
        self.changes = published.changes;
        self.alignment = published.alignment;
        self.streams = published.streams;
        self.device_changes = published.device_changes;
        self.kind = published.kind;
        self.fallback_profiles = published.fallback_profiles;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MetricKind {
    Mutation,
    PinReconcile,
    HostReapply,
    Controller,
}

#[derive(Clone, Debug)]
enum ControllerRetry {
    Ducking(CellKey),
    Loudness(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum MeterCommand {
    ResetLoudness { mix_id: String },
}

/// Cloneable front door for RPC handlers and lifecycle.
#[derive(Clone)]
pub(crate) struct Handle {
    commands: mpsc::Sender<ActorMessage>,
    state: watch::Receiver<Arc<Snapshot>>,
    reader: Arc<dyn AudioReader>,
    commit_sink: watch::Sender<Option<Arc<dyn CommitSink>>>,
    persistence: watch::Sender<Option<Persistence>>,
    ducking_levels: watch::Receiver<Arc<HashMap<CellKey, f64>>>,
    loudness_gains: watch::Receiver<Arc<HashMap<String, f64>>>,
    meter_inputs: watch::Sender<MeterInputs>,
    last_sinks: watch::Receiver<Vec<myxstream_mixer::backend::Sink>>,
    started_at: Instant,
    restore: Option<persist::RestoreHandle>,
    device_demand: watch::Sender<BTreeSet<ConnectionId>>,
    device_keys: watch::Sender<Option<crate::device_keys::ActionHandle>>,
    metrics: crate::diagnostics::EngineMetrics,
    /// Fixed by the backend at construction.
    realtime: myxstream_mixer::backend::RealtimePath,
}

/// Events that require daemon lifecycle action. High-rate graph/device
/// observations stay inside the engine and never enter this channel.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LifecycleEvent {
    CoreLost { reason: String },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RuntimeEvent {
    Lifecycle(LifecycleEvent),
    Meter(MeterCommand),
}

/// Owns every long-lived engine task and the typed backend-event output used
/// by lifecycle/controllers. Lifecycle consumes `CoreLost` and exits 6
/// after calling [`Engine::stop`].
pub(crate) struct Engine {
    handle: Handle,
    core_lost_event: watch::Receiver<Option<String>>,
    core_lost_seen: bool,
    backend_start: Option<oneshot::Sender<()>>,
    actor_ready: Option<oneshot::Receiver<()>>,
    started: Option<oneshot::Receiver<Result<Option<String>, myxstream_mixer::Error>>>,
    actor_task: JoinHandle<()>,
    backend_task: JoinHandle<()>,
    backend_jobs: mpsc::Sender<BackendJob>,
    meter_commands: mpsc::Receiver<MeterCommand>,
    event_sink: Arc<dyn BackendEventSink>,
}

impl fmt::Debug for Engine {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MixerEngine")
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
use fixture_tests::{
    PROFILE_COMPARE_TARGET, PROFILE_DEEP_COMPARISONS, record_profile_deep_comparison,
};
