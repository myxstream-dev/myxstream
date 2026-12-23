//! The runtime liveness watchdog.
//!
//! A named std thread keeps one no-op probe task outstanding on the tokio
//! runtime. When every worker is blocked the probe cannot run, and this is
//! the only part of audiod that can still say so: one `error` line when a
//! probe is 5 s late, one `warn` line when it finally runs, nothing between.

use std::io;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tokio::runtime::Handle;

const THREAD_NAME: &str = "myx-rt-watchdog";
/// The probe cadence and the stall bound.
const PERIOD: Duration = Duration::from_secs(5);

/// What the watchdog reports.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Report {
    /// The outstanding probe has not run `stalled` after it was spawned.
    Stalled { stalled: Duration },
    /// The outstanding probe ran `stalled` after it was spawned.
    Recovered { stalled: Duration },
}

/// One channel carries both inputs, so the thread waits on a single
/// receiver. It holds at most one `Ran` (one probe is outstanding) and one
/// `Stop`.
#[derive(Debug)]
enum Message {
    Ran(u64),
    Stop,
}

/// The running watchdog. Dropping it stops the thread at once and joins it.
#[derive(Debug)]
pub(crate) struct Watchdog {
    messages: mpsc::Sender<Message>,
    thread: Option<JoinHandle<()>>,
}

impl Watchdog {
    /// Starts the product watchdog on `runtime`.
    ///
    /// # Errors
    ///
    /// Returns the error of spawning the thread.
    pub(crate) fn start(runtime: Handle) -> io::Result<Self> {
        Self::start_with(runtime, PERIOD, log)
    }

    fn start_with(
        runtime: Handle,
        period: Duration,
        report: impl FnMut(Report) + Send + 'static,
    ) -> io::Result<Self> {
        let (messages, inbox) = mpsc::channel();
        let probes = messages.clone(); // clone: probe tasks report on the watchdog's own channel.
        let thread = std::thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || watch(&runtime, &probes, &inbox, period, report))?;
        Ok(Self {
            messages,
            thread: Some(thread),
        })
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        let _sent = self.messages.send(Message::Stop);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the runtime watchdog thread panicked");
        }
    }
}

fn watch(
    runtime: &Handle,
    probes: &mpsc::Sender<Message>,
    inbox: &mpsc::Receiver<Message>,
    period: Duration,
    mut report: impl FnMut(Report),
) {
    let mut sequence = 0_u64;
    loop {
        sequence = sequence.wrapping_add(1);
        let expected = sequence;
        let reply = probes.clone(); // clone: the probe task owns its reply handle.
        let spawned = Instant::now();
        let probe = runtime.spawn(async move {
            let _sent = reply.send(Message::Ran(expected));
        });
        let mut stalled = false;
        loop {
            match inbox.recv_timeout(period) {
                Ok(Message::Ran(ran)) if ran == expected => break,
                Ok(Message::Ran(_)) => {}
                Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => {
                    probe.abort();
                    return;
                }
                Err(RecvTimeoutError::Timeout) => {
                    if !stalled {
                        stalled = true;
                        report(Report::Stalled {
                            stalled: spawned.elapsed(),
                        });
                    }
                }
            }
        }
        if stalled {
            report(Report::Recovered {
                stalled: spawned.elapsed(),
            });
        }
        let next = spawned + period;
        loop {
            let now = Instant::now();
            if now >= next {
                break;
            }
            match inbox.recv_timeout(next - now) {
                Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Message::Ran(_)) | Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn log(report: Report) {
    match report {
        Report::Stalled { stalled } => tracing::error!(
            stalled_ms = millis(stalled),
            "audiod runtime unresponsive: a no-op task has not run"
        ),
        Report::Recovered { stalled } => tracing::warn!(
            stalled_ms = millis(stalled),
            "audiod runtime responsive again"
        ),
    }
}

#[cfg(test)]
mod tests;
