//! Catalogue writes made by providers, outside authoring revisions and history.

use std::time::Duration;
use std::{collections::BTreeMap, sync::Arc};

use myxstream_actions::Settings;
use myxstream_actions::events::ControlSettingsTarget;
use myxstream_core::values::Id;
use myxstream_deck_model::codec::deck_state::{
    Catalog, Control, ControlRoot, GestureKind, Layout, SlotKind, control_settings_fit,
};
use myxstream_ipc::dto::deck::layout::MAX_REQUEST_CONTROL_BYTES;
use tokio::time::Instant;

use super::catalog::{CatalogWriter, CommitOutcome};
use super::{Snapshot, authoring::HeadMemo};

pub(super) const FLUSH_DELAY: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Default)]
pub(crate) struct ControlSettings {
    pub(crate) settings: Option<Settings>,
    pub(crate) resources: Option<Settings>,
}

pub(super) fn update(
    current: &Snapshot,
    target: &ControlSettingsTarget,
    values: &ControlSettings,
) -> Option<(Snapshot, bool)> {
    let device = Id::new(target.device.as_str()).ok()?;
    let profile = Id::new(target.profile.as_str()).ok()?;
    let control = Id::new(target.control.as_str()).ok()?;
    let committed = &current
        .catalog
        .state()
        .collections
        .get(&device)?
        .profiles
        .get(&profile)?
        .layout;
    let (location, before) = find_root(committed, &control)?;
    let (edited, committed_delta) = edited_root(before, &control, target, values)?;
    let changed = before != &edited;
    if changed
        && !crate::stores::accepts_control_at(current.catalog.state(), &device, &profile, &edited)
    {
        return None;
    }
    // clone: provider writes publish an immutable successor without advancing revisions.
    let mut next = current.clone();
    let draft = next
        .sessions
        .get_mut(&device)
        .and_then(|profiles| profiles.get_mut(&profile))
        .and_then(|session| session.draft.as_mut());
    let draft_delta = if let Some(draft) = draft
        && let Some((location, before)) = find_root(draft, &control)
        && get_control(before, &control).is_some_and(|control| matches_action(control, target))
    {
        let (edited, delta) = edited_root(before, &control, target, values)?;
        *location.get_mut(draft)? = edited;
        delta
    } else {
        0
    };
    let size = next.authoring_sizes.get_mut(&device)?;
    *size = size.checked_add_signed(committed_delta.checked_add(draft_delta)?)?;
    if *size > crate::wire::MAX_AUTHORING_STATE_BYTES {
        return None;
    }
    if changed {
        next.catalog = next
            .catalog
            .with_provider_control(&device, &profile, location, edited)
            .ok()?;
    }
    next.heads = HeadMemo::default();
    let tracked = Arc::make_mut(&mut next.provider_values)
        .entry(target.to_owned())
        .or_default();
    let tracked = Arc::make_mut(tracked);
    if values.settings.is_some() {
        tracked.settings.clone_from(&values.settings);
    }
    if values.resources.is_some() {
        tracked.resources.clone_from(&values.resources);
    }
    Some((next, changed))
}

fn edited_root(
    before: &Control,
    id: &Id,
    target: &ControlSettingsTarget,
    values: &ControlSettings,
) -> Option<(Control, isize)> {
    if before.invalid_in_tree().is_some() {
        return None;
    }
    // clone: admission must preserve the original tree when the edited one exceeds a limit.
    let mut edited = before.clone();
    let changed = get_control_mut(&mut edited, id)?;
    if !matches_action(changed, target) {
        return None;
    }
    replace(changed, values);
    if !control_settings_fit(&changed.settings, &changed.resources) {
        return None;
    }
    let measured = crate::wire::measured_control_bytes(&edited).ok()?;
    if measured > MAX_REQUEST_CONTROL_BYTES {
        return None;
    }
    let after = isize::try_from(reply_size(&edited)?).ok()?;
    let before = isize::try_from(reply_size(before)?).ok()?;
    Some((edited, after - before))
}

fn reply_size(control: &Control) -> Option<usize> {
    let wire = crate::wire::control(control).ok()?;
    myxstream_ipc::codec::to_vec(&wire)
        .ok()
        .map(|bytes| bytes.len())
}

fn replace(control: &mut Control, values: &ControlSettings) {
    if let Some(settings) = &values.settings {
        control.settings.clone_from(settings);
    }
    if let Some(resources) = &values.resources {
        control.resources.clone_from(resources);
        myxstream_deck_model::codec::deck_state::normalise_control_resources(
            &mut control.resources,
        );
    }
}

pub(super) fn matches_action(control: &Control, target: &ControlSettingsTarget) -> bool {
    control.action.plugin.as_str() == target.action.plugin.as_str()
        && control.action.uuid.as_str() == target.action.action.as_str()
}

