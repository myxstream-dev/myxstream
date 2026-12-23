//! Profile authoring, draft validation and publication.

use super::super::control_input_path;
use super::{
    ActionContract, Arc, BTreeMap, Candidate, CandidateCatalog, CommitResult, DeckError, DeviceId,
    Effects, Handle, Id, IdAllocator, JsonPointer, Session, Snapshot, Surfaces, dto, edit_session,
    editable, effect, invariant, locate_control, operation_profile, require_collection,
    require_collection_mut, require_device, restore_draft, stored, stored_revision,
    validate_layout_actions,
};

#[expect(
    clippy::too_many_lines,
    reason = "live edits validate the draft, commit the layout and transfer session state atomically"
)]
fn apply_live_edit(
    candidate: &mut Candidate,
    ids: &mut IdAllocator,
    actions: &dyn ActionContract,
    device: Id,
    op: dto::EditOp,
) -> Result<Effects, DeckError> {
    let device_record = require_device(&candidate.catalog, &device)?;
    let geometry = device_record.geometry();
    let surfaces = Surfaces::of(device_record);
    let foreign_copy = foreign_copy_source(candidate, actions, &device, &op)?;
    // clone: the live-edit session and effects retain the operation's profile id.
    let profile_id = operation_profile(&op).clone();
    let collection = require_collection(&candidate.catalog, &device)?;
    if collection
        .profiles
        .get(&profile_id)
        .is_some_and(|profile| profile.invalid.is_some())
    {
        return Err(DeckError::InvalidStoredProfile);
    }
    let live = collection
        .live_profile_id
        .as_ref()
        .ok_or(DeckError::NothingLive)?;
    if live != &profile_id {
        return Err(DeckError::NotEffectiveProfile);
    }
    // clone: the session map owns its device key.
    let sessions = candidate.sessions.entry(device.clone()).or_default();
    // clone: the nested session map owns its profile key.
    let session = sessions.entry(profile_id.clone()).or_default();
    let dirty_draft = session.is_dirty();
    if dirty_draft && matches!(op, dto::EditOp::DraftUndo(_) | dto::EditOp::DraftRedo(_)) {
        return Err(DeckError::DraftDirty);
    }
    let known_devices: &stored::DeckState = &candidate.catalog;
    let devices = known_devices
        .devices
        .iter()
        .filter(|(_, record)| record.invalid.is_none())
        .map(|(id, row)| (id.as_str().to_owned(), row.virtual_device))
        .collect::<BTreeMap<_, _>>();
    let collection = require_collection_mut(&mut candidate.catalog, &device)?;
    let known_profiles = collection
        .profiles
        .iter()
        .filter(|(_, profile)| profile.invalid.is_none())
        .map(|(id, _)| id)
        .cloned()
        .collect();
    let profile = collection
        .profiles
        .get_mut(&profile_id)
        // clone: the domain error owns the missing profile id.
        .ok_or_else(|| DeckError::UnknownProfile(profile_id.clone()))?;
    editable(profile)?;
    let mut live_session = Session {
        draft_revision: session.draft_revision,
        // clone: the isolated live session owns an editable layout.
        draft: Some(profile.layout.clone()),
        base_revision: Some(stored_revision(profile.revision)?),
        undo: std::mem::take(&mut session.undo),
        redo: std::mem::take(&mut session.redo),
    };
    let written_slots = authored_slots(&op);
    let restores_layout = restores_layout(&op);
    if let Some(draft) = &live_session.draft {
        clear_explicit(
            &mut candidate.provider_values,
            &device,
            &profile_id,
            draft,
            &op,
        );
    }
    let changed = edit_session(
        &mut live_session,
        true,
        op,
        foreign_copy,
        geometry,
        surfaces,
        ids,
        actions,
    )?;
    if let Some(mut layout) = live_session.draft {
        admit_device_references(&layout, &written_slots, actions, &|id, virtual_only| {
            devices
                .get(id)
                .is_some_and(|is_virtual| !virtual_only || *is_virtual)
        })?;
        if restores_layout {
            super::super::super::provider_settings::overlay(
                &mut layout,
                &device,
                &profile_id,
                &candidate.provider_values,
            );
        }
        profile.layout = layout;
    }
    if changed.changed {
        validate_layout_actions(&profile_id, &profile.layout, &known_profiles, actions)?;
        profile.revision = profile
            .revision
            .next()
            .ok_or(DeckError::RevisionExhausted)?;
    }
    session.draft_revision = live_session.draft_revision;
    session.undo = live_session.undo;
    session.redo = live_session.redo;
    let page = collection
        .live_page_id
        // clone: page selection is retained after borrowing the collection.
        .clone()
        .filter(|page| profile.layout.page(page).is_some())
        .or(changed.removed_page_landing)
        .or_else(|| {
            profile
                .layout
                .first_available_page()
                // clone: the collection takes ownership of the selected page id.
                .map(|page| page.id.clone())
        })
        .ok_or(DeckError::LastPage)?;
    collection.live_page_id = Some(page);
    Ok(Effects {
        device_id: Some(DeviceId::new(device)),
        profiles: changed.changed.then_some(profile_id).into_iter().collect(),
        created: changed.created,
        device_changed: changed.changed,
        ..Effects::default()
    })
}

