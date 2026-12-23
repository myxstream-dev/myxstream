//! Session registration, overflow recovery and plugin command routing.

use myxstream_actions::events::{OutputCommand, PictureBudget, Trigger};
use myxstream_actions::{ContextId, Controller, DeviceId};
use myxstream_core::values::Id;
use myxstream_ipc::codec::Value;

use super::super::HostNotice;
use super::super::display::{image_ref, trigger_text};
use super::super::inspectors::CloseReason;
use super::super::writer::{Job, Origin};
use super::{Actor, Live, read_layout};
use crate::protocol::inbound::{Inbound, Target, Trigger as TriggerValue};
use crate::protocol::outbound::{Instance, Outbound};
use crate::session::{QueueError, SessionControl, SessionEvent};

impl Actor {
    pub(super) fn publish_installed_sessions(&self) {
        let running = self
            .installations
            .values()
            .filter(|run| run.registered)
            .filter_map(|run| {
                // clone: the session view owns the registered package id.
                Some((run.profile.package.clone(), run.session.as_ref()?.id()))
            })
            .collect();
        self.installed_sessions.send_if_modified(|current| {
            if *current == running {
                return false;
            }
            *current = running;
            true
        });
    }

    pub(super) fn announce_direct_devices(&mut self, id: &Id) {
        let Some(running) = self.installations.get_mut(id).filter(|run| run.registered) else {
            return;
        };
        let stale = running
            .announced
            .iter()
            .filter(|(device, _)| !self.devices.contains_key(*device))
            .map(|(device, wire_id)| (device.to_owned(), wire_id.to_owned()))
            .collect::<Vec<_>>();
        let mut new = Vec::new();
        for (device, info) in &self.devices {
            if !running.announced.contains_key(device) {
                running
                    .announced
                    .insert(device.to_owned(), info.wire_id().to_owned());
                new.push(info.wire());
            }
        }
        for (device, _) in &stale {
            running.announced.remove(device);
        }
        for (_, device) in stale {
            self.send_plugin(id, Outbound::DeviceDidDisconnect { device });
        }
        for info in new {
            self.send_plugin(id, Outbound::DeviceDidConnect(info));
        }
    }

    /// Whether `session` is the installation's current session (a
    /// superseded session's late events are ignored).
    pub(super) fn is_current(&self, installation: &Id, session: u64) -> bool {
        self.installations
            .get(installation)
            .and_then(|running| running.session.as_ref())
            .is_some_and(|handle| handle.id() == session)
    }

    pub(in crate::sdk_provider) fn record_capability_use(
        &self,
        installation: &Id,
        capability: &'static str,
    ) {
        if let Some(observations) = self
            .installations
            .get(installation)
            .and_then(|running| running.observations.as_ref())
            && observations.send_if_modified(|ids| ids.insert(capability))
        {
            self.capability_use.send_replace(());
        }
    }

    pub(super) async fn on_session(&mut self, event: SessionEvent) {
        match event {
            SessionEvent::Started(handle) => {
                // clone: the id outlives the handle moved into the table.
                let installation = handle.installation().clone();
                if !self.installations.contains_key(&installation) {
                    handle.close();
                    return;
                }
                // A newer run supersedes an older one: its contexts go.
                self.drop_contexts(&installation);
                if let Some(running) = self.installations.get_mut(&installation) {
                    if let Some(old) = running.session.replace(handle) {
                        old.close();
                    }
                    running.registered = false;
                    running.announced = std::mem::take(&mut running.launch_devices);
                    running.resetting = None;
                }
                self.publish_installed_sessions();
            }
            SessionEvent::Registered {
                session,
                installation,
            } => {
                if self.is_current(&installation, session)
                    && let Some(running) = self.installations.get_mut(&installation)
                {
                    running.registered = true;
                    self.publish_stored_contexts(&installation);
                    self.announce_direct_devices(&installation);
                    self.publish_installed_sessions();
                }
            }
            SessionEvent::Command {
                session,
                installation,
                command,
                picture_budget,
            } => {
                if self.is_current(&installation, session) {
                    self.route(&installation, command, picture_budget).await;
                }
            }
            SessionEvent::NotProvided {
                session,
                installation,
                capability,
            } => {
                if self.is_current(&installation, session) {
                    self.record_capability_use(&installation, capability);
                }
            }
            SessionEvent::Drained {
                session,
                installation,
                generation,
            } => {
                if self.is_current(&installation, session) {
                    self.on_drained(&installation, generation);
                }
            }
            SessionEvent::Ended {
                session,
                installation,
                end,
            } => {
                if !self.is_current(&installation, session) {
                    tracing::debug!(
                        target: "myxstream_plugins::sdk_provider::actor",
                        ?end, "a superseded plugin session ended",
                    );
                    return;
                }
                tracing::info!(
                    target: "myxstream_plugins::sdk_provider::actor",
                    ?end, "plugin session ended",
                );
                self.drop_contexts(&installation);
                if let Some(running) = self.installations.get_mut(&installation) {
                    running.session = None;
                    running.registered = false;
                    running.announced.clear();
                    running.resetting = None;
                }
                self.publish_installed_sessions();
            }
        }
    }

