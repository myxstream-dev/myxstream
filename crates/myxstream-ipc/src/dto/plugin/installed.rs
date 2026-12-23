//! Installed plugins and consent.

use serde::{Deserialize, Serialize};

use crate::dto::audio::method;
use crate::dto::deck::common::DeviceId;
use crate::types::{
    BoundedVec, Count, DataUri, Digest, ExternalText, Id, PackageId, Revision, non_null, nullable,
};

use super::PluginText;
use super::package::{ConfirmedPathParams, InspectParams};

/// The install consent warning.
pub const CONSENT: &str = "This plugin will run with your account's full access: it can read and change your files, use the network and run other programs. Install it only if you trust where it came from.";

/// Explanation beneath the inspection labels.
pub const CAPABILITY_WARNING: &str =
    "myXstream does not provide these. Parts of this plugin may not work.";

/// Maximum distinct manifest disclosures in the SDK inventory.
pub const MAX_DECLARED_CAPABILITIES: usize = 5;
/// Maximum UTF-8 bytes in a manifest disclosure id.
pub const MAX_DECLARED_CAPABILITY_ID: usize = 22;
/// Maximum UTF-8 bytes in a manifest disclosure label.
pub const MAX_DECLARED_CAPABILITY_LABEL: usize = 38;
/// Maximum distinct unsupported command ids in the SDK inventory.
pub const MAX_OBSERVED_CAPABILITIES: usize = 6;
/// Maximum UTF-8 bytes in an unsupported command id.
pub const MAX_OBSERVED_CAPABILITY_ID: usize = 18;
/// Maximum UTF-8 bytes in an unsupported command label.
pub const MAX_OBSERVED_CAPABILITY_LABEL: usize = 42;

/// A capability id and its display label from the SDK inventory.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CapabilityNotice<const ID_BYTES: usize, const LABEL_BYTES: usize> {
    /// Stable inventory id.
    pub id: ExternalText<ID_BYTES, ID_BYTES>,
    /// Plain label for the user.
    pub label: ExternalText<LABEL_BYTES, LABEL_BYTES>,
}

/// The bounded manifest disclosures for one installed plugin.
pub type DeclaredCapabilities = BoundedVec<
    CapabilityNotice<MAX_DECLARED_CAPABILITY_ID, MAX_DECLARED_CAPABILITY_LABEL>,
    0,
    MAX_DECLARED_CAPABILITIES,
>;

/// The bounded unsupported command observations for one installed copy.
pub type ObservedCapabilities = BoundedVec<
    CapabilityNotice<MAX_OBSERVED_CAPABILITY_ID, MAX_OBSERVED_CAPABILITY_LABEL>,
    0,
    MAX_OBSERVED_CAPABILITIES,
>;

/// Format a published declaration or observation line.
#[must_use]
pub fn capability_line<const ID: usize, const LABEL: usize>(
    labels: &[CapabilityNotice<ID, LABEL>],
    observed: bool,
) -> Option<String> {
    if labels.is_empty() {
        return None;
    }
    let prefix = if observed {
        "Uses features myXstream does not provide"
    } else {
        "Asks for"
    };
    let labels = labels
        .iter()
        .map(|notice| notice.label.as_str())
        .collect::<Vec<_>>();
    Some(format!("{prefix}: {}", labels.join(", ")))
}

/// The longest side of a package thumbnail.
pub const PACKAGE_ICON_SIDE: u32 = 96;
/// A bounded package thumbnail for consent and the installed list.
pub type PackageIcon = DataUri<{ 64 * 1024 }, PACKAGE_ICON_SIDE>;

/// One action in the inspection summary.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Action {
    /// The manifest action UUID.
    #[serde(deserialize_with = "nullable")]
    pub uuid: Option<String>,
    /// The action label.
    #[serde(deserialize_with = "nullable")]
    pub name: Option<String>,
    /// Declared controller names.
    pub controllers: Vec<String>,
}

/// Entry classification for the machine deckd runs on.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Runtime {
    /// Native Linux executable.
    Native,
    /// Node.js entry.
    Node,
    /// Unsupported entry.
    Unsupported,
}

/// Facts about the archive before consent.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    /// Suffix-free folder id.
    pub id: PackageId,
    /// Manifest plugin name.
    #[serde(deserialize_with = "nullable")]
    pub name: Option<String>,
    /// Manifest author.
    #[serde(deserialize_with = "nullable")]
    pub author: Option<String>,
    /// Manifest version.
    #[serde(deserialize_with = "nullable")]
    pub version: Option<String>,
    /// Selected runtime kind.
    pub runtime: Runtime,
    /// Version of the system Node.js executable, when detected for this entry.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub node_version: Option<String>,
    /// Selected relative entry point.
    #[serde(deserialize_with = "nullable")]
    pub entry: Option<String>,
    /// Unsupported reason, where applicable.
    #[serde(deserialize_with = "nullable")]
    pub unsupported_reason: Option<String>,
    /// Package thumbnail, when available.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub icon: Option<PackageIcon>,
    /// Declared actions, in manifest order.
    pub actions: Vec<Action>,
    /// An inspector page is included.
    pub has_settings_page: bool,
    /// Extraction notices.
    pub warnings: Vec<String>,
    /// Links the extractor skipped.
    pub skipped_links: Vec<String>,
    /// SDK features declared in the manifest that the host does not provide.
    #[serde(default, skip_serializing_if = "empty_capabilities")]
    pub unprovided_capabilities: DeclaredCapabilities,
}

