//! Installed-plugin transactions and their direct native sessions.
//!
//! `launch` translates installed manifests into provider and catalogue entries.
//! `removal` projects the locations affected by removal.
//! `rpc` exposes typed installed-store entry points.
//! `source` handles bounded package reads for inspection and installation.
//! `supervision` tracks the restart budget for each installation.
//! `publication` covers installed plugin views, action availability and lifecycle notifications.
//! `tests` covers the module's test fixtures.

mod publication;

mod launch;
mod removal;
mod rpc;
mod source;
mod supervision;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use myxstream_actions::manifest::Manifest;
use myxstream_core::prereqs::NodeVersion;
use myxstream_core::roots::Roots;
use myxstream_core::values::{Digest, Id, PackageId};
use myxstream_ipc::dto::deck::backup::{
    BackupPluginIds, BackupPluginLabels, MAX_BACKUP_PLUGIN_LABEL_CHARS, MAX_BACKUP_PLUGIN_LABELS,
};
use myxstream_ipc::dto::plugin::notifications::{
    InstallationRemovedParams, LifecycleChangedParams, RevisionParams,
};
use myxstream_ipc::dto::plugin::package::{ConfirmedPathParams, InspectParams};
use myxstream_ipc::dto::plugin::{PluginNotification, catalog, errors, installed as wire, package};
use myxstream_ipc::error::RpcError;
use myxstream_ipc::types::{BoundedVec, Count, ExternalText, Revision, is_forbidden_external};
use myxstream_plugins::launch::{NodeRuntime, ProcessSpawn};
use myxstream_plugins::package::report::BundledProfile;
use myxstream_plugins::package::unpack::{RuntimeKind, UnpackError};
use myxstream_plugins::sdk_provider::{CapabilityUse, SdkProvider};
use myxstream_plugins::stores::installed::{Entry, Error, MAX_PLUGINS, Staged, Store};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinHandle, spawn_blocking};
use tokio::time::{Instant, sleep_until, timeout_at};

use crate::assets::Library;
use crate::engine::Handle;
use crate::engine::assignments::{self, SettingsLifecycle};
use crate::render_scheduler::{ActionAvailability, InstalledActionOffers};

use super::backend::{PluginEventSink, PluginRuntimeHook};
use super::domain::{InstalledPackage, RealPluginDomain};
use super::native::{NativeHost, Progress};

pub(super) use rpc::register;
use source::{Budget, Source};
use supervision::Supervision;

const INSPECT_TIMEOUT: Duration = Duration::from_secs(20);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(45);
const INSTALL_PROFILE_QUEUE_TIMEOUT: Duration = Duration::from_secs(65);

type Answer<T> = oneshot::Sender<Result<T, RpcError>>;

enum Request {
    Install(ConfirmedPathParams, Arc<Budget>, Answer<wire::PluginResult>),
    Enable(PackageId, bool, Answer<wire::PluginResult>),
    Restart(PackageId, Answer<wire::PluginResult>),
    Preview(PackageId, Answer<wire::RemovalPreview>),
    Remove(wire::RemoveParams, Answer<wire::Removed>),
    InstallProfile(
        package::InstallProfileParams,
        Answer<package::InstallProfileResult>,
    ),
}

enum PackageChange {
    Installed,
    Removed,
    Lifecycle,
}

struct Queued {
    request: Request,
    admitted: oneshot::Sender<()>,
}

struct PublishedPackage {
    installation: Id,
    profiles: Result<Arc<[BundledProfile]>, RpcError>,
}

struct View {
    catalog: Result<catalog::ActionCatalog, RpcError>,
    list: wire::PluginList,
    node_version: Option<NodeVersion>,
    packages: Arc<BTreeMap<PackageId, PublishedPackage>>,
}

#[derive(Clone)]
pub(crate) struct Host {
    pub(crate) pages: super::native::PageEndpoint,
    requests: mpsc::Sender<Queued>,
    views: watch::Receiver<Arc<View>>,
    source: Arc<Source>,
    library: Library,
    domain: Arc<RealPluginDomain>,
    install_timeout: Duration,
}

pub(crate) struct Owner {
    stop: watch::Sender<bool>,
    task: JoinHandle<std::io::Result<()>>,
    engine: Handle,
    settings_task: JoinHandle<()>,
}

pub(crate) struct Seams {
    pub(crate) roots: Roots,
    pub(crate) sdk: Arc<SdkProvider>,
    pub(crate) spawner: Arc<dyn ProcessSpawn>,
    pub(crate) library: Library,
    pub(crate) domain: Arc<RealPluginDomain>,
    pub(crate) engine: Handle,
    pub(crate) display: Arc<ActionAvailability>,
    pub(crate) runtime: Arc<dyn PluginRuntimeHook>,
    pub(crate) events: Arc<dyn PluginEventSink>,
    pub(crate) shutdown: watch::Receiver<bool>,
    #[cfg(test)]
    pub(crate) stage_probe: Option<Arc<dyn Fn() + Send + Sync>>,
    #[cfg(test)]
    pub(crate) stop_probe: Option<Arc<dyn Fn() -> StopProbe + Send + Sync>>,
    #[cfg(test)]
    pub(crate) install_timeout: Option<Duration>,
}

