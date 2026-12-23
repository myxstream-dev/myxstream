//! Runtime delivery, context appearances, titles and input edges.

use myxstream_actions::events::{ContextBinding, InputEvent, OutputCommand};
use myxstream_actions::provider::Consumed;
use myxstream_actions::{ContextId, Controller, Error};
use myxstream_core::values::{Id, PackageId};
use myxstream_ipc::codec::{Number, Value};
use myxstream_ipc::types::JsonObject;

use super::super::control_settings::{ControlValues, exposed_resources};
use super::super::display::FeedbackLayouts;
use super::inventory::{settings_target, stored_token};
use super::{Actor, Device, FEEDBACK_BYTES, Live, device_type, read_layout};
use crate::protocol::firewall::ContextEntry;
use crate::protocol::inbound::as_object;
use crate::protocol::outbound::{
    Coordinates, DeviceInfo, DialPayload, Instance, InstancePayload, Outbound, TitlePayload,
    title_parameters,
};
use crate::session::SessionControl;
use crate::stores::settings::Settings;

/// One input edge for the plugin.
#[derive(Clone, Copy, Debug)]
enum Edge {
    KeyDown,
    /// `Some(state)` when the host selected a new state.
    KeyUp(Option<u16>),
    DialDown,
    DialUp,
    Rotate(i32, bool),
    /// `tapPos`, `hold`.
    Touch([u16; 2], bool),
}

impl Actor {
    pub(in crate::sdk_provider) fn instance(live: &Live) -> Option<Instance> {
        Some(Instance {
            // clone: the event owns copies of the context's names.
            action: live.action.clone(),
            context: live.plugin.clone()?, // clone: the new value owns its copy.
            device: live.wire_device.clone(), // clone: the event owns the wire device id.
        })
    }

    pub(in crate::sdk_provider) fn payload(live: &Live) -> InstancePayload {
        InstancePayload {
            // clone: the event owns a copy of the settings.
            settings: live.values.settings().to_owned(),
            coordinates: live.coordinates,
            controller: live.controller,
            state: live.state,
            is_in_multi_action: live.is_in_multi_action,
            user_desired_state: None,
            resources: Some(live.values.resources().to_owned()), // clone: each event owns the resource object.
        }
    }

    fn dial_payload(live: &Live) -> DialPayload {
        DialPayload {
            // clone: the event owns a copy of the settings.
            settings: live.values.settings().to_owned(),
            coordinates: live.coordinates,
            // clone: each event owns the current resource object.
            resources: Some(live.values.resources().to_owned()),
        }
    }

    /// Sends an instance event built from the live context.
    pub(in crate::sdk_provider) fn send_live(
        &mut self,
        context: &ContextId,
        build: impl FnOnce(Instance, &Live) -> Outbound,
    ) -> bool {
        let Some(live) = self.contexts.get(context) else {
            return false;
        };
        let Some(instance) = Self::instance(live) else {
            return false;
        };
        let event = build(instance, live);
        // clone: the installation id outlives the borrow of the context.
        let installation = live.installation.clone();
        self.send_plugin(&installation, event);
        true
    }

    // -----------------------------------------------------------------
    // Delivery from the runtime
    // -----------------------------------------------------------------

    pub(super) async fn deliver(
        &mut self,
        context: &ContextId,
        event: InputEvent,
    ) -> Result<Consumed, Error> {
        Ok(match event {
            InputEvent::WillAppear(binding) => self.will_appear(context, &binding).await,
            InputEvent::WillDisappear | InputEvent::WillHide => self.will_disappear(context),
            InputEvent::StoredContextsChanged(stored) => {
                self.update_stored_contexts(stored);
                Consumed::No
            }
            InputEvent::TitleParametersChanged(value) => self.title_changed(context, &value)?,
            InputEvent::SettingsChanged(settings) => {
                if self.runtime_settings(context, &settings) {
                    Consumed::Yes
                } else {
                    Consumed::No
                }
            }
            InputEvent::ControlSettingsStored { write_id, stored } => {
                self.control_settings_stored(context, write_id, stored);
                Consumed::No
            }
            InputEvent::DeviceConnected(info) => {
                self.devices.insert(
                    info.id.as_str().to_owned(),
                    Device {
                        facts: DeviceInfo {
                            id: info.id.as_str().to_owned(),
                            name: info.name,
                            columns: info.columns,
                            rows: info.rows,
                            kind: device_type(info.kind),
                        },
                        serial: info.serial,
                        touch_segment_width: info.touch_segment_width,
                    },
                );
                let running = self
                    .installations
                    .iter()
                    .filter(|(_, run)| run.registered)
                    .map(|(id, _)| id.to_owned())
                    .collect::<Vec<_>>();
                for id in running {
                    self.announce_direct_devices(&id);
                }
                Consumed::No
            }
            InputEvent::DeviceDisconnected { device } => {
                self.device_gone(&device);
                Consumed::No
            }
            other => self.input(context, &other),
        })
    }

