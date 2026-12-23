//! Provider commands, plugin presentation, navigation, and gesture dispatch.

use myxstream_actions::events::{ControlSettingsTarget, DisplayTarget};

use super::plugin_keys::{Assignment, MAX_STATES};
use super::{
    ActionDeviceId, ActionId, ActionInput, Arc, BTreeMap, BTreeSet, ContextId, Count, DeckError,
    DeployedTarget, DeviceId, DeviceRuntime, Duration, GestureEvent, Handle, LEVEL_STEPS,
    LevelAdmission, LiveFrameScheduler, LiveLevelGate, LiveTriggerFeedback, LiveTriggerOutcome,
    NativeFace, NativePresentation, Ordering, OutputCommand, PluginFeedback, PluginOwnership,
    PluginProfileTarget, ProviderCommand, ProviderGestureQueue, ProviderIndex,
    RememberedProfileState, RenderCompletion, RenderScheduler, RuntimeConnection, SlotKind,
    Snapshot, Swipe, SwipeCompletion, WireSlotKind, mpsc, refresh_connection_for_model_change,
    sdk_device_type,
};
use crate::render_scheduler::PluginResult;

/// Apply presentation commands to the live owning context. Plugin display
/// updates share one draw window per device.
#[expect(
    clippy::too_many_arguments,
    reason = "provider output joins the same runtime-owned render seams as HID input"
)]
#[expect(
    clippy::too_many_lines,
    reason = "one ordered dispatch preserves provider mutation, repaint and notification semantics"
)]
pub(super) async fn handle_provider_command(
    engine: &Handle,
    runtime: &Arc<DeviceRuntime>,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    renderer: &Arc<RenderScheduler>,
    frames: &Arc<LiveFrameScheduler>,
    render_completed: &mpsc::Sender<RenderCompletion>,
    snapshot: &Arc<Snapshot>,
    connections: &mut BTreeMap<String, RuntimeConnection>,
    levels: &mut LiveLevelGate,
    command: ProviderCommand,
) -> Result<(), DeckError> {
    if matches!(
        &command.command,
        OutputCommand::SetTitle {
            target: DisplayTarget::Software,
            ..
        } | OutputCommand::SetImage {
            target: DisplayTarget::Software,
            ..
        }
    ) {
        return Ok(());
    }
    let (scope, context) = command.context.deployment_parts();
    let mut deployed = false;
    for connection in connections.values_mut() {
        if scope.is_some_and(|device| device != connection.device_id.as_str())
            || !connection.contexts.contains_key(context)
        {
            continue;
        }
        deployed = true;
        let slot = connection.context_slots.get(context).copied();
        let output = &command.command;
        let replaces_saved_layout = matches!(
            output,
            OutputCommand::SetFeedbackLayout { initial: true, .. }
        ) && connection
            .plugin_presentations
            .get(context)
            .is_some_and(|display| display.feedback.is_some());
        let ownership_device = connection.device_id.clone(); // clone: ownership lookup must not borrow the connection used by the operation closure.
        let mut ownership_changed = false;
        let changed = match output {
            OutputCommand::Present(presentation) => {
                // clone: runtime state owns the provider presentation after this command borrow.
                let presentation = (**presentation).clone();
                let level = match presentation.face.as_ref() {
                    Some(NativeFace::VolumeDial(face))
                        if slot.is_some_and(|(kind, _)| kind == SlotKind::Dial) =>
                    {
                        face.level
                    }
                    _ => None,
                };
                if let (Some((_, dial)), Some(level)) = (slot, level) {
                    apply_volume_presentation(
                        connection,
                        context,
                        dial,
                        level,
                        presentation,
                        levels,
                        runtime.clock.monotonic(),
                    )
                } else {
                    apply_ungated_presentation(
                        connection,
                        context,
                        slot,
                        Arc::new(presentation),
                        runtime.reduced_motion.load(Ordering::Acquire),
                    )
                }
            }
            OutputCommand::SwitchProfile {
                installation,
                device,
                profile,
                page,
            } => runtime.with_plugin_ownership(&ownership_device, |ownership| {
                let changed = apply_plugin_profile_switch(
                    snapshot,
                    connection,
                    ownership,
                    installation,
                    device.as_ref(),
                    profile.as_deref(),
                    *page,
                );
                ownership_changed = changed;
                changed
            })?,
            OutputCommand::Navigate(target) => {
                runtime.with_plugin_ownership(&ownership_device, |ownership| {
                    let changed =
                        apply_provider_navigation(snapshot, connection, ownership, target);
                    ownership_changed = changed;
                    changed
                })?
            }
            command => runtime.with_plugin_ownership(&ownership_device, |ownership| {
                apply_plugin_presentation(snapshot, connection, ownership, context, slot, command)
            })?,
        };
        if !changed {
            connection.render_class.clear_level();
            continue;
        }
        if (replaces_saved_layout
            || matches!(
                (slot.map(|(kind, _)| kind), &command.command),
                (
                    Some(SlotKind::Key),
                    OutputCommand::SetState(_) | OutputCommand::SetImage { .. }
                ) | (
                    Some(SlotKind::Key | SlotKind::Dial),
                    OutputCommand::SetTitle { .. }
                ) | (
                    Some(SlotKind::Dial),
                    OutputCommand::SetFeedback { .. }
                        | OutputCommand::SetFeedbackLayout { initial: false, .. }
                )
            ))
            && let Some(binding) = connection.context_bindings.get(context)
            && let Some(assignment) = Assignment::from_binding(context, binding)
            && let Some(display) = connection.plugin_presentations.get(context)
        {
            runtime.plugin_keys.remember(snapshot, assignment, display);
        }
        if matches!(
            &command.command,
            OutputCommand::SetState(_)
                | OutputCommand::SetTitle { .. }
                | OutputCommand::SetImage { .. }
                | OutputCommand::SetFeedback { .. }
                | OutputCommand::SetFeedbackLayout { .. }
        ) {
            connection.arm_plugin_draw();
            continue;
        }
        let refreshed = refresh_connection_for_model_change(
            runtime,
            providers,
            gestures,
            renderer,
            frames,
            render_completed,
            snapshot,
            connection,
            false,
        )
        .await;
        // A refresh that rendered nothing must not leave a level mark for
        // the next, interactive render.
        connection.render_class.clear_level();
        refreshed?;
        if ownership_changed {
            // N2 follows both switchToProfile and the switch back, after the
            // display sync was requested.
            engine
                .runtime_changed_notified(DeviceId::new(ownership_device))
                .await?;
        }
    }
    if !deployed {
        tracing::debug!(
            target: "myxstream_deckd",
            context = %context,
            "provider command dropped for undeployed context"
        );
    }
    Ok(())
}

