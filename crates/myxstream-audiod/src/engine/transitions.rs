//! Controller jobs, transitions, commits, and backend completion.

use super::{
    ActionError, AppStream, Arc, AudioError, BTreeSet, BackendAction, BackendDone, BackendJob,
    CellKey, Change, CommitResult, CommitSink, ConfirmedItem, ControllerRetry, DeviceChange,
    DeviceObservation, DuckingController, EntityKey, FailedHost, HOST_FAILURE_WINDOW, HashMap,
    Instant, LoudnessController, ManagedHost, MetricKind, MixerModel, MutationKind, Operation,
    Pending, Persistence, Plan, Prepared, ProfilesDocument, PublishedDevice, PublishedInput,
    Reapply, Reply, ResolvedSink, Snapshot, channel_update_with_loudness, commit_sink_now,
    engine_seconds, managed_host, models_differ, persist, profiles_differ, profiles_need_scan,
    publish_store_event, transition_with_loudness, update_persistence_status, watch, wire,
};

/// One ducking write to an existing cell.
pub(super) fn prepare_ducking_gain(
    key: CellKey,
    reduction_db: f64,
    reply: Option<Reply>,
    current: &Arc<Snapshot>,
) -> Prepared {
    let metric_started = Instant::now();
    let Some(cell) = current
        .model
        .cells
        .iter()
        .find(|cell| cell.channel_id == key.0 && cell.mix_id == key.1)
    else {
        return no_op(reply, current);
    };
    let action = BackendAction::SetDuckingGain {
        cell: cell.clone(), // clone: the backend write owns stable route metadata.
        reduction_db,
    };
    controller_job(
        action,
        ControllerRetry::Ducking(key),
        reply,
        current,
        metric_started,
    )
}

/// One loudness write to an existing mix with loudness enabled.
pub(super) fn prepare_loudness_gain(
    mix_id: String,
    gain_db: f64,
    reply: Option<Reply>,
    current: &Arc<Snapshot>,
) -> Prepared {
    let metric_started = Instant::now();
    let Some(mix) = current
        .model
        .mixes
        .iter()
        .find(|mix| mix.id == mix_id && mix.loudness.is_some())
    else {
        return no_op(reply, current);
    };
    let action = BackendAction::SetLoudnessGain {
        mix: mix.clone(), // clone: the backend write owns stable mix metadata.
        gain_db,
    };
    controller_job(
        action,
        ControllerRetry::Loudness(mix_id),
        reply,
        current,
        metric_started,
    )
}

/// A controller write changes no model, profile or setting, so its
/// candidate is the committed snapshot itself, shared rather than copied;
/// completion therefore finds nothing to commit.
pub(super) fn controller_job(
    action: BackendAction,
    retry: ControllerRetry,
    reply: Option<Reply>,
    current: &Arc<Snapshot>,
    metric_started: Instant,
) -> Prepared {
    Prepared::Job(
        BackendJob::Action {
            action,
            direct: None,
        },
        Box::new(Pending {
            before: Arc::clone(current), // clone: pending retains the pre-mutation snapshot for diffs.
            next: Arc::clone(current), // clone: the unchanged candidate shares the committed image.
            changes: Vec::new(),
            reply,
            failure: AudioError::BackendNotApplied,
            force_revision: false,
            clear_failed: Vec::new(),
            alignment: None,
            commit_before_action: false,
            precommitted: false,
            streams: Vec::new(),
            device_changes: Vec::new(),
            kind: MutationKind::None,
            profile_document: None,
            controller_retry: Some(retry),
            reset_loudness: false,
            force_unity: None,
            fallback_profiles: None,
            previous_muted: None,
            metric_kind: MetricKind::Controller,
            metric_started,
            device_read: None,
        }),
    )
}

pub(super) fn immediate(
    reply: Option<Reply>,
    result: Result<CommitResult, AudioError>,
) -> Prepared {
    Prepared::Immediate(reply, result)
}

pub(super) fn no_op(reply: Option<Reply>, current: &Arc<Snapshot>) -> Prepared {
    no_op_with_previous_muted(reply, current, None)
}

