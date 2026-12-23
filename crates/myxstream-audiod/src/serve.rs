//! Product audiod lifecycle.
//!
//! Real operating-system and PipeWire seams are constructed by `main`; this
//! module only coordinates the injected backend, meter plane, early-bound
//! socket, stores, and shutdown signal.
//!
//! - `tests`: Lifecycle and shutdown scenarios with fake adapters.
//! - `startup`: Store loading, initial model setup and startup waits.
//! - `signal_test`: Signal handling tests.

use std::collections::BTreeSet;
use std::io;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use myxstream_ipc::dto::audio::MAX_LEVEL_SELECTION;
use myxstream_ipc::dto::audio::profile;
use myxstream_ipc::dto::system::AppId;
use myxstream_ipc::limits::Channel;
use myxstream_ipc::server::{BoundSocket, Server, ServerConfig};
use myxstream_ipc::types::{AudioId, Count, Text};
use myxstream_mixer::backend::AudioBackend;
use myxstream_mixer::transition::BackendOperation;
use myxstream_pw::MeterPlane;

#[cfg(test)]
mod signal_test;
use tokio::sync::{oneshot, watch};

use crate::engine::{LifecycleEvent, RuntimeEvent, Snapshot};
use crate::{engine, rpc};

pub const EXIT_OK: u8 = 0;
pub const EXIT_FAILURE: u8 = 1;
pub const EXIT_ALREADY_RUNNING: u8 = 4;
pub const EXIT_PREREQUISITES: u8 = 5;
pub const EXIT_CORE_LOST: u8 = 6;

const IPC_DRAIN_DEADLINE: Duration = Duration::from_secs(46);
const IPC_TASK_WAIT: Duration = Duration::from_secs(47);
const FREEZE_WAIT: Duration = Duration::from_secs(2);
const FLUSH_WAIT: Duration = Duration::from_secs(5);
const QUIESCE_WAIT: Duration = Duration::from_secs(5);
const METER_STOP_WAIT: Duration = Duration::from_secs(3);
const METER_START_WAIT: Duration = Duration::from_secs(6);
const ORDERED_SHUTDOWN_WAIT: Duration = Duration::from_secs(82);
const TASK_JOIN_WAIT: Duration = Duration::from_secs(1);

/// The product's one multi-thread runtime and its SIGINT/SIGTERM
/// streams, built immediately after the single-threaded early
/// bind, before any store or backend work.
pub struct SignalFlag {
    runtime: tokio::runtime::Runtime,
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
}

impl std::fmt::Debug for SignalFlag {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SignalFlag").finish_non_exhaustive()
    }
}

struct SignalInputs {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
}

impl SignalFlag {
    /// Build the product runtime and install both lifecycle signal streams.
    /// Call this immediately after the early socket bind.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if either signal handler cannot be registered.
    pub fn install() -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        let (interrupt, terminate) = {
            let _entered = runtime.enter();
            (
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?,
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?,
            )
        };
        Ok(Self {
            runtime,
            interrupt,
            terminate,
        })
    }

    fn into_parts(self) -> (tokio::runtime::Runtime, SignalInputs) {
        (
            self.runtime,
            SignalInputs {
                interrupt: self.interrupt,
                terminate: self.terminate,
            },
        )
    }
}

impl SignalInputs {
    fn receiver(mut self) -> (watch::Receiver<bool>, tokio::task::JoinHandle<()>) {
        let (sender, receiver) = watch::channel(false);
        let task = tokio::spawn(async move {
            tokio::select! {
                _ = self.interrupt.recv() => {}
                _ = self.terminate.recv() => {}
                () = sender.closed() => return,
            }
            sender.send_replace(true);
        });
        (receiver, task)
    }
}

trait Observer: Send + Sync {
    fn step(&self, step: &str);

    fn ready(&self, _snapshot: Arc<Snapshot>) {}

    #[cfg(test)]
    fn fail_controller_start(&self) -> bool {
        false
    }

    #[cfg(test)]
    fn abort_engine_actor_at_ready(&self) -> bool {
        false
    }
}

#[derive(Debug)]
struct NoopObserver;

impl Observer for NoopObserver {
    fn step(&self, _step: &str) {}
}

