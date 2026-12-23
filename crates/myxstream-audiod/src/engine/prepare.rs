//! Mutation preparation and validation.

use super::{
    ADOPTION_UNITY_TOLERANCE, Arc, AudioError, BTreeSet, BackendAction, BackendJob, Change,
    Command, CommitResult, ConfirmedItem, ControlTarget, DeviceChange, DeviceState, Edit,
    EntityKey, FailedHost, HashMap, HistoryDirection, Instant, MetricKind, MixerModel,
    MutationKind, Operation, OutputTarget, Pending, PinIndex, Plan, Prepared, ProfilesDocument,
    PublishedDevice, Reapply, Snapshot, SourceObservation, Store, accurate_sum,
    adopted_channel_volume, apply_checked, binding_changed, canonical_stream_rows,
    channel_input_node, channel_update_transition, check_bound, close_above_open,
    confirm_unchanged, device_membership_changes, edit_transition, effect_conflict,
    effect_transition_action, failed_host, immediate, input_membership_changes, least_used_colour,
    least_used_swatch, models_differ, mute_unavailable, no_op, no_op_with_previous_muted,
    output_owner_changes, persist, prepare_ducking_gain, prepare_loudness_gain, profile_transition,
    profiles_differ, reapply_for, sort_stream_rows, transition_with_loudness_reset, visible_names,
    visible_sinks, volume_unavailable, wholesale, wire,
};

