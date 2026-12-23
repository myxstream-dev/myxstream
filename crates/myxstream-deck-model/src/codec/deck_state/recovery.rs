//! Load-time containment. Retained values never cross the wire or reach a provider.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use myxstream_core::values::{Digest, Id};
use serde_json::{Map, Value, json, value::RawValue};

use super::{Control, ControlSite, DeckState, Gesture, GestureKind, LoadChecks, SlotKind};
use crate::codec::fields::{Node, document_bytes};
use crate::codec::{LoadError, LoadReason};

/// The failed validation and original JSON of a record that was already on disk.
#[derive(Clone)]
pub struct RetainedRecord {
    error: LoadError,
    raw: Arc<RawValue>,
    location: Arc<str>,
    transported: bool,
    map_key: Option<Arc<str>>,
    raw_key: Option<Arc<str>>,
}

impl fmt::Debug for RetainedRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RetainedRecord")
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl PartialEq for RetainedRecord {
    fn eq(&self, other: &Self) -> bool {
        self.error == other.error
            && self.raw.get() == other.raw.get()
            && self.map_key == other.map_key
            && self.raw_key == other.raw_key
    }
}

impl RetainedRecord {
    /// The reason and safe member path of the failed check.
    #[must_use]
    pub const fn error(&self) -> &LoadError {
        &self.error
    }

    pub(super) fn raw(&self) -> &RawValue {
        &self.raw
    }

    pub(super) fn stored_key<'a>(&'a self, id: &'a Id) -> &'a str {
        self.map_key.as_deref().unwrap_or_else(|| id.as_str())
    }

    pub(super) fn raw_key(&self) -> Option<&str> {
        self.raw_key.as_deref()
    }

    fn check(&self) -> &str {
        self.error
            .path()
            .and_then(|path| path.strip_prefix(self.location.as_ref()))
            .unwrap_or_default()
    }

    fn relocate(&mut self, path: &str) {
        if self.location.as_ref() != path {
            self.error = LoadError::at(self.error.reason(), format!("{path}{}", self.check()));
            self.location = Arc::from(path);
            self.transported = true;
        }
    }
}

/// A view into a document that has already passed the strict JSON parser.
/// Index each visited parent once, and only on a path to a failed record.
pub(super) struct Source<'a> {
    bytes: &'a [u8],
    parents: HashMap<(usize, usize), Children<'a>>,
    controls: Map<String, Value>,
    marker_ids: HashMap<String, Option<Id>>,
    keys: HashMap<String, String>,
    write_records: Option<BTreeMap<String, &'a RetainedRecord>>,
}

