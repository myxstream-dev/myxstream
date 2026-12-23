//! Layout reflow, retargeting, and grid helpers.

use myxstream_ipc::dto::deck::profile::ReferenceLocation::{Committed, Draft, History};

use crate::wire::wire_invariant;

use super::{
    ActionContract, AtLeastOne, BTreeMap, BoundedVec, Count, DeckError, DeviceId, Digest, Id,
    JsonPointer, Map, Name, Patch, Revision, SaverPreset, Session, SleepPreset, UniqueVec,
    VirtualSurface, device, invariant, json, profile, require_collection, stored, stored_revision,
    stored_values,
};

/// Moves every control outside the device's slots into `unplaced`, never
/// truncating. On a deck without a window a filled Infobar slot
/// becomes an unplaced `infobar` row at index 0.
pub(super) fn reflow(
    layout: &mut stored::Layout,
    geometry: stored::Geometry,
    window: bool,
) -> Result<(), DeckError> {
    let reason = stored_values::Text::new("outside-device-geometry")
        .ok_or_else(|| invariant("static reflow reason is invalid"))?;
    for page in &mut layout.pages {
        if !window && let Some(control) = page.infobar.take() {
            layout.unplaced.push(stored::Unplaced {
                page_id: page.id.clone(), // clone: the page and its unplaced row each retain this identity.
                kind: stored::SlotKind::Infobar,
                index: stored::SlotIndex::new(0)
                    .ok_or_else(|| invariant("the infobar index is invalid"))?,
                reason: reason.clone(), // clone: each displaced control owns the shared displacement reason.
                control: *control,
                extra: Map::new(),
            });
        }
        for (kind, slots, maximum) in [
            (stored::SlotKind::Key, &mut page.keys, geometry.keys),
            (stored::SlotKind::Dial, &mut page.dials, geometry.dials),
        ] {
            for (offset, control) in slots.drain(maximum.min(slots.len())..).enumerate() {
                if let Some(control) = control {
                    let index = maximum.saturating_add(offset);
                    let index = stored::SlotIndex::new(i64::try_from(index).unwrap_or(i64::MAX))
                        .ok_or_else(|| invariant("bounded reflow index is invalid"))?;
                    layout.unplaced.push(stored::Unplaced {
                        page_id: page.id.clone(), // clone: navigation state and the edited layout each retain this page identity.
                        kind,
                        index,
                        reason: reason.clone(), // clone: each displaced control owns the shared displacement reason.
                        control: *control,
                        extra: Map::new(),
                    });
                }
            }
            slots.resize_with(maximum, || None);
        }
    }
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    reason = "the preview binds every disclosed removal effect"
)]
pub(super) fn removal_preview(
    revision: Revision,
    catalog: &stored::DeckState,
    sessions: &BTreeMap<Id, BTreeMap<Id, Session>>,
    device_id: &Id,
    profile_id: &Id,
    actions: &dyn ActionContract,
) -> Result<profile::RemovalPreview, DeckError> {
    let collection = require_collection(catalog, device_id)?;
    let target = collection
        .profiles
        .get(profile_id)
        .ok_or_else(|| DeckError::UnknownProfile(profile_id.clone()))?; // clone: the mutation lookup and returned effect each retain this profile identity.
    let default_id = collection.effective_default_profile().cloned();
    let default_name = default_id
        .as_ref()
        .and_then(|id| collection.profiles.get(id))
        .map(|value| {
            let name = value.name.as_str();
            Name::new(name).map_err(|error| {
                wire_invariant(
                    "removal_preview",
                    "defaultProfileName",
                    error.reason(),
                    Some(name.len()),
                )
            })
        })
        .transpose()?;
    let rule_ids = collection
        .context
        .rules
        .iter()
        .filter(|rule| &rule.profile_id == profile_id)
        .map(|rule| rule.id.clone()) // clone: stored context state and its mutation result own separate identities.
        .collect::<Vec<_>>();
    let mut references = Vec::new();
    let device_sessions = sessions.get(device_id);
    for location in [Committed, Draft, History] {
        for (owner_id, owner) in &collection.profiles {
            if owner_id == profile_id {
                continue;
            }
            let session = device_sessions.and_then(|sessions| sessions.get(owner_id));
            let committed = (location == Committed).then_some(&owner.layout);
            let draft = session
                .filter(|_| location == Draft)
                .and_then(|session| session.draft.as_ref());
            let history = session
                .filter(|_| location == History)
                .into_iter()
                .flat_map(|session| session.undo.iter().chain(&session.redo))
                .map(|entry| entry.layout.as_ref());
            add_references(
                &mut references,
                owner_id,
                location,
                committed.into_iter().chain(draft).chain(history),
                profile_id,
                actions,
            );
        }
    }
    let mut reasons = Vec::new();
    if collection.profiles.len() <= 1 && target.invalid.is_none() {
        reasons.push(profile::ProtectedReasonKind::LastProfile);
    }
    if default_id.as_ref() == Some(profile_id) {
        reasons.push(profile::ProtectedReasonKind::DefaultProfile);
    }
    if target
        .bundle_source
        .as_ref()
        .is_some_and(|source| source.readonly)
    {
        reasons.push(profile::ProtectedReasonKind::ReadOnly);
    }
    if references.iter().any(|reference| {
        collection
            .profiles
            .get(&reference.profile_id)
            .and_then(|value| value.bundle_source.as_ref())
            .is_some_and(|source| source.readonly)
    }) {
        reasons.push(profile::ProtectedReasonKind::ReadOnlyReference);
    }
    let catalog_revision = stored_revision(catalog.revision)?;
    let protected_reasons = reasons
        .iter()
        .copied()
        .map(|reason| profile::ProtectedReason { reason })
        .collect::<Vec<_>>();
    let live = collection.live_profile_id.as_ref() == Some(profile_id);
    let token_value = json!({
        "catalogRevision": catalog_revision,
        "deviceId": DeviceId::new(device_id.clone()), // clone: the candidate and emitted effect each retain this device identity.
        "profileId": profile_id,
        "defaultProfileId": default_id,
        "live": live,
        "ruleIds": rule_ids,
        "references": references,
        "protectedReasons": protected_reasons,
    });
    let impact_token = myxstream_core::ids::canonical_digest_owned(token_value)
        .ok()
        .and_then(|value| Digest::new(value).ok())
        .ok_or_else(|| invariant("removal impact digest is invalid"))?;
    let page_count = Count::new(target.layout.pages.len() as u64)
        .ok_or_else(|| invariant("bounded page count does not fit the wire"))?;
    let control_count = target
        .layout
        .pages
        .iter()
        .map(|page| {
            page.keys.iter().filter(|slot| slot.is_some()).count()
                + page.dials.iter().filter(|slot| slot.is_some()).count()
        })
        .sum::<usize>();
    let can_delete = reasons.is_empty() && (default_id.is_some() || target.invalid.is_some());
    let reference_count = Count::new(references.len() as u64)
        .ok_or_else(|| invariant("reference count does not fit the wire"))?;
    references.truncate(profile::MAX_PROFILE_REMOVAL_REFERENCES);
    let parts = profile::RemovalPreviewParts {
        revision,
        device_id: DeviceId::new(device_id.clone()), // clone: the candidate and emitted effect each retain this device identity.
        catalog_revision,
        profile_id: profile_id.clone(), // clone: the mutation lookup and returned effect each retain this profile identity.
        profile_name: Name::new(target.name.as_str()).map_err(|error| {
            wire_invariant(
                "removal_preview",
                "profileName",
                error.reason(),
                Some(target.name.as_str().len()),
            )
        })?,
        default_profile_id: default_id,
        default_profile_name: default_name,
        live,
        page_count,
        control_count: Count::new(control_count as u64)
            .ok_or_else(|| invariant("bounded control count does not fit the wire"))?,
        rule_ids: UniqueVec::new(rule_ids)
            .map_err(|error| wire_invariant("removal_preview", "ruleIds", error.reason(), None))?,
        reference_count,
        references: BoundedVec::new(references).map_err(|error| {
            wire_invariant("removal_preview", "references", error.reason(), None)
        })?,
        protected_reasons: UniqueVec::new(protected_reasons).map_err(|error| {
            wire_invariant("removal_preview", "protectedReasons", error.reason(), None)
        })?,
        can_delete,
        impact_token,
    };
    profile::RemovalPreview::new(parts)
        .map_err(|error| wire_invariant("removal_preview", "RemovalPreview", error.reason(), None))
}

