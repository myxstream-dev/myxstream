//! Atomic catalogue persistence and recovery gates.

#[cfg(test)]
use super::TestFaults;
use super::{
    Arc, AtomicCatalog, AtomicConfig, BTreeMap, BackupStore, CatalogLoadError, CatalogWriter,
    CommitOutcome, DeckError, DeckStore, DeckStoreStatus, Id, Loaded, LockName, LockSet, OsString,
    PersistAfterLoad, Persistence, PluginSettingsItem, RecoveryState, ResolvedRoots, RestoreError,
    RestoreOutcome, SettingsChange, Store, StoreError, StoreFailure, StoreItemId, StoreName,
    StoreRoots, StoreState, UnwrittenReset, commit_file, journal_id, journal_timestamp,
    load_catalog_resolved, merge_problems_after_restore, problem_status, remove_regular_entries,
    save_error, store_not_loaded,
};

impl AtomicCatalog {
    pub(super) fn new(
        roots: ResolvedRoots,
        catalog_bytes: Vec<u8>,
        catalog_present: bool,
        catalog_gate: PersistAfterLoad,
        settings_gates: BTreeMap<Id, PersistAfterLoad>,
        store_problems: Vec<DeckStoreStatus>,
    ) -> Self {
        Self {
            roots,
            catalog_bytes: Arc::new(catalog_bytes),
            catalog_present,
            catalog_gate,
            settings_gates,
            store_problems,
            pending_journal: None,
            recovery: RecoveryState::Ready,
            catalog_failure_owned: false,
            unwritten_reset: None,
            #[cfg(test)]
            faults: TestFaults::default(),
        }
    }

    fn put_reset_settings(&mut self, device: &Id, bytes: &[u8]) -> Result<(), StoreError> {
        #[cfg(test)]
        if self.faults.reset_write {
            return Err(StoreError::Io {
                operation: "injected reset settings write",
                source: std::io::Error::other("injected reset settings write failure"),
            });
        }
        if self.settings_gates.contains_key(device) {
            self.put_settings(device, bytes)?;
        } else {
            // An explicit reset can replace a readable but invalid item.
            // Hold the lock from validation through backup and publication.
            let item = Some(device.as_str());
            let file = AtomicConfig::for_store(&self.roots, Store::DeviceSettings, item)?;
            let locks = LockSet::exclusive(&self.roots, [file.lock().clone()])?; // clone: the lock set owns the item lock through publication.
            let snapshot = match file.load(&locks)? {
                Loaded::Primary { bytes, snapshot } => {
                    if crate::stores::validate_catalog_file(Store::DeviceSettings, item, &bytes)
                        .is_ok()
                    {
                        return Err(StoreError::Conflict);
                    }
                    snapshot
                }
                Loaded::FirstRun { snapshot } => snapshot,
                Loaded::RecoveryNeeded => return Err(StoreError::RereadRequired),
            };
            let mut gate = PersistAfterLoad::default();
            gate.arm(snapshot);
            file.commit(&locks, &mut gate, bytes)?;
            self.settings_gates.insert(device.clone(), gate); // clone: the new gate outlives the reset request.
        }
        self.store_problems.retain(|problem| {
            let row = problem.get();
            row.store() != StoreName::DeviceSettings
                || row.failed_count().get() != 1
                || row
                    .item_id()
                    .is_none_or(|id| id.as_str() != device.as_str())
        });
        Ok(())
    }

    /// The device's settings file as it is on disk, read under its lock;
    /// `None` for no file.
    fn settings_on_disk(&self, device: &Id) -> Result<Option<Vec<u8>>, StoreError> {
        let file =
            AtomicConfig::for_store(&self.roots, Store::DeviceSettings, Some(device.as_str()))?;
        let locks = LockSet::exclusive(&self.roots, [file.lock().clone()])?; // clone: the exclusive lock set owns this lock name after the config borrow ends.
        match file.load(&locks)? {
            Loaded::Primary { bytes, .. } => Ok(Some(bytes)),
            Loaded::FirstRun { .. } => Ok(None),
            Loaded::RecoveryNeeded => Err(StoreError::RereadRequired),
        }
    }

