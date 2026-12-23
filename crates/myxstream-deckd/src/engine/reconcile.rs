//! Reconcile responsibilities.

use super::{
    ActionContract, Arc, BTreeMap, BTreeSet, CONTEXT_HISTORY, Candidate, CandidateCatalog, Catalog,
    CatalogWriter, CommitOutcome, CommitResult, ContextDecision, ContextTransition, DeckError,
    DeckStoreStatus, DesktopContext, DeviceId, DeviceSettingsDocument, Edit, Effects, Id,
    IdAllocator, Persistence, Revision, Rollback, Session, Snapshot, Timestamp, VecDeque,
    authoring, catalog, operations, reconcile_control_lifetimes,
};

/// A catalogue read from disk while deckd runs, about to be adopted.
pub(super) struct Installed {
    pub(super) catalog: Catalog,
    pub(super) settings: BTreeMap<Id, DeviceSettingsDocument>,
    pub(super) store_problems: Vec<DeckStoreStatus>,
    /// The error the request answers with after adoption, if any.
    pub(super) error: Option<DeckError>,
}

/// Raising writes attempted before a catalogue that keeps changing on disk
/// is adopted at its floor in memory only.
pub(super) const FLOOR_ATTEMPTS: usize = 3;

/// A catalogue installed from disk keeps `catalogRevision` monotonic
/// across restores and conflicting edits. If the catalogue differs from
/// `current` or replaces live drafts, it takes the greater of its own
/// revision and the current revision plus one. The
/// raised revision is published by a revision-only rewrite before adoption,
/// so a restart continues from it, and a disk change during that write is
/// adopted under the same rule.
///
/// The memory raise does not depend on that write: whatever the writer
/// reports, and even when the bytes cannot be produced, the adopted
/// catalogue is at or above the floor. A write that did not land is in
/// `error` and in the writer's store health (a failed `deck_state` row).
///
/// Returns `None` for the writer when its blocking worker failed.
pub(super) async fn floor_installed(
    mut writer: Box<dyn CatalogWriter>,
    current: &Catalog,
    drops_drafts: bool,
    mut installed: Installed,
    (ids, actions): (&mut IdAllocator, &Arc<dyn ActionContract>),
) -> (Option<Box<dyn CatalogWriter>>, Installed) {
    // At 2^53 − 1 nothing can commit any more, so holding the current
    // value keeps the catalogue from going down.
    let floor = current
        .revision()
        .next()
        .unwrap_or_else(|| current.revision());
    let mut attempts = 0;
    let unsaved = loop {
        // Infobar fill: the installed
        // catalogue's unmarked Neo collections are filled in this same
        // write, so a restored file with unmarked collections never goes blank. Provider
        // validation runs on a blocking worker, as a mutation's does.
        let catalog = installed.catalog.clone(); // clone: the fill worker owns the installed catalogue.
        let fill_actions = Arc::clone(actions); // clone: provider validation runs on the fill worker.
        let mut fill_ids = std::mem::replace(ids, IdAllocator::new([0_u8; 8]));
        let Ok((returned_ids, filled)) = tokio::task::spawn_blocking(move || {
            let filled = operations::fill_installed(&catalog, &mut fill_ids, fill_actions.as_ref());
            (fill_ids, filled)
        })
        .await
        else {
            return (None, installed);
        };
        *ids = returned_ids;
        let mut filled_bytes = None;
        if let Some((filled, bytes)) = filled {
            installed.catalog = filled;
            filled_bytes = Some(bytes);
        }
        if !drops_drafts && filled_bytes.is_none() && installed.catalog == *current {
            return (Some(writer), installed);
        }
        if attempts == FLOOR_ATTEMPTS {
            // The file kept changing: the raise is in memory only.
            break Some(myxstream_store::FailureReason::Conflict);
        }
        attempts += 1;
        let (raised, bytes) = match installed.catalog.prepare_revision_floor(floor) {
            Ok(Some(raised)) => raised,
            // Already above the floor: a fill still needs its own write.
            Ok(None) => match filled_bytes.take() {
                Some(bytes) => (installed.catalog.clone(), bytes), // clone: the written catalogue is installed after the write.
                None => return (Some(writer), installed),
            },
            Err(_) => {
                installed.error = Some(DeckError::NotSaved {
                    store: myxstream_ipc::dto::deck::values::DeckStore::DeckState,
                    item: None,
                });
                break Some(myxstream_store::FailureReason::Size);
            }
        };
        let worker = tokio::task::spawn_blocking(move || {
            let outcome = writer.persist_revision_floor(&bytes);
            (writer, outcome)
        })
        .await;
        let Ok((returned, outcome)) = worker else {
            installed.catalog = raised;
            return (None, installed);
        };
        writer = returned;
        match outcome {
            Ok(CommitOutcome::Applied { store_problems }) => {
                installed.catalog = raised;
                installed.store_problems = store_problems;
                break None;
            }
            Ok(CommitOutcome::Failed {
                store_problems,
                error,
            }) => {
                // The writer has already recorded the failed save.
                installed.store_problems = store_problems;
                installed.error = Some(error);
                break None;
            }
            Ok(CommitOutcome::Reconciled {
                catalog,
                settings,
                store_problems,
                error,
            }) => {
                installed = Installed {
                    catalog,
                    settings,
                    store_problems,
                    error: Some(error),
                };
            }
            Err(error) => {
                installed.error = Some(error);
                break Some(myxstream_store::FailureReason::Io);
            }
        }
    };
    if let Some(reason) = unsaved
        && let Some(store_problems) = writer.revision_floor_unsaved(reason)
    {
        installed.store_problems = store_problems;
    }
    installed.catalog = installed.catalog.with_revision_at_least(floor);
    (Some(writer), installed)
}