fn add_references<'a>(
    references: &mut Vec<profile::ProfileReference>,
    profile_id: &Id,
    location: profile::ReferenceLocation,
    layouts: impl Iterator<Item = &'a stored::Layout>,
    target: &Id,
    actions: &dyn ActionContract,
) {
    let mut seen = std::collections::HashSet::new();
    references.extend(
        layouts
            .flat_map(crate::wire::layout_controls)
            .flat_map(|(_, control)| actions.profile_reference_controls(control, target))
            .filter(|id| seen.insert(id.clone())) // clone: deduplication retains the identity of each returned row.
            .map(|control_id| profile::ProfileReference {
                profile_id: profile_id.clone(), // clone: each preview row owns its profile identity.
                control_id,
                location,
            }),
    );
}

pub(super) fn retarget_layout(
    layout: &mut stored::Layout,
    source: &Id,
    target: Option<&Id>,
    actions: &dyn ActionContract,
) -> bool {
    let mut changed = false;
    for control in layout
        .pages
        .iter_mut()
        .flat_map(|page| {
            page.keys
                .iter_mut()
                .chain(&mut page.dials)
                .chain(std::iter::once(&mut page.infobar))
        })
        .filter_map(Option::as_deref_mut)
        .chain(layout.unplaced.iter_mut().map(|row| &mut row.control))
    {
        if actions.references_profile(control, source) {
            actions.remap_profile_reference(control, source, target);
            changed = true;
        }
    }
    changed
}