/// Run the already-gated, early-bound product daemon to completion. The
/// caller retains the instance lock and drops it only after this returns.
#[must_use]
pub fn run(
    roots: myxstream_core::roots::Roots,
    socket: BoundSocket,
    backend: Box<dyn AudioBackend>,
    meters: Box<dyn MeterPlane>,
    desktop: Option<Arc<dyn crate::device_keys::AudioKeyDesktop>>,
    signals: SignalFlag,
) -> ExitCode {
    let (runtime, signals) = signals.into_parts();
    // clone: the watchdog thread spawns its probes through its own handle.
    let watchdog = match crate::watchdog::Watchdog::start(runtime.handle().clone()) {
        Ok(watchdog) => Some(watchdog),
        Err(error) => {
            tracing::warn!(%error, "audiod runtime watchdog not started");
            None
        }
    };
    let status = runtime.block_on(async {
        let (stopping, mut signal_task) = signals.receiver();
        let status = coordinate(
            roots,
            socket,
            backend,
            meters,
            desktop,
            stopping,
            &NoopObserver,
        )
        .await;
        if tokio::time::timeout(TASK_JOIN_WAIT, &mut signal_task)
            .await
            .is_err()
        {
            tracing::warn!("audiod signal task join timed out");
            signal_task.abort();
            let _aborted = signal_task.await;
        }
        status
    });
    // Stop the watchdog before the runtime shuts down.
    drop(watchdog);
    runtime.shutdown_timeout(TASK_JOIN_WAIT);
    ExitCode::from(status)
}

fn terminal(engine: &engine::Engine, stop: &watch::Receiver<bool>) -> Option<u8> {
    if *stop.borrow() {
        return Some(EXIT_OK);
    }
    engine.core_lost_reason().map(|reason| {
        tracing::error!(%reason, "PipeWire core connection was lost during startup");
        EXIT_CORE_LOST
    })
}

async fn stop_before_listen(engine: engine::Engine, socket: BoundSocket, code: u8) -> u8 {
    let deadline = tokio::time::Instant::now() + ORDERED_SHUTDOWN_WAIT;
    let teardown_at = teardown_start(deadline);
    if tokio::time::timeout_at(
        step_deadline(teardown_at, FREEZE_WAIT),
        engine.freeze_background(),
    )
    .await
    .is_err()
    {
        tracing::error!("audiod startup background-loop stop timed out");
    }
    if tokio::time::timeout_at(
        step_deadline(teardown_at, FLUSH_WAIT),
        engine.flush_persistence(),
    )
    .await
    .is_err()
    {
        tracing::error!("audiod startup persistence flush timed out");
    }
    if tokio::time::timeout_at(step_deadline(teardown_at, QUIESCE_WAIT), engine.quiesce())
        .await
        .is_err()
    {
        tracing::error!("audiod startup controller quiesce timed out");
    }
    engine.stop_after_quiesce_until(deadline).await;
    if let Err(error) = socket.close() {
        tracing::error!(%error, "could not remove the early-bound audiod socket");
        return EXIT_FAILURE;
    }
    code
}

