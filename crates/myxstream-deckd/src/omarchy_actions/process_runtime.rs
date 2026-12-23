//! Process runtime responsibilities.

use super::{
    Arc, COMMAND_TIMEOUT, ChildOutputError, Command, DesktopHomes, HotkeyInjector, HttpGet,
    LAUNCH_PROOF_TIMEOUT, MAX_OUTPUT, MediaBus, MediaMonitor, MediaSnapshot, MediaTracker, Mutex,
    OsStr, OsString, Path, PathBuf, Stdio, UNWRAPPED_LAUNCH_CHECK, async_trait, fmt, signal,
    wait_child_with_bounded_output, watch,
};
use std::fs::File;
use std::io::Read as _;
use std::os::unix::ffi::OsStringExt as _;

use rustix::pipe::{PipeFlags, pipe_with};
use tokio::io::unix::AsyncFd;

use myxstream_core::launch_protocol::{LaunchProof, LaunchProofFailure, LaunchProofReader};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ProcessOutput {
    pub(crate) code: i32,
    pub(crate) stdout: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ProcessIdentity {
    pub(crate) pid: u32,
    pub(crate) parent: u32,
    pub(crate) executable: PathBuf,
    pub(crate) cmdline: Vec<OsString>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ProcessSnapshot {
    pub(crate) processes: Vec<ProcessIdentity>,
    pub(crate) overflowed: bool,
}

#[async_trait]
pub(crate) trait ProcessSeam: Send + Sync + fmt::Debug {
    fn path_metadata(&self, path: &Path) -> std::io::Result<std::fs::Metadata> {
        path.metadata()
    }

    async fn run(&self, argv: Vec<String>, stdin: Option<Vec<u8>>)
    -> Result<ProcessOutput, String>;
    async fn run_with_homes(
        &self,
        argv: Vec<String>,
        stdin: Option<Vec<u8>>,
        homes: &DesktopHomes,
    ) -> Result<ProcessOutput, String> {
        let _homes = homes;
        self.run(argv, stdin).await
    }
    async fn launch(&self, argv: Vec<OsString>, homes: &DesktopHomes) -> Result<(), String>;
    async fn launch_plugin_opener(
        &self,
        argv: Vec<OsString>,
        homes: &DesktopHomes,
    ) -> Result<(), String> {
        self.launch(argv, homes).await
    }

    async fn launch_unwrapped(
        &self,
        argv: Vec<String>,
        working_dir: Option<PathBuf>,
        homes: &DesktopHomes,
    ) -> Result<i32, String>;
    async fn launch_surface(
        &self,
        argv: Vec<String>,
        inherit_group: bool,
    ) -> Result<Box<dyn SurfaceProcess>, String>;
    fn signal_path(&self, pid: u32, executable: &Path, force: bool) -> Result<(), String>;
    fn tool_available(&self, tool: &str) -> bool;
    fn resolve_program(&self, program: &OsStr) -> Option<PathBuf> {
        let tool = program.to_str()?;
        self.tool_available(tool).then(|| PathBuf::from(program))
    }
    fn canonical_program(&self, program: &Path) -> PathBuf {
        program.to_path_buf()
    }
    fn script_interpreter(&self, _program: &Path) -> Option<PathBuf> {
        None
    }
    fn process_snapshot(&self, proc_root: &Path) -> ProcessSnapshot {
        let _ = proc_root;
        ProcessSnapshot::default()
    }
    fn session_available(&self) -> bool;
}

pub(crate) trait SurfaceProcess: Send + fmt::Debug {
    fn exited(&mut self) -> Result<Option<i32>, String>;
}

#[derive(Debug)]
pub(super) struct ChildSurface(pub(super) tokio::process::Child);

impl SurfaceProcess for ChildSurface {
    fn exited(&mut self) -> Result<Option<i32>, String> {
        self.0
            .try_wait()
            .map(|status| status.map(|status| status.code().unwrap_or(1)))
            .map_err(|_| String::from("The virtual deck process could not be inspected"))
    }
}

#[derive(Debug)]
pub(super) struct SystemProcesses;

#[async_trait]
impl ProcessSeam for SystemProcesses {
    async fn run(
        &self,
        argv: Vec<String>,
        stdin: Option<Vec<u8>>,
    ) -> Result<ProcessOutput, String> {
        self.run_with_homes(argv, stdin, &DesktopHomes::default())
            .await
    }

    async fn run_with_homes(
        &self,
        argv: Vec<String>,
        stdin: Option<Vec<u8>>,
        homes: &DesktopHomes,
    ) -> Result<ProcessOutput, String> {
        let (program, arguments) = argv.split_first().ok_or("Desktop command is empty")?;
        let mut command = run_command(program, arguments, stdin.is_some(), homes);
        let mut child = command
            .spawn()
            .map_err(|_| format!("Required desktop tool is unavailable: {program}"))?;
        let output = wait_child_with_bounded_output(&mut child, stdin, COMMAND_TIMEOUT, MAX_OUTPUT)
            .await
            .map_err(|error| match error {
                ChildOutputError::Input => format!("Desktop tool refused input: {program}"),
                ChildOutputError::Timeout => format!("Desktop tool timed out: {program}"),
                ChildOutputError::TooMuchOutput => {
                    String::from("Desktop tool returned too much output")
                }
                ChildOutputError::Wait => format!("Desktop tool failed: {program}"),
            })?;
        Ok(ProcessOutput {
            code: output.status.code().unwrap_or(1),
            stdout: output.stdout,
        })
    }

    async fn launch(&self, argv: Vec<OsString>, homes: &DesktopHomes) -> Result<(), String> {
        launch_wrapped(argv, homes, LAUNCH_PROOF_TIMEOUT, false).await
    }

    async fn launch_plugin_opener(
        &self,
        argv: Vec<OsString>,
        homes: &DesktopHomes,
    ) -> Result<(), String> {
        launch_wrapped(
            argv,
            homes,
            crate::lifecycle::PLUGIN_URL_LAUNCH_TIMEOUT,
            true,
        )
        .await
    }

    async fn launch_unwrapped(
        &self,
        argv: Vec<String>,
        working_dir: Option<PathBuf>,
        homes: &DesktopHomes,
    ) -> Result<i32, String> {
        let (program, arguments) = argv.split_first().ok_or("Desktop command is empty")?;
        let arguments = arguments.iter().map(OsString::from).collect::<Vec<_>>();
        let mut command = unwrapped_launch_command(OsStr::new(program), &arguments, homes);
        if let Some(directory) = working_dir {
            command.current_dir(directory);
        }
        let mut child = command
            .spawn()
            .map_err(|_| format!("Required desktop tool is unavailable: {program}"))?;
        match tokio::time::timeout(UNWRAPPED_LAUNCH_CHECK, child.wait()).await {
            Ok(Ok(status)) => Ok(status.code().unwrap_or(1)),
            Ok(Err(_)) => Err(format!("Desktop tool failed: {program}")),
            Err(_) => {
                drop(child);
                Ok(0)
            }
        }
    }

    async fn launch_surface(
        &self,
        argv: Vec<String>,
        inherit_group: bool,
    ) -> Result<Box<dyn SurfaceProcess>, String> {
        let (program, arguments) = argv.split_first().ok_or("Desktop command is empty")?;
        let mut command = Command::new(program);
        command
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        if !inherit_group {
            command.process_group(0);
        }
        command
            .spawn()
            .map(|child| Box::new(ChildSurface(child)) as Box<dyn SurfaceProcess>)
            .map_err(|_| format!("Required desktop tool is unavailable: {program}"))
    }

    fn signal_path(&self, pid: u32, executable: &Path, force: bool) -> Result<(), String> {
        signal::signal_path(pid, executable, force)
    }

    fn tool_available(&self, tool: &str) -> bool {
        self.resolve_program(OsStr::new(tool)).is_some()
    }

    fn resolve_program(&self, program: &OsStr) -> Option<PathBuf> {
        let path = Path::new(program);
        if path.components().count() > 1 {
            return path.is_file().then(|| path.to_path_buf());
        }
        std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|directory| directory.join(program))
                .find(|candidate| candidate.is_file())
        })
    }

    fn canonical_program(&self, program: &Path) -> PathBuf {
        program
            .canonicalize()
            .unwrap_or_else(|_| program.to_path_buf())
    }

    fn script_interpreter(&self, program: &Path) -> Option<PathBuf> {
        script_interpreter(self, program)
    }

    fn process_snapshot(&self, proc_root: &Path) -> ProcessSnapshot {
        process_snapshot(proc_root)
    }

    fn session_available(&self) -> bool {
        std::env::var_os("WAYLAND_DISPLAY").is_some()
            || std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
    }
}

