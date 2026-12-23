//! Writer thread, device discovery and HID operations.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Instant;

use crate::framing::{self, FramingError, KeyImage};
use crate::model::{ELGATO_VENDOR_ID, ModelClass, PROBE_ORDER};
use crate::queue::{Payload, SlotKey};
use crate::reader::{self, ReaderHandle, ReaderTask};
use crate::transport::{DevicePath, HidDevice, HidDeviceInfo, HidTransport, TransportError};

use super::{
    BackendProblem, BackendState, BackendStatus, DeckInfo, DeviceSet, HidConfig, HidEvent,
    HidEventSink, Operation, ReadFailureClass, ReaderFailure, Region, Serial, Shared,
    WriteFailureLog, WriteResult, classify_read_failure,
};

/// An open deck owned by the writer thread.
struct ActiveDeck<D> {
    info: DeckInfo,
    path: DevicePath,
    /// `None` once the library would consider the handle closed (after the
    /// reader failed).
    writer: Option<D>,
    reader: Option<ReaderHandle>,
    read_failure: Option<String>,
    read_failure_classified: bool,
    /// This deck's write-failure log rate limit.
    write_failures: WriteFailureLog,
}

/// A deck opened in this pass whose reader starts after the pass's
/// device set is published.
struct PendingReader<D> {
    device: D,
    serial: Serial,
    generation: u64,
    class: ModelClass,
}

/// The writer/discovery thread's state. Everything here is touched only by
/// that thread; tests drive it directly.
pub(crate) struct Worker<T: HidTransport> {
    transport: T,
    shared: Arc<Shared>,
    sink: Arc<dyn HidEventSink>,
    config: HidConfig,
    wake: Receiver<()>,
    decks: Vec<ActiveDeck<T::Device>>,
    report_scratch: Vec<u8>,
    generation: u64,
    discovered: bool,
    unavailable: bool,
    open_failures: Vec<String>,
    published: Option<(Vec<DeckInfo>, BackendStatus)>,
    #[cfg(test)]
    read_failure_classes: Vec<ReadFailureClass>,
}

/// Whether one drain step found work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Drained {
    Empty,
    Dropped,
    Dispatched,
}

impl<T: HidTransport> Worker<T> {
    pub(crate) fn new(
        transport: T,
        shared: Arc<Shared>,
        sink: Arc<dyn HidEventSink>,
        config: HidConfig,
        wake: Receiver<()>,
    ) -> Self {
        Self {
            transport,
            shared,
            sink,
            config: config.sanitised(),
            wake,
            decks: Vec::new(),
            report_scratch: Vec::new(),
            generation: 0,
            discovered: false,
            unavailable: false,
            open_failures: Vec::new(),
            published: None,
            #[cfg(test)]
            read_failure_classes: Vec::new(),
        }
    }

    fn running(&self) -> bool {
        self.shared.lock().running
    }

    /// The thread body.
    pub(crate) fn run(mut self) {
        tracing::info!(target: "myxstream_deck_hid::worker", "Stream Deck backend starting");
        self.publish();
        let mut next_discovery = Instant::now();
        while self.running() {
            if Instant::now() >= next_discovery {
                self.reconcile();
                next_discovery = Instant::now() + self.config.discovery_interval;
            }
            self.close_dead_writers();
            // A submitter may have changed the status (a refused slot).
            self.publish();
            // Drain a bounded batch, then re-check the discovery deadline so
            // rendering cannot starve hot-plug detection.
            let mut drained = 0;
            let mut idle = false;
            while drained < self.config.max_pending {
                if self.drain_one() == Drained::Empty {
                    idle = true;
                    break;
                }
                drained += 1;
            }
            if idle {
                // The summary of suppressed refusals follows the
                // end of the interval within one wake, not the next write.
                self.report_drained_backlog();
            }
            if drained == self.config.max_pending {
                continue;
            }
            let wait = next_discovery.saturating_duration_since(Instant::now());
            match self.wake.recv_timeout(wait) {
                Ok(()) | Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
            }
        }
        self.close_all();
        let unreported = {
            let mut inner = self.shared.lock();
            inner.queue.clear();
            inner.active.clear();
            inner.backlog_log.flush()
        };
        if let Some(refused) = unreported {
            tracing::info!(target: "myxstream_deck_hid::worker", refused, "Stream Deck render backlog refusals before stop");
        }
        self.publish_with(BackendStatus::plain(BackendState::Stopped));
        tracing::info!(target: "myxstream_deck_hid::worker", "Stream Deck backend stopped");
    }

