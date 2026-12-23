//! Running the daemon programs in their offline tool mode.
//!
//! - **Location:** `<dir>/<program>`, `<dir>` being the parent of the CLI's
//!   own executable (`current_exe()`, i.e. `/proc/self/exe`). Never `PATH`,
//!   an environment variable or a configuration file. No regular executable
//!   file there is *not installed*; a failing `current_exe()` is a program
//!   that *could not be started*.
//! - **Process:** argv as given (validated store names and ids after `--`),
//!   no shell; stdin `/dev/null`; environment and working directory
//!   inherited unchanged; its own process group, so `SIGKILL` on timeout or
//!   interruption reaches its descendants in that group.
//! - **Capture:** stdout up to 16 MiB (more is an invalid report); stderr up
//!   to 64 KiB (the rest drained and discarded). Under `--debug` the captured
//!   bytes are copied to the terminal; `cli.log` records only their byte count
//!   and truncation state, never the captured content.

use std::io::Read;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use myxstream_ipc::client::Daemon;
use myxstream_ipc::config_tool::ToolComponent;
use rustix::process::Pid;
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::oneshot;

use crate::errors::CliError;
use crate::output::terminal;

/// The timeout of one tool run.
const TOOL_TIMEOUT: Duration = Duration::from_secs(60);
const STDOUT_CAP: usize = 16 * 1024 * 1024;
const STDERR_CAP: usize = 64 * 1024;
const POLL: Duration = Duration::from_millis(10);
/// The logger of the captured tool stderr.
const TOOL_LOG_TARGET: &str = "myxstream.cli.config";

/// One daemon program.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::commands::surfaces) enum Program {
    /// `myxstream-audiod`.
    Audio,
    /// `myxstream-deckd`.
    Deck,
}

impl Program {
    /// The executable name, which is also the unit name.
    pub(in crate::commands::surfaces) const fn name(self) -> &'static str {
        match self {
            Self::Audio => "myxstream-audiod",
            Self::Deck => "myxstream-deckd",
        }
    }

    /// The report component.
    pub(super) const fn component(self) -> ToolComponent {
        match self {
            Self::Audio => ToolComponent::Audio,
            Self::Deck => ToolComponent::Deck,
        }
    }

    /// The daemon's socket.
    pub(super) const fn daemon(self) -> Daemon {
        match self {
            Self::Audio => Daemon::Audio,
            Self::Deck => Daemon::Deck,
        }
    }

    /// `audio` / `deck` (`<d>` of the messages).
    pub(super) const fn word(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Deck => "deck",
        }
    }

    /// `Audio Desk` / `Control Desk`.
    pub(in crate::commands::surfaces) const fn title(self) -> &'static str {
        match self {
            Self::Audio => "Audio Desk",
            Self::Deck => "Control Desk",
        }
    }
}

/// Where a program is.
#[derive(Debug)]
pub(super) enum Located {
    Found(PathBuf),
    NotInstalled,
    /// `current_exe()` failed: the program could not be started.
    Unknown,
}

/// Locates `program` next to this executable.
pub(super) fn locate(program: Program) -> Located {
    let Some(directory) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    else {
        return Located::Unknown;
    };
    let path = directory.join(program.name());
    let executable = std::fs::metadata(&path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0);
    if executable {
        Located::Found(path)
    } else {
        Located::NotInstalled
    }
}

/// Why a run produced no usable stdout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RunFailure {
    /// It could not be started.
    Start,
    /// It ran past the timeout and was killed.
    Timeout,
    /// The run was interrupted, the tool exited unsuccessfully, or stdout exceeded 16 MiB.
    Invalid,
    /// The dynamic loader reported a missing shared library and exited 127.
    MissingSharedLibrary,
    /// The deck image encoder's versioned `TurboJPEG` library is missing.
    MissingTurboJpeg,
}

/// Runs the tool jobs concurrently (`config check` runs two, a restore one)
/// and returns each run's result in order. While they run, SIGINT and
/// SIGTERM kill every started tool's process group and end the CLI with
/// status 130.
///
/// # Errors
///
/// A blocking task that could not complete (a defect).
pub(super) async fn run_tools(
    jobs: Vec<(PathBuf, Vec<String>)>,
) -> Result<Vec<Result<Vec<u8>, RunFailure>>, CliError> {
    // Listen before admitting any tool launches.
    let mut interrupt = signal(SignalKind::interrupt()).ok();
    let mut terminate = signal(SignalKind::terminate()).ok();
    let signal = async {
        tokio::select! {
            () = received(&mut interrupt) => {},
            () = received(&mut terminate) => {},
        }
    };
    match supervise(jobs, signal).await {
        Some(results) => results,
        None => std::process::exit(130),
    }
}

async fn supervise(
    jobs: Vec<(PathBuf, Vec<String>)>,
    signal: impl Future<Output = ()>,
) -> Option<Result<Vec<Result<Vec<u8>, RunFailure>>, CliError>> {
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut cleanup = Vec::new();
    let all = async {
        let mut handles = Vec::new();
        for (path, args) in jobs {
            let (cleaned, done) = oneshot::channel();
            cleanup.push(done);
            // clone: each worker checks for cancellation through cleanup.
            let cancelled = Arc::clone(&cancelled);
            handles.push(tokio::task::spawn_blocking(move || {
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                run(&path, &args, TOOL_TIMEOUT, Some((&cancelled, cleaned)))
            }));
        }
        let mut results = Vec::new();
        for handle in handles {
            results.push(
                handle
                    .await
                    .map_err(|error| CliError::Internal(format!("a tool task failed: {error}"))),
            );
        }
        results.into_iter().collect()
    };
    let result = tokio::select! {
        biased;
        () = signal => None,
        results = all => Some(results),
    };
    if result.is_none() {
        cancelled.store(true, Ordering::Relaxed);
        // An escaped descendant can keep a pipe open after child cleanup.
        for done in cleanup {
            let _ = done.await;
        }
    }
    result
}

