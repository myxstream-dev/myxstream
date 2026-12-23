//! Authoring edit and session helpers.

use super::{
    ActionContract, Arc, BTreeMap, Created, DeckError, DeviceId, HistorySnapshot, HistoryStack, Id,
    IdAllocator, JsonPointer, Map, Relocation, Revision, Session, SlotKind, checked_control_slot,
    checked_slot, control_ids, control_input_path, copy_infobar_to_pages,
    copy_touch_strip_to_pages, dto, fresh_control_ids, has_touch_strip, index_error, invariant,
    kept_control_id, new_page_infobar, page_mut, reflow, relocate_control, set_control,
    set_control_with_used, slot_mut, state_error, stored, stored_name, take_control,
};

/// Converts the admitted stored context policy to the pure decision model.
/// Kept here beside profile operations so the desktop seam
/// never learns the persistence representation.
pub(in crate::engine) fn context_decision(
    collection: &stored::Collection,
    context: &myxstream_deck_model::context::DesktopContext,
    current_profile_id: Option<&str>,
) -> Result<myxstream_deck_model::context::ContextDecision, DeckError> {
    use myxstream_deck_model::context::{ContextPolicy, ContextRule};
    use std::collections::HashMap;

    let profiles: HashMap<String, String> = collection
        .profiles
        .iter()
        .filter(|(_, profile)| {
            profile.invalid.is_none() && profile.layout.first_available_page().is_some()
        })
        .map(|(id, profile)| (id.as_str().to_owned(), profile.name.as_str().to_owned()))
        .collect();
    let rules = collection
        .context
        .rules
        .iter()
        .filter(|rule| rule.invalid.is_none() && profiles.contains_key(rule.profile_id.as_str()))
        .map(|rule| {
            let priority = i32::try_from(rule.priority.get())
                .map_err(|_| DeckError::Internal("stored context priority is invalid"))?;
            Ok(ContextRule {
                id: rule.id.as_str().to_owned(),
                name: rule.name.as_str().to_owned(),
                enabled: rule.enabled,
                priority,
                application_class: rule.application_class.as_str().to_owned(),
                workspace: rule
                    .workspace
                    .as_ref()
                    .map(|value| value.as_str().to_owned()),
                profile_id: rule.profile_id.as_str().to_owned(),
            })
        })
        .collect::<Result<Vec<_>, DeckError>>()?;
    let policy = ContextPolicy {
        enabled: collection.context.enabled,
        default_profile_id: collection
            .effective_default_profile()
            .map(|id| id.as_str().to_owned()),
        manual_profile_id: None,
        rules,
    };
    myxstream_deck_model::context::decide(
        &policy,
        context,
        collection
            .live_target()
            .map(|(profile, _)| profile.as_str()),
        current_profile_id,
        &profiles,
    )
    .map_err(|_| DeckError::Internal("stored context policy is invalid"))
}

