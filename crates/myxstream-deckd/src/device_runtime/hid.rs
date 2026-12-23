//! HID event bridging, device admission, and runtime output seams.

use crate::wire::wire_invariant;

use super::{
    Arc, AtomicU64, AtomicUsize, BTreeMap, BTreeSet, BackendState, BackendStatus, BoundedVec,
    DeckError, DeckInfo, DeviceId, DeviceSet, DeviceState, FrameOutput, HidEvent, HidEventSink,
    HidSubmitter, InputEvent, Mutex, Ordering, RuntimeSnapshot, RuntimeView, Serial, SlotKind,
    Snapshot, SubmitError, TouchRegion, WriteResult, device, device_types, invariant, mpsc,
    project_device, project_status, watch,
};

/// A latest-value device channel, an ordered input lane and a write
/// completion lane. Calls originate on HID threads and therefore never block.
///
/// Completions have a lane of their own, so a burst of writes can
/// never fill the lane that carries presses, turns and touches. The input
/// lane keeps one arrival order for every control: a release owed to a press
/// already in the lane is admitted behind it even when the lane is full, so
/// a release can never overtake its own press.
#[derive(Debug)]
pub(crate) struct HidBridge {
    devices: watch::Sender<DeviceSet>,
    // Unbounded only so that an owed release can follow its press past a
    // full lane. `capacity` bounds every other input, so the lane holds at
    // most `capacity` occurrences plus one owed release per control whose
    // press it admitted (a control owes at most one release at a time).
    pub(super) input: mpsc::UnboundedSender<HidEvent>,
    queued: Arc<AtomicUsize>,
    capacity: usize,
    pub(super) dropped: AtomicU64,
    // Mutex rationale: HID callbacks record the affected serial without
    // blocking; the runtime drains this small set only after observing
    // input-lane pressure.
    pub(super) overflowed: Mutex<BTreeSet<String>>,
    // Mutex rationale: the HID callbacks and the actor's input lane share
    // one small map. A guard covers a lookup and a few field writes, never
    // an await, and the actor locks it once per taken key or dial-push edge.
    pub(super) controls: Arc<Mutex<PhysicalControls>>,
    // Unbounded because a completion may never be dropped: a lost success
    // leaves a region marked failed and a lost failure skips its retry.
    // The writer reports one completion per dispatched write,
    // and the actor takes every completion queued at the top of each loop
    // pass, so the backlog is the writes dispatched during one actor pass.
    pub(super) completions: mpsc::UnboundedSender<WriteResult>,
}

/// Each deck's controls by serial, then by `(generation, kind, index)`. A
/// generation's entries live only while that generation is published, so a
/// replug starts with no control held.
pub(super) type PhysicalControls = BTreeMap<String, BTreeMap<(u64, SlotKind, u8), PhysicalControl>>;

/// One key or dial push: its latest physical edge, the last edge the actor
/// was given (admitted to the lane or replayed), whether the actor is owed
/// the release of a press it was given, and how many of its edges are still
/// in the lane.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PhysicalControl {
    pressed: bool,
    admitted_pressed: bool,
    release_owed: bool,
    queued: u32,
}

/// A key or dial-push edge: serial, generation, control kind, index and
/// whether it is a press.
pub(super) fn edge_of(event: &HidEvent) -> Option<(&Serial, u64, SlotKind, u8, bool)> {
    match event {
        HidEvent::Input {
            serial,
            generation,
            event: InputEvent::Key { index, pressed },
        } => Some((serial, *generation, SlotKind::Key, *index, *pressed)),
        HidEvent::Input {
            serial,
            generation,
            event: InputEvent::DialPush { index, pressed },
        } => Some((serial, *generation, SlotKind::Dial, *index, *pressed)),
        _ => None,
    }
}

/// The runtime actor's receiving ends of a [`HidBridge`].
#[derive(Debug)]
pub(crate) struct HidLanes {
    pub(super) input: InputLane,
    pub(super) completions: mpsc::UnboundedReceiver<WriteResult>,
}

/// Physical input in arrival order. Taking an event releases its slot of
/// the bridge's capacity and its control's queued count.
#[derive(Debug)]
pub(super) struct InputLane {
    events: mpsc::UnboundedReceiver<HidEvent>,
    queued: Arc<AtomicUsize>,
    pub(super) controls: Arc<Mutex<PhysicalControls>>,
}

