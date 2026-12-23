//! `PwBackend`: the `myxstream-mixer` [`AudioBackend`] over the control
//! thread (registry mirror, `Props` writes, metadata), the node-host
//! supervisor and the device tool.
//!
//! Graph queries degrade to their "unknown" value and are never raised;
//! writes raise.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use myxstream_mixer::Error;
use myxstream_mixer::backend::{
    AppStream, AudioBackend, AudioReader, BackendEvent, BackendEventSink, CELL_NODE_PREFIX,
    DeviceIdentity, DeviceState, RealtimePath, Sink, SinkLatency, Source, StepOutcome, cell_node,
    channel_input_node, channel_pre_node, channel_strip_node, input_source_node, mix_output_host,
    mix_output_playback_node, mix_sink_node, mix_virtual_node,
};
use myxstream_mixer::effect_graph::channel_controls;
use myxstream_mixer::gain::{
    StereoGain, db_to_linear, perceptual_to_linear, send_gain, stream_gain,
};
use myxstream_mixer::model::{Cell, Channel, Mix, SendPoint};
use tokio::sync::watch;

use crate::binding::PwControl;
use crate::control::handle::{Control, MirrorRead};
use crate::control::mirror::{MANAGED_PREFIX, Mirror};
use crate::control::request::{ControlError, MetadataWrite, NodeTarget};
use crate::devices::DeviceTool;
use crate::node_host::{HostKey, HostStatus, InputSourceSpec, LoopbackSpec, NodeHosts};

/// The fixed text of a write to a host that has exited.
const HOST_EXITED: &str = "managed host exited";
/// Shutdown reserves these slices after host termination so a slow child
/// cannot consume the config-sweep or default-restore opportunities.
const HOST_STOP_WAIT: Duration = Duration::from_secs(10);
const CONFIG_SWEEP_WAIT: Duration = Duration::from_secs(2);
const DEFAULT_RESTORE_WAIT: Duration = Duration::from_secs(3);

/// The `PipeWire` [`AudioBackend`].
///
/// Lifecycle: `attach_events`, then `start`
/// (refused without a sink), then writes, then `teardown`, then `stop`.
/// `stop` tears down first if `teardown` has not run. Reads may run at any
/// time through [`AudioBackend::reader`].
#[derive(Debug)]
pub struct PwBackend<C, H, D> {
    control: C,
    hosts: H,
    /// Shared with the read facet; device tools are stateless runners.
    devices: Arc<D>,
    events: Option<Arc<dyn BackendEventSink>>,
    started: bool,
    torn_down: bool,
    /// The default sink captured at start.
    captured_default: Option<String>,
    /// `default.configured.audio.sink` at start.
    captured_configured: Option<String>,
    /// The mute stage last written per Input Channel.
    channel_mute: BTreeMap<String, bool>,
    /// The physical source routed into each Input Channel.
    source_routes: BTreeMap<String, String>,
    /// The last ducking reduction per cell, in dB.
    ducking: BTreeMap<(String, String), f64>,
}

impl<H: NodeHosts, D: DeviceTool> PwBackend<PwControl, H, D> {
    /// The product backend. `hosts` and `devices` are the system adapters,
    /// constructed only by the daemon's `main`.
    #[must_use]
    pub fn new(hosts: H, devices: D) -> Self {
        Self::with_control(PwControl::new(), hosts, devices)
    }
}

impl<C, H, D> PwBackend<C, H, D> {
    pub(crate) fn with_control(control: C, hosts: H, devices: D) -> Self {
        Self {
            control,
            hosts,
            devices: Arc::new(devices),
            events: None,
            started: false,
            torn_down: false,
            captured_default: None,
            captured_configured: None,
            channel_mute: BTreeMap::new(),
            source_routes: BTreeMap::new(),
            ducking: BTreeMap::new(),
        }
    }
}

fn backend_error(error: ControlError) -> Error {
    match error {
        ControlError::Unavailable(_) | ControlError::Disconnected => {
            Error::CoreUnavailable(error.to_string())
        }
        other => Error::Backend(other.to_string()),
    }
}