pub(super) fn no_op_with_previous_muted(
    reply: Option<Reply>,
    current: &Arc<Snapshot>,
    previous_muted: Option<bool>,
) -> Prepared {
    immediate(
        reply,
        Ok(CommitResult {
            before: Arc::clone(current), // clone: no-op results share the immutable committed snapshot.
            after: Arc::clone(current), // clone: no-op before and after intentionally share one image.
            changes: Vec::new(),
            device: None,
            alignment: None,
            streams: Vec::new(),
            device_changes: Vec::new(),
            kind: MutationKind::None,
            fallback_profiles: None,
            previous_muted,
        }),
    )
}

pub(super) fn effect_conflict(
    channel_id: &str,
    state: crate::wire::entity::ChainState,
) -> AudioError {
    AudioError::EffectsChanged {
        current_revision: state.revision,
        channel_id: channel_id.to_owned(),
        can_undo: state.can_undo,
        can_redo: state.can_redo,
    }
}

pub(super) fn close_above_open(effects: &[myxstream_mixer::model::EffectConfig]) -> Option<usize> {
    effects.iter().position(|effect| {
        effect.kind == myxstream_mixer::model::EffectKind::NoiseGate
            && effect.parameters.get("closeThresholdDbfs")
                > effect.parameters.get("openThresholdDbfs")
    })
}

pub(super) fn output_owner_changes(
    before: &MixerModel,
    after: &MixerModel,
    devices: &[PublishedDevice],
) -> Vec<DeviceChange> {
    let owner = |model: &MixerModel, name: &str| {
        model
            .mixes
            .iter()
            .find(|mix| {
                mix.outputs
                    .first()
                    .is_some_and(|output| output.node_name == name)
            })
            .map(|mix| mix.id.clone()) // clone: the comparison owns the selected mix id.
    };
    let mut changed = devices
        .iter()
        .filter(|device| owner(before, &device.name) != owner(after, &device.name))
        .collect::<Vec<_>>();
    changed.sort_by_key(|device| {
        before
            .mixes
            .iter()
            .position(|mix| {
                mix.outputs
                    .first()
                    .is_some_and(|output| output.node_name == device.name)
            })
            .map(|index| (0, index))
            .or_else(|| {
                after
                    .mixes
                    .iter()
                    .position(|mix| {
                        mix.outputs
                            .first()
                            .is_some_and(|output| output.node_name == device.name)
                    })
                    .map(|index| (1, index))
            })
            .unwrap_or((2, usize::MAX))
    });
    changed
        .into_iter()
        .map(|device| DeviceChange {
            name: device.name.clone(), // clone: notification payload owns the sink identity.
            description: Some(device.description.clone()), // clone: notification owns display text.
            state: device.state,
            removed: false,
            input: false,
        })
        .collect()
}

pub(super) fn device_membership_changes(
    before: &[PublishedDevice],
    after: &[PublishedDevice],
) -> Vec<DeviceChange> {
    let mut changes = after
        .iter()
        .filter(|device| before.iter().find(|old| old.name == device.name) != Some(*device))
        .map(|device| DeviceChange {
            name: device.name.clone(), // clone: notification payload owns the sink identity.
            description: Some(device.description.clone()), // clone: notification owns display text.
            state: device.state,
            removed: false,
            input: false,
        })
        .collect::<Vec<_>>();
    changes.extend(
        before
            .iter()
            .filter(|old| !after.iter().any(|device| device.name == old.name))
            .map(|old| DeviceChange {
                name: old.name.clone(), // clone: removal notification owns the old sink identity.
                description: Some(old.description.clone()), // clone: removal notification owns old display text.
                state: None,
                removed: true,
                input: false,
            }),
    );
    changes
}

pub(super) fn input_membership_changes(
    before: &[PublishedInput],
    after: &[PublishedInput],
) -> Vec<DeviceChange> {
    let mut changes = after
        .iter()
        .filter(|source| before.iter().find(|old| old.name == source.name) != Some(*source))
        .map(|source| DeviceChange {
            name: source.name.clone(), // clone: notification payload owns the source identity.
            description: Some(source.description.clone()), // clone: notification owns source display text.
            state: None,
            removed: false,
            input: true,
        })
        .collect::<Vec<_>>();
    changes.extend(
        before
            .iter()
            .filter(|old| !after.iter().any(|source| source.name == old.name))
            .map(|old| DeviceChange {
                name: old.name.clone(), // clone: removal notification owns the old source identity.
                description: Some(old.description.clone()), // clone: removal notification owns old display text.
                state: None,
                removed: true,
                input: true,
            }),
    );
    changes
}

