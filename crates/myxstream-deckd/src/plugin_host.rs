//! Installed plugin and owned inspector RPC registration.

pub(crate) mod backend;
#[path = "plugin_host/domain.rs"]
pub(crate) mod domain;
pub(crate) mod installed;
pub(crate) mod native;
#[path = "plugin_host/profile_import.rs"]
pub(crate) mod profile_import;
#[path = "plugin_host/runtime.rs"]
pub(crate) mod runtime_hook;

use std::fmt;
use std::fs::File;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use myxstream_core::roots::Roots;
use myxstream_ipc::client::{Method, Route};
use myxstream_ipc::codec::{MethodName, NoParams};
use myxstream_ipc::dto::deck::{DeckTopic, Notification};
use myxstream_ipc::dto::inspector_channel::Empty;
use myxstream_ipc::dto::plugin::{PluginNotification, catalog, errors, inspector, notifications};
use myxstream_ipc::error::RpcError;
use myxstream_ipc::server::{ConnectionHandle, Hub, Methods, RegistryError};
use rustix::fs::{FileType, Mode, OFlags, fstat, open};
use tokio::sync::Mutex;

use crate::rpc::DeckService;

const MAX_PLUGIN_REPLY_BYTES: usize = 16 * 1_024 * 1_024;
/// Opens one client-selected input after resolving its parent components.
/// The final component remains protected by `O_NOFOLLOW`. At this boundary, a `myxstream-scratch-*` file immediately below R is the sole
/// reserved-root exception.
fn open_client_input(roots: &Roots, path: &Path) -> Result<(File, u64), RpcError> {
    let parent = path
        .parent()
        .ok_or_else(myxstream_ipc::dto::deck::not_a_file)?;
    let name = path
        .file_name()
        .ok_or_else(myxstream_ipc::dto::deck::not_a_file)?;
    let resolved_parent =
        std::fs::canonicalize(parent).map_err(|_| myxstream_ipc::dto::deck::not_a_file())?;
    let resolved = resolved_parent.join(name);
    let file = open(
        &resolved,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(|_| myxstream_ipc::dto::deck::not_a_file())?;
    let metadata = fstat(&file).map_err(|_| myxstream_ipc::dto::deck::not_a_file())?;
    if FileType::from_raw_mode(metadata.st_mode) != FileType::RegularFile {
        return Err(myxstream_ipc::dto::deck::not_a_file());
    }

    let resolved_root =
        |root: &Path| std::fs::canonicalize(root).unwrap_or_else(|_| PathBuf::from(root));
    let runtime = resolved_root(roots.runtime_dir());
    let scratch = resolved_parent == runtime
        && name
            .to_str()
            .is_some_and(|name| name.starts_with("myxstream-scratch-"));
    let reserved = [
        Path::new("/proc"),
        Path::new("/sys"),
        Path::new("/dev"),
        roots.config_dir(),
        roots.data_dir(),
        roots.state_dir(),
        roots.cache_dir(),
    ]
    .into_iter()
    .map(resolved_root)
    .any(|root| resolved.starts_with(root));
    if reserved || (resolved.starts_with(runtime) && !scratch) {
        return Err(myxstream_ipc::dto::deck::reserved_location());
    }
    Ok((
        File::from(file),
        u64::try_from(metadata.st_size).unwrap_or(u64::MAX),
    ))
}

/// A completed operation and the notifications committed with it. The RPC
/// adapter publishes the notifications in order before returning the result.
#[derive(Clone, Debug)]
pub(crate) struct Outcome<T> {
    pub(crate) result: T,
    pub(crate) notifications: Vec<PluginNotification>,
}

/// A failed operation and the notifications committed before it failed.
#[derive(Clone, Debug)]
pub(crate) struct BackendFailure {
    pub(crate) error: RpcError,
    pub(crate) notifications: Vec<PluginNotification>,
}

impl BackendFailure {
    #[must_use]
    pub(crate) const fn without_notifications(error: RpcError) -> Self {
        Self {
            error,
            notifications: Vec::new(),
        }
    }
}

impl From<RpcError> for BackendFailure {
    fn from(error: RpcError) -> Self {
        Self::without_notifications(error)
    }
}

pub(crate) type BackendResult<T> = Result<Outcome<T>, BackendFailure>;
pub(crate) type BackendFuture<'a, T> = Pin<Box<dyn Future<Output = BackendResult<T>> + Send + 'a>>;

impl<T> Outcome<T> {
    #[must_use]
    pub(crate) const fn unchanged(result: T) -> Self {
        Self {
            result,
            notifications: Vec::new(),
        }
    }
}

pub(crate) trait PluginBackend: Send + Sync + fmt::Debug {
    fn inspector_open(
        &self,
        owner: u64,
        params: inspector::OpenParams,
    ) -> BackendFuture<'_, inspector::OpenResult>;

    fn inspector_url(
        &self,
        owner: u64,
        params: inspector::OpenUrlParams,
    ) -> BackendFuture<'_, Empty>;

    fn inspector_close(
        &self,
        owner: u64,
        params: inspector::CloseParams,
    ) -> BackendFuture<'_, inspector::CloseResult>;

    /// Non-blocking release of all sessions owned by a closed connection.
    fn connection_closed(&self, _owner: u64) {}
}

#[derive(Debug)]
pub(crate) struct UnavailableBackend;

impl PluginBackend for UnavailableBackend {
    fn inspector_open(
        &self,
        _owner: u64,
        _params: inspector::OpenParams,
    ) -> BackendFuture<'_, inspector::OpenResult> {
        Box::pin(async { Err(errors::no_live_plugin_action().into()) })
    }

    fn inspector_url(
        &self,
        _owner: u64,
        params: inspector::OpenUrlParams,
    ) -> BackendFuture<'_, Empty> {
        Box::pin(async move { Err(errors::no_such_inspector_session(&params.session_id).into()) })
    }

    fn inspector_close(
        &self,
        _owner: u64,
        params: inspector::CloseParams,
    ) -> BackendFuture<'_, inspector::CloseResult> {
        Box::pin(async move { Err(errors::no_such_inspector_session(&params.session_id).into()) })
    }
}

