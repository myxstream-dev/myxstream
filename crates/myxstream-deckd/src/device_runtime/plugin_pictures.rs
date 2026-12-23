//! Deferred SDK picture admission and ordered application.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use myxstream_actions::events::{DisplayTarget, OutputCommand, PictureBudget, ProviderCommand};
use myxstream_artwork::Raster;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;

use super::plugin_keys::{Assignment, MAX_STATES};
use super::provider::{runtime_descriptor, stored_plugin_control, wire_kind};
use super::{
    DeviceRuntime, PluginPresentation, RenderScheduler, RuntimeConnection, SlotKind, Snapshot,
    plugin_image_size,
};

const RETAINED_BYTES: usize = 64 * 1024 * 1024;
// SDK picture paths cannot contain NUL. Only the runtime can supply this value.
pub(crate) const RUNTIME_PIXMAP_PREFIX: &str = "\0pixmap:";

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum PluginPictureField {
    State(usize),
    Pixmap(String),
}

#[derive(Debug)]
pub(crate) struct PluginPicture {
    raster: Arc<Raster>,
    _bytes: OwnedSemaphorePermit,
}

impl PartialEq for PluginPicture {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.raster, &other.raster)
    }
}

impl Eq for PluginPicture {}

impl PluginPicture {
    pub(crate) fn raster(&self) -> &Raster {
        &self.raster
    }

    pub(crate) fn shared_raster(&self) -> Arc<Raster> {
        Arc::clone(&self.raster) // clone: face composition shares the retained pixels.
    }
}

#[derive(Debug)]
pub(super) struct PictureJobs {
    pub(super) tasks: JoinSet<PictureResult>,
    waiting: BTreeMap<u64, PictureWork>,
    retained: Arc<Semaphore>,
    next_stamp: u64,
}

impl Default for PictureJobs {
    fn default() -> Self {
        Self {
            tasks: JoinSet::new(),
            waiting: BTreeMap::new(),
            retained: Arc::new(Semaphore::new(RETAINED_BYTES)),
            next_stamp: 0,
        }
    }
}

#[derive(Debug)]
pub(super) struct PictureResult {
    device: String,
    context: String,
    stamp: u64,
    pictures: Vec<(Vec<PluginPictureField>, PictureValue)>,
}

#[derive(Debug)]
enum PictureValue {
    Reset,
    Empty,
    Image(Arc<PluginPicture>),
}

#[derive(Debug)]
struct PictureWork {
    inputs: Vec<PictureInput>,
    result: PictureResult,
    budget: PictureBudget,
}

#[derive(Debug)]
struct PictureInput {
    fields: Vec<PluginPictureField>,
    source: Option<String>,
    size: (u32, u32),
    root: PathBuf,
}

impl PictureJobs {
    pub(super) fn receive(
        &mut self,
        runtime: &DeviceRuntime,
        snapshot: &Snapshot,
        connections: &mut BTreeMap<String, RuntimeConnection>,
        mut command: ProviderCommand,
    ) -> Option<ProviderCommand> {
        let (scope, context) = command.context.deployment_parts();
        let picture = match &mut command.command {
            OutputCommand::SetImage {
                target: DisplayTarget::Software,
                ..
            } => return None,
            OutputCommand::SetImage { .. } | OutputCommand::SetFeedback { .. } => true,
            _ => false,
        };
        if !picture {
            return Some(command);
        }
        let (device, connection) = connections.iter_mut().find(|(_, connection)| {
            scope.is_none_or(|device| device == connection.device_id.as_str())
                && connection.contexts.contains_key(context)
        })?;
        let &(kind, index) = connection.context_slots.get(context)?;
        let size = plugin_image_size(
            runtime_descriptor(connection),
            connection.virtual_key_size,
            connection.virtual_device,
            wire_kind(kind),
        )?;
        let display = connection.plugin_presentations.get(context)?;
        let mut states = display.manifest_states.len();
        if kind == SlotKind::Key && states == 0 {
            states = runtime
                .with_plugin_ownership(&connection.device_id, |ownership| {
                    stored_plugin_control(snapshot, connection, ownership, context, (kind, index))
                        .map_or(0, |control| control.states.len())
                })
                .ok()?;
        }
        let (mut inputs, keep_command) =
            picture_inputs(&mut command.command, display, kind, states, size)?;

        if !inputs.is_empty() {
            let display = Arc::make_mut(connection.plugin_presentations.get_mut(context)?);
            self.next_stamp = self.next_stamp.saturating_add(1);
            let stamp = self.next_stamp;
            for field in inputs.iter().flat_map(|input| &input.fields) {
                if let Some(previous) = display.picture_stamps.insert(field.to_owned(), stamp) {
                    self.supersede(previous, field);
                }
            }
            let mut result = PictureResult {
                device: device.to_owned(),
                context: context.to_owned(),
                stamp,
                pictures: Vec::new(),
            };
            inputs.retain_mut(|input| {
                let value = match input.source.as_deref() {
                    None => PictureValue::Reset,
                    Some(source) if source.trim().is_empty() => PictureValue::Empty,
                    Some(_) => return true,
                };
                result
                    .pictures
                    .push((std::mem::take(&mut input.fields), value));
                false
            });
            result.apply(runtime, snapshot, connection);
            if !inputs.is_empty() {
                result.pictures.clear();
                let budget = std::mem::take(&mut command.picture_budget);
                self.waiting.insert(
                    stamp,
                    PictureWork {
                        inputs,
                        result,
                        budget,
                    },
                );
            }
        }
        keep_command.then_some(command)
    }

