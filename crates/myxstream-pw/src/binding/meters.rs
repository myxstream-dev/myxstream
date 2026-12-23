//! The meter `MainLoop` thread: the
//! second named non-runtime thread of `myxstream-pw`.
//!
//! It owns its own context and core, a registry listener that tells the tap
//! table which nodes exist, and one capture stream per connected tap: mono
//! (or the telemetry layout), F32LE, 48 kHz, without `RT_PROCESS`, so the
//! `process` callback runs on this thread and computes peak/RMS per 25 ms
//! window there. Virt taps ship 50 ms batches to the loudness worker thread
//! over a bounded channel. Every decision is in `crate::meters`; this module
//! only carries effects out and turns callbacks into inputs. Live proofs are
//! require a private `PipeWire` instance.

use std::collections::{BTreeMap, HashMap};
use std::ffi::CString;
use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use myxstream_mixer::backend::BackendEventSink;
use pipewire::core::{CoreRc, PW_ID_CORE};
use pipewire::loop_::Timeout;
use pipewire::main_loop::MainLoopRc;
use pipewire::properties::PropertiesBox;
use pipewire::registry::RegistryRc;
use pipewire::spa;
use pipewire::spa::param::ParamType;
use pipewire::spa::param::audio::{AudioFormat, AudioInfoRaw};
use pipewire::spa::param::format::{MediaSubtype, MediaType};
use pipewire::spa::param::format_utils::parse_format;
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{Object, Pod, Value};
use pipewire::spa::utils::{Direction, SpaTypes};
use pipewire::stream::{StreamFlags, StreamListener, StreamRc, StreamState};
use pipewire::types::ObjectType;
use tokio::sync::oneshot;

use crate::control::event::is_core_loss;
use crate::meters::loudness::{LoudnessBatch, run_worker};
use crate::meters::plane::{MeterPlane, NewWatch, TapChannels, TapReadings, WatchBook};
use crate::meters::runtime::{LoudnessFeed, TapRuntime, TapStatus};
use crate::meters::table::{LinkEndpoints, TableInput};
use crate::meters::tap::{ChannelPosition, MeterError, TAP_RATE, TapKey, TapSpec};
use crate::meters::thread::{MeterEnded, MeterGraph, MeterInput, drive};

use super::{join_off_thread, join_within};

/// The meter thread's name (at most the 15 bytes Linux keeps).
pub(crate) const THREAD_NAME: &str = "myx-pw-meter";
/// The loudness worker's name.
pub(crate) const LOUDNESS_THREAD_NAME: &str = "myx-pw-loud";
/// The helper that joins the meter threads after a drop.
pub(crate) const JOIN_THREAD_NAME: &str = "myx-pw-mjoin";
/// Loudness batches in flight: 6.4 s of one virt tap, or 0.4 s across 16.
const LOUDNESS_QUEUE: usize = 128;
/// How long `start` waits for the meter core to answer its first round trip.
const STARTUP_BOUND: Duration = Duration::from_secs(5);

/// The meter context's properties. The taps' data threads request no
/// realtime: with
/// `module.rt = false` the distribution `client.conf` does not load
/// `libpipewire-module-rt` into audiod (its condition is `module.rt =
/// !false`), so neither the portal path that this setting disables nor any global
/// setting is involved. The taps are `node.async` observers: a
/// late meter window drops a reading, never audio. Same mechanism as the
/// control context.
pub(crate) const METER_CONTEXT_PROPS: &[(&str, &str)] = &[("module.rt", "false")];

fn context_properties() -> PropertiesBox {
    let mut properties = PropertiesBox::new();
    for (key, value) in METER_CONTEXT_PROPS {
        properties.insert(*key, *value);
    }
    properties
}

/// Requests to the meter thread. Unbounded by count; bounded by the one
/// engine task that sends them, at most one per watched tap per reconcile.
#[derive(Debug)]
enum Request {
    Watch(NewWatch),
    Unwatch(TapKey),
    Shutdown,
}

/// The product [`MeterPlane`]: the meter thread and the loudness worker,
/// started by `start` and stopped by `stop` (or a drop).
pub struct PwMeters {
    book: WatchBook,
    tx: Option<pipewire::channel::Sender<Request>>,
    /// Set while the meter thread runs its loop.
    alive: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for PwMeters {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PwMeters")
            .field("taps", &self.book.specs().len())
            .field("alive", &self.alive.load(Ordering::Acquire))
            .field("threads", &self.threads.len())
            .finish_non_exhaustive()
    }
}

impl Default for PwMeters {
    fn default() -> Self {
        Self::new()
    }
}

