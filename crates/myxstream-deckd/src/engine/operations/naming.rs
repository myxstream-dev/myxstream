//! Device, profile, and import naming helpers.

use super::{
    ActionContract, Arc, BTreeMap, BTreeSet, Candidate, CommitResult, DeckError, DeviceId,
    DeviceSettingsDocument, Effects, Id, IdAllocator, JsonPointer, Map, Patch, SettingsChange,
    casefold, dto, fresh_control_ids_mapped, require_device, stored, stored_values,
};

pub(super) fn has_touch_strip(device: &stored::Device) -> bool {
    device.descriptor_id.registry().map_or_else(
        || {
            device
                .observed_descriptor
                .as_ref()
                .is_some_and(|descriptor| descriptor.touch_strip)
        },
        |descriptor| descriptor.touch_strip,
    )
}

pub(super) fn require_collection<'a>(
    state: &'a stored::DeckState,
    id: &Id,
) -> Result<&'a stored::Collection, DeckError> {
    require_device(state, id)?;
    state
        .collections
        .get(id)
        .map(AsRef::as_ref)
        .ok_or(DeckError::NotPrepared)
}

pub(super) fn require_collection_mut<'a>(
    state: &'a mut stored::DeckState,
    id: &Id,
) -> Result<&'a mut stored::Collection, DeckError> {
    require_device(state, id)?;
    state
        .collections
        .get_mut(id)
        .map(Arc::make_mut)
        .ok_or(DeckError::NotPrepared)
}

pub(super) fn editable(profile: &stored::Profile) -> Result<(), DeckError> {
    if profile.invalid.is_some() {
        return Err(DeckError::InvalidStoredProfile);
    }
    if profile
        .bundle_source
        .as_ref()
        .is_some_and(|source| source.readonly)
    {
        Err(DeckError::ReadOnlyProfile)
    } else {
        Ok(())
    }
}

pub(super) fn unique_name(
    collection: &stored::Collection,
    name: &str,
    except: Option<&Id>,
) -> Result<(), DeckError> {
    let wanted = casefold(name);
    if collection
        .profiles
        .iter()
        .any(|(id, profile)| Some(id) != except && casefold(profile.name.as_str()) == wanted)
    {
        return Err(DeckError::NameTaken(JsonPointer::root().key("name")));
    }
    Ok(())
}

/// Whether deck `id` holds a name other decks must not repeat: it
/// is set up (it has a collection) or virtual. A connected deck nobody has
/// set up does not count yet.
fn counts_for_names(catalog: &stored::DeckState, id: &Id, record: &stored::Device) -> bool {
    record.virtual_device || catalog.collections.contains_key(id)
}

/// The name deck `id` shows, folded for comparison: its stored name, else
/// its model, trimmed and case-folded as profile names are.
fn shown_name(
    settings: &BTreeMap<Id, DeviceSettingsDocument>,
    id: &Id,
    record: &stored::Device,
) -> String {
    settings
        .get(id)
        .and_then(|document| document.settings().name.as_ref())
        .map_or_else(
            || casefold(&crate::wire::device_model(record)),
            |name| casefold(name.as_str().trim()),
        )
}

/// The first of `‹model›`, `‹model› 2`,
/// `‹model› 3`, … that `taken` does not hold. `None` for the bare model
/// name, which is never stored.
fn free_default_name(
    taken: &BTreeSet<String>,
    model: &str,
) -> Result<Option<stored_values::Name>, DeckError> {
    if !taken.contains(&casefold(model)) {
        return Ok(None);
    }
    // At most `taken.len()` of these are taken, so one is free.
    (2..=taken.len().saturating_add(2))
        .map(|number| format!("{model} {number}"))
        .find(|name| !taken.contains(&casefold(name)))
        .map(|name| stored_name(&name))
        .transpose()
}

/// The default stored name of deck `device`, whose model name is
/// `model`, against every other deck that counts (`counts_for_names`).
fn default_device_name(
    catalog: &stored::DeckState,
    settings: &BTreeMap<Id, DeviceSettingsDocument>,
    device: &Id,
    model: &str,
) -> Result<Option<stored_values::Name>, DeckError> {
    let taken: BTreeSet<String> = catalog
        .devices
        .iter()
        .filter(|(id, record)| *id != device && counts_for_names(catalog, id, record))
        .map(|(id, record)| shown_name(settings, id, record))
        .collect();
    free_default_name(&taken, model)
}

