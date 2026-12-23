//! Archive encoding, admission, assets, and control inspection.

use super::{
    ARCHIVE_MEMBER_PARSE_BUDGET, ActionContract, Arc, ArchiveFormat, Asset, BACKUP_KIND, BTreeMap,
    BTreeSet, Catalog, Control, Cursor, DeckError, DeckState, Deserialize, DeviceId,
    DeviceManifest, DeviceSettingsDocument, Digest, ExternalText, FileCheck, FlatArchive,
    FlatError, FlatLimits, Id, MAX_ARCHIVE_BYTES, MAX_BLOB_BYTES, MAX_EXPANDED_BYTES,
    MAX_JSON_BYTES, MAX_MANIFEST_MEMBERS, MAX_MEMBERS, Member, PROFILE_KIND, ParsedDevice,
    ParsedProfile, Path, PathBuf, Profile, ProfileManifest, SYNTHETIC_DEVICE, Serialize, Snapshot,
    Timestamp, Value, View, WireChecks, admit_flat, backup_configuration_error, backup_summary,
    json, parse_member, pointer, profile_layout_error, profile_summary_with_name,
    validate_archive_collection, validate_restore_id_lengths, write_flat,
};

const SYNTHETIC_DEVICE_SERIAL: &str = "00000000-0000-0000-0000-000000000000";

pub(super) fn profile_export_value(
    snapshot: &Snapshot,
    device_id: &Id,
    profile_id: &Id,
    source: View,
    actions: &dyn ActionContract,
) -> Result<(Value, String, Profile), DeckError> {
    let state = snapshot.catalog.state();
    let device = state
        .devices
        .get(device_id)
        // clone: the error owns the rejected identity beyond this snapshot borrow.
        .ok_or_else(|| DeckError::UnknownDeck(DeviceId::new(device_id.clone())))?;
    let mut typed = selected_profile(snapshot, device_id, profile_id, source)?;
    if typed.invalid.is_some() {
        return Ok((Value::Null, device.descriptor_id.as_str().to_owned(), typed));
    }
    typed.bundle_source = None;

    let mut edited = state.clone(); // clone: validation uses an isolated export candidate.
    let target = Arc::make_mut(
        edited
            .collections
            .get_mut(device_id)
            .ok_or(DeckError::NotPrepared)?,
    );
    target.profiles.insert(
        profile_id.clone(), // clone: candidate map and extraction path share the profile identity.
        typed.clone(),      // clone: the typed profile is also retained for summary calculation.
    );
    validate_archive_collection(target, actions).map_err(profile_layout_error)?;
    let checks = WireChecks::new(
        |site: &myxstream_deck_model::codec::deck_state::ControlSite<'_>, control: &Control| {
            actions.accepts(site, control)
        },
    );
    let bytes = match snapshot
        .catalog
        .prepare_device_commit(
            snapshot.catalog.revision().get(),
            device_id,
            edited,
            &checks,
        )
        .map_err(|_| DeckError::FileContent(FileCheck::ProfileLayout))?
    {
        myxstream_deck_model::codec::deck_state::Prepared::Unchanged => snapshot
            .catalog
            .encode_shared()
            .map_err(|_| DeckError::FileContent(FileCheck::ProfileLayout))?,
        myxstream_deck_model::codec::deck_state::Prepared::Changed { bytes, .. } => bytes,
    };
    let root: Value = parse_member(&bytes, ARCHIVE_MEMBER_PARSE_BUDGET)
        .map_err(|_| DeckError::FileContent(FileCheck::ProfileLayout))?;
    let mut value = root
        .pointer(&format!(
            "/collections/{}/profiles/{}",
            pointer(device_id.as_str()),
            pointer(profile_id.as_str())
        ))
        .cloned()
        .ok_or(DeckError::FileContent(FileCheck::ProfileLayout))?;
    value
        .as_object_mut()
        .ok_or(DeckError::FileContent(FileCheck::ProfileLayout))?
        .remove("bundle_source");
    project_profile_archive(&mut value, Some(device_id.as_str()), profile_id.as_str());
    Ok((value, device.descriptor_id.as_str().to_owned(), typed))
}