/// Devices whose `AuthoringHead` differs between two snapshots, in id
/// order: the N4 set of a restore or an adoption.
/// A device the new catalogue no longer knows has no head to announce.
pub(super) fn changed_heads(before: &Snapshot, after: &Snapshot) -> Vec<DeviceId> {
    after
        .catalog
        .state()
        .devices
        .keys()
        .filter(|device| {
            match (
                authoring::head(before, device),
                authoring::head(after, device),
            ) {
                (_, Err(_)) => false,
                (Ok(old), Ok(new)) => old != new,
                (Err(_), Ok(_)) => true,
            }
        })
        .map(|device| DeviceId::new(device.clone())) // clone: each notification owns its device identity.
        .collect()
}

pub(super) fn adoption_effects(current: &Snapshot, after: &Snapshot) -> Effects {
    let before = current.catalog.state();
    let adopted = after.catalog.state();
    let ids: BTreeSet<&Id> = before
        .devices
        .keys()
        .chain(before.collections.keys())
        .chain(current.settings.keys())
        .chain(adopted.devices.keys())
        .chain(adopted.collections.keys())
        .chain(after.settings.keys())
        .collect();
    let changed = ids.into_iter().find(|id| {
        before.devices.get(*id) != adopted.devices.get(*id)
            || before.collections.get(*id) != adopted.collections.get(*id)
            || current
                .settings
                .get(*id)
                .map(DeviceSettingsDocument::settings)
                != after
                    .settings
                    .get(*id)
                    .map(DeviceSettingsDocument::settings)
    });
    let Some(changed) = changed else {
        return Effects::default();
    };
    let removed = (before.devices.contains_key(changed)
        || before.collections.contains_key(changed))
        && !adopted.devices.contains_key(changed)
        && !adopted.collections.contains_key(changed);
    Effects {
        device_id: Some(DeviceId::new((*changed).clone())), // clone: the adoption notification owns the changed device identity.
        device_changed: !removed,
        device_removed: removed,
        ..Effects::default()
    }
}

pub(super) fn refresh_context(
    candidate: &mut Candidate,
    device: &Id,
    context: &DesktopContext,
    at: Timestamp,
) -> Result<(), DeckError> {
    let collection = candidate
        .catalog
        .collections
        .get(device)
        .cloned()
        .ok_or_else(|| DeckError::UnknownDeck(DeviceId::new(device.clone())))?; // clone: the caller retains the device key for effects.
    refresh_context_maps(
        &collection,
        device,
        context,
        at,
        &mut candidate.context_pages,
        &mut candidate.context_decisions,
        &mut candidate.context_transitions,
    )
}