type DraftControlWrite = (Id, super::super::SlotKind, usize, JsonPointer);

fn authored_slots(op: &dto::EditOp) -> Vec<DraftControlWrite> {
    let mut slots = Vec::new();
    let mut push = |page: &Id, kind, index: i64, write| {
        if let Ok(index) = usize::try_from(index) {
            slots.push((page.clone(), kind, index, control_input_path(write))); // clone: retain the requested slot after the operation consumes its payload.
        }
    };
    match op {
        dto::EditOp::ControlSet(control) => {
            push(&control.page_id, control.kind, control.index.get(), None);
        }
        dto::EditOp::ControlSetMany(bulk) => {
            for (index, write) in bulk.writes.parts().as_slice().iter().enumerate() {
                if write.control.is_some() {
                    push(&write.page_id, write.kind, write.index.get(), Some(index));
                }
            }
        }
        _ => {}
    }
    slots
}

fn admit_written_references(
    layout: &stored::Layout,
    slots: Vec<DraftControlWrite>,
    catalog: &stored::DeckState,
    device: &Id,
    actions: &dyn ActionContract,
) -> Result<(), DeckError> {
    if slots.is_empty() {
        return Ok(());
    }
    let profiles: std::collections::HashSet<String> = catalog
        .collections
        .get(device)
        .ok_or(DeckError::NotPrepared)?
        .profiles
        .keys()
        .map(|id| id.as_str().to_owned())
        .collect();
    let pages = layout
        .pages
        .iter()
        .map(|page| page.id.as_str().to_owned())
        .collect();
    admit_device_references(layout, &slots, actions, &|id, virtual_only| {
        Id::new(id)
            .ok()
            .and_then(|id| catalog.devices.get(&id))
            .is_some_and(|row| !virtual_only || row.virtual_device)
    })?;
    for (page, kind, index, path) in slots {
        let control = written_control(layout, &page, kind, index)?;
        if actions
            .profile_references(control)
            .iter()
            .any(|profile| !profiles.contains(profile.as_str()))
        {
            return Err(DeckError::DanglingProfileReference(path.key("settings")));
        }
        if let Some(failure) = actions.publication_error(control, &profiles, &pages) {
            return Err(DeckError::ActionSettings {
                text: failure.text,
                path,
                value: failure.value,
            });
        }
    }
    Ok(())
}

fn written_control<'a>(
    layout: &'a stored::Layout,
    page: &Id,
    kind: super::super::SlotKind,
    index: usize,
) -> Result<&'a stored::Control, DeckError> {
    layout
        .page(page)
        .and_then(|page| page.slots(crate::wire::stored_slot_kind(kind)).get(index))
        .and_then(Option::as_deref)
        .ok_or_else(|| invariant("admitted write lost its control"))
}

