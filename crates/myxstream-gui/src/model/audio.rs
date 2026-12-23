//! The Audio Desk's typed mirror of `mixer.snapshot`, kept current by
//! the four notification shapes and by mutation replies.
//!
//! The link has already dropped every notification at or below the applied
//! snapshot. Here each entity keeps the revision of the
//! state applied to it, and an upsert or removal applies only at or above
//! it ([`EntityRevisions`]): a mutation reply that a newer commit's
//! notification overtook is discarded, and a late reply cannot resurrect a
//! removed entity. Notifications and replies go through the same methods.

use myxstream_ipc::client::{EntityRevisions, Generation};
use myxstream_ipc::dto::audio::model::{
    AudioStore, AudioStoreStatus, Channel, HiddenDevice, InputSource, Mix, MixerLimits,
    MixerSnapshot, OutputDevice, ProfileSummary, Route, Settings, Stream,
};
use myxstream_ipc::dto::audio::notifications::AudioNotification;
use myxstream_ipc::dto::audio::values::{NodeName, StreamApp};
use myxstream_ipc::types::{AudioId, Revision};

/// An entity of the audio mirror, for the per-entity revision rule.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum AudioEntity {
    /// An Input Channel by id.
    Channel(AudioId),
    /// An Output Channel by id.
    Mix(AudioId),
    /// A Mix Channel by (channel, mix).
    Route(AudioId, AudioId),
    /// The settings.
    Settings,
    /// One store's status.
    Store(AudioStore),
    /// The profile list and the active profile.
    Profiles,
    /// A sink by `node.name`.
    Output(NodeName),
    /// A capture source by `node.name`.
    Input(NodeName),
    /// A connected hidden device by `node.name`.
    Hidden(NodeName),
    /// A stream identity by `app`.
    Stream(StreamApp),
}

/// What applying a notification did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Applied {
    /// The mirror changed.
    Changed,
    /// Older than the entity's applied state (rule 3): ignored.
    Stale,
    /// Not model state (meters, an invalidation the link re-reads, a
    /// topic the Audio Desk does not use).
    Ignored,
    /// A reply from another connection (generation): discarded.
    Discarded,
}

/// The Audio Desk's mirror: channels, mixes, routes, settings, sinks,
/// capture sources, streams, profiles and store health.
#[derive(Debug, Default)]
pub struct AudioModel {
    /// The revision of the applied snapshot; `None` before the first.
    pub revision: Option<Revision>,
    /// Input Channels in display order.
    pub channels: Vec<Channel>,
    /// Output Channels in display order.
    pub mixes: Vec<Mix>,
    /// Mix Channels in display order.
    pub routes: Vec<Route>,
    /// App-wide audio and bar settings.
    pub settings: Option<Settings>,
    /// Physical sinks with their `WirePlumber` volume and mute.
    pub outputs: Vec<OutputDevice>,
    /// Physical capture sources.
    pub inputs: Vec<InputSource>,
    /// The connected hidden devices.
    pub hidden_devices: Vec<HiddenDevice>,
    /// Application streams.
    pub streams: Vec<Stream>,
    /// Whether the stream list was cut at its bound.
    pub streams_truncated: bool,
    /// The active mixer profile.
    pub active_profile_id: Option<AudioId>,
    /// The mixer profiles.
    pub profiles: Vec<ProfileSummary>,
    /// The three stores' health.
    pub persistence: Vec<AudioStoreStatus>,
    /// The mixer's limits.
    pub limits: Option<MixerLimits>,
    /// The link generation of the applied snapshot.
    pub generation: Option<Generation>,
    revisions: EntityRevisions<AudioEntity>,
}