    fn put_settings(&mut self, device: &Id, bytes: &[u8]) -> Result<(), StoreError> {
        if !self.settings_gates.contains_key(device) {
            let file =
                AtomicConfig::for_store(&self.roots, Store::DeviceSettings, Some(device.as_str()))?;
            let locks = LockSet::exclusive(&self.roots, [file.lock().clone()]) // clone: the exclusive lock set owns this lock name after the config borrow ends.
                ?;
            let Loaded::FirstRun { snapshot } = file.load(&locks)? else {
                // A generated id must not adopt or overwrite an orphaned
                // settings file left by an unrelated/manual writer.
                return Err(StoreError::Conflict);
            };
            let mut gate = PersistAfterLoad::default();
            gate.arm(snapshot);
            self.settings_gates.insert(device.clone(), gate); // clone: each item gate is moved into the armed writer independently.
        }
        let gate = self
            .settings_gates
            .get_mut(device)
            .ok_or(StoreError::PersistenceNotArmed)?;
        commit_file(
            &self.roots,
            Store::DeviceSettings,
            Some(device.as_str()),
            gate,
            bytes,
        )
    }

    fn unlink_settings(&mut self, device: &Id) -> Result<(), StoreError> {
        #[cfg(test)]
        if self.faults.unlink {
            return Err(StoreError::Io {
                operation: "injected settings unlink",
                source: std::io::Error::other("injected settings unlink failure"),
            });
        }
        let file =
            AtomicConfig::for_store(&self.roots, Store::DeviceSettings, Some(device.as_str()))?;
        let path = file.path();
        let directory = path.parent().ok_or(StoreError::InvalidItem)?;
        let name = path
            .file_name()
            .map(OsString::from)
            .ok_or(StoreError::InvalidItem)?;
        let base = myxstream_store::roots::trusted_base(&self.roots, path)?;
        remove_regular_entries(&base, directory, &[name])?;
        self.settings_gates.remove(device);
        Ok(())
    }

    pub(super) fn reconcile_after(
        &mut self,
        source: &StoreError,
        store: Store,
        item: Option<&Id>,
    ) -> Result<CommitOutcome, DeckError> {
        let reread = matches!(
            source,
            StoreError::Conflict
                | StoreError::RereadRequired
                | StoreError::DurabilityUncertain { .. }
        );
        if !reread {
            if matches!(source, StoreError::PersistenceNotArmed) {
                return Err(store_not_loaded(store, item));
            }
            return Err(save_error(store, item, false));
        }
        let uncertain = matches!(source, StoreError::DurabilityUncertain { .. });
        let loaded = load_catalog_resolved(&self.roots);
        let (catalog, settings, mut problems, mut writer) = match loaded {
            Ok(loaded) => loaded,
            Err(error) => {
                let path = self
                    .roots
                    .store_path(store, item.map(Id::as_str))
                    .to_string_lossy()
                    .into_owned();
                let reason = match &error {
                    CatalogLoadError::Store(error) => error.failure_reason(),
                    CatalogLoadError::Invalid(failure) => failure.reason,
                    CatalogLoadError::Random => myxstream_store::FailureReason::Io,
                };
                let failed = problem_status(
                    store,
                    item,
                    1,
                    StoreState::Failed,
                    Some(crate::wire::store_failure(reason)),
                    path,
                )
                .map_err(|_| store_not_loaded(store, item))?;
                let failed_item = item.and_then(|value| StoreItemId::new(value.as_str()).ok());
                self.store_problems.retain(|problem| {
                    problem.get().store() != StoreName::from(store)
                        || problem.get().item_id() != failed_item.as_ref()
                });
                self.store_problems.push(failed);
                self.store_problems
                    .sort_by_key(|problem| problem.get().store());
                return Ok(CommitOutcome::Failed {
                    store_problems: self.store_problems.clone(), // clone: the failed outcome and retryable writer expose the same health.
                    error: store_not_loaded(store, item),
                });
            }
        };
        if uncertain
            && !problems
                .iter()
                .any(|problem| problem.get().store() == StoreName::from(store))
        {
            let path = self
                .roots
                .store_path(store, item.map(Id::as_str))
                .to_string_lossy()
                .into_owned();
            problems.push(
                problem_status(store, item, 1, StoreState::DurabilityUncertain, None, path)
                    .map_err(|_| store_not_loaded(store, item))?,
            );
            problems.sort_by_key(|problem| problem.get().store());
        }
        writer.store_problems.clone_from(&problems);
        *self = writer;
        Ok(CommitOutcome::Reconciled {
            catalog,
            settings,
            store_problems: problems,
            error: save_error(store, item, uncertain),
        })
    }

