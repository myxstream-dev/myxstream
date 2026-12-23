//! Runtime actor responsibilities.

use super::{
    ActionContract, Arc, AtomicU64, BTreeMap, COMMAND_CAPACITY, Catalog, CatalogLoadError,
    CatalogWriter, CommitOutcome, CommitResult, CommitSink, DeckError, DeckStoreStatus,
    DeploymentReporter, DeploymentSettlement, DeviceSettingsDocument, DisplayHook, Effects, Handle,
    Id, IdAllocator, Installed, JoinHandle, Message, Mutation, Semaphore, Session, Snapshot,
    adoption_effects, at_revision, authoring, authoring_notification_count,
    authoring_notification_devices, catalog, changed_heads, floor_installed, internal, mpsc,
    oneshot, prepare_mutation, reconcile_control_lifetimes, refresh_snapshot_context,
    rollback_staged, system_timestamp, watch,
};

/// Owns the profile slot task.
pub(crate) struct DeckEngine {
    pub(super) handle: Handle,
    pub(super) task: JoinHandle<()>,
    pub(super) exited: watch::Receiver<()>,
}

impl DeckEngine {
    #[must_use]
    pub(crate) fn handle(&self) -> Handle {
        self.handle.clone() // clone: lifecycle and RPC share the actor front door.
    }

    #[must_use]
    pub(crate) fn is_finished(&self) -> bool {
        self.task.is_finished()
    }

    /// Closes when the actor's task ends, by returning or by an abort: the
    /// lifecycle's cue to run its health check.
    #[must_use]
    pub(crate) fn exit_signal(&self) -> watch::Receiver<()> {
        self.exited.clone() // clone: the lifecycle waits on its own receiver.
    }

    #[cfg_attr(
        not(any(test, feature = "bench")),
        expect(
            dead_code,
            reason = "serve stops through `stop_bounded`; tests and the bench fixture join without a limit"
        )
    )]
    pub(crate) async fn stop(self) {
        let (reply, answer) = oneshot::channel();
        let _sent = self.handle.commands.send(Message::Stop(reply)).await;
        let _stopped = answer.await;
        let _joined = self.task.await;
    }

    /// Stop and join within the lifecycle bound. A timeout aborts and joins
    /// the actor so no task survives the instance-lock owner.
    pub(crate) async fn stop_bounded(mut self, limit: std::time::Duration) -> bool {
        let (reply, answer) = oneshot::channel();
        let graceful = tokio::time::timeout(limit, async {
            self.handle.commands.send(Message::Stop(reply)).await.ok()?;
            answer.await.ok()?;
            (&mut self.task).await.ok()?;
            Some(())
        })
        .await
        .ok()
        .flatten()
        .is_some();
        if !graceful {
            self.task.abort();
            let _aborted = (&mut self.task).await;
        }
        graceful
    }
}

/// Starts the actor with settings documents retained by a successful store
/// load. Daemon startup calls this after D7 recovery and store admission.
pub(crate) fn spawn_loaded(
    catalog: Catalog,
    settings: BTreeMap<Id, DeviceSettingsDocument>,
    store_problems: Vec<DeckStoreStatus>,
    writer: Box<dyn CatalogWriter>,
    actions: Arc<dyn ActionContract>,
) -> Result<DeckEngine, CatalogLoadError> {
    let mut seed = [0_u8; 8];
    fill_random(&mut seed)?;
    Ok(spawn_seeded_with_settings(
        catalog,
        settings,
        store_problems,
        writer,
        actions,
        seed,
    ))
}

pub(super) fn spawn_seeded_with_settings(
    catalog: Catalog,
    settings: BTreeMap<Id, DeviceSettingsDocument>,
    store_problems: Vec<DeckStoreStatus>,
    writer: Box<dyn CatalogWriter>,
    actions: Arc<dyn ActionContract>,
    seed: [u8; 8],
) -> DeckEngine {
    let mut initial = Snapshot::with_settings(catalog, settings);
    initial.store_problems = store_problems;
    let initial = Arc::new(initial);
    let (state_tx, state_rx) = watch::channel(Arc::clone(&initial)); // clone: actor and observer share this immutable snapshot across task boundaries.
    let (sink_tx, sink_rx) = watch::channel(None);
    let (display_tx, display_rx) = watch::channel(None);
    let (assignment_settings, settings_rx) = watch::channel(None);
    let (commands_tx, commands_rx) = mpsc::channel(COMMAND_CAPACITY);
    // The bounded reverse lane carries wake-ups only. The paired watch value
    // retains one latest report per admitted deck (at most 64), so saturation
    // coalesces and a commit cannot overtake an admitted wake-up.
    let (deployment_wake_tx, deployment_wake_rx) = mpsc::channel(COMMAND_CAPACITY);
    let (deployment_latest_tx, deployment_latest_rx) = watch::channel(Arc::new(BTreeMap::new()));
    let deployment_reporter = DeploymentReporter {
        wake: deployment_wake_tx,
        latest: deployment_latest_tx,
        coalesced_wakes: Arc::new(AtomicU64::new(0)),
    };
    let control_test = Arc::new(Semaphore::new(1));
    let actor_actions = Arc::clone(&actions); // clone: the actor owns the provider registry while the engine handle retains it.
    let (exit, exited) = watch::channel(());
    let run = actor(
        initial,
        state_tx,
        commands_rx,
        deployment_wake_rx,
        deployment_latest_rx,
        sink_rx,
        display_rx,
        settings_rx,
        writer,
        actor_actions,
        IdAllocator::new(seed),
    );
    let task = tokio::spawn(async move {
        // Dropped with this future, however it ends, which closes `exited`.
        let _exit = exit;
        run.await;
    });
    DeckEngine {
        handle: Handle {
            commands: commands_tx,
            deployment_reporter,
            state: state_rx,
            sink: sink_tx,
            display: display_tx,
            assignment_settings,
            actions,
            control_test,
            artwork: None,
            #[cfg(test)]
            mutation_sent: Arc::new((
                std::sync::atomic::AtomicUsize::new(0),
                tokio::sync::Notify::new(),
            )),
        },
        task,
        exited,
    }
}