    fn supersede(&mut self, stamp: u64, field: &PluginPictureField) {
        if let Some(work) = self.waiting.get_mut(&stamp) {
            work.inputs.retain_mut(|input| {
                input.fields.retain(|candidate| candidate != field);
                !input.fields.is_empty()
            });
            if work.inputs.is_empty() {
                self.waiting.remove(&stamp);
            }
        }
    }

    pub(super) fn start_ready(
        &mut self,
        renderer: &Arc<RenderScheduler>,
        connections: &BTreeMap<String, RuntimeConnection>,
    ) {
        while self.tasks.len() < crate::assets::MAX_CONCURRENT_DECODES {
            let Some((
                stamp,
                PictureWork {
                    mut inputs,
                    mut result,
                    budget,
                },
            )) = self.waiting.pop_first()
            else {
                return;
            };
            let Some(display) = connections
                .get(&result.device)
                .and_then(|connection| connection.plugin_presentations.get(&result.context))
            else {
                continue;
            };
            inputs.retain_mut(|input| {
                input
                    .fields
                    .retain(|field| display.picture_stamps.get(field) == Some(&stamp));
                !input.fields.is_empty()
            });
            if inputs.is_empty() {
                continue;
            }
            let renderer = Arc::clone(renderer); // clone: the worker uses the shared decoder.
            let retained = Arc::clone(&self.retained); // clone: raster permits stay with retained results.
            self.tasks.spawn_blocking(move || {
                let _budget = budget;
                result.pictures = inputs
                    .into_iter()
                    .filter_map(|input| {
                        let source = input.source.as_deref()?;
                        let raster = renderer.decode_plugin_picture(
                            &result.context,
                            source,
                            &input.root,
                            input.size,
                        )?;
                        let bytes = u32::try_from(raster.as_rgba8().len()).ok()?;
                        // clone: each distinct admitted update owns its byte charge.
                        let Ok(bytes) = Arc::clone(&retained).try_acquire_many_owned(bytes) else {
                            renderer.refuse_plugin_picture(&result.context, source, &input.root);
                            return None;
                        };
                        Some((
                            input.fields,
                            PictureValue::Image(Arc::new(PluginPicture {
                                raster,
                                _bytes: bytes,
                            })),
                        ))
                    })
                    .collect();
                result
            });
        }
    }

    pub(super) fn complete(
        result: &PictureResult,
        runtime: &DeviceRuntime,
        snapshot: &Snapshot,
        connections: &mut BTreeMap<String, RuntimeConnection>,
    ) {
        if let Some(connection) = connections.get_mut(&result.device) {
            result.apply(runtime, snapshot, connection);
        }
    }

    pub(super) fn shutdown(&mut self) {
        self.waiting.clear();
    }
}