pub(super) struct PendingControlWrite {
    context: ContextId,
    target: ControlSettingsTarget,
    write_id: u64,
    values: crate::engine::ControlSettings,
    answer: Option<tokio::sync::oneshot::Receiver<bool>>,
}

impl PendingControlWrite {
    pub(super) fn submit(engine: &Handle, command: &mut ProviderCommand) -> Option<Self> {
        let output = std::mem::replace(&mut command.command, OutputCommand::GetSettings);
        let (target, write_id, mut values) = match output {
            OutputCommand::SetSettings {
                target,
                write_id,
                settings,
            } => (
                target,
                write_id,
                crate::engine::ControlSettings {
                    settings: Some(settings),
                    resources: None,
                },
            ),
            OutputCommand::SetResources {
                target,
                write_id,
                resources,
            } => (
                target,
                write_id,
                crate::engine::ControlSettings {
                    settings: None,
                    resources: Some(resources),
                },
            ),
            other => {
                command.command = other;
                return None;
            }
        };
        if let Some(resources) = &mut values.resources {
            myxstream_deck_model::codec::deck_state::normalise_control_resources(resources);
        }
        // clone: the runtime retains the address and values to patch the binding after admission.
        let answer = engine.try_store_provider_settings(target.clone(), values.clone());
        Some(Self {
            // clone: the in-flight write retains the provider's reply context.
            context: command.context.clone(),
            target,
            write_id,
            values,
            answer,
        })
    }

    pub(super) async fn result(&mut self) -> bool {
        match &mut self.answer {
            Some(answer) => answer.await.unwrap_or(false),
            None => false,
        }
    }

    pub(super) fn ready(&mut self) -> Option<bool> {
        use tokio::sync::oneshot::error::TryRecvError;
        match self
            .answer
            .as_mut()
            .map(tokio::sync::oneshot::Receiver::try_recv)
        {
            Some(Ok(stored)) => Some(stored),
            Some(Err(TryRecvError::Empty)) => None,
            Some(Err(TryRecvError::Closed)) | None => Some(false),
        }
    }

    pub(super) fn finish(
        self,
        stored: bool,
        providers: &ProviderIndex,
        gestures: &ProviderGestureQueue,
        connections: &mut BTreeMap<String, RuntimeConnection>,
    ) {
        if stored
            && let Some(connection) = connections
                .values_mut()
                .find(|connection| connection.device_id.as_str() == self.target.device.as_str())
        {
            patch_control_binding(connection, &self.target, &self.values);
        }
        if let Some(provider) = providers.actions.get(&(
            self.target.action.plugin.as_str().to_owned(),
            self.target.action.action.as_str().to_owned(),
        )) && !gestures.try_deliver(
            provider,
            self.context,
            ActionInput::ControlSettingsStored {
                write_id: self.write_id,
                stored,
            },
        ) {
            tracing::debug!("provider acknowledgement queue is full");
        }
    }
}

pub(super) fn patch_control_binding(
    connection: &mut RuntimeConnection,
    target: &ControlSettingsTarget,
    values: &crate::engine::ControlSettings,
) {
    let control = target.control.as_str();
    let Some(binding) = connection
        .context_bindings
        .get_mut(control)
        .filter(|binding| {
            binding.action == target.action
                && binding
                    .deployment
                    .as_ref()
                    .is_some_and(|deployment| deployment.profile == target.profile)
        })
    else {
        // A page or profile change does not invalidate a write already queued by the SDK.
        return;
    };
    if let Some(resources) = &values.resources {
        binding.resources.clone_from(resources);
    }
    let Some(settings) = &values.settings else {
        return;
    };
    binding.settings.clone_from(settings);
    if binding.is_in_multi_action {
        for binding in connection
            .context_bindings
            .values_mut()
            .chain(
                connection
                    .profile_states
                    .values_mut()
                    .map(|state| &mut state.binding),
            )
            .filter(|binding| {
                binding
                    .deployment
                    .as_ref()
                    .is_some_and(|deployment| deployment.profile == target.profile)
            })
        {
            let composition = &mut binding.composition;
            for member in composition
                .children
                .iter_mut()
                .chain(&mut composition.bank)
                .chain(composition.double_press.iter_mut())
                .chain(composition.hold.iter_mut())
                .filter(|member| member.id == control)
            {
                member.settings.clone_from(settings);
            }
        }
    }
}

