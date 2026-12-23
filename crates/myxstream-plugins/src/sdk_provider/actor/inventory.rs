//! Stored inventory, stable tokens and hidden settings-only contexts.

use std::collections::{HashMap, HashSet};

use myxstream_actions::ContextId;
use myxstream_actions::events::{ContextBinding, ControlSettingsTarget, StoredContextBinding};
use myxstream_core::secret::Secret;
use myxstream_core::values::Id;

use super::super::control_settings::{ControlValues, exposed_resources};
use super::{Actor, Device, Live, Running};
use crate::protocol::outbound::Coordinates;
use crate::session::SessionControl;
use crate::stores::settings::Settings;
use crate::tokens;

impl Actor {
    pub(super) fn update_stored_contexts(&mut self, bindings: Vec<StoredContextBinding>) {
        let Some(key) = &self.context_key else {
            return;
        };
        // The control id can recur in other profiles and on other devices.
        let previous_tokens: HashMap<_, _> = self
            .stored_contexts
            .iter()
            .filter(|_| !bindings.is_empty())
            .flatten()
            .map(|(token, entry)| {
                (
                    stored_identity(&entry.context, &entry.binding),
                    token.as_str(),
                )
            })
            .collect();
        let stored: HashMap<_, _> = bindings
            .into_iter()
            .map(|entry| {
                let identity = stored_identity(&entry.context, &entry.binding);
                let plugin = previous_tokens.get(&identity).map_or_else(
                    || tokens::context(key.expose(), identity),
                    |token| (*token).to_owned(),
                );
                (plugin, entry)
            })
            .collect();
        // A deleted visible context stays in the appearance table until its
        // ordered willDisappear. It loses command admission immediately.
        self.contexts.retain(|_, live| {
            if let Some(entry) = stored.get(&live.token) {
                live.values.refresh_stored(
                    settings_target(&entry.context, &entry.binding),
                    &entry.binding.settings,
                );
            } else if !live.visible {
                self.by_plugin.remove(&live.token);
                return false;
            }
            true
        });
        let inventory_changed = self.stored_contexts.as_ref().is_none_or(|previous| {
            previous.len() != stored.len() || previous.keys().any(|key| !stored.contains_key(key))
        });
        self.stored_contexts = Some(stored);
        if inventory_changed {
            self.publish_inventory();
        }
    }

    fn publish_inventory(&mut self) {
        let Some(stored) = &self.stored_contexts else {
            return;
        };
        let mut by_package = HashMap::<&str, Vec<_>>::new();
        let mut publications = Vec::new();
        for (id, running) in &self.installations {
            if running.registered {
                by_package
                    .entry(running.profile.package.as_str())
                    .or_default()
                    .push((publications.len(), running));
                publications.push((id.to_owned(), HashSet::new()));
            }
        }
        match publications.as_slice() {
            [] => return,
            [(installation, _)] => return self.publish_stored_contexts(installation),
            _ => {}
        }
        for (token, entry) in stored {
            if let Some(destinations) = by_package.get(entry.binding.action.plugin.as_str()) {
                for &(index, running) in destinations {
                    if owned_by(running, &entry.binding)
                        && let Some((_, tokens)) = publications.get_mut(index)
                    {
                        // clone: each session owns its set of admitted tokens.
                        tokens.insert(token.clone());
                    }
                }
            }
        }
        // Send empty sets too: an installation may have lost its last control.
        for (installation, tokens) in publications {
            self.queue(&installation, SessionControl::StoredContexts(tokens));
        }
    }

    pub(super) fn publish_stored_contexts(&mut self, installation: &Id) {
        let Some(stored) = &self.stored_contexts else {
            return;
        };
        let Some(running) = self.installations.get(installation) else {
            return;
        };
        let tokens = stored
            .iter()
            .filter(|(_, entry)| owned_by(running, &entry.binding))
            // clone: the session owns its copy of the package inventory.
            .map(|(plugin, _)| plugin.clone())
            .collect();
        self.queue(installation, SessionControl::StoredContexts(tokens));
    }

