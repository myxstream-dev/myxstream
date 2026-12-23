//! Omarchy and passive system facts for `HostSnapshot.desktop`.
//!
//! The desktop tools, application ids and Omarchy toggle state the
//! built-in actions read, and the System information readings;
//! the editor's application rows. Sampling is
//! behind `DesktopIntegration`; tests inject a runner and temporary
//! proc/sys/data roots.
//!
//! `ai_usage` covers AI usage record admission, caching and snapshot projection.
//! `tests` covers the module's test fixtures.

mod ai_usage;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use myxstream_actions_builtin::host::{
    AiUsageAgent, AiUsageLimit, AiUsageSnapshot, BatteryReading, DesktopSnapshot,
    IntegrationOperation, IntegrationState, SystemReadings, UsageReading,
};
use myxstream_core::timestamp::Timestamp;
use myxstream_deck_model::casefold::casefold;
use myxstream_ipc::dto::deck::general::{DesktopApplication, DesktopId, EntryText};
use rustix::fs::{Mode, OFlags};
use serde_json::Value;
use tokio::process::Command;
use tokio::time::Instant;

use crate::bounded_process;
use crate::desktop::{AI_USAGE_INTERVAL, DesktopSnapshotNeeds};
use crate::omarchy_entries;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_OUTPUT: usize = 1024 * 1024;
const INTEGRATION_INTERVAL: Duration = Duration::from_secs(2);
const APPLICATION_INTERVAL: Duration = Duration::from_secs(5);
const VIRTUAL_KEYBOARD_INTERVAL: Duration = Duration::from_secs(60);
const MAX_APPLICATIONS: usize = 2048;
const MAX_AI_RECORDS: usize = 2048;
const DISK_QUERY_TIMEOUT: Duration = Duration::from_secs(2);
const OPERATIONS: [(&str, &str); 6] = [
    ("menu", "omarchy menu"),
    ("terminal", "omarchy launch terminal"),
    ("browser", "omarchy launch browser"),
    ("lock", "omarchy system lock"),
    ("nightlight", "omarchy toggle nightlight"),
    ("stay-awake", "omarchy toggle idle"),
];

#[derive(Clone, Debug)]
pub(crate) struct OmarchySnapshot {
    runner: Arc<dyn SnapshotRunner>,
    // Shared slices: `sample` clones the sampler for its blocking worker
    // every second, so cloning must not copy the paths.
    data_roots: Arc<[PathBuf]>,
    proc_root: Arc<Path>,
    power_root: Arc<Path>,
    state_root: Arc<Path>,
    // Mutex: CPU's previous counters are one small synchronous sample. The
    // lock is never held across an await and a channel would add no ownership
    // boundary to this single sampler.
    cpu: Arc<Mutex<Option<(u64, u64)>>>,
    // Same invariant: only small cached values are copied under this lock;
    // all command awaits happen after it is released.
    integration: Arc<Mutex<IntegrationCache>>,
    // The provider and editor share this scan. It is refreshed once the
    // cached scan is older than 5 s; scan and DTO admission happen together
    // while the caller is on a blocking worker.
    application_rows: Arc<Mutex<ApplicationCache>>,
    // The Wayland global probe runs independently of the one-second passive
    // readings. A stalled compositor therefore cannot hold up CPU or memory.
    virtual_keyboard: Arc<Mutex<VirtualKeyboardCache>>,
    ai_usage: Arc<Mutex<AiUsageCache>>,
    disk_queries: Arc<Mutex<BTreeMap<String, DiskQuery>>>,
}

#[derive(Clone, Debug, Default)]
struct IntegrationCache {
    capabilities: Option<BTreeSet<String>>,
    status_at: Option<Instant>,
    toggles: BTreeMap<String, Option<bool>>,
}

#[derive(Clone, Debug, Default)]
struct ApplicationCache {
    scanned_at: Option<Instant>,
    rows: ApplicationRows,
    warned_invalid_ids: BTreeSet<OsString>,
}

#[derive(Debug, Default)]
struct VirtualKeyboardCache {
    checked_at: Option<Instant>,
    pending: Option<mpsc::Receiver<bool>>,
    available: bool,
}

