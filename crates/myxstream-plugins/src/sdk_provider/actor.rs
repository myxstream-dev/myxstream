//! The `sdk` provider's actor: every context, installation, inspector
//! session and link request (see the module documentation of
//! [`super`]).

//! [`control`] handles runtime delivery, [`routing`] handles session events
//! and plugin commands, and [`inventory`] owns stored and hidden contexts.

mod control;
mod inventory;
mod routing;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use myxstream_actions::events::{
    OutputCommand, PictureBudget, ProviderCommand, StoredContextBinding,
};
use myxstream_actions::manifest::Catalogue;
use myxstream_actions::{ContextId, Controller};
use myxstream_core::secret::Secret;
use myxstream_core::skin::ProtocolHints;
use myxstream_core::values::{Id, PackageId};
use tokio::sync::{mpsc, watch};

use super::control_settings::ControlValues;
use super::display::FeedbackLayouts;
use super::inspectors::Session;
use super::settings::{SettingsBackend, StoredSettings};
use super::writer::{Done, Origin, Writer};
use super::{HostNotice, InstallationProfile, Request, SdkError};
use crate::protocol::outbound::{Coordinates, DeviceInfo, LaunchInfo, Outbound, TitleParameters};
use crate::session::{SessionEvent, SessionHandle};
use crate::stores::settings::Settings;

/// How long loading a package's settings may take at `prepare`.
const SETTINGS_TIMEOUT: Duration = Duration::from_secs(5);
/// Writer completions queued to the actor.
const DONE_QUEUE: usize = 256;
/// One session message can produce up to four trigger-description commands.
const SESSION_COMMAND_SLOTS: usize = 4;
/// A `setFeedback` payload's bound: one image data URI plus its envelope.
const FEEDBACK_BYTES: usize = 300 * 1_024;

/// What the provider uses of one manifest action.
#[derive(Clone, Debug)]
pub(super) struct ActionInfo {
    pub(super) name: String,
    pub(super) states: u16,
    pub(super) automatic: bool,
    pub(super) inspector: Option<String>,
    pub(super) layout: String,
}

/// One prepared installation.
#[derive(Debug)]
pub(super) struct Running {
    pub(super) profile: InstallationProfile,
    observations: Option<super::CapabilityUse>,
    pub(super) launch_info: Option<LaunchInfo>,
    pub(super) actions: HashMap<String, ActionInfo>,
    pub(super) session: Option<SessionHandle>,
    pub(super) registered: bool,
    /// `None` when the settings store failed to load (writes are refused).
    pub(super) stored: Option<StoredSettings>,
    /// Announced host device ids paired with their SDK wire ids.
    pub(super) announced: BTreeMap<String, String>,
    /// Device ids already included in the next launch's `-info`.
    launch_devices: BTreeMap<String, String>,
    pub(super) resetting: Option<u64>,
    /// The installation's settings writer (dropping it aborts the task).
    pub(super) writer: Option<Writer>,
}

/// One live SDK context.
#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the SDK context tracks independent protocol and input state flags"
)]
pub(super) struct Live {
    pub(super) installation: Id,
    pub(super) visible: bool,
    token: String,
    /// The plugin-visible context; `None` while an overflow reset waits to
    /// re-announce it.
    pub(super) plugin: Option<String>,
    pub(super) action: String,
    pub(super) controller: Controller,
    pub(super) device: String,
    pub(super) wire_device: String,
    pub(super) page: Option<String>,
    pub(super) coordinates: Coordinates,
    pub(super) values: ControlValues,
    pub(super) layout: String,
    pub(super) state: u16,
    pub(super) states: u16,
    pub(super) is_in_multi_action: bool,
    pub(super) automatic: bool,
    pub(super) key_claimed: bool,
    pub(super) dial_pressed: bool,
    pub(super) title: Option<(u16, String, TitleParameters)>,
    pub(super) inspector: Option<Id>,
}

impl Live {
    fn toggle_state(&mut self) -> Option<u16> {
        (self.automatic && self.states == 2).then(|| {
            self.state = self.state.saturating_add(1) % 2;
            self.state
        })
    }

    fn desired_state(&self, state: u16) -> Option<u16> {
        (self.states >= 2 && state < self.states).then_some(state)
    }

