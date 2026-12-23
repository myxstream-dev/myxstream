//! Context deployment, stored contexts and disappearance handling.

use super::{
    ActionDeviceId, ActionInput, ActionProvider, Arc, Assignment, BTreeMap, BTreeSet,
    ContextBinding, ContextId, LIFECYCLE_TIMEOUT, PluginKeys, PluginPresentation,
    ProfileStateContext, ProviderGestureQueue, ProviderIndex, RuntimeConnection, SlotKind,
    Snapshot, StoredSlotKind, deployed_context_binding, plugin_presentation, provider_device_info,
};

#[expect(
    clippy::too_many_lines,
    reason = "deployment diffing keeps lifecycle fences and retry state in one ordered transaction"
)]
pub(in super::super) async fn deploy_contexts_with_key_layers(
    snapshot: &Snapshot,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
    connection: &mut RuntimeConnection,
    plugin_keys: Option<&PluginKeys>,
) {
    // Preserve slot order independently of the persisted context ids.
    let mut desired = Vec::new();
    connection.context_retry_at = None;
    let mut stopped_displays = BTreeMap::new();
    let mut desired_bindings = BTreeMap::new();
    let mut desired_slots = BTreeMap::new();
    let mut desired_profile_state_contexts = BTreeMap::new();
    let Some(collection) = snapshot
        .catalog
        .state()
        .collections
        .get(&connection.device_id)
    else {
        disappear_contexts(gestures, connection).await;
        return;
    };
    let Some(profile) = connection
        .deployed_profile
        .as_ref()
        .and_then(|profile| collection.profiles.get(profile))
    else {
        disappear_contexts(gestures, connection).await;
        return;
    };
    if !connection.profile_states.is_empty() {
        let mut live_profile_states = BTreeSet::new();
        for page in &profile.layout.pages {
            for control in page
                .keys
                .iter()
                .chain(&page.dials)
                .chain(std::iter::once(&page.infobar))
                .filter_map(Option::as_deref)
            {
                if providers.profile_state_policy(control).is_some() {
                    live_profile_states.insert(control.id.as_str());
                }
            }
        }
        connection
            .profile_states
            .retain(|control, _| live_profile_states.contains(control.as_str()));
    }
    let Some(page) = connection
        .deployed_page
        .as_ref()
        .and_then(|page| profile.layout.page(page))
    else {
        disappear_contexts(gestures, connection).await;
        return;
    };
    // The Infobar's control is deployed like a dial's: its provider
    // presents the window face.
    for (kind, controls) in [
        (SlotKind::Key, page.keys.as_slice()),
        (SlotKind::Dial, page.dials.as_slice()),
        (SlotKind::Infobar, std::slice::from_ref(&page.infobar)),
    ] {
        for (index, control) in controls.iter().enumerate() {
            let Some(control) = control.as_deref() else {
                continue;
            };
            if control.invalid_in_tree().is_some() {
                continue;
            }
            let Some(provider) = providers.find(control) else {
                if matches!(kind, SlotKind::Key | SlotKind::Dial)
                    && let (Some(keys), Some(profile)) =
                        (plugin_keys, connection.deployed_profile.as_ref())
                {
                    let assignment =
                        Assignment::from_control(&connection.device_id, profile, &page.id, control);
                    let mut display = PluginPresentation::new(
                        u16::try_from(control.initial_state.get()).unwrap_or_default(),
                    );
                    if keys.restore(&assignment, &mut display, control.states.len()) {
                        stopped_displays.insert(control.id.as_str().to_owned(), Arc::new(display));
                    }
                }
                continue;
            };
            let context = control.id.as_str().to_owned();
            let Ok(mut binding) = deployed_context_binding(
                snapshot,
                providers,
                &connection.device_id,
                control,
                kind,
                u8::try_from(index).unwrap_or(u8::MAX),
            ) else {
                continue;
            };
            binding.deployment = Some(Box::new(deployment_identity(
                connection
                    .deployed_profile
                    .as_ref()
                    .map_or("", myxstream_core::values::Id::as_str),
                page.id.as_str(),
                kind,
                index,
            )));
            if let Some(policy) = providers.profile_state_policy(control) {
                let lifetime = snapshot
                    .control_lifetime(&connection.device_id, &control.id)
                    .unwrap_or(snapshot.revision);
                let mut memory_binding = binding.clone(); // clone: opaque state-memory identity is retained across hidden deployments.
                memory_binding.state = None;
                let remembered = connection
                    .profile_states
                    .get(&context)
                    .filter(|remembered| {
                        remembered.lifetime == lifetime
                            && (!policy.reset_on_binding_change
                                || remembered.binding == memory_binding)
                    })
                    .map_or(0, |remembered| remembered.state);
                if connection
                    .profile_states
                    .get(&context)
                    .is_some_and(|remembered| {
                        remembered.lifetime != lifetime
                            || (policy.reset_on_binding_change
                                && remembered.binding != memory_binding)
                    })
                {
                    connection.profile_states.remove(&context);
                }
                binding.state = Some(remembered.min(policy.last));
                desired_profile_state_contexts.insert(
                    context.clone(), // clone: the state-memory index and deployment maps share this context key.
                    ProfileStateContext {
                        last: policy.last,
                        lifetime,
                    },
                );
            }
            desired_slots.insert(
                context.clone(), // clone: context keys both provider and physical-slot registries.
                (kind, u8::try_from(index).unwrap_or(u8::MAX)),
            );
            desired_bindings.insert(
                context.clone(), // clone: provider and binding registries share the persisted context id.
                binding,
            );
            desired.push((context, provider));

            let Some(container) = providers.container_controller(control) else {
                continue;
            };
            let children = control.children.iter().chain(
                control
                    .dial_bank
                    .iter()
                    .flat_map(|bank| bank.members.iter()),
            );
            for child in children {
                let Some(child_provider) = providers.find_multi_action(child, container) else {
                    continue;
                };
                let Ok(mut child_binding) = deployed_context_binding(
                    snapshot,
                    providers,
                    &connection.device_id,
                    child,
                    kind,
                    u8::try_from(index).unwrap_or(u8::MAX),
                ) else {
                    continue;
                };
                child_binding.deployment = Some(Box::new(deployment_identity(
                    connection
                        .deployed_profile
                        .as_ref()
                        .map_or("", myxstream_core::values::Id::as_str),
                    page.id.as_str(),
                    kind,
                    index,
                )));
                child_binding.is_in_multi_action = true;
                child_binding.composition = Box::default();
                let child_context = child.id.as_str().to_owned();
                desired_slots.insert(
                    // clone: slot and binding maps share the persisted context key.
                    child_context.clone(),
                    (kind, u8::try_from(index).unwrap_or(u8::MAX)),
                );
                // clone: the provider map receives the final owned context key.
                desired_bindings.insert(child_context.clone(), child_binding);
                desired.push((child_context, child_provider));
            }
        }
    }

    let mut old_contexts = std::mem::take(&mut connection.contexts);
    let old_bindings = std::mem::take(&mut connection.context_bindings);
    let old_slots = std::mem::take(&mut connection.context_slots);
    let mut deployed = BTreeMap::new();
    let mut deployed_bindings = BTreeMap::new();
    let mut deployed_slots = BTreeMap::new();

    // All changed placements go away in old slot order before any new
    // placement appears. A plug-in may identify its visible grid by slot.
    let mut replaces = BTreeSet::new();
    let mut unchanged = BTreeSet::new();
    for (context, provider) in &desired {
        let Some((binding, slot)) = desired_bindings
            .get_mut(context)
            .zip(desired_slots.get(context))
        else {
            continue;
        };
        if let Some(deployment) = binding.deployment.as_mut() {
            deployment.provider_generation = provider.deployment_generation(&binding.action);
            if sdk_provider(provider) && slot.0 == SlotKind::Dial {
                deployment.package_version = provider
                    .describe()
                    .manifests
                    .iter()
                    .find(|manifest| manifest.uuid.as_ref() == Some(&binding.action.plugin))
                    .map(|manifest| manifest.version.as_str().to_owned());
            }
        }
        let lifetime_changed = connection
            .profile_state_contexts
            .get(context)
            .zip(desired_profile_state_contexts.get(context))
            .is_some_and(|(before, after)| before.lifetime != after.lifetime);
        if !lifetime_changed
            && let Some(old_provider) = old_contexts.get(context)
            && old_provider.id() == provider.id()
            && let Some(old_binding) = old_bindings.get(context)
        {
            if old_binding == binding {
                unchanged.insert(context.to_owned());
            } else if provider.id().as_str() == myxstream_actions_builtin::host::PROVIDER_ID
                && old_binding
                    .deployment
                    .as_ref()
                    .zip(binding.deployment.as_ref())
                    .is_some_and(|(before, after)| {
                        before.profile == after.profile && before.page == after.page
                    })
            {
                // The built-in actor replaces an edited binding itself so
                // Switch retains its runtime list across a container edit.
                replaces.insert(context.to_owned());
            }
        }
    }
    let mut outgoing: Vec<_> = old_contexts
        .keys()
        .filter(|context| !unchanged.contains(*context) && !replaces.contains(*context))
        .cloned() // clone: the ordered pass removes entries from the old table.
        .collect();
    outgoing.sort_by_key(|context| old_slots.get(context).copied());
    let mut blocked_providers = BTreeSet::new();
    for context in outgoing {
        let Some(provider) = old_contexts.remove(&context) else {
            continue;
        };
        let binding = old_bindings.get(&context);
        // Once a lane times out, keep its remaining departures indexed
        // for the retry and continue with the other providers.
        if !blocked_providers.contains(provider.id().as_str())
            && gestures
                .deliver_lifecycle(
                    &provider,
                    provider.deployment_context(connection.device_id.as_str(), &context),
                    binding.map_or(ActionInput::WillDisappear, |binding| {
                        disappearance_event(&provider, binding)
                    }),
                )
                .await
        {
            connection.presentations.remove(&context);
            connection.plugin_presentations.remove(&context);
        } else if let (Some(binding), Some(slot)) = (binding, old_slots.get(&context)) {
            connection.schedule_context_retry();
            blocked_providers.insert(provider.id().as_str().to_owned());
            deployed.insert(context.clone(), provider); // clone: a timed-out retirement keeps its context in all deployment indexes.
            deployed_bindings.insert(context.clone(), binding.to_owned()); // clone: retry keeps the previous binding indexed separately.
            deployed_slots.insert(context, *slot);
        }
    }

    for (context, provider) in desired {
        let (Some(binding), Some(slot)) = (
            desired_bindings.get_mut(&context),
            desired_slots.get(&context).copied(),
        ) else {
            continue;
        };
        let sdk = sdk_provider(&provider);
        if unchanged.contains(&context) {
            if sdk {
                connection
                    .plugin_presentations
                    // clone: presentation state and deployment registries share the context id.
                    .entry(context.clone())
                    .or_insert_with(|| Arc::new(plugin_presentation(provider.as_ref(), binding)));
            }
            deployed.insert(context.clone(), provider); // clone: the same context keys three deployment registries.
            deployed_bindings.insert(context.clone(), binding.clone()); // clone: the runtime retains the exact provider configuration for edit detection.
            deployed_slots.insert(context, slot);
            continue;
        }

        if blocked_providers.contains(provider.id().as_str()) {
            if let (Some(previous), Some(binding), Some(slot)) = (
                old_contexts.remove(&context),
                old_bindings.get(&context),
                old_slots.get(&context),
            ) {
                deployed.insert(context.clone(), previous); // clone: the blocked deployment remains indexed for retry.
                deployed_bindings.insert(context.clone(), binding.to_owned()); // clone: the previous binding has its own index.
                deployed_slots.insert(context, *slot);
            }
            continue;
        }

        if deployed.contains_key(&context) {
            continue;
        }
        let already_connected = connection
            .connected_providers
            .contains_key(provider.id().as_str());
        let connected = already_connected
            || gestures
                .deliver_lifecycle(
                    &provider,
                    provider.deployment_context(connection.device_id.as_str(), &context),
                    ActionInput::DeviceConnected(provider_device_info(connection)),
                )
                .await;
        if connected && !already_connected {
            connection.connected_providers.insert(
                provider.id().as_str().to_owned(),
                Arc::clone(&provider), // clone: lifecycle tracking retains the connected provider.
            );
        }
        let mut announced = binding.to_owned();
        let display = sdk.then(|| {
            let mut display = plugin_presentation(provider.as_ref(), binding);
            let state_count = if display.manifest_states.is_empty() {
                super::super::plugin_keys::MAX_STATES
            } else {
                display.manifest_states.len()
            };
            if matches!(slot.0, SlotKind::Key | SlotKind::Dial)
                && let Some(keys) = plugin_keys
                && let Some(assignment) = Assignment::from_binding(&context, binding)
                && keys.restore(&assignment, &mut display, state_count)
            {
                announced.state = Some(display.state);
                if let (Some(deployment), Some(feedback)) =
                    (announced.deployment.as_mut(), display.feedback.as_ref())
                {
                    deployment.retained_feedback =
                        Some(myxstream_actions::events::RetainedFeedbackLayout {
                            reference: feedback.reference.clone(), // clone: the SDK announcement and display each own the reference.
                            document: feedback.document.as_deref().map(ToOwned::to_owned),
                            package_version: display
                                .feedback_version
                                .as_deref()
                                .map(ToOwned::to_owned),
                        });
                }
            }
            Arc::new(display)
        });
        if connected
            && gestures
                .deliver_lifecycle(
                    &provider,
                    provider.deployment_context(connection.device_id.as_str(), &context),
                    ActionInput::WillAppear(announced),
                )
                .await
        {
            connection.presentations.remove(&context);
            if let Some(display) = display {
                connection
                    .plugin_presentations
                    // clone: presentation state and deployment registries share the context id.
                    .insert(context.clone(), display);
            } else {
                connection.plugin_presentations.remove(&context);
            }
            deployed.insert(context.clone(), provider); // clone: the same context keys three deployment registries.
            deployed_bindings.insert(context.clone(), binding.clone()); // clone: retained configuration detects the next live edit.
            deployed_slots.insert(context, slot);
        } else {
            if let (Some(old_provider), Some(old_binding), Some(old_slot)) = (
                old_contexts.remove(&context),
                old_bindings.get(&context),
                old_slots.get(&context),
            ) {
                deployed.insert(context.clone(), old_provider); // clone: a failed replacement keeps its previous binding and slot.
                deployed_bindings.insert(context.clone(), old_binding.to_owned()); // clone: the retry compares against the last announced configuration.
                deployed_slots.insert(context, *old_slot);
            }
            connection.schedule_context_retry();
        }
    }
    connection.contexts = deployed;
    connection.context_bindings = deployed_bindings;
    connection.context_slots = deployed_slots;
    connection.profile_state_contexts = desired_profile_state_contexts;
    connection
        .presentations
        .retain(|context, _| connection.contexts.contains_key(context));
    connection
        .plugin_presentations
        .retain(|context, _| connection.contexts.contains_key(context));
    connection.plugin_presentations.extend(stopped_displays);
    connection
        .trigger_feedback_generations
        .retain(|context, _| connection.contexts.contains_key(context));
    connection
        .trigger_feedback_signals
        .retain(|context, _| connection.contexts.contains_key(context));
    connection.pending_levels.retain(|dial, _| {
        connection
            .context_slots
            .values()
            .any(|slot| *slot == (SlotKind::Dial, *dial))
    });
}