#[derive(Clone, Debug, Default)]
struct AiUsageCache {
    checked_at: Option<Instant>,
    files: BTreeMap<PathBuf, CachedAiUsageFile>,
}

#[derive(Clone, Debug)]
struct CachedAiUsageFile {
    modified: Option<std::time::SystemTime>,
    record: Option<AiUsageAgent>,
}

#[derive(Debug)]
struct DiskQuery {
    /// The query in flight, if any, and when it started.
    pending: Option<(Instant, mpsc::Receiver<Option<UsageReading>>)>,
    /// The latest answer, shown while the next query is in flight.
    last: Option<UsageReading>,
}

#[derive(Debug, Default)]
struct DiskReadings {
    values: BTreeMap<String, UsageReading>,
    starting: BTreeSet<String>,
    unavailable: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DiskReadingMode {
    Passive,
    ControlTest,
}

/// Desktop-entry rows admitted for the editor.
#[derive(Clone, Debug, Default)]
pub(crate) struct ApplicationRows {
    pub(crate) applications: Vec<DesktopApplication>,
    pub(crate) browser_ids: Vec<DesktopId>,
}

/// Build the product desktop-entry source without leaking platform details
/// into the RPC module. The expansion is used only inside this crate.
#[doc(hidden)]
#[macro_export]
macro_rules! product_desktop_application_source {
    () => {{
        let source = $crate::omarchy_snapshot::OmarchySnapshot::system();
        std::sync::Arc::new(move || {
            let rows = source.application_rows();
            let ai_agents = source
                .ai_usage_agents()
                .into_iter()
                .filter_map(|agent| {
                    Some(myxstream_ipc::dto::deck::general::AiUsageAgentSource {
                        id: myxstream_ipc::dto::deck::general::EntryText::new(agent.id).ok()?,
                        name: myxstream_ipc::dto::deck::general::EntryText::new(agent.name).ok()?,
                        limits: myxstream_ipc::types::BoundedVec::new(
                            agent
                                .limits
                                .into_iter()
                                .filter_map(|limit| {
                                    myxstream_ipc::dto::deck::general::EntryText::new(limit.label)
                                        .ok()
                                })
                                .collect(),
                        )
                        .ok()?,
                    })
                })
                .collect();
            (rows.applications, rows.browser_ids, ai_agents)
        })
    }};
}

impl OmarchySnapshot {
    #[must_use]
    pub(crate) fn system() -> Self {
        let data_home = application_data_home(
            std::env::var_os("MYXSTREAM_DESKTOP_DATA_HOME").map(PathBuf::from),
            std::env::var_os("XDG_DATA_HOME").map(PathBuf::from),
            std::env::var_os("HOME").map(PathBuf::from),
        );
        let mut data_roots = data_home.into_iter().collect::<Vec<_>>();
        let state_root = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
                    .map(|home| home.join(".local/state"))
            })
            .unwrap_or_else(|| PathBuf::from("/nonexistent"));
        let shared = std::env::var_os("XDG_DATA_DIRS")
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        data_roots.extend(
            std::env::split_paths(&shared)
                .filter(|path| path.is_absolute() && !path.as_os_str().is_empty()),
        );
        Self::new(
            Arc::new(SystemSnapshotRunner),
            data_roots,
            PathBuf::from("/proc"),
            PathBuf::from("/sys/class/power_supply"),
            state_root,
        )
    }

    fn new(
        runner: Arc<dyn SnapshotRunner>,
        data_roots: Vec<PathBuf>,
        proc_root: PathBuf,
        power_root: PathBuf,
        state_root: PathBuf,
    ) -> Self {
        Self {
            runner,
            data_roots: data_roots.into(),
            proc_root: proc_root.into(),
            power_root: power_root.into(),
            state_root: state_root.into(),
            cpu: Arc::new(Mutex::new(None)),
            integration: Arc::new(Mutex::new(IntegrationCache::default())),
            application_rows: Arc::new(Mutex::new(ApplicationCache::default())),
            virtual_keyboard: Arc::new(Mutex::new(VirtualKeyboardCache::default())),
            ai_usage: Arc::new(Mutex::new(AiUsageCache::default())),
            disk_queries: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    /// Scan visible XDG applications, retaining an admitted result for five
    /// seconds. The caller runs this synchronous operation on a
    /// blocking worker.
    pub(crate) fn application_rows(&self) -> ApplicationRows {
        let now = Instant::now();
        if let Ok(cache) = self.application_rows.lock()
            && cache
                .scanned_at
                .is_some_and(|at| now.duration_since(at) < APPLICATION_INTERVAL)
        {
            return cache.rows.clone(); // clone: each RPC result owns the cached immutable rows.
        }
        let mut invalid_ids = Vec::new();
        let rows = application_rows(&self.data_roots, self.runner.as_ref(), &mut invalid_ids);
        {
            let mut cache = self
                .application_rows
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            cache.scanned_at = Some(now);
            cache.rows = rows.clone(); // clone: the cache and current caller each own the admitted scan.
            invalid_ids.retain(|id| cache.warned_invalid_ids.insert(id.to_owned()));
        }
        for id in invalid_ids {
            tracing::warn!(desktop_id = ?id, "invalid desktop entry id was ignored");
        }
        rows
    }

    pub(crate) async fn sample(
        &self,
        force_integration: bool,
        needs: &DesktopSnapshotNeeds,
    ) -> DesktopSnapshot {
        let sampler = self.clone(); // clone: the blocking worker owns passive filesystem sampling.
        let passive_needs = needs.clone(); // clone: the blocking worker owns this demand snapshot.
        let (tools, applications, system, ai_usage) = {
            let system_needed = !needs.system_metrics.is_empty();
            let disks = if system_needed {
                self.disk_readings(&needs.disk_mounts, DiskReadingMode::Passive)
            } else {
                DiskReadings::default()
            };
            tokio::task::spawn_blocking(move || sampler.passive(&passive_needs, disks))
                .await
                .unwrap_or_default()
        };
        let integration = self
            .integration(force_integration, &needs.integration_operations)
            .await;
        DesktopSnapshot {
            tools,
            applications,
            system,
            ai_usage,
            integration,
        }
    }

    /// Takes the editor's one bounded Disk sample without touching passive
    /// CPU or disk state. The shared query table reuses an outstanding read.
    pub(crate) async fn control_test_sample(
        &self,
        needs: &DesktopSnapshotNeeds,
    ) -> DesktopSnapshot {
        let deadline = Instant::now() + DISK_QUERY_TIMEOUT;
        loop {
            let disks = self.disk_readings(&needs.disk_mounts, DiskReadingMode::ControlTest);
            if !disks.values.is_empty() {
                return DesktopSnapshot {
                    system: SystemReadings {
                        disks: disks.values,
                        ..SystemReadings::default()
                    },
                    ..DesktopSnapshot::default()
                };
            }
            let now = Instant::now();
            if !disks.unavailable.is_empty() || now >= deadline {
                return DesktopSnapshot::default();
            }
            tokio::time::sleep(
                deadline
                    .saturating_duration_since(now)
                    .min(Duration::from_millis(10)),
            )
            .await;
        }
    }

    fn passive(
        &self,
        needs: &DesktopSnapshotNeeds,
        disks: DiskReadings,
    ) -> (
        Vec<String>,
        Option<Vec<String>>,
        SystemReadings,
        AiUsageSnapshot,
    ) {
        let mut tools = ["wtype", "wl-copy"]
            .into_iter()
            .filter(|tool| self.runner.tool_available(tool))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if self.virtual_keyboard_available() {
            tools.push(String::from("virtual-keyboard"));
        }
        let applications = needs.applications.then(|| {
            self.application_rows()
                .applications
                .into_iter()
                .map(|application| application.id.as_str().to_owned())
                .collect()
        });
        let system = if needs.system_metrics.is_empty() {
            if let Ok(mut previous) = self.cpu.lock() {
                *previous = None;
            }
            SystemReadings::default()
        } else {
            self.system_readings(disks, needs.system_metrics.contains("system:cpu"))
        };
        let ai_usage = if needs.ai_usage {
            self.ai_usage_snapshot()
        } else {
            AiUsageSnapshot::default()
        };
        (tools, applications, system, ai_usage)
    }

    fn virtual_keyboard_available(&self) -> bool {
        let now = Instant::now();
        let Ok(mut cache) = self.virtual_keyboard.lock() else {
            return false;
        };
        if let Some(pending) = cache.pending.take() {
            match pending.try_recv() {
                Ok(available) => {
                    cache.available = available;
                    cache.checked_at = Some(now);
                }
                Err(TryRecvError::Empty) => cache.pending = Some(pending),
                Err(TryRecvError::Disconnected) => cache.checked_at = Some(now),
            }
        }
        let fresh = cache
            .checked_at
            .is_some_and(|at| now.duration_since(at) < VIRTUAL_KEYBOARD_INTERVAL);
        if cache.pending.is_none() && !fresh {
            let runner = Arc::clone(&self.runner); // clone: the bounded probe owns its runner.
            let (sender, receiver) = mpsc::channel();
            if std::thread::Builder::new()
                .name(String::from("myxstream-wayland-probe"))
                .spawn(move || {
                    let _sent = sender.send(runner.virtual_keyboard_available());
                })
                .is_ok()
            {
                cache.pending = Some(receiver);
            } else {
                cache.checked_at = Some(now);
            }
        }
        cache.available
    }

    async fn integration(&self, force: bool, wanted: &BTreeSet<String>) -> IntegrationState {
        if wanted.is_empty() {
            return IntegrationState::Ready(Vec::new());
        }
        if !self.runner.tool_available("omarchy") || !self.runner.session_available() {
            return IntegrationState::Unavailable;
        }
        let cached = self
            .integration
            .lock()
            .map_or_else(|_| IntegrationCache::default(), |slot| slot.clone()); // clone: release the synchronous cache lock before command awaits.
        if !force
            && let Some(at) = cached.status_at
            && at.elapsed() < INTEGRATION_INTERVAL
        {
            return integration_state(wanted, &cached);
        }

        let mut next = cached;
        next.status_at = Some(Instant::now());
        if next.capabilities.is_none() {
            let Ok(output) = self.runner.run(&["omarchy", "commands", "--json"]).await else {
                if let Ok(mut slot) = self.integration.lock() {
                    *slot = next;
                }
                return IntegrationState::Ready(Vec::new());
            };
            next.capabilities = Some(capabilities(&output));
        }
        let capabilities = next.capabilities.clone().unwrap_or_default(); // clone: command awaits must not hold the cache mutex.
        for operation in wanted {
            let argv = match operation.as_str() {
                "nightlight" => Some(["omarchy", "toggle", "nightlight", "--status"]),
                "stay-awake" => Some(["omarchy", "toggle", "idle", "status"]),
                _ => None,
            };
            let Some(argv) = argv else {
                continue;
            };
            let Some((_, route)) = OPERATIONS
                .iter()
                .find(|(candidate, _)| *candidate == operation)
            else {
                continue;
            };
            let enabled = if capabilities.contains(*route) {
                self.toggle(&argv).await
            } else {
                None
            };
            next.toggles.insert(operation.clone(), enabled); // clone: the cache owns operation names supplied by the runtime.
        }
        if let Ok(mut slot) = self.integration.lock() {
            *slot = next.clone(); // clone: cache and caller each own immutable integration state.
        }
        integration_state(wanted, &next)
    }

    async fn toggle(&self, argv: &[&str]) -> Option<bool> {
        let output = self.runner.run(argv).await.ok()?;
        (output.code == 0)
            .then(|| serde_json::from_slice::<Value>(&output.stdout).ok())
            .flatten()?
            .get("enabled")?
            .as_bool()
    }

    fn system_readings(&self, disks: DiskReadings, cpu_needed: bool) -> SystemReadings {
        let (memory, memory_used_bytes) = memory(&self.proc_root).map_or((None, None), |reading| {
            (Some(reading.percent), Some(reading.used_bytes))
        });
        let (cpu, cpu_starting) = if cpu_needed {
            sample_cpu(&self.proc_root, &self.cpu)
        } else {
            if let Ok(mut previous) = self.cpu.lock() {
                *previous = None;
            }
            (None, false)
        };
        SystemReadings {
            cpu,
            cpu_starting,
            memory,
            memory_used_bytes,
            swap: swap(&self.proc_root),
            disks: disks.values,
            disk_starting: disks.starting,
            temperature_celsius: temperature(
                &self
                    .power_root
                    .parent()
                    .unwrap_or(Path::new("/sys/class"))
                    .join("hwmon"),
                &self
                    .power_root
                    .parent()
                    .unwrap_or(Path::new("/sys/class"))
                    .join("thermal"),
            ),
            battery: battery(&self.power_root),
        }
    }

    fn disk_readings(&self, mounts: &BTreeSet<String>, mode: DiskReadingMode) -> DiskReadings {
        let Ok(mut queries) = self.disk_queries.lock() else {
            return DiskReadings::default();
        };
        let now = Instant::now();
        let mut readings = DiskReadings::default();
        for mount in mounts {
            // clone: the query table owns the mount while the loop keeps borrowing it.
            let query = queries.entry(mount.clone()).or_insert(DiskQuery {
                pending: None,
                last: None,
            });
            let poll_pending = mode == DiskReadingMode::Passive || query.last.is_none();
            if poll_pending && let Some((started, result)) = &query.pending {
                match result.try_recv() {
                    Ok(reading) => {
                        query.last = reading;
                        query.pending = None;
                        if reading.is_none() {
                            // clone: the result owns the requested mount identity.
                            readings.unavailable.insert(mount.clone());
                        }
                    }
                    Err(TryRecvError::Disconnected) => {
                        query.last = None;
                        query.pending = None;
                        // clone: the result owns the requested mount identity.
                        readings.unavailable.insert(mount.clone());
                    }
                    // Passive expiry hides a stale answer. A Control Test
                    // leaves both the answer and outstanding query intact.
                    Err(TryRecvError::Empty) => {
                        if mode == DiskReadingMode::Passive
                            && now.duration_since(*started) >= DISK_QUERY_TIMEOUT
                        {
                            query.last = None;
                        }
                    }
                }
            }
            if query.pending.is_none()
                && (mode == DiskReadingMode::Passive || query.last.is_none())
                && !readings.unavailable.contains(mount)
            {
                // clone: the detached query thread needs its own runner reference.
                let runner = Arc::clone(&self.runner);
                let path = PathBuf::from(mount);
                let (sender, result) = mpsc::sync_channel(1);
                let _thread = std::thread::Builder::new()
                    .name(String::from("myxstream-disk-usage"))
                    .spawn(move || {
                        let _sent = sender.send(runner.filesystem_usage(&path));
                    });
                query.pending = Some((now, result));
            }
            if let Some(reading) = &query.last {
                // clone: the returned readings own mount keys apart from the query table.
                readings.values.insert(mount.clone(), *reading);
            } else if query
                .pending
                .as_ref()
                .is_some_and(|(started, _)| now.duration_since(*started) < DISK_QUERY_TIMEOUT)
            {
                // clone: the snapshot result owns mount names independently of the query cache.
                readings.starting.insert(mount.clone());
            }
        }
        if mode == DiskReadingMode::Passive {
            queries.retain(|mount, query| mounts.contains(mount) || query.pending.is_some());
        }
        readings
    }
}

pub(crate) fn application_data_home(
    desktop: Option<PathBuf>,
    daemon: Option<PathBuf>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    desktop
        .filter(|path| path.is_absolute())
        .or_else(|| daemon.filter(|path| path.is_absolute()))
        .or_else(|| {
            home.filter(|path| path.is_absolute())
                .map(|home| home.join(".local/share"))
        })
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct SnapshotOutput {
    code: i32,
    stdout: Vec<u8>,
}

#[async_trait]
trait SnapshotRunner: Send + Sync + fmt::Debug {
    async fn run(&self, argv: &[&str]) -> Result<SnapshotOutput, ()>;
    fn tool_available(&self, tool: &str) -> bool;
    fn session_available(&self) -> bool;
    fn virtual_keyboard_available(&self) -> bool;
    fn filesystem_usage(&self, _path: &Path) -> Option<UsageReading> {
        None
    }
}

#[derive(Debug)]
struct SystemSnapshotRunner;

#[async_trait]
impl SnapshotRunner for SystemSnapshotRunner {
    async fn run(&self, argv: &[&str]) -> Result<SnapshotOutput, ()> {
        let (program, arguments) = argv.split_first().ok_or(())?;
        let mut command = Command::new(program);
        command.args(arguments);
        let output =
            bounded_process::run(&mut command, COMMAND_TIMEOUT, MAX_OUTPUT, Some(MAX_OUTPUT))
                .await
                .map_err(|_| ())?;
        Ok(SnapshotOutput {
            code: output.status.code().unwrap_or(1),
            stdout: output.stdout,
        })
    }

    fn tool_available(&self, tool: &str) -> bool {
        std::env::var_os("PATH").is_some_and(|paths| {
            std::env::split_paths(&paths).any(|directory| directory.join(tool).is_file())
        })
    }

    fn session_available(&self) -> bool {
        std::env::var_os("WAYLAND_DISPLAY").is_some()
            || std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
    }

    fn virtual_keyboard_available(&self) -> bool {
        crate::omarchy_actions::virtual_keyboard_available()
    }

    fn filesystem_usage(&self, path: &Path) -> Option<UsageReading> {
        let stats = rustix::fs::statvfs(path).ok()?;
        let total_bytes = stats.f_blocks.checked_mul(stats.f_frsize)?;
        let free_bytes = stats.f_bfree.checked_mul(stats.f_frsize)?;
        let available_bytes = stats.f_bavail.checked_mul(stats.f_frsize)?;
        filesystem_reading(total_bytes, free_bytes, available_bytes)
    }
}

fn filesystem_reading(
    total_bytes: u64,
    free_bytes: u64,
    available_bytes: u64,
) -> Option<UsageReading> {
    let used_bytes = total_bytes.checked_sub(free_bytes)?;
    let visible_bytes = used_bytes.checked_add(available_bytes)?;
    (visible_bytes > 0).then(|| UsageReading {
        used_bytes,
        total_bytes,
        percent: ceil_percent(used_bytes, visible_bytes),
    })
}

/// `df` rounds its use percentage up.
fn ceil_percent(numerator: u64, denominator: u64) -> u8 {
    let whole = numerator.saturating_mul(100).div_ceil(denominator);
    u8::try_from(whole.min(100)).unwrap_or(100)
}

fn capabilities(output: &SnapshotOutput) -> BTreeSet<String> {
    if output.code != 0 {
        return BTreeSet::new();
    }
    let Ok(value) = serde_json::from_slice::<Value>(&output.stdout) else {
        return BTreeSet::new();
    };
    value
        .get("commands")
        .and_then(Value::as_array)
        .filter(|rows| rows.len() <= 2048)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.get("route").and_then(Value::as_str))
                .filter(|route| route.len() <= 255)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn integration_state(wanted: &BTreeSet<String>, cache: &IntegrationCache) -> IntegrationState {
    let Some(capabilities) = cache.capabilities.as_ref() else {
        return IntegrationState::Ready(Vec::new());
    };
    IntegrationState::Ready(
        OPERATIONS
            .iter()
            .filter(|(operation, route)| {
                wanted.contains(*operation) && capabilities.contains(*route)
            })
            .map(|(operation, _)| IntegrationOperation {
                operation: (*operation).to_owned(),
                enabled: cache.toggles.get(*operation).copied().flatten(),
            })
            .collect(),
    )
}

/// The editor's rows from the desktop entries, with
/// external-text admission and the bounded result.
fn application_rows(
    roots: &[PathBuf],
    runner: &dyn SnapshotRunner,
    invalid_ids: &mut Vec<OsString>,
) -> ApplicationRows {
    let mut found = BTreeMap::<String, (DesktopApplication, String)>::new();
    let mut browser_entries = BTreeSet::new();
    for (id, path) in omarchy_entries::files(roots) {
        let Some(desktop_id) = id.to_str().and_then(|id| DesktopId::new(id).ok()) else {
            invalid_ids.push(id);
            continue;
        };
        let id = desktop_id.as_str();
        let Some(entry) = omarchy_entries::read(&path) else {
            continue;
        };
        if entry.get("MimeType").is_some_and(|value| {
            value
                .split(';')
                .any(|mime| mime == "x-scheme-handler/https")
        }) {
            browser_entries.insert(id.to_owned());
        }
        if found.contains_key(id) {
            continue;
        }
        if !omarchy_entries::visible(&entry, |tool| runner.tool_available(tool)) {
            continue;
        }
        let name = entry.get("Name").map_or("", |value| value.trim());
        let Some(name) = normalise_name(name, id) else {
            continue;
        };
        let Some(wm_class) = identifier_text(entry.get("StartupWMClass").map(String::as_str))
        else {
            continue;
        };
        let executable = entry
            .get("Exec")
            .and_then(|value| value.split_whitespace().next())
            .and_then(|value| Path::new(value).file_name())
            .map(|value| value.to_string_lossy().into_owned());
        let Some(executable) = identifier_text(executable.as_deref()) else {
            continue;
        };
        let sort_name = casefold(name.as_str());
        found.insert(
            id.to_owned(),
            (
                DesktopApplication {
                    id: desktop_id,
                    name,
                    wm_class,
                    executable,
                },
                sort_name,
            ),
        );
    }
    let mut applications = found.into_values().collect::<Vec<_>>();
    applications.sort_by(|(left, left_name), (right, right_name)| {
        left_name
            .cmp(right_name)
            .then_with(|| left.id.cmp(&right.id))
    });
    applications.truncate(MAX_APPLICATIONS);
    let browser_ids = applications
        .iter()
        .filter(|(application, _)| browser_entries.contains(application.id.as_str()))
        .map(|(application, _)| application.id.clone()) // clone: applications and browserIds independently own the desktop id.
        .collect();
    ApplicationRows {
        applications: applications
            .into_iter()
            .map(|(application, _)| application)
            .collect(),
        browser_ids,
    }
}

fn normalise_name(value: &str, fallback: &str) -> Option<EntryText> {
    crate::external_text::normalise_external(value, fallback)
}

fn identifier_text(value: Option<&str>) -> Option<EntryText> {
    value
        .map(str::trim)
        .and_then(|value| EntryText::new(value).ok())
        .or_else(|| EntryText::new("").ok())
}

fn sample_cpu(proc_root: &Path, previous: &Mutex<Option<(u64, u64)>>) -> (Option<u8>, bool) {
    // The aggregate `cpu` line needs at least six counters; the first
    // eight are summed and `idle + iowait` (the fourth and fifth) is idle.
    let counters = || {
        let stat = fs::read_to_string(proc_root.join("stat")).ok()?;
        let mut fields = stat.lines().next()?.split_whitespace();
        if fields.next() != Some("cpu") {
            return None;
        }
        let mut values = [0_u64; 8];
        let mut count = 0;
        for (slot, field) in values.iter_mut().zip(fields.by_ref()) {
            *slot = field.parse().ok()?;
            count += 1;
        }
        if count < 6 {
            return None;
        }
        let total = values
            .iter()
            .try_fold(0_u64, |sum, value| sum.checked_add(*value))?;
        let idle = values[3].checked_add(values[4])?;
        Some((total, idle))
    };
    let Some((total, idle)) = counters() else {
        if let Ok(mut slot) = previous.lock() {
            *slot = None;
        }
        return (None, false);
    };
    let Ok(mut previous) = previous.lock() else {
        return (None, false);
    };
    let before = previous.replace((total, idle));
    let Some((old_total, old_idle)) = before else {
        return (None, true);
    };
    let reading = total
        .checked_sub(old_total)
        .zip(idle.checked_sub(old_idle))
        .filter(|(total_delta, idle_delta)| *total_delta > 0 && idle_delta <= total_delta)
        .map(|(total_delta, idle_delta)| round_percent(total_delta - idle_delta, total_delta));
    (reading, reading.is_none())
}

/// The last parsable `MemTotal` and `MemAvailable` lines win.
fn memory(proc_root: &Path) -> Option<UsageReading> {
    let (mut total, mut available) = (None, None);
    let meminfo = fs::read_to_string(proc_root.join("meminfo")).ok()?;
    for line in meminfo.lines() {
        if let Some((name, value)) = line.split_once(':')
            && let Some(slot) = match name {
                "MemTotal" => Some(&mut total),
                "MemAvailable" => Some(&mut available),
                _ => None,
            }
            && let Some(value) = value.split_whitespace().next()
            && let Ok(value) = value.parse::<u64>()
        {
            *slot = Some(value);
        }
    }
    let (total, available) = (total?, available?);
    let used = total.checked_sub(available)?;
    let total_bytes = total.checked_mul(1024)?;
    let used_bytes = used.checked_mul(1024)?;
    (total > 0 && available <= total).then(|| UsageReading {
        used_bytes,
        total_bytes,
        percent: round_percent(used, total),
    })
}

fn swap(proc_root: &Path) -> Option<UsageReading> {
    let (mut total, mut free) = (None, None);
    let meminfo = fs::read_to_string(proc_root.join("meminfo")).ok()?;
    for line in meminfo.lines() {
        if let Some((name, value)) = line.split_once(':')
            && let Some(slot) = match name {
                "SwapTotal" => Some(&mut total),
                "SwapFree" => Some(&mut free),
                _ => None,
            }
            && let Some(value) = value.split_whitespace().next()
            && let Ok(value) = value.parse::<u64>()
        {
            *slot = Some(value);
        }
    }
    let (total, free) = (total?, free?);
    let used = total.checked_sub(free)?;
    Some(UsageReading {
        used_bytes: used.checked_mul(1024)?,
        total_bytes: total.checked_mul(1024)?,
        percent: if total == 0 {
            0
        } else {
            round_percent(used, total)
        },
    })
}

fn temperature(hwmon_root: &Path, thermal_root: &Path) -> Option<i16> {
    let mut devices = fs::read_dir(hwmon_root)
        .map(|entries| entries.flatten().collect::<Vec<_>>())
        .unwrap_or_default();
    devices.sort_by_key(fs::DirEntry::file_name);
    for device in devices {
        let path = device.path();
        let Ok(name) = fs::read_to_string(path.join("name")) else {
            continue;
        };
        if !matches!(name.trim(), "k10temp" | "zenpower" | "coretemp") {
            continue;
        }
        let Ok(entries) = fs::read_dir(&path) else {
            continue;
        };
        let mut inputs = entries.flatten().collect::<Vec<_>>();
        inputs.sort_by_key(fs::DirEntry::file_name);
        let preferred = inputs.iter().find(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Some(prefix) = name.strip_suffix("_input") else {
                return false;
            };
            fs::read_to_string(path.join(format!("{prefix}_label")))
                .is_ok_and(|label| matches!(label.trim(), "Package id 0" | "Tctl" | "Tdie"))
        });
        let Some(input) = preferred.or_else(|| {
            inputs.iter().find(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with("temp") && name.ends_with("_input")
            })
        }) else {
            continue;
        };
        if let Some(value) = millidegrees(&input.path()) {
            return Some(value);
        }
    }
    millidegrees(&thermal_root.join("thermal_zone0/temp"))
}