impl InputLane {
    /// Cancel-safe: the event is accounted for only once it has been taken.
    pub(super) async fn recv(&mut self) -> Option<HidEvent> {
        let event = self.events.recv().await?;
        self.taken(&event);
        Some(event)
    }

    fn taken(&self, event: &HidEvent) {
        self.queued.fetch_sub(1, Ordering::Relaxed);
        if let Some((serial, generation, kind, index, _)) = edge_of(event)
            && let Ok(mut controls) = self.controls.lock()
            && let Some(state) = controls
                .get_mut(serial.as_str())
                .and_then(|device| device.get_mut(&(generation, kind, index)))
        {
            state.queued = state.queued.saturating_sub(1);
        }
    }
}

/// What overflow reconciliation replays for one deck generation.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Reconciliation {
    /// Kind, index and latest physical edge of each control whose latest
    /// edge the actor was never given, because the lane dropped it.
    pub(super) replay: Vec<(SlotKind, u8, bool)>,
    /// Some edge of the deck is still in the lane: nothing is replayed, and
    /// the deck is reconciled again once the lane has delivered it.
    pub(super) pending: bool,
}

impl HidBridge {
    pub(crate) fn new(event_capacity: usize) -> (Self, watch::Receiver<DeviceSet>, HidLanes) {
        let (devices, latest) = watch::channel(DeviceSet {
            devices: Vec::new(),
            status: BackendStatus {
                state: BackendState::Stopped,
                problem: None,
            },
        });
        let (input, events) = mpsc::unbounded_channel();
        let (completions, completion_rx) = mpsc::unbounded_channel();
        let queued = Arc::new(AtomicUsize::new(0));
        let controls = Arc::new(Mutex::new(PhysicalControls::new()));
        (
            Self {
                devices,
                input,
                queued: Arc::clone(&queued), // clone: the bridge admits what the actor's lane releases.
                capacity: event_capacity.max(1),
                dropped: AtomicU64::new(0),
                overflowed: Mutex::new(BTreeSet::new()),
                controls: Arc::clone(&controls), // clone: the actor's lane settles what the bridge records.
                completions,
            },
            latest,
            HidLanes {
                input: InputLane {
                    events,
                    queued,
                    controls,
                },
                completions: completion_rx,
            },
        )
    }

    #[must_use]
    pub(crate) fn dropped(&self) -> u64 {
        // Acquire pairs with the Release in `deliver`: see the comment there.
        self.dropped.load(Ordering::Acquire)
    }

    /// Re-publish the latest device set after IPC starts listening:
    /// correctness never depends on whether the HID callback
    /// won the race with socket startup. The set is marked changed in place,
    /// under the watch's write lock: reading it and writing the copy back
    /// would replace a set the HID worker published in between, and the
    /// worker never sends a set it has already published.
    pub(crate) fn reapply_devices(&self) {
        self.devices.send_modify(|_| {});
    }

