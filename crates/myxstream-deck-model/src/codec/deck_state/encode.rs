//! [`DeckState`] → bytes, in the canonical form: members sorted, defaults
//! left out. `explicit` writes every known member with its effective value
//! instead (the form the provider policy reads, [`Control::to_stored_value`]).

use std::collections::BTreeMap;

use myxstream_core::values::{ColorOrTheme, Id};

use super::{
    ActionRef, Appearance, Background, BundleSource, Collection, Context, Control, DeckState,
    Device, DialBank, Gesture, GestureKind, Gestures, Layout, ObservedDescriptor, Page, Profile,
    Rule, State, StateIndex, Unplaced, black,
};
use crate::codec::fields::{self, Lazy, Node, Obj, ToNode};
use crate::codec::values::{Fit, Revision};
use crate::codec::{LoadError, LoadReason, WriteError};
use crate::containers::{ContainerData, SwitchList};

impl DeckState {
    /// Encodes the catalogue in its canonical form, after the same checks as
    /// a load, and collects the compact sizes for the catalogue cache.
    ///
    /// # Errors
    ///
    /// [`WriteError::Invalid`] with the failing rule's reason (a collection
    /// over 12 MiB is `size`); [`WriteError::TooLarge`] over 64 MiB.
    pub(super) fn encode_with_collection_sizes(
        &self,
    ) -> Result<(Vec<u8>, BTreeMap<Id, usize>), WriteError> {
        self.check_structure()?;
        let mut sizes = BTreeMap::new();
        let node = self.node_with_measurement(true, Some(&mut sizes))?;
        self.check_references()?;
        let bytes = fields::document_bytes(&node, super::DECK_STATE_MAX_BYTES)?;
        Ok((bytes, sizes))
    }

    pub(super) fn encode_admitted(&self) -> Result<Vec<u8>, WriteError> {
        let node = self.node_with_measurement(false, None)?;
        fields::document_bytes_admitted(&node, super::DECK_STATE_MAX_BYTES)
    }

    /// The root node; each collection's encoding is measured against the
    /// 12 MiB cap as it is built (load step 6).
    pub(super) fn node(&self) -> Result<Node<'_>, WriteError> {
        self.node_with_measurement(true, None)
    }

    fn node_with_measurement(
        &self,
        measure_collections: bool,
        mut sizes: Option<&mut BTreeMap<Id, usize>>,
    ) -> Result<Node<'_>, WriteError> {
        let mut root = crate::codec::root_object();
        root.put_unless(
            self.revision == Revision::ZERO,
            "revision",
            self.revision.node(),
        );
        let mut devices = Vec::with_capacity(self.devices.len());
        for (id, record) in &self.devices {
            devices.push((
                stored_key(id, record.invalid.as_ref()),
                record
                    .invalid
                    .as_ref()
                    .and_then(super::RetainedRecord::raw_key),
                device(id.as_str(), record)?,
            ));
        }
        root.put_unless(devices.is_empty(), "devices", named_records(devices));
        let mut collections = Vec::with_capacity(self.collections.len());
        for (id, record) in &self.collections {
            let node = collection(record)?;
            // Builds each lazy record once, so its failure is reported as
            // itself rather than as an encoder error (level 3: root,
            // `collections`, the collection).
            if measure_collections {
                fields::check_tree(&node, 3)?;
            }
            if measure_collections && (record.invalid.is_none() || sizes.is_some()) {
                let size = fields::node_len(&node);
                if record.invalid.is_none() && size > super::MAX_COLLECTION_BYTES {
                    return Err(WriteError::Invalid(LoadError::at(
                        LoadReason::Size,
                        fields::join("collections", id.as_str()),
                    )));
                }
                if let Some(sizes) = sizes.as_deref_mut() {
                    sizes.insert(id.clone(), size); // clone: the catalogue owns its size index keys.
                }
            }
            collections.push((
                stored_key(id, record.invalid.as_ref()),
                record
                    .invalid
                    .as_ref()
                    .and_then(super::RetainedRecord::raw_key),
                node,
            ));
        }
        root.put_unless(
            collections.is_empty(),
            "collections",
            named_records(collections),
        );
        let markers = super::retained_control_markers(self, false);
        if !markers.is_empty() {
            root.put(
                super::recovery::CONTROL_MARKERS,
                Node::Metadata(serde_json::Value::Object(markers)),
            );
        }
        root.finish(&self.extra, ROOT_KNOWN, "")
    }
}

