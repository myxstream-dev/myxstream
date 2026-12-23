//! Handle responsibilities.

use super::{
    ActionContract, Arc, ArchiveAdmission, BeforePersist, Candidate, CommitResult, CommitSink,
    DeckError, DeckStoreStatus, DeploymentReporter, DesktopContext, DeviceId, DisplayHook,
    Duration, Effects, Handle, Id, IdAllocator, Message, Mutation, OwnedSemaphorePermit,
    ProjectedRuntimeResult, REQUEST_TIMEOUT, RESTORE_REQUEST_TIMEOUT, RequestTimeout, Revision,
    Rollback, Snapshot, Timestamp, internal, oneshot, refresh_context, watch,
};

impl Handle {
    pub(crate) fn with_artwork(&self, artwork: crate::assets::ArtworkAdmission) -> Self {
        let mut handle = self.clone(); // clone: RPC admission shares the actor and adds an asset index.
        handle.artwork = Some(artwork);
        handle
    }

    /// Queue one actor request and bound both channel admission and reply.
    /// Keeping the deadline here covers every RPC and runtime caller, as
    /// well as request methods added to the handle later.
    pub(super) async fn request<T>(
        &self,
        timeout_error: RequestTimeout,
        build: impl FnOnce(oneshot::Sender<T>) -> Message,
    ) -> Result<T, DeckError> {
        self.request_with_timeout(REQUEST_TIMEOUT, timeout_error, build)
            .await
    }

    pub(super) async fn request_with_timeout<T>(
        &self,
        timeout: Duration,
        timeout_error: RequestTimeout,
        build: impl FnOnce(oneshot::Sender<T>) -> Message,
    ) -> Result<T, DeckError> {
        let deadline = tokio::time::Instant::now() + timeout;
        let permit = tokio::time::timeout_at(deadline, self.commands.reserve())
            .await
            .map_err(|_| {
                tracing::warn!("deck engine request timed out before queue admission");
                DeckError::EngineRequestTimeout
            })?
            .map_err(|_| internal())?;
        let (reply, answer) = oneshot::channel();
        let message = build(reply);
        #[cfg(test)]
        let mutation = matches!(&message, Message::Mutate(_));
        permit.send(message);
        #[cfg(test)]
        if mutation {
            self.mutation_sent
                .0
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.mutation_sent.1.notify_waiters();
        }
        tokio::time::timeout_at(deadline, answer)
            .await
            .map_err(|_| {
                tracing::warn!("deck engine request timed out after queue admission");
                timeout_error.error()
            })?
            .map_err(|_| internal())
    }

    pub(super) async fn request_to_completion<T>(
        &self,
        build: impl FnOnce(oneshot::Sender<T>) -> Message,
    ) -> Result<T, DeckError> {
        let (reply, answer) = oneshot::channel();
        let message = build(reply);
        #[cfg(test)]
        let mutation = matches!(&message, Message::Mutate(_));
        self.commands.send(message).await.map_err(|_| internal())?;
        #[cfg(test)]
        if mutation {
            self.mutation_sent
                .0
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.mutation_sent.1.notify_waiters();
        }
        answer.await.map_err(|_| internal())
    }

    pub(crate) fn install_commit_sink(&self, sink: Arc<dyn CommitSink>) {
        self.sink.send_replace(Some(sink));
    }

    pub(crate) fn install_display_hook(&self, hook: Arc<dyn DisplayHook>) {
        self.display.send_replace(Some(hook));
    }

    pub(crate) fn install_assignment_settings(
        &self,
        lifecycle: Arc<super::assignments::SettingsLifecycle>,
    ) {
        self.assignment_settings.send_replace(Some(lifecycle));
    }

    pub(crate) fn clear_assignment_settings(&self) {
        self.assignment_settings.send_replace(None);
    }

    /// A report-only reverse sender. Runtime never receives the command
    /// sender, so retaining Runtime through the display hook cannot keep the
    /// command actor alive after every external handle is dropped.
    #[must_use]
    pub(crate) fn deployment_reporter(&self) -> DeploymentReporter {
        self.deployment_reporter.clone() // clone: the runtime retains the report lane independently of this command handle.
    }

    /// Last committed state without waiting. Runtime-only readers use this;
    /// catalog/device RPC reads use [`Self::read`] and therefore queue behind
    /// an in-flight profile mutation.
    #[must_use]
    pub(crate) fn committed(&self) -> Arc<Snapshot> {
        self.state.borrow().clone() // clone: release the watch borrow before conversion.
    }

    /// Observe committed catalogue heads from the device-runtime actor. The
    /// receiver carries immutable snapshots and never enters the profile
    /// mutation slot.
    pub(crate) fn committed_changes(&self) -> watch::Receiver<Arc<Snapshot>> {
        self.state.clone() // clone: the device actor independently observes the engine's latest immutable head.
    }

