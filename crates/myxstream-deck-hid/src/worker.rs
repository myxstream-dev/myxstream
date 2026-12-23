//! The writer/discovery thread.
//!
//! One named thread owns enumeration, every writer handle, the open
//! sequence, close, and every write. Callers on the async side only submit
//! into the bounded coalescing queue ([`HidSubmitter`]) and receive results
//! and input through a non-blocking [`HidEventSink`].
//!
//! - `discovery`: Writer thread, device discovery and HID operations.

use std::collections::HashMap;
use std::fmt;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::framing::TouchRegion;
use crate::input::InputEvent;
use crate::model::ModelClass;
use crate::queue::{Command, Payload, PendingQueue, Queued, SlotKey, WriteClass};
use crate::transport::HidTransport;

/// A deck's serial number: the device key.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Serial(Arc<str>);

impl Serial {
    /// Wraps a serial string.
    #[must_use]
    pub fn new(serial: &str) -> Self {
        Self(Arc::from(serial))
    }

    /// The serial text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Serial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&*self.0, f)
    }
}

impl fmt::Display for Serial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Tunables. The defaults are a 1.0 s discovery period, a
/// 64-slot queue and a 50 ms read timeout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HidConfig {
    /// Re-enumeration period (1.0 s).
    pub discovery_interval: Duration,
    /// Distinct queued slots before a new slot is refused (64).
    pub max_pending: usize,
    /// How long a reader blocks before re-checking its stop flag.
    pub read_timeout: Duration,
}

impl HidConfig {
    /// Floors that keep any configuration workable: at least one queue
    /// slot, a 10 ms discovery period so discovery cannot spin, and a read
    /// timeout of at least 1 ms so a reader never spins.
    fn sanitised(self) -> Self {
        Self {
            discovery_interval: self.discovery_interval.max(Duration::from_millis(10)),
            max_pending: self.max_pending.max(1),
            read_timeout: self.read_timeout.max(Duration::from_millis(1)),
        }
    }
}

impl Default for HidConfig {
    fn default() -> Self {
        Self {
            discovery_interval: Duration::from_secs(1),
            max_pending: 64,
            read_timeout: Duration::from_millis(50),
        }
    }
}

/// Backend states (`backend.state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum BackendState {
    /// Not running.
    Stopped,
    /// Started, before the first discovery pass.
    Starting,
    /// Running with no open deck.
    Discovering,
    /// At least one deck is open.
    Ready,
    /// A write or an open failed (see the problem).
    Error,
    /// The HID library cannot initialise or enumerate.
    Unavailable,
    /// Stop requested; closing decks.
    Stopping,
}

/// Problem codes (`backend.problem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum BackendProblem {
    /// A present deck could not be opened.
    OpenFailed,
    /// A write failed, or the queue refused a new slot.
    WriteFailed,
    /// The HID library is unusable.
    LibraryUnavailable,
}

/// Backend state plus problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendStatus {
    /// The state.
    pub state: BackendState,
    /// The problem, when the state is `Error` or `Unavailable`.
    pub problem: Option<BackendProblem>,
}

impl BackendStatus {
    const fn plain(state: BackendState) -> Self {
        Self {
            state,
            problem: None,
        }
    }
}

/// One open deck as discovered. Whether the registry
/// supports it is decided by the daemon, not here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeckInfo {
    /// Serial number read from the device.
    pub serial: Serial,
    /// USB vendor id.
    pub vendor_id: u16,
    /// USB product id.
    pub product_id: u16,
    /// The library class driving it.
    pub class: ModelClass,
    /// Firmware version, kept only when printable and at most 64 characters.
    pub firmware: Option<String>,
    /// Raw Studio Get Unit Information reply, when this is a Studio.
    pub unit_information: Option<Vec<u8>>,
    /// Connection generation; a replug gets a new one.
    pub generation: u64,
}

/// Which operation a write result reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Operation {
    /// A key image.
    Key,
    /// A touch-strip region.
    Touch,
    /// An independent window image.
    Window,
    /// A touch-key colour.
    Colour,
    /// Brightness.
    Brightness,
}

/// The region a write result reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Region {
    /// A key index.
    Key(u8),
    /// A touch-strip region.
    Touch(TouchRegion),
    /// The independent window.
    Window,
    /// A touch-key index.
    TouchKey(u8),
    /// No region (brightness).
    None,
}

