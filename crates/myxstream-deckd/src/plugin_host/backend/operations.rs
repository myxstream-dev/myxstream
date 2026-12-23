//! Connection-owned inspector RPCs.

use super::{
    Arc, BackendFailure, BackendFuture, CoreId, Count, HostInspectorCounters, InspectorError,
    Outcome, PluginBackend, PoisonError, SdkError, StoreBackend, errors, inspector,
};

use myxstream_ipc::dto::inspector_channel::Empty;
use myxstream_plugins::sdk_provider::inspectors::InspectorSink;

const PAGE_FRAME_CAPACITY: usize = 256;

impl PluginBackend for StoreBackend {
    fn inspector_open(
        &self,
        owner: u64,
        params: inspector::OpenParams,
    ) -> BackendFuture<'_, inspector::OpenResult> {
        Box::pin(async move {
            let deployment = Some((params.deployment.profile_id, params.deployment.page_id));
            let context = self
                .domain
                // clone: the same page guard is required for lookup and for opening the session.
                .inspector_context(&params.slot, params.context.as_ref(), deployment.clone())
                .await
                .map_err(BackendFailure::from)?;
            let packages = self.roots.installed_plugins_dir();
            // D-P6: refuse an unrepresentable content root before the
            // session opens, so the plugin never sees an inspector appear
            // for a session this reply cannot carry.
            if packages.to_str().is_none() {
                return Err(BackendFailure::from(errors::no_live_plugin_action()));
            }
            let endpoint = self
                .page_endpoint
                .as_ref()
                .ok_or_else(errors::plugin_not_running)?;
            let ticket = endpoint
                .page()
                .await
                .map_err(|_| errors::package_store_unavailable())?;
            let (sink, outgoing, terminal) = InspectorSink::channel(PAGE_FRAME_CAPACITY);
            self.inspector_owners
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(owner);
            let opened = self
                .sdk
                // clone: the actor and the endpoint both check the same routing value.
                .inspector_socket_open(owner, &context, ticket.value.clone(), sink, deployment)
                .await
                .map_err(map_sdk_error)?;
            let content_root = packages.join(format!("{}.sdPlugin", opened.package));
            let value = serde_json::json!({
                "revision": self.engine.committed().revision,
                "session": {
                    "sessionId": opened.session_id, "installationId": opened.installation,
                    "packageId": opened.package, "packageName": opened.package_name,
                    "actionUuid": opened.action, "actionName": opened.action_name,
                    "context": opened.context, "slot": params.slot, "controller": opened.controller,
                    "inspectorPath": opened.inspector_path, "contentRoot": content_root,
                    "info": opened.info, "actionInfo": opened.action_info,
                    "registration": {"port": endpoint.port(), "value": ticket.value.expose()},
                }
            });
            let Ok(result) = serde_json::from_value(value) else {
                let _ = self.sdk.inspector_close(owner, &opened.session_id, 0).await;
                return Err(errors::no_live_plugin_action().into());
            };
            self.start_page(owner, opened.session_id, ticket, outgoing, terminal);
            Ok(Outcome::unchanged(result))
        })
    }

    fn inspector_url(
        &self,
        owner: u64,
        params: inspector::OpenUrlParams,
    ) -> BackendFuture<'_, Empty> {
        Box::pin(async move {
            let session = CoreId::new(params.session_id.as_str())
                .map_err(|_| errors::no_such_inspector_session(&params.session_id))?;
            self.sdk
                .inspector_url(owner, session, params.url)
                .await
                .map_err(|error| map_inspector_session_error(error, &params.session_id))?;
            Ok(Outcome::unchanged(Empty {}))
        })
    }

    fn inspector_close(
        &self,
        owner: u64,
        params: inspector::CloseParams,
    ) -> BackendFuture<'_, inspector::CloseResult> {
        Box::pin(async move {
            let session = CoreId::new(params.session_id.as_str()).map_err(|_| {
                BackendFailure::from(errors::no_such_inspector_session(&params.session_id))
            })?;
            let counters = self
                .sdk
                .inspector_close(
                    owner,
                    &session,
                    params.blocked_requests.get().cast_unsigned(),
                )
                .await
                .map_err(|error| map_inspector_session_error(error, &params.session_id))?;
            Ok(Outcome::unchanged(inspector::CloseResult {
                revision: self.engine.committed().revision,
                session_id: params.session_id,
                counters: inspector_counters(counters)?,
            }))
        })
    }

    fn connection_closed(&self, owner: u64) {
        let had_inspector = self
            .inspector_owners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&owner);
        if !had_inspector {
            return;
        }
        // clone: the background close task shares the SDK provider.
        let sdk = Arc::clone(&self.sdk);
        self.spawn_background(async move {
            let _ = sdk.connection_closed(owner).await;
        });
    }
}

fn map_sdk_error(error: SdkError) -> BackendFailure {
    BackendFailure::from(match error {
        SdkError::Inspector(
            InspectorError::NoLivePluginAction | InspectorError::UnknownSession,
        ) => errors::no_live_plugin_action(),
        SdkError::Inspector(InspectorError::NotRunning) => errors::plugin_not_running(),
        SdkError::Inspector(InspectorError::NoPropertyInspector) => errors::no_property_inspector(),
        SdkError::Inspector(InspectorError::AlreadyOpen) => errors::inspector_already_open(),
        SdkError::Inspector(InspectorError::ConnectionLimit) => {
            errors::too_many_inspectors(errors::InspectorLimit::PerConnection)
        }
        SdkError::Inspector(InspectorError::DaemonLimit) => {
            errors::too_many_inspectors(errors::InspectorLimit::PerDaemon)
        }
        SdkError::Inspector(InspectorError::ForeignSession) => errors::foreign_session(),
        _ => errors::package_store_unavailable(),
    })
}

fn map_inspector_session_error(error: SdkError, session: &inspector::SessionId) -> BackendFailure {
    match error {
        SdkError::Inspector(InspectorError::UnknownSession) => {
            errors::no_such_inspector_session(session).into()
        }
        SdkError::Inspector(InspectorError::ForeignSession) => errors::foreign_session().into(),
        other => map_sdk_error(other),
    }
}

/// The wire counters. A counter past `2^53 - 1` cannot be a
/// `Count`, and refuses the reply as `no_live_plugin_action`.
fn inspector_counters(
    value: HostInspectorCounters,
) -> Result<inspector::InspectorCounters, BackendFailure> {
    let count = |value| {
        Count::new(value).ok_or_else(|| BackendFailure::from(errors::no_live_plugin_action()))
    };
    Ok(inspector::InspectorCounters {
        accepted: count(value.accepted)?,
        dropped: count(value.dropped)?,
        sent: count(value.sent)?,
        settings_changed: count(value.settings_changed)?,
        blocked: count(value.blocked)?,
    })
}

#[cfg(test)]
mod tests;
