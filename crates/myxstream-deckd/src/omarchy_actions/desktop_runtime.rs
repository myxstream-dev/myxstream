//! Desktop runtime responsibilities.

use super::{
    ActionError, Arc, BTreeSet, CapabilityRequest, DesktopActionSeam, HotkeyPresetRow,
    MAX_MEDIA_PLAYER_WATCHERS, MEDIA_MONITOR_RETRY, MediaBus, MediaEvent, MediaMetadata,
    MediaMonitor, MediaRefresh, MediaSnapshot, MediaTracker, Mutex, OmarchyActions, PlaybackStatus,
    Value, async_trait, mpsc, watch,
};

#[async_trait]
impl DesktopActionSeam for OmarchyActions {
    fn media_snapshot(&self) -> watch::Receiver<Arc<MediaSnapshot>> {
        self.media_tx.subscribe()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the one MPRIS observer actor handles discovery, status and metadata edges"
    )]
    async fn start(&self) -> Result<(), ActionError> {
        let mut monitor = self
            .media_monitor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if monitor.is_some() {
            return Ok(());
        }
        let bus = Arc::clone(&self.media_bus); // clone: the observer task owns the MPRIS bus for its lifetime.
        let tracker = Arc::clone(&self.media_tracker); // clone: actions and the observer share status history.
        let media_tx = self.media_tx.clone(); // clone: the observer publishes latest-value presentation facts.
        let (stop, stop_rx) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut actor_stop = stop_rx;
            let mut first_snapshot = true;
            while !*actor_stop.borrow() {
                let (changed_tx, mut changed_rx) = mpsc::channel(64);
                let monitor_bus = Arc::clone(&bus); // clone: monitor child and refresh actor use the same bus seam.
                let monitor_stop = actor_stop.clone(); // clone: monitor child and refresh actor observe one stop edge.
                let mut bus_task =
                    tokio::spawn(
                        async move { monitor_bus.monitor(changed_tx, monitor_stop).await },
                    );
                let mut metadata_task = None;
                let mut pending_metadata = BTreeSet::new();
                let mut restart = false;
                loop {
                    tokio::select! {
                        changed = changed_rx.recv() => match changed {
                            Some(MediaEvent::Initial(players)) => {
                                let mode = if first_snapshot {
                                    MediaRefresh::Initialise
                                } else {
                                    MediaRefresh::Reconcile
                                };
                                if let Err(error) = refresh_media(
                                    &bus,
                                    &tracker,
                                    players,
                                    mode,
                                    &mut actor_stop,
                                ).await {
                                    tracing::warn!(%error, "initial media-player observation failed");
                                } else {
                                    first_snapshot = false;
                                    publish_media(&tracker, &media_tx);
                                }
                            }
                            Some(MediaEvent::Appeared(player)) => {
                                if let Err(error) = refresh_media(
                                    &bus,
                                    &tracker,
                                    vec![player],
                                    MediaRefresh::Appearance,
                                    &mut actor_stop,
                                ).await {
                                    tracing::debug!(%error, "media-player appearance query failed");
                                } else {
                                    publish_media(&tracker, &media_tx);
                                }
                            }
                            Some(MediaEvent::Disappeared(player)) => {
                                tracker
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .remove(&player);
                                publish_media(&tracker, &media_tx);
                            }
                            Some(MediaEvent::Status(player, status)) => {
                                observe_media_status(&tracker, player, status);
                                publish_media(&tracker, &media_tx);
                            }
                            Some(MediaEvent::Metadata(player)) => {
                                if metadata_task.is_some() {
                                    if pending_metadata.contains(&player)
                                        || pending_metadata.len() < MAX_MEDIA_PLAYER_WATCHERS
                                    {
                                        pending_metadata.insert(player);
                                    }
                                } else {
                                    metadata_task = Some(spawn_metadata_query(&bus, player));
                                }
                            }
                            None => {
                                restart = true;
                                break;
                            }
                        },
                        result = async {
                            match metadata_task.as_mut() {
                                Some(task) => Some(task.await),
                                None => None,
                            }
                        }, if metadata_task.is_some() => {
                            metadata_task.take();
                            if let Some(Ok((player, result))) = result {
                                let superseded = pending_metadata.remove(&player);
                                if !superseded {
                                    tracker
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                                        // clone: the pending scheduler may need the completed identity again below.
                                        .observe_metadata(player.clone(), result.unwrap_or_default());
                                    publish_media(&tracker, &media_tx);
                                }
                                let next = if superseded {
                                    Some(player)
                                } else {
                                    pending_metadata.pop_first()
                                };
                                if let Some(player) = next {
                                    metadata_task = Some(spawn_metadata_query(&bus, player));
                                }
                            } else if let Some(player) = pending_metadata.pop_first() {
                                metadata_task = Some(spawn_metadata_query(&bus, player));
                            }
                        }
                        () = wait_for_media_stop(&mut actor_stop) => break,
                        result = &mut bus_task => {
                            match result {
                                Ok(Ok(())) => tracing::warn!("media-player observer stopped"),
                                Ok(Err(error)) => tracing::warn!(%error, "media-player observer stopped"),
                                Err(error) => tracing::warn!(%error, "media-player observer task failed"),
                            }
                            restart = true;
                            break;
                        }
                    }
                }
                if let Some(task) = metadata_task.take() {
                    task.abort();
                    let _cancelled = task.await;
                }
                // Closing the receiver lets a still-running monitor observe
                // its output edge before shutdown waits for it.
                drop(changed_rx);
                if !bus_task.is_finished() {
                    let _ = bus_task.await;
                }
                if *actor_stop.borrow() {
                    break;
                }
                if restart {
                    tokio::select! {
                        () = tokio::time::sleep(MEDIA_MONITOR_RETRY) => {}
                        () = wait_for_media_stop(&mut actor_stop) => break,
                    }
                }
            }
        });
        *monitor = Some(MediaMonitor { stop, task });
        Ok(())
    }

    fn hotkey_presets(&self) -> Vec<HotkeyPresetRow> {
        super::hotkey_presets::defaults()
    }

    async fn hotkey_presets_with_bindings(&self) -> Result<Vec<HotkeyPresetRow>, ActionError> {
        self.read_hotkey_presets().await.map_err(capability)
    }

    async fn invoke(&self, request: CapabilityRequest) -> Result<Value, ActionError> {
        self.execute(request).await.map_err(capability)
    }

    async fn shutdown(&self) {
        let monitor = self
            .media_monitor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(mut monitor) = monitor {
            let _sent = monitor.stop.send(true);
            let _joined = (&mut monitor.task).await;
        }
    }
}