    /// Takes one slot of the input lane's capacity, if one is free.
    fn reserve(&self) -> bool {
        self.queued
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |queued| {
                (queued < self.capacity).then(|| queued.saturating_add(1))
            })
            .is_ok()
    }

    /// Records a key or dial-push edge as the control's latest physical
    /// state and decides whether it enters the input lane. A release owed to
    /// an admitted press always enters, behind that press; every other edge
    /// needs a free slot.
    fn admit_edge(
        &self,
        serial: &Serial,
        generation: u64,
        kind: SlotKind,
        index: u8,
        pressed: bool,
    ) -> bool {
        let Ok(mut controls) = self.controls.lock() else {
            return self.reserve();
        };
        if !controls.contains_key(serial.as_str()) {
            controls.insert(serial.as_str().to_owned(), BTreeMap::new());
        }
        let Some(device) = controls.get_mut(serial.as_str()) else {
            return self.reserve();
        };
        let state = device.entry((generation, kind, index)).or_default();
        state.pressed = pressed;
        let admitted = if pressed {
            // The decoder reports alternating edges per control, and a
            // generation's reader is joined before its replacement starts,
            // so a second press before a release should not occur. `|=`
            // keeps an earlier admitted press's release owed if it does.
            let admitted = self.reserve();
            state.release_owed |= admitted;
            admitted
        } else if std::mem::take(&mut state.release_owed) {
            self.queued.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            self.reserve()
        };
        if admitted {
            state.queued = state.queued.saturating_add(1);
            state.admitted_pressed = pressed;
        }
        admitted
    }

    pub(super) fn take_overflowed(&self) -> BTreeSet<String> {
        self.overflowed.lock().map_or_else(
            |_| BTreeSet::new(),
            |mut serials| std::mem::take(&mut *serials),
        )
    }

    /// The edges reconciliation replays for one deck generation: each
    /// control whose latest physical edge differs from the last edge the
    /// actor was given, which happens only when the lane dropped it. A press
    /// the normal path delivered and then held back (a wake press, identify,
    /// flash, a Neo navigation key) matches and is never replayed. Taking
    /// them marks them given, and a replayed press owes its release, so the
    /// release follows the replay through the lane. While any edge of the
    /// deck is still in the lane, nothing is replayed.
    pub(super) fn take_reconciliation(&self, serial: &str, generation: u64) -> Reconciliation {
        let Ok(mut controls) = self.controls.lock() else {
            return Reconciliation::default();
        };
        let Some(device) = controls.get_mut(serial) else {
            return Reconciliation::default();
        };
        let pending = device
            .iter()
            .any(|((owner, _, _), state)| *owner == generation && state.queued > 0);
        if pending {
            return Reconciliation {
                replay: Vec::new(),
                pending,
            };
        }
        let replay = device
            .iter_mut()
            .filter(|((owner, _, _), state)| {
                *owner == generation && state.pressed != state.admitted_pressed
            })
            .map(|((_, kind, index), state)| {
                state.admitted_pressed = state.pressed;
                state.release_owed = state.pressed;
                (*kind, *index, state.pressed)
            })
            .collect();
        Reconciliation {
            replay,
            pending: false,
        }
    }
}

impl HidEventSink for HidBridge {
    fn publish_devices(&self, set: DeviceSet) {
        // A deck's control state ends with its generation: an unplug or a
        // replacement forgets a key held across it.
        if let Ok(mut controls) = self.controls.lock() {
            controls.retain(|serial, device| {
                let current = set
                    .devices
                    .iter()
                    .find(|deck| deck.serial.as_str() == serial.as_str())
                    .map(|deck| deck.generation);
                device.retain(|(generation, _, _), _| Some(*generation) == current);
                !device.is_empty()
            });
        }
        self.devices.send_replace(set);
    }

    fn deliver(&self, event: HidEvent) {
        if let HidEvent::WriteResult(result) = event {
            let _closed = self.completions.send(result);
            return;
        }
        let admitted = edge_of(&event).map_or_else(
            || self.reserve(),
            |(serial, generation, kind, index, pressed)| {
                self.admit_edge(serial, generation, kind, index, pressed)
            },
        );
        if admitted {
            let _closed = self.input.send(event);
        } else {
            // Record the serial before counting the drop. The face tick reads
            // the count with Acquire and then takes this set, so a tick that
            // sees the new count also sees the serial; counting first could
            // let the tick take the set before the serial reached it, and the
            // deck would not be reconciled until another drop.
            if let HidEvent::Input { serial, .. } = &event
                && let Ok(mut overflowed) = self.overflowed.lock()
            {
                overflowed.insert(serial.as_str().to_owned());
            }
            self.dropped.fetch_add(1, Ordering::Release);
        }
    }
}

/// One discovery reconciliation against the durable known-device set.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Admission {
    pub(crate) admitted: Vec<DeckInfo>,
    pub(crate) ignored: usize,
}

/// Admit connected devices in transport discovery order until the combined
/// physical/virtual catalogue reaches its fixed 64-row bound. Already-known
/// serials never consume another row and always reconnect.
#[must_use]
pub(crate) fn admit_devices(
    known_serials: &BTreeSet<String>,
    known_count: usize,
    discovered: &[DeckInfo],
) -> Admission {
    // clone: admission extends a private candidate set without mutating the catalogue view.
    let mut serials = known_serials.clone();
    let mut count = known_count;
    let mut admitted = Vec::new();
    let mut ignored = 0;
    for device in discovered {
        if serials.contains(device.serial.as_str()) {
            // clone: the returned admission owns discovered records beyond this borrowed slice.
            admitted.push(device.clone());
        } else if count < myxstream_deck_model::codec::deck_state::MAX_DEVICES {
            serials.insert(device.serial.as_str().to_owned());
            count += 1;
            // clone: the returned admission owns discovered records beyond this borrowed slice.
            admitted.push(device.clone());
        } else {
            ignored += 1;
        }
    }
    Admission { admitted, ignored }
}

