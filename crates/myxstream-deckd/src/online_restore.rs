//! Owner-side online restore seams for non-catalog deckd stores.

use crate::wire::wire_invariant;

use std::sync::Arc;

use myxstream_core::roots::Roots;
use myxstream_core::roots::inventory::Store;
use myxstream_ipc::dto::deck::status::DeckStoreStatus;
use myxstream_ipc::dto::deck::store::BackupStore;
use myxstream_ipc::types::{Count, StoreItemId, StoreName, StoreState, StoreStatus};
use myxstream_store::locks::PluginSettingsItem;

use crate::assets::Library;
use crate::cache_index::CacheIndexOwner;
use crate::deck_settings::SettingsStore;
use crate::error::DeckError;
use crate::plugin_host::backend::PluginRestore;
use crate::plugin_host::backend::StoreBackend;
use crate::presentation::PresentationStore;
use crate::rpc::RuntimeView;
use crate::rpc::{OwnerDeckNotification, OwnerRestore, OwnerRestoreFuture, StoreOwners};

pub(crate) type PluginRestoreFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<PluginRestore, DeckError>> + Send + 'a>,
>;

pub(crate) trait PluginStoreOwner: Send + Sync + std::fmt::Debug {
    fn restore_plugin(
        self: Arc<Self>,
        store: BackupStore,
        item: Option<String>,
    ) -> PluginRestoreFuture<'static>;
}

impl PluginStoreOwner for StoreBackend {
    fn restore_plugin(
        self: Arc<Self>,
        store: BackupStore,
        item: Option<String>,
    ) -> PluginRestoreFuture<'static> {
        Box::pin(async move { self.restore_backup(store, item).await })
    }
}

const OWNER_RESTORE_BOUND: std::time::Duration = std::time::Duration::from_secs(45);

#[derive(Debug)]
pub(crate) struct ProductStoreOwners {
    roots: Roots,
    assets: Library,
    cache: Arc<CacheIndexOwner>,
    presentation: Option<Arc<PresentationStore>>,
    deck_settings: Option<Arc<SettingsStore>>,
    runtime: Option<Arc<dyn RuntimeView>>,
    plugins: Option<Arc<dyn PluginStoreOwner>>,
}

impl ProductStoreOwners {
    pub(crate) const fn new(
        roots: Roots,
        assets: Library,
        cache: Arc<CacheIndexOwner>,
        plugins: Option<Arc<dyn PluginStoreOwner>>,
    ) -> Self {
        Self {
            roots,
            assets,
            cache,
            presentation: None,
            deck_settings: None,
            runtime: None,
            plugins,
        }
    }

    pub(crate) fn with_presentation(
        mut self,
        presentation: Arc<PresentationStore>,
        runtime: Arc<dyn RuntimeView>,
    ) -> Self {
        self.presentation = Some(presentation);
        self.runtime = Some(runtime);
        self
    }

    pub(crate) fn with_deck_settings(mut self, settings: Arc<SettingsStore>) -> Self {
        self.deck_settings = Some(settings);
        self
    }
}