/// The completion of one dispatched write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteResult {
    /// Target deck.
    pub serial: Serial,
    /// The generation the write was submitted for; the engine drops results
    /// for a replaced generation.
    pub generation: u64,
    /// Operation.
    pub operation: Operation,
    /// Region.
    pub region: Region,
    /// Whether every report was written.
    pub success: bool,
    /// Time spent writing, for the `hidWrite` timing.
    pub elapsed: Duration,
}

/// The open-deck list and backend status: a full snapshot, published as a
/// latest value (see [`HidEventSink::publish_devices`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSet {
    /// Open decks, in discovery order.
    pub devices: Vec<DeckInfo>,
    /// Backend status.
    pub status: BackendStatus,
}

/// Per-occurrence events the HID threads report to the engine. Unlike the
/// [`DeviceSet`], these may be dropped under back-pressure.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HidEvent {
    /// A decoded input event. The engine drops events whose generation is
    /// is not current.
    Input {
        /// Source deck.
        serial: Serial,
        /// Source connection generation.
        generation: u64,
        /// The event.
        event: InputEvent,
    },
    /// A dispatched write completed.
    WriteResult(WriteResult),
}

/// Receives what the HID threads report. Called from the writer thread and
/// every reader thread; no method may block (non-tokio
/// threads never block on a tokio channel).
///
/// The contract has two halves:
/// - [`publish_devices`](Self::publish_devices) carries the device set and
///   status. It is a full snapshot and **must never be lost**: implement it
///   with a latest-value channel (deckd: `tokio::sync::watch::Sender::
///   send_replace`), which never fails and never blocks. A slower reader
///   may skip intermediate snapshots but always sees the newest.
/// - [`deliver`](Self::deliver) carries input and write results. It may use
///   a bounded `try_send` and drop (and count) an event when full.
///
/// Ordering: a deck's [`DeviceSet`] is published before its reader starts,
/// so an input whose generation the engine does not know yet means the
/// engine should read the latest device set first, not drop the input.
pub trait HidEventSink: Send + Sync + 'static {
    /// Stores the newest device set; never drops it and never blocks.
    fn publish_devices(&self, set: DeviceSet);

    /// Delivers one input or write result; may drop it, never blocks.
    fn deliver(&self, event: HidEvent);
}

/// Why a submission was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SubmitError {
    /// The serial is not an open deck, or the backend is not running
    /// (`writesUnavailable`).
    #[error("Stream Deck is not available")]
    Unavailable,
    /// The queue already holds the maximum number of slots
    /// (`writesRefused`).
    #[error("Stream Deck render backlog is full")]
    BacklogFull,
}

/// How a successful submission was queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Submitted {
    /// A new slot.
    Queued,
    /// Replaced the queued command of the same slot (`writesCoalesced`).
    Coalesced,
}

/// Session counters. Each field's doc names its wire member in the
/// `hardware` section.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HidCounters {
    /// `discoveryPasses`.
    pub discovery_passes: u64,
    /// `discoveryFailures`.
    pub discovery_failures: u64,
    /// `devicesConnected`.
    pub devices_connected: u64,
    /// `devicesDisconnected`.
    pub devices_disconnected: u64,
    /// `deviceOpenFailures`.
    pub device_open_failures: u64,
    /// `firmwareProbeFailures`.
    pub firmware_probe_failures: u64,
    /// `writesSubmitted`.
    pub writes_submitted: u64,
    /// `writesCoalesced`.
    pub writes_coalesced: u64,
    /// `writesRefused`.
    pub writes_refused: u64,
    /// `writesUnavailable`.
    pub writes_unavailable: u64,
    /// `writesCompleted`.
    pub writes_completed: u64,
    /// `writesFailed`.
    pub writes_failed: u64,
}

/// A consistent view of the backend for status and diagnostics reads; it
/// never touches a HID handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidSnapshot {
    /// Open decks.
    pub devices: Vec<DeckInfo>,
    /// Backend status.
    pub status: BackendStatus,
    /// Counters.
    pub counters: HidCounters,
    /// Gauge `pending`: queued slots.
    pub pending: usize,
    /// Gauge `inflight`: writes being dispatched (0 or 1).
    pub inflight: usize,
    /// Gauge `capacity`.
    pub capacity: usize,
}