    /// The writer found the queue empty: one INFO summary of the refusals
    /// not yet logged, once the backlog log's interval has passed.
    fn report_drained_backlog(&self) {
        let refused = {
            let mut inner = self.shared.lock();
            if inner.queue.len() == 0 {
                let now = inner.backlog_now();
                inner.backlog_log.drained(now)
            } else {
                None
            }
        };
        if let Some(refused) = refused {
            tracing::info!(target: "myxstream_deck_hid::worker", refused, "Stream Deck render backlog drained");
        }
    }

    /// After a reader failure the library closes the device, so later writes
    /// and the reset on close fail. Mirror that by dropping the
    /// writer handle; the deck is invalidated at the next discovery pass.
    pub(crate) fn close_dead_writers(&mut self) {
        let dead = std::mem::take(&mut self.shared.lock().dead_readers);
        for failure in dead {
            let (serial, generation, error) = match failure {
                ReaderFailure::Start { serial, generation } => (serial, generation, None),
                ReaderFailure::Read {
                    serial,
                    generation,
                    error,
                } => (serial, generation, Some(error)),
            };
            if let Some(deck) = self
                .decks
                .iter_mut()
                .find(|deck| deck.info.serial == serial && deck.info.generation == generation)
            {
                deck.writer = None;
                deck.read_failure = error;
                deck.read_failure_classified = false;
            }
        }
    }

    /// One discovery pass.
    pub(crate) fn reconcile(&mut self) {
        self.close_dead_writers();
        self.shared.lock().counters.discovery_passes += 1;
        let listed = match self.transport.enumerate() {
            Ok(listed) => listed,
            Err(error) => {
                self.shared.lock().counters.discovery_failures += 1;
                if self.unavailable {
                    tracing::debug!(target: "myxstream_deck_hid::worker", %error, "Stream Deck HID library still unavailable");
                } else {
                    tracing::error!(target: "myxstream_deck_hid::worker", %error, "Stream Deck HID access is unavailable");
                }
                self.unavailable = true;
                self.discovered = true;
                self.publish();
                return;
            }
        };
        if self.unavailable {
            tracing::info!(target: "myxstream_deck_hid::worker", "Stream Deck HID access recovered");
            self.unavailable = false;
        }
        self.discovered = true;

        let present = present_decks(&listed);
        let mut index = 0;
        while index < self.decks.len() {
            let path_present = self
                .decks
                .get(index)
                .is_some_and(|deck| present.iter().any(|(path, _, _)| *path == deck.path));
            let gone = self
                .decks
                .get(index)
                .is_some_and(|deck| deck.writer.is_none() || !path_present);
            if gone {
                let classification = if let Some(deck) = self.decks.get_mut(index)
                    && let Some(error) = deck.read_failure.as_deref()
                {
                    let classification = classify_read_failure(path_present);
                    deck.read_failure_classified = true;
                    match classification {
                        ReadFailureClass::ExpectedDisconnect => {
                            let error = (error != "hidapi error: Success")
                                .then_some(tracing::field::display(error));
                            tracing::info!(target: "myxstream_deck_hid::worker", serial = %deck.info.serial, error,
                                "Stream Deck disconnected after read failure");
                        }
                        ReadFailureClass::Fault => {
                            tracing::warn!(target: "myxstream_deck_hid::worker", serial = %deck.info.serial, %error,
                                "Stream Deck read failed; device still present");
                        }
                    }
                    Some(classification)
                } else {
                    None
                };
                #[cfg(test)]
                if let Some(classification) = classification {
                    self.read_failure_classes.push(classification);
                }
                #[cfg(not(test))]
                let _ = classification;
                self.invalidate(index);
            } else {
                index += 1;
            }
        }
        let new_readers = self.open_new(present);
        self.publish();
        self.start_readers(new_readers);
    }