pub(super) fn refresh_snapshot_context(
    snapshot: &mut Snapshot,
    device: &Id,
    context: &DesktopContext,
    at: Timestamp,
) -> Result<(), DeckError> {
    let collection = snapshot
        .catalog
        .state()
        .collections
        .get(device)
        .cloned()
        .ok_or_else(|| DeckError::UnknownDeck(DeviceId::new(device.clone())))?; // clone: reconciliation retains the catalog key.
    refresh_context_maps(
        &collection,
        device,
        context,
        at,
        &mut snapshot.context_pages,
        &mut snapshot.context_decisions,
        &mut snapshot.context_transitions,
    )
}

pub(super) fn refresh_context_maps(
    collection: &myxstream_deck_model::codec::deck_state::Collection,
    device: &Id,
    context: &DesktopContext,
    at: Timestamp,
    pages: &mut BTreeMap<Id, BTreeMap<Id, Id>>,
    decisions: &mut BTreeMap<Id, ContextDecision>,
    transitions: &mut BTreeMap<Id, VecDeque<ContextTransition>>,
) -> Result<(), DeckError> {
    let previous = decisions.get(device);
    let current_profile = previous.and_then(|decision| decision.effective_profile_id.as_deref());
    let decision = operations::context_decision(collection, context, current_profile)?;

    // Every effective-profile change starts at that profile's first root
    // page, never the page last visited in it.
    if previous.and_then(|value| value.effective_profile_id.as_deref())
        != decision.effective_profile_id.as_deref()
        && let Some(profile_id) = decision.effective_profile_id.as_deref()
        && let Some((stored_id, profile)) = collection
            .profiles
            .iter()
            .find(|(id, _)| id.as_str() == profile_id)
        && let Some(first) = profile.layout.first_available_page()
    {
        pages
            .entry(device.clone()) // clone: the navigation map owns its device key.
            .or_default()
            .insert(stored_id.clone(), first.id.clone()); // clone: runtime navigation owns stored ids.
    }

    if !collection.context.enabled {
        transitions.remove(device);
        decisions.insert(device.clone(), decision); // clone: current decision owns the catalog key.
        return Ok(());
    }

    let changed = transitions
        .get(device)
        .and_then(|history| history.back())
        .is_none_or(|last| last.context != *context || last.decision != decision);
    if changed {
        let history = transitions.entry(device.clone()).or_default(); // clone: history is keyed independently from the catalog.
        history.push_back(ContextTransition {
            at,
            context: context.clone(), // clone: the bounded history owns the observation.
            decision: decision.clone(), // clone: history and current state share the value semantically.
        });
        while history.len() > CONTEXT_HISTORY {
            history.pop_front();
        }
    }
    decisions.insert(device.clone(), decision); // clone: current decision owns the catalog key.
    Ok(())
}

pub(super) fn system_timestamp() -> Result<Timestamp, DeckError> {
    let core = myxstream_core::timestamp::Timestamp::new(time::OffsetDateTime::now_utc())
        .map_err(|_| DeckError::Internal("system time is outside the timestamp range"))?;
    Timestamp::new(core).map_err(|_| DeckError::Internal("system time is outside the wire range"))
}

