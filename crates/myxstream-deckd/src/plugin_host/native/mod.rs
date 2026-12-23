//! Native plugin launch and supervision behind the SDK `ActionProvider`.

mod endpoint;
mod log;
mod orphans;
mod process;
#[cfg(test)]
pub(crate) mod tests;

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, ErrorKind};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use endpoint::Endpoint;
pub(crate) use endpoint::Issuer as PageEndpoint;
pub(super) use endpoint::Ticket;
pub(super) use log::path as log_path;
use log::{Journal, Log};
use myxstream_actions::PluginUuid;
use myxstream_core::secret::Secret;
use myxstream_core::values::{Id, PackageId};
use myxstream_plugins::launch::{NativeRegistration, ProcessSpawn, RegistrationPlatform};
use myxstream_plugins::sdk_provider::{InstallationProfile, SdkProvider};
pub(crate) use orphans::{Recovery, reap as reap_orphans};
use process::{Group, group_gone};
use rustix::process::Pid;
use tokio::net::{TcpStream, unix::pipe::Receiver};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinHandle, spawn_blocking};
use tokio::time::{Instant, sleep_until};

use crate::desktop::DesktopHomes;

const LOG_QUEUE: usize = 32;
const REGISTRATION_WAIT: Duration = Duration::from_secs(60);

/// One native plugin launch. The package folder and selected native entry
/// come from manifest admission.
pub(crate) struct Launch {
    pub(crate) profile: InstallationProfile,
    pub(crate) entry: PathBuf,
}

/// The outcome after the host has closed the socket and cleaned up the group.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum End {
    Requested,
    ProcessExited,
    SocketClosed,
    EndpointClosed,
}

#[derive(Clone, Copy)]
pub(super) struct Death {
    pub(super) at: Instant,
    pub(super) registered: Option<Instant>,
}

#[derive(Clone, Copy)]
pub(super) enum Progress {
    Starting,
    NotResponding,
    Registered,
    Ending(Option<Death>),
    Finished(Option<Death>),
}

struct Report {
    progress: watch::Sender<Progress>,
    changes: watch::Sender<()>,
    group: Arc<OnceLock<Pid>>,
}

impl Report {
    fn publish(&self, progress: Progress) {
        self.progress.send_replace(progress);
        self.changes.send_replace(());
    }
}

pub(crate) struct NativeHost {
    endpoint: Endpoint,
    runs: HashMap<PackageId, Run>,
    blocked: HashMap<PackageId, Pid>,
    journals: HashMap<PackageId, Journal>,
    changes: watch::Sender<()>,
    state: PathBuf,
    provider: Arc<SdkProvider>,
    spawner: Arc<dyn ProcessSpawn>,
    environment: Arc<[(OsString, OsString)]>,
}