pub(super) async fn refresh_media(
    bus: &Arc<dyn MediaBus>,
    tracker: &Arc<Mutex<MediaTracker>>,
    players: Vec<String>,
    mode: MediaRefresh,
    stop: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let unknown = {
        let tracker = tracker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        players
            .into_iter()
            .filter(|player| {
                matches!(mode, MediaRefresh::Initialise | MediaRefresh::Reconcile)
                    || tracker
                        .players
                        .get(player)
                        .is_none_or(|activity| activity.status == PlaybackStatus::Unknown)
            })
            .collect::<Vec<_>>()
    };
    let mut queries = tokio::task::JoinSet::new();
    for player in unknown {
        let bus = Arc::clone(bus); // clone: each concurrent status query owns the bus seam until it completes or is cancelled.
        queries.spawn(async move {
            let status = bus.playback_status(&player).await.unwrap_or_default();
            (player, status)
        });
    }
    let mut observations = Vec::new();
    while !queries.is_empty() {
        tokio::select! {
            biased;
            () = wait_for_media_stop(stop) => {
                return Ok(());
            }
            result = queries.join_next() => {
                if let Some(Ok(observation)) = result {
                    observations.push(observation);
                }
            }
        }
    }
    observations.sort_by(|left, right| left.0.cmp(&right.0));
    let statuses = observations
        .iter()
        // clone: the tracker owns stable player identities after observations are consumed.
        .map(|(player, status)| (player.clone(), *status))
        .collect();
    {
        let mut tracker_guard = tracker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match mode {
            MediaRefresh::Initialise => tracker_guard.initialise(statuses),
            MediaRefresh::Reconcile => tracker_guard.reconcile_snapshot(statuses),
            MediaRefresh::Appearance => {
                for (player, status) in &observations {
                    // clone: the tracker retains each appeared identity beyond this borrowed row.
                    tracker_guard.appeared(player.clone(), *status);
                }
            }
        }
    }
    for (player, _) in observations {
        let metadata = tokio::select! {
            biased;
            () = wait_for_media_stop(stop) => return Ok(()),
            result = bus.metadata(&player) => result.unwrap_or_default(),
        };
        tracker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .observe_metadata(player, metadata);
    }
    Ok(())
}

pub(super) fn spawn_metadata_query(
    bus: &Arc<dyn MediaBus>,
    player: String,
) -> tokio::task::JoinHandle<(String, Result<MediaMetadata, String>)> {
    let bus = Arc::clone(bus); // clone: the cancellable observer query owns the bus seam.
    tokio::spawn(async move {
        let result = bus.metadata(&player).await;
        (player, result)
    })
}

pub(super) async fn wait_for_media_stop(stop: &mut watch::Receiver<bool>) {
    if let Ok(observed) = stop.wait_for(|stopped| *stopped).await {
        drop(observed);
    }
}

pub(super) fn observe_media_status(
    tracker: &Arc<Mutex<MediaTracker>>,
    player: String,
    status: PlaybackStatus,
) {
    tracker
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .observe(player, status);
}

pub(super) fn publish_media(
    tracker: &Arc<Mutex<MediaTracker>>,
    sender: &watch::Sender<Arc<MediaSnapshot>>,
) {
    let snapshot = tracker
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .snapshot();
    sender.send_if_modified(|current| {
        if current.as_ref() == &snapshot {
            false
        } else {
            *current = Arc::new(snapshot);
            true
        }
    });
}

pub(super) fn capability(message: impl Into<String>) -> ActionError {
    ActionError::Capability {
        capability: "desktop",
        message: message.into(),
    }
}