struct State {
    seams: Seams,
    host: NativeHost,
    // The transaction actor is the sole caller. The mutex lets its blocking
    // worker borrow the store while the actor retains ownership between calls.
    disk: Arc<Mutex<Store>>,
    settings: Arc<SettingsLifecycle>,
    source: Arc<Source>,
    views: watch::Sender<Arc<View>>,
    plugins: BTreeMap<PackageId, Plugin>,
    unavailable: BTreeSet<PackageId>,
    node: Option<NodeRuntime>,
    stop: watch::Receiver<bool>,
}

struct Plugin {
    record: Entry,
    id: Id,
    manifest: Option<Manifest>,
    entry: Option<PathBuf>,
    runtime: RuntimeKind,
    declared_capabilities: Vec<&'static str>,
    observations: CapabilityUse,
    capability_retry: Option<CapabilityRetry>,
    icons: launch::Icons,
    profiles: Result<Arc<[BundledProfile]>, RpcError>,
    failure: Option<StartFailure>,
    supervision: Supervision,
}

enum StartFailure {
    NeedsNode(Option<NodeVersion>),
    Manifest,
    Launch,
    EarlyExit,
}

struct RunFields {
    status: wire::Status,
    failure: Option<String>,
    used_unprovided_capabilities: wire::ObservedCapabilities,
}