pub(super) fn apply_plugin_profile_switch(
    snapshot: &Snapshot,
    connection: &mut RuntimeConnection,
    ownership: &mut PluginOwnership,
    installation: &str,
    device: Option<&ActionDeviceId>,
    profile_name: Option<&str>,
    page: Option<u32>,
) -> bool {
    if device.is_some_and(|device| device.as_str() != connection.device_id.as_str()) {
        return false;
    }
    let Some(collection) = snapshot
        .catalog
        .state()
        .collections
        .get(&connection.device_id)
    else {
        return false;
    };
    let Some(profile_name) = profile_name else {
        let Some(current) = ownership.profile.as_ref() else {
            return false;
        };
        if current.installation.as_deref() != Some(installation) {
            return false;
        }
        if let Some(name) = current.profile_name.as_ref() {
            ownership.pages.insert(
                // clone: page memory owns the profile name after the current target borrow.
                (installation.to_owned(), name.clone()),
                // clone: page memory and the current target independently own the page id.
                current.page_id.clone(),
            );
        }
        let restored = ownership.previous.pop();
        ownership.profile = restored.filter(|target| target.installation.is_some());
        return true;
    };
    let sdk_type = sdk_device_type(runtime_descriptor(connection), connection.virtual_device)
        .unwrap_or(u8::MAX);
    let Some((profile_id, profile)) = collection.profiles.iter().find(|(_, profile)| {
        profile.bundle_source.as_ref().is_some_and(|source| {
            source.installation_id.as_str() == installation
                && source.profile_name.as_str() == profile_name
                && u8::try_from(source.device_type.get()).ok() == Some(sdk_type)
        })
    }) else {
        return false;
    };
    let indexed_page = page
        .and_then(|page| usize::try_from(page).ok())
        .and_then(|page| profile.layout.pages.get(page));
    let first_available = || profile.layout.first_available_page().map(|page| &page.id);
    let selected_page = match indexed_page {
        Some(page) if page.invalid.is_none() => Some(&page.id),
        Some(_) => first_available(),
        None => ownership
            .pages
            .get(&(installation.to_owned(), profile_name.to_owned()))
            .filter(|page| profile.layout.page(page).is_some())
            .or_else(first_available),
    }
    .cloned();
    let Some(page_id) = selected_page else {
        return false;
    };
    let different = ownership.profile.as_ref().is_none_or(|current| {
        current.installation.as_deref() != Some(installation)
            || current.profile_name.as_deref() != Some(profile_name)
    });
    if different {
        // clone: the back stack retains the previous runtime target independently.
        let previous = ownership.profile.clone().or_else(|| {
            Some(PluginProfileTarget {
                installation: None,
                profile_name: None,
                // clone: the back-stack target owns the catalogue selection ids.
                profile_id: collection.live_profile_id.clone()?,
                // clone: the back-stack target owns the catalogue selection ids.
                page_id: collection.live_page_id.clone()?,
            })
        });
        if let Some(previous) = previous {
            ownership.previous.push(previous);
        }
    }
    ownership.profile = Some(PluginProfileTarget {
        installation: Some(installation.to_owned()),
        profile_name: Some(profile_name.to_owned()),
        // clone: current target and catalogue own the profile id independently.
        profile_id: profile_id.clone(),
        // clone: current target and page memory own the selected page independently.
        page_id: page_id.clone(),
    });
    ownership
        .pages
        .insert((installation.to_owned(), profile_name.to_owned()), page_id);
    true
}

pub(super) fn apply_provider_navigation(
    snapshot: &Snapshot,
    connection: &mut RuntimeConnection,
    ownership: &mut PluginOwnership,
    target: &myxstream_actions::events::NavigationTarget,
) -> bool {
    use myxstream_actions::events::NavigationTarget;

    if matches!(target, NavigationTarget::Back) {
        let Some(current) = ownership.profile.as_ref() else {
            return false;
        };
        // clone: switching mutates the connection after this current-target borrow.
        let Some(installation) = current.installation.clone() else {
            return false;
        };
        return apply_plugin_profile_switch(
            snapshot,
            connection,
            ownership,
            &installation,
            None,
            None,
            None,
        );
    }
    let Some((profile_id, page_id)) = ownership.selected_ids(snapshot, &connection.device_id)
    else {
        return false;
    };
    let Some(profile) = snapshot
        .catalog
        .state()
        .collections
        .get(&connection.device_id)
        .and_then(|collection| collection.profiles.get(&profile_id))
    else {
        return false;
    };
    let pages: Vec<_> = profile
        .layout
        .pages
        .iter()
        .filter(|page| page.invalid.is_none())
        .collect();
    let current = pages
        .iter()
        .position(|page| page.id == page_id)
        .unwrap_or(0);
    let next = match target {
        NavigationTarget::PreviousPage => current
            .checked_sub(1)
            .unwrap_or(pages.len().saturating_sub(1)),
        NavigationTarget::NextPage => (current + 1) % pages.len().max(1),
        NavigationTarget::Page(page) => {
            let Some(index) = pages
                .iter()
                .position(|candidate| candidate.id.as_str() == page)
            else {
                return false;
            };
            index
        }
        NavigationTarget::Back => return false,
    };
    if next == current {
        return false;
    }
    let Some(page) = pages.get(next) else {
        return false;
    };
    if let Some(current) = ownership.profile.as_mut() {
        // clone: current target and page memory independently own the page id.
        current.page_id = page.id.clone();
        if let (Some(installation), Some(profile_name)) =
            (current.installation.as_ref(), current.profile_name.as_ref())
        {
            ownership.pages.insert(
                // clone: page memory owns keys beyond the borrowed current target.
                (installation.clone(), profile_name.clone()),
                // clone: page memory owns the catalogue page id after this borrow.
                page.id.clone(),
            );
        }
        true
    } else {
        false
    }
}