pub(super) fn fill_random(buffer: &mut [u8]) -> Result<(), CatalogLoadError> {
    let mut rest = buffer;
    while !rest.is_empty() {
        match rustix::rand::getrandom(&mut *rest, rustix::rand::GetRandomFlags::empty()) {
            Ok(0) => return Err(CatalogLoadError::Random),
            Ok(count) => rest = rest.get_mut(count..).ok_or(CatalogLoadError::Random)?,
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return Err(CatalogLoadError::Random),
        }
    }
    Ok(())
}

fn publish_catalogue(
    state: &watch::Sender<Arc<Snapshot>>,
    publication: Option<super::assignments::Publication<'_>>,
    before: &Arc<Snapshot>,
    after: &Arc<Snapshot>,
) {
    state.send_replace(Arc::clone(after)); // clone: state observers share the committed actor snapshot.
    if let Some(publication) = publication {
        publication.committed(before, after);
    }
}

async fn reserve_catalogue(
    settings: Option<&super::assignments::SettingsLifecycle>,
) -> Result<Option<super::assignments::Publication<'_>>, DeckError> {
    match settings {
        Some(settings) => settings.reserve().await.map(Some),
        None => Ok(None),
    }
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the actor owns each independent seam and its ordered commit boundary"
)]
pub(super) async fn actor(
    initial: Arc<Snapshot>,
    state_tx: watch::Sender<Arc<Snapshot>>,
    mut commands: mpsc::Receiver<Message>,
    mut deployment_wakes: mpsc::Receiver<()>,
    deployment_latest: watch::Receiver<Arc<BTreeMap<Id, DeploymentSettlement>>>,
    sink: watch::Receiver<Option<Arc<dyn CommitSink>>>,
    display: watch::Receiver<Option<Arc<dyn DisplayHook>>>,
    assignment_settings: watch::Receiver<Option<Arc<super::assignments::SettingsLifecycle>>>,
    writer: Box<dyn CatalogWriter>,
    actions: Arc<dyn ActionContract>,
    mut ids: IdAllocator,
) {
    let mut current = initial;
    let mut writer = Some(writer);
    let mut settled_deployments = BTreeMap::<Id, DeploymentSettlement>::new();
    let mut deployment_reports_open = true;
    let mut settings_flush = None;
    loop {
        let message = tokio::select! {
            biased;
            wake = deployment_wakes.recv(), if deployment_reports_open => {
                let Some(()) = wake else {
                    deployment_reports_open = false;
                    continue;
                };
                let latest = deployment_latest.borrow().clone(); // clone: this actor turn owns a stable coalesced report set.
                for settlement in latest.values() {
                    let device_id = settlement.device_id.id();
                    let stale = settled_deployments
                        .get(device_id)
                        .is_some_and(|previous| {
                            previous.snapshot_revision > settlement.snapshot_revision
                        });
                    if stale {
                        continue;
                    }
                    let changed = settled_deployments.get(device_id).map_or_else(
                        || {
                            settlement.profile_id.is_some()
                                || settlement.page_id.is_some()
                                || settlement.published_revision.is_some()
                        },
                        |previous| settlement.changes_row(previous),
                    );
                    settled_deployments.insert(device_id.clone(), settlement.clone()); // clone: the actor retains the settlement after publishing it.
                    if !changed || !current.catalog.state().devices.contains_key(device_id) {
                        continue;
                    }
                    let display_sink = display.borrow().clone(); // clone: product callbacks run after the watch borrow ends.
                    let Some(display) = display_sink.as_ref() else {
                        continue;
                    };
                    let Some(revision) = current.revision.checked_add(1) else {
                        tracing::error!(device_id = device_id.as_str(), "deployment settlement exhausted the structural revision");
                        continue;
                    };
                    current = Arc::new(current.with_revision(revision));
                    state_tx.send_replace(Arc::clone(&current)); // clone: actor and observer share the settlement revision.
                    display.deployment_settled(&current, settlement, revision);
                }
                continue;
            }
            () = super::provider_settings::wait_to_flush(settings_flush) => {
                // clone: compare store health before and after flushing.
                let before = Arc::clone(&current);
                let flushed = super::provider_settings::flush(&mut writer, &mut current).await;
                settings_flush = (!flushed).then(|| tokio::time::Instant::now() + super::provider_settings::FLUSH_DELAY);
                let display_sink = display.borrow().clone(); // clone: callbacks run after the watch borrow ends.
                if before.store_problems != current.store_problems
                    && let Some(hook) = display_sink.as_ref()
                    && let Some(revision) = current.revision.checked_add(1)
                {
                    Arc::make_mut(&mut current).revision = revision;
                    // clone: the watch shares the actor's immutable snapshot.
                    state_tx.send_replace(Arc::clone(&current));
                    hook.status_changed(&current);
                } else {
                    // clone: the watch shares the actor's immutable snapshot.
                    state_tx.send_replace(Arc::clone(&current));
                }
                continue;
            }
            message = commands.recv() => {
                let Some(message) = message else {
                    break;
                };
                message
            }
        };
        match message {
            Message::ProviderSettings {
                target,
                values,
                reply,
            } => {
                let accepted = (settings_flush.is_some()
                    || super::assignments::catalogue_armed(&current))
                .then(|| super::provider_settings::update(&current, &target, &values))
                .flatten();
                let Some((next, changed)) = accepted else {
                    let _ = reply.send(false);
                    continue;
                };
                current = Arc::new(next);
                // Publish the reply and snapshot under the same watch lock. The
                // runtime can patch the accepted binding before deploying it.
                state_tx.send_modify(|snapshot| {
                    // clone: readers see the accepted in-memory value.
                    *snapshot = Arc::clone(&current);
                    let _ = reply.send(true);
                });
                if changed {
                    settings_flush.get_or_insert_with(|| {
                        tokio::time::Instant::now() + super::provider_settings::FLUSH_DELAY
                    });
                    let change_sink = sink.borrow().clone(); // clone: callbacks run after the watch borrow ends.
                    if let Some(sink) = change_sink.as_ref() {
                        sink.control_settings_changed(&target, &current);
                    }
                }
            }
            Message::Read(reply) => {
                let _ignored = reply.send(Arc::clone(&current)); // clone: actor and observer share this immutable snapshot across task boundaries.
            }
            Message::RuntimeChanged(reply) => {
                let Some(revision) = current.revision.checked_add(1) else {
                    let _ignored = reply.send(Err(DeckError::RevisionExhausted));
                    continue;
                };
                current = Arc::new(current.with_revision(revision));
                state_tx.send_replace(Arc::clone(&current)); // clone: actor and observer share the advanced stream head.
                let _ignored = reply.send(Ok(Arc::clone(&current))); // clone: the caller builds the matching notification.
            }
            Message::RuntimeChangedProjected(device_id, reply) => {
                if !current.catalog.state().devices.contains_key(device_id.id()) {
                    let _ignored = reply.send(Err(DeckError::UnknownDeck(device_id)));
                    continue;
                }
                let Some(revision) = current.revision.checked_add(1) else {
                    let _ignored = reply.send(Err(DeckError::RevisionExhausted));
                    continue;
                };
                current = Arc::new(current.with_revision(revision));
                state_tx.send_replace(Arc::clone(&current)); // clone: actor and observer share the advanced stream head.
                let settlement = settled_deployments.get(device_id.id()).cloned(); // clone: caller projects the settlement from this actor turn.
                let _ignored = reply.send(Ok((Arc::clone(&current), settlement))); // clone: caller owns the matching stream head.
            }
            Message::RuntimeStatusChanged(reply) => {
                let Some(revision) = current.revision.checked_add(1) else {
                    let _ignored = reply.send(Err(DeckError::RevisionExhausted));
                    continue;
                };
                current = Arc::new(current.with_revision(revision));
                state_tx.send_replace(Arc::clone(&current)); // clone: actor and observer share the advanced stream head.
                let display_sink = display.borrow().clone(); // clone: product callbacks run after the watch borrow ends.
                if let Some(display) = display_sink.as_ref() {
                    display.status_changed(&current);
                }
                let _ignored = reply.send(Ok(Arc::clone(&current))); // clone: the caller builds the matching notification.
            }
            Message::RuntimeChangedNotified(device_id, reply) => {
                // A removed device has no N2 to publish; its N3
                // already announced it. Runtime teardown that follows a
                // removal (a virtual deck's connection) therefore reserves
                // no revision, so every revision is announced.
                if !current.catalog.state().devices.contains_key(device_id.id()) {
                    let _ignored = reply.send(Err(DeckError::UnknownDeck(device_id)));
                    continue;
                }
                let Some(revision) = current.revision.checked_add(1) else {
                    let _ignored = reply.send(Err(DeckError::RevisionExhausted));
                    continue;
                };
                let before = Arc::clone(&current); // clone: the notification carries both immutable runtime heads.
                current = Arc::new(current.with_revision(revision));
                state_tx.send_replace(Arc::clone(&current)); // clone: actor and observer share the advanced stream head.
                let display_sink = display.borrow().clone(); // clone: product callbacks run after the watch borrow ends.
                if let Some(display) = display_sink.as_ref() {
                    let result = CommitResult {
                        before,
                        after: Arc::clone(&current), // clone: notification and actor share the immutable new head.
                        effects: Effects {
                            device_id: Some(device_id.clone()), // clone: the settlement lookup retains the identifier below.
                            device_changed: true,
                            ..Effects::default()
                        },
                        changed: false,
                        authoring_changed: false,
                        notification_revision: revision,
                    };
                    let settlement = settled_deployments
                        .get(device_id.id())
                        .filter(|settlement| settlement.snapshot_revision < result.after.revision);
                    display.committed_with_settlement(&result, settlement);
                }
                let _ignored = reply.send(Ok(Arc::clone(&current))); // clone: caller observes the notified runtime head.
            }
            Message::AdvanceRevision { publish, reply } => {
                let result = current
                    .revision
                    .checked_add(1)
                    .ok_or(DeckError::RevisionExhausted)
                    .inspect(|revision| {
                        current = Arc::new(current.with_revision(*revision));
                        state_tx.send_replace(Arc::clone(&current)); // clone: readers observe the reserved structural revision.
                    });
                if let (Ok(revision), Some(publish)) = (&result, publish) {
                    publish(*revision);
                }
                let _ignored = reply.send(result);
            }
            Message::RestoreBackup {
                store,
                item,
                publish,
                reply,
            } => {
                // clone: the catalogue transaction must not hold the watch guard.
                let settings = assignment_settings.borrow().clone();
                let publication = match reserve_catalogue(settings.as_deref()).await {
                    Ok(publication) => publication,
                    Err(error) => {
                        let _ = reply.send(Err(error));
                        continue;
                    }
                };
                let Some(mut owned_writer) = writer.take() else {
                    let _ignored = reply.send(Err(internal()));
                    break;
                };
                let worker = tokio::task::spawn_blocking(move || {
                    let result = owned_writer.restore_backup(store, item.as_deref());
                    (owned_writer, result)
                })
                .await;
                let Ok((returned_writer, restored)) = worker else {
                    let _ignored =
                        reply.send(Err(DeckError::Internal("catalog restore worker failed")));
                    break;
                };
                let restored = match restored {
                    Ok(restored) => restored,
                    Err(error) => {
                        writer = Some(returned_writer);
                        let _ignored = reply.send(Err(error));
                        continue;
                    }
                };
                let status = restored.status;
                // D-D1 (a): the reload starts with no sessions, so a
                // live draft it drops is a change even when the catalogue
                // itself is identical.
                let drops_drafts = current
                    .sessions
                    .values()
                    .any(|profiles| profiles.values().any(Session::is_dirty));
                let (returned_writer, installed) = floor_installed(
                    returned_writer,
                    &current.catalog,
                    drops_drafts,
                    Installed {
                        catalog: restored.catalog,
                        settings: restored.settings,
                        store_problems: restored.store_problems,
                        error: None,
                    },
                    (&mut ids, &actions),
                )
                .await;
                let Some(returned_writer) = returned_writer else {
                    let _ignored =
                        reply.send(Err(DeckError::Internal("catalog restore worker failed")));
                    break;
                };
                writer = Some(returned_writer);
                let mut next = Snapshot::with_settings(installed.catalog, installed.settings);
                settings_flush = None;
                next.store_problems = installed.store_problems;
                // Every head the reload changed is announced
                // (N4, consecutive revisions), then `deck.changed` (store
                // status) at the result revision, both from this actor and
                // before the reply. A raised catalogRevision changes every
                // head, so connected clients learn it.
                // The memo `changed_heads` fills stays valid: only `revision`
                // changes below, and it counts these heads.
                let heads = changed_heads(&current, &next);
                // Announce each changed device projection so clients see
                // updated settings or a removed deck without re-reading
                // the snapshot.
                let devices = display
                    .borrow()
                    .as_ref()
                    .map(|display| display.restored_devices(&current, &next, &settled_deployments))
                    .unwrap_or_default();
                let Some(revision) = heads
                    .len()
                    .checked_add(devices.len())
                    .and_then(|count| u64::try_from(count).ok())
                    .and_then(|count| count.checked_add(1))
                    .and_then(|count| current.revision.checked_add(count))
                else {
                    let _ignored = reply.send(Err(DeckError::RevisionExhausted));
                    continue;
                };
                let device_offset = u64::try_from(heads.len()).unwrap_or(u64::MAX);
                next.revision = revision;
                let before = Arc::clone(&current); // clone: the notifications carry the pre-restore head.
                current = Arc::new(next);
                publish_catalogue(&state_tx, publication, &before, &current);
                let notifications = heads
                    .into_iter()
                    .zip(1_u64..)
                    .filter_map(|(device, offset)| {
                        Some(CommitResult {
                            before: Arc::clone(&before), // clone: each notification shares the pre-restore head.
                            after: Arc::clone(&current), // clone: each notification shares the restored head.
                            effects: Effects {
                                device_id: Some(device),
                                ..Effects::default()
                            },
                            changed: true,
                            authoring_changed: true,
                            notification_revision: before.revision.checked_add(offset)?,
                        })
                    })
                    .collect::<Vec<_>>();
                let commit_sink = sink.borrow().clone(); // clone: the queued callback owns its hook after the watch borrow ends.
                if let Some(sink) = commit_sink
                    && tokio::task::spawn_blocking(move || {
                        for notification in notifications {
                            sink.publish(&notification);
                        }
                    })
                    .await
                    .is_err()
                {
                    let _ignored = reply.send(Err(internal()));
                    break;
                }
                let display_sink = display.borrow().clone(); // clone: product callbacks run after the watch borrow ends.
                if let Some(display) = display_sink.as_ref() {
                    for (device, offset) in devices.into_iter().zip(1_u64..) {
                        let Some(notification_revision) = before
                            .revision
                            .checked_add(device_offset)
                            .and_then(|revision| revision.checked_add(offset))
                        else {
                            break;
                        };
                        // The runtime repaints from the catalogue watch, so
                        // this only announces the device.
                        display.restored(device, notification_revision);
                    }
                }
                // On success and on an unconfirmed save alike, so a failed
                // raise's `deck_state` row reaches clients.
                if let Some(publish) = publish {
                    publish(&current);
                }
                // The backup is published and adopted whatever happened to
                // the raising write, so some state has already changed.
                // A failed raise reports an unconfirmed save, as other post-adoption
                // failures of this method do.
                let result = match installed.error {
                    None => Ok(myxstream_ipc::dto::deck::store::StatusResult { revision, status }),
                    Some(_) => Err(DeckError::SaveUnconfirmed {
                        store: myxstream_ipc::dto::deck::values::DeckStore::DeckState,
                        item: None,
                    }),
                };
                let _ignored = reply.send(result);
            }
            Message::OwnerStoreRestored {
                status,
                clear_item,
                reply,
            } => {
                let result = current
                    .revision
                    .checked_add(1)
                    .ok_or(DeckError::RevisionExhausted)
                    .map(|revision| {
                        let restored_store = status.get().store();
                        let restored_item = status.get().item_id().cloned();
                        let mut next = (*current).clone(); // clone: only health and the structural revision change.
                        next.revision = revision;
                        next.store_problems.retain(|problem| {
                            if problem.get().store() != restored_store {
                                return true;
                            }
                            clear_item
                                .as_ref()
                                .is_some_and(|item| problem.get().item_id() != Some(item))
                        });
                        if status.get().state() != myxstream_ipc::types::StoreState::Armed {
                            next.store_problems.retain(|problem| {
                                problem.get().store() != restored_store
                                    || problem.get().item_id() != restored_item.as_ref()
                            });
                            next.store_problems.push(status.clone()); // clone: reply and health snapshot own the same reconciled row.
                            next.store_problems.sort_by_key(|problem| {
                                (
                                    problem.get().store(),
                                    problem.get().item_id().map(|item| item.as_str().to_owned()),
                                )
                            });
                        }
                        current = Arc::new(next);
                        state_tx.send_replace(Arc::clone(&current)); // clone: readers and the actor share the restored health head.
                        myxstream_ipc::dto::deck::store::StatusResult { revision, status }
                    });
                let _ignored = reply.send(result);
            }
            Message::PresentationStoreStatus {
                status,
                operation,
                store,
                reply,
            } => {
                if !store.is_latest(operation) {
                    let _ignored = reply.send(Ok(()));
                    continue;
                }
                let mut problems = current.store_problems.clone(); // clone: compare a candidate health head before publishing it.
                problems.retain(|problem| {
                    problem.get().store() != myxstream_ipc::types::StoreName::DeckdPresentation
                });
                if let Some(status) = status {
                    problems.push(status);
                    problems.sort_by_key(|problem| {
                        (
                            problem.get().store(),
                            problem.get().item_id().map(|item| item.as_str().to_owned()),
                        )
                    });
                }
                if problems == current.store_problems {
                    let _ignored = reply.send(Ok(()));
                    continue;
                }
                let result = current
                    .revision
                    .checked_add(1)
                    .ok_or(DeckError::RevisionExhausted)
                    .map(|revision| {
                        let mut next = (*current).clone(); // clone: only presentation health and revision change.
                        next.revision = revision;
                        next.store_problems = problems;
                        current = Arc::new(next);
                        state_tx.send_replace(Arc::clone(&current)); // clone: readers and actor share the health head.
                        let display_sink = display.borrow().clone(); // clone: release the watch borrow before notification.
                        if let Some(display) = display_sink.as_ref() {
                            display.status_changed(&current);
                        }
                    });
                let _ignored = reply.send(result);
            }
            Message::OwnerStoreRestorePreflight { store, reply } => {
                let result = writer.as_ref().map_or_else(
                    || Err(DeckError::Internal("catalog writer is unavailable")),
                    |writer| writer.preflight_owner_restore(store),
                );
                let _ignored = reply.send(result);
            }
            Message::Mutate(command) => {
                let Mutation {
                    expected,
                    edit,
                    before_persist,
                    archive_admission,
                    reply,
                } = command;
                if let Some(admission) = archive_admission {
                    // A bound that won before actor admission drops the reply
                    // and admission receiver. Never prepare that withdrawn
                    // archive mutation, and require coordinator confirmation
                    // before crossing the point of no return.
                    if reply.is_closed() || !admission.enter().await {
                        continue;
                    }
                }
                // clone: the catalogue transaction must not hold the watch guard.
                let settings = assignment_settings.borrow().clone();
                let publication = match reserve_catalogue(settings.as_deref()).await {
                    Ok(publication) => publication,
                    Err(error) => {
                        let _ = reply.send(Err(error));
                        continue;
                    }
                };
                let mut reply_after_commit = None;
                let prep_current = Arc::clone(&current); // clone: the D6 worker owns an immutable commit base.
                let prep_actions = Arc::clone(&actions); // clone: provider validation runs on the D6 worker.
                let mut worker_ids = std::mem::replace(&mut ids, IdAllocator::new([0_u8; 8]));
                let worker = tokio::task::spawn_blocking(move || {
                    let prepared = prepare_mutation(
                        &prep_current,
                        expected,
                        edit,
                        &mut worker_ids,
                        prep_actions.as_ref(),
                    );
                    (worker_ids, prepared)
                })
                .await;
                let Ok((returned_ids, prepared)) = worker else {
                    let _ignored = reply.send(Err(DeckError::Internal(
                        "catalog preparation worker failed",
                    )));
                    break;
                };
                ids = returned_ids;
                let result = match prepared {
                    Ok((result, Some(persistence))) => {
                        let writes_catalogue = persistence.catalog.is_some();
                        let mut rollback = match before_persist {
                            Some(stage) => match tokio::task::spawn_blocking(stage).await {
                                Ok(Ok(rollback)) => Some(rollback),
                                Ok(Err(error)) => {
                                    let _ignored = reply.send(Err(error));
                                    continue;
                                }
                                Err(_) => {
                                    let _ignored = reply.send(Err(internal()));
                                    continue;
                                }
                            },
                            None => None,
                        };
                        let Some(mut owned_writer) = writer.take() else {
                            let _ = rollback_staged(rollback.take()).await;
                            let _ignored = reply.send(Err(internal()));
                            break;
                        };
                        match tokio::task::spawn_blocking(move || {
                            let result = owned_writer.commit(&persistence);
                            (owned_writer, result)
                        })
                        .await
                        {
                            Ok((mut returned, persisted)) => {
                                let unwritten = returned.take_unwritten_reset();
                                writer = Some(returned);
                                match persisted {
                                    Ok(CommitOutcome::Applied { store_problems }) => {
                                        if writes_catalogue {
                                            settings_flush = None;
                                        }
                                        drop(rollback.take());
                                        let result = with_store_problems(result, store_problems);
                                        Ok(match unwritten {
                                            Some(reset) => with_unwritten_reset(result, reset),
                                            None => result,
                                        })
                                    }
                                    Ok(CommitOutcome::Reconciled {
                                        catalog,
                                        settings,
                                        store_problems,
                                        error,
                                    }) => {
                                        let candidate_published = catalog == result.after.catalog;
                                        if !candidate_published
                                            && let Err(error) =
                                                rollback_staged(rollback.take()).await
                                        {
                                            Err(error)
                                        } else {
                                            drop(rollback.take());
                                            let Some(owned_writer) = writer.take() else {
                                                let _ignored = reply.send(Err(internal()));
                                                break;
                                            };
                                            // Keep the catalogue revision
                                            // monotonic when adopting the file.
                                            let (returned, installed) = floor_installed(
                                                owned_writer,
                                                &current.catalog,
                                                false,
                                                Installed {
                                                    catalog,
                                                    settings,
                                                    store_problems,
                                                    error: Some(error),
                                                },
                                                (&mut ids, &actions),
                                            )
                                            .await;
                                            let Some(returned) = returned else {
                                                let _ignored =
                                                    reply.send(Err(DeckError::Internal(
                                                        "catalog adoption worker failed",
                                                    )));
                                                break;
                                            };
                                            writer = Some(returned);
                                            settings_flush = None;
                                            let reconciled = reconcile_result(
                                                &current,
                                                &result,
                                                installed.catalog,
                                                installed.settings,
                                                installed.store_problems,
                                            );
                                            reply_after_commit = installed.error;
                                            reconciled
                                        }
                                    }
                                    Ok(CommitOutcome::Failed {
                                        store_problems,
                                        error,
                                    }) => {
                                        if let Err(error) = rollback_staged(rollback.take()).await {
                                            Err(error)
                                        } else {
                                            let mut after = (*current).clone(); // clone: only reported persistence health changes after the failed reread.
                                            after.store_problems = store_problems;
                                            reply_after_commit = Some(error);
                                            Ok(CommitResult {
                                                before: Arc::clone(&current), // clone: readers retain the last committed model while status changes.
                                                after: Arc::new(after),
                                                effects: Effects::default(),
                                                changed: false,
                                                authoring_changed: false,
                                                notification_revision: current.revision,
                                            })
                                        }
                                    }
                                    Err(error) => match rollback_staged(rollback.take()).await {
                                        Ok(()) => Err(error),
                                        Err(rollback_error) => Err(rollback_error),
                                    },
                                }
                            }
                            Err(_) => match rollback_staged(rollback.take()).await {
                                Ok(()) => Err(internal()),
                                Err(error) => Err(error),
                            },
                        }
                    }
                    Ok((result, None)) => Ok(result),
                    Err(error) => Err(error),
                };
                match result {
                    Ok(result) => {
                        if !Arc::ptr_eq(&result.after, &result.before) {
                            current = Arc::clone(&result.after); // clone: actor and observer share this immutable snapshot across task boundaries.
                            publish_catalogue(&state_tx, publication, &result.before, &current);
                            let device_effect =
                                result.effects.device_changed || result.effects.device_removed;
                            if result.effects.revoke_plugin_ownership
                                && let Some(display) = display.borrow().as_ref()
                            {
                                display.revoke_plugin_ownership(&result, device_effect);
                            }
                            if result.effects.device_reset
                                && let Some(device) = result.effects.device_id.as_ref()
                            {
                                settled_deployments.insert(
                                    device.id().clone(), // clone: the reset fence owns the retained device identity.
                                    DeploymentSettlement {
                                        device_id: device.clone(), // clone: settlement and effect independently own the wire id.
                                        snapshot_revision: result.after.revision,
                                        profile_id: None,
                                        page_id: None,
                                        published_revision: None,
                                    },
                                );
                            }
                            let first_revision = result
                                .before
                                .revision
                                .checked_add(1)
                                .unwrap_or(result.after.revision);
                            let authoring_devices = authoring_notification_devices(&result);
                            if device_effect
                                && result.effects.device_first
                                && let Some(display) = display.borrow().as_ref()
                            {
                                let notification = at_revision(&result, first_revision);
                                let settlement = notification
                                    .effects
                                    .device_id
                                    .as_ref()
                                    .and_then(|device| settled_deployments.get(device.id()))
                                    .filter(|settlement| {
                                        settlement.snapshot_revision < notification.after.revision
                                    });
                                display.committed_with_settlement(&notification, settlement);
                            }
                            let authoring_offset =
                                u64::from(device_effect && result.effects.device_first);
                            let notifications = authoring_devices
                                .into_iter()
                                .enumerate()
                                .map(|(index, device)| {
                                    let offset = authoring_offset
                                        .saturating_add(u64::try_from(index).unwrap_or(u64::MAX));
                                    let revision = first_revision
                                        .checked_add(offset)
                                        .unwrap_or(result.after.revision);
                                    let mut notification = at_revision(&result, revision);
                                    notification.effects.device_id = Some(device);
                                    notification
                                })
                                .collect::<Vec<_>>();
                            let commit_sink = sink.borrow().clone(); // clone: the queued callback owns its hook after the watch borrow ends.
                            if let Some(sink) = commit_sink
                                && tokio::task::spawn_blocking(move || {
                                    for notification in notifications {
                                        sink.publish(&notification);
                                    }
                                })
                                .await
                                .is_err()
                            {
                                let _ignored = reply.send(Err(internal()));
                                break;
                            }
                            if device_effect
                                && !result.effects.device_first
                                && let Some(display) = display.borrow().as_ref()
                            {
                                let revision = first_revision
                                    .checked_add(authoring_notification_count(
                                        &result.effects,
                                        result.authoring_changed,
                                    ))
                                    .unwrap_or(result.after.revision);
                                let notification = at_revision(&result, revision);
                                let settlement = notification
                                    .effects
                                    .device_id
                                    .as_ref()
                                    .and_then(|device| settled_deployments.get(device.id()))
                                    .filter(|settlement| {
                                        settlement.snapshot_revision < notification.after.revision
                                    });
                                display.committed_with_settlement(&notification, settlement);
                            }
                            if result.effects.device_removed
                                && let Some(device) = result.effects.device_id.as_ref()
                            {
                                settled_deployments.insert(
                                    device.id().clone(), // clone: the removal fence owns the retired device identity.
                                    DeploymentSettlement {
                                        device_id: device.clone(), // clone: settlement and effect independently own the wire id.
                                        snapshot_revision: result.after.revision,
                                        profile_id: None,
                                        page_id: None,
                                        published_revision: None,
                                    },
                                );
                            }
                        } else if result.effects.revoke_plugin_ownership
                            && let Some(display) = display.borrow().as_ref()
                        {
                            // SDK ownership is released even when native
                            // activation leaves the durable live selection
                            // unchanged.
                            display.revoke_plugin_ownership(&result, false);
                        }
                        let answer = reply_after_commit.map_or_else(|| Ok(result), Err);
                        let _ignored = reply.send(answer);
                    }
                    Err(error) => {
                        let _ignored = reply.send(Err(error));
                    }
                }
            }
            Message::Stop(reply) => {
                if settings_flush.is_some() {
                    super::provider_settings::flush(&mut writer, &mut current).await;
                }
                let _ignored = reply.send(());
                break;
            }
            #[cfg(test)]
            Message::Stall { entered, release } => {
                let _ignored = entered.send(());
                let _released = release.await;
            }
        }
    }
}