fn project_profile_archive(profile: &mut Value, device: Option<&str>, id: &str) {
    use myxstream_actions_builtin::manifests::policy::project_profile_archive;

    if let Some(pages) = profile
        .pointer_mut("/layout/pages")
        .and_then(Value::as_array_mut)
    {
        for page in pages {
            for slot in ["keys", "dials"] {
                if let Some(controls) = page.get_mut(slot).and_then(Value::as_array_mut) {
                    for control in controls {
                        project_profile_archive(control, device, id);
                    }
                }
            }
            if let Some(control) = page.get_mut("infobar") {
                project_profile_archive(control, device, id);
            }
        }
    }
    if let Some(rows) = profile
        .pointer_mut("/layout/unplaced")
        .and_then(Value::as_array_mut)
    {
        for row in rows {
            if let Some(control) = row.get_mut("control") {
                project_profile_archive(control, device, id);
            }
        }
    }
}

pub(super) fn selected_profile(
    snapshot: &Snapshot,
    device_id: &Id,
    profile_id: &Id,
    source: View,
) -> Result<Profile, DeckError> {
    let collection = snapshot
        .catalog
        .state()
        .collections
        .get(device_id)
        .ok_or(DeckError::NotPrepared)?;
    let mut profile = collection
        .profiles
        .get(profile_id)
        .cloned()
        // clone: the refusal owns the requested identity beyond the snapshot borrow.
        .ok_or_else(|| DeckError::UnknownProfile(profile_id.clone()))?;
    if source == View::Draft
        && let Some(draft) = snapshot
            .sessions
            .get(device_id)
            .and_then(|profiles| profiles.get(profile_id))
            .and_then(|session| session.draft.as_ref())
    {
        profile.layout = draft.clone(); // clone: export must not consume the editing session's draft.
    }
    Ok(profile)
}

pub(super) fn catalog_envelope(catalog: &Catalog, device_id: &Id) -> Result<Vec<u8>, DeckError> {
    use serde_json::value::RawValue;
    #[derive(Deserialize)]
    struct Root<'a> {
        #[serde(borrow, default)]
        devices: BTreeMap<String, &'a RawValue>,
        #[serde(borrow, default)]
        collections: BTreeMap<String, &'a RawValue>,
    }
    #[derive(Serialize)]
    struct Envelope<'a> {
        collection: &'a RawValue,
        device: &'a RawValue,
        #[serde(skip_serializing_if = "Option::is_none")]
        retained_controls: Option<serde_json::Map<String, Value>>,
        schema_version: u32,
    }
    let bytes = catalog
        .encode()
        .map_err(|_| DeckError::FileContent(FileCheck::BackupConfiguration))?;
    let root: Root<'_> = serde_json::from_slice(&bytes)
        .map_err(|_| DeckError::FileContent(FileCheck::BackupConfiguration))?;
    let error = || DeckError::FileContent(FileCheck::BackupConfiguration);
    let device = root.devices.get(device_id.as_str()).ok_or_else(error)?;
    let empty: &RawValue = serde_json::from_str("{}").map_err(|_| error())?;
    let repaired;
    let collection = if let Some(collection) = catalog.state().collections.get(device_id)
        && collection.invalid_profile_order.is_some()
    {
        repaired = myxstream_deck_model::codec::deck_state::archive_collection_bytes(collection)
            .map_err(|_| error())?;
        serde_json::from_slice(&repaired).map_err(|_| error())?
    } else {
        root.collections
            .get(device_id.as_str())
            .copied()
            .unwrap_or(empty)
    };
    let prefix = format!("collections.{}.", device_id.as_str());
    let mut markers =
        myxstream_deck_model::codec::deck_state::retained_control_markers(catalog.state(), true);
    markers.retain(|path, _| path.starts_with(&prefix));
    let retained_controls = (!markers.is_empty()).then_some(markers);
    let mut bytes = serde_json::to_vec(&Envelope {
        collection,
        device,
        retained_controls,
        schema_version: 1,
    })
    .map_err(|_| error())?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(super) async fn read_profile_worker(
    path: PathBuf,
    actions: Arc<dyn ActionContract>,
) -> Result<ParsedProfile, DeckError> {
    tokio::task::spawn_blocking(move || {
        let bytes = crate::assets::read_regular(&path, MAX_ARCHIVE_BYTES)?;
        parse_profile(&bytes, actions.as_ref())
    })
    .await
    .map_err(|_| DeckError::Internal("profile archive worker failed"))?
}

