//! Per-store persist-after-load worker.
//!
//! Lifecycle retains the document and `PersistAfterLoad` gate produced by
//! each successful load and passes the three stores independently. The
//! single-writer mixer stores retain that load identity so hand edits remain
//! conflicts. The multi-writer `app.toml` store instead rereads under every
//! app-lock scope and compares only audiod's `[audio]` and `[bar]` keys with
//! its retained baseline before merging them.

use std::borrow::Borrow;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use myxstream_core::roots::Roots;
use myxstream_core::roots::inventory::Store;
use myxstream_ipc::types::Revision;
use myxstream_mixer::codec::{MixerDocument, ProfilesDocument};
use myxstream_mixer::model::MixerModel;
use myxstream_mixer::profiles::Profiles;
use myxstream_store::StoreError;
use myxstream_store::app_settings::{AppSettingsDocument, AudioSettings, BarSettings, HiddenEntry};
use myxstream_store::atomic::{AtomicConfig, Commit, PersistAfterLoad};
use myxstream_store::locks::{LockName, LockSet};
use myxstream_store::restore::Committed;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use super::Snapshot;
use crate::error::AudioError;
use crate::wire::state::StoreHealth;

const DEBOUNCE: Duration = Duration::from_secs(1);
const STOP_WAIT: Duration = Duration::from_secs(4);

fn arc_values_equal<T: PartialEq>(left: &Arc<T>, right: &Arc<T>) -> bool {
    Arc::ptr_eq(left, right) || left.as_ref() == right.as_ref()
}