pub(super) fn check_collection_size(
    id: &myxstream_core::values::Id,
    value: &Collection,
) -> Result<(), LoadError> {
    observe_collection_measurement(id);
    let node = collection(value).map_err(|error| match error {
        WriteError::Invalid(error) => error,
        _ => LoadError::at(LoadReason::Bounds, fields::join("collections", id.as_str())),
    })?;
    fields::check_tree(&node, 3).map_err(|error| match error {
        WriteError::Invalid(error) => error,
        _ => LoadError::at(LoadReason::Bounds, fields::join("collections", id.as_str())),
    })?;
    if value.invalid.is_none() && fields::node_len(&node) > super::MAX_COLLECTION_BYTES {
        return Err(LoadError::at(
            LoadReason::Size,
            fields::join("collections", id.as_str()),
        ));
    }
    Ok(())
}

pub(super) fn collection_size(id: &Id, value: &Collection) -> Result<usize, LoadError> {
    measured_collection(id, value).map(|(_, size)| size)
}

fn measured_collection<'a>(id: &Id, value: &'a Collection) -> Result<(Node<'a>, usize), LoadError> {
    observe_collection_measurement(id);
    let node = collection(value).map_err(|error| match error {
        WriteError::Invalid(error) => error,
        _ => LoadError::at(LoadReason::Bounds, fields::join("collections", id.as_str())),
    })?;
    fields::check_tree(&node, 3).map_err(|error| match error {
        WriteError::Invalid(error) => error,
        _ => LoadError::at(LoadReason::Bounds, fields::join("collections", id.as_str())),
    })?;
    let size = fields::node_len(&node);
    if value.invalid.is_none() && size > super::MAX_COLLECTION_BYTES {
        return Err(LoadError::at(
            LoadReason::Size,
            fields::join("collections", id.as_str()),
        ));
    }
    Ok((node, size))
}

#[cfg(not(test))]
const fn observe_collection_measurement(_id: &myxstream_core::values::Id) {}

/// Re-encode and splice only the touched device records. The surrounding
/// canonical document is already admitted and remains byte-for-byte intact.
pub(super) fn patch_device_commit(
    bytes: &[u8],
    before: &DeckState,
    after: &DeckState,
    device_id: &myxstream_core::values::Id,
) -> Result<(Vec<u8>, Option<usize>), WriteError> {
    let measured = after
        .collections
        .get(device_id)
        .map(|value| measured_collection(device_id, value))
        .transpose()
        .map_err(WriteError::Invalid)?;
    let collection_size = measured.as_ref().map(|(_, size)| *size);
    let structural = before.devices.contains_key(device_id)
        != after.devices.contains_key(device_id)
        || before.collections.contains_key(device_id) != after.collections.contains_key(device_id);
    if structural {
        drop(measured);
        return after
            .encode_admitted()
            .map(|encoded| (encoded, collection_size));
    }

    let device_changed = before.devices.get(device_id) != after.devices.get(device_id);
    let collection_changed = before.collections.get(device_id) != after.collections.get(device_id);
    let patched = if collection_changed && !device_changed {
        let (node, _) = measured.ok_or(WriteError::Encoding)?;
        let fragment = node_fragment(&node)?;
        replace_nested_member_and_revision(
            bytes,
            "collections",
            device_id.as_str(),
            &fragment,
            after.revision,
        )?
    } else {
        let mut current = bytes.to_vec();
        if device_changed && let Some(record) = after.devices.get(device_id) {
            let fragment = node_fragment(&device(device_id.as_str(), record)?)?;
            current = replace_nested_member(&current, "devices", device_id.as_str(), &fragment)?;
        }
        if collection_changed && let Some((node, _)) = measured {
            let fragment = node_fragment(&node)?;
            current =
                replace_nested_member(&current, "collections", device_id.as_str(), &fragment)?;
        }
        replace_root_revision(&current, after.revision)?
    };
    if patched.len() > super::DECK_STATE_MAX_BYTES {
        return Err(WriteError::TooLarge);
    }
    Ok((patched, collection_size))
}

fn node_fragment(node: &Node<'_>) -> Result<Vec<u8>, WriteError> {
    let mut bytes = fields::document_bytes_admitted(node, super::DECK_STATE_MAX_BYTES)?;
    if bytes.last() != Some(&b'\n') {
        return Err(WriteError::Encoding);
    }
    bytes.pop();
    Ok(bytes)
}