#[expect(
    clippy::too_many_lines,
    reason = "the exhaustive slot admission table keeps every precondition before model apply"
)]
pub(super) fn prepare(
    command: Command,
    current: &Arc<Snapshot>,
    last_changed: &HashMap<EntityKey, u64>,
    failed_hosts: &BTreeSet<String>,
    profile_document: &ProfilesDocument,
) -> Prepared {
    // Controller writes are prepared here, before the candidate snapshot
    // below is copied; no controller edit reaches the code after this match.
    let command = match command.edit {
        Edit::SetDuckingGain(key, reduction_db) => {
            return prepare_ducking_gain(key, reduction_db, command.reply, current);
        }
        Edit::SetLoudnessGain(mix_id, gain_db) => {
            return prepare_loudness_gain(mix_id, gain_db, command.reply, current);
        }
        edit => Command {
            edit,
            reply: command.reply,
        },
    };
    let metric_kind = match &command.edit {
        Edit::ReconcilePins(_) => MetricKind::PinReconcile,
        Edit::ReapplyHost(_) => MetricKind::HostReapply,
        _ => MetricKind::Mutation,
    };
    let metric_started = Instant::now();
    let reply = command.reply;
    let mut next = (**current).clone(); // clone: admission mutates an isolated candidate until commit.
    let mut changes = Vec::new();
    let mut failure = AudioError::BackendNotApplied;
    let mut force_revision = false;
    let mut host_key = None;
    let mut clear_failed = Vec::new();
    let mut alignment = None;
    let mut commit_before_action = true;
    let mut streams = Vec::new();
    let mut device_changes = Vec::new();
    let mut kind = MutationKind::None;
    let mut next_profile_document = None;
    let mut reset_loudness = false;
    let mut force_unity = None;
    let mut fallback_profiles = None;
    let mut previous_muted = None;
    // `?` for an admission step: an `Err` answers the request at once.
    macro_rules! try_admit {
        ($result:expr) => {
            match $result {
                Ok(value) => value,
                Err(error) => return immediate(reply, Err(error)),
            }
        };
    }
    let action = match command.edit {
        #[cfg(test)]
        Edit::BlockPreparation { entered, release } => {
            entered.wait();
            release.wait();
            BackendAction::Plan(Plan::default())
        }
        Edit::AddChannel(params, observed_streams) => {
            kind = MutationKind::ChannelAdd;
            streams = observed_streams;
            if next
                .model
                .channels
                .iter()
                .any(|item| item.id == params.id.as_str())
            {
                return immediate(
                    reply,
                    Err(AudioError::ChannelExists {
                        id: params.id.as_str().to_owned(),
                    }),
                );
            }
            if next.model.channels.len() >= 16 {
                return immediate(reply, Err(AudioError::TooManyChannels));
            }
            let tie = usize::try_from(next.revision.get()).unwrap_or(0);
            let colour = least_used_colour(&next.model.channels, tie);
            let operation = Operation::AddChannel(wire::request::new_channel(&params, colour));
            changes = try_admit!(apply_checked(Arc::make_mut(&mut next.model), operation));
            move_written_pins(Arc::make_mut(&mut next.model), params.id.as_str());
            let Some(revision) = current.revision.checked_add(1) else {
                return immediate(reply, Err(AudioError::RevisionExhausted));
            };
            if let Some(channel) = next
                .model
                .channels
                .iter()
                .find(|channel| channel.id == params.id.as_str())
            {
                Arc::make_mut(&mut next.effect_histories).insert(
                    &channel.id,
                    &channel.effects,
                    revision.get(),
                );
            }
            BackendAction::PlanAndPins {
                plan: edit_transition(&current.model, &next.model),
                model: Arc::clone(&next.model), // clone: pin reconcile uses the committed model after the plan.
                streams: streams.clone(), // clone: notifications retain the same observation set.
                pins_first: false,
                invalidate: false,
            }
        }
        Edit::UpdateChannel(params, source_observation, observed_streams) => {
            kind = MutationKind::ChannelUpdate;
            streams = observed_streams;
            let id = params.id.as_str();
            let Some(before) = next.model.channels.iter().find(|item| item.id == id) else {
                return immediate(reply, Err(AudioError::NoSuchChannel { id: id.to_owned() }));
            };
            let before_channel = before.clone(); // clone: pin/source sequencing compares the admitted before image.
            let mute_only = wire::request::channel_update_is_mute_only(&params);
            let after = wire::request::updated_channel(before, &params);
            // The System channel holds no pins.
            if after.id == "system" && !after.pins.is_empty() {
                return immediate(reply, Err(AudioError::SystemHoldsNoPins));
            }
            if !after.source_node.is_empty() && !after.pins.is_empty() {
                return immediate(reply, Err(AudioError::SourceAndPins));
            }
            let available = match source_observation {
                SourceObservation::Unavailable if !after.source_node.is_empty() => {
                    return immediate(reply, Err(AudioError::SourceDiscoveryUnavailable));
                }
                SourceObservation::NotRequested | SourceObservation::Unavailable => BTreeSet::new(),
                SourceObservation::Names(mut names) => {
                    // A hidden source is not a current source.
                    names.retain(|name| !next.is_hidden(name));
                    if !after.source_node.is_empty() && !names.contains(&after.source_node) {
                        return immediate(
                            reply,
                            Err(AudioError::NoSuchInputSource {
                                name: after.source_node,
                            }),
                        );
                    }
                    names
                }
            };
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::SetChannel(after)
            ));
            if params.pins.is_some() {
                move_written_pins(Arc::make_mut(&mut next.model), id);
            }
            let plan =
                channel_update_transition(&current.model, &next.model, &available, id, mute_only);
            if let Some(failed_key) = failed_host(failed_hosts, "strip:", id) {
                if plan.operations.iter().any(|operation| {
                    matches!(operation, myxstream_mixer::transition::BackendOperation::ApplyChannel(channel) if channel.id == id)
                }) {
                    clear_failed.push(failed_key);
                } else {
                    return immediate(
                        reply,
                        Err(AudioError::HostFailed {
                            entity: FailedHost::Channel,
                            id: id.to_owned(),
                        }),
                    );
                }
            }
            let pins_first = !before_channel.pins.is_empty()
                && next
                    .model
                    .channels
                    .iter()
                    .find(|channel| channel.id == id)
                    .is_some_and(|channel| {
                        channel.pins.is_empty() && !channel.source_node.is_empty()
                    });
            BackendAction::PlanAndPins {
                plan,
                model: Arc::clone(&next.model), // clone: pin reconcile uses the committed model around the source transition.
                streams: streams.clone(),       // clone: notifications retain the observed streams.
                pins_first,
                invalidate: false,
            }
        }
        Edit::RemoveChannel(params, observed_streams) => {
            kind = MutationKind::ChannelRemove;
            streams = observed_streams;
            let id = params.id.as_str();
            if !next.model.channels.iter().any(|item| item.id == id) {
                return immediate(reply, Err(AudioError::NoSuchChannel { id: id.to_owned() }));
            }
            if id == "system" {
                return immediate(reply, Err(AudioError::SystemChannelRemoval));
            }
            try_admit!(confirm_unchanged(
                last_changed,
                params.expected_revision,
                EntityKey::Channel,
                ConfirmedItem::Channel,
                id
            ));
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::RemoveChannel { id: id.to_owned() },
            ));
            Arc::make_mut(&mut next.effect_histories).discard(id);
            BackendAction::PlanAndPins {
                plan: edit_transition(&current.model, &next.model),
                model: Arc::clone(&next.model), // clone: reconcile observes the post-removal channels.
                streams: streams.clone(),       // clone: notifications retain the observed streams.
                pins_first: false,
                invalidate: false,
            }
        }
        Edit::CreateMix(params) => {
            kind = MutationKind::MixCreate;
            if next
                .model
                .mixes
                .iter()
                .any(|item| item.id == params.id.as_str())
            {
                return immediate(
                    reply,
                    Err(AudioError::MixExists {
                        id: params.id.as_str().to_owned(),
                    }),
                );
            }
            if next.model.mixes.len() >= 16 {
                return immediate(reply, Err(AudioError::TooManyMixes));
            }
            let tie = usize::try_from(next.revision.get()).unwrap_or(0);
            let colour =
                least_used_swatch(next.model.mixes.iter().map(|mix| mix.colour.as_str()), tie);
            let value = wire::request::new_mix(&params, colour);
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::AddMix(value)
            ));
            BackendAction::Plan(edit_transition(&current.model, &next.model))
        }
        Edit::UpdateMix(params) => {
            kind = MutationKind::MixUpdate {
                target: params.id.as_str().to_owned(),
            };
            let id = params.id.as_str();
            let Some(before) = next.model.mixes.iter().find(|item| item.id == id) else {
                return immediate(reply, Err(AudioError::NoSuchMix { id: id.to_owned() }));
            };
            let after = wire::request::updated_mix(before, &params);
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::SetMix {
                    mix: after,
                    virtual_name_sent: params.virtual_name.is_some(),
                },
            ));
            let plan = edit_transition(&current.model, &next.model);
            if let Some(failed_key) = failed_host(failed_hosts, "mix:", id) {
                if plan.operations.iter().any(|operation| {
                    matches!(operation, myxstream_mixer::transition::BackendOperation::ApplyMix(mix) if mix.id == id)
                }) {
                    clear_failed.push(failed_key);
                } else {
                    return immediate(
                        reply,
                        Err(AudioError::HostFailed {
                            entity: FailedHost::Mix,
                            id: id.to_owned(),
                        }),
                    );
                }
            }
            BackendAction::Plan(plan)
        }
        Edit::RemoveMix(params) => {
            kind = MutationKind::MixRemove;
            let id = params.id.as_str();
            if !next.model.mixes.iter().any(|item| item.id == id) {
                return immediate(reply, Err(AudioError::NoSuchMix { id: id.to_owned() }));
            }
            if next.model.mixes.len() <= 1 {
                return immediate(reply, Err(AudioError::LastMix));
            }
            try_admit!(confirm_unchanged(
                last_changed,
                params.expected_revision,
                EntityKey::Mix,
                ConfirmedItem::Mix,
                id
            ));
            if let Some(output) = next
                .model
                .mixes
                .iter()
                .find(|mix| mix.id == id)
                .and_then(|mix| mix.outputs.first())
            {
                let sink = current
                    .observed_devices
                    .iter()
                    .find(|sink| sink.name == output.node_name);
                device_changes.push(DeviceChange {
                    name: output.node_name.clone(), // clone: the notification outlives the removed mix.
                    description: sink.map(|sink| sink.description.clone()), // clone: notification owns discovery text.
                    state: sink.and_then(|sink| sink.state),
                    removed: false,
                    input: false,
                });
            }
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::RemoveMix { id: id.to_owned() },
            ));
            BackendAction::Plan(edit_transition(&current.model, &next.model))
        }
        Edit::SetOutput(params, sinks, observed_streams, baseline_devices) => {
            kind = MutationKind::MixSetOutput;
            streams = observed_streams;
            // Sink discovery is authoritative for membership and identity,
            // but not for device state: the latter comes only from the
            // bounded WirePlumber read and remains null on failure. A device
            // observation committed while discovery was running is newer and
            // must not be replaced by this older membership image.
            if current.observed_devices == baseline_devices {
                next.observed_devices = sinks
                    .iter()
                    .map(|sink| PublishedDevice {
                        id: sink.id,
                        name: sink.name.clone(), // clone: the cache owns discovered sink identity.
                        description: sink.description.clone(), // clone: the cache owns discovery text.
                        state: current
                            .observed_devices
                            .iter()
                            .find(|device| device.name == sink.name)
                            .and_then(|device| device.state),
                    })
                    .collect();
                next.observed_devices
                    .sort_by(|left, right| left.name.cmp(&right.name));
                device_changes.extend(device_membership_changes(
                    &current.observed_devices,
                    &next.observed_devices,
                ));
            }
            let id = params.mix_id.as_str();
            let Some(before) = next.model.mixes.iter().find(|item| item.id == id) else {
                return immediate(reply, Err(AudioError::NoSuchMix { id: id.to_owned() }));
            };
            let output = if let Some(device) = params.device {
                if next.is_hidden(device.as_str())
                    || !sinks.iter().any(|sink| sink.name == device.as_str())
                {
                    return immediate(
                        reply,
                        Err(AudioError::NoSuchOutputDevice {
                            name: device.as_str().to_owned(),
                        }),
                    );
                }
                if let Some(owner) = next.model.mixes.iter().find(|item| {
                    item.id != id
                        && item
                            .outputs
                            .first()
                            .is_some_and(|output| output.node_name == device.as_str())
                }) {
                    return immediate(
                        reply,
                        Err(AudioError::OutputTaken {
                            name: device.as_str().to_owned(),
                            owner: owner.id.clone(), // clone: the refusal owns its stable wire-safe id.
                        }),
                    );
                }
                let mut output = OutputTarget::new(device.as_str());
                output.delay_ms = 0;
                Some(output)
            } else {
                None
            };
            if before.outputs.first().map(|item| item.node_name.as_str())
                == output.as_ref().map(|item| item.node_name.as_str())
            {
                if device_changes.is_empty() {
                    return no_op(reply, current);
                }
                kind = MutationKind::DevicesChanged;
                force_revision = true;
                BackendAction::Plan(Plan::default())
            } else {
                changes = try_admit!(apply_checked(
                    Arc::make_mut(&mut next.model),
                    Operation::SetMixOutput {
                        mix_id: id.to_owned(),
                        output,
                    },
                ));
                for change in
                    output_owner_changes(&current.model, &next.model, &next.observed_devices)
                {
                    if let Some(existing) = device_changes
                        .iter_mut()
                        .find(|existing| existing.name == change.name && !existing.input)
                    {
                        *existing = change;
                    } else {
                        device_changes.push(change);
                    }
                }
                BackendAction::PlanAndPins {
                    plan: edit_transition(&current.model, &next.model),
                    model: Arc::clone(&next.model), // clone: invalidated placements use the committed binding.
                    streams: streams.clone(), // clone: notification retains the streams whose placement is invalidated.
                    pins_first: false,
                    invalidate: true,
                }
            }
        }
        Edit::SetOutputDelay(params) => {
            kind = MutationKind::MixSetOutputDelay;
            let id = params.mix_id.as_str();
            let Some(mix) = next.model.mixes.iter().find(|item| item.id == id) else {
                return immediate(reply, Err(AudioError::NoSuchMix { id: id.to_owned() }));
            };
            if mix.outputs.is_empty() {
                return immediate(
                    reply,
                    Err(AudioError::NoPhysicalOutput {
                        mix_id: id.to_owned(),
                    }),
                );
            }
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::SetMixOutputDelay {
                    mix_id: id.to_owned(),
                    delay_ms: f64::from(i32::try_from(params.delay_ms.get()).unwrap_or(0)),
                },
            ));
            BackendAction::Plan(edit_transition(&current.model, &next.model))
        }
        Edit::SetOutputVolume(params, sink) => {
            if !next
                .model
                .mixes
                .iter()
                .any(|item| item.id == params.mix_id.as_str())
            {
                return immediate(
                    reply,
                    Err(AudioError::NoSuchMix {
                        id: params.mix_id.as_str().to_owned(),
                    }),
                );
            }
            try_admit!(check_bound(&next.model, params.mix_id.as_str(), &sink));
            kind = MutationKind::DeviceWrite;
            commit_before_action = false;
            failure = volume_unavailable(params.mix_id.as_str());
            BackendAction::SetDeviceVolume {
                sink,
                volume: params.volume.get(),
                unchanged_is_noop: false,
            }
        }
        Edit::SetOutputMuted(params, Some(sink)) => {
            try_admit!(check_bound(&next.model, params.mix_id.as_str(), &sink));
            kind = MutationKind::DeviceWrite;
            commit_before_action = false;
            failure = mute_unavailable(params.mix_id.as_str());
            BackendAction::SetDeviceMute {
                sink,
                muted: params.muted,
            }
        }
        Edit::SetOutputMuted(params, None) => {
            kind = MutationKind::MixSetOutputMuted;
            let id = params.mix_id.as_str();
            let Some(before) = next.model.mixes.iter().find(|item| item.id == id) else {
                return immediate(reply, Err(AudioError::NoSuchMix { id: id.to_owned() }));
            };
            if !before.outputs.is_empty() {
                return immediate(reply, Err(binding_changed(id)));
            }
            let mut after = before.to_owned();
            after.muted = params.muted;
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::SetMix {
                    mix: after,
                    virtual_name_sent: false,
                },
            ));
            BackendAction::Plan(edit_transition(&current.model, &next.model))
        }
        Edit::SetLimiter(params) => {
            kind = MutationKind::MixSetLimiter;
            commit_before_action = false;
            let id = params.mix_id.as_str();
            let Some(before) = next.model.mixes.iter().find(|mix| mix.id == id) else {
                return immediate(reply, Err(AudioError::NoSuchMix { id: id.to_owned() }));
            };
            let limiter = wire::request::limiter(params.limiter.as_ref());
            if before
                .loudness
                .as_ref()
                .is_some_and(|value| value.mode != myxstream_mixer::model::LoudnessMode::Off)
                && limiter.as_ref().is_none_or(|value| !value.enabled)
            {
                return immediate(reply, Err(AudioError::LoudnessNeedsLimiter));
            }
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::SetLimiter {
                    mix_id: id.to_owned(),
                    limiter,
                },
            ));
            failure = AudioError::OutputProcessingNotApplied {
                mix_id: id.to_owned(),
            };
            BackendAction::MixTransition {
                forward: edit_transition(&current.model, &next.model),
                rollback: edit_transition(&next.model, &current.model),
            }
        }
        Edit::SetLoudness(params) => {
            kind = MutationKind::MixSetLoudness;
            commit_before_action = false;
            let id = params.mix_id.as_str();
            if !next.model.mixes.iter().any(|mix| mix.id == id) {
                return immediate(reply, Err(AudioError::NoSuchMix { id: id.to_owned() }));
            }
            let loudness = params.loudness.as_ref().map(wire::request::loudness);
            let off = loudness
                .as_ref()
                .is_none_or(|value| value.mode == myxstream_mixer::model::LoudnessMode::Off);
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::SetLoudness {
                    mix_id: id.to_owned(),
                    loudness,
                },
            ));
            if off {
                force_unity = Some(id.to_owned());
            }
            failure = AudioError::OutputProcessingNotApplied {
                mix_id: id.to_owned(),
            };
            BackendAction::MixTransition {
                forward: transition_with_loudness_reset(
                    &current.model,
                    &next.model,
                    off.then_some(id),
                ),
                rollback: transition_with_loudness_reset(&next.model, &current.model, None),
            }
        }
        Edit::AlignOutputs(observation) => {
            kind = MutationKind::AlignOutputs;
            commit_before_action = false;
            let admitted_bindings = next
                .model
                .mixes
                .iter()
                .filter_map(|mix| {
                    mix.outputs
                        .first()
                        // clone: the pre-slot binding image owns both IDs for later equality checks.
                        .map(|output| (mix.id.clone(), output.node_name.clone()))
                })
                .collect::<HashMap<_, _>>();
            if admitted_bindings != observation.bindings {
                let mut names = admitted_bindings
                    .values()
                    .filter(|name| !observation.bindings.values().any(|old| old == *name))
                    .cloned()
                    .collect::<Vec<_>>();
                if names.is_empty() {
                    names.extend(admitted_bindings.values().cloned());
                }
                names.sort();
                names.dedup();
                return if admitted_bindings.values().collect::<BTreeSet<_>>().len() < 2 {
                    immediate(reply, Err(AudioError::AlignNeedsTwoOutputs))
                } else {
                    immediate(reply, Err(AudioError::LatencyUnreported { names }))
                };
            }
            let before = Arc::clone(&next.model); // clone: rollback needs the exact pre-alignment model.
            for (mix_id, delay_ms) in &observation.delays {
                changes.append(&mut try_admit!(apply_checked(
                    Arc::make_mut(&mut next.model),
                    Operation::SetMixOutputDelay {
                        mix_id: mix_id.clone(), // clone: each model operation owns its target id.
                        delay_ms: f64::from(i32::try_from(*delay_ms).unwrap_or(0)),
                    },
                )));
            }
            let alignment_changes = before
                .mixes
                .iter()
                .filter_map(|old| {
                    let new = next.model.mixes.iter().find(|mix| mix.id == old.id)?;
                    (old.outputs != new.outputs).then(|| (old.clone(), new.clone())) // clone: alignment owns both rollback and target values.
                })
                .collect();
            alignment = Some(observation);
            failure = AudioError::AlignmentFailed { rolled_back: false };
            BackendAction::Align {
                changes: alignment_changes,
            }
        }
        Edit::SetRoute(params) => {
            kind = MutationKind::RouteSet;
            let channel_id = params.channel_id.as_str();
            let mix_id = params.mix_id.as_str();
            if !next.model.channels.iter().any(|item| item.id == channel_id) {
                return immediate(
                    reply,
                    Err(AudioError::NoSuchChannel {
                        id: channel_id.to_owned(),
                    }),
                );
            }
            if !next.model.mixes.iter().any(|item| item.id == mix_id) {
                return immediate(
                    reply,
                    Err(AudioError::NoSuchMix {
                        id: mix_id.to_owned(),
                    }),
                );
            }
            let existing = next
                .model
                .cells
                .iter()
                .find(|item| item.channel_id == channel_id && item.mix_id == mix_id);
            if existing.is_none() && next.model.cells.len() >= 64 {
                return immediate(reply, Err(AudioError::TooManyRoutes));
            }
            let cell = wire::request::route_set(existing, &params);
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::SetCell(cell)
            ));
            BackendAction::Plan(edit_transition(&current.model, &next.model))
        }
        Edit::ClearRoute(params) => {
            kind = MutationKind::RouteClear;
            let channel_id = params.channel_id.as_str();
            let mix_id = params.mix_id.as_str();
            if !next.model.channels.iter().any(|item| item.id == channel_id) {
                return immediate(
                    reply,
                    Err(AudioError::NoSuchChannel {
                        id: channel_id.to_owned(),
                    }),
                );
            }
            if !next.model.mixes.iter().any(|item| item.id == mix_id) {
                return immediate(
                    reply,
                    Err(AudioError::NoSuchMix {
                        id: mix_id.to_owned(),
                    }),
                );
            }
            if !next
                .model
                .cells
                .iter()
                .any(|item| item.channel_id == channel_id && item.mix_id == mix_id)
            {
                return no_op(reply, current);
            }
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::ClearCell {
                    channel_id: channel_id.to_owned(),
                    mix_id: mix_id.to_owned(),
                },
            ));
            BackendAction::Plan(edit_transition(&current.model, &next.model))
        }
        Edit::SetDucking(params) => {
            kind = MutationKind::DuckingSet;
            let channel_id = params.channel_id.as_str();
            let mix_id = params.mix_id.as_str();
            let Some(cell) = next
                .model
                .cells
                .iter()
                .find(|cell| cell.channel_id == channel_id && cell.mix_id == mix_id)
            else {
                return immediate(
                    reply,
                    Err(AudioError::NoSuchRoute {
                        channel_id: channel_id.to_owned(),
                        mix_id: mix_id.to_owned(),
                    }),
                );
            };
            let record = try_admit!(wire::request::ducking_set(cell.ducking.as_ref(), &params));
            if record.is_none() && cell.ducking.is_none() {
                return no_op(reply, current);
            }
            if let Some(trigger) = record
                .as_ref()
                .map(|value| value.trigger_channel_id.as_str())
            {
                if trigger == channel_id {
                    return immediate(reply, Err(AudioError::DuckOwnChannel));
                }
                if !next
                    .model
                    .channels
                    .iter()
                    .any(|channel| channel.id == trigger)
                {
                    return immediate(
                        reply,
                        Err(AudioError::NoSuchChannel {
                            id: trigger.to_owned(),
                        }),
                    );
                }
            }
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::SetDucking {
                    channel_id: channel_id.to_owned(),
                    mix_id: mix_id.to_owned(),
                    ducking: record,
                },
            ));
            BackendAction::Plan(Plan::default())
        }
        Edit::ClearDucking(params) => {
            kind = MutationKind::DuckingClear;
            let channel_id = params.channel_id.as_str();
            let mix_id = params.mix_id.as_str();
            let Some(cell) = next
                .model
                .cells
                .iter()
                .find(|cell| cell.channel_id == channel_id && cell.mix_id == mix_id)
            else {
                return immediate(
                    reply,
                    Err(AudioError::NoSuchRoute {
                        channel_id: channel_id.to_owned(),
                        mix_id: mix_id.to_owned(),
                    }),
                );
            };
            if cell.ducking.is_none() {
                return no_op(reply, current);
            }
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::SetDucking {
                    channel_id: channel_id.to_owned(),
                    mix_id: mix_id.to_owned(),
                    ducking: None,
                },
            ));
            BackendAction::Plan(Plan::default())
        }
        Edit::SetEffectChain(params, observed_streams) => {
            kind = MutationKind::EffectChange;
            commit_before_action = false;
            streams.clone_from(&observed_streams); // clone: commit notifications retain the reconciled observation.
            let id = params.channel_id.as_str();
            let Some(before) = next.model.channels.iter().find(|channel| channel.id == id) else {
                return immediate(reply, Err(AudioError::NoSuchChannel { id: id.to_owned() }));
            };
            let state = current.effect_histories.state(id);
            if params
                .expected_revision
                .is_some_and(|expected| expected.get() != state.revision)
            {
                return immediate(reply, Err(effect_conflict(id, state)));
            }
            let effects = wire::request::effect_chain(&params.effects);
            if let Some(effect_index) = close_above_open(&effects) {
                return immediate(reply, Err(AudioError::CloseAboveOpen { effect_index }));
            }
            if effects == before.effects {
                return no_op(reply, current);
            }
            let mut after = before.clone(); // clone: the candidate preserves the committed channel.
            after.effects = effects;
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::SetChannel(after)
            ));
            let Some(revision) = current.revision.checked_add(1) else {
                return immediate(reply, Err(AudioError::RevisionExhausted));
            };
            let updated = next
                .model
                .channels
                .iter()
                .find(|channel| channel.id == id)
                .map(|channel| channel.effects.clone()) // clone: history owns the committed chain.
                .unwrap_or_default();
            Arc::make_mut(&mut next.effect_histories).record(id, &updated, revision.get());
            failure = AudioError::EffectsNotApplied {
                channel_id: id.to_owned(),
            };
            try_admit!(effect_transition_action(
                &current.model,
                &next.model,
                id,
                observed_streams,
                failed_hosts,
                &mut clear_failed,
            ))
        }
        Edit::ReorderEffects(params, observed_streams) => {
            kind = MutationKind::EffectChange;
            commit_before_action = false;
            streams.clone_from(&observed_streams); // clone: commit notifications retain the reconciled observation.
            let id = params.channel_id.as_str();
            let Some(before) = next.model.channels.iter().find(|channel| channel.id == id) else {
                return immediate(reply, Err(AudioError::NoSuchChannel { id: id.to_owned() }));
            };
            let state = current.effect_histories.state(id);
            if params
                .expected_revision
                .is_some_and(|expected| expected.get() != state.revision)
            {
                return immediate(reply, Err(effect_conflict(id, state)));
            }
            let by_id: HashMap<_, _> = before
                .effects
                .iter()
                .map(|item| (item.id.as_str(), item))
                .collect();
            if params.effect_ids.as_slice().len() != before.effects.len()
                || params
                    .effect_ids
                    .as_slice()
                    .iter()
                    .any(|effect_id| !by_id.contains_key(effect_id.as_str()))
            {
                return immediate(
                    reply,
                    Err(AudioError::IncompleteEffectOrder {
                        channel_id: id.to_owned(),
                    }),
                );
            }
            let reordered = params
                .effect_ids
                .as_slice()
                .iter()
                .filter_map(|effect_id| by_id.get(effect_id.as_str()).copied().cloned())
                .collect::<Vec<_>>();
            if reordered == before.effects {
                return no_op(reply, current);
            }
            let mut after = before.clone(); // clone: the reordered candidate preserves channel metadata.
            after.effects.clone_from(&reordered);
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::SetChannel(after)
            ));
            let Some(revision) = current.revision.checked_add(1) else {
                return immediate(reply, Err(AudioError::RevisionExhausted));
            };
            Arc::make_mut(&mut next.effect_histories).record(id, &reordered, revision.get());
            failure = AudioError::EffectsNotApplied {
                channel_id: id.to_owned(),
            };
            try_admit!(effect_transition_action(
                &current.model,
                &next.model,
                id,
                observed_streams,
                failed_hosts,
                &mut clear_failed,
            ))
        }
        Edit::TravelEffects(params, direction, observed_streams) => {
            kind = MutationKind::EffectChange;
            commit_before_action = false;
            streams.clone_from(&observed_streams); // clone: commit notifications retain the reconciled observation.
            let id = params.channel_id.as_str();
            if !next.model.channels.iter().any(|channel| channel.id == id) {
                return immediate(reply, Err(AudioError::NoSuchChannel { id: id.to_owned() }));
            }
            let state = current.effect_histories.state(id);
            if params.expected_revision.get() != state.revision {
                return immediate(reply, Err(effect_conflict(id, state)));
            }
            let Some(effects) = current.effect_histories.target(id, direction.offset()) else {
                let error = match direction {
                    HistoryDirection::Undo => AudioError::NothingToUndo {
                        channel_id: id.to_owned(),
                    },
                    HistoryDirection::Redo => AudioError::NothingToRedo {
                        channel_id: id.to_owned(),
                    },
                };
                return immediate(reply, Err(error));
            };
            let Some(mut after) = next
                .model
                .channels
                .iter()
                .find(|channel| channel.id == id)
                .cloned()
            else {
                return immediate(reply, Err(AudioError::NoSuchChannel { id: id.to_owned() }));
            };
            after.effects = effects;
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::SetChannel(after)
            ));
            let Some(revision) = current.revision.checked_add(1) else {
                return immediate(reply, Err(AudioError::RevisionExhausted));
            };
            Arc::make_mut(&mut next.effect_histories).move_cursor(
                id,
                direction.offset(),
                revision.get(),
            );
            failure = AudioError::EffectsNotApplied {
                channel_id: id.to_owned(),
            };
            try_admit!(effect_transition_action(
                &current.model,
                &next.model,
                id,
                observed_streams,
                failed_hosts,
                &mut clear_failed,
            ))
        }
        Edit::SaveProfile(params, timestamp) => {
            kind = MutationKind::ProfileSave;
            let id = params.id.as_str();
            if next.model.mixes.is_empty() {
                return immediate(reply, Err(AudioError::ProfileWithoutMix));
            }
            if !next.profiles.profiles.iter().any(|item| item.id == id)
                && next.profiles.profiles.len() >= myxstream_mixer::profiles::MAX_PROFILES
            {
                return immediate(reply, Err(AudioError::TooManyProfiles));
            }
            if let Err(error) = wire::budget::check_model_budgets(&next.model) {
                return immediate(reply, Err(error.mutation_refusal()));
            }
            if Arc::make_mut(&mut next.profiles)
                .save(id, params.name.0.as_str(), &next.model, timestamp)
                .is_err()
            {
                return immediate(reply, Err(AudioError::ProfileSnapshotTooLarge));
            }
            next_profile_document = Some(
                try_admit!(persist::profile_save_bytes(
                    profile_document,
                    next.profiles.as_ref()
                ))
                .0,
            );
            BackendAction::Plan(Plan::default())
        }
        Edit::LoadProfile(params, sinks, sources, observed_streams) => {
            let sinks = visible_sinks(sinks, &next);
            let sources = visible_names(sources, &next);
            kind = MutationKind::ProfileLoad;
            commit_before_action = false;
            force_revision = true;
            reset_loudness = true;
            streams.clone_from(&observed_streams); // clone: profile notification projection retains live streams.
            let id = params.id.as_str();
            if !next.profiles.profiles.iter().any(|item| item.id == id) {
                return immediate(reply, Err(AudioError::NoSuchProfile { id: id.to_owned() }));
            }
            let Some(target) = next
                .profiles
                .profiles
                .iter()
                .find(|profile| profile.id == id)
                .map(|profile| {
                    profile.snapshot.clone() // clone: wholesale preparation owns the saved image.
                })
            else {
                return immediate(reply, Err(AudioError::NoSuchProfile { id: id.to_owned() }));
            };
            if let Err(error) = wire::budget::check_model_budgets(&target) {
                return immediate(reply, Err(error.mutation_refusal()));
            }
            let prepared =
                wholesale::prepare(&current.model, target, &sinks, &sources, observed_streams);
            next.model = Arc::clone(&prepared.model); // clone: the candidate and backend transition share the prepared model.
            if Arc::make_mut(&mut next.profiles)
                .set_active(Some(id))
                .is_err()
            {
                return immediate(reply, Err(AudioError::NoSuchProfile { id: id.to_owned() }));
            }
            let Some(revision) = current.revision.checked_add(1) else {
                return immediate(reply, Err(AudioError::RevisionExhausted));
            };
            Arc::make_mut(&mut next.effect_histories).reset_to_model(&next.model, revision.get());
            next.observed_streams = Arc::new(prepared.stream_rows);
            device_changes = prepared.device_changes;
            next_profile_document = Some(
                try_admit!(persist::profile_save_bytes(
                    profile_document,
                    next.profiles.as_ref()
                ))
                .0,
            );
            failure = AudioError::ProfileNotApplied { rolled_back: false };
            BackendAction::ProfileTransition {
                forward: prepared.forward,
                rollback: prepared.rollback,
                model: Arc::clone(&next.model), // clone: pin reconciliation owns the applied model.
                streams: prepared.streams,
            }
        }
        Edit::RenameProfile(params) => {
            kind = MutationKind::ProfileRename;
            let id = params.id.as_str();
            if !next.profiles.profiles.iter().any(|item| item.id == id) {
                return immediate(reply, Err(AudioError::NoSuchProfile { id: id.to_owned() }));
            }
            if Arc::make_mut(&mut next.profiles)
                .rename(id, params.name.0.as_str())
                .is_err()
            {
                return immediate(
                    reply,
                    Err(AudioError::Internal("validated profile rename failed")),
                );
            }
            next_profile_document = Some(
                try_admit!(persist::profile_save_bytes(
                    profile_document,
                    next.profiles.as_ref()
                ))
                .0,
            );
            BackendAction::Plan(Plan::default())
        }
        Edit::RemoveProfile(params, sinks, observed_streams) => {
            // An empty read is "unknown" to the fallback restore below; one
            // whose every sink is hidden is not.
            let sinks_read = !sinks.is_empty();
            let sinks = visible_sinks(sinks, &next);
            kind = MutationKind::ProfileRemove;
            let id = params.id.as_str();
            if !next.profiles.profiles.iter().any(|item| item.id == id) {
                return immediate(reply, Err(AudioError::NoSuchProfile { id: id.to_owned() }));
            }
            if next.profiles.profiles.len() <= 1 {
                return immediate(reply, Err(AudioError::LastProfile));
            }
            try_admit!(confirm_unchanged(
                last_changed,
                params.expected_revision,
                EntityKey::Profile,
                ConfirmedItem::Profile,
                id
            ));
            let needs_fallback = next
                .profiles
                .active_profile_id
                .as_deref()
                .is_none_or(|active| active == id);
            if needs_fallback {
                commit_before_action = false;
                force_revision = true;
                reset_loudness = true;
                streams.clone_from(&observed_streams); // clone: fallback load publishes assignment changes.
                let fallback = next
                    .profiles
                    .profiles
                    .iter()
                    .filter(|item| item.id != id)
                    .find(|item| item.id == "default")
                    .or_else(|| next.profiles.profiles.iter().find(|item| item.id != id))
                    .map(|item| item.id.clone()) // clone: fallback selection owns the id during deletion.
                    .unwrap_or_default();
                let available: BTreeSet<String> = sinks
                    .iter()
                    .map(|sink| sink.name.clone()) // clone: restore lookup owns discovered sink names.
                    .collect();
                // `snapshot_for_restore` attaches any desired output
                // when `available` is empty, meaning the read failed. A read
                // whose every sink is hidden filters to empty too, so a
                // successful read is held to its visible sinks here, and an
                // unknown one still never attaches a hidden sink.
                let Ok(target) =
                    next.profiles
                        .snapshot_for_restore(&fallback, &available, |name| {
                            wire::observed::attachable(name)
                                && if sinks_read {
                                    available.contains(name)
                                } else {
                                    !next.is_hidden(name)
                                }
                        })
                else {
                    return immediate(reply, Err(AudioError::NoSuchProfile { id: fallback }));
                };
                if let Err(error) = wire::budget::check_model_budgets(&target) {
                    return immediate(reply, Err(error.mutation_refusal()));
                }
                next.model = Arc::new(target);
                if Arc::make_mut(&mut next.profiles)
                    .set_active(Some(&fallback))
                    .is_err()
                {
                    return immediate(
                        reply,
                        Err(AudioError::Internal(
                            "validated active profile removal failed",
                        )),
                    );
                }
                fallback_profiles = Some(Arc::clone(&next.profiles)); // clone: the fallback-loaded list is published before deletion.
                if Arc::make_mut(&mut next.profiles).delete(id).is_err() {
                    return immediate(
                        reply,
                        Err(AudioError::Internal(
                            "validated active profile removal failed",
                        )),
                    );
                }
                let Some(revision) = current.revision.checked_add(1) else {
                    return immediate(reply, Err(AudioError::RevisionExhausted));
                };
                Arc::make_mut(&mut next.effect_histories)
                    .reset_to_model(&next.model, revision.get());
                next.observed_streams = Arc::new(canonical_stream_rows(&next.model, &streams).0);
                device_changes =
                    output_owner_changes(&current.model, &next.model, &current.observed_devices);
                next_profile_document = Some(
                    try_admit!(persist::profile_save_bytes(
                        profile_document,
                        next.profiles.as_ref()
                    ))
                    .0,
                );
                failure = AudioError::ProfileNotApplied { rolled_back: false };
                BackendAction::ProfileTransition {
                    forward: profile_transition(&current.model, &next.model, &BTreeSet::new()),
                    rollback: profile_transition(&next.model, &current.model, &BTreeSet::new()),
                    model: Arc::clone(&next.model), // clone: pin reconciliation owns the fallback model.
                    streams: observed_streams,
                }
            } else {
                if Arc::make_mut(&mut next.profiles).delete(id).is_err() {
                    return immediate(
                        reply,
                        Err(AudioError::Internal("validated profile removal failed")),
                    );
                }
                next_profile_document = Some(
                    try_admit!(persist::profile_save_bytes(
                        profile_document,
                        next.profiles.as_ref()
                    ))
                    .0,
                );
                BackendAction::Plan(Plan::default())
            }
        }
        Edit::AssignStream(params, observed_streams) => {
            kind = MutationKind::StreamAssign;
            streams = observed_streams;
            let app = params.app.0.as_str();
            if let Some(id) = &params.channel_id {
                let Some(channel) = next
                    .model
                    .channels
                    .iter()
                    .find(|item| item.id == id.as_str())
                else {
                    return immediate(
                        reply,
                        Err(AudioError::NoSuchChannel {
                            id: id.as_str().to_owned(),
                        }),
                    );
                };
                if !channel.source_node.is_empty() {
                    return immediate(
                        reply,
                        Err(AudioError::AssignToDeviceInput {
                            channel_id: id.as_str().to_owned(),
                        }),
                    );
                }
            }
            changes = try_admit!(apply_checked(
                Arc::make_mut(&mut next.model),
                Operation::AssignPin {
                    key: app.to_owned(),
                    channel_id: params.channel_id.as_ref().map(|id| id.as_str().to_owned()),
                },
            ));
            BackendAction::ReconcilePins {
                model: Arc::clone(&next.model), // clone: reconcile runs after the commit against its exact model image.
                streams: streams.clone(), // clone: notification retains this live observation set.
                invalidate: false,
            }
        }
        Edit::UpdateSettings(params) => {
            kind = MutationKind::SettingsUpdate;
            commit_before_action = false;
            let (audio, bar, hidden) =
                wire::request::settings_update(next.audio, next.bar, &params);
            let pause_changed = audio.pause_playback_on_device_removal
                != next.audio.pause_playback_on_device_removal;
            next.audio = audio;
            next.bar = bar;
            // The list alone changes here; the actor then re-runs the
            // reconcile, which detaches or rebinds as on a replug.
            if let Some(hidden) = hidden {
                next.hidden_devices = Arc::from(hidden);
            }
            if pause_changed {
                failure = AudioError::PausePolicyFailed;
                BackendAction::PausePolicy(audio.pause_playback_on_device_removal)
            } else {
                BackendAction::Plan(Plan::default())
            }
        }
        Edit::DeviceKeyStep(sink, delta) => {
            kind = MutationKind::DeviceWrite;
            commit_before_action = false;
            failure = AudioError::Internal("device-key volume write failed");
            BackendAction::DeviceKeyStep { sink, delta }
        }
        Edit::DeviceKeyToggleMute(sink) => {
            kind = MutationKind::DeviceWrite;
            commit_before_action = false;
            failure = AudioError::Internal("device-key mute write failed");
            BackendAction::ToggleDeviceMute { sink }
        }
        Edit::ControlAdjust {
            params,
            sink,
            deltas,
        } => {
            let delta = accurate_sum(&deltas);
            let target = &params.target.0;
            if let (ControlTarget::Output { mix_id }, Some(sink)) = (target, sink) {
                try_admit!(check_bound(&next.model, mix_id.as_str(), &sink));
                kind = MutationKind::DeviceWrite;
                commit_before_action = false;
                failure = volume_unavailable(mix_id.as_str());
                BackendAction::StepDeviceVolume { sink, delta }
            } else {
                let action;
                (action, changes, kind, previous_muted) = try_admit!(prepare_local_control(
                    &current.model,
                    &mut next.model,
                    target,
                    LocalControlEdit::Adjust(delta),
                ));
                action
            }
        }
        Edit::ControlSetVolume { params, sink } => {
            let volume = params.volume.get();
            let target = &params.target.0;
            if let (ControlTarget::Output { mix_id }, Some(sink)) = (target, sink) {
                try_admit!(check_bound(&next.model, mix_id.as_str(), &sink));
                kind = MutationKind::DeviceWrite;
                commit_before_action = false;
                failure = volume_unavailable(mix_id.as_str());
                BackendAction::SetDeviceVolume {
                    sink,
                    volume,
                    unchanged_is_noop: true,
                }
            } else {
                let action;
                (action, changes, kind, previous_muted) = try_admit!(prepare_local_control(
                    &current.model,
                    &mut next.model,
                    target,
                    LocalControlEdit::Volume(volume),
                ));
                action
            }
        }
        Edit::ControlMute {
            target,
            muted,
            sink,
        } => {
            if let (ControlTarget::Output { mix_id }, Some(sink)) = (&target, sink) {
                try_admit!(check_bound(&next.model, mix_id.as_str(), &sink));
                kind = MutationKind::DeviceWrite;
                commit_before_action = false;
                failure = mute_unavailable(mix_id.as_str());
                match muted {
                    Some(muted) => BackendAction::SetDeviceMute { sink, muted },
                    None => BackendAction::ToggleDeviceMute { sink },
                }
            } else {
                let action;
                (action, changes, kind, previous_muted) = try_admit!(prepare_local_control(
                    &current.model,
                    &mut next.model,
                    &target,
                    LocalControlEdit::Mute(muted),
                ));
                action
            }
        }
        Edit::ControlToggleRoute(params) => {
            let channel_id = params.target.channel_id.as_str();
            let mix_id = params.target.mix_id.as_str();
            if !next
                .model
                .channels
                .iter()
                .any(|channel| channel.id == channel_id)
            {
                return immediate(
                    reply,
                    Err(AudioError::NoSuchChannel {
                        id: channel_id.to_owned(),
                    }),
                );
            }
            if !next.model.mixes.iter().any(|mix| mix.id == mix_id) {
                return immediate(
                    reply,
                    Err(AudioError::NoSuchMix {
                        id: mix_id.to_owned(),
                    }),
                );
            }
            let routed = next
                .model
                .cells
                .iter()
                .any(|cell| cell.channel_id == channel_id && cell.mix_id == mix_id);
            kind = if routed {
                MutationKind::RouteClear
            } else {
                MutationKind::RouteSet
            };
            let operation = if routed {
                Operation::ClearCell {
                    channel_id: channel_id.to_owned(),
                    mix_id: mix_id.to_owned(),
                }
            } else {
                Operation::SetCell(myxstream_mixer::model::Cell::new(channel_id, mix_id))
            };
            changes = try_admit!(apply_checked(Arc::make_mut(&mut next.model), operation));
            BackendAction::Plan(edit_transition(&current.model, &next.model))
        }
        Edit::ObserveDevices(read) => {
            kind = MutationKind::DevicesChanged;
            let devices = if let Some(mut devices) = read.devices {
                if !read.complete {
                    for old in &current.observed_devices {
                        if !devices.iter().any(|device| device.name == old.name) {
                            devices.push(old.clone()); // clone: a partial safety read retains every unpolled cache row.
                        }
                    }
                    devices.sort_by(|left, right| left.name.cmp(&right.name));
                }
                devices
            } else {
                current.observed_devices.clone() // clone: a failed identity read retains successful prior membership.
            };
            device_changes = device_membership_changes(&current.observed_devices, &devices);
            let inputs = read
                .inputs
                .unwrap_or_else(|| current.observed_inputs.clone()); // clone: a partial read retains the prior input cache.
            device_changes.extend(input_membership_changes(&current.observed_inputs, &inputs));
            force_revision =
                devices != current.observed_devices || inputs != current.observed_inputs;
            next.observed_devices = devices;
            next.observed_inputs = inputs;
            BackendAction::Plan(Plan::default())
        }
        Edit::RestoreBackup(store, restore, mut observation) => {
            observation.sinks = visible_sinks(observation.sinks, current);
            observation.sources = visible_names(observation.sources, current);
            if current.revision.checked_add(1).is_none() {
                return immediate(reply, Err(AudioError::RevisionExhausted));
            }
            let store = wire::state::store(store);
            commit_before_action = false;
            force_revision = true;
            reset_loudness = store == Store::Mixer;
            failure = AudioError::BackupNotPublished { store };
            BackendAction::Restore {
                store,
                restore,
                current: Arc::clone(&current.model), // clone: backend restore plans from the admitted model image.
                observation,
                current_pause_policy: current.audio.pause_playback_on_device_removal,
            }
        }
        Edit::ReapplyHost(key) => {
            commit_before_action = false;
            force_revision = true;
            // A hidden source is absent; its capture is not restored.
            let Some(reapply) = reapply_for(&current.model, &key).filter(|reapply| {
                !matches!(reapply, Reapply::Source(channel) if current.is_hidden(&channel.source_node))
            }) else {
                return immediate(
                    reply,
                    Ok(CommitResult {
                        before: Arc::clone(current), // clone: no-op results share the immutable committed snapshot.
                        after: Arc::clone(current), // clone: no-op before and after intentionally share one image.
                        changes,
                        device: None,
                        alignment: None,
                        streams: Vec::new(),
                        device_changes: Vec::new(),
                        kind: MutationKind::None,
                        fallback_profiles: None,
                        previous_muted: None,
                    }),
                );
            };
            host_key = Some(key);
            BackendAction::Reapply(reapply)
        }
        Edit::ReconcilePins(observed_streams) => {
            streams = observed_streams;
            kind = MutationKind::StreamsChanged;
            next.observed_streams = Arc::new(canonical_stream_rows(&next.model, &streams).0);
            force_revision = next.observed_streams != current.observed_streams;
            commit_before_action = force_revision;
            BackendAction::ReconcilePins {
                model: Arc::clone(&next.model), // clone: the watcher reconciles the current committed model.
                streams: streams.clone(), // clone: notifications publish this observation set.
                invalidate: false,
            }
        }
        Edit::ReconcileOutputs(observation) => {
            kind = MutationKind::OutputPolicy;
            next.default_sink.clone_from(&observation.default);
            force_revision = next.default_sink != current.default_sink;
            streams = observation.streams;
            if let Some(read) = &observation.device_read {
                let devices = read
                    .devices
                    .clone() // clone: the paired read lends its authoritative device rows to this commit.
                    .unwrap_or_else(|| current.observed_devices.clone()); // clone: a failed half-read retains the committed cache.
                let inputs = read
                    .inputs
                    .clone() // clone: the paired read lends its authoritative input rows to this commit.
                    .unwrap_or_else(|| current.observed_inputs.clone()); // clone: a failed half-read retains the committed cache.
                device_changes = device_membership_changes(&current.observed_devices, &devices);
                device_changes.extend(input_membership_changes(&current.observed_inputs, &inputs));
                next.observed_devices = devices;
                next.observed_inputs = inputs;
                force_revision |= next.observed_devices != current.observed_devices
                    || next.observed_inputs != current.observed_inputs;
            }
            // A hidden sink is absent to the policy. Whether the read
            // listed any sink at all is decided before the filter, so hiding
            // every sink still detaches (an empty read keeps bindings).
            let sinks_read = !observation.known_sink_names.is_empty();
            let sink_names: BTreeSet<String> = observation
                .known_sink_names
                .into_iter()
                .filter(|name| !next.is_hidden(name))
                .collect();
            // A myXstream-managed default (our own channel or mix sink) is
            // never followed. The follower keeps its physical output and
            // `desired_output`; the baseline still advances to the managed
            // name.
            if next.audio.follow_default_output
                && observation.default != observation.previous_default
                && let (Some(previous), Some(default)) = (
                    observation.previous_default.as_deref(),
                    observation.default.as_deref(),
                )
                && !myxstream_mixer::backend::is_managed_node_name(default)
                && !next.is_hidden(default)
                && let Some(follower) = next
                    .model
                    .mixes
                    .iter()
                    .find(|mix| {
                        mix.outputs
                            .first()
                            .is_some_and(|output| output.node_name == previous)
                    })
                    // clone: the policy edit owns its follower id.
                    .map(|mix| mix.id.clone())
            {
                let conflicts: Vec<String> = next
                    .model
                    .mixes
                    .iter()
                    .filter(|mix| {
                        mix.id != follower
                            && mix
                                .outputs
                                .first()
                                .is_some_and(|output| output.node_name == default)
                    })
                    .map(|mix| mix.id.clone()) // clone: detach operations own conflicting mix ids.
                    .collect();
                for mix_id in conflicts {
                    changes.append(&mut try_admit!(apply_checked(
                        Arc::make_mut(&mut next.model),
                        Operation::DetachMixOutput { mix_id },
                    )));
                }
                let delay = next
                    .model
                    .mixes
                    .iter()
                    .find(|mix| mix.id == follower)
                    .map_or(0, |mix| mix.desired_output_delay_ms);
                let mut output = OutputTarget::new(default);
                output.delay_ms = delay;
                changes.append(&mut try_admit!(apply_checked(
                    Arc::make_mut(&mut next.model),
                    Operation::SetMixOutput {
                        mix_id: follower,
                        output: Some(output),
                    },
                )));
            }
            let mixes = next.model.mixes.clone(); // clone: policy mutates the candidate while retaining display-order intent.
            let mut claimed: BTreeSet<String> = mixes
                .iter()
                .filter_map(|mix| {
                    mix.outputs.first().map(|output| output.node_name.clone()) // clone: the claim set owns sink names.
                })
                .collect();
            if sinks_read {
                for mix in mixes {
                    if let Some(output) = mix.outputs.first()
                        && !sink_names.contains(output.node_name.as_str())
                    {
                        claimed.remove(&output.node_name);
                        changes.append(&mut try_admit!(apply_checked(
                            Arc::make_mut(&mut next.model),
                            Operation::DetachMixOutput {
                                mix_id: mix.id.clone(), // clone: detach consumes an independent id.
                            },
                        )));
                    } else if mix.outputs.is_empty()
                        && !mix.desired_output.is_empty()
                        && sink_names.contains(mix.desired_output.as_str())
                        && !claimed.contains(&mix.desired_output)
                    {
                        let mut output = OutputTarget::new(&mix.desired_output);
                        output.delay_ms = mix.desired_output_delay_ms;
                        changes.append(&mut try_admit!(apply_checked(
                            Arc::make_mut(&mut next.model),
                            Operation::SetMixOutput {
                                mix_id: mix.id,
                                output: Some(output),
                            },
                        )));
                        claimed.insert(mix.desired_output);
                    }
                }
            }
            // Membership belongs exclusively to the epoch-guarded
            // `ObserveDevices` path. A policy read may contribute state only
            // to the sink whose owner changed in this commit. Prefer the
            // committed cache, which may be newer than this reconcile read.
            let mut owner_devices = next.observed_devices.clone(); // clone: ownership projection augments a private cache image.
            for sink in observation.sinks {
                if owner_devices.iter().any(|device| device.name == sink.name) {
                    continue;
                }
                owner_devices.push(PublishedDevice {
                    id: sink.id,
                    name: sink.name,
                    description: sink.description,
                    state: sink.state_known.then_some(DeviceState {
                        volume: sink.volume,
                        muted: sink.muted,
                    }),
                });
            }
            for change in output_owner_changes(&current.model, &next.model, &owner_devices) {
                if let Some(existing) = device_changes
                    .iter_mut()
                    .find(|existing| existing.name == change.name && !existing.input)
                {
                    *existing = change;
                } else {
                    device_changes.push(change);
                }
            }
            BackendAction::ReconcileOutputs {
                plan: edit_transition(&current.model, &next.model),
                model: Arc::clone(&next.model), // clone: pin reconciliation owns the policy model.
                streams: streams.clone(),       // clone: pin reconciliation owns observed streams.
                // A hidden source is absent, so its channel stops
                // capturing and resumes when it is made available.
                sources: observation
                    .sources
                    .map(|sources| visible_names(sources, &next)),
                invalidate: observation.default != observation.previous_default
                    || models_differ(&next.model, &current.model),
            }
        }
        Edit::AdoptChannelVolume { sink, gain } => {
            kind = MutationKind::ChannelUpdate;
            commit_before_action = false;
            let Some(previous) = current
                .model
                .channels
                .iter()
                .find(|channel| channel_input_node(&channel.id) == sink)
            else {
                tracing::debug!(%sink, "channel-sink event no longer maps to an input channel; adoption skipped");
                return no_op(reply, current);
            };
            // Unity is the sink's model-owned level: nothing to adopt.
            if (gain.left - 1.0).abs() <= ADOPTION_UNITY_TOLERANCE
                && (gain.right - 1.0).abs() <= ADOPTION_UNITY_TOLERANCE
            {
                tracing::debug!(channel = %previous.id, "channel sink is at unity; adoption skipped");
                return no_op(reply, current);
            }
            let Some(volume) = adopted_channel_volume(previous.volume, gain) else {
                tracing::debug!(channel = %previous.id, "channel-sink gain is invalid; adoption skipped");
                return no_op(reply, current);
            };
            tracing::debug!(
                channel = %previous.id,
                previous_volume = previous.volume,
                adopted_volume = volume,
                input_left = gain.left,
                input_right = gain.right,
                "adopting external channel-sink gain"
            );
            let mut adopted = previous.clone(); // clone: the adopted image differs from the committed channel only in its fader.
            adopted.volume = volume;
            if (adopted.volume - previous.volume).abs() > f64::EPSILON {
                changes = try_admit!(apply_checked(
                    Arc::make_mut(&mut next.model),
                    Operation::SetChannel(adopted.clone()), // clone: the backend action retains the adopted channel after model mutation.
                ));
            }
            // Even an unchanged fader (0, or the channel maximum) still
            // returns the sink to unity, so the stage stays model-owned.
            BackendAction::AdoptChannelGain {
                previous: previous.clone(), // clone: a failed adoption re-applies the committed channel.
                adopted,
                input_sink: gain,
            }
        }
        // Handled by the early dispatch at the top of `prepare`; listed only
        // because the match is exhaustive.
        Edit::SetDuckingGain(key, reduction_db) => {
            return prepare_ducking_gain(key, reduction_db, reply, current);
        }
        Edit::SetLoudnessGain(mix_id, gain_db) => {
            return prepare_loudness_gain(mix_id, gain_db, reply, current);
        }
    };

    if matches!(kind, MutationKind::OutputPolicy) {
        commit_before_action = models_differ(&next.model, &current.model);
    }

    if matches!(
        kind,
        MutationKind::ChannelAdd
            | MutationKind::ChannelUpdate
            | MutationKind::ChannelRemove
            | MutationKind::StreamAssign
    ) {
        let canonical = canonical_stream_rows(&next.model, &streams).0;
        let before_pins = PinIndex::new(&current.model);
        let after_pins = PinIndex::new(&next.model);
        let mut replacements = Vec::new();
        for row in canonical {
            let assignment_changed = streams
                .iter()
                .find(|stream| stream.app == row.app)
                .is_some_and(|stream| {
                    before_pins.stream_channel(&stream.keys)
                        != after_pins.stream_channel(&stream.keys)
                });
            if !assignment_changed {
                continue;
            }
            if let Some(index) = next
                .observed_streams
                .iter()
                .position(|previous| previous.app == row.app)
            {
                replacements.push((index, row));
            }
        }
        // Every writer stores the rows in `sort_stream_rows` order, so with
        // no row replaced the published list is already sorted and is left
        // shared rather than copied and sorted again.
        if !replacements.is_empty() {
            let rows = Arc::make_mut(&mut next.observed_streams);
            for (index, row) in replacements {
                if let Some(previous) = rows.get_mut(index) {
                    *previous = row;
                }
            }
            sort_stream_rows(rows);
        }
    }

    let model_changed = models_differ(&next.model, &current.model);
    let profiles_changed = profiles_differ(&next.profiles, &current.profiles);
    let settings_changed = next.audio != current.audio
        || next.bar != current.bar
        || next.hidden_devices != current.hidden_devices;
    if matches!(
        action,
        BackendAction::PlanAndPins { .. }
            | BackendAction::ReconcilePins { .. }
            | BackendAction::ReconcileOutputs { .. }
    ) && !model_changed
        && !profiles_changed
        && !settings_changed
        && !force_revision
    {
        commit_before_action = false;
    }
    if !model_changed
        && !profiles_changed
        && !settings_changed
        && !force_revision
        && host_key.is_none()
        && clear_failed.is_empty()
        && !matches!(action, BackendAction::Align { .. })
        && !matches!(action, BackendAction::ReconcilePins { .. })
        && !matches!(action, BackendAction::PlanAndPins { .. })
        && !matches!(action, BackendAction::ReconcileOutputs { .. })
        && !matches!(action, BackendAction::SetDuckingGain { .. })
        && !matches!(action, BackendAction::SetLoudnessGain { .. })
        && !matches!(action, BackendAction::AdoptChannelGain { .. })
        && !matches!(
            action,
            BackendAction::SetDeviceVolume { .. }
                | BackendAction::SetDeviceMute { .. }
                | BackendAction::ToggleDeviceMute { .. }
                | BackendAction::StepDeviceVolume { .. }
                | BackendAction::DeviceKeyStep { .. }
                | BackendAction::Restore { .. }
        )
    {
        return no_op_with_previous_muted(reply, current, previous_muted);
    }
    Prepared::Job(
        BackendJob::Action {
            action,
            direct: None,
        },
        Box::new(Pending {
            before: Arc::clone(current), // clone: pending retains the pre-mutation snapshot for diffs.
            next: Arc::new(next),
            changes,
            reply,
            failure,
            force_revision,
            clear_failed,
            alignment,
            commit_before_action,
            precommitted: false,
            streams,
            device_changes,
            kind,
            profile_document: next_profile_document,
            controller_retry: None,
            reset_loudness,
            force_unity,
            fallback_profiles,
            previous_muted,
            metric_kind,
            metric_started,
            device_read: None,
        }),
    )
}