    pub(crate) async fn read(&self) -> Result<Arc<Snapshot>, DeckError> {
        self.request(RequestTimeout::EngineRead, Message::Read)
            .await
    }

    /// Advance the shared structural stream after a runtime-only mutation
    /// (display power or identify). The runtime changes its own bounded state
    /// first, then obtains this revision before publishing the notification.
    pub(crate) async fn runtime_changed(&self) -> Result<Arc<Snapshot>, DeckError> {
        self.request(RequestTimeout::EngineMutation, Message::RuntimeChanged)
            .await?
    }

    /// Advance the structural stream and return the settlement owned by that
    /// exact actor turn, for a caller that publishes the matching N2 itself.
    pub(crate) async fn runtime_changed_projected(
        &self,
        device: DeviceId,
    ) -> ProjectedRuntimeResult {
        self.request(RequestTimeout::EngineMutation, |reply| {
            Message::RuntimeChangedProjected(device, reply)
        })
        .await?
    }

    /// Advance the structural stream and publish the daemon-wide status that
    /// was mutated before this call.
    pub(crate) async fn runtime_status_changed(&self) -> Result<Arc<Snapshot>, DeckError> {
        self.request(
            RequestTimeout::EngineMutation,
            Message::RuntimeStatusChanged,
        )
        .await?
    }

    /// Advance runtime state and publish the matching device notification.
    /// Timer-owned changes use this path because no RPC request exists to
    /// publish after the mutation.
    pub(crate) async fn runtime_changed_notified(
        &self,
        device: DeviceId,
    ) -> Result<Arc<Snapshot>, DeckError> {
        self.request(RequestTimeout::EngineMutation, |reply| {
            Message::RuntimeChangedNotified(device, reply)
        })
        .await?
    }