fn replace_nested_member(
    bytes: &[u8],
    object_key: &str,
    member_key: &str,
    value: &[u8],
) -> Result<Vec<u8>, WriteError> {
    let root = root_members(bytes)?;
    let (_, _, object_start, object_end) = root
        .iter()
        .find(|(key, ..)| key == object_key)
        .ok_or(WriteError::Encoding)?;
    let object = bytes
        .get(*object_start..*object_end)
        .ok_or(WriteError::Encoding)?;
    let nested = root_members(object)?;
    let (_, _, value_start, value_end) = nested
        .iter()
        .find(|(key, ..)| key == member_key)
        .ok_or(WriteError::Encoding)?;
    let start = object_start + value_start;
    let end = object_start + value_end;
    let mut result = Vec::with_capacity(bytes.len() - (end - start) + value.len());
    result.extend_from_slice(bytes.get(..start).ok_or(WriteError::Encoding)?);
    result.extend_from_slice(value);
    result.extend_from_slice(bytes.get(end..).ok_or(WriteError::Encoding)?);
    Ok(result)
}

fn replace_nested_member_and_revision(
    bytes: &[u8],
    object_key: &str,
    member_key: &str,
    value: &[u8],
    revision: Revision,
) -> Result<Vec<u8>, WriteError> {
    let root = root_members(bytes)?;
    let Some((_, _, revision_start, revision_end)) =
        root.iter().find(|(key, ..)| key == "revision")
    else {
        let patched = replace_nested_member(bytes, object_key, member_key, value)?;
        return replace_root_revision(&patched, revision);
    };
    let (_, _, object_start, object_end) = root
        .iter()
        .find(|(key, ..)| key == object_key)
        .ok_or(WriteError::Encoding)?;
    let nested = root_members(
        bytes
            .get(*object_start..*object_end)
            .ok_or(WriteError::Encoding)?,
    )?;
    let (_, _, member_start, member_end) = nested
        .iter()
        .find(|(key, ..)| key == member_key)
        .ok_or(WriteError::Encoding)?;
    let member_start = object_start + member_start;
    let member_end = object_start + member_end;
    let revision_text = revision.get().to_string();
    let mut replacements = [
        (*revision_start, *revision_end, revision_text.as_bytes()),
        (member_start, member_end, value),
    ];
    replacements.sort_by_key(|(start, ..)| *start);
    let mut result = Vec::with_capacity(
        bytes.len()
            - replacements
                .iter()
                .map(|(start, end, _)| end - start)
                .sum::<usize>()
            + replacements
                .iter()
                .map(|(_, _, value)| value.len())
                .sum::<usize>(),
    );
    let mut at = 0;
    for (start, end, replacement) in replacements {
        result.extend_from_slice(bytes.get(at..start).ok_or(WriteError::Encoding)?);
        result.extend_from_slice(replacement);
        at = end;
    }
    result.extend_from_slice(bytes.get(at..).ok_or(WriteError::Encoding)?);
    Ok(result)
}

pub(super) fn replace_root_revision(
    bytes: &[u8],
    revision: Revision,
) -> Result<Vec<u8>, WriteError> {
    let members = root_members(bytes)?;
    if let Some((_, _, value_start, value_end)) = members.iter().find(|(key, ..)| key == "revision")
    {
        let text = revision.get().to_string();
        let mut result = Vec::with_capacity(bytes.len() + text.len());
        result.extend_from_slice(bytes.get(..*value_start).ok_or(WriteError::Encoding)?);
        result.extend_from_slice(text.as_bytes());
        result.extend_from_slice(bytes.get(*value_end..).ok_or(WriteError::Encoding)?);
        return Ok(result);
    }
    let insert = members
        .iter()
        .find(|(key, ..)| key.as_bytes() > b"revision".as_slice())
        .map(|(_, key_start, ..)| *key_start)
        .ok_or(WriteError::Encoding)?;
    let field = format!("\"revision\":{},", revision.get());
    let mut result = Vec::with_capacity(bytes.len() + field.len());
    result.extend_from_slice(bytes.get(..insert).ok_or(WriteError::Encoding)?);
    result.extend_from_slice(field.as_bytes());
    result.extend_from_slice(bytes.get(insert..).ok_or(WriteError::Encoding)?);
    if result.len() > super::DECK_STATE_MAX_BYTES {
        return Err(WriteError::TooLarge);
    }
    Ok(result)
}

