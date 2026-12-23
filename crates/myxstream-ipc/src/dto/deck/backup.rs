//! Namespace `deck.backup`: device backups (`.myxbackup`)
//! and profile interchange (`.myxprofile` and the
//! Elgato format-3 `.streamDeckProfile`), with their summaries.
//! Files travel by path; every inspection and export carries
//! `archiveSha256`.

use serde::{Deserialize, Serialize};

use super::authoring::AuthoringResult;
use super::common::DeviceId;
use super::values::{DescriptorId, ModelName, True, View, checked, ensure};
use crate::dto::audio::method;
use crate::dto::plugin::installed::{MAX_REMOVAL_LOCATIONS, RemovalKind};
use crate::types::{
    BoundedVec, ClientPath, Count, Digest, ExternalText, Id, Name, PackageId, Revision, UniqueVec,
    ValueError, non_null, nullable,
};

/// The installed-plugin limit, also the device backup settings member limit.
pub const MAX_BACKUP_PLUGIN_SETTINGS: usize = 256;

/// Match the number of locations shown in the removal preview.
pub const MAX_BACKUP_PLUGIN_LABELS: usize = 50;

/// Character limit for a plugin name in the restore preview.
pub const MAX_BACKUP_PLUGIN_LABEL_CHARS: usize = 256;

/// Display names for the first packages in a backup inspection, with absent names as null.
pub type BackupPluginLabels =
    BoundedVec<Option<ExternalText<MAX_BACKUP_PLUGIN_LABEL_CHARS>>, 0, MAX_BACKUP_PLUGIN_LABELS>;

/// Shared restore-confirmation text.
pub const PLUGIN_SETTINGS_RESTORE_WARNING: &str = "This backup contains plugin-wide settings shared by every deck on this machine. Restoring replaces these plugins' current settings, including sign-in details.";

/// Plugin ids in a device backup or one outcome of its settings restore.
pub type BackupPluginIds = UniqueVec<PackageId, 0, MAX_BACKUP_PLUGIN_SETTINGS>;

/// What a device backup holds (`BackupSummary`): committed
/// layouts only.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupSummary {
    /// The device's name.
    pub device_name: Name,
    /// The device's model.
    pub model: ModelName,
    /// The device's descriptor.
    pub descriptor_id: DescriptorId,
    /// Profiles.
    pub profile_count: Count,
    /// Pages.
    pub page_count: Count,
    /// Controls.
    pub control_count: Count,
    /// Unplaced controls.
    pub unplaced_count: Count,
    /// Image resources.
    pub resource_count: Count,
    /// Archive bytes.
    pub bytes: Count,
    /// The archive's digest.
    pub archive_sha256: Digest,
    /// Packages whose plugin-wide settings are included.
    pub plugin_settings: BackupPluginIds,
}

/// Whether a backup's device type matches its target.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Compatibility {
    /// "Identical device type".
    IdenticalType,
    /// "Device type or capabilities differ".
    DifferentType,
}

/// The members of a [`BackupInspection`]: the [`BackupSummary`] members,
/// then the target's.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupInspectionParts {
    /// The source device's name.
    pub device_name: Name,
    /// The source device's model.
    pub model: ModelName,
    /// The source device's descriptor.
    pub descriptor_id: DescriptorId,
    /// Profiles.
    pub profile_count: Count,
    /// Pages.
    pub page_count: Count,
    /// Controls.
    pub control_count: Count,
    /// Unplaced controls.
    pub unplaced_count: Count,
    /// Image resources.
    pub resource_count: Count,
    /// Archive bytes.
    pub bytes: Count,
    /// The archive's digest.
    pub archive_sha256: Digest,
    /// Packages whose plugin-wide settings are included.
    pub plugin_settings: BackupPluginIds,
    /// The target device.
    pub device_id: DeviceId,
    /// Whether it can be restored onto the target.
    pub compatible: bool,
    /// Why.
    pub compatibility: Compatibility,
    /// The source's model.
    pub source_model: ModelName,
    /// The source's descriptor.
    pub source_descriptor_id: DescriptorId,
    /// The target's model.
    pub target_model: ModelName,
    /// The target's descriptor.
    pub target_descriptor_id: DescriptorId,
    /// The `catalogRevision` read at the end.
    pub catalog_revision: Revision,
}

fn check_inspection(parts: &BackupInspectionParts) -> Result<(), ValueError> {
    ensure(parts.compatible == (parts.compatibility == Compatibility::IdenticalType))
}

checked! {
    /// A validated backup and its target (`BackupInspection`):
    /// `compatible` exactly with `identical_type`.
    #[derive(Eq)]
    pub struct BackupInspection(BackupInspectionParts) = check_inspection;
}

/// A profile archive's format.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveFormat {
    /// `.myxprofile`.
    Native,
    /// Elgato format-3 `.streamDeckProfile`, exact.
    StreamDeck,
}

