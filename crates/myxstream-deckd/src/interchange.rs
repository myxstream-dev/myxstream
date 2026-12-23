//! Native profile and complete-device archive workflows.
//!
//! Archive bytes are admitted once into memory. The catalogue members are
//! then passed through the ordinary deck-state codec and the same provider
//! and wire-budget checks used at startup. No archive member is extracted.
//!
//! `service` owns archive service entry points and operation ordering.
//! `archive` owns encoding, admission, assets, and control inspection.
//! `plugin_settings` owns device backup plugin-wide settings.
//! `summary` owns archive summaries, client paths, and error mapping.
//! `tests` owns interchange workflow tests.

mod archive;
mod plugin_settings;
mod profile_sharing;
mod service;
mod summary;

pub(crate) use archive::admit_bundled_profile_value;
#[cfg(test)]
use archive::json_bytes;
#[cfg(test)]
use archive::{admit_archive, parse_device, parse_profile};
use archive::{
    asset_references, catalog_envelope, device_settings_assets, encode_archive, insert_assets,
    inventory, manifest_bytes, profile_export_value, read_device, read_device_worker,
    read_profile_worker, selected_profile, unsupported_count,
};
use summary::{
    admit_client_path, backup_configuration_error, backup_resource_error, backup_summary,
    device_inspection, now, pointer, profile_layout_error, profile_resource_error,
    profile_summary_with_name, resolve_existing_prefix, validate_restore_id_lengths,
    write_destination,
};

pub(crate) mod format3;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use myxstream_core::roots::Roots;
use myxstream_core::timestamp::Timestamp;
use myxstream_core::values::{Asset, Digest, Id};
use myxstream_deck_model::codec::ARCHIVE_MEMBER_PARSE_BUDGET;
use myxstream_deck_model::codec::deck_state::{
    Catalog, Collection, Control, DeckState, Device, Profile,
};
use myxstream_deck_model::codec::device_settings::DeviceSettingsDocument;
use myxstream_deck_model::codec::parse_member;
use myxstream_ipc::dto::deck::backup::{
    ArchiveFormat, BackupInspection, BackupInspectionParts, BackupPluginIds, BackupSummary,
    Compatibility, ProfileArchiveSummary,
};
use myxstream_ipc::dto::deck::common::DeviceId;
use myxstream_ipc::dto::deck::errors::FileCheck;
use myxstream_ipc::dto::deck::values::{DescriptorId, ModelName, View};
use myxstream_ipc::types::{Count, ExternalText, Name, Revision};
use myxstream_plugins::package::archive::{
    FlatArchive, FlatError, FlatLimits, admit_flat, write_flat,
};
use myxstream_store::StoreError;
use myxstream_store::recovery::WriteOnce;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::assets::Library;
use crate::engine::{
    ActionContract, ArchiveAdmission, Handle, Snapshot, validate_archive_collection,
};
use crate::error::DeckError;
use crate::wire::WireChecks;

const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_EXPANDED_BYTES: u64 = 256 * 1024 * 1024;
const MAX_MEMBERS: u64 = 4096;
const MAX_JSON_BYTES: u64 = 64 * 1024 * 1024;
const MAX_BLOB_BYTES: u64 = 8 * 1024 * 1024;
const MAX_MANIFEST_MEMBERS: usize = 4095;
const PROFILE_KIND: &str = "myxstream-profile";
const BACKUP_KIND: &str = "myxstream-device-backup";
const SYNTHETIC_DEVICE: &str = "00000000000000000000000000000000";

#[derive(Clone, Debug)]
pub(crate) struct ArchiveService {
    roots: Roots,
    reserved: Arc<ReservedRoots>,
    engine: Handle,
    assets: Library,
    format3: Option<format3::Dependencies>,
    deck_settings: Option<Arc<crate::deck_settings::SettingsStore>>,
    archives: Arc<Semaphore>,
    plugin_store: Option<Arc<crate::plugin_host::backend::StoreBackend>>,
}

#[derive(Debug)]
struct ReservedRoots {
    state: [PathBuf; 4],
    runtime: PathBuf,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Member {
    path: String,
    size: u64,
    sha256: Digest,
}

#[derive(Debug, Deserialize, Serialize)]
struct ProfileManifest {
    schema_version: u64,
    kind: String,
    created_at: String,
    descriptor_id: String,
    members: Vec<Member>,
}

#[derive(Debug, Deserialize, Serialize)]
struct DeviceManifest {
    schema_version: u64,
    kind: String,
    created_at: String,
    source_device_id: Id,
    descriptor_id: String,
    members: Vec<Member>,
}

#[derive(Debug)]
struct ParsedProfile {
    profile_id: Id,
    profile: Profile,
    setup_controls: Vec<Id>,
    summary: ProfileArchiveSummary,
    assets: BTreeMap<Digest, Vec<u8>>,
}

struct ParsedDevice {
    source: Device,
    collection: Collection,
    settings: DeviceSettingsDocument,
    summary: BackupSummary,
    assets: BTreeMap<Digest, Vec<u8>>,
    archive_sha256: Digest,
    plugin_settings: plugin_settings::Globals,
}

impl std::fmt::Debug for ParsedDevice {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ParsedDevice")
            .field("summary", &self.summary)
            .finish_non_exhaustive()
    }
}

pub(crate) struct RestoredDevice {
    pub(crate) commit: crate::engine::CommitResult,
    pub(crate) inspection: BackupInspection,
    pub(crate) plugin_settings: plugin_settings::Outcomes,
}

#[cfg(test)]
mod fuzz_tests;

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    reason = "archive fixtures assert fixed admitted JSON and inventory shapes"
)]
mod tests;