#[expect(
    clippy::too_many_lines,
    reason = "one transaction keeps CAS, scoped admission, budget cache update and persistence bytes in order"
)]
pub(super) fn prepare_mutation(
    current: &Arc<Snapshot>,
    expected: Option<Revision>,
    edit: Edit,
    ids: &mut IdAllocator,
    actions: &dyn ActionContract,
) -> Result<(CommitResult, Option<Persistence>), DeckError> {
    let current_revision = current.catalog.revision().get();
    let expected_i64 = match expected {
        Some(expected) => {
            let expected =
                i64::try_from(expected.get()).map_err(|_| DeckError::RevisionExhausted)?;
            current
                .catalog
                .check_revision(expected)
                .map_err(catalog::commit_error)?;
            expected
        }
        None => current_revision,
    };
    let mut candidate = Candidate {
        catalog: CandidateCatalog::new(Arc::clone(current)), // clone: the lazy candidate retains its admitted base until a catalog edit needs one device transaction.
        settings: current.settings.clone(), // clone: the candidate isolates settings until durable publication.
        settings_change: None,
        // clone: reconciliation retains the session's provider values.
        provider_values: Arc::clone(&current.provider_values),
        // clone: session changes follow the same commit-before-adopt rule.
        sessions: current.sessions.clone(),
        context_pages: current.context_pages.clone(), // clone: session navigation follows the same commit-before-adopt boundary.
        desktop_context: current.desktop_context.clone(), // clone: runtime desktop observation is never persisted.
        context_decisions: current.context_decisions.clone(), // clone: runtime context changes at the same ordered boundary.
        context_transitions: current.context_transitions.clone(), // clone: runtime transition history is never persisted.
    };
    let mut effects = edit(&mut candidate, ids, actions)?;
    if let Some(device) = effects.device_id.as_ref().map(DeviceId::id)
        && let Some(context) = &candidate.desktop_context
        && candidate.catalog.collections.contains_key(device)
    {
        // Focus edits already reach a fixed point against the same policy.
        // Still validate the transaction timestamp at the common boundary.
        let at = system_timestamp()?;
        if !effects.context_refreshed {
            // clone: refresh mutates the candidate while reading its observation.
            let context = context.clone();
            refresh_context(&mut candidate, device, &context, at)?;
        }
    }
    candidate.sessions.retain(|_, sessions| {
        sessions.retain(|_, session| session != &Session::default());
        !sessions.is_empty()
    });
    let touched_device = effects.device_id.as_ref().map(DeviceId::id);
    let catalog_changed = candidate.catalog.changed_at(touched_device);
    let sessions_changed = candidate.sessions != current.sessions;
    let settings_changed = candidate.settings_change.is_some();
    let runtime_changed = candidate.context_pages != current.context_pages;
    let runtime_changed = runtime_changed
        || candidate.desktop_context != current.desktop_context
        || candidate.context_decisions != current.context_decisions
        || candidate.context_transitions != current.context_transitions;
    if !catalog_changed && !sessions_changed && !settings_changed && !runtime_changed {
        return Ok((
            CommitResult {
                before: Arc::clone(current), // clone: actor and observer share this immutable snapshot across task boundaries.
                after: if Arc::ptr_eq(&candidate.provider_values, &current.provider_values) {
                    // clone: the result and actor share the unchanged snapshot.
                    Arc::clone(current)
                } else {
                    Arc::new(Snapshot {
                        provider_values: candidate.provider_values,
                        // clone: a same-value explicit write can detach the provider overlay.
                        ..current.as_ref().clone()
                    })
                },
                effects,
                changed: false,
                authoring_changed: false,
                notification_revision: current.revision,
            },
            None,
        ));
    }

    let (catalog, catalog_bytes, catalog_authoring_sizes) = if catalog_changed {
        let edited = candidate
            .catalog
            .take_edited()
            .ok_or(DeckError::Internal("catalog change has no edited state"))?;
        if let Some(touched) = touched_device {
            let (catalog, bytes, authoring_size) =
                catalog::prepare_catalog(&current.catalog, expected_i64, touched, edited, actions)?;
            let mut sizes = BTreeMap::new();
            if let Some(size) = authoring_size {
                // clone: the prepared size map and edit bookkeeping both use this id.
                sizes.insert(touched.clone(), size);
            }
            (catalog, Some(bytes), sizes)
        } else {
            let (catalog, bytes, sizes) =
                catalog::prepare_catalog_all(&current.catalog, expected_i64, edited, actions)?;
            (catalog, Some(bytes), sizes)
        }
    } else if sessions_changed {
        let (catalog, bytes) = current
            .catalog
            .prepare_revision_only(expected_i64)
            .map_err(catalog::commit_error)?;
        (catalog, Some(bytes), BTreeMap::new())
    } else {
        (current.catalog.clone(), None, BTreeMap::new()) // clone: actor and observer share this immutable snapshot across task boundaries.
    };
    let has_draft = touched_device
        .and_then(|device| candidate.sessions.get(device))
        .is_some_and(|sessions| sessions.values().any(Session::is_dirty));
    let measured_authoring = if sessions_changed || (catalog_changed && has_draft) {
        authoring::check_session_budgets(
            &catalog,
            &candidate.sessions,
            effects.device_id.as_ref().map(DeviceId::id),
        )?
    } else if catalog_changed {
        catalog_authoring_sizes
    } else {
        BTreeMap::new()
    };
    // A removed device has no surviving head, but the catalogue revision
    // still changes every remaining head.
    let authoring_changed = catalog_changed || sessions_changed;
    let device_changed = effects.device_changed || effects.device_removed;
    let mut authoring_sizes = current.authoring_sizes.clone(); // clone: unchanged device measurements remain admitted cache entries.
    authoring_sizes.extend(measured_authoring);
    if effects.device_removed
        && let Some(device) = effects.device_id.as_ref()
    {
        authoring_sizes.remove(device.id());
    }
    let mut after = Snapshot {
        revision: current.revision,
        catalog,
        settings: candidate.settings,
        sessions: candidate.sessions,
        authoring_sizes,
        provider_values: candidate.provider_values,
        control_lifetimes: BTreeMap::new(),
        context_pages: candidate.context_pages,
        desktop_context: candidate.desktop_context,
        context_decisions: candidate.context_decisions,
        context_transitions: candidate.context_transitions,
        store_problems: current.store_problems.clone(), // clone: store health persists until its writer reports a transition.
        heads: authoring::HeadMemo::default(),
    };
    if authoring_changed {
        // The catalogue revision changes every surviving head.
        // This is the one helper adoption also uses, so ordinary and adopted
        // commits cannot acquire different device-set rules.
        effects.authoring_devices = changed_heads(current, &after);
    }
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
    let after = Arc::new(after);
    Ok((
        CommitResult {
            before: Arc::clone(current), // clone: actor and observer share this immutable snapshot across task boundaries.
            after,
            effects,
            changed: catalog_changed || sessions_changed || settings_changed,
            authoring_changed,
            notification_revision: revision,
        },
        if catalog_bytes.is_some() || candidate.settings_change.is_some() {
            Some(Persistence {
                catalog: catalog_bytes,
                settings: candidate.settings_change,
            })
        } else {
            None
        },
    ))
}