fn not_finite(what: &str) -> Error {
    Error::Invalid {
        field: "value",
        message: format!("{what} must be finite"),
    }
}

/// Resolves once the host's exit signal fires; never, without a signal.
async fn host_exit(exit: Option<watch::Receiver<bool>>) {
    if let Some(mut exit) = exit
        && exit.wait_for(|exited| *exited).await.is_ok()
    {
        return;
    }
    std::future::pending::<()>().await;
}

/// The read facet of [`PwBackend`]: mirror
/// queries through the control thread's read handle, device state through
/// the device tool. It holds no backend state and clones cheaply.
#[derive(Debug)]
struct PwReader<R, D> {
    mirror: R,
    devices: Arc<D>,
}

impl<R: MirrorRead, D: DeviceTool> PwReader<R, D> {
    /// A graph query: any failure is the caller's "unknown" value.
    async fn query<T, F>(&self, read: F) -> Option<T>
    where
        T: Send + 'static,
        F: FnOnce(&Mirror) -> T + Send + 'static,
    {
        match self.mirror.inspect(read).await {
            Ok(value) => Some(value),
            Err(error) => {
                tracing::debug!(%error, "graph query failed");
                None
            }
        }
    }
}

#[async_trait]
impl<R: MirrorRead, D: DeviceTool> AudioReader for PwReader<R, D> {
    async fn existing_nodes(&self) -> Result<Option<BTreeSet<String>>, Error> {
        Ok(self.query(Mirror::existing_nodes).await)
    }