pub(super) fn fill_random(buffer: &mut [u8]) -> Result<(), DeckError> {
    let mut rest = buffer;
    while !rest.is_empty() {
        match rustix::rand::getrandom(&mut *rest, rustix::rand::GetRandomFlags::empty()) {
            Ok(0) => return Err(DeckError::Internal("OS randomness returned no bytes")),
            Ok(count) => {
                rest = rest.get_mut(count..).ok_or(DeckError::Internal(
                    "OS randomness returned an invalid count",
                ))?;
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return Err(DeckError::Internal("OS randomness is unavailable")),
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct EditOutcome {
    pub(super) changed: bool,
    pub(super) created: Created,
    pub(super) removed_page_landing: Option<Id>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "the edit carries its history mode and layout context"
)]
pub(super) fn edit_session(
    session: &mut Session,
    live: bool,
    op: dto::EditOp,
    foreign_copy: Option<stored::Control>,
    geometry: stored::Geometry,
    surfaces: Surfaces,
    ids: &mut IdAllocator,
    actions: &dyn ActionContract,
) -> Result<EditOutcome, DeckError> {
    match op {
        dto::EditOp::DraftUndo(_) => history_move(session, true, live),
        dto::EditOp::DraftRedo(_) => history_move(session, false, live),
        dto::EditOp::DraftDiscard(_) => {
            let Some(previous) = session.draft.take() else {
                return Ok(EditOutcome::default());
            };
            let base = session
                .base_revision
                .take()
                .ok_or_else(history_base_missing)?;
            session.push_undo(previous, base, false)?;
            Ok(EditOutcome {
                changed: true,
                ..EditOutcome::default()
            })
        }
        other => {
            let before = session.draft.clone().ok_or(DeckError::DraftDirty)?; // clone: session rollback retains the pre-edit value while the candidate is mutated.
            let mut after = before.clone(); // clone: no-op detection and undo retain the pre-edit layout.
            let mut created = Created::default();
            let mut removed_page_landing = None;
            apply_layout_edit(
                &mut after,
                other,
                foreign_copy,
                geometry,
                surfaces,
                ids,
                actions,
                &mut created,
                &mut removed_page_landing,
            )?;
            if after == before {
                return Ok(EditOutcome::default());
            }
            session.draft = Some(after);
            let base = session.base_revision.ok_or_else(history_base_missing)?;
            session.push_undo(before, base, live)?;
            Ok(EditOutcome {
                changed: true,
                created,
                removed_page_landing,
            })
        }
    }
}

/// Explicit restore uses the current committed revision.
pub(super) fn restore_draft(
    session: &mut Session,
    value: &dto::DraftRestore,
    committed_revision: Revision,
) -> Result<EditOutcome, DeckError> {
    if !value.confirm {
        return Err(DeckError::ConfirmationRequired);
    }
    let stack = match value.history_id.stack() {
        HistoryStack::Undo => &session.undo,
        HistoryStack::Redo => &session.redo,
    };
    let index = usize::from(value.history_id.index());
    let entry = stack
        .iter()
        .rev()
        .nth(index)
        .ok_or(DeckError::UnknownHistoryEntry(value.history_id))?;
    let layout = entry.layout.as_ref().clone(); // clone: restore gives the editing view its own layout.
    if session.draft.as_ref() == Some(&layout) && session.base_revision == Some(committed_revision)
    {
        return Ok(EditOutcome::default());
    }
    let previous_base = session.base_revision.replace(committed_revision);
    let previous = session.draft.replace(layout);
    if let Some(previous) = previous {
        session.push_undo(
            previous,
            previous_base.ok_or_else(history_base_missing)?,
            false,
        )?;
    } else {
        session.bump()?;
    }
    Ok(EditOutcome {
        changed: true,
        ..EditOutcome::default()
    })
}

fn history_base_missing() -> DeckError {
    invariant("history layout has no committed base")
}

fn history_move(session: &mut Session, undo: bool, live: bool) -> Result<EditOutcome, DeckError> {
    let source = if undo {
        &mut session.undo
    } else {
        &mut session.redo
    };
    let Some(index) = source.iter().rposition(|entry| entry.live == live) else {
        return Ok(EditOutcome::default());
    };
    let target = source.remove(index);
    if let Some(current) = session.draft.take() {
        let destination = if undo {
            &mut session.redo
        } else {
            &mut session.undo
        };
        super::super::authoring::push_history(
            destination,
            HistorySnapshot {
                source_draft_revision: session.draft_revision,
                layout: Arc::new(current),
                base_revision: session.base_revision.ok_or_else(history_base_missing)?,
                live,
            },
        );
    }
    session.base_revision = Some(target.base_revision);
    if live {
        session.redo.retain(|entry| entry.live);
    }
    session.draft = Some(Arc::unwrap_or_clone(target.layout));
    session.bump()?;
    Ok(EditOutcome {
        changed: true,
        ..EditOutcome::default()
    })
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the protocol fixes one exhaustive 21-operation table with shared edit accumulators"
)]
fn apply_layout_edit(
    layout: &mut stored::Layout,
    op: dto::EditOp,
    foreign_copy: Option<stored::Control>,
    geometry: stored::Geometry,
    surfaces: Surfaces,
    ids: &mut IdAllocator,
    actions: &dyn ActionContract,
    created: &mut Created,
    removed_page_landing: &mut Option<Id>,
) -> Result<(), DeckError> {
    match op {
        dto::EditOp::PageCreate(value) => {
            if value.touch_strip.is_some() && !surfaces.touch_strip {
                return Err(DeckError::NoTouchStrip);
            }
            let page_id = ids.allocate().map_err(|_| DeckError::RevisionExhausted)?;
            layout.pages.push(stored::Page {
                invalid: None,
                id: page_id.clone(), // clone: navigation state and the edited layout each retain this page identity.
                name: value
                    .name
                    .map(|name| stored_name(name.as_str()))
                    .transpose()?,
                keys: vec![None; geometry.keys],
                dials: vec![None; geometry.dials],
                infobar: new_page_infobar(surfaces.window, actions, ids)?,
                appearance: stored::Appearance {
                    touch_strip: value.touch_strip.map(crate::wire::background_from_input),
                    ..stored::Appearance::default()
                },
                extra: Map::new(),
            });
            created.page_id = Some(page_id);
        }
        dto::EditOp::PageRename(value) => {
            // `null` clears the stored name, so the page shows its position
            // again.
            page_mut(layout, &value.page_id)?.name = value
                .name
                .as_ref()
                .map(|name| name.as_str().trim())
                .filter(|name| !name.is_empty())
                .map(stored_name)
                .transpose()?;
        }
        dto::EditOp::PageRemove(value) => {
            if !value.confirm {
                return Err(DeckError::ConfirmationRequired);
            }
            let index = layout
                .pages
                .iter()
                .position(|page| page.id == value.page_id)
                .ok_or_else(|| DeckError::UnknownPage(value.page_id.clone()))?; // clone: navigation state and the edited layout each retain this page identity.
            if index == 0
                && layout
                    .pages
                    .first()
                    .is_some_and(|page| page.invalid.is_none())
            {
                return Err(DeckError::FirstPage);
            }
            if layout.pages.len() <= 1 {
                return Err(DeckError::LastPage);
            }
            *removed_page_landing = layout
                .pages
                .iter()
                .skip(index + 1)
                .find(|page| page.invalid.is_none())
                .or_else(|| {
                    layout
                        .pages
                        .iter()
                        .take(index)
                        .rev()
                        .find(|page| page.invalid.is_none())
                })
                .map(|page| page.id.clone()); // clone: landing survives removal of the neighbouring page borrow.
            layout.pages.remove(index);
            layout.unplaced.retain(|row| row.page_id != value.page_id);
        }
        dto::EditOp::PageDuplicate(value) => {
            let index = layout
                .pages
                .iter()
                .position(|page| page.id == value.page_id)
                .ok_or_else(|| DeckError::UnknownPage(value.page_id.clone()))?; // clone: navigation state and the edited layout each retain this page identity.
            let mut copied = layout
                .pages
                .get(index)
                .filter(|page| page.invalid.is_none())
                .ok_or_else(|| DeckError::UnknownPage(value.page_id.clone()))? // clone: navigation state and the edited layout each retain this page identity.
                .clone(); // clone: duplication mutates a new page while the source stays in place.
            let new_page = ids.allocate().map_err(|_| DeckError::RevisionExhausted)?;
            let pages = BTreeMap::from([(copied.id.clone(), new_page.clone())]); // clone: navigation state and the edited layout each retain this page identity.
            copied.id = new_page.clone(); // clone: navigation state and the edited layout each retain this page identity.
            if let Some(name) = value.name {
                copied.name = Some(stored_name(name.as_str())?);
            }
            for control in copied
                .keys
                .iter_mut()
                .chain(&mut copied.dials)
                .chain(std::iter::once(&mut copied.infobar))
                .flatten()
            {
                fresh_control_ids(control, ids)?;
                actions.remap_layout_references(control, &pages);
            }
            let copied_unplaced = layout
                .unplaced
                .iter()
                .filter(|row| row.page_id == value.page_id)
                .cloned()
                .map(|mut row| {
                    row.page_id = new_page.clone(); // clone: navigation state and the edited layout each retain this page identity.
                    fresh_control_ids(&mut row.control, ids)?;
                    actions.remap_layout_references(&mut row.control, &pages);
                    Ok(row)
                })
                .collect::<Result<Vec<_>, DeckError>>()?;
            layout.pages.insert(index + 1, copied);
            layout.unplaced.extend(copied_unplaced);
            created.page_id = Some(new_page);
        }
        dto::EditOp::PageMove(value) => {
            let old = layout
                .pages
                .iter()
                .position(|page| page.id == value.page_id)
                .ok_or_else(|| DeckError::UnknownPage(value.page_id.clone()))?; // clone: navigation state and the edited layout each retain this page identity.
            let index = usize::try_from(value.index.get()).map_err(|_| index_error())?;
            if index >= layout.pages.len() {
                return Err(index_error());
            }
            let page = layout.pages.remove(old);
            layout.pages.insert(index, page);
        }
        dto::EditOp::PageSetAppearance(value) => {
            let parts = value.into_parts();
            if parts.target == dto::AppearanceTarget::TouchStrip && !surfaces.touch_strip {
                return Err(DeckError::NoTouchStrip);
            }
            let appearance = crate::wire::background_from_input(parts.appearance);
            let page = page_mut(layout, &parts.page_id)?;
            match parts.target {
                dto::AppearanceTarget::Keys => page.appearance.keys = Some(appearance),
                dto::AppearanceTarget::TouchStrip => page.appearance.touch_strip = Some(appearance),
            }
        }
        dto::EditOp::PageClearAppearance(value) => {
            if value.target == dto::AppearanceTarget::TouchStrip && !surfaces.touch_strip {
                return Err(DeckError::NoTouchStrip);
            }
            let page = page_mut(layout, &value.page_id)?;
            match value.target {
                dto::AppearanceTarget::Keys => page.appearance.keys = None,
                dto::AppearanceTarget::TouchStrip => page.appearance.touch_strip = None,
            }
        }
        dto::EditOp::ControlSet(value) => {
            set_control(
                layout,
                dto::ControlWrite {
                    page_id: value.page_id,
                    kind: value.kind,
                    index: value.index,
                    control: Some(value.control),
                },
                geometry,
                surfaces.window,
                ids,
                actions,
                None,
                created,
            )?;
        }
        dto::EditOp::ControlSetMany(value) => {
            let mut writes = value.writes.into_parts().into_vec().into_iter();
            let first = writes
                .next()
                .ok_or_else(|| invariant("typed control.set_many lost its target write"))?;
            let second = writes
                .next()
                .ok_or_else(|| invariant("typed control.set_many lost its source write"))?;
            let first_index = checked_control_slot(layout, &first, geometry, surfaces.window)?;
            let second_index = checked_control_slot(layout, &second, geometry, surfaces.window)?;
            let first_page = first.page_id.clone(); // clone: move validation reads the written target after consuming its request.
            let first_kind = first.kind;
            let first_existing = take_control(layout, &first, first_index)?;
            let second_existing = take_control(layout, &second, second_index)?;
            // Each non-null write keeps its slot's top-level id when its
            // action is unchanged, so a nested id is judged against those
            // retained ids. A null source contributes no retained id.
            let mut used = control_ids(layout);
            used.extend(
                [
                    kept_control_id(first_existing.as_deref(), &first),
                    kept_control_id(second_existing.as_deref(), &second),
                ]
                .into_iter()
                .flatten(),
            );
            // `ControlSpec` carries no top-level id. For a null-source page
            // move, an empty target therefore uses the source as its
            // identity predecessor; the ordinary same-action rule keeps
            // the exact id.
            let moved_identity = if second.control.is_none() {
                second_existing.as_deref()
            } else {
                None
            };
            let first_bytes = set_control_with_used(
                layout,
                first,
                first_index,
                [
                    first_existing.as_deref().or(moved_identity),
                    second_existing.as_deref(),
                ],
                &mut used,
                ids,
                actions,
                Some(0),
                created,
            )?;
            if second.control.is_none() {
                let target = layout
                    .page(&first_page)
                    .and_then(|page| {
                        page.slots(crate::wire::stored_slot_kind(first_kind))
                            .get(first_index)
                    })
                    .and_then(Option::as_deref)
                    .ok_or_else(|| invariant("control.set_many lost its written target"))?;
                let moved = second_existing.as_deref().is_some_and(|source| {
                    let same_control = |candidate: &stored::Control| {
                        candidate.id == source.id
                            && candidate.action.plugin == source.action.plugin
                            && candidate.action.uuid == source.action.uuid
                    };
                    same_control(target)
                        || target
                            .children
                            .iter()
                            .chain(target.dial_bank.iter().flat_map(|bank| bank.members.iter()))
                            .any(same_control)
                });
                if !moved {
                    return Err(null_source_not_moved());
                }
            }
            let mut second_created = Created::default();
            let second_bytes = if second.control.is_some() {
                set_control_with_used(
                    layout,
                    second,
                    second_index,
                    [second_existing.as_deref(), first_existing.as_deref()],
                    &mut used,
                    ids,
                    actions,
                    Some(1),
                    &mut second_created,
                )?
            } else {
                0
            };
            // The singular field still identifies the target write.
            let allocated: Vec<_> = created
                .control_id
                .iter()
                .cloned()
                .chain(second_created.control_id)
                .collect();
            if !allocated.is_empty() {
                created.control_ids = Some(
                    myxstream_ipc::types::UniqueVec::new(allocated)
                        .map_err(|_| invariant("bulk write did not allocate distinct ids"))?,
                );
            }
            if first_bytes.saturating_add(second_bytes)
                > myxstream_ipc::dto::deck::layout::MAX_REQUEST_CONTROL_BYTES
            {
                return Err(DeckError::InvalidParameter {
                    path: JsonPointer::root().key("op").key("writes"),
                    reason: myxstream_ipc::error::Reason::TooLong,
                });
            }
        }
        dto::EditOp::ControlClear(value) => {
            if !value.confirm {
                return Err(DeckError::ConfirmationRequired);
            }
            let index = checked_slot(
                layout,
                &value.page_id,
                value.kind,
                value.index.get(),
                geometry,
                surfaces.window,
            )?;
            *slot_mut(page_mut(layout, &value.page_id)?, value.kind)
                .get_mut(index)
                .ok_or(DeckError::OutsideGeometry)? = None;
        }
        dto::EditOp::ControlMove(value) => {
            relocate_control(
                layout,
                Relocation::move_control(&value),
                (geometry, surfaces.window),
                ids,
                actions,
                created,
            )?;
        }
        dto::EditOp::ControlCopy(value) => {
            relocate_control(
                layout,
                Relocation::copy_control(&value, foreign_copy),
                (geometry, surfaces.window),
                ids,
                actions,
                created,
            )?;
        }
        dto::EditOp::ControlSetInheritBackground(value) => {
            let index = checked_slot(
                layout,
                &value.page_id,
                SlotKind::Dial,
                value.index.get(),
                geometry,
                surfaces.window,
            )?;
            let control = slot_mut(page_mut(layout, &value.page_id)?, SlotKind::Dial)
                .get_mut(index)
                .and_then(Option::as_deref_mut)
                // Authoring reports an empty control.
                // Control Test reports an empty test slot.
                .ok_or(DeckError::EmptyControl)?;
            if control.invalid_in_tree().is_some() {
                return Err(super::controls::invalid_control_settings(
                    super::control_input_path(None),
                ));
            }
            let state = usize::try_from(control.initial_state.get())
                .ok()
                .and_then(|index| control.states.get_mut(index))
                .ok_or_else(state_error)?;
            state.inherit_background = value.inherit;
        }
        dto::EditOp::InfobarCopyToPages(value) => {
            copy_infobar_to_pages(layout, &value, surfaces.window, ids, actions)?;
        }
        dto::EditOp::PageCopyTouchStripToPages(value) => {
            copy_touch_strip_to_pages(layout, &value, surfaces.touch_strip)?;
        }
        dto::EditOp::UnplacedRemove(value) => {
            if !value.confirm {
                return Err(DeckError::ConfirmationRequired);
            }
            let Some(index) = layout
                .unplaced
                .iter()
                .position(|row| row.control.id == value.control_id)
            else {
                return Err(DeckError::UnknownControl(value.control_id));
            };
            layout.unplaced.remove(index);
        }
        dto::EditOp::DraftReflow(_) => reflow(layout, geometry, surfaces.window)?,
        dto::EditOp::DraftUndo(_)
        | dto::EditOp::DraftRedo(_)
        | dto::EditOp::DraftDiscard(_)
        | dto::EditOp::DraftRestore(_) => {
            return Err(invariant("history operation reached layout edit dispatch"));
        }
    }
    Ok(())
}

/// A null source write whose control the target does not take: the null is
/// not admitted there.
fn null_source_not_moved() -> DeckError {
    DeckError::InvalidParameter {
        path: control_input_path(Some(1)),
        reason: myxstream_ipc::error::Reason::NullNotAllowed,
    }
}

pub(super) fn require_device<'a>(
    state: &'a stored::DeckState,
    id: &Id,
) -> Result<&'a stored::Device, DeckError> {
    check_stored_device(state, id)?;
    recovery_device(state, id)
}