    pub(super) fn matches_deployment(&self, expected: Option<&(Id, Id)>) -> bool {
        expected.is_none_or(|(profile, page)| {
            self.values
                .target
                .as_ref()
                .is_some_and(|target| target.profile == profile.as_str())
                && self.page.as_deref() == Some(page.as_str())
        })
    }
}

async fn read_layout(root: &std::path::Path, reference: &str) -> FeedbackLayouts {
    let root = root.to_path_buf();
    let reference = reference.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut layouts = FeedbackLayouts::default();
        layouts.load_file(&root, &reference);
        layouts
    })
    .await
    .unwrap_or_default()
}

pub(super) struct Device {
    facts: DeviceInfo,
    touch_segment_width: Option<u16>,
    serial: Option<String>,
}

impl Device {
    pub(super) fn wire_id(&self) -> &str {
        self.serial.as_deref().unwrap_or(&self.facts.id)
    }

    pub(super) fn wire(&self) -> DeviceInfo {
        DeviceInfo {
            id: self.wire_id().to_owned(),
            ..self.facts.clone() // clone: the SDK event owns the device facts.
        }
    }
}

pub(super) struct Actor {
    pub(super) settings: Arc<dyn SettingsBackend>,
    pub(super) notices: mpsc::Sender<HostNotice>,
    pub(super) commands: mpsc::Sender<ProviderCommand>,
    pub(super) catalogue: watch::Sender<Arc<Catalogue>>,
    installed_sessions: watch::Sender<BTreeMap<PackageId, u64>>,
    capability_use: watch::Sender<()>,
    /// The skin's protocol hints: `inInfo` takes the values
    /// current at each Property Inspector open.
    pub(super) hints: watch::Receiver<ProtocolHints>,
    pub(super) installations: BTreeMap<Id, Running>,
    pub(super) contexts: HashMap<ContextId, Live>,
    /// Materialised contexts indexed by token, independently of visibility
    /// and overflow resynchronisation.
    pub(super) by_plugin: HashMap<String, ContextId>,
    context_key: Option<Secret<[u8; 32]>>,
    /// Latest authoritative stored catalogue, indexed by the wire token.
    stored_contexts: Option<HashMap<String, StoredContextBinding>>,
    pub(super) write_id: u64,
    pub(super) devices: HashMap<String, Device>,
    pub(super) inspectors: BTreeMap<Id, Session>,
    /// Package writers fenced while online restore replaces the persisted
    /// file and actor cache. Each sender releases one writer after adoption.
    pub(super) settings_reloads: HashMap<PackageId, super::writer::SettingsReload>,
    pub(super) logged: BTreeSet<&'static str>,
    /// Where settings writers report (cloned into each writer).
    pub(super) done: mpsc::Sender<Done>,
    done_rx: Option<mpsc::Receiver<Done>>,
}

impl Actor {
    pub(super) fn new(
        settings: Arc<dyn SettingsBackend>,
        notices: mpsc::Sender<HostNotice>,
        commands: mpsc::Sender<ProviderCommand>,
        catalogue: watch::Sender<Arc<Catalogue>>,
        installed_sessions: watch::Sender<BTreeMap<PackageId, u64>>,
        capability_use: watch::Sender<()>,
        hints: watch::Receiver<ProtocolHints>,
    ) -> Self {
        let (done, done_rx) = mpsc::channel(DONE_QUEUE);
        Self {
            settings,
            notices,
            commands,
            catalogue,
            installed_sessions,
            capability_use,
            hints,
            installations: BTreeMap::new(),
            contexts: HashMap::new(),
            by_plugin: HashMap::new(),
            context_key: None,
            stored_contexts: None,
            write_id: 0,
            devices: HashMap::new(),
            inspectors: BTreeMap::new(),
            settings_reloads: HashMap::new(),
            logged: BTreeSet::new(),
            done,
            done_rx: Some(done_rx),
        }
    }