    async fn node_generations(
        &self,
        names: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, String>, Error> {
        // clone: the query runs on the control thread and owns its input.
        let names = names.clone();
        Ok(self
            .query(move |mirror| mirror.node_generations(&names, None))
            .await
            .unwrap_or_default())
    }

    async fn sink_generations(
        &self,
        names: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, String>, Error> {
        // clone: as above.
        let names = names.clone();
        Ok(self
            .query(move |mirror| mirror.node_generations(&names, Some("Audio/Sink")))
            .await
            .unwrap_or_default())
    }

    async fn linked_sources(
        &self,
        clients: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, String>, Error> {
        // clone: as above.
        let clients = clients.clone();
        Ok(self
            .query(move |mirror| mirror.linked_sources(&clients))
            .await
            .unwrap_or_default())
    }

    async fn list_sink_identities(&self) -> Result<Vec<Sink>, Error> {
        let rows = self.query(Mirror::sinks).await.unwrap_or_default();
        Ok(rows
            .into_iter()
            .map(|row| Sink {
                name: row.name,
                description: row.description,
                id: row.id,
                volume: 1.0,
                muted: false,
                state_known: false,
            })
            .collect())
    }

    /// `ListSinks`: the mirror's rows, then `DeviceState` per sink in
    /// order; an unreadable state is volume 1.0, unmuted.
    async fn list_sinks(&self) -> Result<Vec<Sink>, Error> {
        let rows = self.list_sink_identities().await?;
        let mut sinks = Vec::with_capacity(rows.len());
        for row in rows {
            let state = self.devices.state(row.id).await;
            if let Err(error) = &state {
                tracing::debug!(id = row.id, %error, "could not read the sink's state");
            }
            let state_known = state.is_ok();
            let state = state.unwrap_or(DeviceState {
                volume: 0.0,
                muted: false,
            });
            sinks.push(Sink {
                name: row.name,
                description: row.description,
                id: row.id,
                volume: state.volume,
                muted: state.muted,
                state_known,
            });
        }
        Ok(sinks)
    }

    async fn list_sources(&self) -> Result<Option<Vec<Source>>, Error> {
        Ok(self.query(Mirror::sources).await.map(|rows| {
            rows.into_iter()
                .map(|row| Source {
                    name: row.name,
                    description: row.description,
                    id: row.id,
                })
                .collect()
        }))
    }

    async fn reported_sink_latencies(
        &self,
        names: &BTreeSet<String>,
    ) -> Result<Vec<SinkLatency>, Error> {
        // clone: the request owns its name set.
        match self.mirror.latency(names.clone()).await {
            Ok(reports) => Ok(reports),
            Err(error) => {
                tracing::debug!(%error, "latency report failed");
                Ok(Vec::new())
            }
        }
    }

    async fn default_sink(&self) -> Result<Option<String>, Error> {
        Ok(self.query(Mirror::default_sink).await.flatten())
    }

    async fn channel_sink_gain(&self, name: &str) -> Result<Option<StereoGain>, Error> {
        match self.mirror.channel_sink_gain(name.to_owned()).await {
            Ok(gain) => Ok(gain),
            Err(error) => {
                tracing::debug!(%error, "channel sink read failed");
                Ok(None)
            }
        }
    }

    async fn streams(&self) -> Result<Vec<AppStream>, Error> {
        Ok(self.query(Mirror::streams).await.unwrap_or_default())
    }

    async fn physical_identity(&self, name: &str) -> Result<Option<DeviceIdentity>, Error> {
        let name = name.to_owned();
        Ok(self
            .query(move |mirror| mirror.physical_identity(&name))
            .await
            .flatten())
    }

    async fn physical_alsa_card(&self, name: &str) -> Result<Option<u32>, Error> {
        // clone: the control-thread query owns its lookup key.
        let name = name.to_owned();
        Ok(self
            .query(move |mirror| mirror.physical_alsa_card(&name))
            .await
            .flatten())
    }

    /// `IdentityMatches`, answered from the registry mirror (the
    /// same node info `wpctl inspect` reads; no process is spawned).
    async fn device_identity_matches(
        &self,
        id: u32,
        name: &str,
        serial: &str,
    ) -> Result<bool, Error> {
        let (name, serial) = (name.to_owned(), serial.to_owned());
        Ok(self
            .query(move |mirror| mirror.identity_matches(id, &name, &serial))
            .await
            .unwrap_or(false))
    }

    async fn device_state(&self, id: u32) -> Result<DeviceState, Error> {
        self.devices.state(id).await
    }

    async fn play_output_test_click(&self, node_name: &str) -> Result<(), Error> {
        let wanted = node_name.to_owned();
        let present = !node_name.is_empty()
            && self
                .query(move |mirror| mirror.sinks().iter().any(|sink| sink.name == wanted))
                .await
                .unwrap_or(false);
        if !present {
            return Err(Error::Invalid {
                field: "device",
                message: format!("unknown output device: {node_name}"),
            });
        }
        self.devices.play_test_click(node_name).await
    }
}

#[expect(
    private_bounds,
    reason = "the control seam is crate-private by design: outside the crate only \
              `PwControl` can fill it, and these helpers are private"
)]
impl<C: Control, H: NodeHosts, D: DeviceTool> PwBackend<C, H, D> {
    /// The read facet over this backend's control plane and device tool.
    fn facet(&self) -> PwReader<C::Reader, D> {
        PwReader {
            mirror: self.control.reader(),
            // clone: the facet shares the stateless device tool.
            devices: Arc::clone(&self.devices),
        }
    }

    /// A graph query through the read facet.
    async fn query<T, F>(&self, read: F) -> Option<T>
    where
        T: Send + 'static,
        F: FnOnce(&Mirror) -> T + Send + 'static,
    {
        self.facet().query(read).await
    }

    /// Run a write against the process tracked under `key`, failing at once
    /// if that process exits while the write waits for its node.
    async fn on_host<F, W>(&self, key: &HostKey, write: W) -> Result<(), Error>
    where
        W: FnOnce(u32) -> F,
        F: Future<Output = Result<(), ControlError>> + Send,
    {
        let pid = match self.hosts.status(key) {
            HostStatus::Running(pid) => pid,
            HostStatus::Exited => return Err(Error::Backend(String::from(HOST_EXITED))),
            HostStatus::Untracked => {
                return Err(Error::Backend(format!("no managed process for {key}")));
            }
        };
        let exit = self.hosts.exit_watch(key);
        // The exit is polled first: a host already gone is reported as such.
        let result = tokio::select! {
            biased;
            () = host_exit(exit) => return Err(Error::Backend(String::from(HOST_EXITED))),
            result = write(pid) => result,
        };
        self.host_result(key, result)
    }