impl StoreOwners for ProductStoreOwners {
    #[expect(
        clippy::too_many_lines,
        reason = "the owner dispatch keeps timeout, adoption, and notification state auditable in one transaction"
    )]
    fn restore(&self, store: BackupStore, item: Option<String>) -> OwnerRestoreFuture<'_> {
        Box::pin(async move {
            let mut deck_notifications = Vec::new();
            let mut owner_error = None;
            let mut adopted = true;
            let plugin_notifications = match store {
                BackupStore::DeckdPresentation => {
                    let presentation = self.presentation.as_ref().ok_or(DeckError::NotSaved {
                        store: store.store(),
                        item: None,
                    })?;
                    let presentation = Arc::clone(presentation); // clone: the blocking restore shares the presentation owner.
                    let mut task =
                        tokio::task::spawn_blocking(move || presentation.restore_backup());
                    let Ok(Ok(restored)) =
                        tokio::time::timeout(OWNER_RESTORE_BOUND, &mut task).await
                    else {
                        return uncertain_restore(
                            &self.roots,
                            store,
                            item.as_deref(),
                            save_unconfirmed(store, item.as_deref()),
                        );
                    };
                    let reduced = match restored {
                        Ok(reduced) => reduced,
                        Err(error @ DeckError::SaveUnconfirmed { .. }) => {
                            return uncertain_restore(&self.roots, store, item.as_deref(), error);
                        }
                        Err(error) => return Err(error),
                    };
                    if self
                        .runtime
                        .as_ref()
                        .ok_or(DeckError::NotSaved {
                            store: store.store(),
                            item: None,
                        })?
                        .set_reduced_motion(reduced)
                        .await
                        .is_err()
                    {
                        return uncertain_restore(
                            &self.roots,
                            store,
                            item.as_deref(),
                            save_unconfirmed(store, item.as_deref()),
                        );
                    }
                    Vec::new()
                }
                BackupStore::DeckdSettings => {
                    let settings = self.deck_settings.as_ref().ok_or(DeckError::NotSaved {
                        store: store.store(),
                        item: None,
                    })?;
                    let live_settings = Arc::clone(settings); // clone: uncertain adoption reads the value installed by the blocking restore.
                    let settings = Arc::clone(settings); // clone: the blocking restore shares the settings owner.
                    let mut task = tokio::task::spawn_blocking(move || settings.restore_backup());
                    let Ok(Ok(restored)) =
                        tokio::time::timeout(OWNER_RESTORE_BOUND, &mut task).await
                    else {
                        return uncertain_restore(
                            &self.roots,
                            store,
                            item.as_deref(),
                            save_unconfirmed(store, item.as_deref()),
                        );
                    };
                    let follow_theme = match restored {
                        Ok(value) => value,
                        Err(error @ DeckError::SaveUnconfirmed { .. }) => {
                            self.runtime
                                .as_ref()
                                .ok_or(DeckError::NotSaved {
                                    store: store.store(),
                                    item: None,
                                })?
                                .set_follow_theme(live_settings.follow_theme())
                                .await?;
                            return uncertain_restore(&self.roots, store, item.as_deref(), error);
                        }
                        Err(error) => return Err(error),
                    };
                    self.runtime
                        .as_ref()
                        .ok_or(DeckError::NotSaved {
                            store: store.store(),
                            item: None,
                        })?
                        .set_follow_theme(follow_theme)
                        .await?;
                    Vec::new()
                }
                BackupStore::AssetIndex => {
                    let assets = self.assets.clone(); // clone: the blocking restore shares the asset owner.
                    let mut task = tokio::task::spawn_blocking(move || assets.restore_backup());
                    let Ok(Ok(restored)) =
                        tokio::time::timeout(OWNER_RESTORE_BOUND, &mut task).await
                    else {
                        return uncertain_restore(
                            &self.roots,
                            store,
                            item.as_deref(),
                            save_unconfirmed(store, item.as_deref()),
                        );
                    };
                    let restored = match restored {
                        Ok(restored) => restored,
                        Err(error @ DeckError::SaveUnconfirmed { .. }) => {
                            return uncertain_restore(&self.roots, store, item.as_deref(), error);
                        }
                        Err(error) => return Err(error),
                    };
                    deck_notifications.extend(
                        restored
                            .removed
                            .into_iter()
                            .map(OwnerDeckNotification::IconPackRemoved),
                    );
                    deck_notifications.extend(
                        restored
                            .changed
                            .into_iter()
                            .map(OwnerDeckNotification::IconPackChanged),
                    );
                    Vec::new()
                }
                BackupStore::CacheIndex => {
                    let cache = Arc::clone(&self.cache); // clone: the blocking restore shares the cache owner.
                    let mut task = tokio::task::spawn_blocking(move || cache.restore_backup());
                    let Ok(Ok(restored)) =
                        tokio::time::timeout(OWNER_RESTORE_BOUND, &mut task).await
                    else {
                        return uncertain_restore(
                            &self.roots,
                            store,
                            item.as_deref(),
                            save_unconfirmed(store, item.as_deref()),
                        );
                    };
                    if let Err(error @ DeckError::SaveUnconfirmed { .. }) = restored {
                        return uncertain_restore(&self.roots, store, item.as_deref(), error);
                    }
                    restored?;
                    Vec::new()
                }
                BackupStore::PluginSettings => {
                    let plugins = self.plugins.as_ref().ok_or(DeckError::NotSaved {
                        store: store.store(),
                        item: item
                            .as_deref()
                            .and_then(|value| StoreItemId::new(value).ok()),
                    })?;
                    let mut task = tokio::spawn(
                        Arc::clone(plugins).restore_plugin(store, item.clone()), // clone: the detached owner task survives a dropped RPC future.
                    );
                    let restored = match tokio::time::timeout(OWNER_RESTORE_BOUND, &mut task).await
                    {
                        Ok(Ok(Ok(restored))) => restored,
                        Ok(Ok(Err(error @ DeckError::SaveUnconfirmed { .. }))) => {
                            return uncertain_restore(&self.roots, store, item.as_deref(), error);
                        }
                        Ok(Ok(Err(error))) => return Err(error),
                        Ok(Err(_)) | Err(_) => {
                            return uncertain_restore(
                                &self.roots,
                                store,
                                item.as_deref(),
                                save_unconfirmed(store, item.as_deref()),
                            );
                        }
                    };
                    owner_error = restored.error;
                    adopted = restored.adopted;
                    restored.notifications
                }
                BackupStore::DeckState | BackupStore::DeviceSettings => {
                    return Err(DeckError::Internal(
                        "catalog store reached owner restore seam",
                    ));
                }
            };
            let clear_item = if store == BackupStore::PluginSettings {
                let input = item
                    .as_deref()
                    .ok_or(DeckError::Internal("plugin settings restore has no item"))?;
                let stem = PluginSettingsItem::from_user(input)
                    .map_err(|_| DeckError::Internal("plugin settings restore item is invalid"))?
                    .stem();
                Some(StoreItemId::new(stem.as_str()).map_err(|error| {
                    wire_invariant(
                        "restore",
                        "StoreItemId",
                        error.reason(),
                        Some(stem.as_str().len()),
                    )
                })?)
            } else {
                None
            };
            let inventory = Store::from(store.name());
            // An armed status has a null `itemId`, so a
            // multi-file store's `path` names its directory.
            let status = StoreStatus::new(
                StoreName::from(inventory),
                None,
                Count::ZERO,
                StoreState::Armed,
                self.roots
                    .store_path(inventory, None)
                    .to_string_lossy()
                    .into_owned(),
                None,
            )
            .map_err(|error| wire_invariant("restore", "StoreStatus", error.reason(), None))?;
            let uncertain_status = uncertain_status(&self.roots, store, item.as_deref())?;
            Ok(OwnerRestore {
                status: DeckStoreStatus::new(status).map_err(|error| {
                    wire_invariant("restore", "DeckStoreStatus", error.reason(), None)
                })?,
                clear_item,
                deck_notifications,
                plugin_notifications,
                error: owner_error,
                adopted,
                uncertain_status,
            })
        })
    }
}