    async fn will_appear(&mut self, context: &ContextId, binding: &ContextBinding) -> Consumed {
        let Ok(package) = PackageId::new(binding.action.plugin.as_str()) else {
            return Consumed::No;
        };
        let action = binding.action.action.as_str().to_owned();
        let Some((installation, info)) = self.installations.iter().find_map(|(id, running)| {
            let ready =
                running.profile.package == package
                    && running.registered
                    && running.session.is_some()
                    && running.profile.admitted.iter().any(|(uuid, controller)| {
                        uuid == &action && *controller == binding.controller
                    });
            ready
                .then(|| running.actions.get(&action))
                .flatten()
                // clone: the context keeps its own copy of the id and info.
                .map(|info| (id.clone(), info.clone()))
        }) else {
            return Consumed::No;
        };
        let Some(key) = &self.context_key else {
            return Consumed::No;
        };
        let token = stored_token(key, context, binding);
        self.will_disappear(context);
        let settings = Settings::from_serialize(&binding.settings).unwrap_or_default();
        let Some(running) = self.installations.get(&installation) else {
            return Consumed::No;
        };
        let resources = exposed_resources(
            // clone: the resource worker owns the root and the binding's paths.
            running.profile.package_root.clone(),
            // clone: the binding retains its package-relative resource map.
            binding.resources.clone(),
        )
        .await;
        let target = settings_target(context, binding);
        let previous = self.contexts.remove(context);
        if let Some(old) = &previous {
            self.by_plugin.remove(&old.token);
        }
        let mut values = previous
            .filter(|old| old.token == token)
            .or_else(|| {
                self.by_plugin
                    .remove(&token)
                    .and_then(|hidden| self.contexts.remove(&hidden))
            })
            .map_or_else(ControlValues::default, |old| old.values);
        values.adopt(target, settings, resources);
        let state = binding
            .state
            .unwrap_or(0)
            .min(info.states.saturating_sub(1));
        let retained = self.retained_dial_layout(&installation, binding).await;
        let restore_layout = retained.is_some();
        let device = binding.device.as_str();
        let wire_device = self
            .devices
            .get(device)
            .map_or(device, |info| info.wire_id());
        // clone: the stable token index and live table share this context.
        self.by_plugin.insert(token.clone(), context.clone());
        self.contexts.insert(
            // clone: the table keys its own copy of the context id.
            context.clone(),
            Live {
                installation: installation.clone(), // clone: the live context and reload barrier both name the installation.
                plugin: None,
                visible: true,
                token,
                action,
                controller: binding.controller,
                device: device.to_owned(),
                wire_device: wire_device.to_owned(),
                page: binding
                    .deployment
                    .as_ref()
                    .map(|deployed| deployed.page.clone()), // clone: the live context owns its deployed page.
                coordinates: Coordinates {
                    column: binding.position.column,
                    row: binding.position.row,
                },
                values,
                layout: retained.unwrap_or(info.layout),
                state,
                states: info.states,
                is_in_multi_action: binding.is_in_multi_action,
                automatic: info.automatic,
                key_claimed: false,
                dial_pressed: false,
                title: None,
                inspector: None,
            },
        );
        if !restore_layout {
            self.emit_current_layout(context);
        }
        self.announce(context);
        Consumed::Yes
    }

    async fn retained_dial_layout(
        &mut self,
        installation: &Id,
        binding: &ContextBinding,
    ) -> Option<String> {
        let running = self.installations.get_mut(installation)?;
        let layout = binding.deployment.as_ref()?.retained_feedback.as_ref()?;
        if binding.controller != Controller::Encoder
            || layout.package_version.as_deref() != Some(running.profile.manifest.version.as_str())
        {
            return None;
        }
        if let Some(document) = layout.document.as_deref() {
            let loaded = read_layout(&running.profile.package_root, &layout.reference).await;
            if loaded.document(&layout.reference) != Some(document) {
                return None;
            }
            running.profile.layouts.extend(loaded);
        } else if !FeedbackLayouts::default().contains(&layout.reference) {
            return None;
        }
        Some(layout.reference.as_str().to_owned())
    }

