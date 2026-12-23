//! Frame delivery responsibilities.

#[cfg(any(test, feature = "instrument"))]
use super::FrameDumper;
use super::{
    Arc, AtomicU64, BTreeMap, BTreeSet, ColourTrim, DeckError, Fingerprint, HidSubmitter,
    ImageEncoding, JpegChroma, LruCache, ModelClass, Mutex, MutexGuard, NATIVE_ENCODE_CACHE,
    NativeImageSpec, NonZeroUsize, Ordering, ROOM_POLL, Raster, RenderFailure, Rgba, RoomBudget,
    Serial, SharedRaster, SubmitError, TouchRegion, WriteClass, encode_native,
    encode_native_trimmed_reusing,
};

/// Device-write facet used by the presentation scheduler. Production wraps
/// `HidSubmitter`; tests record already encoded payloads without a HID
/// transport or device.
pub(crate) trait FrameOutput: Send + Sync + std::fmt::Debug {
    /// Places an already-queued brightness 0 ahead of this device's image
    /// slots before sleep blanks coalesce into them.
    fn begin_sleep_blank(&self, _serial: &Serial) {}

    fn key(&self, serial: &Serial, index: u8, image: Option<Vec<u8>>) -> Result<(), SubmitError>;

    fn dial(&self, serial: &Serial, region: TouchRegion, image: Vec<u8>)
    -> Result<(), SubmitError>;

    /// A dial segment that only redraws a live level: it waits behind every
    /// other queued write. Outputs with no writer queue write it
    /// as any dial segment.
    fn level_dial(
        &self,
        serial: &Serial,
        region: TouchRegion,
        image: Vec<u8>,
    ) -> Result<(), SubmitError> {
        self.dial(serial, region, image)
    }

    fn window(&self, serial: &Serial, image: Vec<u8>) -> Result<(), SubmitError>;

    fn colour(&self, serial: &Serial, index: u8, rgb: [u8; 3]) -> Result<(), SubmitError>;

    /// The new slots a write for `serial` could still take in the HID queue,
    /// or `None` where no bounded queue stands behind it.
    fn free_slots(&self, _serial: &Serial) -> Option<usize> {
        None
    }

    /// Whether a write for `region` of `serial` is queued, so the next one
    /// coalesces into it and needs no free slot.
    fn is_queued(&self, _serial: &Serial, _region: myxstream_deck_hid::Region) -> bool {
        false
    }
}

impl FrameOutput for HidSubmitter {
    fn begin_sleep_blank(&self, serial: &Serial) {
        self.brightness_before_images(serial);
    }

    fn key(&self, serial: &Serial, index: u8, image: Option<Vec<u8>>) -> Result<(), SubmitError> {
        self.set_key_image(serial, index, image).map(|_| ())
    }

    fn dial(
        &self,
        serial: &Serial,
        region: TouchRegion,
        image: Vec<u8>,
    ) -> Result<(), SubmitError> {
        self.set_touch_image(serial, region, image).map(|_| ())
    }

    fn level_dial(
        &self,
        serial: &Serial,
        region: TouchRegion,
        image: Vec<u8>,
    ) -> Result<(), SubmitError> {
        self.set_level_touch_image(serial, region, image)
            .map(|_| ())
    }

    fn window(&self, serial: &Serial, image: Vec<u8>) -> Result<(), SubmitError> {
        self.set_window_image(serial, image).map(|_| ())
    }

    fn colour(&self, serial: &Serial, index: u8, rgb: [u8; 3]) -> Result<(), SubmitError> {
        self.fill_touch_key_colour(serial, index, rgb).map(|_| ())
    }

    fn free_slots(&self, _serial: &Serial) -> Option<usize> {
        Some(HidSubmitter::free_slots(self))
    }

    fn is_queued(&self, serial: &Serial, region: myxstream_deck_hid::Region) -> bool {
        HidSubmitter::is_queued(self, serial, region)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FrameIdentity {
    Blank,
    Raster(Fingerprint),
    Colour([u8; 3]),
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Surface {
    Key(u8),
    Dial(u8),
    Window,
    Colour(u8),
}

/// Whether a rendered face changed hardware state. A full backlog leaves
/// the deployed fingerprint untouched so the latest desired render retries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PresentDisposition {
    Submitted,
    Unchanged,
    Pending,
}

/// The GUI-facing representation of one composed face. PNG generation is
/// performed in the same blocking job as native device encoding.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PresentedFrame {
    /// Composed pixels and their fingerprint, retained for the slot table
    /// and lazy `getFrames` PNG encoding.
    pub(crate) raster: Option<SharedRaster>,
    pub(crate) disposition: PresentDisposition,
}

#[derive(Debug, Default)]
pub(super) struct DeviceLane {
    pub(super) gate: tokio::sync::Mutex<()>,
    pub(super) epoch: AtomicU64,
    pub(super) next_version: AtomicU64,
    // Mutex rationale: desired versions are tiny synchronous lookups around
    // an async encoding lane; a channel would require an extra owner task.
    pub(super) desired: Mutex<BTreeMap<Surface, u64>>,
    /// Reused by the trim encoder while `gate` serialises this device.
    pub(super) trim_scratch: Mutex<Vec<u8>>,
}

impl DeviceLane {
    pub(super) fn want(&self, surface: Surface) -> Result<(u64, u64), DeckError> {
        let version = self.next_version.fetch_add(1, Ordering::Relaxed) + 1;
        LiveFrameScheduler::lock(&self.desired)?.insert(surface, version);
        Ok((self.epoch.load(Ordering::Acquire), version))
    }

