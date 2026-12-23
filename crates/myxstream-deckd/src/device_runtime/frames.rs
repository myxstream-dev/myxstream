//! Frame publication cadence and provider gesture delivery.

use crate::wire::wire_invariant;

use super::{
    ActionError, ActionInput, ActionProvider, Arc, BTreeMap, BTreeSet, Consumed, ContextId, Count,
    DeckError, DeviceId, Digest, Duration, FrameParams, FrameParts, FrameSource, LiveSlots, Mutex,
    mpsc, oneshot,
};

pub(crate) const GESTURE_QUEUE_LIMIT: usize = 128;
pub(crate) const FACE_TICK: Duration = Duration::from_millis(500);
pub(super) const FRAME_TICK: Duration = Duration::from_millis(250);
pub(super) const LEVEL_STEPS: u8 = 24;
/// The live-level write window of one device: 30 Hz,
/// rounded up so that no second holds more than 30 writes.
pub(super) const LEVEL_PERIOD: Duration = Duration::from_micros(33_334);
/// Scroll frames are capped at 15 Hz per segment.
pub(super) const SCROLL_PERIOD: Duration = Duration::from_micros(66_667);
pub(super) const LIFECYCLE_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const ZONE_CACHE_CAPACITY: usize = 64;
pub(super) const FLASH_DURATION: Duration = Duration::from_secs(3);
pub(super) const FLASH_BRIGHTNESS: u8 = 30;

/// Half-second face cadence with a half-tick early allowance.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct FaceTicker;

impl FaceTicker {
    /// Due when no face redraw has been stamped yet, or `shortest` minus
    /// half a tick has passed since the stamp. `redrawn` is the
    /// face-ticker pass that last found the deck due, never a
    /// render's completion.
    #[must_use]
    pub(crate) fn due(
        now: Duration,
        redrawn: Option<Duration>,
        shortest: Option<Duration>,
    ) -> bool {
        let Some(shortest) = shortest else {
            return false;
        };
        let Some(redrawn) = redrawn else {
            return true;
        };
        let threshold = shortest.saturating_sub(FACE_TICK / 2);
        now.saturating_sub(redrawn) >= threshold
    }
}

/// Notification seam for the device runtime's N7 frame producer. Calls are
/// synchronous and must never backpressure the runtime actor.
pub(crate) trait FrameSink: Send + Sync + std::fmt::Debug {
    fn frames_changed(
        &self,
        device: &myxstream_core::values::Id,
        frame: &FrameParams,
        selected_only: bool,
    );

    /// The provider's target appearances changed after its render snapshot
    /// was replaced, so open authoring trays may pull their faces again.
    fn contained_faces_changed(&self) {}

    /// Whether a GUI currently subscribes to live phases for this device.
    /// The RPC topic is device-keyed and latest-wins, so this query never
    /// waits for a client.
    fn selected_frames_wanted(&self, _device: &myxstream_core::values::Id) -> bool {
        false
    }

    /// Whether a production tick can do useful recovery work: a frames
    /// subscriber exists or a recovery rotation was interrupted. Without
    /// either, the tick skips [`Self::production_tick`].
    fn recovery_pending(&self) -> bool {
        false
    }

    /// One production tick. The RPC sink uses it to test each
    /// subscriber's drop flag and rotate full-frame recovery within budget.
    fn production_tick(
        &self,
        _frames: &BTreeMap<myxstream_core::values::Id, FrameParams>,
        _emitted: &BTreeSet<myxstream_core::values::Id>,
    ) {
    }
}

