//! The `sdk` action provider: plugin
//! actions behind the same [`ActionProvider`] contract as the built-ins.
//!
//! One actor task owns every SDK context, every running installation's
//! session handle, the Property Inspector sessions and the link requests.
//! It hears the runtime through `deliver` and the
//! inherent methods, and every session through its inbox
//! ([`SdkProvider::session_sink`], handed to the launcher). It never waits on
//! a session (`try_send` on the 1024-message queue; a full queue is the
//! overflow reset) and never on the runtime (commands are
//! fire-and-forget).
//!
//! **Contexts.** `WillAppear` for an admitted (action, controller)
//! of a registered installation exposes its stable plugin-visible `ctx_…` context,
//! admits it in that session's firewall, sends `deviceDidConnect` the first
//! time the installation sees the device, then `willAppear`. The runtime
//! follows with `TitleParametersChanged`, which the provider
//! forwards as `titleParametersDidChange`. A plugin's commands become
//! [`OutputCommand`]s on the runtime context; plugin presentation travels
//! only through the SDK command variants, never `Present`.
//! Control settings go through the runtime to the profile.
//! Settings routing: a plugin's
//! `setSettings` reaches only the context's open Property Inspector, a
//! Property Inspector's only the plugin, and no reply carries an `id`.
//!
//! **What the runtime must do.** Scope the persisted control id
//! to the device through `deployment_context`;
//! deliver `DeviceConnected` before the first `WillAppear` on a device and
//! `DeviceDisconnected` on a real disconnect; deliver
//! `TitleParametersChanged` right after `WillAppear` and on every L1 title
//! edit; call [`SdkProvider::system_wake`] once per resume; resolve a
//! touch position to the segment-relative point before delivering it.

mod actor;
mod control_settings;
#[doc(hidden)]
pub use actor::device_type as sdk_device_type_number;
pub mod display;
pub mod inspectors;
mod pi;
pub mod resources;
pub mod settings;
#[cfg(test)]
mod tests;
mod writer;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;

use async_trait::async_trait;
use futures_core::Stream;
use myxstream_actions::events::{InputEvent, ProviderCommand};
use myxstream_actions::manifest::{Catalogue, Manifest};
use myxstream_actions::provider::{ActionProvider, CommandStream, Consumed};
use myxstream_actions::{ActionId, ContextId, Controller, Error, ProviderId, Settings};
use myxstream_core::skin::ProtocolHints;
use myxstream_core::values::{Id, PackageId};
use myxstream_ipc::types::JsonObject;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use self::actor::Actor;
use self::display::FeedbackLayouts;
use self::inspectors::{
    ConnectionId, InspectorCounters, InspectorError, InspectorOpened, InspectorReply, InspectorSink,
};
use self::settings::SettingsBackend;
use crate::session::{SessionEvent, SessionSink};

/// The provider id the runtime routes plugin actions by.
pub const PROVIDER_ID: &str = "sdk";

/// Requests queued to the actor (bounded: `deliver` back-pressures).
const INBOX: usize = 256;
/// Session events queued to the actor (every session shares it).
const SESSION_INBOX: usize = 1_024;
/// Commands to the runtime (fire-and-forget; a full queue drops and logs).
const COMMANDS: usize = 1_024;
/// How long a caller waits for the actor.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// What the provider knows of one installed plugin.
#[derive(Clone, Debug)]
pub struct InstallationProfile {
    /// The installation.
    pub installation: Id,
    /// The package's manifest `UUID`.
    pub package: PackageId,
    /// The effective manifest (the catalogue's plugin section; `describe`).
    pub manifest: Manifest,
    /// The admitted (action UUID, controller) pairs.
    pub admitted: HashSet<(String, Controller)>,
    /// The verified package content root. Display commands carry this only
    /// to the host's image resolver; plugins never see it.
    pub package_root: PathBuf,
    /// Validated custom feedback layouts. Built-ins are always available.
    pub layouts: FeedbackLayouts,
    /// `inInfo` `application.language`.
    pub language: String,
    /// `inInfo` `application.platformVersion`.
    pub platform_version: String,
}