    pub(super) fn current(
        &self,
        epoch: u64,
        surface: Surface,
        version: u64,
    ) -> Result<bool, DeckError> {
        Ok(self.epoch.load(Ordering::Acquire) == epoch
            && LiveFrameScheduler::lock(&self.desired)?.get(&surface) == Some(&version))
    }
}

/// Serialises composition output per device, performs CPU encoding away
/// from Tokio workers, and suppresses writes against the last successfully
/// submitted RGBA fingerprint.
#[derive(Debug)]
pub(crate) struct LiveFrameScheduler {
    pub(super) output: Arc<dyn FrameOutput>,
    #[cfg(any(test, feature = "instrument"))]
    pub(super) dumper: Option<FrameDumper>,
    // Mutex rationale: lanes are synchronous Arc registry lookups; work is
    // serialised by each lane's async gate, so a registry actor adds no order.
    pub(super) lanes: Mutex<BTreeMap<Serial, Arc<DeviceLane>>>,
    // Mutex rationale: successful fingerprints are a bounded synchronous
    // cache updated only while the corresponding device lane is held.
    pub(super) deployed: Mutex<DeviceMap<Surface, FrameIdentity>>,
    // Mutex rationale: the device actor changes this tiny gate once per
    // sleep/wake while render workers read it under their per-device lane.
    pub(super) sleeping: Mutex<BTreeSet<Serial>>,
    // Mutex rationale: write completions identify a physical region and must
    // synchronously find its latest encoded payload; the actor owns retry
    // timing, so a second payload actor would only duplicate that ordering.
    pub(super) desired_native: Mutex<DeviceMap<NativeRegion, NativeFrame>>,
    // Mutex rationale: the device actor performs synchronous token checks
    // around each per-device async lane; a second actor would duplicate the
    // lane ordering and make admission require another round trip.
    pub(super) presentation_overrides: Mutex<BTreeMap<Serial, u64>>,
    pub(super) next_override: AtomicU64,
    // Mutex rationale: a bounded synchronous lookup before the blocking
    // encoder, released before any await; an encoder actor would serialise
    // every device's encodes behind one task.
    pub(super) encoded: Mutex<EncodeCache>,
    // Mutex rationale: settings changes replace one immutable lookup table;
    // encoders take an Arc snapshot before entering the blocking pool.
    pub(super) colour_trims: Mutex<BTreeMap<Serial, Arc<ColourTrim>>>,
    /// Native key, strip-segment and window encodes run (test
    /// instrumentation).
    #[cfg(test)]
    pub(super) native_encodes: AtomicU64,
}

/// Encoded native payloads by `(native spec, fingerprint)`, shared with the
/// retry state that holds the same payload.
pub(super) type EncodeCache = LruCache<(NativeImageSpec, Fingerprint, [u8; 4]), Arc<[u8]>>;

/// Per-device state keyed by the deck's serial, so a lookup borrows the
/// caller's `Serial` and never allocates a key.
pub(super) type DeviceMap<K, V> = BTreeMap<Serial, BTreeMap<K, V>>;

/// Inserts `value` at `key` in `serial`'s map, creating the map on first use.
pub(super) fn insert_for<K: Ord, V>(map: &mut DeviceMap<K, V>, serial: &Serial, key: K, value: V) {
    if let Some(device) = map.get_mut(serial) {
        device.insert(key, value);
    } else {
        // clone: the new per-device map keeps its own serial handle.
        map.insert(serial.clone(), BTreeMap::from([(key, value)]));
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum NativeRegion {
    Key(u8),
    Touch {
        x: u16,
        y: u16,
        width: u16,
        height: u16,
    },
    Window,
    Colour(u8),
}

#[derive(Clone, Debug)]
pub(super) enum NativeFrame {
    Key(Option<Arc<[u8]>>),
    Touch(TouchRegion, Arc<[u8]>),
    Window(Arc<[u8]>),
    Colour([u8; 3]),
}

/// Exact encoded device contents captured before a temporary Identify flash.
#[derive(Clone, Debug)]
pub(crate) struct FrameSnapshot {
    pub(super) native: Vec<(NativeRegion, NativeFrame)>,
    pub(super) deployed: Vec<(Surface, FrameIdentity)>,
    pub(super) colour_trim: [u8; 4],
}

impl Default for FrameSnapshot {
    fn default() -> Self {
        Self {
            native: Vec::new(),
            deployed: Vec::new(),
            colour_trim: [100; 4],
        }
    }
}

impl LiveFrameScheduler {
    pub(crate) fn new(output: Arc<dyn FrameOutput>) -> Self {
        Self {
            output,
            #[cfg(any(test, feature = "instrument"))]
            dumper: FrameDumper::from_env(),
            lanes: Mutex::new(BTreeMap::new()),
            deployed: Mutex::new(BTreeMap::new()),
            sleeping: Mutex::new(BTreeSet::new()),
            desired_native: Mutex::new(BTreeMap::new()),
            presentation_overrides: Mutex::new(BTreeMap::new()),
            next_override: AtomicU64::new(0),
            encoded: Mutex::new(LruCache::new(
                NonZeroUsize::new(NATIVE_ENCODE_CACHE).unwrap_or(NonZeroUsize::MIN),
            )),
            colour_trims: Mutex::new(BTreeMap::new()),
            #[cfg(test)]
            native_encodes: AtomicU64::new(0),
        }
    }

    /// Encodes `frame` for `spec` on the blocking pool, or reuses an equal
    /// earlier encode. Encoding is deterministic, so the composed
    /// fingerprint and the native spec identify the payload: the wash's one
    /// solid raster per tick is encoded once for every key, segment and
    /// window, and its 12 repeating levels are encoded once each.
    pub(super) async fn encode_reusing(
        &self,
        serial: &Serial,
        spec: NativeImageSpec,
        frame: &SharedRaster,
        failure: &'static str,
    ) -> Result<Arc<[u8]>, DeckError> {
        let fingerprint = frame.fingerprint();
        let trim = Self::lock(&self.colour_trims)?.get(serial).map(Arc::clone); // clone: the blocking encoder owns a stable table while settings may change.
        let trim_key = trim.as_ref().map_or([100; 4], |value| value.cache_key());
        if let Some(native) = Self::lock(&self.encoded)?.get(&(spec, fingerprint, trim_key)) {
            return Ok(Arc::clone(native)); // clone: the caller shares the cached payload.
        }
        #[cfg(test)]
        self.native_encodes.fetch_add(1, Ordering::Relaxed);
        let worker_raster = Arc::clone(frame.raster()); // clone: blocking native encoding shares the composed pixels.
        let lane = self.lane(serial)?;
        let native = tokio::task::spawn_blocking(move || match trim {
            Some(trim) => {
                let mut scratch = lane
                    .trim_scratch
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                encode_native_trimmed_reusing(spec, &worker_raster, &trim, &mut scratch)
            }
            None => encode_native(spec, &worker_raster),
        })
        .await
        .map_err(|_| DeckError::Internal(failure))?
        .map_err(|_| DeckError::Render(RenderFailure::NativeEncoding))?;
        let native = Arc::<[u8]>::from(native);
        // clone: the cache and the caller share the payload.
        Self::lock(&self.encoded)?.put((spec, fingerprint, trim_key), Arc::clone(&native));
        Ok(native)
    }

    /// Changes trim from raw persisted values, constructing the lookup
    /// tables only after the cache key is known to differ.
    pub(crate) async fn set_colour_trim_values(
        &self,
        serial: &Serial,
        key: [u8; 4],
    ) -> Result<bool, DeckError> {
        let current = Self::lock(&self.colour_trims)?
            .get(serial)
            .map_or([100; 4], |value| value.cache_key());
        if current == key {
            return Ok(false);
        }
        let trim = ColourTrim::new(key[0], key[1], key[2], key[3]);
        if trim.is_identity() {
            Self::lock(&self.colour_trims)?.remove(serial);
        } else {
            Self::lock(&self.colour_trims)?.insert(
                serial.clone(), // clone: the per-device lookup table owns its serial key.
                Arc::new(trim),
            );
        }
        if !self.is_sleeping(serial)? {
            self.invalidate(serial).await?;
        }
        Ok(true)
    }

    fn is_sleeping(&self, serial: &Serial) -> Result<bool, DeckError> {
        Ok(Self::lock(&self.sleeping)?.contains(serial))
    }

    /// Stops ordinary device writes and records the model blank as the
    /// physical contents. `submit` is false only when brightness 0 was
    /// refused; the returned regions use the existing retry path.
    #[expect(
        clippy::too_many_lines,
        reason = "building and submitting every model blank is one ordered device transaction"
    )]
    pub(crate) async fn enter_sleep(
        &self,
        serial: &Serial,
        class: ModelClass,
        submit: bool,
    ) -> Result<Vec<myxstream_deck_hid::Region>, DeckError> {
        if !class.is_visual() {
            return Ok(Vec::new());
        }
        let mut blanks = Vec::new();
        for index in 0..class.key_count() {
            blanks.push((
                Surface::Key(index),
                NativeRegion::Key(index),
                NativeFrame::Key(None),
                myxstream_deck_hid::Region::Key(index),
                FrameIdentity::Blank,
            ));
        }
        if let Some(touch) = class.touchscreen() {
            let count = u16::from(class.dial_count());
            if let Some(width) = touch.width.checked_div(count) {
                let raster = Raster::filled(
                    u32::from(width),
                    u32::from(touch.height),
                    Rgba::new(0, 0, 0, 255),
                )
                .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))?;
                let frame = SharedRaster::new(raster);
                let spec = NativeImageSpec {
                    width,
                    height: touch.height,
                    encoding: ImageEncoding::Jpeg,
                    chroma: native_chroma(touch.chroma),
                    flip_horizontal: touch.flip_horizontal,
                    flip_vertical: touch.flip_vertical,
                    rotation: touch.rotation,
                };
                let native = self
                    .encode_reusing(serial, spec, &frame, "sleep blank dial encoder failed")
                    .await?;
                for index in 0..class.dial_count() {
                    let region = TouchRegion {
                        x: u16::from(index) * width,
                        y: 0,
                        width,
                        height: touch.height,
                    };
                    blanks.push((
                        Surface::Dial(index),
                        NativeRegion::Touch {
                            x: region.x,
                            y: region.y,
                            width: region.width,
                            height: region.height,
                        },
                        NativeFrame::Touch(region, Arc::clone(&native)), // clone: every strip segment retries the same encoded black tile.
                        myxstream_deck_hid::Region::Touch(region),
                        FrameIdentity::Raster(frame.fingerprint()),
                    ));
                }
            }
        }
        if let Some(window) = class.window_image() {
            let raster = Raster::filled(
                u32::from(window.width),
                u32::from(window.height),
                Rgba::new(0, 0, 0, 255),
            )
            .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))?;
            let frame = SharedRaster::new(raster);
            let native = self
                .encode_reusing(
                    serial,
                    native_spec(window),
                    &frame,
                    "sleep blank window encoder failed",
                )
                .await?;
            blanks.push((
                Surface::Window,
                NativeRegion::Window,
                NativeFrame::Window(native),
                myxstream_deck_hid::Region::Window,
                FrameIdentity::Raster(frame.fingerprint()),
            ));
        }

        let lane = self.lane(serial)?;
        let _guard = lane.gate.lock().await;
        lane.epoch.fetch_add(1, Ordering::AcqRel);
        Self::lock(&lane.desired)?.clear();
        Self::lock(&self.sleeping)?.insert(serial.clone()); // clone: the sleep gate owns the serial until wake or removal.
        if submit {
            self.output.begin_sleep_blank(serial);
        }
        let mut pending = Vec::new();
        for (surface, native_region, native, region, identity) in blanks {
            insert_for(
                &mut *Self::lock(&self.desired_native)?,
                serial,
                native_region,
                native.clone(), // clone: retry state retains the blank after this submission.
            );
            let result = if submit {
                match native {
                    NativeFrame::Key(image) => {
                        let Surface::Key(index) = surface else {
                            return Err(DeckError::Internal("sleep blank key surface mismatch"));
                        };
                        self.output
                            .key(serial, index, image.map(|image| image.to_vec()))
                    }
                    NativeFrame::Touch(region, image) => {
                        self.output.dial(serial, region, image.to_vec())
                    }
                    NativeFrame::Window(image) => self.output.window(serial, image.to_vec()),
                    NativeFrame::Colour(_) => {
                        return Err(DeckError::Internal("sleep blank included a colour"));
                    }
                }
            } else {
                Err(SubmitError::BacklogFull)
            };
            match result {
                Ok(()) => self.record_deployed(serial, surface, identity)?,
                Err(SubmitError::BacklogFull) => pending.push(region),
                Err(SubmitError::Unavailable) => return Err(DeckError::Disconnected),
                Err(_) => return Err(DeckError::Internal("unknown sleep blank refusal")),
            }
        }
        Ok(pending)
    }

    /// Re-opens ordinary device writes while retaining the blank deployed
    /// identities, so the wake pass cannot mistake the pre-sleep page for
    /// the panel's current contents.
    pub(crate) async fn wake_from_sleep(&self, serial: &Serial) -> Result<(), DeckError> {
        self.leave_sleep(serial).await.map(|_| ())
    }

    /// Reorders an accepted retry of brightness 0 before a sleeping deck's
    /// queued image slots, before any retained blank is re-submitted.
    pub(crate) fn begin_sleep_blank_retry(&self, serial: &Serial) {
        self.output.begin_sleep_blank(serial);
    }

    /// Clears the physical sleep gate on every route that makes a connection
    /// non-sleeping. Returns whether the gate was set, so ordinary Awake
    /// refreshes do not discard deployed state.
    pub(crate) async fn leave_sleep(&self, serial: &Serial) -> Result<bool, DeckError> {
        let lane = self.lane(serial)?;
        let _guard = lane.gate.lock().await;
        if !Self::lock(&self.sleeping)?.remove(serial) {
            return Ok(false);
        }
        lane.epoch.fetch_add(1, Ordering::AcqRel);
        Self::lock(&lane.desired)?.clear();
        Self::lock(&self.deployed)?.remove(serial);
        Self::lock(&self.desired_native)?.remove(serial);
        Ok(true)
    }

    /// Called just before a write for `region` of `serial` is submitted:
    /// waits while that write would need a new slot in a full HID queue,
    /// checking every [`ROOM_POLL`], while `budget` lasts. A write for a
    /// queued slot coalesces and never waits. Once the budget is spent this
    /// returns at once, and the write is refused as before.
    pub(super) async fn wait_for_room(
        &self,
        serial: &Serial,
        region: myxstream_deck_hid::Region,
        budget: &mut RoomBudget,
    ) {
        while !budget.left.is_zero()
            && self.output.free_slots(serial) == Some(0)
            && !self.output.is_queued(serial, region)
        {
            let started = tokio::time::Instant::now();
            tokio::time::sleep(budget.left.min(ROOM_POLL)).await;
            budget.left = budget.left.saturating_sub(started.elapsed());
        }
    }

    pub(super) fn lock<T>(mutex: &Mutex<T>) -> Result<MutexGuard<'_, T>, DeckError> {
        mutex
            .lock()
            .map_err(|_| DeckError::Internal("render scheduler lock poisoned"))
    }

    pub(super) fn lane(&self, serial: &Serial) -> Result<Arc<DeviceLane>, DeckError> {
        let mut lanes = Self::lock(&self.lanes)?;
        if let Some(lane) = lanes.get(serial) {
            // clone: callers share the per-device serialisation lane.
            return Ok(Arc::clone(lane));
        }
        let lane = Arc::new(DeviceLane::default());
        // clone: the registry and the caller share the new lane; the registry keeps its own serial handle.
        lanes.insert(serial.clone(), Arc::clone(&lane));
        Ok(lane)
    }

    pub(super) fn already_deployed(
        &self,
        serial: &Serial,
        surface: Surface,
        identity: FrameIdentity,
    ) -> Result<bool, DeckError> {
        Ok(Self::lock(&self.deployed)?
            .get(serial)
            .and_then(|device| device.get(&surface))
            == Some(&identity))
    }

    pub(super) fn record_deployed(
        &self,
        serial: &Serial,
        surface: Surface,
        identity: FrameIdentity,
    ) -> Result<(), DeckError> {
        insert_for(&mut *Self::lock(&self.deployed)?, serial, surface, identity);
        Ok(())
    }

    pub(crate) async fn invalidate(&self, serial: &Serial) -> Result<(), DeckError> {
        let lane = self.lane(serial)?;
        let _guard = lane.gate.lock().await;
        lane.epoch.fetch_add(1, Ordering::AcqRel);
        Self::lock(&lane.desired)?.clear();
        Self::lock(&self.deployed)?.remove(serial);
        if !self.is_sleeping(serial)? {
            Self::lock(&self.desired_native)?.remove(serial);
        }
        Ok(())
    }

    /// Remove all scheduler state after physical device removal. Ordinary
    /// invalidation deliberately preserves the presentation lease.
    pub(crate) async fn forget(&self, serial: &Serial) -> Result<(), DeckError> {
        Self::lock(&self.sleeping)?.remove(serial);
        self.invalidate(serial).await?;
        Self::lock(&self.colour_trims)?.remove(serial);
        Self::lock(&self.presentation_overrides)?.remove(serial);
        Self::lock(&self.lanes)?.remove(serial);
        Ok(())
    }

    pub(crate) async fn begin_presentation_override(
        &self,
        serial: &Serial,
    ) -> Result<u64, DeckError> {
        let lane = self.lane(serial)?;
        let _guard = lane.gate.lock().await;
        lane.epoch.fetch_add(1, Ordering::AcqRel);
        Self::lock(&lane.desired)?.clear();
        let token = self.next_override.fetch_add(1, Ordering::Relaxed) + 1;
        // clone: the lease registry keeps its own serial handle.
        Self::lock(&self.presentation_overrides)?.insert(serial.clone(), token);
        Ok(token)
    }

    pub(crate) async fn end_presentation_override(
        &self,
        serial: &Serial,
        token: u64,
    ) -> Result<(), DeckError> {
        let lane = self.lane(serial)?;
        let _guard = lane.gate.lock().await;
        let mut overrides = Self::lock(&self.presentation_overrides)?;
        if overrides.get(serial) == Some(&token) {
            overrides.remove(serial);
            lane.epoch.fetch_add(1, Ordering::AcqRel);
            Self::lock(&lane.desired)?.clear();
        }
        Ok(())
    }

    pub(super) fn override_admits(
        &self,
        serial: &Serial,
        token: Option<u64>,
    ) -> Result<bool, DeckError> {
        let active = Self::lock(&self.presentation_overrides)?
            .get(serial)
            .copied();
        Ok(match active {
            Some(active) => token == Some(active),
            None => token.is_none(),
        })
    }

    pub(crate) fn presentation_override_active(
        &self,
        serial: &Serial,
        token: u64,
    ) -> Result<bool, DeckError> {
        Ok(Self::lock(&self.presentation_overrides)?
            .get(serial)
            .is_some_and(|active| *active == token))
    }

    pub(crate) fn snapshot(&self, serial: &Serial) -> Result<FrameSnapshot, DeckError> {
        let native = Self::lock(&self.desired_native)?
            .get(serial)
            .into_iter()
            .flatten()
            .map(|(region, frame)| (*region, frame.clone())) // clone: the override retains the exact encoded payload.
            .collect();
        let deployed = Self::lock(&self.deployed)?
            .get(serial)
            .into_iter()
            .flatten()
            .map(|(surface, identity)| (*surface, *identity))
            .collect();
        let colour_trim = Self::lock(&self.colour_trims)?
            .get(serial)
            .map_or([100; 4], |value| value.cache_key());
        Ok(FrameSnapshot {
            native,
            deployed,
            colour_trim,
        })
    }

    pub(crate) async fn restore_snapshot(
        &self,
        serial: &Serial,
        snapshot: &FrameSnapshot,
    ) -> Result<PresentDisposition, DeckError> {
        if !self.override_admits(serial, None)? {
            return Ok(PresentDisposition::Pending);
        }
        let current_trim = Self::lock(&self.colour_trims)?
            .get(serial)
            .map_or([100; 4], |value| value.cache_key());
        if current_trim != snapshot.colour_trim {
            return Ok(PresentDisposition::Unchanged);
        }
        let lane = self.lane(serial)?;
        let _guard = lane.gate.lock().await;
        if !self.override_admits(serial, None)? {
            return Ok(PresentDisposition::Pending);
        }
        lane.epoch.fetch_add(1, Ordering::AcqRel);
        Self::lock(&lane.desired)?.clear();
        Self::lock(&self.deployed)?.remove(serial);
        Self::lock(&self.desired_native)?.remove(serial);
        for (surface, identity) in &snapshot.deployed {
            insert_for(
                &mut *Self::lock(&self.deployed)?,
                serial,
                *surface,
                *identity,
            );
        }
        let mut disposition = PresentDisposition::Unchanged;
        for (region, frame) in &snapshot.native {
            insert_for(
                &mut *Self::lock(&self.desired_native)?,
                serial,
                *region,
                frame.clone(), // clone: retry state and the snapshot share the exact payload.
            );
            let result = match (region, frame) {
                // The output queue owns a copy of each restored payload.
                (NativeRegion::Key(index), NativeFrame::Key(image)) => {
                    self.output
                        .key(serial, *index, image.as_deref().map(<[u8]>::to_vec))
                }
                (NativeRegion::Touch { .. }, NativeFrame::Touch(region, image)) => {
                    self.output.dial(serial, *region, image.to_vec())
                }
                (NativeRegion::Window, NativeFrame::Window(image)) => {
                    self.output.window(serial, image.to_vec())
                }
                (NativeRegion::Colour(index), NativeFrame::Colour(rgb)) => {
                    self.output.colour(serial, *index, *rgb)
                }
                _ => return Err(DeckError::Internal("frame snapshot region mismatch")),
            };
            match result {
                Ok(()) => disposition = PresentDisposition::Submitted,
                Err(SubmitError::BacklogFull) => disposition = PresentDisposition::Pending,
                Err(SubmitError::Unavailable) => return Err(DeckError::Disconnected),
                Err(_) => return Err(DeckError::Internal("unknown HID frame restore refusal")),
            }
        }
        Ok(disposition)
    }

    /// Cancels stale queued work while retaining successfully deployed
    /// fingerprints. Catalog commits can then recompute the whole page while
    /// submitting only physical slots whose pixels actually changed.
    pub(crate) async fn supersede(&self, serial: &Serial) -> Result<(), DeckError> {
        let lane = self.lane(serial)?;
        let _guard = lane.gate.lock().await;
        lane.epoch.fetch_add(1, Ordering::AcqRel);
        Self::lock(&lane.desired)?.clear();
        Ok(())
    }

    /// Forget every deployed identity of a deck after one of its image
    /// writes failed: the failure can leave its other regions in an unknown
    /// state, so the next render resends everything, and an ordinary render
    /// recovers the failed region once the bounded retry budget is exhausted.
    /// The desired payloads stay for the region's retries.
    pub(crate) fn forget_deployed(&self, serial: &Serial) -> Result<(), DeckError> {
        Self::lock(&self.deployed)?.remove(serial);
        Ok(())
    }

    pub(crate) async fn present_override_key(
        &self,
        serial: Serial,
        class: ModelClass,
        index: u8,
        raster: Option<Raster>,
        token: u64,
    ) -> Result<PresentedFrame, DeckError> {
        self.present_key_shared(
            serial,
            class,
            index,
            raster.map(SharedRaster::new),
            Some(token),
            None,
        )
        .await
    }

    pub(super) async fn present_key_shared(
        &self,
        serial: Serial,
        class: ModelClass,
        index: u8,
        raster: Option<SharedRaster>,
        token: Option<u64>,
        room: Option<&mut RoomBudget>,
    ) -> Result<PresentedFrame, DeckError> {
        if !self.override_admits(&serial, token)? {
            return Ok(frame_result(raster, PresentDisposition::Pending));
        }
        if token.is_none() && self.is_sleeping(&serial)? {
            return Ok(frame_result(raster, PresentDisposition::Pending));
        }
        let lane = self.lane(&serial)?;
        let surface = Surface::Key(index);
        let (epoch, version) = lane.want(surface)?;
        let _guard = lane.gate.lock().await;
        if !self.override_admits(&serial, token)? {
            return Ok(frame_result(raster, PresentDisposition::Pending));
        }
        if token.is_none() && self.is_sleeping(&serial)? {
            return Ok(frame_result(raster, PresentDisposition::Pending));
        }
        if !lane.current(epoch, surface, version)? {
            return Ok(frame_result(raster, PresentDisposition::Pending));
        }
        let identity = raster.as_ref().map_or(FrameIdentity::Blank, |frame| {
            FrameIdentity::Raster(frame.fingerprint())
        });
        if self.already_deployed(&serial, surface, identity)? {
            return Ok(frame_result(raster, PresentDisposition::Unchanged));
        }
        let native = if let Some(frame) = raster.as_ref() {
            let spec = native_spec(class.key_image().ok_or(DeckError::NoDisplay)?);
            Some(
                self.encode_reusing(&serial, spec, frame, "native key encoder failed")
                    .await?,
            )
        } else {
            None
        };
        if let Some(room) = room {
            self.wait_for_room(&serial, myxstream_deck_hid::Region::Key(index), room)
                .await;
        }
        if !lane.current(epoch, surface, version)? {
            return Ok(frame_result(raster, PresentDisposition::Pending));
        }
        insert_for(
            &mut *Self::lock(&self.desired_native)?,
            &serial,
            NativeRegion::Key(index),
            NativeFrame::Key(native.clone()), // clone: retry shares the latest encoded payload after this submission.
        );
        match self
            .output
            .key(&serial, index, native.as_deref().map(<[u8]>::to_vec))
        {
            Ok(()) => {
                #[cfg(any(test, feature = "instrument"))]
                if let Some(dumper) = &self.dumper {
                    if let Some(frame) = raster.as_ref() {
                        dumper.dump(&serial, "key", index, frame.raster());
                    } else if let Some(spec) = class.key_image()
                        && let Ok(blank) = Raster::filled(
                            u32::from(spec.width),
                            u32::from(spec.height),
                            Rgba::new(0, 0, 0, 255),
                        )
                    {
                        dumper.dump(&serial, "key", index, &blank);
                    }
                }
                if lane.current(epoch, surface, version)? {
                    self.record_deployed(&serial, surface, identity)?;
                }
                Ok(frame_result(raster, PresentDisposition::Submitted))
            }
            Err(SubmitError::BacklogFull) => Ok(frame_result(raster, PresentDisposition::Pending)),
            Err(SubmitError::Unavailable) => Err(DeckError::Disconnected),
            Err(_) => Err(DeckError::Internal("unknown HID frame submit refusal")),
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one dial write joins its device, slot, frame, context, override, budget and queue class"
    )]
    #[expect(
        clippy::too_many_lines,
        reason = "one ordered dial lane records every terminal and retryable write outcome"
    )]
    pub(super) async fn present_dial_shared(
        &self,
        serial: Serial,
        class: ModelClass,
        index: u8,
        frame: SharedRaster,
        context: Option<&str>,
        token: Option<u64>,
        room: Option<&mut RoomBudget>,
        write: WriteClass,
    ) -> Result<PresentedFrame, DeckError> {
        if !self.override_admits(&serial, token)? {
            tracing::debug!(
                target: "myxstream_deckd",
                serial = %serial,
                dial_index = index,
                context = context.unwrap_or(""),
                fingerprint = %frame.fingerprint().to_hex(),
                reason = "override",
                                    "dial write pending"
            );
            return Ok(frame_result(Some(frame), PresentDisposition::Pending));
        }
        let lane = self.lane(&serial)?;
        let surface = Surface::Dial(index);
        let (epoch, version) = lane.want(surface)?;
        let _guard = lane.gate.lock().await;
        if !self.override_admits(&serial, token)? {
            tracing::debug!(
                target: "myxstream_deckd",
                serial = %serial,
                dial_index = index,
                context = context.unwrap_or(""),
                fingerprint = %frame.fingerprint().to_hex(),
                reason = "override",
                                    "dial write pending"
            );
            return Ok(frame_result(Some(frame), PresentDisposition::Pending));
        }
        if token.is_none() && self.is_sleeping(&serial)? {
            return Ok(frame_result(Some(frame), PresentDisposition::Pending));
        }
        if !lane.current(epoch, surface, version)? {
            tracing::debug!(
                target: "myxstream_deckd",
                serial = %serial,
                dial_index = index,
                context = context.unwrap_or(""),
                fingerprint = %frame.fingerprint().to_hex(),
                reason = "stale",
                                    "dial write pending"
            );
            return Ok(frame_result(Some(frame), PresentDisposition::Pending));
        }
        let identity = FrameIdentity::Raster(frame.fingerprint());
        if self.already_deployed(&serial, surface, identity)? {
            tracing::debug!(
                target: "myxstream_deckd",
                serial = %serial,
                dial_index = index,
                context = context.unwrap_or(""),
                fingerprint = %frame.fingerprint().to_hex(),
                "dial write unchanged"
            );
            return Ok(frame_result(Some(frame), PresentDisposition::Unchanged));
        }
        let touch = class.touchscreen().ok_or(DeckError::NoDisplay)?;
        let dials = u16::from(class.dial_count());
        if dials == 0 || u16::from(index) >= dials {
            return Err(DeckError::OutsideGeometry);
        }
        let width = touch.width / dials;
        if frame.raster().width() != u32::from(width)
            || frame.raster().height() != u32::from(touch.height)
        {
            return Err(DeckError::OutsideGeometry);
        }
        let spec = NativeImageSpec {
            width,
            height: touch.height,
            encoding: ImageEncoding::Jpeg,
            chroma: native_chroma(touch.chroma),
            flip_horizontal: touch.flip_horizontal,
            flip_vertical: touch.flip_vertical,
            rotation: touch.rotation,
        };
        let native = self
            .encode_reusing(&serial, spec, &frame, "native dial encoder failed")
            .await?;
        let region = TouchRegion {
            x: u16::from(index) * width,
            y: 0,
            width,
            height: touch.height,
        };
        if let Some(room) = room {
            self.wait_for_room(&serial, myxstream_deck_hid::Region::Touch(region), room)
                .await;
        }
        if !lane.current(epoch, surface, version)? {
            tracing::debug!(
                target: "myxstream_deckd",
                serial = %serial,
                dial_index = index,
                context = context.unwrap_or(""),
                fingerprint = %frame.fingerprint().to_hex(),
                reason = "stale",
                                    "dial write pending"
            );
            return Ok(frame_result(Some(frame), PresentDisposition::Pending));
        }
        insert_for(
            &mut *Self::lock(&self.desired_native)?,
            &serial,
            NativeRegion::Touch {
                x: region.x,
                y: region.y,
                width: region.width,
                height: region.height,
            },
            NativeFrame::Touch(region, Arc::clone(&native)), // clone: retry shares the latest encoded payload after this submission.
        );
        let submitted = match write {
            WriteClass::Level => self.output.level_dial(&serial, region, native.to_vec()),
            WriteClass::Interactive => self.output.dial(&serial, region, native.to_vec()),
        };
        match submitted {
            Ok(()) => {
                #[cfg(any(test, feature = "instrument"))]
                if let Some(dumper) = &self.dumper {
                    dumper.dump(&serial, "dial", index, frame.raster());
                }
                if lane.current(epoch, surface, version)? {
                    self.record_deployed(&serial, surface, identity)?;
                }
                Ok(frame_result(Some(frame), PresentDisposition::Submitted))
            }
            Err(SubmitError::BacklogFull) => {
                tracing::debug!(
                    target: "myxstream_deckd",
                    serial = %serial,
                    dial_index = index,
                    context = context.unwrap_or(""),
                    fingerprint = %frame.fingerprint().to_hex(),
                    reason = "backlog",
                                    "dial write pending"
                );
                Ok(frame_result(Some(frame), PresentDisposition::Pending))
            }
            Err(SubmitError::Unavailable) => Err(DeckError::Disconnected),
            Err(_) => Err(DeckError::Internal("unknown HID frame submit refusal")),
        }
    }

    pub(super) async fn present_window_shared(
        &self,
        serial: Serial,
        class: ModelClass,
        frame: SharedRaster,
        token: Option<u64>,
        room: Option<&mut RoomBudget>,
    ) -> Result<PresentedFrame, DeckError> {
        if !self.override_admits(&serial, token)? {
            return Ok(frame_result(Some(frame), PresentDisposition::Pending));
        }
        let lane = self.lane(&serial)?;
        let surface = Surface::Window;
        let (epoch, version) = lane.want(surface)?;
        let _guard = lane.gate.lock().await;
        if !self.override_admits(&serial, token)? || !lane.current(epoch, surface, version)? {
            return Ok(frame_result(Some(frame), PresentDisposition::Pending));
        }
        if token.is_none() && self.is_sleeping(&serial)? {
            return Ok(frame_result(Some(frame), PresentDisposition::Pending));
        }
        let identity = FrameIdentity::Raster(frame.fingerprint());
        if self.already_deployed(&serial, surface, identity)? {
            return Ok(frame_result(Some(frame), PresentDisposition::Unchanged));
        }
        let spec = native_spec(class.window_image().ok_or(DeckError::NoDisplay)?);
        if frame.raster().width() != u32::from(spec.width)
            || frame.raster().height() != u32::from(spec.height)
        {
            return Err(DeckError::OutsideGeometry);
        }
        let native = self
            .encode_reusing(&serial, spec, &frame, "native window encoder failed")
            .await?;
        if let Some(room) = room {
            self.wait_for_room(&serial, myxstream_deck_hid::Region::Window, room)
                .await;
        }
        if !lane.current(epoch, surface, version)? {
            return Ok(frame_result(Some(frame), PresentDisposition::Pending));
        }
        insert_for(
            &mut *Self::lock(&self.desired_native)?,
            &serial,
            NativeRegion::Window,
            NativeFrame::Window(Arc::clone(&native)), // clone: retry state shares the encoded window.
        );
        match self.output.window(&serial, native.to_vec()) {
            Ok(()) => {
                if lane.current(epoch, surface, version)? {
                    self.record_deployed(&serial, surface, identity)?;
                }
                Ok(frame_result(Some(frame), PresentDisposition::Submitted))
            }
            Err(SubmitError::BacklogFull) => {
                Ok(frame_result(Some(frame), PresentDisposition::Pending))
            }
            Err(SubmitError::Unavailable) => Err(DeckError::Disconnected),
            Err(_) => Err(DeckError::Internal("unknown HID window submit refusal")),
        }
    }

    pub(crate) async fn present_colour(
        &self,
        serial: Serial,
        index: u8,
        rgb: [u8; 3],
    ) -> Result<PresentDisposition, DeckError> {
        self.present_colour_owned(serial, index, rgb, None).await
    }

    pub(super) async fn present_override_colour(
        &self,
        serial: Serial,
        index: u8,
        rgb: [u8; 3],
        token: u64,
    ) -> Result<PresentDisposition, DeckError> {
        self.present_colour_owned(serial, index, rgb, Some(token))
            .await
    }

    pub(super) async fn present_colour_owned(
        &self,
        serial: Serial,
        index: u8,
        rgb: [u8; 3],
        token: Option<u64>,
    ) -> Result<PresentDisposition, DeckError> {
        if !self.override_admits(&serial, token)? {
            return Ok(PresentDisposition::Pending);
        }
        let lane = self.lane(&serial)?;
        let surface = Surface::Colour(index);
        let (epoch, version) = lane.want(surface)?;
        let _guard = lane.gate.lock().await;
        if !self.override_admits(&serial, token)? || !lane.current(epoch, surface, version)? {
            return Ok(PresentDisposition::Pending);
        }
        if token.is_none() && self.is_sleeping(&serial)? {
            return Ok(PresentDisposition::Pending);
        }
        let identity = FrameIdentity::Colour(rgb);
        if self.already_deployed(&serial, surface, identity)? {
            return Ok(PresentDisposition::Unchanged);
        }
        insert_for(
            &mut *Self::lock(&self.desired_native)?,
            &serial,
            NativeRegion::Colour(index),
            NativeFrame::Colour(rgb),
        );
        match self.output.colour(&serial, index, rgb) {
            Ok(()) => {
                if lane.current(epoch, surface, version)? {
                    self.record_deployed(&serial, surface, identity)?;
                }
                Ok(PresentDisposition::Submitted)
            }
            Err(SubmitError::BacklogFull) => Ok(PresentDisposition::Pending),
            Err(SubmitError::Unavailable) => Err(DeckError::Disconnected),
            Err(_) => Err(DeckError::Internal("unknown HID colour submit refusal")),
        }
    }

    /// Resubmit only the latest payload for one failed physical region.
    pub(crate) fn retry_region(
        &self,
        serial: &Serial,
        region: myxstream_deck_hid::Region,
    ) -> Result<PresentDisposition, DeckError> {
        let key = match region {
            myxstream_deck_hid::Region::Key(index) => NativeRegion::Key(index),
            myxstream_deck_hid::Region::Touch(region) => NativeRegion::Touch {
                x: region.x,
                y: region.y,
                width: region.width,
                height: region.height,
            },
            myxstream_deck_hid::Region::Window => NativeRegion::Window,
            myxstream_deck_hid::Region::TouchKey(index) => NativeRegion::Colour(index),
            myxstream_deck_hid::Region::None => {
                return Err(DeckError::Internal("image retry has no physical region"));
            }
            _ => return Err(DeckError::Internal("unknown image retry region")),
        };
        let desired = Self::lock(&self.desired_native)?
            .get(serial)
            .and_then(|device| device.get(&key))
            .cloned()
            .ok_or(DeckError::Internal("failed region has no desired payload"))?;
        // The output queue owns a copy of the retried payload.
        let result = match (key, desired) {
            (NativeRegion::Key(index), NativeFrame::Key(image)) => {
                self.output
                    .key(serial, index, image.as_deref().map(<[u8]>::to_vec))
            }
            (NativeRegion::Touch { .. }, NativeFrame::Touch(region, image)) => {
                self.output.dial(serial, region, image.to_vec())
            }
            (NativeRegion::Window, NativeFrame::Window(image)) => {
                self.output.window(serial, image.to_vec())
            }
            (NativeRegion::Colour(index), NativeFrame::Colour(rgb)) => {
                self.output.colour(serial, index, rgb)
            }
            _ => return Err(DeckError::Internal("failed region payload kind mismatch")),
        };
        match result {
            Ok(()) => Ok(PresentDisposition::Submitted),
            Err(SubmitError::BacklogFull) => Ok(PresentDisposition::Pending),
            Err(SubmitError::Unavailable) => Err(DeckError::Disconnected),
            Err(_) => Err(DeckError::Internal("unknown HID frame retry refusal")),
        }
    }
}