enum Children<'a> {
    Object(BTreeMap<String, &'a RawValue>),
    Array(Vec<&'a RawValue>),
}

impl<'a> Source<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            parents: HashMap::new(),
            controls: Map::new(),
            marker_ids: HashMap::new(),
            keys: HashMap::new(),
            write_records: None,
        }
    }

    pub(super) fn for_commit(
        bytes: &'a [u8],
        records: BTreeMap<String, &'a RetainedRecord>,
    ) -> Result<Self, LoadError> {
        let mut source = Self::new(bytes);
        for (path, record) in &records {
            if let Some(key) = &record.map_key {
                source.alias_key(path.to_owned(), key.to_string());
            }
        }
        for (path, record) in &records {
            if source.map_key_spelling(path) != record.raw_key()
                || source
                    .at(path)
                    .is_none_or(|raw| raw.get() != record.raw().get())
            {
                return Err(LoadError::at(LoadReason::Identity, path));
            }
        }
        source.write_records = Some(records);
        Ok(source)
    }

    pub(super) fn load_markers(&mut self, value: Option<Value>) {
        if let Some(Value::Object(markers)) = value {
            self.controls = markers;
        }
    }

    pub(super) fn marked_control_id(&mut self, path: &str) -> Option<Id> {
        if let Some(id) = self.marker_ids.get(path) {
            // clone: the lookup returns an owned ID while keeping the digest check cached.
            return id.clone();
        }
        let marker = self.controls.get(path)?;
        let id = Id::new(marker.get("id")?.as_str()?).ok()?;
        let digest = Digest::new(marker.get("sha256")?.as_str()?).ok()?;
        let id = self
            .at(path)
            .filter(|raw| Digest::of(raw.get().as_bytes()) == digest)
            .map(|_| id);
        // clone: the source caches the digest check for descendants of this marker.
        self.marker_ids.insert(path.to_owned(), id.clone());
        id
    }

    /// A copied opaque tree has a new root ID but keeps its raw descendants.
    /// Derive their identities from the assigned root and relative paths.
    pub(super) fn transported_control_id(&mut self, path: &str) -> Option<Id> {
        if self.controls.is_empty() {
            return None;
        }
        if let Some(id) = self.marked_control_id(path) {
            return Some(id);
        }
        for (at, _) in path.rmatch_indices('.') {
            let (ancestor, suffix) = path.split_at(at);
            let Some(id) = self.marked_control_id(ancestor) else {
                continue;
            };
            if self.member(ancestor, "id").as_deref() != Some(id.as_str()) {
                return myxstream_core::ids::stable_id(["retained-control", id.as_str(), suffix])
                    .ok()
                    .and_then(|id| Id::new(id.simple().to_string()).ok());
            }
        }
        None
    }

    /// Resolve a safe diagnostic id to the original map member.
    pub(super) fn alias_key(&mut self, path: String, key: String) {
        self.keys.insert(path, key);
    }

    pub(super) fn at(&mut self, path: &str) -> Option<&'a RawValue> {
        let mut bytes = self.bytes;
        let mut current: Option<&RawValue> = None;
        let mut prefix = String::new();
        for part in path.split(['.', '[', ']']).filter(|part| !part.is_empty()) {
            let address = (bytes.as_ptr().addr(), bytes.len());
            let children = match self.parents.entry(address) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let container = bytes
                        .iter()
                        .copied()
                        .find(|byte| !byte.is_ascii_whitespace())?;
                    let children = match container {
                        b'{' => Children::Object(serde_json::from_slice(bytes).ok()?),
                        b'[' => Children::Array(serde_json::from_slice(bytes).ok()?),
                        _ => return None,
                    };
                    entry.insert(children)
                }
            };
            let item = match children {
                Children::Object(values) => {
                    prefix = crate::codec::fields::join(&prefix, part);
                    values.get(self.keys.get(&prefix).map_or(part, String::as_str))?
                }
                Children::Array(values) => {
                    let index = part.parse::<usize>().ok()?;
                    prefix = crate::codec::fields::index(&prefix, index);
                    values.get(index)?
                }
            };
            current = Some(item);
            bytes = item.get().as_bytes();
        }
        current
    }

    fn map_key_spelling(&mut self, path: &str) -> Option<&'a str> {
        // clone: indexing the parent needs mutable access to the source.
        let key = self.keys.get(path)?.clone();
        let (parent, _) = path.rsplit_once('.')?;
        let bytes = self.at(parent)?.get().as_bytes();
        super::encode::key_spelling(bytes, &key).ok().flatten()
    }

    pub(super) fn retain(
        &mut self,
        path: &str,
        error: LoadError,
    ) -> Result<RetainedRecord, LoadError> {
        let raw = self
            .at(path)
            .ok_or_else(|| LoadError::at(LoadReason::Bounds, path))?;
        if self
            .write_records
            .as_ref()
            .is_some_and(|records| !records.contains_key(path))
        {
            return Err(error);
        }
        Ok(RetainedRecord {
            error,
            raw: Arc::from(raw.to_owned()),
            location: Arc::from(path),
            transported: false,
            map_key: self.keys.get(path).map(|key| Arc::from(key.as_str())),
            raw_key: self.map_key_spelling(path).map(Arc::from),
        })
    }

    pub(super) fn member(&mut self, path: &str, name: &str) -> Option<String> {
        self.at(&crate::codec::fields::join(path, name))
            .filter(|value| value.get().len() <= 2048)
            .and_then(|value| serde_json::from_str(value.get()).ok())
    }
}

pub(super) const CONTROL_MARKERS: &str = "retained_controls";

/// Check that every archive marker binds to the raw fragment it describes.
#[must_use]
pub fn retention_markers_match(bytes: &[u8], markers: &Map<String, Value>) -> bool {
    let mut source = Source::new(bytes);
    // clone: the source owns the metadata while it indexes raw fragments.
    source.load_markers(Some(Value::Object(markers.clone())));
    markers
        .keys()
        .all(|path| source.marked_control_id(path).is_some())
}