pub(super) async fn read_device_worker(
    path: PathBuf,
    actions: Arc<dyn ActionContract>,
) -> Result<ParsedDevice, DeckError> {
    tokio::task::spawn_blocking(move || read_device(&path, actions.as_ref()))
        .await
        .map_err(|_| DeckError::Internal("device archive worker failed"))?
}

pub(super) fn read_device(
    path: &Path,
    actions: &dyn ActionContract,
) -> Result<ParsedDevice, DeckError> {
    let bytes = crate::assets::read_regular(path, MAX_ARCHIVE_BYTES)?;
    parse_device(&bytes, actions)
}

#[expect(
    clippy::too_many_lines,
    reason = "archive admission keeps manifest, member, and asset checks in their required order"
)]
pub(super) fn parse_profile(
    bytes: &[u8],
    actions: &dyn ActionContract,
) -> Result<ParsedProfile, DeckError> {
    let mut archive = admit_archive(bytes)?;
    let manifest_bytes = archive
        .files
        .remove("manifest.json")
        .ok_or(DeckError::FileContent(FileCheck::ProfileManifest))?;
    let manifest: ProfileManifest = parse_json(&manifest_bytes, FileCheck::ProfileManifest)?;
    validate_manifest(
        manifest.schema_version,
        &manifest.kind,
        PROFILE_KIND,
        &manifest.created_at,
        &manifest.descriptor_id,
        &manifest.members,
        &archive,
        FileCheck::ProfileKind,
        FileCheck::ProfileManifest,
    )?;
    let descriptor =
        myxstream_deck_model::codec::deck_state::DescriptorId::new(manifest.descriptor_id)
            .filter(|id| id.registry().is_some() || id.virtual_grid().is_some())
            .ok_or(DeckError::FileContent(FileCheck::ProfileManifest))?;
    let profile_bytes = archive
        .files
        .remove("profile.json")
        .ok_or(DeckError::FileContent(FileCheck::ProfileManifest))?;
    let mut profile_value = parse_member(&profile_bytes, ARCHIVE_MEMBER_PARSE_BUDGET)
        .map_err(|_| DeckError::FileContent(FileCheck::ProfileLayout))?;
    let profile_object = profile_value
        .as_object()
        .ok_or(DeckError::FileContent(FileCheck::ProfileLayout))?;
    if profile_object.contains_key("bundle_source") {
        return Err(DeckError::FileContent(FileCheck::ProfileLayout));
    }
    let retains_controls = profile_object.contains_key("retained_controls");
    let profile_id = profile_object
        .get("id")
        .and_then(Value::as_str)
        .and_then(|id| Id::new(id).ok())
        .ok_or(DeckError::FileContent(FileCheck::ProfileLayout))?;
    let name = profile_object
        .get("name")
        .and_then(Value::as_str)
        .and_then(|name| ExternalText::<256>::new(name).ok())
        .ok_or(DeckError::FileContent(FileCheck::ProfileLayout))?;
    project_profile_archive(&mut profile_value, None, profile_id.as_str());
    let synthetic = json!({
        "schema_version": 1,
        "devices": {SYNTHETIC_DEVICE: {
            "id": SYNTHETIC_DEVICE,
            "serial": SYNTHETIC_DEVICE_SERIAL,
            "descriptor_id": descriptor.as_str(),
            "virtual": descriptor.virtual_grid().is_some()
        }},
        "collections": {SYNTHETIC_DEVICE: {
            "profiles": {profile_id.as_str(): profile_value},
            "profile_order": [profile_id.as_str()]
        }}
    });
    let catalog = if retains_controls {
        admit_retained_profile(&profile_bytes, &profile_id, &descriptor)?
    } else {
        admit_catalog(&synthetic, actions, FileCheck::ProfileLayout)?
    };
    let synthetic_device = Id::new(SYNTHETIC_DEVICE)
        .map_err(|_| DeckError::Internal("synthetic archive device id is invalid"))?;
    let collection = catalog
        .state()
        .collections
        .get(&synthetic_device)
        .ok_or(DeckError::FileContent(FileCheck::ProfileLayout))?;
    validate_archive_collection(collection, actions).map_err(profile_layout_error)?;
    let profile = collection
        .profiles
        .get(&profile_id)
        .cloned()
        .ok_or(DeckError::FileContent(FileCheck::ProfileLayout))?;
    let references = asset_references(&synthetic)
        .map_err(|_| DeckError::FileContent(FileCheck::ProfileResources))?;
    let assets = take_assets(&mut archive, &references, FileCheck::ProfileResources)?;
    if !archive.files.is_empty() {
        return Err(DeckError::FileContent(FileCheck::ProfileManifest));
    }
    let unsupported = unsupported_count(&profile.layout, actions);
    let mut summary = profile_summary_with_name(
        name,
        &profile,
        ArchiveFormat::Native,
        None,
        unsupported,
        references.len(),
        bytes,
    )?;
    let (setup_controls, needs_setup) = profile_setup_controls(&profile);
    if needs_setup != 0 {
        summary.needs_setup_count = Some(super::summary::count(needs_setup)?);
    }
    Ok(ParsedProfile {
        profile_id,
        profile,
        setup_controls,
        summary,
        assets,
    })
}