fn admit_device_references(
    layout: &stored::Layout,
    slots: &[DraftControlWrite],
    actions: &dyn ActionContract,
    known: &dyn Fn(&str, bool) -> bool,
) -> Result<(), DeckError> {
    for (page, kind, index, path) in slots {
        let control = written_control(layout, page, *kind, *index)?;
        if let Some((key, value)) = actions.unknown_device_reference(control, known) {
            let text = myxstream_ipc::dto::deck::ValidatorText::new("Choose an available deck.")
                .ok_or_else(|| invariant("invalid device picker refusal"))?;
            return Err(DeckError::ActionSettings {
                text,
                path: path.to_owned().key("settings").key(&key),
                value: Some(value),
            });
        }
    }
    Ok(())
}

fn restores_layout(op: &dto::EditOp) -> bool {
    matches!(
        op,
        dto::EditOp::DraftUndo(_) | dto::EditOp::DraftRedo(_) | dto::EditOp::DraftRestore(_)
    )
}

fn clear_explicit(
    tracked: &mut Arc<super::super::super::provider_settings::ProviderValues>,
    device: &Id,
    profile: &Id,
    layout: &stored::Layout,
    op: &dto::EditOp,
) {
    let at_slot = |page: &Id, kind, index: i64| {
        layout
            .page(page)?
            .slots(crate::wire::stored_slot_kind(kind))
            .get(usize::try_from(index).ok()?)?
            .as_deref()
    };
    let mut clear = |roots: [Option<&stored::Control>; 2],
                     input: &myxstream_ipc::dto::deck::layout::ControlInput| {
        if let Ok(value) = serde_json::to_value(input.get()) {
            clear_fields(tracked, device, profile, roots, roots[0], &value);
        }
    };
    match op {
        dto::EditOp::ControlSet(set) => clear(
            [at_slot(&set.page_id, set.kind, set.index.get()), None],
            &set.control,
        ),
        dto::EditOp::ControlSetMany(set) => {
            let [first, second] = set.writes.parts().as_slice() else {
                return;
            };
            let first_root = at_slot(&first.page_id, first.kind, first.index.get());
            let second_root = at_slot(&second.page_id, second.kind, second.index.get());
            if let Some(input) = &first.control {
                let top = first_root
                    .or_else(|| second.control.is_none().then_some(second_root).flatten());
                clear([top, second_root], input);
            }
            if let Some(input) = &second.control {
                clear([second_root, first_root], input);
            }
        }
        _ => {}
    }
}

fn clear_fields(
    tracked: &mut Arc<super::super::super::provider_settings::ProviderValues>,
    device: &Id,
    profile: &Id,
    roots: [Option<&stored::Control>; 2],
    control: Option<&stored::Control>,
    input: &serde_json::Value,
) {
    use myxstream_actions::events::ControlSettingsTarget;
    use myxstream_actions::{ActionId, ActionUuid, ContextId, DeviceId, PluginUuid};
    if let Some(control) = control
        && let Some(action) = input.get("action")
        && action.get("plugin").and_then(serde_json::Value::as_str)
            == Some(control.action.plugin.as_str())
        && action.get("uuid").and_then(serde_json::Value::as_str)
            == Some(control.action.uuid.as_str())
        && (input.get("settings").is_some() || input.get("resources").is_some())
    {
        let target = ControlSettingsTarget {
            device: DeviceId::new(device.as_str()),
            profile: profile.as_str().to_owned(),
            control: ContextId::new(control.id.as_str()),
            action: ActionId {
                plugin: PluginUuid::new(control.action.plugin.as_str()),
                action: ActionUuid::new(control.action.uuid.as_str()),
            },
        };
        if tracked.contains_key(&target) {
            let writes = Arc::make_mut(tracked);
            if let Some(values) = writes.get_mut(&target) {
                let values = Arc::make_mut(values);
                if input.get("settings").is_some() {
                    values.settings = None;
                }
                if input.get("resources").is_some() {
                    values.resources = None;
                }
                if values.settings.is_none() && values.resources.is_none() {
                    writes.remove(&target);
                }
            }
        }
    }
    let nested = input
        .get("children")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .chain(
            input
                .pointer("/dialBank/members")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten(),
        )
        .chain(input.pointer("/gestures/doublePress/control"))
        .chain(input.pointer("/gestures/hold/control"));
    for child in nested {
        let stored = child
            .get("id")
            .and_then(serde_json::Value::as_str)
            .and_then(|id| Id::new(id).ok())
            .and_then(|id| {
                roots
                    .into_iter()
                    .flatten()
                    .find_map(|root| super::super::super::provider_settings::get_control(root, &id))
            });
        clear_fields(tracked, device, profile, roots, stored, child);
    }
}