/// Write a profile archive member after the caller's normal projections,
/// using the original fragments for records that could not be validated.
///
/// # Errors
///
/// The projected profile is not a JSON record or exceeds its byte limit.
pub fn archive_profile_bytes(
    profile: &super::Profile,
    mut projected: Value,
) -> Result<Vec<u8>, crate::codec::WriteError> {
    if let Some(record) = &profile.invalid {
        return Ok(record.raw.get().as_bytes().to_vec());
    }
    let mut markers = Map::new();
    let mut fragments = BTreeMap::new();
    for (page_at, page) in profile.layout.pages.iter().enumerate() {
        let path = format!("layout.pages[{page_at}]");
        if let Some(record) = &page.invalid {
            fragments.insert(path, record.raw());
            continue;
        }
        for (kind, member) in [
            (SlotKind::Key, "keys"),
            (SlotKind::Dial, "dials"),
            (SlotKind::Infobar, "infobar"),
        ] {
            for (index, control) in page
                .slots(kind)
                .iter()
                .enumerate()
                .filter_map(|(index, slot)| Some((index, slot.as_deref()?)))
            {
                if control.invalid_in_tree().is_none() {
                    continue;
                }
                let path = format!("{path}.{member}");
                let path = if kind == SlotKind::Infobar {
                    path
                } else {
                    crate::codec::fields::index(&path, index)
                };
                mark_with(control, &path, &mut |control, path, record| {
                    markers.insert(path.to_owned(), marker(control, record));
                    fragments.insert(path.to_owned(), record.raw());
                });
            }
        }
    }
    for (row_at, row) in profile.layout.unplaced.iter().enumerate() {
        mark_with(
            &row.control,
            &format!("layout.unplaced[{row_at}].control"),
            &mut |control, path, record| {
                markers.insert(path.to_owned(), marker(control, record));
                fragments.insert(path.to_owned(), record.raw());
            },
        );
    }
    if !fragments.is_empty() {
        projected
            .as_object_mut()
            .ok_or(crate::codec::WriteError::Encoding)?
            .insert(CONTROL_MARKERS.to_owned(), Value::Object(markers));
    }
    let node = archive_node(&projected, "", &fragments);
    document_bytes(&node, super::MAX_COLLECTION_BYTES)
}

fn archive_node<'a>(
    value: &'a Value,
    path: &str,
    fragments: &BTreeMap<String, &'a RawValue>,
) -> Node<'a> {
    if let Some(fragment) = fragments.get(path) {
        return Node::Retained(fragment);
    }
    if !fragments
        .range(path.to_owned()..)
        .next()
        .is_some_and(|(key, _)| key.starts_with(path))
    {
        return Node::Raw(value);
    }
    match value {
        Value::Object(object) => Node::Object(
            object
                .iter()
                .map(|(key, value)| {
                    (
                        key.as_str(),
                        archive_node(value, &crate::codec::fields::join(path, key), fragments),
                    )
                })
                .collect(),
        ),
        Value::Array(values) => Node::Array(
            values
                .iter()
                .enumerate()
                .map(|(at, value)| {
                    archive_node(value, &crate::codec::fields::index(path, at), fragments)
                })
                .collect(),
        ),
        _ => Node::Raw(value),
    }
}

/// Transport metadata for retained controls in a catalogue or an archive.
#[must_use]
pub fn retained_control_markers(state: &DeckState, archive: bool) -> Map<String, Value> {
    let mut markers = Map::new();
    walk_retained(state, &mut |path, control, record| {
        if let Some(control) = control
            && (archive || record.transported)
        {
            markers.insert(path, marker(control, record));
        }
    });
    markers
}

pub(super) fn retained_records(state: &DeckState) -> BTreeMap<String, &RetainedRecord> {
    let mut records = BTreeMap::new();
    walk_retained(state, &mut |path, _, record| {
        records.insert(path, record);
    });
    records
}