    /// Opens every present path that is not already open; records this
    /// pass's open failures.
    fn open_new(
        &mut self,
        present: Vec<(DevicePath, u16, ModelClass)>,
    ) -> Vec<PendingReader<T::Device>> {
        let mut failures = Vec::new();
        let mut new_readers = Vec::new();
        for (path, product_id, class) in present {
            if self.decks.iter().any(|deck| deck.path == path) {
                continue;
            }
            match self.open_deck(&path, product_id, class) {
                Ok((deck, reader)) => {
                    if let Some(previous) = self
                        .decks
                        .iter()
                        .position(|active| active.info.serial == deck.info.serial)
                    {
                        self.invalidate(previous);
                    }
                    {
                        let mut inner = self.shared.lock();
                        inner.counters.devices_connected += 1;
                        // clone: the submit check keys on the serial too.
                        let serial = deck.info.serial.clone();
                        inner.active.insert(serial, deck.info.generation);
                    }
                    tracing::info!(target: "myxstream_deck_hid::worker", serial = %deck.info.serial, product_id, "Stream Deck connected");
                    new_readers.push(PendingReader {
                        device: reader,
                        // clone: the reader thread names its deck in events.
                        serial: deck.info.serial.clone(),
                        generation: deck.info.generation,
                        class,
                    });
                    self.decks.push(deck);
                }
                Err(error) => {
                    self.shared.lock().counters.device_open_failures += 1;
                    let message = format!("Could not open Stream Deck {path}: {error}");
                    // Retried every pass: warn when it first appears only.
                    if self.open_failures.contains(&message) {
                        tracing::debug!(target: "myxstream_deck_hid::worker", "{message}");
                    } else {
                        tracing::warn!(target: "myxstream_deck_hid::worker", "{message}");
                    }
                    failures.push(message);
                }
            }
        }
        self.open_failures = failures;
        new_readers
    }

    /// Starts the readers of this pass's new decks, after their device set
    /// announced them, so no input precedes its deck.
    fn start_readers(&mut self, new_readers: Vec<PendingReader<T::Device>>) {
        for pending in new_readers {
            // A deck replaced later in the same pass (same serial) has no
            // reader to start; dropping its handle closes it.
            if !self
                .decks
                .iter()
                .any(|deck| deck.info.generation == pending.generation)
            {
                continue;
            }
            let handle = reader::spawn(ReaderTask {
                device: pending.device,
                class: pending.class,
                serial: pending.serial,
                generation: pending.generation,
                timeout: self.config.read_timeout,
                // clone: each reader delivers to the same engine sink.
                sink: Arc::clone(&self.sink),
                // clone: each reader reports its own failure to the writer.
                shared: Arc::clone(&self.shared),
            });
            match self
                .decks
                .iter_mut()
                .find(|deck| deck.info.generation == pending.generation)
            {
                Some(deck) => deck.reader = Some(handle),
                None => handle.join(),
            }
        }
    }

    /// The open sequence: open, key-stream reset, serial, then
    /// firmware. The reader's own handle is opened before anything is
    /// written, so a failure there writes nothing, as a failed
    /// `hid_open_path` writes nothing.
    fn open_deck(
        &mut self,
        path: &DevicePath,
        product_id: u16,
        class: ModelClass,
    ) -> Result<(ActiveDeck<T::Device>, T::Device), TransportError> {
        let mut writer = self.transport.open(path)?;
        let reader = self.transport.open(path)?;
        let described = describe(&mut writer, class, product_id);
        let Description {
            serial,
            firmware,
            firmware_failed,
            unit_information,
        } = match described {
            Ok(described) => described,
            Err(error) => {
                // Every close resets the deck first.
                close_handle(&mut writer, class, path);
                return Err(error);
            }
        };
        if firmware_failed {
            self.shared.lock().counters.firmware_probe_failures += 1;
        }
        self.generation += 1;
        let generation = self.generation;
        Ok((
            ActiveDeck {
                info: DeckInfo {
                    serial,
                    vendor_id: ELGATO_VENDOR_ID,
                    product_id,
                    class,
                    firmware,
                    unit_information,
                    generation,
                },
                // clone: the deck remembers the path it was opened on.
                path: path.clone(),
                writer: Some(writer),
                reader: None,
                read_failure: None,
                read_failure_classified: false,
                write_failures: WriteFailureLog::default(),
            },
            reader,
        ))
    }