    async fn gain(
        &self,
        key: &HostKey,
        node: String,
        gain: f64,
        settle: bool,
        balance: i64,
    ) -> Result<(), Error> {
        let stereo = stream_gain(gain, balance);
        self.on_host(key, |pid| {
            let target = NodeTarget {
                name: node,
                pid: Some(pid),
            };
            self.control.stream_gain(target, stereo, settle)
        })
        .await
    }

    async fn controls(
        &self,
        key: &HostKey,
        node: String,
        controls: Vec<(String, f64)>,
    ) -> Result<(), Error> {
        self.on_host(key, |pid| {
            let target = NodeTarget {
                name: node,
                pid: Some(pid),
            };
            self.control.filter_controls(target, controls)
        })
        .await
    }

    /// A host that exited while its write waited reports the fixed text.
    fn host_result(&self, key: &HostKey, result: Result<(), ControlError>) -> Result<(), Error> {
        result.map_err(|error| {
            if self.hosts.status(key) == HostStatus::Exited {
                Error::Backend(String::from(HOST_EXITED))
            } else {
                backend_error(error)
            }
        })
    }

    async fn write_channel_mute(&mut self, channel: &Channel) -> Result<(), Error> {
        // clone: the key owns its id.
        let key = HostKey::Strip(channel.id.clone());
        let gain = if channel.muted { 0.0 } else { 1.0 };
        self.gain(&key, channel_pre_node(&channel.id), gain, false, 0)
            .await?;
        // clone: the record is keyed by the channel's own id.
        self.channel_mute.insert(channel.id.clone(), channel.muted);
        Ok(())
    }

    /// `SetChannelGain(ch, mute_only)` with the strip write's `settle`.
    async fn channel_gain(
        &mut self,
        channel: &Channel,
        settle: bool,
        mute_only: bool,
    ) -> Result<(), Error> {
        if self.channel_mute.get(&channel.id) != Some(&channel.muted) {
            self.write_channel_mute(channel).await?;
        }
        if mute_only {
            return Ok(());
        }
        // clone: the key owns its id.
        let key = HostKey::Strip(channel.id.clone());
        self.gain(
            &key,
            channel_strip_node(&channel.id),
            perceptual_to_linear(channel.volume),
            settle,
            0,
        )
        .await
    }

    /// `SetMixGain(mix, settle)`: unity while bound, the mix level
    /// when virtual-only, zero when muted.
    async fn mix_gain(&self, mix: &Mix, settle: bool) -> Result<(), Error> {
        let volume = if mix.muted {
            0.0
        } else if mix.outputs.is_empty() {
            mix.volume
        } else {
            1.0
        };
        // clone: the key owns its id.
        let key = HostKey::Mix(mix.id.clone());
        self.gain(
            &key,
            mix_virtual_node(&mix.id),
            perceptual_to_linear(volume),
            settle,
            0,
        )
        .await
    }

    /// `ApplyMixOutput(mix)`: only `outputs[0]` is realised.
    async fn apply_mix_output(&mut self, mix: &Mix) -> Result<(), Error> {
        let name = mix_output_host(&mix.id);
        let Some(output) = mix.outputs.first() else {
            return self.hosts.stop(&HostKey::Cell(name)).await;
        };
        let spec = LoopbackSpec {
            name,
            capture: mix_virtual_node(&mix.id),
            // clone: the spec owns the device name.
            playback: output.node_name.clone(),
            volume: 1.0,
            delay_ms: output.delay_ms,
            playback_node_name: Some(mix_output_playback_node(&mix.id)),
        };
        self.hosts.start_loopback(&spec).await.map(|_pid| ())
    }

    async fn write_cell_gain(&self, cell: &Cell, settle: bool) -> Result<(), Error> {
        let name = cell_node(&cell.channel_id, &cell.mix_id);
        let reduction = self
            .ducking
            // clone: the lookup key is the owned pair.
            .get(&(cell.channel_id.clone(), cell.mix_id.clone()))
            .copied()
            .unwrap_or(0.0);
        // clone: the key and the node share the transport name.
        let key = HostKey::Cell(name.clone());
        self.gain(
            &key,
            name,
            send_gain(cell.volume, cell.muted, reduction),
            settle,
            cell.balance,
        )
        .await
    }