    /// Queue a runtime write without waiting for the catalogue actor.
    pub(crate) fn try_store_provider_settings(
        &self,
        target: myxstream_actions::events::ControlSettingsTarget,
        values: super::ControlSettings,
    ) -> Option<oneshot::Receiver<bool>> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .try_send(Message::ProviderSettings {
                target,
                values,
                reply,
            })
            .ok()?;
        Some(answer)
    }

    pub(crate) fn action_contract(&self) -> Arc<dyn ActionContract> {
        Arc::clone(&self.actions) // clone: the runtime and mutation actor share the provider-backed contract.
    }

    /// Reserve one structural stream revision for a non-catalog actor. The
    /// caller publishes its notification before completing its own reply.
    pub(crate) async fn advance_revision(&self) -> Result<Revision, DeckError> {
        self.advance_revision_with(|_| {}).await
    }

    /// Restore a catalog-owned backup. Once the reload is adopted, the actor
    /// publishes its N4s and then calls `publish` with the restored head,
    /// whose revision follows the last N4, before the caller can receive the
    /// reply. It runs on success and on an unconfirmed save.
    pub(crate) async fn restore_backup_with<F>(
        &self,
        store: myxstream_ipc::dto::deck::store::BackupStore,
        item: Option<String>,
        publish: F,
    ) -> Result<myxstream_ipc::dto::deck::store::StatusResult, DeckError>
    where
        F: FnOnce(&Arc<Snapshot>) + Send + 'static,
    {
        self.request_with_timeout(
            RESTORE_REQUEST_TIMEOUT,
            RequestTimeout::StorageMutation,
            |reply| Message::RestoreBackup {
                store,
                item,
                publish: Some(Box::new(publish)),
                reply,
            },
        )
        .await?
    }

    /// Publish a restore already committed and atomically adopted by a
    /// non-catalog store owner.
    pub(crate) async fn owner_store_restored(
        &self,
        status: DeckStoreStatus,
        clear_item: Option<myxstream_ipc::types::StoreItemId>,
    ) -> Result<myxstream_ipc::dto::deck::store::StatusResult, DeckError> {
        self.request_with_timeout(
            RESTORE_REQUEST_TIMEOUT,
            RequestTimeout::StorageMutation,
            |reply| Message::OwnerStoreRestored {
                status,
                clear_item,
                reply,
            },
        )
        .await?
    }

    /// Reconcile the background presentation writer's health row. A real
    /// transition advances and announces the structural stream; repeating
    /// the same outcome is silent. An outcome whose `operation` a later
    /// write or restore of `store` has superseded by the time the actor
    /// applies it is dropped, because that later operation reports its own.
    pub(crate) async fn presentation_store_status(
        &self,
        status: Option<DeckStoreStatus>,
        operation: u64,
        store: Arc<crate::presentation::PresentationStore>,
    ) -> Result<(), DeckError> {
        self.request(RequestTimeout::EngineMutation, |reply| {
            Message::PresentationStoreStatus {
                status,
                operation,
                store,
                reply,
            }
        })
        .await?
    }

    pub(crate) async fn preflight_owner_store_restore(
        &self,
        store: myxstream_ipc::dto::deck::store::BackupStore,
    ) -> Result<(), DeckError> {
        self.request_with_timeout(
            RESTORE_REQUEST_TIMEOUT,
            RequestTimeout::StorageRead,
            |reply| Message::OwnerStoreRestorePreflight { store, reply },
        )
        .await?
    }

    /// Reserve a structural revision and enqueue its notification inside
    /// the actor boundary, before the caller can receive the reply.
    pub(crate) async fn advance_revision_with<F>(&self, publish: F) -> Result<Revision, DeckError>
    where
        F: FnOnce(Revision) + Send + 'static,
    {
        self.request(RequestTimeout::EngineMutation, |reply| {
            Message::AdvanceRevision {
                publish: Some(Box::new(publish)),
                reply,
            }
        })
        .await?
    }

    /// The daemon-wide `control_test` slot. The device runtime holds this
    /// permit for the complete bounded test, including a
    /// momentary-Mute restore.
    pub(crate) async fn control_test_permit(&self) -> Result<OwnedSemaphorePermit, DeckError> {
        Arc::clone(&self.control_test) // clone: the owned permit keeps the daemon-wide semaphore alive.
            .acquire_owned()
            .await
            .map_err(|_| internal())
    }

    pub(crate) async fn mutate(
        &self,
        expected: Option<Revision>,
        edit: impl FnOnce(
            &mut Candidate,
            &mut IdAllocator,
            &dyn ActionContract,
        ) -> Result<Effects, DeckError>
        + Send
        + 'static,
    ) -> Result<CommitResult, DeckError> {
        self.mutate_with_stage(expected, edit, None).await
    }

    /// Enter the profile slot for a validated archive operation. The RPC
    /// coordinator owns the one 50-second admission bound, then waits for
    /// this actor's result. A nested generic deadline could return an
    /// engine timeout while this actor later publishes the restore.
    pub(super) async fn mutate_archive(
        &self,
        expected: Option<Revision>,
        admission: Option<ArchiveAdmission>,
        edit: impl FnOnce(
            &mut Candidate,
            &mut IdAllocator,
            &dyn ActionContract,
        ) -> Result<Effects, DeckError>
        + Send
        + 'static,
    ) -> Result<CommitResult, DeckError> {
        self.request_to_completion(|reply| {
            Message::Mutate(Mutation {
                expected,
                edit: Box::new(edit),
                before_persist: None,
                archive_admission: admission,
                reply,
            })
        })
        .await?
    }

    pub(super) async fn mutate_with_stage(
        &self,
        expected: Option<Revision>,
        edit: impl FnOnce(
            &mut Candidate,
            &mut IdAllocator,
            &dyn ActionContract,
        ) -> Result<Effects, DeckError>
        + Send
        + 'static,
        before_persist: Option<BeforePersist>,
    ) -> Result<CommitResult, DeckError> {
        self.request(RequestTimeout::EngineMutation, |reply| {
            Message::Mutate(Mutation {
                expected,
                edit: Box::new(edit),
                before_persist,
                archive_admission: None,
                reply,
            })
        })
        .await?
    }

    pub(crate) async fn mutate_staged(
        &self,
        expected: Option<Revision>,
        edit: impl FnOnce(
            &mut Candidate,
            &mut IdAllocator,
            &dyn ActionContract,
        ) -> Result<Effects, DeckError>
        + Send
        + 'static,
        before_persist: impl FnOnce() -> Result<Rollback, DeckError> + Send + 'static,
    ) -> Result<CommitResult, DeckError> {
        self.mutate_with_stage(expected, edit, Some(Box::new(before_persist)))
            .await
    }

    /// Re-evaluates one device after a debounced desktop-context sample.
    /// The observation and decision remain runtime-only; a changed decision
    /// follows the normal device notification/display hand-off.
    pub(crate) async fn desktop_context(
        &self,
        device: Id,
        context: DesktopContext,
        at: Timestamp,
    ) -> Result<CommitResult, DeckError> {
        self.mutate(None, move |candidate, _, _| {
            let enabled = candidate
                .catalog
                .collections
                .get(&device)
                .ok_or_else(|| DeckError::UnknownDeck(DeviceId::new(device.clone())))? // clone: the operation retains the device identity.
                .context
                .enabled;
            candidate.desktop_context = Some(context.clone()); // clone: the per-device history owns the same observation.
            refresh_context(candidate, &device, &context, at)?;
            Ok(Effects {
                device_id: Some(DeviceId::new(device)),
                context_refreshed: true,
                device_changed: enabled,
                ..Effects::default()
            })
        })
        .await
    }
}

#[cfg(test)]
mod impl_tests;
