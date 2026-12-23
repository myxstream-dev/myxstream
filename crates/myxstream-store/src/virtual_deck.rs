//! Process-independent virtual-deck discovery shared by deckd, the CLI and
//! the GUI.

use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::StoreError;
use crate::locks::{InstanceHolder, probe_instance};

/// The rig-only process-launch override.
pub const LAUNCH_OVERRIDE: &str = "MYXSTREAM_VIRTUAL_DECK_LAUNCH";
/// The value which selects direct child-process launch.
pub const LAUNCH_SPAWN: &str = "spawn";
/// How long a toggle waits for the running surface to answer `show-here`.
pub const SHOW_HERE_TIMEOUT: Duration = Duration::from_millis(500);
/// The request made before a visible toggle hides a surface.
pub const SHOW_HERE_REQUEST: &[u8] = b"show-here\n";
/// The answer when the surface moved onto the current workspace.
pub const SHOWN_HERE_REPLY: &[u8] = b"shown-here\n";

/// The load-state decision shared by all virtual-deck lifecycle callers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UnitLoadState {
    /// The packaged template is installed.
    Loaded,
    /// The packaged template is absent, so a direct spawn may be used.
    NotFound,
    /// The template exists but systemd refuses it, for example `masked`.
    Blocked(String),
    /// The user manager could not provide a trustworthy load state.
    Unavailable(String),
}

/// The packaged template unit for `device_id`.
#[must_use]
pub fn unit_name(device_id: &str) -> String {
    format!("myxstream-virtual-deck@{device_id}.service")
}

/// Applies the load-state rule to one `systemctl show` result.
#[must_use]
pub fn unit_load_state(success: bool, stdout: &str, stderr: &str) -> UnitLoadState {
    if !success {
        let detail = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        return UnitLoadState::Unavailable(if detail.is_empty() {
            String::from("could not inspect the virtual deck service")
        } else {
            detail.to_owned()
        });
    }
    let load = stdout
        .lines()
        .find_map(|line| line.strip_prefix("LoadState="));
    match load {
        Some("loaded") => UnitLoadState::Loaded,
        Some("not-found") => UnitLoadState::NotFound,
        Some(state) => UnitLoadState::Blocked(format!("the virtual deck unit is {state}")),
        None => UnitLoadState::Unavailable(String::from(
            "the systemd user manager reported no load state",
        )),
    }
}

/// Runtime paths and instance probe for one on-screen surface.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Surface {
    lock: PathBuf,
    socket: PathBuf,
}

impl Surface {
    /// Derives the lock and request socket below a resolved runtime root.
    #[must_use]
    pub fn new(runtime_dir: &Path, device_id: &str) -> Self {
        Self {
            lock: runtime_dir.join(format!("myxstream-virtual-deck-{device_id}.lock")),
            socket: runtime_dir.join(format!("myxstream-virtual-deck-{device_id}.sock")),
        }
    }

    /// The instance-lock path held by the surface process.
    #[must_use]
    pub fn lock_path(&self) -> &Path {
        &self.lock
    }

    /// The request-socket path served by the surface process.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket
    }

    /// Probes the authoritative surface instance lock.
    ///
    /// # Errors
    ///
    /// Returns the lock probe's filesystem error.
    pub fn holder(&self) -> Result<InstanceHolder, StoreError> {
        probe_instance(&self.lock)
    }

    /// Whether a process currently holds the authoritative instance lock.
    ///
    /// # Errors
    ///
    /// Returns the lock probe's filesystem error.
    pub fn is_running(&self) -> Result<bool, StoreError> {
        self.holder()
            .map(|holder| matches!(holder, InstanceHolder::Held(_)))
    }

    /// Asks a running visible surface to show itself on the current
    /// workspace. Any missing, slow or different response is `false`.
    #[must_use]
    pub fn show_here(&self) -> bool {
        let asked = (|| {
            let mut stream = UnixStream::connect(&self.socket)?;
            stream.set_read_timeout(Some(SHOW_HERE_TIMEOUT))?;
            stream.set_write_timeout(Some(SHOW_HERE_TIMEOUT))?;
            stream.write_all(SHOW_HERE_REQUEST)?;
            let mut reply = Vec::new();
            stream
                .take(u64::try_from(SHOWN_HERE_REPLY.len()).unwrap_or(u64::MAX) + 1)
                .read_to_end(&mut reply)?;
            Ok::<_, std::io::Error>(reply)
        })();
        asked.is_ok_and(|reply| reply == SHOWN_HERE_REPLY)
    }
}

#[cfg(test)]
mod tests;