/// A bounded image of `/proc` for one desktop action. Numeric pid entries
/// are counted before any identity is trusted; an overflow returns no
/// processes, so the caller can make no match rather than a partial one.
fn process_snapshot(proc_root: &Path) -> ProcessSnapshot {
    const MAX_PROCESSES: usize = 4_096;

    let entries = std::fs::read_dir(proc_root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
            Some((pid, entry.path()))
        })
        .take(MAX_PROCESSES.saturating_add(1))
        .collect::<Vec<_>>();
    if entries.len() > MAX_PROCESSES {
        return ProcessSnapshot {
            processes: Vec::new(),
            overflowed: true,
        };
    }

    let processes = entries
        .into_iter()
        .filter_map(|(pid, directory)| {
            let parent = std::fs::read_to_string(directory.join("stat"))
                .ok()
                .and_then(|stat| stat.rsplit_once(") ").map(|(_, fields)| fields.to_owned()))
                .and_then(|fields| fields.split_whitespace().nth(1)?.parse::<u32>().ok())?;
            let executable = std::fs::read_link(directory.join("exe")).ok()?;
            let cmdline = std::fs::read(directory.join("cmdline"))
                .ok()?
                .split(|byte| *byte == 0)
                .filter(|word| !word.is_empty())
                .map(|word| OsString::from_vec(word.to_vec()))
                .collect();
            Some(ProcessIdentity {
                pid,
                parent,
                executable,
                cmdline,
            })
        })
        .collect();
    ProcessSnapshot {
        processes,
        overflowed: false,
    }
}