/// Refuse mutations even when only a retained collection exists for this id.
pub(super) fn check_stored_device(state: &stored::DeckState, id: &Id) -> Result<(), DeckError> {
    if state
        .devices
        .get(id)
        .is_some_and(|device| device.invalid.is_some())
    {
        return Err(DeckError::InvalidStoredDevice);
    }
    if state
        .collections
        .get(id)
        .is_some_and(|collection| collection.invalid.is_some())
    {
        return Err(DeckError::InvalidStoredCollection);
    }
    Ok(())
}

pub(super) fn recovery_device<'a>(
    state: &'a stored::DeckState,
    id: &Id,
) -> Result<&'a stored::Device, DeckError> {
    state
        .devices
        .get(id)
        .ok_or_else(|| DeckError::UnknownDeck(DeviceId::new(id.clone()))) // clone: the candidate and emitted effect each retain this device identity.
}

/// What a device's pages carry beyond keys and dials: a touch strip
/// background, and the Neo Infobar slot of a deck with a window.
#[derive(Clone, Copy, Debug)]
pub(super) struct Surfaces {
    touch_strip: bool,
    window: bool,
}

impl Surfaces {
    pub(super) fn of(device: &stored::Device) -> Self {
        Self {
            touch_strip: has_touch_strip(device),
            window: device.has_window(),
        }
    }
}