fn deployment_identity(
    profile: &str,
    page: &str,
    kind: SlotKind,
    index: usize,
) -> myxstream_actions::events::DeploymentIdentity {
    myxstream_actions::events::DeploymentIdentity {
        profile: profile.to_owned(),
        page: page.to_owned(),
        kind: match kind {
            SlotKind::Key => "key",
            SlotKind::Dial => "dial",
            SlotKind::Infobar => "infobar",
        }
        .to_owned(),
        index: u16::try_from(index).unwrap_or(u16::MAX),
        package_version: None,
        provider_generation: None,
        retained_feedback: None,
    }
}

fn sdk_provider(provider: &Arc<dyn ActionProvider>) -> bool {
    provider.id().as_str() == myxstream_plugins::sdk_provider::PROVIDER_ID
}

/// Supplies retaining providers with their exact stored bindings. Hidden
/// settings and Timer memory also depend on catalogue edits while unplugged.
pub(in super::super) async fn sync_stored_contexts(
    snapshot: &Snapshot,
    providers: &ProviderIndex,
    gestures: &ProviderGestureQueue,
) -> bool {
    let mut by_provider = providers
        .context_memory_providers()
        .into_iter()
        .map(|provider| (provider.id().as_str().to_owned(), (provider, Vec::new())))
        .collect::<BTreeMap<_, _>>();
    for (device_id, collection) in &snapshot.catalog.state().collections {
        for (profile_id, profile) in &collection.profiles {
            for (root, page, kind, index, unplaced) in stored_roots(&profile.layout) {
                let gestures = [&root.gestures.double_press, &root.gestures.hold]
                    .into_iter()
                    .flatten()
                    .filter_map(|gesture| match &gesture.kind {
                        myxstream_deck_model::codec::deck_state::GestureKind::Action {
                            control,
                        } => Some(control.as_ref()),
                        myxstream_deck_model::codec::deck_state::GestureKind::Choice { .. } => None,
                    });
                let children = root
                    .children
                    .iter()
                    .chain(root.dial_bank.iter().flat_map(|bank| bank.members.iter()));
                for (control, multi, nested) in std::iter::once((root, false, false))
                    .chain(children.map(|child| (child, true, true)))
                    .chain(gestures.map(|gesture| (gesture, false, true)))
                {
                    let Some(provider) = providers.find_stored(control) else {
                        continue;
                    };
                    let Some((_, stored)) = by_provider.get_mut(provider.id().as_str()) else {
                        continue;
                    };
                    let sdk = sdk_provider(&provider);
                    if (nested || unplaced) && !sdk {
                        continue;
                    }
                    let Ok(mut binding) = deployed_context_binding(
                        snapshot,
                        providers,
                        device_id,
                        control,
                        kind,
                        u8::try_from(index).unwrap_or(u8::MAX),
                    ) else {
                        continue;
                    };
                    binding.deployment = Some(Box::new(deployment_identity(
                        profile_id.as_str(),
                        page.as_str(),
                        kind,
                        index,
                    )));
                    binding.is_in_multi_action = multi;
                    if provider.context_memory_scope(&binding)
                        == myxstream_actions::provider::ContextMemoryScope::StoredBinding
                    {
                        // The SDK inventory uses stored control ids to resolve opaque tokens.
                        let context = if sdk {
                            ContextId::new(control.id.as_str())
                        } else {
                            provider.deployment_context(device_id.as_str(), control.id.as_str())
                        };
                        stored.push(myxstream_actions::events::StoredContextBinding {
                            context,
                            binding,
                        });
                    }
                }
            }
        }
    }
    let mut queued = true;
    for (_, (provider, stored)) in by_provider {
        queued &= gestures
            .deliver_lifecycle(
                &provider,
                ContextId::new("stored-contexts"),
                ActionInput::StoredContextsChanged(stored),
            )
            .await;
    }
    queued
}