/// The interpreter named by a script's shebang. `env NAME` resolves NAME
/// through PATH; options before NAME are deliberately unsupported because
/// the terminal rule never skips argv positions.
fn script_interpreter(processes: &SystemProcesses, program: &Path) -> Option<PathBuf> {
    const SHEBANG_LIMIT: u64 = 4_096;

    let mut bytes = Vec::new();
    File::open(program)
        .ok()?
        .take(SHEBANG_LIMIT)
        .read_to_end(&mut bytes)
        .ok()?;
    let line = std::str::from_utf8(bytes.split(|byte| *byte == b'\n').next()?).ok()?;
    let words = line
        .strip_prefix("#!")?
        .split_whitespace()
        .collect::<Vec<_>>();
    let interpreter = Path::new(*words.first()?);
    let resolved = if interpreter.file_name() == Some(OsStr::new("env")) {
        let command = *words.get(1)?;
        if command.starts_with('-') {
            return None;
        }
        processes.resolve_program(OsStr::new(command))?
    } else {
        interpreter.to_path_buf()
    };
    Some(processes.canonical_program(&resolved))
}

#[cfg(test)]
mod process_tree_tests;

pub(super) fn launch_command(program: &OsStr, arguments: &[OsString]) -> Command {
    let mut command = Command::new(program);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    command
}

pub(super) fn run_command(
    program: &str,
    arguments: &[String],
    piped_stdin: bool,
    homes: &DesktopHomes,
) -> Command {
    let mut command = Command::new(program);
    command
        .args(arguments)
        .stdin(if piped_stdin {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    homes.apply(&mut command);
    command
}

pub(super) fn wrapped_launch_command(
    program: &OsStr,
    arguments: &[OsString],
    homes: &DesktopHomes,
) -> Command {
    let mut command = launch_command(program, arguments);
    homes.apply(&mut command);
    command
}

pub(super) fn unwrapped_launch_command(
    program: &OsStr,
    arguments: &[OsString],
    homes: &DesktopHomes,
) -> Command {
    let mut command = launch_command(program, arguments);
    homes.apply(&mut command);
    command
}

async fn read_launch_proof(
    read: std::os::fd::OwnedFd,
    proof: &mut LaunchProofReader,
) -> Result<LaunchProof, LaunchProofFailure> {
    #[expect(
        deprecated,
        reason = "the registered File owns an io-safe pipe descriptor; Tokio's replacement is unsafe in this pinned release"
    )]
    let reader = AsyncFd::new(File::from(read)).map_err(|_| LaunchProofFailure::Protocol)?;
    loop {
        let mut ready = reader
            .readable()
            .await
            .map_err(|_| LaunchProofFailure::Protocol)?;
        let mut chunk = [0_u8; 32];
        match ready.try_io(|inner| {
            let mut file = inner.get_ref();
            file.read(&mut chunk)
        }) {
            Ok(Ok(0)) => break,
            Ok(Ok(count)) => {
                let bytes = chunk.get(..count).ok_or(LaunchProofFailure::Protocol)?;
                proof.push(bytes)?;
            }
            Ok(Err(_)) => return Err(LaunchProofFailure::Protocol),
            Err(_would_block) => {}
        }
    }
    proof.finish()
}

