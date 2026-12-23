//! Service state responsibilities.

use super::{
    ApplicationSource, Arc, ArchiveService, BTreeMap, BrightnessCoalescer, DeckError, DeckService,
    DeckTopic, Handle, Hub, Mutex, MutexGuard, OnceLock, OwnerDeckNotification, RenderSeam,
    RpcCommitSink, RpcDisplayHook, RpcError, RpcFrameSink, RuntimeView, Service, SoundPreview,
    StoreOwners, SystemCue, ToRpc, UnavailableSoundPreview, UnavailableStoreOwners,
    UnavailableSystemCue, internal, merge_store_health, notifications, publish,
    publish_status_changed, restored_plugin_notification, store_dto,
};

impl DeckService {
    pub(super) async fn update_follow_theme(
        &self,
        follow_theme: bool,
        derive_first_run: bool,
    ) -> Result<(), RpcError> {
        let store = self
            .deck_settings
            .as_ref()
            .ok_or_else(|| DeckError::Internal("deck settings store is unavailable").to_rpc())?;
        let _operation = store.operation().await;
        let previous = store.follow_theme();
        let repairing = store.needs_repair();
        let deriving = derive_first_run && store.pending_derivation();
        if previous == follow_theme && !repairing && !deriving {
            return Ok(());
        }

        let store_for_write = Arc::clone(store); // clone: the blocking writer shares the settings owner guarded above.
        let persisted = tokio::task::spawn_blocking(move || store_for_write.persist(follow_theme))
            .await
            .map_err(|_| DeckError::Internal("deck settings writer stopped").to_rpc())?;
        let problem = persisted.err();
        if matches!(problem, Some(crate::presentation::SaveProblem::Failed(_))) {
            if !repairing && let Some(status) = problem.and_then(|problem| store.status(problem)) {
                self.engine
                    .owner_store_restored(status, None)
                    .await
                    .map_err(|error| error.to_rpc())?;
                let snapshot = self.engine.committed();
                publish_status_changed(&self.hub, self.runtime.as_ref(), &snapshot);
            }
            return Err(DeckError::NotSaved {
                store: myxstream_ipc::dto::deck::values::DeckStore::DeckdSettings,
                item: None,
            }
            .to_rpc());
        }

        let changed = previous != follow_theme;
        if changed {
            self.runtime
                .set_follow_theme(follow_theme)
                .await
                .map_err(|error| error.to_rpc())?;
        }
        if changed || repairing || problem.is_some() {
            let status = problem
                .and_then(|problem| store.status(problem))
                .or_else(|| store.armed_status())
                .ok_or_else(|| DeckError::Internal("deck settings status is invalid").to_rpc())?;
            self.engine
                .owner_store_restored(status, None)
                .await
                .map_err(|error| error.to_rpc())?;
            let snapshot = self.engine.committed();
            publish_status_changed(&self.hub, self.runtime.as_ref(), &snapshot);
        }
        if problem == Some(crate::presentation::SaveProblem::DurabilityUncertain) {
            return Err(DeckError::SaveUnconfirmed {
                store: myxstream_ipc::dto::deck::values::DeckStore::DeckdSettings,
                item: None,
            }
            .to_rpc());
        }
        Ok(())
    }

    pub(crate) fn new_with_brightness(
        engine: Handle,
        hub: Hub<DeckTopic>,
        renderer: Arc<dyn RenderSeam>,
        runtime: Arc<dyn RuntimeView>,
        brightness: Arc<BrightnessCoalescer>,
    ) -> Self {
        // clone: both notification sinks share the service hub.
        engine.install_commit_sink(Arc::new(RpcCommitSink { hub: hub.clone() }));
        runtime.install_frame_sink(Arc::new(RpcFrameSink::new(hub.clone()))); // clone: frame and structural sinks share the service hub.
        engine.install_display_hook(Arc::new(RpcDisplayHook {
            hub: hub.clone(), // clone: the display hook independently owns the shared hub.
            runtime: Arc::clone(&runtime), // clone: the hook shares the runtime projection.
            brightness: Arc::clone(&brightness), // clone: device removal prunes the shared persistence gate.
        }));
        Self {
            engine,
            hub,
            plugins: crate::plugin_host::PluginHost::unavailable(),
            store_owners: Arc::new(UnavailableStoreOwners),
            renderer,
            runtime,
            deck_settings: None,
            sound_preview: Arc::new(UnavailableSoundPreview),
            system_cue: Arc::new(UnavailableSystemCue),
            applications: crate::product_desktop_application_source!(),
            desktop_actions: None,
            display_lanes: Arc::new(Mutex::new(BTreeMap::new())),
            archive: Arc::new(OnceLock::new()),
            brightness,
            started: std::time::Instant::now(),
        }
    }

