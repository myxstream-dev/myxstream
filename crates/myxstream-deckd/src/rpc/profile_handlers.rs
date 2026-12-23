//! Profile handlers responsibilities.

use myxstream_ipc::dto::deck::device;

use super::{
    Arc, BoundedVec, DeckError, DeckService, Duration, Path, RpcError, ToRpc, True, UniqueIds,
    asset, authoring, backup, bounded_archive_mutation, bounded_archive_read,
    bounded_archive_write, engine, general, internal, notifications, profile, publish,
    select_format3_product_id,
};
use myxstream_actions::capabilities::CapabilityRequest;

use crate::wire::wire_invariant;

impl DeckService {
    pub(super) async fn list_desktop_applications(
        &self,
    ) -> Result<general::ApplicationsResult, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        let source = Arc::clone(&self.applications); // clone: the blocking scan owns the desktop seam after handler suspension.
        let (applications, browser_ids, ai_agents) = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || source()),
        )
        .await
        .map_err(|_| DeckError::DesktopRequestTimeout.to_rpc())?
        .map_err(|_| internal())?;
        Ok(general::ApplicationsResult {
            revision: state.revision,
            applications: BoundedVec::new(applications).map_err(|error| {
                wire_invariant(
                    "list_desktop_applications",
                    "applications",
                    error.reason(),
                    None,
                )
                .to_rpc()
            })?,
            browser_ids: BoundedVec::new(browser_ids).map_err(|error| {
                wire_invariant(
                    "list_desktop_applications",
                    "browserIds",
                    error.reason(),
                    None,
                )
                .to_rpc()
            })?,
            ai_agents: BoundedVec::new(ai_agents).map_err(|error| {
                wire_invariant(
                    "list_desktop_applications",
                    "aiAgents",
                    error.reason(),
                    None,
                )
                .to_rpc()
            })?,
        })
    }

    pub(super) async fn list_hotkey_presets(&self) -> Result<general::PresetsResult, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        let rows = match self.desktop_actions.as_ref() {
            Some(actions) => {
                let defaults = actions.hotkey_presets();
                let actions = Arc::clone(actions); // clone: the bounded desktop query owns the shared action seam.
                tokio::time::timeout(
                    Duration::from_secs(2),
                    actions.hotkey_presets_with_bindings(),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(defaults)
            }
            None => Vec::new(),
        };
        super::hotkey_presets::result(state.revision, rows)
    }

    authoring_mutation!(profile_create, create_profile, profile::CreateParams);
    authoring_mutation!(
        profile_create_audio,
        create_audio_starter,
        profile::AudioStarterParams
    );
    authoring_mutation!(
        profile_duplicate,
        duplicate_profile,
        profile::DuplicateParams
    );
    authoring_mutation!(profile_rename, rename_profile, profile::RenameParams);
    authoring_mutation!(profile_move, move_profile, profile::MoveParams);
    authoring_mutation!(profile_activate, activate_profile, profile::ActivateParams);
    pub(super) async fn profile_navigate(
        &self,
        params: profile::NavigateParams,
    ) -> Result<authoring::AuthoringResult, RpcError> {
        // The deployed target, including SDK ownership, is resolved before a
        // contextual page is validated and stored.
        let device = params.device_id.id().clone(); // clone: result conversion retains the request device.
        let result = self
            .runtime
            .navigate_profile(&self.engine, params)
            .await
            .map_err(|error| error.to_rpc())?;
        tokio::task::spawn_blocking(move || engine::authoring::result(&result, &device))
            .await
            .map_err(|_| internal())?
            .map_err(|error| error.to_rpc())
    }
    authoring_mutation!(profile_default, set_default_profile, profile::ProfileParams);
    authoring_mutation!(profile_delete, delete_profile, profile::DeleteParams);
    authoring_mutation!(
        context_enabled,
        set_context_enabled,
        profile::ContextEnabledParams
    );
    authoring_mutation!(context_add, add_context_rule, profile::AddRuleParams);
    authoring_mutation!(
        context_update,
        update_context_rule,
        profile::UpdateRuleParams
    );
    authoring_mutation!(
        context_remove,
        remove_context_rule,
        profile::RemoveRuleParams
    );
    authoring_mutation!(
        authoring_initialize,
        initialize,
        authoring::DeviceRevisionParams
    );
    authoring_mutation!(authoring_edit, edit_authoring, authoring::EditParams);
    authoring_mutation!(
        authoring_publish,
        publish_authoring,
        authoring::PublishParams
    );
    authoring_mutation!(
        authoring_live_edit,
        live_edit_authoring,
        authoring::LiveEditParams
    );

    pub(super) async fn authoring_validate_live_edit(
        &self,
        params: authoring::LiveEditParams,
    ) -> Result<authoring::ValidateLiveEditResult, RpcError> {
        self.engine_with_artwork()
            .validate_live_edit_authoring(params)
            .await
            .map_err(|error| error.to_rpc())?;
        Ok(authoring::ValidateLiveEditResult {})
    }

    pub(super) async fn profile_preview_delete(
        &self,
        params: profile::PreviewDeleteParams,
    ) -> Result<profile::RemovalPreview, RpcError> {
        self.engine
            .preview_profile_delete(params)
            .await
            .map_err(|error| error.to_rpc())
    }

    pub(super) async fn context_get(
        &self,
        params: device::DeviceParams,
    ) -> Result<device::ContextResult, RpcError> {
        let snapshot = self.engine.read().await.map_err(|error| error.to_rpc())?;
        crate::device_runtime::context_result(&snapshot, params.device_id)
            .map_err(|error| error.to_rpc())
    }

    pub(super) async fn authoring_get(
        &self,
        params: authoring::GetParams,
    ) -> Result<authoring::AuthoringState, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        tokio::task::spawn_blocking(move || {
            engine::authoring::state_dto(
                &state,
                params.device_id.id(),
                params.profile_ids.as_ref().map(UniqueIds::as_slice),
            )
        })
        .await
        .map_err(|_| internal())?
        .map_err(|error| error.to_rpc())
    }

    pub(super) async fn preview_page(
        &self,
        params: authoring::PreviewPageParams,
    ) -> Result<authoring::PreviewPageResult, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        self.renderer
            .preview_page(state, params, self.engine.action_contract())
            .await
            .map_err(|error| error.to_rpc())
    }

    pub(super) async fn preview_contained(
        &self,
        params: authoring::PreviewContainedParams,
    ) -> Result<authoring::PreviewContainedResult, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        self.renderer
            .preview_contained(state, params, self.engine.action_contract())
            .await
            .map_err(|error| error.to_rpc())
    }

    pub(super) async fn preview_key(
        &self,
        params: authoring::PreviewKeyParams,
    ) -> Result<authoring::PreviewKeyResult, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        self.renderer
            .preview_key(state, params, self.engine.action_contract())
            .await
            .map_err(|error| error.to_rpc())
    }

    pub(super) async fn preview_options(
        &self,
        params: authoring::PreviewOptionsParams,
    ) -> Result<authoring::PreviewOptionsResult, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        self.renderer
            .preview_options(state, params, self.engine.action_contract())
            .await
            .map_err(|error| error.to_rpc())
    }

    pub(super) async fn probe_command_paths(
        &self,
        params: authoring::ProbeCommandPathsParams,
    ) -> Result<authoring::ProbeCommandPathsResult, RpcError> {
        let actions = self.desktop_actions.as_ref().ok_or_else(internal)?;
        let value = actions
            .invoke(CapabilityRequest {
                operation: "desktop.probe".to_owned(),
                arguments: serde_json::json!({
                    "kind": "command",
                    "path": params.executable.as_str(),
                    "startIn": params.start_in.as_str(),
                })
                .as_object()
                .cloned()
                .ok_or_else(internal)?,
            })
            .await
            .map_err(|_| internal())?;
        serde_json::from_value(value).map_err(|_| internal())
    }

    pub(super) async fn backup_export_device(
        &self,
        params: backup::DevicePathParams,
    ) -> Result<backup::SummaryResult, RpcError> {
        let summary = bounded_archive_write(
            self.archive()?
                .export_device(params.device_id.id(), Path::new(params.path.as_str())),
        )
        .await
        .map_err(|error| error.to_rpc())?;
        Ok(backup::SummaryResult {
            revision: self.engine.committed().revision,
            summary,
        })
    }

    pub(super) async fn backup_inspect_device(
        &self,
        params: backup::DevicePathParams,
    ) -> Result<backup::InspectionResult, RpcError> {
        let inspection = bounded_archive_read(
            self.archive()?
                .inspect_device(params.device_id.id(), Path::new(params.path.as_str())),
        )
        .await
        .map_err(|error| error.to_rpc())?;
        let plugin_settings_labels = self
            .plugins()
            .installed
            .as_ref()
            .map_or_else(backup::BackupPluginLabels::default, |installed| {
                installed.backup_plugin_labels(&inspection.parts().plugin_settings)
            });
        Ok(backup::InspectionResult {
            revision: self.engine.committed().revision,
            inspection,
            plugin_settings_labels,
        })
    }

    pub(super) async fn backup_restore_device(
        &self,
        params: backup::RestoreDeviceParams,
    ) -> Result<backup::RestoreDeviceResult, RpcError> {
        let target = params.device_id.id().clone(); // clone: inspection and commit share the target identity.
        // The restore replaces the deck's brightness, so it holds the deck's
        // display lane as setBrightness does (lane before engine):
        // a brightness change in flight finishes first and
        // can never land between this commit and its hardware sync.
        let _display = self.display_lane(&target).await?;
        let runtime = Arc::clone(&self.runtime); // clone: the profile-slot check owns the runtime view until admission.
        let archive = self.archive()?;
        let path = Path::new(params.path.as_str()).to_path_buf();
        let expected_digest = params.expected_archive_sha256.clone(); // clone: the admission future owns the inspected digest.
        let restored = bounded_archive_mutation(move |admission| async move {
            archive
                .restore_device_admitted(
                    target,
                    params.expected_revision,
                    &path,
                    &expected_digest,
                    params.confirm,
                    move |device| runtime.controls_held(device),
                    admission,
                )
                .await
        })
        .await
        .map_err(|error| error.to_rpc())?;
        Ok(backup::RestoreDeviceResult {
            revision: restored.commit.after.revision,
            catalog_revision: engine::authoring::catalog_revision(&restored.commit.after.catalog)
                .map_err(|error| error.to_rpc())?,
            inspection: restored.inspection,
            restored: True,
            plugin_settings_restored: restored.plugin_settings.restored,
            plugin_settings_replaced: restored.plugin_settings.replaced,
            plugin_settings_failed: restored.plugin_settings.failed,
        })
    }

    pub(super) async fn backup_export_profile(
        &self,
        params: backup::ExportProfileParams,
    ) -> Result<backup::ProfileSummaryResult, RpcError> {
        let parts = params.into_parts();
        let archive = self.archive()?;
        let source = parts
            .source
            .unwrap_or(myxstream_ipc::dto::deck::values::View::Draft);
        let runtime = Arc::clone(&self.runtime); // clone: Format-3 selection observes the runtime only after path and profile admission.
        let summary = bounded_archive_write(async {
            if parts.format == Some(backup::ArchiveFormat::StreamDeck) {
                let device_id = parts.device_id.id().clone(); // clone: archive admission and runtime observation share the device identity.
                archive
                    .export_profile_format3(
                        parts.device_id.id(),
                        &parts.profile_id,
                        Path::new(parts.path.as_str()),
                        source,
                        move |snapshot, record, profile| {
                            let observed = if !record.virtual_device
                                && record
                                    .descriptor_id
                                    .registry()
                                    .is_some_and(|descriptor| descriptor.pids.len() > 1)
                            {
                                match runtime.device(snapshot, &device_id) {
                                    Ok(device) => Some(device),
                                    Err(DeckError::Disconnected) => None,
                                    Err(error) => return Err(error),
                                }
                                .and_then(|device| {
                                    let parts = device.into_parts();
                                    parts.usb.and_then(|usb| {
                                        u16::try_from(usb.pid.get())
                                            .ok()
                                            .map(|pid| (parts.connected, pid))
                                    })
                                })
                            } else {
                                None
                            };
                            select_format3_product_id(
                                record,
                                profile
                                    .bundle_source
                                    .as_ref()
                                    .map(|source| source.device_type.get()),
                                observed,
                            )
                        },
                    )
                    .await
            } else {
                archive
                    .export_profile_native(
                        parts.device_id.id(),
                        &parts.profile_id,
                        Path::new(parts.path.as_str()),
                        source,
                        parts.include_unsupported == Some(true),
                    )
                    .await
            }
        })
        .await
        .map_err(|error| error.to_rpc())?;
        Ok(backup::ProfileSummaryResult {
            revision: self.engine.committed().revision,
            summary,
        })
    }

    pub(super) async fn backup_inspect_profile(
        &self,
        params: backup::PathParams,
    ) -> Result<backup::ProfileSummaryResult, RpcError> {
        let summary = bounded_archive_read(
            self.archive()?
                .inspect_profile(Path::new(params.path.as_str())),
        )
        .await
        .map_err(|error| error.to_rpc())?;
        Ok(backup::ProfileSummaryResult {
            revision: self.engine.committed().revision,
            summary,
        })
    }

    pub(super) async fn backup_import_profile(
        &self,
        params: backup::ImportProfileParams,
    ) -> Result<authoring::AuthoringResult, RpcError> {
        let device = params.device_id.id().clone(); // clone: result conversion retains the request identity.
        let archive = self.archive()?;
        let path = Path::new(params.path.as_str()).to_path_buf();
        let expected_digest = params.expected_archive_sha256.clone(); // clone: the admitted import future owns its optional digest.
        let target = device.clone(); // clone: RPC projection retains the device after the admitted mutation.
        let result = bounded_archive_mutation(move |admission| async move {
            archive
                .import_profile_admitted(
                    target,
                    params.expected_revision,
                    &path,
                    expected_digest.as_ref(),
                    admission,
                )
                .await
        })
        .await
        .map_err(|error| error.to_rpc())?;
        tokio::task::spawn_blocking(move || engine::authoring::result(&result, &device))
            .await
            .map_err(|_| internal())?
            .map_err(|error| error.to_rpc())
    }

    pub(super) async fn asset_import(
        &self,
        params: backup::PathParams,
    ) -> Result<asset::AssetResult, RpcError> {
        let archive = self.archive()?;
        let path = Path::new(params.path.as_str());
        let path = archive
            .admit_input_path(path)
            .map_err(|error| error.to_rpc())?;
        let imported = archive
            .assets()
            .import(&path)
            .await
            .map_err(|error| error.to_rpc())?;
        Ok(asset::AssetResult {
            revision: self.engine.committed().revision,
            asset: imported.asset,
        })
    }

    pub(super) async fn icon_list(
        &self,
        params: &asset::IconListParams,
    ) -> Result<asset::IconListResult, RpcError> {
        let mut parts = self
            .archive()?
            .assets()
            .icons(params, self.renderer.as_ref())
            .await
            .map_err(|error| error.to_rpc())?
            .into_parts();
        parts.revision = self.engine.committed().revision;
        asset::IconListResult::new(parts).map_err(|error| {
            wire_invariant("icon_list", "IconListResult", error.reason(), None).to_rpc()
        })
    }

    pub(super) fn icon_pack_list(&self) -> Result<asset::PackListResult, RpcError> {
        let packs = self
            .archive()?
            .assets()
            .packs()
            .map_err(|error| error.to_rpc())?;
        Ok(asset::PackListResult {
            revision: self.engine.committed().revision,
            packs: BoundedVec::new(packs).map_err(|error| {
                wire_invariant("icon_pack_list", "packs", error.reason(), None).to_rpc()
            })?,
        })
    }

    pub(super) async fn icon_pack_import(
        &self,
        params: backup::PathParams,
    ) -> Result<asset::PackResult, RpcError> {
        let archive = self.archive()?;
        let path = Path::new(params.path.as_str());
        let path = archive
            .admit_input_path(path)
            .map_err(|error| error.to_rpc())?;
        let imported = bounded_archive_write(archive.assets().import_pack(&path))
            .await
            .map_err(|error| error.to_rpc())?;
        let revision = if imported.changed {
            let hub = self.hub.clone(); // clone: the actor-owned callback enqueues before the reply.
            let pack = imported.pack.clone(); // clone: notification and method result own the same row.
            self.engine
                .advance_revision_with(move |revision| {
                    publish::<notifications::IconPackChanged>(
                        &hub,
                        &notifications::IconPackChangedParams {
                            revision,
                            icon_pack: pack,
                        },
                    );
                })
                .await
                .map_err(|error| error.to_rpc())?
        } else {
            self.engine.committed().revision
        };
        Ok(asset::PackResult {
            revision,
            pack: imported.pack,
        })
    }

    pub(super) async fn icon_pack_remove(
        &self,
        params: asset::PackIdParams,
    ) -> Result<asset::PackRemovedResult, RpcError> {
        let id = self
            .archive()?
            .assets()
            .remove_pack(&params.pack_id)
            .await
            .map_err(|error| error.to_rpc())?;
        let hub = self.hub.clone(); // clone: the actor-owned callback enqueues before the reply.
        let notified = id.clone(); // clone: notification and method result own the same identity.
        let revision = self
            .engine
            .advance_revision_with(move |revision| {
                publish::<notifications::IconPackRemoved>(
                    &hub,
                    &notifications::IconPackRemovedParams {
                        revision,
                        id: notified,
                    },
                );
            })
            .await
            .map_err(|error| error.to_rpc())?;
        Ok(asset::PackRemovedResult {
            revision,
            pack_id: id,
            removed: True,
        })
    }
}
