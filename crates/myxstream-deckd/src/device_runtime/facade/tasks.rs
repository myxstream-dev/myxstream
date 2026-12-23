//! Runtime construction, presentation writer ownership and task handles.

use super::{
    ActionContract, ActionProvider, Arc, AtomicBool, BTreeMap, BTreeSet, BrightnessCoalescer,
    CatalogRuntimeView, DeckError, DeviceRuntime, DeviceSet, Duration, Handle, HidBridge, HidLanes,
    JoinHandle, LIFECYCLE_TIMEOUT, LiveFrameScheduler, Mutex, OperationalState, Ordering,
    RenderScheduler, RuntimeClock, RuntimeControl, RuntimeDiagnostics, RuntimeJoin, RuntimeOutput,
    RuntimeReporters, mpsc, oneshot, runtime_actor, watch,
};

impl DeviceRuntime {
    pub(in super::super) fn new_joined(
        devices: watch::Receiver<DeviceSet>,
        output: Arc<dyn RuntimeOutput>,
        clock: Arc<dyn RuntimeClock>,
        actions: Arc<dyn ActionContract>,
        desktop_theme: bool,
        controls: mpsc::UnboundedSender<RuntimeControl>,
        reporters: RuntimeReporters,
    ) -> Self {
        let ignored = Arc::new(Mutex::new(BTreeSet::new()));
        let (frame_sink, _frame_sink_rx) = watch::channel(None);
        Self {
            projection: CatalogRuntimeView::with_ignored(devices, Arc::clone(&ignored)), // clone: projection and actor share the session ignored-device set.
            output,
            clock,
            actions,
            desktop_theme,
            ignored,
            mutable: Mutex::new(OperationalState::default()),
            frame_sink,
            controls,
            reduced_motion: AtomicBool::new(false),
            follow_theme: AtomicBool::new(true),
            presentation: reporters.presentation,
            presentation_writes: reporters.presentation_writes,
            plugin_keys: reporters.plugin_keys,
            deployment_reporter: reporters.deployment,
            host: reporters.host,
            control_test_desktop: Mutex::new(None),
            diagnostics: RuntimeDiagnostics::default(),
            #[cfg(test)]
            block_settlement_target: Mutex::new(None),
            #[cfg(test)]
            settlement_entered: tokio::sync::Notify::new(),
            #[cfg(test)]
            release_settlement: tokio::sync::Notify::new(),
            #[cfg(test)]
            wake_requests: Mutex::new(Vec::new()),
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the product join adds only preconstructed provider snapshot publication"
    )]
    pub(crate) fn spawn_joined(
        engine: Handle,
        bridge: Arc<HidBridge>,
        devices: watch::Receiver<DeviceSet>,
        lanes: HidLanes,
        output: Arc<dyn RuntimeOutput>,
        clock: Arc<dyn RuntimeClock>,
        providers: Vec<Arc<dyn ActionProvider>>,
        renderer: Arc<RenderScheduler>,
        frames: Arc<LiveFrameScheduler>,
        join: RuntimeJoin,
    ) -> DeviceRuntimeHandle {
        let RuntimeJoin {
            host,
            commands,
            brightness,
            theme,
            presentation,
            plugin_keys,
        } = join;
        let (controls, control_rx) = commands.map_or_else(mpsc::unbounded_channel, |commands| {
            (commands.sender, commands.receiver)
        });
        let brightness = brightness.unwrap_or_else(BrightnessCoalescer::new);
        let desktop_theme = theme.as_ref().is_some_and(|theme| theme.follows_desktop());
        let copy_writer = presentation.as_ref().map(|store| {
            PresentationWriter::spawn(
                Arc::clone(store), // clone: the writer owns the store beyond runtime construction.
                engine.clone(),    // clone: writer health is reconciled through the engine actor.
            )
        });
        let copy_updates = copy_writer.as_ref().map(PresentationWriter::sender);
        let runtime = Arc::new(Self::new_joined(
            devices.clone(), // clone: projection and actor observe the same latest device set.
            output,
            clock,
            engine.action_contract(),
            desktop_theme,
            controls,
            RuntimeReporters {
                deployment: Some(engine.deployment_reporter()),
                host,
                presentation,
                presentation_writes: copy_updates,
                plugin_keys,
            },
        ));
        if let Some(store) = runtime.presentation.as_ref() {
            runtime
                .reduced_motion
                .store(store.reduced_motion(), Ordering::Release);
        }
        let (stop, stopped) = oneshot::channel();
        let (ready, ready_rx) = oneshot::channel();
        let (provider_refresh, provider_changes) = watch::channel(0_u64);
        let plugin_invalidations = Arc::new(Mutex::new(PluginInvalidations::default()));
        let actor_runtime = Arc::clone(&runtime); // clone: the actor and RPC service share runtime state.
        let catalog_changes = engine.committed_changes();
        let (exit, exited) = watch::channel(());
        let run = runtime_actor(
            engine,
            catalog_changes,
            bridge,
            devices,
            lanes,
            actor_runtime,
            providers,
            provider_changes,
            // clone: the handle and actor share the revoke-time forget queue.
            Arc::clone(&plugin_invalidations),
            renderer,
            frames,
            brightness,
            theme,
            control_rx,
            ready,
            stopped,
        );
        let task = tokio::spawn(async move {
            // Dropped with this future, however it ends, which closes `exited`.
            let _exit = exit;
            run.await;
            if let Some(writer) = copy_writer {
                writer.shutdown().await;
            }
        });
        DeviceRuntimeHandle {
            runtime,
            provider_refresh: PluginProviderRefresh {
                provider_refresh,
                plugin_invalidations,
            },
            stop: Some(stop),
            task: Some(task),
            exited,
            ready: Some(ready_rx),
        }
    }
}