    /// Admits the visible deployment of the stored context and sends
    /// `deviceDidConnect` (first time on the device), `willAppear` and the
    /// last title parameters.
    pub(in crate::sdk_provider) fn announce(&mut self, context: &ContextId) {
        // During an overflow reset nothing reaches the session; the context
        // waits without a plugin context and `on_drained` announces it.
        let resetting = self
            .contexts
            .get(context)
            .and_then(|live| self.installations.get(&live.installation))
            .is_some_and(|running| running.resetting.is_some());
        if resetting {
            return;
        }
        let Some(live) = self.contexts.get_mut(context) else {
            return;
        };
        // clone: the admission and the appearance both carry the stored token.
        let plugin = live.token.clone();
        // clone: the context and the index both hold the plugin context.
        live.plugin = Some(plugin.clone());
        // clone: the installation id outlives the borrow of the context.
        let installation = live.installation.clone();
        let entry = ContextEntry {
            controller: live.controller,
            // clone: the firewall entry owns a copy of the device id.
            device: live.wire_device.clone(),
            states: live.states,
            inspector_open: false,
        };
        // clone: the device id is used after the context borrow ends.
        let device = live.device.clone();
        // clone: the device and its wire identity outlive the context borrow.
        let wire_device = live.wire_device.clone();
        self.queue(
            &installation,
            SessionControl::Admit {
                context: plugin,
                entry,
            },
        );
        let first = self
            .installations
            .get_mut(&installation)
            .is_some_and(|running| {
                // clone: the announced map and the connect event each own a copy.
                let (host, wire) = (device.clone(), wire_device.clone());
                running.announced.insert(host, wire).is_none()
            });
        if first {
            let info = self.devices.get(&device).map_or_else(
                || DeviceInfo {
                    // clone: both fields in the fallback own the device label.
                    id: wire_device.clone(),
                    // clone: the fallback name is also the device label.
                    name: wire_device.clone(),
                    columns: 0,
                    rows: 0,
                    kind: 0,
                },
                |device| DeviceInfo {
                    // clone: the SDK event owns its wire id and device facts.
                    id: wire_device.clone(),
                    // clone: the SDK event owns the device facts.
                    ..device.facts.clone()
                },
            );
            self.send_plugin(&installation, Outbound::DeviceDidConnect(info));
        }
        self.send_live(context, |instance, live| {
            Outbound::WillAppear(instance, Self::payload(live))
        });
        self.send_title(context);
    }

    /// `titleParametersDidChange` with the runtime's last title.
    fn send_title(&mut self, context: &ContextId) {
        let Some(live) = self.contexts.get(context) else {
            return;
        };
        let (Some(instance), Some((state, title, parameters))) =
            (Self::instance(live), live.title.as_ref())
        else {
            return;
        };
        let event = Outbound::TitleParametersDidChange(
            instance,
            TitlePayload {
                // clone: the event owns a copy of the settings.
                settings: live.values.settings().to_owned(),
                coordinates: live.coordinates,
                controller: live.controller,
                // clone: each event owns the current resource object.
                resources: Some(live.values.resources().to_owned()),
                state: *state,
                // clone: the event owns a copy of the title.
                title: title.clone(),
                // clone: the event owns a copy of the parameters.
                title_parameters: parameters.clone(),
            },
        );
        // clone: the installation id outlives the borrow of the context.
        let installation = live.installation.clone();
        self.send_plugin(&installation, event);
    }

    fn will_disappear(&mut self, context: &ContextId) -> Consumed {
        let Some(live) = self.contexts.get_mut(context).filter(|live| live.visible) else {
            return Consumed::No;
        };
        live.visible = false;
        live.key_claimed = false;
        live.dial_pressed = false;
        let inspector = live.inspector.take();
        // clone: the lifecycle events outlive the context borrow.
        let installation = live.installation.clone();
        let instance = Self::instance(live);
        let kept = self
            .stored_contexts
            .as_ref()
            .is_some_and(|stored| stored.contains_key(&live.token));
        if let Some(instance) = instance {
            let event = Outbound::WillDisappear(instance, Self::payload(live));
            // clone: the session's visibility update owns the wire id.
            if let Some(plugin) = live.plugin.clone() {
                self.queue(&installation, SessionControl::Retire { context: plugin });
            }
            self.send_plugin(&installation, event);
        } else if kept {
            // clone: hidden settings replies need the token after the reset.
            live.plugin = Some(live.token.clone());
        }
        if let Some(inspector) = inspector {
            self.retire_inspector(&inspector);
        }
        if !kept && let Some(live) = self.contexts.remove(context) {
            self.forget_live(&live);
        }
        Consumed::Yes
    }

