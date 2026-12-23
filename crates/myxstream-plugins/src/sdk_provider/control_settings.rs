//! SDK control settings and catalogue acknowledgements.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use myxstream_actions::events::{
    ControlSettingsTarget, OutputCommand, PictureBudget, ProviderCommand,
};
use myxstream_actions::{ContextId, Settings as Map};
use myxstream_ipc::codec::Value;
use myxstream_ipc::types::JsonObject;

use super::actor::Actor;
use super::display::open_installed_file;
use super::writer::Origin;
use crate::protocol::outbound::Outbound;
use crate::stores::settings::Settings;

#[derive(Debug)]
enum Change {
    Settings(Settings, Origin),
    Resources(ResourceValues),
}

#[derive(Debug, Default)]
pub(super) struct ResourceValues {
    paths: Map,
    exposed: JsonObject,
}

#[derive(Debug, Default)]
pub(super) struct ControlValues {
    pub(super) target: Option<ControlSettingsTarget>,
    saved_settings: Settings,
    saved_resources: ResourceValues,
    pending: VecDeque<(u64, Change)>,
    warned: bool,
}

impl ControlValues {
    pub(super) fn adopt(
        &mut self,
        target: Option<ControlSettingsTarget>,
        settings: Settings,
        resources: ResourceValues,
    ) {
        self.target = target;
        self.saved_settings = settings;
        self.saved_resources = resources;
    }

    pub(super) fn refresh_stored(&mut self, target: Option<ControlSettingsTarget>, settings: &Map) {
        self.target = target;
        self.saved_settings = if settings.is_empty() {
            Settings::empty()
        } else {
            Settings::from_serialize(settings).unwrap_or_default()
        };
    }

    pub(super) fn settings(&self) -> &Settings {
        self.pending
            .iter()
            .rev()
            .find_map(|(_, value)| match value {
                Change::Settings(settings, _) => Some(settings),
                Change::Resources(_) => None,
            })
            .unwrap_or(&self.saved_settings)
    }

    pub(super) fn resources(&self) -> &JsonObject {
        &self.resource_values().exposed
    }

    fn resource_values(&self) -> &ResourceValues {
        self.pending
            .iter()
            .rev()
            .find_map(|(_, value)| match value {
                Change::Resources(resources) => Some(resources),
                Change::Settings(_, _) => None,
            })
            .unwrap_or(&self.saved_resources)
    }

    fn refused(&mut self) {
        if !self.warned {
            self.warned = true;
            tracing::warn!("a plugin control settings or resource write was refused");
        }
    }
}

impl Actor {
    pub(super) fn queue_instance(
        &mut self,
        context: &ContextId,
        settings: Settings,
        origin: Origin,
    ) -> bool {
        let map = settings
            .to_serde_value()
            .as_object()
            .cloned()
            .unwrap_or_default();
        self.queue_control_write(
            context,
            Change::Settings(settings, origin),
            |target, write_id| OutputCommand::SetSettings {
                target,
                write_id,
                settings: map,
            },
        )
    }

    pub(super) async fn queue_resources(
        &mut self,
        installation: &myxstream_core::values::Id,
        context: &ContextId,
        paths: Vec<(String, Value)>,
    ) {
        let Some(running) = self.installations.get(installation) else {
            return;
        };
        // clone: the blocking worker owns the installed root while validating paths.
        let root = running.profile.package_root.clone();
        let converted = tokio::task::spawn_blocking(move || relative_resources(&root, paths))
            .await
            .ok()
            .flatten();
        let Some((resources, exposed)) = converted else {
            if let Some(live) = self.contexts.get_mut(context) {
                live.values.refused();
            }
            return;
        };
        self.queue_control_write(
            context,
            Change::Resources(ResourceValues {
                paths: resources.clone(), // clone: the SDK retains its optimistic resource map.
                exposed,
            }),
            |target, write_id| OutputCommand::SetResources {
                target,
                write_id,
                resources,
            },
        );
    }

    fn queue_control_write(
        &mut self,
        context: &ContextId,
        change: Change,
        command: impl FnOnce(ControlSettingsTarget, u64) -> OutputCommand,
    ) -> bool {
        let Some(live) = self.contexts.get_mut(context) else {
            return false;
        };
        // clone: the runtime command owns its deployment identity.
        let Some(target) = live.values.target.clone() else {
            live.values.refused();
            return false;
        };
        let write_id = self.write_id.saturating_add(1);
        if live.values.pending.len() >= super::COMMANDS
            || self
                .commands
                .try_send(ProviderCommand {
                    context: context.to_owned(),
                    command: command(target, write_id),
                    picture_budget: PictureBudget::default(),
                })
                .is_err()
        {
            live.values.refused();
            return false;
        }
        self.write_id = write_id;
        live.values.pending.push_back((write_id, change));
        true
    }