fn root_members(bytes: &[u8]) -> Result<Vec<(String, usize, usize, usize)>, WriteError> {
    if bytes.first() != Some(&b'{') {
        return Err(WriteError::Encoding);
    }
    let mut members = Vec::new();
    let mut at = 1;
    loop {
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        if bytes.get(at) == Some(&b'}') {
            return Ok(members);
        }
        let key_start = at;
        let key_end = json_string_end(bytes, key_start)?;
        let key: String =
            serde_json::from_slice(bytes.get(key_start..key_end).ok_or(WriteError::Encoding)?)
                .map_err(|_| WriteError::Encoding)?;
        at = key_end;
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        if bytes.get(at) != Some(&b':') {
            return Err(WriteError::Encoding);
        }
        at += 1;
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        let value_start = at;
        let value_end = json_value_end(bytes, value_start)?;
        members.push((key, key_start, value_start, value_end));
        at = value_end;
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        match bytes.get(at) {
            Some(b',') => at += 1,
            Some(b'}') => return Ok(members),
            _ => return Err(WriteError::Encoding),
        }
    }
}

pub(super) fn key_spelling<'a>(bytes: &'a [u8], key: &str) -> Result<Option<&'a str>, WriteError> {
    let Some((_, start, _, _)) = root_members(bytes)?
        .into_iter()
        .find(|(name, ..)| name == key)
    else {
        return Ok(None);
    };
    let end = json_string_end(bytes, start)?;
    let bytes = bytes.get(start..end).ok_or(WriteError::Encoding)?;
    std::str::from_utf8(bytes)
        .map(Some)
        .map_err(|_| WriteError::Encoding)
}

fn json_string_end(bytes: &[u8], start: usize) -> Result<usize, WriteError> {
    if bytes.get(start) != Some(&b'"') {
        return Err(WriteError::Encoding);
    }
    let mut escaped = false;
    let content = start.checked_add(1).ok_or(WriteError::Encoding)?;
    for (offset, byte) in bytes
        .get(content..)
        .ok_or(WriteError::Encoding)?
        .iter()
        .enumerate()
    {
        if escaped {
            escaped = false;
        } else if *byte == b'\\' {
            escaped = true;
        } else if *byte == b'"' {
            return Ok(start + offset + 2);
        }
    }
    Err(WriteError::Encoding)
}

fn json_value_end(bytes: &[u8], start: usize) -> Result<usize, WriteError> {
    let mut depth = 0_usize;
    let mut string = false;
    let mut escaped = false;
    for (offset, byte) in bytes
        .get(start..)
        .ok_or(WriteError::Encoding)?
        .iter()
        .enumerate()
    {
        if string {
            if escaped {
                escaped = false;
            } else if *byte == b'\\' {
                escaped = true;
            } else if *byte == b'"' {
                string = false;
            }
            continue;
        }
        match byte {
            b'"' => string = true,
            b'{' | b'[' => depth += 1,
            b'}' | b',' if depth == 0 => return Ok(start + offset),
            b'}' | b']' => depth = depth.checked_sub(1).ok_or(WriteError::Encoding)?,
            _ => {}
        }
    }
    Err(WriteError::Encoding)
}

const ROOT_KNOWN: &[&str] = &[
    crate::codec::SCHEMA_VERSION,
    "revision",
    "devices",
    "collections",
    super::recovery::CONTROL_MARKERS,
];

fn device<'a>(id: &'a str, device: &'a Device) -> Result<Node<'a>, WriteError> {
    if let Some(invalid) = &device.invalid {
        return Ok(Node::Retained(invalid.raw()));
    }
    let mut object = Obj::new();
    object.put("id", Node::Str(id));
    object.put("serial", Node::Str(device.serial.as_str()));
    object.put("descriptor_id", Node::Str(device.descriptor_id.as_str()));
    object.put_unless(!device.virtual_device, "virtual", Node::Bool(true));
    object.put_unless(
        device.virtual_generation == Revision::ZERO,
        "virtual_generation",
        Node::Int(device.virtual_generation.get()),
    );
    if let Some(observed) = &device.observed_descriptor {
        object.put("observed_descriptor", observed_descriptor(observed)?);
    }
    object.finish(
        &device.extra,
        &[
            "id",
            "serial",
            "descriptor_id",
            "virtual",
            "virtual_generation",
            "observed_descriptor",
        ],
        "devices",
    )
}