impl PwMeters {
    /// A meter plane that connects when started.
    #[must_use]
    pub fn new() -> Self {
        Self {
            book: WatchBook::default(),
            tx: None,
            alive: Arc::new(AtomicBool::new(false)),
            threads: Vec::new(),
        }
    }

    fn send(&self, request: Request) -> Result<(), MeterError> {
        let unavailable =
            || MeterError::Unavailable(String::from("the meter thread is not running"));
        if !self.alive.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        let Some(tx) = &self.tx else {
            return Err(unavailable());
        };
        tx.send(request).map_err(|_request| unavailable())
    }

    fn spawn(
        name: &str,
        body: impl FnOnce() + Send + 'static,
    ) -> Result<JoinHandle<()>, MeterError> {
        std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(body)
            .map_err(|error| MeterError::Unavailable(format!("{name}: {error}")))
    }
}

impl Drop for PwMeters {
    fn drop(&mut self) {
        if self.threads.is_empty() {
            return;
        }
        if let Some(tx) = self.tx.take() {
            let _ignored = tx.send(Request::Shutdown);
        }
        let threads = std::mem::take(&mut self.threads);
        let panicked = || tracing::error!("a PipeWire meter thread panicked");
        if let Err(error) = join_off_thread(JOIN_THREAD_NAME, threads, panicked) {
            tracing::warn!(%error, "could not join the meter threads; they stop on their own");
        }
    }
}

#[async_trait]
impl MeterPlane for PwMeters {
    async fn start(&mut self, events: Arc<dyn BackendEventSink>) -> Result<(), MeterError> {
        if !self.threads.is_empty() {
            return Ok(());
        }
        let (tx, rx) = pipewire::channel::channel::<Request>();
        let (batches_tx, batches_rx) = mpsc::sync_channel::<LoudnessBatch>(LOUDNESS_QUEUE);
        let (startup_tx, startup_rx) = oneshot::channel();
        let worker = Self::spawn(LOUDNESS_THREAD_NAME, move || run_worker(&batches_rx))?;
        self.threads.push(worker);
        self.alive.store(true, Ordering::Release);
        // clone: the thread clears the flag when it leaves its loop.
        let alive = Arc::clone(&self.alive);
        let meters = Self::spawn(THREAD_NAME, move || {
            run_thread(rx, events.as_ref(), startup_tx, batches_tx);
            alive.store(false, Ordering::Release);
        });
        match meters {
            Ok(thread) => self.threads.push(thread),
            Err(error) => {
                // The worker stops once its sender (moved into the failed
                // spawn's closure) is dropped.
                self.alive.store(false, Ordering::Release);
                self.stop().await;
                return Err(error);
            }
        }
        self.tx = Some(tx);
        let outcome = match tokio::time::timeout(STARTUP_BOUND, startup_rx).await {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(Ok(Err(reason))) => Err(MeterError::Unavailable(reason)),
            Ok(Err(_closed)) => Err(MeterError::Unavailable(String::from(
                "the meter thread ended during startup",
            ))),
            Err(_elapsed) => Err(MeterError::Unavailable(format!(
                "the meter core did not answer within {} ms",
                STARTUP_BOUND.as_millis()
            ))),
        };
        if outcome.is_err() {
            self.stop().await;
        }
        outcome
    }

    async fn stop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ignored = tx.send(Request::Shutdown);
        }
        self.book.clear();
        let panicked = || tracing::error!("a PipeWire meter thread panicked");
        let detached = || tracing::warn!("a meter thread did not stop within the bound; detached");
        join_within(&mut self.threads, panicked, detached).await;
    }

    fn watch(&mut self, spec: TapSpec) -> Result<TapReadings, MeterError> {
        if !self.alive.load(Ordering::Acquire) {
            return Err(MeterError::Unavailable(String::from(
                "the meter thread is not running",
            )));
        }
        let (readings, request) = self.book.watch(spec)?;
        if let Some(request) = request {
            // clone: the book is rolled back under this key if the send fails.
            let key = request.spec.key().clone();
            if let Err(error) = self.send(Request::Watch(request)) {
                self.book.unwatch(&key);
                return Err(error);
            }
        }
        Ok(readings)
    }

    fn unwatch(&mut self, key: &TapKey) {
        if self.book.unwatch(key) {
            // clone: the request owns its key.
            let _ignored = self.send(Request::Unwatch(key.clone()));
        }
    }

    fn set_scope(&mut self, key: &TapKey, selected: bool) -> bool {
        self.book.set_scope(key, selected)
    }

    fn reset_loudness(&mut self, key: &TapKey) -> bool {
        self.book.reset(key)
    }

    fn watched(&self) -> BTreeMap<TapKey, TapSpec> {
        self.book.live_specs()
    }

    fn live_device_observers(&self) -> BTreeMap<String, TapKey> {
        self.book.live_device_observers()
    }

    fn failed(&self) -> Vec<TapKey> {
        self.book.failed()
    }

    fn spec(&self, key: &TapKey) -> Option<TapSpec> {
        self.book.specs().get(key).cloned()
    }

    fn readings(&self, key: &TapKey) -> Option<TapReadings> {
        self.book.readings(key)
    }
}