    /// Restore the captured `default.audio.sink`, unless nothing (or a
    /// managed node) was captured, or the user configured another unmanaged
    /// default during this session, i.e. `default.configured.audio.sink`
    /// differs from its value captured at start.
    async fn restore_default(&mut self) {
        let Some(captured) = self.captured_default.take() else {
            return;
        };
        let configured_at_start = self.captured_configured.take();
        if captured.starts_with(MANAGED_PREFIX) {
            return;
        }
        let configured = self.query(Mirror::configured_default_sink).await.flatten();
        if let Some(configured) = configured
            && Some(&configured) != configured_at_start.as_ref()
            && configured != captured
            && !configured.starts_with(MANAGED_PREFIX)
        {
            tracing::info!(
                %captured,
                %configured,
                "the user chose a default sink during the session; not restoring"
            );
            return;
        }
        if let Err(error) = self
            .control
            .write_metadata(MetadataWrite::DefaultSink(captured))
            .await
        {
            tracing::warn!(%error, "could not restore the default sink");
        }
    }

    /// The node id named `name` (any owner), for the by-name device writes.
    async fn device_id(&self, name: &str) -> Result<u32, Error> {
        let wanted = name.to_owned();
        self.control
            .reader()
            .inspect(move |mirror| mirror.resolve(&wanted, None))
            .await
            .map_err(backend_error)?
            .ok_or_else(|| Error::Backend(format!("PipeWire node not found: {name}")))
    }
}

#[async_trait]
impl<C: Control, H: NodeHosts, D: DeviceTool> AudioBackend for PwBackend<C, H, D> {
    fn attach_events(&mut self, sink: Arc<dyn BackendEventSink>) {
        if self.started {
            tracing::error!("an event sink attached after start is ignored");
            return;
        }
        // clone: the node-host watchers deliver `HostExited` to the same sink.
        self.hosts.attach_events(Arc::clone(&sink));
        self.events = Some(sink);
    }

    fn reader(&self) -> Arc<dyn AudioReader> {
        Arc::new(self.facet())
    }

    /// Startup: connect (or `CoreUnavailable`, exit 6), capture the
    /// default sink, reap, sweep (reaping precedes sweeping).
    async fn start(&mut self) -> Result<(), Error> {
        let Some(events) = &self.events else {
            return Err(Error::Invalid {
                field: "events",
                message: String::from("attach an event sink before start"),
            });
        };
        // clone: the control thread delivers events to the same sink.
        let events = Arc::clone(events);
        self.control
            .connect(events)
            .await
            .map_err(|error| Error::CoreUnavailable(error.to_string()))?;
        self.started = true;
        self.torn_down = false;
        self.captured_default = self.query(Mirror::default_sink).await.flatten();
        self.captured_configured = self.query(Mirror::configured_default_sink).await.flatten();
        self.hosts.reap_orphans().await?;
        self.hosts.sweep_configs().await
    }

    fn captured_default_sink(&self) -> Option<String> {
        self.captured_default.clone() // clone: the engine owns its policy baseline independently of backend teardown.
    }

    /// Stop the control thread; a backend not yet torn down is torn down first.
    async fn stop(&mut self) -> Result<(), Error> {
        if self.started && !self.torn_down {
            tracing::warn!("stop before teardown; tearing down first");
            self.teardown().await?;
        }
        self.control.disconnect().await;
        self.started = false;
        Ok(())
    }

    /// `linking.pause-playback` via `WirePlumber`.
    async fn set_pause_playback_on_device_removal(&mut self, pause: bool) -> Result<(), Error> {
        let value = if pause { "true" } else { "false" };
        self.devices
            .set_setting("linking.pause-playback", value)
            .await
    }

    /// The target must be a non-empty name present in `ListSinks`.
    async fn play_output_test_click(&mut self, node_name: &str) -> Result<(), Error> {
        self.facet().play_output_test_click(node_name).await
    }