pub(super) fn runtime_descriptor(
    connection: &RuntimeConnection,
) -> Option<&'static myxstream_deck_model::device::DeviceDescriptor> {
    myxstream_deck_model::device::by_vid_pid(connection.info.vendor_id, connection.info.product_id)
}

pub(super) fn forget_profile_switches(ownership: &mut PluginOwnership, installation: &str) {
    if ownership
        .profile
        .as_ref()
        .is_some_and(|target| target.installation.as_deref() == Some(installation))
    {
        // Revoking drops the active override and its restoration stack,
        // returning to normal selection.
        ownership.profile = None;
        ownership.previous.clear();
    } else {
        ownership
            .previous
            .retain(|target| target.installation.as_deref() != Some(installation));
    }
    ownership
        .pages
        .retain(|(owner, _), _| owner != installation);
}

#[expect(
    clippy::too_many_lines,
    reason = "the exhaustive SDK command matrix keeps each command's slot semantics visible"
)]
pub(super) fn apply_plugin_presentation(
    snapshot: &Snapshot,
    connection: &mut RuntimeConnection,
    ownership: &PluginOwnership,
    context: &str,
    slot: Option<(SlotKind, u8)>,
    command: &OutputCommand,
) -> bool {
    let Some((kind, index)) = slot else {
        return false;
    };
    let control = stored_plugin_control(snapshot, connection, ownership, context, (kind, index));
    let states_len = control
        .map_or(0, |control| control.states.len())
        .min(MAX_STATES);
    let Some(display) = connection.plugin_presentations.get_mut(context) else {
        return false;
    };
    let states_len = if display.manifest_states.is_empty() {
        states_len
    } else {
        display.manifest_states.len().min(MAX_STATES)
    };
    let display = Arc::make_mut(display);
    match command {
        OutputCommand::SetTitle { title, state, .. } if kind == SlotKind::Key => display
            .set_override(
                states_len,
                *state,
                |state| &mut state.title,
                title.as_deref(),
            ),
        OutputCommand::SetTitle { title, .. } if kind == SlotKind::Dial => display
            .feedback
            .as_mut()
            .filter(|feedback| feedback.has_text_title())
            .is_some_and(|feedback| feedback.write_value("title", title.as_deref())),
        OutputCommand::SetImage {
            image,
            state,
            package_root,
            ..
        } if kind == SlotKind::Key => {
            let value = image.as_deref().filter(|value| !value.trim().is_empty());
            let changed = display.set_override(states_len, *state, |state| &mut state.image, value);
            if changed && value.is_some() {
                display.image_root = Some(package_root.to_owned());
            }
            changed
        }
        OutputCommand::SetState(state) if kind == SlotKind::Key => {
            if usize::from(*state) >= states_len {
                tracing::debug!("provider display state out of range");
                return false;
            }
            if display.state == *state {
                return false;
            }
            display.state = *state;
            true
        }
        OutputCommand::SetFeedback {
            values,
            package_root,
        } if kind == SlotKind::Dial => {
            let Some(feedback) = display.feedback.as_mut() else {
                return false;
            };
            let changed = merge_feedback_values(&mut feedback.values, values);
            feedback.package_root.clone_from(package_root);
            changed
        }
        OutputCommand::SetFeedbackLayout {
            reference,
            document,
            package_root,
            initial,
        } if kind == SlotKind::Dial => {
            display.picture_stamps.clear();
            let mut feedback = PluginFeedback {
                pictures: BTreeMap::new(),
                // clone: runtime feedback owns the layout reference after the command borrow.
                reference: reference.clone(),
                // clone: runtime feedback owns the validated custom document.
                document: document.clone(),
                values: myxstream_actions::Settings::new(),
                // clone: deferred feedback image resolution retains the installed package root.
                package_root: package_root.clone(),
            };
            if *initial && let Some(previous) = display.feedback.take() {
                feedback.keep_compatible_values(previous);
            }
            display.feedback = Some(feedback);
            display.feedback_version = connection
                .context_bindings
                .get(context)
                .and_then(|binding| binding.deployment.as_ref())
                .and_then(|deployment| deployment.package_version.as_deref())
                .map(str::to_owned);
            true
        }
        OutputCommand::ShowOk | OutputCommand::ShowAlert => {
            let mark = if matches!(command, OutputCommand::ShowOk) {
                PluginResult::Ok
            } else {
                PluginResult::Alert
            };
            display.result = Some((mark, tokio::time::Instant::now() + Duration::from_secs(3)));
            true
        }
        OutputCommand::SetTriggerDescription {
            trigger,
            description,
        } if kind == SlotKind::Dial => {
            if description.is_empty() {
                display.triggers.remove(trigger);
            } else {
                // clone: presentation state owns the plugin description after this command.
                display.triggers.insert(*trigger, description.clone());
            }
            true
        }
        OutputCommand::SetState(_)
        | OutputCommand::SetTitle { .. }
        | OutputCommand::SetImage { .. }
        | OutputCommand::SetFeedback { .. }
        | OutputCommand::SetFeedbackLayout { .. }
        | OutputCommand::SetTriggerDescription { .. }
        | OutputCommand::SwitchProfile { .. }
        | OutputCommand::Navigate(_)
        | OutputCommand::SetSettings { .. }
        | OutputCommand::GetSettings
        | OutputCommand::SetGlobalSettings(_)
        | OutputCommand::GetGlobalSettings
        | OutputCommand::SetResources { .. }
        | OutputCommand::GetResources { .. }
        | OutputCommand::OpenUrl(_)
        | OutputCommand::ToPropertyInspector(_)
        | OutputCommand::Log(_)
        | OutputCommand::Present(_) => false,
    }
}

