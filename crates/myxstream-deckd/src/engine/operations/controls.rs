//! Control mutation and validation helpers.

use super::{
    ActionContract, BTreeMap, BTreeSet, ControlLocation, Controller, Created, DeckError, Id,
    IdAllocator, JsonPointer, Revision, SlotKind, control_input_path, dto, invariant, stored,
    stored_values,
};

#[expect(
    clippy::too_many_arguments,
    reason = "control.set and each ordered control.set_many write share the exact mutation path"
)]
pub(super) fn set_control(
    layout: &mut stored::Layout,
    value: dto::ControlWrite,
    geometry: stored::Geometry,
    window: bool,
    ids: &mut IdAllocator,
    actions: &dyn ActionContract,
    write: Option<usize>,
    created: &mut Created,
) -> Result<usize, DeckError> {
    let index = checked_control_slot(layout, &value, geometry, window)?;
    let existing = take_control(layout, &value, index)?;
    let mut used = control_ids(layout);
    set_control_with_used(
        layout,
        value,
        index,
        [existing.as_deref(), None],
        &mut used,
        ids,
        actions,
        write,
        created,
    )
}

pub(super) fn checked_control_slot(
    layout: &stored::Layout,
    value: &dto::ControlWrite,
    geometry: stored::Geometry,
    window: bool,
) -> Result<usize, DeckError> {
    checked_slot(
        layout,
        &value.page_id,
        value.kind,
        value.index.get(),
        geometry,
        window,
    )
}

pub(super) fn take_control(
    layout: &mut stored::Layout,
    value: &dto::ControlWrite,
    index: usize,
) -> Result<Option<Box<stored::Control>>, DeckError> {
    Ok(slot_mut(page_mut(layout, &value.page_id)?, value.kind)
        .get_mut(index)
        .ok_or(DeckError::OutsideGeometry)?
        .take())
}

#[expect(
    clippy::too_many_arguments,
    reason = "the prepared write keeps slot, identity, allocation and validation state explicit"
)]
pub(super) fn set_control_with_used(
    layout: &mut stored::Layout,
    value: dto::ControlWrite,
    index: usize,
    previous: [Option<&stored::Control>; 2],
    used: &mut BTreeSet<Id>,
    ids: &mut IdAllocator,
    actions: &dyn ActionContract,
    write: Option<usize>,
    created: &mut Created,
) -> Result<usize, DeckError> {
    let [existing, _] = previous;
    let kept = kept_control_id(existing, &value);
    let same_action = kept.is_some();
    let id = kept.map_or_else(
        || ids.allocate().map_err(|_| DeckError::RevisionExhausted),
        Ok,
    )?;
    let control = value
        .control
        .ok_or_else(|| invariant("typed control write lost its required control"))?;
    if same_action
        && existing.is_some_and(|control| control.invalid_in_tree().is_some())
        && control.get().settings.is_none()
    {
        return Err(invalid_control_settings(control_input_path(write)));
    }
    let mut control = crate::wire::control_from_input(
        control,
        id.clone(), // clone: the mutation and its returned DTO each retain this persisted identity.
        used,
        ids,
        &|plugin, action, controller, settings| {
            actions.default_states(plugin, action, controller, settings)
        },
        previous,
    )
    .map_err(|error| control_build_error_at(error, control_input_path(write)))?;
    super::super::actions::conform_states(
        actions,
        &mut control,
        existing
            .filter(|_| same_action)
            .map(|existing| &existing.settings),
    );
    let path = control_input_path(write);
    if controller_for(value.kind) != provider_controller(control.controller) {
        return Err(unsupported_controller(path));
    }
    actions.validate_replacement(existing, &mut control, path)?;
    let measured = crate::wire::measured_control_bytes(&control)
        .map_err(|_| DeckError::Internal("stored control could not be measured"))?;
    *slot_mut(page_mut(layout, &value.page_id)?, value.kind)
        .get_mut(index)
        .ok_or(DeckError::OutsideGeometry)? = Some(Box::new(control));
    if !same_action {
        created.control_id = Some(id);
    }
    Ok(measured)
}

/// The top-level id a write keeps: the slot's existing control's, when the
/// write names the same action.
pub(super) fn kept_control_id(
    existing: Option<&stored::Control>,
    value: &dto::ControlWrite,
) -> Option<Id> {
    let action = &value.control.as_ref()?.get().action;
    existing
        .filter(|control| {
            control.action.plugin.as_str() == action.plugin.as_str()
                && control.action.uuid.as_str() == action.uuid.as_str()
        })
        .map(|control| control.id.clone()) // clone: the mutation and its returned DTO each retain this persisted identity.
}