/// A structural notification for deckd's RPC layer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HostNotice {
    /// An installed plugin asked the desktop to open an absolute URL.
    OpenUrl {
        /// Installed plugin id.
        plugin: PackageId,
        /// Validated absolute URL.
        url: String,
    },
}

/// The scheme of an admitted absolute installed-plugin URL.
#[must_use]
pub fn open_url_scheme(url: &str) -> Option<&str> {
    myxstream_ipc::dto::plugin::inspector::PageUrl::scheme(url)
}

/// Why a provider request failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum SdkError {
    /// The provider has stopped or did not answer in time.
    #[error("the plugin provider is unavailable")]
    Stopped,
    /// An inspector request was refused.
    #[error(transparent)]
    Inspector(#[from] InspectorError),
    /// The host could not read, recover or create its context key.
    #[error("the SDK context key is unavailable")]
    ContextKey,
    /// The installation is not prepared.
    #[error("the plugin installation is not prepared")]
    UnknownInstallation,
    /// Native launch information could not be encoded.
    #[error("the native plugin launch information is unavailable")]
    NativeInfo,
}

/// Why the provider could not start.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("the plugin provider needs a tokio runtime")]
pub struct NoRuntime;

/// Unsupported command ids observed for one installed copy.
pub type CapabilityUse = watch::Sender<BTreeSet<&'static str>>;

pub(crate) type Reply<T> = oneshot::Sender<Result<T, SdkError>>;

/// A request to the actor.
pub(crate) enum Request {
    Deliver {
        context: ContextId,
        event: Box<InputEvent>,
        reply: oneshot::Sender<Result<Consumed, Error>>,
    },
    Prepare {
        profile: Box<InstallationProfile>,
        observations: Option<CapabilityUse>,
        reply: Reply<()>,
    },
    NativeInfo {
        installation: Option<Id>,
        uuid: String,
        version: String,
        language: String,
        platform: crate::launch::RegistrationPlatform,
        reply: Reply<String>,
    },
    Detach {
        installation: Id,
        reply: Reply<()>,
    },
    SystemWake {
        reply: Reply<()>,
    },
    ReloadSettings {
        package: PackageId,
        stored: settings::StoredSettings,
        reply: Reply<()>,
    },
    BeginSettingsReload {
        package: PackageId,
        reply: Reply<SettingsReloadBarrier>,
    },
    CancelSettingsReload {
        package: PackageId,
        reply: Reply<()>,
    },
    OrphanSettingsReload {
        package: PackageId,
        reply: Reply<()>,
    },
    ContextAtSlot {
        device: String,
        controller: myxstream_actions::Controller,
        index: u64,
        preferred: Option<ContextId>,
        deployment: Option<(Id, Id)>,
        reply: Reply<Option<ContextId>>,
    },
    InspectorOpen {
        registration: Option<myxstream_core::secret::Secret<String>>,
        deployment: Option<(Id, Id)>,
        owner: ConnectionId,
        context: ContextId,
        sink: InspectorSink,
        reply: Reply<InspectorOpened>,
    },
    InspectorSend {
        owner: ConnectionId,
        session: Id,
        frame: Option<String>,
        reply: Reply<InspectorReply>,
    },
    InspectorUrl {
        owner: ConnectionId,
        session: Id,
        url: myxstream_ipc::dto::plugin::inspector::PageUrl,
        reply: Reply<()>,
    },
    InspectorClose {
        owner: ConnectionId,
        session: Id,
        blocked: u64,
        reply: Reply<InspectorCounters>,
    },
    ConnectionClosed {
        owner: ConnectionId,
        reply: Reply<()>,
    },
}

/// The `sdk` provider.
pub struct SdkProvider {
    id: ProviderId,
    inbox: mpsc::Sender<Request>,
    // Unbounded: at most one active settings fence exists per package, so
    // the package inventory bounds pending drop cancellations.
    settings_cancels: mpsc::UnboundedSender<PackageId>,
    sessions: SessionSink,
    // Mutex: `commands()` takes `&self` and hands the one receiver out once;
    // the lock is held only for that `take`, never across an await (as the
    // built-in provider does).
    commands: Mutex<Option<mpsc::Receiver<ProviderCommand>>>,
    catalogue: watch::Receiver<Arc<Catalogue>>,
    installed_sessions: watch::Receiver<BTreeMap<PackageId, u64>>,
    capability_use: watch::Receiver<()>,
    actor: JoinHandle<()>,
    exited: watch::Receiver<()>,
}