async fn ordered_shutdown(
    shutdown: Option<oneshot::Sender<()>>,
    server_task: Option<tokio::task::JoinHandle<io::Result<()>>>,
    service: Arc<rpc::AudioService>,
    device_keys: Option<crate::device_keys::Running>,
    engine: engine::Engine,
    observer: &dyn Observer,
) -> bool {
    // One deadline is taken at shutdown entry (immediately after the signal
    // or other terminal event) so nested step caps cannot exceed systemd's
    // shipped 90-second stop timeout. Runtime task joining has one further
    // second, for an approximately 83-second total budget. Every step before
    // the backend teardown ends by `teardown_at`, so the teardown, which
    // restores the default sink, always has its whole bound.
    let deadline = tokio::time::Instant::now() + ORDERED_SHUTDOWN_WAIT;
    let teardown_at = teardown_start(deadline);
    observer.step("shutdown.stop_accepting");
    if let Some(shutdown) = shutdown {
        let _sent = shutdown.send(());
    }
    if let Some(device_keys) = device_keys {
        device_keys.stop().await;
        observer.step("shutdown.device_keys_stopped");
    }
    if let Some(task) = server_task {
        let mut task = task;
        match tokio::time::timeout_at(step_deadline(teardown_at, IPC_TASK_WAIT), &mut task).await {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(error))) => tracing::error!(%error, "audiod IPC shutdown failed"),
            Ok(Err(error)) => tracing::error!(%error, "audiod IPC task failed"),
            Err(_) => {
                tracing::error!("audiod IPC shutdown timed out");
                task.abort();
                let _aborted = task.await;
            }
        }
    }
    observer.step("shutdown.ipc_drained");
    if tokio::time::timeout_at(
        step_deadline(teardown_at, FREEZE_WAIT),
        engine.freeze_background(),
    )
    .await
    .is_err()
    {
        tracing::error!("audiod background-loop stop timed out");
    }
    observer.step("shutdown.background_frozen");
    if tokio::time::timeout_at(
        step_deadline(teardown_at, FLUSH_WAIT),
        engine.flush_persistence(),
    )
    .await
    .is_err()
    {
        tracing::error!("audiod persistence flush timed out");
    }
    observer.step("shutdown.persistence_flushed");
    if tokio::time::timeout_at(step_deadline(teardown_at, QUIESCE_WAIT), engine.quiesce())
        .await
        .is_err()
    {
        tracing::error!("audiod controller quiesce timed out");
    }
    observer.step("shutdown.engine_quiesced");
    let meters_stopped = if tokio::time::timeout_at(
        step_deadline(teardown_at, METER_STOP_WAIT),
        service.stop_meters(),
    )
    .await
    .is_err()
    {
        tracing::error!("audiod meter-plane stop timed out");
        false
    } else {
        true
    };
    observer.step("shutdown.meters_stopped");
    observer.step("shutdown.backend_teardown");
    let backend_stopped = engine.stop_after_quiesce_until(deadline).await;
    meters_stopped && backend_stopped
}

fn graph_outcome(exit: u8, torn_down: bool) -> &'static str {
    if exit == EXIT_CORE_LOST {
        "core_lost"
    } else if torn_down {
        "torn_down"
    } else {
        "budget_exceeded"
    }
}

/// The instant by which every shutdown step before the backend teardown
/// ends: the teardown keeps the last `ENGINE_STOP_WAIT` of the budget.
fn teardown_start(deadline: tokio::time::Instant) -> tokio::time::Instant {
    deadline
        .checked_sub(engine::ENGINE_STOP_WAIT)
        .unwrap_or(deadline)
}

fn step_deadline(
    shutdown_deadline: tokio::time::Instant,
    step_budget: Duration,
) -> tokio::time::Instant {
    shutdown_deadline.min(tokio::time::Instant::now() + step_budget)
}