    // -----------------------------------------------------------------
    // Outbound
    // -----------------------------------------------------------------

    /// Queues `message` on the installation's session; a full queue starts
    /// the overflow reset.
    pub(in crate::sdk_provider) fn queue(&mut self, installation: &Id, message: SessionControl) {
        let Some(running) = self.installations.get(installation) else {
            return;
        };
        if running.resetting.is_some() {
            return;
        }
        let Some(session) = &running.session else {
            return;
        };
        if session.try_send(message) == Err(QueueError::Full) {
            self.overflow(installation);
        }
    }

    pub(in crate::sdk_provider) fn send_plugin(&mut self, installation: &Id, event: Outbound) {
        match event.encode_for(crate::capabilities::Kind::PluginEvent) {
            Ok(text) => self.queue(installation, SessionControl::Send(text)),
            Err(_) => self.log_once("outbound-unencodable", "a plugin event does not encode"),
        }
    }

    /// The overflow: drop the package's contexts locally, let the
    /// queue drain, then re-announce the visible instances.
    fn overflow(&mut self, installation: &Id) {
        let Some(running) = self.installations.get_mut(installation) else {
            return;
        };
        let Some(session) = &running.session else {
            return;
        };
        running.resetting = Some(session.reset());
        running.announced.clear();
        tracing::warn!(
            target: "myxstream_plugins::sdk_provider::actor",
            "a plugin's event queue overflowed; its contexts are re-synced",
        );
        let affected: Vec<ContextId> = self
            .contexts
            .iter()
            .filter(|(_, live)| &live.installation == installation && live.visible)
            // clone: the ids are collected before the table changes.
            .map(|(context, _)| context.clone())
            .collect();
        for context in affected {
            let Some(live) = self.contexts.get_mut(&context) else {
                continue;
            };
            live.plugin = None;
            if let Some(session) = live.inspector.take() {
                self.retire_inspector(&session);
            }
        }
    }

    fn on_drained(&mut self, installation: &Id, generation: u64) {
        let Some(running) = self.installations.get_mut(installation) else {
            return;
        };
        if running.resetting != Some(generation) {
            return;
        }
        running.resetting = None;
        self.publish_stored_contexts(installation);
        let waiting: Vec<ContextId> = self
            .contexts
            .iter()
            .filter(|(_, live)| {
                &live.installation == installation && live.visible && live.plugin.is_none()
            })
            // clone: the ids are collected before announcing.
            .map(|(context, _)| context.clone())
            .collect();
        for context in waiting {
            self.announce(&context);
        }
    }

    pub(super) fn device_gone(&mut self, device: &DeviceId) {
        let device = device.as_str();
        self.devices.remove(device);
        let announced: Vec<_> = self
            .installations
            .iter_mut()
            .filter(|(_, running)| running.registered)
            .filter_map(|(id, running)| {
                running
                    .announced
                    .remove(device)
                    .map(|wire| (id.to_owned(), wire))
            })
            .collect();
        for (installation, device) in announced {
            self.send_plugin(&installation, Outbound::DeviceDidDisconnect { device });
        }
    }

    // -----------------------------------------------------------------
    // Plugin commands
    // -----------------------------------------------------------------