/// Read-only runtime projection used by `deck.snapshot`. The lifecycle unit
/// gives it the same latest-value receiver that the runtime actor consumes;
/// taking a snapshot never touches a HID handle.
#[derive(Debug)]
pub(crate) struct CatalogRuntimeView {
    devices: watch::Receiver<DeviceSet>,
    pub(super) ignored: Arc<Mutex<BTreeSet<String>>>,
}

impl CatalogRuntimeView {
    pub(super) fn with_ignored(
        devices: watch::Receiver<DeviceSet>,
        ignored: Arc<Mutex<BTreeSet<String>>>,
    ) -> Self {
        Self { devices, ignored }
    }

    fn device_set(&self) -> DeviceSet {
        // clone: snapshot projection takes one consistent latest-value view.
        self.devices.borrow().clone()
    }
}

impl RuntimeView for CatalogRuntimeView {
    fn snapshot(&self, state: &Snapshot) -> Result<RuntimeSnapshot, DeckError> {
        let set = self.device_set();
        let known_serials = state
            .catalog
            .state()
            .devices
            .values()
            .map(|device| device.serial.as_str().to_owned())
            .collect();
        let admission = admit_devices(
            &known_serials,
            state.catalog.state().devices.len(),
            &set.devices,
        );
        let admitted = admission
            .admitted
            .iter()
            .map(|device| (device.serial.as_str(), device))
            .collect::<BTreeMap<_, _>>();
        let mut devices = state
            .catalog
            .state()
            .devices
            .iter()
            .map(|(id, device)| project_device(state, id, device, &admitted))
            .collect::<Result<Vec<_>, _>>()?;
        for (id, collection) in &state.catalog.state().collections {
            if collection.invalid.is_some() && !state.catalog.state().devices.contains_key(id) {
                devices.push(project_orphan(state, id)?);
            }
        }
        let deck_state_failed = state.store_problems.iter().any(|problem| {
            problem.store() == myxstream_ipc::dto::deck::values::DeckStore::DeckState
                && problem.get().state() == myxstream_ipc::types::StoreState::Failed
        });
        if deck_state_failed {
            for info in admission
                .admitted
                .iter()
                .filter(|info| !known_serials.contains(info.serial.as_str()))
            {
                if devices.len() >= myxstream_deck_model::codec::deck_state::MAX_DEVICES {
                    break;
                }
                devices.push(project_unadmitted_device(state, info)?);
            }
        }
        // The durable map is keyed by device id, while the wire snapshot is
        // ordered by serial.  Do not let those unrelated orders leak into
        // the checked `DeckSnapshot` alignment invariant.
        devices.sort_by(|left, right| left.parts().serial.cmp(&right.parts().serial));
        Ok(RuntimeSnapshot {
            status: project_status(
                set.status,
                self.ignored.lock().map_or(0, |ignored| ignored.len()),
            )?,
            device_types: device_types()?,
            devices: BoundedVec::new(devices).map_err(|_| DeckError::TooManyDevices)?,
        })
    }

    fn device(
        &self,
        state: &Snapshot,
        device_id: &myxstream_core::values::Id,
    ) -> Result<DeviceState, DeckError> {
        let Some(record) = state.catalog.state().devices.get(device_id) else {
            if state
                .catalog
                .state()
                .collections
                .get(device_id)
                .is_some_and(|row| row.invalid.is_some())
            {
                return project_orphan(state, device_id);
            }
            // clone: the error owns the rejected catalogue identifier.
            return Err(DeckError::UnknownDeck(DeviceId::new(device_id.clone())));
        };
        let set = self.device_set();
        let connected = set
            .devices
            .iter()
            .find(|device| device.serial.as_str() == record.serial.as_str());
        let mut map = BTreeMap::new();
        if let Some(connected) = connected {
            map.insert(connected.serial.as_str(), connected);
        }
        project_device(state, device_id, record, &map)
    }

    fn connected(&self, device_id: &myxstream_core::values::Id) -> bool {
        let serial = self.device_set();
        let text = device_id.as_str();
        serial.devices.iter().any(|device| {
            myxstream_core::ids::stable_id(["device", device.serial.as_str()])
                .is_ok_and(|id| id.to_string() == text)
        })
    }

    fn unit_information(&self, serial: &str) -> Option<Vec<u8>> {
        self.device_set()
            .devices
            .into_iter()
            .find(|device| device.serial.as_str() == serial)
            .and_then(|device| device.unit_information)
    }
}