fn stored_roots(
    layout: &myxstream_deck_model::codec::deck_state::Layout,
) -> impl Iterator<
    Item = (
        &myxstream_deck_model::codec::deck_state::Control,
        &myxstream_core::values::Id,
        SlotKind,
        usize,
        bool,
    ),
> {
    let placed = layout.pages.iter().flat_map(|page| {
        [
            StoredSlotKind::Key,
            StoredSlotKind::Dial,
            StoredSlotKind::Infobar,
        ]
        .into_iter()
        .flat_map(move |kind| {
            page.slots(kind)
                .iter()
                .enumerate()
                .filter_map(move |(index, slot)| {
                    Some((slot.as_deref()?, &page.id, kind, index, false))
                })
        })
    });
    let unplaced = layout.unplaced.iter().map(|row| {
        (
            &row.control,
            &row.page_id,
            row.kind,
            row.index.as_usize(),
            true,
        )
    });
    placed
        .chain(unplaced)
        .map(|(control, page, kind, index, unplaced)| {
            let kind = match kind {
                StoredSlotKind::Key => SlotKind::Key,
                StoredSlotKind::Dial => SlotKind::Dial,
                StoredSlotKind::Infobar => SlotKind::Infobar,
            };
            (control, page, kind, index, unplaced)
        })
}