/// Maximum listed controls per export, matching the removal preview.
pub const MAX_REDACTED_CONTROLS: usize = MAX_REMOVAL_LOCATIONS;

/// Maximum nested control path in a 128-level stored catalogue.
pub const MAX_PROFILE_CONTAINER_PATH: usize = 39;

/// One step from a physical slot or unplaced row to a nested control.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProfileContainerStep {
    /// One-based child position in a container.
    Child { position: Count },
    /// One-based position in a Dial Stack bank.
    DialBankMember { position: Count },
    /// The action assigned to double press.
    DoublePress,
    /// The action assigned to hold.
    Hold,
}

/// A control whose settings values were replaced for sharing.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactedControl {
    /// One-based page number, or null for an unplaced row.
    #[serde(deserialize_with = "nullable")]
    pub page_number: Option<Count>,
    /// The physical type of the containing slot.
    pub kind: RemovalKind,
    /// One-based slot number, including the former slot of an unplaced control.
    pub position: Count,
    /// Positions from the containing slot or row to the affected control.
    pub container_path: BoundedVec<ProfileContainerStep, 0, MAX_PROFILE_CONTAINER_PATH>,
    /// Number of values replaced, including gesture choice settings.
    pub value_count: Count,
}

impl RedactedControl {
    /// The user-facing location and count used in export results.
    #[must_use]
    pub fn label(&self) -> String {
        use std::fmt::Write as _;

        let mut label = self.page_number.map_or_else(
            || format!("Unplaced · {} {}", self.kind.label(), self.position.get()),
            |page| {
                format!(
                    "Page {} · {} {}",
                    page.get(),
                    self.kind.label(),
                    self.position.get()
                )
            },
        );
        for step in self.container_path.as_slice() {
            match step {
                ProfileContainerStep::Child { position } => {
                    let _ = write!(label, " · Child {}", position.get());
                }
                ProfileContainerStep::DialBankMember { position } => {
                    let _ = write!(label, " · Dial bank member {}", position.get());
                }
                ProfileContainerStep::DoublePress => label.push_str(" · Double press"),
                ProfileContainerStep::Hold => label.push_str(" · Hold"),
            }
        }
        let values = if self.value_count.get() == 1 {
            "value"
        } else {
            "values"
        };
        let _ = write!(label, " · {} {values} replaced", self.value_count.get());
        label
    }
}

/// A profile archive (`ProfileArchiveSummary`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileArchiveSummary {
    /// The profile name read from the archive.
    pub name: ExternalText<256>,
    /// Its format.
    pub format: ArchiveFormat,
    /// The view exported, or `null` for an inspection.
    #[serde(deserialize_with = "nullable")]
    pub source: Option<View>,
    /// Pages.
    pub page_count: Count,
    /// Controls.
    pub control_count: Count,
    /// Image resources.
    pub resource_count: Count,
    /// Unsupported controls.
    pub unsupported_count: Count,
    /// Switch Profile controls requiring a target, when non-zero.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub needs_setup_count: Option<Count>,
    /// Sorted package ids required by the exported controls, up to the installed-plugin bound.
    pub required_plugins: BackupPluginIds,
    /// Total affected controls, including locations beyond the reply's row bound.
    pub redacted_control_count: Count,
    /// The first affected locations and their replacement counts.
    pub redacted_controls: BoundedVec<RedactedControl, 0, MAX_REDACTED_CONTROLS>,
    /// Archive bytes.
    pub bytes: Count,
    /// The archive's digest.
    pub archive_sha256: Digest,
}

impl ProfileArchiveSummary {
    /// The continuation line when there are more affected controls.
    #[must_use]
    pub fn more_redacted_controls_label(&self) -> Option<String> {
        let listed = self.redacted_controls.as_slice().len() as u64;
        let remaining = self.redacted_control_count.get().saturating_sub(listed);
        (remaining != 0).then(|| format!("and {remaining} more"))
    }

    /// The dependency line shared by the CLI and Settings.
    #[must_use]
    pub fn required_plugins_label(&self) -> String {
        let ids = self.required_plugins.as_slice();
        if ids.is_empty() {
            "Required plugins: none".to_owned()
        } else {
            let names = ids.iter().map(PackageId::as_str).collect::<Vec<_>>();
            format!("Required plugins: {}", names.join(", "))
        }
    }
}

/// `{deviceId, path}`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DevicePathParams {
    /// The device (the source of an export, the target of an inspection).
    pub device_id: DeviceId,
    /// The archive (must not exist for an export).
    pub path: ClientPath,
}

/// `deck.backup.exportDevice` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SummaryResult {
    /// The stream revision.
    pub revision: Revision,
    /// What was written.
    pub summary: BackupSummary,
}