fn merge_colour_trim(
    current: &mut Option<device::ColourTrim>,
    patch: &Patch<AtLeastOne<device::ColourTrimPatch>>,
) -> Result<(), DeckError> {
    match patch {
        Patch::Absent => {}
        Patch::Clear => {
            *current = Some(device::ColourTrim {
                red: device::ColourGain::new(100)
                    .ok_or_else(|| invariant("default red trim is invalid"))?,
                green: device::ColourGain::new(100)
                    .ok_or_else(|| invariant("default green trim is invalid"))?,
                blue: device::ColourGain::new(100)
                    .ok_or_else(|| invariant("default blue trim is invalid"))?,
                gamma: device::ColourGamma::new(100)
                    .ok_or_else(|| invariant("default gamma trim is invalid"))?,
            });
        }
        Patch::Set(value) => {
            let value = value.get();
            let trim = current.as_mut().ok_or_else(|| {
                invariant("colour trim patch reached a device without colour trim")
            })?;
            if let Some(red) = value.red {
                trim.red = red;
            }
            if let Some(green) = value.green {
                trim.green = green;
            }
            if let Some(blue) = value.blue {
                trim.blue = blue;
            }
            if let Some(gamma) = value.gamma {
                trim.gamma = gamma;
            }
        }
    }
    Ok(())
}