#[derive(Debug, Default)]
pub(crate) struct PluginSlots {
    // Each inspector RPC holds this slot across its SDK request and reply.
    inspectors: Mutex<()>,
}

/// Cloneable management surface shared by every deckd connection.
#[derive(Clone)]
pub(crate) struct PluginHost {
    backend: Arc<dyn PluginBackend>,
    slots: Arc<PluginSlots>,
    pub(crate) installed: Option<installed::Host>,
}

impl fmt::Debug for PluginHost {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("PluginHost").finish_non_exhaustive()
    }
}

impl PluginHost {
    #[must_use]
    pub(crate) fn new(backend: Arc<dyn PluginBackend>) -> Self {
        Self::with_slots(backend, Arc::new(PluginSlots::default()))
    }

    #[must_use]
    pub(crate) const fn with_slots(
        backend: Arc<dyn PluginBackend>,
        slots: Arc<PluginSlots>,
    ) -> Self {
        Self {
            backend,
            slots,
            installed: None,
        }
    }

    pub(crate) fn with_installed(mut self, installed: installed::Host) -> Self {
        self.installed = Some(installed);
        self
    }

    #[must_use]
    pub(crate) fn unavailable() -> Self {
        Self::new(Arc::new(UnavailableBackend))
    }

    pub(crate) fn connection_closed(&self, owner: u64) {
        self.backend.connection_closed(owner);
    }

    async fn inspector<T>(
        &self,
        operation: impl std::future::Future<Output = BackendResult<T>>,
    ) -> BackendResult<T> {
        let _inspectors = self.slots.inspectors.lock().await;
        operation.await
    }
}