    /// Closes one deck: purge its queued writes, stop its reader, reset and
    /// close.
    fn invalidate(&mut self, index: usize) {
        if index >= self.decks.len() {
            return;
        }
        let mut deck = self.decks.remove(index);
        {
            let mut inner = self.shared.lock();
            if inner.active.get(&deck.info.serial) == Some(&deck.info.generation) {
                inner.active.remove(&deck.info.serial);
            }
            inner.queue.purge(&deck.info.serial, deck.info.generation);
            inner.counters.devices_disconnected += 1;
        }
        if let Some(failed) = deck.write_failures.flush() {
            tracing::info!(target: "myxstream_deck_hid::worker", serial = %deck.info.serial, failed,
                "Stream Deck write failures before close");
        }
        tracing::info!(target: "myxstream_deck_hid::worker", serial = %deck.info.serial, "Stream Deck disconnected");
        if let Some(reader) = &deck.reader {
            reader.request_stop();
        }
        if let Some(writer) = deck.writer.as_mut() {
            close_handle(writer, deck.info.class, &deck.path);
        } else if let Some(error) = deck.read_failure.as_deref() {
            if !deck.read_failure_classified {
                tracing::warn!(target: "myxstream_deck_hid::worker", serial = %deck.info.serial, %error,
                    "Stream Deck read failed (unclassified)");
            }
        } else {
            tracing::warn!(target: "myxstream_deck_hid::worker", serial = %deck.info.serial, "could not reset Stream Deck: no HID device");
        }
        deck.writer = None;
        if let Some(reader) = deck.reader.take() {
            reader.join();
        }
    }

    pub(crate) fn close_all(&mut self) {
        while !self.decks.is_empty() {
            self.invalidate(0);
        }
    }

    /// Dispatches the oldest queued write.
    pub(crate) fn drain_one(&mut self) -> Drained {
        let (slot, command) = {
            let mut inner = self.shared.lock();
            if !inner.running {
                return Drained::Empty;
            }
            let Some(next) = inner.queue.pop() else {
                return Drained::Empty;
            };
            inner.inflight = 1;
            next
        };
        let serial = slot.serial();
        let Some(deck) = self
            .decks
            .iter_mut()
            .find(|deck| deck.info.serial == *serial && deck.info.generation == command.generation)
        else {
            // A command for a replaced or vanished generation is dropped at
            // the dispatch point.
            self.shared.lock().inflight = 0;
            return Drained::Dropped;
        };
        let (operation, region) = match (&slot, &command.payload) {
            (SlotKey::Key(_, key), _) => (Operation::Key, Region::Key(*key)),
            (SlotKey::Touch(_, region), _) => (Operation::Touch, Region::Touch(*region)),
            (SlotKey::Window(_), _) => (Operation::Window, Region::Window),
            (SlotKey::Colour(_, key), _) => (Operation::Colour, Region::TouchKey(*key)),
            (SlotKey::Brightness(_), _) => (Operation::Brightness, Region::None),
        };
        let started = Instant::now();
        let outcome = dispatch(
            deck.writer.as_mut(),
            deck.info.class,
            &slot,
            &command.payload,
            &mut self.report_scratch,
        );
        let elapsed = started.elapsed();
        let success = outcome.is_ok();
        let line = {
            let mut inner = self.shared.lock();
            inner.inflight = 0;
            match &outcome {
                Ok(()) => {
                    inner.counters.writes_completed += 1;
                    inner.operation_error = None;
                    deck.write_failures.succeeded()
                }
                Err(error) => {
                    inner.counters.writes_failed += 1;
                    inner.operation_error = Some(format!(
                        "Stream Deck {} failed: {error}",
                        operation_name(operation)
                    ));
                    let now = inner.backlog_now();
                    deck.write_failures.failed(now)
                }
            }
        };
        match (&outcome, line) {
            (Err(error), Some(failed)) => {
                tracing::warn!(target: "myxstream_deck_hid::worker", serial = %serial, operation = operation_name(operation), %error,
                    failed, "Stream Deck write failed");
            }
            (Err(error), None) => {
                tracing::debug!(target: "myxstream_deck_hid::worker", serial = %serial, operation = operation_name(operation), %error,
                    "Stream Deck write failed");
            }
            (Ok(()), Some(failed)) => {
                tracing::info!(target: "myxstream_deck_hid::worker", serial = %serial, failed,
                    "Stream Deck writes recovered after failures");
            }
            (Ok(()), None) => {
                tracing::debug!(target: "myxstream_deck_hid::worker", serial = %serial, operation = operation_name(operation),
                    region = ?region,
                    "Stream Deck write completed");
            }
        }
        self.sink.deliver(HidEvent::WriteResult(WriteResult {
            // clone: the result names the deck the queue slot keyed on.
            serial: serial.clone(),
            generation: command.generation,
            operation,
            region,
            success,
            elapsed,
        }));
        self.publish();
        Drained::Dispatched
    }