impl RunFields {
    fn differs_from(&self, row: &wire::Plugin) -> bool {
        self.status != row.status
            || self.failure != row.failure
            || self.used_unprovided_capabilities != row.used_unprovided_capabilities
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum StartupError {
    #[error("the installed plugin store worker failed: {0}")]
    Worker(#[from] tokio::task::JoinError),
    #[error("the installed plugin store could not open: {0}")]
    Store(#[from] Error),
    #[error("the native plugin endpoint could not open: {0}")]
    Endpoint(#[from] std::io::Error),
}

async fn wait_for_stop(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stopping| *stopping).await;
}

impl Owner {
    pub(crate) async fn start(seams: Seams) -> Result<(Self, Host), StartupError> {
        let (store, host) = match Self::open(&seams).await {
            Ok(opened) => opened,
            Err(error) => {
                seams.display.installed_host_failed();
                tracing::error!(%error, "installed plugin startup failed");
                return Err(error);
            }
        };
        let source = Arc::new(Source::new(&seams));
        #[cfg(test)]
        let install_timeout = seams.install_timeout.unwrap_or(INSTALL_TIMEOUT);
        #[cfg(not(test))]
        let install_timeout = INSTALL_TIMEOUT;
        let (views, reader) = watch::channel(Arc::new(View {
            catalog: builtin_catalog(seams.engine.committed().revision),
            node_version: None,
            packages: Arc::default(),
            list: wire::PluginList {
                revision: seams.engine.committed().revision,
                plugins: Vec::new(),
            },
        }));
        let (stop, stopped) = watch::channel(false);
        let domain = Arc::clone(&seams.domain); // clone: the published read path shares the domain.
        let library = seams.library.clone(); // clone: the inspect worker and transaction actor share the artwork gate.
        let pages = host.page_endpoint();
        let (settings, settings_task) = SettingsLifecycle::start(
            seams.roots.clone(), // clone: the settings lifecycle owns its worker roots.
        );
        let engine = seams.engine.clone(); // clone: the owner disconnects the worker when it closes.
        settings.attach(&engine).await;
        let mut state = State {
            seams,
            node: None,
            stop: stopped,
            // clone: requests and transaction state share bounded staging.
            source: Arc::clone(&source),
            views,
            host,
            disk: Arc::new(Mutex::new(store)),
            settings,
            plugins: BTreeMap::new(),
            unavailable: BTreeSet::new(),
        };
        let (requests, inbox) = mpsc::channel(32);
        state.recover_removals().await;
        state.restore().await;
        let task = tokio::spawn(state.run(inbox));
        Ok((
            Self {
                stop,
                task,
                engine,
                settings_task,
            },
            Host {
                pages,
                requests,
                views: reader,
                source,
                library,
                domain,
                install_timeout,
            },
        ))
    }

    async fn open(seams: &Seams) -> Result<(Store, NativeHost), StartupError> {
        // clone: the blocking worker retains its own resolved roots.
        let roots = seams.roots.clone();
        let store = spawn_blocking(move || Store::open(&roots)).await??;
        let mut host = NativeHost::bind(
            seams.roots.state_dir().to_path_buf(),
            Arc::clone(&seams.sdk), // clone: SDK events and runs use the same provider.
            Arc::clone(&seams.spawner), // clone: the host owns the spawn seam for each run.
            std::env::vars_os(),
        )
        .await?;
        if seams.spawner.reaps_orphans() {
            host.load_recovery(
                super::native::reap_orphans(
                    seams.roots.state_dir().to_path_buf(),
                    seams.roots.installed_plugins_dir(),
                )
                .await,
            );
        }
        Ok((store, host))
    }

    pub(crate) async fn close(mut self) -> std::io::Result<()> {
        self.stop.send_replace(true);
        let stopped = self.task.await;
        self.engine.clear_assignment_settings();
        let Ok(joined) =
            tokio::time::timeout(Duration::from_secs(5), &mut self.settings_task).await
        else {
            self.settings_task.abort();
            let _ = self.settings_task.await;
            return Err(std::io::Error::other(
                "plugin settings worker stop timed out",
            ));
        };
        joined?;
        stopped?
    }
}

impl Host {
    async fn ask<T>(&self, request: impl FnOnce(Answer<T>) -> Request) -> Result<T, RpcError> {
        let (answer, reply) = oneshot::channel();
        let request = request(answer);
        let timeout = match request {
            Request::InstallProfile(..) => INSTALL_PROFILE_QUEUE_TIMEOUT,
            _ => INSPECT_TIMEOUT,
        };
        self.enqueue(request, &Budget::new(timeout)).await?;
        reply
            .await
            .map_err(|_| errors::package_store_unavailable())?
    }

    async fn enqueue(&self, request: Request, budget: &Budget) -> Result<(), RpcError> {
        let (admitted, ready) = oneshot::channel();
        timeout_at(budget.deadline, async {
            self.requests
                .send(Queued { request, admitted })
                .await
                .map_err(|_| errors::package_store_unavailable())?;
            ready.await.map_err(|_| errors::package_store_unavailable())
        })
        .await
        .map_err(|_| wire::operation_expired())?
    }

    async fn install(&self, params: ConfirmedPathParams) -> Result<wire::PluginResult, RpcError> {
        let budget = Arc::new(Budget::new(self.install_timeout));
        let (answer, mut reply) = oneshot::channel();
        let transaction_budget = Arc::clone(&budget); // clone: the request and caller race one deadline.
        self.enqueue(
            Request::Install(params, transaction_budget, answer),
            &budget,
        )
        .await?;
        let response = match timeout_at(budget.deadline, &mut reply).await {
            Ok(result) => result,
            Err(_) if budget.expire() => return Err(wire::operation_expired()),
            Err(_) => reply.await,
        };
        response.map_err(|_| errors::package_store_unavailable())?
    }

    async fn inspect(&self, params: InspectParams) -> Result<wire::Inspection, RpcError> {
        let budget = Arc::new(Budget::new(INSPECT_TIMEOUT));
        let deadline = budget.deadline;
        let staged = self
            .source
            .stage(PathBuf::from(params.path.as_str()), budget)
            .await?;
        let view = self.view();
        let library = self.library.clone(); // clone: the blocking worker retains the artwork gate.
        timeout_at(
            deadline,
            spawn_blocking(move || {
                let icon = launch::inspect_icon(&library, &staged.package.folder);
                let summary = launch::summary(staged.package.summary, view.node_version, icon)?;
                let previous_version = view
                    .list
                    .plugins
                    .iter()
                    .find(|plugin| plugin.id == summary.id)
                    .map(|plugin| plugin.version.clone()); // clone: the inspection owns its copied version.
                Ok(wire::Inspection {
                    summary,
                    sha256: staged.sha256,
                    previous_version,
                })
            }),
        )
        .await
        .map_err(|_| wire::operation_expired())?
        .map_err(|_| errors::package_store_unavailable())?
    }

    fn view(&self) -> Arc<View> {
        Arc::clone(&self.views.borrow()) // clone: reads release the watch lock before projecting a reply.
    }

    pub(super) fn catalog(&self) -> Result<catalog::ActionCatalog, RpcError> {
        self.view().catalog.clone() // clone: the reply owns its immutable projection.
    }

    fn list_profiles(
        &self,
        params: package::InstallationParams,
    ) -> Result<package::ListProfilesResult, RpcError> {
        let view = self.view();
        let package = view
            .packages
            .get(&params.installation_id)
            .ok_or_else(wire::not_installed)?;
        let profiles = package.profiles.as_ref().map_err(ToOwned::to_owned)?;
        self.domain
            .listed_profiles(params.installation_id, &package.installation, profiles)
    }

    pub(crate) fn list(&self) -> wire::PluginList {
        self.view().list.clone() // clone: the reply owns its immutable projection.
    }

    pub(crate) fn backup_plugin_labels(&self, packages: &BackupPluginIds) -> BackupPluginLabels {
        let view = self.view();
        let labels: Vec<_> = packages
            .as_slice()
            .iter()
            .take(MAX_BACKUP_PLUGIN_LABELS)
            .map(|id| {
                let plugin = view.list.plugins.iter().find(|plugin| &plugin.id == id)?;
                let name: String = plugin
                    .name
                    .trim()
                    .chars()
                    .take(MAX_BACKUP_PLUGIN_LABEL_CHARS)
                    .map(|character| {
                        if is_forbidden_external(character) {
                            char::REPLACEMENT_CHARACTER
                        } else {
                            character
                        }
                    })
                    .collect();
                let name = name.trim_end();
                if name.is_empty() {
                    return None;
                }
                ExternalText::new(name).ok()
            })
            .collect();
        if labels.iter().all(Option::is_none) {
            return BackupPluginLabels::default();
        }
        BackupPluginLabels::new(labels).unwrap_or_default()
    }
}

impl State {
    async fn disk<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Store) -> Result<T, RpcError> + Send + 'static,
    ) -> Result<T, RpcError> {
        with_store(&self.disk, operation).await
    }

    async fn restore(&mut self) {
        let records = self
            .disk(|store| {
                Ok(store
                    .entries()
                    .values()
                    .map(|entry| (entry.to_owned(), store.folder(&entry.id)))
                    .collect::<Vec<_>>())
            })
            .await
            .unwrap_or_default();
        for (record, folder) in records {
            if self.stopping() {
                break;
            }
            // clone: the record and its consumer each retain this identity data.
            let id = record.id.clone();
            let Ok(installation) = installation_id(&id) else {
                continue;
            };
            let plugin = match launch::load(
                &self.seams.library,
                folder,
                // clone: the record and its consumer each retain this identity data.
                record.clone(),
                // clone: the record and its consumer each retain this identity data.
                installation.clone(),
            )
            .await
            {
                Ok(plugin) => plugin,
                Err(error) => {
                    tracing::warn!(plugin = %id, kind = ?error.kind(), "installed plugin manifest unavailable");
                    Plugin {
                        record,
                        id: installation,
                        manifest: None,
                        entry: None,
                        runtime: RuntimeKind::Unsupported(
                            myxstream_plugins::package::unpack::UnsupportedRuntime::InvalidEntry,
                        ),
                        declared_capabilities: Vec::new(),
                        observations: CapabilityUse::default(),
                        capability_retry: None,
                        icons: launch::Icons::default(),
                        profiles: Err(errors::bundled_profile_unavailable()),
                        failure: Some(StartFailure::Manifest),
                        supervision: Supervision::default(),
                    }
                }
            };
            // clone: the record and its consumer each retain this identity data.
            self.plugins.insert(id.clone(), plugin);
            self.start_plugin(&id, false).await;
        }
        self.refresh();
        self.publish_view();
    }

    async fn run(mut self, mut inbox: mpsc::Receiver<Queued>) -> std::io::Result<()> {
        let mut running = self.seams.sdk.installed_session_changes();
        let mut runs = self.host.changes();
        let mut capabilities = self.seams.sdk.capability_use_changes();
        self.reconcile_runs().await;
        self.publish_capability_use().await;
        loop {
            let journal_at = self.host.journal_deadline();
            let capability_retry_at = self
                .plugins
                .values()
                .filter_map(|plugin| plugin.capability_retry.map(|retry| retry.at))
                .min();
            let retry_at = self
                .plugins
                .values()
                .filter_map(|plugin| plugin.supervision.retry_at)
                .min();
            tokio::select! {
                biased;
                () = wait_for_stop(&mut self.stop) => break,
                changed = runs.changed() => {
                    if changed.is_err() { break; }
                    self.reconcile_runs().await;
                }
                () = wait_to_retry(retry_at) => self.reconcile_runs().await,
                () = wait_to_retry(journal_at) => {
                    self.host.report_journals(|id| self.plugins.contains_key(id));
                }
                changed = capabilities.changed() => {
                    if changed.is_err() { break; }
                    self.publish_capability_use().await;
                }
                () = wait_to_retry(capability_retry_at) => {
                    self.publish_capability_use().await;
                }
                request = inbox.recv() => {
                    let Some(Queued { request, admitted }) = request else { break };
                    if admitted.send(()).is_ok() {
                        self.dispatch(request).await;
                    }
                }
                changed = running.changed() => {
                    if changed.is_err() { break; }
                    self.refresh_run_state(true);
                    self.publish_run_state().await;
                }
            }
        }
        let stopped = self.host.close().await;
        for plugin in self.plugins.values() {
            if self.seams.sdk.detach(&plugin.id).await.is_err() {
                break;
            }
        }
        record_capability_use(&self.disk, &mut self.plugins, true).await;
        stopped
    }

    async fn dispatch(&mut self, request: Request) {
        match request {
            Request::Install(params, budget, reply) => {
                let _ = reply.send(self.install(params, budget).await);
            }
            Request::Enable(id, enabled, reply) => {
                let _ = reply.send(self.enable(&id, enabled).await);
            }
            Request::Restart(id, reply) => {
                let _ = reply.send(self.restart(&id).await);
            }
            Request::Preview(id, reply) => {
                let _ = reply.send(self.preview(&id).await);
            }
            Request::Remove(params, reply) => {
                let _ = reply.send(self.remove(params).await);
            }
            Request::InstallProfile(params, reply) => {
                let _ = reply.send(self.install_profile(params).await);
            }
        }
    }

    async fn install(
        &mut self,
        params: ConfirmedPathParams,
        budget: Arc<Budget>,
    ) -> Result<wire::PluginResult, RpcError> {
        let path = PathBuf::from(params.path.as_str());
        let filename = path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or_else(myxstream_ipc::dto::deck::not_a_file)?
            .to_owned();
        // clone: the staging worker and final publication share one deadline.
        let staged = Arc::new(self.source.stage(path, Arc::clone(&budget)).await?);
        // clone: the publisher shares the staged folder until the cleanup worker joins.
        let worker_stage = Arc::clone(&staged);
        let result = self
            .install_staged(worker_stage, filename, &params.expected_sha256, budget)
            .await;
        spawn_blocking(move || drop(staged))
            .await
            .map_err(|_| errors::package_store_unavailable())?;
        result
    }

    async fn install_staged(
        &mut self,
        staged: Arc<Staged>,
        source_filename: String,
        expected: &Digest,
        budget: Arc<Budget>,
    ) -> Result<wire::PluginResult, RpcError> {
        if &staged.sha256 != expected {
            return Err(errors::changed_after_inspection(self.revision()));
        }
        let summary = &staged.package.summary;
        if matches!(summary.runtime, RuntimeKind::Unsupported(_)) {
            return Err(wire::unsupported());
        }
        let id = PackageId::new(summary.id.as_str()).map_err(|_| errors::not_installable())?;
        self.retry_removal(&id, false).await;
        let previous = self.plugins.get(&id);
        let record = staged
            .entry(
                source_filename,
                previous.is_none_or(|plugin| plugin.record.enabled),
            )
            .map_err(|error| store_error(&error))?;
        let version_changed =
            previous.is_some_and(|plugin| plugin.record.version != record.version);
        let installation = installation_id(&id)?;
        // clone: the record and its consumer each retain this identity data.
        let checked_id = id.clone();
        self.disk(move |store| {
            store
                .check_install(&checked_id)
                .map_err(|error| store_error(&error))
        })
        .await?;
        let plugin = launch::load(
            &self.seams.library,
            // clone: the prepared installation retains the staged archive metadata.
            staged.package.folder.clone(),
            // clone: the record and its consumer each retain this identity data.
            record.clone(),
            installation,
        )
        .await
        .map_err(|_| errors::not_installable())?;
        if !budget.live() {
            return Err(wire::operation_expired());
        }
        let running = self.host.running(&id);
        if let Err(error) = self.stop_plugin(&id).await {
            self.prepare_plugin(&id, false).await;
            return Err(error);
        }
        let published = if let Some(_transaction) = self.settings.transaction().await {
            self.disk(move |store| {
                committed(store.install_checked(&staged, record, || budget.begin_publication()))
            })
            .await
        } else {
            Err(wire::operation_expired())
        };
        let durability = match published {
            Ok(durability) => durability,
            Err(error) => {
                self.prepare_plugin(&id, running).await;
                self.refresh();
                return Err(error);
            }
        };
        // clone: the record and its consumer each retain this identity data.
        self.plugins.insert(id.clone(), plugin);
        if version_changed {
            self.seams.runtime.package_replaced(&id);
        }
        self.start_plugin(&id, true).await;
        self.changed(&id, PackageChange::Installed).await;
        if let Some(error) = durability {
            return Err(error);
        }
        self.result(&id)
    }

    async fn enable(
        &mut self,
        id: &PackageId,
        enabled: bool,
    ) -> Result<wire::PluginResult, RpcError> {
        let was_enabled = self
            .plugins
            .get(id)
            .ok_or_else(wire::not_installed)?
            .record
            .enabled;
        let was_running = self.host.running(id);
        if !enabled && let Err(error) = self.stop_plugin(id).await {
            self.prepare_plugin(id, false).await;
            return Err(error);
        }
        let target = id.to_owned();
        let saved = self
            .disk(move |store| committed(store.set_enabled(&target, enabled)))
            .await;
        let durability = match saved {
            Ok(durability) => durability,
            Err(error) => {
                if !enabled {
                    self.prepare_plugin(id, was_running).await;
                }
                return Err(error);
            }
        };
        if let Some(plugin) = self.plugins.get_mut(id) {
            plugin.record.enabled = enabled;
            if !enabled || !was_enabled {
                plugin.supervision = Supervision::default();
            }
        }
        if enabled
            && !self.host.has_run(id)
            && self.plugins.get(id).is_some_and(|plugin| {
                !plugin.supervision.keeps_failing && plugin.supervision.retry_at.is_none()
            })
        {
            self.start_plugin(id, true).await;
        }
        self.changed(id, PackageChange::Lifecycle).await;
        if let Some(error) = durability {
            return Err(error);
        }
        self.result(id)
    }

    async fn restart(&mut self, id: &PackageId) -> Result<wire::PluginResult, RpcError> {
        let plugin = self.plugins.get(id).ok_or_else(wire::not_installed)?;
        if !plugin.record.enabled {
            return Err(wire::disabled());
        }
        self.stop_plugin(id).await?;
        if let Some(plugin) = self.plugins.get_mut(id) {
            plugin.supervision = Supervision::default();
        }
        self.start_plugin(id, true).await;
        self.changed(id, PackageChange::Lifecycle).await;
        self.result(id)
    }

    fn installed_package(&self, id: &PackageId) -> Result<InstalledPackage, RpcError> {
        let plugin = self.plugins.get(id).ok_or_else(wire::not_installed)?;
        Ok(InstalledPackage {
            id: id.to_owned(),
            // clone: the domain transaction retains the SDK installation identity.
            installation: plugin.id.clone(),
            folder: self
                .seams
                .roots
                .installed_plugins_dir()
                .join(format!("{id}.sdPlugin")),
        })
    }

    async fn install_profile(
        &self,
        params: package::InstallProfileParams,
    ) -> Result<package::InstallProfileResult, RpcError> {
        let installed = self.installed_package(&params.installation_id)?;
        let action_ids = self
            .plugins
            .get(&installed.id)
            .and_then(|plugin| plugin.manifest.as_ref())
            .ok_or_else(errors::bundled_profile_unavailable)?
            .actions
            .iter()
            .map(|action| action.uuid.as_str().to_owned())
            .collect();
        self.seams
            .domain
            .install_profile(params, installed, action_ids)
            .await
    }

    async fn preview(&self, id: &PackageId) -> Result<wire::RemovalPreview, RpcError> {
        let snapshot = self
            .seams
            .engine
            .read()
            .await
            .map_err(|_| errors::package_store_unavailable())?;
        self.preview_snapshot(id, &snapshot)
    }

    fn preview_snapshot(
        &self,
        id: &PackageId,
        snapshot: &crate::engine::Snapshot,
    ) -> Result<wire::RemovalPreview, RpcError> {
        let plugin = self.plugins.get(id).ok_or_else(wire::not_installed)?;
        let (assigned_controls, locations) =
            removal::locations(snapshot, id, plugin.manifest.as_ref())?;
        let preview_token = Digest::of(
            format!(
                "{}:{}:{}",
                id,
                plugin.record.installed_at,
                snapshot.revision.get()
            )
            .as_bytes(),
        );
        Ok(wire::RemovalPreview {
            assigned_controls,
            settings_retained: assigned_controls.get() != 0
                || !assignments::catalogue_armed(snapshot),
            locations,
            preview_token,
        })
    }

    async fn remove(&mut self, params: wire::RemoveParams) -> Result<wire::Removed, RpcError> {
        let id = params.id;
        let snapshot = self.seams.engine.committed();
        let preview = self.preview_snapshot(&id, &snapshot)?;
        if preview.preview_token != params.preview_token {
            return Err(wire::stale_removal(self.revision()));
        }
        let installation = self.installed_package(&id)?.installation;
        let running = self.host.running(&id);
        if let Err(error) = self.stop_plugin(&id).await {
            self.prepare_plugin(&id, false).await;
            return Err(error);
        }
        // clone: the transaction holds the settings fence while updating the installed inventory.
        let settings = Arc::clone(&self.settings);
        let Some((work, publication)) = settings.transaction().await else {
            self.prepare_plugin(&id, running).await;
            return Err(wire::operation_expired());
        };
        let current = self.seams.engine.committed();
        let retain = match self.preview_snapshot(&id, &current) {
            Ok(preview) if preview.preview_token == params.preview_token => {
                preview.settings_retained
            }
            outcome => {
                drop(publication);
                drop(work);
                self.prepare_plugin(&id, running).await;
                return Err(outcome
                    .err()
                    .unwrap_or_else(|| wire::stale_removal(current.revision)));
            }
        };
        // clone: the record and its consumer each retain this identity data.
        let target = id.clone();
        let removed = self
            .disk(move |store| committed(store.remove(&target)))
            .await;
        let durability = match removed {
            Ok(durability) => durability,
            Err(error) => {
                drop(publication);
                drop(work);
                self.prepare_plugin(&id, running).await;
                return Err(error);
            }
        };
        self.plugins.remove(&id);
        self.refresh();
        drop(publication);
        let files = self.purge_files(&id, retain).await;
        drop(work);
        self.host.forget_journal(&id);
        self.host.check_cleanup(&id).await;
        let purged = self.purge_display(&id, files).await;
        self.seams.runtime.forget_profile_switches(&installation);
        let released = self
            .seams
            .engine
            .release_bundled_profiles(installation)
            .await;
        self.changed(&id, PackageChange::Removed).await;
        released.map_err(|_| errors::profiles_not_released())?;
        if let Some(error) = durability {
            return Err(error);
        }
        purged?;
        Ok(wire::Removed { removed: true })
    }

    fn stopping(&self) -> bool {
        *self.seams.shutdown.borrow() || *self.stop.borrow()
    }

    async fn reconcile_runs(&mut self) {
        let finished: Vec<_> = self
            .plugins
            .keys()
            .filter_map(|id| {
                if let Some(Progress::Finished(death)) = self.host.progress(id) {
                    Some((id.to_owned(), death))
                } else {
                    None
                }
            })
            .collect();
        for (id, death) in finished {
            let cleanup = self.host.finished(&id).await;
            if let Err(error) = cleanup {
                tracing::warn!(plugin = %id, %error, "plugin group cleanup failed");
            }
            if self.detach_plugin(&id).await.is_ok()
                && !self.host.has_run(&id)
                && !self.host.is_blocked(&id)
                && let Some(death) = death
                && let Some(plugin) = self.plugins.get_mut(&id)
                && plugin.record.enabled
            {
                plugin.supervision.died(death.at, death.registered);
                if death.registered.is_none() {
                    plugin.failure = Some(StartFailure::EarlyExit);
                } else {
                    plugin.failure = None;
                }
            }
        }
        self.refresh_run_state(false);
        self.publish_run_state().await;
        let now = Instant::now();
        let ready: Vec<_> = self
            .plugins
            .iter_mut()
            .filter_map(|(id, plugin)| {
                plugin
                    .supervision
                    .retry_at
                    .filter(|deadline| *deadline <= now)?;
                plugin.supervision.retry_at = None;
                plugin.record.enabled.then(|| id.to_owned())
            })
            .collect();
        if !ready.is_empty() {
            for id in ready {
                self.start_plugin(&id, false).await;
            }
            self.refresh_run_state(false);
            self.publish_run_state().await;
        }
    }

    async fn start_plugin(&mut self, id: &PackageId, retry_failed: bool) {
        if self.stopping() {
            return;
        }
        if !self.host.check_cleanup(id).await {
            self.prepare_plugin(id, false).await;
            return;
        }
        let needs_node = self
            .plugins
            .get(id)
            .is_some_and(|plugin| plugin.record.enabled && plugin.runtime == RuntimeKind::Node);
        let needs_probe = self
            .node
            .as_ref()
            .is_none_or(|node| retry_failed && node.executable().is_none());
        if needs_node && needs_probe {
            let path = self.seams.spawner.node_path();
            self.node = Some(tokio::select! {
                biased;
                () = wait_for_stop(&mut self.seams.shutdown) => return,
                () = wait_for_stop(&mut self.stop) => return,
                node = NodeRuntime::probe(path.as_deref()) => node,
            });
        }
        self.prepare_plugin(id, true).await;
    }

    async fn prepare_plugin(&mut self, id: &PackageId, start: bool) {
        if self.host.running(id) || (start && self.stopping()) {
            return;
        }
        let Some(plugin) = self.plugins.get(id) else {
            return;
        };
        if !plugin.record.enabled {
            return;
        }
        let Some(profile) = launch::profile(plugin, &self.seams.roots.installed_plugins_dir())
        else {
            return;
        };
        // clone: the source retains its manifest while this projection changes it.
        let mut offered = profile.clone();
        offered.manifest.uuid = Some(myxstream_actions::PluginUuid::new(id.as_str()));
        // clone: the SDK writes to the observation set owned by this installed copy.
        let observations = plugin.observations.clone();
        if let Err(error) = self
            .seams
            .sdk
            .prepare_installed_with_observations(offered, Some(observations))
            .await
        {
            tracing::warn!(plugin = %id, %error, "installed actions unavailable");
            if let Some(plugin) = self.plugins.get_mut(id) {
                plugin.failure = Some(StartFailure::Launch);
            }
            return;
        }
        if !start || self.host.is_blocked(id) {
            return;
        }
        let node = match plugin.runtime {
            RuntimeKind::Native => None,
            RuntimeKind::Node => {
                let Some(executable) = self.node.as_ref().and_then(NodeRuntime::executable) else {
                    if let Some(plugin) = self.plugins.get_mut(id) {
                        plugin.failure = Some(StartFailure::NeedsNode(
                            self.node.as_ref().and_then(NodeRuntime::version),
                        ));
                    }
                    return;
                };
                Some(executable.to_path_buf())
            }
            _ => return,
        };
        let Some(entry) = plugin.entry.as_ref() else {
            return;
        };
        let failure = if let Err(error) = self
            .host
            .start_prepared(
                super::native::Launch {
                    profile,
                    // clone: the record and its consumer each retain this identity data.
                    entry: entry.clone(),
                },
                node,
            )
            .await
        {
            tracing::warn!(plugin = %id, kind = ?error.kind(), "installed plugin could not start");
            Some(StartFailure::Launch)
        } else {
            None
        };
        if let Some(plugin) = self.plugins.get_mut(id)
            && (failure.is_some() || !matches!(plugin.failure, Some(StartFailure::EarlyExit)))
        {
            plugin.failure = failure;
        }
    }

    async fn stop_plugin(&mut self, id: &PackageId) -> Result<(), RpcError> {
        #[cfg(test)]
        if let Some(probe) = self.seams.stop_probe.as_ref() {
            probe().await;
        }
        if self.host.has_run(id)
            && let Err(error) = self.host.stop(id).await
        {
            tracing::warn!(plugin = %id, %error, "plugin group cleanup failed");
        }
        self.detach_plugin(id).await
    }

    async fn detach_plugin(&self, id: &PackageId) -> Result<(), RpcError> {
        if let Some(plugin) = self.plugins.get(id) {
            self.seams
                .sdk
                .detach(&plugin.id)
                .await
                .map_err(|_| errors::package_store_unavailable())?;
            self.seams.runtime.forget_profile_switches(&plugin.id);
        }
        Ok(())
    }
}

async fn with_store<T: Send + 'static>(
    disk: &Arc<Mutex<Store>>,
    operation: impl FnOnce(&mut Store) -> Result<T, RpcError> + Send + 'static,
) -> Result<T, RpcError> {
    let disk = Arc::clone(disk); // clone: the blocking worker temporarily owns the index handle.
    spawn_blocking(move || {
        let mut disk = disk
            .lock()
            .map_err(|_| errors::package_store_unavailable())?;
        operation(&mut disk)
    })
    .await
    .map_err(|_| errors::package_store_unavailable())?
}

#[derive(Clone, Copy)]
struct CapabilityRetry {
    at: Instant,
    delay: Duration,
}

impl CapabilityRetry {
    fn after_failure(previous: Option<Self>, now: Instant) -> Self {
        let delay = previous.map_or(Duration::from_secs(5), |retry| {
            (retry.delay * 2).min(Duration::from_secs(60))
        });
        Self {
            at: now + delay,
            delay,
        }
    }
}

async fn record_capability_use(
    disk: &Arc<Mutex<Store>>,
    plugins: &mut BTreeMap<PackageId, Plugin>,
    stopping: bool,
) {
    for (id, plugin) in plugins {
        if !stopping
            && plugin
                .capability_retry
                .is_some_and(|retry| retry.at > Instant::now())
        {
            continue;
        }
        let added: BTreeSet<_> = plugin
            .observations
            .borrow()
            .difference(&plugin.record.used_unprovided_capabilities)
            .copied()
            .collect();
        if added.is_empty() {
            continue;
        }
        // clone: the blocking index writer keeps its own package id for the transaction.
        let target = id.clone();
        // clone: after the writer commits, the actor publishes the same ids.
        let stored = added.clone();
        let Ok(durability) = with_store(disk, move |store| {
            committed(store.record_capability_use(&target, stored))
        })
        .await
        else {
            if plugin.capability_retry.is_none() {
                tracing::warn!(package = %id, "plugin capability record could not be saved");
            }
            plugin.capability_retry = Some(CapabilityRetry::after_failure(
                plugin.capability_retry,
                Instant::now(),
            ));
            continue;
        };
        plugin.capability_retry = None;
        for capability in added {
            plugin
                .record
                .used_unprovided_capabilities
                .insert(capability);
            tracing::warn!(package = %id, capability, "plugin requested an unprovided capability");
        }
        if durability.is_some() {
            tracing::warn!("plugin capability record durability is uncertain");
        }
    }
}

fn capability_notices<const ID: usize, const LABEL: usize, const N: usize>(
    ids: impl IntoIterator<Item = &'static str>,
) -> BoundedVec<wire::CapabilityNotice<ID, LABEL>, 0, N> {
    let notices = ids
        .into_iter()
        .filter_map(|id| {
            Some(wire::CapabilityNotice {
                id: ExternalText::new(id).ok()?,
                label: ExternalText::new(myxstream_plugins::capabilities::label(id)?).ok()?,
            })
        })
        .collect();
    BoundedVec::new(notices).unwrap_or_default()
}

async fn wait_to_retry(at: Option<Instant>) {
    match at {
        Some(at) => sleep_until(at).await,
        None => std::future::pending().await,
    }
}

pub(super) fn builtin_catalog(revision: Revision) -> Result<catalog::ActionCatalog, RpcError> {
    let builtin = super::backend::builtin_catalog_provider().map_err(|error| error.error)?;
    crate::wire::catalog::action_catalog(revision, builtin, Vec::new())
        .map_err(|_| errors::report_too_large())
}

/// An uncertain barrier follows a successful rename. Adopt the new state
/// and return the uncertainty to the caller after reconciling the runtime.
fn committed(result: Result<(), Error>) -> Result<Option<RpcError>, RpcError> {
    match result {
        Ok(()) => Ok(None),
        Err(error @ Error::Store(myxstream_store::StoreError::DurabilityUncertain { .. })) => {
            Ok(Some(store_error(&error)))
        }
        Err(error) => Err(store_error(&error)),
    }
}

fn store_error(error: &Error) -> RpcError {
    match error {
        Error::Expired | Error::Archive(UnpackError::Expired) => wire::operation_expired(),
        Error::MissingField(field) => wire::manifest_field_required(field),
        Error::Full => wire::store_full(MAX_PLUGINS),
        Error::Absent => wire::not_installed(),
        Error::Occupied => wire::folder_occupied(),
        Error::Archive(UnpackError::ArchiveSize) => myxstream_ipc::dto::deck::file_too_large(
            Count::new(1_073_741_824).unwrap_or(Count::MAX),
        ),
        Error::Archive(UnpackError::Controllers) => errors::not_installable(),
        Error::Archive(_) => errors::invalid_archive(),
        Error::Store(myxstream_store::StoreError::DurabilityUncertain { .. }) => {
            errors::package_durability_uncertain()
        }
        _ => errors::package_store_unavailable(),
    }
}

pub(crate) fn installation_id(id: &PackageId) -> Result<Id, RpcError> {
    let hash = Digest::of(id.as_str().as_bytes());
    Id::new(format!("native-{hash}")).map_err(|_| errors::package_store_unavailable())
}

fn early_exit_text() -> String {
    "The plugin exited before registering.".to_owned()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::StopProbe;