impl AudioModel {
    /// Replaces the mirror with a `mixer.snapshot` reply received on link
    /// `generation`.
    pub fn replace(&mut self, generation: Generation, snapshot: MixerSnapshot) {
        self.generation = Some(generation);
        self.revision = Some(snapshot.revision);
        self.revisions.snapshot(snapshot.revision);
        self.channels = snapshot.channels.into_vec();
        self.mixes = snapshot.mixes.into_vec();
        self.routes = snapshot.routes.into_vec();
        self.settings = Some(snapshot.settings);
        self.outputs = snapshot.outputs.into_vec();
        self.inputs = snapshot.inputs.into_vec();
        self.hidden_devices = snapshot.hidden_devices.into_vec();
        self.streams = snapshot.streams.into_vec();
        self.streams_truncated = snapshot.streams_truncated;
        self.active_profile_id = snapshot.active_profile_id;
        self.profiles = snapshot.profiles.into_vec();
        self.persistence = snapshot.persistence.as_slice().to_vec();
        self.limits = Some(snapshot.limits);
    }

    /// Applies the entity of an RPC reply sent on link `generation`, under
    /// the same per-entity rule as a notification (the reply's
    /// entity reconciles the pending value). A reply DTO has
    /// the shape of its notification's params, so it is passed as that
    /// notification (`ChannelResult` as `ChannelChanged`, …). A reply from
    /// another connection is discarded.
    pub fn apply_reply(&mut self, generation: Generation, reply: AudioNotification) -> Applied {
        if self.generation == Some(generation) {
            self.apply(reply)
        } else {
            Applied::Discarded
        }
    }

    /// Whether a snapshot has been applied.
    #[must_use]
    pub const fn has_snapshot(&self) -> bool {
        self.revision.is_some()
    }

    /// Applies one notification the link delivered.
    pub fn apply(&mut self, notification: AudioNotification) -> Applied {
        use AudioNotification as N;
        match notification {
            N::ChannelChanged(value) => self.upsert_channel(value.revision, value.channel),
            N::ChannelRemoved(value) => self.remove_channel(value.revision, &value.id),
            N::MixChanged(value) => self.upsert_mix(value.revision, value.mix),
            N::MixRemoved(value) => self.remove_mix(value.revision, &value.id),
            N::RouteChanged(value) => self.upsert_route(value.revision, value.route),
            N::RouteRemoved(value) => {
                self.remove_route(value.revision, &value.channel_id, &value.mix_id)
            }
            N::SettingsChanged(value) => self.set_settings(value.revision, value.settings),
            N::StoreChanged(value) => self.set_store(value.revision, value.status),
            N::ProfileListChanged(value) => self.set_profiles(
                value.revision,
                value.active_profile_id,
                value.profiles.into_vec(),
            ),
            N::DeviceOutputChanged(value) => self.upsert_output(value.revision, value.device),
            N::DeviceOutputRemoved(value) => self.remove_output(value.revision, &value.name),
            N::DeviceInputChanged(value) => self.upsert_input(value.revision, value.source),
            N::DeviceInputRemoved(value) => self.remove_input(value.revision, &value.name),
            N::DeviceHiddenChanged(value) => self.upsert_hidden(value.revision, value.device),
            N::DeviceHiddenRemoved(value) => self.remove_hidden(value.revision, &value.name),
            N::StreamChanged(value) => self.upsert_stream(value.revision, value.stream),
            N::StreamRemoved(value) => self.remove_stream(value.revision, &value.app),
            // The link re-reads `mixer.snapshot` (rule 4d); meters go to
            // `vm::meters::MeterSlot` (scope slices to the Scope feed);
            // `controls` is the deckd peer's topic.
            N::MixerInvalidated(_)
            | N::MeterFrame(_)
            | N::MeterScope(_)
            | N::MeterLevels(_)
            | N::MeterSelected(_)
            | N::ControlChanged(_)
            | N::ControlRemoved(_)
            | N::ControlInvalidated(_) => Applied::Ignored,
        }
    }

    fn admit(&mut self, entity: AudioEntity, revision: Revision) -> bool {
        self.revisions.admit(entity, revision)
    }

    /// Upserts an Input Channel (a notification, or a `channel.*`,
    /// `effect.*` or `stream.assign` reply); a new one is appended.
    pub(super) fn upsert_channel(&mut self, revision: Revision, channel: Channel) -> Applied {
        // clone: the revision table keys the entity by its id.
        if !self.admit(AudioEntity::Channel(channel.id.clone()), revision) {
            return Applied::Stale;
        }
        upsert(&mut self.channels, channel, |row| &row.id);
        Applied::Changed
    }

