//! Load steps 5–7: counts, cross-member and container placement rules,
//! identities; the collection size cap; references.

use std::collections::HashSet;

use myxstream_core::values::Id;
use serde_json::{Map, Value};

use super::{
    Collection, Control, DeckState, Device, Gesture, GestureKind, Layout, MAX_BANK_MEMBERS,
    MAX_CHILDREN, MAX_DEVICES, MAX_PAGES, MAX_PROFILES, MAX_RULES, MAX_SETTINGS_DEPTH, MAX_STATES,
    MAX_UNPLACED, Page, Profile, SlotKind,
};
use crate::casefold::casefold;
use crate::codec::fields::{index, join};
use crate::codec::values::Revision;
use crate::codec::{LoadError, LoadReason, WriteError};
use crate::containers::Controller;
use crate::context::SELF_CLASS;

/// Where a control sits, for the placement rules.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Site {
    /// In a page slot of this controller.
    Slot(Controller),
    /// An unplaced row's control.
    Unplaced,
    /// An element of a parent's `children`: a container child.
    Child,
    /// A gesture's action control.
    Gesture,
    /// A `dial_bank` member.
    BankMember,
}

fn bounds(path: impl Into<String>) -> LoadError {
    LoadError::at(LoadReason::Bounds, path)
}

fn identity(path: impl Into<String>) -> LoadError {
    LoadError::at(LoadReason::Identity, path)
}

fn reference(path: impl Into<String>) -> LoadError {
    LoadError::at(LoadReason::Reference, path)
}

impl DeckState {
    /// Load steps 5–7 on a decoded or edited catalog.
    ///
    /// # Errors
    ///
    /// [`LoadError`] with the first failing step's reason.
    pub(crate) fn validate(&self) -> Result<(), LoadError> {
        self.check_structure()?;
        let node = self.node().map_err(|error| match error {
            WriteError::Invalid(error) => error,
            _ => LoadError::new(LoadReason::Bounds),
        })?;
        // The file this catalogue writes must fit its cap too, or a healthy
        // load would refuse every write: the
        // canonical form can be longer than the input (number text).
        if crate::codec::fields::node_len(&node).saturating_add(1) > super::DECK_STATE_MAX_BYTES {
            return Err(LoadError::new(LoadReason::Size));
        }
        self.check_references()
    }

    pub(super) fn validate_device(&self, device_id: &Id) -> Result<(), LoadError> {
        if self.devices.len() > MAX_DEVICES {
            return Err(bounds("devices"));
        }
        if let Some(device) = self.devices.get(device_id) {
            check_device(device, &join("devices", device_id.as_str()))?;
        }
        if let Some(collection) = self.collections.get(device_id) {
            let path = join("collections", device_id.as_str());
            let shape = self.devices.get(device_id);
            check_collection(collection, shape, &path)?;
            if collection.invalid.is_none() && !self.devices.contains_key(device_id) {
                return Err(reference(path));
            }
            check_collection_references(collection, &path)?;
            super::encode::check_collection_size(device_id, collection)?;
        }
        Ok(())
    }

    /// Step 5: counts, cross-member rules and identities.
    pub(super) fn check_structure(&self) -> Result<(), LoadError> {
        if self.devices.len() > MAX_DEVICES {
            return Err(bounds("devices"));
        }
        for (id, device) in &self.devices {
            check_device(device, &join("devices", id.as_str()))?;
        }
        for (id, collection) in &self.collections {
            let path = join("collections", id.as_str());
            // A collection without its device fails at step 7 (reference);
            // until then its pages are measured against no geometry.
            let shape = self.devices.get(id);
            check_collection(collection, shape, &path)?;
        }
        Ok(())
    }

    /// Step 7: every reference resolves.
    pub(super) fn check_references(&self) -> Result<(), LoadError> {
        for (id, collection) in &self.collections {
            let path = join("collections", id.as_str());
            if collection.invalid.is_none() && !self.devices.contains_key(id) {
                return Err(reference(path));
            }
            check_collection_references(collection, &path)?;
        }
        Ok(())
    }
}