    async fn route(&mut self, installation: &Id, command: Inbound, picture_budget: PictureBudget) {
        let settings = matches!(
            command,
            Inbound::SetSettings { .. } | Inbound::GetSettings { .. }
        );
        let plugin = command.action_context().filter(|plugin| {
            self.stored_contexts
                .as_ref()
                .is_none_or(|stored| stored.contains_key(*plugin))
        });
        let context = match plugin {
            Some(plugin) if self.by_plugin.contains_key(plugin) => {
                self.by_plugin
                    .get(plugin)
                    .filter(|context| {
                        self.contexts.get(*context).is_some_and(|live| {
                            &live.installation == installation
                                && (settings || (live.visible && live.plugin.is_some()))
                        })
                    })
                    .cloned() // clone: the command retains the address across routing.
            }
            Some(plugin) if settings => self.hidden_context(installation, plugin).await,
            _ => None,
        };
        match (command, context) {
            (Inbound::SetGlobalSettings { settings, .. }, _) => {
                self.queue_job(
                    installation,
                    Job::Global {
                        settings,
                        origin: Origin::Plugin,
                    },
                );
            }
            (Inbound::GetGlobalSettings { .. }, _) => {
                self.queue_job(
                    installation,
                    Job::Read {
                        origin: Origin::Plugin,
                    },
                );
            }
            (Inbound::OpenUrl { url }, _) => {
                self.open_url(installation, &url);
            }
            (Inbound::LogMessage { .. }, _) => {
                tracing::debug!(
                    target: "myxstream_plugins::sdk_provider::actor",
                    "plugin log message received",
                );
            }
            (command, Some(context)) => {
                self.route_action(installation, &context, command, picture_budget)
                    .await;
            }
            (_, None) => {}
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the exhaustive SDK command router keeps protocol decisions in one auditable match"
    )]
    async fn route_action(
        &mut self,
        installation: &Id,
        context: &ContextId,
        command: Inbound,
        picture_budget: PictureBudget,
    ) {
        match command {
            Inbound::SetTitle {
                title,
                state,
                target,
                ..
            } => {
                self.emit(
                    context,
                    OutputCommand::SetTitle {
                        title,
                        state,
                        target: target.map_or_default(Target::display),
                    },
                );
            }
            Inbound::SetImage {
                image,
                state,
                target,
                ..
            } => {
                self.set_image(
                    installation,
                    context,
                    image,
                    state,
                    target.map_or_default(Target::display),
                    picture_budget,
                );
            }
            Inbound::SetState { state, .. } => {
                if let Some(live) = self.contexts.get_mut(context) {
                    live.state = state;
                }
                self.emit(context, OutputCommand::SetState(state));
            }
            Inbound::ShowOk { .. } => self.emit(context, OutputCommand::ShowOk),
            Inbound::ShowAlert { .. } => self.emit(context, OutputCommand::ShowAlert),
            Inbound::SetFeedback { payload, .. } => {
                if let Some((values, package_root)) = self.feedback(installation, context, &payload)
                {
                    self.emit_with_budget(
                        context,
                        OutputCommand::SetFeedback {
                            values,
                            package_root,
                        },
                        picture_budget,
                    );
                }
            }
            Inbound::SetFeedbackLayout { layout, .. } => {
                self.set_layout(installation, context, layout).await;
            }
            Inbound::SetTriggerDescription {
                long_touch,
                push,
                rotate,
                touch,
                ..
            } => self.trigger_descriptions(
                context,
                [
                    (Trigger::LongTouch, long_touch),
                    (Trigger::Push, push),
                    (Trigger::Rotate, rotate),
                    (Trigger::Touch, touch),
                ],
            ),
            Inbound::SetSettings { settings, .. } => {
                // The open inspector hears it once the write commits.
                self.queue_instance(context, settings, Origin::Plugin);
            }
            Inbound::GetSettings { .. } => {
                self.answer_settings(context, &Origin::Plugin);
            }
            Inbound::SendToPropertyInspector { payload, .. } => {
                self.send_to_inspector_of(context, |instance, _| {
                    Outbound::SendToPropertyInspector(instance, payload)
                });
            }
            Inbound::SwitchToProfile {
                device,
                profile,
                page,
                ..
            } => {
                let Some(live) = self
                    .contexts
                    .get(context)
                    .filter(|live| live.wire_device == device)
                else {
                    return;
                };
                let command = OutputCommand::SwitchProfile {
                    installation: installation.as_str().to_owned(),
                    device: Some(DeviceId::new(&live.device)),
                    profile,
                    page,
                };
                self.emit(context, command);
            }
            Inbound::GetResources { id, .. } => self.answer_resources(context, id).await,
            Inbound::SetResources { payload, .. } => {
                self.queue_resources(installation, context, payload).await;
            }

            _ => {}
        }
    }

    /// `setImage`: a picture reference or clear.
    fn set_image(
        &mut self,
        installation: &Id,
        context: &ContextId,
        image: Option<String>,
        state: Option<u16>,
        target: myxstream_actions::events::DisplayTarget,
        picture_budget: PictureBudget,
    ) {
        let Some(running) = self.installations.get(installation) else {
            return;
        };
        if let Ok(image) = image_ref(image) {
            // clone: the emitted render command owns its package root.
            let package_root = running.profile.package_root.clone();
            self.emit_with_budget(
                context,
                OutputCommand::SetImage {
                    image,
                    state,
                    target,
                    package_root,
                },
                picture_budget,
            );
        }
    }