fn admit_retained_profile(
    profile: &[u8],
    id: &Id,
    descriptor: &myxstream_deck_model::codec::deck_state::DescriptorId,
) -> Result<Catalog, DeckError> {
    use serde_json::value::RawValue;
    let error = || DeckError::FileContent(FileCheck::ProfileLayout);
    let mut profile: BTreeMap<String, &RawValue> =
        serde_json::from_slice(profile).map_err(|_| error())?;
    let markers: BTreeMap<String, &RawValue> = profile
        .remove("retained_controls")
        .map(|value| serde_json::from_str(value.get()))
        .transpose()
        .map_err(|_| error())?
        .unwrap_or_default();
    let prefix = format!("collections.{SYNTHETIC_DEVICE}.profiles.{}", id.as_str());
    let markers: BTreeMap<_, _> = markers
        .into_iter()
        .map(|(path, value)| (format!("{prefix}.{path}"), value))
        .collect();
    let profile = serde_json::to_string(&profile).map_err(|_| error())?;
    let markers = serde_json::to_string(&markers).map_err(|_| error())?;
    let descriptor_value = serde_json::to_string(descriptor.as_str()).map_err(|_| error())?;
    let virtual_device = descriptor.virtual_grid().is_some();
    let id = id.as_str();
    let document = format!(
        r#"{{"schema_version":1,"devices":{{"{SYNTHETIC_DEVICE}":{{"id":"{SYNTHETIC_DEVICE}","serial":"{SYNTHETIC_DEVICE_SERIAL}","descriptor_id":{descriptor_value},"virtual":{virtual_device}}}}},"collections":{{"{SYNTHETIC_DEVICE}":{{"profiles":{{"{id}":{profile}}}}}}},"retained_controls":{markers}}}"#
    );
    admit_marked_catalog(&document, &markers, None, FileCheck::ProfileLayout)
}

fn profile_setup_controls(profile: &Profile) -> (Vec<Id>, usize) {
    use myxstream_actions_builtin::manifests::policy::switch_profile_needs_setup;

    fn visit(control: &Control, found: &mut Vec<Id>, total: &mut usize) {
        if switch_profile_needs_setup(control) {
            *total += 1;
            if found.len() < 500 {
                found.push(control.id.clone()); // clone: the import plan owns its archived control identities.
            }
        }
        for child in crate::engine::actions::nested_controls(control) {
            visit(child, found, total);
        }
    }

    let mut found = Vec::new();
    let mut total = 0;
    for (_, control) in crate::wire::layout_controls(&profile.layout) {
        visit(control, &mut found, &mut total);
    }
    (found, total)
}