/// The start-up pass: the first set-up physical deck in catalogue
/// order without a stored name whose model name a named deck, or an
/// unnamed deck before it, already shows, with the name it gets.
pub(super) fn next_unnamed_deck(candidate: &Candidate) -> Option<(Id, stored_values::Name)> {
    let catalog = &*candidate.catalog;
    let renamable = |id: &Id, record: &stored::Device| {
        !record.virtual_device
            && counts_for_names(catalog, id, record)
            && candidate
                .settings
                .get(id)
                .is_some_and(|document| document.settings().name.is_none())
    };
    let mut taken: BTreeSet<String> = catalog
        .devices
        .iter()
        .filter(|(id, record)| counts_for_names(catalog, id, record) && !renamable(id, record))
        .map(|(id, record)| shown_name(&candidate.settings, id, record))
        .collect();
    for (id, record) in &catalog.devices {
        if !renamable(id, record) {
            continue;
        }
        let model = crate::wire::device_model(record);
        match free_default_name(&taken, &model) {
            Ok(None) => {
                taken.insert(casefold(&model));
            }
            // clone: the pass result owns the deck it names.
            Ok(Some(name)) => return Some((id.clone(), name)),
            Err(_) => return None,
        }
    }
    None
}

/// Stores `name` in deck `device`'s settings, queueing the write.
pub(super) fn name_device(
    candidate: &mut Candidate,
    device: &Id,
    name: stored_values::Name,
) -> Result<(), DeckError> {
    let document = candidate
        .settings
        .get_mut(device)
        .ok_or_else(|| invariant("named device settings are not loaded"))?;
    let before = document
        .on_disk_bytes()
        .map_err(|_| invariant("loaded device settings could not be encoded"))?;
    // clone: the document keeps its settings until the named copy is admitted.
    let mut settings = document.settings().clone();
    settings.name = Some(name);
    document
        .set(settings)
        .map_err(|_| invariant("a default device name made invalid settings"))?;
    let bytes = document
        .bytes_for_write()
        .map_err(|_| invariant("named device settings could not be encoded"))?;
    candidate.settings_change = Some(SettingsChange::Put {
        device: device.clone(), // clone: the queued store mutation owns its device key.
        before,
        bytes,
    });
    Ok(())
}

/// At set-up: gives physical deck `device` its default name when it
/// has no stored name and another deck that counts shows its model name.
/// A deck whose settings did not load is left alone, as every write to it
/// is.
pub(super) fn assign_default_name(candidate: &mut Candidate, device: &Id) -> Result<(), DeckError> {
    let Some(record) = candidate.catalog.devices.get(device) else {
        return Ok(());
    };
    if record.virtual_device
        || candidate
            .settings
            .get(device)
            .is_none_or(|document| document.settings().name.is_some())
    {
        return Ok(());
    }
    let model = crate::wire::device_model(record);
    match default_device_name(&candidate.catalog, &candidate.settings, device, &model)? {
        Some(name) => name_device(candidate, device, name),
        None => Ok(()),
    }
}

/// Infobar fill: `catalog`, just installed
/// from disk while deckd runs (a `store.restoreBackup` of `deck_state`, a
/// hand edit adopted on a conflict), with every unmarked collection of a
/// deck with a window filled by [`fill_collection`], prepared as one
/// commit at its next revision for the install to publish, so a restored
/// file with unmarked collections never goes blank. A collection that cannot be filled is
/// logged and left as installed, for the next start; `None` when nothing
/// was filled or the filled catalogue cannot be prepared.
pub(in crate::engine) fn fill_installed(
    catalog: &stored::Catalog,
    ids: &mut IdAllocator,
    actions: &dyn ActionContract,
) -> Option<(stored::Catalog, Arc<Vec<u8>>)> {
    let state = catalog.state();
    let mut edited = state.clone(); // clone: the fill edits a copy of the installed catalogue.
    let mut filled_any = false;
    for (device, collection) in &mut edited.collections {
        if collection.invalid.is_some()
            || collection.infobar_filled
            || !state
                .devices
                .get(device)
                .is_some_and(|record| record.invalid.is_none() && record.has_window())
        {
            continue;
        }
        match fill_collection(collection, actions, ids) {
            Ok(Some((filled, _))) => {
                *collection = Arc::new(filled);
                filled_any = true;
            }
            Ok(None) => tracing::warn!(
                device = device.as_str(),
                "the Infobar fill skipped an installed collection: no provider places a control"
            ),
            Err(error) => tracing::warn!(
                device = device.as_str(),
                ?error,
                "the Infobar fill skipped an installed collection it could not fill"
            ),
        }
    }
    if !filled_any {
        return None;
    }
    match super::super::catalog::prepare_catalog_all(
        catalog,
        catalog.revision().get(),
        edited,
        actions,
    ) {
        Ok((filled, bytes, _)) => Some((filled, bytes)),
        Err(error) => {
            tracing::warn!(
                ?error,
                "the Infobar fill of an installed catalogue was refused"
            );
            None
        }
    }
}