pub(in super::super) fn reset_profile_state_if_changed(
    connection: &mut RuntimeConnection,
    next_profile: Option<&myxstream_core::values::Id>,
) {
    if connection.deployed_profile.as_ref() != next_profile {
        connection.profile_states.clear();
    }
}

pub(in super::super) async fn disappear_contexts(
    gestures: &ProviderGestureQueue,
    connection: &mut RuntimeConnection,
) {
    let mut retained = BTreeMap::new();
    for (context, provider) in std::mem::take(&mut connection.contexts) {
        let event = connection
            .context_bindings
            .get(&context)
            .map_or(ActionInput::WillDisappear, |binding| {
                disappearance_event(&provider, binding)
            });
        if !gestures
            .deliver_lifecycle(
                &provider,
                provider.deployment_context(connection.device_id.as_str(), &context),
                event,
            )
            .await
        {
            connection.schedule_context_retry();
            retained.insert(context, provider);
        }
    }
    connection.contexts = retained;
    connection
        .context_bindings
        .retain(|context, _| connection.contexts.contains_key(context));
    connection
        .trigger_feedback_generations
        .retain(|context, _| connection.contexts.contains_key(context));
    connection
        .trigger_feedback_signals
        .retain(|context, _| connection.contexts.contains_key(context));
    connection
        .context_slots
        .retain(|context, _| connection.contexts.contains_key(context));
    connection
        .presentations
        .retain(|context, _| connection.contexts.contains_key(context));
    connection
        .plugin_presentations
        .retain(|context, _| connection.contexts.contains_key(context));
    connection.pending_levels.retain(|dial, _| {
        connection
            .context_slots
            .values()
            .any(|slot| *slot == (SlotKind::Dial, *dial))
    });
}

