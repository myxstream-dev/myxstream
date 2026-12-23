//! Plugin settings backup restore.

use super::{
    Arc, BackupStore, Ordering, PluginRestore, PoisonError, Roots, SettingsFenceGuard,
    StoreBackend, StoreItemId,
};
use myxstream_core::roots::inventory::Store;
use myxstream_core::values::PackageId;
use myxstream_plugins::sdk_provider::settings::StoredSettings;
use myxstream_plugins::stores::PluginStoreError;
use myxstream_plugins::stores::settings::{Settings, SettingsDocument, SettingsStore};
use myxstream_store::StoreError;
use myxstream_store::atomic::{AtomicConfig, PersistAfterLoad};
use myxstream_store::locks::{LockSet, PluginSettingsItem, SettingsStem};
use myxstream_store::restore::RestoreError;
use std::future::Future;
use tokio::sync::oneshot;
use tokio::time::{Instant, timeout_at};

const SETTINGS_RELOAD_BOUND: std::time::Duration = std::time::Duration::from_secs(5);
const SETTINGS_RECONCILE_DELAYS: [std::time::Duration; 5] = [
    std::time::Duration::from_millis(250),
    std::time::Duration::from_millis(500),
    std::time::Duration::from_secs(1),
    std::time::Duration::from_secs(2),
    std::time::Duration::from_secs(4),
];

impl StoreBackend {
    /// Replace the global object from an admitted device backup.
    pub(crate) async fn restore_archive_global(
        self: &Arc<Self>,
        package: &PackageId,
        global: Settings,
        deadline: Instant,
    ) -> Result<ArchiveGlobalWrite, ()> {
        // The backend keeps the SDK fence through any blocking write that
        // has started, even when the archive has already reported a timeout.
        let backend = Arc::clone(self); // clone: the settings task is owned until shutdown.
        let package = package.clone(); // clone: the settings task can outlive the reply.
        let (reply, result) = oneshot::channel();
        self.spawn_background(async move {
            let outcome = backend
                .apply_archive_global(&package, global, deadline)
                .await;
            let _ = reply.send(outcome);
        });
        result.await.map_err(|_| ())?
    }

    async fn apply_archive_global(
        &self,
        package: &PackageId,
        global: Settings,
        deadline: Instant,
    ) -> Result<ArchiveGlobalWrite, ()> {
        let _lifecycle = timeout_at(deadline, self.settings_restore.lock())
            .await
            .map_err(|_| ())?;
        if Instant::now() >= deadline {
            return Err(());
        }
        let barrier = self
            .sdk
            .begin_settings_reload(package)
            .await
            .map_err(|_| ())?;
        let adopted = barrier.adopted();
        let mut fence = SettingsFenceGuard::new(
            Arc::clone(&self.sdk), // clone: the guard retains the reload owner.
            package.clone(),       // clone: the guard owns the package key until release.
        );
        if !matches!(timeout_at(deadline, barrier.wait()).await, Ok(Ok(()))) {
            self.end_unpublished_archive_reload(package, adopted).await;
            fence.completed();
            return Err(());
        }

        let roots = self.roots.clone(); // clone: the worker owns the resolved settings roots.
        let item = SettingsStem::for_package(package).as_str().to_owned();
        let write_package = package.clone(); // clone: the worker owns the package key.
        let result = tokio::task::spawn_blocking(move || {
            match write_archive_global(&roots, &write_package, global, deadline.into_std()) {
                Ok((document, outcome)) => {
                    ArchiveGlobal::Written(stored_settings(&document), outcome)
                }
                Err(PluginStoreError::Store(StoreError::DurabilityUncertain { .. })) => {
                    ArchiveGlobal::Uncertain
                }
                Err(_) => ArchiveGlobal::Refused,
            }
        })
        .await;
        let result = match result {
            Ok(ArchiveGlobal::Refused) => {
                self.end_unpublished_archive_reload(package, adopted).await;
                Err(())
            }
            Ok(ArchiveGlobal::Written(stored, outcome)) => {
                if self.sdk.reload_settings(package, stored).await.is_ok() {
                    Ok(outcome)
                } else {
                    self.reconcile_settings_after_uncertain(package.to_owned(), Some(item))
                        .await;
                    Err(())
                }
            }
            _ => {
                self.reconcile_settings_after_uncertain(package.to_owned(), Some(item))
                    .await;
                Err(())
            }
        };
        fence.completed();
        result
    }

    async fn end_unpublished_archive_reload(&self, package: &PackageId, adopted: bool) {
        if adopted {
            let _ = self.sdk.orphan_settings_reload(package).await;
        } else {
            let _ = self.sdk.cancel_settings_reload(package).await;
        }
    }