pub(super) fn fresh_control_ids(
    control: &mut stored::Control,
    ids: &mut IdAllocator,
) -> Result<(), DeckError> {
    fresh_control_ids_mapped(control, ids, &mut BTreeMap::new())
}

pub(super) fn fresh_control_ids_mapped(
    control: &mut stored::Control,
    ids: &mut IdAllocator,
    control_ids: &mut BTreeMap<Id, Id>,
) -> Result<(), DeckError> {
    // clone: the remap retains the source id before replacing the control's field.
    let source = control.id.clone();
    let target = ids.allocate().map_err(|_| DeckError::RevisionExhausted)?;
    // clone: the mapping and rewritten control each own the generated id.
    if control_ids.insert(source, target.clone()).is_some() {
        return Err(DeckError::FileContent(
            myxstream_ipc::dto::deck::errors::FileCheck::ProfileLayout,
        ));
    }
    control.id = target;
    for child in &mut control.children {
        fresh_control_ids_mapped(child, ids, control_ids)?;
    }
    for gesture in [
        control.gestures.double_press.as_mut(),
        control.gestures.hold.as_mut(),
    ]
    .into_iter()
    .flatten()
    {
        if let stored::GestureKind::Action { control } = &mut gesture.kind {
            fresh_control_ids_mapped(control, ids, control_ids)?;
        }
    }
    if let Some(bank) = &mut control.dial_bank {
        for member in &mut bank.members {
            fresh_control_ids_mapped(member, ids, control_ids)?;
        }
    }
    Ok(())
}

pub(super) fn operation_profile(op: &dto::EditOp) -> &Id {
    match op {
        dto::EditOp::PageCreate(value) => &value.profile_id,
        dto::EditOp::PageRename(value) => &value.profile_id,
        dto::EditOp::PageRemove(value) => &value.profile_id,
        dto::EditOp::PageDuplicate(value) => &value.profile_id,
        dto::EditOp::PageMove(value) => &value.profile_id,
        dto::EditOp::PageSetAppearance(value) => &value.parts().profile_id,
        dto::EditOp::PageClearAppearance(value) => &value.profile_id,
        dto::EditOp::ControlSet(value) => &value.profile_id,
        dto::EditOp::ControlSetMany(value) => &value.profile_id,
        dto::EditOp::ControlClear(value) => &value.profile_id,
        dto::EditOp::ControlMove(value) => &value.profile_id,
        dto::EditOp::ControlCopy(value) => &value.profile_id,
        dto::EditOp::ControlSetInheritBackground(value) => &value.profile_id,
        dto::EditOp::InfobarCopyToPages(value) => &value.profile_id,
        dto::EditOp::PageCopyTouchStripToPages(value) => &value.profile_id,
        dto::EditOp::UnplacedRemove(value) => &value.profile_id,
        dto::EditOp::DraftUndo(value)
        | dto::EditOp::DraftRedo(value)
        | dto::EditOp::DraftDiscard(value)
        | dto::EditOp::DraftReflow(value) => &value.profile_id,
        dto::EditOp::DraftRestore(value) => &value.profile_id,
    }
}

pub(super) fn stored_revision(value: stored_values::Revision) -> Result<Revision, DeckError> {
    u64::try_from(value.get())
        .ok()
        .and_then(Revision::new)
        .ok_or(DeckError::RevisionExhausted)
}

pub(super) fn page_mut<'a>(
    layout: &'a mut stored::Layout,
    id: &Id,
) -> Result<&'a mut stored::Page, DeckError> {
    layout
        .pages
        .iter_mut()
        .find(|page| &page.id == id && page.invalid.is_none())
        .ok_or_else(|| DeckError::UnknownPage(id.clone())) // clone: navigation state and the edited layout each retain this page identity.
}

pub(super) fn slot_mut(
    page: &mut stored::Page,
    kind: SlotKind,
) -> &mut [Option<Box<stored::Control>>] {
    page.slots_mut(crate::wire::stored_slot_kind(kind))
}

pub(super) fn checked_slot(
    layout: &stored::Layout,
    page_id: &Id,
    kind: SlotKind,
    index: i64,
    geometry: stored::Geometry,
    window: bool,
) -> Result<usize, DeckError> {
    if layout.page(page_id).is_none() {
        return Err(DeckError::UnknownPage(page_id.clone())); // clone: navigation state and the edited layout each retain this page identity.
    }
    let index = usize::try_from(index).map_err(|_| DeckError::OutsideGeometry)?;
    let maximum = match kind {
        SlotKind::Key => geometry.keys,
        SlotKind::Dial => geometry.dials,
        // One Infobar slot on a deck with a window.
        SlotKind::Infobar => usize::from(window),
    };
    if index >= maximum {
        return Err(DeckError::OutsideGeometry);
    }
    Ok(index)
}