    fn status(&self) -> BackendStatus {
        let inner = self.shared.lock();
        if !inner.running {
            return BackendStatus::plain(BackendState::Stopping);
        }
        if !self.discovered {
            return BackendStatus::plain(BackendState::Starting);
        }
        if self.unavailable {
            return BackendStatus {
                state: BackendState::Unavailable,
                problem: Some(BackendProblem::LibraryUnavailable),
            };
        }
        if inner.operation_error.is_some() {
            return BackendStatus {
                state: BackendState::Error,
                problem: Some(BackendProblem::WriteFailed),
            };
        }
        if !self.open_failures.is_empty() {
            return BackendStatus {
                state: BackendState::Error,
                problem: Some(BackendProblem::OpenFailed),
            };
        }
        if self.decks.is_empty() {
            BackendStatus::plain(BackendState::Discovering)
        } else {
            BackendStatus::plain(BackendState::Ready)
        }
    }

    pub(crate) fn publish(&mut self) {
        let status = self.status();
        self.publish_with(status);
    }

    /// Updates the cached snapshot and publishes the [`DeviceSet`] when the
    /// device list or status changed.
    fn publish_with(&mut self, status: BackendStatus) {
        // Compared in place: this runs on every writer-loop pass and after
        // every write, and the list rarely changes.
        let unchanged = self
            .published
            .as_ref()
            .is_some_and(|(old_devices, old_status)| {
                *old_status == status
                    && old_devices.len() == self.decks.len()
                    && old_devices
                        .iter()
                        .zip(&self.decks)
                        .all(|(old, deck)| *old == deck.info)
            });
        if unchanged {
            // The cached snapshot already holds this pair: this function is
            // the only writer of `inner.devices` and writes it together
            // with `published`. The one other status writer,
            // `request_stop`, also clears `running`, so `status()` then
            // differs from the published status and the stop is still
            // published below.
            return;
        }
        // clone: the published list is an owned copy for the engine.
        let devices: Vec<DeckInfo> = self.decks.iter().map(|deck| deck.info.clone()).collect();
        {
            let mut inner = self.shared.lock();
            // clone: the cached snapshot and the event each own a copy.
            inner.devices.clone_from(&devices);
            inner.status = status;
        }
        // clone: the change detector keeps the last published list.
        self.published = Some((devices.clone(), status));
        // A latest-value publish cannot be refused (trait contract), so
        // recording it as published before the call loses nothing.
        self.sink.publish_devices(DeviceSet { devices, status });
    }
}

/// Elgato decks in the library's probe order, one entry per path (the
/// library's `present` dict; `0x00B9` is probed twice).
fn present_decks(listed: &[HidDeviceInfo]) -> Vec<(DevicePath, u16, ModelClass)> {
    let mut present: Vec<(DevicePath, u16, ModelClass)> = Vec::new();
    for (pid, class) in PROBE_ORDER {
        for info in listed {
            if info.vendor_id == ELGATO_VENDOR_ID
                && info.product_id == pid
                && !present.iter().any(|(path, _, _)| *path == info.path)
            {
                // clone: the present list owns the enumerated path.
                present.push((info.path.clone(), info.product_id, class));
            }
        }
    }
    present
}

fn operation_name(operation: Operation) -> &'static str {
    match operation {
        Operation::Key => "key",
        Operation::Touch => "touch",
        Operation::Window => "window",
        Operation::Colour => "colour",
        Operation::Brightness => "brightness",
    }
}

/// Reads the key-stream reset, serial, firmware and optional Studio unit
/// information. Returns the firmware failure flag
/// separately: it is counted, not fatal.
struct Description {
    serial: Serial,
    firmware: Option<String>,
    firmware_failed: bool,
    unit_information: Option<Vec<u8>>,
}