/// Admit a profile projected from an external bundled-profile archive
/// through the ordinary catalogue codec, provider policy and control-budget wire
/// checks. The caller supplies fresh-width placeholder ids; the engine
/// replaces them in its mutation slot before the final commit check.
pub(crate) fn admit_bundled_profile_value(
    profile_value: &Value,
    descriptor_id: &str,
    actions: &dyn ActionContract,
) -> Result<Profile, DeckError> {
    let profile_id = profile_value
        .get("id")
        .and_then(Value::as_str)
        .and_then(|id| Id::new(id).ok())
        .ok_or(DeckError::FileContent(FileCheck::ProfileLayout))?;
    let synthetic = json!({
        "schema_version": 1,
        "devices": {SYNTHETIC_DEVICE: {
            "id": SYNTHETIC_DEVICE,
            "serial": "archive",
            "descriptor_id": descriptor_id
        }},
        "collections": {SYNTHETIC_DEVICE: {
            "profiles": {profile_id.as_str(): profile_value},
            "profile_order": [profile_id.as_str()]
        }}
    });
    let catalog = admit_catalog(&synthetic, actions, FileCheck::ProfileLayout)?;
    let synthetic_device = Id::new(SYNTHETIC_DEVICE)
        .map_err(|_| DeckError::Internal("synthetic archive device id is invalid"))?;
    let collection = catalog
        .state()
        .collections
        .get(&synthetic_device)
        .ok_or(DeckError::FileContent(FileCheck::ProfileLayout))?;
    validate_archive_collection(collection, actions).map_err(profile_layout_error)?;
    collection
        .profiles
        .get(&profile_id)
        .cloned()
        .ok_or(DeckError::FileContent(FileCheck::ProfileLayout))
}

pub(super) fn parse_device(
    bytes: &[u8],
    actions: &dyn ActionContract,
) -> Result<ParsedDevice, DeckError> {
    let mut archive = admit_archive(bytes)?;
    let manifest_bytes = archive
        .files
        .remove("manifest.json")
        .ok_or(DeckError::FileContent(FileCheck::BackupManifest))?;
    let manifest: DeviceManifest = parse_json(&manifest_bytes, FileCheck::BackupManifest)?;
    validate_manifest(
        manifest.schema_version,
        &manifest.kind,
        BACKUP_KIND,
        &manifest.created_at,
        &manifest.descriptor_id,
        &manifest.members,
        &archive,
        FileCheck::BackupKind,
        FileCheck::BackupManifest,
    )?;
    let catalog_bytes = archive
        .files
        .remove("catalog.json")
        .ok_or(DeckError::FileContent(FileCheck::BackupContents))?;
    let envelope = parse_member(&catalog_bytes, ARCHIVE_MEMBER_PARSE_BUDGET)
        .map_err(|_| DeckError::FileContent(FileCheck::BackupConfiguration))?;
    let object = envelope
        .as_object()
        .ok_or(DeckError::FileContent(FileCheck::BackupConfiguration))?;
    if object.get("schema_version").and_then(Value::as_u64) != Some(1) {
        return Err(DeckError::FileContent(FileCheck::BackupConfiguration));
    }
    let device_value = object
        .get("device")
        .cloned()
        .ok_or(DeckError::FileContent(FileCheck::BackupConfiguration))?;
    let collection_value = object
        .get("collection")
        .cloned()
        .ok_or(DeckError::FileContent(FileCheck::BackupConfiguration))?;
    let synthetic = json!({
        "schema_version": 1,
        "devices": {manifest.source_device_id.as_str(): device_value},
        "collections": {manifest.source_device_id.as_str(): collection_value}
    });
    let catalog = admit_device_catalog(
        &catalog_bytes,
        &synthetic,
        &manifest.source_device_id,
        actions,
    )?;
    let source = catalog
        .state()
        .devices
        .get(&manifest.source_device_id)
        .cloned()
        .ok_or(DeckError::FileContent(FileCheck::BackupConfiguration))?;
    if source.descriptor_id.as_str() != manifest.descriptor_id {
        return Err(DeckError::FileContent(FileCheck::BackupManifest));
    }
    let collection = catalog
        .state()
        .collections
        .get(&manifest.source_device_id)
        // clone: restore owns an admitted collection after the synthetic catalogue is dropped.
        .map(|value| value.as_ref().clone())
        .ok_or(DeckError::FileContent(FileCheck::BackupConfiguration))?;
    validate_restore_id_lengths(&collection)?;
    validate_archive_collection(&collection, actions).map_err(backup_configuration_error)?;
    let settings_bytes = archive
        .files
        .remove("device.toml")
        .ok_or(DeckError::FileContent(FileCheck::BackupContents))?;
    let settings = DeviceSettingsDocument::parse(&settings_bytes, &manifest.source_device_id)
        .map_err(|_| DeckError::FileContent(FileCheck::BackupConfiguration))?;
    let mut references = asset_references(&synthetic)
        .map_err(|_| DeckError::FileContent(FileCheck::BackupResources))?;
    references.extend(
        device_settings_assets(settings.settings())
            .map_err(|_| DeckError::FileContent(FileCheck::BackupResources))?,
    );
    let assets = take_assets(&mut archive, &references, FileCheck::BackupResources)?;
    let plugin_settings = super::plugin_settings::admit(&mut archive.files, &collection)?;
    if !archive.files.is_empty() {
        return Err(DeckError::FileContent(FileCheck::BackupContents));
    }
    let summary = backup_summary(
        &source,
        &settings,
        Some(&collection),
        references.len(),
        bytes,
        super::plugin_settings::ids(plugin_settings.keys().cloned().collect())?,
    )?;
    Ok(ParsedDevice {
        source,
        collection,
        settings,
        summary,
        assets,
        archive_sha256: Digest::of(bytes),
        plugin_settings,
    })
}