pub(super) fn check_device(device: &Device, path: &str) -> Result<(), LoadError> {
    if device.invalid.is_some() {
        return Ok(());
    }
    if device.virtual_device && !myxstream_core::ids::is_virtual_deck_serial(device.serial.as_str())
    {
        return Err(identity(join(path, "serial")));
    }
    if !device.virtual_device && device.virtual_generation != Revision::ZERO {
        return Err(bounds(join(path, "virtual_generation")));
    }
    if device.descriptor_id.virtual_grid().is_some() && !device.virtual_device {
        return Err(bounds(join(path, "descriptor_id")));
    }
    if let Some(observed) = &device.observed_descriptor {
        // Only unsupported hardware carries one; it never overrides a
        // registry entry.
        if device.descriptor_id.registry().is_some()
            || device.descriptor_id.virtual_grid().is_some()
            || observed.key_cols.as_usize() * observed.key_rows.as_usize() > 256
        {
            return Err(bounds(join(path, "observed_descriptor")));
        }
    }
    Ok(())
}

fn check_collection(
    collection: &Collection,
    shape: Option<&Device>,
    path: &str,
) -> Result<(), LoadError> {
    if collection.invalid.is_some() {
        return Ok(());
    }
    let profiles_path = join(path, "profiles");
    if collection.profiles.len() > MAX_PROFILES {
        return Err(bounds(profiles_path));
    }
    let mut names = HashSet::new();
    for (id, profile) in &collection.profiles {
        if profile.invalid.is_some() {
            continue;
        }
        let profile_path = join(&profiles_path, id.as_str());
        check_profile(profile, shape, &profile_path)?;
        if !names.insert(casefold(profile.name.as_str())) {
            return Err(identity(join(&profile_path, "name")));
        }
    }
    check_context(collection, &join(path, "context"))
}

fn check_context(collection: &Collection, path: &str) -> Result<(), LoadError> {
    let rules_path = join(path, "rules");
    let rules = &collection.context.rules;
    if rules.len() > MAX_RULES {
        return Err(bounds(rules_path));
    }
    // The stored default only (`defaultProfileId`): the effective default
    // follows the live profile, and activating a profile must not
    // invalidate the catalog. deckd's mutation path refuses a
    // rule for the effective default.
    let default = collection.context.default_profile_id.as_ref();
    let mut ids = HashSet::new();
    for (at, rule) in rules.iter().enumerate() {
        if rule.invalid.is_some() {
            continue;
        }
        let rule_path = index(&rules_path, at);
        if !ids.insert(&rule.id) {
            return Err(identity(join(&rule_path, "id")));
        }
        // myXstream's own class cannot be targeted, and a rule for the
        // stored default profile is refused rather than silently lost.
        if casefold(rule.application_class.as_str()) == SELF_CLASS {
            return Err(bounds(join(&rule_path, "application_class")));
        }
        if Some(&rule.profile_id) == default {
            return Err(bounds(join(&rule_path, "profile_id")));
        }
    }
    Ok(())
}

fn check_profile(profile: &Profile, shape: Option<&Device>, path: &str) -> Result<(), LoadError> {
    check_layout(&profile.layout, shape, &join(path, "layout"))
}

fn check_layout(layout: &Layout, shape: Option<&Device>, path: &str) -> Result<(), LoadError> {
    let pages_path = join(path, "pages");
    if layout.pages.is_empty() || layout.pages.len() > MAX_PAGES {
        return Err(bounds(pages_path));
    }
    let unplaced_path = join(path, "unplaced");
    if layout.unplaced.len() > MAX_UNPLACED {
        return Err(bounds(unplaced_path));
    }
    let mut page_ids = HashSet::new();
    let mut control_ids = HashSet::new();
    for (at, page) in layout.pages.iter().enumerate() {
        let page_path = index(&pages_path, at);
        if !page_ids.insert(&page.id) {
            return Err(identity(join(&page_path, "id")));
        }
        if page.invalid.is_some() {
            continue;
        }
        check_page_fields(page, shape, &page_path)?;
        for (kind, slots, name) in [
            (SlotKind::Key, &page.keys, "keys"),
            (SlotKind::Dial, &page.dials, "dials"),
        ] {
            let slots_path = join(&page_path, name);
            for (slot, control) in slots.iter().enumerate() {
                if let Some(control) = control {
                    check_control(
                        control,
                        Site::Slot(kind.controller()),
                        &index(&slots_path, slot),
                        &mut control_ids,
                    )?;
                }
            }
        }
        if let Some(control) = &page.infobar {
            check_control(
                control,
                Site::Slot(SlotKind::Infobar.controller()),
                &join(&page_path, "infobar"),
                &mut control_ids,
            )?;
        }
    }
    // An unplaced `infobar` row is an Infobar control a deck without a
    // window could not place; it is kept, not
    // truncated.
    for (at, row) in layout.unplaced.iter().enumerate() {
        check_control(
            &row.control,
            Site::Unplaced,
            &join(&index(&unplaced_path, at), "control"),
            &mut control_ids,
        )?;
    }
    Ok(())
}