    /// Materialises a settings-only context when a restarted plugin uses a
    /// saved token for a control that has not yet appeared in this run.
    pub(super) async fn hidden_context(
        &mut self,
        installation: &Id,
        plugin: &str,
    ) -> Option<ContextId> {
        let entry = self.stored_contexts.as_ref()?.get(plugin)?;
        let binding = &entry.binding;
        let running = self.installations.get(installation)?;
        if !owned_by(running, binding) {
            return None;
        }
        // A profile may use the same local control id as another profile.
        // Hidden settings replies use their own host-side address.
        let context = ContextId::new(format!("@stored/{plugin}"));
        let action = binding.action.action.as_str().to_owned();
        let info = running.actions.get(&action)?;
        let device = binding.device.as_str();
        let wire_device = self.devices.get(device).map_or(device, Device::wire_id);
        let resources = exposed_resources(
            running.profile.package_root.clone(), // clone: the worker checks paths below the package root.
            binding.resources.clone(), // clone: the worker owns the references while it resolves them.
        )
        .await;
        let mut values = ControlValues::default();
        values.adopt(
            settings_target(&entry.context, binding),
            Settings::from_serialize(&binding.settings).unwrap_or_default(),
            resources,
        );
        self.contexts.insert(
            context.clone(), // clone: the index and return value both name this hidden context.
            Live {
                installation: installation.to_owned(),
                plugin: Some(plugin.to_owned()),
                visible: false,
                token: plugin.to_owned(),
                action,
                controller: binding.controller,
                device: device.to_owned(),
                wire_device: wire_device.to_owned(),
                page: binding
                    .deployment
                    .as_ref()
                    .map(|deployment| deployment.page.clone()), // clone: the hidden context retains its own page label.
                coordinates: Coordinates {
                    column: binding.position.column,
                    row: binding.position.row,
                },
                values,
                layout: info.layout.clone(), // clone: the context owns the manifest default it started with.
                state: binding
                    .state
                    .unwrap_or_default()
                    .min(info.states.saturating_sub(1)),
                states: info.states,
                is_in_multi_action: binding.is_in_multi_action,
                automatic: info.automatic,
                key_claimed: false,
                dial_pressed: false,
                title: None,
                inspector: None,
            },
        );
        self.by_plugin.insert(plugin.to_owned(), context.clone()); // clone: the returned context is also indexed by token.
        Some(context)
    }
}

pub(super) fn stored_token(
    key: &Secret<[u8; 32]>,
    context: &ContextId,
    binding: &ContextBinding,
) -> String {
    tokens::context(key.expose(), stored_identity(context, binding))
}

fn stored_identity<'a>(context: &'a ContextId, binding: &'a ContextBinding) -> [&'a str; 5] {
    [
        binding.device.as_str(),
        binding
            .deployment
            .as_ref()
            .map_or("", |deployed| deployed.profile.as_str()),
        context.deployment_parts().1,
        binding.action.plugin.as_str(),
        binding.action.action.as_str(),
    ]
}

fn owned_by(running: &Running, binding: &ContextBinding) -> bool {
    running.profile.package.as_str() == binding.action.plugin.as_str()
        && running.profile.admitted.contains(&(
            binding.action.action.as_str().to_owned(),
            binding.controller,
        ))
}

pub(super) fn settings_target(
    context: &ContextId,
    binding: &ContextBinding,
) -> Option<ControlSettingsTarget> {
    let deployed = binding.deployment.as_ref()?;
    Some(ControlSettingsTarget {
        device: binding.device.clone(), // clone: the target can outlive the binding.
        profile: deployed.profile.clone(), // clone: the target can outlive the binding.
        control: ContextId::new(context.deployment_parts().1),
        action: binding.action.clone(), // clone: the target can outlive the binding.
    })
}