pub(super) async fn wait_for_launch_proof(
    read: std::os::fd::OwnedFd,
    timeout: std::time::Duration,
) -> Result<LaunchProof, LaunchProofFailure> {
    let mut proof = LaunchProofReader::default();
    match tokio::time::timeout(timeout, read_launch_proof(read, &mut proof)).await {
        Ok(result) => result,
        Err(_) => proof.timed_out(),
    }
}

#[derive(Debug)]
pub struct OmarchyActions {
    pub(super) processes: Arc<dyn ProcessSeam>,
    pub(super) hotkeys: Arc<dyn HotkeyInjector>,
    pub(super) http: Arc<dyn HttpGet>,
    pub(super) media_bus: Arc<dyn MediaBus>,
    // Action presses and the single observer actor need one
    // small, synchronous history map; no lock is held across an await.
    pub(super) media_tracker: Arc<Mutex<MediaTracker>>,
    pub(super) media_tx: watch::Sender<Arc<MediaSnapshot>>,
    // Lifecycle start/shutdown exclusively install and take
    // the one owned observer handle; no lock is held while joining it.
    pub(super) media_monitor: Mutex<Option<MediaMonitor>>,
    pub(super) path_probe_gate: Arc<tokio::sync::Semaphore>,
    pub(super) path_observation_gate: Arc<tokio::sync::Semaphore>,
    pub(super) data_roots: Arc<[PathBuf]>,
    pub(super) home_dir: Option<Arc<Path>>,
    pub(super) desktop_homes: DesktopHomes,
    pub(super) proc_root: Arc<Path>,
    pub(super) runtime_dir: Arc<Path>,
    pub(super) gui_executable: Arc<Path>,
    pub(super) force_surface_spawn: bool,
    pub(super) surface_children: Mutex<Vec<Box<dyn SurfaceProcess>>>,
}

async fn launch_wrapped(
    argv: Vec<OsString>,
    homes: &DesktopHomes,
    proof_timeout: std::time::Duration,
    leave_on_timeout: bool,
) -> Result<(), String> {
    let (program, arguments) = argv.split_first().ok_or("Desktop command is empty")?;
    let mut command = wrapped_launch_command(program, arguments, homes);
    let (read, write) = pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK).map_err(|_| {
        format!(
            "Required desktop tool is unavailable: {}",
            program.to_string_lossy()
        )
    })?;
    command.stdin(Stdio::from(write));
    let mut child = command.spawn().map_err(|_| {
        format!(
            "Required desktop tool is unavailable: {}",
            program.to_string_lossy()
        )
    })?;
    // `Command` retains its configured stdin after spawn. Drop that
    // parent-side write descriptor before waiting for proof EOF.
    drop(command);
    match wait_for_launch_proof(read, proof_timeout).await {
        Ok(LaunchProof::Executed) => {
            // Tokio retains the platform reaper after this handle is
            // dropped. The scope wrapper may keep waiting for the user
            // program, but deckd does not.
            drop(child);
            Ok(())
        }
        Ok(LaunchProof::ReachedTimedOut) => {
            tracing::warn!(
                launcher = %program.to_string_lossy(),
                "launch proof timed out after the exec shim was reached; treating the launch as successful"
            );
            drop(child);
            Ok(())
        }
        Err(LaunchProofFailure::Protocol) => Err(format!(
            "Desktop tool failed: {}",
            program.to_string_lossy()
        )),
        Err(LaunchProofFailure::UnreachedTimeout) => {
            if !leave_on_timeout {
                let _killed = child.kill().await;
                let _reaped = child.wait().await;
            }
            Err(format!(
                "Desktop tool timed out: {}",
                program.to_string_lossy()
            ))
        }
    }
}