fn disappearance_event(
    provider: &Arc<dyn ActionProvider>,
    binding: &ContextBinding,
) -> ActionInput {
    if provider.context_memory_scope(binding)
        == myxstream_actions::provider::ContextMemoryScope::StoredBinding
    {
        ActionInput::WillHide
    } else {
        ActionInput::WillDisappear
    }
}

pub(in super::super) async fn disconnect_contexts(
    gestures: &ProviderGestureQueue,
    connection: &mut RuntimeConnection,
) {
    disappear_contexts(gestures, connection).await;
    for provider in std::mem::take(&mut connection.connected_providers).into_values() {
        let _ = gestures
            .deliver_lifecycle(
                &provider,
                ContextId::new("device-lifecycle"),
                ActionInput::DeviceDisconnected {
                    device: ActionDeviceId::new(connection.device_id.as_str()),
                },
            )
            .await;
    }
    // Removal, replacement and shutdown must not outrun the provider lane:
    // plugins observe `willDisappear` followed by `deviceDidDisconnect`
    // before the runtime forgets this connection.
    if tokio::time::timeout(LIFECYCLE_TIMEOUT, gestures.drain())
        .await
        .is_err()
    {
        tracing::warn!(
            target: "myxstream_deckd::device_runtime::render",
            device = connection.device_id.as_str(),
            "timed out draining deck provider lifecycle events during disconnect"
        );
    }
}
