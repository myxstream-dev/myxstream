//! The `builtin` action provider: the async handlers of the
//! built-in actions, behind the shared [`ActionProvider`] contract.
//!
//! Every family of built-in action is here: Audio Desk, Navigation,
//! Device Control, the containers (Multi Action, Multi Action Switch, Random
//! Action, Key Logic and gesture actions, Dial Stack, Action Wheel, Action
//! Trigger), Clocks, System and Soundboard, the "· dispatched" run report
//! and the Volume dial's live level.
//!
//! # Structure
//!
//! [`provider`] implements the provider contract and authoring policy.
//! [`actor`] owns dispatch and lifecycle, [`writer`] performs ordered writes
//! and [`present`] composes the output for each control.
//!
//! One actor task owns every context's state.
//! [`ActionProvider::deliver`] sends it the event and awaits its answer, so
//! the deckd runtime's worker serialises gestures. The actor awaits only audio requests (bounded, later in the
//! actor order); every write to an earlier actor goes through one writer task
//! and comes back as an outcome event, and every read comes from a host
//! snapshot ([`services`] states the contract). Timers (the 0.5 s hold and
//! 0.3 s double-press windows, countdowns), container runs and the writer
//! are tasks in the actor's `JoinSet`. A run asks the actor for each step's
//! plan and performs that step's audio request itself, so a running Multi
//! Action never blocks another control; each control runs one at a time.
//! [`BuiltinProvider::shutdown`] restores held momentary mutes before the
//! actor stops; dropping the provider only aborts.
//!
//! What a slot presents is decided here and sent whole as the native
//! [`OutputCommand::Present`] command.

//! [`ActionProvider`]: myxstream_actions::provider::ActionProvider

//! [`ActionProvider::deliver`]: myxstream_actions::provider::ActionProvider::deliver

//! [`OutputCommand::Present`]: myxstream_actions::events::OutputCommand::Present

mod actor;
mod contained;
mod context;
mod gestures;
mod level;
mod omarchy;
mod outcome;
mod present;
mod run;
mod sequence;
pub mod services;
mod soundboard;
mod system;
mod test_control;

mod provider;
mod writer;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use myxstream_actions::{
    ContextId, DeviceId, Error, ProviderId, Settings, events::ProviderCommand, manifest::Catalogue,
    presentation::NativePresentation,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
};

use crate::validators::Validators;

use actor::observed_live_failure;
pub(crate) use actor::{Edge, Request, StepReply, StepRequest, Timer, Who};
use context::Contexts;
pub(crate) use writer::{Then, Write, brightness_request, log_write_outcome, target_device};
use writer::{write_failed, writer};

pub use gestures::DOUBLE_PRESS;
pub use services::{
    AiUsageAgent, AiUsageLimit, AiUsageSnapshot, AudioTargetAppearance, AudioTargets,
    BatteryReading, ControlRow, ControlRows, DesktopSnapshot, DeviceSnapshot, DisplayState,
    HostServices, HostSnapshot, IntegrationOperation, IntegrationState, MediaPlayerSnapshot,
    MediaSnapshot, RandomIndex, SystemReadings, UsageReading, ops,
};

/// The provider id the runtime routes built-in actions by.
pub const PROVIDER_ID: &str = "builtin";

/// Requests queued to the actor; bounded, so a flood back-pressures the
/// runtime's `deliver` rather than growing without limit.
const INBOX: usize = 256;
/// Commands to the runtime. Reverse traffic is fire-and-forget: a command
/// the full queue refuses is presented again at the next retry tick.
const COMMANDS: usize = 1024;
/// How soon a refused presentation is tried again.
const RETRY: Duration = Duration::from_millis(50);
/// Writes queued to the writer task; a full queue fails the gesture.
const WRITES: usize = 64;
/// How long `shutdown` waits for the restores and the actor.
const SHUTDOWN: Duration = Duration::from_secs(5);
/// A failed audio, Multimedia or AI Usage press yields back to its face after
/// this bound.
const FACE_FAILURE_REPORT: Duration = Duration::from_secs(3);
/// How long a changed deck brightness replaces a Brightness key's title.
const BRIGHTNESS_FEEDBACK: Duration = Duration::from_secs(2);