    /// Removes an Input Channel.
    pub(super) fn remove_channel(&mut self, revision: Revision, id: &AudioId) -> Applied {
        // clone: the revision table keys the entity by its id.
        if !self.admit(AudioEntity::Channel(id.clone()), revision) {
            return Applied::Stale;
        }
        self.channels.retain(|row| row.id != *id);
        Applied::Changed
    }

    /// Upserts an Output Channel.
    pub(super) fn upsert_mix(&mut self, revision: Revision, mix: Mix) -> Applied {
        // clone: the revision table keys the entity by its id.
        if !self.admit(AudioEntity::Mix(mix.id.clone()), revision) {
            return Applied::Stale;
        }
        upsert(&mut self.mixes, mix, |row| &row.id);
        Applied::Changed
    }

    /// Removes an Output Channel.
    pub(super) fn remove_mix(&mut self, revision: Revision, id: &AudioId) -> Applied {
        // clone: the revision table keys the entity by its id.
        if !self.admit(AudioEntity::Mix(id.clone()), revision) {
            return Applied::Stale;
        }
        self.mixes.retain(|row| row.id != *id);
        Applied::Changed
    }

    /// Upserts a Mix Channel by (channel, mix).
    pub(super) fn upsert_route(&mut self, revision: Revision, route: Route) -> Applied {
        // clone: the revision table keys the entity by its ids.
        let entity = AudioEntity::Route(route.channel_id.clone(), route.mix_id.clone());
        if !self.admit(entity, revision) {
            return Applied::Stale;
        }
        match self
            .routes
            .iter_mut()
            .find(|row| row.channel_id == route.channel_id && row.mix_id == route.mix_id)
        {
            Some(row) => *row = route,
            None => self.routes.push(route),
        }
        Applied::Changed
    }

    /// Removes a Mix Channel.
    pub(super) fn remove_route(
        &mut self,
        revision: Revision,
        channel_id: &AudioId,
        mix_id: &AudioId,
    ) -> Applied {
        // clone: the revision table keys the entity by its ids.
        let entity = AudioEntity::Route(channel_id.clone(), mix_id.clone());
        if !self.admit(entity, revision) {
            return Applied::Stale;
        }
        self.routes
            .retain(|row| row.channel_id != *channel_id || row.mix_id != *mix_id);
        Applied::Changed
    }

    /// Replaces the settings.
    pub(super) fn set_settings(&mut self, revision: Revision, settings: Settings) -> Applied {
        if !self.admit(AudioEntity::Settings, revision) {
            return Applied::Stale;
        }
        self.settings = Some(settings);
        Applied::Changed
    }

    /// Replaces one store's status (`store.changed`).
    pub(super) fn set_store(&mut self, revision: Revision, status: AudioStoreStatus) -> Applied {
        let store = status.store();
        if !self.admit(AudioEntity::Store(store), revision) {
            return Applied::Stale;
        }
        match self.persistence.iter_mut().find(|row| row.store() == store) {
            Some(row) => *row = status,
            None => self.persistence.push(status),
        }
        Applied::Changed
    }

    /// Replaces the profile list (`profile.listChanged`, a `profile.*` reply).
    pub(super) fn set_profiles(
        &mut self,
        revision: Revision,
        active_profile_id: Option<AudioId>,
        profiles: Vec<ProfileSummary>,
    ) -> Applied {
        if !self.admit(AudioEntity::Profiles, revision) {
            return Applied::Stale;
        }
        self.active_profile_id = active_profile_id;
        self.profiles = profiles;
        Applied::Changed
    }

    /// Upserts a sink: physical output levels follow `devices`
    /// notifications, never a poll.
    pub(super) fn upsert_output(&mut self, revision: Revision, device: OutputDevice) -> Applied {
        // clone: the revision table keys the entity by its node name.
        if !self.admit(AudioEntity::Output(device.name.clone()), revision) {
            return Applied::Stale;
        }
        upsert(&mut self.outputs, device, |row| &row.name);
        Applied::Changed
    }

