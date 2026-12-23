//! Desktop operations used by the virtual-deck Settings surface, the
//! per-device surface instance lock, and the workspaces a floating surface
//! follows.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use myxstream_ipc::dto::deck::common::DeviceId;
use myxstream_store::StoreError;
use myxstream_store::locks::InstanceLock;

/// A status observation answers within five seconds.
pub const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
/// A start (with its verification) answers within
/// five seconds; the screen then shows an inline "timed out" error.
pub const START_TIMEOUT: Duration = Duration::from_secs(5);
/// The exit status of a second surface for a device that already has one,
/// the daemons' "already running" status.
pub const SURFACE_ALREADY_RUNNING_EXIT: u8 = 4;

/// Attempts a starting surface makes before it concludes that another
/// surface holds its lock. A status probe holds the lock for the length of
/// two system calls, so a short retry keeps a probe that lands on the
/// surface's start from being mistaken for a running surface.
const LOCK_ATTEMPTS: u32 = 5;
const LOCK_RETRY: Duration = Duration::from_millis(20);

/// The observed state of one on-screen virtual-deck surface.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SurfaceStatus {
    /// The desktop could not inspect the surface.
    Unavailable(String),
    /// No surface process is running.
    Stopped,
    /// A surface process is running: the pid it recorded, when known.
    Running { pid: Option<u32> },
}

impl SurfaceStatus {
    /// Whether a surface process is running.
    #[must_use]
    pub const fn is_running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }
}

/// Desktop-owned virtual-deck integration. Every potentially blocking call
/// is invoked on iced's blocking pool by the screen, through [`observe`] and
/// [`launch`].
pub trait VirtualDeckDesktop: fmt::Debug + Send + Sync {
    /// The user-owned desktop bind for `device_id`.
    fn bind(&self, device_id: &str) -> String;

    /// Guidance displayed above [`VirtualDeckDesktop::bind`].
    fn bind_help(&self) -> &'static str;

    /// Observes the surface for `device_id` without changing it.
    fn status(&self, device_id: &str) -> SurfaceStatus;

    /// Starts a surface for `device_id`. This is idempotent. The packaged
    /// unit is preferred, with the GUI child-process fallback.
    ///
    /// # Errors
    ///
    /// The desktop could not start the surface, or it did not come up.
    fn start(&self, device_id: &str) -> Result<SurfaceStatus, String>;

    /// Follows which workspace each output shows, so that a floating
    /// surface is drawn only on its stored workspace. `sink` receives an
    /// observation now and after every change.
    /// `None` when this desktop has no workspaces to follow; every surface
    /// then shows on every workspace of its output.
    fn follow_workspaces(&self, sink: WorkspaceSink) -> Option<WorkspaceFollower> {
        let _ = sink;
        None
    }

    /// The connected outputs and their workspaces, for the virtual deck's
    /// Monitor and Workspace fields: read only, in the desktop's order. Empty when the desktop cannot say.
    ///
    /// This blocks: the desktop is asked over its sockets, up to three
    /// bounded requests. Call it off the UI thread, on iced's blocking pool
    /// (a `Task` running `tokio::task::spawn_blocking`), as every other
    /// call of this trait is.
    fn outputs(&self) -> Vec<DesktopOutput> {
        Vec::new()
    }
}

/// One connected output as the desktop reports it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DesktopOutput {
    /// The output name (`wl_output.name`), the value `virtual.monitor` stores.
    pub name: String,
    /// Logical width in pixels.
    pub width: u32,
    /// Logical height in pixels.
    pub height: u32,
    /// The output's workspaces by name, in the desktop's order; the value
    /// `virtual.workspace` stores.
    pub workspaces: Vec<String>,
    /// The workspace the output shows now.
    pub active_workspace: Option<String>,
    /// Whether the myXstream window is on this output.
    pub has_app_window: bool,
}

/// The workspace each output shows: output name (`wl_output.name`) to the
/// desktop's own stable key for the workspace.
pub type ActiveWorkspaces = BTreeMap<String, String>;

/// One observation of the desktop's workspaces.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorkspaceReport {
    /// The workspace each output shows.
    pub shown: ActiveWorkspaces,
    /// The output the user is on, where `show-here` puts a deck, when the
    /// desktop names one.
    pub focused: Option<String>,
}

/// What a [`WorkspaceSink`] did with an observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SinkStatus {
    /// The surface took it.
    Taken,
    /// The surface's bounded queue is full: offer the latest observation
    /// again later.
    Busy,
    /// The surface has gone: stop following.
    Closed,
}

/// Where a workspace follower delivers its observations: `Some` workspaces
/// after each change, `None` while the desktop cannot say which workspaces
/// are shown (then every surface shows).
pub type WorkspaceSink = Box<dyn FnMut(Option<WorkspaceReport>) -> SinkStatus + Send>;