pub(super) fn native_spec(spec: myxstream_deck_hid::ImageSpec) -> NativeImageSpec {
    NativeImageSpec {
        width: spec.width,
        height: spec.height,
        encoding: match spec.encoding {
            myxstream_deck_hid::ImageEncoding::Bmp => ImageEncoding::Bmp,
            _ => ImageEncoding::Jpeg,
        },
        chroma: native_chroma(spec.chroma),
        flip_horizontal: spec.flip_horizontal,
        flip_vertical: spec.flip_vertical,
        rotation: spec.rotation,
    }
}

/// The render crate's copy of a target's JPEG chroma sampling.
pub(crate) const fn native_chroma(chroma: myxstream_deck_hid::JpegChroma) -> JpegChroma {
    match chroma {
        myxstream_deck_hid::JpegChroma::Full444 => JpegChroma::Full444,
        _ => JpegChroma::Subsampled420,
    }
}

pub(super) fn frame_result(
    raster: Option<SharedRaster>,
    disposition: PresentDisposition,
) -> PresentedFrame {
    PresentedFrame {
        raster,
        disposition,
    }
}

pub(super) fn pulse_channel(accent: u8, background: u8) -> u8 {
    let mixed = u16::from(accent)
        .saturating_mul(3)
        .saturating_add(u16::from(background).saturating_mul(2))
        / 5;
    u8::try_from(mixed).unwrap_or(u8::MAX)
}

