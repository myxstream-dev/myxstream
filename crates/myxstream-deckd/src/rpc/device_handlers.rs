//! Device handlers responsibilities.

use super::{
    AppId, Arc, AuthoringHead, BoundedMap, BoundedVec, Component, Count, DeckError, DeckService,
    DeviceId, Int, LifecycleState, Patch, RpcError, StoreState, Text, ThemeToken, Timestamp, ToRpc,
    True, deck_diagnostics, device, diagnostic_session, engine, general, internal,
    merge_store_health, notifications, publish, raw_hex, settled_device, validate_connected,
    validate_control_test, validate_visual_hardware,
};

use crate::wire::wire_invariant;

impl DeckService {
    #[expect(
        clippy::too_many_lines,
        reason = "the diagnostics snapshot explicitly assembles every bounded protocol section"
    )]
    pub(super) async fn diagnostics(&self) -> Result<deck_diagnostics::DeckDiagnostics, RpcError> {
        let snapshot = self.engine.read().await.map_err(|error| error.to_rpc())?;
        let projected = self
            .runtime
            .snapshot(&snapshot)
            .map_err(|error| error.to_rpc())?;
        let metrics = self.runtime.runtime_diagnostics();
        let uptime = self.started.elapsed();
        let gauge = |value: usize| f64::from(u32::try_from(value).unwrap_or(u32::MAX));
        let status = projected.status.parts();
        let connected = projected
            .devices
            .as_slice()
            .iter()
            .filter(|device| device.parts().connected)
            .count();
        let daemon = diagnostic_session(
            uptime,
            vec![
                ("displayWakes", metrics.display_wakes),
                ("swipesRejected", metrics.swipes_rejected),
                ("swipesSuppressed", metrics.swipes_suppressed),
            ],
            vec![
                ("connectedDevices", gauge(connected)),
                ("hardwareFailures", gauge(metrics.hardware_failures)),
                (
                    "knownDevices",
                    gauge(snapshot.catalog.state().devices.len()),
                ),
                ("outputRetries", gauge(metrics.output_retries)),
                ("renderErrors", gauge(metrics.render_errors)),
                ("renderTasks", gauge(metrics.render_tasks)),
            ],
        )
        .map_err(|error| error.to_rpc())?;
        let mut hardware_gauges = vec![("connected", gauge(connected))];
        if let Some([pending, inflight, capacity]) = self.runtime.display_queue() {
            hardware_gauges.extend([
                ("pending", gauge(pending)),
                ("inflight", gauge(inflight)),
                ("capacity", gauge(capacity)),
            ]);
        }
        let hardware = diagnostic_session(uptime, Vec::new(), hardware_gauges)
            .map_err(|error| error.to_rpc())?;
        let runtime = diagnostic_session(
            uptime,
            Vec::new(),
            vec![("heldControls", gauge(metrics.held_controls))],
        )
        .map_err(|error| error.to_rpc())?;
        let audio_peer = self
            .runtime
            .audio_diagnostics()
            .map_or_else(|| diagnostic_session(uptime, Vec::new(), Vec::new()), Ok)
            .map_err(|error| error.to_rpc())?;
        let installed = self
            .plugins
            .installed
            .as_ref()
            .map(crate::plugin_host::installed::Host::list);
        let plugins = plugin_diagnostics(installed.as_ref())?;

        let mut devices = projected.devices.into_vec();
        devices.sort_by(|left, right| {
            left.parts()
                .serial
                .as_str()
                .cmp(right.parts().serial.as_str())
        });
        let devices = devices
            .into_iter()
            .enumerate()
            .map(|(index, device)| {
                let parts = device.into_parts();
                let unit_information = self
                    .runtime
                    .unit_information(parts.serial.as_str())
                    .map(|bytes| raw_hex(&bytes))
                    .map(|text| {
                        let bytes = text.len();
                        Text::<96>::new(text).map_err(|error| {
                            wire_invariant(
                                "diagnostics",
                                "unitInformation",
                                error.reason(),
                                Some(bytes),
                            )
                            .to_rpc()
                        })
                    })
                    .transpose()?;
                Ok(deck_diagnostics::DeviceRow {
                    id: deck_diagnostics::DeviceLabel::new(
                        u8::try_from(index + 1).map_err(|_| internal())?,
                    )
                    .ok_or_else(internal)?,
                    model: parts.model,
                    descriptor_id: parts.descriptor_id,
                    usb: parts.usb,
                    firmware: parts.firmware,
                    unit_information,
                    connected: parts.connected,
                })
            })
            .collect::<Result<Vec<_>, RpcError>>()?;
        let slots = BoundedVec::new(devices).map_err(|error| {
            wire_invariant("diagnostics", "devices", error.reason(), None).to_rpc()
        })?;
        let devices = deck_diagnostics::DeviceRows::new(slots).map_err(|error| {
            wire_invariant("diagnostics", "DeviceRows", error.reason(), None).to_rpc()
        })?;
        let store_rows =
            super::validation::store_health_rows(&snapshot).map_err(|error| error.to_rpc())?;
        let persistence = myxstream_ipc::dto::deck::values::DeckStore::ALL
            .iter()
            .map(|store| {
                store_rows
                    .iter()
                    .find(|problem| problem.store() == *store)
                    .map_or(
                        deck_diagnostics::StoreHealth {
                            store: *store,
                            state: StoreState::Armed,
                            failed_count: Count::ZERO,
                            reason: None,
                        },
                        |problem| deck_diagnostics::StoreHealth {
                            store: *store,
                            state: problem.get().state(),
                            failed_count: problem.get().failed_count(),
                            reason: problem.get().reason(),
                        },
                    )
            })
            .collect();
        let generated_at = {
            let value = myxstream_core::timestamp::Timestamp::new(time::OffsetDateTime::now_utc())
                .map_err(|_| internal())?;
            Timestamp::new(value).map_err(|error| {
                wire_invariant("diagnostics", "generatedAt", error.reason(), None).to_rpc()
            })?
        };
        let audio_link = status.audio.link;
        deck_diagnostics::DeckDiagnostics::new(deck_diagnostics::DeckDiagnosticsParts {
            schema_version: Int::new(1).ok_or_else(internal)?,
            generated_at,
            component: Component::Deck,
            app_id: AppId::Deck,
            version: deck_diagnostics::Version::new(env!("CARGO_PKG_VERSION")).map_err(
                |error| wire_invariant("diagnostics", "version", error.reason(), None).to_rpc(),
            )?,
            protocol: Int::new(1).ok_or_else(internal)?,
            daemon,
            ipc: self.hub.counters(),
            state: deck_diagnostics::DaemonState {
                running: true,
                backend: status.backend.state,
                backend_problem_present: status.backend.problem.is_some(),
                audio_connected: audio_link
                    == myxstream_ipc::dto::deck::status::AudioLinkState::Connected,
                audio_problem_present: matches!(
                    audio_link,
                    myxstream_ipc::dto::deck::status::AudioLinkState::Incompatible
                        | myxstream_ipc::dto::deck::status::AudioLinkState::Unconfirmed
                        | myxstream_ipc::dto::deck::status::AudioLinkState::InvalidResponse
                ),
            },
            devices,
            persistence: deck_diagnostics::StoreHealths::new(persistence).map_err(|error| {
                wire_invariant("diagnostics", "persistence", error.reason(), None).to_rpc()
            })?,
            hardware,
            runtime,
            audio_peer,
            plugins,
        })
        .map_err(|error| {
            wire_invariant("diagnostics", "DeckDiagnostics", error.reason(), None).to_rpc()
        })
    }

    pub(super) async fn device_set_brightness(
        &self,
        params: device::BrightnessParams,
    ) -> Result<device::BrightnessResult, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        let current = self
            .runtime
            .device(&state, params.device_id.id())
            .map_err(|error| error.to_rpc())?;
        validate_visual_hardware(&current).map_err(|error| error.to_rpc())?;
        let _display = self.display_lane(params.device_id.id()).await?;
        // clone: persistence and hardware application each own the checked request.
        let runtime_params = params.clone();
        let stored = self
            .brightness
            .store(&self.engine, params)
            .await
            .map_err(|error| error.to_rpc())?;
        let mut runtime_result = self
            .runtime
            .set_brightness(stored.after, runtime_params, stored.ticket)
            .await
            .map_err(|error| error.to_rpc())?;
        let changed = self
            .publish_runtime_device(runtime_result.device_id.id())
            .await?;
        runtime_result.revision = changed.revision;
        Ok(runtime_result)
    }

    pub(super) async fn device_set_display_power(
        &self,
        params: device::DisplayPowerParams,
    ) -> Result<device::DeviceResult, RpcError> {
        // clone: notification publication retains the id after consuming params.
        let device_id = params.device_id.id().clone();
        let _display = self.display_lane(&device_id).await?;
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        let current = self
            .runtime
            .device(&state, &device_id)
            .map_err(|error| error.to_rpc())?;
        validate_visual_hardware(&current).map_err(|error| error.to_rpc())?;
        if !current.parts().prepared && params.state == device::PowerState::Sleeping {
            return Err(DeckError::NotPrepared.to_rpc());
        }
        let desired = match params.state {
            device::PowerState::Awake => device::DisplayState::Awake,
            device::PowerState::Sleeping => device::DisplayState::Sleeping,
        };
        let current_display = current.parts().display.parts().state;
        if current_display == desired
            || (params.state == device::PowerState::Awake
                && current_display == device::DisplayState::Unconfigured)
        {
            return Ok(device::DeviceResult {
                revision: state.revision,
                device: current,
            });
        }
        let _result = self
            .runtime
            .set_display_power(state, params)
            .await
            .map_err(|error| error.to_rpc())?;
        self.publish_runtime_device(&device_id).await
    }

    pub(super) async fn device_arm_identify(
        &self,
        params: device::ArmIdentifyParams,
    ) -> Result<device::IdentifyResult, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        let current = self
            .runtime
            .device(&state, params.device_id.id())
            .map_err(|error| error.to_rpc())?;
        validate_connected(&current).map_err(|error| error.to_rpc())?;
        let mut result = self
            .runtime
            .arm_identify(state, params)
            .await
            .map_err(|error| error.to_rpc())?;
        let changed = self.publish_runtime_device(result.device_id.id()).await?;
        result.revision = changed.revision;
        Ok(result)
    }

    pub(super) async fn device_cancel_identify(
        &self,
        params: device::DeviceParams,
    ) -> Result<device::IdentifyResult, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        let current = self
            .runtime
            .device(&state, params.device_id.id())
            .map_err(|error| error.to_rpc())?;
        if matches!(current.parts().identify, device::IdentifyState::Idle(_)) {
            return Ok(device::IdentifyResult {
                revision: state.revision,
                device_id: params.device_id,
                identify: current.parts().identify.clone(), // clone: no-op reply owns current identify state.
            });
        }
        let mut result = self
            .runtime
            .cancel_identify(state, params)
            .await
            .map_err(|error| error.to_rpc())?;
        let changed = self.publish_runtime_device(result.device_id.id()).await?;
        result.revision = changed.revision;
        Ok(result)
    }

    pub(super) async fn device_arm_identify_set(
        &self,
        owner: u64,
        params: device::ArmIdentifySetParams,
    ) -> Result<device::IdentifySetResult, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        for device_id in params.device_ids.as_slice() {
            let current = self
                .runtime
                .device(&state, device_id.id())
                .map_err(|error| error.to_rpc())?;
            validate_connected(&current).map_err(|error| error.to_rpc())?;
        }
        let mut result = self
            .runtime
            .arm_identify_set_owned(owner, state, params)
            .await
            .map_err(|error| error.to_rpc())?;
        let device_ids = result.device_ids.as_slice().to_vec();
        for device_id in device_ids {
            result.revision = self.publish_runtime_device(device_id.id()).await?.revision;
        }
        Ok(result)
    }

    pub(super) async fn device_setup_preview_set(
        &self,
        owner: u64,
        params: device::SetupPreviewSetParams,
    ) -> Result<device::SetupPreviewResult, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        let result = self
            .runtime
            .setup_preview_set_owned(owner, state, params)
            .await
            .map_err(|error| error.to_rpc())?;
        Ok(result)
    }

    pub(super) async fn device_setup_preview_clear(
        &self,
        owner: u64,
        params: device::DeviceParams,
    ) -> Result<device::SetupPreviewResult, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        self.runtime
            .setup_preview_clear_owned(owner, state, params)
            .await
            .map_err(|error| error.to_rpc())
    }

    pub(super) async fn device_cancel_identify_set(
        &self,
        params: device::CancelIdentifySetParams,
    ) -> Result<device::CancelIdentifySetResult, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        let mut result = self
            .runtime
            .cancel_identify_set(state, params)
            .await
            .map_err(|error| error.to_rpc())?;
        let device_ids = result.device_ids.as_slice().to_vec();
        for device_id in device_ids {
            result.revision = self.publish_runtime_device(device_id.id()).await?.revision;
        }
        Ok(result)
    }

    pub(super) async fn device_flash(
        &self,
        params: device::DeviceParams,
    ) -> Result<device::FlashResult, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        let current = self
            .runtime
            .device(&state, params.device_id.id())
            .map_err(|error| error.to_rpc())?;
        validate_visual_hardware(&current).map_err(|error| error.to_rpc())?;
        self.runtime
            .flash(state, params)
            .await
            .map_err(|error| error.to_rpc())
    }

    pub(super) async fn device_test_control(
        &self,
        params: device::TestControlParams,
    ) -> Result<device::ControlTestResult, RpcError> {
        let _permit = self
            .engine
            .control_test_permit()
            .await
            .map_err(|error| error.to_rpc())?;
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        validate_control_test(&state, &params).map_err(|error| error.to_rpc())?;
        self.runtime
            .test_control(state, params)
            .await
            .map_err(|error| error.to_rpc())
    }

    pub(super) async fn device_get_frames(
        &self,
        params: device::GetFramesParams,
    ) -> Result<device::FramesResult, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        self.runtime
            .frames(state, params)
            .await
            .map_err(|error| error.to_rpc())
    }

    pub(super) async fn publish_runtime_device(
        &self,
        device_id: &myxstream_core::values::Id,
    ) -> Result<device::DeviceResult, RpcError> {
        let (state, settlement) = self
            .engine
            .runtime_changed_projected(DeviceId::new(device_id.clone())) // clone: the actor request owns the identity while this call builds its result.
            .await
            .map_err(|error| error.to_rpc())?;
        let device = settled_device(
            self.runtime.as_ref(),
            &state,
            device_id,
            settlement.as_ref(),
        )
        .map_err(|error| error.to_rpc())?;
        let result = device::DeviceResult {
            revision: state.revision,
            device,
        };
        publish::<notifications::DeviceChanged>(&self.hub, &result);
        Ok(result)
    }

    pub(super) async fn device_update_settings(
        &self,
        params: myxstream_ipc::dto::audio::values::AtLeastOne<device::UpdateSettingsParams>,
    ) -> Result<device::DeviceResult, RpcError> {
        let params = self.add_bundled_screensaver(params).await?;
        let id = params.get().device_id.id().clone(); // clone: request dispatch retains the identity while awaiting the actor.
        let trim_only = {
            let params = params.get();
            !params.colour_trim.is_absent()
                && params.name.is_absent()
                && params.sleep_after_minutes.is_none()
                && params.sleep_on_lock.is_none()
                && params.swipe_changes_page.is_none()
                && params.touch_brightness.is_none()
                && params.screensaver.is_absent()
                && params.virtual_surface.is_none()
        };
        let result = self
            .engine_with_artwork()
            .update_device_settings(params)
            .await
            .map_err(|error| error.to_rpc())?;
        // Existing M06 settings requests rearm runtime policy even when
        // their stored value is unchanged. Only an equal trim-only patch
        // skips that runtime step.
        if result.effects.device_changed || !trim_only {
            self.runtime
                .settings_updated(id.clone()) // clone: the actor message owns the retained identity.
                .await
                .map_err(|error| error.to_rpc())?;
        }
        let device = self
            .runtime
            .device(&result.after, &id)
            .map_err(|error| error.to_rpc())?;
        Ok(device::DeviceResult {
            revision: result.after.revision,
            device,
        })
    }

    pub(super) async fn add_bundled_screensaver(
        &self,
        params: myxstream_ipc::dto::audio::values::AtLeastOne<device::UpdateSettingsParams>,
    ) -> Result<myxstream_ipc::dto::audio::values::AtLeastOne<device::UpdateSettingsParams>, RpcError>
    {
        let mut params = params.into_inner();
        let Patch::Set(patch) = &mut params.screensaver else {
            return myxstream_ipc::dto::audio::values::AtLeastOne::new(params).map_err(|error| {
                wire_invariant(
                    "add_bundled_screensaver",
                    "UpdateSettingsParams",
                    error.reason(),
                    None,
                )
                .to_rpc()
            });
        };
        let snapshot = self.engine.read().await.map_err(|error| error.to_rpc())?;
        let current_device = self
            .runtime
            .device(&snapshot, params.device_id.id())
            .map_err(|error| error.to_rpc())?;
        let descriptor = current_device.parts().descriptor_id.as_str().to_owned();
        let current = &current_device.parts().settings.parts().screensaver;
        let changes_bundled_source = matches!(
            &patch.source_id,
            Patch::Set(value)
                if current.source_id.as_ref() != Some(value)
                    && crate::bundled_screensavers::poster(&descriptor, value.as_str()).is_some()
        );
        if changes_bundled_source
            && matches!(patch.asset, Patch::Absent)
            && matches!(patch.touch_asset, Patch::Absent)
        {
            // A new bundled source must not
            // retain the old source's key or strip poster.
            patch.asset = Patch::Clear;
            patch.touch_asset = Patch::Clear;
        }
        let enabled = patch.enabled.unwrap_or(current.enabled);
        let source = patch.source.unwrap_or(current.source);
        let source_id = match &patch.source_id {
            Patch::Absent => current.source_id.as_ref(),
            Patch::Clear => None,
            Patch::Set(value) => Some(value),
        };
        let asset_missing = match &patch.asset {
            Patch::Absent => current.asset.is_none(),
            Patch::Clear => true,
            Patch::Set(_) => false,
        };
        if enabled
            && source == device::ScreensaverSource::Theme
            && asset_missing
            && let Some(source_id) = source_id
            && let Some(poster) =
                crate::bundled_screensavers::poster(&descriptor, source_id.as_str())
        {
            // Poster imports intentionally precede rules 1–3; at most 60
            // content-addressed blobs are orphaned and startup GC sweeps them.
            let library = self.archive()?.assets();
            let keys = library
                .import_bytes(poster.keys)
                .await
                .map_err(|_| DeckError::ArtworkUnavailable.to_rpc())?;
            patch.asset = Patch::Set(keys.asset.parts().asset.clone()); // clone: the settings patch owns the imported content reference.
            patch.touch_asset = if let Some(strip) = poster.strip {
                let strip = library
                    .import_bytes(strip)
                    .await
                    .map_err(|_| DeckError::ArtworkUnavailable.to_rpc())?;
                Patch::Set(strip.asset.parts().asset.clone()) // clone: the settings patch owns the imported strip reference.
            } else {
                Patch::Clear
            };
            let base = myxstream_artwork::packaged::screensaver_base().ok_or_else(internal)?;
            let bytes = base.len();
            patch.asset_theme_id = Patch::Set(ThemeToken::new(base).map_err(|error| {
                wire_invariant(
                    "add_bundled_screensaver",
                    "screensaver.assetThemeId",
                    error.reason(),
                    Some(bytes),
                )
                .to_rpc()
            })?);
        }
        myxstream_ipc::dto::audio::values::AtLeastOne::new(params).map_err(|error| {
            wire_invariant(
                "add_bundled_screensaver",
                "UpdateSettingsParams",
                error.reason(),
                None,
            )
            .to_rpc()
        })
    }

    pub(super) async fn device_create_virtual(
        &self,
        params: device::CreateVirtualParams,
    ) -> Result<device::CreateVirtualResult, RpcError> {
        let result = self
            .engine
            .create_virtual_device(params)
            .await
            .map_err(|error| error.to_rpc())?;
        let id = result
            .effects
            .device_id
            .as_ref()
            .map(DeviceId::id)
            .ok_or_else(internal)?;
        let device = self
            .runtime
            .device(&result.after, id)
            .map_err(|error| error.to_rpc())?;
        Ok(device::CreateVirtualResult {
            revision: result.after.revision,
            catalog_revision: engine::authoring::catalog_revision(&result.after.catalog)
                .map_err(|error| error.to_rpc())?,
            device,
        })
    }

    /// The engine re-indexes and commits; the
    /// runtime then re-creates the connection at the new generation.
    pub(super) async fn device_reshape_virtual(
        &self,
        params: device::ReshapeVirtualParams,
    ) -> Result<device::ReshapeVirtualResult, RpcError> {
        let id = params.device_id.clone(); // clone: the reply retains the identity while the actor owns the request.
        let held = Arc::clone(&self.runtime); // clone: held-control sampling occurs later in the same actor turn.
        let result = self
            .engine
            .reshape_virtual_device(params, move |device| held.controls_held(device))
            .await
            .map_err(|error| error.to_rpc())?;
        let device = self
            .runtime
            .device(&result.after, id.id())
            .map_err(|error| error.to_rpc())?;
        Ok(device::CreateVirtualResult {
            revision: result.after.revision,
            catalog_revision: engine::authoring::catalog_revision(&result.after.catalog)
                .map_err(|error| error.to_rpc())?,
            device,
        })
    }

    pub(super) async fn device_virtual_input(
        &self,
        owner: u64,
        params: device::VirtualInputParams,
    ) -> Result<device::VirtualInputResult, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        self.runtime
            .virtual_input_owned(owner, state, params)
            .await
            .map_err(|error| error.to_rpc())
    }

    pub(super) async fn device_remove(
        &self,
        params: device::RemoveParams,
    ) -> Result<device::RemoveResult, RpcError> {
        let id = params.device_id.clone(); // clone: request dispatch retains the identity while awaiting the actor.
        let connected = self.runtime.connected(id.id());
        let result = self
            .engine
            .remove_device(params, connected)
            .await
            .map_err(|error| error.to_rpc())?;
        Ok(device::RemoveResult {
            revision: result.after.revision,
            catalog_revision: engine::authoring::catalog_revision(&result.after.catalog)
                .map_err(|error| error.to_rpc())?,
            device_id: id,
            removed: True,
        })
    }

    pub(super) async fn device_reset(
        &self,
        params: device::ResetParams,
    ) -> Result<device::ResetResult, RpcError> {
        let id = params.device_id.clone(); // clone: the reply retains the identity while the actor owns the request.
        let connected = Arc::clone(&self.runtime); // clone: the in-slot preflight reads the authoritative runtime.
        let held = Arc::clone(&self.runtime); // clone: held-control sampling occurs later in the same actor turn.
        let result = self
            .engine
            .reset_device(
                params,
                move |device| connected.connected(device),
                move |device| held.controls_held(device),
            )
            .await
            .map_err(|error| error.to_rpc())?;
        let device = self
            .runtime
            .device(&result.after, id.id())
            .map_err(|error| error.to_rpc())?;
        Ok(device::ResetResult {
            revision: result.after.revision,
            catalog_revision: engine::authoring::catalog_revision(&result.after.catalog)
                .map_err(|error| error.to_rpc())?,
            device,
        })
    }

    pub(super) async fn snapshot(&self) -> Result<general::DeckSnapshot, RpcError> {
        let state = self.engine.read().await.map_err(|error| error.to_rpc())?;
        let runtime = Arc::clone(&self.runtime); // clone: the blocking snapshot worker owns the runtime seam after handler suspension.
        tokio::task::spawn_blocking(move || {
            let rows = runtime.snapshot(&state)?;
            let status = merge_store_health(rows.status, &state)?;
            let authoring = rows
                .devices
                .as_slice()
                .iter()
                .map(|device| {
                    let device_id = device.parts().device_id.id();
                    if state.catalog.state().devices.contains_key(device_id) {
                        engine::authoring::head(&state, device_id)
                    } else {
                        Ok(AuthoringHead {
                            device_id: DeviceId::new(device_id.clone()), // clone: the synthetic authoring row owns the projected device id.
                            catalog_revision: engine::authoring::catalog_revision(&state.catalog)?,
                            prepared: false,
                            selected_profile_id: None,
                            live_profile_id: None,
                            live_page_id: None,
                            context_digest: None,
                            profiles: BoundedVec::new(Vec::new())
                                .map_err(|_| DeckError::TooManyProfiles)?,
                        })
                    }
                })
                .collect::<Result<Vec<_>, _>>()?;
            general::DeckSnapshot::new(general::DeckSnapshotParts {
                revision: state.revision,
                catalog_revision: engine::authoring::catalog_revision(&state.catalog)?,
                double_press_seconds: general::DoublePressSeconds::new(
                    myxstream_actions_builtin::host::DOUBLE_PRESS.as_secs_f64(),
                )
                .ok_or(DeckError::Internal(
                    "the runtime gesture window is outside protocol bounds",
                ))?,
                status,
                device_types: rows.device_types,
                devices: rows.devices,
                authoring: BoundedVec::new(authoring).map_err(|_| DeckError::TooManyDevices)?,
            })
            .map_err(|_| DeckError::TooManyDevices)
        })
        .await
        .map_err(|_| internal())?
        .map_err(|error| error.to_rpc())
    }
}

