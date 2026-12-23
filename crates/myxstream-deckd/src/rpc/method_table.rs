//! Method table responsibilities.

use super::{
    Arc, DeckService, FrameSelection, Method, Methods, NoParams, RegistryError, RpcError, ToRpc,
    asset, authoring, backup, deck_diagnostics, device, general, profile, settings_dto, sound_dto,
    store_dto,
};

/// Register the deck service methods and the plugin host extension.
#[expect(
    clippy::too_many_lines,
    reason = "one explicit typed registration per RPC method"
)]
pub(crate) fn methods() -> Result<Methods<DeckService>, RegistryError> {
    let mut methods = Methods::new();
    methods.register(
        <general::Snapshot as Method>::NAME,
        |service: Arc<DeckService>, _, NoParams {}| async move { service.snapshot().await },
    )?;
    methods.register(
        <general::ListDesktopApplications as Method>::NAME,
        |service: Arc<DeckService>, _, NoParams {}| async move {
            service.list_desktop_applications().await
        },
    )?;
    methods.register(
        <general::ListHotkeyPresets as Method>::NAME,
        |service: Arc<DeckService>, _, NoParams {}| async move {
            service.list_hotkey_presets().await
        },
    )?;
    methods.register(
        <device::SetupPreviewSet as Method>::NAME,
        |service: Arc<DeckService>, connection, params: device::SetupPreviewSetParams| async move {
            service
                .device_setup_preview_set(connection.id().get(), params)
                .await
        },
    )?;
    methods.register(
        <device::SetupPreviewClear as Method>::NAME,
        |service: Arc<DeckService>, connection, params: device::DeviceParams| async move {
            service
                .device_setup_preview_clear(connection.id().get(), params)
                .await
        },
    )?;
    methods.register(
        <store_dto::RestoreBackup as Method>::NAME,
        |service: Arc<DeckService>, _, params: store_dto::RestoreParams| async move {
            service.store_restore(params).await
        },
    )?;
    methods.register(
        <device::UpdateSettings as Method>::NAME,
        |service: Arc<DeckService>, _, params| async move {
            service.device_update_settings(params).await
        },
    )?;
    methods.register(
        <device::SetBrightness as Method>::NAME,
        |service: Arc<DeckService>, _, params: device::BrightnessParams| async move {
            service.device_set_brightness(params).await
        },
    )?;
    methods.register(
        <device::SetDisplayPower as Method>::NAME,
        |service: Arc<DeckService>, _, params: device::DisplayPowerParams| async move {
            service.device_set_display_power(params).await
        },
    )?;
    methods.register(
        <device::ArmIdentify as Method>::NAME,
        |service: Arc<DeckService>, _, params: device::ArmIdentifyParams| async move {
            service.device_arm_identify(params).await
        },
    )?;
    methods.register(
        <device::ArmIdentifySet as Method>::NAME,
        |service: Arc<DeckService>, connection, params: device::ArmIdentifySetParams| async move {
            service
                .device_arm_identify_set(connection.id().get(), params)
                .await
        },
    )?;
    methods.register(
        <device::CancelIdentify as Method>::NAME,
        |service: Arc<DeckService>, _, params: device::DeviceParams| async move {
            service.device_cancel_identify(params).await
        },
    )?;
    methods.register(
        <device::CancelIdentifySet as Method>::NAME,
        |service: Arc<DeckService>, _, params: device::CancelIdentifySetParams| async move {
            service.device_cancel_identify_set(params).await
        },
    )?;
    methods.register(
        <device::Flash as Method>::NAME,
        |service: Arc<DeckService>, _, params: device::DeviceParams| async move {
            service.device_flash(params).await
        },
    )?;
    methods.register(
        <device::TestControl as Method>::NAME,
        |service: Arc<DeckService>, _, params: device::TestControlParams| async move {
            service.device_test_control(params).await
        },
    )?;
    methods.register(
        <device::GetFrames as Method>::NAME,
        |service: Arc<DeckService>, _, params: device::GetFramesParams| async move {
            service.device_get_frames(params).await
        },
    )?;
    methods.register(
        <device::SelectFrames as Method>::NAME,
        |_: Arc<DeckService>, connection, params: device::SelectFramesParams| async move {
            let Some(selection) = connection.slot::<FrameSelection>() else {
                return Err(RpcError::internal());
            };
            *selection
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                params.device_id.as_ref().map(|device| device.id().clone()); // clone: the connection slot owns its selection.
            Ok(device::SelectFramesResult {
                device_id: params.device_id,
            })
        },
    )?;
    methods.register(
        <device::CreateVirtual as Method>::NAME,
        |service: Arc<DeckService>, _, params: device::CreateVirtualParams| async move {
            service.device_create_virtual(params).await
        },
    )?;
    methods.register(
        <device::ReshapeVirtual as Method>::NAME,
        |service: Arc<DeckService>, _, params: device::ReshapeVirtualParams| async move {
            service.device_reshape_virtual(params).await
        },
    )?;
    methods.register(
        <device::Remove as Method>::NAME,
        |service: Arc<DeckService>, _, params: device::RemoveParams| async move {
            service.device_remove(params).await
        },
    )?;
    methods.register(
        <device::Reset as Method>::NAME,
        |service: Arc<DeckService>, _, params: device::ResetParams| async move {
            service.device_reset(params).await
        },
    )?;
    methods.register(
        <device::VirtualInputMethod as Method>::NAME,
        |service: Arc<DeckService>, connection, params: device::VirtualInputParams| async move {
            service
                .device_virtual_input(connection.id().get(), params)
                .await
        },
    )?;
    methods.register(
        <profile::Create as Method>::NAME,
        |service: Arc<DeckService>, _, params: profile::CreateParams| async move {
            service.profile_create(params).await
        },
    )?;
    methods.register(
        <profile::CreateAudioStarter as Method>::NAME,
        |service: Arc<DeckService>, _, params: profile::AudioStarterParams| async move {
            service.profile_create_audio(params).await
        },
    )?;
    methods.register(
        <profile::Duplicate as Method>::NAME,
        |service: Arc<DeckService>, _, params: profile::DuplicateParams| async move {
            service.profile_duplicate(params).await
        },
    )?;
    methods.register(
        <profile::Rename as Method>::NAME,
        |service: Arc<DeckService>, _, params: profile::RenameParams| async move {
            service.profile_rename(params).await
        },
    )?;
    methods.register(
        <profile::Move as Method>::NAME,
        |service: Arc<DeckService>, _, params: profile::MoveParams| async move {
            service.profile_move(params).await
        },
    )?;
    methods.register(
        <profile::Activate as Method>::NAME,
        |service: Arc<DeckService>, _, params: profile::ActivateParams| async move {
            service.profile_activate(params).await
        },
    )?;
    methods.register(
        <profile::Navigate as Method>::NAME,
        |service: Arc<DeckService>, _, params: profile::NavigateParams| async move {
            service.profile_navigate(params).await
        },
    )?;
    methods.register(
        <profile::SetDefault as Method>::NAME,
        |service: Arc<DeckService>, _, params: profile::ProfileParams| async move {
            service.profile_default(params).await
        },
    )?;
    methods.register(
        <profile::PreviewDelete as Method>::NAME,
        |service: Arc<DeckService>, _, params: profile::PreviewDeleteParams| async move {
            service.profile_preview_delete(params).await
        },
    )?;
    methods.register(
        <profile::Delete as Method>::NAME,
        |service: Arc<DeckService>, _, params: profile::DeleteParams| async move {
            service.profile_delete(params).await
        },
    )?;
    methods.register(
        <device::GetContext as Method>::NAME,
        |service: Arc<DeckService>, _, params: device::DeviceParams| async move {
            service.context_get(params).await
        },
    )?;
    methods.register(
        <profile::SetContextEnabled as Method>::NAME,
        |service: Arc<DeckService>, _, params: profile::ContextEnabledParams| async move {
            service.context_enabled(params).await
        },
    )?;
    methods.register(
        <profile::AddContextRule as Method>::NAME,
        |service: Arc<DeckService>, _, params: profile::AddRuleParams| async move {
            service.context_add(params).await
        },
    )?;
    methods.register(
        <profile::UpdateContextRule as Method>::NAME,
        |service: Arc<DeckService>, _, params: profile::UpdateRuleParams| async move {
            service.context_update(params).await
        },
    )?;
    methods.register(
        <profile::RemoveContextRule as Method>::NAME,
        |service: Arc<DeckService>, _, params: profile::RemoveRuleParams| async move {
            service.context_remove(params).await
        },
    )?;
    methods.register(
        <authoring::Get as Method>::NAME,
        |service: Arc<DeckService>, _, params: authoring::GetParams| async move {
            service.authoring_get(params).await
        },
    )?;
    methods.register(
        <authoring::Initialize as Method>::NAME,
        |service: Arc<DeckService>, _, params: authoring::DeviceRevisionParams| async move {
            service.authoring_initialize(params).await
        },
    )?;
    methods.register(
        <authoring::Edit as Method>::NAME,
        |service: Arc<DeckService>, _, params: authoring::EditParams| async move {
            service.authoring_edit(params).await
        },
    )?;
    methods.register(
        <authoring::Publish as Method>::NAME,
        |service: Arc<DeckService>, _, params: authoring::PublishParams| async move {
            service.authoring_publish(params).await
        },
    )?;
    methods.register(
        <authoring::LiveEdit as Method>::NAME,
        |service: Arc<DeckService>, _, params: authoring::LiveEditParams| async move {
            service.authoring_live_edit(params).await
        },
    )?;
    methods.register(
        <authoring::ValidateLiveEdit as Method>::NAME,
        |service: Arc<DeckService>, _, params: authoring::LiveEditParams| async move {
            service.authoring_validate_live_edit(params).await
        },
    )?;
    methods.register(
        <authoring::PreviewPage as Method>::NAME,
        |service: Arc<DeckService>, _, params: authoring::PreviewPageParams| async move {
            service.preview_page(params).await
        },
    )?;
    methods.register(
        <authoring::PreviewKey as Method>::NAME,
        |service: Arc<DeckService>, _, params: authoring::PreviewKeyParams| async move {
            service.preview_key(params).await
        },
    )?;
    methods.register(
        <authoring::PreviewOptions as Method>::NAME,
        |service: Arc<DeckService>, _, params: authoring::PreviewOptionsParams| async move {
            service.preview_options(params).await
        },
    )?;
    methods.register(
        <authoring::PreviewContained as Method>::NAME,
        |service: Arc<DeckService>, _, params: authoring::PreviewContainedParams| async move {
            service.preview_contained(params).await
        },
    )?;
    methods.register(
        <authoring::ProbeCommandPaths as Method>::NAME,
        |service: Arc<DeckService>, _, params: authoring::ProbeCommandPathsParams| async move {
            service.probe_command_paths(params).await
        },
    )?;
    methods.register(
        <backup::ExportDevice as Method>::NAME,
        |service: Arc<DeckService>, _, params: backup::DevicePathParams| async move {
            service.backup_export_device(params).await
        },
    )?;
    methods.register(
        <backup::InspectDevice as Method>::NAME,
        |service: Arc<DeckService>, _, params: backup::DevicePathParams| async move {
            service.backup_inspect_device(params).await
        },
    )?;
    methods.register(
        <backup::RestoreDevice as Method>::NAME,
        |service: Arc<DeckService>, _, params: backup::RestoreDeviceParams| async move {
            Box::pin(service.backup_restore_device(params)).await
        },
    )?;
    methods.register(
        <backup::ExportProfile as Method>::NAME,
        |service: Arc<DeckService>, _, params: backup::ExportProfileParams| async move {
            service.backup_export_profile(params).await
        },
    )?;
    methods.register(
        <backup::InspectProfile as Method>::NAME,
        |service: Arc<DeckService>, _, params: backup::PathParams| async move {
            service.backup_inspect_profile(params).await
        },
    )?;
    methods.register(
        <backup::ImportProfile as Method>::NAME,
        |service: Arc<DeckService>, _, params: backup::ImportProfileParams| async move {
            service.backup_import_profile(params).await
        },
    )?;
    methods.register(
        <asset::Import as Method>::NAME,
        |service: Arc<DeckService>, _, params: backup::PathParams| async move {
            service.asset_import(params).await
        },
    )?;
    methods.register(
        <asset::IconList as Method>::NAME,
        |service: Arc<DeckService>, _, params: asset::IconListParams| async move {
            service.icon_list(&params).await
        },
    )?;
    methods.register(
        <asset::PackList as Method>::NAME,
        |service: Arc<DeckService>, _, NoParams {}| async move { service.icon_pack_list() },
    )?;
    methods.register(
        <asset::PackImport as Method>::NAME,
        |service: Arc<DeckService>, _, params: backup::PathParams| async move {
            service.icon_pack_import(params).await
        },
    )?;
    methods.register(
        <asset::PackRemove as Method>::NAME,
        |service: Arc<DeckService>, _, params: asset::PackIdParams| async move {
            service.icon_pack_remove(params).await
        },
    )?;
    crate::plugin_host::register(&mut methods)?;
    methods.register(
        <deck_diagnostics::Get as Method>::NAME,
        |service: Arc<DeckService>, _, NoParams {}| async move { service.diagnostics().await },
    )?;
    methods.register(
        <sound_dto::Preview as Method>::NAME,
        |service: Arc<DeckService>, connection, params: sound_dto::PreviewParams| async move {
            service
                .sound_preview
                .preview(connection.id().get(), params)
                .await?;
            Ok(sound_dto::PreviewResult {})
        },
    )?;
    methods.register(
        <sound_dto::StopPreview as Method>::NAME,
        |service: Arc<DeckService>, _, NoParams {}| async move {
            service.sound_preview.stop_preview().await?;
            Ok(sound_dto::PreviewResult {})
        },
    )?;
    methods.register(
        <sound_dto::SystemCue as Method>::NAME,
        |service: Arc<DeckService>, _, params: sound_dto::SoundParams| async move {
            if params.sound.as_str() != "pop" {
                return Err(RpcError::invalid_params(
                    &myxstream_ipc::codec::JsonPointer::root().key("sound"),
                    myxstream_ipc::error::Reason::UnknownValue,
                ));
            }
            Ok(sound_dto::SystemCueResult {
                played: service.system_cue.play_pop().await,
            })
        },
    )?;
    methods.register(
        <sound_dto::SetReducedMotion as Method>::NAME,
        |service: Arc<DeckService>, _, params: sound_dto::ReducedMotionParams| async move {
            service
                .runtime
                .set_reduced_motion(params.reduced)
                .await
                .map_err(|error| error.to_rpc())?;
            Ok(sound_dto::PreviewResult {})
        },
    )?;
    methods.register(
        <settings_dto::Update as Method>::NAME,
        |service: Arc<DeckService>, _, params: settings_dto::UpdateParams| async move {
            service
                .update_follow_theme(params.follow_theme, false)
                .await?;
            Ok(settings_dto::UpdateResult {})
        },
    )?;
    Ok(methods)
}