pub(super) fn project_orphan(
    state: &Snapshot,
    id: &myxstream_core::values::Id,
) -> Result<DeviceState, DeckError> {
    use myxstream_deck_model::codec::{deck_state as stored, values as stored_values};
    let digest = myxstream_core::values::Digest::of(id.as_str().as_bytes());
    let mut serial = format!("attention-{}", digest.as_str());
    while state
        .catalog
        .state()
        .devices
        .values()
        .any(|device| device.serial.as_str() == serial)
    {
        serial.push('-');
    }
    let serial = stored::Serial::new(serial).ok_or_else(invariant)?;
    let record = stored::Device {
        invalid: None,
        serial,
        descriptor_id: stored::DescriptorId::unsupported(0, 0),
        virtual_device: false,
        virtual_generation: stored_values::Revision::ZERO,
        observed_descriptor: None,
        extra: serde_json::Map::new(),
    };
    project_device(state, id, &record, &BTreeMap::new())
}

pub(super) fn project_unadmitted_device(
    state: &Snapshot,
    info: &DeckInfo,
) -> Result<DeviceState, DeckError> {
    use myxstream_deck_model::codec::deck_state as stored;

    let device_id = myxstream_core::values::Id::new(
        myxstream_core::ids::stable_id(["device", info.serial.as_str()])
            .map_err(|_| invariant())?
            .to_string(),
    )
    .map_err(|error| wire_invariant("project_unadmitted_device", "deviceId", error, None))?;
    let descriptor = myxstream_deck_model::device::by_vid_pid(info.vendor_id, info.product_id);
    let descriptor_id = descriptor.map_or_else(
        || stored::DescriptorId::unsupported(info.vendor_id, info.product_id),
        |descriptor| {
            stored::DescriptorId::new(descriptor.id).unwrap_or_else(|| {
                stored::DescriptorId::unsupported(info.vendor_id, info.product_id)
            })
        },
    );
    let serial = stored::Serial::new(info.serial.as_str()).ok_or_else(invariant)?;
    let record = stored::Device {
        invalid: None,
        serial,
        descriptor_id,
        virtual_device: false,
        virtual_generation: myxstream_deck_model::codec::values::Revision::ZERO,
        observed_descriptor: None,
        extra: serde_json::Map::new(),
    };
    let connected = BTreeMap::from([(info.serial.as_str(), info)]);
    project_device(state, &device_id, &record, &connected)
}

/// Non-blocking front door to the HID writer queue.
pub(crate) trait RuntimeOutput: Send + Sync + std::fmt::Debug {
    /// Register whether this serial belongs to a synthetic connection. Raw
    /// hardware outputs ignore the classification; the shared virtual router
    /// uses it for both command and frame decisions.
    fn set_virtual(&self, _serial: &myxstream_deck_hid::Serial, _virtual_device: bool) {}

    fn display_queue(&self) -> Option<[usize; 3]> {
        None
    }

    fn set_brightness(
        &self,
        serial: &myxstream_deck_hid::Serial,
        percent: u8,
    ) -> Result<device::HardwareWrite, DeckError>;

    /// Whether a brightness slot already occupies an earlier queue
    /// position. A wake restore must wait for it to leave before appending
    /// behind the live-page images.
    fn brightness_queued(&self, _serial: &myxstream_deck_hid::Serial) -> bool {
        false
    }
}

impl RuntimeOutput for HidSubmitter {
    fn display_queue(&self) -> Option<[usize; 3]> {
        let queue = self.snapshot();
        Some([queue.pending, queue.inflight, queue.capacity])
    }

    fn set_brightness(
        &self,
        serial: &myxstream_deck_hid::Serial,
        percent: u8,
    ) -> Result<device::HardwareWrite, DeckError> {
        match HidSubmitter::set_brightness(self, serial, percent) {
            Ok(_) => Ok(device::HardwareWrite::Submitted),
            Err(SubmitError::BacklogFull) => Ok(device::HardwareWrite::Pending),
            Err(SubmitError::Unavailable) => Err(DeckError::Disconnected),
            Err(_) => Err(DeckError::Internal("unknown HID submit refusal")),
        }
    }

    fn brightness_queued(&self, serial: &myxstream_deck_hid::Serial) -> bool {
        self.is_queued(serial, myxstream_deck_hid::Region::None)
    }
}