fn millidegrees(path: &Path) -> Option<i16> {
    let value = fs::read_to_string(path).ok()?.trim().parse::<i64>().ok()?;
    i16::try_from(value.div_euclid(1000)).ok()
}

fn round_percent(numerator: u64, denominator: u64) -> u8 {
    let scaled = numerator.saturating_mul(100);
    let whole = scaled / denominator;
    let remainder = scaled % denominator;
    let rounded = match remainder.saturating_mul(2).cmp(&denominator) {
        std::cmp::Ordering::Greater => whole.saturating_add(1),
        std::cmp::Ordering::Equal if whole % 2 == 1 => whole.saturating_add(1),
        _ => whole,
    };
    u8::try_from(rounded.min(100)).unwrap_or(100)
}

fn battery(power_root: &Path) -> Option<BatteryReading> {
    let mut entries = fs::read_dir(power_root).ok()?.flatten().collect::<Vec<_>>();
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let Ok(kind) = fs::read_to_string(path.join("type")) else {
            continue;
        };
        if kind.trim() != "Battery" {
            continue;
        }
        if fs::read_to_string(path.join("scope")).is_ok_and(|scope| scope.trim() == "Device") {
            continue;
        }
        let Ok(capacity) = fs::read_to_string(path.join("capacity")) else {
            continue;
        };
        let Ok(capacity) = capacity.trim().parse::<u8>() else {
            continue;
        };
        if capacity > 100 {
            continue;
        }
        let status = fs::read_to_string(path.join("status"))
            .unwrap_or_default()
            .trim()
            .to_owned();
        return Some(BatteryReading { capacity, status });
    }
    None
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    clippy::float_cmp,
    reason = "the fixtures assert known members and exactly decoded values, and fail loudly"
)]
mod tests;