#[expect(
    clippy::too_many_lines,
    reason = "the numbered sequence is kept visibly linear"
)]
async fn coordinate(
    roots: myxstream_core::roots::Roots,
    socket: BoundSocket,
    backend: Box<dyn AudioBackend>,
    mut meters: Box<dyn MeterPlane>,
    desktop: Option<Arc<dyn crate::device_keys::AudioKeyDesktop>>,
    mut stop: watch::Receiver<bool>,
    observer: &dyn Observer,
) -> u8 {
    let loaded = match load_stores(&roots, &stop, observer).await {
        Ok(Some(loaded)) => loaded,
        Ok(None) => {
            let _closed = socket.close();
            return EXIT_OK;
        }
        Err(error) => {
            tracing::error!(%error, "could not load audiod stores");
            let _closed = socket.close();
            return EXIT_FAILURE;
        }
    };
    let before_system = Arc::new(loaded.snapshot.clone()); // clone: persistence needs the loaded baseline beside the startup candidate.
    let first_launch = loaded.first_launch;
    let timestamp = myxstream_core::timestamp::Timestamp::new(time::OffsetDateTime::now_utc())
        .and_then(myxstream_core::timestamp::Timestamp::format_rfc3339)
        .unwrap_or_else(|_| String::from("1970-01-01T00:00:00Z"));
    let system = tokio::task::spawn_blocking(move || {
        let initial = with_system_channel(loaded.snapshot);
        if first_launch {
            with_first_launch_default(initial, timestamp)
        } else {
            initial
        }
    });
    let mut stopping = stop.clone(); // clone: CPU-heavy budget encoding remains signal-interruptible at its boundary.
    let initial = match join_or_stop(system, &mut stopping).await {
        Ok(Some(initial)) => initial,
        Ok(None) => {
            let _closed = socket.close();
            return EXIT_OK;
        }
        Err(error) => {
            tracing::error!(%error, "System channel budget task failed");
            let _closed = socket.close();
            return EXIT_FAILURE;
        }
    };
    observer.step("system.ensure");
    let persistence = engine::persist::spawn(
        roots.clone(),              // clone: the persistence worker owns resolved roots.
        Arc::clone(&before_system), // clone: the persistence worker retains the baseline used below.
        loaded.armed,
    );
    if initial != *before_system {
        persistence.publish(Arc::new(initial.clone())); // clone: persistence queues the ensured image while the engine consumes it.
    }
    observer.step("controllers.sync");
    let mut engine =
        engine::spawn_for_serve(initial, backend, persistence, loaded.persistence.clone()); // clone: engine owns status while startup retains the load bundle.
    if let Some(code) = terminal(&engine, &stop) {
        return stop_before_listen(engine, socket, code).await;
    }
    observer.step("backend.start");
    let captured_default = match engine.wait_started().await {
        Ok(captured) => captured,
        Err(error) => {
            let code = if matches!(error, myxstream_mixer::Error::CoreUnavailable(_)) {
                tracing::error!(%error, "PipeWire control context could not connect");
                EXIT_CORE_LOST
            } else {
                tracing::error!(%error, "audio backend startup failed");
                EXIT_FAILURE
            };
            return stop_before_listen(engine, socket, code).await;
        }
    };
    let handle = engine.handle();
    if let Some(code) = terminal(&engine, &stop) {
        return stop_before_listen(engine, socket, code).await;
    }

    observer.step("devices.seed");
    if let Err(error) = handle.seed_devices(captured_default, first_launch).await {
        tracing::warn!(%error, "startup device cache could not be seeded");
    }

    observer.step("pause-policy");
    if let Err(error) = handle
        .set_startup_pause_policy(handle.snapshot().audio.pause_playback_on_device_removal)
        .await
    {
        tracing::warn!(%error, "WirePlumber pause-playback policy could not be saved");
    }
    if let Some(code) = terminal(&engine, &stop) {
        return stop_before_listen(engine, socket, code).await;
    }

    let graph = Arc::clone(&handle.snapshot().model); // clone: graph iteration must outlive the temporary snapshot handle.
    for channel in &graph.channels {
        observer.step("realise.channel");
        if let Err(error) = handle
            .realise(BackendOperation::ApplyChannel(channel.clone())) // clone: the backend job owns this guarded graph item.
            .await
        {
            tracing::error!(%error, channel = %channel.id, "Input Channel realise failed");
        }
        if let Some(code) = terminal(&engine, &stop) {
            return stop_before_listen(engine, socket, code).await;
        }
    }
    for mix in &graph.mixes {
        observer.step("realise.mix");
        if let Err(error) = handle
            .realise(BackendOperation::ApplyMix(mix.clone())) // clone: the backend job owns this guarded graph item.
            .await
        {
            tracing::error!(%error, mix = %mix.id, "Output Channel realise failed");
        }
        if let Some(code) = terminal(&engine, &stop) {
            return stop_before_listen(engine, socket, code).await;
        }
    }
    for cell in &graph.cells {
        observer.step("realise.cell");
        if let Err(error) = handle
            .realise(BackendOperation::ApplyCell(cell.clone())) // clone: the backend job owns this guarded graph item.
            .await
        {
            tracing::error!(%error, channel = %cell.channel_id, mix = %cell.mix_id, "Mix Channel realise failed");
        }
        if let Some(code) = terminal(&engine, &stop) {
            return stop_before_listen(engine, socket, code).await;
        }
    }
    observer.step("realise.cells.reconcile");
    if let Err(error) = handle.reconcile_cells_startup().await {
        tracing::error!(%error, "Mix Channel startup reconciliation failed");
    }
    if let Some(code) = terminal(&engine, &stop) {
        return stop_before_listen(engine, socket, code).await;
    }

    observer.step("sources");
    if let Ok(Some(sources)) = handle.reader().list_sources().await {
        // A hidden source is absent, so
        // no channel captures from it.
        let hidden = Arc::clone(&handle.snapshot().hidden_devices); // clone: the list outlives the temporary snapshot.
        let available = sources
            .into_iter()
            .map(|source| source.name)
            .filter(|name| !hidden.iter().any(|hidden| hidden == name))
            .collect::<BTreeSet<_>>();
        for channel in graph
            .channels
            .iter()
            .filter(|channel| !channel.source_node.is_empty())
        {
            if let Err(error) = handle
                .realise(BackendOperation::SetChannelSource {
                    channel: channel.clone(), // clone: the backend job owns the binding candidate.
                    available_sources: available.clone(), // clone: every guarded source operation needs the full observed set.
                })
                .await
            {
                tracing::error!(%error, channel = %channel.id, "physical input binding failed");
            }
            if let Some(code) = terminal(&engine, &stop) {
                return stop_before_listen(engine, socket, code).await;
            }
        }
    } else {
        tracing::warn!("physical input sources could not be listed");
    }

    observer.step("profile.repair");
    let profiles = Arc::clone(&handle.snapshot().profiles); // clone: repair selection outlives the temporary snapshot handle.
    if profiles.active_profile_id.is_none()
        && !profiles.profiles.is_empty()
        && let Some(id) = profiles
            .profiles
            .iter()
            .find(|profile| profile.id == "default")
            .or_else(|| profiles.profiles.first())
            .and_then(|profile| AudioId::new(&profile.id).ok())
        && let Err(error) = handle.load_profile(profile::IdParams { id }).await
    {
        tracing::error!(%error, "active mixer profile repair failed");
    }
    if let Some(code) = terminal(&engine, &stop) {
        return stop_before_listen(engine, socket, code).await;
    }

    observer.step("controllers.start");
    #[cfg(test)]
    let controllers = if observer.fail_controller_start() {
        Err(myxstream_mixer::Error::Backend(String::from(
            "injected controller startup failure",
        )))
    } else {
        handle.start_controllers().await
    };
    #[cfg(not(test))]
    let controllers = handle.start_controllers().await;
    if let Err(error) = controllers {
        tracing::error!(%error, "audio controllers could not start");
        return stop_before_listen(engine, socket, EXIT_FAILURE).await;
    }
    observer.step("streams.observe");
    if let Err(error) = handle.observe_streams().await {
        tracing::warn!(%error, "startup stream pin reconciliation failed");
    }
    if let Some(code) = terminal(&engine, &stop) {
        return stop_before_listen(engine, socket, code).await;
    }

    let methods = match rpc::methods() {
        Ok(methods) => methods,
        Err(error) => {
            tracing::error!(%error, "audiod RPC table is invalid");
            return stop_before_listen(engine, socket, EXIT_FAILURE).await;
        }
    };
    let config = match Text::new(env!("CARGO_PKG_VERSION"))
        .map_err(|_| "invalid product version")
        .and_then(|version| {
            ServerConfig::new(Channel::Audiod, AppId::Audio, version)
                .map_err(|_| "invalid audiod server configuration")
        })
        .and_then(|config| {
            let limit = u64::try_from(MAX_LEVEL_SELECTION)
                .ok()
                .and_then(Count::new)
                .ok_or("invalid maxLevelSelection constant")?;
            config
                .with_limit("maxLevelSelection", limit)
                .map_err(|_| "invalid audiod server limit")
                .map(|config| config.with_shutdown_drain(IPC_DRAIN_DEADLINE))
        }) {
        Ok(config) => config,
        Err(error) => {
            tracing::error!(error, "audiod server configuration failed");
            return stop_before_listen(engine, socket, EXIT_FAILURE).await;
        }
    };
    let server = match Server::new_with(config, methods, |hub| {
        Arc::new(rpc::AudioService::new(
            handle.clone(), // clone: server connections share the engine handle.
            hub,
            loaded.persistence,
        ))
    }) {
        Ok(server) => server,
        Err(error) => {
            tracing::error!(%error, "audiod server could not be built");
            return stop_before_listen(engine, socket, EXIT_FAILURE).await;
        }
    };
    let service = server.service();
    let socket_path = socket.path().to_path_buf();
    let listener = match socket.listen() {
        Ok(listener) => listener,
        Err(error) => {
            tracing::error!(%error, "audiod socket could not listen");
            service.stop_meters().await;
            engine.stop().await;
            return EXIT_FAILURE;
        }
    };
    observer.step("ipc.listen");
    let (server_shutdown, shutdown) = oneshot::channel();
    let mut server_task = tokio::spawn(server.serve(listener, async move {
        let _requested = shutdown.await;
    }));

    let start_failed = 'start: {
        observer.step("meters.start");
        let meter_start =
            tokio::time::timeout(METER_START_WAIT, meters.start(engine.event_sink())).await;
        if let Err(error) = meter_start.unwrap_or_else(|_| {
            Err(myxstream_pw::MeterError::Unavailable(String::from(
                "meter context start timed out",
            )))
        }) {
            tracing::error!(%error, "PipeWire meter context could not connect");
            break 'start Some(EXIT_CORE_LOST);
        }
        if !matches!(
            tokio::time::timeout(METER_START_WAIT, service.install_meter_plane(meters)).await,
            Ok(true)
        ) {
            tracing::error!("audiod meter-plane install timed out");
            break 'start Some(EXIT_FAILURE);
        }
        observer.step("output-policy.start");
        if let Err(error) = handle.start_output_policy().await {
            tracing::error!(%error, "output-device policy could not start");
            break 'start Some(EXIT_FAILURE);
        }
        None
    };
    if let Some(code) = start_failed {
        ordered_shutdown(
            Some(server_shutdown),
            Some(server_task),
            service,
            None,
            engine,
            observer,
        )
        .await;
        return code;
    }
    let device_keys = desktop.map(|desktop| crate::device_keys::spawn(handle.clone(), desktop)); // clone: the device-key actor shares the engine request handle.
    let device_keys = device_keys.map(|(running, actions)| {
        handle.install_device_keys(actions);
        running
    });
    handle.mark_ready();
    observer.step("ready");
    observer.ready(handle.snapshot());
    tracing::info!(socket = %socket_path.display(), "myxstream-audiod ready");

    #[cfg(test)]
    if observer.abort_engine_actor_at_ready() {
        engine.abort_actor_for_test();
    }

    let mut server_finished = false;
    let exit = loop {
        if let Some(code) = terminal(&engine, &stop) {
            break code;
        }
        tokio::select! {
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    break EXIT_OK;
                }
            }
            event = engine.next_runtime_event() => match event {
                Some(RuntimeEvent::Meter(command)) => service.apply_meter_command(command),
                Some(RuntimeEvent::Lifecycle(LifecycleEvent::CoreLost { reason })) => {
                    tracing::error!(%reason, "PipeWire core connection was lost");
                    break EXIT_CORE_LOST;
                }
                None => {
                    tracing::error!("audiod engine event stream stopped");
                    break EXIT_FAILURE;
                }
            },
            result = &mut server_task => {
                server_finished = true;
                match result {
                    Ok(Ok(())) => tracing::error!("audiod IPC server stopped unexpectedly"),
                    Ok(Err(error)) => tracing::error!(%error, "audiod IPC server failed"),
                    Err(error) => tracing::error!(%error, "audiod IPC task failed"),
                }
                break EXIT_FAILURE;
            }
        }
    };
    let torn_down = ordered_shutdown(
        Some(server_shutdown),
        (!server_finished).then_some(server_task),
        service,
        device_keys,
        engine,
        observer,
    )
    .await;
    tracing::info!(
        graph = graph_outcome(exit, torn_down),
        "myxstream-audiod stopped"
    );
    exit
}

#[cfg(test)]
mod tests;

mod startup;
use startup::{join_or_stop, load_stores, with_first_launch_default, with_system_channel};