const fn controller_for(kind: SlotKind) -> Controller {
    match kind {
        SlotKind::Key => Controller::Keypad,
        SlotKind::Dial => Controller::Encoder,
        SlotKind::Infobar => Controller::Neo,
    }
}

pub(super) const fn provider_controller(
    value: myxstream_deck_model::containers::Controller,
) -> Controller {
    match value {
        myxstream_deck_model::containers::Controller::Keypad => Controller::Keypad,
        myxstream_deck_model::containers::Controller::Encoder => Controller::Encoder,
        myxstream_deck_model::containers::Controller::Neo => Controller::Neo,
    }
}

pub(super) fn state_error() -> DeckError {
    DeckError::StateOutOfRange(control_input_path(None).key("initialState"))
}

fn unsupported_controller(path: JsonPointer) -> DeckError {
    myxstream_ipc::dto::deck::ValidatorText::new(
        "This action does not support the selected controller.",
    )
    .map_or(DeckError::UnsupportedControls, |text| {
        DeckError::ActionSettings {
            text,
            path,
            value: None,
        }
    })
}

fn control_build_error_at(
    error: crate::wire::ControlBuildError,
    control_path: JsonPointer,
) -> DeckError {
    match error {
        crate::wire::ControlBuildError::InvalidStoredSettings => {
            invalid_control_settings(control_path)
        }
        crate::wire::ControlBuildError::StateOutOfRange => {
            DeckError::StateOutOfRange(control_path.key("initialState"))
        }
        crate::wire::ControlBuildError::TooLarge => DeckError::InvalidParameter {
            path: control_path,
            reason: myxstream_ipc::error::Reason::TooLong,
        },
        crate::wire::ControlBuildError::Exhausted => DeckError::RevisionExhausted,
        crate::wire::ControlBuildError::UnknownAction => unsupported_controller(control_path),
        crate::wire::ControlBuildError::Invalid => {
            DeckError::Internal("typed control could not enter the stored model")
        }
        crate::wire::ControlBuildError::Member {
            path: member_path,
            reason,
        } => DeckError::InvalidParameter {
            path: under_control(&member_path, control_path),
            reason,
        },
    }
}

/// `path`, relative to a request's control, under that control's request
/// path.
/// Its segments are already sanitised, so each is kept as is.
fn under_control(path: &JsonPointer, root: JsonPointer) -> JsonPointer {
    path.as_str()
        .split('/')
        .skip(1)
        .fold(root, JsonPointer::key)
}

pub(super) fn validate_layout_actions(
    profile_id: &Id,
    layout: &stored::Layout,
    profiles: &BTreeSet<Id>,
    actions: &dyn ActionContract,
) -> Result<(), DeckError> {
    let known_profiles = profiles
        .iter()
        .map(|profile| profile.as_str().to_owned())
        .collect::<std::collections::HashSet<_>>();
    let known_pages = layout
        .pages
        .iter()
        .filter(|page| page.invalid.is_none())
        .map(|page| page.id.as_str().to_owned())
        .collect::<std::collections::HashSet<_>>();
    for (location, control) in crate::wire::layout_controls(layout) {
        if control.invalid_in_tree().is_some() {
            continue;
        }
        if actions
            .profile_references(control)
            .iter()
            .any(|profile| !profiles.contains(profile))
        {
            return Err(DeckError::DanglingProfileReference(control_pointer(
                profile_id, location,
            )));
        }
        if let Some(failure) = actions.publication_error(control, &known_profiles, &known_pages) {
            return Err(DeckError::ActionSettings {
                text: failure.text,
                path: control_pointer(profile_id, location),
                value: failure.value,
            });
        }
    }
    Ok(())
}

pub(super) fn invalid_control_settings(path: JsonPointer) -> DeckError {
    myxstream_ipc::dto::deck::ValidatorText::new(
        "The control's settings are invalid. Replace or clear the control.",
    )
    .map_or(DeckError::UnsupportedControls, |text| {
        DeckError::ActionSettings {
            text,
            path,
            value: None,
        }
    })
}

