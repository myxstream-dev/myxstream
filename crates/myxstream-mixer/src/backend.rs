//! Runtime-neutral async audio adapter contract.
//!
//! Beside the graph operations, the surface carries application streams and
//! pinning, physical device operations, registry and core-loss events and the
//! latency range. The harness call vocabulary follows this trait.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::sync::Arc;

use async_trait::async_trait;

use crate::Error;
use crate::gain::StereoGain;
use crate::model::{Cell, Channel, Mix};
use crate::transition::{BackendOperation, Plan};

/// Stable managed-node identities shared by audiod and backend adapters.
/// Keeping these names at the backend boundary avoids a second `PipeWire`
/// naming vocabulary in the engine.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ManagedHost {
    Channel(String),
    Mix(String),
    Source(String),
    Output(String),
    Cell { channel_id: String, mix_id: String },
}

/// `myxstream_in_<ch>`: the Input Channel sink (ids are already in safe
/// form).
#[must_use]
pub fn channel_input_node(id: &str) -> String {
    format!("myxstream_in_{id}")
}

/// `myxstream_pre_<ch>`: the post-effects, pre-fader tap.
#[must_use]
pub fn channel_pre_node(id: &str) -> String {
    format!("myxstream_pre_{id}")
}

/// `myxstream_post_capture_<ch>`: the fader stage's capture of the pre tap.
#[must_use]
pub fn channel_post_capture_node(id: &str) -> String {
    format!("myxstream_post_capture_{id}")
}

/// `myxstream_strip_<ch>`: the post-fader strip output.
#[must_use]
pub fn channel_strip_node(id: &str) -> String {
    format!("myxstream_strip_{id}")
}

/// `myxstream_mic_<ch>`: the physical-source transport.
#[must_use]
pub fn input_source_node(id: &str) -> String {
    format!("myxstream_mic_{id}")
}

/// `myxstream_mix_<mix>`: the Output Channel sink.
#[must_use]
pub fn mix_sink_node(id: &str) -> String {
    format!("myxstream_mix_{id}")
}

/// `myxstream_virt_<mix>`: the Output Channel capture source.
#[must_use]
pub fn mix_virtual_node(id: &str) -> String {
    format!("myxstream_virt_{id}")
}

/// `myxstream_out_<mix>`: the physical-output transport's process name.
#[must_use]
pub fn mix_output_host(id: &str) -> String {
    format!("myxstream_out_{id}")
}

/// `myxstream_mix_<mix>_output`: the physical-output playback node.
#[must_use]
pub fn mix_output_playback_node(id: &str) -> String {
    format!("myxstream_mix_{id}_output")
}

/// `myxstream_cell_<ch>.<mix>`: one Mix Channel transport.
#[must_use]
pub fn cell_node(channel_id: &str, mix_id: &str) -> String {
    format!("{CELL_NODE_PREFIX}{channel_id}.{mix_id}")
}

/// The prefix that distinguishes cell transports from output transports.
pub const CELL_NODE_PREFIX: &str = "myxstream_cell_";

/// The `node.name` prefix of every node myXstream creates.
pub const MANAGED_NODE_PREFIX: &str = "myxstream_";

/// Whether `name` names a myXstream-managed node, by the rule the default-sink
/// invariants and the follow rule use.
#[must_use]
pub fn is_managed_node_name(name: &str) -> bool {
    name.starts_with(MANAGED_NODE_PREFIX)
}

#[must_use]
pub fn managed_host(key: &str) -> Option<ManagedHost> {
    if let Some(id) = key.strip_prefix("strip:") {
        return Some(ManagedHost::Channel(id.to_owned()));
    }
    if let Some(id) = key.strip_prefix("mix:") {
        return Some(ManagedHost::Mix(id.to_owned()));
    }
    if let Some(name) = key.strip_prefix("source:myxstream_mic_") {
        return Some(ManagedHost::Source(name.to_owned()));
    }
    let name = key.strip_prefix("cell:")?;
    if let Some(id) = name.strip_prefix("myxstream_out_") {
        return Some(ManagedHost::Output(id.to_owned()));
    }
    let pair = name.strip_prefix("myxstream_cell_")?;
    let (channel_id, mix_id) = pair.rsplit_once('.')?;
    Some(ManagedHost::Cell {
        channel_id: channel_id.to_owned(),
        mix_id: mix_id.to_owned(),
    })
}