fn walk_retained<'a>(
    state: &'a DeckState,
    visit: &mut impl FnMut(String, Option<&'a Control>, &'a RetainedRecord),
) {
    for (id, device) in &state.devices {
        if let Some(record) = &device.invalid {
            visit(format!("devices.{}", id.as_str()), None, record);
        }
    }
    for (device_id, collection) in &state.collections {
        let path = format!("collections.{}", device_id.as_str());
        if let Some(record) = &collection.invalid {
            visit(path, None, record);
            continue;
        }
        if let Some(record) = &collection.invalid_profile_order {
            visit(format!("{path}.profile_order"), None, record);
        }
        if let Some(record) = &collection.context.invalid_default {
            visit(format!("{path}.context.default_profile_id"), None, record);
        }
        for (index, rule) in collection.context.rules.iter().enumerate() {
            if let Some(record) = &rule.invalid {
                visit(format!("{path}.context.rules[{index}]"), None, record);
            }
        }
        for (profile_id, profile) in &collection.profiles {
            let profile_path = format!("{path}.profiles.{}", profile_id.as_str());
            if let Some(record) = &profile.invalid {
                visit(profile_path, None, record);
                continue;
            }
            let layout = format!("{profile_path}.layout");
            for (page_at, page) in profile.layout.pages.iter().enumerate() {
                let page_path = format!("{layout}.pages[{page_at}]");
                if let Some(record) = &page.invalid {
                    visit(page_path, None, record);
                    continue;
                }
                for (kind, member) in [
                    (SlotKind::Key, "keys"),
                    (SlotKind::Dial, "dials"),
                    (SlotKind::Infobar, "infobar"),
                ] {
                    for (index, slot) in page.slots(kind).iter().enumerate() {
                        let Some(control) = slot else { continue };
                        if control.invalid_in_tree().is_none() {
                            continue;
                        }
                        let path = format!("{page_path}.{member}");
                        let path = if kind == SlotKind::Infobar {
                            path
                        } else {
                            crate::codec::fields::index(&path, index)
                        };
                        mark_with(control, &path, &mut |control, path, record| {
                            visit(path.to_owned(), Some(control), record);
                        });
                    }
                }
            }
            for (row_at, row) in profile.layout.unplaced.iter().enumerate() {
                if row.control.invalid_in_tree().is_some() {
                    mark_with(
                        &row.control,
                        &format!("{layout}.unplaced[{row_at}].control"),
                        &mut |control, path, record| visit(path.to_owned(), Some(control), record),
                    );
                }
            }
        }
    }
}

fn marker(control: &Control, invalid: &RetainedRecord) -> Value {
    json!({
        "id": control.id.as_str(),
        "sha256": Digest::of(invalid.raw.get().as_bytes()).as_str(),
    })
}

pub(super) fn relocate_controls(collection: &mut super::Collection, device: &Id) {
    for (profile_id, profile) in &mut collection.profiles {
        let layout = format!(
            "collections.{}.profiles.{}.layout",
            device.as_str(),
            profile_id.as_str()
        );
        for (page_at, page) in profile.layout.pages.iter_mut().enumerate() {
            for (kind, member) in [
                (SlotKind::Key, "keys"),
                (SlotKind::Dial, "dials"),
                (SlotKind::Infobar, "infobar"),
            ] {
                for (index, slot) in page.slots_mut(kind).iter_mut().enumerate() {
                    let Some(control) = slot else { continue };
                    if control.invalid_in_tree().is_none() {
                        continue;
                    }
                    let path = format!("{layout}.pages[{page_at}].{member}");
                    let path = if kind == SlotKind::Infobar {
                        path
                    } else {
                        crate::codec::fields::index(&path, index)
                    };
                    relocate_control(control, &path);
                }
            }
        }
        for (row_at, row) in profile.layout.unplaced.iter_mut().enumerate() {
            if row.control.invalid_in_tree().is_some() {
                relocate_control(
                    &mut row.control,
                    &format!("{layout}.unplaced[{row_at}].control"),
                );
            }
        }
    }
}

fn relocate_control(control: &mut Control, path: &str) {
    if let Some(invalid) = &mut control.invalid {
        invalid.relocate(path);
        return;
    }
    for (at, child) in control.children.iter_mut().enumerate() {
        relocate_control(child, &format!("{path}.children[{at}]"));
    }
    if let Some(bank) = &mut control.dial_bank {
        for (at, member) in bank.members.iter_mut().enumerate() {
            relocate_control(member, &format!("{path}.dial_bank.members[{at}]"));
        }
    }
    for (name, gesture) in [
        ("double_press", &mut control.gestures.double_press),
        ("hold", &mut control.gestures.hold),
    ] {
        if let Some(Gesture {
            kind: GestureKind::Action { control },
            ..
        }) = gesture
        {
            relocate_control(control, &format!("{path}.gestures.{name}.control"));
        }
    }
}