pub(super) fn stored_plugin_control<'a>(
    snapshot: &'a Snapshot,
    connection: &RuntimeConnection,
    ownership: &PluginOwnership,
    context: &str,
    (kind, index): (SlotKind, u8),
) -> Option<&'a myxstream_deck_model::codec::deck_state::Control> {
    let selection = ownership.selected_ids(snapshot, &connection.device_id);
    live_control_at(
        snapshot,
        &connection.device_id,
        kind,
        index,
        selection.as_ref(),
    )
    .and_then(|control| control_for_context(control, context))
}

pub(super) fn control_for_context<'a>(
    control: &'a myxstream_deck_model::codec::deck_state::Control,
    context: &str,
) -> Option<&'a myxstream_deck_model::codec::deck_state::Control> {
    if control.id.as_str() == context {
        return Some(control);
    }
    control
        .children
        .iter()
        .find_map(|child| control_for_context(child, context))
        .or_else(|| {
            control.dial_bank.as_ref().and_then(|bank| {
                bank.members
                    .iter()
                    .find_map(|member| control_for_context(member, context))
            })
        })
}

pub(super) fn merge_feedback_values(
    current: &mut myxstream_actions::Settings,
    updates: &myxstream_actions::Settings,
) -> bool {
    let mut changed = false;
    for (key, update) in updates {
        let Some(fields) = update.as_object() else {
            continue;
        };
        let entry = current
            .entry(key.to_owned())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        let Some(existing) = entry.as_object_mut() else {
            continue;
        };
        let mut refused_colour = false;
        for (field, value) in fields {
            if matches!(field.as_str(), "font" | "range")
                && let Some(update) = value.as_object()
            {
                let nested = existing
                    .entry(field.to_owned())
                    .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
                if let Some(nested) = nested.as_object_mut() {
                    for (attribute, value) in update {
                        if nested.get(attribute) != Some(value) {
                            nested.insert(attribute.to_owned(), value.to_owned());
                            changed = true;
                        }
                    }
                }
                continue;
            }
            if !crate::render_scheduler::valid_feedback_colour(field, value) {
                refused_colour = true;
            } else if existing.get(field) != Some(value) {
                existing.insert(field.to_owned(), value.to_owned());
                changed = true;
            }
        }
        if refused_colour {
            tracing::debug!(%key, reason = "invalid-colour", "plugin feedback refused");
        }
    }
    changed
}

pub(super) fn apply_ungated_presentation(
    connection: &mut RuntimeConnection,
    context: &str,
    slot: Option<(SlotKind, u8)>,
    mut presentation: Arc<NativePresentation>,
    reduced_motion: bool,
) -> bool {
    if let Some((SlotKind::Dial, dial)) = slot {
        connection.pending_levels.remove(&dial);
    }
    remember_profile_state(connection, context, presentation.state);
    // Every new provider sequence is one answer start, success or failure.
    // The outcome is the provider's explicit result, never inferred from
    // whether a status text shows.
    if let Some(myxstream_actions::presentation::KeyComposition::Trigger {
        feedback: Some(feedback),
        ..
    }) = presentation.key_composition.as_ref()
        && connection.trigger_feedback_generations.get(context) != Some(&feedback.generation)
    {
        connection.next_trigger_feedback_seq =
            connection.next_trigger_feedback_seq.wrapping_add(1).max(1);
        let seq = Count::new(connection.next_trigger_feedback_seq).unwrap_or(Count::MAX);
        connection
            .trigger_feedback_generations
            .insert(context.to_owned(), feedback.generation);
        connection.trigger_feedback_signals.insert(
            context.to_owned(),
            LiveTriggerFeedback {
                slot: feedback.slot,
                seq,
                outcome: if feedback.failed {
                    LiveTriggerOutcome::Failure
                } else {
                    LiveTriggerOutcome::Success
                },
            },
        );
    }
    let suppresses_frame = reduced_motion
        && matches!(
            presentation.key_composition,
            Some(myxstream_actions::presentation::KeyComposition::Trigger {
                feedback: Some(_),
                ..
            })
        );
    if reduced_motion {
        let value = Arc::make_mut(&mut presentation);
        suppress_trigger_feedback(value);
    }
    let changed = connection
        .presentations
        .get(context)
        .is_none_or(|current| current.as_ref() != presentation.as_ref());
    connection
        .presentations
        .insert(context.to_owned(), presentation);
    if suppresses_frame { changed } else { true }
}