pub(super) fn crop_raster(source: &Raster, left: u32, width: u32) -> Result<Raster, DeckError> {
    let row_bytes = usize::try_from(source.width())
        .ok()
        .and_then(|value| value.checked_mul(4))
        .ok_or(DeckError::Internal("identification strip width overflow"))?;
    let start = usize::try_from(left)
        .ok()
        .and_then(|value| value.checked_mul(4))
        .ok_or(DeckError::Internal("identification strip offset overflow"))?;
    let segment_bytes = usize::try_from(width)
        .ok()
        .and_then(|value| value.checked_mul(4))
        .ok_or(DeckError::Internal("identification segment width overflow"))?;
    let end = start
        .checked_add(segment_bytes)
        .ok_or(DeckError::Internal("identification segment overflow"))?;
    let mut bytes = Vec::with_capacity(
        segment_bytes.saturating_mul(usize::try_from(source.height()).unwrap_or_default()),
    );
    for row in source.as_rgba8().chunks_exact(row_bytes) {
        let segment = row.get(start..end).ok_or(DeckError::Internal(
            "identification segment is outside strip",
        ))?;
        bytes.extend_from_slice(segment);
    }
    Raster::from_rgba8(width, source.height(), bytes)
        .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))
}

#[cfg(test)]
mod impl_tests;