/// A discovered physical playback target.
#[derive(Clone, Debug, PartialEq)]
pub struct Sink {
    pub name: String,
    pub description: String,
    pub id: u32,
    pub volume: f64,
    pub muted: bool,
    /// Whether `volume` and `muted` came from a successful state read.
    /// Identity-only discovery must never publish their placeholders.
    pub state_known: bool,
}
/// How the backend's own managed audio children are scheduled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RealtimePath {
    /// The private client configuration that selects `RTKit` is in use.
    Scoped,
    /// Degraded: children run with realtime disabled.
    Disabled,
    /// Degraded: no safe client configuration exists; managed loopbacks are
    /// refused.
    Unavailable,
}

/// A discovered physical capture target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Source {
    pub name: String,
    pub description: String,
    pub id: u32,
}
/// PipeWire-reported output latency data.
#[derive(Clone, Debug, PartialEq)]
pub struct SinkLatency {
    pub node_name: String,
    /// Lower bound of the Input-direction range, rounded to 0.1 ms.
    pub minimum_ms: f64,
    /// Upper bound of the Input-direction range, rounded to 0.1 ms.
    pub maximum_ms: f64,
    pub properties: BTreeMap<String, String>,
}

/// A physical sink's `WirePlumber` volume and mute.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeviceState {
    /// Volume clamped to `[0, 1]`.
    pub volume: f64,
    pub muted: bool,
}

/// The current identity of an unmanaged `Audio/Sink`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceIdentity {
    pub id: u32,
    /// `object.serial` as text, or empty when the node reports none.
    pub serial: String,
}

/// Outcome of a relative device volume step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StepOutcome {
    /// The step was written.
    Applied,
    /// `WirePlumber` refused the step and nothing was written (exit status > 0).
    Refused,
}

/// One application playback stream as the stream watcher resolves it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppStream {
    /// The stream node's global id.
    pub node_id: u32,
    /// The canonical identity key (the first of `keys`).
    pub app: String,
    /// `application.name` of the node, or `app`.
    pub name: String,
    /// Every identity key, best first (lower-cased, trimmed, de-duplicated).
    pub keys: Vec<String>,
    pub node_name: String,
    /// `object.serial` as text, or empty.
    pub generation: String,
}

/// A fire-and-forget notification from the backend to its owner.
///
/// Delivery never blocks; see [`BackendEventSink`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum BackendEvent {
    /// The `PipeWire` core connection was lost; the daemon exits with status 6
    /// after a clean stop.
    CoreLost { reason: String },
    /// A supervised node host exited without being asked to.
    HostExited {
        key: String,
        /// The exit status, or `None` when a signal ended the process.
        code: Option<i32>,
    },
    /// The resolved application stream set changed.
    StreamsChanged,
    /// The `default.audio.sink` metadata changed.
    DefaultSinkChanged { name: Option<String> },
    /// The set of physical sinks or capture sources changed.
    DevicesChanged,
    /// A physical sink's volume or mute changed (event-driven device volume).
    DeviceStateChanged { name: String },
    /// A managed Input Channel sink's Props changed outside the model-owned
    /// write/read-back epoch.
    ChannelSinkStateChanged { name: String },
    /// A node appeared or disappeared (meter-watch triggers).
    NodesChanged,
    /// A transition asked for these nodes' meters to be refreshed.
    MeterRefresh { nodes: BTreeSet<String> },
}

/// Receives [`BackendEvent`]s. Implementations must not block: a full queue
/// coalesces or drops (with a counter).
pub trait BackendEventSink: Send + Sync + Debug {
    fn deliver(&self, event: BackendEvent);
}

fn device_unavailable() -> Error {
    Error::Backend(String::from("device control unavailable"))
}