/// State shared between submitters and the writer thread.
///
/// A `Mutex` rather than a channel: the
/// queue coalesces a newer submission into the queued slot *in
/// place* and answers "refused" synchronously; a channel to the
/// writer would queue every submission separately while a write is in
/// progress and could not refuse against the coalesced slot count. The lock
/// guards only O(1) map updates; no I/O and no `.await` happen under it.
pub(crate) struct Shared {
    inner: Mutex<Inner>,
    wake: SyncSender<()>,
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shared").finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct Inner {
    running: bool,
    active: HashMap<Serial, u64>,
    queue: PendingQueue,
    inflight: usize,
    devices: Vec<DeckInfo>,
    status: BackendStatus,
    counters: HidCounters,
    /// A failed write or a refused slot; cleared by the next success.
    operation_error: Option<String>,
    /// Readers that stopped, to close and classify at the next pass.
    dead_readers: Vec<ReaderFailure>,
    /// The backlog log's rate limit.
    backlog_log: BacklogLog,
    /// A manual clock for the backlog log, set only by tests; `None` in the
    /// product. When set, it replaces the system clock, so interval
    /// decisions do not depend on how fast the host runs the test.
    backlog_clock: Option<Instant>,
}

impl Inner {
    /// The clock of the worker's rate-limited logs (the backlog and
    /// write-failure lines): the system's, or a test's manual one.
    fn backlog_now(&self) -> Instant {
        self.backlog_clock.unwrap_or_else(Instant::now)
    }
}

/// Minimum spacing of backlog log lines.
pub(crate) const BACKLOG_LOG_INTERVAL: Duration = Duration::from_secs(10);

/// Rate limit for the "render backlog is full" log. Every
/// refusal is still counted in `writesRefused`; the log carries at most one
/// line per [`BACKLOG_LOG_INTERVAL`], each with the number of refusals since
/// the previous line, so an overload cannot flood it.
#[derive(Debug)]
pub(crate) struct BacklogLog {
    interval: Duration,
    last_line: Option<Instant>,
    /// Refusals not yet reported in a line.
    unreported: u64,
}

impl Default for BacklogLog {
    fn default() -> Self {
        Self {
            interval: BACKLOG_LOG_INTERVAL,
            last_line: None,
            unreported: 0,
        }
    }
}

impl BacklogLog {
    fn window_open(&self, now: Instant) -> bool {
        self.last_line
            .is_none_or(|at| now.saturating_duration_since(at) >= self.interval)
    }

    fn line(&mut self, now: Instant) -> u64 {
        self.last_line = Some(now);
        std::mem::take(&mut self.unreported)
    }

    /// Records one refusal; returns the count to WARN with when a line is
    /// due (the first refusal, then at most once per interval).
    pub(crate) fn refused(&mut self, now: Instant) -> Option<u64> {
        self.unreported = self.unreported.saturating_add(1);
        self.window_open(now).then(|| self.line(now))
    }

    /// The queue is empty (the writer found nothing to drain): once the
    /// interval since the last line has passed, returns the refusals not yet
    /// reported, for one summary line.
    pub(crate) fn drained(&mut self, now: Instant) -> Option<u64> {
        (self.unreported > 0 && self.window_open(now)).then(|| self.line(now))
    }

    /// The worker stops: the refusals not yet reported, if any.
    pub(crate) fn flush(&mut self) -> Option<u64> {
        (self.unreported > 0).then(|| std::mem::take(&mut self.unreported))
    }
}

/// Minimum spacing of one deck's write-failure WARN lines.
pub(crate) const WRITE_FAILURE_LOG_INTERVAL: Duration = Duration::from_secs(10);

/// Rate limit for one open deck's "Stream Deck write failed" log.
/// Every failure is still counted in `writesFailed` and
/// reported to the runtime; the log carries the first failure of an episode
/// at WARN, then at most one WARN per [`WRITE_FAILURE_LOG_INTERVAL`] with
/// the failures since the previous line. The episode's remainder is one INFO
/// line when a write next succeeds or the deck closes, so an unplug that
/// fails every queued write logs two lines, not one per write.
#[derive(Debug)]
pub(crate) struct WriteFailureLog {
    interval: Duration,
    last_line: Option<Instant>,
    /// Failures not yet reported in a line.
    unreported: u64,
}

impl Default for WriteFailureLog {
    fn default() -> Self {
        Self {
            interval: WRITE_FAILURE_LOG_INTERVAL,
            last_line: None,
            unreported: 0,
        }
    }
}

impl WriteFailureLog {
    /// Records one failure; returns the count to WARN with when a line is
    /// due (the episode's first failure, then at most once per interval).
    pub(crate) fn failed(&mut self, now: Instant) -> Option<u64> {
        self.unreported = self.unreported.saturating_add(1);
        let due = self
            .last_line
            .is_none_or(|at| now.saturating_duration_since(at) >= self.interval);
        due.then(|| {
            self.last_line = Some(now);
            std::mem::take(&mut self.unreported)
        })
    }