fn validation_candidate(current: &Arc<Snapshot>) -> Candidate {
    Candidate {
        // clone: the candidate shares the immutable snapshot until a catalogue write.
        catalog: CandidateCatalog::new(Arc::clone(current)),
        // clone: validation mutates only its isolated candidate state.
        settings: current.settings.clone(),
        settings_change: None,
        // clone: preparation shares the session's provider values until editing them.
        provider_values: Arc::clone(&current.provider_values),
        // clone: validation must not mutate any live session or context state.
        sessions: current.sessions.clone(),
        // clone: validation owns its isolated context-page map.
        context_pages: current.context_pages.clone(),
        // clone: validation owns its isolated desktop context.
        desktop_context: current.desktop_context.clone(),
        // clone: validation owns its isolated context decisions.
        context_decisions: current.context_decisions.clone(),
        // clone: validation owns its isolated transition queue.
        context_transitions: current.context_transitions.clone(),
    }
}

fn foreign_copy_source(
    candidate: &Candidate,
    actions: &dyn ActionContract,
    target_device: &Id,
    op: &dto::EditOp,
) -> Result<Option<stored::Control>, DeckError> {
    let dto::EditOp::ControlCopy(copy) = op else {
        return Ok(None);
    };
    let Some(source) = &copy.source else {
        return Ok(None);
    };
    if source.device_id.id() == target_device && source.profile_id == copy.profile_id {
        return Ok(None);
    }
    let source_path = JsonPointer::root().key("op").key("source");
    let collection = require_collection(&candidate.catalog, source.device_id.id())
        // clone: appending the device member consumes a pointer also needed for the profile path.
        .map_err(|_| DeckError::CopiedSourceMissing(source_path.clone().key("deviceId")))?;
    let profile = collection
        .profiles
        .get(&source.profile_id)
        // clone: appending the profile member consumes the shared source pointer.
        .ok_or_else(|| DeckError::CopiedSourceMissing(source_path.clone().key("profileId")))?;
    let (_, control) = locate_control(&profile.layout, &copy.control_id).ok_or_else(|| {
        DeckError::CopiedSourceMissing(JsonPointer::root().key("op").key("controlId"))
    })?;
    if source.device_id.id() != target_device {
        let path = JsonPointer::root().key("op").key("controlId");
        if !actions.profile_references(control).is_empty() {
            return Err(DeckError::CrossDeckProfileReference(path));
        }
        let marker = Id::new("cross-deck-page-reference")
            .map_err(|_| invariant("cross-deck page marker is not an id"))?;
        let pages = profile
            .layout
            .pages
            .iter()
            // clone: the remapping table owns every borrowed page id and repeats its marker value.
            .map(|page| (page.id.clone(), marker.clone()))
            .collect::<BTreeMap<_, _>>();
        let mut remapped = control.clone(); // clone: comparison must not change the stored source.
        actions.remap_layout_references(&mut remapped, &pages);
        if remapped != *control {
            return Err(DeckError::CrossDeckPageReference(path));
        }
    }
    Ok(Some(control.clone())) // clone: the target layout receives an independently identified copy.
}

