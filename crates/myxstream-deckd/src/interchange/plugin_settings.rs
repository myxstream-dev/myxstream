//! Device-only settings members, using the plugin settings store.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use myxstream_core::json::{Limits, PARSE_BYTES_PER_INPUT_BYTE, parse_with};
use myxstream_core::roots::Roots;
use myxstream_core::values::PackageId;
use myxstream_deck_model::codec::deck_state::{Collection, Control};
use myxstream_ipc::codec;
use myxstream_ipc::dto::deck::backup::{BackupPluginIds, MAX_BACKUP_PLUGIN_SETTINGS};
use myxstream_ipc::dto::deck::errors::FileCheck;
use myxstream_plugins::stores::settings::{MAX_SETTINGS_BYTES, Settings, SettingsStore};
use myxstream_store::locks::{LockSet, SettingsStem, SharedWait};
use serde::{Deserialize, Serialize};
use tokio::time::{Duration, Instant, timeout_at};

use crate::engine::actions::nested_controls;
use crate::error::DeckError;
use crate::plugin_host::backend::{ArchiveGlobalWrite, StoreBackend, write_archive_global};

use crate::wire::layout_controls;

const DIRECTORY: &str = "plugin-settings/";
const SCHEMA_VERSION: u8 = 1;
const RESTORE_SETTINGS_BOUND: Duration = Duration::from_secs(5);
// Allow the schema keys and the longest package id in addition to the
// compact object. Whitespace is scanned without adding to the heap charge.
const MEMBER_PARSE_LIMITS: Limits = Limits {
    max_heap_bytes: (MAX_SETTINGS_BYTES + 512) * PARSE_BYTES_PER_INPUT_BYTE,
    ..Limits::IPC
};
const INVALID: DeckError = DeckError::FileContent(FileCheck::BackupConfiguration);
const LIMIT: DeckError = DeckError::FileContent(FileCheck::ArchiveLimits);

pub(super) type Globals = BTreeMap<PackageId, Settings>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    schema_version: u8,
    package_uuid: PackageId,
    global: Settings,
}

pub(crate) struct Outcomes {
    pub(crate) restored: BackupPluginIds,
    pub(crate) replaced: BackupPluginIds,
    pub(crate) failed: BackupPluginIds,
}

pub(super) fn ids(packages: Vec<PackageId>) -> Result<BackupPluginIds, DeckError> {
    BackupPluginIds::new(packages).map_err(|_| LIMIT)
}

fn path(package: &PackageId) -> String {
    format!(
        "{DIRECTORY}{}.json",
        SettingsStem::for_package(package).as_str()
    )
}

fn referenced(collection: &Collection) -> BTreeSet<&PackageId> {
    fn visit<'a>(control: &'a Control, found: &mut BTreeSet<&'a PackageId>) {
        found.insert(&control.action.plugin);
        for child in nested_controls(control) {
            visit(child, found);
        }
    }

    let mut found = BTreeSet::new();
    for profile in collection.profiles.values() {
        for (_, control) in layout_controls(&profile.layout) {
            visit(control, &mut found);
        }
    }
    found
}

pub(super) fn export(
    roots: &Roots,
    collection: Option<&Collection>,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<BackupPluginIds, DeckError> {
    let mut included = Vec::new();
    for package in collection.into_iter().flat_map(referenced) {
        let unreadable = || {
            // clone: the wire error names the referenced package after the export ends.
            DeckError::PluginSettingsUnreadable(package.clone())
        };
        let store = SettingsStore::for_package(roots, package).map_err(|_| unreadable())?;
        let locks = LockSet::shared_existing(roots, [store.lock()], SharedWait::default())
            .map_err(|_| unreadable())?;
        let loaded = store.load(&locks).map_err(|_| unreadable())?;
        let global = loaded.document.global();
        if global.is_empty() {
            continue;
        }
        if included.len() == MAX_BACKUP_PLUGIN_SETTINGS {
            return Err(LIMIT);
        }
        // clone: the archive document and its summary both own the package id.
        let package_uuid = package.clone();
        let document = Document {
            schema_version: SCHEMA_VERSION,
            package_uuid,
            global: global.clone(), // clone: the archive encoder owns the validated store value.
        };
        let bytes = codec::to_vec(&document).map_err(|_| INVALID)?;
        files.insert(path(package), bytes);
        included.push(document.package_uuid);
    }
    ids(included)
}

pub(super) fn admit(
    files: &mut BTreeMap<String, Vec<u8>>,
    collection: &Collection,
) -> Result<Globals, DeckError> {
    let paths: Vec<String> = files
        .range(DIRECTORY.to_owned()..)
        .take_while(|(path, _)| path.starts_with(DIRECTORY))
        .map(|(path, _)| path.to_owned())
        .collect();
    if paths.len() > MAX_BACKUP_PLUGIN_SETTINGS {
        return Err(LIMIT);
    }
    if paths.is_empty() {
        return Ok(BTreeMap::new());
    }
    let referenced = referenced(collection);
    let mut globals = BTreeMap::new();
    for name in paths {
        let bytes = files.remove(&name).ok_or(INVALID)?;
        let value = parse_with(&bytes, MEMBER_PARSE_LIMITS).map_err(|_| INVALID)?;
        let document: Document = codec::decode(&value).map_err(|_| INVALID)?;
        if document.schema_version != SCHEMA_VERSION
            || document.global.is_empty()
            || name != path(&document.package_uuid)
            || !referenced.contains(&document.package_uuid)
        {
            return Err(INVALID);
        }
        globals.insert(document.package_uuid, document.global);
    }
    Ok(globals)
}

pub(super) async fn restore(
    roots: &Roots,
    backend: Option<&Arc<StoreBackend>>,
    globals: Globals,
) -> Result<Outcomes, DeckError> {
    let mut restored = Vec::new();
    let mut replaced = Vec::new();
    let mut failed = Vec::new();
    let deadline = Instant::now() + RESTORE_SETTINGS_BOUND;
    let mut pending = globals.into_iter();
    while Instant::now() < deadline {
        let Some((package, global)) = pending.next() else {
            break;
        };
        let outcome = timeout_at(
            deadline,
            apply_one(roots, backend, &package, global, deadline),
        )
        .await;
        match outcome {
            Ok(Ok(ArchiveGlobalWrite::New)) => restored.push(package),
            Ok(Ok(ArchiveGlobalWrite::Replaced)) => replaced.push(package),
            Ok(Err(())) => failed.push(package),
            Err(_) => {
                failed.push(package);
                break;
            }
        }
    }
    failed.extend(pending.map(|(package, _)| package));
    Ok(Outcomes {
        restored: ids(restored)?,
        replaced: ids(replaced)?,
        failed: ids(failed)?,
    })
}

async fn apply_one(
    roots: &Roots,
    backend: Option<&Arc<StoreBackend>>,
    package: &PackageId,
    global: Settings,
    deadline: Instant,
) -> Result<ArchiveGlobalWrite, ()> {
    if let Some(backend) = backend {
        return backend
            .restore_archive_global(package, global, deadline)
            .await;
    }
    // A service without a provider can still apply a settings file.
    let roots = roots.clone(); // clone: the file worker owns the isolated roots.
    let package = package.clone(); // clone: the reply owns the id separately.
    tokio::task::spawn_blocking(move || {
        write_archive_global(&roots, &package, global, deadline.into_std())
            .map(|(_, outcome)| outcome)
    })
    .await
    .map_err(|_| ())?
    .map_err(|_| ())
}
