//! The actor's Property Inspector handlers; see [`super::inspectors`] for the
//! rules.

use myxstream_actions::ContextId;
use myxstream_core::secret::Secret;
use myxstream_core::values::Id;
use myxstream_ipc::codec::{Value, decode};
use myxstream_ipc::types::JsonObject;

use super::Request;
use super::SdkError;
use super::actor::Actor;
use super::inspectors::{
    CloseReason, ConnectionId, InspectorCounters, InspectorError, InspectorOpened, InspectorReply,
    InspectorSink, MAX_SESSIONS, Session,
};
use super::writer::{Job, Origin};
use crate::capabilities::{Kind, Status};
use crate::protocol::inbound::{InspectorInbound, command_capability};
use crate::protocol::json::parse_message;
use crate::protocol::outbound::{LaunchInfo, Outbound, action_info_value};
use crate::session::SessionControl;
use crate::tokens::{self, TokenKind};

impl Actor {
    pub(super) fn handle_inspector(&mut self, request: Request) {
        match request {
            Request::InspectorOpen {
                registration,
                deployment,
                owner,
                context,
                sink,
                reply,
            } => {
                if reply.is_closed() {
                    return;
                }
                let opened =
                    self.inspector_open(owner, &context, registration, sink, deployment.as_ref());
                if let Err(Ok(opened)) = reply.send(opened.map_err(Into::into)) {
                    let _ = self.inspector_close(owner, &opened.session_id, 0);
                }
            }
            Request::InspectorSend {
                owner,
                session,
                frame,
                reply,
            } => {
                let outcome = self.inspector_send(owner, &session, frame.as_deref());
                let _ = reply.send(outcome.map_err(Into::into));
            }
            Request::InspectorUrl {
                owner,
                session,
                url,
                reply,
            } => {
                let result = self.owned_session(owner, &session);
                if result.is_ok()
                    && let Some(session) = self.inspectors.get(&session)
                {
                    // clone: the opener outlives the borrow of the session.
                    let installation = session.installation.clone();
                    self.open_url(&installation, url.as_str());
                }
                let _ = reply.send(result.map_err(Into::into));
            }
            Request::InspectorClose {
                owner,
                session,
                blocked,
                reply,
            } => {
                let _ = reply.send(
                    self.inspector_close(owner, &session, blocked)
                        .map_err(Into::into),
                );
            }
            Request::ConnectionClosed { owner, reply } => {
                let owned: Vec<Id> = self
                    .inspectors
                    .values()
                    .filter(|session| session.owner == owner)
                    // clone: the ids are collected before closing.
                    .map(|session| session.id.clone())
                    .collect();
                for session in owned {
                    let _ = self.inspector_close(owner, &session, 0);
                }
                let _ = reply.send(Ok::<(), SdkError>(()));
            }
            _ => {}
        }
    }

    /// `plugin.inspector.open`.
    fn inspector_open(
        &mut self,
        owner: ConnectionId,
        context: &ContextId,
        registration: Option<Secret<String>>,
        sink: InspectorSink,
        deployment: Option<&(Id, Id)>,
    ) -> Result<InspectorOpened, InspectorError> {
        let live = self
            .contexts
            .get(context)
            .filter(|live| {
                live.visible && live.plugin.is_some() && live.matches_deployment(deployment)
            })
            .ok_or(InspectorError::NoLivePluginAction)?;
        let running = self
            .installations
            .get(&live.installation)
            .filter(|running| running.registered && running.session.is_some())
            .ok_or(InspectorError::NotRunning)?;
        let action = running
            .actions
            .get(&live.action)
            .ok_or(InspectorError::NoLivePluginAction)?;
        let inspector_path = action
            .inspector
            .as_deref()
            .ok_or(InspectorError::NoPropertyInspector)?;
        if live.inspector.is_some() {
            return Err(InspectorError::AlreadyOpen);
        }
        if self
            .inspectors
            .values()
            .any(|session| session.owner == owner)
        {
            return Err(InspectorError::ConnectionLimit);
        }
        if self.inspectors.len() >= MAX_SESSIONS {
            return Err(InspectorError::DaemonLimit);
        }
        let instance = Self::instance(live).ok_or(InspectorError::NoLivePluginAction)?;
        // clone: the page retains the launch platform and hints, and adds its own current device.
        let mut info = running.launch_info.clone().unwrap_or_else(|| {
            LaunchInfo {
                // clone: the synthetic profile keeps its string fields.
                language: running.profile.language.clone(),
                platform: crate::launch::RegistrationPlatform::Linux(
                    running.profile.platform_version.clone(), // clone: the synthetic profile keeps its release.
                ),
                plugin_uuid: running.profile.package.as_str().to_owned(),
                plugin_version: running.profile.manifest.version.clone(), // clone: the profile keeps its version.
                devices: Vec::new(),
                hints: *self.hints.borrow(),
            }
        });
        if let Some(device) = self.devices.get(&live.device) {
            let wire = device.wire();
            match info
                .devices
                .binary_search_by(|entry| entry.id.cmp(&wire.id))
            {
                Ok(index) => {
                    if let Some(entry) = info.devices.get_mut(index) {
                        *entry = wire;
                    }
                }
                Err(index) => info.devices.insert(index, wire),
            }
        }
        let info = decode(&info.to_value()).unwrap_or_default();
        let action_info: JsonObject =
            decode(&action_info_value(&instance, Self::payload(live))).unwrap_or_default();
        let session_id = tokens::mint(TokenKind::Inspector)
            .ok()
            .and_then(|token| Id::new(token).ok())
            .ok_or(InspectorError::DaemonLimit)?;
        let opened = InspectorOpened {
            // clone: the reply and the table both hold the session id.
            session_id: session_id.clone(),
            // clone: the reply owns copies of the identities.
            installation: live.installation.clone(),
            package: running.profile.package.clone(), // clone: the new value owns its copy.
            package_name: running.profile.manifest.name.clone(), // clone: the new value owns its copy.
            action: live.action.clone(), // clone: the new value owns its copy.
            action_name: action.name.clone(), // clone: the new value owns its copy.
            context: instance.context.clone(), // clone: the new value owns its copy.
            controller: live.controller,
            inspector_path: inspector_path.to_owned(),
            info,
            action_info,
        };
        // clone: the installation id outlives the borrow of the context.
        let installation = live.installation.clone();
        let mut session = Session::new(
            // clone: the table keys its own copy of the session id.
            session_id.clone(),
            owner,
            // clone: the session names its runtime context.
            context.clone(),
            // clone: the session names its installation.
            installation.clone(),
            // clone: the session names its plugin context.
            instance.context.clone(),
            sink,
        );
        session.registration = registration;
        self.inspectors.insert(session_id.clone(), session); // clone: the new value owns its copy.
        if let Some(live) = self.contexts.get_mut(context) {
            live.inspector = Some(session_id);
        }
        // The plugin hears `propertyInspectorDidAppear` before
        // the reply.
        self.send_plugin(
            &installation,
            Outbound::PropertyInspectorDidAppear(instance),
        );
        Ok(opened)
    }