    pub(crate) async fn restore_backup(
        self: &Arc<Self>,
        store: BackupStore,
        item: Option<String>,
    ) -> Result<PluginRestore, crate::error::DeckError> {
        match store {
            BackupStore::PluginSettings => {
                let _lifecycle = self.settings_restore.lock().await;
                let decoded = self
                    .prevalidate_plugin_file(
                        store,
                        item.clone(), // clone: validation and publication both retain the requested item.
                    )
                    .await?;
                let crate::stores::Decoded::PluginSettings(candidate) = decoded else {
                    return Err(crate::error::DeckError::Internal(
                        "validated plugin settings had the wrong document",
                    ));
                };
                let Ok(barrier) = self.sdk.begin_settings_reload(candidate.package()).await else {
                    return Err(plugin_not_saved(store, item.as_deref()));
                };
                let adopted_fence = barrier.adopted();
                let mut fence = SettingsFenceGuard::new(
                    // clone: the guard shares the provider with the restore owner.
                    Arc::clone(&self.sdk),
                    candidate.package().clone(), // clone: the guard owns the package key until release.
                );
                if !matches!(
                    tokio::time::timeout(SETTINGS_RELOAD_BOUND, barrier.wait()).await,
                    Ok(Ok(()))
                ) {
                    if adopted_fence {
                        let _ = self.sdk.orphan_settings_reload(candidate.package()).await;
                    } else {
                        let _ = self.sdk.cancel_settings_reload(candidate.package()).await;
                    }
                    fence.completed();
                    return Err(plugin_not_saved(store, item.as_deref()));
                }
                let decoded = self.restore_plugin_file(store, item.clone()).await; // clone: error mapping still names the requested item.
                let decoded = match decoded {
                    Ok(decoded) => decoded,
                    Err(error) => {
                        if matches!(error, crate::error::DeckError::SaveUnconfirmed { .. }) {
                            self.reconcile_settings_after_uncertain(
                                // clone: recovery owns the package identity after this branch returns.
                                candidate.package().clone(),
                                item.clone(), // clone: recovery also owns the requested settings item.
                            )
                            .await;
                            fence.completed();
                            return Ok(PluginRestore {
                                notifications: Vec::new(),
                                error: Some(error),
                                adopted: true,
                            });
                        }
                        if adopted_fence {
                            let _ = self.sdk.orphan_settings_reload(candidate.package()).await;
                        } else {
                            let _ = self.sdk.cancel_settings_reload(candidate.package()).await;
                        }
                        fence.completed();
                        return Err(error);
                    }
                };
                let crate::stores::Decoded::PluginSettings(settings) = decoded else {
                    self.reconcile_settings_after_uncertain(
                        candidate.package().clone(), // clone: recovery owns the package identity after this branch returns.
                        item,
                    )
                    .await;
                    fence.completed();
                    return Ok(PluginRestore {
                        notifications: Vec::new(),
                        error: Some(plugin_save_unconfirmed(store, None)),
                        adopted: true,
                    });
                };
                let stored = stored_settings(&settings);
                let reloaded = self.sdk.reload_settings(settings.package(), stored).await;
                if reloaded.is_err() {
                    self.reconcile_settings_after_uncertain(
                        // clone: recovery owns the package identity after this branch returns.
                        settings.package().clone(),
                        item.clone(), // clone: recovery also owns the requested settings item.
                    )
                    .await;
                    fence.completed();
                    return Ok(PluginRestore {
                        notifications: Vec::new(),
                        error: Some(plugin_save_unconfirmed(store, item.as_deref())),
                        adopted: true,
                    });
                }
                fence.completed();
                Ok(PluginRestore {
                    notifications: Vec::new(),
                    error: None,
                    adopted: true,
                })
            }
            _ => Err(plugin_not_saved(store, item.as_deref())),
        }
    }

    pub(super) async fn restore_plugin_file(
        &self,
        store: BackupStore,
        item: Option<String>,
    ) -> Result<crate::stores::Decoded, crate::error::DeckError> {
        let roots = self.roots.clone(); // clone: the blocking restore owns resolved roots.
        tokio::task::spawn_blocking(move || restore_plugin_file(&roots, store, item.as_deref()))
            .await
            .map_err(|_| crate::error::DeckError::Internal("plugin restore worker failed"))?
    }

    pub(super) async fn prevalidate_plugin_file(
        &self,
        store: BackupStore,
        item: Option<String>,
    ) -> Result<crate::stores::Decoded, crate::error::DeckError> {
        let roots = self.roots.clone(); // clone: the blocking validation owns resolved roots.
        tokio::task::spawn_blocking(move || prevalidate_plugin_file(&roots, store, item.as_deref()))
            .await
            .map_err(|_| crate::error::DeckError::Internal("plugin backup validator failed"))?
    }

