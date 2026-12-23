//! The Property Inspector helper launch seam.
//!
//! The GUI starts the verified helper directly and gives it one end of a
//! close-on-exec Unix socket pair as fd 0. Its environment is
//! cleared to [`ENV_ALLOWLIST`] and the platform renderer setting. Session
//! data travels only over the inherited socket.
//!
//! **The helper**: the
//! build-time libexec directory (`myxstream_core::install_paths::LIBEXECDIR`)
//! first, then beside the GUI's own executable (development `target/`
//! builds). Never `PATH`. A candidate counts only if it is a regular file
//! (not a symlink), executable, owned by root or this user, and neither
//! group- nor world-writable.
//!
//! An invalid executable or a spawn failure yields the editor's unavailable
//! state. Tests replace the launcher seam.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use myxstream_core::install_paths::LIBEXECDIR;
use rustix::net::{AddressFamily, SocketFlags, SocketType};

/// The helper's program name in the libexec directory, or beside the GUI.
pub const HELPER_PROGRAM: &str = "myxstream-inspector";

/// The only variables the helper inherits: display and session access, locale, the XDG roots it derives its
/// installed plugin directory from, `PATH` and logging. Everything else, including
/// `WEBKIT_INSPECTOR_*`, `WEBKIT_DISABLE_SANDBOX_*`, `GTK_MODULES`,
/// `GIO_EXTRA_MODULES` and `LD_PRELOAD`, is dropped.
pub const ENV_ALLOWLIST: [&str; 24] = [
    "DBUS_SESSION_BUS_ADDRESS",
    "DISPLAY",
    "GDK_BACKEND",
    "GDK_DPI_SCALE",
    "GDK_SCALE",
    "HOME",
    "JOURNAL_STREAM",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "PATH",
    "RUST_LOG",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_DIRS",
    "XDG_CONFIG_HOME",
    "XDG_CURRENT_DESKTOP",
    "XDG_DATA_DIRS",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
    "XDG_STATE_HOME",
];

/// The one platform-selectable helper environment setting. Keeping the
/// spelling here makes the launcher's cleared environment an explicit closed
/// allow-list; callers cannot add arbitrary variables.
pub const DISABLE_DMABUF_RENDERER_ENV: (&str, &str) = ("WEBKIT_DISABLE_DMABUF_RENDERER", "1");

/// Platform-selected additions to the helper's otherwise fixed environment.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HelperEnvironment {
    disable_dmabuf_renderer: bool,
}

impl HelperEnvironment {
    /// Avoid `WebKitGTK`'s DMA-BUF renderer on a desktop whose explicit-sync
    /// path is incompatible with it.
    #[must_use]
    pub const fn disable_dmabuf_renderer() -> Self {
        Self {
            disable_dmabuf_renderer: true,
        }
    }
}

/// How long a helper whose channel closed may take to exit before it is
/// killed.
pub const EXIT_GRACE: Duration = Duration::from_secs(1);

/// One launched helper and the GUI's end of its channel.
pub struct LaunchedHelper {
    pub stream: std::os::unix::net::UnixStream,
    pub process: Box<dyn HelperProcess>,
}

impl fmt::Debug for LaunchedHelper {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LaunchedHelper")
            .finish_non_exhaustive()
    }
}

/// The launched process, as the session needs it.
pub trait HelperProcess: fmt::Debug + Send {
    /// Process identity for placement of this helper only.
    fn pid(&self) -> u32;

    /// Blocking: waits up to `grace` for the process to exit (its channel
    /// is closed by then, so the helper is quitting), kills it otherwise,
    /// and reaps it.
    ///
    /// # Errors
    ///
    /// The process could not be waited for or signalled.
    fn finish(&mut self, grace: Duration) -> io::Result<ExitStatus>;
}

/// Why the helper could not be launched.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum HelperLaunchError {
    #[error("no trusted Property Inspector helper is installed")]
    Missing,
    #[error(transparent)]
    Start(#[from] io::Error),
}

/// Starts one helper. Blocking (the session runs it on the blocking pool).
pub trait HelperLauncher: fmt::Debug + Send + Sync {
    /// # Errors
    ///
    /// No executable qualified, or the socket pair or process could not be created.
    fn launch(&self) -> Result<LaunchedHelper, HelperLaunchError>;
}