    /// `setFeedbackLayout`: a built-in or a package layout.
    async fn set_layout(&mut self, installation: &Id, context: &ContextId, layout: String) {
        if let Some(running) = self.installations.get_mut(installation)
            && !running.profile.layouts.contains(&layout)
        {
            let loaded = read_layout(&running.profile.package_root, &layout).await;
            running.profile.layouts.extend(loaded);
        }
        let display = self
            .installations
            .get(installation)
            .filter(|running| running.profile.layouts.contains(&layout))
            .map(|running| {
                (
                    running.profile.layouts.document(&layout).map(str::to_owned),
                    // clone: the emitted layout command owns its package root.
                    running.profile.package_root.clone(),
                )
            });
        if let Some((document, package_root)) = display {
            if let Some(live) = self.contexts.get_mut(context) {
                live.layout.clone_from(&layout);
            }
            self.emit(
                context,
                OutputCommand::SetFeedbackLayout {
                    reference: layout,
                    document,
                    package_root,
                    initial: false,
                },
            );
        } else {
            self.log_once("layout-refused", "a plugin layout reference was refused");
        }
    }

    fn feedback(
        &self,
        installation: &Id,
        context: &ContextId,
        payload: &[(String, Value)],
    ) -> Option<(myxstream_actions::Settings, std::path::PathBuf)> {
        let live = self.contexts.get(context)?;
        let profile = &self.installations.get(installation)?.profile;
        profile
            .layouts
            .filter(&live.layout, payload)
            // clone: the emitted feedback command owns its package root.
            .map(|values| (values, profile.package_root.clone()))
    }

    /// A dial begins on the manifest-selected, already validated layout.
    /// It is established at appearance.
    pub(super) fn emit_current_layout(&mut self, context: &ContextId) {
        let Some(live) = self.contexts.get(context) else {
            return;
        };
        if live.controller != Controller::Encoder {
            return;
        }
        let installation = live.installation.clone(); // clone: releases the context borrow.
        let reference = live.layout.clone(); // clone: the output owns its layout reference.
        let Some(running) = self.installations.get(&installation) else {
            return;
        };
        let document = running
            .profile
            .layouts
            .document(&reference)
            .map(str::to_owned);
        // clone: the emitted layout command owns its package root.
        let package_root = running.profile.package_root.clone();
        self.emit(
            context,
            OutputCommand::SetFeedbackLayout {
                reference,
                document,
                package_root,
                initial: true,
            },
        );
    }

    /// `setTriggerDescription`: one command per sent trigger; `null`
    /// clears; texts keep 64 printable characters.
    fn trigger_descriptions(
        &mut self,
        context: &ContextId,
        triggers: [(Trigger, TriggerValue); 4],
    ) {
        for (trigger, value) in triggers {
            let description = match value {
                TriggerValue::Absent => continue,
                TriggerValue::Clear => String::new(),
                TriggerValue::Text(text) => trigger_text(&text),
            };
            self.emit(
                context,
                OutputCommand::SetTriggerDescription {
                    trigger,
                    description,
                },
            );
        }
    }

    /// Sends an event to the context's open, registered inspector only
    /// (the closed-PI rule).
    pub(in crate::sdk_provider) fn send_to_inspector_of(
        &mut self,
        context: &ContextId,
        build: impl FnOnce(Instance, &Live) -> Outbound,
    ) {
        let Some(live) = self.contexts.get(context) else {
            return;
        };
        let Some(session) = live.inspector.as_ref() else {
            return;
        };
        if !self
            .inspectors
            .get(session)
            .is_some_and(|session| session.registered)
        {
            return;
        }
        let Some(instance) = Self::instance(live) else {
            return;
        };
        // clone: the session id outlives the borrow of the context.
        let session = session.clone();
        if let Ok(frame) = build(instance, live).encode_for(crate::capabilities::Kind::PageEvent) {
            self.deliver_to_inspector(&session, frame);
        }
    }

    /// Hands an installed plugin or settings-page URL to the desktop.
    pub(in crate::sdk_provider) fn open_url(&mut self, installation: &Id, url: &str) {
        if let Some(running) = self.installations.get(installation)
            && super::super::open_url_scheme(url).is_some()
        {
            self.notify(HostNotice::OpenUrl {
                plugin: running.profile.package.clone(), // clone: the desktop worker owns the id.
                url: url.to_owned(),
            });
        }
    }

    pub(super) fn retire_inspector(&mut self, session: &Id) {
        let Some(mut session) = self.inspectors.remove(session) else {
            return;
        };
        session.signal_close(CloseReason::ContextRetired);
        if session.registered {
            self.queue(
                &session.installation,
                SessionControl::Inspector {
                    context: session.plugin_context,
                    open: false,
                },
            );
        }
    }
}