pub(super) fn merge_settings(
    mut parts: device::DeviceSettingsParts,
    patch: device::UpdateSettingsParams,
) -> Result<device::DeviceSettings, DeckError> {
    let sleep_set = patch.sleep_after_minutes.is_some();
    let timeout_set = match &patch.screensaver {
        Patch::Absent => false,
        Patch::Clear => true,
        Patch::Set(value) => value.timeout_minutes.is_some(),
    };
    parts.name = match patch.name {
        Patch::Absent => parts.name,
        Patch::Clear => None,
        Patch::Set(value) => Some(value),
    };
    if let Some(value) = patch.sleep_after_minutes {
        parts.sleep_after_minutes = value;
    }
    if let Some(value) = patch.sleep_on_lock {
        parts.sleep_on_lock = value;
    }
    if let Some(value) = patch.swipe_changes_page {
        parts.swipe_changes_page = value;
    }
    if let Some(value) = patch.touch_brightness {
        parts.touch_brightness = Some(value);
    }
    merge_colour_trim(&mut parts.colour_trim, &patch.colour_trim)?;
    match patch.screensaver {
        Patch::Absent => {}
        Patch::Clear => {
            parts.screensaver = crate::wire::device_settings(
                "merge_settings",
                &myxstream_deck_model::codec::device_settings::DeviceSettings::default(),
                "streamdeck-mini",
                true,
            )?
            .into_parts()
            .screensaver;
        }
        Patch::Set(value) => merge_screensaver(&mut parts.screensaver, value),
    }
    if let Some(patch) = patch.virtual_surface {
        let surface = parts
            .virtual_surface
            .as_mut()
            .ok_or(DeckError::NotVirtual)?;
        merge_wire_virtual_surface(surface, patch)?;
    }

    if invalid_timers(&parts) {
        match (sleep_set, timeout_set) {
            (true, true) | (false, false) => return Err(DeckError::ScreensaverAfterSleep),
            (true, false) => {
                let sleep = parts.sleep_after_minutes.minutes();
                let next = SaverPreset::ALL
                    .iter()
                    .copied()
                    .rfind(|minutes| *minutes < sleep)
                    .and_then(SaverPreset::new)
                    .ok_or(DeckError::ScreensaverAfterSleep)?;
                parts.screensaver.timeout_minutes = next;
            }
            (false, true) => {
                let saver = parts.screensaver.timeout_minutes.minutes();
                let next = SleepPreset::ALL
                    .iter()
                    .copied()
                    .find(|minutes| *minutes > saver)
                    .and_then(SleepPreset::new)
                    .ok_or(DeckError::ScreensaverAfterSleep)?;
                parts.sleep_after_minutes = next;
            }
        }
    }
    device::DeviceSettings::new(parts).map_err(|_| DeckError::ScreensaverAfterSleep)
}

pub(super) fn merge_wire_virtual_surface(
    target: &mut device::VirtualSurface,
    patch: device::VirtualSurfacePatch,
) -> Result<(), DeckError> {
    // A floating deck names a concrete workspace, as `createVirtual`
    // requires: going floating needs one in the
    // patch or already stored. A stored floating record without one is
    // not made floating here and keeps adopting its monitor's.
    if patch.placement == Some(device::VirtualPlacement::Floating)
        && target.placement != device::VirtualPlacement::Floating
        && patch.workspace.is_none()
        && target.workspace.as_str().is_empty()
    {
        return Err(DeckError::InvalidParameter {
            path: JsonPointer::root().key("virtual").key("workspace"),
            reason: myxstream_ipc::error::Reason::Missing,
        });
    }
    if let Some(value) = patch.key_size {
        target.key_size = value;
    }
    if let Some(value) = patch.opacity {
        target.opacity = value;
    }
    if let Some(value) = patch.visible {
        target.visible = value;
    }
    if let Some(value) = patch.placement {
        target.placement = value;
    }
    if let Some(value) = patch.edge {
        target.edge = value;
    }
    // A request monitor is a non-empty line, so it always fits the reply's.
    if let Some(value) = patch.monitor
        && let Ok(monitor) = myxstream_ipc::types::Line::new(value.as_str())
    {
        target.monitor = monitor;
    }
    if let Some(value) = patch.workspace
        && let Ok(workspace) = myxstream_ipc::types::Line::new(value.as_str())
    {
        target.workspace = workspace;
    }
    if let Some(value) = patch.x {
        target.x = value;
    }
    if let Some(value) = patch.y {
        target.y = value;
    }
    Ok(())
}