    pub(crate) fn with_sound_preview(mut self, preview: Arc<dyn SoundPreview>) -> Self {
        self.sound_preview = preview;
        self
    }

    pub(crate) fn with_system_cue(mut self, cue: Arc<dyn SystemCue>) -> Self {
        self.system_cue = cue;
        self
    }

    #[expect(
        clippy::too_many_lines,
        reason = "restore keeps owner adoption, health reconciliation, and notify-before-reply ordering explicit"
    )]
    pub(super) async fn store_restore(
        &self,
        params: store_dto::RestoreParams,
    ) -> Result<store_dto::StatusResult, RpcError> {
        let store = params.store();
        let settings_owner = if store == store_dto::BackupStore::DeckdSettings {
            self.deck_settings.clone() // clone: the operation guard and restore use the same owner.
        } else {
            None
        };
        let _settings_operation = match settings_owner.as_ref() {
            Some(settings) => Some(settings.operation().await),
            None => None,
        };
        // A device_settings restore replaces that deck's brightness, so it
        // holds the deck's display lane.
        let _display = match &params {
            store_dto::RestoreParams::DeviceSettings(value) => {
                Some(self.display_lane(value.item_id.id()).await?)
            }
            _ => None,
        };
        let item = match params {
            store_dto::RestoreParams::DeviceSettings(value) => {
                Some(value.item_id.id().as_str().to_owned())
            }
            store_dto::RestoreParams::PluginSettings(value) => {
                Some(value.item_id.as_str().to_owned())
            }
            _ => None,
        };
        if matches!(
            store,
            store_dto::BackupStore::DeckState | store_dto::BackupStore::DeviceSettings
        ) {
            // The catalogue actor publishes the N4s and then
            // `deck.changed` itself, on success and on an unconfirmed save, before this
            // reply; nothing else can commit in between.
            let hub = self.hub.clone(); // clone: the actor-owned callback enqueues before the reply.
            let runtime = Arc::clone(&self.runtime); // clone: the callback converts the restored head's status.
            let result = self
                .engine
                .restore_backup_with(store, item, move |snapshot| {
                    publish_status_changed(&hub, runtime.as_ref(), snapshot);
                })
                .await
                .map_err(|error| error.to_rpc())?;
            if self
                .deck_settings
                .as_ref()
                .is_some_and(|settings| settings.pending_derivation())
            {
                let snapshot = self.engine.committed();
                if let Some(follow_theme) = crate::lifecycle::derive_follow_theme_if_loaded(
                    &snapshot.catalog,
                    &snapshot.settings,
                    &snapshot.store_problems,
                ) {
                    self.update_follow_theme(follow_theme, true).await?;
                }
            }
            return Ok(result);
        }
        let (
            mut result,
            deck_notifications,
            plugin_notifications,
            mut owner_error,
            uncertain_reconcile,
        ) = {
            self.engine
                .preflight_owner_store_restore(store)
                .await
                .map_err(|error| error.to_rpc())?;
            let restored = self
                .store_owners
                .restore(store, item)
                .await
                .map_err(|error| error.to_rpc())?;
            let mut owner_error = restored.error;
            let owner_uncertain = matches!(&owner_error, Some(DeckError::SaveUnconfirmed { .. }));
            let result = if restored.adopted {
                let status = if owner_error.is_some() {
                    restored.uncertain_status.clone() // clone: engine adoption and fallback reconciliation retain the uncertain row.
                } else {
                    restored.status
                };
                if let Ok(result) = self
                    .engine
                    .owner_store_restored(
                        status,
                        restored.clear_item.clone(), // clone: fallback reconciliation retains the item identity.
                    )
                    .await
                {
                    result
                } else {
                    let error = DeckError::SaveUnconfirmed {
                        store: store.store(),
                        item: restored.clear_item.clone(), // clone: the returned error and health retry name the same item.
                    };
                    owner_error = Some(DeckError::SaveUnconfirmed {
                        store: store.store(),
                        item: restored.clear_item.clone(), // clone: the stored owner error independently names the item.
                    });
                    self.engine
                        .owner_store_restored(
                            restored.uncertain_status.clone(), // clone: engine state and owner result retain the uncertain row.
                            restored.clear_item.clone(), // clone: engine state and owner result retain the item identity.
                        )
                        .await
                        .map_err(|_| error.to_rpc())?
                }
            } else if owner_uncertain {
                self.engine
                    .owner_store_restored(
                        restored.uncertain_status.clone(), // clone: fallback reconciliation retains the uncertain row.
                        restored.clear_item.clone(), // clone: fallback reconciliation retains the item identity.
                    )
                    .await
                    .map_err(|error| error.to_rpc())?
            } else {
                let revision = self
                    .engine
                    .advance_revision()
                    .await
                    .map_err(|error| error.to_rpc())?;
                store_dto::StatusResult {
                    revision,
                    status: restored.status,
                }
            };
            (
                result,
                restored.deck_notifications,
                restored.plugin_notifications,
                owner_error,
                (restored.adopted || owner_uncertain)
                    .then_some((restored.uncertain_status, restored.clear_item)),
            )
        };
        let mut snapshot = self.engine.committed();
        let mut status = self
            .runtime
            .snapshot(&snapshot)
            .and_then(|runtime| merge_store_health(runtime.status, &snapshot));
        if status.is_err()
            && let Some((uncertain_status, clear_item)) = uncertain_reconcile
        {
            let error = DeckError::SaveUnconfirmed {
                store: store.store(),
                item: clear_item.clone(), // clone: the retry and eventual error retain the item identity.
            };
            result = self
                .engine
                .owner_store_restored(uncertain_status, clear_item)
                .await
                .map_err(|_| error.to_rpc())?;
            owner_error = Some(error);
            snapshot = self.engine.committed();
            status = self
                .runtime
                .snapshot(&snapshot)
                .and_then(|runtime| merge_store_health(runtime.status, &snapshot));
        }
        let status = status.map_err(|error| error.to_rpc())?;
        let plugin_notifications = plugin_notifications
            .into_iter()
            .map(|notification| restored_plugin_notification(notification, result.revision))
            .collect::<Vec<_>>();
        publish::<notifications::DeckChanged>(
            &self.hub,
            &notifications::StatusChangedParams {
                revision: result.revision,
                status,
            },
        );
        for notification in deck_notifications {
            match notification {
                OwnerDeckNotification::IconPackChanged(icon_pack) => {
                    publish::<notifications::IconPackChanged>(
                        &self.hub,
                        &notifications::IconPackChangedParams {
                            revision: result.revision,
                            icon_pack,
                        },
                    );
                }
                OwnerDeckNotification::IconPackRemoved(id) => {
                    publish::<notifications::IconPackRemoved>(
                        &self.hub,
                        &notifications::IconPackRemovedParams {
                            revision: result.revision,
                            id,
                        },
                    );
                }
            }
        }
        for notification in plugin_notifications {
            crate::plugin_host::publish_background(&self.hub, None, notification);
        }
        if let Some(error) = owner_error {
            return Err(error.to_rpc());
        }
        Ok(result)
    }

    pub(super) async fn display_lane(
        &self,
        device: &myxstream_core::values::Id,
    ) -> Result<DisplayLane<'_>, RpcError> {
        hold_display_lane(&self.display_lanes, device).await
    }

    /// Install the archive stores after startup admission. Daemon startup
    /// calls this once while constructing the service in `main`.
    pub(crate) fn install_archive(&self, archive: ArchiveService) -> Result<(), DeckError> {
        self.archive
            .set(archive)
            .map_err(|_| DeckError::Internal("archive service is already installed"))
    }

    pub(super) fn engine_with_artwork(&self) -> Handle {
        let library = self.archive().ok().map(|archive| archive.assets().clone()); // clone: the engine candidate checks the live asset index.
        self.engine
            .with_artwork(crate::assets::ArtworkAdmission(library))
    }

    pub(super) fn archive(&self) -> Result<&ArchiveService, RpcError> {
        self.archive.get().ok_or_else(internal)
    }

    pub(crate) fn with_plugins(mut self, plugins: crate::plugin_host::PluginHost) -> Self {
        self.plugins = plugins;
        self
    }

    pub(crate) fn with_store_owners(mut self, owners: Arc<dyn StoreOwners>) -> Self {
        self.store_owners = owners;
        self
    }

    pub(crate) fn with_deck_settings(
        mut self,
        settings: Arc<crate::deck_settings::SettingsStore>,
    ) -> Self {
        self.deck_settings = Some(settings);
        self
    }

    pub(crate) fn with_application_source(mut self, source: Arc<ApplicationSource>) -> Self {
        self.applications = source;
        self
    }

    pub(crate) fn with_desktop_actions(
        mut self,
        actions: Arc<dyn crate::desktop::DesktopActionSeam>,
    ) -> Self {
        self.desktop_actions = Some(actions);
        self
    }

    pub(crate) fn catalog_revision(&self) -> myxstream_ipc::types::Revision {
        self.engine.committed().revision
    }

    pub(crate) fn plugins(&self) -> &crate::plugin_host::PluginHost {
        &self.plugins
    }

    pub(crate) fn hub(&self) -> &Hub<DeckTopic> {
        &self.hub
    }
}

