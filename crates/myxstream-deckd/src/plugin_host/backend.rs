//! SDK inspector and settings-backup operations for installed plugins.

mod operations;
mod page;
mod restore;

pub(crate) use restore::{ArchiveGlobalWrite, write_archive_global};

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, PoisonError};

use myxstream_core::roots::Roots;
use myxstream_core::values::Id as CoreId;
use myxstream_ipc::dto::deck::store::BackupStore;
use myxstream_ipc::dto::plugin::{PluginNotification, catalog, errors, inspector};
use myxstream_ipc::types::{Count, StoreItemId};
use myxstream_plugins::sdk_provider::inspectors::{
    InspectorCounters as HostInspectorCounters, InspectorError,
};
use myxstream_plugins::sdk_provider::{SdkError, SdkProvider};
use tokio::sync::Mutex;
use tokio::task::JoinSet;

use super::domain::RealPluginDomain;
use super::{BackendFailure, BackendFuture, Outcome, PluginBackend};
use crate::engine::Handle;

/// The narrow live-runtime edge. Its production implementation joins
/// the stable engine provider registry to the device actor's coalesced
/// provider-refresh lane; tests inject a recorder.
#[async_trait::async_trait]
pub(crate) trait PluginRuntimeHook: Send + Sync + std::fmt::Debug {
    /// SDK catalogue/slot ownership changed: refresh the provider index and
    /// request rendering for the affected contexts.
    fn provider_changed(&self, installation: &CoreId);

    /// Retire session-only `switchToProfile` overrides owned by an
    /// installation when removed.
    fn forget_profile_switches(&self, installation: &CoreId);

    /// Retire the stored display values after package removal commits.
    /// Reports whether the updated display store was saved.
    async fn package_removed(&self, _package: &myxstream_core::values::PackageId) -> bool {
        true
    }

    /// Invalidate dial layout selections after a new package version commits.
    fn package_replaced(&self, _package: &myxstream_core::values::PackageId) {}
}

/// Immediate notification edge used for progress and asynchronous host
/// events. Implementations route structural events through the deckd hub
/// and owned events to `owner`; publishing never waits on a client.
pub(crate) trait PluginEventSink: Send + Sync + std::fmt::Debug {
    fn publish(&self, owner: Option<u64>, notification: PluginNotification);
}

/// The production backend. Its system seams are constructed by deckd's
/// `main`; every operation implemented here is independently fakeable.
#[derive(Debug)]
pub(crate) struct StoreBackend {
    roots: Roots,
    engine: Handle,
    sdk: Arc<SdkProvider>,
    domain: Arc<RealPluginDomain>,
    events: Arc<dyn PluginEventSink>,
    closing: Arc<AtomicBool>,
    settings_restore: Mutex<()>,
    inspector_owners: StdMutex<HashSet<u64>>,
    page_endpoint: Option<super::native::PageEndpoint>,
    background: StdMutex<JoinSet<()>>,
}

impl StoreBackend {
    pub(crate) fn new(
        roots: Roots,
        engine: Handle,
        sdk: Arc<SdkProvider>,
        domain: Arc<RealPluginDomain>,
        events: Arc<dyn PluginEventSink>,
        closing: Arc<AtomicBool>,
    ) -> Self {
        Self {
            roots,
            engine,
            sdk,
            domain,
            events,
            closing,
            settings_restore: Mutex::new(()),
            inspector_owners: StdMutex::default(),
            page_endpoint: None,
            background: StdMutex::default(),
        }
    }

    pub(crate) async fn shutdown(&self) {
        let mut tasks = std::mem::take(
            &mut *self
                .background
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        tasks.shutdown().await;
    }

    pub(crate) fn with_page_endpoint(
        mut self,
        endpoint: Option<super::native::PageEndpoint>,
    ) -> Self {
        self.page_endpoint = endpoint;
        self
    }
}

pub(in crate::plugin_host) fn builtin_catalog_provider()
-> Result<catalog::BuiltinProvider, BackendFailure> {
    static PROVIDER: OnceLock<Option<catalog::BuiltinProvider>> = OnceLock::new();
    PROVIDER
        .get_or_init(|| {
            let catalogue = myxstream_actions_builtin::manifests::catalog().ok()?;
            crate::wire::catalog::builtin_provider(
                &myxstream_actions_builtin::manifests::plugin_uuid(),
                &catalogue,
            )
            .ok()
        })
        .clone() // clone: each catalog reply owns its provider row.
        .ok_or_else(|| BackendFailure::from(errors::package_store_unavailable()))
}

/// A settings backup was published and applied to the provider.
pub(crate) struct PluginRestore {
    pub(crate) notifications: Vec<PluginNotification>,
    pub(crate) error: Option<crate::error::DeckError>,
    pub(crate) adopted: bool,
}

struct SettingsFenceGuard {
    sdk: Arc<SdkProvider>,
    package: myxstream_core::values::PackageId,
    cancel_on_drop: bool,
}

impl SettingsFenceGuard {
    fn new(sdk: Arc<SdkProvider>, package: myxstream_core::values::PackageId) -> Self {
        Self {
            sdk,
            package,
            cancel_on_drop: true,
        }
    }

    fn completed(&mut self) {
        self.cancel_on_drop = false;
    }
}

impl Drop for SettingsFenceGuard {
    fn drop(&mut self) {
        if !self.cancel_on_drop {
            return;
        }
        self.sdk.cancel_settings_reload_on_drop(&self.package);
    }
}

#[cfg(test)]
mod impl_tests;
