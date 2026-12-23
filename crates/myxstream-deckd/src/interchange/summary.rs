//! Archive summaries, client paths, and error mapping.

use crate::wire::wire_invariant;

use super::{
    ArchiveFormat, BackupInspection, BackupInspectionParts, BackupPluginIds, BackupSummary,
    Collection, Compatibility, Count, DeckError, DescriptorId, Device, DeviceId,
    DeviceSettingsDocument, Digest, ExternalText, FileCheck, Id, ModelName, Name, ParsedDevice,
    Path, PathBuf, Profile, ProfileArchiveSummary, ReservedRoots, Revision, Snapshot, StoreError,
    Timestamp, View, WriteOnce,
};

pub(super) fn validate_restore_id_lengths(collection: &Collection) -> Result<(), DeckError> {
    if collection.profiles.iter().any(|(id, profile)| {
        id.as_str().len() != 32
            || profile
                .layout
                .pages
                .iter()
                .any(|page| page.id.as_str().len() != 32)
    }) {
        Err(DeckError::FileContent(FileCheck::BackupConfiguration))
    } else {
        Ok(())
    }
}

pub(super) fn profile_summary_with_name(
    name: ExternalText<256>,
    profile: &Profile,
    format: ArchiveFormat,
    source: Option<View>,
    unsupported: usize,
    resources: usize,
    bytes: &[u8],
) -> Result<ProfileArchiveSummary, DeckError> {
    let control_count = profile
        .layout
        .pages
        .iter()
        .map(|page| {
            page.keys.iter().filter(|slot| slot.is_some()).count()
                + page.dials.iter().filter(|slot| slot.is_some()).count()
                + usize::from(page.infobar.is_some())
        })
        .sum::<usize>()
        + profile.layout.unplaced.len();
    Ok(ProfileArchiveSummary {
        name,
        format,
        source,
        page_count: count(profile.layout.pages.len())?,
        control_count: count(control_count)?,
        resource_count: count(resources)?,
        unsupported_count: count(unsupported)?,
        needs_setup_count: None,
        required_plugins: super::plugin_settings::ids(Vec::new())?,
        redacted_control_count: Count::ZERO,
        redacted_controls: myxstream_ipc::types::BoundedVec::default(),
        bytes: count(bytes.len())?,
        archive_sha256: Digest::of(bytes),
    })
}

pub(super) fn backup_summary(
    device: &Device,
    settings: &DeviceSettingsDocument,
    collection: Option<&Collection>,
    resources: usize,
    bytes: &[u8],
    plugin_settings: BackupPluginIds,
) -> Result<BackupSummary, DeckError> {
    let (profiles, pages, controls, unplaced) = collection.map_or((0, 0, 0, 0), counts);
    let descriptor = descriptor_presentation(device)?;
    let name = settings
        .settings()
        .name
        .as_ref()
        .map_or(descriptor.0.as_str(), |name| name.as_str());
    Ok(BackupSummary {
        device_name: Name::new(name)
            .map_err(|_| DeckError::FileContent(FileCheck::BackupConfiguration))?,
        model: ModelName::new(descriptor.0)
            .map_err(|_| DeckError::FileContent(FileCheck::BackupConfiguration))?,
        descriptor_id: DescriptorId::new(device.descriptor_id.as_str())
            .map_err(|_| DeckError::FileContent(FileCheck::BackupConfiguration))?,
        profile_count: count(profiles)?,
        page_count: count(pages)?,
        control_count: count(controls)?,
        unplaced_count: count(unplaced)?,
        resource_count: count(resources)?,
        bytes: count(bytes.len())?,
        archive_sha256: Digest::of(bytes),
        plugin_settings,
    })
}