#[derive(Debug)]
pub(in super::super) struct PresentationWriter {
    values: watch::Sender<Option<bool>>,
    stop: Option<oneshot::Sender<()>>,
    pub(in super::super) task: JoinHandle<()>,
}

impl PresentationWriter {
    pub(in super::super) fn spawn(
        store: Arc<crate::presentation::PresentationStore>,
        engine: Handle,
    ) -> Self {
        let (values, mut changes) = watch::channel(None);
        let (stop, mut stopping) = oneshot::channel();
        let task = tokio::spawn(async move {
            let mut last_success = None;
            loop {
                let shutting_down = tokio::select! {
                    biased;
                    _ = &mut stopping => true,
                    result = changes.changed() => result.is_err(),
                };
                let latest = *changes.borrow_and_update();
                if let Some(reduced) = latest
                    && (last_success != Some(reduced) || store.needs_reconcile())
                {
                    let owned = Arc::clone(&store); // clone: blocking file work outlives this poll turn.
                    let joined = tokio::task::spawn_blocking(move || owned.persist(reduced)).await;
                    // A blocking task that did not finish completed no store
                    // operation, so its failure is stamped with the latest one.
                    let persisted = joined.unwrap_or_else(|_| crate::presentation::Persisted {
                        outcome: Err(crate::presentation::SaveProblem::Failed(
                            myxstream_store::FailureReason::Io,
                        )),
                        operation: store.operation(),
                    });
                    let problem = match persisted.outcome {
                        Ok(()) => {
                            last_success = Some(reduced);
                            None
                        }
                        Err(problem) => {
                            store.warn_write_once(problem);
                            Some(problem)
                        }
                    };
                    if let Err(error) = engine
                        .presentation_store_status(
                            store.status(problem),
                            persisted.operation,
                            Arc::clone(&store), // clone: the engine checks the outcome is still the store's latest when it applies it.
                        )
                        .await
                    {
                        tracing::warn!(
                            target: "myxstream_deckd::device_runtime::facade",
                            ?error, "presentation store health could not be published",
                        );
                    }
                }
                if shutting_down {
                    break;
                }
            }
        });
        Self {
            values,
            stop: Some(stop),
            task,
        }
    }

    fn sender(&self) -> watch::Sender<Option<bool>> {
        self.values.clone() // clone: runtime queues the latest value independently of task ownership.
    }

    async fn shutdown(mut self) {
        if let Some(stop) = self.stop.take() {
            let _sent = stop.send(());
        }
        let _joined = (&mut self.task).await;
    }
}

impl Drop for PresentationWriter {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Owner of every async task in a spawned device runtime.
#[derive(Debug)]
pub(crate) struct DeviceRuntimeHandle {
    pub(in super::super) runtime: Arc<DeviceRuntime>,
    provider_refresh: PluginProviderRefresh,
    stop: Option<oneshot::Sender<()>>,
    pub(in super::super) task: Option<JoinHandle<()>>,
    exited: watch::Receiver<()>,
    ready: Option<oneshot::Receiver<()>>,
}

impl DeviceRuntimeHandle {
    /// Wait until the first discovery/reconciliation/render scheduling pass
    /// has completed. An empty physical-device set is ready immediately.
    pub(crate) async fn wait_ready(&mut self) -> Result<(), DeckError> {
        let Some(ready) = self.ready.take() else {
            return Ok(());
        };
        tokio::time::timeout(LIFECYCLE_TIMEOUT, ready)
            .await
            .map_err(|_| DeckError::Internal("initial deck render timed out"))?
            .map_err(|_| DeckError::Internal("device runtime stopped before ready"))
    }