impl NativeHost {
    pub(crate) async fn bind(
        state: PathBuf,
        provider: Arc<SdkProvider>,
        spawner: Arc<dyn ProcessSpawn>,
        environment: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> io::Result<Self> {
        Ok(Self {
            endpoint: Endpoint::bind().await?,
            runs: HashMap::new(),
            blocked: HashMap::new(),
            journals: HashMap::new(),
            changes: watch::channel(()).0,
            state,
            provider,
            spawner,
            environment: launch_env(environment).collect(),
        })
    }

    pub(super) fn page_endpoint(&self) -> PageEndpoint {
        // clone: the endpoint owns the listener and the inspector backend can issue tickets.
        self.endpoint.issuer().clone()
    }

    #[cfg(any(test, feature = "dev-harness"))]
    pub(crate) async fn start(&mut self, launch: Launch) -> io::Result<()> {
        self.start_run(launch, false, None).await
    }

    pub(crate) async fn start_prepared(
        &mut self,
        launch: Launch,
        node: Option<PathBuf>,
    ) -> io::Result<()> {
        self.start_run(launch, true, node).await
    }

    pub(crate) fn running(&self, package: &PackageId) -> bool {
        matches!(
            self.progress(package),
            Some(Progress::Starting | Progress::NotResponding | Progress::Registered)
        )
    }

    pub(crate) fn has_run(&self, package: &PackageId) -> bool {
        self.runs.contains_key(package)
    }

    pub(super) fn load_recovery(&mut self, outcomes: BTreeMap<PackageId, Recovery>) {
        self.blocked.extend(
            outcomes
                .into_iter()
                .filter_map(|(id, outcome)| match outcome {
                    Recovery::Blocked(group) => Some((id, group)),
                    _ => None,
                }),
        );
    }

    pub(super) fn is_blocked(&self, package: &PackageId) -> bool {
        self.blocked.contains_key(package)
    }

    pub(super) fn journal_deadline(&self) -> Option<Instant> {
        self.journals.values().filter_map(Journal::deadline).min()
    }

    pub(super) fn report_journals(&mut self, installed: impl Fn(&PackageId) -> bool) {
        let now = Instant::now();
        self.journals.retain(|id, journal| {
            journal.report(now);
            installed(id) || journal.deadline().is_some()
        });
    }

    pub(super) fn forget_journal(&mut self, id: &PackageId) {
        self.journals.remove(id);
    }

    /// Only after the run task has joined its output drain.
    pub(super) fn remove_run_files(
        state: &std::path::Path,
        id: &PackageId,
    ) -> Result<(), myxstream_store::StoreError> {
        log::remove(state, id).and(myxstream_store::atomic::remove_recovery_file(
            state,
            &run_record(state, id),
        ))
    }

    /// A retry only probes for absence. An unowned reused PGID is never signalled here.
    pub(super) async fn check_cleanup(&mut self, package: &PackageId) -> bool {
        let Some(group) = self.blocked.get(package).copied() else {
            return true;
        };
        if !matches!(group_gone(group), Ok(true)) {
            return false;
        }
        self.blocked.remove(package);
        orphans::discard(run_record(&self.state, package)).await;
        true
    }

    pub(super) fn changes(&self) -> watch::Receiver<()> {
        self.changes.subscribe()
    }

    pub(super) fn progress(&self, package: &PackageId) -> Option<Progress> {
        self.runs.get(package).map(|run| *run.progress.borrow())
    }

    pub(super) async fn finished(&mut self, package: &PackageId) -> io::Result<End> {
        self.finish(package, false).await
    }

    async fn start_run(
        &mut self,
        mut launch: Launch,
        prepared_profile: bool,
        node: Option<PathBuf>,
    ) -> io::Result<()> {
        let package = launch.profile.package.clone(); // clone: the host tracks the run by folder id.
        if self.has_run(&package) || self.is_blocked(&package) {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "plugin already started",
            ));
        }
        let ticket = self.endpoint.issue().await?;
        let port = self.endpoint.port();
        let state = self.state.clone(); // clone: this run owns its state root.
        let journal = self
            .journals
            .entry(package.clone()) // clone: the host indexes the journal by package id.
            .or_insert_with(|| Journal::new(package.clone())) // clone: dropped-line reports own their package id.
            .clone(); // clone: the drain shares the rate window with the host across launches.
        let provider = Arc::clone(&self.provider); // clone: the run uses the same SDK actor.
        let spawner = Arc::clone(&self.spawner); // clone: each run owns the injected edge.
        let environment = Arc::clone(&self.environment); // clone: the supervisor retains the inherited environment.
        let (stop, stopping) = oneshot::channel();
        let (ready, started) = oneshot::channel();
        let (sender, progress) = watch::channel(Progress::Starting);
        let group = Arc::new(OnceLock::new());
        let report = Report {
            progress: sender,
            changes: self.changes.clone(), // clone: the run wakes the host's transaction actor.
            group: Arc::clone(&group),     // clone: the run publishes the group to the join owner.
        };
        let task = tokio::spawn(async move {
            let installation = launch.profile.installation.clone(); // clone: supervision detaches this installation.
            launch.profile.admitted = launch
                .profile
                .manifest
                .actions
                .iter()
                .flat_map(|action| {
                    action
                        .controllers
                        .iter()
                        .map(|controller| (action.uuid.as_str().to_owned(), *controller))
                })
                .collect();
            let prepared =
                Setup::prepare(&launch.profile, launch.entry, state, port, node, journal).await;
            let prepared = match prepared {
                Ok(prepared) => prepared,
                Err(error) => {
                    let _ = ready.send(Err(error));
                    return Ok(End::Requested);
                }
            };
            // The public wire payload keeps the optional manifest UUID.
            // The action catalogue uses the package's folder identity.
            launch.profile.manifest.uuid = Some(PluginUuid::new(launch.profile.package.as_str()));
            if !prepared_profile
                && let Err(error) = provider.prepare_installed(launch.profile).await
            {
                let _ = provider.detach(&installation).await;
                let _ = ready.send(Err(io::Error::other(error)));
                return Ok(End::Requested);
            }
            let result = supervise(
                prepared,
                (Arc::as_ref(&spawner), &environment),
                &provider,
                installation.clone(), // clone: the session and cleanup both own the installation id.
                ticket,
                stopping,
                (ready, prepared_profile, &report),
            )
            .await;
            if !prepared_profile {
                let _ = provider.detach(&installation).await;
            }
            result
        });
        self.runs.insert(
            package.clone(), // clone: the starter removes an unsuccessful run by package id.
            Run {
                stop: Some(stop),
                task,
                progress,
                group,
            },
        );
        let result = started
            .await
            .map_err(io::Error::other)
            .and_then(std::convert::identity);
        if result.is_err() {
            let _ = self.finish(&package, true).await;
        }
        result
    }

    pub(crate) async fn stop(&mut self, package: &PackageId) -> io::Result<End> {
        self.finish(package, true).await
    }

    async fn finish(&mut self, package: &PackageId, stop: bool) -> io::Result<End> {
        // Keep the run in the table while waiting. A cancelled waiter cannot
        // let another start overwrite the old run's log or run record.
        let run = self
            .runs
            .get_mut(package)
            .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "plugin has no run"))?;
        if stop && let Some(send) = run.stop.take() {
            let _ = send.send(());
        }
        let result = (&mut run.task)
            .await
            .map_err(io::Error::other)
            .and_then(std::convert::identity);
        if let Some(run) = self.runs.remove(package)
            && result.is_err()
            && let Some(group) = run.group.get()
        {
            self.blocked.insert(package.to_owned(), *group);
        }
        result
    }

    pub(crate) async fn close(self) -> io::Result<()> {
        let mut finished = Vec::with_capacity(self.runs.len());
        for (_, Run { stop, task, .. }) in self.runs {
            drop(stop);
            finished.push(task);
        }
        let mut result = if self
            .blocked
            .values()
            .any(|pid| !matches!(group_gone(*pid), Ok(true)))
        {
            Err(io::Error::other("plugin group cleanup was not confirmed"))
        } else {
            Ok(())
        };
        for task in finished {
            if let Err(error) = task
                .await
                .map_err(io::Error::other)
                .and_then(std::convert::identity)
            {
                result = Err(error);
            }
        }
        self.endpoint.close().await;
        result
    }
}