/// The managed-host key `{prefix}{id}` when that host is marked failed. No
/// key is built while no host has failed, the usual case.
pub(super) fn failed_host(
    failed_hosts: &BTreeSet<String>,
    prefix: &str,
    id: &str,
) -> Option<String> {
    if failed_hosts.is_empty() {
        return None;
    }
    let key = format!("{prefix}{id}");
    failed_hosts.contains(&key).then_some(key)
}

pub(super) fn apply_checked(
    model: &mut MixerModel,
    operation: Operation,
) -> Result<Vec<Change>, AudioError> {
    // Every externally meaningful precondition is checked by `prepare`.
    // A remaining mixer refusal is therefore a defect, not a free-text RPC
    // mapping. `model` is always `prepare`'s candidate, which
    // every refusal drops, so the in-place form needs no copy of its own.
    let changes = model
        .apply_unguarded(operation)
        .map_err(|_| AudioError::Internal("the mixer model refused a prechecked operation"))?;
    wire::budget::check_model_budgets(model)
        .map_err(wire::budget::BudgetCheckError::mutation_refusal)?;
    Ok(changes)
}

/// Ordinary method edits preserve the live loudness-controller correction.
/// The all-mix 0 dB reset belongs only to profile replacement; a mix
/// is reset explicitly only when its new mode is `off`.
pub(super) fn edit_transition(before: &MixerModel, after: &MixerModel) -> Plan {
    transition_with_loudness_reset(before, after, None)
}

pub(super) fn transition_with_loudness_reset(
    before: &MixerModel,
    after: &MixerModel,
    reset_mix: Option<&str>,
) -> Plan {
    transition_with_loudness(before, after, &BTreeSet::new(), &|mix_id| {
        reset_mix == Some(mix_id)
    })
}

/// The stale-confirmation refusal of a delete confirmed at `expected` when its entity
/// changed after that revision.
pub(super) fn confirm_unchanged(
    last_changed: &HashMap<EntityKey, u64>,
    expected: Option<myxstream_ipc::types::Revision>,
    key: fn(String) -> EntityKey,
    entity: ConfirmedItem,
    id: &str,
) -> Result<(), AudioError> {
    let Some(expected) = expected else {
        return Ok(());
    };
    let current_revision = last_changed.get(&key(id.to_owned())).copied().unwrap_or(0);
    if current_revision > expected.get() {
        return Err(AudioError::ItemChanged {
            current_revision,
            entity,
            id: id.to_owned(),
        });
    }
    Ok(())
}

/// A changed-binding refusal unless the sink resolved before admission is still the mix's
/// physical output.
pub(super) fn check_bound(
    model: &MixerModel,
    mix_id: &str,
    sink: &ResolvedSink,
) -> Result<(), AudioError> {
    let bound = model
        .mixes
        .iter()
        .find(|mix| mix.id == mix_id)
        .and_then(|mix| mix.outputs.first())
        .map(|output| output.node_name.as_str());
    if bound == Some(sink.name.as_str()) {
        Ok(())
    } else {
        Err(binding_changed(mix_id))
    }
}

/// An Output Channel's physical output changed during the operation.
pub(super) fn binding_changed(mix_id: &str) -> AudioError {
    AudioError::OutputBindingChanged {
        target: myxstream_mixer::model::LevelTarget::Output {
            mix_id: mix_id.to_owned(),
        },
    }
}

/// `channel.update`: the ordinary-edit plan, except that a
/// mute-only request writes the mute stage alone (`SetChannelMute`)
/// and the target's stage write precedes its effects.
pub(super) fn channel_update_transition(
    before: &MixerModel,
    after: &MixerModel,
    available_sources: &BTreeSet<String>,
    target: &str,
    mute_only: bool,
) -> Plan {
    channel_update_with_loudness(before, after, available_sources, target, mute_only, &|_| {
        false
    })
}