pub(super) fn merge_virtual_surface(
    target: &mut VirtualSurface,
    patch: device::VirtualSurfacePatch,
) -> Result<(), DeckError> {
    if let Some(value) = patch.key_size {
        target.key_size = stored_values::Int::new(value.get())
            .ok_or_else(|| invariant("virtual key size does not fit storage"))?;
    }
    if let Some(value) = patch.opacity {
        target.opacity = stored_values::Int::new(value.get())
            .ok_or_else(|| invariant("virtual opacity does not fit storage"))?;
    }
    if let Some(value) = patch.visible {
        target.visible = value;
    }
    if let Some(value) = patch.placement {
        target.placement = match value {
            device::VirtualPlacement::Floating => {
                myxstream_deck_model::codec::device_settings::VirtualPlacement::Floating
            }
            device::VirtualPlacement::Docked => {
                myxstream_deck_model::codec::device_settings::VirtualPlacement::Docked
            }
        };
    }
    if let Some(value) = patch.edge {
        target.edge = match value {
            device::VirtualEdge::Top => {
                myxstream_deck_model::codec::device_settings::VirtualEdge::Top
            }
            device::VirtualEdge::Bottom => {
                myxstream_deck_model::codec::device_settings::VirtualEdge::Bottom
            }
            device::VirtualEdge::Left => {
                myxstream_deck_model::codec::device_settings::VirtualEdge::Left
            }
            device::VirtualEdge::Right => {
                myxstream_deck_model::codec::device_settings::VirtualEdge::Right
            }
        };
    }
    if let Some(value) = patch.monitor {
        target.monitor = stored_values::Text::new(value.as_str())
            .ok_or_else(|| invariant("virtual monitor does not fit storage"))?;
    }
    if let Some(value) = patch.workspace {
        target.workspace = stored_values::Text::new(value.as_str())
            .ok_or_else(|| invariant("virtual workspace does not fit storage"))?;
    }
    if let Some(value) = patch.x {
        target.x = stored_values::Int::new(value.get())
            .ok_or_else(|| invariant("virtual x does not fit storage"))?;
    }
    if let Some(value) = patch.y {
        target.y = stored_values::Int::new(value.get())
            .ok_or_else(|| invariant("virtual y does not fit storage"))?;
    }
    Ok(())
}

fn invalid_timers(parts: &device::DeviceSettingsParts) -> bool {
    let saver = parts.screensaver.timeout_minutes.minutes();
    let sleep = parts.sleep_after_minutes.minutes();
    parts.screensaver.enabled && saver > 0 && sleep > 0 && saver >= sleep
}

fn merge_screensaver(target: &mut device::ScreensaverSettings, patch: device::ScreensaverPatch) {
    if let Some(value) = patch.enabled {
        target.enabled = value;
    }
    if let Some(value) = patch.timeout_minutes {
        target.timeout_minutes = value;
    }
    if let Some(value) = patch.source {
        target.source = value;
    }
    apply_patch(&mut target.source_id, patch.source_id);
    apply_patch(&mut target.theme_id, patch.theme_id);
    apply_patch(&mut target.asset_theme_id, patch.asset_theme_id);
    apply_patch(&mut target.asset, patch.asset);
    apply_patch(&mut target.touch_asset, patch.touch_asset);
    if let Some(value) = patch.fit {
        target.fit = value;
    }
    if let Some(value) = patch.background {
        target.background = value;
    }
}

fn apply_patch<T>(target: &mut Option<T>, patch: Patch<T>) {
    match patch {
        Patch::Absent => {}
        Patch::Clear => *target = None,
        Patch::Set(value) => *target = Some(value),
    }
}

/// A virtual deck's key grid.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Grid {
    pub(super) columns: usize,
    pub(super) rows: usize,
}

impl Grid {
    /// The column and row of row-major slot `index`.
    const fn place(self, index: usize) -> (usize, usize) {
        (index % self.columns, index / self.columns)
    }

    /// Whether row-major `index` is a cell of this grid. Reflow and imports
    /// keep overflow unplaced rows at indices beyond it; those have no
    /// column or row here.
    const fn has_cell(self, index: usize) -> bool {
        index < self.columns * self.rows
    }