    pub(super) fn control_settings_stored(
        &mut self,
        context: &ContextId,
        write_id: u64,
        stored: bool,
    ) {
        let Some(live) = self.contexts.get_mut(context) else {
            return;
        };
        // Runtime acknowledgements are ordered. A later one retires any
        // earlier writes whose acknowledgements could not be delivered.
        while live
            .values
            .pending
            .front()
            .is_some_and(|(id, _)| *id < write_id)
        {
            live.values.pending.pop_front();
            live.values.refused();
        }
        let Some((_, change)) = live.values.pending.pop_front_if(|(id, _)| *id == write_id) else {
            return;
        };
        if !stored {
            live.values.refused();
            return;
        }
        let origin = match change {
            Change::Resources(resources) => {
                live.values.saved_resources = resources;
                return;
            }
            Change::Settings(settings, origin) => {
                live.values.saved_settings = settings;
                origin
            }
        };
        self.notify_control_settings(context, &origin);
    }

    pub(super) fn runtime_settings(&mut self, context: &ContextId, settings: &Map) -> bool {
        let Ok(settings) = Settings::from_serialize(settings) else {
            return false;
        };
        let Some(live) = self.contexts.get_mut(context) else {
            return false;
        };
        live.values.saved_settings = settings;
        self.notify_control_settings(context, &Origin::Runtime);
        true
    }

    fn notify_control_settings(&mut self, context: &ContextId, origin: &Origin) {
        let event = |instance, live: &super::actor::Live| {
            let mut payload = Self::payload(live);
            payload.settings.clone_from(&live.values.saved_settings);
            if payload.resources.is_some() {
                // clone: the outgoing event owns the acknowledged resources.
                payload.resources = Some(live.values.saved_resources.exposed.clone());
            }
            Outbound::DidReceiveSettings(instance, payload)
        };
        match origin {
            Origin::Plugin => self.send_to_inspector_of(context, event),
            Origin::Inspector(session) => {
                self.count_settings_change(session);
                self.send_live(context, event);
            }
            Origin::Runtime => {
                self.send_live(context, event);
            }
        }
    }

    pub(super) fn answer_settings(&mut self, context: &ContextId, origin: &Origin) {
        match origin {
            Origin::Inspector(session) => {
                let frame = self.contexts.get(context).and_then(|live| {
                    Outbound::DidReceiveSettings(Self::instance(live)?, Self::payload(live))
                        .encode_for(crate::capabilities::Kind::PageEvent)
                        .ok()
                });
                if let Some(frame) = frame {
                    self.deliver_to_inspector(session, frame);
                }
            }
            Origin::Plugin | Origin::Runtime => {
                self.send_live(context, |instance, live| {
                    Outbound::DidReceiveSettings(instance, Self::payload(live))
                });
            }
        }
    }

    pub(super) async fn answer_resources(
        &mut self,
        context: &ContextId,
        request_id: Option<String>,
    ) {
        let Some(live) = self.contexts.get(context) else {
            return;
        };
        let Some(running) = self.installations.get(&live.installation) else {
            return;
        };
        let resources = exposed_resources(
            // clone: the resource worker owns the package root while resolving paths.
            running.profile.package_root.clone(),
            // clone: the live context keeps the raw references to resolve again later.
            live.values.resource_values().paths.clone(),
        )
        .await;
        self.send_live(context, |instance, live| {
            let mut payload = Self::payload(live);
            payload.resources = Some(resources.exposed);
            Outbound::DidReceiveResources(instance, payload, request_id)
        });
    }
}

pub(super) async fn exposed_resources(root: PathBuf, paths: Map) -> ResourceValues {
    let exposed = if paths.is_empty() {
        JsonObject::default()
    } else {
        let requested = paths.clone(); // clone: the worker consumes its map while the context keeps the raw paths.
        tokio::task::spawn_blocking(move || {
            let Some(root) = resolved_root(&root) else {
                return JsonObject::default();
            };
            let values: Map = requested
                .into_iter()
                .filter_map(|(name, value)| {
                    let path = value.as_str()?;
                    Some((name, checked_path(&root, path)?))
                })
                .collect();
            JsonObject::from_serialize(&values).unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    };
    ResourceValues { paths, exposed }
}

fn relative_resources(root: &Path, paths: Vec<(String, Value)>) -> Option<(Map, JsonObject)> {
    if paths.is_empty() {
        return Some((Map::new(), JsonObject::default()));
    }
    if paths.len() > 64 {
        return None;
    }
    let resolved = resolved_root(root)?;
    let mut relative = Map::new();
    let mut exposed = Map::new();
    for (name, value) in paths {
        let Value::String(path) = value else {
            return None;
        };
        let path = Path::new(&path);
        let path = if path.is_absolute() {
            path.strip_prefix(root)
                .or_else(|_| path.strip_prefix(&resolved))
                .ok()?
        } else {
            path
        }
        .to_str()?;
        let path = myxstream_core::values::normalise_control_resource_path(path)?;
        let absolute = checked_path(&resolved, &path)?;
        exposed.insert(name.clone(), absolute); // clone: both the persisted and exposed resources use this name.
        relative.insert(name, serde_json::Value::String(path.into_owned()));
    }
    Some((relative, JsonObject::from_serialize(&exposed).ok()?))
}

fn resolved_root(root: &Path) -> Option<PathBuf> {
    if !std::fs::symlink_metadata(root).ok()?.is_dir() {
        return None;
    }
    Some(root.parent()?.canonicalize().ok()?.join(root.file_name()?))
}

fn checked_path(root: &Path, path: &str) -> Option<serde_json::Value> {
    open_installed_file(root, path).ok()?;
    Some(serde_json::Value::String(
        root.join(path).to_str()?.to_owned(),
    ))
}