impl Handle {
    #[expect(
        clippy::too_many_lines,
        reason = "optimistic editing and no-op restoration share the profile transaction"
    )]
    pub(crate) async fn edit_authoring(
        &self,
        params: dto::EditParams,
    ) -> Result<CommitResult, DeckError> {
        let artwork = self.artwork.clone(); // clone: admission runs inside the engine candidate.
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(
            Some(params.expected_revision),
            move |candidate, ids, actions| {
                if let Some(artwork) = artwork {
                    artwork.admit_edit_images(&params.op)?;
                }
                let foreign_copy = foreign_copy_source(candidate, actions, &device, &params.op)?;
                let device_record = require_device(&candidate.catalog, &device)?;
                let geometry = device_record.geometry();
                let surfaces = Surfaces::of(device_record);
                let profile_id = operation_profile(&params.op).clone(); // clone: the mutation lookup and returned effect each retain this profile identity.
                let profile = require_collection(&candidate.catalog, &device)?
                    .profiles
                    .get(&profile_id)
                    .ok_or_else(|| DeckError::UnknownProfile(profile_id.clone()))?; // clone: the mutation lookup and returned effect each retain this profile identity.
                editable(profile)?;
                let committed_revision = stored_revision(profile.revision)?;
                let committed = profile.layout.clone(); // clone: the mutation lookup and returned effect each retain this profile identity.
                let existing = candidate
                    .sessions
                    .get(&device)
                    .and_then(|sessions| sessions.get(&profile_id));
                let original_session = existing.cloned();
                let empty_history_op =
                    match &params.op {
                        dto::EditOp::DraftUndo(_) => existing
                            .is_none_or(|session| session.undo.iter().all(|entry| entry.live)),
                        dto::EditOp::DraftRedo(_) => existing
                            .is_none_or(|session| session.redo.iter().all(|entry| entry.live)),
                        dto::EditOp::DraftDiscard(_) => {
                            existing.is_none_or(|session| session.draft.is_none())
                        }
                        _ => false,
                    };
                if empty_history_op {
                    return Ok(effect(&device));
                }
                let session = candidate
                    .sessions
                    .entry(device.clone()) // clone: the candidate and emitted effect each retain this device identity.
                    .or_default()
                    .entry(profile_id.clone()) // clone: the mutation lookup and returned effect each retain this profile identity.
                    .or_default();
                // History transitions snapshot the current layout. From a
                // clean session that current layout is the committed profile,
                // including undo/redo and restore.
                if session.draft.is_none() && !matches!(&params.op, dto::EditOp::DraftDiscard(_)) {
                    session.draft = Some(committed);
                    session.base_revision = Some(committed_revision);
                }
                let written_slots = authored_slots(&params.op);
                let restores_layout = restores_layout(&params.op);
                if let Some(draft) = &session.draft {
                    clear_explicit(
                        &mut candidate.provider_values,
                        &device,
                        &profile_id,
                        draft,
                        &params.op,
                    );
                }
                let outcome = match params.op {
                    dto::EditOp::DraftRestore(restore) => {
                        restore_draft(session, &restore, committed_revision)?
                    }
                    op => edit_session(
                        session,
                        false,
                        op,
                        foreign_copy,
                        geometry,
                        surfaces,
                        ids,
                        actions,
                    )?,
                };
                if let Some(draft) = &session.draft {
                    admit_written_references(
                        draft,
                        written_slots,
                        &candidate.catalog,
                        &device,
                        actions,
                    )?;
                }
                if restores_layout && let Some(draft) = &mut session.draft {
                    super::super::super::provider_settings::overlay(
                        draft,
                        &device,
                        &profile_id,
                        &candidate.provider_values,
                    );
                }
                if outcome.changed && session.draft.is_some() && session.base_revision.is_none() {
                    session.base_revision = Some(committed_revision);
                }
                if !outcome.changed {
                    let sessions = candidate.sessions.entry(device.clone()).or_default(); // clone: the candidate and emitted effect each retain this device identity.
                    match original_session {
                        Some(original) => {
                            sessions.insert(profile_id.clone(), original); // clone: the mutation lookup and returned effect each retain this profile identity.
                        }
                        None => {
                            sessions.remove(&profile_id);
                        }
                    }
                }
                Ok(Effects {
                    device_id: Some(DeviceId::new(device)),
                    profiles: outcome.changed.then_some(profile_id).into_iter().collect(),
                    created: outcome.created,
                    ..Effects::default()
                })
            },
        )
        .await
    }

    pub(crate) async fn publish_authoring(
        &self,
        params: dto::PublishParams,
    ) -> Result<CommitResult, DeckError> {
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(
            Some(params.expected_revision),
            move |candidate, _, actions| {
                let collection = require_collection_mut(&mut candidate.catalog, &device)?;
                let known_profiles = collection
                    .profiles
                    .iter()
                    .filter(|(_, profile)| profile.invalid.is_none())
                    .map(|(id, _)| id)
                    .cloned()
                    .collect();
                let profile = collection
                    .profiles
                    .get_mut(&params.profile_id)
                    .ok_or_else(|| DeckError::UnknownProfile(params.profile_id.clone()))?; // clone: the mutation lookup and returned effect each retain this profile identity.
                editable(profile)?;
                let sessions = candidate.sessions.entry(device.clone()).or_default(); // clone: the candidate and emitted effect each retain this device identity.
                let session = sessions.entry(params.profile_id.clone()).or_default(); // clone: the mutation lookup and returned effect each retain this profile identity.
                if session.draft.is_some()
                    && session.base_revision != Some(stored_revision(profile.revision)?)
                {
                    return Err(DeckError::DraftStale);
                }
                if let Some(draft) = session.draft.take() {
                    if profile.layout != draft {
                        let committed = std::mem::replace(&mut profile.layout, draft);
                        session.push_undo(committed, stored_revision(profile.revision)?, true)?;
                        profile.revision = profile
                            .revision
                            .next()
                            .ok_or(DeckError::RevisionExhausted)?;
                    }
                    session.base_revision = None;
                }
                validate_layout_actions(
                    &params.profile_id,
                    &profile.layout,
                    &known_profiles,
                    actions,
                )?;
                let deploy = params.activate == Some(true)
                    || collection.live_profile_id.as_ref() == Some(&params.profile_id);
                if deploy {
                    let page = collection
                        .live_page_id
                        .clone() // clone: page validation retains the prior live selection until deployment is decided.
                        .filter(|page| profile.layout.page(page).is_some())
                        .or_else(|| {
                            profile
                                .layout
                                .first_available_page()
                                // clone: deployment owns an id borrowed from the published layout.
                                .map(|page| page.id.clone())
                        })
                        .ok_or(DeckError::LastPage)?;
                    collection.selected_profile_id = Some(params.profile_id.clone()); // clone: the mutation lookup and returned effect each retain this profile identity.
                    collection.live_profile_id = Some(params.profile_id.clone()); // clone: the mutation lookup and returned effect each retain this profile identity.
                    collection.live_page_id = Some(page);
                }
                Ok(Effects {
                    device_id: Some(DeviceId::new(device)),
                    profiles: vec![params.profile_id],
                    device_changed: deploy,
                    revoke_plugin_ownership: params.activate == Some(true),
                    ..Effects::default()
                })
            },
        )
        .await
    }

    pub(crate) async fn live_edit_authoring(
        &self,
        params: dto::LiveEditParams,
    ) -> Result<CommitResult, DeckError> {
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        let op = params.op.into_inner();
        let artwork = self.artwork.clone(); // clone: admission runs inside the engine candidate.
        self.mutate(
            Some(params.expected_revision),
            move |candidate, ids, actions| {
                if let Some(artwork) = artwork {
                    artwork.admit_edit_images(&op)?;
                }
                apply_live_edit(candidate, ids, actions, device, op)
            },
        )
        .await
    }

    /// Validate an isolated candidate through the exact live-edit path,
    /// without publishing it or allocating a catalogue revision.
    pub(crate) async fn validate_live_edit_authoring(
        &self,
        params: dto::LiveEditParams,
    ) -> Result<(), DeckError> {
        let current = self.read().await?;
        let actions = self.action_contract();
        let artwork = self.artwork.clone(); // clone: the isolated validation worker owns its admission view.
        tokio::task::spawn_blocking(move || {
            if let Some(artwork) = artwork {
                artwork.admit_edit_images(params.op.get())?;
            }
            let mut candidate = validation_candidate(&current);
            let mut ids = IdAllocator::new([0_u8; 8]);
            // clone: the isolated operation owns its device id.
            let device = params.device_id.id().clone();
            apply_live_edit(
                &mut candidate,
                &mut ids,
                actions.as_ref(),
                device,
                params.op.into_inner(),
            )?;
            Ok(())
        })
        .await
        .map_err(|_| DeckError::Internal("authoring validation worker failed"))?
    }
}