    async fn apply_channel(&mut self, channel: &Channel) -> Result<(), Error> {
        self.hosts.start_strip(channel).await?;
        // The pre-fader tap stays at unity unless muted; it alone owns mute.
        // clone: the key owns its id.
        let key = HostKey::Strip(channel.id.clone());
        let gain = if channel.muted { 0.0 } else { 1.0 };
        self.gain(&key, channel_pre_node(&channel.id), gain, true, 0)
            .await?;
        // clone: the record is keyed by the channel's own id.
        self.channel_mute.insert(channel.id.clone(), channel.muted);
        self.channel_gain(channel, true, false).await
    }

    async fn set_channel_gain(&mut self, channel: &Channel) -> Result<(), Error> {
        self.channel_gain(channel, false, false).await
    }

    fn realtime(&self) -> RealtimePath {
        self.hosts.realtime()
    }

    async fn adopt_channel_gain(
        &mut self,
        channel: &Channel,
        input_sink: StereoGain,
    ) -> Result<(), Error> {
        let key = HostKey::Strip(channel.id.clone()); // clone: the unity reset owns its host key across await.
        // At or below unity, write the quieter adopted strip first. Above
        // unity, reset the input first so the overlap cannot be louder.
        // The unity write is not settled: it is not a
        // WirePlumber-restored stream, and the control thread's channel-sink
        // echo guard already suppresses its read-back. A settle guard would
        // instead re-write unity over a second volume-key press in its window.
        if input_sink.left.max(input_sink.right) > 1.0 {
            self.gain(&key, channel_input_node(&channel.id), 1.0, false, 0)
                .await?;
            self.channel_gain(channel, false, false).await
        } else {
            self.channel_gain(channel, false, false).await?;
            self.gain(&key, channel_input_node(&channel.id), 1.0, false, 0)
                .await
        }
    }

    async fn set_channel_mute(&mut self, channel: &Channel) -> Result<(), Error> {
        self.channel_gain(channel, false, true).await
    }

    /// `SetChannelEffects` on `myxstream_in_<ch>`.
    async fn set_channel_effects(&mut self, channel: &Channel) -> Result<(), Error> {
        let controls = channel_controls(&channel.effects, channel.boost_db)?
            .into_iter()
            .collect();
        // clone: the key owns its id.
        let key = HostKey::Strip(channel.id.clone());
        self.controls(&key, channel_input_node(&channel.id), controls)
            .await
    }

    /// `SetChannelSource`: rebind only the capture transport.
    async fn set_channel_source(
        &mut self,
        channel: &Channel,
        available: &BTreeSet<String>,
    ) -> Result<(), Error> {
        let wanted = if available.contains(&channel.source_node) {
            channel.source_node.as_str()
        } else {
            ""
        };
        let current = self
            .source_routes
            .get(&channel.id)
            .map_or("", String::as_str);
        if wanted == current {
            return Ok(());
        }
        let name = input_source_node(&channel.id);
        if !current.is_empty() {
            // clone: the key owns the transport name.
            self.hosts.stop(&HostKey::Source(name.clone())).await?;
            self.source_routes.remove(&channel.id);
        }
        if !wanted.is_empty() {
            let spec = InputSourceSpec {
                name,
                capture: wanted.to_owned(),
                playback: channel_input_node(&channel.id),
            };
            self.hosts.start_input_source(&spec).await?;
            self.source_routes
                // clone: the route record is keyed by the channel's own id.
                .insert(channel.id.clone(), wanted.to_owned());
        }
        Ok(())
    }

    async fn remove_channel(&mut self, id: &str) -> Result<(), Error> {
        if self
            .source_routes
            .remove(id)
            .is_some_and(|route| !route.is_empty())
        {
            self.hosts
                .stop(&HostKey::Source(input_source_node(id)))
                .await?;
        }
        self.channel_mute.remove(id);
        self.hosts.stop_node(&HostKey::Strip(id.to_owned())).await
    }

    async fn apply_mix(&mut self, mix: &Mix) -> Result<(), Error> {
        self.hosts.start_mix(mix).await?;
        self.mix_gain(mix, true).await?;
        self.apply_mix_output(mix).await
    }

    async fn set_mix_gain(&mut self, mix: &Mix) -> Result<(), Error> {
        self.mix_gain(mix, false).await
    }