fn save_unconfirmed(store: BackupStore, item: Option<&str>) -> DeckError {
    DeckError::SaveUnconfirmed {
        store: store.store(),
        item: item.and_then(|value| StoreItemId::new(value).ok()),
    }
}

fn uncertain_restore(
    roots: &Roots,
    store: BackupStore,
    item: Option<&str>,
    error: DeckError,
) -> Result<OwnerRestore, DeckError> {
    let status = uncertain_status(roots, store, item)?;
    let status_item = status.get().item_id().cloned();
    Ok(OwnerRestore {
        status: status.clone(), // clone: normal and uncertain status fields own the same row.
        uncertain_status: status,
        clear_item: status_item,
        deck_notifications: Vec::new(),
        plugin_notifications: Vec::new(),
        error: Some(error),
        adopted: true,
    })
}

fn uncertain_status(
    roots: &Roots,
    store: BackupStore,
    item: Option<&str>,
) -> Result<DeckStoreStatus, DeckError> {
    let inventory = Store::from(store.name());
    let path_item = if store == BackupStore::PluginSettings {
        Some(
            PluginSettingsItem::from_user(
                item.ok_or(DeckError::Internal("plugin settings restore has no item"))?,
            )
            .map_err(|_| DeckError::Internal("plugin settings restore item is invalid"))?
            .stem()
            .as_str()
            .to_owned(),
        )
    } else {
        None
    };
    let status_item = path_item
        .as_deref()
        .and_then(|value| StoreItemId::new(value).ok());
    let status = StoreStatus::new(
        store.name(),
        status_item,
        Count::new(1).ok_or(DeckError::Internal("restore failure count is invalid"))?,
        StoreState::DurabilityUncertain,
        roots
            .store_path(inventory, path_item.as_deref())
            .to_string_lossy()
            .into_owned(),
        None,
    )
    .map_err(|error| wire_invariant("uncertain_status", "StoreStatus", error.reason(), None))?;
    DeckStoreStatus::new(status).map_err(|error| {
        wire_invariant("uncertain_status", "DeckStoreStatus", error.reason(), None)
    })
}

#[cfg(test)]
mod tests;
