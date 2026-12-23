//! The Omarchy platform: the skin source and
//! the constructor of the product [`Platform`]. This file,
//! `omarchy_placement.rs` and `omarchy_workspaces.rs` are the only GUI
//! modules that may name Omarchy or Hyprland.
//!
//! The skin is `myxstream_artwork::omarchy::OmarchySkinSource`, which owns
//! the four theme inputs' paths (`colors.toml`,
//! `theme.name`, the theme's and the user's `shell.toml`) and the poll
//! cadence. The GUI hands it the real file system, the tokio ticker and
//! the compositor's rounding through Hyprland placement. The deck art the
//! Touch Strip previews mirror is read from that same skin source; only the
//! picker's `follow` row label is named here.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::fs::FileTypeExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iced::futures::future::BoxFuture;
use myxstream_artwork::omarchy::{OmarchySkinSource, OmarchyThemeFiles};
use myxstream_artwork::{FixedSkinSource, FsProbe};
use myxstream_ipc::types::HttpUrl;
use myxstream_store::locks::InstanceHolder;
use myxstream_store::virtual_deck::{
    LAUNCH_OVERRIDE, LAUNCH_SPAWN, Surface, UnitLoadState, unit_load_state, unit_name,
};
use tokio::task::JoinSet;

use crate::platform::Platform;
use crate::platform::clipboard::WaylandClipboard;
use crate::platform::deck_art::SkinDeckArt;
use crate::platform::files::PortalFileDialogs;
use crate::platform::inspector::{DirectHelperLauncher, HelperEnvironment};
use crate::platform::omarchy_placement::OmarchyHyprlandPlacement;
use crate::platform::placement::WindowPlacement;
use crate::platform::skin::{PlacementRounding, TokioTicker};
use crate::platform::url_open::{UrlOpenError, UrlOpener, XdgOpen};
use crate::platform::virtual_deck::{
    DesktopOutput, SurfaceStatus, VirtualDeckDesktop, WorkspaceFollower, WorkspaceSink,
};

#[derive(Debug, Default)]
struct OmarchyOpen {
    urls: XdgOpen,
    // Open futures register wait tasks under a short lock. The platform owns
    // their lifetime without an idle coordinator or a request channel.
    editor_reapers: Arc<Mutex<JoinSet<()>>>,
}

impl UrlOpener for OmarchyOpen {
    fn open(&self, url: &HttpUrl) -> BoxFuture<'static, Result<(), UrlOpenError>> {
        self.urls.open(url)
    }

    fn open_file(&self, path: &Path) -> BoxFuture<'static, Result<(), UrlOpenError>> {
        let path = path.to_path_buf();
        let editor_reapers = Arc::clone(&self.editor_reapers); // clone: the opening task shares the desktop's reapers.
        Box::pin(async move {
            let command = tokio::task::spawn_blocking(move || {
                let runtime = std::env::var_os("XDG_RUNTIME_DIR");
                let display = std::env::var_os("WAYLAND_DISPLAY");
                editor_command(
                    &path,
                    runtime.as_deref().map(Path::new),
                    display.as_deref().map(Path::new),
                )
            })
            .await
            .map_err(|_| UrlOpenError::Failed)??;
            launch_editor(command, &editor_reapers)
        })
    }
}

fn launch_editor(
    mut command: tokio::process::Command,
    reapers: &Mutex<JoinSet<()>>,
) -> Result<(), UrlOpenError> {
    let mut child = command.spawn().map_err(UrlOpenError::Spawn)?;
    // A successful spawn accepts the request. The launcher can follow the
    // desktop editor for its lifetime, so reap its exit independently.
    let mut reapers = reapers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    while reapers.try_join_next().is_some() {}
    reapers.spawn(async move {
        let _ = child.wait().await;
    });
    Ok(())
}