/// Per-device leading/trailing coalescing for N7. Runtime time is injected so
/// the ordinary 250 ms and selected 30 Hz contracts are deterministic in
/// actor tests.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct PendingFrame {
    ordinary: bool,
    pub(super) selected: bool,
    ordinary_waits_selected: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FrameCadence {
    Ordinary,
    Selected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FramePublication {
    Ordinary,
    Selected,
    OrdinaryAndSelected,
}

impl FramePublication {
    pub(super) const fn full_path(has_marquee: bool, level_only: bool) -> Self {
        if has_marquee || level_only {
            Self::OrdinaryAndSelected
        } else {
            Self::Ordinary
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct FrameEmissions {
    ordinary: Option<Duration>,
    selected: Option<Duration>,
}

fn cadence_delay(last: Option<Duration>, period: Duration, now: Duration) -> Duration {
    last.map_or(Duration::ZERO, |last| {
        period.saturating_sub(now.saturating_sub(last))
    })
}

#[derive(Debug, Default)]
pub(super) struct FrameCoalescer {
    pub(super) dirty: BTreeMap<myxstream_core::values::Id, PendingFrame>,
    last_emitted: BTreeMap<myxstream_core::values::Id, FrameEmissions>,
}

impl FrameCoalescer {
    pub(super) fn changed(&mut self, device: &myxstream_core::values::Id) {
        let pending = self.dirty.entry(device.clone()).or_default(); // clone: the coalescer owns the pending device key.
        pending.ordinary = true;
        pending.ordinary_waits_selected |= pending.selected;
    }

    pub(super) fn changed_selected(&mut self, device: &myxstream_core::values::Id) {
        let pending = self.dirty.entry(device.clone()).or_default(); // clone: the coalescer owns the pending device key.
        pending.selected = true;
        pending.ordinary_waits_selected |= pending.ordinary;
    }

    pub(super) fn take_due(
        &mut self,
        now: Duration,
    ) -> Vec<(myxstream_core::values::Id, FrameCadence)> {
        let mut due = Vec::new();
        let last_emitted = &mut self.last_emitted;
        self.dirty.retain(|device, pending| {
            let last = last_emitted.get_mut(device);
            let mut emissions = last.as_deref().copied().unwrap_or_default();
            let ordinary_due = cadence_delay(emissions.ordinary, FRAME_TICK, now).is_zero();
            let selected_due = cadence_delay(emissions.selected, LEVEL_PERIOD, now).is_zero();
            let cadence = if pending.ordinary
                && ordinary_due
                && (!pending.ordinary_waits_selected || selected_due)
            {
                emissions.ordinary = Some(now);
                FrameCadence::Ordinary
            } else if pending.selected && selected_due {
                FrameCadence::Selected
            } else {
                return true;
            };
            // Topic-wide frames also satisfy the selected cadence.
            emissions.selected = Some(now);
            if let Some(last) = last {
                *last = emissions;
            } else {
                last_emitted.insert(device.clone(), emissions); // clone: cadence history owns its device key.
            }
            due.push((device.clone(), cadence)); // clone: the returned emission owns its device key.
            pending.selected = false;
            cadence == FrameCadence::Selected && pending.ordinary
        });
        due
    }

    pub(super) fn next_delay(&self, now: Duration) -> Option<Duration> {
        self.dirty
            .iter()
            .map(|(device, pending)| {
                let last = self.last_emitted.get(device).copied().unwrap_or_default();
                let ordinary = cadence_delay(last.ordinary, FRAME_TICK, now);
                let selected = cadence_delay(last.selected, LEVEL_PERIOD, now);
                if pending.selected {
                    selected
                } else if pending.ordinary_waits_selected {
                    ordinary.max(selected)
                } else {
                    ordinary
                }
            })
            .min()
    }

    pub(super) fn forget(&mut self, device: &myxstream_core::values::Id) {
        self.dirty.remove(device);
        self.last_emitted.remove(device);
    }
}

/// The exact identity and slot table of one completed composition. The
/// catalogue may advance before IPC reads or coalesced publication, so both
/// `getFrames` and N7 are stamped only from this atomic value, `source`
/// included.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ComposedFrames {
    pub(super) generation: Count,
    pub(super) profile_id: Option<myxstream_core::values::Id>,
    pub(super) page_id: Option<myxstream_core::values::Id>,
    pub(super) source: FrameSource,
    /// The structural revision of the snapshot composed
    /// (`composedRevision`).
    pub(super) composed_revision: myxstream_ipc::types::Revision,
    /// The exact resolved palette used by this composition.
    pub(super) theme_digest: Digest,
    pub(super) slots: LiveSlots,
}

impl ComposedFrames {
    pub(super) fn params(
        &self,
        device_id: &myxstream_core::values::Id,
    ) -> Result<FrameParams, DeckError> {
        FrameParams::new(FrameParts {
            device_id: DeviceId::new(device_id.clone()), // clone: the notification owns the device identity.
            generation: self.generation,
            profile_id: self.profile_id.clone(), // clone: the notification owns the composed selection.
            page_id: self.page_id.clone(),       // clone: as above for the composed page.
            source: self.source,
            composed_revision: self.composed_revision,
            theme_digest: self.theme_digest.clone(), // clone: the notification owns the composition stamp.
            slots: self.slots.clone(), // clone: the notification owns a stable full table.
        })
        .map_err(|error| {
            wire_invariant(
                "ComposedFrames::params",
                "FrameParams",
                error.reason(),
                None,
            )
        })
    }
}

pub(super) struct ProviderGesture {
    context: ContextId,
    event: ActionInput,
}

pub(super) enum ProviderDelivery {
    Input(Box<ProviderGesture>),
    Awaited(
        Box<ProviderGesture>,
        oneshot::Sender<Result<Consumed, ActionError>>,
    ),
    Barrier(oneshot::Sender<()>),
}

/// One bounded, ordered provider-delivery lane. Input producers never await
/// provider code; the worker is the only place that calls `ActionProvider`.
#[derive(Clone)]
pub(crate) struct ProviderGestureQueue {
    // Mutex rationale: providers are discovered lazily by synchronous HID
    // dispatch; the lock protects only the bounded worker registry and is
    // never held while a provider runs or a channel is awaited.
    workers: Arc<Mutex<BTreeMap<String, Arc<ProviderGestureWorker>>>>,
}

pub(super) struct ProviderGestureWorker {
    pub(super) sender: mpsc::Sender<ProviderDelivery>,
    pub(super) task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Drop for ProviderGestureWorker {
    fn drop(&mut self) {
        if let Ok(task) = self.task.get_mut()
            && let Some(task) = task.take()
        {
            task.abort();
        }
    }
}

impl std::fmt::Debug for ProviderGestureQueue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProviderGestureQueue")
            .finish_non_exhaustive()
    }
}

impl ProviderGestureQueue {
    pub(crate) fn spawn() -> Self {
        Self {
            workers: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    /// Returns false at the exact 128-item pressure bound; the caller paints
    /// the fixed busy report on the slot.
    pub(crate) fn try_deliver(
        &self,
        provider: &Arc<dyn ActionProvider>,
        context: ContextId,
        event: ActionInput,
    ) -> bool {
        let Some(worker) = self.worker(provider) else {
            return false;
        };
        worker
            .sender
            .try_send(ProviderDelivery::Input(Box::new(ProviderGesture {
                context,
                event,
            })))
            .is_ok()
    }

    pub(super) async fn deliver_lifecycle(
        &self,
        provider: &Arc<dyn ActionProvider>,
        context: ContextId,
        event: ActionInput,
    ) -> bool {
        let Some(worker) = self.worker(provider) else {
            return false;
        };
        let delivery = worker
            .sender
            .send(ProviderDelivery::Input(Box::new(ProviderGesture {
                context,
                event,
            })));
        match tokio::time::timeout(LIFECYCLE_TIMEOUT, delivery).await {
            Ok(Ok(())) => true,
            Ok(Err(_)) => {
                tracing::warn!("deck action provider lifecycle lane stopped");
                false
            }
            Err(_) => {
                tracing::warn!("timed out queueing a deck provider lifecycle event");
                false
            }
        }
    }

    /// Deliver a container step and wait for the provider's acceptance. The
    /// caller supplies the Multi Action step timeout; this lane adds none.
    pub(super) async fn deliver_step(
        &self,
        provider: &Arc<dyn ActionProvider>,
        context: ContextId,
        event: ActionInput,
        timeout: Duration,
    ) -> Result<Consumed, ActionError> {
        let worker = self
            .worker(provider)
            .ok_or_else(|| ActionError::Capability {
                capability: "deck-runtime",
                message: "provider delivery lane is unavailable".to_owned(),
            })?;
        let (reply, answer) = oneshot::channel();
        worker
            .sender
            .send(ProviderDelivery::Awaited(
                Box::new(ProviderGesture { context, event }),
                reply,
            ))
            .await
            .map_err(|_| ActionError::Capability {
                capability: "deck-runtime",
                message: "provider delivery lane stopped".to_owned(),
            })?;
        tokio::time::timeout(timeout, answer)
            .await
            .map_err(|_| ActionError::Capability {
                capability: "deck-runtime",
                message: "provider delivery timed out".to_owned(),
            })?
            .map_err(|_| ActionError::Capability {
                capability: "deck-runtime",
                message: "provider delivery lane stopped".to_owned(),
            })?
    }

    pub(super) async fn drain(&self) {
        let workers = self.workers.lock().map_or_else(
            |_| Vec::new(),
            |workers| workers.values().cloned().collect::<Vec<_>>(), // clone: barriers retain workers after the registry lock is released.
        );
        for worker in workers {
            let (reply, done) = oneshot::channel();
            if worker
                .sender
                .send(ProviderDelivery::Barrier(reply))
                .await
                .is_ok()
            {
                let _ = done.await;
            }
        }
    }

    fn worker(&self, provider: &Arc<dyn ActionProvider>) -> Option<Arc<ProviderGestureWorker>> {
        let provider_id = provider.id().as_str();
        let mut workers = self.workers.lock().ok()?;
        // Every gesture looks its worker up; only the first one for a
        // provider allocates the registry key.
        if let Some(worker) = workers.get(provider_id) {
            return Some(Arc::clone(worker)); // clone: the caller retains a worker handle after releasing the worker registry.
        }
        let worker = workers.entry(provider_id.to_owned()).or_insert_with(|| {
            let (sender, mut receiver) = mpsc::channel(GESTURE_QUEUE_LIMIT);
            let task_provider = Arc::clone(provider); // clone: the owned worker calls this provider for its full lifetime.
            let task = tokio::spawn(async move {
                while let Some(delivery) = receiver.recv().await {
                    match delivery {
                        ProviderDelivery::Input(gesture) => {
                            if let Err(error) =
                                task_provider.deliver(&gesture.context, gesture.event).await
                            {
                                tracing::warn!(
                                    ?error,
                                    "deck action provider rejected an input event"
                                );
                            }
                        }
                        ProviderDelivery::Awaited(gesture, reply) => {
                            let result =
                                task_provider.deliver(&gesture.context, gesture.event).await;
                            let _ = reply.send(result);
                        }
                        ProviderDelivery::Barrier(reply) => {
                            let _ = reply.send(());
                        }
                    }
                }
            });
            Arc::new(ProviderGestureWorker {
                sender,
                task: Mutex::new(Some(task)),
            })
        });
        Some(Arc::clone(worker)) // clone: the caller retains a worker handle after releasing the worker registry.
    }
}