/// Raw inputs from callbacks, drained by `poll`.
enum Raw {
    Input(MeterInput),
    Done(i32),
}

/// The thread body: connect, listen, drive the tap table.
fn run_thread(
    rx: pipewire::channel::Receiver<Request>,
    events: &dyn BackendEventSink,
    startup: oneshot::Sender<Result<(), String>>,
    loudness: SyncSender<LoudnessBatch>,
) {
    let (main_loop, _context, core, registry) =
        match super::connect_client("meter ", context_properties) {
            Ok(parts) => parts,
            Err(reason) => {
                tracing::error!(%reason, "PipeWire meter connection failed");
                let _ignored = startup.send(Err(reason));
                return;
            }
        };

    // Callbacks only push to this queue; `poll` drains it after each loop
    // iteration. Unbounded by count, bounded by what the server sends
    // during one iteration.
    let (raw_tx, raw_rx) = mpsc::channel::<Raw>();
    let _core_listener = core_listener(&core, &raw_tx);
    let _registry_listener = registry_listener(&registry, &raw_tx);
    // clone: the request callback owns its sender.
    let request_tx = raw_tx.clone();
    let _attached = rx.attach(main_loop.loop_(), move |request| {
        let input = match request {
            Request::Watch(watch) => MeterInput::Watch(watch),
            Request::Unwatch(key) => MeterInput::Unwatch(key),
            Request::Shutdown => MeterInput::Shutdown,
        };
        let _ignored = request_tx.send(Raw::Input(input));
    });
    let ready = match core.sync(0) {
        Ok(seq) => Some(seq.seq()),
        Err(error) => {
            let reason = format!("meter sync: {error}");
            tracing::error!(%reason, "PipeWire meter connection failed");
            let _ignored = startup.send(Err(reason));
            return;
        }
    };
    let mut graph = LiveMeters {
        main_loop: &main_loop,
        core: &core,
        raw_rx,
        raw_tx,
        ready,
        loudness,
        streams: HashMap::new(),
    };
    match drive(&mut graph, events, startup, Instant::now) {
        MeterEnded::Shutdown => tracing::info!("PipeWire meter thread stopped"),
        MeterEnded::Lost(reason) => tracing::error!(%reason, "PipeWire meter thread ended"),
    }
}

fn core_listener(core: &CoreRc, raw: &mpsc::Sender<Raw>) -> pipewire::core::Listener {
    // clone: the done callback owns its sender.
    let done_tx = raw.clone();
    // clone: the error callback owns its sender.
    let error_tx = raw.clone();
    core.add_listener_local()
        .done(move |id, seq| {
            if id == PW_ID_CORE {
                let _ignored = done_tx.send(Raw::Done(seq.seq()));
            }
        })
        .error(move |id, _seq, res, message| {
            if id == PW_ID_CORE && is_core_loss(res) {
                let _ignored = error_tx.send(Raw::Input(MeterInput::CoreLost(format!(
                    "meter core error {res}: {message}"
                ))));
            } else {
                tracing::debug!(id, res, %message, "PipeWire meter error");
            }
        })
        .register()
}

fn registry_listener(
    registry: &RegistryRc,
    raw: &mpsc::Sender<Raw>,
) -> pipewire::registry::Listener {
    // clone: the global callback owns its sender.
    let global_tx = raw.clone();
    // clone: the removal callback owns its sender.
    let remove_tx = raw.clone();
    registry
        .add_listener_local()
        .global(move |global| {
            let property = |key: &str| global.props.and_then(|props| props.get(key));
            if let Some(input) = registry_input(global.id, &global.type_, property) {
                let _ignored = global_tx.send(Raw::Input(MeterInput::Table(input)));
            }
        })
        .global_remove(move |id| {
            let _ignored =
                remove_tx.send(Raw::Input(MeterInput::Table(TableInput::GlobalRemoved {
                    id,
                })));
        })
        .register()
}

