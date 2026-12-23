//! The external-program seam (binaries are resolved by `$PATH` lookup
//! at use; a missing binary is an error, never a degraded
//! mode).
//!
//! Every program this crate runs (`pipewire`, `pw-loopback`, `wpctl`,
//! `pw-play`) is resolved here, on the search path this value was built
//! with, and nowhere else. audiod's `main` passes its own `PATH`
//! ([`Programs::from_env`]); tests pass a directory of fake programs, so a
//! test can never reach a real `PipeWire` tool, and there is no fallback.

use std::ffi::OsString;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use myxstream_mixer::Error;
use tokio::io::AsyncReadExt as _;
use tokio::process::Command;

/// The most stdout read from a short-lived tool; `wpctl` prints one line.
const MAX_OUTPUT: u64 = 64 * 1024;

/// Where external programs are found.
#[derive(Clone, Debug)]
pub struct Programs {
    search_path: OsString,
}

impl Programs {
    /// Resolve programs on `search_path`, a `PATH`-style list of directories.
    /// Empty entries (the current directory) are ignored.
    #[must_use]
    pub fn new(search_path: impl Into<OsString>) -> Self {
        Self {
            search_path: search_path.into(),
        }
    }

    /// The process's own `PATH`. Only audiod's product `main` uses this.
    #[must_use]
    pub fn from_env() -> Self {
        Self::new(std::env::var_os("PATH").unwrap_or_default())
    }

    /// Whether `name` resolves to an executable regular file on this
    /// instance's captured search path. The audiod prerequisite gate uses
    /// this pure lookup; it never starts the candidate.
    #[must_use]
    pub fn is_available(&self, name: &str) -> bool {
        self.resolve(name).is_ok()
    }

    /// The first executable regular file named `name` on the search path.
    pub(crate) fn resolve(&self, name: &str) -> Result<PathBuf, Error> {
        std::env::split_paths(&self.search_path)
            .filter(|directory| !directory.as_os_str().is_empty())
            .map(|directory| directory.join(name))
            .find(|candidate| {
                std::fs::metadata(candidate).is_ok_and(|metadata| {
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                })
            })
            .ok_or_else(|| Error::Backend(format!("required program '{name}' not found on PATH")))
    }

    /// A command for `name` with every standard stream on `/dev/null`,
    /// killed if its handle is dropped while it still runs.
    pub(crate) fn command(&self, name: &str) -> Result<Command, Error> {
        let mut command = Command::new(self.resolve(name)?);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        Ok(command)
    }
}

/// A short-lived tool that ran to completion.
#[derive(Debug)]
pub(crate) struct Finished {
    pub(crate) status: ExitStatus,
    /// Captured stdout (at most 64 KiB), empty unless captured.
    pub(crate) stdout: Vec<u8>,
}

/// Why a short-lived tool did not finish.
#[derive(Debug)]
pub(crate) enum RunFailure {
    /// It could not be started.
    Spawn(io::Error),
    /// It did not finish within its bound and was killed.
    TimedOut,
    /// Waiting for it or reading its output failed.
    Io(io::Error),
}

/// Run `command` to completion within `limit`, capturing stdout when asked.
/// On timeout the child (this function's own) is killed and reaped.
pub(crate) async fn run(
    mut command: Command,
    capture: bool,
    limit: Duration,
) -> Result<Finished, RunFailure> {
    if capture {
        command.stdout(Stdio::piped());
    }
    let mut child = command.spawn().map_err(RunFailure::Spawn)?;
    let stdout = child.stdout.take();
    let read = async move {
        let mut buffer = Vec::new();
        if let Some(stdout) = stdout {
            stdout.take(MAX_OUTPUT).read_to_end(&mut buffer).await?;
        }
        Ok::<_, io::Error>(buffer)
    };
    let finished = tokio::time::timeout(limit, async {
        let (status, output) = tokio::join!(child.wait(), read);
        Ok::<_, io::Error>(Finished {
            status: status?,
            stdout: output?,
        })
    })
    .await;
    match finished {
        Ok(result) => result.map_err(RunFailure::Io),
        Err(_elapsed) => {
            if let Err(error) = child.start_kill() {
                tracing::debug!(%error, "SIGKILL failed for a timed-out tool");
            }
            // Reap it, bounded; a dropped handle would be reaped by tokio.
            let _reaped = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
            Err(RunFailure::TimedOut)
        }
    }
}