struct Run {
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<io::Result<End>>,
    progress: watch::Receiver<Progress>,
    group: Arc<OnceLock<Pid>>,
}

struct Setup {
    package: PackageId,
    state: PathBuf,
    record: PathBuf,
    folder: PathBuf,
    entry: PathBuf,
    node: Option<PathBuf>,
    port: u16,
    uuid: String,
    version: String,
    language: String,
    platform: RegistrationPlatform,
    log: Log,
    name: String,
}

impl Setup {
    async fn prepare(
        profile: &InstallationProfile,
        entry: PathBuf,
        state: PathBuf,
        port: u16,
        node: Option<PathBuf>,
        journal: Journal,
    ) -> io::Result<Self> {
        let folder = profile.package_root.clone(); // clone: the profile keeps the package root.
        let name = profile.package.as_str();
        if folder.file_name() != Some(OsStr::new(&format!("{name}.sdPlugin"))) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "plugin folder does not match its id",
            ));
        }
        let uuid = profile
            .manifest
            .uuid
            .as_ref()
            .map_or(name, |uuid| uuid.as_str())
            .to_owned();
        let version = profile.manifest.version.clone(); // clone: the launch encodes the same version.
        let language = profile.language.clone(); // clone: the launch encodes the supported locale.
        let record = run_record(&state, &profile.package);
        let is_node = node.is_some();
        let (folder, entry, platform, log, state) = spawn_blocking(move || -> io::Result<_> {
            let (folder, entry) = resolve_entry(&folder, &entry)?;
            let platform = if is_node {
                RegistrationPlatform::Node
            } else {
                RegistrationPlatform::Linux(process::kernel_release()?)
            };
            let log = Log::open(&state, journal)?;
            Ok((folder, entry, platform, log, state))
        })
        .await??;
        Ok(Self {
            package: profile.package.clone(), // clone: supervision reports the run's package id.
            state,
            record,
            folder,
            entry,
            node,
            port,
            uuid,
            version,
            language,
            platform,
            log,
            name: profile.manifest.name.clone(), // clone: the run log owns the display name.
        })
    }

    fn spawn(
        &self,
        spawner: &dyn ProcessSpawn,
        environment: &[(OsString, OsString)],
        value: &Secret<String>,
        info: &str,
    ) -> io::Result<(Group, Receiver)> {
        let (read, output) = std::io::pipe()?;
        let input = Receiver::from_owned_fd(OwnedFd::from(read))?;
        let child_signals = Group::watch_exits()?;
        let mut command = Command::new(self.node.as_deref().unwrap_or(&self.entry));
        if self.node.is_some() {
            command.arg(&self.entry);
        }
        command
            .args([
                "-port",
                &self.port.to_string(),
                "-pluginUUID",
                value.expose(),
                "-registerEvent",
                "registerPlugin",
                "-info",
                info,
            ])
            .current_dir(&self.folder)
            .env_clear()
            .envs(environment.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::null())
            .stdout(Stdio::from(output.try_clone()?))
            .stderr(Stdio::from(output))
            .process_group(0)
            .kill_on_drop(true);
        let child = spawner.spawn(&mut command)?;
        Ok((Group::new(child, child_signals)?, input))
    }
}