fn plugin_diagnostics(
    installed: Option<&myxstream_ipc::dto::plugin::installed::PluginList>,
) -> Result<deck_diagnostics::PluginsSection, RpcError> {
    let counts = installed.into_iter().flat_map(|list| &list.plugins).fold(
        std::collections::BTreeMap::new(),
        |mut counts, plugin| {
            use myxstream_ipc::dto::plugin::installed::Status;
            let state = match plugin.status {
                Status::Starting => LifecycleState::Starting,
                Status::Running => LifecycleState::Running,
                Status::Stopped if !plugin.enabled => LifecycleState::Disabled,
                Status::Stopped
                | Status::NotResponding
                | Status::KeepsFailing
                | Status::NeedsNode
                | Status::Unsupported => LifecycleState::Failed,
            };
            let count = counts.entry(state).or_insert(0u64);
            *count = count.saturating_add(1);
            counts
        },
    );
    Ok(deck_diagnostics::PluginsSection {
        available: installed.is_some(),
        installed: installed.map_or(Count::ZERO, |list| {
            Count::new(u64::try_from(list.plugins.len()).unwrap_or(u64::MAX)).unwrap_or(Count::MAX)
        }),
        states: BoundedMap::new(
            counts
                .into_iter()
                .map(|(state, count)| (state, Count::new(count).unwrap_or(Count::MAX)))
                .collect(),
        )
        .map_err(|error| {
            wire_invariant("diagnostics", "plugins.states", error.reason(), None).to_rpc()
        })?,
    })
}

#[cfg(test)]
mod tests;