fn admit_device_catalog(
    bytes: &[u8],
    synthetic: &Value,
    id: &Id,
    actions: &dyn ActionContract,
) -> Result<Catalog, DeckError> {
    let check = FileCheck::BackupConfiguration;
    let raw: BTreeMap<String, &serde_json::value::RawValue> =
        serde_json::from_slice(bytes).map_err(|_| DeckError::FileContent(check))?;
    let Some(markers) = raw.get("retained_controls") else {
        return admit_catalog(synthetic, actions, check);
    };
    let device = raw.get("device").ok_or(DeckError::FileContent(check))?;
    let collection = raw.get("collection").ok_or(DeckError::FileContent(check))?;
    let device_id = id.as_str();
    let stored = format!(
        r#"{{"schema_version":1,"devices":{{"{device_id}":{}}},"collections":{{"{device_id}":{}}},"retained_controls":{}}}"#,
        device.get(),
        collection.get(),
        markers.get()
    );
    admit_marked_catalog(&stored, markers.get(), Some(id), check)
}

/// A repair archive must declare every control that will remain invalid.
/// An undeclared failure still refuses archive admission.
fn admit_marked_catalog(
    stored: &str,
    markers: &str,
    source_device: Option<&Id>,
    check: FileCheck,
) -> Result<Catalog, DeckError> {
    use myxstream_deck_model::codec::deck_state::{
        retained_control_markers, retention_markers_match,
    };

    let invalid = |_| DeckError::FileContent(check);
    let expected: serde_json::Map<String, Value> =
        serde_json::from_str(markers).map_err(invalid)?;
    if !retention_markers_match(stored.as_bytes(), &expected) {
        return Err(DeckError::FileContent(check));
    }
    let catalog = crate::stores::decode_retained_archive(
        stored.as_bytes(),
        ARCHIVE_MEMBER_PARSE_BUDGET,
        source_device,
    )
    .map_err(|_| DeckError::FileContent(check))?;
    let state = catalog.state();
    if state
        .devices
        .values()
        .any(|device| device.invalid.is_some())
        || state.collections.values().any(|collection| {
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
        })
        || retained_control_markers(state, true)
            .iter()
            .any(|(path, marker)| {
                expected.get(path).is_none_or(|value| {
                    value.get("id") != marker.get("id")
                        || value.get("sha256") != marker.get("sha256")
                })
            })
    {
        return Err(DeckError::FileContent(check));
    }
    Ok(catalog)
}