    /// A write succeeded: the episode ends, and the failures not yet
    /// reported, if any, are returned for one INFO line.
    pub(crate) fn succeeded(&mut self) -> Option<u64> {
        self.last_line = None;
        self.flush()
    }

    /// The deck closes: the failures not yet reported, if any.
    pub(crate) fn flush(&mut self) -> Option<u64> {
        (self.unreported > 0).then(|| std::mem::take(&mut self.unreported))
    }
}

#[derive(Debug)]
enum ReaderFailure {
    Start {
        serial: Serial,
        generation: u64,
    },
    Read {
        serial: Serial,
        generation: u64,
        error: String,
    },
}

/// How a read failure is logged after the following discovery pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadFailureClass {
    /// The HID path disappeared: this was a normal unplug.
    ExpectedDisconnect,
    /// The HID path remains: the transport failed while the deck is present.
    Fault,
}

#[must_use]
pub(crate) const fn classify_read_failure(path_present: bool) -> ReadFailureClass {
    if path_present {
        ReadFailureClass::Fault
    } else {
        ReadFailureClass::ExpectedDisconnect
    }
}

impl Shared {
    /// Fresh shared state and the writer's wake-up receiver.
    pub(crate) fn new(config: HidConfig) -> (Arc<Self>, Receiver<()>) {
        let config = config.sanitised();
        let (wake, wake_rx) = std::sync::mpsc::sync_channel(1);
        let shared = Arc::new(Self {
            inner: Mutex::new(Inner {
                running: true,
                active: HashMap::new(),
                queue: PendingQueue::new(config.max_pending),
                inflight: 0,
                devices: Vec::new(),
                status: BackendStatus::plain(BackendState::Starting),
                counters: HidCounters::default(),
                operation_error: None,
                dead_readers: Vec::new(),
                backlog_log: BacklogLog::default(),
                backlog_clock: None,
            }),
            wake,
        });
        (shared, wake_rx)
    }

    /// Clears `running` (what [`HidService::stop`] does).
    pub(crate) fn request_stop(&self) {
        let mut inner = self.lock();
        if inner.running {
            inner.running = false;
            inner.queue.clear();
            inner.status = BackendStatus::plain(BackendState::Stopping);
        }
        drop(inner);
        self.wake();
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A panic aborts the process, so the lock is never
        // observed poisoned in the product; recover the guard in tests.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) {
        match self.wake.try_send(()) {
            // A full channel already holds a wake-up; a disconnected one
            // means the writer has exited.
            Ok(()) | Err(TrySendError::Full(()) | TrySendError::Disconnected(())) => {}
        }
    }

    pub(crate) fn reader_start_failed(&self, serial: Serial, generation: u64) {
        self.lock()
            .dead_readers
            .push(ReaderFailure::Start { serial, generation });
        self.wake();
    }

    pub(crate) fn reader_failed(&self, serial: Serial, generation: u64, error: String) {
        self.lock().dead_readers.push(ReaderFailure::Read {
            serial,
            generation,
            error,
        });
        self.wake();
    }
}

/// Submits writes and reads the cached snapshot. Cheap to clone; never
/// blocks on HID I/O.
#[derive(Debug, Clone)]
pub struct HidSubmitter {
    shared: Arc<Shared>,
}

impl HidSubmitter {
    pub(crate) fn from_shared(shared: Arc<Shared>) -> Self {
        Self { shared }
    }

    /// Queues a key image; `None` sends the model's blank image.
    ///
    /// # Errors
    /// [`SubmitError`] when the deck is not open or the backlog is full.
    pub fn set_key_image(
        &self,
        serial: &Serial,
        key: u8,
        image: Option<Vec<u8>>,
    ) -> Result<Submitted, SubmitError> {
        // clone: the queue slot owns its serial key.
        self.submit(SlotKey::Key(serial.clone(), key), Payload::Key(image))
    }

    /// Queues a touch-strip region image (the app writes 200×100 dial
    /// segments only).
    ///
    /// # Errors
    /// [`SubmitError`] when the deck is not open or the backlog is full.
    pub fn set_touch_image(
        &self,
        serial: &Serial,
        region: TouchRegion,
        image: Vec<u8>,
    ) -> Result<Submitted, SubmitError> {
        // clone: the queue slot owns its serial key.
        let slot = SlotKey::Touch(serial.clone(), region);
        self.submit(slot, Payload::Touch(image))
    }

