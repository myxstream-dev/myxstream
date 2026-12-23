//! Runtime key and dial layers retained independently of plugin connections.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use myxstream_actions::events::ContextBinding;
use myxstream_core::json::{Limits, RootRule, parse_with};
use myxstream_core::values::{Id, PackageId};
use myxstream_deck_model::codec::deck_state::Control;
use myxstream_ipc::types::Revision;
use myxstream_plugins::sdk_provider::display::FeedbackLayouts;
use myxstream_store::atomic::{publish_recovery_copy, read_regular_file};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use super::{PluginPresentation, Snapshot};
use crate::render_scheduler::PluginFeedback;

const SAVE_INTERVAL: Duration = Duration::from_secs(2);
const MAX_DISK_BYTES: usize = 8 * 1024 * 1024;
const MAX_DISK_ENTRIES: usize = 4_096;
const MAX_DISK_IMAGE_BYTES: usize = 16 * 1024;
pub(super) const MAX_STATES: usize = 16;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct KeyStateOverride {
    pub(crate) title: Option<String>,
    #[serde(
        default,
        serialize_with = "serialize_picture",
        deserialize_with = "deserialize_picture"
    )]
    pub(crate) image: Option<Arc<str>>,
    #[serde(skip)]
    pub(crate) raster: Option<Arc<super::PluginPicture>>,
}

#[expect(
    clippy::ref_option,
    reason = "serde passes the complete field by reference"
)]
fn serialize_picture<S: serde::Serializer>(
    picture: &Option<Arc<str>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    picture.as_deref().serialize(serializer)
}

fn deserialize_picture<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Arc<str>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(|picture| picture.map(Arc::from))
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Assignment {
    device: Id,
    profile: Id,
    page: Id,
    context: Id,
    package: PackageId,
    action: String,
}

impl Assignment {
    pub(super) fn from_binding(context: &str, binding: &ContextBinding) -> Option<Self> {
        let location = binding.deployment.as_ref()?;
        Some(Self {
            device: Id::new(binding.device.as_str()).ok()?,
            profile: Id::new(&location.profile).ok()?,
            page: Id::new(&location.page).ok()?,
            context: Id::new(context).ok()?,
            package: PackageId::new(binding.action.plugin.as_str()).ok()?,
            action: binding.action.action.as_str().to_owned(),
        })
    }

    pub(super) fn from_control(device: &Id, profile: &Id, page: &Id, control: &Control) -> Self {
        Self {
            device: device.to_owned(),
            profile: profile.to_owned(),
            page: page.to_owned(),
            context: control.id.clone(), // clone: the assignment outlives the stored control borrow.
            package: control.action.plugin.clone(), // clone: the assignment records its own package identity.
            action: control.action.uuid.as_str().to_owned(),
        }
    }