fn picture_inputs(
    command: &mut OutputCommand,
    display: &PluginPresentation,
    kind: SlotKind,
    states: usize,
    size: (u32, u32),
) -> Option<(Vec<PictureInput>, bool)> {
    let mut inputs = Vec::new();
    let mut keep_command = false;
    match command {
        OutputCommand::SetImage {
            image,
            state,
            package_root,
            ..
        } if kind == SlotKind::Key => {
            let states = states.min(MAX_STATES);
            let indices = match *state {
                Some(state) if usize::from(state) < states => {
                    usize::from(state)..usize::from(state) + 1
                }
                Some(_) => {
                    tracing::debug!("provider picture state out of range");
                    return None;
                }
                None => 0..states,
            };
            if !indices.is_empty() {
                inputs.push(PictureInput {
                    fields: indices.map(PluginPictureField::State).collect(),
                    source: image.take(),
                    size,
                    root: package_root.to_owned(),
                });
            }
        }
        OutputCommand::SetImage {
            image,
            package_root,
            ..
        } if kind == SlotKind::Dial => {
            if let Some(feedback) = &display.feedback
                && let Some(size) = feedback.pixmap_sizes(size)?.remove("icon").flatten()
            {
                inputs.push(PictureInput {
                    fields: vec![PluginPictureField::Pixmap("icon".to_owned())],
                    source: image.take().filter(|image| !image.trim().is_empty()),
                    size,
                    root: package_root.to_owned(),
                });
            }
        }
        OutputCommand::SetFeedback {
            values,
            package_root,
        } if kind == SlotKind::Dial => {
            let feedback = display.feedback.as_ref()?;
            for (key, size) in feedback.pixmap_sizes(size)? {
                let Some(fields) = values
                    .get_mut(&key)
                    .and_then(serde_json::Value::as_object_mut)
                else {
                    continue;
                };
                if let Some(serde_json::Value::String(source)) = fields.remove("value")
                    && let Some(size) = size
                {
                    inputs.push(pixmap(&key, source, size, package_root));
                }
            }
            values.retain(|_, value| value.as_object().is_some_and(|fields| !fields.is_empty()));
            keep_command = !values.is_empty();
        }
        _ => {}
    }

    Some((inputs, keep_command))
}

fn pixmap(key: &str, source: String, size: (u32, u32), root: &Path) -> PictureInput {
    PictureInput {
        fields: vec![PluginPictureField::Pixmap(key.to_owned())],
        source: Some(source),
        size,
        root: root.to_owned(),
    }
}

impl PictureResult {
    fn apply(
        &self,
        runtime: &DeviceRuntime,
        snapshot: &Snapshot,
        connection: &mut RuntimeConnection,
    ) {
        let context = self.context.as_str();
        let Some(display) = connection.plugin_presentations.get_mut(context) else {
            return;
        };
        let display = Arc::make_mut(display);
        let mut changed = false;
        for (fields, picture) in &self.pictures {
            for field in fields {
                if display.picture_stamps.get(field) != Some(&self.stamp) {
                    continue;
                }
                display.picture_stamps.remove(field);
                match field {
                    PluginPictureField::State(index) => {
                        if display.overrides.len() <= *index {
                            display.overrides.resize_with(index + 1, Default::default);
                        }
                        if let Some(state) = display.overrides.get_mut(*index) {
                            let next = match picture {
                                PictureValue::Image(picture) => Some(picture),
                                PictureValue::Empty | PictureValue::Reset => None,
                            };
                            changed |=
                                state.image.take().is_some() || state.raster.as_ref() != next;
                            // clone: the key retains the worker's decoded picture.
                            state.raster = next.map(Arc::clone);
                        }
                    }
                    PluginPictureField::Pixmap(key) => {
                        let Some(feedback) = display.feedback.as_mut() else {
                            continue;
                        };
                        match picture {
                            PictureValue::Image(picture) => {
                                feedback.write_value(
                                    key,
                                    Some(&format!("{RUNTIME_PIXMAP_PREFIX}{key}")),
                                );
                                // clone: the dial presentation keeps the worker's decoded picture.
                                let picture = Arc::clone(picture);
                                feedback.pictures.insert(key.to_owned(), picture);
                                changed = true;
                            }
                            PictureValue::Reset | PictureValue::Empty => {
                                let value = matches!(picture, PictureValue::Empty).then_some("");
                                changed |= feedback.write_value(key, value);
                                changed |= feedback.pictures.remove(key).is_some();
                            }
                        }
                    }
                }
            }
        }
        if changed {
            connection.arm_plugin_draw();
            if let Some(binding) = connection.context_bindings.get(context)
                && let Some(assignment) = Assignment::from_binding(context, binding)
                && let Some(display) = connection.plugin_presentations.get(context)
            {
                runtime.plugin_keys.remember(snapshot, assignment, display);
            }
        }
    }
}

#[cfg(test)]
mod impl_tests;