impl fmt::Debug for SdkProvider {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SdkProvider")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Drop for SdkProvider {
    fn drop(&mut self) {
        self.actor.abort();
    }
}

impl SdkProvider {
    /// Whether the one provider actor terminated before its owner was
    /// deliberately dropped.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.actor.is_finished()
    }

    /// A receiver whose channel closes when the provider actor's task ends,
    /// by returning or by an abort, so an owner can wait for that instead of
    /// polling [`Self::is_finished`]. Nothing is ever sent on it.
    #[must_use]
    pub fn exit_signal(&self) -> watch::Receiver<()> {
        self.exited.clone() // clone: each waiting owner gets its own receiver.
    }

    /// Starts the provider's actor on the current tokio runtime. Link
    /// requests are announced on `notices`; `hints` are the skin's protocol
    /// hints, read at each Property Inspector open for its
    /// `inInfo`.
    ///
    /// # Errors
    ///
    /// [`NoRuntime`] outside a tokio runtime.
    pub fn start(
        settings: Arc<dyn SettingsBackend>,
        notices: mpsc::Sender<HostNotice>,
        hints: watch::Receiver<ProtocolHints>,
    ) -> Result<Self, NoRuntime> {
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| NoRuntime)?;
        let (inbox, requests) = mpsc::channel(INBOX);
        let (settings_cancels, cancellations) = mpsc::unbounded_channel();
        let (sessions, session_events) = mpsc::channel::<SessionEvent>(SESSION_INBOX);
        let (commands_tx, commands) = mpsc::channel(COMMANDS);
        let (catalogue_tx, catalogue) = watch::channel(Arc::new(Catalogue::default()));
        let (running_tx, installed_sessions) = watch::channel(BTreeMap::new());
        let (capability_tx, capability_use) = watch::channel(());
        let actor = Actor::new(
            settings,
            notices,
            commands_tx,
            catalogue_tx,
            running_tx,
            capability_tx,
            hints,
        );
        let (exit, exited) = watch::channel(());
        let run = actor.run(requests, session_events, cancellations);
        let actor = runtime.spawn(async move {
            // Dropped with this future, however it ends, which closes `exited`.
            let _exit = exit;
            run.await;
        });
        Ok(Self {
            id: ProviderId::new(PROVIDER_ID),
            inbox,
            settings_cancels,
            sessions: SessionSink::new(sessions),
            commands: Mutex::new(Some(commands)),
            catalogue,
            installed_sessions,
            capability_use,
            actor,
            exited,
        })
    }

    /// The inbox sessions report to (the launcher takes it at launch).
    #[must_use]
    pub fn session_sink(&self) -> SessionSink {
        // clone: every session gets its own sender to the one inbox.
        self.sessions.clone()
    }

    async fn ask<T>(&self, request: impl FnOnce(Reply<T>) -> Request) -> Result<T, SdkError> {
        let (reply, answer) = oneshot::channel();
        tokio::time::timeout(REQUEST_TIMEOUT, async {
            self.inbox
                .send(request(reply))
                .await
                .map_err(|_| SdkError::Stopped)?;
            answer.await.map_err(|_| SdkError::Stopped)?
        })
        .await
        .unwrap_or(Err(SdkError::Stopped))
    }

    /// Offers an installed plugin's actions before its native session registers.
    ///
    /// # Errors
    /// Returns [`SdkError::Stopped`] when the provider is unavailable or
    /// [`SdkError::ContextKey`] when the host cannot load or create its key.
    pub async fn prepare_installed(&self, profile: InstallationProfile) -> Result<(), SdkError> {
        self.prepare_installed_with_observations(profile, None)
            .await
    }

    /// Offers an installed plugin and binds SDK observations to that copy.
    ///
    /// # Errors
    /// Returns the same errors as [`Self::prepare_installed`].
    pub async fn prepare_installed_with_observations(
        &self,
        mut profile: InstallationProfile,
        observations: Option<CapabilityUse>,
    ) -> Result<(), SdkError> {
        let references = profile
            .manifest
            .actions
            .iter()
            .filter_map(|action| action.encoder.as_ref())
            .map(|encoder| encoder.layout.as_str())
            .filter(|reference| !reference.is_empty() && !profile.layouts.contains(reference))
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        if !references.is_empty() {
            let root = profile.package_root.clone(); // clone: the worker reads manifest layouts beneath this package root.
            let (loaded, refused) = tokio::task::spawn_blocking(move || {
                let mut layouts = display::FeedbackLayouts::default();
                let refused = references
                    .into_iter()
                    .filter(|reference| {
                        layouts.load_file(&root, reference);
                        !layouts.contains(reference)
                    })
                    .count();
                (layouts, refused)
            })
            .await
            .unwrap_or_default();
            for _ in 0..refused {
                tracing::warn!("plugin manifest layout could not be loaded; using the default");
            }
            profile.layouts.extend(loaded);
        }
        let profile = Box::new(profile);
        self.ask(|reply| Request::Prepare {
            profile,
            observations,
            reply,
        })
        .await
    }

    /// Encodes the `-info` payload using the provider's current devices and skin hints.
    ///
    /// # Errors
    /// Returns an error if the actor is unavailable or encoding fails.
    pub async fn native_info(
        &self,
        uuid: String,
        version: String,
        language: String,
        kernel_release: String,
    ) -> Result<String, SdkError> {
        self.native_launch_info(
            None,
            uuid,
            version,
            language,
            crate::launch::RegistrationPlatform::Linux(kernel_release),
        )
        .await
    }

    /// Encodes launch info and records the devices included for direct registration.
    ///
    /// # Errors
    /// Returns an error if the actor is unavailable or encoding fails.
    pub async fn native_launch_info(
        &self,
        installation: Option<Id>,
        uuid: String,
        version: String,
        language: String,
        platform: crate::launch::RegistrationPlatform,
    ) -> Result<String, SdkError> {
        self.ask(|reply| Request::NativeInfo {
            installation,
            uuid,
            version,
            language,
            platform,
            reply,
        })
        .await
    }

    /// Installed native plugins whose SDK session registered.
    #[must_use]
    pub fn installed_running(&self) -> BTreeSet<PackageId> {
        self.installed_sessions.borrow().keys().cloned().collect()
    }

    /// Subscribe to registration changes of installed native plugins.
    #[must_use]
    pub fn installed_session_changes(&self) -> watch::Receiver<BTreeMap<PackageId, u64>> {
        // clone: the host observes registration and death while the provider keeps its own view.
        self.installed_sessions.clone()
    }

    /// Subscribe to newly observed unsupported SDK command ids.
    #[must_use]
    pub fn capability_use_changes(&self) -> watch::Receiver<()> {
        // clone: the installed transaction owner subscribes to observation changes.
        self.capability_use.clone()
    }

    /// Forgets a stopped (or never started) installation: its contexts are
    /// dropped locally with no `willDisappear`, its inspector
    /// sessions close (`context_retired`).
    ///
    /// # Errors
    ///
    /// [`SdkError::Stopped`].
    pub async fn detach(&self, installation: &Id) -> Result<(), SdkError> {
        // clone: the request owns its copy of the id.
        let installation = installation.clone();
        self.ask(|reply| Request::Detach {
            installation,
            reply,
        })
        .await
    }

    /// System resume: one `systemDidWakeUp` to every registered plugin, no
    /// `willAppear` replay.
    ///
    /// # Errors
    ///
    /// [`SdkError::Stopped`].
    pub async fn system_wake(&self) -> Result<(), SdkError> {
        self.ask(|reply| Request::SystemWake { reply }).await
    }

    /// Atomically replace the cached settings of every running installation
    /// of `package`, then deliver the same runtime-origin notifications as a
    /// committed live settings edit.
    ///
    /// # Errors
    ///
    /// [`SdkError::Stopped`].
    pub async fn reload_settings(
        &self,
        package: &PackageId,
        stored: settings::StoredSettings,
    ) -> Result<(), SdkError> {
        // clone: the actor request owns the package identity.
        let package = package.clone(); // clone: the actor request owns the fence package key.
        self.ask(|reply| Request::ReloadSettings {
            package,
            stored,
            reply,
        })
        .await
    }

    /// Fences settings writes for `package` and returns the barrier that is
    /// reached after every earlier writer job. Later writes and reads remain
    /// queued behind the fence. The caller must wait for the barrier, then
    /// finish with [`Self::reload_settings`] or
    /// [`Self::cancel_settings_reload`].
    ///
    /// # Errors
    ///
    /// [`SdkError::Stopped`].
    pub async fn begin_settings_reload(
        &self,
        package: &PackageId,
    ) -> Result<SettingsReloadBarrier, SdkError> {
        let package = package.clone(); // clone: the actor request owns the fence package key.
        self.ask(|reply| Request::BeginSettingsReload { package, reply })
            .await
    }

    /// Releases a settings-reload fence without changing the actor cache.
    /// Used when restore is refused before publication.
    ///
    /// # Errors
    ///
    /// [`SdkError::Stopped`].
    pub async fn cancel_settings_reload(&self, package: &PackageId) -> Result<(), SdkError> {
        let package = package.clone(); // clone: the actor request owns the cancellation package key.
        self.ask(|reply| Request::CancelSettingsReload { package, reply })
            .await
    }

    /// Marks an unreconciled settings fence orphaned. A later restore may
    /// adopt it, while reads use the last confirmed actor cache and writes
    /// remain bounded behind the existing writer fence.
    ///
    /// # Errors
    ///
    /// [`SdkError::Stopped`].
    pub async fn orphan_settings_reload(&self, package: &PackageId) -> Result<(), SdkError> {
        let package = package.clone(); // clone: the actor request owns the orphaned fence key.
        self.ask(|reply| Request::OrphanSettingsReload { package, reply })
            .await
    }

    /// Enqueues cancellation without spawning or awaiting. Restore drop
    /// guards use this path so cancellation remains owned by the actor task.
    pub fn cancel_settings_reload_on_drop(&self, package: &PackageId) {
        let _ = self.settings_cancels.send(package.clone()); // clone: the actor cancellation queue owns the package key.
    }

    /// Resolves the SDK context currently deployed at one physical slot.
    ///
    /// # Errors
    ///
    /// [`SdkError::Stopped`] when the provider actor cannot answer.
    pub async fn context_at_slot(
        &self,
        device: &str,
        controller: myxstream_actions::Controller,
        index: u64,
    ) -> Result<Option<ContextId>, SdkError> {
        self.context_at_slot_named(device, controller, index, None, None)
            .await
    }

    /// Resolves `preferred` only when it is currently deployed at the named
    /// physical slot. With no preference, resolves the top-level context.
    ///
    /// # Errors
    ///
    /// [`SdkError::Stopped`] when the provider actor cannot answer.
    pub async fn context_at_slot_named(
        &self,
        device: &str,
        controller: myxstream_actions::Controller,
        index: u64,
        preferred: Option<ContextId>,
        deployment: Option<(Id, Id)>,
    ) -> Result<Option<ContextId>, SdkError> {
        let device = device.to_owned();
        self.ask(|reply| Request::ContextAtSlot {
            device,
            controller,
            index,
            preferred,
            deployment,
            reply,
        })
        .await
    }

    /// Opens an owned settings-page session for a single-use socket ticket.
    ///
    /// # Errors
    ///
    /// A missing live action, a plugin that is not running, a missing
    /// inspector, an already-open inspector or a session limit returns
    /// [`SdkError::Inspector`]. A stopped provider returns [`SdkError::Stopped`].
    pub async fn inspector_socket_open(
        &self,
        owner: ConnectionId,
        context: &ContextId,
        registration: myxstream_core::secret::Secret<String>,
        sink: InspectorSink,
        deployment: Option<(Id, Id)>,
    ) -> Result<InspectorOpened, SdkError> {
        self.open_inspector(owner, context, Some(registration), sink, deployment)
            .await
    }

    async fn open_inspector(
        &self,
        owner: ConnectionId,
        context: &ContextId,
        registration: Option<myxstream_core::secret::Secret<String>>,
        sink: InspectorSink,
        deployment: Option<(Id, Id)>,
    ) -> Result<InspectorOpened, SdkError> {
        // clone: the request owns its copy of the id.
        let context = context.clone();
        self.ask(|reply| Request::InspectorOpen {
            registration,
            deployment,
            owner,
            context,
            sink,
            reply,
        })
        .await
    }

    /// Routes one text frame from the page socket.
    ///
    /// # Errors
    ///
    /// Missing or foreign sessions return [`SdkError::Inspector`].
    pub async fn inspector_send(
        &self,
        owner: ConnectionId,
        session: &Id,
        frame: String,
    ) -> Result<InspectorReply, SdkError> {
        self.inspector_frame(owner, session, Some(frame)).await
    }

    /// Accounts for a frame the WebSocket decoder dropped before command parsing.
    ///
    /// # Errors
    /// Returns an error if the session is missing or belongs to another client.
    pub async fn inspector_dropped(
        &self,
        owner: ConnectionId,
        session: &Id,
    ) -> Result<InspectorReply, SdkError> {
        self.inspector_frame(owner, session, None).await
    }

    async fn inspector_frame(
        &self,
        owner: ConnectionId,
        session: &Id,
        frame: Option<String>,
    ) -> Result<InspectorReply, SdkError> {
        // clone: the request owns its copy of the id.
        let session = session.clone();
        self.ask(|reply| Request::InspectorSend {
            owner,
            session,
            frame,
            reply,
        })
        .await
    }

    /// Opens a browser destination on behalf of an owning inspector connection.
    ///
    /// # Errors
    /// Returns an error for a missing or foreign session.
    pub async fn inspector_url(
        &self,
        owner: ConnectionId,
        session: Id,
        url: myxstream_ipc::dto::plugin::inspector::PageUrl,
    ) -> Result<(), SdkError> {
        self.ask(|reply| Request::InspectorUrl {
            owner,
            session,
            url,
            reply,
        })
        .await
    }

    /// `plugin.inspector.close`.
    ///
    /// # Errors
    ///
    /// Missing or foreign sessions return [`SdkError::Inspector`].
    pub async fn inspector_close(
        &self,
        owner: ConnectionId,
        session: &Id,
        blocked: u64,
    ) -> Result<InspectorCounters, SdkError> {
        // clone: the request owns its copy of the id.
        let session = session.clone();
        self.ask(|reply| Request::InspectorClose {
            owner,
            session,
            blocked,
            reply,
        })
        .await
    }

    /// The owning connection closed: its sessions close.
    ///
    /// # Errors
    ///
    /// [`SdkError::Stopped`].
    pub async fn connection_closed(&self, owner: ConnectionId) -> Result<(), SdkError> {
        self.ask(|reply| Request::ConnectionClosed { owner, reply })
            .await
    }
}