    fn is_stored(&self, snapshot: &Snapshot) -> bool {
        snapshot
            .catalog
            .state()
            .collections
            .get(&self.device)
            .and_then(|collection| collection.profiles.get(&self.profile))
            .and_then(|profile| profile.layout.page(&self.page))
            .is_some_and(|page| {
                page.keys
                    .iter()
                    .chain(&page.dials)
                    .flatten()
                    .any(|control| {
                        super::provider::control_for_context(control, self.context.as_str())
                            .is_some_and(|control| {
                                control.action.plugin == self.package
                                    && control.action.uuid.as_str() == self.action
                            })
                    })
            })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Entry {
    assignment: Assignment,
    state: u16,
    overrides: Vec<KeyStateOverride>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    feedback: Option<PluginFeedback>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    feedback_version: Option<String>,
    #[serde(skip)]
    lifetime: Option<Revision>,
    #[serde(skip)]
    order: u64,
    #[serde(skip)]
    image_root: Option<PathBuf>,
}

#[derive(Deserialize, Serialize)]
struct Document {
    schema_version: u8,
    entries: Vec<Entry>,
}

#[derive(Debug, Default)]
struct Memory {
    entries: BTreeMap<Id, Arc<Entry>>,
    order: u64,
    flush_due: Option<Instant>,
}

impl Memory {
    fn mark_dirty(&mut self) {
        self.flush_due
            .get_or_insert_with(|| Instant::now() + SAVE_INTERVAL);
    }
}

/// The runtime actor is the sole writer and awaits each publication. A small
/// lock lets the actor's deployment and output helpers share the snapshots
/// through `DeviceRuntime`. Disk work never holds the lock.
#[derive(Debug, Default)]
pub(crate) struct PluginKeys {
    data: Option<PathBuf>,
    memory: Mutex<Memory>,
}

impl PluginKeys {
    pub(crate) async fn open(data: PathBuf) -> Self {
        tokio::task::spawn_blocking(move || match Self::load(&data) {
            Ok(memory) => Self {
                data: Some(data),
                memory: Mutex::new(memory),
            },
            Err(error) => {
                tracing::warn!(%error, "plugin control display store unavailable");
                Self::default()
            }
        })
        .await
        .unwrap_or_default()
    }

    fn load(data: &Path) -> Result<Memory, &'static str> {
        let Some(bytes) = read_regular_file(data, &store_path(data), MAX_DISK_BYTES as u64)
            .map_err(|_| "read")?
        else {
            return Ok(Memory::default());
        };
        parse_with(
            &bytes,
            Limits {
                max_bytes: MAX_DISK_BYTES,
                max_depth: 8,
                max_containers: MAX_DISK_ENTRIES * (MAX_STATES + 4 + 32 * 4) + 2,
                max_string_chars: MAX_DISK_IMAGE_BYTES,
                max_heap_bytes: 64 * 1024 * 1024,
                root: RootRule::Object,
                ..Limits::IPC
            },
        )
        .map_err(|_| "json")?;
        let document: Document = serde_json::from_slice(&bytes).map_err(|_| "decode")?;
        if document.schema_version != 1 || document.entries.len() > MAX_DISK_ENTRIES {
            return Err("header");
        }
        let mut memory = Memory::default();
        for mut entry in document.entries {
            if usize::from(entry.state) >= MAX_STATES
                || entry.overrides.len() > MAX_STATES
                || entry.overrides.iter().any(|state| {
                    state
                        .image
                        .as_ref()
                        .is_some_and(|image| image.len() > MAX_DISK_IMAGE_BYTES)
                })
            {
                return Err("states");
            }
            if let Some(feedback) = entry.feedback.as_mut() {
                if FeedbackLayouts::retained(&feedback.reference, feedback.document.as_deref())
                    .is_none()
                    || feedback.values.len() > 32
                {
                    return Err("feedback");
                }
                feedback.package_root = package_root(data, &entry.assignment.package);
            }
            memory.order += 1;
            entry.order = memory.order;
            if memory
                .entries
                // clone: the lookup key survives moving the loaded entry.
                .insert(entry.assignment.context.clone(), Arc::new(entry))
                .is_some()
            {
                return Err("duplicate context");
            }
        }
        Ok(memory)
    }

    pub(super) fn restore(
        &self,
        assignment: &Assignment,
        presentation: &mut PluginPresentation,
        state_count: usize,
    ) -> bool {
        let memory = self.memory.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = memory
            .entries
            .get(&assignment.context)
            .filter(|entry| entry.assignment == *assignment)
        else {
            return false;
        };
        if usize::from(entry.state) < state_count {
            presentation.state = entry.state;
        }
        presentation.overrides = entry.overrides.iter().take(state_count).cloned().collect();
        // clone: the connection may change its feedback without changing the saved snapshot.
        presentation.feedback.clone_from(&entry.feedback);
        presentation
            .feedback_version
            .clone_from(&entry.feedback_version);
        presentation.image_root = entry
            .image_root
            .as_ref()
            .map(PathBuf::to_owned)
            .or_else(|| {
                self.data
                    .as_ref()
                    .map(|data| package_root(data, &assignment.package))
            });
        true
    }

    pub(super) fn remember(
        &self,
        snapshot: &Snapshot,
        assignment: Assignment,
        display: &PluginPresentation,
    ) {
        if !assignment.is_stored(snapshot) {
            return;
        }
        let mut memory = self.memory.lock().unwrap_or_else(PoisonError::into_inner);
        let lifetime = snapshot.control_lifetime(&assignment.device, &assignment.context);
        memory.order = memory.order.saturating_add(1);
        let order = memory.order;
        let entry = Entry {
            lifetime,
            order,
            state: display.state,
            // clone: the retained layer outlives the deck connection.
            overrides: display.overrides.clone(),
            feedback: display.feedback.clone(), // clone: the store owns feedback independently of the connection.
            feedback_version: display.feedback_version.clone(), // clone: the saved version outlives the deployed display.
            assignment,
            image_root: display.image_root.as_ref().map(PathBuf::to_owned),
        };
        memory
            .entries
            // clone: the updated entry and its lookup key each own the context id.
            .insert(entry.assignment.context.clone(), Arc::new(entry));
        memory.mark_dirty();
    }

    pub(super) fn reconcile(
        &self,
        snapshot: &Snapshot,
        removed_packages: &BTreeSet<PackageId>,
        availability: &crate::render_scheduler::ActionAvailability,
    ) {
        let mut memory = self.memory.lock().unwrap_or_else(PoisonError::into_inner);
        let armed = Self::catalogue_armed(snapshot);
        let before = memory.entries.len();
        memory.entries.retain(|id, entry| {
            let plugin = &entry.assignment.package;
            if removed_packages.contains(plugin) {
                return false;
            }
            if !armed {
                return true;
            }
            let same_lifetime = entry.lifetime.is_none_or(|lifetime| {
                snapshot.control_lifetime(&entry.assignment.device, id) == Some(lifetime)
            });
            same_lifetime
                && !availability.package_removed(plugin)
                && entry.assignment.is_stored(snapshot)
        });
        // A removal also replaces any stale staging image of the shared file.
        if before != memory.entries.len() || !removed_packages.is_empty() {
            memory.mark_dirty();
        }
    }

    pub(super) fn catalogue_armed(snapshot: &Snapshot) -> bool {
        crate::lifecycle::StartupGc::decide(&snapshot.store_problems, false).resources
    }

    pub(super) fn invalidate_dial_layouts(&self, replaced: &BTreeSet<PackageId>) {
        if replaced.is_empty() {
            return;
        }
        let mut memory = self.memory.lock().unwrap_or_else(PoisonError::into_inner);
        let mut changed = false;
        for entry in memory.entries.values_mut() {
            if entry.feedback_version.is_some() && replaced.contains(&entry.assignment.package) {
                // Keep the old document to match compatible item values against the new layout.
                Arc::make_mut(entry).feedback_version = None;
                changed = true;
            }
        }
        if changed {
            memory.mark_dirty();
        }
    }

    pub(super) fn flush_deadline(&self) -> Option<Instant> {
        self.data.as_ref()?;
        self.memory
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .flush_due
    }

    pub(super) fn start_flush(&self) -> Option<tokio::task::JoinHandle<Result<(), &'static str>>> {
        let data = self.data.as_ref()?.to_owned();
        let entries = {
            let mut memory = self.memory.lock().unwrap_or_else(PoisonError::into_inner);
            memory.flush_due.take()?;
            memory.entries.values().cloned().collect::<Vec<_>>()
        };
        Some(tokio::task::spawn_blocking(move || {
            let bytes = disk_copy(entries)?;
            publish_recovery_copy(&data, &store_path(&data), &bytes, MAX_DISK_BYTES as u64)
                .map_err(|_| "write")
        }))
    }