/// Register the installed store, catalogue, and connection-owned inspector methods.
pub(crate) fn register(methods: &mut Methods<DeckService>) -> Result<(), RegistryError> {
    macro_rules! owned_inspector {
        ($method:ty, $params:ty, $call:ident) => {
            methods.register_bounded(
                <$method as Method>::NAME,
                MAX_PLUGIN_REPLY_BYTES,
                |service: Arc<DeckService>, connection, params: $params| async move {
                    let plugins = service.plugins();
                    let result = plugins
                        .inspector(plugins.backend.$call(connection.id().get(), params))
                        .await;
                    finish(&service, &connection, result)
                },
            )?;
        };
    }

    owned_inspector!(inspector::Open, inspector::OpenParams, inspector_open);
    owned_inspector!(inspector::OpenUrl, inspector::OpenUrlParams, inspector_url);
    owned_inspector!(inspector::Close, inspector::CloseParams, inspector_close);
    methods.register_bounded(
        <catalog::Catalog as Method>::NAME,
        MAX_PLUGIN_REPLY_BYTES,
        |service: Arc<DeckService>, _, NoParams {}| async move {
            if let Some(installed) = service.plugins().installed.as_ref() {
                return installed.catalog();
            }
            installed::builtin_catalog(service.catalog_revision())
        },
    )?;
    installed::register(methods)
}

fn finish<T>(
    service: &DeckService,
    connection: &ConnectionHandle<DeckTopic>,
    outcome: BackendResult<T>,
) -> Result<T, RpcError> {
    match outcome {
        Ok(outcome) => {
            for notification in outcome.notifications {
                publish(service.hub(), connection, notification);
            }
            Ok(outcome.result)
        }
        Err(failure) => {
            for notification in failure.notifications {
                publish(service.hub(), connection, notification);
            }
            Err(failure.error)
        }
    }
}

fn publish(
    hub: &Hub<DeckTopic>,
    connection: &ConnectionHandle<DeckTopic>,
    notification: PluginNotification,
) {
    route(hub, Owner::Connection(connection), notification);
}

/// Publish a plugin event produced outside an admitted RPC handler. Owned
/// inspector events retain the numeric connection owner captured at open;
/// structural events use the same topic routing as synchronous outcomes.
pub(crate) fn publish_background(
    hub: &Hub<DeckTopic>,
    owner: Option<u64>,
    notification: PluginNotification,
) {
    route(hub, Owner::Background(owner), notification);
}

/// Who receives an owned (inspector) notification.
#[derive(Clone, Copy)]
enum Owner<'a> {
    /// The connection whose RPC produced it.
    Connection(&'a ConnectionHandle<DeckTopic>),
    /// The numeric owner captured at open, for background events.
    Background(Option<u64>),
}

fn route(hub: &Hub<DeckTopic>, owner: Owner<'_>, notification: PluginNotification) {
    macro_rules! send {
        ($marker:ty, $params:expr) => {{
            let Some(method) = MethodName::new(<$marker as Notification>::NAME) else {
                tracing::error!("invalid built-in plugin notification name");
                return;
            };
            match <$marker as Notification>::ROUTE {
                Route::Structural(topic) => hub.publish(topic, &method, &$params),
                Route::Owned => match owner {
                    Owner::Connection(connection) => {
                        let _closed = connection.notify_owned(&method, &$params);
                    }
                    Owner::Background(owner) => {
                        let delivered = owner
                            .and_then(|id| hub.connection_by_number(id))
                            .is_some_and(|connection| {
                                connection.notify_owned(&method, &$params).is_ok()
                            });
                        if !delivered {
                            tracing::debug!(%method, "plugin event owner already closed");
                        }
                    }
                },
                Route::Realtime(_) => {
                    tracing::error!(%method, "plugin notification has an invalid realtime route");
                }
            }
        }};
    }
    match notification {
        PluginNotification::PackageInvalidated(params) => {
            send!(notifications::PackageInvalidated, params);
        }
        PluginNotification::PackageRemoved(params) => send!(notifications::PackageRemoved, params),
        PluginNotification::LifecycleChanged(params) => {
            send!(notifications::LifecycleChanged, params);
        }
        PluginNotification::CatalogChanged(params) => send!(notifications::CatalogChanged, params),
        PluginNotification::InspectorProgress(params) => {
            send!(notifications::InspectorProgress, params);
        }
        PluginNotification::InspectorClosed(params) => {
            send!(notifications::InspectorClosed, params);
        }
    }
}

#[cfg(test)]
mod tests;
