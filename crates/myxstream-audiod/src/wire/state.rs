//! Settings, profile summaries and the store vocabulary.

use myxstream_core::roots::inventory::Store;
use myxstream_ipc::dto::audio::model::{
    AudioSettings as WireAudio, AudioStore, AudioStoreStatus, BarSettings as WireBar,
    ProfileSummary, Settings,
};
use myxstream_ipc::dto::audio::values::{NodeName, ProfileName};
use myxstream_ipc::types::{Count, StoreFailure, StoreState, StoreStatus, Timestamp, UniqueVec};
use myxstream_mixer::profiles::Profile;
use myxstream_store::FailureReason;
use myxstream_store::app_settings::{AudioSettings, BarSettings};

use super::entity::{audio_id, len};
use super::{FieldError, member, present};

/// audiod's `[audio]` and `[bar]` settings, with `audio.hidden_devices`,
/// as `Settings`. The GUI's `[presentation]` is not on audiod's wire.
///
/// # Errors
///
/// A stored hidden name outside `NodeName` or repeated: a defect, because
/// the store codec and the wire both admit only valid lists.
pub(crate) fn settings(
    audio: AudioSettings,
    bar: BarSettings,
    hidden: &[String],
) -> Result<Settings, FieldError> {
    let names = hidden
        .iter()
        .map(|name| member(NodeName::new(name.as_str()), "hiddenDevices"))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Settings {
        audio: WireAudio {
            follow_default_output: audio.follow_default_output,
            pause_playback_on_device_removal: audio.pause_playback_on_device_removal,
            device_volume_keys: audio.device_volume_keys,
            hidden_devices: member(UniqueVec::new(names), "hiddenDevices")?,
        },
        bar: WireBar {
            show_icon: bar.show_icon,
            show_mix_name: bar.show_mix_name,
            show_level_meter: bar.show_level_meter,
        },
    })
}

/// The backend's realtime path as the wire `RealtimePath`.
pub(crate) const fn realtime(
    path: myxstream_mixer::backend::RealtimePath,
) -> myxstream_ipc::dto::audio::mixer::RealtimePath {
    use myxstream_ipc::dto::audio::mixer::RealtimePath as Wire;
    use myxstream_mixer::backend::RealtimePath as Domain;
    match path {
        Domain::Scoped => Wire::Scoped,
        Domain::Disabled => Wire::Disabled,
        Domain::Unavailable => Wire::Unavailable,
    }
}

/// A stored timestamp (RFC 3339 text) as a wire `Timestamp`.
fn timestamp(text: &str, field: &'static str) -> Result<Timestamp, FieldError> {
    let parsed = member(myxstream_core::timestamp::Timestamp::parse(text), field)?;
    member(Timestamp::new(parsed), field)
}

/// One profile's summary. `active` is
/// `activeProfileId == id`; `dirty` is the engine's comparison.
pub(crate) fn profile_summary(
    profile: &Profile,
    active: bool,
    dirty: bool,
) -> Result<ProfileSummary, FieldError> {
    let snapshot = &profile.snapshot;
    Ok(ProfileSummary {
        id: audio_id(&profile.id, "id")?,
        name: member(ProfileName::new(profile.name.as_str()), "name")?,
        created_at: timestamp(&profile.created_at, "createdAt")?,
        saved_at: timestamp(&profile.saved_at, "savedAt")?,
        active,
        dirty: active && dirty,
        input_channels: len(snapshot.channels.len(), "inputChannels")?,
        output_channels: len(snapshot.mixes.len(), "outputChannels")?,
        routes: len(snapshot.cells.len(), "routes")?,
    })
}

/// The wire store of one of audiod's stores; `None` for another daemon's.
pub(crate) const fn audio_store(store: Store) -> Option<AudioStore> {
    match store {
        Store::Mixer => Some(AudioStore::Mixer),
        Store::MixerProfiles => Some(AudioStore::MixerProfiles),
        Store::AppSettings => Some(AudioStore::AppSettings),
        _ => None,
    }
}

/// The store of a wire `AudioStore` (a `store.restoreBackup` selector).
pub(crate) const fn store(store: AudioStore) -> Store {
    match store {
        AudioStore::Mixer => Store::Mixer,
        AudioStore::MixerProfiles => Store::MixerProfiles,
        AudioStore::AppSettings => Store::AppSettings,
    }
}

/// A load or backup failure class as `StoreStatus.reason`.
pub(crate) const fn store_failure(reason: FailureReason) -> StoreFailure {
    match reason {
        FailureReason::Syntax => StoreFailure::Syntax,
        FailureReason::Version => StoreFailure::Version,
        FailureReason::Size => StoreFailure::Size,
        FailureReason::Bounds => StoreFailure::Bounds,
        FailureReason::Identity => StoreFailure::Identity,
        FailureReason::Reference => StoreFailure::Reference,
        FailureReason::Permissions => StoreFailure::Permissions,
        FailureReason::Ownership => StoreFailure::Ownership,
        FailureReason::Io => StoreFailure::Io,
        FailureReason::Conflict => StoreFailure::Conflict,
        FailureReason::RecoveryNeeded => StoreFailure::RecoveryNeeded,
    }
}

/// Persistence health retained by lifecycle after the load/commit outcome.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StoreHealth {
    Armed,
    Failed(FailureReason),
    DurabilityUncertain,
}

/// Assemble the one-file audiod `StoreStatus`. This is the single place the
/// store-layer state becomes the exact wire invariants.
pub(crate) fn store_status(
    store: Store,
    path: &std::path::Path,
    health: StoreHealth,
) -> Result<AudioStoreStatus, FieldError> {
    let store = own_store(store)?;
    let (failed_count, state, reason) = match health {
        StoreHealth::Armed => (Count::ZERO, StoreState::Armed, None),
        StoreHealth::Failed(reason) => (
            Count::new(1).unwrap_or(Count::MAX),
            StoreState::Failed,
            Some(store_failure(reason)),
        ),
        StoreHealth::DurabilityUncertain => (
            Count::new(1).unwrap_or(Count::MAX),
            StoreState::DurabilityUncertain,
            None,
        ),
    };
    let status = member(
        StoreStatus::new(
            store.into(),
            None,
            failed_count,
            state,
            path.to_string_lossy().into_owned(),
            reason,
        ),
        "persistence",
    )?;
    member(AudioStoreStatus::new(status), "persistence")
}

/// `store` as audiod's wire store.
///
/// # Errors
///
/// `store` when it is another daemon's (a defect: audiod names only its own).
pub(crate) fn own_store(store: Store) -> Result<AudioStore, FieldError> {
    present(audio_store(store), "store")
}