enum LocalControlEdit {
    Adjust(f64),
    Volume(f64),
    Mute(Option<bool>),
}

impl LocalControlEdit {
    fn apply(self, volume: &mut f64, muted: &mut bool, ceiling: f64) -> Option<bool> {
        match self {
            Self::Adjust(delta) => *volume = (*volume + delta).clamp(0.0, ceiling),
            Self::Volume(value) => *volume = value,
            Self::Mute(value) => {
                let previous = *muted;
                *muted = value.unwrap_or(!previous);
                return Some(previous);
            }
        }
        None
    }
}

fn prepare_local_control(
    before: &MixerModel,
    candidate: &mut Arc<MixerModel>,
    target: &ControlTarget,
    edit: LocalControlEdit,
) -> Result<(BackendAction, Vec<Change>, MutationKind, Option<bool>), AudioError> {
    let (operation, kind, previous_muted) = match target {
        ControlTarget::Input { channel_id } => {
            let channel = candidate
                .channels
                .iter()
                .find(|channel| channel.id == channel_id.as_str())
                .ok_or_else(|| AudioError::NoSuchChannel {
                    id: channel_id.as_str().to_owned(),
                })?;
            let mut channel = channel.clone(); // clone: the operation owns the edited channel.
            let previous = edit.apply(&mut channel.volume, &mut channel.muted, 1.0);
            (
                Operation::SetChannel(channel),
                MutationKind::ChannelUpdate,
                previous,
            )
        }
        ControlTarget::Output { mix_id } => {
            let id = mix_id.as_str();
            let mix = candidate
                .mixes
                .iter()
                .find(|mix| mix.id == id)
                .ok_or_else(|| AudioError::NoSuchMix { id: id.to_owned() })?;
            if !mix.outputs.is_empty() {
                return Err(binding_changed(id));
            }
            let mut mix = mix.clone(); // clone: the operation owns the edited mix.
            let previous = edit.apply(&mut mix.volume, &mut mix.muted, 1.0);
            (
                Operation::SetMix {
                    mix,
                    virtual_name_sent: false,
                },
                MutationKind::MixUpdate {
                    target: id.to_owned(),
                },
                previous,
            )
        }
        ControlTarget::Mix { channel_id, mix_id } => {
            let cell = candidate
                .cells
                .iter()
                .find(|cell| {
                    cell.channel_id == channel_id.as_str() && cell.mix_id == mix_id.as_str()
                })
                .ok_or_else(|| AudioError::NoSuchRoute {
                    channel_id: channel_id.as_str().to_owned(),
                    mix_id: mix_id.as_str().to_owned(),
                })?;
            let mut cell = cell.clone(); // clone: the operation owns the edited route.
            let previous = edit.apply(
                &mut cell.volume,
                &mut cell.muted,
                myxstream_core::limits::SEND_LEVEL_MAX,
            );
            (Operation::SetCell(cell), MutationKind::RouteSet, previous)
        }
    };
    let changes = apply_checked(Arc::make_mut(candidate), operation)?;
    let action = BackendAction::Plan(edit_transition(before, candidate));
    Ok((action, changes, kind, previous_muted))
}

/// Adopt the written keys on the target, even when another channel still
/// holds a pre-normalisation spelling from an older store.
fn move_written_pins(model: &mut myxstream_mixer::model::MixerModel, id: &str) {
    let Some(index) = model.channels.iter().position(|row| row.id == id) else {
        return;
    };
    let (before, rest) = model.channels.split_at_mut(index);
    let Some((target, after)) = rest.split_first_mut() else {
        return;
    };
    if target.pins.is_empty() {
        return;
    }
    let keys: BTreeSet<_> = target.pins.iter().map(String::as_str).collect();
    for row in before.iter_mut().chain(after) {
        row.pins
            .retain(|pin| !keys.contains(super::backend::fold_pin(pin).as_str()));
    }
}