/// Records `state` as the presented state of `context` when its provider
/// declared profile-scoped state memory, within the action's
/// declared state count.
pub(super) fn remember_profile_state(
    connection: &mut RuntimeConnection,
    context: &str,
    state: u16,
) {
    if let Some(scope) = connection.profile_state_contexts.get(context).copied() {
        let state = state.min(scope.last);
        let Some(mut binding) = connection.context_bindings.get(context).cloned() else {
            return;
        };
        binding.state = None;
        connection.profile_states.insert(
            context.to_owned(),
            RememberedProfileState {
                state,
                lifetime: scope.lifetime,
                binding,
            },
        );
        // The provider that owns this deployed context reported the new
        // state. Retain it in the binding already announced to that provider
        // so N4 memory cannot turn feedback into another WillAppear and fence
        // the run that produced it. A real binding or lifetime change still
        // differs and follows the ordinary lifecycle path.
        if let Some(binding) = connection.context_bindings.get_mut(context) {
            binding.state = Some(state);
        }
    }
}

pub(super) fn suppress_trigger_feedback(presentation: &mut NativePresentation) {
    if let Some(myxstream_actions::presentation::KeyComposition::Trigger { feedback, .. }) =
        presentation.key_composition.as_mut()
    {
        *feedback = None;
    }
}

/// Returns whether the deck needs a render. While a render of the deck is in
/// flight a level-only change waits in the gate; non-level
/// feedback still renders.
pub(super) fn apply_volume_presentation(
    connection: &mut RuntimeConnection,
    context: &str,
    dial: u8,
    level: u8,
    mut presentation: NativePresentation,
    levels: &mut LiveLevelGate,
    now: Duration,
) -> bool {
    let defer = connection.render_in_flight();
    let current = connection.presentations.get(context);
    let non_level_changed =
        current.is_none_or(|current| !volume_equal_ignoring_level(current, &mut presentation));
    let presentation = Arc::new(presentation);
    connection
        .pending_levels
        .insert(dial, Arc::clone(&presentation)); // clone: the trailing edge retains the latest whole dial presentation.
    match levels.admit(
        connection.info.serial.as_str(),
        dial,
        f32::from(level) / f32::from(LEVEL_STEPS),
        now,
        defer,
    ) {
        // A tick writes every pending dial of the device, this one included,
        // so its whole presentation is applied with the others. A level-only
        // change asks for a level render (writer priority).
        LevelAdmission::Ready(ready) => {
            let changed = ready.iter().fold(false, |changed, (written, _level)| {
                apply_pending_level(connection, *written) || changed
            });
            if changed && !non_level_changed {
                connection.render_class.mark_level();
            }
            changed
        }
        LevelAdmission::Unchanged => {
            connection.pending_levels.remove(&dial);
            connection
                .presentations
                .insert(context.to_owned(), presentation);
            // The displayed level is unchanged: while a render is in flight
            // only non-level feedback needs another one.
            !defer || non_level_changed
        }
        LevelAdmission::Deferred if non_level_changed => {
            let visible = current.map_or_else(
                || Arc::clone(&presentation), // clone: the visible slot shares this immutable presentation.
                |current| Arc::new(volume_with_level_from(&presentation, current)),
            );
            connection.presentations.insert(context.to_owned(), visible);
            true
        }
        LevelAdmission::Deferred => false,
    }
}

fn volume_equal_ignoring_level(
    current: &NativePresentation,
    incoming: &mut NativePresentation,
) -> bool {
    let (Some(NativeFace::VolumeDial(current_face)), Some(NativeFace::VolumeDial(incoming_face))) =
        (&current.face, &mut incoming.face)
    else {
        return false;
    };
    let incoming_level = std::mem::replace(&mut incoming_face.level, current_face.level);
    let equal = current == &*incoming;
    if let Some(NativeFace::VolumeDial(face)) = &mut incoming.face {
        face.level = incoming_level;
    }
    equal
}

fn volume_with_level_from(
    presentation: &NativePresentation,
    current: &NativePresentation,
) -> NativePresentation {
    let mut presentation = presentation.clone(); // clone: immediate non-level feedback retains the currently admitted meter value.
    let current_level = match current.face.as_ref() {
        Some(NativeFace::VolumeDial(face)) => face.level,
        _ => None,
    };
    if let Some(NativeFace::VolumeDial(face)) = presentation.face.as_mut() {
        face.level = current_level;
    }
    presentation
}

pub(super) fn apply_pending_level(connection: &mut RuntimeConnection, dial: u8) -> bool {
    let Some(presentation) = connection.pending_levels.remove(&dial) else {
        return false;
    };
    let Some((context, _)) = connection.context_slots.iter().find(|(context, slot)| {
        **slot == (SlotKind::Dial, dial)
            && connection
                .context_bindings
                .get(*context)
                .is_none_or(|binding| !binding.is_in_multi_action)
    }) else {
        return false;
    };
    connection
        .presentations
        .insert(context.to_owned(), presentation);
    #[cfg(test)]
    {
        connection.level_renders = connection.level_renders.wrapping_add(1);
    }
    true
}

pub(super) const fn wire_kind(kind: SlotKind) -> WireSlotKind {
    match kind {
        SlotKind::Key => WireSlotKind::Key,
        SlotKind::Dial => WireSlotKind::Dial,
        SlotKind::Infobar => WireSlotKind::Infobar,
    }
}

pub(super) fn live_control<'a>(
    snapshot: &'a Snapshot,
    connection: &RuntimeConnection,
    kind: SlotKind,
    index: u8,
) -> Option<&'a myxstream_deck_model::codec::deck_state::Control> {
    let collection = snapshot
        .catalog
        .state()
        .collections
        .get(&connection.device_id)?;
    let profile = collection
        .profiles
        .get(connection.deployed_profile.as_ref()?)?;
    let page = profile.layout.page(connection.deployed_page.as_ref()?)?;
    match kind {
        SlotKind::Key => page.keys.get(usize::from(index)),
        SlotKind::Dial => page.dials.get(usize::from(index)),
        SlotKind::Infobar => (index == 0).then_some(&page.infobar),
    }
    .and_then(Option::as_deref)
}