fn observed_descriptor(observed: &ObservedDescriptor) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    object.put("id", observed.id.node());
    object.put("name", observed.name.node());
    object.put("vid", observed.vid.node());
    object.put("pid", observed.pid.node());
    object.put("key_cols", observed.key_cols.node());
    object.put("key_rows", observed.key_rows.node());
    object.put("key_px", observed.key_px.node());
    object.put("dials", observed.dials.node());
    object.put("touch_strip", Node::Bool(observed.touch_strip));
    object.put("is_visual", Node::Bool(observed.is_visual));
    object.put("key_image_format", observed.key_image_format.node());
    object.put(
        "key_flip",
        Node::Array(vec![
            Node::Bool(observed.key_flip_horizontal),
            Node::Bool(observed.key_flip_vertical),
        ]),
    );
    object.put("key_rotation", observed.key_rotation.node());
    if let Some([width, height]) = &observed.touchscreen_size {
        object.put(
            "touchscreen_size",
            Node::Array(vec![width.node(), height.node()]),
        );
    }
    object.finish(
        &observed.extra,
        &[
            "id",
            "name",
            "vid",
            "pid",
            "key_cols",
            "key_rows",
            "key_px",
            "dials",
            "touch_strip",
            "is_visual",
            "key_image_format",
            "key_flip",
            "key_rotation",
            "touchscreen_size",
        ],
        "observed_descriptor",
    )
}

fn named_records<'a>(records: Vec<(&'a str, Option<&'a str>, Node<'a>)>) -> Node<'a> {
    if records.iter().any(|(_, spelling, _)| spelling.is_some()) {
        Node::ObjectWithRawKeys(records)
    } else {
        Node::Object(
            records
                .into_iter()
                .map(|(key, _, value)| (key, value))
                .collect(),
        )
    }
}

fn stored_key<'a>(
    id: &'a myxstream_core::values::Id,
    invalid: Option<&'a super::RetainedRecord>,
) -> &'a str {
    invalid.map_or_else(|| id.as_str(), |record| record.stored_key(id))
}

fn collection_profile_key<'a>(
    collection: &'a Collection,
    id: &'a myxstream_core::values::Id,
) -> Node<'a> {
    Node::Str(stored_key(
        id,
        collection
            .profiles
            .get(id)
            .and_then(|record| record.invalid.as_ref()),
    ))
}

pub(super) fn collection(collection: &Collection) -> Result<Node<'_>, WriteError> {
    collection_node(collection, true)
}

/// Encode a collection for device backup with its repaired profile order.
/// Retained controls and their raw bytes are preserved.
///
/// # Errors
///
/// Returns an encoding or size error when the collection cannot be written.
pub fn archive_collection_bytes(collection: &Collection) -> Result<Vec<u8>, WriteError> {
    fields::document_bytes_admitted(
        &collection_node(collection, false)?,
        super::MAX_COLLECTION_BYTES.saturating_add(1),
    )
}

fn collection_node(collection: &Collection, retain_order: bool) -> Result<Node<'_>, WriteError> {
    if let Some(invalid) = &collection.invalid {
        return Ok(Node::Retained(invalid.raw()));
    }
    let mut object = Obj::new();
    let mut profiles = Vec::with_capacity(collection.profiles.len());
    for (id, record) in &collection.profiles {
        profiles.push((
            stored_key(id, record.invalid.as_ref()),
            record
                .invalid
                .as_ref()
                .and_then(super::RetainedRecord::raw_key),
            profile(id.as_str(), record)?,
        ));
    }
    object.put_unless(profiles.is_empty(), "profiles", named_records(profiles));
    if let Some(record) = &collection.invalid_profile_order
        && retain_order
    {
        object.put("profile_order", Node::Retained(record.raw()));
    } else if !collection
        .profile_order
        .iter()
        .eq(collection.profiles.keys())
    {
        object.put(
            "profile_order",
            Node::Array(
                collection
                    .profile_order
                    .iter()
                    .map(|id| collection_profile_key(collection, id))
                    .collect(),
            ),
        );
    }
    for (key, value) in [
        ("selected_profile_id", &collection.selected_profile_id),
        ("live_profile_id", &collection.live_profile_id),
        ("live_page_id", &collection.live_page_id),
    ] {
        if let Some(id) = value {
            object.put(
                key,
                if key == "live_page_id" {
                    id.node()
                } else {
                    collection_profile_key(collection, id)
                },
            );
        }
    }
    let context = context(&collection.context)?;
    object.put_unless(is_empty_object(&context), "context", context);
    object.put_unless(
        !collection.infobar_filled,
        "infobar_filled",
        Node::Bool(true),
    );
    object.finish(
        &collection.extra,
        &[
            "profiles",
            "profile_order",
            "selected_profile_id",
            "live_profile_id",
            "live_page_id",
            "context",
            "infobar_filled",
        ],
        "collections",
    )
}

fn is_empty_object(node: &Node<'_>) -> bool {
    matches!(node, Node::Object(members) if members.is_empty())
}