/// The product launcher: its candidate helper paths, in order.
#[derive(Clone, Debug)]
pub struct DirectHelperLauncher {
    candidates: Vec<PathBuf>,
    environment: HelperEnvironment,
}

impl DirectHelperLauncher {
    /// The installed helper, then the one beside this executable.
    ///
    /// Adds the current executable's directory to [`helper_candidates`].
    /// Tests supply a launcher seam.
    #[must_use]
    pub fn system(environment: HelperEnvironment) -> Self {
        let beside = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        Self {
            candidates: helper_candidates(Path::new(LIBEXECDIR), beside.as_deref()),
            environment,
        }
    }
}

/// The headless seam: every launch fails, so the editor shows the
/// unavailable state (fail-secure).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoHelperLauncher;

impl HelperLauncher for NoHelperLauncher {
    fn launch(&self) -> Result<LaunchedHelper, HelperLaunchError> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no Property Inspector helper on this platform",
        )
        .into())
    }
}

impl HelperLauncher for DirectHelperLauncher {
    fn launch(&self) -> Result<LaunchedHelper, HelperLaunchError> {
        let program = trusted_helper(&self.candidates, rustix::process::getuid().as_raw())
            .map_err(|_| HelperLaunchError::Missing)?;
        let (gui, child): (OwnedFd, OwnedFd) = rustix::net::socketpair(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .map_err(io::Error::from)?;
        let mut command = helper_command(&program, self.environment, |name| std::env::var_os(name));
        // `Stdio::from` makes the child's fd 0 a duplicate without
        // `CLOEXEC`; the parent's copy closes when `command` drops.
        command.stdin(Stdio::from(child));
        let process = command.spawn()?;
        drop(command);
        let stream = std::os::unix::net::UnixStream::from(gui);
        stream.set_nonblocking(true)?;
        Ok(LaunchedHelper {
            stream,
            process: Box::new(ChildProcess(process)),
        })
    }
}

#[derive(Debug)]
struct ChildProcess(Child);

impl HelperProcess for ChildProcess {
    fn pid(&self) -> u32 {
        self.0.id()
    }

    fn finish(&mut self, grace: Duration) -> io::Result<ExitStatus> {
        let deadline = Instant::now() + grace;
        loop {
            if let Some(status) = self.0.try_wait()? {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // Our own child only.
        self.0.kill()?;
        self.0.wait()
    }
}

/// Where the helper may be, in order: the libexec directory, then beside
/// the GUI's executable. Relative directories are dropped; there is no
/// `PATH` entry.
#[must_use]
pub fn helper_candidates(libexec: &Path, beside: Option<&Path>) -> Vec<PathBuf> {
    [Some(libexec), beside]
        .into_iter()
        .flatten()
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(HELPER_PROGRAM))
        .collect()
}

/// The first candidate that is a trusted executable for user `uid`: an
/// absolute path to a regular file (not a symlink) that [`trusted_mode`]
/// accepts.
///
/// # Errors
///
/// `NotFound` when no candidate qualifies (the unavailable state).
pub fn trusted_helper(candidates: &[PathBuf], uid: u32) -> io::Result<PathBuf> {
    candidates
        .iter()
        .find(|path| {
            path.is_absolute()
                && std::fs::symlink_metadata(path).is_ok_and(|meta| {
                    meta.file_type().is_file() && trusted_mode(meta.uid(), meta.mode(), uid)
                })
        })
        .cloned() // clone: the caller owns the chosen path.
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "no trusted Property Inspector helper is installed",
            )
        })
}

/// Executable, owned by root or `uid`, and neither group- nor
/// world-writable (a helper another user could replace is never started).
#[must_use]
pub const fn trusted_mode(owner: u32, mode: u32, uid: u32) -> bool {
    (owner == 0 || owner == uid) && mode & 0o111 != 0 && mode & 0o022 == 0
}

/// The direct command for `program` with the restricted helper environment.
#[must_use]
pub fn helper_command(
    program: &Path,
    environment: HelperEnvironment,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> Command {
    let mut command = Command::new(program);
    command.stdout(Stdio::null()).env_clear();
    for name in ENV_ALLOWLIST {
        if let Some(value) = lookup(name) {
            command.env(name, value);
        }
    }
    if environment.disable_dmabuf_renderer {
        let (name, value) = DISABLE_DMABUF_RENDERER_ENV;
        command.env(name, value);
    }
    command
}

#[cfg(test)]
#[path = "inspector_test.rs"]
mod tests;