pub(super) fn check_page_fields(
    page: &Page,
    shape: Option<&Device>,
    page_path: &str,
) -> Result<(), LoadError> {
    if let Some(shape) = shape.filter(|device| device.invalid.is_none()) {
        if page.keys.len() != shape.geometry().keys {
            return Err(bounds(join(page_path, "keys")));
        }
        if page.dials.len() != shape.geometry().dials {
            return Err(bounds(join(page_path, "dials")));
        }
        // The `infobar` slot exists only on a device with a window.
        if page.infobar.is_some() && !shape.has_window() {
            return Err(bounds(join(page_path, "infobar")));
        }
    }
    if page
        .appearance
        .keys
        .as_ref()
        .is_some_and(|background| background.source_id.is_some())
    {
        return Err(bounds(join(&join(page_path, "appearance"), "keys")));
    }
    Ok(())
}

/// One control and everything it holds, against the rules that
/// need no provider knowledge.
fn check_control<'a>(
    control: &'a Control,
    site: Site,
    path: &str,
    ids: &mut HashSet<&'a Id>,
) -> Result<(), LoadError> {
    if !ids.insert(&control.id) {
        return Err(identity(join(path, "id")));
    }
    if control.invalid.is_some() {
        return Ok(());
    }
    check_control_fields(control, site, path)?;
    let children = join(path, "children");
    for (at, child) in control.children.iter().enumerate() {
        check_control(child, Site::Child, &index(&children, at), ids)?;
    }
    let gestures = join(path, "gestures");
    for (name, gesture) in [
        ("double_press", &control.gestures.double_press),
        ("hold", &control.gestures.hold),
    ] {
        if let Some(gesture) = gesture {
            check_gesture(gesture, &join(&gestures, name), ids)?;
        }
    }
    if let Some(bank) = &control.dial_bank {
        let bank_path = join(path, "dial_bank");
        let members = join(&bank_path, "members");
        for (at, member) in bank.members.iter().enumerate() {
            check_control(member, Site::BankMember, &index(&members, at), ids)?;
        }
    }
    Ok(())
}
pub(super) fn check_control_fields(
    control: &Control,
    site: Site,
    path: &str,
) -> Result<(), LoadError> {
    if let Site::Slot(controller) = site
        && control.controller != controller
    {
        return Err(bounds(join(path, "controller")));
    }
    if !(1..=MAX_STATES).contains(&control.states.len()) {
        return Err(bounds(join(path, "states")));
    }
    if control.initial_state.as_usize() >= control.states.len() {
        return Err(bounds(join(path, "initial_state")));
    }
    if !control_settings_fit(&control.settings, &control.resources) {
        return Err(bounds(join(path, "settings")));
    }
    // `container` only on a container child; the members a
    // parent owns are the provider's rule (`check_controls`).
    if site != Site::Child
        && control
            .container
            .as_ref()
            .is_some_and(|container| !container.is_empty())
    {
        return Err(bounds(join(path, "container")));
    }
    let leaf = matches!(site, Site::Child | Site::Gesture);
    if leaf
        && (!control.children.is_empty()
            || !control.gestures.is_empty()
            || control.dial_bank.is_some())
    {
        // Child and gesture controls hold no containers or gestures.
        return Err(bounds(path));
    }
    if site == Site::Gesture && control.controller != Controller::Keypad {
        // A gesture action is a Keypad action.
        return Err(bounds(join(path, "controller")));
    }
    if control.children.len() > MAX_CHILDREN {
        return Err(bounds(join(path, "children")));
    }
    if let Some(bank) = &control.dial_bank {
        let bank_path = join(path, "dial_bank");
        if bank.members.len() > MAX_BANK_MEMBERS {
            return Err(bounds(join(&bank_path, "members")));
        }
        if (bank.members.is_empty() && bank.selected.as_usize() != 0)
            || (!bank.members.is_empty() && bank.selected.as_usize() >= bank.members.len())
        {
            return Err(bounds(join(&bank_path, "selected")));
        }
    }
    Ok(())
}