    pub(crate) async fn close_inspectors(&self) {
        let owners = {
            let mut sinks = self
                .inspector_owners
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let owners = sinks.iter().copied().collect::<Vec<_>>();
            sinks.clear();
            owners
        };
        for owner in owners {
            let _closed = self.sdk.connection_closed(owner).await;
        }
    }

    pub(super) fn spawn_background(&self, task: impl Future<Output = ()> + Send + 'static) {
        let mut background = self
            .background
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while background.try_join_next().is_some() {}
        background.spawn(task);
    }

    pub(super) async fn reconcile_settings_after_uncertain(
        &self,
        package: myxstream_core::values::PackageId,
        item: Option<String>,
    ) {
        let Some(item) = item else {
            return;
        };
        let roots = self.roots.clone(); // clone: the reread worker owns resolved roots.
        let read_item = item.clone(); // clone: a failed immediate read leaves the item to the retry task.
        let reread = tokio::task::spawn_blocking(move || {
            read_settings_primary(&roots, Some(read_item.as_str()))
        })
        .await
        .ok()
        .and_then(Result::ok);
        if let Some(stored) = reread
            && self.sdk.reload_settings(&package, stored).await.is_ok()
        {
            return;
        }

        let roots = self.roots.clone(); // clone: recovery retries independently after the RPC ends.
        let sdk = Arc::clone(&self.sdk); // clone: recovery owns the settings fence release path.
        let closing = Arc::clone(&self.closing); // clone: daemon shutdown bounds recovery retries.
        self.spawn_background(async move {
            for (attempt, delay) in SETTINGS_RECONCILE_DELAYS.into_iter().enumerate() {
                if closing.load(Ordering::SeqCst) {
                    return;
                }
                tracing::warn!(
                    package = package.as_str(),
                    attempt = attempt.saturating_add(1),
                    "restored plugin settings remain uncertain; holding settings fence while retrying"
                );
                let roots = roots.clone(); // clone: each blocking retry owns resolved roots.
                let item = item.clone(); // clone: each blocking retry owns the settings item.
                let reread = tokio::task::spawn_blocking(move || {
                    read_settings_primary(&roots, Some(item.as_str()))
                })
                .await
                .ok()
                .and_then(Result::ok);
                if let Some(stored) = reread
                    && sdk.reload_settings(&package, stored).await.is_ok()
                {
                    return;
                }
                tokio::time::sleep(delay).await;
            }
            tracing::warn!(
                package = package.as_str(),
                attempts = SETTINGS_RECONCILE_DELAYS.len(),
                "restored plugin settings could not be reconciled; settings fence is orphaned"
            );
            let _ = sdk.orphan_settings_reload(&package).await;
        });
    }
}

fn plugin_restore_file(
    roots: &Roots,
    backup_store: BackupStore,
    item: Option<&str>,
) -> Result<(AtomicConfig, Vec<myxstream_store::locks::LockName>), crate::error::DeckError> {
    let store = Store::from(backup_store.name());
    debug_assert_eq!(store, Store::PluginSettings);
    let key = PluginSettingsItem::from_user(item.ok_or(crate::error::DeckError::Internal(
        "plugin settings restore has no item",
    ))?)
    .map_err(|_| plugin_not_saved(backup_store, item))?;
    let file = AtomicConfig::plugin_settings(roots, &key)
        .map_err(|_| plugin_not_saved(backup_store, item))?;
    let lock_names = vec![file.lock().clone()]; // clone: the restore lock set owns the config lock name.
    Ok((file, lock_names))
}

fn prevalidate_plugin_file(
    roots: &Roots,
    backup_store: BackupStore,
    item: Option<&str>,
) -> Result<crate::stores::Decoded, crate::error::DeckError> {
    let store = Store::from(backup_store.name());
    let (file, lock_names) = plugin_restore_file(roots, backup_store, item)?;
    let locks =
        LockSet::exclusive(roots, lock_names).map_err(|_| plugin_not_saved(backup_store, item))?;
    let bytes = file
        .read_backup(&locks)
        .map_err(|error| crate::error::DeckError::InvalidBackup {
            store: backup_store,
            item: item.and_then(|value| StoreItemId::new(value).ok()),
            reason: error.failure_reason(),
        })?
        .ok_or(crate::error::DeckError::NoBackup {
            store: backup_store,
            item: item.and_then(|value| StoreItemId::new(value).ok()),
        })?;
    validate_plugin_restore(roots, store, item, &bytes, &locks).map_err(|failure| {
        crate::error::DeckError::InvalidBackup {
            store: backup_store,
            item: item.and_then(|value| StoreItemId::new(value).ok()),
            reason: failure.reason,
        }
    })
}

