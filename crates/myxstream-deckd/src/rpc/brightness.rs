//! Brightness responsibilities.

use super::{
    ApplicationSource, Arc, ArchiveService, AtomicOrdering, AtomicU64, BTreeMap, DeckError,
    DeckTopic, DisplayLanes, Duration, Handle, Hub, Mutex, OnceLock, RenderSeam, RuntimeView,
    Snapshot, SoundPreview, StoreOwners, SystemCue, device, fmt,
};

/// State shared by all IPC connections.
#[derive(Clone)]
pub(crate) struct DeckService {
    pub(super) engine: Handle,
    pub(super) hub: Hub<DeckTopic>,
    pub(super) plugins: crate::plugin_host::PluginHost,
    pub(super) store_owners: Arc<dyn StoreOwners>,
    pub(super) renderer: Arc<dyn RenderSeam>,
    pub(super) runtime: Arc<dyn RuntimeView>,
    pub(super) deck_settings: Option<Arc<crate::deck_settings::SettingsStore>>,
    pub(super) sound_preview: Arc<dyn SoundPreview>,
    pub(super) system_cue: Arc<dyn SystemCue>,
    pub(super) applications: Arc<ApplicationSource>,
    pub(super) desktop_actions: Option<Arc<dyn crate::desktop::DesktopActionSeam>>,
    // Mutex rationale: this is a synchronous registry of per-device async
    // display slots. A channel would add an owner task without improving
    // the profile-then-display ordering.
    pub(super) display_lanes: Arc<DisplayLanes>,
    pub(super) archive: Arc<OnceLock<ArchiveService>>,
    pub(super) brightness: Arc<BrightnessCoalescer>,
    pub(super) started: std::time::Instant,
}

impl fmt::Debug for DeckService {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DeckService")
            .finish_non_exhaustive()
    }
}

/// A device's durable brightness writes are at most one per window.
pub(crate) const BRIGHTNESS_PERSIST_WINDOW: Duration = Duration::from_millis(500);

#[derive(Debug)]
pub(super) struct BrightnessEntry {
    pub(super) next: tokio::time::Instant,
    pub(super) pending: Option<device::BrightnessParams>,
    pub(super) worker: bool,
    /// Advanced by every restore of the device's settings, so a value taken
    /// before one is known to be stale.
    pub(super) epoch: u64,
    /// Advanced by every store, so only the latest stored value is applied.
    pub(super) sequence: u64,
}

/// What [`BrightnessCoalescer::store`] persisted (or queued) under: the
/// committed snapshot, and the device's restore epoch at that moment.
#[derive(Debug)]
pub(crate) struct StoredBrightness {
    pub(crate) after: Arc<Snapshot>,
    pub(crate) ticket: BrightnessTicket,
}

/// A stored brightness's restore epoch and store sequence. It
/// stays current while it is the device's latest store and no restore of
/// the device's settings has committed, and only a current ticket may write
/// the deck or the runtime's brightness. So a brightness stored before a
/// restore, or before a later store, never overtakes it, whichever path
/// applies it (`deck.device.setBrightness` or the Brightness action).
#[derive(Clone, Debug)]
pub(crate) struct BrightnessTicket {
    pub(super) gate: Arc<BrightnessCoalescer>,
    pub(super) device_id: myxstream_core::values::Id,
    pub(super) epoch: u64,
    pub(super) sequence: u64,
}

impl BrightnessTicket {
    /// Whether this is still the device's latest store and no restore of
    /// its settings has committed since. A device whose entry has gone was
    /// removed.
    pub(crate) fn current(&self) -> bool {
        self.gate.marks(&self.device_id) == Some((self.epoch, self.sequence))
    }
}

/// [`BrightnessCoalescer::admit`]'s decision for one store.
#[derive(Debug)]
pub(super) struct Admission {
    pub(super) immediate: bool,
    pub(super) spawn: Option<tokio::time::Instant>,
    pub(super) queued_epoch: u64,
    pub(super) sequence: u64,
}

/// A brightness a trailing write took from its entry, and the entry's
/// epoch at that moment.
#[derive(Debug)]
pub(super) struct TakenBrightness {
    pub(super) params: device::BrightnessParams,
    pub(super) epoch: u64,
}

/// Per-device leading/trailing persistence gate. HID is never delayed; this
/// gate limits durable settings writes to one per 500 ms and retains only the
/// latest value. Shutdown calls [`Self::flush`] before stopping the engine.
#[derive(Debug, Default)]
pub(crate) struct BrightnessCoalescer {
    // Mutex rationale: RPC calls synchronously register one owned worker per
    // device and `flush` atomically takes those handles before awaiting; a
    // channel would require another lifetime-owning actor for this small map.
    pub(super) entries: Mutex<BTreeMap<myxstream_core::values::Id, BrightnessEntry>>,
    pub(super) tasks: Mutex<BTreeMap<myxstream_core::values::Id, tokio::task::JoinHandle<()>>>,
    #[cfg(test)]
    pub(super) gate: OnceLock<Arc<BrightnessGate>>,
}