fn check_gesture<'a>(
    gesture: &'a Gesture,
    path: &str,
    ids: &mut HashSet<&'a Id>,
) -> Result<(), LoadError> {
    match &gesture.kind {
        GestureKind::Choice { settings, .. } => {
            if settings_depth_ok(settings) {
                Ok(())
            } else {
                Err(bounds(join(path, "settings")))
            }
        }
        GestureKind::Action { control } => {
            check_control(control, Site::Gesture, &join(path, "control"), ids)
        }
    }
}

/// The shared size and depth budget and package-relative paths.
#[must_use]
pub fn control_settings_fit(settings: &Map<String, Value>, resources: &Map<String, Value>) -> bool {
    use crate::codec::fields::{ToNode, node_len};
    settings_depth_ok(settings)
        && resources.len() <= 64
        && resources.values().all(|value| {
            value
                .as_str()
                .is_some_and(myxstream_core::values::control_resource_path)
        })
        && node_len(&settings.node()).saturating_add(if resources.is_empty() {
            0
        } else {
            node_len(&resources.node())
        }) <= 16 * 1024
}

/// Canonicalise admitted resource paths. Validation still refuses invalid paths.
pub fn normalise_control_resources(resources: &mut Map<String, Value>) {
    for value in resources.values_mut() {
        if let Some(path) = value.as_str()
            && let Some(std::borrow::Cow::Owned(path)) =
                myxstream_core::values::normalise_control_resource_path(path)
        {
            *value = Value::String(path);
        }
    }
}

/// `JsonObject` nesting: the object is level 1, scalars count,
/// at most 32 levels.
fn settings_depth_ok(settings: &Map<String, Value>) -> bool {
    let mut pending: Vec<(&Value, usize)> = settings.values().map(|value| (value, 2)).collect();
    while let Some((value, level)) = pending.pop() {
        if level > MAX_SETTINGS_DEPTH {
            return false;
        }
        match value {
            Value::Array(items) => pending.extend(items.iter().map(|item| (item, level + 1))),
            Value::Object(members) => {
                pending.extend(members.values().map(|member| (member, level + 1)));
            }
            _ => {}
        }
    }
    true
}

pub(super) fn check_collection_references(
    collection: &Collection,
    path: &str,
) -> Result<(), LoadError> {
    if collection.invalid.is_some() {
        return Ok(());
    }
    let profiles = &collection.profiles;
    // `profile_order` is an exact permutation of the profile ids.
    let order: HashSet<&Id> = collection.profile_order.iter().collect();
    if order.len() != collection.profile_order.len()
        || order.len() != profiles.len()
        || !order.iter().all(|id| profiles.contains_key(*id))
    {
        return Err(reference(join(path, "profile_order")));
    }
    for (key, value) in [
        ("selected_profile_id", &collection.selected_profile_id),
        ("live_profile_id", &collection.live_profile_id),
    ] {
        if value.as_ref().is_some_and(|id| !profiles.contains_key(id)) {
            return Err(reference(join(path, key)));
        }
    }
    if let Some(page) = &collection.live_page_id {
        // The live page belongs to the live profile.
        let live = collection
            .live_profile_id
            .as_ref()
            .and_then(|id| profiles.get(id));
        if live.is_none_or(|profile| {
            profile.invalid.is_none() && !profile.layout.pages.iter().any(|row| &row.id == page)
        }) {
            return Err(reference(join(path, "live_page_id")));
        }
    }
    let context = join(path, "context");
    if collection
        .context
        .default_profile_id
        .as_ref()
        .is_some_and(|id| !profiles.contains_key(id))
    {
        return Err(reference(join(&context, "default_profile_id")));
    }
    let rules = join(&context, "rules");
    for (at, rule) in collection.context.rules.iter().enumerate() {
        if rule.invalid.is_none() && !profiles.contains_key(&rule.profile_id) {
            return Err(reference(join(&index(&rules, at), "profile_id")));
        }
    }
    for (id, profile) in profiles {
        let rows = join(
            &join(&join(&join(path, "profiles"), id.as_str()), "layout"),
            "unplaced",
        );
        for (at, row) in profile.layout.unplaced.iter().enumerate() {
            if !profile
                .layout
                .pages
                .iter()
                .any(|page| page.id == row.page_id)
            {
                return Err(reference(join(&index(&rows, at), "page_id")));
            }
        }
    }
    Ok(())
}
