//! Typed entry points for the installed store.

use std::sync::Arc;

use myxstream_ipc::client::Method;
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::plugin::package::{ConfirmedPathParams, InspectParams};
use myxstream_ipc::dto::plugin::{errors, installed as wire, package};
use myxstream_ipc::server::{Methods, RegistryError};

use crate::rpc::DeckService;

use super::Request;

pub(crate) fn register(methods: &mut Methods<DeckService>) -> Result<(), RegistryError> {
    macro_rules! method {
        ($marker:ty, $params:ty, $request:expr) => {
            methods.register_bounded(
                <$marker as Method>::NAME,
                crate::plugin_host::MAX_PLUGIN_REPLY_BYTES,
                |service: Arc<DeckService>, _, params: $params| async move {
                    let host = service
                        .plugins()
                        .installed
                        .as_ref()
                        .ok_or_else(errors::package_store_unavailable)?;
                    host.ask(|reply| $request(params, reply)).await
                },
            )?;
        };
    }
    macro_rules! snapshot_or_bounded {
        ($marker:ty, $params:ty, $handler:expr) => {
            methods.register_bounded(
                <$marker as Method>::NAME,
                crate::plugin_host::MAX_PLUGIN_REPLY_BYTES,
                |service: Arc<DeckService>, _, params: $params| async move {
                    let host = service
                        .plugins()
                        .installed
                        .as_ref()
                        .ok_or_else(errors::package_store_unavailable)?;
                    $handler(host, params).await
                },
            )?;
        };
    }
    snapshot_or_bounded!(wire::Inspect, InspectParams, super::Host::inspect);
    snapshot_or_bounded!(wire::Install, ConfirmedPathParams, super::Host::install);
    methods.register_bounded(
        <wire::List as Method>::NAME,
        crate::plugin_host::MAX_PLUGIN_REPLY_BYTES,
        |service: Arc<DeckService>, _, NoParams {}| async move {
            let host = service
                .plugins()
                .installed
                .as_ref()
                .ok_or_else(errors::package_store_unavailable)?;
            Ok(host.list())
        },
    )?;
    method!(
        wire::Enable,
        wire::PluginParams,
        |params: wire::PluginParams, reply| Request::Enable(params.id, true, reply)
    );
    method!(
        wire::Disable,
        wire::PluginParams,
        |params: wire::PluginParams, reply| Request::Enable(params.id, false, reply)
    );
    method!(
        wire::Restart,
        wire::RestartParams,
        |params: wire::RestartParams, reply| Request::Restart(params.plugin_id, reply)
    );
    method!(
        wire::PreviewRemoval,
        wire::PluginParams,
        |params: wire::PluginParams, reply| Request::Preview(params.id, reply)
    );
    method!(wire::Remove, wire::RemoveParams, Request::Remove);
    methods.register_bounded(
        <package::ListProfiles as Method>::NAME,
        crate::plugin_host::MAX_PLUGIN_REPLY_BYTES,
        |service: Arc<DeckService>, _, params: package::InstallationParams| async move {
            let host = service
                .plugins()
                .installed
                .as_ref()
                .ok_or_else(errors::package_store_unavailable)?;
            host.list_profiles(params)
        },
    )?;
    method!(
        package::InstallProfile,
        package::InstallProfileParams,
        Request::InstallProfile
    );
    Ok(())
}