pub(super) fn with_store_problems(
    mut result: CommitResult,
    store_problems: Vec<DeckStoreStatus>,
) -> CommitResult {
    if result.after.store_problems == store_problems {
        return result;
    }
    let mut after = (*result.after).clone(); // clone: only persistence health differs from the prepared candidate.
    after.store_problems = store_problems;
    result.after = Arc::new(after);
    result
}

/// Records on the adopted first-run document what a reset whose settings
/// write failed left on disk, so a later restore or removal
/// journals the true before-document.
pub(super) fn with_unwritten_reset(
    mut result: CommitResult,
    reset: catalog::UnwrittenReset,
) -> CommitResult {
    let mut after = (*result.after).clone(); // clone: only the reset document's on-disk record differs from the prepared candidate.
    if let Some(document) = after.settings.get_mut(&reset.device) {
        document.record_on_disk(reset.on_disk);
    }
    result.after = Arc::new(after);
    result
}

#[expect(
    clippy::too_many_lines,
    reason = "reconciliation retains persistence and runtime context as one adopted snapshot"
)]
pub(super) fn reconcile_result(
    current: &Arc<Snapshot>,
    prepared: &CommitResult,
    catalog: Catalog,
    settings: BTreeMap<Id, DeviceSettingsDocument>,
    store_problems: Vec<DeckStoreStatus>,
) -> Result<CommitResult, DeckError> {
    let candidate_published = catalog == prepared.after.catalog;
    let (
        mut sessions,
        mut context_pages,
        desktop_context,
        mut context_decisions,
        mut context_transitions,
    ) = if candidate_published {
        (
            prepared.after.sessions.clone(), // clone: the reread proved the matching session revision was published.
            prepared.after.context_pages.clone(), // clone: runtime navigation follows the matching candidate.
            prepared.after.desktop_context.clone(), // clone: the runtime observation is independent of persistence.
            prepared.after.context_decisions.clone(), // clone: a matching reread retains runtime context.
            prepared.after.context_transitions.clone(), // clone: history follows the matching runtime decision.
        )
    } else {
        (
            current.sessions.clone(), // clone: a conflicting disk edit did not publish the request's session change.
            current.context_pages.clone(), // clone: retain session-only navigation across a disk reread.
            current.desktop_context.clone(), // clone: desktop state is independent of a disk conflict.
            current.context_decisions.clone(), // clone: desktop state is independent of a disk conflict.
            current.context_transitions.clone(), // clone: retain runtime history across a disk reread.
        )
    };
    sessions.retain(|device, profiles| {
        let Some(collection) = catalog.state().collections.get(device) else {
            return false;
        };
        profiles.retain(|profile, _| collection.profiles.contains_key(profile));
        !profiles.is_empty()
    });
    context_pages.retain(|device, profiles| {
        let Some(collection) = catalog.state().collections.get(device) else {
            return false;
        };
        profiles.retain(|profile, page| {
            collection
                .profiles
                .get(profile)
                .is_some_and(|profile| profile.layout.page(page).is_some())
        });
        !profiles.is_empty()
    });
    context_decisions.retain(|device, decision| {
        catalog
            .state()
            .collections
            .get(device)
            .is_some_and(|collection| {
                decision
                    .effective_profile_id
                    .as_deref()
                    .is_none_or(|profile| {
                        collection
                            .profiles
                            .keys()
                            .any(|candidate| candidate.as_str() == profile)
                    })
            })
    });
    context_transitions.retain(|device, _| {
        catalog
            .state()
            .collections
            .get(device)
            .is_some_and(|collection| collection.context.enabled)
    });
    let authoring_sizes =
        authoring::check_session_budgets(&catalog, &sessions, None).unwrap_or_default();
    let mut after = Snapshot {
        revision: current.revision,
        catalog,
        settings,
        sessions,
        authoring_sizes,
        provider_values: if candidate_published {
            // clone: the candidate's provider values were confirmed on disk.
            Arc::clone(&prepared.after.provider_values)
        } else {
            Arc::default()
        },
        control_lifetimes: BTreeMap::new(),
        context_pages,
        desktop_context,
        context_decisions,
        context_transitions,
        store_problems,
        heads: authoring::HeadMemo::default(),
    };
    // clone: reconciliation recomputes from the retained desktop observation.
    if let Some(context) = after.desktop_context.clone() {
        let devices = after
            .catalog
            .state()
            .collections
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        let at = system_timestamp()?;
        for device in devices {
            refresh_snapshot_context(&mut after, &device, &context, at)?;
        }
    }
    let mut effects = if candidate_published {
        prepared.effects.clone() // clone: the reconciled result owns the effects whose candidate was proven published.
    } else {
        Effects {
            authoring_devices: Vec::new(),
            ..adoption_effects(current, &after)
        }
    };
    let authoring_changed = current.catalog != after.catalog || current.sessions != after.sessions;
    if authoring_changed {
        // catalogRevision is part of every head. Use the same
        // comparison as adoption so ordinary commits announce every head
        // that changed, in device-id order.
        effects.authoring_devices = changed_heads(current, &after);
    }
    let device_changed = effects.device_changed || effects.device_removed;
    let notification_count = authoring_notification_count(&effects, authoring_changed)
        .checked_add(u64::from(device_changed))
        .ok_or(DeckError::RevisionExhausted)?;
    let revision = current
        .revision
        .checked_add(notification_count)
        .ok_or(DeckError::RevisionExhausted)?;
    after.revision = revision;
    after.control_lifetimes =
        reconcile_control_lifetimes(&current.control_lifetimes, &after.catalog, revision);
    Ok(CommitResult {
        before: Arc::clone(current), // clone: notification conversion retains the pre-reread snapshot.
        after: Arc::new(after),
        effects,
        changed: true,
        authoring_changed,
        notification_revision: revision,
    })
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::spawn;
#[cfg(test)]
pub(super) use fixture_tests::spawn_seeded;