/// Infobar fill: `collection` with every empty Infobar
/// slot outside its read-only bundle profiles given the default control its provider places, marked
/// `infobar_filled`, and the profiles whose revision advanced; `None`, and
/// nothing allocated beyond the slots already tried, when the provider
/// places nothing, so the collection stays unmarked and a later start
/// retries it.
pub(super) fn fill_collection(
    collection: &stored::Collection,
    actions: &dyn ActionContract,
    ids: &mut IdAllocator,
) -> Result<Option<(stored::Collection, Vec<Id>)>, DeckError> {
    let mut filled = collection.clone(); // clone: the fill edits a copy, kept only when every slot is filled.
    let mut changed_profiles = Vec::new();
    for (profile_id, profile) in &mut filled.profiles {
        // A read-only bundle is plugin data and is never filled.
        if profile.invalid.is_some()
            || profile
                .bundle_source
                .as_ref()
                .is_some_and(|source| source.readonly)
        {
            continue;
        }
        let mut changed = false;
        for page in &mut profile.layout.pages {
            if page.invalid.is_none() && page.infobar.is_none() {
                let Some(control) = new_page_infobar(true, actions, ids)? else {
                    return Ok(None);
                };
                page.infobar = Some(control);
                changed = true;
            }
        }
        if changed {
            profile.revision = profile
                .revision
                .next()
                .ok_or(DeckError::RevisionExhausted)?;
            // clone: the changed-profile effect owns the catalogue key.
            changed_profiles.push(profile_id.clone());
        }
    }
    filled.infobar_filled = true;
    Ok(Some((filled, changed_profiles)))
}

/// The Infobar control a page deckd creates starts
/// with on a deck with a window, the "Clock and pages" its provider places
/// (deckd names no action); `None` on a deck without one.
pub(super) fn new_page_infobar(
    window: bool,
    actions: &dyn ActionContract,
    ids: &mut IdAllocator,
) -> Result<Option<Box<stored::Control>>, DeckError> {
    if !window {
        return Ok(None);
    }
    Ok(actions
        .default_control(myxstream_actions::Controller::Neo, ids)?
        .map(Box::new))
}

pub(super) fn empty_profile(
    name: &str,
    page_id: Id,
    geometry: stored::Geometry,
    infobar: Option<Box<stored::Control>>,
) -> Result<stored::Profile, DeckError> {
    Ok(stored::Profile {
        invalid: None,
        name: stored_name(name)?,
        revision: stored_values::Revision::ZERO,
        layout: stored::Layout {
            // The first page is unnamed: it shows as "Page 1" by position.
            pages: vec![stored::Page {
                invalid: None,
                id: page_id,
                name: None,
                keys: vec![None; geometry.keys],
                dials: vec![None; geometry.dials],
                infobar,
                appearance: stored::Appearance::default(),
                extra: Map::new(),
            }],
            unplaced: Vec::new(),
            extra: Map::new(),
        },
        bundle_source: None,
        extra: Map::new(),
    })
}

pub(super) fn stored_name(value: &str) -> Result<stored_values::Name, DeckError> {
    stored_values::Name::new(value).ok_or_else(|| invariant("wire name is not a stored name"))
}

pub(super) fn imported_name(
    collection: &stored::Collection,
    source: &str,
) -> Result<stored_values::Name, DeckError> {
    let used = collection
        .profiles
        .values()
        .map(|profile| casefold(profile.name.as_str()))
        .collect::<BTreeSet<_>>();
    if !used.contains(&casefold(source)) {
        return stored_name(source);
    }

    // The name takes `(imported)`, then the first available
    // `(imported N)` suffix using Unicode case folding. The fresh
    // wire caps names at 256 characters, so preserve that ordering while
    // shortening only the source prefix when the suffix needs room.
    for ordinal in 1_u64.. {
        let suffix = if ordinal == 1 {
            " (imported)".to_owned()
        } else {
            format!(" (imported {ordinal})")
        };
        let keep = 256_usize.saturating_sub(suffix.chars().count());
        let prefix = source.chars().take(keep).collect::<String>();
        let candidate = format!("{prefix}{suffix}");
        if !used.contains(&casefold(&candidate)) {
            return stored_name(&candidate);
        }
    }
    Err(DeckError::RevisionExhausted)
}