    /// Removes a sink.
    pub(super) fn remove_output(&mut self, revision: Revision, name: &NodeName) -> Applied {
        // clone: the revision table keys the entity by its node name.
        if !self.admit(AudioEntity::Output(name.clone()), revision) {
            return Applied::Stale;
        }
        self.outputs.retain(|row| row.name != *name);
        Applied::Changed
    }

    /// Upserts a capture source.
    pub(super) fn upsert_input(&mut self, revision: Revision, source: InputSource) -> Applied {
        // clone: the revision table keys the entity by its node name.
        if !self.admit(AudioEntity::Input(source.name.clone()), revision) {
            return Applied::Stale;
        }
        upsert(&mut self.inputs, source, |row| &row.name);
        Applied::Changed
    }

    /// Removes a capture source.
    pub(super) fn remove_input(&mut self, revision: Revision, name: &NodeName) -> Applied {
        // clone: the revision table keys the entity by its node name.
        if !self.admit(AudioEntity::Input(name.clone()), revision) {
            return Applied::Stale;
        }
        self.inputs.retain(|row| row.name != *name);
        Applied::Changed
    }

    /// Upserts a connected hidden device.
    pub(super) fn upsert_hidden(&mut self, revision: Revision, device: HiddenDevice) -> Applied {
        // clone: the revision table keys the entity by its node name.
        if !self.admit(AudioEntity::Hidden(device.name.clone()), revision) {
            return Applied::Stale;
        }
        upsert(&mut self.hidden_devices, device, |row| &row.name);
        Applied::Changed
    }

    /// Removes a hidden device's row: disconnected, or no longer hidden.
    pub(super) fn remove_hidden(&mut self, revision: Revision, name: &NodeName) -> Applied {
        // clone: the revision table keys the entity by its node name.
        if !self.admit(AudioEntity::Hidden(name.clone()), revision) {
            return Applied::Stale;
        }
        self.hidden_devices.retain(|row| row.name != *name);
        Applied::Changed
    }

    /// Upserts a stream row by `app`.
    pub(super) fn upsert_stream(&mut self, revision: Revision, stream: Stream) -> Applied {
        // clone: the revision table keys the entity by its app.
        if !self.admit(AudioEntity::Stream(stream.app.clone()), revision) {
            return Applied::Stale;
        }
        upsert(&mut self.streams, stream, |row| &row.app);
        Applied::Changed
    }

    /// Removes a stream identity.
    pub(super) fn remove_stream(&mut self, revision: Revision, app: &StreamApp) -> Applied {
        // clone: the revision table keys the entity by its app.
        if !self.admit(AudioEntity::Stream(app.clone()), revision) {
            return Applied::Stale;
        }
        self.streams.retain(|row| row.app != *app);
        Applied::Changed
    }

    /// An Input Channel by id.
    #[must_use]
    pub fn channel(&self, id: &AudioId) -> Option<&Channel> {
        self.channels.iter().find(|row| row.id == *id)
    }

    /// An Output Channel by id.
    #[must_use]
    pub fn mix(&self, id: &AudioId) -> Option<&Mix> {
        self.mixes.iter().find(|row| row.id == *id)
    }

    /// A Mix Channel by (channel, mix).
    #[must_use]
    pub fn route(&self, channel_id: &AudioId, mix_id: &AudioId) -> Option<&Route> {
        self.routes
            .iter()
            .find(|row| row.channel_id == *channel_id && row.mix_id == *mix_id)
    }
}

/// Replaces the row with `value`'s key, or appends `value`.
pub(crate) fn upsert<T, K: PartialEq + ?Sized>(
    rows: &mut Vec<T>,
    value: T,
    key: impl Fn(&T) -> &K,
) {
    match rows.iter().position(|row| key(row) == key(&value)) {
        Some(index) => {
            if let Some(row) = rows.get_mut(index) {
                *row = value;
            }
        }
        None => rows.push(value),
    }
}