    #[must_use]
    pub(crate) fn is_finished(&self) -> bool {
        self.task
            .as_ref()
            .is_some_and(tokio::task::JoinHandle::is_finished)
    }

    /// Closes when the actor's task ends, by returning or by an abort: the
    /// lifecycle's cue to run its health check.
    #[must_use]
    pub(crate) fn exit_signal(&self) -> watch::Receiver<()> {
        self.exited.clone() // clone: the lifecycle waits on its own receiver.
    }

    #[must_use]
    pub(crate) fn runtime(&self) -> Arc<DeviceRuntime> {
        Arc::clone(&self.runtime) // clone: serve/RPC retains the runtime while this handle owns its actor.
    }

    #[must_use]
    pub(crate) fn plugin_provider_refresh(&self) -> PluginProviderRefresh {
        self.provider_refresh.clone() // clone: serve and the plugin host share the coalesced refresh sender.
    }

    #[cfg_attr(
        not(any(test, feature = "bench")),
        expect(
            dead_code,
            reason = "serve stops through `stop_bounded`; tests and the bench fixture join without a limit"
        )
    )]
    pub(crate) async fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _sent = stop.send(());
        }
        if let Some(task) = self.task.take() {
            let _joined = task.await;
        }
    }

    /// Stop within the lifecycle bound, aborting and joining the actor when
    /// it does not acknowledge the graceful request.
    pub(crate) async fn stop_bounded(mut self, limit: Duration) -> bool {
        if let Some(stop) = self.stop.take() {
            let _sent = stop.send(());
        }
        let Some(mut task) = self.task.take() else {
            return true;
        };
        if tokio::time::timeout(limit, &mut task).await.is_ok() {
            true
        } else {
            task.abort();
            let _aborted = task.await;
            false
        }
    }
}

/// Coalesced edge from plugin lifecycle changes into the live device actor.
/// A generation is sufficient: the actor always rebuilds the complete
/// provider index from the providers' latest immutable catalogues.
#[derive(Clone, Debug)]
pub(crate) struct PluginProviderRefresh {
    provider_refresh: watch::Sender<u64>,
    plugin_invalidations: Arc<Mutex<PluginInvalidations>>,
}

#[derive(Debug, Default)]
pub(in super::super) struct PluginInvalidations {
    pub(in super::super) profiles: BTreeSet<String>,
    pub(in super::super) removed_packages:
        BTreeMap<myxstream_core::values::PackageId, oneshot::Sender<bool>>,
    pub(in super::super) replaced_packages: BTreeSet<myxstream_core::values::PackageId>,
}

impl PluginProviderRefresh {
    pub(crate) fn changed(&self) {
        self.provider_refresh
            .send_modify(|generation| *generation = generation.wrapping_add(1));
    }

    pub(crate) fn forget_profile_switches(&self, installation: &myxstream_core::values::Id) {
        if let Ok(mut invalidated) = self.plugin_invalidations.lock() {
            invalidated
                .profiles
                .insert(installation.as_str().to_owned());
        }
        self.changed();
    }

    pub(crate) async fn package_removed(
        &self,
        package: &myxstream_core::values::PackageId,
    ) -> bool {
        let (reply, saved) = oneshot::channel();
        if let Ok(mut invalidated) = self.plugin_invalidations.lock() {
            invalidated
                .removed_packages
                .insert(package.to_owned(), reply);
        } else {
            tracing::warn!(
                target: "myxstream_deckd::device_runtime::facade",
                %package, "removed plugin display cleanup could not be queued",
            );
            return false;
        }
        self.changed();
        if let Ok(Ok(saved)) = tokio::time::timeout(Duration::from_secs(5), saved).await {
            saved
        } else {
            tracing::warn!(
                target: "myxstream_deckd::device_runtime::facade",
                %package, "removed plugin display cleanup was not acknowledged",
            );
            false
        }
    }

    pub(crate) fn package_replaced(&self, package: &myxstream_core::values::PackageId) {
        if let Ok(mut invalidated) = self.plugin_invalidations.lock() {
            invalidated.replaced_packages.insert(package.to_owned());
        }
        self.changed();
    }
}

impl Drop for DeviceRuntimeHandle {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

#[cfg(test)]
mod impl_tests;