pub(super) fn counts(collection: &Collection) -> (usize, usize, usize, usize) {
    let mut pages = 0;
    let mut controls = 0;
    let mut unplaced = 0;
    for profile in collection.profiles.values() {
        pages += profile.layout.pages.len();
        controls += profile
            .layout
            .pages
            .iter()
            .map(|page| {
                page.keys.iter().filter(|slot| slot.is_some()).count()
                    + page.dials.iter().filter(|slot| slot.is_some()).count()
            })
            .sum::<usize>();
        unplaced += profile.layout.unplaced.len();
    }
    (collection.profiles.len(), pages, controls, unplaced)
}

pub(super) fn device_inspection(
    parsed: &ParsedDevice,
    snapshot: &Snapshot,
    target_id: &Id,
) -> Result<BackupInspection, DeckError> {
    let target = snapshot
        .catalog
        .state()
        .devices
        .get(target_id)
        // clone: the error owns the rejected identity beyond this snapshot borrow.
        .ok_or_else(|| DeckError::UnknownDeck(DeviceId::new(target_id.clone())))?;
    let target_descriptor = descriptor_presentation(target)?;
    let source_descriptor = descriptor_presentation(&parsed.source)?;
    let compatible = parsed.source.descriptor_id == target.descriptor_id;
    let summary = &parsed.summary;
    let parts = BackupInspectionParts {
        device_name: summary.device_name.clone(), // clone: inspection repeats the parsed summary without consuming it.
        model: summary.model.clone(), // clone: inspection repeats the parsed summary without consuming it.
        descriptor_id: summary.descriptor_id.clone(), // clone: inspection repeats the parsed summary without consuming it.
        profile_count: summary.profile_count,
        page_count: summary.page_count,
        control_count: summary.control_count,
        unplaced_count: summary.unplaced_count,
        resource_count: summary.resource_count,
        bytes: summary.bytes,
        archive_sha256: parsed.archive_sha256.clone(), // clone: parsed archive remains available to restore.
        plugin_settings: summary.plugin_settings.clone(), // clone: inspection retains the ids without taking the archive's summary.
        device_id: DeviceId::new(target_id.clone()), // clone: the inspection reply owns the target identity.
        compatible,
        compatibility: if compatible {
            Compatibility::IdenticalType
        } else {
            Compatibility::DifferentType
        },
        source_model: ModelName::new(source_descriptor.0)
            .map_err(|_| DeckError::FileContent(FileCheck::BackupConfiguration))?,
        source_descriptor_id: DescriptorId::new(parsed.source.descriptor_id.as_str())
            .map_err(|_| DeckError::FileContent(FileCheck::BackupConfiguration))?,
        target_model: ModelName::new(target_descriptor.0).map_err(|error| {
            wire_invariant("device_inspection", "targetModel", error.reason(), None)
        })?,
        target_descriptor_id: DescriptorId::new(target.descriptor_id.as_str()).map_err(
            |error| {
                wire_invariant(
                    "device_inspection",
                    "targetDescriptorId",
                    error.reason(),
                    Some(target.descriptor_id.as_str().len()),
                )
            },
        )?,
        catalog_revision: stored_revision(snapshot.catalog.state().revision)?,
    };
    BackupInspection::new(parts).map_err(|error| {
        wire_invariant(
            "device_inspection",
            "BackupInspection",
            error.reason(),
            None,
        )
    })
}

fn descriptor_presentation(device: &Device) -> Result<(String, String), DeckError> {
    if device.virtual_device {
        return Ok((
            crate::wire::device_model(device).into_owned(),
            device.descriptor_id.as_str().to_owned(),
        ));
    }
    if let Some(descriptor) = device.descriptor_id.registry() {
        return Ok((descriptor.name.to_owned(), descriptor.id.to_owned()));
    }
    device
        .observed_descriptor
        .as_ref()
        .map(|observed| {
            (
                observed.name.as_str().to_owned(),
                device.descriptor_id.as_str().to_owned(),
            )
        })
        .ok_or(DeckError::FileContent(FileCheck::BackupConfiguration))
}

pub(super) fn count(value: usize) -> Result<Count, DeckError> {
    u64::try_from(value)
        .ok()
        .and_then(Count::new)
        .ok_or(DeckError::RevisionExhausted)
}