fn context(context: &Context) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    object.put_unless(!context.enabled, "enabled", Node::Bool(true));
    if let Some(invalid) = &context.invalid_default {
        object.put("default_profile_id", Node::Retained(invalid.raw()));
    } else if let Some(id) = &context.default_profile_id {
        object.put("default_profile_id", id.node());
    }
    let rules = context
        .rules
        .iter()
        .map(rule)
        .collect::<Result<Vec<_>, _>>()?;
    object.put_unless(rules.is_empty(), "rules", Node::Array(rules));
    object.finish(
        &context.extra,
        &["enabled", "default_profile_id", "rules"],
        "context",
    )
}

fn rule(rule: &Rule) -> Result<Node<'_>, WriteError> {
    if let Some(invalid) = &rule.invalid {
        return Ok(Node::Retained(invalid.raw()));
    }
    let mut object = Obj::new();
    object.put("id", rule.id.node());
    object.put("name", rule.name.node());
    object.put("application_class", rule.application_class.node());
    object.put("profile_id", rule.profile_id.node());
    object.put_unless(rule.enabled, "enabled", Node::Bool(false));
    object.put_unless(rule.priority.get() == 0, "priority", rule.priority.node());
    if let Some(workspace) = &rule.workspace {
        object.put("workspace", workspace.node());
    }
    object.finish(
        &rule.extra,
        &[
            "id",
            "name",
            "application_class",
            "profile_id",
            "enabled",
            "priority",
            "workspace",
        ],
        "rules",
    )
}

fn profile<'a>(id: &'a str, profile: &'a Profile) -> Result<Node<'a>, WriteError> {
    if let Some(invalid) = &profile.invalid {
        return Ok(Node::Retained(invalid.raw()));
    }
    let mut object = Obj::new();
    object.put("id", Node::Str(id));
    object.put("name", profile.name.node());
    object.put_unless(
        profile.revision == Revision::ZERO,
        "revision",
        profile.revision.node(),
    );
    object.put("layout", Node::Lazy(&profile.layout, false));
    if let Some(bundle) = &profile.bundle_source {
        object.put("bundle_source", bundle_source(bundle)?);
    }
    object.finish(
        &profile.extra,
        &["id", "name", "revision", "layout", "bundle_source"],
        "profiles",
    )
}

fn bundle_source(bundle: &BundleSource) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    object.put("installation_id", bundle.installation_id.node());
    object.put("profile_name", bundle.profile_name.node());
    object.put("device_type", bundle.device_type.node());
    object.put("archive_sha256", bundle.archive_sha256.node());
    object.put_unless(bundle.readonly, "readonly", Node::Bool(false));
    object.finish(
        &bundle.extra,
        &[
            "installation_id",
            "profile_name",
            "device_type",
            "archive_sha256",
            "readonly",
        ],
        "bundle_source",
    )
}

fn layout(layout: &Layout) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    let pages = layout
        .pages
        .iter()
        .map(|page| Node::Lazy(page, false))
        .collect();
    object.put("pages", Node::Array(pages));
    let unplaced = layout
        .unplaced
        .iter()
        .map(unplaced)
        .collect::<Result<Vec<_>, _>>()?;
    object.put_unless(unplaced.is_empty(), "unplaced", Node::Array(unplaced));
    object.finish(&layout.extra, &["pages", "unplaced"], "layout")
}

fn page(page: &Page) -> Result<Node<'_>, WriteError> {
    if let Some(invalid) = &page.invalid {
        return Ok(Node::Retained(invalid.raw()));
    }
    let mut object = Obj::new();
    object.put("id", page.id.node());
    if let Some(name) = &page.name {
        object.put("name", name.node());
    }
    object.put("keys", slots(&page.keys));
    object.put("dials", slots(&page.dials));
    if let Some(control) = &page.infobar {
        object.put("infobar", Node::Lazy(&**control, false));
    }
    let appearance = appearance(&page.appearance)?;
    object.put_unless(is_empty_object(&appearance), "appearance", appearance);
    object.finish(
        &page.extra,
        &["id", "name", "keys", "dials", "infobar", "appearance"],
        "pages",
    )
}

fn slots(slots: &[Option<Box<Control>>]) -> Node<'_> {
    Node::Array(
        slots
            .iter()
            .map(|slot| match slot {
                None => Node::null(),
                Some(control) => Node::Lazy(&**control, false),
            })
            .collect(),
    )
}