    fn title_changed(
        &mut self,
        context: &ContextId,
        value: &serde_json::Value,
    ) -> Result<Consumed, Error> {
        let invalid = || Error::Provider(String::from("invalid title parameters"));
        let object = JsonObject::<FEEDBACK_BYTES>::try_from(value).map_err(|_| invalid())?;
        let value = object.as_value();
        let Some(live) = self.contexts.get_mut(context).filter(|live| live.visible) else {
            return Ok(Consumed::No);
        };
        let state = match value.member("state") {
            Some(Value::Number(Number::Int(state))) => {
                u16::try_from(*state).map_err(|_| invalid())?
            }
            Some(_) => return Err(invalid()),
            _ => live.state,
        };
        let Some(Value::String(title)) = value.member("title") else {
            return Err(invalid());
        };
        let Some(parameters) = value.member("titleParameters").and_then(as_object) else {
            return Err(invalid());
        };
        let parameters = title_parameters(parameters).map_err(|_| invalid())?;
        live.title = Some((state, title.to_owned(), parameters));
        self.send_title(context);
        Ok(Consumed::Yes)
    }

    fn input(&mut self, context: &ContextId, event: &InputEvent) -> Consumed {
        let Some(live) = self.contexts.get_mut(context) else {
            return Consumed::No;
        };
        if !live.visible || live.plugin.is_none() {
            return Consumed::No;
        }
        let touch_x = |x: u16| {
            self.devices
                .get(&live.device)
                .and_then(|device| device.touch_segment_width)
                .and_then(|width| x.checked_rem(width))
                .unwrap_or(x)
        };
        let keypad = live.controller == Controller::Keypad;
        let (edge, user_desired_state) = match event {
            InputEvent::KeyDown if keypad => {
                live.key_claimed = true;
                (Edge::KeyDown, None)
            }
            InputEvent::KeyUp if keypad && live.key_claimed => {
                live.key_claimed = false;
                (Edge::KeyUp(live.toggle_state()), None)
            }
            InputEvent::KeyDownSetState { state } if keypad => {
                live.key_claimed = true;
                (Edge::KeyDown, live.desired_state(*state))
            }
            InputEvent::KeyUpSetState { state } if keypad && live.key_claimed => {
                live.key_claimed = false;
                if let Some(state) = live.desired_state(*state) {
                    if live.automatic {
                        live.state = state;
                    }
                    (Edge::KeyUp(live.automatic.then_some(state)), Some(state))
                } else {
                    (Edge::KeyUp(live.toggle_state()), None)
                }
            }
            InputEvent::DialDown if !keypad => {
                live.dial_pressed = true;
                (Edge::DialDown, None)
            }
            InputEvent::DialUp if !keypad && live.dial_pressed => {
                live.dial_pressed = false;
                (Edge::DialUp, None)
            }
            InputEvent::DialRotate { ticks, pressed } if !keypad && *ticks != 0 => (
                Edge::Rotate(i32::from(*ticks), *pressed || live.dial_pressed),
                None,
            ),
            InputEvent::TouchTap { position } if !keypad => {
                (Edge::Touch([touch_x(position.x), position.y], false), None)
            }
            InputEvent::TouchLong { position } if !keypad => {
                (Edge::Touch([touch_x(position.x), position.y], true), None)
            }
            _ => return Consumed::No,
        };
        if let Edge::KeyUp(Some(state)) = edge {
            // The selected state is persisted by the runtime and
            // the keyUp carries the new state (KEY-02).
            self.emit(context, OutputCommand::SetState(state));
        }
        self.send_live(context, |instance, live| {
            let key_payload = || {
                let mut payload = Self::payload(live);
                payload.user_desired_state = user_desired_state;
                payload
            };
            match edge {
                Edge::KeyDown => Outbound::KeyDown(instance, key_payload()),
                Edge::KeyUp(_) => Outbound::KeyUp(instance, key_payload()),
                Edge::DialDown => Outbound::DialDown(instance, Self::dial_payload(live)),
                Edge::DialUp => Outbound::DialUp(instance, Self::dial_payload(live)),
                Edge::Rotate(ticks, pressed) => Outbound::DialRotate {
                    instance,
                    payload: Self::dial_payload(live),
                    ticks,
                    pressed,
                },
                Edge::Touch(tap_pos, hold) => Outbound::TouchTap {
                    instance,
                    payload: Self::dial_payload(live),
                    tap_pos,
                    hold,
                },
            }
        });
        Consumed::Yes
    }
}
