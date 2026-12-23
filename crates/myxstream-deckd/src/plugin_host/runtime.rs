//! Join between plugin lifecycle, the engine's stable action contract and
//! the live device actor.

use std::sync::Arc;

use myxstream_core::values::{Id, PackageId};

use super::backend::PluginRuntimeHook;
use crate::device_runtime::PluginProviderRefresh;
use crate::engine::actions::ProviderRegistry;

/// Product implementation of the live half of [`PluginRuntimeHook`].
///
/// Serve start-up builds it from the provider registry and device-runtime
/// handle it already owns.
#[derive(Debug)]
pub(crate) struct DeckPluginRuntime {
    providers: Arc<ProviderRegistry>,
    devices: PluginProviderRefresh,
}

impl DeckPluginRuntime {
    #[must_use]
    pub(crate) fn new(providers: Arc<ProviderRegistry>, devices: PluginProviderRefresh) -> Self {
        Self { providers, devices }
    }
}

#[async_trait::async_trait]
impl PluginRuntimeHook for DeckPluginRuntime {
    fn provider_changed(&self, _installation: &Id) {
        // Refresh the synchronous authoring contract before waking live
        // devices, so context deployment sees the same SDK catalogue.
        self.providers.refresh();
        self.devices.changed();
    }

    fn forget_profile_switches(&self, installation: &Id) {
        self.devices.forget_profile_switches(installation);
    }

    async fn package_removed(&self, package: &PackageId) -> bool {
        self.devices.package_removed(package).await
    }

    fn package_replaced(&self, package: &PackageId) {
        self.devices.package_replaced(package);
    }
}