fn describe<D: HidDevice>(
    writer: &mut D,
    class: ModelClass,
    product_id: u16,
) -> Result<Description, TransportError> {
    if let Some(report) = framing::reset_key_stream(class) {
        write_report(writer, &report)?;
    }
    let serial = read_string(writer, class.serial_request(product_id))?;
    let (firmware, failed) = match read_string(writer, class.firmware_request()) {
        Ok(text) => (framing::accept_firmware(text), false),
        Err(_) => (None, true),
    };
    let unit_information =
        class
            .unit_information_request()
            .and_then(|request| match read_raw(writer, request) {
                Ok(reply) => Some(reply),
                Err(error) => {
                    tracing::warn!(
                        target: "myxstream_deck_hid::worker",
                        product_id,
                        error = %error,
                        "failed to read Stream Deck Studio unit information"
                    );
                    None
                }
            });
    Ok(Description {
        serial: Serial::new(&serial),
        firmware,
        firmware_failed: failed,
        unit_information,
    })
}

fn read_raw<D: HidDevice>(
    device: &mut D,
    request: crate::model::FeatureRequest,
) -> Result<Vec<u8>, TransportError> {
    let mut buffer = vec![0_u8; request.len];
    if let Some(first) = buffer.first_mut() {
        *first = request.report_id;
    }
    device.get_feature_report(&mut buffer)?;
    Ok(buffer)
}

fn read_string<D: HidDevice>(
    device: &mut D,
    request: crate::model::FeatureRequest,
) -> Result<String, TransportError> {
    // LibUSBHIDAPI on Linux: a zeroed buffer of the requested length with
    // the report id first; the whole buffer is used whatever the count.
    let mut buffer = vec![0_u8; request.len];
    if let Some(first) = buffer.first_mut() {
        *first = request.report_id;
    }
    device.get_feature_report(&mut buffer)?;
    Ok(framing::extract_string(&buffer, request.string_offset))
}

fn write_report<D: HidDevice>(device: &mut D, report: &[u8]) -> Result<(), TransportError> {
    let written = device.write(report)?;
    if written == report.len() {
        Ok(())
    } else {
        Err(TransportError::ShortWrite {
            written,
            expected: report.len(),
        })
    }
}

/// Reset then close; each failure is logged and ignored.
fn close_handle<D: HidDevice>(writer: &mut D, class: ModelClass, path: &DevicePath) {
    if let Some(report) = framing::reset(class)
        && let Err(error) = writer.send_feature_report(&report)
    {
        tracing::warn!(target: "myxstream_deck_hid::worker", %path, %error, "could not reset Stream Deck");
    }
}

/// A dispatch failure: a refused frame or a transport error.
#[derive(Debug, thiserror::Error)]
enum DispatchError {
    #[error(transparent)]
    Framing(#[from] FramingError),
    #[error(transparent)]
    Transport(#[from] TransportError),
}

fn dispatch<D: HidDevice>(
    writer: Option<&mut D>,
    class: ModelClass,
    slot: &SlotKey,
    payload: &Payload,
    scratch: &mut Vec<u8>,
) -> Result<(), DispatchError> {
    let writer = writer.ok_or(TransportError::Closed)?;
    let transfer = match (slot, payload) {
        (SlotKey::Key(_, key), Payload::Key(image)) => {
            let image = image.as_deref().map_or(KeyImage::Blank, KeyImage::Encoded);
            framing::key_transfer(class, *key, image)
        }
        (SlotKey::Touch(_, region), Payload::Touch(image)) => {
            framing::touch_transfer(class, *region, image)
        }
        (SlotKey::Window(_), Payload::Window(image)) => framing::window_transfer(class, image),
        (SlotKey::Colour(_, key), Payload::Colour(rgb)) => {
            let report = framing::fill_touch_key_colour(class, *key, *rgb)?;
            writer.send_feature_report(&report)?;
            return Ok(());
        }
        (SlotKey::Brightness(_), Payload::Brightness(percent)) => {
            // The Pedal has no brightness; the library call is a no-op.
            if let Some(report) = framing::brightness(class, *percent) {
                writer.send_feature_report(&report)?;
            }
            return Ok(());
        }
        // The submitter pairs each slot with its own payload kind.
        _ => return Err(TransportError::Io("mismatched queued command".to_owned()).into()),
    }?;
    transfer.write_reports(scratch, |report| write_report(writer, report))?;
    Ok(())
}

#[cfg(test)]
mod impl_tests;
