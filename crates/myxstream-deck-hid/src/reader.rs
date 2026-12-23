//! One reader thread per open deck.
//!
//! The reader owns its own handle and blocks in a read
//! with a timeout instead of the library's 50 ms idle poll: an
//! input report is delivered as soon as it arrives, and the timeout only
//! bounds how long a stop request waits. Events go to the engine through
//! [`HidEventSink`], which never blocks.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::input::InputDecoder;
use crate::model::ModelClass;
use crate::transport::HidDevice;
use crate::worker::{HidEvent, HidEventSink, Serial, Shared};

/// A running reader and the flag that stops it.
#[derive(Debug)]
pub(crate) struct ReaderHandle {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ReaderHandle {
    /// Asks the reader to stop after its current read.
    pub(crate) fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    /// Stops the reader and waits for it (at most one read timeout).
    pub(crate) fn join(mut self) {
        self.request_stop();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("Stream Deck reader thread panicked");
        }
    }
}

/// Everything a reader needs, moved onto its thread.
pub(crate) struct ReaderTask<D> {
    pub(crate) device: D,
    pub(crate) class: ModelClass,
    pub(crate) serial: Serial,
    pub(crate) generation: u64,
    pub(crate) timeout: Duration,
    pub(crate) sink: Arc<dyn HidEventSink>,
    pub(crate) shared: Arc<Shared>,
}

/// Starts a reader thread. A spawn failure is reported to the worker like a
/// read failure, so the deck is closed at the next discovery pass.
pub(crate) fn spawn<D: HidDevice>(task: ReaderTask<D>) -> ReaderHandle {
    let stop = Arc::new(AtomicBool::new(false));
    // clone: the reader thread polls the same stop flag the worker sets.
    let thread_stop = Arc::clone(&stop);
    // clone: the worker keeps the shared state to report a spawn failure.
    let shared = Arc::clone(&task.shared);
    // clone: the failure report names the deck after `task` has moved.
    let serial = task.serial.clone();
    let generation = task.generation;
    let spawned = std::thread::Builder::new()
        .name("myxstream-hidrd".to_owned())
        .spawn(move || run(task, &thread_stop));
    let thread = match spawned {
        Ok(thread) => Some(thread),
        Err(error) => {
            tracing::warn!(%error, "could not start a Stream Deck reader thread");
            shared.reader_start_failed(serial, generation);
            None
        }
    };
    ReaderHandle { stop, thread }
}

fn run<D: HidDevice>(mut task: ReaderTask<D>, stop: &AtomicBool) {
    let mut decoder = InputDecoder::new(task.class);
    let mut buffer = vec![0_u8; task.class.input_report_len()];
    while !stop.load(Ordering::Acquire) {
        buffer.fill(0);
        match task.device.read_timeout(&mut buffer, task.timeout) {
            Ok(0) => {}
            Ok(read) => {
                let raw = buffer.get(..read).unwrap_or(&buffer);
                let outcome = decoder.decode(raw, |event| {
                    task.sink.deliver(HidEvent::Input {
                        // clone: every event names its deck.
                        serial: task.serial.clone(),
                        generation: task.generation,
                        event,
                    });
                });
                if let Err(reason) = outcome {
                    tracing::trace!(?reason, "Stream Deck input report ignored");
                }
            }
            Err(error) => {
                // A transport error stops the reader and closes the
                // device. The next discovery pass classifies it as an
                // expected disconnect when the path has disappeared.
                task.shared
                    .reader_failed(task.serial, task.generation, error.to_string());
                return;
            }
        }
    }
}