/// `deck.backup.inspectDevice` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectionResult {
    /// The stream revision.
    pub revision: Revision,
    /// The validated backup.
    pub inspection: BackupInspection,
    /// Display names for the first package ids, in the same order.
    #[serde(default, skip_serializing_if = "BoundedVec::is_empty")]
    pub plugin_settings_labels: BackupPluginLabels,
}

impl InspectionResult {
    /// The bounded package list accompanying the restore warning, when needed.
    #[must_use]
    pub fn plugin_settings_disclosure(&self) -> Option<String> {
        let ids = self.inspection.parts().plugin_settings.as_slice();
        if ids.is_empty() {
            return None;
        }
        let labels = self.plugin_settings_labels.as_slice();
        let visible = ids
            .iter()
            .take(MAX_BACKUP_PLUGIN_LABELS)
            .enumerate()
            .map(|(index, id)| {
                labels
                    .get(index)
                    .and_then(Option::as_ref)
                    .map_or_else(|| id.as_str(), ExternalText::as_str)
            })
            .collect::<Vec<_>>();
        let mut line = format!("Plugins: {}", visible.join(", "));
        let remaining = ids.len() - visible.len();
        if remaining != 0 {
            use std::fmt::Write as _;
            let _ = write!(line, ", and {remaining} more");
        }
        Some(line)
    }
}

/// `deck.backup.restoreDevice` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestoreDeviceParams {
    /// The target.
    pub device_id: DeviceId,
    /// The backup.
    pub path: ClientPath,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// The inspected `archiveSha256`. A changed archive must be inspected again.
    pub expected_archive_sha256: Digest,
    /// Must be true to confirm the operation.
    pub confirm: bool,
}

/// `deck.backup.restoreDevice` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreDeviceResult {
    /// The stream revision.
    pub revision: Revision,
    /// The new `catalogRevision`.
    pub catalog_revision: Revision,
    /// The backup restored.
    pub inspection: BackupInspection,
    /// Always `true`.
    pub restored: True,
    /// Packages whose previously missing or empty plugin-wide settings were written.
    pub plugin_settings_restored: BackupPluginIds,
    /// Packages whose existing plugin-wide settings were replaced.
    pub plugin_settings_replaced: BackupPluginIds,
    /// Packages whose settings could not be written or applied.
    pub plugin_settings_failed: BackupPluginIds,
}

/// The members of an [`ExportProfileParams`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportProfileParts {
    /// The device.
    pub device_id: DeviceId,
    /// The profile.
    pub profile_id: Id,
    /// The archive to write (must not exist).
    pub path: ClientPath,
    /// The format; absent is `native`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub format: Option<ArchiveFormat>,
    /// The view; absent is `draft`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub source: Option<View>,
    /// `native` with unsupported controls must set it. Absent is
    /// false.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub include_unsupported: Option<bool>,
}

fn check_export(parts: &ExportProfileParts) -> Result<(), ValueError> {
    ensure(
        parts.format != Some(ArchiveFormat::StreamDeck) || parts.include_unsupported != Some(true),
    )
}

checked! {
    /// `deck.backup.exportProfile` params: `includeUnsupported: true` with
    /// `format: "stream_deck"` is `-32602 bad_format` at the params' path.
    #[derive(Eq)]
    pub struct ExportProfileParams(ExportProfileParts) = check_export;
}

/// `deck.backup.exportProfile` and `inspectProfile` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ProfileSummaryResult {
    /// The stream revision.
    pub revision: Revision,
    /// The archive.
    pub summary: ProfileArchiveSummary,
}

/// `{path}`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PathParams {
    /// The user-chosen file.
    pub path: ClientPath,
}

/// `deck.backup.importProfile` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportProfileParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// The `.myxprofile`.
    pub path: ClientPath,
    /// The inspected `archiveSha256`. If given, it must match the archive.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_archive_sha256: Option<Digest>,
}

method!(
    /// `deck.backup.exportDevice`.
    ExportDevice,
    "deck.backup.exportDevice",
    DevicePathParams,
    SummaryResult
);
method!(
    /// `deck.backup.inspectDevice`.
    InspectDevice,
    "deck.backup.inspectDevice",
    DevicePathParams,
    InspectionResult
);
method!(
    /// `deck.backup.restoreDevice`.
    RestoreDevice,
    "deck.backup.restoreDevice",
    RestoreDeviceParams,
    RestoreDeviceResult
);
method!(
    /// `deck.backup.exportProfile`.
    ExportProfile,
    "deck.backup.exportProfile",
    ExportProfileParams,
    ProfileSummaryResult
);
method!(
    /// `deck.backup.inspectProfile`.
    InspectProfile,
    "deck.backup.inspectProfile",
    PathParams,
    ProfileSummaryResult
);
method!(
    /// `deck.backup.importProfile`.
    ImportProfile,
    "deck.backup.importProfile",
    ImportProfileParams,
    AuthoringResult
);