/// Inspect response.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inspection {
    /// The install summary.
    pub summary: Summary,
    /// Binds consent to the archive bytes.
    pub sha256: Digest,
    /// Which version this would replace.
    #[serde(deserialize_with = "nullable")]
    pub previous_version: Option<String>,
}

/// What deckd knows about the installed plugin's run.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Child launched and awaiting registration.
    Starting,
    /// Transport registered.
    Running,
    /// Registration is overdue, but the launch can still register.
    NotResponding,
    /// Disabled or the run is over.
    Stopped,
    /// The death budget has been exhausted.
    KeepsFailing,
    /// The installed plugin requires a usable Node.js runtime.
    NeedsNode,
    /// The installed entry cannot run on this machine.
    Unsupported,
}

impl Status {
    /// The fixed user-facing label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Starting => "Starting",
            Self::Running => "Running",
            Self::NotResponding => "Not responding",
            Self::Stopped => "Stopped",
            Self::KeepsFailing => "Stopped: keeps failing",
            Self::NeedsNode => "Needs Node.js 20 or newer",
            Self::Unsupported => "Not supported in myXstream at this time",
        }
    }
}

/// One installed plugin.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plugin {
    /// Folder identity.
    pub id: PackageId,
    /// Plugin label.
    pub name: String,
    /// Manifest author.
    pub author: String,
    /// Installed version.
    pub version: String,
    /// Whether to start on startup.
    pub enabled: bool,
    /// Installation time (RFC 3339).
    pub installed_at: String,
    /// Source archive basename.
    pub source_filename: String,
    /// Runtime kind.
    pub runtime: Runtime,
    /// Current run status.
    pub status: Status,
    /// Fixed start failure text, when the last start could not proceed.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub failure: Option<String>,
    /// Package thumbnail, when available.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub icon: Option<PackageIcon>,
    /// Log location, for a direct launch.
    #[serde(deserialize_with = "nullable")]
    pub log_file: Option<String>,
    /// SDK features declared in the manifest that the host does not provide.
    #[serde(default, skip_serializing_if = "empty_capabilities")]
    pub unprovided_capabilities: DeclaredCapabilities,
    /// Unprovided SDK commands observed for the installed copy.
    #[serde(default, skip_serializing_if = "empty_capabilities")]
    pub used_unprovided_capabilities: ObservedCapabilities,
}

pub(super) fn empty_capabilities<const ID: usize, const LABEL: usize, const N: usize>(
    notices: &BoundedVec<CapabilityNotice<ID, LABEL>, 0, N>,
) -> bool {
    notices.as_slice().is_empty()
}

/// A single plugin result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PluginResult {
    /// The plugin after the operation.
    pub plugin: Plugin,
}

/// The installed plugin list.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PluginList {
    /// The revision of the published inventory.
    pub revision: Revision,
    /// Plugins ordered by id.
    pub plugins: Vec<Plugin>,
}

/// Select an installed plugin by folder id.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PluginParams {
    /// The suffix-free plugin id.
    pub id: PackageId,
}

/// Restart an installed, enabled plugin.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestartParams {
    /// The suffix-free plugin id.
    pub plugin_id: PackageId,
}

/// Maximum number of locations disclosed per preview.
pub const MAX_REMOVAL_LOCATIONS: usize = 500;

/// Where an installed action is assigned.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovalLocation {
    /// The deck's stable identity.
    pub deck_id: DeviceId,
    /// The deck's display name.
    pub deck_name: String,
    /// The profile's stable identity within the deck.
    pub profile_id: Id,
    /// The profile's display name.
    pub profile_name: String,
    /// The one-based page number, or none for unplaced controls.
    #[serde(deserialize_with = "nullable")]
    pub page_number: Option<u32>,
    /// The user-assigned page name.
    #[serde(deserialize_with = "nullable")]
    pub page_name: Option<String>,
    /// The physical control type.
    pub kind: RemovalKind,
    /// The one-based position in the row of this kind.
    pub position: u32,
    /// The action's manifest name, falling back to its UUID.
    pub action_name: String,
}

/// Physical control type in a removal disclosure.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemovalKind {
    /// A keypad key.
    Key,
    /// An encoder.
    Dial,
    /// A touch control.
    Touch,
}

impl RemovalKind {
    /// The label in the GUI and CLI.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Key => "Key",
            Self::Dial => "Dial",
            Self::Touch => "Touch",
        }
    }
}