    fn clear_uncertain_after_success(&mut self, persistence: &Persistence) {
        self.store_problems.retain(|problem| {
            if problem.get().state() != StoreState::DurabilityUncertain {
                return true;
            }
            let touched = match problem.get().store() {
                StoreName::DeckState => persistence.catalog.is_some(),
                StoreName::DeviceSettings => persistence.settings.is_some(),
                _ => false,
            };
            !touched
        });
    }

    fn clear_owned_catalog_failure_after_success(&mut self, persistence: &Persistence) {
        if persistence.catalog.is_none() || !self.catalog_failure_owned {
            return;
        }
        self.store_problems.retain(|problem| {
            problem.get().store() != StoreName::DeckState
                || problem.get().state() != StoreState::Failed
        });
        self.catalog_failure_owned = false;
    }

    fn merge_problem(&mut self, replacement: DeckStoreStatus) {
        let store = replacement.get().store();
        let item = replacement.get().item_id().cloned();
        self.store_problems.retain(|problem| {
            problem.get().store() != store || problem.get().item_id() != item.as_ref()
        });
        self.store_problems.push(replacement);
        self.store_problems.sort_by_key(|problem| {
            (
                problem.get().store(),
                problem.get().item_id().map(|item| item.as_str().to_owned()),
            )
        });
    }

    fn clear_journal_problem(&mut self) {
        self.store_problems.retain(|problem| {
            problem.get().store() != StoreName::DeckState
                || problem.get().state() != StoreState::Failed
        });
    }

    fn control_settings_problem(
        &mut self,
        reason: Option<StoreFailure>,
        error: DeckError,
    ) -> Result<CommitOutcome, DeckError> {
        let state = if reason.is_some() {
            StoreState::Failed
        } else {
            StoreState::DurabilityUncertain
        };
        let status = problem_status(
            Store::DeckState,
            None,
            1,
            state,
            reason,
            self.roots
                .store_path(Store::DeckState, None)
                .to_string_lossy()
                .into_owned(),
        )
        .map_err(|_| save_error(Store::DeckState, None, reason.is_none()))?;
        self.merge_problem(status);
        self.catalog_failure_owned = true;
        Ok(CommitOutcome::Failed {
            store_problems: self.store_problems.clone(), // clone: report the writer's health in the snapshot.
            error,
        })
    }
}

impl CatalogWriter for AtomicCatalog {
    fn take_unwritten_reset(&mut self) -> Option<UnwrittenReset> {
        self.unwritten_reset.take()
    }