    fn owned_session(&self, owner: ConnectionId, session: &Id) -> Result<(), InspectorError> {
        match self.inspectors.get(session) {
            None => Err(InspectorError::UnknownSession),
            Some(found) if found.owner != owner => Err(InspectorError::ForeignSession),
            Some(_) => Ok(()),
        }
    }

    fn reply(&self, session: &Id, accepted: bool) -> InspectorReply {
        let (registered, counters) = self
            .inspectors
            .get(session)
            .map_or((false, InspectorCounters::default()), |session| {
                (session.registered, session.counters)
            });
        InspectorReply {
            accepted,
            registered,
            counters,
        }
    }

    /// An inbound page socket frame.
    fn inspector_send(
        &mut self,
        owner: ConnectionId,
        id: &Id,
        frame: Option<&str>,
    ) -> Result<InspectorReply, InspectorError> {
        self.owned_session(owner, id)?;
        let Some(session) = self.inspectors.get_mut(id) else {
            return Err(InspectorError::UnknownSession);
        };
        let Some(frame) = frame.filter(|text| text.len() <= super::inspectors::MAX_FRAME_BYTES)
        else {
            session.drop_frame();
            return Ok(self.reply(id, false));
        };
        let Ok(value) = parse_message(frame) else {
            session.drop_frame();
            return Ok(self.reply(id, false));
        };
        if !session.registered {
            return Ok(self.register(id, &value));
        }
        let Ok(capability) = command_capability(&value, Kind::PageCommand) else {
            session.drop_frame();
            return Ok(self.reply(id, false));
        };
        if capability.status == Status::NotProvided {
            session.drop_frame();
            // clone: release the page borrow before consulting the installation.
            let installation = session.installation.clone();
            self.record_capability_use(&installation, capability.id);
            return Ok(self.reply(id, false));
        }
        let Ok(command) = InspectorInbound::decode_command(&value, capability) else {
            session.drop_frame();
            return Ok(self.reply(id, false));
        };
        let accepted = self.route_inspector(id, command);
        if let Some(session) = self.inspectors.get_mut(id) {
            if accepted {
                session.counters.accepted = session.counters.accepted.saturating_add(1);
            } else {
                session.drop_frame();
            }
        }
        Ok(self.reply(id, accepted))
    }

    /// Registers only the value issued to the page.
    fn register(&mut self, id: &Id, value: &Value) -> InspectorReply {
        let Some(session) = self.inspectors.get_mut(id) else {
            return self.reply(id, false);
        };
        let exact = matches!(value, Value::Object(members) if members.len() == 2);
        let registered = exact
            && matches!(
                InspectorInbound::decode(value),
                Ok(InspectorInbound::Register { uuid }) if session.registration.as_ref()
                    .map_or(session.plugin_context.as_str(), |value| value.expose()) == uuid
            );
        if !registered {
            self.fail_registration(id);
            return InspectorReply {
                accepted: false,
                registered: false,
                counters: InspectorCounters::default(),
            };
        }
        session.registered = true;
        session.counters.accepted = session.counters.accepted.saturating_add(1);
        // clone: the session control owns its copies.
        let (installation, context) =
            (session.installation.clone(), session.plugin_context.clone()); // clone: the new value owns its copy.
        self.queue(
            &installation,
            SessionControl::Inspector {
                context,
                open: true,
            },
        );
        self.reply(id, true)
    }