impl Service for DeckService {
    type Topic = DeckTopic;

    fn subscriptions_changed(
        &self,
        _connection: myxstream_ipc::server::ConnectionId,
        topics: myxstream_ipc::server::TopicSet<DeckTopic>,
    ) {
        if topics.contains(DeckTopic::DeckDeviceFrames) {
            self.runtime.frame_subscriptions_changed();
        }
    }

    fn connection_closed(&self, connection: myxstream_ipc::server::ConnectionId) {
        self.plugins.connection_closed(connection.get());
        self.runtime.connection_closed(connection.get());
        self.sound_preview.connection_closed(connection.get());
    }
}

pub(super) type DisplayLanes =
    Mutex<BTreeMap<myxstream_core::values::Id, Arc<tokio::sync::Mutex<()>>>>;

/// One request's hold on a device's display slot. Every new holder or waiter
/// clones its slot under the registry lock, so on release, under that lock,
/// every slot the registry alone references is free and is removed: ids that
/// were refused as unknown or have been removed do not accumulate. A waiter whose
/// request is cancelled before it acquires the slot leaves its entry behind
/// until the next release of any lane prunes it.
pub(super) struct DisplayLane<'a> {
    pub(super) lanes: &'a DisplayLanes,
    pub(super) held: Option<tokio::sync::OwnedMutexGuard<()>>,
}

/// Waits for and holds `device`'s display slot until the guard drops.
pub(super) async fn hold_display_lane<'a>(
    lanes: &'a DisplayLanes,
    device: &myxstream_core::values::Id,
) -> Result<DisplayLane<'a>, RpcError> {
    let lane = {
        let mut registry: MutexGuard<'_, BTreeMap<_, _>> = lanes.lock().map_err(|_| internal())?;
        // clone: concurrent requests share one stable per-device display slot.
        Arc::clone(registry.entry(device.clone()).or_default())
    };
    Ok(DisplayLane {
        lanes,
        held: Some(lane.lock_owned().await),
    })
}

impl Drop for DisplayLane<'_> {
    fn drop(&mut self) {
        let Ok(mut lanes) = self.lanes.lock() else {
            return;
        };
        drop(self.held.take());
        lanes.retain(|_, lane| Arc::strong_count(lane) > 1);
    }
}

#[cfg(test)]
mod impl_tests;