fn admit_catalog(
    value: &Value,
    actions: &dyn ActionContract,
    check: FileCheck,
) -> Result<Catalog, DeckError> {
    let bytes = json_bytes(value).map_err(|_| DeckError::FileContent(check))?;
    let decoded = DeckState::decode_within(&bytes, ARCHIVE_MEMBER_PARSE_BUDGET)
        .map_err(|_| DeckError::FileContent(check))?;
    decoded
        .admit(&WireChecks::new(
            |site: &myxstream_deck_model::codec::deck_state::ControlSite<'_>, control: &Control| {
                actions.accepts(site, control)
            },
        ))
        .map_err(|_| DeckError::FileContent(check))
}

#[expect(
    clippy::too_many_arguments,
    reason = "the two manifest kinds share this exact validation sequence"
)]
pub(super) fn validate_manifest(
    schema: u64,
    kind: &str,
    expected_kind: &str,
    created_at: &str,
    descriptor: &str,
    members: &[Member],
    archive: &FlatArchive,
    kind_check: FileCheck,
    manifest_check: FileCheck,
) -> Result<(), DeckError> {
    if schema != 1 || kind != expected_kind {
        return Err(DeckError::FileContent(kind_check));
    }
    if Timestamp::parse(created_at).is_err()
        || ExternalText::<128>::new(descriptor).is_err()
        || members.len() > MAX_MANIFEST_MEMBERS
        || !archive.directories.is_empty()
    {
        return Err(DeckError::FileContent(manifest_check));
    }
    let expected = archive
        .files
        .iter()
        .filter(|(path, _)| path.as_str() != "manifest.json")
        .map(|(path, bytes)| (path.as_str(), bytes))
        .collect::<BTreeMap<_, _>>();
    if expected.len() != members.len() {
        return Err(DeckError::FileContent(manifest_check));
    }
    let mut seen = BTreeSet::new();
    for member in members {
        let Some(bytes) = expected.get(member.path.as_str()) else {
            return Err(DeckError::FileContent(manifest_check));
        };
        if !seen.insert(member.path.as_str())
            || member.size != bytes.len() as u64
            || member.sha256 != Digest::of(bytes)
        {
            return Err(DeckError::FileContent(manifest_check));
        }
    }
    Ok(())
}

pub(super) fn admit_archive(bytes: &[u8]) -> Result<FlatArchive, DeckError> {
    let mut source = Cursor::new(bytes);
    let archive = admit_flat(&mut source, archive_limits(), |name| {
        if name.starts_with("assets/") {
            MAX_BLOB_BYTES
        } else {
            MAX_JSON_BYTES
        }
    })
    .map_err(flat_error)?;
    if archive.directories.is_empty() {
        Ok(archive)
    } else {
        Err(DeckError::FileContent(FileCheck::ArchiveMembers))
    }
}

const fn archive_limits() -> FlatLimits {
    FlatLimits {
        archive_bytes: MAX_ARCHIVE_BYTES as u64,
        expanded_bytes: MAX_EXPANDED_BYTES,
        members: MAX_MEMBERS,
        member_bytes: MAX_JSON_BYTES,
    }
}