/// Writer barriers installed for one package settings reload.
#[derive(Debug)]
pub struct SettingsReloadBarrier {
    pub(crate) reached: Vec<oneshot::Receiver<()>>,
    pub(crate) adopted: bool,
}

impl SettingsReloadBarrier {
    /// Whether this request adopted a fence left orphaned by an earlier
    /// restore. A pre-publication failure must return that fence to orphaned
    /// state instead of releasing queued writes.
    #[must_use]
    pub const fn adopted(&self) -> bool {
        self.adopted
    }

    /// Wait until every package writer has drained the jobs accepted before
    /// the reload fence.
    ///
    /// # Errors
    ///
    /// [`SdkError::Stopped`] when a fenced writer stops before reaching it.
    pub async fn wait(self) -> Result<(), SdkError> {
        for reached in self.reached {
            reached.await.map_err(|_| SdkError::Stopped)?;
        }
        Ok(())
    }
}

#[async_trait]
impl ActionProvider for SdkProvider {
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn describe(&self) -> Arc<Catalogue> {
        // clone: the latest immutable catalogue is shared, never copied.
        Arc::clone(&self.catalogue.borrow())
    }

    fn authoring_default_states(
        &self,
        action: &ActionId,
        controller: Controller,
        _settings: &Settings,
    ) -> Option<Vec<myxstream_actions::provider::AuthoringState>> {
        let catalogue = self.describe();
        let manifest = catalogue
            .manifests
            .iter()
            .find(|manifest| manifest.uuid.as_ref() == Some(&action.plugin))?;
        let action = manifest.actions.iter().find(|manifest| {
            action.action == manifest.uuid && manifest.controllers.contains(&controller)
        })?;
        Some(action.states.iter().map(authoring_state).collect())
    }