// The records built lazily: a layout, a page and a control are each built
// only while they are written, so a document is never held as one tree.
// What stays materialised at once is bounded
// by the counts: one layout's unplaced rows (≤ 4096 small objects), one
// page's slot list and one control's own members (`super::ENCODE_HEADROOM`).
impl Lazy for Layout {
    fn build(&self, _: bool) -> Result<Node<'_>, WriteError> {
        layout(self)
    }
}

impl Lazy for Page {
    fn build(&self, _: bool) -> Result<Node<'_>, WriteError> {
        page(self)
    }
}

impl Lazy for Control {
    fn build(&self, explicit: bool) -> Result<Node<'_>, WriteError> {
        control(self, explicit)
    }
}

fn appearance(appearance: &Appearance) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    if let Some(keys) = &appearance.keys {
        object.put("keys", background(keys)?);
    }
    if let Some(strip) = &appearance.touch_strip {
        object.put("touch_strip", background(strip)?);
    }
    object.finish(&appearance.extra, &["keys", "touch_strip"], "appearance")
}

fn background(background: &Background) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    if let Some(source) = &background.source_id {
        object.put("source_id", source.node());
    }
    if let Some(asset) = &background.asset {
        object.put("asset", asset.node());
    }
    object.put_unless(background.fit == Fit::Fill, "fit", background.fit.node());
    object.put_unless(
        background.background == ColorOrTheme::Hex(black()),
        "background",
        background.background.node(),
    );
    object.finish(
        &background.extra,
        &["source_id", "asset", "fit", "background"],
        "background",
    )
}

fn unplaced(row: &Unplaced) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    object.put("page_id", row.page_id.node());
    object.put("kind", row.kind.node());
    object.put("index", row.index.node());
    object.put("reason", row.reason.node());
    object.put("control", Node::Lazy(&row.control, false));
    object.finish(
        &row.extra,
        &["page_id", "kind", "index", "reason", "control"],
        "unplaced",
    )
}

const CONTROL_KNOWN: &[&str] = &[
    "id",
    "action",
    "controller",
    "settings",
    "resources",
    "states",
    "initial_state",
    "children",
    "gestures",
    "dial_bank",
    "container",
];

pub(super) fn control(control: &Control, explicit: bool) -> Result<Node<'_>, WriteError> {
    if !explicit && let Some(invalid) = &control.invalid {
        return Ok(Node::Retained(invalid.raw()));
    }
    let mut object = Obj::new();
    object.put("id", control.id.node());
    object.put("action", action(&control.action)?);
    object.put("controller", control.controller.node());
    object.put_unless(
        !explicit && control.settings.is_empty(),
        "settings",
        control.settings.node(),
    );
    object.put_unless(
        control.resources.is_empty(),
        "resources",
        control.resources.node(),
    );
    let default_states = control.states.len() == 1
        && control
            .states
            .first()
            .is_some_and(|state| *state == State::default());
    let states = control
        .states
        .iter()
        .map(|state| self::state(state, explicit))
        .collect::<Result<Vec<_>, _>>()?;
    object.put_unless(!explicit && default_states, "states", Node::Array(states));
    object.put_unless(
        !explicit && control.initial_state == StateIndex::ZERO,
        "initial_state",
        control.initial_state.node(),
    );
    let children: Vec<Node<'_>> = control
        .children
        .iter()
        .map(|child| Node::Lazy(child, explicit))
        .collect();
    object.put_unless(
        !explicit && children.is_empty(),
        "children",
        Node::Array(children),
    );
    object.put_unless(
        !explicit && control.gestures.is_empty(),
        "gestures",
        gestures(&control.gestures, explicit)?,
    );
    if let Some(bank) = &control.dial_bank {
        object.put("dial_bank", dial_bank(bank, explicit)?);
    }
    if let Some(container) = control.container.as_ref().filter(|data| !data.is_empty()) {
        object.put("container", self::container(container)?);
    }
    object.finish(&control.extra, CONTROL_KNOWN, "control")
}

fn action(action: &ActionRef) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    object.put("plugin", action.plugin.node());
    object.put("uuid", action.uuid.node());
    object.finish(&action.extra, &["plugin", "uuid"], "action")
}