    pub(super) fn finish_flush(
        &self,
        saved: &Result<Result<(), &'static str>, tokio::task::JoinError>,
    ) {
        if !matches!(saved, Ok(Ok(()))) {
            self.memory
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .mark_dirty();
            tracing::warn!("plugin control display store could not be saved");
        }
    }

    pub(super) async fn flush(&self) -> bool {
        if let Some(save) = self.start_flush() {
            let saved = save.await;
            self.finish_flush(&saved);
            matches!(saved, Ok(Ok(())))
        } else {
            // The load failure was reported when the shared store was
            // disarmed. No per-package save is owed for that store.
            true
        }
    }
}

fn store_path(data: &Path) -> PathBuf {
    data.join("plugins/key-display.json")
}

fn package_root(data: &Path, package: &PackageId) -> PathBuf {
    data.join("plugins").join(format!("{package}.sdPlugin"))
}

fn disk_copy(mut entries: Vec<Arc<Entry>>) -> Result<Vec<u8>, &'static str> {
    entries.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.order));
    let mut document = Document {
        schema_version: 1,
        entries: Vec::new(),
    };
    let mut remaining = MAX_DISK_BYTES - 40; // The schema object and array delimiters.
    for entry in entries.iter().take(MAX_DISK_ENTRIES) {
        // clone: strip pixmaps from the disk copy first so text and numbers have priority.
        let feedback = entry.feedback.clone().map(|mut feedback| {
            if let Some(items) = feedback.pixmap_sizes((200, 100)) {
                for key in items.keys() {
                    feedback.write_value(key, None);
                }
            }
            feedback.pictures.clear();
            feedback
        });
        let disk = Entry {
            assignment: entry.assignment.clone(), // clone: the bounded disk copy owns the assignment metadata.
            state: entry.state,
            overrides: entry
                .overrides
                .iter()
                .map(|state| KeyStateOverride {
                    title: state.title.as_ref().map(String::to_owned),
                    image: None,
                    raster: None,
                })
                .collect(),
            feedback,
            feedback_version: entry.feedback_version.clone(), // clone: the bounded disk copy owns its version stamp.
            order: 0,
            lifetime: None,
            image_root: None,
        };
        let size = serde_json::to_vec(&disk).map_err(|_| "encode")?.len() + 1;
        if size > remaining {
            break;
        }
        remaining -= size;
        document.entries.push(disk);
    }
    for (disk, live) in document.entries.iter_mut().zip(&entries) {
        for (disk, live) in disk.overrides.iter_mut().zip(&live.overrides) {
            let encoded = live.raster.as_deref().and_then(encode_picture);
            if let Some(image) = encoded.as_deref().or(live.image.as_deref())
                && use_disk_image_budget(image, 0, &mut remaining)?
            {
                disk.image = Some(Arc::from(image));
            }
        }
        if let (Some(disk), Some(live)) = (disk.feedback.as_mut(), live.feedback.as_ref())
            && let Some(items) = live.pixmap_sizes((200, 100))
        {
            for key in items.keys() {
                let encoded = live
                    .pictures
                    .get(key)
                    .map(Arc::as_ref)
                    .and_then(encode_picture);
                let value = live.values.get(key).and_then(|fields| fields.get("value"));
                if let Some(image) = encoded
                    .as_deref()
                    .or_else(|| value.and_then(serde_json::Value::as_str))
                    && !image.starts_with(super::RUNTIME_PIXMAP_PREFIX)
                    && use_disk_image_budget(image, 9, &mut remaining)?
                // "value": plus an item field delimiter.
                {
                    disk.write_value(key, Some(image));
                }
            }
        }
    }
    document.entries.reverse();
    serde_json::to_vec(&document).map_err(|_| "encode")
}

fn encode_picture(picture: &super::PluginPicture) -> Option<String> {
    let bytes = myxstream_render::encode_preview_png(picture.raster()).ok()?;
    let encoded = data_encoding::BASE64.encode(&bytes);
    Some(format!("data:image/png;base64,{encoded}"))
}

fn use_disk_image_budget(
    image: &str,
    field_bytes: usize,
    remaining: &mut usize,
) -> Result<bool, &'static str> {
    if image.len() > MAX_DISK_IMAGE_BYTES {
        return Ok(false);
    }
    let size = serde_json::to_vec(image).map_err(|_| "encode")?.len() + field_bytes;
    if size > *remaining {
        return Ok(false);
    }
    *remaining -= size;
    Ok(true)
}