    /// Queues a touch-strip region image that only redraws a live audio
    /// level. It waits behind every other queued write and
    /// coalesces in place with a queued level write for the same region.
    ///
    /// # Errors
    /// [`SubmitError`] when the deck is not open or the backlog is full.
    pub fn set_level_touch_image(
        &self,
        serial: &Serial,
        region: TouchRegion,
        image: Vec<u8>,
    ) -> Result<Submitted, SubmitError> {
        // clone: the queue slot owns its serial key.
        let slot = SlotKey::Touch(serial.clone(), region);
        self.submit_as(slot, Payload::Touch(image), WriteClass::Level)
    }

    /// Queues a full independent-window image.
    ///
    /// # Errors
    /// [`SubmitError`] when the deck is not open or the backlog is full.
    pub fn set_window_image(
        &self,
        serial: &Serial,
        image: Vec<u8>,
    ) -> Result<Submitted, SubmitError> {
        // clone: the queue slot owns its serial key.
        self.submit(SlotKey::Window(serial.clone()), Payload::Window(image))
    }

    /// Queues a Neo touch-key colour fill.
    ///
    /// # Errors
    /// [`SubmitError`] when the deck is not open or the backlog is full.
    pub fn fill_touch_key_colour(
        &self,
        serial: &Serial,
        key: u8,
        rgb: [u8; 3],
    ) -> Result<Submitted, SubmitError> {
        // clone: the queue slot owns its serial key.
        self.submit(SlotKey::Colour(serial.clone(), key), Payload::Colour(rgb))
    }

    /// Queues a brightness change, clamped to 0…100.
    ///
    /// # Errors
    /// [`SubmitError`] when the deck is not open or the backlog is full.
    pub fn set_brightness(&self, serial: &Serial, percent: u8) -> Result<Submitted, SubmitError> {
        // clone: the queue slot owns its serial key.
        let slot = SlotKey::Brightness(serial.clone());
        self.submit(slot, Payload::Brightness(percent.min(100)))
    }

    /// Orders an already-queued brightness report before this device's
    /// queued image slots. The subsequent sleep blanks may then coalesce in
    /// place without becoming visible before brightness 0.
    pub fn brightness_before_images(&self, serial: &Serial) {
        let mut inner = self.shared.lock();
        inner.queue.brightness_before_images(serial);
        drop(inner);
        self.shared.wake();
    }

    /// The cached device list, status, counters and gauges.
    #[must_use]
    pub fn snapshot(&self) -> HidSnapshot {
        let inner = self.shared.lock();
        HidSnapshot {
            // clone: a snapshot is an owned copy of the cached list.
            devices: inner.devices.clone(),
            status: inner.status,
            counters: inner.counters,
            pending: inner.queue.len(),
            inflight: inner.inflight,
            capacity: inner.queue.capacity(),
        }
    }

    /// The new slots the queue can still take before it refuses one.
    /// A submission for an already queued slot coalesces and
    /// needs none. Unlike [`Self::snapshot`] it copies nothing, so a
    /// producer can check it before every write.
    #[must_use]
    pub fn free_slots(&self) -> usize {
        let inner = self.shared.lock();
        inner.queue.capacity().saturating_sub(inner.queue.len())
    }

    /// Whether a write for `region` of `serial` is queued, so the next one
    /// coalesces into it and needs no free slot.
    #[must_use]
    pub fn is_queued(&self, serial: &Serial, region: Region) -> bool {
        // clone: the lookup key owns its serial handle (an Arc clone).
        let serial = serial.clone();
        let slot = match region {
            Region::Key(key) => SlotKey::Key(serial, key),
            Region::Touch(touch) => SlotKey::Touch(serial, touch),
            Region::Window => SlotKey::Window(serial),
            Region::TouchKey(key) => SlotKey::Colour(serial, key),
            Region::None => SlotKey::Brightness(serial),
        };
        self.shared.lock().queue.contains(&slot)
    }

    fn submit(&self, slot: SlotKey, payload: Payload) -> Result<Submitted, SubmitError> {
        self.submit_as(slot, payload, WriteClass::Interactive)
    }