pub(super) fn at_revision(result: &CommitResult, revision: Revision) -> CommitResult {
    CommitResult {
        before: Arc::clone(&result.before), // clone: notifications share the immutable pre-commit snapshot.
        after: Arc::clone(&result.after), // clone: notifications share the immutable final snapshot.
        effects: result.effects.clone(), // clone: each synchronous hook owns the small identity list.
        changed: result.changed,
        authoring_changed: result.authoring_changed,
        notification_revision: revision,
    }
}

pub(super) fn authoring_notification_count(effects: &Effects, changed: bool) -> u64 {
    if !changed {
        return 0;
    }
    u64::try_from(effects.authoring_devices.len()).unwrap_or(u64::MAX)
}

pub(super) fn authoring_notification_devices(result: &CommitResult) -> Vec<DeviceId> {
    if !result.authoring_changed {
        return Vec::new();
    }
    // clone: the notification loop owns the ordered target set.
    result.effects.authoring_devices.clone()
}

pub(super) async fn rollback_staged(rollback: Option<Rollback>) -> Result<(), DeckError> {
    let Some(rollback) = rollback else {
        return Ok(());
    };
    tokio::task::spawn_blocking(rollback)
        .await
        .map_err(|_| DeckError::Internal("staged mutation rollback worker failed"))?
}

pub(super) fn internal() -> DeckError {
    DeckError::Internal("deck engine actor stopped")
}