/// The built-in action provider.
pub struct BuiltinProvider {
    id: ProviderId,
    catalogue: Arc<Catalogue>,
    validators: Arc<Validators>,
    authoring: crate::policy::BuiltinActionCatalogue,
    zones: Arc<dyn crate::validators::TimeZoneCatalog + Send + Sync>,
    controls: watch::Receiver<Arc<ControlRows>>,
    host: watch::Receiver<Arc<HostSnapshot>>,
    media: watch::Receiver<Arc<MediaSnapshot>>,
    path_observations: watch::Receiver<Arc<system::PathObservations>>,
    inbox: mpsc::Sender<Request>,
    // Mutex: `commands()` takes `&self` and hands the one receiver out once;
    // the lock is held only for that `take`, never across an await, so no
    // channel can stand in for it.
    commands: Mutex<Option<mpsc::Receiver<ProviderCommand>>>,
    actor: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for BuiltinProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BuiltinProvider")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl BuiltinProvider {
    /// Starts the provider's actor on the current tokio runtime.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::Manifest`] when the embedded manifests are
    /// invalid (a build defect: deckd must not start), and
    /// [`crate::Error::Runtime`] outside a tokio runtime.
    pub fn start(services: HostServices) -> Result<Self, crate::Error> {
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| crate::Error::Runtime)?;
        let authoring = crate::policy::BuiltinActionCatalogue::new()?;
        let catalogue = authoring.catalogue();
        let validators = authoring.share_validators();
        let (inbox, requests) = mpsc::channel(INBOX);
        let (commands_tx, commands_rx) = mpsc::channel(COMMANDS);
        let (writes_tx, writes_rx) = mpsc::channel(WRITES);
        // clone: `validate` checks zones with the same catalogue.
        let zones = Arc::clone(&services.zones);
        let mut tasks = JoinSet::new();
        let host = services.host.clone(); // clone: synchronous Control Test reads the same latest host snapshot as the actor.
        let controls = services.controls.clone(); // clone: authoring previews read the same latest audio rows as the actor.
        let media = services.media.clone(); // clone: authoring previews read the same latest MPRIS snapshot as the actor.
        // clone: the writer performs the writes with the same services.
        let writer_services = services.clone();
        let (path_observations_tx, path_observations) =
            watch::channel(Arc::new(system::PathObservations::new()));
        // clone: the writer sends outcomes back to the actor.
        let writer_inbox = inbox.clone();
        tasks.spawn_on(writer(writer_services, writes_rx, writer_inbox), &runtime);
        let actor = Actor {
            // clone: the actor watches its own receiver of the rows.
            controls: services.controls.clone(),
            // clone: the actor watches its own receiver of the deck state.
            host: services.host.clone(),
            // clone: the actor watches its own receiver of MPRIS facts.
            media: services.media.clone(),
            services,
            // clone: the actor and `describe` share the immutable catalogue.
            catalogue: Arc::clone(&catalogue),
            // clone: the actor and `validate` share the validators.
            validators: Arc::clone(&validators),
            contexts: Contexts::new(),
            path_observations: path_observations_tx,
            stored_paths: None,
            presented: std::collections::HashMap::new(),
            commands: commands_tx,
            // clone: tasks send their timers and run reports back here.
            inbox: inbox.clone(),
            tasks,
            writes: writes_tx,
            run_writes: None,
            pending_brightness: std::collections::HashMap::new(),
            running_test: None,
            levels: level::Levels::default(),
            retry_armed: false,
            next_token: 0,
            dropped: 0,
        };
        let actor = runtime.spawn(actor.run(requests));
        Ok(Self {
            id: ProviderId::new(PROVIDER_ID),
            catalogue,
            validators,
            authoring,
            zones,
            controls,
            host,
            media,
            path_observations,
            inbox,
            commands: Mutex::new(Some(commands_rx)),
            actor: Mutex::new(Some(actor)),
        })
    }
}

impl BuiltinProvider {
    /// Stops the provider (deckd stop):
    /// every context is fenced, so held momentary mutes are restored (one
    /// restore per target) and runs and timers end; then the actor stops.
    /// Bounded by 5 s; a provider that does not answer in time is aborted.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Provider`] when the actor had already stopped or did
    /// not finish in time.
    pub async fn shutdown(&self) -> Result<(), Error> {
        let (reply, done) = oneshot::channel();
        let stopped = || Error::Provider(String::from("built-in provider stopped"));
        let mut actor = self
            .actor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .ok_or_else(stopped)?;
        let finished = tokio::time::timeout(SHUTDOWN, async {
            self.inbox
                .send(Request::Shutdown { reply })
                .await
                .map_err(|_| stopped())?;
            done.await.map_err(|_| stopped())?;
            (&mut actor).await.map_err(|_| stopped())
        })
        .await;
        if let Ok(result) = finished {
            result
        } else {
            actor.abort();
            let _aborted = actor.await;
            Err(stopped())
        }
    }
}

impl Drop for BuiltinProvider {
    fn drop(&mut self) {
        // Only an abort: `shutdown` is the orderly stop. The actor owns every
        // task in its JoinSet, so this ends them all.
        if let Some(actor) = self
            .actor
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            actor.abort();
        }
    }
}

/// The provider's state owner.
pub(crate) struct Actor {
    services: HostServices,
    controls: watch::Receiver<Arc<ControlRows>>,
    host: watch::Receiver<Arc<HostSnapshot>>,
    media: watch::Receiver<Arc<MediaSnapshot>>,
    catalogue: Arc<Catalogue>,
    validators: Arc<Validators>,
    contexts: Contexts,
    path_observations: watch::Sender<Arc<system::PathObservations>>,
    stored_paths: Option<HashMap<String, Settings>>,
    /// What each context last presented (accepted by the command queue).
    presented: std::collections::HashMap<ContextId, NativePresentation>,
    commands: mpsc::Sender<ProviderCommand>,
    inbox: mpsc::Sender<Request>,
    tasks: JoinSet<()>,
    writes: mpsc::Sender<Write>,
    /// Inside a run's step, writes are captured here and made by the run.
    run_writes: Option<Vec<Write>>,
    /// The last brightness requested per deck, until that write is
    /// answered or the snapshot shows it (fast dial ticks step from it).
    pending_brightness: std::collections::HashMap<DeviceId, i64>,
    running_test: Option<test_control::RunningTest>,
    /// The Volume dials' live levels.
    levels: level::Levels,
    /// A retry tick is pending.
    retry_armed: bool,
    next_token: u64,
    dropped: u64,
}

#[cfg(test)]
mod log_tests;