fn mark_with<'a>(
    control: &'a Control,
    path: &str,
    visitor: &mut impl FnMut(&'a Control, &str, &'a RetainedRecord),
) {
    if let Some(invalid) = &control.invalid {
        visitor(control, path, invalid);
        return;
    }
    for (index, child) in control.children.iter().enumerate() {
        mark_with(child, &format!("{path}.children[{index}]"), visitor);
    }
    if let Some(bank) = &control.dial_bank {
        for (index, child) in bank.members.iter().enumerate() {
            mark_with(
                child,
                &format!("{path}.dial_bank.members[{index}]"),
                visitor,
            );
        }
    }
    for (name, gesture) in [
        ("double_press", &control.gestures.double_press),
        ("hold", &control.gestures.hold),
    ] {
        if let Some(Gesture {
            kind: GestureKind::Action { control },
            ..
        }) = gesture
        {
            mark_with(control, &format!("{path}.gestures.{name}.control"), visitor);
        }
    }
}

pub(super) fn has_invalid_controls(collection: &super::Collection) -> bool {
    collection.profiles.values().any(|profile| {
        profile.layout.pages.iter().any(|page| {
            page.keys
                .iter()
                .chain(&page.dials)
                .chain(std::iter::once(&page.infobar))
                .flatten()
                .any(|control| control.invalid_in_tree().is_some())
        }) || profile
            .layout
            .unplaced
            .iter()
            .any(|row| row.control.invalid_in_tree().is_some())
    })
}

pub(super) fn collection_has_retained_records(collection: &super::Collection) -> bool {
    collection.invalid.is_some()
        || collection.invalid_profile_order.is_some()
        || collection.context.invalid_default.is_some()
        || collection
            .context
            .rules
            .iter()
            .any(|rule| rule.invalid.is_some())
        || collection.profiles.values().any(|profile| {
            profile.invalid.is_some()
                || profile
                    .layout
                    .pages
                    .iter()
                    .any(|page| page.invalid.is_some())
        })
        || has_invalid_controls(collection)
}