fn resolve_entry(folder: &Path, entry: &Path) -> io::Result<(PathBuf, PathBuf)> {
    if entry.is_absolute() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "plugin entry must be relative",
        ));
    }
    let folder = fs::canonicalize(folder)?;
    let executable = fs::canonicalize(folder.join(entry))?;
    if !executable.starts_with(&folder) || !fs::metadata(&executable)?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "plugin entry is outside its folder or is not a file",
        ));
    }
    Ok((folder, executable))
}

fn launch_env(
    variables: impl IntoIterator<Item = (OsString, OsString)>,
) -> impl Iterator<Item = (OsString, OsString)> {
    let mut environment: BTreeMap<_, _> = variables.into_iter().collect();
    let homes = DesktopHomes::from_lookup(|name| environment.remove(OsStr::new(name)));
    environment.extend(
        homes
            .0
            .into_iter()
            .map(|(name, value)| (OsString::from(name), value)),
    );
    environment.retain(|key, _| !key.as_bytes().starts_with(b"MYXSTREAM_"));
    environment.into_iter()
}

async fn supervise(
    mut setup: Setup,
    spawn: (&dyn ProcessSpawn, &[(OsString, OsString)]),
    provider: &SdkProvider,
    installation: Id,
    ticket: Ticket,
    mut stop: oneshot::Receiver<()>,
    startup: (oneshot::Sender<io::Result<()>>, bool, &Report),
) -> io::Result<End> {
    let (ready, prepared_profile, report) = startup;
    let Ticket { value, connection } = ticket;
    let info = provider
        .native_launch_info(
            // clone: the record and its consumer each retain this identity data.
            prepared_profile.then(|| installation.clone()),
            std::mem::take(&mut setup.uuid),
            std::mem::take(&mut setup.version),
            std::mem::take(&mut setup.language),
            setup.platform.clone(), // clone: setup is still needed to start the child.
        )
        .await;
    let (mut group, input) = match info
        .map_err(io::Error::other)
        .and_then(|info| setup.spawn(spawn.0, spawn.1, &value, &info))
    {
        Ok(spawned) => spawned,
        Err(error) => {
            let _ = ready.send(Err(error));
            return Ok(End::Requested);
        }
    };
    let _ = report.group.set(group.id());
    let launched = Instant::now();
    let (log_tx, log_rx) = mpsc::channel(LOG_QUEUE);
    let (log_stop, log_stopping) = oneshot::channel();
    let output =
        tokio::spawn(
            setup
                .log
                .drain(input, log_rx, value, log_stopping, (setup.name, group.id())),
        );
    let recorded = group
        .write_record(setup.state, setup.record.clone()) // clone: cleanup keeps the published record path.
        .await;
    let remove = recorded.is_ok();
    let (end, death) = if ready.send(recorded).is_ok() && remove {
        monitor(
            &mut group,
            &mut stop,
            connection,
            provider,
            installation,
            log_tx,
            (launched, report, &setup.package),
        )
        .await
    } else {
        (End::Requested, None)
    };
    let stopped = group.stop().await;
    drop(group);
    let _ = log_stop.send(());
    let _ = output.await;

    if end != End::Requested {
        tracing::warn!(plugin = %setup.package, ?end, "plugin died");
    }
    let result = process::finish_record(stopped, remove.then_some(setup.record)).await;
    report.publish(Progress::Finished(death));
    result.map(|()| end)
}