fn find_root<'a>(layout: &'a Layout, id: &Id) -> Option<(ControlRoot, &'a Control)> {
    for (page_index, page) in layout.pages.iter().enumerate() {
        for kind in [SlotKind::Key, SlotKind::Dial, SlotKind::Infobar] {
            for (index, slot) in page.slots(kind).iter().enumerate() {
                if let Some(control) = slot.as_deref()
                    && get_control(control, id).is_some()
                {
                    return Some((ControlRoot::Placed(page_index, kind, index), control));
                }
            }
        }
    }
    layout.unplaced.iter().enumerate().find_map(|(index, row)| {
        get_control(&row.control, id).map(|_| (ControlRoot::Unplaced(index), &row.control))
    })
}

pub(crate) fn get_control<'a>(control: &'a Control, id: &Id) -> Option<&'a Control> {
    if &control.id == id {
        return Some(control);
    }
    let gestures = [&control.gestures.double_press, &control.gestures.hold]
        .into_iter()
        .flatten()
        .filter_map(|gesture| match &gesture.kind {
            GestureKind::Action { control } => Some(control.as_ref()),
            GestureKind::Choice { .. } => None,
        });
    control
        .children
        .iter()
        .chain(gestures)
        .chain(control.dial_bank.iter().flat_map(|bank| &bank.members))
        .find_map(|child| get_control(child, id))
}

pub(super) fn get_control_mut<'a>(control: &'a mut Control, id: &Id) -> Option<&'a mut Control> {
    if &control.id == id {
        return Some(control);
    }
    let gestures = [
        &mut control.gestures.double_press,
        &mut control.gestures.hold,
    ]
    .into_iter()
    .flatten()
    .filter_map(|gesture| match &mut gesture.kind {
        GestureKind::Action { control } => Some(control.as_mut()),
        GestureKind::Choice { .. } => None,
    });
    control
        .children
        .iter_mut()
        .chain(gestures)
        .chain(
            control
                .dial_bank
                .iter_mut()
                .flat_map(|bank| &mut bank.members),
        )
        .find_map(|child| get_control_mut(child, id))
}

pub(super) type ProviderValues = BTreeMap<ControlSettingsTarget, Arc<ControlSettings>>;

pub(super) fn overlay(layout: &mut Layout, device: &Id, profile: &Id, tracked: &ProviderValues) {
    for (target, values) in tracked {
        if target.device.as_str() != device.as_str() || target.profile != profile.as_str() {
            continue;
        }
        let Ok(id) = Id::new(target.control.as_str()) else {
            continue;
        };
        let Some((location, _)) = find_root(layout, &id) else {
            continue;
        };
        if let Some(control) = location
            .get_mut(layout)
            .and_then(|root| get_control_mut(root, &id))
            && matches_action(control, target)
        {
            replace(control, values);
        }
    }
}

pub(super) async fn wait_to_flush(deadline: Option<Instant>) {
    if let Some(deadline) = deadline {
        tokio::time::sleep_until(deadline).await;
    } else {
        std::future::pending::<()>().await;
    }
}

pub(super) async fn flush(
    writer: &mut Option<Box<dyn CatalogWriter>>,
    snapshot: &mut Arc<Snapshot>,
) -> bool {
    let Some(mut owned) = writer.take() else {
        return false;
    };
    // clone: the blocking worker encodes the immutable admitted catalogue.
    let catalog = snapshot.catalog.clone();
    let result = tokio::task::spawn_blocking(move || {
        let result = publish(owned.as_mut(), catalog);
        (owned, result)
    })
    .await;
    let Ok((returned, result)) = result else {
        tracing::error!("control settings publication worker failed");
        return false;
    };
    *writer = Some(returned);
    let next = Arc::make_mut(snapshot);
    match result {
        Ok((catalog, CommitOutcome::Applied { store_problems })) => {
            next.catalog = catalog;
            next.store_problems = store_problems;
            true
        }
        Ok((
            _,
            CommitOutcome::Failed { store_problems, .. }
            | CommitOutcome::Reconciled { store_problems, .. },
        )) => {
            next.store_problems = store_problems;
            false
        }
        Err(error) => {
            tracing::warn!(?error, "control settings publication failed");
            false
        }
    }
}

fn publish(
    writer: &mut dyn CatalogWriter,
    catalog: Catalog,
) -> Result<(Catalog, CommitOutcome), crate::error::DeckError> {
    match catalog.encode_pending() {
        Ok((ready, bytes)) => writer
            .flush_control_settings(&bytes)
            .map(|outcome| (ready, outcome)),
        Err(error) => writer
            .fail_control_settings_flush(super::catalog::commit_error(error))
            .map(|outcome| (catalog, outcome)),
    }
}