fn state(state: &State, explicit: bool) -> Result<Node<'_>, WriteError> {
    let defaults = State::default();
    let mut object = Obj::new();
    object.put_unless(
        !explicit && state.title == defaults.title,
        "title",
        state.title.node(),
    );
    object.put_unless(
        !explicit && state.text == defaults.text,
        "text",
        state.text.node(),
    );
    for (key, value, default) in [
        ("show_title", state.show_title, defaults.show_title),
        ("show_image", state.show_image, defaults.show_image),
        ("show_readout", state.show_readout, defaults.show_readout),
        ("bold", state.bold, defaults.bold),
        ("italic", state.italic, defaults.italic),
        (
            "inherit_background",
            state.inherit_background,
            defaults.inherit_background,
        ),
    ] {
        object.put_unless(!explicit && value == default, key, Node::Bool(value));
    }
    object.put_unless(
        !explicit && state.colour == ColorOrTheme::Theme,
        "colour",
        state.colour.node(),
    );
    object.put_unless(
        !explicit && state.background_colour == defaults.background_colour,
        "background_colour",
        state.background_colour.node(),
    );
    object.put_unless(
        !explicit && state.font_family == defaults.font_family,
        "font_family",
        state.font_family.node(),
    );
    object.put_unless(
        !explicit && state.font_size == defaults.font_size,
        "font_size",
        state.font_size.node(),
    );
    object.put_unless(
        !explicit && state.alignment == defaults.alignment,
        "alignment",
        state.alignment.node(),
    );
    object.put_unless(
        !explicit && state.image == defaults.image,
        "image",
        Node::Str(state.image.as_str()),
    );
    object.put_unless(
        !explicit && state.image_scale == defaults.image_scale,
        "image_scale",
        state.image_scale.node(),
    );
    object.put_unless(
        !explicit && state.image_offset_x == defaults.image_offset_x,
        "image_offset_x",
        state.image_offset_x.node(),
    );
    object.put_unless(
        !explicit && state.image_offset_y == defaults.image_offset_y,
        "image_offset_y",
        state.image_offset_y.node(),
    );
    object.finish(
        &state.extra,
        &[
            "title",
            "text",
            "show_title",
            "show_image",
            "show_readout",
            "colour",
            "background_colour",
            "font_family",
            "font_size",
            "bold",
            "italic",
            "underline",
            "inherit_background",
            "alignment",
            "image",
            "image_scale",
            "image_offset_x",
            "image_offset_y",
        ],
        "states",
    )
}

fn gestures(gestures: &Gestures, explicit: bool) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    if let Some(double) = &gestures.double_press {
        object.put("double_press", gesture(double, explicit)?);
    }
    if let Some(hold) = &gestures.hold {
        object.put("hold", gesture(hold, explicit)?);
    }
    object.finish(&gestures.extra, &["double_press", "hold"], "gestures")
}

fn gesture(gesture: &Gesture, explicit: bool) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    match &gesture.kind {
        GestureKind::Choice { choice, settings } => {
            object.put("kind", Node::Str("choice"));
            object.put("choice", choice.node());
            object.put_unless(
                !explicit && settings.is_empty(),
                "settings",
                settings.node(),
            );
        }
        GestureKind::Action { control } => {
            object.put("kind", Node::Str("action"));
            object.put("control", Node::Lazy(&**control, explicit));
        }
    }
    object.finish(
        &gesture.extra,
        &["kind", "choice", "settings", "control"],
        "gesture",
    )
}

fn dial_bank(bank: &DialBank, explicit: bool) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    let members = bank
        .members
        .iter()
        .map(|member| Node::Lazy(member, explicit))
        .collect();
    object.put("members", Node::Array(members));
    object.put_unless(
        !explicit && bank.selected == StateIndex::ZERO,
        "selected",
        bank.selected.node(),
    );
    object.finish(&bank.extra, &["members", "selected"], "dial_bank")
}

/// The stored `container`: absent members stay absent.
fn container(data: &ContainerData) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    if let Some(delays) = &data.delays {
        let mut inner = Obj::new();
        inner.put(
            "press_release_ms",
            Node::Int(i64::from(delays.press_release_ms.get())),
        );
        inner.put("after_ms", Node::Int(i64::from(delays.after_ms.get())));
        object.put(
            "delays",
            inner.finish(&delays.extra, &["press_release_ms", "after_ms"], "delays")?,
        );
    }
    if let Some(list) = data.list {
        object.put(
            "list",
            Node::Int(match list {
                SwitchList::First => 0,
                SwitchList::Second => 1,
            }),
        );
    }
    if let Some(slot) = data.slot {
        object.put("slot", Node::Str(super::decode::slot_name(slot)));
    }
    if let Some(state) = data.state {
        object.put("state", Node::Int(i64::from(u8::from(state))));
    }
    object.finish(
        &data.extra,
        &["delays", "list", "slot", "state"],
        "container",
    )
}

#[cfg(test)]
mod impl_tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
use fixture_tests::observe_collection_measurement;
#[cfg(test)]
pub(super) use fixture_tests::take_collection_measurements;