pub(super) fn effect_transition_action(
    before: &Arc<MixerModel>,
    after: &Arc<MixerModel>,
    channel_id: &str,
    streams: Vec<AppStream>,
    failed_hosts: &BTreeSet<String>,
    clear_failed: &mut Vec<String>,
) -> Result<BackendAction, AudioError> {
    let forward = edit_transition(before, after);
    let reconcile_pins = forward.operations.iter().any(|operation| {
        matches!(
            operation,
            myxstream_mixer::transition::BackendOperation::ApplyChannel(channel)
                if channel.id == channel_id
        )
    });
    if let Some(failed_key) = failed_host(failed_hosts, "strip:", channel_id) {
        if reconcile_pins {
            clear_failed.push(failed_key);
        } else {
            return Err(AudioError::HostFailed {
                entity: FailedHost::Channel,
                id: channel_id.to_owned(),
            });
        }
    }
    Ok(BackendAction::EffectTransition {
        rollback: edit_transition(after, before),
        forward,
        model: Arc::clone(after), // clone: pin reconciliation shares the successful model.
        rollback_model: Arc::clone(before), // clone: rollback pin reconciliation shares the old model.
        streams,
        reconcile_pins,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "the atomic commit updates the actor's disjoint owned state in one place"
)]
pub(super) fn commit_pending(
    pending: &mut Pending,
    current: &mut Arc<Snapshot>,
    state_tx: &watch::Sender<Arc<Snapshot>>,
    last_changed: &mut Arc<HashMap<EntityKey, u64>>,
    persistence: Option<&persist::Handle>,
    commit_sink: &watch::Receiver<Option<Arc<dyn CommitSink>>>,
    profile_document: &mut Arc<ProfilesDocument>,
    ducking: &mut DuckingController,
    loudness: &mut LoudnessController,
    started_at: Instant,
    device: Option<DeviceObservation>,
) -> Result<CommitResult, AudioError> {
    let Some(revision) = current.revision.checked_add(1) else {
        return Err(AudioError::RevisionExhausted);
    };
    let next = Arc::make_mut(&mut pending.next);
    next.revision = revision;
    // Every commit remembers what it sees of the connected hidden
    // devices.
    next.refresh_hidden_seen();
    update_changed(last_changed, current, &pending.next);
    if let Some(document) = pending.profile_document.take() {
        *profile_document = Arc::new(document);
    }
    let now = engine_seconds(started_at);
    ducking.sync(&pending.next.model.cells, now);
    loudness.sync(&pending.next.model.mixes, now);
    if pending.reset_loudness {
        loudness.reset_all(now);
    }
    if let Some(mix_id) = &pending.force_unity {
        loudness.force_unity(mix_id);
    }
    let after = Arc::clone(&pending.next); // clone: pending, the actor and readers share the committed image.
    *current = Arc::clone(&after); // clone: actor and result share one committed immutable image.
    state_tx.send_replace(Arc::clone(&after)); // clone: readers receive the committed image before notifications.
    if let Some(persistence) = persistence
        && pending.controller_retry.is_none()
    {
        persistence.publish(Arc::clone(&after)); // clone: persistence observes every data commit asynchronously.
    }
    let previous_muted = pending.previous_muted.or_else(|| {
        device
            .as_ref()
            .map(|observation| observation.previous.muted)
    });
    let result = CommitResult {
        before: Arc::clone(&pending.before), // clone: pending retains its reply image through backend completion.
        after,
        // A precommitted edit takes these back for its reply
        // (`Pending::restore_published`); otherwise this result is the reply.
        changes: std::mem::take(&mut pending.changes),
        device,
        alignment: pending.alignment.take(),
        streams: std::mem::take(&mut pending.streams),
        device_changes: std::mem::take(&mut pending.device_changes),
        kind: std::mem::take(&mut pending.kind),
        fallback_profiles: pending.fallback_profiles.take(),
        previous_muted,
    };
    if let Some(sink) = commit_sink_now(commit_sink) {
        if let MutationKind::StoreRestore(event) = &result.kind {
            sink.store_changed(event, result.after.revision);
        }
        sink.publish(&result);
        sink.publish_controls(&result);
    }
    Ok(result)
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the completion transition updates the actor's disjoint owned state"
)]
pub(super) fn finish_job(
    mut pending: Pending,
    completed: BackendDone,
    current: &mut Arc<Snapshot>,
    state_tx: &watch::Sender<Arc<Snapshot>>,
    last_changed: &mut Arc<HashMap<EntityKey, u64>>,
    host_exits: &mut HashMap<String, Instant>,
    failed_hosts: &mut Arc<BTreeSet<String>>,
    persistence: Option<&persist::Handle>,
    commit_sink: &watch::Receiver<Option<Arc<dyn CommitSink>>>,
    profile_document: &mut Arc<ProfilesDocument>,
    ducking: &mut DuckingController,
    loudness: &mut LoudnessController,
    started_at: Instant,
    persistence_status: &watch::Sender<Option<Persistence>>,
    device_epoch: &mut u64,
) {
    match completed.result {
        Err(error) => {
            tracing::warn!(?error, "audio backend mutation failed");
            if pending.reset_loudness && !matches!(&error, ActionError::Restore(_)) {
                loudness.reset_all(engine_seconds(started_at));
            }
            if let Some(retry) = &pending.controller_retry {
                match retry {
                    ControllerRetry::Ducking(key) => ducking.retry(key),
                    ControllerRetry::Loudness(mix_id) => loudness.retry(mix_id),
                }
            }
            let failure = match error {
                ActionError::OutputVolumeUnconfirmed => match pending.failure {
                    AudioError::OutputVolumeUnavailable { target } => {
                        AudioError::OutputVolumeUnconfirmed { target }
                    }
                    failure => failure,
                },
                ActionError::OutputBindingChanged => match pending.failure {
                    AudioError::OutputVolumeUnavailable { target } => {
                        AudioError::OutputBindingChanged { target }
                    }
                    failure => failure,
                },
                ActionError::Backend(_) | ActionError::MixTransition { rolled_back: true } => {
                    pending.failure
                }
                ActionError::Alignment { rolled_back } => {
                    AudioError::AlignmentFailed { rolled_back }
                }
                ActionError::Profile { rolled_back } => {
                    AudioError::ProfileNotApplied { rolled_back }
                }
                ActionError::MixTransition { rolled_back: false } => {
                    AudioError::Internal("output-processing rollback failed")
                }
                ActionError::Restore(error) => error,
                ActionError::RestoreApply { rolled_back, event } => {
                    if let Err(error) = publish_store_event(
                        &event,
                        current,
                        state_tx,
                        persistence_status,
                        commit_sink,
                    ) {
                        error
                    } else {
                        AudioError::RestoredStoreNotApplied {
                            store: event.store,
                            rolled_back,
                        }
                    }
                }
            };
            if let Some(reply) = pending.reply {
                let _ignored = reply.send(Err(failure));
            }
        }
        Ok(mut output) => {
            if output.device.is_some() {
                *device_epoch = device_epoch.saturating_add(1);
            }
            if let Some(restored) = output.restored.take() {
                match restored.data {
                    persist::RestoredData::Mixer(_) => {
                        let Some(wholesale) = output.wholesale.take() else {
                            if let Some(reply) = pending.reply {
                                let _ignored = reply.send(Err(AudioError::Internal(
                                    "mixer restore completed without its runtime transition",
                                )));
                            }
                            return;
                        };
                        let next = Arc::make_mut(&mut pending.next);
                        next.model = wholesale.model;
                        let Some(revision) = current.revision.checked_add(1) else {
                            if let Some(reply) = pending.reply {
                                let _ignored = reply.send(Err(AudioError::RevisionExhausted));
                            }
                            return;
                        };
                        Arc::make_mut(&mut next.effect_histories)
                            .reset_to_model(&next.model, revision.get());
                        next.observed_streams = Arc::new(wholesale.stream_rows);
                        pending.streams = wholesale.streams;
                        pending.device_changes = wholesale.device_changes;
                    }
                    persist::RestoredData::Profiles(profiles) => {
                        Arc::make_mut(&mut pending.next).profiles = profiles;
                    }
                    persist::RestoredData::Settings(audio, bar, hidden) => {
                        let next = Arc::make_mut(&mut pending.next);
                        next.audio = audio;
                        next.bar = bar;
                        next.set_hidden_entries(&hidden);
                    }
                }
                let event = persist::StoreEvent {
                    store: restored.store,
                    path: restored.path,
                    health: wire::state::StoreHealth::Armed,
                };
                update_persistence_status(persistence_status, &event);
                pending.kind = MutationKind::StoreRestore(event);
            }
            let device = output.device;
            for key in &pending.clear_failed {
                if failed_hosts.contains(key) {
                    Arc::make_mut(failed_hosts).remove(key);
                }
                host_exits.remove(key);
            }
            if pending.precommitted {
                if let Some(reply) = pending.reply {
                    let previous_muted = pending.previous_muted.or_else(|| {
                        device
                            .as_ref()
                            .map(|observation| observation.previous.muted)
                    });
                    let _ignored = reply.send(Ok(CommitResult {
                        before: pending.before,
                        after: Arc::clone(current), // clone: precommitted replies share actor state.
                        changes: pending.changes,
                        device,
                        alignment: pending.alignment,
                        streams: pending.streams,
                        device_changes: pending.device_changes,
                        kind: pending.kind,
                        fallback_profiles: pending.fallback_profiles,
                        previous_muted,
                    }));
                }
                return;
            }
            if let Some(observed) = &device {
                let next = Arc::make_mut(&mut pending.next);
                if let Some(cached) = next
                    .observed_devices
                    .iter_mut()
                    .find(|cached| cached.name == observed.name)
                {
                    cached.id = observed.id;
                    cached.state = Some(observed.state);
                    cached.description.clone_from(&observed.description);
                } else {
                    next.observed_devices.push(PublishedDevice {
                        id: observed.id,
                        name: observed.name.clone(), // clone: the committed cache owns the backend observation.
                        description: observed.description.clone(), // clone: as above.
                        state: Some(observed.state),
                    });
                    next.observed_devices
                        .sort_by(|left, right| left.name.cmp(&right.name));
                }
            }
            let device_changed = device
                .as_ref()
                .is_some_and(|observed| observed.previous != observed.state);
            pending.force_revision |= device_changed;
            let changed = models_differ(&pending.next.model, &current.model)
                || profiles_differ(&pending.next.profiles, &current.profiles)
                || pending.next.audio != current.audio
                || pending.next.bar != current.bar
                || pending.next.hidden_devices != current.hidden_devices
                || pending.force_revision;
            if changed {
                let committed = match commit_pending(
                    &mut pending,
                    current,
                    state_tx,
                    last_changed,
                    persistence,
                    commit_sink,
                    profile_document,
                    ducking,
                    loudness,
                    started_at,
                    device,
                ) {
                    Ok(result) => result,
                    Err(error) => {
                        if let Some(reply) = pending.reply {
                            let _ignored = reply.send(Err(error));
                        }
                        return;
                    }
                };
                if let Some(reply) = pending.reply {
                    let _ignored = reply.send(Ok(committed));
                }
            } else if let Some(reply) = pending.reply {
                let previous_muted = pending.previous_muted.or_else(|| {
                    device
                        .as_ref()
                        .map(|observation| observation.previous.muted)
                });
                let _ignored = reply.send(Ok(CommitResult {
                    before: pending.before,
                    after: Arc::clone(current), // clone: backend-only success returns current immutable state.
                    changes: pending.changes,
                    device,
                    alignment: pending.alignment,
                    streams: pending.streams,
                    device_changes: pending.device_changes,
                    kind: pending.kind,
                    fallback_profiles: pending.fallback_profiles,
                    previous_muted,
                }));
            }
        }
    }
}