/// Resolves when `signal` arrives; never when it could not be registered.
async fn received(signal: &mut Option<Signal>) {
    if let Some(signal) = signal
        && signal.recv().await.is_some()
    {
        return;
    }
    std::future::pending::<()>().await;
}

/// Runs `path args…` and returns its stdout when it exited 0 within
/// `timeout`. On exit, timeout or cancellation the whole process group is
/// killed. The worker reports child cleanup before waiting for pipe readers.
/// Blocks; [`run_tools`] calls it through `spawn_blocking`.
///
/// # Errors
///
/// [`RunFailure`].
pub(super) fn run(
    path: &Path,
    args: &[&str],
    timeout: Duration,
    supervision: Option<(&AtomicBool, oneshot::Sender<()>)>,
) -> Result<Vec<u8>, RunFailure> {
    run_with_clock(path, args, timeout, supervision, SystemRunClock::new)
}

trait RunClock {
    fn elapsed(&self) -> Duration;
    fn wait(&self, duration: Duration);
}

struct SystemRunClock(Instant);

impl SystemRunClock {
    fn new() -> Self {
        Self(Instant::now())
    }
}

impl RunClock for SystemRunClock {
    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }

    fn wait(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

fn run_with_clock<C: RunClock>(
    path: &Path,
    args: &[&str],
    timeout: Duration,
    supervision: Option<(&AtomicBool, oneshot::Sender<()>)>,
    clock: impl FnOnce() -> C,
) -> Result<Vec<u8>, RunFailure> {
    let (cancelled, cleaned) = supervision.unzip();
    let interrupted = || cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed));
    if interrupted() {
        return Err(RunFailure::Invalid);
    }
    let mut child = Command::new(path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|_| RunFailure::Start)?;
    let group = Pid::from_child(&child);
    #[cfg(test)]
    tests::pause_after_spawn(path, group);
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let clock = clock();
    let (status, (out, out_overflow), (err, err_overflow)) = std::thread::scope(|scope| {
        let out = scope.spawn(move || capped(stdout, STDOUT_CAP));
        let err = scope.spawn(move || capped(stderr, STDERR_CAP));
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    // The group outlives a reaped leader while members remain,
                    // so its id cannot be reused yet.
                    kill_group(group);
                    break Some(status);
                }
                Ok(None) if !interrupted() && clock.elapsed() < timeout => clock.wait(POLL),
                Ok(None) | Err(_) => {
                    kill_group(group);
                    let _ = child.wait();
                    break None;
                }
            }
        };
        if let Some(cleaned) = cleaned {
            let _ = cleaned.send(());
        }
        (
            status,
            out.join().unwrap_or_default(),
            err.join().unwrap_or_default(),
        )
    });
    if interrupted() {
        return Err(RunFailure::Invalid);
    }
    if !err.is_empty() {
        if tracing::enabled!(target: TOOL_LOG_TARGET, tracing::Level::DEBUG) {
            terminal::stderr_text(&err);
        }
        tracing::debug!(
            target: TOOL_LOG_TARGET,
            program = path.file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("daemon tool"),
            bytes = err.len(),
            truncated = err_overflow,
            "offline tool wrote to stderr"
        );
    }
    match status {
        None => Err(RunFailure::Timeout),
        Some(status) if status.success() && !out_overflow => Ok(out),
        Some(status)
            if status.code() == Some(127)
                && out.is_empty()
                && String::from_utf8_lossy(&err)
                    .contains("error while loading shared libraries")
                && String::from_utf8_lossy(&err).contains("libhidapi-hidraw") =>
        {
            Err(RunFailure::MissingSharedLibrary)
        }
        Some(status)
            if status.code() == Some(127)
                && out.is_empty()
                && String::from_utf8_lossy(&err)
                    .contains("error while loading shared libraries")
                && String::from_utf8_lossy(&err).contains("libturbojpeg.so.0") =>
        {
            Err(RunFailure::MissingTurboJpeg)
        }
        Some(_) => Err(RunFailure::Invalid),
    }
}

/// `SIGKILL` to a tool's process group (the tool leads its own group).
fn kill_group(group: Pid) {
    let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
}

/// Reads `reader` to the end, keeping the first `cap` bytes; whether more
/// arrived.
fn capped(reader: Option<impl Read>, cap: usize) -> (Vec<u8>, bool) {
    let Some(mut reader) = reader else {
        return (Vec::new(), false);
    };
    let mut kept = Vec::new();
    let mut overflow = false;
    let mut buffer = vec![0_u8; 16 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let chunk = buffer.get(..read).unwrap_or_default();
                let room = cap.saturating_sub(kept.len());
                if chunk.len() > room {
                    overflow = true;
                }
                kept.extend_from_slice(chunk.get(..room.min(chunk.len())).unwrap_or_default());
            }
        }
    }
    (kept, overflow)
}

#[cfg(test)]
mod tests;
