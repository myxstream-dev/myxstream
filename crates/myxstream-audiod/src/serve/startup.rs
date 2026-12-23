//! Store loading, initial model setup and startup waits.

use std::sync::Arc;

use myxstream_core::roots::inventory::Store;
use myxstream_mixer::codec::{MixerDocument, ProfilesDocument};
use myxstream_mixer::model::{Cell, Mix, MixerModel, Operation, ensure_system_channel};
use myxstream_mixer::profiles::Profiles;
use myxstream_store::app_settings::{AppSettingsDocument, AudioSettings, BarSettings, HiddenEntry};
use myxstream_store::atomic::AtomicConfig;
use myxstream_store::locks::{LockName, LockSet};
use tokio::sync::watch;

use super::{Observer, Snapshot};
use crate::engine::persist::{ArmedStore, ArmedStores};
use crate::wire::state::StoreHealth;
use crate::{stores, wire};

#[derive(Debug)]
pub(super) struct LoadedStores {
    pub(super) snapshot: Snapshot,
    pub(super) armed: ArmedStores,
    pub(super) persistence: myxstream_ipc::dto::audio::model::Persistence,
    pub(super) first_launch: bool,
}

fn report_load<D>(
    file: &AtomicConfig,
    store: Store,
) -> impl FnOnce(stores::StoreLoad<D>) -> stores::StoreLoad<D> + '_ {
    move |outcome| {
        if let stores::StoreLoad::Failed(failure) = &outcome {
            tracing::error!(
                target: "myxstream_audiod::serve",
                store = ?store,
                path = %file.path().display(),
                reason = stores::reason_token(failure.reason),
                at = failure.at.as_deref(),
                "audio store load failed"
            );
        }
        outcome
    }
}

fn loaded_mixer(
    outcome: stores::StoreLoad<MixerDocument>,
) -> (
    MixerModel,
    Option<ArmedStore<MixerDocument>>,
    StoreHealth,
    bool,
) {
    match outcome {
        stores::StoreLoad::Document(document, gate) => (
            document.model().clone(), // clone: runtime model and armed document must own the loaded image.
            Some(ArmedStore::new(document, gate)),
            StoreHealth::Armed,
            false,
        ),
        stores::StoreLoad::FirstRun(gate) => {
            let document = MixerDocument::first_run(0);
            (
                document.model().clone(), // clone: runtime model and armed document must own the first-run image.
                Some(ArmedStore::new(document, gate)),
                StoreHealth::Armed,
                true,
            )
        }
        stores::StoreLoad::Failed(failure) => (
            MixerModel::first_run(0),
            None,
            StoreHealth::Failed(failure.reason),
            false,
        ),
    }
}

fn loaded_profiles(
    outcome: stores::StoreLoad<ProfilesDocument>,
) -> (Profiles, Option<ArmedStore<ProfilesDocument>>, StoreHealth) {
    match outcome {
        stores::StoreLoad::Document(document, gate) => (
            document.profiles().clone(), // clone: runtime profiles and armed document retain the same image.
            Some(ArmedStore::new(document, gate)),
            StoreHealth::Armed,
        ),
        stores::StoreLoad::FirstRun(gate) => {
            let document = ProfilesDocument::missing();
            (
                document.profiles().clone(), // clone: runtime profiles and armed first-run document both persist.
                Some(ArmedStore::new(document, gate)),
                StoreHealth::Armed,
            )
        }
        stores::StoreLoad::Failed(failure) => (
            Profiles::default(),
            None,
            StoreHealth::Failed(failure.reason),
        ),
    }
}