impl RemovalLocation {
    /// Format a location within its deck and profile.
    #[must_use]
    pub fn control_label(&self) -> String {
        let page = match (self.page_number, self.page_name.as_deref()) {
            (Some(number), Some(name)) => format!("Page {number} ({name})"),
            (Some(number), None) => format!("Page {number}"),
            (None, _) => "Unplaced".to_owned(),
        };
        format!(
            "{page} · {} {} · {}",
            self.kind.label(),
            self.position,
            self.action_name
        )
    }
}

/// Removal preview, bound to the installed record and affected controls.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovalPreview {
    /// Number of stored controls referring to the plugin.
    pub assigned_controls: Count,
    /// Whether removal retains the plugin's settings.
    pub settings_retained: bool,
    /// The first locations in deck, profile, page and position order.
    pub locations: BoundedVec<RemovalLocation, 0, MAX_REMOVAL_LOCATIONS>,
    /// Binds confirmation to this preview.
    pub preview_token: Digest,
}

impl RemovalPreview {
    /// The settings disclosure shared by the removal dialogue and CLI preview.
    #[must_use]
    pub const fn settings_notice(&self) -> &'static str {
        if !self.settings_retained {
            "The plugin’s settings will be deleted."
        } else if self.assigned_controls.get() == 0 {
            "The plugin’s settings are kept while the deck catalogue is unavailable."
        } else {
            "The plugin’s settings, including anything entered on its settings pages, are kept until the last assignment is removed."
        }
    }
}

/// Confirm a removal.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoveParams {
    /// The suffix-free plugin id.
    pub id: PackageId,
    /// The confirmed preview.
    pub preview_token: Digest,
}

/// Successful removal.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Removed {
    /// The installation was removed.
    pub removed: bool,
}

method!(/// Inspect a chosen file.
    Inspect, "plugin.package.inspect", InspectParams, Inspection);
method!(/// Install the inspected archive.
    Install, "plugin.package.install", ConfirmedPathParams, PluginResult);
method!(/// List installed plugins.
    List, "plugin.snapshot", NoParams, PluginList);
method!(/// Enable an installed plugin.
    Enable, "plugin.enable", PluginParams, PluginResult);
method!(/// Disable an installed plugin.
    Disable, "plugin.disable", PluginParams, PluginResult);
method!(/// Restart an installed, enabled plugin.
    Restart, "plugin.restart", RestartParams, PluginResult);
method!(/// Preview removal.
    PreviewRemoval, "plugin.package.previewRemoval", PluginParams, RemovalPreview);
method!(/// Remove an installed plugin.
    Remove, "plugin.package.remove", RemoveParams, Removed);

/// The archive only supplies unsupported entry points.
#[must_use]
pub fn unsupported() -> crate::error::RpcError {
    crate::error::RpcError::refused(PluginText::NotSupportedInMyxstream)
        .with("reason", "unsupported")
}

/// The installed store is full.
#[must_use]
pub fn store_full(limit: usize) -> crate::error::RpcError {
    crate::error::RpcError::limit_exceeded(
        PluginText::InstalledStoreFull,
        "plugins",
        Count::new(u64::try_from(limit).unwrap_or(u64::MAX)).unwrap_or(Count::MAX),
    )
}

/// The id is absent from the installed store.
#[must_use]
pub fn not_installed() -> crate::error::RpcError {
    crate::error::RpcError::not_found(PluginText::NotInstalled, "plugin")
}

/// Restart requires an enabled plugin.
#[must_use]
pub fn disabled() -> crate::error::RpcError {
    crate::error::RpcError::invalid_state(PluginText::PluginDisabled).with("state", "disabled")
}

/// An unindexed path already occupies the destination.
#[must_use]
pub fn folder_occupied() -> crate::error::RpcError {
    crate::error::RpcError::refused(PluginText::InstalledFolderOccupied)
        .with("reason", "folder_occupied")
}

/// The removal preview needs to be refreshed.
#[must_use]
pub fn stale_removal(revision: crate::types::Revision) -> crate::error::RpcError {
    crate::error::RpcError::conflict(PluginText::StaleInstalledRemoval, revision)
}

/// The installed package operation expired before it could publish.
#[must_use]
pub fn operation_expired() -> crate::error::RpcError {
    crate::error::RpcError::unavailable(PluginText::PackageOperationExpired)
}

/// A required manifest field is missing or unusable.
#[must_use]
pub fn manifest_field_required(field: &str) -> crate::error::RpcError {
    let (text, rule) = match field {
        "Name" => (PluginText::ManifestNameRequired, "manifest_name"),
        "Author" => (PluginText::ManifestAuthorRequired, "manifest_author"),
        "Version" => (PluginText::ManifestVersionRequired, "manifest_version"),
        _ => return super::errors::not_installable(),
    };
    crate::error::RpcError::invalid_value(text, rule)
}

#[cfg(test)]
mod supervision_tests;