pub(super) fn encode_archive(files: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, DeckError> {
    write_flat(files, archive_limits(), |name| {
        if name.starts_with("assets/") {
            MAX_BLOB_BYTES
        } else {
            MAX_JSON_BYTES
        }
    })
    .map_err(flat_error)
}

pub(super) const fn flat_error(error: FlatError) -> DeckError {
    DeckError::FileContent(match error {
        FlatError::Member | FlatError::Names => FileCheck::ArchiveMembers,
        FlatError::CompressionRatio
        | FlatError::Limits
        | FlatError::MemberSize
        | FlatError::Size => FileCheck::ArchiveLimits,
        _ => FileCheck::Archive,
    })
}

fn parse_json<T: for<'de> Deserialize<'de>>(
    bytes: &[u8],
    check: FileCheck,
) -> Result<T, DeckError> {
    let value = parse_member(bytes, ARCHIVE_MEMBER_PARSE_BUDGET)
        .map_err(|_| DeckError::FileContent(check))?;
    serde_json::from_value(value).map_err(|_| DeckError::FileContent(check))
}

pub(super) fn manifest_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>, DeckError> {
    serde_json::to_vec(value).map_err(|_| DeckError::Internal("archive manifest encoding failed"))
}

pub(super) fn json_bytes(value: &Value) -> Result<Vec<u8>, serde_json::Error> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(super) fn inventory(files: &BTreeMap<String, Vec<u8>>) -> Result<Vec<Member>, DeckError> {
    files
        .iter()
        .map(|(path, bytes)| {
            Ok(Member {
                path: path.clone(), // clone: the inventory owns the map key in its serialised row.
                size: u64::try_from(bytes.len()).map_err(|_| DeckError::RevisionExhausted)?,
                sha256: Digest::of(bytes),
            })
        })
        .collect()
}

pub(super) fn insert_assets(
    files: &mut BTreeMap<String, Vec<u8>>,
    assets: BTreeMap<Digest, Vec<u8>>,
) {
    for (digest, bytes) in assets {
        files.insert(format!("assets/{}", digest.as_str()), bytes);
    }
}

fn take_assets(
    archive: &mut FlatArchive,
    references: &BTreeSet<Digest>,
    check: FileCheck,
) -> Result<BTreeMap<Digest, Vec<u8>>, DeckError> {
    let mut assets = BTreeMap::new();
    for digest in references {
        let path = format!("assets/{}", digest.as_str());
        let bytes = archive
            .files
            .remove(&path)
            .ok_or(DeckError::FileContent(check))?;
        if Digest::of(&bytes) != *digest {
            return Err(DeckError::FileContent(check));
        }
        assets.insert(digest.clone(), bytes); // clone: the referenced digest is also retained by the typed layout.
    }
    if archive.files.keys().any(|path| path.starts_with("assets/")) {
        return Err(DeckError::FileContent(check));
    }
    Ok(assets)
}

pub(super) fn asset_references(value: &Value) -> Result<BTreeSet<Digest>, DeckError> {
    let mut found = BTreeSet::new();
    collect_asset_references(value, &mut found)?;
    Ok(found)
}

fn collect_asset_references(value: &Value, found: &mut BTreeSet<Digest>) -> Result<(), DeckError> {
    match value {
        Value::String(text) => {
            if let Ok(asset) = Asset::new(text) {
                let digest = Digest::new(asset.digest())
                    .map_err(|_| DeckError::FileContent(FileCheck::Archive))?;
                found.insert(digest);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_asset_references(item, found)?;
            }
        }
        Value::Object(items) => {
            for item in items.values() {
                collect_asset_references(item, found)?;
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
    Ok(())
}

pub(super) fn device_settings_assets(
    settings: &myxstream_deck_model::codec::device_settings::DeviceSettings,
) -> Result<BTreeSet<Digest>, DeckError> {
    let mut found = BTreeSet::new();
    for asset in [
        settings.screensaver.asset.as_ref(),
        settings.screensaver.touch_asset.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        found.insert(
            Digest::new(asset.digest())
                .map_err(|_| DeckError::FileContent(FileCheck::BackupConfiguration))?,
        );
    }
    Ok(found)
}

pub(super) fn unsupported_count(
    layout: &myxstream_deck_model::codec::deck_state::Layout,
    actions: &dyn ActionContract,
) -> usize {
    crate::wire::layout_controls(layout)
        .map(|(_, control)| unsupported_control_count(control, actions))
        .sum()
}

fn unsupported_control_count(control: &Control, actions: &dyn ActionContract) -> usize {
    if control.invalid.is_some() {
        return 1;
    }
    let supported = actions.native_profile_export_supported(
        control.action.plugin.as_str(),
        control.action.uuid.as_str(),
    );
    usize::from(!supported)
        + control
            .children
            .iter()
            .map(|child| unsupported_control_count(child, actions))
            .sum::<usize>()
        + control
            .gestures
            .double_press
            .iter()
            .chain(&control.gestures.hold)
            .map(|gesture| match &gesture.kind {
                myxstream_deck_model::codec::deck_state::GestureKind::Choice { .. } => 0,
                myxstream_deck_model::codec::deck_state::GestureKind::Action { control } => {
                    unsupported_control_count(control, actions)
                }
            })
            .sum::<usize>()
        + control.dial_bank.as_ref().map_or(0, |bank| {
            bank.members
                .iter()
                .map(|member| unsupported_control_count(member, actions))
                .sum()
        })
}