    /// `SetMixOutput`: never restarts the mix filter-chain.
    async fn set_mix_output(&mut self, mix: &Mix) -> Result<(), Error> {
        if mix.outputs.is_empty() {
            self.apply_mix_output(mix).await?;
            self.mix_gain(mix, false).await
        } else {
            self.mix_gain(mix, false).await?;
            self.apply_mix_output(mix).await
        }
    }

    async fn set_mix_limiter(&mut self, before: &Mix, after: &Mix) -> Result<(), Error> {
        let (Some(_), Some(limiter)) = (&before.limiter, &after.limiter) else {
            return self.apply_mix(after).await;
        };
        let flag = |on: bool| if on { 1.0 } else { 0.0 };
        let controls = vec![
            (String::from("limiter:threshold"), limiter.ceiling_dbtp),
            (String::from("limiter:release"), limiter.release_ms / 1000.0),
            (String::from("limiter:truepeak"), flag(limiter.true_peak)),
            (String::from("limiter:enable"), flag(limiter.enabled)),
        ];
        // clone: the key owns its id.
        let key = HostKey::Mix(after.id.clone());
        self.controls(&key, mix_sink_node(&after.id), controls)
            .await
    }

    /// `SetMixLoudness`: a host restart only when loudness is added or removed.
    async fn set_mix_loudness(&mut self, before: &Mix, after: &Mix) -> Result<(), Error> {
        if before.loudness.is_none() || after.loudness.is_none() {
            return self.apply_mix(after).await;
        }
        Ok(())
    }

    async fn set_mix_loudness_gain(&mut self, mix: &Mix, gain_db: f64) -> Result<(), Error> {
        if mix.loudness.is_none() {
            return Ok(());
        }
        if !gain_db.is_finite() {
            return Err(not_finite("loudness gain"));
        }
        // clone: the key owns its id.
        let key = HostKey::Mix(mix.id.clone());
        let controls = vec![(String::from("loudgain:Mult"), db_to_linear(gain_db))];
        self.controls(&key, mix_sink_node(&mix.id), controls).await
    }

    /// `RemoveMix`: a failed output stop is logged and never aborts.
    async fn remove_mix(&mut self, id: &str) -> Result<(), Error> {
        if let Err(error) = self.hosts.stop(&HostKey::Cell(mix_output_host(id))).await {
            tracing::error!(mix = id, %error, "could not stop the output transport; stopping the mix");
        }
        self.hosts.stop_node(&HostKey::Mix(id.to_owned())).await
    }

    async fn apply_cell(&mut self, cell: &Cell) -> Result<(), Error> {
        let capture = match cell.send_point {
            SendPoint::Pre => channel_pre_node(&cell.channel_id),
            SendPoint::Post => channel_strip_node(&cell.channel_id),
        };
        let spec = LoopbackSpec {
            name: cell_node(&cell.channel_id, &cell.mix_id),
            capture,
            playback: mix_sink_node(&cell.mix_id),
            volume: if cell.muted { 0.0 } else { cell.volume },
            delay_ms: 0,
            playback_node_name: None,
        };
        self.hosts.start_loopback(&spec).await?;
        self.write_cell_gain(cell, true).await
    }

    async fn set_cell_gain(&mut self, cell: &Cell) -> Result<(), Error> {
        self.write_cell_gain(cell, false).await
    }

    /// `SetCellSendPoint`: restart only that transport.
    async fn set_cell_send_point(&mut self, cell: &Cell) -> Result<(), Error> {
        self.apply_cell(cell).await
    }

    /// `SetCellDuckingGain`: record `max(0, dB)`, then write.
    async fn set_cell_ducking_gain(&mut self, cell: &Cell, reduction_db: f64) -> Result<(), Error> {
        if !reduction_db.is_finite() {
            return Err(not_finite("ducking reduction"));
        }
        self.ducking.insert(
            // clone: the record owns its key.
            (cell.channel_id.clone(), cell.mix_id.clone()),
            reduction_db.max(0.0),
        );
        self.write_cell_gain(cell, false).await
    }