fn registry_input<'a>(
    id: u32,
    kind: &ObjectType,
    property: impl Fn(&str) -> Option<&'a str>,
) -> Option<TableInput> {
    match kind {
        ObjectType::Link => {
            LinkEndpoints::from_properties(property).map(|link| TableInput::LinkAdded { id, link })
        }
        ObjectType::Node => Some(TableInput::NodeAdded {
            id,
            name: property("node.name")?.to_owned(),
        }),
        _ => None,
    }
}

/// The live [`MeterGraph`].
struct LiveMeters<'a> {
    main_loop: &'a MainLoopRc,
    core: &'a CoreRc,
    raw_rx: mpsc::Receiver<Raw>,
    raw_tx: mpsc::Sender<Raw>,
    /// The initial round trip's sequence, until it completes.
    ready: Option<i32>,
    loudness: SyncSender<LoudnessBatch>,
    /// Each tap's stream and listener; `disconnect` drops the listener first.
    streams: HashMap<TapKey, (StreamRc, StreamListener<TapRuntime>)>,
}

impl MeterGraph for LiveMeters<'_> {
    fn poll(&mut self, timeout: Duration, inputs: &mut Vec<MeterInput>) {
        let _dispatched = self.main_loop.loop_().iterate(Timeout::Finite(timeout));
        while let Ok(raw) = self.raw_rx.try_recv() {
            match raw {
                Raw::Input(input) => inputs.push(input),
                Raw::Done(seq) => {
                    if self.ready == Some(seq) {
                        self.ready = None;
                        inputs.push(MeterInput::Ready);
                    }
                }
            }
        }
    }

    fn connect(
        &mut self,
        spec: &TapSpec,
        generation: u64,
        target: u32,
        channels: &TapChannels,
    ) -> Result<(), String> {
        // clone: the stream map and the callbacks each own the key.
        let key = spec.key().clone();
        self.disconnect(&key);
        let name = CString::new(key.client_name()).map_err(|error| error.to_string())?;
        let mut properties = PropertiesBox::new();
        // TapSpec admits no NUL byte, so `insert` cannot fail here.
        for (property, value) in spec.properties() {
            properties.insert(property, value);
        }
        // clone: the stream keeps the core alive.
        let stream = StreamRc::new_cstr(self.core.clone(), &name, properties)
            .map_err(|error| format!("create stream: {error}"))?;
        let feed = channels.loudness.as_ref().map(|sink| {
            LoudnessFeed::new(
                // clone: the feed owns the key it batches under.
                key.clone(),
                generation,
                // clone: the feed reads the tap's reset counter.
                channels.reset.clone(),
                // clone: the feed publishes through the tap's sender.
                sink.clone(),
                // clone: every feed sends to the one worker queue.
                self.loudness.clone(),
            )
        });
        let runtime = TapRuntime::new(
            spec,
            // clone: the runtime publishes through the tap's sender.
            channels.levels.clone(),
            feed,
            // clone: the runtime follows the tap's scope flag.
            channels.scope.clone(),
        );
        let listener = listen(&stream, runtime, &key, generation, &self.raw_tx)?;
        let format = format_pod(spec)?;
        let pod = Pod::from_bytes(&format).ok_or_else(|| String::from("format pod"))?;
        stream
            .connect(
                Direction::Input,
                Some(target),
                StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
                &mut [pod],
            )
            .map_err(|error| format!("connect stream: {error}"))?;
        self.streams.insert(key, (stream, listener));
        Ok(())
    }

    fn stream_node_id(&self, key: &TapKey) -> Option<u32> {
        self.streams.get(key).map(|(stream, _)| stream.node_id())
    }

    fn disconnect(&mut self, key: &TapKey) {
        if let Some((stream, listener)) = self.streams.remove(key) {
            // Unregister the callbacks before the stream is destroyed.
            drop(listener);
            drop(stream);
        }
    }
}