pub(super) fn update_changed(
    changed: &mut Arc<HashMap<EntityKey, u64>>,
    before: &Snapshot,
    after: &Snapshot,
) {
    let revision = after.revision.get();
    if !Arc::ptr_eq(&before.model, &after.model) {
        update_model_changed(changed, &before.model, &after.model, revision);
    }
    if profiles_need_scan(&before.profiles, &after.profiles) {
        for item in &after.profiles.profiles {
            let content_changed = before
                .profiles
                .profiles
                .iter()
                .find(|old| old.id == item.id)
                != Some(item);
            let active_changed = (before.profiles.active_profile_id.as_deref()
                == Some(item.id.as_str()))
                != (after.profiles.active_profile_id.as_deref() == Some(item.id.as_str()));
            if content_changed || active_changed {
                Arc::make_mut(changed).insert(EntityKey::Profile(item.id.clone()), revision); // clone: delete confirmation owns the profile key.
            }
        }
        for old in &before.profiles.profiles {
            if !after.profiles.profiles.iter().any(|item| item.id == old.id) {
                Arc::make_mut(changed).remove(&EntityKey::Profile(old.id.clone())); // clone: the lookup key holds the removed profile id.
            }
        }
    }
}

fn update_model_changed(
    changed: &mut Arc<HashMap<EntityKey, u64>>,
    before: &MixerModel,
    after: &MixerModel,
    revision: u64,
) {
    for item in &after.channels {
        if before.channels.iter().find(|old| old.id == item.id) != Some(item) {
            Arc::make_mut(changed).insert(EntityKey::Channel(item.id.clone()), revision); // clone: revision history owns entity keys.
        }
    }
    for item in &after.mixes {
        if before.mixes.iter().find(|old| old.id == item.id) != Some(item) {
            Arc::make_mut(changed).insert(EntityKey::Mix(item.id.clone()), revision); // clone: revision history owns entity keys.
        }
    }
    // A route added, changed or removed changes both of its
    // ends and its ducking trigger, before and after the edit.
    let mut touch = |cell: &myxstream_mixer::model::Cell| {
        let changed = Arc::make_mut(changed);
        changed.insert(EntityKey::Channel(cell.channel_id.clone()), revision); // clone: related-entity history owns the channel key.
        changed.insert(EntityKey::Mix(cell.mix_id.clone()), revision); // clone: related-entity history owns the mix key.
        if let Some(ducking) = &cell.ducking {
            changed.insert(
                EntityKey::Channel(ducking.trigger_channel_id.clone()), // clone: related-entity history owns the trigger key.
                revision,
            );
        }
    };
    let same_route = |left: &myxstream_mixer::model::Cell, right: &myxstream_mixer::model::Cell| {
        left.channel_id == right.channel_id && left.mix_id == right.mix_id
    };
    for item in &after.cells {
        let old = before.cells.iter().find(|old| same_route(old, item));
        if old != Some(item) {
            touch(item);
            if let Some(old) = old {
                touch(old);
            }
        }
    }
    for old in &before.cells {
        if !after.cells.iter().any(|item| same_route(old, item)) {
            touch(old);
        }
    }
    // Removed routes may also touch ids removed by the same commit.
    for old in &before.channels {
        if !after.channels.iter().any(|item| item.id == old.id) {
            Arc::make_mut(changed).remove(&EntityKey::Channel(old.id.clone())); // clone: the lookup key holds the removed channel id.
        }
    }
    for old in &before.mixes {
        if !after.mixes.iter().any(|item| item.id == old.id) {
            Arc::make_mut(changed).remove(&EntityKey::Mix(old.id.clone())); // clone: the lookup key holds the removed mix id.
        }
    }
}