/// Read-only backend queries, callable through a shared reference while a
/// mutation holds the backend (see [`AudioBackend::reader`]).
/// Graph queries degrade to their "unknown" value.
#[async_trait]
pub trait AudioReader: Send + Sync + Debug {
    /// `None` means "no opinion".
    async fn existing_nodes(&self) -> Result<Option<BTreeSet<String>>, Error> {
        Ok(None)
    }
    async fn node_generations(
        &self,
        _names: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, String>, Error> {
        Ok(BTreeMap::new())
    }
    /// Node generations restricted to `Audio/Sink` nodes.
    async fn sink_generations(
        &self,
        _names: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, String>, Error> {
        Ok(BTreeMap::new())
    }
    async fn linked_sources(
        &self,
        _clients: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, String>, Error> {
        Ok(BTreeMap::new())
    }
    async fn list_sinks(&self) -> Result<Vec<Sink>, Error> {
        Ok(Vec::new())
    }
    /// Sink registry identities without a `DeviceState` read. The
    /// compatibility default delegates to `list_sinks`; backends with an
    /// independent registry should override it so state failure cannot erase
    /// known sink membership.
    async fn list_sink_identities(&self) -> Result<Vec<Sink>, Error> {
        self.list_sinks().await
    }
    /// `None` on failure.
    async fn list_sources(&self) -> Result<Option<Vec<Source>>, Error> {
        Ok(Some(Vec::new()))
    }
    async fn reported_sink_latencies(
        &self,
        _names: &BTreeSet<String>,
    ) -> Result<Vec<SinkLatency>, Error> {
        Ok(Vec::new())
    }
    async fn default_sink(&self) -> Result<Option<String>, Error> {
        Ok(None)
    }
    /// Read the effective first two channel amplitudes of a managed Input
    /// Channel sink from the registry's latest Props value.
    async fn channel_sink_gain(&self, _name: &str) -> Result<Option<StereoGain>, Error> {
        Ok(None)
    }
    /// Application streams.
    async fn streams(&self) -> Result<Vec<AppStream>, Error> {
        Ok(Vec::new())
    }
    async fn physical_identity(&self, _name: &str) -> Result<Option<DeviceIdentity>, Error> {
        Ok(None)
    }
    /// The ALSA card number reported by an unmanaged sink, used
    /// only to join its sound-card sysfs node to a USB input interface.
    async fn physical_alsa_card(&self, _name: &str) -> Result<Option<u32>, Error> {
        Ok(None)
    }
    async fn device_identity_matches(
        &self,
        _id: u32,
        _name: &str,
        _serial: &str,
    ) -> Result<bool, Error> {
        Ok(false)
    }
    async fn device_state(&self, _id: u32) -> Result<DeviceState, Error> {
        Err(device_unavailable())
    }
    /// The output test click. This lives on the cloneable facet so it
    /// never queues behind the single mutation worker.
    async fn play_output_test_click(&self, _node_name: &str) -> Result<(), Error> {
        Err(Error::Backend(String::from(
            "output test click unavailable",
        )))
    }
}

/// A reader with no graph behind it: every query answers its "unknown"
/// value. The default for backends that do not provide one.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoReader;

impl AudioReader for NoReader {}

/// Audio backend behaviour without an async-runtime dependency.
#[async_trait]
pub trait AudioBackend: Send {
    /// Route this backend's events to `sink`. Call it once, before `start`;
    /// a backend may refuse to start without a sink and ignores a sink
    /// attached after `start`.
    fn attach_events(&mut self, _sink: Arc<dyn BackendEventSink>) {}
    async fn start(&mut self) -> Result<(), Error> {
        Ok(())
    }
    /// The default sink captured by [`Self::start`] before graph realisation.
    /// The output policy seeds its last-known value from
    /// this exact observation so a change during startup is not lost.
    fn captured_default_sink(&self) -> Option<String> {
        None
    }
    /// Stop the backend. Call `teardown` first; a backend that still owns
    /// graph state when stopped tears it down itself before stopping.
    async fn stop(&mut self) -> Result<(), Error> {
        Ok(())
    }
    /// The read-only facet of this backend. The mutation task
    /// holds the backend exclusively (`&mut self`) for the whole of a write,
    /// which can take seconds (a host spawn, a realise); reads must not wait
    /// behind it. The engine takes this cloneable `&self` handle once and runs
    /// class-B reads as tasks concurrently with the mutation. The
    /// `&mut self` read methods below answer the same queries for code that
    /// already holds the backend.
    ///
    /// Required: a backend with no graph returns [`NoReader`]
    /// explicitly.
    fn reader(&self) -> Arc<dyn AudioReader>;
    async fn existing_nodes(&mut self) -> Result<Option<BTreeSet<String>>, Error> {
        self.reader().existing_nodes().await
    }
    async fn node_generations(
        &mut self,
        names: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, String>, Error> {
        self.reader().node_generations(names).await
    }
    /// Node generations restricted to `Audio/Sink` nodes.
    async fn sink_generations(
        &mut self,
        names: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, String>, Error> {
        self.reader().sink_generations(names).await
    }
    async fn linked_sources(
        &mut self,
        clients: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, String>, Error> {
        self.reader().linked_sources(clients).await
    }
    async fn list_sinks(&mut self) -> Result<Vec<Sink>, Error> {
        self.reader().list_sinks().await
    }
    async fn list_sources(&mut self) -> Result<Option<Vec<Source>>, Error> {
        self.reader().list_sources().await
    }
    async fn reported_sink_latencies(
        &mut self,
        names: &BTreeSet<String>,
    ) -> Result<Vec<SinkLatency>, Error> {
        self.reader().reported_sink_latencies(names).await
    }
    async fn default_sink(&mut self) -> Result<Option<String>, Error> {
        self.reader().default_sink().await
    }
    /// The resolved application playback streams.
    async fn streams(&mut self) -> Result<Vec<AppStream>, Error> {
        self.reader().streams().await
    }
    async fn physical_identity(&mut self, name: &str) -> Result<Option<DeviceIdentity>, Error> {
        self.reader().physical_identity(name).await
    }
    async fn physical_alsa_card(&mut self, name: &str) -> Result<Option<u32>, Error> {
        self.reader().physical_alsa_card(name).await
    }
    async fn device_identity_matches(
        &mut self,
        id: u32,
        name: &str,
        serial: &str,
    ) -> Result<bool, Error> {
        self.reader()
            .device_identity_matches(id, name, serial)
            .await
    }
    async fn device_state(&mut self, id: u32) -> Result<DeviceState, Error> {
        self.reader().device_state(id).await
    }
    async fn set_pause_playback_on_device_removal(&mut self, _pause: bool) -> Result<(), Error> {
        Ok(())
    }
    async fn play_output_test_click(&mut self, _node_name: &str) -> Result<(), Error> {
        Err(Error::Backend(String::from(
            "output test click unavailable",
        )))
    }
    async fn apply_channel(&mut self, _channel: &Channel) -> Result<(), Error> {
        Ok(())
    }
    async fn set_channel_gain(&mut self, channel: &Channel) -> Result<(), Error> {
        self.apply_channel(channel).await
    }
    /// The realtime path of the backend's managed children, fixed at
    /// construction. Backends without managed children have nothing to
    /// degrade and report `Scoped`.
    fn realtime(&self) -> RealtimePath {
        RealtimePath::Scoped
    }
    /// Adopt a managed channel sink level into the model-owned fader, then
    /// return any separate input sink stage to unity.
    async fn adopt_channel_gain(
        &mut self,
        channel: &Channel,
        input_sink: StereoGain,
    ) -> Result<(), Error> {
        let _ = input_sink;
        self.set_channel_gain(channel).await
    }
    /// Write only the mute stage.
    async fn set_channel_mute(&mut self, channel: &Channel) -> Result<(), Error> {
        self.set_channel_gain(channel).await
    }
    async fn set_channel_effects(&mut self, channel: &Channel) -> Result<(), Error> {
        self.apply_channel(channel).await
    }
    async fn set_channel_source(
        &mut self,
        _channel: &Channel,
        _available: &BTreeSet<String>,
    ) -> Result<(), Error> {
        Ok(())
    }
    async fn remove_channel(&mut self, _id: &str) -> Result<(), Error> {
        Ok(())
    }
    async fn apply_mix(&mut self, _mix: &Mix) -> Result<(), Error> {
        Ok(())
    }
    async fn set_mix_gain(&mut self, mix: &Mix) -> Result<(), Error> {
        self.apply_mix(mix).await
    }
    async fn set_mix_output(&mut self, mix: &Mix) -> Result<(), Error> {
        self.apply_mix(mix).await
    }
    async fn set_mix_limiter(&mut self, _before: &Mix, after: &Mix) -> Result<(), Error> {
        self.apply_mix(after).await
    }
    async fn set_mix_loudness(&mut self, _before: &Mix, after: &Mix) -> Result<(), Error> {
        self.apply_mix(after).await
    }
    async fn set_mix_loudness_gain(&mut self, _mix: &Mix, _gain_db: f64) -> Result<(), Error> {
        Ok(())
    }
    async fn remove_mix(&mut self, _id: &str) -> Result<(), Error> {
        Ok(())
    }
    async fn apply_cell(&mut self, _cell: &Cell) -> Result<(), Error> {
        Ok(())
    }
    async fn set_cell_gain(&mut self, cell: &Cell) -> Result<(), Error> {
        self.apply_cell(cell).await
    }
    async fn set_cell_send_point(&mut self, cell: &Cell) -> Result<(), Error> {
        self.apply_cell(cell).await
    }
    async fn set_cell_ducking_gain(
        &mut self,
        cell: &Cell,
        _reduction_db: f64,
    ) -> Result<(), Error> {
        self.set_cell_gain(cell).await
    }
    async fn remove_cell(&mut self, _channel_id: &str, _mix_id: &str) -> Result<(), Error> {
        Ok(())
    }
    async fn reconcile_cells(&mut self, _wanted: &BTreeSet<String>) -> Result<(), Error> {
        Ok(())
    }
    async fn refresh_meter_nodes(&mut self, _nodes: &BTreeSet<String>) -> Result<(), Error> {
        Ok(())
    }
    async fn teardown(&mut self) -> Result<(), Error> {
        Ok(())
    }

    /// Set the stream's `target.object` to `sink`.
    async fn move_stream(&mut self, _node_id: u32, _sink: &str) -> Result<(), Error> {
        Ok(())
    }
    /// Delete the stream's `target.object`.
    async fn release_stream(&mut self, _node_id: u32) -> Result<(), Error> {
        Ok(())
    }

    /// Set a device's volume, by name.
    async fn set_device_volume(&mut self, _name: &str, _volume: f64) -> Result<(), Error> {
        Err(device_unavailable())
    }
    /// Set a device's volume, by an already resolved id.
    async fn set_device_node_volume(&mut self, _id: u32, _volume: f64) -> Result<(), Error> {
        Err(device_unavailable())
    }
    async fn step_device_volume(&mut self, _id: u32, _delta: f64) -> Result<StepOutcome, Error> {
        Err(device_unavailable())
    }
    /// Set a device's mute, by name.
    async fn set_device_mute(&mut self, _name: &str, _muted: bool) -> Result<(), Error> {
        Err(device_unavailable())
    }

    /// Execute a pure transition plan in its declared dependency order.
    async fn execute(&mut self, plan: &Plan) -> Result<(), Error> {
        for operation in &plan.operations {
            match operation {
                BackendOperation::RemoveCell { channel_id, mix_id } => {
                    self.remove_cell(channel_id, mix_id).await?;
                }
                BackendOperation::DetachMixOutput(mix) | BackendOperation::SetMixOutput(mix) => {
                    self.set_mix_output(mix).await?;
                }
                BackendOperation::RemoveChannel(id) => self.remove_channel(id).await?,
                BackendOperation::RemoveMix(id) => self.remove_mix(id).await?,
                BackendOperation::ApplyChannel(channel) => self.apply_channel(channel).await?,
                BackendOperation::ApplyMix(mix) => self.apply_mix(mix).await?,
                BackendOperation::SetChannelEffects(channel) => {
                    self.set_channel_effects(channel).await?;
                }
                BackendOperation::SetChannelGain(channel) => self.set_channel_gain(channel).await?,
                BackendOperation::SetChannelMute(channel) => self.set_channel_mute(channel).await?,
                BackendOperation::SetChannelSource {
                    channel,
                    available_sources,
                } => self.set_channel_source(channel, available_sources).await?,
                BackendOperation::SetMixGain(mix) => self.set_mix_gain(mix).await?,
                BackendOperation::SetMixLimiter { before, after } => {
                    self.set_mix_limiter(before, after).await?;
                }
                BackendOperation::SetMixLoudness { before, after } => {
                    self.set_mix_loudness(before, after).await?;
                }
                BackendOperation::SetMixLoudnessGain { mix, gain_db } => {
                    self.set_mix_loudness_gain(mix, *gain_db).await?;
                }
                BackendOperation::ApplyCell(cell) => self.apply_cell(cell).await?,
                BackendOperation::SetCellSendPoint(cell) => self.set_cell_send_point(cell).await?,
                BackendOperation::SetCellGain(cell) => self.set_cell_gain(cell).await?,
                BackendOperation::ReconcileCells(wanted) => self.reconcile_cells(wanted).await?,
                BackendOperation::RefreshMeterNodes(nodes) => {
                    self.refresh_meter_nodes(nodes).await?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