pub(super) fn live_control_at<'a>(
    snapshot: &'a Snapshot,
    device_id: &myxstream_core::values::Id,
    kind: SlotKind,
    index: u8,
    selection: Option<&(myxstream_core::values::Id, myxstream_core::values::Id)>,
) -> Option<&'a myxstream_deck_model::codec::deck_state::Control> {
    let collection = snapshot.catalog.state().collections.get(device_id)?;
    let profile_id = selection
        .map(|selection| &selection.0)
        .or(collection.live_profile_id.as_ref())?;
    let page_id = selection
        .map(|selection| &selection.1)
        .or(collection.live_page_id.as_ref())?;
    let profile = collection.profiles.get(profile_id)?;
    let page = profile.layout.page(page_id)?;
    match kind {
        SlotKind::Key => page.keys.get(usize::from(index)),
        SlotKind::Dial => page.dials.get(usize::from(index)),
        SlotKind::Infobar => (index == 0).then_some(&page.infobar),
    }
    .and_then(Option::as_deref)
}

pub(super) fn deployed_snapshot_needs(
    providers: &ProviderIndex,
    snapshot: &Snapshot,
    device_id: &myxstream_core::values::Id,
    target: Option<&DeployedTarget>,
) -> BTreeSet<String> {
    fn visit(
        providers: &ProviderIndex,
        control: &myxstream_deck_model::codec::deck_state::Control,
        needs: &mut BTreeSet<String>,
    ) {
        if let Some(provider) = providers.find(control) {
            let action = ActionId {
                plugin: myxstream_actions::PluginUuid::new(control.action.plugin.as_str()),
                action: myxstream_actions::ActionUuid::new(control.action.uuid.as_str()),
            };
            needs.extend(provider.runtime_snapshot_needs(&action, &control.settings));
        }
        for child in &control.children {
            visit(providers, child, needs);
        }
        for gesture in [
            control.gestures.double_press.as_ref(),
            control.gestures.hold.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if let myxstream_deck_model::codec::deck_state::GestureKind::Action { control } =
                &gesture.kind
            {
                visit(providers, control, needs);
            }
        }
        if let Some(bank) = &control.dial_bank {
            for member in &bank.members {
                visit(providers, member, needs);
            }
        }
    }

    let mut needs = BTreeSet::new();
    let Some(target) = target else {
        return needs;
    };
    let Some(page) = snapshot
        .catalog
        .state()
        .collections
        .get(device_id)
        .and_then(|collection| collection.profiles.get(&target.profile_id))
        .and_then(|profile| profile.layout.page(&target.page_id))
    else {
        return needs;
    };
    for control in page
        .keys
        .iter()
        .chain(&page.dials)
        .filter_map(Option::as_deref)
    {
        visit(providers, control, &mut needs);
    }
    needs
}

pub(super) fn navigate_plugin_page(
    snapshot: &Snapshot,
    device_id: &myxstream_core::values::Id,
    ownership: &mut PluginOwnership,
    page_id: myxstream_core::values::Id,
) -> bool {
    let owns_display = ownership.profile.as_ref().is_some_and(|current| {
        ownership
            .selected_target(snapshot, device_id)
            .is_some_and(|selected| {
                selected.profile_id == current.profile_id && selected.page_id == current.page_id
            })
    });
    if owns_display && let Some(current) = ownership.profile.as_mut() {
        current.page_id = page_id.clone(); // clone: current selection and page memory own the id.
        if let (Some(installation), Some(profile_name)) =
            (current.installation.as_ref(), current.profile_name.as_ref())
        {
            ownership.pages.insert(
                (installation.clone(), profile_name.clone()), // clone: page memory owns both keys.
                page_id,
            );
        }
        return true;
    }
    false
}

pub(super) async fn navigate_relative(
    engine: &Handle,
    runtime: &DeviceRuntime,
    snapshot: &Snapshot,
    connection: &mut RuntimeConnection,
    swipe: Swipe,
) -> Result<(), DeckError> {
    let target = runtime
        .selected_target_for(snapshot, &connection.device_id)?
        .ok_or(DeckError::NothingLive)?;
    let collection = snapshot
        .catalog
        .state()
        .collections
        .get(&connection.device_id)
        .ok_or(DeckError::NothingLive)?;
    let profile = collection
        .profiles
        .get(&target.profile_id)
        // clone: the error carries the missing resolved profile identity.
        .ok_or_else(|| DeckError::UnknownProfile(target.profile_id.clone()))?;
    let pages: Vec<_> = profile
        .layout
        .pages
        .iter()
        .filter(|page| page.invalid.is_none())
        .collect();
    let current = pages
        .iter()
        .position(|page| page.id == target.page_id)
        .unwrap_or(0);
    if pages.is_empty() {
        return Err(DeckError::LastPage);
    }
    let count = pages.len();
    let next = match swipe {
        Swipe::Next => (current + 1) % count,
        Swipe::Previous => current.checked_sub(1).unwrap_or(count - 1),
    };
    let page_id = pages
        .get(next)
        .ok_or(DeckError::LastPage)?
        .id
        // clone: relative navigation keeps the selected page after layout lookup.
        .clone();
    // clone: override state and the fallback engine request may both consume the page.
    let navigated_plugin = runtime.with_plugin_ownership(&connection.device_id, |ownership| {
        // clone: override navigation and the fallback engine request may both need the page.
        navigate_plugin_page(snapshot, &connection.device_id, ownership, page_id.clone())
    })?;
    if navigated_plugin {
        return Ok(());
    }
    engine
        .navigate_profile(myxstream_ipc::dto::deck::profile::NavigateParams {
            // clone: the navigation request owns the connection's device identity.
            device_id: DeviceId::new(connection.device_id.clone()),
            page_id,
            expected_revision: None,
        })
        .await?;
    Ok(())
}