    async fn remove_cell(&mut self, channel_id: &str, mix_id: &str) -> Result<(), Error> {
        self.ducking
            .remove(&(channel_id.to_owned(), mix_id.to_owned()));
        self.hosts
            .stop(&HostKey::Cell(cell_node(channel_id, mix_id)))
            .await
    }

    /// Stop orphaned transports from the tracked cell namespace.
    async fn reconcile_cells(&mut self, wanted: &BTreeSet<String>) -> Result<(), Error> {
        for key in self.hosts.tracked() {
            if let HostKey::Cell(name) = &key
                && name.starts_with(CELL_NODE_PREFIX)
                && !wanted.contains(name)
            {
                tracing::warn!(transport = %name, "stopping orphaned matrix transport");
                self.hosts.stop(&key).await?;
            }
        }
        Ok(())
    }

    /// The meter plane is outside the backend; ask its owner.
    async fn refresh_meter_nodes(&mut self, nodes: &BTreeSet<String>) -> Result<(), Error> {
        if nodes.is_empty() {
            return Ok(());
        }
        let event = BackendEvent::MeterRefresh {
            // clone: the event owns its node set.
            nodes: nodes.clone(),
        };
        if let Some(events) = &self.events {
            events.deliver(event);
        } else {
            tracing::debug!(?event, "meter refresh with no event sink attached");
        }
        Ok(())
    }

    /// Stop every host, sweep configs, restore the default.
    /// Independent tail slices are reserved for the sweep and the restore, so
    /// slow host termination cannot skip either one.
    /// A second teardown is a no-op for the captured default.
    async fn teardown(&mut self) -> Result<(), Error> {
        if tokio::time::timeout(HOST_STOP_WAIT, self.hosts.stop_all())
            .await
            .is_err()
        {
            tracing::error!("managed-host stop timed out; continuing teardown");
        }
        match tokio::time::timeout(CONFIG_SWEEP_WAIT, self.hosts.sweep_configs()).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::error!(%error, "config sweep at teardown failed"),
            Err(_) => tracing::error!("config sweep at teardown timed out"),
        }
        if tokio::time::timeout(DEFAULT_RESTORE_WAIT, self.restore_default())
            .await
            .is_err()
        {
            tracing::error!("default-sink restore at teardown timed out");
        }
        // `stop` must not repeat teardown if a bounded host stop was
        // cancelled: the reserved sweep/restore work above has run already.
        self.torn_down = true;
        self.channel_mute.clear();
        self.source_routes.clear();
        self.ducking.clear();
        Ok(())
    }

    async fn move_stream(&mut self, node_id: u32, sink: &str) -> Result<(), Error> {
        self.control
            .write_metadata(MetadataWrite::MoveStream {
                node: node_id,
                sink: sink.to_owned(),
            })
            .await
            .map_err(backend_error)
    }

    async fn release_stream(&mut self, node_id: u32) -> Result<(), Error> {
        self.control
            .write_metadata(MetadataWrite::ReleaseStream { node: node_id })
            .await
            .map_err(backend_error)
    }

    async fn set_device_volume(&mut self, name: &str, volume: f64) -> Result<(), Error> {
        if !volume.is_finite() {
            return Err(not_finite("device volume"));
        }
        let id = self.device_id(name).await?;
        self.devices.set_volume(id, volume.clamp(0.0, 1.0)).await
    }

    async fn set_device_node_volume(&mut self, id: u32, volume: f64) -> Result<(), Error> {
        if !volume.is_finite() {
            return Err(not_finite("device volume"));
        }
        self.devices.set_volume(id, volume.clamp(0.0, 1.0)).await
    }

    /// `StepDeviceGain`: a zero step writes nothing.
    async fn step_device_volume(&mut self, id: u32, delta: f64) -> Result<StepOutcome, Error> {
        if !delta.is_finite() {
            return Err(not_finite("volume step"));
        }
        if delta == 0.0 {
            return Ok(StepOutcome::Applied);
        }
        self.devices.step_volume(id, delta).await
    }

    async fn set_device_mute(&mut self, name: &str, muted: bool) -> Result<(), Error> {
        let id = self.device_id(name).await?;
        self.devices.set_mute(id, muted).await
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;