pub(super) fn contained<T>(
    result: Result<T, LoadError>,
    budget: &mut crate::codec::json::Budget,
    source: Option<&mut Source<'_>>,
    path: &str,
    project: impl FnOnce(&mut Source<'_>, RetainedRecord) -> Result<T, LoadError>,
) -> Result<T, LoadError> {
    match (result, source) {
        (Err(error), Some(source)) if error.path().is_some() => {
            let retained = source.retain(path, error)?;
            crate::codec::fields::charge(budget, retained.raw().get().len())?;
            project(source, retained)
        }
        (result, _) => result,
    }
}

pub(super) fn synthetic_id(path: &str) -> Result<myxstream_core::values::Id, LoadError> {
    use sha2::{Digest as _, Sha256};
    myxstream_core::values::Id::new(format!(
        "invalid-{}",
        hex::encode(Sha256::digest(path.as_bytes()))
    ))
    .map_err(|_| LoadError::at(LoadReason::Bounds, path))
}

pub(super) fn projected_control(
    source: &mut Source<'_>,
    path: &str,
    error: LoadError,
    controller: crate::containers::Controller,
) -> Result<Control, LoadError> {
    use crate::codec::values::ActionUuid;
    use myxstream_core::values::{Id, PackageId};
    let invalid = source.retain(path, error)?;
    let unavailable = || LoadError::at(LoadReason::Bounds, path);
    let marker_id = source.transported_control_id(path);
    let transported = marker_id.is_some();
    let id = marker_id
        .or_else(|| source.member(path, "id").and_then(|id| Id::new(id).ok()))
        .map_or_else(|| synthetic_id(path), Ok)?;
    let plugin = source
        .member(path, "action.plugin")
        .and_then(|value| PackageId::new(value).ok())
        .or_else(|| PackageId::new("invalid.stored").ok())
        .ok_or_else(unavailable)?;
    let uuid = source
        .member(path, "action.uuid")
        .and_then(ActionUuid::new)
        .or_else(|| ActionUuid::new("invalid"))
        .ok_or_else(unavailable)?;
    let mut control = Control::new(
        id,
        super::ActionRef {
            plugin,
            uuid,
            extra: Map::default(),
        },
        controller,
    );
    control.invalid = Some(RetainedRecord {
        transported,
        ..invalid
    });
    Ok(control)
}

pub(super) fn contain_control_identities(
    layout: &mut super::Layout,
    path: &str,
    source: &mut Source<'_>,
    budget: &mut crate::codec::json::Budget,
) -> Result<(), LoadError> {
    let mut seen = HashSet::new();
    for (page_at, page) in layout.pages.iter_mut().enumerate() {
        for (kind, member) in [
            (SlotKind::Key, "keys"),
            (SlotKind::Dial, "dials"),
            (SlotKind::Infobar, "infobar"),
        ] {
            for (index, slot) in page.slots_mut(kind).iter_mut().enumerate() {
                let Some(control) = slot else { continue };
                let path = format!("{path}.pages[{page_at}].{member}");
                let path = if kind == SlotKind::Infobar {
                    path
                } else {
                    crate::codec::fields::index(&path, index)
                };
                contain_id(control, &path, source, budget, &mut seen)?;
            }
        }
    }
    for (row_at, row) in layout.unplaced.iter_mut().enumerate() {
        contain_id(
            &mut row.control,
            &format!("{path}.unplaced[{row_at}].control"),
            source,
            budget,
            &mut seen,
        )?;
    }
    Ok(())
}

fn contain_id(
    control: &mut Control,
    path: &str,
    source: &mut Source<'_>,
    budget: &mut crate::codec::json::Budget,
    seen: &mut HashSet<Id>,
) -> Result<(), LoadError> {
    // clone: the identity set lives across mutable visits of the layout.
    if !seen.insert(control.id.clone()) {
        let error = LoadError::at(LoadReason::Identity, format!("{path}.id"));
        let mut projected = projected_control(source, path, error, control.controller)?;
        crate::codec::fields::charge(
            budget,
            projected
                .invalid
                .as_ref()
                .map_or(0, |record| record.raw().get().len()),
        )?;
        projected.id = synthetic_id(path)?;
        // clone: the addressable replacement must be unique in this layout.
        if !seen.insert(projected.id.clone()) {
            return Err(LoadError::at(LoadReason::Identity, path));
        }
        *control = projected;
        return Ok(());
    }
    for (index, child) in control.children.iter_mut().enumerate() {
        contain_id(
            child,
            &format!("{path}.children[{index}]"),
            source,
            budget,
            seen,
        )?;
    }
    if let Some(bank) = &mut control.dial_bank {
        for (index, child) in bank.members.iter_mut().enumerate() {
            contain_id(
                child,
                &format!("{path}.dial_bank.members[{index}]"),
                source,
                budget,
                seen,
            )?;
        }
    }
    for (name, gesture) in [
        ("double_press", &mut control.gestures.double_press),
        ("hold", &mut control.gestures.hold),
    ] {
        if let Some(Gesture {
            kind: GestureKind::Action { control },
            ..
        }) = gesture
        {
            contain_id(
                control,
                &format!("{path}.gestures.{name}.control"),
                source,
                budget,
                seen,
            )?;
        }
    }
    Ok(())
}

pub(super) fn contain_control_checks(
    state: &mut DeckState,
    bytes: &[u8],
    checks: &impl LoadChecks,
) -> Result<(), LoadError> {
    let mut source = Source::new(bytes);
    let markers = source
        .at(CONTROL_MARKERS)
        .and_then(|raw| serde_json::from_str(raw.get()).ok());
    source.load_markers(markers);
    for (device_id, collection) in &mut state.collections {
        for (profile_id, profile) in &mut Arc::make_mut(collection).profiles {
            let layout = format!(
                "collections.{}.profiles.{}.layout",
                device_id.as_str(),
                profile_id.as_str()
            );
            for (page_at, page) in profile.layout.pages.iter_mut().enumerate() {
                // clone: the site and the mutable slot borrow must coexist.
                let page_id = page.id.clone();
                for (kind, member) in [
                    (SlotKind::Key, "keys"),
                    (SlotKind::Dial, "dials"),
                    (SlotKind::Infobar, "infobar"),
                ] {
                    for (index, slot) in page.slots_mut(kind).iter_mut().enumerate() {
                        let Some(control) = slot else { continue };
                        let site = ControlSite {
                            device_id,
                            profile_id,
                            page_id: &page_id,
                            kind,
                            index,
                            unplaced: false,
                        };
                        let mut path = format!("{layout}.pages[{page_at}].{member}");
                        if kind != SlotKind::Infobar {
                            path = crate::codec::fields::index(&path, index);
                        }
                        contain_control(control, &site, &path, &mut source, checks)?;
                    }
                }
            }
            for (row_at, row) in profile.layout.unplaced.iter_mut().enumerate() {
                let path = format!("{layout}.unplaced[{row_at}].control");
                let site = ControlSite {
                    device_id,
                    profile_id,
                    page_id: &row.page_id,
                    kind: row.kind,
                    index: row.index.as_usize(),
                    unplaced: true,
                };
                contain_control(&mut row.control, &site, &path, &mut source, checks)?;
            }
        }
    }
    Ok(())
}

pub(super) fn contain_authoring_budgets(
    state: &mut DeckState,
    bytes: &[u8],
    checks: &impl LoadChecks,
) -> Result<(), LoadError> {
    let mut source = Source::new(bytes);
    while let Err(error) = checks.check_budgets(state) {
        let Some(id) = error
            .path()
            .and_then(|path| path.strip_prefix("authoring.collections."))
            .and_then(|id| Id::new(id).ok())
        else {
            return Err(error);
        };
        let Some(collection) = state
            .collections
            .get_mut(&id)
            .filter(|collection| collection.invalid.is_none())
        else {
            return Err(error);
        };
        let path = format!("collections.{}", id.as_str());
        *collection = Arc::new(super::Collection {
            invalid: Some(source.retain(&path, error)?),
            ..super::Collection::default()
        });
    }
    Ok(())
}

fn contain_control(
    control: &mut Control,
    site: &ControlSite<'_>,
    path: &str,
    source: &mut Source<'_>,
    checks: &impl LoadChecks,
) -> Result<(), LoadError> {
    if control.invalid.is_some() {
        return Ok(());
    }
    checks.normalise_control(site, control);
    let failed = check(control, site, path, checks);
    if failed.is_none() && control.invalid_in_tree().is_none() {
        return Ok(());
    }
    // A child is checked without the metadata its parent owns. The full
    // parent check still validates the ownership and budgets of its active tree.
    for (index, child) in control.children.iter_mut().enumerate() {
        contain_child(
            child,
            site,
            &format!("{path}.children[{index}]"),
            source,
            checks,
        )?;
    }
    if let Some(bank) = &mut control.dial_bank {
        for (index, child) in bank.members.iter_mut().enumerate() {
            contain_child(
                child,
                site,
                &format!("{path}.dial_bank.members[{index}]"),
                source,
                checks,
            )?;
        }
    }
    for (name, gesture) in [
        ("double_press", &mut control.gestures.double_press),
        ("hold", &mut control.gestures.hold),
    ] {
        if let Some(Gesture {
            kind: GestureKind::Action { control: child },
            ..
        }) = gesture
        {
            contain_child(
                child,
                site,
                &format!("{path}.gestures.{name}.control"),
                source,
                checks,
            )?;
        }
    }
    let failed = if control.invalid_in_tree().is_some() {
        // clone: only a failed tree needs an independent view for validation.
        let mut active = control.clone();
        active.children.retain(|child| child.invalid.is_none());
        if let Some(bank) = &mut active.dial_bank {
            bank.members.retain(|child| child.invalid.is_none());
            bank.selected = super::StateIndex::ZERO;
        }
        for gesture in [&mut active.gestures.double_press, &mut active.gestures.hold] {
            if matches!(gesture, Some(Gesture { kind: GestureKind::Action { control }, .. }) if control.invalid.is_some())
            {
                *gesture = None;
            }
        }
        check(&active, site, path, checks)
    } else {
        failed
    };
    if let Some(error) = failed {
        *control = projected_control(source, path, error, site.kind.controller())?;
    }
    Ok(())
}

fn contain_child(
    child: &mut Control,
    site: &ControlSite<'_>,
    path: &str,
    source: &mut Source<'_>,
    checks: &impl LoadChecks,
) -> Result<(), LoadError> {
    if child.invalid.is_none() {
        let parent_data = child.container.take();
        let failed = check(child, site, path, checks);
        child.container = parent_data;
        if let Some(error) = failed {
            *child = projected_control(source, path, error, child.controller)?;
        }
    }
    Ok(())
}

fn check(
    control: &Control,
    site: &ControlSite<'_>,
    path: &str,
    checks: &impl LoadChecks,
) -> Option<LoadError> {
    checks
        .check_stored_control(site, control, path)
        .or_else(|| checks.check_control_budget(control, path).err())
}