    /// Closes a session whose registration failed (a frame before or a
    /// second registration); the notice precedes the reply.
    fn fail_registration(&mut self, id: &Id) {
        let Some(mut session) = self.inspectors.remove(id) else {
            return;
        };
        session.signal_close(CloseReason::RegistrationFailed);
        if let Some(live) = self.contexts.get_mut(&session.context) {
            live.inspector = None;
        }
        self.inspector_gone(&session);
    }

    /// A session the plugin heard `propertyInspectorDidAppear` for went
    /// away: the plugin hears `propertyInspectorDidDisappear`, registered
    /// page or not, so every appear is paired,
    /// and a registered page's firewall entry closes.
    fn inspector_gone(&mut self, session: &Session) {
        let instance = self.contexts.get(&session.context).and_then(Self::instance);
        if session.registered {
            self.queue(
                &session.installation,
                SessionControl::Inspector {
                    // clone: the session control owns its copy.
                    context: session.plugin_context.clone(),
                    open: false,
                },
            );
        }
        if let Some(instance) = instance {
            self.send_plugin(
                &session.installation,
                Outbound::PropertyInspectorDidDisappear(instance),
            );
        }
    }

    /// Routes one admitted page frame; `false`
    /// when it is dropped.
    fn route_inspector(&mut self, id: &Id, command: InspectorInbound) -> bool {
        let Some(session) = self.inspectors.get(id) else {
            return false;
        };
        // clone: the routing outlives the borrow of the session table.
        let (context, plugin, installation) = (
            session.context.clone(),        // clone: the new value owns its copy.
            session.plugin_context.clone(), // clone: the new value owns its copy.
            session.installation.clone(),   // clone: the new value owns its copy.
        );
        let registration = session.registration.as_ref().map(Secret::expose);
        let ours = |candidate: &str| {
            candidate == plugin || registration.is_some_and(|value| candidate == value)
        };
        match command {
            InspectorInbound::Register { .. } => {
                self.fail_registration(id);
                false
            }
            // Settings go through the installation's writer; the reply only
            // says the frame was admitted, and the counters and frames
            // follow the committed result.
            InspectorInbound::SetSettings {
                context: target,
                settings,
            } if ours(&target) => {
                self.queue_instance(&context, settings, Origin::Inspector(id.clone())) // clone: the job names its session.
            }
            InspectorInbound::GetSettings { context: target } if ours(&target) => {
                self.answer_settings(&context, &Origin::Inspector(id.to_owned()));
                true
            }
            InspectorInbound::SetGlobalSettings {
                context: target,
                settings,
            } if ours(&target) => self.queue_job(
                &installation,
                Job::Global {
                    settings,
                    origin: Origin::Inspector(id.clone()), // clone: the job names its session.
                },
            ),
            // The requesting inspector only.
            InspectorInbound::GetGlobalSettings { context: target } if ours(&target) => self
                .queue_job(
                    &installation,
                    Job::Read {
                        origin: Origin::Inspector(id.clone()), // clone: the job names its session.
                    },
                ),
            InspectorInbound::SendToPlugin {
                context: target,
                payload,
                ..
            } if ours(&target) => self.send_live(&context, |instance, _| {
                Outbound::SendToPlugin(instance, payload)
            }),
            InspectorInbound::OpenUrl { url } => {
                self.open_url(&installation, &url);
                true
            }
            InspectorInbound::LogMessage { .. } => {
                tracing::debug!("property inspector log message received");
                true
            }
            _ => false,
        }
    }

    /// Hands a frame to an inspector's connection; a connection that can
    /// take no more ends the session. `false` when not sent.
    pub(super) fn deliver_to_inspector(&mut self, id: &Id, frame: String) -> bool {
        let Some(session) = self.inspectors.get_mut(id) else {
            return false;
        };
        if session.deliver(frame) {
            return true;
        }
        tracing::warn!("a property inspector connection fell behind; its session closed");
        if let Some(mut session) = self.inspectors.remove(id) {
            session.signal_close(CloseReason::BacklogOverflow);
            if let Some(live) = self.contexts.get_mut(&session.context) {
                live.inspector = None;
            }
            if session.registered {
                self.inspector_gone(&session);
            }
        }
        false
    }

    /// `plugin.inspector.close`.
    fn inspector_close(
        &mut self,
        owner: ConnectionId,
        id: &Id,
        blocked: u64,
    ) -> Result<InspectorCounters, InspectorError> {
        self.owned_session(owner, id)?;
        let Some(mut session) = self.inspectors.remove(id) else {
            return Err(InspectorError::UnknownSession);
        };
        session.counters.blocked = blocked;
        if let Some(live) = self.contexts.get_mut(&session.context) {
            live.inspector = None;
        }
        self.inspector_gone(&session);
        Ok(session.counters)
    }
}