fn editor_command(
    path: &Path,
    runtime: Option<&Path>,
    display: Option<&Path>,
) -> Result<tokio::process::Command, UrlOpenError> {
    if !path.is_absolute() || !path.is_file() {
        return Err(UrlOpenError::Failed);
    }
    let mut command = tokio::process::Command::new("omarchy-launch-editor");
    // The development stacks link the real Wayland socket into the app's
    // private runtime. The desktop launcher needs its session's runtime.
    if let Some(runtime) = runtime
        && let Some(display) =
            display.filter(|display| display.file_name() == Some(display.as_os_str()))
        && let Ok(socket) = runtime.join(display).canonicalize()
        && let Some(desktop_runtime) = socket.parent()
        && desktop_runtime != runtime
        && socket
            .metadata()
            .is_ok_and(|metadata| metadata.file_type().is_socket())
    {
        command.env("XDG_RUNTIME_DIR", desktop_runtime);
        command.env("WAYLAND_DISPLAY", &socket);
    }
    // The launcher detaches the app and opens a terminal for TUI editors.
    // Its inline mode would run the editor against these null streams.
    command
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

/// How long a spawned surface has to take its instance lock before
/// the start reports that it did not come up, and how often it is checked.
const SPAWN_VERIFY: Duration = Duration::from_secs(2);
const SPAWN_POLL: Duration = Duration::from_millis(20);

#[derive(Debug)]
struct Captured {
    success: bool,
    stdout: String,
    stderr: String,
}

/// The template instance as the systemd user manager reports it.
#[derive(Debug)]
enum UnitStatus {
    /// `LoadState=not-found`: the template is not installed. Only this
    /// falls back to a spawned surface.
    NotFound,
    Stopped,
    Running {
        pid: u32,
    },
    /// Any other load state (`masked`, `bad-setting`, `error`, …): the
    /// surface is unavailable and nothing is spawned.
    Blocked(String),
    Unavailable(String),
}

/// One spawned surface child, kept only so that it is reaped.
trait SurfaceProcess: std::fmt::Debug + Send {
    /// The exit description once the child has exited, else `None`.
    fn exited(&mut self) -> Result<Option<String>, String>;
}

#[derive(Debug)]
struct ChildSurface(Child);

impl SurfaceProcess for ChildSurface {
    fn exited(&mut self) -> Result<Option<String>, String> {
        self.0
            .try_wait()
            .map(|status| status.map(|status| status.to_string()))
            .map_err(|error| format!("could not inspect the spawned virtual deck: {error}"))
    }
}

trait VirtualDeckPrograms: std::fmt::Debug + Send + Sync {
    fn systemctl(&self, args: &[&str]) -> io::Result<Captured>;
    /// Spawns `<this GUI> --virtual-deck <device_id>`, in its own process
    /// group when `own_group`, else in the GUI's.
    fn spawn_surface(
        &self,
        device_id: &str,
        own_group: bool,
    ) -> Result<Box<dyn SurfaceProcess>, String>;
}

#[derive(Debug)]
struct SystemVirtualDeckPrograms;

impl SystemVirtualDeckPrograms {
    /// The surface child: this executable run directly (an exec failure is
    /// the spawn's error), stdin closed, stdout and stderr inherited so the
    /// surface logs where the GUI logs (no log files).
    fn spawn_from(executable: &Path, device_id: &str, own_group: bool) -> Result<Child, String> {
        let mut command = Command::new(executable);
        command
            .args(["--virtual-deck", device_id])
            .stdin(Stdio::null());
        if own_group {
            command.process_group(0);
        }
        command
            .spawn()
            .map_err(|error| format!("could not spawn the on-screen deck: {error}"))
    }
}

impl VirtualDeckPrograms for SystemVirtualDeckPrograms {
    fn systemctl(&self, args: &[&str]) -> io::Result<Captured> {
        let output = Command::new("systemctl")
            .arg("--user")
            .args(args)
            .stdin(Stdio::null())
            .output()?;
        Ok(Captured {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    fn spawn_surface(
        &self,
        device_id: &str,
        own_group: bool,
    ) -> Result<Box<dyn SurfaceProcess>, String> {
        let executable = std::env::current_exe()
            .map_err(|error| format!("could not locate the GUI executable: {error}"))?;
        Self::spawn_from(&executable, device_id, own_group)
            .map(|child| Box::new(ChildSurface(child)) as Box<dyn SurfaceProcess>)
    }
}

/// `MYXSTREAM_VIRTUAL_DECK_LAUNCH=spawn` forces the spawn path and keeps
/// the child in the GUI's process group (the rigs' group kill reaches it).
fn force_spawn_from(value: Option<&OsStr>) -> bool {
    value == Some(OsStr::new(LAUNCH_SPAWN))
}

#[derive(Debug)]
struct OmarchyVirtualDeck {
    programs: Arc<dyn VirtualDeckPrograms>,
    /// Where the surface instance locks live.
    runtime_dir: Result<PathBuf, String>,
    // A synchronous seam answers from blocking workers. Holding this list
    // through one start serialises duplicate Show requests; `status` only
    // tries it, to reap, and never waits on a start. A channel actor would
    // need another runtime owner solely for these short calls. The list
    // decides nothing: the instance lock is the authority.
    children: Mutex<Vec<Box<dyn SurfaceProcess>>>,
    force_spawn: bool,
}

impl OmarchyVirtualDeck {
    fn from_env() -> Self {
        let runtime_dir = myxstream_store::roots::Roots::from_env()
            .map(|roots| roots.resolved().runtime_dir().to_path_buf())
            .map_err(|error| format!("could not resolve the runtime directory: {error}"));
        Self::new(
            Arc::new(SystemVirtualDeckPrograms),
            runtime_dir,
            force_spawn_from(std::env::var_os(LAUNCH_OVERRIDE).as_deref()),
        )
    }

    fn new(
        programs: Arc<dyn VirtualDeckPrograms>,
        runtime_dir: Result<PathBuf, String>,
        force_spawn: bool,
    ) -> Self {
        Self {
            programs,
            runtime_dir,
            children: Mutex::new(Vec::new()),
            force_spawn,
        }
    }

    /// Drops every child that has exited (`try_wait` reaps it).
    fn reap(children: &mut Vec<Box<dyn SurfaceProcess>>) {
        children.retain_mut(|child| matches!(child.exited(), Ok(None)));
    }

    /// The surface instance lock of `device_id`, probed.
    fn holder(&self, device_id: &str) -> Result<InstanceHolder, String> {
        let runtime_dir = match &self.runtime_dir {
            Ok(directory) => directory,
            // clone: every observation reports the same construction failure.
            Err(reason) => return Err(reason.clone()),
        };
        Surface::new(runtime_dir, device_id)
            .holder()
            .map_err(|error| format!("could not inspect the virtual deck lock: {error}"))
    }

    fn unit_status(&self, device_id: &str) -> UnitStatus {
        let unit = unit_name(device_id);
        let captured = match self.programs.systemctl(&[
            "show",
            &unit,
            "--property=LoadState",
            "--property=ActiveState",
            "--property=MainPID",
        ]) {
            Ok(captured) => captured,
            Err(error) => {
                return UnitStatus::Unavailable(format!(
                    "could not contact the systemd user manager: {error}"
                ));
            }
        };
        match unit_load_state(captured.success, &captured.stdout, &captured.stderr) {
            UnitLoadState::Loaded => {}
            UnitLoadState::NotFound => return UnitStatus::NotFound,
            UnitLoadState::Blocked(reason) => return UnitStatus::Blocked(reason),
            UnitLoadState::Unavailable(reason) => return UnitStatus::Unavailable(reason),
        }
        let properties: BTreeMap<&str, &str> = captured
            .stdout
            .lines()
            .filter_map(|line| line.split_once('='))
            .collect();
        if properties.get("ActiveState") != Some(&"active") {
            return UnitStatus::Stopped;
        }
        properties
            .get("MainPID")
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|pid| *pid != 0)
            .map_or_else(
                || {
                    UnitStatus::Unavailable(
                        "the active virtual deck service has no process id".to_owned(),
                    )
                },
                |pid| UnitStatus::Running { pid },
            )
    }

    /// Spawn fallback: start the child, then wait until it holds its
    /// instance lock, exits, or [`SPAWN_VERIFY`] passes. The child is kept
    /// for reaping whatever the outcome.
    fn spawn_verified(
        &self,
        children: &mut Vec<Box<dyn SurfaceProcess>>,
        device_id: &str,
    ) -> Result<SurfaceStatus, String> {
        let mut child = self.programs.spawn_surface(device_id, !self.force_spawn)?;
        let deadline = Instant::now() + SPAWN_VERIFY;
        let outcome = loop {
            match self.holder(device_id) {
                Ok(InstanceHolder::Held(pid)) => break Ok(SurfaceStatus::Running { pid }),
                Ok(InstanceHolder::Free) => {}
                Err(reason) => break Err(reason),
            }
            match child.exited() {
                Ok(Some(status)) => {
                    break Err(format!(
                        "the on-screen deck exited during start-up ({status})"
                    ));
                }
                Ok(None) => {}
                Err(reason) => break Err(reason),
            }
            if Instant::now() >= deadline {
                break Err("the on-screen deck did not start within 2 seconds".to_owned());
            }
            std::thread::sleep(SPAWN_POLL);
        };
        children.push(child);
        outcome
    }
}

impl VirtualDeckDesktop for OmarchyVirtualDeck {
    fn bind(&self, device_id: &str) -> String {
        format!(
            "hl.bind({{ mods = {{\"SUPER\", \"SHIFT\"}}, key = \"V\", dispatch = hl.dsp.exec_cmd(\"myxstream virtual-deck toggle {device_id}\") }})"
        )
    }

    fn bind_help(&self) -> &'static str {
        "Add this to your Hyprland config to toggle the deck with a key."
    }

    /// Hyprland's workspace events, read only.
    fn follow_workspaces(&self, sink: WorkspaceSink) -> Option<WorkspaceFollower> {
        super::omarchy_workspaces::follow_from_env(sink)
    }

    /// Hyprland's monitors, workspaces and this
    /// process's windows, read only.
    fn outputs(&self) -> Vec<DesktopOutput> {
        super::omarchy_workspaces::outputs_from_env(std::process::id())
    }

    /// The instance lock first, so a surface from an earlier
    /// GUI run, the unit or a rig is seen; then, unless spawning is forced,
    /// the unit (a surface that has not yet taken its lock).
    fn status(&self, device_id: &str) -> SurfaceStatus {
        if let Ok(mut children) = self.children.try_lock() {
            Self::reap(&mut children);
        }
        match self.holder(device_id) {
            Ok(InstanceHolder::Held(pid)) => return SurfaceStatus::Running { pid },
            Ok(InstanceHolder::Free) => {}
            Err(reason) => return SurfaceStatus::Unavailable(reason),
        }
        if self.force_spawn {
            return SurfaceStatus::Stopped;
        }
        match self.unit_status(device_id) {
            UnitStatus::Running { pid } => SurfaceStatus::Running { pid: Some(pid) },
            UnitStatus::NotFound | UnitStatus::Stopped => SurfaceStatus::Stopped,
            UnitStatus::Blocked(reason) | UnitStatus::Unavailable(reason) => {
                SurfaceStatus::Unavailable(reason)
            }
        }
    }

    fn start(&self, device_id: &str) -> Result<SurfaceStatus, String> {
        let mut children = self
            .children
            .lock()
            .map_err(|_| "virtual deck process state is unavailable".to_owned())?;
        Self::reap(&mut children);
        if let InstanceHolder::Held(pid) = self.holder(device_id)? {
            return Ok(SurfaceStatus::Running { pid });
        }
        if self.force_spawn {
            return self.spawn_verified(&mut children, device_id);
        }
        match self.unit_status(device_id) {
            UnitStatus::NotFound => return self.spawn_verified(&mut children, device_id),
            UnitStatus::Running { pid } => return Ok(SurfaceStatus::Running { pid: Some(pid) }),
            UnitStatus::Blocked(reason) | UnitStatus::Unavailable(reason) => return Err(reason),
            UnitStatus::Stopped => {}
        }
        let unit = unit_name(device_id);
        let captured = self
            .programs
            .systemctl(&["start", &unit])
            .map_err(|error| format!("could not contact the systemd user manager: {error}"))?;
        if captured.success {
            return match self.unit_status(device_id) {
                UnitStatus::Running { pid } => Ok(SurfaceStatus::Running { pid: Some(pid) }),
                UnitStatus::Blocked(reason) | UnitStatus::Unavailable(reason) => Err(reason),
                UnitStatus::NotFound | UnitStatus::Stopped => {
                    Err("virtual deck service did not start".to_owned())
                }
            };
        }
        let detail = if captured.stderr.trim().is_empty() {
            captured.stdout.trim()
        } else {
            captured.stderr.trim()
        };
        Err(if detail.is_empty() {
            "systemd could not start the virtual deck".to_owned()
        } else {
            detail.to_owned()
        })
    }
}

/// The theme inputs of this user (`XDG_STATE_HOME`, `XDG_CONFIG_HOME`,
/// `HOME`).
fn theme_files() -> OmarchyThemeFiles {
    let values = ["XDG_STATE_HOME", "XDG_CONFIG_HOME"]
        .into_iter()
        .filter_map(|name| std::env::var_os(name).map(|value| (name.to_owned(), value)))
        .collect::<BTreeMap<String, OsString>>();
    let home = myxstream_core::roots::inventory::home_dir(
        std::env::var_os("HOME").as_deref(),
        std::env::home_dir,
    )
    .unwrap_or_else(|| PathBuf::from("/"));
    OmarchyThemeFiles::from_env(&values, &home)
}

/// The Omarchy GUI skin over `files`, with the corners from `placement`.
fn skin_source(
    files: OmarchyThemeFiles,
    placement: Arc<dyn WindowPlacement>,
) -> OmarchySkinSource<FsProbe> {
    OmarchySkinSource::new(
        files,
        FsProbe,
        Arc::new(TokioTicker),
        Arc::new(PlacementRounding::new(placement)),
    )
}

/// `XTouchStripOptions.js`: the picker's `follow` row names the theme
/// source.
const FOLLOW_LABEL: &str = "Follow Omarchy theme";
const THEME_DISPLAY_NAME: &str = "Omarchy";

/// On Hyprland the helper's display can fail with
/// `wp_linux_drm_syncobj_surface_v1: Missing acquire timeline`. Confining the
/// known-good `WebKit` workaround to this desktop keeps other platforms on the
/// DMA-BUF renderer.
const fn inspector_environment() -> HelperEnvironment {
    HelperEnvironment::disable_dmabuf_renderer()
}

impl Platform {
    /// The product platform: the Omarchy skin, Hyprland placement, the
    /// Wayland data-control clipboard, the portal file chooser and `xdg-open`.
    #[must_use]
    pub fn system() -> Self {
        let placement: Arc<dyn WindowPlacement> = Arc::new(OmarchyHyprlandPlacement::from_env());
        // clone: the skin's corner rounding and the window share the placement.
        let rounding = Arc::clone(&placement);
        let skin: Arc<dyn myxstream_core::skin::source::SkinSource> =
            Arc::new(skin_source(theme_files(), rounding));
        Self {
            deck_art: Arc::new(SkinDeckArt::new(
                // clone: the previews read the same skin source the window draws with.
                Arc::clone(&skin),
                FOLLOW_LABEL,
                THEME_DISPLAY_NAME,
            )),
            skin,
            build_skin: myxstream_widgets::omarchy::skin,
            placement,
            clipboard: Arc::new(WaylandClipboard),
            files: Arc::new(PortalFileDialogs(super::omarchy_files::catch_all)),
            urls: Arc::new(OmarchyOpen::default()),
            inspector: Arc::new(DirectHelperLauncher::system(inspector_environment())),
            virtual_deck: Arc::new(OmarchyVirtualDeck::from_env()),
        }
    }

    /// The product skin source alone (the Omarchy theme, Hyprland's
    /// rounding), for the review-sheet export, which must not build the
    /// rest of the product platform.
    #[must_use]
    pub fn system_skin() -> Arc<dyn myxstream_core::skin::source::SkinSource> {
        Arc::new(skin_source(
            theme_files(),
            Arc::new(OmarchyHyprlandPlacement::from_env()),
        ))
    }

    /// A platform with no desktop: the built-in skin (every role at its
    /// default, square corners, never changing), no compositor placement,
    /// and seams that decline (headless tests and harnesses).
    #[must_use]
    pub fn headless() -> Self {
        let skin: Arc<dyn myxstream_core::skin::source::SkinSource> =
            Arc::new(FixedSkinSource::builtin());
        Self {
            deck_art: Arc::new(SkinDeckArt::new(
                // clone: the previews read the same skin source the window draws with.
                Arc::clone(&skin),
                FOLLOW_LABEL,
                THEME_DISPLAY_NAME,
            )),
            skin,
            build_skin: myxstream_widgets::omarchy::skin,
            placement: Arc::new(crate::platform::placement::NoPlacement),
            clipboard: Arc::new(crate::platform::clipboard::NoClipboard),
            files: Arc::new(crate::platform::files::NoFileDialogs),
            urls: Arc::new(crate::platform::url_open::NoUrlOpener),
            inspector: Arc::new(crate::platform::inspector::NoHelperLauncher),
            virtual_deck: Arc::new(crate::platform::virtual_deck::NoVirtualDeckDesktop),
        }
    }
}

#[cfg(test)]
#[path = "omarchy_test.rs"]
mod tests;