fn loaded_settings(
    outcome: stores::StoreLoad<AppSettingsDocument>,
) -> (
    AudioSettings,
    BarSettings,
    Vec<HiddenEntry>,
    Option<ArmedStore<AppSettingsDocument>>,
    StoreHealth,
) {
    match outcome {
        stores::StoreLoad::Document(document, gate) => {
            let settings = *document.settings();
            let hidden = document.hidden_entries().to_vec();
            (
                settings.audio,
                settings.bar,
                hidden,
                Some(ArmedStore::new(document, gate)),
                StoreHealth::Armed,
            )
        }
        stores::StoreLoad::FirstRun(gate) => {
            let document = AppSettingsDocument::first_run();
            let settings = *document.settings();
            (
                settings.audio,
                settings.bar,
                Vec::new(),
                Some(ArmedStore::new(document, gate)),
                StoreHealth::Armed,
            )
        }
        stores::StoreLoad::Failed(failure) => (
            AudioSettings::default(),
            BarSettings::default(),
            Vec::new(),
            None,
            StoreHealth::Failed(failure.reason),
        ),
    }
}

pub(super) async fn load_stores(
    roots: &myxstream_core::roots::Roots,
    stop: &watch::Receiver<bool>,
    observer: &dyn Observer,
) -> Result<Option<LoadedStores>, String> {
    let mut stopping = stop.clone(); // clone: each blocking boundary observes the same signal latch.
    let setup_roots = roots.clone(); // clone: the blocking setup owns resolved roots beyond this borrow.
    let setup = tokio::task::spawn_blocking(move || {
        let locks = Arc::new(
            LockSet::exclusive(
                &setup_roots,
                [LockName::Mixer, LockName::MixerProfiles, LockName::App],
            )
            .map_err(|error| error.to_string())?,
        );
        let mixer = Arc::new(
            AtomicConfig::for_store(&setup_roots, Store::Mixer, None)
                .map_err(|error| error.to_string())?,
        );
        let profiles = Arc::new(
            AtomicConfig::for_store(&setup_roots, Store::MixerProfiles, None)
                .map_err(|error| error.to_string())?,
        );
        let settings = Arc::new(
            AtomicConfig::for_store(&setup_roots, Store::AppSettings, None)
                .map_err(|error| error.to_string())?,
        );
        Ok::<_, String>((locks, mixer, profiles, settings))
    });
    let Some(setup) = join_or_stop(setup, &mut stopping).await? else {
        return Ok(None);
    };
    let (locks, mixer_file, profiles_file, settings_file) = setup?;

    let file = Arc::clone(&mixer_file); // clone: blocking load and status retain one resolved file.
    let held = Arc::clone(&locks); // clone: all three blocking loads share the ordered lock set.
    let task = tokio::task::spawn_blocking(move || stores::load_mixer(&file, &held));
    let Some(mixer) = join_or_stop(task, &mut stopping).await? else {
        return Ok(None);
    };
    let mixer = report_load(&mixer_file, Store::Mixer)(mixer);
    observer.step("store.load.mixer");

    let file = Arc::clone(&profiles_file); // clone: blocking load and status retain one resolved file.
    let held = Arc::clone(&locks); // clone: all three blocking loads share the ordered lock set.
    let task = tokio::task::spawn_blocking(move || stores::load_profiles(&file, &held));
    let Some(profiles) = join_or_stop(task, &mut stopping).await? else {
        return Ok(None);
    };
    let profiles = report_load(&profiles_file, Store::MixerProfiles)(profiles);
    observer.step("store.load.profiles");

    let file = Arc::clone(&settings_file); // clone: blocking load and status retain one resolved file.
    let held = Arc::clone(&locks); // clone: all three blocking loads share the ordered lock set.
    let task = tokio::task::spawn_blocking(move || stores::load_settings(&file, &held));
    let Some(settings) = join_or_stop(task, &mut stopping).await? else {
        return Ok(None);
    };
    let settings = report_load(&settings_file, Store::AppSettings)(settings);
    observer.step("store.load.settings");
    if *stop.borrow() {
        return Ok(None);
    }

    let (model, mixer_store, mixer_health, first_launch) = loaded_mixer(mixer);
    let (profiles, profiles_store, profiles_health) = loaded_profiles(profiles);
    let (audio, bar, hidden, settings_store, settings_health) = loaded_settings(settings);
    let status = |store, file: &AtomicConfig, health| {
        wire::state::store_status(store, file.path(), health)
            .map_err(|_| myxstream_store::StoreError::InvalidItem)
    };
    let persistence = myxstream_ipc::dto::audio::model::Persistence::new([
        status(Store::Mixer, &mixer_file, mixer_health).map_err(|error| error.to_string())?,
        status(Store::MixerProfiles, &profiles_file, profiles_health)
            .map_err(|error| error.to_string())?,
        status(Store::AppSettings, &settings_file, settings_health)
            .map_err(|error| error.to_string())?,
    ])
    .map_err(|error| error.to_string())?;
    Ok(Some(LoadedStores {
        snapshot: Snapshot::new(model, profiles, audio, bar).with_hidden_entries(&hidden),
        armed: ArmedStores::new(mixer_store, profiles_store, settings_store),
        persistence,
        first_launch,
    }))
}