fn read_settings_primary(roots: &Roots, item: Option<&str>) -> Result<StoredSettings, ()> {
    let (file, lock_names) =
        plugin_restore_file(roots, BackupStore::PluginSettings, item).map_err(|_| ())?;
    let locks = LockSet::exclusive(roots, lock_names).map_err(|_| ())?;
    let myxstream_store::atomic::Loaded::Primary { bytes, .. } =
        file.load(&locks).map_err(|_| ())?
    else {
        return Err(());
    };
    let crate::stores::Decoded::PluginSettings(settings) =
        validate_plugin_restore(roots, Store::PluginSettings, item, &bytes, &locks)
            .map_err(|_| ())?
    else {
        return Err(());
    };
    Ok(stored_settings(&settings))
}

fn stored_settings(settings: &SettingsDocument) -> StoredSettings {
    StoredSettings {
        global: settings.global().clone(), // clone: the SDK actor owns the restored global object.
    }
}

fn restore_plugin_file(
    roots: &Roots,
    backup_store: BackupStore,
    item: Option<&str>,
) -> Result<crate::stores::Decoded, crate::error::DeckError> {
    let store = Store::from(backup_store.name());
    let (file, lock_names) = plugin_restore_file(roots, backup_store, item)?;
    let locks =
        LockSet::exclusive(roots, lock_names).map_err(|_| plugin_not_saved(backup_store, item))?;
    let mut gate = PersistAfterLoad::default();
    let mut decoded = None;
    let mut rejected = None;
    file.restore_backup(&locks, &mut gate, |bytes| {
        validate_plugin_restore(roots, store, item, bytes, &locks)
            .map(|value| decoded = Some(value))
            .map_err(|failure| {
                rejected = Some(failure.reason);
                failure.reason
            })
    })
    .map_err(|error| match error {
        RestoreError::NoBackup => crate::error::DeckError::NoBackup {
            store: backup_store,
            item: item.and_then(|value| StoreItemId::new(value).ok()),
        },
        RestoreError::InvalidBackup { reason } => crate::error::DeckError::InvalidBackup {
            store: backup_store,
            item: item.and_then(|value| StoreItemId::new(value).ok()),
            reason: rejected.unwrap_or(reason),
        },
        RestoreError::DurabilityUncertain { .. }
        | RestoreError::ReloadFailed { .. }
        | RestoreError::MovedAsideNotPublished { .. } => crate::error::DeckError::SaveUnconfirmed {
            store: backup_store.store(),
            item: item.and_then(|value| StoreItemId::new(value).ok()),
        },
        _ => plugin_not_saved(backup_store, item),
    })?;
    decoded.ok_or(crate::error::DeckError::Internal(
        "restored plugin file was not decoded",
    ))
}

fn plugin_not_saved(store: BackupStore, item: Option<&str>) -> crate::error::DeckError {
    crate::error::DeckError::NotSaved {
        store: store.store(),
        item: item.and_then(|value| StoreItemId::new(value).ok()),
    }
}

fn plugin_save_unconfirmed(store: BackupStore, item: Option<&str>) -> crate::error::DeckError {
    crate::error::DeckError::SaveUnconfirmed {
        store: store.store(),
        item: item.and_then(|value| StoreItemId::new(value).ok()),
    }
}

fn validate_plugin_restore(
    roots: &Roots,
    store: Store,
    item: Option<&str>,
    bytes: &[u8],
    locks: &LockSet,
) -> Result<crate::stores::Decoded, crate::stores::Failure> {
    crate::stores::validate(
        &myxstream_store::roots::Roots::from_resolved(roots.clone()), // clone: validation owns the same resolved roots.
        store,
        item,
        bytes,
        locks,
    )
}

pub(crate) enum ArchiveGlobalWrite {
    New,
    Replaced,
}

enum ArchiveGlobal {
    Refused,
    Written(StoredSettings, ArchiveGlobalWrite),
    Uncertain,
}

/// Compare and publish under the same store lock, including when two devices
/// reference the same package.
pub(crate) fn write_archive_global(
    roots: &Roots,
    package: &PackageId,
    global: Settings,
    deadline: std::time::Instant,
) -> Result<(SettingsDocument, ArchiveGlobalWrite), PluginStoreError> {
    let store = SettingsStore::for_package(roots, package)?;
    let locks = LockSet::exclusive_before(roots, store.lock(), deadline)?;
    let mut loaded = store.load(&locks)?;
    if std::time::Instant::now() >= deadline {
        return Err(StoreError::Busy.into());
    }
    let outcome = if loaded.document.global().is_empty() {
        ArchiveGlobalWrite::New
    } else {
        ArchiveGlobalWrite::Replaced
    };
    loaded.document.set_global(global);
    store.commit(&locks, &mut loaded)?;
    Ok((loaded.document, outcome))
}