/// Whether audiod's `app.toml` keys differ: `[audio]`, `[bar]` and
/// `audio.hidden_devices`, with what was last seen of each device.
fn settings_differ(latest: &Snapshot, persisted: &Snapshot) -> bool {
    latest.audio != persisted.audio
        || latest.bar != persisted.bar
        || latest.hidden_devices != persisted.hidden_devices
        || latest.hidden_seen != persisted.hidden_seen
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct StoreEvent {
    pub(crate) store: Store,
    pub(crate) path: PathBuf,
    pub(crate) health: StoreHealth,
}

#[derive(Debug)]
pub(crate) struct ArmedStore<D> {
    document: D,
    gate: PersistAfterLoad,
}

impl<D> ArmedStore<D> {
    pub(crate) const fn new(document: D, gate: PersistAfterLoad) -> Self {
        Self { document, gate }
    }
}

/// Three independent gates. A failed store is `None`; the other stores stay
/// writable.
#[derive(Debug, Default)]
pub(crate) struct ArmedStores {
    pub(crate) mixer: Option<ArmedStore<MixerDocument>>,
    pub(crate) profiles: Option<ArmedStore<ProfilesDocument>>,
    pub(crate) settings: Option<ArmedStore<AppSettingsDocument>>,
}

impl ArmedStores {
    pub(crate) const fn new(
        mixer: Option<ArmedStore<MixerDocument>>,
        profiles: Option<ArmedStore<ProfilesDocument>>,
        settings: Option<ArmedStore<AppSettingsDocument>>,
    ) -> Self {
        Self {
            mixer,
            profiles,
            settings,
        }
    }
}

#[derive(Debug)]
enum Control {
    Restore {
        store: Store,
        reply: oneshot::Sender<Result<PreparedRestore, AudioError>>,
    },
    Arm {
        restored: PreparedRestore,
        committed_model: Option<Arc<MixerModel>>,
        reply: oneshot::Sender<Result<RestoreApplied, AudioError>>,
    },
    Discard {
        restored: PreparedRestore,
        reply: oneshot::Sender<StoreEvent>,
    },
    Stop(oneshot::Sender<()>),
}

#[derive(Clone, Debug)]
pub(crate) struct RestoreHandle {
    control: mpsc::Sender<Control>,
}

#[derive(Debug)]
pub(crate) struct RestoreApplied {
    pub(crate) store: Store,
    pub(crate) path: PathBuf,
    pub(crate) data: RestoredData,
}

#[derive(Clone, Debug)]
pub(crate) enum RestoredData {
    Mixer(Arc<myxstream_mixer::model::MixerModel>),
    Profiles(Arc<Profiles>),
    /// `[audio]`, `[bar]` and the `audio.hidden_devices` entries.
    Settings(AudioSettings, BarSettings, Arc<[HiddenEntry]>),
}

#[derive(Debug)]
enum RestoredDocument {
    Mixer(MixerDocument, PersistAfterLoad),
    Profiles(ProfilesDocument, PersistAfterLoad),
    Settings(AppSettingsDocument, PersistAfterLoad),
}

/// A published and validated restore whose persistence gate is deliberately
/// not yet installed. The backend must either arm it after applying the live
/// state, or discard it and leave the store unarmed.
#[derive(Debug)]
pub(crate) struct PreparedRestore {
    store: Store,
    path: PathBuf,
    document: RestoredDocument,
}

impl PreparedRestore {
    pub(crate) fn data(&self) -> RestoredData {
        match &self.document {
            RestoredDocument::Mixer(document, _) => {
                RestoredData::Mixer(Arc::new(document.model().clone())) // clone: the actor owns the restored model while the worker retains its document.
            }
            RestoredDocument::Profiles(document, _) => {
                RestoredData::Profiles(Arc::new(document.profiles().clone())) // clone: the actor owns the restored profiles while the worker retains its document.
            }
            RestoredDocument::Settings(document, _) => {
                let settings = *document.settings();
                RestoredData::Settings(
                    settings.audio,
                    settings.bar,
                    Arc::from(document.hidden_entries()),
                )
            }
        }
    }
}

impl RestoreHandle {
    pub(crate) async fn restore(&self, store: Store) -> Result<PreparedRestore, AudioError> {
        let (reply, result) = oneshot::channel();
        self.control
            .send(Control::Restore { store, reply })
            .await
            .map_err(|_| AudioError::Internal("persistence worker stopped"))?;
        result
            .await
            .map_err(|_| AudioError::Internal("persistence worker stopped"))?
    }

    pub(crate) async fn arm(
        &self,
        restored: PreparedRestore,
        committed_model: Option<Arc<MixerModel>>,
    ) -> Result<RestoreApplied, AudioError> {
        let (reply, result) = oneshot::channel();
        self.control
            .send(Control::Arm {
                restored,
                committed_model,
                reply,
            })
            .await
            .map_err(|_| AudioError::Internal("persistence worker stopped"))?;
        result
            .await
            .map_err(|_| AudioError::Internal("persistence worker stopped"))?
    }

    pub(crate) async fn discard(&self, restored: PreparedRestore) -> StoreEvent {
        let store = restored.store;
        let path = restored.path.clone(); // clone: fallback status survives a stopped worker.
        let (reply, result) = oneshot::channel();
        if self
            .control
            .send(Control::Discard { restored, reply })
            .await
            .is_ok()
            && let Ok(event) = result.await
        {
            return event;
        }
        StoreEvent {
            store,
            path,
            health: StoreHealth::DurabilityUncertain,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Handle {
    snapshots: watch::Sender<Arc<Snapshot>>,
    control: mpsc::Sender<Control>,
    events: Option<mpsc::UnboundedReceiver<StoreEvent>>,
    task: Option<JoinHandle<()>>,
    profile_document: ProfilesDocument,
}

impl Handle {
    pub(crate) fn publish(&self, snapshot: Arc<Snapshot>) {
        self.snapshots.send_replace(snapshot);
    }

    pub(crate) fn take_events(&mut self) -> Option<mpsc::UnboundedReceiver<StoreEvent>> {
        self.events.take()
    }

    /// The exact loaded document used by the actor's profile precommit
    /// validator. It preserves unknown members while enforcing the 6 MiB cap.
    pub(crate) fn take_profile_document(&mut self) -> ProfilesDocument {
        std::mem::replace(&mut self.profile_document, ProfilesDocument::missing())
    }

    pub(crate) fn restore_handle(&self) -> RestoreHandle {
        RestoreHandle {
            control: self.control.clone(), // clone: restore requests share the persistence control queue.
        }
    }

    /// Flushes pending armed writes and observes the worker task.
    pub(crate) async fn stop(&mut self) {
        let deadline = tokio::time::Instant::now() + STOP_WAIT;
        let (reply, done) = oneshot::channel();
        if matches!(
            tokio::time::timeout_at(deadline, self.control.send(Control::Stop(reply))).await,
            Ok(Ok(()))
        ) && tokio::time::timeout_at(deadline, done).await.is_err()
        {
            tracing::warn!("persistence stop acknowledgement timed out");
        }
        if let Some(mut task) = self.task.take()
            && tokio::time::timeout_at(deadline, &mut task).await.is_err()
        {
            tracing::warn!("persistence worker stop timed out");
            task.abort();
            let _aborted = task.await;
        }
    }
}

/// Starts from the exact documents and gates produced by load.
pub(crate) fn spawn(roots: Roots, initial: Arc<Snapshot>, stores: ArmedStores) -> Handle {
    let profile_document = stores
        .profiles
        .as_ref()
        .map_or_else(ProfilesDocument::missing, |store| store.document.clone()); // clone: persistence worker owns the exact loaded document.
    let persisted = initial.as_ref().clone(); // clone: worker owns its last persisted baseline.
    let (snapshots, snapshot_rx) = watch::channel(initial);
    let (control, control_rx) = mpsc::channel(1);
    // At most one terminal disarm event per store: after conflict or
    // durability uncertainty its retained gate rejects further writes.
    let (event_tx, events) = mpsc::unbounded_channel();
    let task = tokio::spawn(run(
        roots,
        stores,
        persisted,
        snapshot_rx,
        control_rx,
        event_tx,
    ));
    Handle {
        snapshots,
        control,
        events: Some(events),
        task: Some(task),
        profile_document,
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one select loop serialises snapshots, restores, and retained store gates"
)]
async fn run(
    roots: Roots,
    mut stores: ArmedStores,
    mut persisted: Snapshot,
    mut snapshots: watch::Receiver<Arc<Snapshot>>,
    mut control: mpsc::Receiver<Control>,
    events: mpsc::UnboundedSender<StoreEvent>,
) {
    let mut pending_mixer: Option<Arc<Snapshot>> = None;
    let mut awaiting_mixer: Option<Revision> = None;
    let mut awaiting_profiles: Option<Revision> = None;
    let mut awaiting_settings: Option<Revision> = None;
    let debounce = tokio::time::sleep(Duration::MAX);
    tokio::pin!(debounce);
    loop {
        tokio::select! {
            changed = snapshots.changed() => {
                if changed.is_err() {
                    break;
                }
                let latest = snapshots.borrow_and_update().clone(); // clone: release watch borrow before disk I/O.
                if awaiting_profiles.is_some_and(|barrier| latest.revision > barrier) {
                    awaiting_profiles = None;
                }
                if awaiting_profiles.is_none()
                    && !arc_values_equal(&latest.profiles, &persisted.profiles)
                    && let Some(store) = stores.profiles.take()
                {
                    let (store, committed) = commit_profiles(roots.clone(), store, Arc::clone(&latest), &events).await; // clone: blocking save owns roots and snapshot.
                    stores.profiles = Some(store);
                    if committed {
                        persisted.profiles.clone_from(&latest.profiles);
                    }
                }
                if awaiting_settings.is_some_and(|barrier| latest.revision > barrier) {
                    awaiting_settings = None;
                }
                if awaiting_settings.is_none()
                    && settings_differ(&latest, &persisted)
                    && let Some(store) = stores.settings.take()
                {
                    let (store, committed) = commit_settings(roots.clone(), store, Arc::clone(&latest), &events).await; // clone: blocking save owns roots and snapshot.
                    stores.settings = Some(store);
                    if committed {
                        persisted.audio = latest.audio;
                        persisted.bar = latest.bar;
                        persisted.hidden_devices = Arc::clone(&latest.hidden_devices); // clone: the baseline shares the committed list.
                        persisted.hidden_seen = Arc::clone(&latest.hidden_seen); // clone: the baseline shares what was remembered.
                    }
                }
                if awaiting_mixer.is_some_and(|barrier| latest.revision > barrier) {
                    awaiting_mixer = None;
                }
                if awaiting_mixer.is_none()
                    && !arc_values_equal(&latest.model, &persisted.model)
                    && stores.mixer.as_ref().is_some_and(|store| store.gate.is_armed()) {
                    pending_mixer = Some(latest);
                    debounce.as_mut().reset(tokio::time::Instant::now() + DEBOUNCE);
                } else if awaiting_mixer.is_none()
                    && arc_values_equal(&latest.model, &persisted.model)
                {
                    pending_mixer = None;
                }
            }
            () = &mut debounce, if pending_mixer.is_some() => {
                if let (Some(latest), Some(store)) = (pending_mixer.take(), stores.mixer.take()) {
                    let (store, committed) = commit_mixer(roots.clone(), store, Arc::clone(&latest), &events).await; // clone: debounce retains its immutable candidate.
                    stores.mixer = Some(store);
                    if committed {
                        persisted.model.clone_from(&latest.model);
                    }
                }
            }
            command = control.recv() => match command {
                Some(Control::Restore { store, reply }) => {
                    let path = roots.store_path(store, None);
                    let restore_roots = roots.clone(); // clone: blocking restore owns resolved roots.
                    let restored = tokio::task::spawn_blocking(move || crate::restore::restore_store(&restore_roots, store)).await;
                    let result = match restored {
                        Ok(Ok(restored)) => {
                            let document = match restored.decoded {
                                crate::stores::Decoded::Mixer(document) => {
                                    stores.mixer = None;
                                    pending_mixer = None;
                                    awaiting_mixer = None;
                                    RestoredDocument::Mixer(document, restored.gate)
                                }
                                crate::stores::Decoded::Profiles(document) => {
                                    stores.profiles = None;
                                    awaiting_profiles = None;
                                    RestoredDocument::Profiles(document, restored.gate)
                                }
                                crate::stores::Decoded::App(document) => {
                                    stores.settings = None;
                                    awaiting_settings = None;
                                    RestoredDocument::Settings(document, restored.gate)
                                }
                            };
                            Ok(PreparedRestore {
                                store,
                                path: restored.path,
                                document,
                            })
                        }
                        Ok(Err(failure)) => {
                            if failure.committed != Committed::Unchanged {
                                let health = if failure.committed == Committed::PrimaryMovedAside {
                                    StoreHealth::Failed(myxstream_store::FailureReason::RecoveryNeeded)
                                } else {
                                    StoreHealth::DurabilityUncertain
                                };
                                match store {
                                    Store::Mixer => {
                                        stores.mixer = None;
                                        pending_mixer = None;
                                        awaiting_mixer = None;
                                    }
                                    Store::MixerProfiles => {
                                        stores.profiles = None;
                                        awaiting_profiles = None;
                                    }
                                    Store::AppSettings => {
                                        stores.settings = None;
                                        awaiting_settings = None;
                                    }
                                    _ => {}
                                }
                                let _sent = events.send(StoreEvent {
                                    store,
                                    path,
                                    health,
                                });
                            }
                            Err(failure.error)
                        }
                        Err(error) => {
                            tracing::error!(%error, ?store, "restore worker panicked");
                            Err(AudioError::Internal("restore worker panicked"))
                        }
                    };
                    if let Err(Ok(restored)) = reply.send(result) {
                        let _sent = events.send(StoreEvent {
                            store: restored.store,
                            path: restored.path,
                            health: StoreHealth::DurabilityUncertain,
                        });
                    }
                }
                Some(Control::Arm {
                    restored,
                    committed_model,
                    reply,
                }) => {
                    let PreparedRestore { store, path, document } = restored;
                    // The actor cannot publish another data commit while the
                    // restore job is pending. Any snapshot newer than this
                    // barrier therefore contains the restore commit or a
                    // later coalesced edit and is safe to persist.
                    let barrier = snapshots.borrow().revision;
                    let data = match document {
                        RestoredDocument::Mixer(document, gate) => {
                            let model = committed_model.unwrap_or_else(|| {
                                Arc::new(document.model().clone()) // clone: fallback represents a store without a live graph apply.
                            });
                            stores.mixer = Some(ArmedStore::new(document, gate));
                            persisted.model = Arc::clone(&model); // clone: persistence baseline and actor result share the committed model.
                            awaiting_mixer = Some(barrier);
                            RestoredData::Mixer(model)
                        }
                        RestoredDocument::Profiles(document, gate) => {
                            let profiles = Arc::new(document.profiles().clone()); // clone: persistence baseline and actor result own the restored profiles.
                            stores.profiles = Some(ArmedStore::new(document, gate));
                            persisted.profiles = Arc::clone(&profiles); // clone: persistence baseline and actor result share restored profiles.
                            awaiting_profiles = Some(barrier);
                            RestoredData::Profiles(profiles)
                        }
                        RestoredDocument::Settings(document, gate) => {
                            let settings = *document.settings();
                            let hidden: Arc<[HiddenEntry]> = Arc::from(document.hidden_entries());
                            stores.settings = Some(ArmedStore::new(document, gate));
                            persisted.audio = settings.audio;
                            persisted.bar = settings.bar;
                            persisted.set_hidden_entries(&hidden);
                            awaiting_settings = Some(barrier);
                            RestoredData::Settings(settings.audio, settings.bar, hidden)
                        }
                    };
                    let _sent = reply.send(Ok(RestoreApplied { store, path, data }));
                }
                Some(Control::Discard { restored, reply }) => {
                    let event = StoreEvent {
                        store: restored.store,
                        path: restored.path,
                        health: StoreHealth::DurabilityUncertain,
                    };
                    match restored.document {
                        RestoredDocument::Mixer(_, _) => {
                            stores.mixer = None;
                            pending_mixer = None;
                            awaiting_mixer = None;
                        }
                        RestoredDocument::Profiles(_, _) => {
                            stores.profiles = None;
                            awaiting_profiles = None;
                        }
                        RestoredDocument::Settings(_, _) => {
                            stores.settings = None;
                            awaiting_settings = None;
                        }
                    }
                    let _sent = reply.send(event);
                }
                Some(Control::Stop(reply)) => {
                    let latest = snapshots.borrow_and_update().clone(); // clone: release watch borrow before flush.
                    if !arc_values_equal(&latest.profiles, &persisted.profiles)
                        && let Some(store) = stores.profiles.take()
                    {
                        let (store, _) = commit_profiles(roots.clone(), store, Arc::clone(&latest), &events).await; // clone: stop flush owns its inputs.
                        stores.profiles = Some(store);
                    }
                    if settings_differ(&latest, &persisted)
                        && let Some(store) = stores.settings.take()
                    {
                        let (store, _) = commit_settings(roots.clone(), store, Arc::clone(&latest), &events).await; // clone: stop flush owns its inputs.
                        stores.settings = Some(store);
                    }
                    if !arc_values_equal(&latest.model, &persisted.model)
                        && let Some(store) = stores.mixer.take()
                    {
                        let (store, _) = commit_mixer(roots.clone(), store, latest, &events).await; // clone: stop flush owns roots.
                        stores.mixer = Some(store);
                    }
                    let _ignored = reply.send(());
                    break;
                }
                None => break,
            }
        }
    }
}

async fn commit_mixer(
    roots: Roots,
    store: ArmedStore<MixerDocument>,
    snapshot: Arc<Snapshot>,
    events: &mpsc::UnboundedSender<StoreEvent>,
) -> (ArmedStore<MixerDocument>, bool) {
    commit_owned(roots, Store::Mixer, store, events, move |document| {
        let mut candidate = document.clone(); // clone: the mixer codec edits an owned candidate.
        candidate
            .update(snapshot.model.as_ref().clone()) // clone: codec candidate owns its model.
            .map_err(|_| StoreError::InvalidItem)?;
        let bytes = candidate.to_bytes().map_err(|_| StoreError::InvalidItem)?;
        Ok((candidate, bytes))
    })
    .await
}

async fn commit_profiles(
    roots: Roots,
    store: ArmedStore<ProfilesDocument>,
    snapshot: Arc<Snapshot>,
    events: &mpsc::UnboundedSender<StoreEvent>,
) -> (ArmedStore<ProfilesDocument>, bool) {
    commit_owned(
        roots,
        Store::MixerProfiles,
        store,
        events,
        move |document| {
            profile_save_bytes(document, snapshot.profiles.as_ref())
                .map_err(|_| StoreError::TooLarge)
        },
    )
    .await
}

async fn commit_settings(
    roots: Roots,
    store: ArmedStore<AppSettingsDocument>,
    snapshot: Arc<Snapshot>,
    events: &mpsc::UnboundedSender<StoreEvent>,
) -> (ArmedStore<AppSettingsDocument>, bool) {
    let was_armed = store.gate.is_armed();
    let event_path = roots.store_path(Store::AppSettings, None);
    let result = tokio::task::spawn_blocking(move || {
        commit_settings_blocking(&roots, store, snapshot.as_ref())
    })
    .await;
    match result {
        Ok(Ok(store)) => {
            if !was_armed {
                let _reported = events.send(StoreEvent {
                    store: Store::AppSettings,
                    path: event_path,
                    health: StoreHealth::Armed,
                });
            }
            (store, true)
        }
        Ok(Err(failure)) => {
            let SettingsCommitFailure { store, error, path } = *failure;
            tracing::error!(reason = ?error.reason(), store = ?Store::AppSettings, "audiod persistence failed");
            if !store.gate.is_armed() {
                let health = if error.durability_uncertain() {
                    StoreHealth::DurabilityUncertain
                } else {
                    StoreHealth::Failed(error.reason())
                };
                let _reported = events.send(StoreEvent {
                    store: Store::AppSettings,
                    path,
                    health,
                });
            }
            (store, false)
        }
        Err(error) => {
            tracing::error!(%error, store = ?Store::AppSettings, "audiod persistence worker panicked");
            std::panic::resume_unwind(error.into_panic());
        }
    }
}

fn commit_settings_blocking(
    roots: &Roots,
    mut store: ArmedStore<AppSettingsDocument>,
    snapshot: &Snapshot,
) -> Result<ArmedStore<AppSettingsDocument>, Box<SettingsCommitFailure>> {
    let file = match AtomicConfig::for_store(roots, Store::AppSettings, None) {
        Ok(file) => file,
        Err(error) => {
            return Err(settings_commit_failure(
                store,
                SettingsCommitError::Store(error),
                PathBuf::new(),
            ));
        }
    };
    let path = file.path().to_owned();
    let locks = match LockSet::exclusive(roots, [LockName::App]) {
        Ok(locks) => locks,
        Err(error) => {
            return Err(settings_commit_failure(
                store,
                SettingsCommitError::Store(error),
                path,
            ));
        }
    };

    // app.toml has two writers. The current lock scope owns a
    // fresh, fully validated document and fingerprint; the startup or
    // previous-commit document is only the owned-key conflict baseline.
    let (mut candidate, mut gate) = match crate::stores::load_settings(&file, &locks) {
        crate::stores::StoreLoad::Document(document, gate) => (document, gate),
        crate::stores::StoreLoad::FirstRun(gate) => (AppSettingsDocument::first_run(), gate),
        crate::stores::StoreLoad::Failed(failure) => {
            store.gate.disarm();
            return Err(settings_commit_failure(
                store,
                SettingsCommitError::Load(failure),
                path,
            ));
        }
    };
    let baseline = store.document.settings();
    let current = candidate.settings();
    if current.audio != baseline.audio
        || current.bar != baseline.bar
        || candidate.hidden_entries() != store.document.hidden_entries()
    {
        store.gate.disarm();
        return Err(settings_commit_failure(
            store,
            SettingsCommitError::Conflict,
            path,
        ));
    }
    if candidate.set_audio(snapshot.audio).is_err()
        || candidate.set_bar(snapshot.bar).is_err()
        || candidate
            .set_hidden_entries(&snapshot.hidden_entries())
            .is_err()
    {
        store.gate.disarm();
        return Err(settings_commit_failure(
            store,
            SettingsCommitError::Write,
            path,
        ));
    }
    let Ok(bytes) = candidate.to_bytes() else {
        store.gate.disarm();
        return Err(settings_commit_failure(
            store,
            SettingsCommitError::Write,
            path,
        ));
    };
    match file.commit(&locks, &mut gate, &bytes) {
        Ok(Commit::Published | Commit::Unchanged) => {
            store.document = candidate;
            store.gate = gate;
            Ok(store)
        }
        Err(error) => {
            // A durability error happens after publication. Retaining the
            // candidate lets the mandatory reread recognise its own keys.
            if matches!(error, StoreError::DurabilityUncertain { .. }) {
                store.document = candidate;
            }
            store.gate = gate;
            Err(settings_commit_failure(
                store,
                SettingsCommitError::Store(error),
                path,
            ))
        }
    }
}

#[derive(Debug)]
enum SettingsCommitError {
    Store(StoreError),
    Load(crate::stores::Failure),
    Conflict,
    Write,
}

#[derive(Debug)]
struct SettingsCommitFailure {
    store: ArmedStore<AppSettingsDocument>,
    error: SettingsCommitError,
    path: PathBuf,
}

fn settings_commit_failure(
    store: ArmedStore<AppSettingsDocument>,
    error: SettingsCommitError,
    path: PathBuf,
) -> Box<SettingsCommitFailure> {
    Box::new(SettingsCommitFailure { store, error, path })
}

impl SettingsCommitError {
    fn reason(&self) -> myxstream_store::FailureReason {
        match self {
            Self::Store(error) => error.failure_reason(),
            Self::Load(failure) => failure.reason,
            Self::Conflict => myxstream_store::FailureReason::Conflict,
            Self::Write => myxstream_store::FailureReason::Bounds,
        }
    }

    const fn durability_uncertain(&self) -> bool {
        matches!(self, Self::Store(StoreError::DurabilityUncertain { .. }))
    }
}

async fn commit_owned<D: Send + 'static>(
    roots: Roots,
    store_name: Store,
    store: ArmedStore<D>,
    events: &mpsc::UnboundedSender<StoreEvent>,
    update: impl FnOnce(&D) -> Result<(D, Vec<u8>), StoreError> + Send + 'static,
) -> (ArmedStore<D>, bool) {
    if !store.gate.is_armed() {
        return (store, false);
    }
    let result = tokio::task::spawn_blocking(move || {
        let file = match AtomicConfig::for_store(&roots, store_name, None) {
            Ok(file) => file,
            Err(error) => return Err((store, error, PathBuf::new())),
        };
        let lock = match store_name {
            Store::Mixer => LockName::Mixer,
            Store::MixerProfiles => LockName::MixerProfiles,
            Store::AppSettings => LockName::App,
            _ => return Err((store, StoreError::InvalidItem, file.path().to_owned())),
        };
        let path = file.path().to_owned();
        let locks = match LockSet::exclusive(&roots, [lock]) {
            Ok(locks) => locks,
            Err(error) => return Err((store, error, path)),
        };
        let (candidate, bytes) = match update(&store.document) {
            Ok(prepared) => prepared,
            Err(error) => return Err((store, error, path)),
        };
        let mut store = store;
        match file.commit(&locks, &mut store.gate, &bytes) {
            Ok(Commit::Published | Commit::Unchanged) => {
                store.document = candidate;
                Ok(store)
            }
            Err(error) => Err((store, error, path)),
        }
    })
    .await;
    match result {
        Ok(Ok(store)) => (store, true),
        Ok(Err((store, error, path))) => {
            tracing::error!(reason = ?error.failure_reason(), store = ?store_name, "audiod persistence failed");
            if !store.gate.is_armed() {
                let health = if matches!(error, StoreError::DurabilityUncertain { .. }) {
                    StoreHealth::DurabilityUncertain
                } else {
                    StoreHealth::Failed(error.failure_reason())
                };
                let _reported = events.send(StoreEvent {
                    store: store_name,
                    path,
                    health,
                });
            }
            (store, false)
        }
        Err(error) => {
            tracing::error!(%error, store = ?store_name, "audiod persistence worker panicked");
            // The moved gate cannot be reconstructed. Product profiles abort
            // on panic, so a panic in the commit has already
            // ended the process, and a join cancelled at runtime shutdown
            // panics in `into_panic`; only the unwinding test harness resumes
            // the commit's own panic here.
            std::panic::resume_unwind(error.into_panic());
        }
    }
}

/// Checks a profiles-store candidate against its budgets and encodes it.
/// `prepare` uses it to refuse an edit before the engine commits, and the
/// persistence worker writes the bytes it returns. The candidate document
/// is built from the borrowed profiles, so a refusal leaves `document`
/// unchanged and nothing copies the profiles beforehand.
pub(crate) fn profile_save_bytes(
    document: &ProfilesDocument,
    profiles: impl Borrow<Profiles>,
) -> Result<(ProfilesDocument, Vec<u8>), AudioError> {
    let profiles = profiles.borrow();
    for profile in &profiles.profiles {
        crate::wire::budget::check_model_budgets(&profile.snapshot)
            .map_err(crate::wire::budget::BudgetCheckError::mutation_refusal)?;
    }
    let candidate = document
        .updated(profiles)
        .map_err(|_| AudioError::ProfileSnapshotTooLarge)?;
    let bytes = candidate
        .to_bytes()
        .map_err(|_| AudioError::ProfileSnapshotTooLarge)?;
    Ok((candidate, bytes))
}

#[cfg(test)]
#[path = "tests/persist.rs"]
mod tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::armed_stores_for_test;