/// Run provider-owned publication/reference validation over an archive
/// collection before it can enter the profile slot. Codec structure and
/// wire-size checks run separately through [`crate::wire::WireChecks`].
pub(crate) fn validate_archive_collection(
    collection: &stored::Collection,
    actions: &dyn ActionContract,
) -> Result<(), DeckError> {
    let profiles = collection.profiles.keys().cloned().collect::<BTreeSet<_>>();
    for (profile_id, profile) in &collection.profiles {
        validate_layout_actions(profile_id, &profile.layout, &profiles, actions)?;
    }
    Ok(())
}

/// The action-settings or dangling-reference `data.path` for this top-level control.
pub(super) fn control_pointer(profile_id: &Id, location: ControlLocation) -> JsonPointer {
    let layout = JsonPointer::root()
        .key("profiles")
        .key(profile_id.as_str())
        .key("layout");
    match location {
        ControlLocation::Placed { page, kind, index } => layout
            .key("pages")
            .index(page)
            .key(match kind {
                SlotKind::Key => "keys",
                SlotKind::Dial => "dials",
                SlotKind::Infobar => "infobar",
            })
            .index(index),
        ControlLocation::Unplaced(index) => layout.key("unplaced").index(index).key("control"),
    }
}

pub(super) fn control_ids(layout: &stored::Layout) -> BTreeSet<Id> {
    let mut values = BTreeSet::new();
    for (_, control) in crate::wire::layout_controls(layout) {
        collect_control_ids(control, &mut values);
    }
    values
}

fn collect_control_ids(control: &stored::Control, values: &mut BTreeSet<Id>) {
    values.insert(control.id.clone()); // clone: the mutation and its returned DTO each retain this persisted identity.
    for child in &control.children {
        collect_control_ids(child, values);
    }
    for gesture in [
        control.gestures.double_press.as_ref(),
        control.gestures.hold.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        if let stored::GestureKind::Action { control } = &gesture.kind {
            collect_control_ids(control, values);
        }
    }
    if let Some(bank) = &control.dial_bank {
        for member in &bank.members {
            collect_control_ids(member, values);
        }
    }
}

pub(super) fn locate_control<'a>(
    layout: &'a stored::Layout,
    id: &Id,
) -> Option<(ControlLocation, &'a stored::Control)> {
    crate::wire::layout_controls(layout).find(|(_, control)| &control.id == id)
}

pub(super) struct Relocation<'a> {
    control_id: &'a Id,
    page_id: &'a Id,
    kind: SlotKind,
    index: i64,
    copy: bool,
    foreign_source: Option<stored::Control>,
}

impl<'a> Relocation<'a> {
    pub(super) const fn move_control(value: &'a dto::ControlRelocate) -> Self {
        Self {
            control_id: &value.control_id,
            page_id: &value.page_id,
            kind: value.kind,
            index: value.index.get(),
            copy: false,
            foreign_source: None,
        }
    }

    pub(super) const fn copy_control(
        value: &'a dto::ControlCopy,
        foreign_source: Option<stored::Control>,
    ) -> Self {
        Self {
            control_id: &value.control_id,
            page_id: &value.page_id,
            kind: value.kind,
            index: value.index.get(),
            copy: true,
            foreign_source,
        }
    }
}

pub(super) fn relocate_control(
    layout: &mut stored::Layout,
    relocation: Relocation<'_>,
    (geometry, window): (stored::Geometry, bool),
    ids: &mut IdAllocator,
    actions: &dyn ActionContract,
    created: &mut Created,
) -> Result<(), DeckError> {
    let Relocation {
        control_id,
        page_id,
        kind,
        index,
        copy,
        foreign_source,
    } = relocation;
    let destination = checked_slot(layout, page_id, kind, index, geometry, window)?;
    if slot_mut(page_mut(layout, page_id)?, kind)
        .get(destination)
        .is_some_and(Option::is_some)
    {
        return Err(DeckError::Occupied);
    }
    let (location, mut control) = if let Some(control) = foreign_source {
        (None, control)
    } else {
        let (location, found) = locate_control(layout, control_id)
            .ok_or_else(|| DeckError::UnknownControl(control_id.clone()))?; // clone: the mutation and its returned DTO each retain this persisted identity.
        (Some(location), found.clone()) // clone: placement needs an owned control after releasing the layout borrow.
    };
    if provider_controller(control.controller) != controller_for(kind) {
        return Err(unsupported_controller(
            JsonPointer::root().key("op").key("controlId"),
        ));
    }
    if copy {
        fresh_control_ids(&mut control, ids)?;
        actions.remap_layout_references(&mut control, &BTreeMap::new());
        created.control_id = Some(control.id.clone()); // clone: the mutation and its returned DTO each retain this persisted identity.
    } else {
        match location.ok_or_else(|| DeckError::InvalidParameter {
            path: JsonPointer::root().key("op").key("source"),
            reason: myxstream_ipc::error::Reason::UnknownValue,
        })? {
            ControlLocation::Placed { page, kind, index } => {
                let page = layout
                    .pages
                    .get_mut(page)
                    .ok_or(DeckError::UnknownControl(control_id.clone()))?; // clone: the mutation and its returned DTO each retain this persisted identity.
                if let Some(slot) = slot_mut(page, kind).get_mut(index) {
                    *slot = None;
                }
            }
            ControlLocation::Unplaced(index) => {
                layout.unplaced.remove(index);
            }
        }
    }
    *slot_mut(page_mut(layout, page_id)?, kind)
        .get_mut(destination)
        .ok_or(DeckError::OutsideGeometry)? = Some(Box::new(control));
    Ok(())
}