    fn authoring_validation_text(&self, _error: &Error) -> &'static str {
        "Plugin action settings are invalid."
    }

    fn deployment_generation(&self, action: &ActionId) -> Option<u64> {
        let package = PackageId::new(action.plugin.as_str()).ok()?;
        self.installed_sessions.borrow().get(&package).copied()
    }

    fn context_memory_scope(
        &self,
        _binding: &myxstream_actions::events::ContextBinding,
    ) -> myxstream_actions::provider::ContextMemoryScope {
        myxstream_actions::provider::ContextMemoryScope::StoredBinding
    }

    fn has_context_memory(&self) -> bool {
        true
    }

    fn deployment_context(&self, device: &str, control: &str) -> ContextId {
        ContextId::on_device(device, control)
    }

    async fn deliver(&self, context: &ContextId, event: InputEvent) -> Result<Consumed, Error> {
        let (reply, answer) = oneshot::channel();
        let stopped = || Error::Provider(String::from("plugin provider stopped"));
        tokio::time::timeout(REQUEST_TIMEOUT, async {
            self.inbox
                .send(Request::Deliver {
                    context: context.to_owned(),
                    event: Box::new(event),
                    reply,
                })
                .await
                .map_err(|_| stopped())?;
            answer.await.map_err(|_| stopped())?
        })
        .await
        .unwrap_or_else(|_| Err(stopped()))
    }

    fn commands(&self) -> CommandStream {
        let receiver = self
            .commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        Box::pin(Commands(receiver))
    }

    fn validate(
        &self,
        _action: &ActionId,
        _controller: Controller,
        settings: &Settings,
    ) -> Result<Settings, Error> {
        // Plugin actions carry no schema: settings
        // are admitted only as a `JsonObject` (16 KiB, 32 levels).
        // clone: the map is wrapped for the admission check only.
        let value = serde_json::Value::Object(settings.clone());
        JsonObject::<{ crate::stores::settings::MAX_SETTINGS_BYTES }>::try_from(&value)
            .map_err(|error| Error::Validation(error.to_string()))?;
        // clone: the contract returns the (unchanged) settings by value.
        Ok(settings.clone())
    }
}