/// Output seam shared by the runtime and frame scheduler. Synthetic serials
/// acknowledge writes without ever entering the HID queue; physical serials
/// retain the production delegates unchanged.
#[derive(Debug)]
pub(crate) struct VirtualOutput {
    pub(super) runtime: Arc<dyn RuntimeOutput>,
    pub(super) frames: Arc<dyn FrameOutput>,
    virtual_serials: Mutex<BTreeSet<String>>,
}

impl VirtualOutput {
    #[must_use]
    pub(crate) fn new(runtime: Arc<dyn RuntimeOutput>, frames: Arc<dyn FrameOutput>) -> Arc<Self> {
        Arc::new(Self {
            runtime,
            frames,
            virtual_serials: Mutex::new(BTreeSet::new()),
        })
    }

    fn synthetic(&self, serial: &myxstream_deck_hid::Serial) -> bool {
        self.virtual_serials
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(serial.as_str())
    }
}

impl RuntimeOutput for VirtualOutput {
    fn display_queue(&self) -> Option<[usize; 3]> {
        self.runtime.display_queue()
    }

    fn set_virtual(&self, serial: &myxstream_deck_hid::Serial, virtual_device: bool) {
        let mut serials = self
            .virtual_serials
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if virtual_device {
            serials.insert(serial.as_str().to_owned());
        } else {
            serials.remove(serial.as_str());
        }
    }

    fn set_brightness(
        &self,
        serial: &myxstream_deck_hid::Serial,
        percent: u8,
    ) -> Result<device::HardwareWrite, DeckError> {
        if self.synthetic(serial) {
            Ok(device::HardwareWrite::Submitted)
        } else {
            self.runtime.set_brightness(serial, percent)
        }
    }

    fn brightness_queued(&self, serial: &myxstream_deck_hid::Serial) -> bool {
        !self.synthetic(serial) && self.runtime.brightness_queued(serial)
    }
}

impl FrameOutput for VirtualOutput {
    fn begin_sleep_blank(&self, serial: &myxstream_deck_hid::Serial) {
        if !self.synthetic(serial) {
            self.frames.begin_sleep_blank(serial);
        }
    }

    fn key(
        &self,
        serial: &myxstream_deck_hid::Serial,
        index: u8,
        image: Option<Vec<u8>>,
    ) -> Result<(), SubmitError> {
        if self.synthetic(serial) {
            Ok(())
        } else {
            self.frames.key(serial, index, image)
        }
    }

    fn dial(
        &self,
        serial: &myxstream_deck_hid::Serial,
        region: TouchRegion,
        image: Vec<u8>,
    ) -> Result<(), SubmitError> {
        if self.synthetic(serial) {
            Ok(())
        } else {
            self.frames.dial(serial, region, image)
        }
    }

    fn window(
        &self,
        serial: &myxstream_deck_hid::Serial,
        image: Vec<u8>,
    ) -> Result<(), SubmitError> {
        if self.synthetic(serial) {
            Ok(())
        } else {
            self.frames.window(serial, image)
        }
    }

    fn colour(
        &self,
        serial: &myxstream_deck_hid::Serial,
        index: u8,
        rgb: [u8; 3],
    ) -> Result<(), SubmitError> {
        if self.synthetic(serial) {
            Ok(())
        } else {
            self.frames.colour(serial, index, rgb)
        }
    }

    fn free_slots(&self, serial: &myxstream_deck_hid::Serial) -> Option<usize> {
        if self.synthetic(serial) {
            None
        } else {
            self.frames.free_slots(serial)
        }
    }

    fn is_queued(
        &self,
        serial: &myxstream_deck_hid::Serial,
        region: myxstream_deck_hid::Region,
    ) -> bool {
        !self.synthetic(serial) && self.frames.is_queued(serial, region)
    }
}

/// Build the single shared virtual-output router used by product, harness
/// and benchmark runtime construction.
pub(crate) fn virtual_outputs(
    runtime: Arc<dyn RuntimeOutput>,
    frames: Arc<dyn FrameOutput>,
) -> (Arc<dyn RuntimeOutput>, Arc<dyn FrameOutput>) {
    let output = VirtualOutput::new(runtime, frames);
    let runtime: Arc<dyn RuntimeOutput> = Arc::<VirtualOutput>::clone(&output); // clone: runtime commands and scheduled frames share one serial classification set.
    let frames: Arc<dyn FrameOutput> = output;
    (runtime, frames)
}

#[cfg(test)]
mod impl_tests;