    pub(super) async fn run(
        mut self,
        mut requests: mpsc::Receiver<Request>,
        mut sessions: mpsc::Receiver<SessionEvent>,
        mut settings_cancels: mpsc::UnboundedReceiver<PackageId>,
    ) {
        let Some(mut done) = self.done_rx.take() else {
            return;
        };
        // clone: the actor wakes on room in its own bounded command lane.
        let runtime_commands = self.commands.clone();
        loop {
            let backpressure = !runtime_commands.is_closed()
                && runtime_commands.capacity() < SESSION_COMMAND_SLOTS;
            // Biased: a session's events (its registration above all) are
            // handled before a runtime request that arrived after them. No
            // branch awaits writer I/O, including reload barriers: settings
            // writes and fence waits run on the writers.
            tokio::select! {
                biased;
                Some(event) = sessions.recv(), if !backpressure => self.on_session(event).await,
                _ = runtime_commands.reserve_many(SESSION_COMMAND_SLOTS), if backpressure => {},
                Some(finished) = done.recv() => self.on_done(finished),
                Some(package) = settings_cancels.recv() => self.release_settings_reload(&package),
                request = requests.recv() => match request {
                    Some(request) => self.handle(request).await,
                    None => break,
                },
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the exhaustive actor request dispatch keeps each bounded operation explicit"
    )]
    async fn handle(&mut self, request: Request) {
        match request {
            Request::Deliver {
                context,
                event,
                reply,
            } => {
                let _ = reply.send(self.deliver(&context, *event).await);
            }
            Request::Prepare {
                profile,
                observations,
                reply,
            } => {
                let _ = reply.send(self.prepare(*profile, observations).await);
            }
            Request::NativeInfo {
                installation,
                uuid,
                version,
                language,
                platform,
                reply,
            } => {
                let mut devices: Vec<_> = self.devices.values().map(Device::wire).collect();
                devices.sort_unstable_by(|left, right| left.id.cmp(&right.id));
                let hints = *self.hints.borrow();
                let info = LaunchInfo {
                    plugin_uuid: uuid,
                    plugin_version: version,
                    language: if language.is_empty() {
                        String::from("en")
                    } else {
                        language
                    },
                    platform,
                    devices,
                    hints,
                };
                let encoded = info.encode().map_err(|_| super::SdkError::NativeInfo);
                if encoded.is_ok()
                    && let Some(running) = installation
                        .as_ref()
                        .and_then(|id| self.installations.get_mut(id))
                {
                    running.launch_info = Some(info);
                    running.launch_devices = self
                        .devices
                        .iter()
                        .map(|(id, device)| (id.to_owned(), device.wire_id().to_owned()))
                        .collect();
                }
                let _ = reply.send(encoded);
            }
            Request::Detach {
                installation,
                reply,
            } => {
                self.detach(&installation).await;
                let _ = reply.send(Ok(()));
            }
            Request::SystemWake { reply } => {
                let registered: Vec<Id> = self
                    .installations
                    .iter()
                    .filter(|(_, running)| running.registered)
                    // clone: the ids are collected before queueing.
                    .map(|(id, _)| id.clone())
                    .collect();
                for installation in registered {
                    self.send_plugin(&installation, Outbound::SystemDidWakeUp);
                }
                let _ = reply.send(Ok(()));
            }
            Request::ReloadSettings {
                package,
                stored,
                reply,
            } => {
                self.reload_settings(&package, &stored);
                self.release_settings_reload(&package);
                let _ = reply.send(Ok(()));
            }
            Request::BeginSettingsReload { package, reply } => {
                let result = self.begin_settings_reload(package.clone()); // clone: the actor retains the package as the fence key.
                match result {
                    Ok(barrier) => {
                        if reply.send(Ok(barrier)).is_err() {
                            self.release_settings_reload(&package);
                        }
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            }
            Request::CancelSettingsReload { package, reply } => {
                self.release_settings_reload(&package);
                let _ = reply.send(Ok(()));
            }
            Request::OrphanSettingsReload { package, reply } => {
                self.orphan_settings_reload(&package);
                let _ = reply.send(Ok(()));
            }
            Request::ContextAtSlot {
                device,
                controller,
                index,
                preferred,
                deployment,
                reply,
            } => {
                let context = self.devices.get(&device).and_then(|info| {
                    let columns = u64::from(info.facts.columns);
                    self.contexts.iter().find_map(|(context, live)| {
                        let named = preferred.as_ref();
                        let slot_controller = named.map_or(live.controller, |_| controller);
                        let slot = match slot_controller {
                            Controller::Keypad => u64::from(live.coordinates.row)
                                .checked_mul(columns)
                                .and_then(|row| {
                                    row.checked_add(u64::from(live.coordinates.column))
                                }),
                            Controller::Encoder => Some(u64::from(live.coordinates.column)),
                            // The one Infobar slot.
                            Controller::Neo => Some(0),
                        };
                        let selected = named.map_or(!live.is_in_multi_action, |preferred| {
                            preferred.as_str() == context.deployment_parts().1
                        });
                        let displayed = live.matches_deployment(deployment.as_ref());
                        (live.visible
                            && selected
                            && displayed
                            && live.device == device
                            && (named.is_some() || live.controller == controller)
                            && slot == Some(index))
                        // clone: the reply owns the matched live action context.
                        .then(|| context.clone())
                    })
                });
                let _ = reply.send(Ok(context));
            }
            other => self.handle_inspector(other),
        }
    }

    // -----------------------------------------------------------------
    // Installations
    // -----------------------------------------------------------------

    async fn prepare(
        &mut self,
        mut profile: InstallationProfile,
        observations: Option<super::CapabilityUse>,
    ) -> Result<(), SdkError> {
        if self.context_key.is_none() {
            let key = tokio::time::timeout(SETTINGS_TIMEOUT, self.settings.context_key())
                .await
                .map_err(|_| SdkError::ContextKey)?
                .map_err(|_| SdkError::ContextKey)?;
            self.context_key = Some(key);
        }
        // clone: the id outlives the profile moved into the table.
        let installation = profile.installation.clone();
        if self.installations.contains_key(&installation) {
            self.detach(&installation).await;
        }
        let loaded =
            tokio::time::timeout(SETTINGS_TIMEOUT, self.settings.load(&profile.package)).await;
        let stored = if let Ok(Ok(stored)) = loaded {
            Some(stored)
        } else {
            tracing::warn!(
                "plugin global settings are unavailable; global settings writes are refused"
            );
            None
        };
        // Only compatibility-proven action/controller pairs may enter the
        // provider catalogue or receive a context (fail closed).
        for action in &mut profile.manifest.actions {
            action.controllers.retain(|controller| {
                profile
                    .admitted
                    .contains(&(action.uuid.as_str().to_owned(), *controller))
            });
            if !action
                .controllers
                .contains(&myxstream_actions::Controller::Encoder)
            {
                action.encoder = None;
            }
        }
        profile
            .manifest
            .actions
            .retain(|action| !action.controllers.is_empty());
        let plugin_inspector = profile
            .manifest
            .property_inspector_path
            .as_deref()
            .filter(|path| !path.is_empty());
        let actions = profile
            .manifest
            .actions
            .iter()
            .map(|action| {
                let states = u16::try_from(action.states.len().clamp(1, 16)).unwrap_or(1);
                let inspector = action
                    .property_inspector_path
                    .as_deref()
                    .filter(|path| !path.is_empty())
                    .or(plugin_inspector)
                    .map(str::to_owned);
                (
                    action.uuid.as_str().to_owned(),
                    ActionInfo {
                        // clone: the provider keeps its own copy of the name.
                        name: action.name.clone(),
                        states,
                        automatic: !action.disable_automatic_states,
                        inspector,
                        layout: action
                            .encoder
                            .as_ref()
                            .map(|encoder| encoder.layout.as_str())
                            .filter(|layout| profile.layouts.contains(layout))
                            .unwrap_or("$X1")
                            .to_owned(),
                    },
                )
            })
            .collect();
        let writer = Writer::start(
            // clone: the writer shares the settings backend.
            Arc::clone(&self.settings),
            // clone: the writer names its package.
            profile.package.clone(),
            // clone: the writer names its installation.
            installation.clone(),
            // clone: the writer reports to the actor's completion inbox.
            self.done.clone(),
        );
        self.installations.insert(
            installation,
            Running {
                profile,
                observations,
                launch_info: None,
                actions,
                session: None,
                registered: false,
                stored,
                announced: BTreeMap::new(),
                launch_devices: BTreeMap::new(),
                resetting: None,
                writer: Some(writer),
            },
        );
        self.publish_catalogue();
        Ok(())
    }

    async fn detach(&mut self, installation: &Id) {
        self.drop_contexts(installation);
        if let Some(running) = self.installations.remove(installation) {
            if let Some(session) = running.session {
                session.close();
            }
            if let Some(writer) = running.writer {
                writer.quiesce().await;
            }
        }
        self.publish_catalogue();
        self.publish_installed_sessions();
    }

    /// Drops an installation's contexts locally: no message reaches the
    /// plugin, inspector sessions close as `context_retired`.
    fn drop_contexts(&mut self, installation: &Id) {
        let dropped: Vec<ContextId> = self
            .contexts
            .iter()
            .filter(|(_, live)| &live.installation == installation)
            // clone: the ids are collected before the table changes.
            .map(|(context, _)| context.clone())
            .collect();
        for context in dropped {
            if let Some(live) = self.contexts.remove(&context) {
                self.forget_live(&live);
            }
        }
    }

    fn forget_live(&mut self, live: &Live) {
        self.by_plugin.remove(&live.token);
        if let Some(session) = &live.inspector {
            self.retire_inspector(session);
        }
    }

    fn publish_catalogue(&self) {
        let catalogue = Catalogue {
            manifests: self
                .installations
                .values()
                .filter(|running| !running.profile.manifest.actions.is_empty())
                .map(|running| running.profile.manifest.clone()) // clone: the catalogue snapshot owns its manifests.
                .collect(),
        };
        self.catalogue.send_replace(Arc::new(catalogue));
    }

    pub(super) fn emit(&mut self, context: &ContextId, command: OutputCommand) {
        self.emit_with_budget(context, command, PictureBudget::default());
    }

    fn emit_with_budget(
        &mut self,
        context: &ContextId,
        command: OutputCommand,
        picture_budget: PictureBudget,
    ) {
        let command = ProviderCommand {
            // clone: the command names its context.
            context: context.clone(),
            command,
            picture_budget,
        };
        if self.commands.try_send(command).is_err() {
            self.log_once(
                "commands-full",
                "plugin commands to the runtime were dropped",
            );
        }
    }

    pub(super) fn notify(&mut self, notice: HostNotice) {
        if self.notices.try_send(notice).is_err() {
            self.log_once("notices-full", "plugin notifications were dropped");
        }
    }

    pub(super) fn log_once(&mut self, key: &'static str, message: &'static str) {
        if self.logged.insert(key) {
            tracing::warn!(reason = key, "{message}");
        }
    }

    fn reload_settings(&mut self, package: &PackageId, stored: &StoredSettings) {
        let installations = self
            .installations
            .iter()
            .filter(|(_, running)| &running.profile.package == package)
            // clone: the refresh list outlives the installation-table borrow.
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for installation in installations {
            if let Some(running) = self.installations.get_mut(&installation) {
                running.stored = Some(stored.clone()); // clone: every installation of one package owns the restored cache.
            }
            self.global_committed(&installation, stored.global.clone(), &Origin::Runtime); // clone: the runtime-origin event and cache share the restored global settings.
            let event = Outbound::DidReceiveGlobalSettings {
                settings: stored.global.clone(), // clone: the plugin receives the same restored global object.
            };
            self.send_plugin(&installation, event);
        }
    }

    pub(super) fn global(&self, installation: &Id) -> Settings {
        self.installations
            .get(installation)
            .and_then(|running| running.stored.as_ref())
            // clone: the event owns a copy of the global settings.
            .map(|stored| stored.global.clone())
            .unwrap_or_default()
    }
}

/// Elgato device type numbers (original 0, mini 1, xl 2, pedal 5,
/// plus 7, neo 9, Studio 10, virtual 11, Plus XL 13, unknown 0).
#[must_use]
pub fn device_type(kind: myxstream_actions::events::DeviceType) -> u8 {
    use myxstream_actions::events::DeviceType;
    match kind {
        DeviceType::Original | DeviceType::Unknown => 0,
        DeviceType::Mini => 1,
        DeviceType::Xl => 2,
        DeviceType::Pedal => 5,
        DeviceType::Plus => 7,
        DeviceType::Neo => 9,
        DeviceType::Studio => 10,
        DeviceType::Virtual => 11,
        DeviceType::PlusXl => 13,
    }
}