/// Register the tap's callbacks. Each turns a stream event into a table
/// input or a runtime call; none blocks.
fn listen(
    stream: &StreamRc,
    runtime: TapRuntime,
    key: &TapKey,
    generation: u64,
    raw: &mpsc::Sender<Raw>,
) -> Result<StreamListener<TapRuntime>, String> {
    // clone: the state callback owns its sender.
    let state_tx = raw.clone();
    // clone: the state callback owns the key it reports.
    let state_key = key.clone();
    stream
        .add_local_listener_with_user_data(runtime)
        .state_changed(move |_stream, runtime, old, new| match new {
            StreamState::Error(reason) => {
                let _ignored =
                    state_tx.send(Raw::Input(MeterInput::Table(TableInput::StreamFailed {
                        // clone: each event owns its key.
                        key: state_key.clone(),
                        generation,
                        reason,
                    })));
            }
            StreamState::Streaming => runtime.set_status(TapStatus::Live),
            StreamState::Unconnected if old != StreamState::Unconnected => {
                let _ignored =
                    state_tx.send(Raw::Input(MeterInput::Table(TableInput::StreamUnlinked {
                        // clone: each event owns its key.
                        key: state_key.clone(),
                        generation,
                    })));
            }
            StreamState::Unconnected | StreamState::Connecting | StreamState::Paused => {}
        })
        .param_changed(|_stream, runtime, id, param| {
            if id != ParamType::Format.as_raw() {
                return;
            }
            let Some(param) = param else {
                return;
            };
            if !matches!(
                parse_format(param),
                Ok((MediaType::Audio, MediaSubtype::Raw))
            ) {
                return;
            }
            let mut info = AudioInfoRaw::new();
            if info.parse(param).is_ok() {
                runtime.configure(info.rate(), usize::try_from(info.channels()).unwrap_or(0));
            }
        })
        .process(|stream, runtime| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let offset = usize::try_from(data.chunk().offset()).unwrap_or(0);
            let size = usize::try_from(data.chunk().size()).unwrap_or(0);
            let Some(bytes) = data.data() else {
                return;
            };
            let end = offset.saturating_add(size).min(bytes.len());
            if let Some(samples) = bytes.get(offset..end) {
                runtime.consume_bytes(samples, Instant::now());
            }
        })
        .register()
        .map_err(|error| format!("listen to stream: {error}"))
}

/// The SPA channel value of a tap position.
fn spa_position(position: ChannelPosition) -> u32 {
    use spa::sys;
    match position {
        ChannelPosition::Mono => sys::SPA_AUDIO_CHANNEL_MONO,
        ChannelPosition::FL => sys::SPA_AUDIO_CHANNEL_FL,
        ChannelPosition::FR => sys::SPA_AUDIO_CHANNEL_FR,
        ChannelPosition::FC => sys::SPA_AUDIO_CHANNEL_FC,
        ChannelPosition::LFE => sys::SPA_AUDIO_CHANNEL_LFE,
        ChannelPosition::RL => sys::SPA_AUDIO_CHANNEL_RL,
        ChannelPosition::RR => sys::SPA_AUDIO_CHANNEL_RR,
        ChannelPosition::FLC => sys::SPA_AUDIO_CHANNEL_FLC,
        ChannelPosition::FRC => sys::SPA_AUDIO_CHANNEL_FRC,
        ChannelPosition::RC => sys::SPA_AUDIO_CHANNEL_RC,
        ChannelPosition::LFE2 => sys::SPA_AUDIO_CHANNEL_LFE2,
        ChannelPosition::SL => sys::SPA_AUDIO_CHANNEL_SL,
        ChannelPosition::SR => sys::SPA_AUDIO_CHANNEL_SR,
        ChannelPosition::TFL => sys::SPA_AUDIO_CHANNEL_TFL,
        ChannelPosition::TFR => sys::SPA_AUDIO_CHANNEL_TFR,
        ChannelPosition::TFC => sys::SPA_AUDIO_CHANNEL_TFC,
        ChannelPosition::TC => sys::SPA_AUDIO_CHANNEL_TC,
        ChannelPosition::TRL => sys::SPA_AUDIO_CHANNEL_TRL,
        ChannelPosition::TRR => sys::SPA_AUDIO_CHANNEL_TRR,
    }
}

/// The tap's `EnumFormat`: F32LE, 48 kHz, its channel count and positions.
fn format_pod(spec: &TapSpec) -> Result<Vec<u8>, String> {
    let mut info = AudioInfoRaw::new();
    info.set_format(AudioFormat::F32LE);
    info.set_rate(TAP_RATE);
    info.set_channels(u32::try_from(spec.channels()).map_err(|error| error.to_string())?);
    let mut position = [0_u32; spa::sys::SPA_AUDIO_MAX_CHANNELS as usize];
    for (slot, channel) in position.iter_mut().zip(spec.positions()) {
        *slot = spa_position(channel);
    }
    info.set_position(position);
    let object = Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    PodSerializer::serialize(Cursor::new(Vec::new()), &Value::Object(object))
        .map(|(cursor, _size)| cursor.into_inner())
        .map_err(|error| format!("format pod: {error}"))
}

#[cfg(test)]
#[path = "tests/meters.rs"]
mod tests;