    fn preflight_owner_restore(&self, store: BackupStore) -> Result<(), DeckError> {
        if self.pending_journal.is_some() || self.recovery == RecoveryState::Needed {
            Err(DeckError::NotSaved {
                store: store.store(),
                item: None,
            })
        } else {
            Ok(())
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "single-file and journaled persistence ordering stays together for auditability"
    )]
    fn commit(&mut self, persistence: &Persistence) -> Result<CommitOutcome, DeckError> {
        let touches_pending = self.pending_journal.as_ref().is_some_and(|pending| {
            persistence.catalog.is_some()
                || persistence
                    .settings
                    .as_ref()
                    .is_some_and(|settings| match settings {
                        SettingsChange::Put { device, .. }
                        | SettingsChange::Remove { device, .. }
                        | SettingsChange::Reset { device, .. } => device == pending,
                    })
        });
        if touches_pending {
            return Ok(CommitOutcome::Failed {
                store_problems: self.store_problems.clone(), // clone: the refusal reports the latched health without clearing it.
                error: DeckError::SaveUnconfirmed {
                    store: DeckStore::DeckState,
                    item: None,
                },
            });
        }
        if let (Some(catalog), Some(settings)) = (&persistence.catalog, &persistence.settings)
            && !matches!(
                settings,
                SettingsChange::Remove {
                    removes_device: false,
                    ..
                } | SettingsChange::Reset { .. }
            )
        {
            if !self.catalog_gate.is_armed() {
                return Err(store_not_loaded(Store::DeckState, None));
            }
            let (device, before_device, after_device) = match settings {
                SettingsChange::Put {
                    device,
                    before,
                    bytes,
                } => (device, before.as_deref(), Some(bytes.as_slice())),
                SettingsChange::Remove {
                    device, previous, ..
                } => {
                    let Some(gate) = self.settings_gates.get(device) else {
                        return Err(store_not_loaded(Store::DeviceSettings, Some(device)));
                    };
                    if !gate.is_armed() {
                        return Err(store_not_loaded(Store::DeviceSettings, Some(device)));
                    }
                    (device, previous.as_deref(), None)
                }
                SettingsChange::Reset { .. } => {
                    return Err(DeckError::Internal(
                        "reset settings entered the journalled commit path",
                    ));
                }
            };
            let id = journal_id()?;
            let created_at = journal_timestamp()?;
            let transaction = crate::recovery::Transaction {
                id: &id,
                target: device,
                include_device: after_device.is_some() || before_device.is_some(),
                before_device,
                before_catalog: self
                    .catalog_present
                    .then_some(self.catalog_bytes.as_slice()),
                after_device,
                after_catalog: catalog,
                created_at,
            };
            if let Err(error) = crate::recovery::publish(&self.roots, &transaction) {
                if error.after_commit_point() {
                    self.pending_journal = Some(device.clone()); // clone: the latch identifies exactly the affected settings store.
                    let mut touched = Vec::new();
                    for (store, item) in [
                        (Store::DeckState, None),
                        (Store::DeviceSettings, Some(device)),
                    ] {
                        let path = self
                            .roots
                            .store_path(store, item.map(Id::as_str))
                            .to_string_lossy()
                            .into_owned();
                        touched.push(
                            problem_status(
                                store,
                                item,
                                1,
                                StoreState::DurabilityUncertain,
                                None,
                                path,
                            )
                            .map_err(|_| store_not_loaded(store, item))?,
                        );
                    }
                    for problem in touched {
                        self.merge_problem(problem);
                    }
                    return Ok(CommitOutcome::Failed {
                        store_problems: self.store_problems.clone(), // clone: unrelated failed items remain visible beside the journal latch.
                        error: DeckError::SaveUnconfirmed {
                            store: DeckStore::DeckState,
                            item: None,
                        },
                    });
                }
                if error.reason() == myxstream_store::FailureReason::Identity {
                    let (catalog, settings, problems, writer) = load_catalog_resolved(&self.roots)
                        .map_err(|_| store_not_loaded(Store::DeckState, None))?;
                    *self = writer;
                    return Ok(CommitOutcome::Reconciled {
                        catalog,
                        settings,
                        store_problems: problems,
                        error: DeckError::NotSaved {
                            store: DeckStore::DeckState,
                            item: None,
                        },
                    });
                }
                let path = self
                    .roots
                    .store_path(Store::DeckState, None)
                    .to_string_lossy()
                    .into_owned();
                let problem = problem_status(
                    Store::DeckState,
                    None,
                    1,
                    StoreState::Failed,
                    Some(crate::wire::store_failure(error.reason())),
                    path,
                )
                .map_err(|_| store_not_loaded(Store::DeckState, None))?;
                self.merge_problem(problem);
                self.catalog_failure_owned = true;
                return Ok(CommitOutcome::Failed {
                    store_problems: self.store_problems.clone(), // clone: the health row reports the failed save to the GUI while the writer stays armed.
                    error: DeckError::NotSaved {
                        store: DeckStore::DeckState,
                        item: None,
                    },
                });
            }
            let (_, _, problems, writer) = load_catalog_resolved(&self.roots)
                .map_err(|_| store_not_loaded(Store::DeckState, None))?;
            *self = writer;
            self.clear_journal_problem();
            return Ok(CommitOutcome::Applied {
                store_problems: problems,
            });
        }
        if let Some(SettingsChange::Put { device, bytes, .. }) = &persistence.settings
            && let Err(error) = self.put_settings(device, bytes)
        {
            return self.reconcile_after(&error, Store::DeviceSettings, Some(device));
        }
        if let Some(
            SettingsChange::Remove {
                device,
                previous: Some(previous),
                ..
            }
            | SettingsChange::Reset {
                device,
                previous: Some(previous),
                ..
            },
        ) = &persistence.settings
        {
            // Validate the retained load identity before publishing the
            // catalogue. A hand edit or injected cleanup/replacement failure
            // can therefore never diverge the old runtime and stored state.
            if let Err(error) = self.put_settings(device, previous) {
                return self.reconcile_after(&error, Store::DeviceSettings, Some(device));
            }
        }
        if let Some(bytes) = &persistence.catalog
            && let Err(error) = commit_file(
                &self.roots,
                Store::DeckState,
                None,
                &mut self.catalog_gate,
                bytes,
            )
        {
            return self.reconcile_after(&error, Store::DeckState, None);
        }
        if let Some(bytes) = &persistence.catalog {
            self.catalog_bytes = Arc::clone(bytes); // clone: the next journal preimage shares the written bytes.
            self.catalog_present = true;
        }
        if let Some(SettingsChange::Remove { device, .. }) = &persistence.settings {
            // The unchanged put above is the preflight: a conflict refuses
            // before catalogue publication. Once the catalogue change commits,
            // settings cleanup is best-effort so the reply always reflects
            // the committed catalog.
            if let Err(error) = self.unlink_settings(device) {
                tracing::warn!(%error, device = device.as_str(), "committed catalog change left stale device settings");
            }
        }
        self.unwritten_reset = None;
        if let Some(SettingsChange::Reset {
            device,
            previous,
            bytes,
        }) = &persistence.settings
            && let Err(error) = self.put_reset_settings(device, bytes)
        {
            // The catalogue is already committed by the required
            // ordering. Keep the admitted first-run runtime state alive and
            // report the durability failure rather than resurrecting the
            // removed authoring state in memory. As after a crash at this
            // point, the file on disk may still be the previous
            // one: re-read it so the first-run document journals the true
            // before-document.
            tracing::warn!(%error, device = device.as_str(), "committed device reset could not write first-run settings");
            let on_disk = self.settings_on_disk(device).unwrap_or_else(|reread| {
                tracing::warn!(error = %reread, device = device.as_str(), "device settings could not be re-read after a failed reset write");
                previous.clone() // clone: the pre-reset file is the best record when the re-read fails.
            });
            self.unwritten_reset = Some(UnwrittenReset {
                device: device.clone(), // clone: the record outlives this commit's borrowed change.
                on_disk,
            });
        }
        self.clear_uncertain_after_success(persistence);
        self.clear_owned_catalog_failure_after_success(persistence);
        Ok(CommitOutcome::Applied {
            store_problems: self.store_problems.clone(), // clone: the outcome reports health while the armed writer retains it.
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the locked restore, error mapping and authoritative reload stay auditable together"
    )]
    fn restore_backup(
        &mut self,
        backup_store: BackupStore,
        item: Option<&str>,
    ) -> Result<RestoreOutcome, DeckError> {
        if !matches!(
            backup_store,
            BackupStore::DeckState | BackupStore::DeviceSettings
        ) {
            // The RPC routes these stores through the asset/cache/plugin
            // owners. Keeping this catalog-only writer closed prevents any
            // internal caller from publishing bytes without owner adoption.
            return Err(DeckError::NotSaved {
                store: backup_store.store(),
                item: item.and_then(|item| StoreItemId::new(item).ok()),
            });
        }
        if self.pending_journal.is_some() || self.recovery == RecoveryState::Needed {
            return Err(DeckError::NotSaved {
                store: DeckStore::DeckState,
                item: None,
            });
        }
        let store = Store::from(backup_store.name());
        let file = if store == Store::PluginSettings {
            let item = PluginSettingsItem::from_user(
                item.ok_or(DeckError::Internal("plugin settings restore has no item"))?,
            )
            .map_err(|_| DeckError::Internal("plugin settings restore item is invalid"))?;
            AtomicConfig::plugin_settings(&self.roots, &item)
        } else {
            AtomicConfig::for_store(&self.roots, store, item)
        }
        .map_err(|_| DeckError::NotSaved {
            store: backup_store.store(),
            item: item.and_then(|item| StoreItemId::new(item).ok()),
        })?;
        let lock_names = [file.lock().clone()]; // clone: the exclusive lock set owns its config lock name.
        let locks =
            LockSet::exclusive(&self.roots, lock_names).map_err(|_| DeckError::NotSaved {
                store: backup_store.store(),
                item: item.and_then(|item| StoreItemId::new(item).ok()),
            })?;
        let mut gate = PersistAfterLoad::default();
        let mut rejected = None;
        let store_roots = StoreRoots::from_resolved(self.roots.clone()); // clone: validation owns the same resolved root paths.
        file.restore_backup(&locks, &mut gate, |bytes| {
            crate::stores::validate(&store_roots, store, item, bytes, &locks)
                .map(drop)
                .map_err(|failure| {
                    rejected = Some(failure.reason);
                    failure.reason
                })
        })
        .map_err(|error| match error {
            RestoreError::NoBackup => DeckError::NoBackup {
                store: backup_store,
                item: item.and_then(|item| StoreItemId::new(item).ok()),
            },
            RestoreError::InvalidBackup { reason } => DeckError::InvalidBackup {
                store: backup_store,
                item: item.and_then(|item| StoreItemId::new(item).ok()),
                reason: rejected.unwrap_or(reason),
            },
            RestoreError::DurabilityUncertain { .. }
            | RestoreError::ReloadFailed { .. }
            | RestoreError::MovedAsideNotPublished { .. } => DeckError::SaveUnconfirmed {
                store: backup_store.store(),
                item: item.and_then(|item| StoreItemId::new(item).ok()),
            },
            RestoreError::NotRestored { .. } => DeckError::NotSaved {
                store: backup_store.store(),
                item: item.and_then(|item| StoreItemId::new(item).ok()),
            },
            _ => DeckError::NotSaved {
                store: backup_store.store(),
                item: item.and_then(|item| StoreItemId::new(item).ok()),
            },
        })?;
        drop(locks);
        let prior_problems = self.store_problems.clone(); // clone: unrelated health rows survive replacing the catalog writer.
        let (catalog, settings, store_problems, mut writer) = load_catalog_resolved(&self.roots)
            .map_err(|_| DeckError::StoreNotLoaded {
                store: backup_store.store(),
                item: item.and_then(|item| StoreItemId::new(item).ok()),
            })?;
        let store_problems =
            merge_problems_after_restore(backup_store, item, store_problems, prior_problems);
        let status = if let Some(problem) = store_problems
            .iter()
            .find(|problem| problem.get().store() == backup_store.name())
        {
            problem.clone() // clone: the reply owns a status also retained in the health snapshot.
        } else {
            // An armed status has a null `itemId`, so a
            // multi-file store's `path` names its directory.
            problem_status(
                store,
                None,
                0,
                StoreState::Armed,
                None,
                self.roots
                    .store_path(store, None)
                    .to_string_lossy()
                    .into_owned(),
            )
            .map_err(|_| DeckError::Internal("restored store status is invalid"))?
        };
        writer.store_problems.clone_from(&store_problems);
        *self = writer;
        Ok(RestoreOutcome {
            catalog,
            settings,
            store_problems,
            status,
        })
    }

    fn flush_control_settings(&mut self, bytes: &Arc<Vec<u8>>) -> Result<CommitOutcome, DeckError> {
        let result = if self.pending_journal.is_some() {
            Err(StoreError::RereadRequired)
        } else {
            AtomicConfig::for_store(&self.roots, Store::DeckState, None).and_then(|file| {
                let locks = LockSet::exclusive(&self.roots, [LockName::DeckState])?;
                file.commit_primary_only(&locks, &mut self.catalog_gate, bytes)
            })
        };
        let persistence = Persistence {
            catalog: Some(Arc::clone(bytes)), // clone: the success bookkeeping shares the publication bytes.
            settings: None,
        };
        match result {
            Ok(_) => {
                self.catalog_bytes = Arc::clone(bytes); // clone: the next journal preimage shares the written bytes.
                self.catalog_present = true;
                self.clear_uncertain_after_success(&persistence);
                self.clear_owned_catalog_failure_after_success(&persistence);
                Ok(CommitOutcome::Applied {
                    store_problems: self.store_problems.clone(), // clone: report the writer's health in the snapshot.
                })
            }
            Err(error) => {
                let uncertain = matches!(error, StoreError::DurabilityUncertain { .. });
                let reason =
                    (!uncertain).then(|| crate::wire::store_failure(error.failure_reason()));
                self.control_settings_problem(reason, save_error(Store::DeckState, None, uncertain))
            }
        }
    }

    fn fail_control_settings_flush(
        &mut self,
        error: DeckError,
    ) -> Result<CommitOutcome, DeckError> {
        let reason = if matches!(
            error,
            DeckError::FileTooLarge(_) | DeckError::CollectionTooLarge
        ) {
            StoreFailure::Size
        } else {
            StoreFailure::Bounds
        };
        self.control_settings_problem(Some(reason), error)
    }

    fn persist_revision_floor(&mut self, bytes: &Arc<Vec<u8>>) -> Result<CommitOutcome, DeckError> {
        let persistence = Persistence {
            catalog: Some(Arc::clone(bytes)), // clone: the success bookkeeping shares the revised bytes.
            settings: None,
        };
        if self.pending_journal.is_some() {
            return Ok(CommitOutcome::Failed {
                store_problems: self.store_problems.clone(), // clone: the refusal reports the latched health without clearing it.
                error: DeckError::SaveUnconfirmed {
                    store: DeckStore::DeckState,
                    item: None,
                },
            });
        }
        match commit_file(
            &self.roots,
            Store::DeckState,
            None,
            &mut self.catalog_gate,
            bytes,
        ) {
            Ok(()) => {
                self.catalog_bytes = Arc::clone(bytes); // clone: the next journal preimage shares the written bytes.
                self.catalog_present = true;
                self.clear_uncertain_after_success(&persistence);
                self.clear_owned_catalog_failure_after_success(&persistence);
                Ok(CommitOutcome::Applied {
                    store_problems: self.store_problems.clone(), // clone: the outcome reports health while the armed writer retains it.
                })
            }
            Err(
                error @ (StoreError::Conflict
                | StoreError::RereadRequired
                | StoreError::DurabilityUncertain { .. }),
            ) => self.reconcile_after(&error, Store::DeckState, None),
            Err(error) => {
                self.record_unsaved_floor(error.failure_reason())
                    .map_err(|_| store_not_loaded(Store::DeckState, None))?;
                let error = if matches!(error, StoreError::PersistenceNotArmed) {
                    store_not_loaded(Store::DeckState, None)
                } else {
                    save_error(Store::DeckState, None, false)
                };
                Ok(CommitOutcome::Failed {
                    store_problems: self.store_problems.clone(), // clone: the outcome reports health while the writer retains the failed row.
                    error,
                })
            }
        }
    }

    fn revision_floor_unsaved(
        &mut self,
        reason: myxstream_store::FailureReason,
    ) -> Option<Vec<DeckStoreStatus>> {
        if self.record_unsaved_floor(reason).is_ok() {
            Some(self.store_problems.clone()) // clone: the engine adopts the health the writer retains.
        } else {
            tracing::warn!("the unsaved catalogue revision could not be reported");
            None
        }
    }
}

impl AtomicCatalog {
    /// deckd keeps a raised revision in memory, so it never reuses one while
    /// it runs, but the file still holds the lower one. Show that as a
    /// failed `deck_state` save until a save writes a higher revision.
    fn record_unsaved_floor(
        &mut self,
        reason: myxstream_store::FailureReason,
    ) -> Result<(), CatalogLoadError> {
        let path = self
            .roots
            .store_path(Store::DeckState, None)
            .to_string_lossy()
            .into_owned();
        let problem = problem_status(
            Store::DeckState,
            None,
            1,
            StoreState::Failed,
            Some(crate::wire::store_failure(reason)),
            path,
        )?;
        self.merge_problem(problem);
        self.catalog_failure_owned = true;
        Ok(())
    }
}

#[cfg(test)]
mod impl_tests;