    fn submit_as(
        &self,
        slot: SlotKey,
        payload: Payload,
        class: WriteClass,
    ) -> Result<Submitted, SubmitError> {
        let mut inner = self.shared.lock();
        let generation = match inner.active.get(slot.serial()) {
            Some(generation) if inner.running => *generation,
            _ => {
                inner.counters.writes_unavailable += 1;
                return Err(SubmitError::Unavailable);
            }
        };
        let queued = inner.queue.submit_as(
            slot,
            Command {
                generation,
                payload,
            },
            class,
        );
        match queued {
            Queued::Full => {
                inner.counters.writes_refused += 1;
                inner.operation_error = Some("Stream Deck render backlog is full".to_owned());
                let now = inner.backlog_now();
                let line = inner.backlog_log.refused(now);
                drop(inner);
                if let Some(refused) = line {
                    tracing::warn!(refused, "Stream Deck render backlog is full");
                }
                self.shared.wake();
                Err(SubmitError::BacklogFull)
            }
            Queued::Appended | Queued::Coalesced => {
                inner.counters.writes_submitted += 1;
                let result = if queued == Queued::Coalesced {
                    inner.counters.writes_coalesced += 1;
                    Submitted::Coalesced
                } else {
                    Submitted::Queued
                };
                drop(inner);
                self.shared.wake();
                Ok(result)
            }
        }
    }
}

/// The running writer/discovery thread. Dropping it stops and joins the
/// thread, which closes (resets) every open deck first; like
/// [`HidService::join`], dropping blocks and belongs on `spawn_blocking`.
pub struct HidService {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    pending: Option<Box<dyn FnOnce() -> std::io::Result<JoinHandle<()>> + Send>>,
}

impl std::fmt::Debug for HidService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HidService")
            .field("started", &self.thread.is_some())
            .field("pending", &self.pending.is_some())
            .finish_non_exhaustive()
    }
}

impl HidService {
    /// Prepares a writer/discovery service without starting its thread.
    /// This lets deckd hand its submitter to the runtime while preserving the
    /// lifecycle rule that HID starts only after the first desktop lock.
    #[must_use]
    pub fn prepare<T: HidTransport>(
        transport: T,
        sink: Arc<dyn HidEventSink>,
        config: HidConfig,
    ) -> Self {
        let (shared, wake_rx) = Shared::new(config);
        let worker = Worker::new(transport, Arc::clone(&shared), sink, config, wake_rx); // clone: service submitters and the worker share queue state.
        Self {
            shared,
            thread: None,
            pending: Some(Box::new(move || {
                std::thread::Builder::new()
                    .name("myxstream-hid".to_owned())
                    .spawn(move || worker.run())
            })),
        }
    }

    /// Starts a prepared writer/discovery thread.
    ///
    /// # Errors
    /// The OS refused to start the thread.
    pub fn start(&mut self) -> std::io::Result<()> {
        let Some(pending) = self.pending.take() else {
            return Ok(());
        };
        self.thread = Some(pending()?);
        Ok(())
    }

    /// Prepares and starts the writer/discovery thread over `transport`.
    /// Only deckd's product `main` passes the system transport.
    ///
    /// # Errors
    /// The OS refused to start the thread.
    pub fn spawn<T: HidTransport>(
        transport: T,
        sink: Arc<dyn HidEventSink>,
        config: HidConfig,
    ) -> std::io::Result<Self> {
        let mut service = Self::prepare(transport, sink, config);
        service.start()?;
        Ok(service)
    }

    /// A submitter for the engine.
    #[must_use]
    pub fn submitter(&self) -> HidSubmitter {
        // clone: each submitter shares the queue with the writer.
        HidSubmitter::from_shared(Arc::clone(&self.shared))
    }

    /// Requests a stop: queued writes are discarded and the writer closes
    /// every deck. Non-blocking; [`HidService::join`] waits.
    pub fn stop(&self) {
        self.shared.request_stop();
    }

    /// Whether the owned worker exited without lifecycle joining it.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_some_and(JoinHandle::is_finished)
    }

    /// Stops and waits for the writer thread, which resets and closes every
    /// deck before it exits.
    ///
    /// **Blocks** for the USB resets plus up to one read timeout per reader:
    /// call it (or drop the service, which does the same) from
    /// `spawn_blocking` or a non-runtime thread, never on an async worker
    /// thread.
    pub fn join(mut self) {
        self.stop_and_join();
    }

    fn stop_and_join(&mut self) {
        self.pending = None;
        self.stop();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("Stream Deck writer thread panicked");
        }
    }
}

impl Drop for HidService {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

mod discovery;
#[cfg(test)]
pub(crate) use discovery::Drained;
pub(crate) use discovery::Worker;

#[cfg(test)]
mod impl_tests;