fn authoring_state(
    state: &myxstream_actions::manifest::StateDefaults,
) -> myxstream_actions::provider::AuthoringState {
    use crate::package::manifest::Member;

    let text = |member: Member| {
        state
            .extra
            .get(member.key())
            .and_then(serde_json::Value::as_str)
    };
    let style = text(Member::StateFontStyle)
        .unwrap_or("")
        .to_ascii_lowercase();
    myxstream_actions::provider::AuthoringState {
        // clone: the stored state owns the provider image reference.
        image: (!state.image.is_empty()).then(|| state.image.clone()),
        provider_image: true,
        title: text(Member::StateTitle).map(str::to_owned),
        show_title: state
            .extra
            .get(Member::StateShowTitle.key())
            .and_then(serde_json::Value::as_bool),
        alignment: text(Member::StateTitleAlignment).map(str::to_owned),
        colour: text(Member::StateTitleColor).map(str::to_owned),
        font_size: state
            .extra
            .get(Member::StateFontSize.key())
            .and_then(serde_json::Value::as_u64)
            .and_then(|size| u8::try_from(size).ok()),
        bold: style.contains("bold"),
        italic: style.contains("italic"),
    }
}

/// The command stream; empty after the first `commands()` call.
struct Commands(Option<mpsc::Receiver<ProviderCommand>>);

impl Stream for Commands {
    type Item = ProviderCommand;

    fn poll_next(
        mut self: Pin<&mut Self>,
        context: &mut TaskContext<'_>,
    ) -> Poll<Option<Self::Item>> {
        match self.0.as_mut() {
            Some(receiver) => receiver.poll_recv(context),
            None => Poll::Ready(None),
        }
    }
}

#[cfg(test)]
mod impl_tests;