/// A running workspace follower thread, owned by the surface. Dropping it
/// asks the thread to stop and joins it.
#[derive(Debug)]
pub struct WorkspaceFollower {
    /// Polled by the thread between bounded socket reads and sleeps; a
    /// channel would be polled the same way, and a flag cannot fill up.
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WorkspaceFollower {
    /// Runs `body` on its own thread. `body` returns soon after the flag it
    /// is given is set.
    ///
    /// # Errors
    ///
    /// The thread could not be spawned.
    pub fn spawn(body: impl FnOnce(&AtomicBool) + Send + 'static) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        // clone: the thread polls the flag that dropping the follower sets.
        let flag = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("vdeck-workspaces".to_owned())
            .spawn(move || body(&flag))?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for WorkspaceFollower {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::warn!("virtual deck workspace follower panicked");
        }
    }
}

/// [`VirtualDeckDesktop::status`] on the blocking pool, bounded by
/// [`STATUS_TIMEOUT`].
pub async fn observe(service: Arc<dyn VirtualDeckDesktop>, device_id: DeviceId) -> SurfaceStatus {
    let worker = tokio::task::spawn_blocking(move || service.status(device_id.as_str()));
    match tokio::time::timeout(STATUS_TIMEOUT, worker).await {
        Ok(Ok(status)) => status,
        Ok(Err(error)) => {
            SurfaceStatus::Unavailable(format!("on-screen deck status worker failed: {error}"))
        }
        Err(_) => SurfaceStatus::Unavailable("status timed out".to_owned()),
    }
}

/// [`VirtualDeckDesktop::start`] on the blocking pool, bounded by
/// [`START_TIMEOUT`].
///
/// # Errors
///
/// The start failed, its worker failed, or it timed out.
pub async fn launch(
    service: Arc<dyn VirtualDeckDesktop>,
    device_id: DeviceId,
) -> Result<SurfaceStatus, String> {
    let worker = tokio::task::spawn_blocking(move || service.start(device_id.as_str()));
    match tokio::time::timeout(START_TIMEOUT, worker).await {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => Err(format!("on-screen deck worker failed: {error}")),
        Err(_) => Err("timed out after 5 seconds".to_owned()),
    }
}

/// `$XDG_RUNTIME_DIR/myxstream-virtual-deck-<id>.lock`: held by the
/// one surface process of that device. `device_id` is a validated `Id`, so
/// it is a single path component.
#[must_use]
pub fn surface_lock_path(runtime_dir: &Path, device_id: &str) -> PathBuf {
    myxstream_store::virtual_deck::Surface::new(runtime_dir, device_id)
        .lock_path()
        .to_path_buf()
}

/// `$XDG_RUNTIME_DIR/myxstream-virtual-deck-<id>.sock`: the running
/// surface's request socket, which a toggle asks before it hides.
#[must_use]
pub fn surface_request_path(runtime_dir: &Path, device_id: &str) -> PathBuf {
    myxstream_store::virtual_deck::Surface::new(runtime_dir, device_id)
        .socket_path()
        .to_path_buf()
}

/// The one request on [`surface_request_path`].
pub const SHOW_HERE_REQUEST: &[u8] = myxstream_store::virtual_deck::SHOW_HERE_REQUEST;
/// The answer when the surface was off its home workspace and is now shown
/// on the workspace its output shows, as Show shows it.
pub const SHOWN_HERE_REPLY: &[u8] = myxstream_store::virtual_deck::SHOWN_HERE_REPLY;
/// The answer when nothing changed: the deck is drawn, or stored hidden.
pub const UNCHANGED_REPLY: &[u8] = b"unchanged\n";

/// Why a surface could not take its instance lock.
#[derive(Debug)]
pub enum SurfaceLockError {
    /// Another surface for the device holds the lock.
    AlreadyRunning(String),
    /// The lock could not be opened or written.
    Failed(String),
}

/// Takes the surface instance lock for `device_id`, the deckd and
/// audiod pattern: non-blocking exclusive `flock`, `0600`, the pid written,
/// held for the process lifetime and never unlinked.
///
/// # Errors
///
/// [`SurfaceLockError::AlreadyRunning`] when another surface keeps the lock
/// through every attempt; [`SurfaceLockError::Failed`] for any other
/// failure.
pub fn acquire_surface_lock(
    runtime_dir: &Path,
    device_id: &DeviceId,
) -> Result<InstanceLock, SurfaceLockError> {
    let path = surface_lock_path(runtime_dir, device_id.as_str());
    let mut attempt = 1;
    loop {
        match InstanceLock::acquire(&path) {
            Ok(lock) => return Ok(lock),
            Err(StoreError::LockContended) if attempt < LOCK_ATTEMPTS => {
                attempt += 1;
                std::thread::sleep(LOCK_RETRY);
            }
            Err(StoreError::LockContended) => {
                return Err(SurfaceLockError::AlreadyRunning(format!(
                    "another virtual deck surface for {device_id} is already running"
                )));
            }
            Err(error) => {
                return Err(SurfaceLockError::Failed(format!(
                    "virtual deck could not take its instance lock: {error}"
                )));
            }
        }
    }
}

/// Headless integration: deterministic copy, and no process launch.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoVirtualDeckDesktop;

impl VirtualDeckDesktop for NoVirtualDeckDesktop {
    fn bind(&self, device_id: &str) -> String {
        format!("myxstream virtual-deck toggle {device_id}")
    }

    fn bind_help(&self) -> &'static str {
        "Copy this command to toggle the deck."
    }

    fn status(&self, _device_id: &str) -> SurfaceStatus {
        SurfaceStatus::Unavailable(
            "virtual deck surfaces are unavailable on this platform".to_owned(),
        )
    }

    fn start(&self, _device_id: &str) -> Result<SurfaceStatus, String> {
        Err("virtual deck surfaces are unavailable on this platform".to_owned())
    }
}

#[cfg(test)]
mod tests;