pub(super) fn stored_revision(
    value: myxstream_deck_model::codec::values::Revision,
) -> Result<Revision, DeckError> {
    u64::try_from(value.get())
        .ok()
        .and_then(Revision::new)
        .ok_or(DeckError::RevisionExhausted)
}

pub(super) fn now() -> Result<String, DeckError> {
    Timestamp::new(time::OffsetDateTime::now_utc())
        .and_then(Timestamp::format_rfc3339)
        .map_err(|_| DeckError::Internal("wall clock is outside timestamp bounds"))
}

pub(super) fn write_destination(path: &Path, bytes: &[u8]) -> Result<(), DeckError> {
    let parent = path.parent().ok_or(DeckError::ReservedLocation)?;
    match WriteOnce::new(parent, path).write(bytes) {
        Ok(true) => Ok(()),
        Ok(false) | Err(StoreError::AlreadyExists) => Err(DeckError::DestinationExists),
        Err(StoreError::NotRegularFile | StoreError::NotDirectory | StoreError::UnsafePath) => {
            Err(DeckError::NotAFile)
        }
        Err(_) => Err(DeckError::Internal(
            "archive destination could not be written",
        )),
    }
}

pub(super) fn admit_client_path(
    reserved: &ReservedRoots,
    path: &Path,
    reading: bool,
) -> Result<PathBuf, DeckError> {
    // Resolve every parent component, but deliberately retain the final
    // component for the later O_NOFOLLOW read / WriteOnce create. Thus a
    // parent symlink cannot alias a reserved root, and a final symlink is
    // rejected as a non-file without following the link through `canonicalize`.
    let parent = path.parent().ok_or(DeckError::NotAFile)?;
    let name = path.file_name().ok_or(DeckError::NotAFile)?;
    let path = std::fs::canonicalize(parent)
        .map_err(|_| DeckError::NotAFile)?
        .join(name);
    let fixed = [Path::new("/proc"), Path::new("/sys"), Path::new("/dev")];
    if fixed.iter().any(|root| path.starts_with(root))
        || reserved.state.iter().any(|root| path.starts_with(root))
    {
        return Err(DeckError::ReservedLocation);
    }
    if let Ok(relative) = path.strip_prefix(&reserved.runtime) {
        let scratch = relative
            .components()
            .next()
            .and_then(|part| part.as_os_str().to_str())
            .is_some_and(|part| part.starts_with("myxstream-scratch-"));
        if !reading || !scratch {
            return Err(DeckError::ReservedLocation);
        }
    }
    Ok(path)
}

/// Resolve symlinks in the longest existing prefix and append any currently
/// absent suffix unchanged. Roots may not have been created yet, while a
/// symlinked HOME/XDG base must still compare in its resolved namespace.
pub(super) fn resolve_existing_prefix(path: &Path) -> PathBuf {
    let mut existing = path;
    let mut suffix = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            return path.to_path_buf();
        };
        suffix.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            return path.to_path_buf();
        };
        existing = parent;
    }
    let Ok(mut resolved) = std::fs::canonicalize(existing) else {
        return path.to_path_buf();
    };
    for component in suffix.iter().rev() {
        resolved.push(component);
    }
    resolved
}

pub(super) fn pointer(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}

pub(super) fn profile_layout_error(_error: DeckError) -> DeckError {
    DeckError::FileContent(FileCheck::ProfileLayout)
}

pub(super) fn backup_configuration_error(_error: DeckError) -> DeckError {
    DeckError::FileContent(FileCheck::BackupConfiguration)
}

pub(super) fn profile_resource_error(error: DeckError) -> DeckError {
    match error {
        DeckError::FileContent(_) => DeckError::FileContent(FileCheck::ProfileResources),
        other => other,
    }
}

pub(super) fn backup_resource_error(error: DeckError) -> DeckError {
    match error {
        DeckError::FileContent(_) => DeckError::FileContent(FileCheck::BackupResources),
        other => other,
    }
}

#[cfg(test)]
mod destination_tests;