fn run_record(state: &std::path::Path, id: &PackageId) -> PathBuf {
    state.join("plugin-runs").join(format!("{id}.json"))
}

async fn monitor(
    group: &mut Group,
    stop: &mut oneshot::Receiver<()>,
    mut connection: oneshot::Receiver<NativeRegistration<TcpStream>>,
    provider: &SdkProvider,
    installation: Id,
    log: mpsc::Sender<String>,
    lifecycle: (Instant, &Report, &PackageId),
) -> (End, Option<Death>) {
    let (launched, report, package) = lifecycle;
    let mut overdue = false;
    let registered = loop {
        tokio::select! {
            biased;
            _ = &mut *stop => return (End::Requested, None),
            _ = group.exited() => {
                let death = Some(Death { at: Instant::now(), registered: None });
                report.publish(Progress::Ending(death));
                return (End::ProcessExited, death);
            }
            registered = &mut connection => break registered,
            () = sleep_until(launched + REGISTRATION_WAIT), if !overdue => {
                overdue = true;
                report.publish(Progress::NotResponding);
            }
        }
    };
    let Ok(registered) = registered else {
        report.publish(Progress::Ending(None));
        return (End::EndpointClosed, None);
    };
    let registered_at = Instant::now();
    let mut session = registered.attach(
        installation,
        package.to_owned(),
        provider.session_sink(),
        log,
    );
    let mut running = provider.installed_session_changes();
    let mut confirmed = false;
    let end = loop {
        tokio::select! {
            biased;
            _ = &mut *stop => break End::Requested,
            _ = group.exited() => break End::ProcessExited,
            _ = session.ended() => break End::SocketClosed,
            registration = running.wait_for(|ids| ids.contains_key(package)), if !confirmed => {
                confirmed = true;
                if registration.is_ok() {
                    report.publish(Progress::Registered);
                }
            }
        }
    };
    let death = (end != End::Requested).then(|| Death {
        at: Instant::now(),
        registered: Some(registered_at),
    });
    report.publish(Progress::Ending(death));
    if end != End::SocketClosed {
        session.stop().await;
    }
    (end, death)
}

#[cfg(test)]
mod impl_tests;