pub(super) fn map_archive_validation(
    result: Result<CommitResult, DeckError>,
    check: myxstream_ipc::dto::deck::errors::FileCheck,
) -> Result<CommitResult, DeckError> {
    match result {
        Err(
            DeckError::InvalidParameter { .. }
            | DeckError::ActionSettings { .. }
            | DeckError::DanglingProfileReference(_)
            | DeckError::ContainerNotChild(_)
            | DeckError::ContainerMismatch { .. }
            | DeckError::Internal("catalog precommit validation failed"),
        ) => Err(DeckError::FileContent(check)),
        other => other,
    }
}

pub(super) const fn invariant(message: &'static str) -> DeckError {
    DeckError::Internal(message)
}

pub(super) fn effect(device: &Id) -> Effects {
    Effects {
        device_id: Some(DeviceId::new(device.clone())), // clone: the candidate and emitted effect each retain this device identity.
        ..Effects::default()
    }
}

pub(super) fn profile_effect(device: &Id, profile: Id) -> Effects {
    Effects {
        device_id: Some(DeviceId::new(device.clone())), // clone: the candidate and emitted effect each retain this device identity.
        profiles: vec![profile],
        ..Effects::default()
    }
}

pub(super) fn index_error() -> DeckError {
    DeckError::IndexOutOfRange(JsonPointer::root().key("index"))
}

pub(super) fn validate_rule_target(
    collection: &stored::Collection,
    target: &Id,
) -> Result<(), DeckError> {
    if collection.profiles.get(target).is_none_or(|profile| {
        profile.invalid.is_some() || profile.layout.first_available_page().is_none()
    }) {
        return Err(DeckError::UnknownProfile(target.clone())); // clone: the mutation lookup and returned effect each retain this profile identity.
    }
    if collection.effective_default_profile() == Some(target) {
        return Err(DeckError::DefaultPinned(
            JsonPointer::root().key("rule").key("profileId"),
        ));
    }
    Ok(())
}

pub(super) fn validate_application(value: &str) -> Result<(), DeckError> {
    if casefold(value) == casefold(myxstream_deck_model::context::SELF_CLASS) {
        Err(self_application())
    } else {
        Ok(())
    }
}

pub(super) fn self_application() -> DeckError {
    DeckError::SelfApplication(JsonPointer::root().key("rule").key("applicationClass"))
}

pub(super) fn workspace(
    value: Patch<dto::Workspace>,
) -> Result<Option<stored_values::Text<256>>, DeckError> {
    match value {
        Patch::Absent | Patch::Clear => Ok(None),
        Patch::Set(value) => stored_values::Text::new(value.as_str().trim())
            .map(Some)
            .ok_or_else(|| invariant("wire workspace is not stored text")),
    }
}

pub(super) fn fresh_layout_ids(
    layout: &mut stored::Layout,
    ids: &mut IdAllocator,
    actions: &dyn ActionContract,
    source_profile: &Id,
    target_profile: &Id,
) -> Result<(), DeckError> {
    fresh_layout_ids_mapped(
        layout,
        ids,
        actions,
        source_profile,
        target_profile,
        &mut BTreeMap::new(),
    )
}

pub(super) fn fresh_layout_ids_mapped(
    layout: &mut stored::Layout,
    ids: &mut IdAllocator,
    actions: &dyn ActionContract,
    source_profile: &Id,
    target_profile: &Id,
    control_ids: &mut BTreeMap<Id, Id>,
) -> Result<(), DeckError> {
    let mut pages = BTreeMap::new();
    for page in &mut layout.pages {
        let next = ids.allocate().map_err(|_| DeckError::RevisionExhausted)?;
        pages.insert(page.id.clone(), next.clone()); // clone: navigation state and the edited layout each retain this page identity.
        page.id = next;
    }
    for row in &mut layout.unplaced {
        if let Some(page) = pages.get(&row.page_id) {
            row.page_id = page.clone(); // clone: navigation state and the edited layout each retain this page identity.
        }
        fresh_control_ids_mapped(&mut row.control, ids, control_ids)?;
        actions.remap_layout_references(&mut row.control, &pages);
        actions.remap_profile_reference(&mut row.control, source_profile, Some(target_profile));
    }
    for page in &mut layout.pages {
        for control in page
            .keys
            .iter_mut()
            .chain(&mut page.dials)
            .chain(std::iter::once(&mut page.infobar))
            .flatten()
        {
            fresh_control_ids_mapped(control, ids, control_ids)?;
            actions.remap_layout_references(control, &pages);
            actions.remap_profile_reference(control, source_profile, Some(target_profile));
        }
    }
    Ok(())
}

pub(super) fn control_input_path(write: Option<usize>) -> JsonPointer {
    let path = JsonPointer::root().key("op");
    match write {
        Some(index) => path.key("writes").index(index).key("control"),
        None => path.key("control"),
    }
}