pub(super) fn relative_navigation_available(
    runtime: &DeviceRuntime,
    snapshot: &Snapshot,
    connection: &RuntimeConnection,
) -> Result<bool, DeckError> {
    let Some(target) = runtime.selected_target_for(snapshot, &connection.device_id)? else {
        return Ok(false);
    };
    Ok(profile_has_relative_page(
        snapshot.catalog.state(),
        &connection.device_id,
        &target.profile_id,
    ))
}

pub(super) fn profile_has_relative_page(
    state: &myxstream_deck_model::codec::deck_state::DeckState,
    device_id: &myxstream_core::values::Id,
    profile_id: &myxstream_core::values::Id,
) -> bool {
    state
        .collections
        .get(device_id)
        .and_then(|collection| collection.profiles.get(profile_id))
        .is_some_and(|profile| {
            profile.invalid.is_none()
                && profile
                    .layout
                    .pages
                    .iter()
                    .filter(|page| page.invalid.is_none())
                    .nth(1)
                    .is_some()
        })
}

pub(super) fn start_page_swipe(
    engine: &Handle,
    runtime: &DeviceRuntime,
    snapshot: &Snapshot,
    connection: &mut RuntimeConnection,
    swipe: Swipe,
    tasks: &mut tokio::task::JoinSet<SwipeCompletion>,
) -> Result<bool, DeckError> {
    if connection.swipe_in_flight {
        runtime.diagnostics.swipe_suppressed();
        return Ok(false);
    }
    let target = runtime
        .selected_target_for(snapshot, &connection.device_id)?
        .ok_or(DeckError::NothingLive)?;
    let profile = snapshot
        .catalog
        .state()
        .collections
        .get(&connection.device_id)
        .and_then(|collection| collection.profiles.get(&target.profile_id))
        // clone: the swipe error carries the missing deployed profile identity.
        .ok_or_else(|| DeckError::UnknownProfile(target.profile_id.clone()))?;
    let pages: Vec<_> = profile
        .layout
        .pages
        .iter()
        .filter(|page| page.invalid.is_none())
        .collect();
    let current = pages
        .iter()
        .position(|page| page.id == target.page_id)
        .unwrap_or(0);
    let count = pages.len();
    if count == 0 {
        return Err(DeckError::LastPage);
    }
    let next = match swipe {
        Swipe::Next => (current + 1) % count,
        Swipe::Previous => current.checked_sub(1).unwrap_or(count - 1),
    };
    let page_id = pages
        .get(next)
        .ok_or(DeckError::LastPage)?
        .id
        // clone: swipe navigation keeps the selected page after layout lookup.
        .clone();
    // clone: override state and the spawned engine request both need the page.
    let navigated_plugin = runtime.with_plugin_ownership(&connection.device_id, |ownership| {
        // clone: override navigation and the spawned fallback request may both need the page.
        navigate_plugin_page(snapshot, &connection.device_id, ownership, page_id.clone())
    })?;
    if navigated_plugin {
        return Ok(true);
    }

    connection.swipe_in_flight = true;
    // clone: the swipe task owns an engine handle independently of the actor.
    let engine = engine.clone();
    let serial = connection.info.serial.as_str().to_owned();
    let generation = connection.info.generation;
    // clone: the swipe task owns the device identity after this borrow ends.
    let device_id = connection.device_id.clone();
    tasks.spawn(async move {
        let result = engine
            .navigate_profile(myxstream_ipc::dto::deck::profile::NavigateParams {
                device_id: DeviceId::new(device_id),
                page_id,
                expected_revision: None,
            })
            .await
            .map(|_| ());
        SwipeCompletion {
            serial,
            generation,
            result,
        }
    });
    Ok(false)
}

pub(super) fn dispatch_gesture(
    snapshot: &Snapshot,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    connection: &RuntimeConnection,
    kind: SlotKind,
    index: u8,
    event: GestureEvent,
) {
    let Some(control) = live_control(snapshot, connection, kind, index) else {
        return;
    };
    let Some(provider) = providers.find(control) else {
        return;
    };
    let event = match event {
        GestureEvent::KeyDown => ActionInput::KeyDown,
        GestureEvent::KeyUp => ActionInput::KeyUp,
        GestureEvent::DialDown => ActionInput::DialDown,
        GestureEvent::DialUp => ActionInput::DialUp,
        GestureEvent::DialRotate { ticks, pressed } => ActionInput::DialRotate { ticks, pressed },
        GestureEvent::TouchTap { x, y } => ActionInput::TouchTap {
            position: myxstream_actions::events::TouchPoint { x, y },
        },
        GestureEvent::TouchLong { x, y } => ActionInput::TouchLong {
            position: myxstream_actions::events::TouchPoint { x, y },
        },
    };
    let context = provider.deployment_context(connection.device_id.as_str(), control.id.as_str());
    let _accepted = gestures.try_deliver(&provider, context, event);
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(super) use fixture_tests::test_volume_level;