/// `infobar.copy_to_pages`: the page's
/// Infobar control, copied as `control.copy` copies (fresh ids, layout
/// references remapped), onto the Infobar slot of every other page,
/// replacing what each holds. The caller's one edit is one undo step.
pub(super) fn copy_infobar_to_pages(
    layout: &mut stored::Layout,
    value: &dto::InfobarCopyToPages,
    window: bool,
    ids: &mut IdAllocator,
    actions: &dyn ActionContract,
) -> Result<(), DeckError> {
    if !window {
        return Err(DeckError::OutsideGeometry);
    }
    let source = page_mut(layout, &value.page_id)?
        .infobar
        .as_deref()
        .ok_or(DeckError::EmptyControl)?
        .clone(); // clone: each other page receives its own copy of the source control.
    if layout.pages.len() < 2 {
        return Err(DeckError::SinglePage);
    }
    for page in layout
        .pages
        .iter_mut()
        .filter(|page| page.id != value.page_id)
    {
        let mut control = source.clone(); // clone: every page owns its copy, re-identified below.
        actions.remap_layout_references(&mut control, &BTreeMap::new());
        if let Some(existing) = &page.infobar {
            let mut comparison = control.clone(); // clone: identity normalisation must not change the source tree used for allocation.
            match_copy_ids(&mut comparison, existing);
            if comparison == **existing {
                continue;
            }
        }
        fresh_control_ids(&mut control, ids)?;
        page.infobar = Some(Box::new(control));
    }
    Ok(())
}

// Compare the content a copy would replace while retaining the destination's
// identities on an identical tree. Only control ids are ignored.
fn match_copy_ids(source: &mut stored::Control, destination: &stored::Control) {
    source.id = destination.id.clone(); // clone: the comparison copy adopts the destination identity.
    for (source, destination) in source.children.iter_mut().zip(&destination.children) {
        match_copy_ids(source, destination);
    }
    for (source, destination) in [
        (
            &mut source.gestures.double_press,
            &destination.gestures.double_press,
        ),
        (&mut source.gestures.hold, &destination.gestures.hold),
    ] {
        if let (Some(source), Some(destination)) = (source, destination)
            && let (
                stored::GestureKind::Action { control: source },
                stored::GestureKind::Action {
                    control: destination,
                },
            ) = (&mut source.kind, &destination.kind)
        {
            match_copy_ids(source, destination);
        }
    }
    if let (Some(source), Some(destination)) = (&mut source.dial_bank, &destination.dial_bank) {
        for (source, destination) in source.members.iter_mut().zip(&destination.members) {
            match_copy_ids(source, destination);
        }
    }
}

/// `page.copy_touch_strip_to_pages`: the
/// page's touch-strip background (a `sourceId`, or the same asset with its
/// fit and colour) onto every other page, replacing what each has. The
/// caller's one edit is one undo step.
pub(super) fn copy_touch_strip_to_pages(
    layout: &mut stored::Layout,
    value: &dto::PageCopyTouchStripToPages,
    touch_strip: bool,
) -> Result<(), DeckError> {
    if !touch_strip {
        return Err(DeckError::NoTouchStrip);
    }
    let source = page_mut(layout, &value.page_id)?
        .appearance
        .touch_strip
        .clone() // clone: each other page receives its own copy of the background.
        .ok_or(DeckError::NoTouchStripBackground)?;
    if layout.pages.len() < 2 {
        return Err(DeckError::SinglePage);
    }
    for page in layout
        .pages
        .iter_mut()
        .filter(|page| page.id != value.page_id)
    {
        page.appearance.touch_strip = Some(source.clone()); // clone: every page owns its background.
    }
    Ok(())
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(in crate::engine) use fixture_tests::control_build_error;