    fn holds(self, (column, row): (usize, usize)) -> bool {
        column < self.columns && row < self.rows
    }

    const fn index(self, (column, row): (usize, usize)) -> usize {
        row * self.columns + column
    }
}

/// The grid of a virtual deck: its `virtual-<c>x<r>` descriptor, or the
/// key grid of a model-shaped record.
pub(super) fn grid_of(record: &stored::Device) -> Result<Grid, DeckError> {
    if let Some((columns, rows)) = record.descriptor_id.virtual_grid() {
        return Ok(Grid { columns, rows });
    }
    record
        .descriptor_id
        .registry()
        .filter(|descriptor| descriptor.key_cols > 0)
        .map(|descriptor| Grid {
            columns: usize::from(descriptor.key_cols),
            rows: usize::from(descriptor.key_rows),
        })
        .ok_or(DeckError::Unsupported)
}

/// The first control, in profile order, page order and row-major order
/// (committed pages, then the editing draft, then unplaced rows), that
/// the `new` grid would cut off.
pub(super) fn first_cut_off(
    collection: &stored::Collection,
    sessions: Option<&BTreeMap<Id, Session>>,
    old: Grid,
    new: Grid,
) -> Option<myxstream_ipc::dto::deck::errors::OccupiedSlot> {
    collection.profile_order.iter().find_map(|profile_id| {
        let profile = collection.profiles.get(profile_id)?;
        let draft = sessions
            .and_then(|sessions| sessions.get(profile_id))
            .and_then(|session| session.draft.as_ref());
        let slot = |page: usize, index: usize| {
            let (column, row) = old.place(index);
            Some(myxstream_ipc::dto::deck::errors::OccupiedSlot {
                profile_id: profile_id.clone(), // clone: the refusal owns the blocking profile identity.
                profile_name: profile.name.as_str().to_owned(),
                page_index: Count::new(u64::try_from(page).ok()?.checked_add(1)?)?,
                column: Count::new(u64::try_from(column).ok()?.checked_add(1)?)?,
                row: Count::new(u64::try_from(row).ok()?.checked_add(1)?)?,
            })
        };
        [Some(&profile.layout), draft]
            .into_iter()
            .flatten()
            .find_map(|layout| {
                layout
                    .pages
                    .iter()
                    .enumerate()
                    .find_map(|(page, value)| {
                        value
                            .keys
                            .iter()
                            .enumerate()
                            .find(|(index, control)| {
                                control.is_some() && !new.holds(old.place(*index))
                            })
                            .and_then(|(index, _)| slot(page, index))
                    })
                    .or_else(|| {
                        layout.unplaced.iter().find_map(|row| {
                            let index = row.index.as_usize();
                            if row.kind != stored::SlotKind::Key
                                || !old.has_cell(index)
                                || new.holds(old.place(index))
                            {
                                return None;
                            }
                            let page = layout
                                .pages
                                .iter()
                                .position(|page| page.id == row.page_id)?;
                            slot(page, index)
                        })
                    })
            })
    })
}

/// Re-indexes every key slot and every unplaced key row inside the old grid
/// so each control keeps its column and row in the `new` grid; overflow
/// unplaced rows keep their index. The caller has checked that no
/// control falls outside it.
pub(super) fn reindex_layout(layout: &mut stored::Layout, old: Grid, new: Grid) {
    for page in &mut layout.pages {
        let mut keys = vec![None; new.columns * new.rows];
        for (index, control) in std::mem::take(&mut page.keys).into_iter().enumerate() {
            let place = old.place(index);
            if new.holds(place)
                && let Some(slot) = keys.get_mut(new.index(place))
            {
                *slot = control;
            }
        }
        page.keys = keys;
    }
    for row in &mut layout.unplaced {
        if row.kind == stored::SlotKind::Key && old.has_cell(row.index.as_usize()) {
            let place = old.place(row.index.as_usize());
            if new.holds(place)
                && let Some(index) = i64::try_from(new.index(place))
                    .ok()
                    .and_then(stored::SlotIndex::new)
            {
                row.index = index;
            }
        }
    }
}