pub(super) async fn join_or_stop<T: Send + 'static>(
    task: tokio::task::JoinHandle<T>,
    stop: &mut watch::Receiver<bool>,
) -> Result<Option<T>, String> {
    if *stop.borrow() {
        return Ok(None);
    }
    tokio::select! {
        biased;
        _ = stop.changed() => Ok(None),
        result = task => result.map(Some).map_err(|error| error.to_string()),
    }
}

pub(super) fn with_system_channel(mut snapshot: Snapshot) -> Snapshot {
    if snapshot
        .model
        .channels
        .iter()
        .any(|channel| channel.id == "system")
    {
        return snapshot;
    }
    let mut candidate = snapshot.model.as_ref().clone(); // clone: refusal retains the loaded model unchanged.
    match ensure_system_channel(&mut candidate, 0) {
        Ok(true) if wire::budget::check_model_budgets(&candidate).is_ok() => {
            snapshot = Snapshot::new(
                candidate,
                snapshot.profiles.as_ref().clone(), // clone: the replacement snapshot owns the unchanged profiles.
                snapshot.audio,
                snapshot.bar,
            )
            .with_hidden(snapshot.hidden_devices, snapshot.hidden_seen);
        }
        Ok(true) => tracing::warn!(
            target: "myxstream_audiod::serve",
            "System channel exceeds the mixer wire budget; skipping it"
        ),
        Ok(false) => tracing::warn!(
            target: "myxstream_audiod::serve",
            "System channel cannot be added at the input limit"
        ),
        Err(error) => tracing::warn!(
            target: "myxstream_audiod::serve",
            %error,
            "System channel could not be added"
        ),
    }
    snapshot
}

/// A fresh store starts with a usable
/// System -> Speakers mix and an active Default profile, not with System
/// alone. Device binding is added after backend startup.
pub(super) fn with_first_launch_default(mut snapshot: Snapshot, timestamp: String) -> Snapshot {
    let mut model = snapshot.model.as_ref().clone(); // clone: failure retains the loaded first-run image.
    let mut speakers = Mix::new("speakers", "Speakers");
    speakers.icon = String::from("speakers-stereo");
    if model.apply(Operation::AddMix(speakers)).is_err()
        || model
            .apply(Operation::SetCell(Cell::new("system", "speakers")))
            .is_err()
    {
        tracing::warn!(target: "myxstream_audiod::serve", "first-launch Default mixer could not be created");
        return snapshot;
    }
    let mut profiles = snapshot.profiles.as_ref().clone(); // clone: candidate owns the first profile collection.
    if profiles
        .save("default", "Default", &model, timestamp)
        .is_err()
    {
        tracing::warn!(target: "myxstream_audiod::serve", "first-launch Default profile could not be created");
        return snapshot;
    }
    snapshot = Snapshot::new(model, profiles, snapshot.audio, snapshot.bar)
        .with_hidden(snapshot.hidden_devices, snapshot.hidden_seen);
    snapshot
}