impl BrightnessCoalescer {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// The store's admission, under the entries lock: whether it persists
    /// at once, the trailing write's deadline if it starts one, and its
    /// ticket's restore epoch and store sequence.
    pub(super) fn admit(
        &self,
        device_id: &myxstream_core::values::Id,
        params: &device::BrightnessParams,
        now: tokio::time::Instant,
    ) -> Result<Admission, DeckError> {
        let mut immediate = false;
        let mut spawn = None;
        let mut queued_epoch = 0;
        let sequence;
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| DeckError::Internal("brightness coalescer lock poisoned"))?;
        match entries.get_mut(device_id) {
            None => {
                entries.insert(
                    // clone: the trailing-write task and map entry share the device key.
                    device_id.clone(),
                    BrightnessEntry {
                        next: now + BRIGHTNESS_PERSIST_WINDOW,
                        pending: None,
                        worker: false,
                        epoch: 0,
                        sequence: 1,
                    },
                );
                sequence = 1;
                immediate = true;
            }
            Some(entry) if now >= entry.next => {
                entry.next = now + BRIGHTNESS_PERSIST_WINDOW;
                entry.pending = None;
                entry.sequence = entry.sequence.wrapping_add(1);
                sequence = entry.sequence;
                immediate = true;
            }
            Some(entry) => {
                entry.sequence = entry.sequence.wrapping_add(1);
                sequence = entry.sequence;
                queued_epoch = entry.epoch;
                // clone: the pending slot retains the latest complete brightness request.
                entry.pending = Some(params.clone());
                if !entry.worker {
                    entry.worker = true;
                    spawn = Some(entry.next);
                }
            }
        }
        Ok(Admission {
            immediate,
            spawn,
            queued_epoch,
            sequence,
        })
    }

    /// Persists a brightness at once, or queues it for the trailing write,
    /// and returns the snapshot with a [`BrightnessTicket`]. An immediate
    /// write reads the device's restore epoch inside its own commit, so a
    /// restore before it is included and one after it is seen; a queued one
    /// reads it as it queues.
    pub(crate) async fn store(
        self: &Arc<Self>,
        engine: &Handle,
        params: device::BrightnessParams,
    ) -> Result<StoredBrightness, DeckError> {
        let now = tokio::time::Instant::now();
        // clone: the coalescer map owns the id after request parsing returns.
        let device_id = params.device_id.id().clone();
        let Admission {
            immediate,
            spawn,
            queued_epoch,
            sequence,
        } = self.admit(&device_id, &params, now)?;
        if immediate {
            let observed = Arc::new(AtomicU64::new(0));
            let seen = Arc::clone(&observed); // clone: the in-commit read reports to this call.
            let gate = Arc::clone(self); // clone: the in-commit read consults the gate's epochs.
            let device = device_id.clone(); // clone: the in-commit read owns the device key.
            let committed = engine
                .set_device_brightness_while(params, move || {
                    if let Some(epoch) = gate.epoch(&device) {
                        seen.store(epoch, AtomicOrdering::SeqCst);
                    }
                    true
                })
                .await;
            #[cfg(test)]
            self.pass_gate().await;
            return match committed {
                Ok(value) => Ok(StoredBrightness {
                    after: value.after,
                    ticket: BrightnessTicket {
                        gate: Arc::clone(self), // clone: the ticket checks the gate's epochs later.
                        device_id,
                        epoch: observed.load(AtomicOrdering::SeqCst),
                        sequence,
                    },
                }),
                Err(error) => {
                    self.entries
                        .lock()
                        .map_err(|_| DeckError::Internal("brightness coalescer lock poisoned"))?
                        .remove(&device_id);
                    Err(error)
                }
            };
        }
        if let Some(deadline) = spawn {
            // clone: the spawned trailing-write task keeps the coalescer alive.
            let gate = Arc::clone(self);
            // clone: the spawned trailing-write task owns an engine front door.
            let engine = engine.clone();
            let task_device = device_id.clone(); // clone: the task registry and worker each own the stable id.
            let worker_device = device_id.clone(); // clone: the worker and the returned ticket each own the id.
            let task =
                tokio::spawn(async move { gate.worker(engine, worker_device, deadline).await });
            self.tasks
                .lock()
                .map_err(|_| DeckError::Internal("brightness task registry lock poisoned"))?
                .insert(task_device, task);
        }
        #[cfg(test)]
        self.pass_gate().await;
        Ok(StoredBrightness {
            after: engine.committed(),
            ticket: BrightnessTicket {
                gate: Arc::clone(self), // clone: the ticket checks the gate's epochs later.
                device_id,
                epoch: queued_epoch,
                sequence,
            },
        })
    }

    /// The device's restore epoch, while it has an entry.
    pub(super) fn epoch(&self, device_id: &myxstream_core::values::Id) -> Option<u64> {
        self.marks(device_id).map(|(epoch, _)| epoch)
    }

    /// The device's restore epoch and latest store, read together.
    pub(super) fn marks(&self, device_id: &myxstream_core::values::Id) -> Option<(u64, u64)> {
        self.entries.lock().ok().and_then(|entries| {
            entries
                .get(device_id)
                .map(|entry| (entry.epoch, entry.sequence))
        })
    }

    pub(super) async fn worker(
        self: Arc<Self>,
        engine: Handle,
        device_id: myxstream_core::values::Id,
        mut deadline: tokio::time::Instant,
    ) {
        loop {
            tokio::time::sleep_until(deadline).await;
            let Some(taken) = self.take_pending(&device_id) else {
                return;
            };
            if let Err(error) = self.persist(&engine, taken).await {
                tracing::warn!(?error, "coalesced deck brightness persistence failed");
            }
            deadline = tokio::time::Instant::now() + BRIGHTNESS_PERSIST_WINDOW;
            if let Ok(mut entries) = self.entries.lock()
                && let Some(entry) = entries.get_mut(&device_id)
            {
                entry.next = deadline;
            }
        }
    }

    /// The trailing write takes the device's pending brightness; with
    /// nothing pending its worker ends.
    pub(super) fn take_pending(
        &self,
        device_id: &myxstream_core::values::Id,
    ) -> Option<TakenBrightness> {
        let mut entries = self.entries.lock().ok()?;
        let entry = entries.get_mut(device_id)?;
        let Some(params) = entry.pending.take() else {
            entry.worker = false;
            return None;
        };
        Some(TakenBrightness {
            params,
            epoch: entry.epoch,
        })
    }

    /// Persist a taken brightness unless a restore of the device's settings
    /// has committed since it was taken. The
    /// restore advances the epoch in its own commit (the display hook), and
    /// the engine checks it in this write's, so the order of the two commits
    /// decides and the restore always wins. An entry pruned meanwhile
    /// belongs to a removed deck, whose write is moot.
    pub(super) async fn persist(
        self: &Arc<Self>,
        engine: &Handle,
        taken: TakenBrightness,
    ) -> Result<(), DeckError> {
        let gate = Arc::clone(self); // clone: the engine's check reads the gate's epochs.
        // clone: the check owns the device key.
        let device_id = taken.params.device_id.id().clone();
        let epoch = taken.epoch;
        engine
            .set_device_brightness_while(taken.params, move || {
                gate.entries
                    .lock()
                    .ok()
                    .and_then(|entries| entries.get(&device_id).map(|entry| entry.epoch))
                    == Some(epoch)
            })
            .await
            .map(|_| ())
    }

    /// A restore replaced the device's settings document: a brightness
    /// still waiting for its trailing write is dropped, and the epoch
    /// advances, so one already taken is not persisted either and nothing
    /// can overwrite the restored file.
    pub(super) fn discard_pending(&self, device_id: &myxstream_core::values::Id) {
        if let Ok(mut entries) = self.entries.lock()
            && let Some(entry) = entries.get_mut(device_id)
        {
            entry.pending = None;
            entry.epoch = entry.epoch.wrapping_add(1);
        }
    }

    /// Drops the bookkeeping of every device whose gate is idle: nothing
    /// pending, no worker, and its window over. Such an entry behaves exactly
    /// like an absent one, and a finished task's handle is never needed, so
    /// pruning changes no persistence timing. A removed device's pending
    /// value is left to its worker or to [`Self::flush`], as before.
    pub(super) fn prune_idle(&self) {
        let now = tokio::time::Instant::now();
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|_, entry| entry.pending.is_some() || entry.worker || now < entry.next);
        }
        if let Ok(mut tasks) = self.tasks.lock() {
            tasks.retain(|_, task| !task.is_finished());
        }
    }

    pub(crate) async fn flush(self: &Arc<Self>, engine: &Handle) -> Result<(), DeckError> {
        let tasks = {
            let mut tasks = self
                .tasks
                .lock()
                .map_err(|_| DeckError::Internal("brightness task registry lock poisoned"))?;
            std::mem::take(&mut *tasks)
                .into_values()
                .collect::<Vec<_>>()
        };
        for task in &tasks {
            task.abort();
        }
        for task in tasks {
            let _joined_or_cancelled = task.await;
        }
        let pending = {
            let mut entries = self
                .entries
                .lock()
                .map_err(|_| DeckError::Internal("brightness coalescer lock poisoned"))?;
            entries
                .values_mut()
                .filter_map(|entry| {
                    entry.worker = false;
                    let params = entry.pending.take()?;
                    Some(TakenBrightness {
                        params,
                        epoch: entry.epoch,
                    })
                })
                .collect::<Vec<_>>()
        };
        let mut first_unarmed = None;
        let mut first_fatal = None;
        for taken in pending {
            if let Err(error) = self.persist(engine, taken).await {
                tracing::warn!(?error, "deck brightness persistence flush item failed");
                if matches!(error, DeckError::StoreNotLoaded { .. }) {
                    first_unarmed.get_or_insert(error);
                } else {
                    first_fatal.get_or_insert(error);
                }
            }
        }
        if let Some(error) = first_fatal.or(first_unarmed) {
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
mod impl_tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::BrightnessGate;