pub(super) fn reapply_for(model: &MixerModel, key: &str) -> Option<Reapply> {
    match managed_host(key)? {
        ManagedHost::Channel(id) => {
            let channel = model.channels.iter().find(|item| item.id == id)?.to_owned();
            let cells = model
                .cells
                .iter()
                .filter(|item| item.channel_id == id)
                .cloned()
                .collect();
            Some(Reapply::Channel(channel, cells))
        }
        ManagedHost::Mix(id) => {
            let mix = model.mixes.iter().find(|item| item.id == id)?.to_owned();
            let cells = model
                .cells
                .iter()
                .filter(|item| item.mix_id == id)
                .cloned()
                .collect();
            Some(Reapply::Mix(mix, cells))
        }
        ManagedHost::Source(id) => model
            .channels
            .iter()
            .find(|item| item.id == id)
            .cloned()
            .map(Reapply::Source),
        ManagedHost::Output(id) => model
            .mixes
            .iter()
            .find(|item| item.id == id)
            .cloned()
            .map(Reapply::Output),
        ManagedHost::Cell { channel_id, mix_id } => model
            .cells
            .iter()
            .find(|item| item.channel_id == channel_id && item.mix_id == mix_id)
            .cloned()
            .map(Reapply::Cell),
    }
}

/// Records the unexpected exit itself (not the later reapply outcome).
/// Returns `true` for the second exit in the failure window.
pub(super) fn record_host_exit(
    key: &str,
    exits: &mut HashMap<String, Instant>,
    failed: &mut Arc<BTreeSet<String>>,
) -> bool {
    let now = Instant::now();
    let repeated = exits
        .get(key)
        .is_some_and(|previous| now.duration_since(*previous) <= HOST_FAILURE_WINDOW);
    if repeated {
        Arc::make_mut(failed).insert(key.to_owned());
    }
    exits.insert(key.to_owned(), now);
    repeated
}
