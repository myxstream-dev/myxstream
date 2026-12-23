//! Per-device connection, provider ownership, render work, and aligned wakes.

use super::{
    ActionProvider, Arc, AtomicBool, BTreeMap, BTreeSet, CompositionTheme, ContextBinding,
    DeckError, DeckInfo, DeckStore, DeployedTarget, Digest, DisplayMode, Duration, FaceTicker,
    FrameSnapshot, GestureTracker, IdleSchedule, JoinHandle, LIFECYCLE_TIMEOUT,
    LivePageComposition, LiveTriggerFeedback, NativePresentation, PluginPresentation,
    PresentationGeometry, RenderClass, RuntimeClock, ScrollKey, ScrollPhase, SetupSurfaces,
    SlotKind, Snapshot, Timestamp, VirtualPresentationGeometry, WireSlotKind, desired_target,
    idle_schedule, mpsc, watch,
};

#[cfg(test)]
use super::{AtomicU64, Ordering};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ScrollSegment {
    pub(super) scroll_key: ScrollKey,
    pub(super) started_at: Duration,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "connection flags describe independent runtime and hardware effects"
)]
pub(super) struct RuntimeConnection {
    pub(super) info: DeckInfo,
    pub(super) device_id: myxstream_core::values::Id,
    pub(super) virtual_device: bool,
    pub(super) virtual_name: Option<String>,
    pub(super) key_columns: u8,
    pub(super) key_rows: u8,
    pub(super) virtual_key_size: Option<(u32, u32)>,
    pub(super) trackers: BTreeMap<(SlotKind, u8), GestureTracker>,
    pub(super) wake_holds: BTreeSet<(SlotKind, u8)>,
    pub(super) flash_holds: BTreeSet<(SlotKind, u8)>,
    pub(super) flash: Option<ActiveFlash>,
    pub(super) wash_slot: Option<u8>,
    pub(super) setup_preview: Option<SetupPreview>,
    /// The set-up window: set when this deck
    /// becomes prepared while connected (`deck.authoring.initialize` ends
    /// its wash), cleared by its first live selection or when it is
    /// unprepared again. Never persisted: a deckd restart or reconnect
    /// mid-set-up shows the brand wall.
    pub(super) setup_window: SetupWindow,
    pub(super) presentation_token: Option<u64>,
    pub(super) presentation_brightness: Option<u8>,
    /// Stored brightness held behind the first live render after soft sleep.
    pub(super) wake_brightness: Option<WakeBrightness>,
    /// Palette used by the latest requested presentation. This lets a
    /// settings update repaint a visible screensaver only when its colours
    /// actually changed.
    pub(super) last_palette_choice: Option<crate::render_scheduler::PaletteChoice>,
    pub(super) idle: IdleSchedule,
    /// The runtime clock at the face-ticker pass that last found an interval
    /// face due and requested its render. The ticker requests only while
    /// nothing is in flight, so this is that composition's start. Other
    /// renders and composition time never move it.
    face_redrawn: Option<Duration>,
    /// The shortest interval face of the last applied render.
    pub(super) shortest_interval: Option<Duration>,
    /// When the next wall-clock-aligned redraw is due: the start of the pass
    /// that drew a Clock, World Clock, Infobar or screensaver clock plus the
    /// delay that pass computed from the wall clock at that start.
    /// Exact, with no half-tick allowance.
    pub(super) aligned_redraw_at: Option<Duration>,
    /// The aligned deadline the face tick consumed, kept until a completion
    /// is applied. A failed pass (or a request that could not be issued)
    /// restores it for the next face tick rather than waiting for the next
    /// minute. It is kept here rather than in the request because
    /// the worker coalesces requests, and a superseded request would lose it.
    pub(super) aligned_consumed: Option<Duration>,
    /// The one dedicated wake armed for `aligned_redraw_at`.
    pub(super) aligned_timer: Option<AlignedTimer>,
    /// A newly composed deadline is timer-eligible. A deadline restored
    /// after a failed or unrequested pass is face-tick-only, avoiding an
    /// immediate loop on its already-past instant.
    /// A deadline the in-flight check left unconsumed stays eligible, so the
    /// in-flight pass's completion re-arms it at once.
    pub(super) aligned_timer_eligible: bool,
    /// Actor-wide unique token of the currently armed timer.
    pub(super) aligned_timer_token: Option<u64>,
    /// An aligned wake collided with an in-flight pass. Marquee-only work
    /// yields until that pass completes and the due wake is retried.
    pub(super) aligned_wake: AlignedWakeState,
    /// The wall/monotonic pair used by the last applied aligned pass.
    pub(super) aligned_wall_anchor: Option<(Duration, Timestamp)>,
    pub(super) rendered_revision: myxstream_ipc::types::Revision,
    /// Whether the last applied non-awake composition included dynamic page
    /// cadence for a connection which selected this device's frames.
    pub(super) client_frames_active: bool,
    /// The structural revision of the latest snapshot this connection's
    /// set-up presentation saw: the `composedRevision` of a virtual deck's
    /// published set-up tables.
    pub(super) setup_revision: myxstream_ipc::types::Revision,
    pub(super) contexts: BTreeMap<String, Arc<dyn ActionProvider>>,
    pub(super) connected_providers: BTreeMap<String, Arc<dyn ActionProvider>>,
    pub(super) context_bindings: BTreeMap<String, ContextBinding>,
    pub(super) context_retry_at: Option<tokio::time::Instant>,
    pub(super) context_slots: BTreeMap<String, (SlotKind, u8)>,
    pub(super) presentations: BTreeMap<String, Arc<NativePresentation>>,
    /// Provider-declared runtime state by stable control id. It spans pages
    /// in the active profile and dies with this device connection.
    pub(super) profile_states: BTreeMap<String, RememberedProfileState>,
    /// Contexts on the deployed page whose providers request profile state,
    /// with the last state index each action declares.
    pub(super) profile_state_contexts: BTreeMap<String, ProfileStateContext>,
    /// Last provider response generation observed for each Trigger context.
    pub(super) trigger_feedback_generations: BTreeMap<String, u64>,
    /// The latest one-shot failure signal retained in N7 until its sequence
    /// changes; GUI consumers animate from the sequence edge.
    pub(super) trigger_feedback_signals: BTreeMap<String, LiveTriggerFeedback>,
    pub(super) next_trigger_feedback_seq: u64,
    pub(super) plugin_presentations: BTreeMap<String, Arc<PluginPresentation>>,
    /// The end of this device's current plugin update window.
    pub(super) plugin_draw_due: Option<tokio::time::Instant>,
    pub(super) pending_levels: BTreeMap<u8, Arc<NativePresentation>>,
    /// Overflowing marked segments and the phase origin of their marked
    /// line text and box identity.
    pub(super) scrolling_segments: BTreeMap<(WireSlotKind, u8), ScrollSegment>,
    /// Which renders are level-only (writer priority).
    pub(super) render_class: RenderClass,
    pub(super) render_version: u64,
    /// The newest request whose completion (success or error) the actor has
    /// consumed; below `render_version` while a render is in flight. An
    /// older completion advances it without ending that state.
    pub(super) completed_render_version: u64,
    #[cfg(test)]
    pub(super) level_renders: u64,
    #[cfg(test)]
    pub(super) minute_wakes: u64,
    pub(super) render_task: Option<RenderWorker>,
    pub(super) deployed_profile: Option<myxstream_core::values::Id>,
    pub(super) deployed_page: Option<myxstream_core::values::Id>,
    pub(super) failed_regions: BTreeMap<WriteRegion, RegionFailure>,
    pub(super) admission_retry_at: Option<Duration>,
    pub(super) admission_retries: u8,
    pub(super) locked_resleep_at: Option<Duration>,
    pub(super) swipe_in_flight: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct RememberedProfileState {
    pub(super) state: u16,
    pub(super) lifetime: myxstream_ipc::types::Revision,
    /// The provider binding with its presented state removed.
    pub(super) binding: ContextBinding,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ProfileStateContext {
    pub(super) last: u16,
    pub(super) lifetime: myxstream_ipc::types::Revision,
}

/// Whether a connected deck is in its set-up window: from the
/// moment it became prepared while connected until its first live
/// selection.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum SetupWindow {
    #[default]
    Closed,
    Open,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum AlignedWakeState {
    #[default]
    Idle,
    Pending,
}

#[derive(Debug)]
pub(super) struct ActiveFlash {
    pub(super) deadline: Duration,
    pub(super) next_pulse: Duration,
    pub(super) bright: bool,
    pub(super) restore_brightness: u8,
    pub(super) snapshot: FrameSnapshot,
}

#[derive(Clone, Debug)]
pub(super) struct SetupPreview {
    pub(super) owner: u64,
    pub(super) keys: Vec<(u8, myxstream_core::skin::Color)>,
    pub(super) surfaces: SetupSurfaces,
}

impl std::fmt::Debug for RuntimeConnection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuntimeConnection")
            .field("info", &self.info)
            .field("device_id", &self.device_id)
            .field("contexts", &self.contexts.len())
            .finish_non_exhaustive()
    }
}

impl RuntimeConnection {
    pub(super) fn schedule_context_retry(&mut self) {
        self.context_retry_at = Some(tokio::time::Instant::now() + Duration::from_secs(1));
    }

    /// Both SDK display coalescing and result expiry wake the same render path.
    pub(super) fn next_plugin_draw(&self) -> Option<tokio::time::Instant> {
        self.plugin_draw_due
            .into_iter()
            .chain(
                self.plugin_presentations
                    .values()
                    .filter_map(|display| display.result.map(|(_, expires)| expires)),
            )
            .min()
    }

    pub(super) fn take_due_plugin_draw(&mut self, now: tokio::time::Instant) -> bool {
        if self.render_in_flight() || self.next_plugin_draw().is_none_or(|due| now < due) {
            return false;
        }
        if self.plugin_draw_due.is_some_and(|due| now >= due) {
            self.plugin_draw_due = None;
        }
        for display in self.plugin_presentations.values_mut() {
            if display.result.is_some_and(|(_, expires)| now >= expires) {
                Arc::make_mut(display).result = None;
            }
        }
        true
    }

    pub(super) fn arm_plugin_draw(&mut self) {
        self.plugin_draw_due.get_or_insert_with(|| {
            tokio::time::Instant::now() + std::time::Duration::from_millis(30)
        });
    }

    /// Whether the unconfigured wash animates this deck on the wash tick: a
    /// physical deck with a wash slot, no identify flash and no set-up
    /// preview.
    pub(super) const fn washes(&self) -> bool {
        self.flash.is_none()
            && self.setup_preview.is_none()
            && self.wash_slot.is_some()
            && !self.virtual_device
    }

    pub(super) fn presentation_geometry(&self) -> Option<PresentationGeometry> {
        let (key_width, key_height) = self.virtual_key_size?;
        Some(PresentationGeometry {
            key_columns: u16::from(self.key_columns),
            key_rows: u16::from(self.key_rows),
            key_width: u16::try_from(key_width).ok()?,
            key_height: u16::try_from(key_height).ok()?,
            dial_segments: 0,
            strip_width: 0,
            strip_height: 0,
        })
    }

    pub(super) fn virtual_presentation_geometry(&self) -> Option<VirtualPresentationGeometry> {
        let (key_width, key_height) = self.virtual_key_size?;
        Some(VirtualPresentationGeometry {
            count: self.key_columns.saturating_mul(self.key_rows),
            width: key_width,
            height: key_height,
        })
    }

    /// Whether the newest render request is still awaiting its completion
    /// (at most one composition in flight).
    pub(super) const fn render_in_flight(&self) -> bool {
        self.completed_render_version != self.render_version
    }

    /// The face ticker's decision at `now`: whether to
    /// request a render, because a face redraw is due or the committed
    /// revision is not the one last applied.
    ///
    /// Nothing is requested, checked or consumed while a render is in
    /// flight: the revision and intervals describe the last
    /// applied render, and a later tick re-checks. Otherwise a due face is
    /// consumed whether or not the revision also wants the render: an
    /// interval face is stamped `now`, the start of the pass it requests
    /// (the stamp is dropped while the page has no interval face), and an
    /// aligned deadline is cleared until the next applied pass sets it
    /// again, or a failed or unrequested pass restores it
    /// (`restore_aligned_redraw`).
    pub(super) fn face_tick(
        &mut self,
        now: Duration,
        committed: myxstream_ipc::types::Revision,
    ) -> bool {
        if self.render_in_flight() {
            return false;
        }
        if self.shortest_interval.is_none() {
            self.face_redrawn = None;
        }
        let interval = FaceTicker::due(now, self.face_redrawn, self.shortest_interval);
        let aligned = self.aligned_redraw_at.is_some_and(|at| now >= at);
        if interval {
            self.face_redrawn = Some(now);
        }
        if aligned {
            self.aligned_consumed = self.aligned_redraw_at.take();
            self.aligned_timer_eligible = false;
            self.aligned_timer = None;
            self.aligned_timer_token = None;
        }
        interval || aligned || committed != self.rendered_revision
    }

    /// Re-arms the aligned deadline the face tick consumed when its pass
    /// failed or could not be requested.
    /// A deadline set since then is kept.
    pub(super) fn restore_aligned_redraw(&mut self) {
        if let Some(consumed) = self.aligned_consumed.take()
            && self.aligned_redraw_at.is_none()
        {
            self.aligned_redraw_at = Some(consumed);
            self.aligned_timer_eligible = false;
            self.aligned_timer = None;
            self.aligned_timer_token = None;
        }
    }

    /// Detects a wall-clock step against the monotonic axis and makes an
    /// aligned face immediately due. The applied pass establishes the next
    /// anchor; a failed request therefore keeps detecting the same jump.
    pub(super) fn wall_clock_jump(&mut self, now: Duration, wall_now: &Timestamp) -> bool {
        if self.render_in_flight() || self.aligned_redraw_at.is_none() {
            return false;
        }
        let Some((anchored_at, anchored_wall)) = self.aligned_wall_anchor.as_ref() else {
            return false;
        };
        let monotonic_elapsed =
            i128::try_from(now.saturating_sub(*anchored_at).as_nanos()).unwrap_or(i128::MAX);
        let wall_elapsed = wall_now
            .get()
            .as_datetime()
            .unix_timestamp_nanos()
            .saturating_sub(anchored_wall.get().as_datetime().unix_timestamp_nanos());
        if wall_elapsed.saturating_sub(monotonic_elapsed).abs() <= 2_000_000_000 {
            return false;
        }
        self.aligned_consumed = self.aligned_redraw_at.take();
        self.aligned_timer_eligible = false;
        self.aligned_timer = None;
        self.aligned_timer_token = None;
        true
    }

    pub(super) fn clear_aligned_redraw(&mut self) {
        self.aligned_redraw_at = None;
        self.aligned_consumed = None;
        self.aligned_timer_eligible = false;
        self.aligned_timer = None;
        self.aligned_timer_token = None;
        self.aligned_wall_anchor = None;
        self.aligned_wake = AlignedWakeState::Idle;
    }

    #[expect(
        clippy::too_many_lines,
        reason = "connection construction snapshots physical and virtual geometry plus all actor-owned runtime state"
    )]
    pub(super) fn new(
        info: DeckInfo,
        device_id: myxstream_core::values::Id,
        snapshot: &Snapshot,
        now: Duration,
    ) -> Self {
        let idle = idle_schedule(snapshot, &device_id, now);
        let target = desired_target(snapshot, &device_id, None);
        let record = snapshot.catalog.state().devices.get(&device_id);
        let virtual_device = record.is_some_and(|record| record.virtual_device);
        let virtual_name = record.filter(|record| record.virtual_device).map(|record| {
            snapshot
                .settings
                .get(&device_id)
                .and_then(|document| document.settings().name.as_ref())
                .map_or_else(
                    || {
                        record.descriptor_id.virtual_grid().map_or_else(
                            || {
                                format!(
                                    "Virtual {}",
                                    record
                                        .descriptor_id
                                        .registry()
                                        .map_or("Unsupported Stream Deck", |descriptor| descriptor
                                            .name,)
                                )
                            },
                            |(columns, rows)| format!("Virtual deck {columns} × {rows}"),
                        )
                    },
                    |name| name.as_str().to_owned(),
                )
        });
        let (key_columns, key_rows) = record
            .and_then(|record| {
                record.descriptor_id.virtual_grid().or_else(|| {
                    record.descriptor_id.registry().map(|descriptor| {
                        (
                            usize::from(descriptor.key_cols),
                            usize::from(descriptor.key_rows),
                        )
                    })
                })
            })
            .and_then(|(columns, rows)| {
                Some((u8::try_from(columns).ok()?, u8::try_from(rows).ok()?))
            })
            .unwrap_or((0, 0));
        let virtual_key_size = record
            .filter(|record| record.virtual_device)
            .and_then(|record| {
                if record.descriptor_id.virtual_grid().is_some() {
                    let edge = u32::from(crate::render_scheduler::VIRTUAL_GRID_KEY_PX);
                    Some((edge, edge))
                } else {
                    record.descriptor_id.registry().map(|descriptor| {
                        (
                            u32::from(descriptor.key_size[0]),
                            u32::from(descriptor.key_size[1]),
                        )
                    })
                }
            });
        Self {
            info,
            device_id,
            virtual_device,
            virtual_name,
            key_columns,
            key_rows,
            virtual_key_size,
            trackers: BTreeMap::new(),
            wake_holds: BTreeSet::new(),
            flash_holds: BTreeSet::new(),
            flash: None,
            wash_slot: None,
            setup_preview: None,
            setup_window: SetupWindow::Closed,
            presentation_token: None,
            presentation_brightness: None,
            wake_brightness: None,
            last_palette_choice: None,
            idle,
            face_redrawn: None,
            shortest_interval: None,
            aligned_redraw_at: None,
            aligned_consumed: None,
            aligned_timer: None,
            aligned_timer_eligible: false,
            aligned_timer_token: None,
            aligned_wake: AlignedWakeState::Idle,
            aligned_wall_anchor: None,
            rendered_revision: myxstream_ipc::types::Revision::ZERO,
            client_frames_active: false,
            setup_revision: snapshot.revision,
            contexts: BTreeMap::new(),
            connected_providers: BTreeMap::new(),
            context_bindings: BTreeMap::new(),
            context_retry_at: None,
            context_slots: BTreeMap::new(),
            presentations: BTreeMap::new(),
            profile_states: BTreeMap::new(),
            profile_state_contexts: BTreeMap::new(),
            trigger_feedback_generations: BTreeMap::new(),
            trigger_feedback_signals: BTreeMap::new(),
            next_trigger_feedback_seq: 0,
            plugin_presentations: BTreeMap::new(),
            plugin_draw_due: None,
            pending_levels: BTreeMap::new(),
            scrolling_segments: BTreeMap::new(),
            render_class: RenderClass::default(),
            render_version: 0,
            completed_render_version: 0,
            #[cfg(test)]
            level_renders: 0,
            #[cfg(test)]
            minute_wakes: 0,
            render_task: None,
            // clone: the connection retains the resolved profile after target construction.
            deployed_profile: target.as_ref().map(|value| value.profile_id.clone()),
            deployed_page: target.map(|value| value.page_id),
            failed_regions: BTreeMap::new(),
            admission_retry_at: None,
            admission_retries: 0,
            locked_resleep_at: None,
            swipe_in_flight: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct WakeBrightness {
    pub(super) render_version: u64,
    pub(super) percent: u8,
    pub(super) render_finished: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PluginProfileTarget {
    pub(super) installation: Option<String>,
    pub(super) profile_name: Option<String>,
    pub(super) profile_id: myxstream_core::values::Id,
    pub(super) page_id: myxstream_core::values::Id,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct PluginOwnership {
    pub(super) profile: Option<PluginProfileTarget>,
    pub(super) previous: Vec<PluginProfileTarget>,
    pub(super) pages: BTreeMap<(String, String), myxstream_core::values::Id>,
}

impl PluginOwnership {
    pub(super) fn revoke(&mut self) -> bool {
        let changed = self.profile.is_some() || !self.previous.is_empty();
        self.profile = None;
        self.previous.clear();
        changed
    }

    pub(super) fn selected_target(
        &self,
        snapshot: &Snapshot,
        device_id: &myxstream_core::values::Id,
    ) -> Option<DeployedTarget> {
        let plugin_override = self
            .profile
            .as_ref()
            // clone: the shared resolver receives an owned override pair while the connection retains plugin ownership.
            .map(|target| (target.profile_id.clone(), target.page_id.clone()));
        // An invalid override is retained while selection falls through to
        // context/live, so a bundled target that reappears with the same
        // ids becomes visible again.
        desired_target(snapshot, device_id, plugin_override.as_ref())
    }

    pub(super) fn plugin_override(
        &self,
    ) -> Option<(myxstream_core::values::Id, myxstream_core::values::Id)> {
        self.profile.as_ref().map(|target| {
            (
                target.profile_id.clone(), // clone: the query reply owns the current target ids.
                target.page_id.clone(),    // clone: the query reply owns both current target ids.
            )
        })
    }

    pub(super) fn selected_ids(
        &self,
        snapshot: &Snapshot,
        device_id: &myxstream_core::values::Id,
    ) -> Option<(myxstream_core::values::Id, myxstream_core::values::Id)> {
        self.selected_target(snapshot, device_id)
            .map(|target| (target.profile_id, target.page_id))
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum WriteRegion {
    Brightness,
    Key(u8),
    Touch {
        x: u16,
        y: u16,
        width: u16,
        height: u16,
    },
    Window,
}

impl WriteRegion {
    pub(super) const fn from_hid_region(region: myxstream_deck_hid::Region) -> Option<Self> {
        match region {
            myxstream_deck_hid::Region::Key(index) => Some(Self::Key(index)),
            myxstream_deck_hid::Region::Touch(region) => Some(Self::Touch {
                x: region.x,
                y: region.y,
                width: region.width,
                height: region.height,
            }),
            myxstream_deck_hid::Region::Window => Some(Self::Window),
            _ => None,
        }
    }

    pub(super) fn from_result(result: &myxstream_deck_hid::WriteResult) -> Option<Self> {
        match (result.operation, result.region) {
            (myxstream_deck_hid::Operation::Brightness, _) => Some(Self::Brightness),
            (_, region) => Self::from_hid_region(region),
        }
    }

    pub(super) const fn hid_region(self) -> myxstream_deck_hid::Region {
        match self {
            Self::Brightness => myxstream_deck_hid::Region::None,
            Self::Key(index) => myxstream_deck_hid::Region::Key(index),
            Self::Touch {
                x,
                y,
                width,
                height,
            } => myxstream_deck_hid::Region::Touch(myxstream_deck_hid::TouchRegion {
                x,
                y,
                width,
                height,
            }),
            Self::Window => myxstream_deck_hid::Region::Window,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct RegionFailure {
    pub(super) failures: u8,
    pub(super) retries: u8,
    pub(super) retry_at: Option<Duration>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RenderRequestClass {
    Ordinary,
    Scroll,
    Level,
}

#[derive(Clone, Debug)]
pub(super) struct RenderRequest {
    pub(super) version: u64,
    pub(super) revision: myxstream_ipc::types::Revision,
    pub(super) composition_theme: CompositionTheme,
    pub(super) snapshot: Arc<Snapshot>,
    pub(super) presentations: BTreeMap<String, Arc<NativePresentation>>,
    pub(super) plugin_presentations: BTreeMap<String, Arc<PluginPresentation>>,
    pub(super) awaiting_presentations: BTreeSet<String>,
    pub(super) selection: Option<(myxstream_core::values::Id, myxstream_core::values::Id)>,
    pub(super) display: DisplayMode,
    /// The connection's set-up window.
    pub(super) setup_window: bool,
    /// `RuntimeConnection::interactive_renders` when this request was made;
    /// a request coalesced over an interactive one keeps that one's count.
    pub(super) interactive_renders: u64,
    /// Per-slot elapsed phases, tied to their resting face identities.
    pub(super) scroll_phases: BTreeMap<(WireSlotKind, u8), ScrollPhase>,
    /// Whether this request is ordinary, scroll-only or level-only.
    pub(super) class: RenderRequestClass,
    /// Whether this pass replaces the retained GUI/getFrames raster.
    pub(super) publish: bool,
    /// A selected-frame client wants dynamic page faces while the hardware
    /// is not showing the page.
    pub(super) client_frames_active: bool,
}

#[derive(Debug)]
pub(super) struct RenderWorker {
    pub(super) desired: watch::Sender<RenderRequest>,
    pub(super) active: Arc<AtomicBool>,
    #[cfg(test)]
    pub(super) active_version: Arc<AtomicU64>,
    /// Test instrumentation: set once [`Self::stop`] has aborted the task,
    /// so a test holding a pass inside a slot write can let it go only
    /// after the stop request, whatever the host's load.
    #[cfg(test)]
    pub(super) stopping: Arc<AtomicBool>,
    pub(super) task: JoinHandle<()>,
}

impl RenderWorker {
    /// Retire the worker so it can write nothing more. `abort` alone takes
    /// effect at the task's next suspension: a pass that is mid-poll keeps
    /// presenting synchronously (blank keys never yield), so a caller that
    /// then forgets the serial's frame lane or its virtual classification
    /// could see that pass recreate the lane and route a virtual deck's
    /// frames to the physical writer. Joining the aborted
    /// task waits only for that current poll; awaits inside it cancel.
    pub(super) async fn stop(self) {
        #[cfg(test)]
        {
            // Aborting twice is harmless: `abort_and_join` aborts again.
            self.task.abort();
            self.stopping.store(true, Ordering::SeqCst);
        }
        abort_and_join(self.task).await;
    }
}

/// Abort a task and wait, bounded, until it has stopped running.
pub(super) async fn abort_and_join(task: JoinHandle<()>) {
    task.abort();
    if tokio::time::timeout(LIFECYCLE_TIMEOUT, task).await.is_err() {
        tracing::warn!("timed out joining an aborted deck render worker");
    }
}

#[derive(Debug)]
pub(super) struct AlignedTimer {
    pub(super) deadline: Duration,
    pub(super) task: JoinHandle<()>,
}

impl Drop for AlignedTimer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Debug)]
pub(super) struct AlignedWake {
    pub(super) serial: String,
    pub(super) generation: u64,
    pub(super) token: u64,
}

/// Keep exactly one wall-aligned wake for a connection. Repeated
/// completions that report the same deadline leave the existing sleep in
/// place; a changed or absent deadline cancels it.
pub(super) fn sync_aligned_timer(
    connection: &mut RuntimeConnection,
    clock: &Arc<dyn RuntimeClock>,
    wakes: &mpsc::Sender<AlignedWake>,
    actor_token: &mut u64,
) {
    if !connection.aligned_timer_eligible {
        connection.aligned_timer = None;
        connection.aligned_timer_token = None;
        return;
    }
    let deadline = connection.aligned_redraw_at;
    if connection
        .aligned_timer
        .as_ref()
        .is_some_and(|timer| Some(timer.deadline) == deadline)
    {
        return;
    }
    connection.aligned_timer = None;
    connection.aligned_timer_token = None;
    let Some(deadline) = deadline else {
        return;
    };
    let Some(token) = actor_token.checked_add(1) else {
        return;
    };
    *actor_token = token;
    connection.aligned_timer_token = Some(token);
    let serial = connection.info.serial.as_str().to_owned();
    let generation = connection.info.generation;
    let clock = Arc::clone(clock); // clone: the connection-owned timer waits on the shared runtime clock.
    let wakes = wakes.clone(); // clone: each connection timer owns one bounded actor sender.
    let task = tokio::spawn(async move {
        clock.sleep_until(deadline).await;
        let _actor_stopped = wakes
            .send(AlignedWake {
                serial,
                generation,
                token,
            })
            .await;
    });
    connection.aligned_timer = Some(AlignedTimer { deadline, task });
}

/// Accept only the wake belonging to this exact connection and its current
/// actor-wide timer token. Either fence independently refuses stale work.
pub(super) fn accept_aligned_wake(connection: &mut RuntimeConnection, wake: &AlignedWake) -> bool {
    if connection.info.generation != wake.generation
        || connection.aligned_timer_token != Some(wake.token)
    {
        return false;
    }
    connection.aligned_timer = None;
    connection.aligned_timer_token = None;
    connection.aligned_wake = if connection.render_in_flight() {
        AlignedWakeState::Pending
    } else {
        AlignedWakeState::Idle
    };
    #[cfg(test)]
    {
        connection.minute_wakes = connection.minute_wakes.saturating_add(1);
    }
    true
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "completion flags independently control cadence, publication and client interest"
)]
pub(super) struct RenderCompletion {
    pub(super) serial: String,
    pub(super) generation: u64,
    pub(super) version: u64,
    pub(super) revision: myxstream_ipc::types::Revision,
    pub(super) theme_digest: Digest,
    /// The profile and page actually composed by this pass. A later catalogue
    /// head may already name another page when this completion is applied.
    pub(super) selection: Option<(myxstream_core::values::Id, myxstream_core::values::Id)>,
    /// The runtime clock when the worker began this pass: the basis of
    /// its aligned face deadline.
    pub(super) started_at: Duration,
    /// The runtime clock when the pass finished: the basis of the 2 s
    /// admission retry only.
    pub(super) completed_at: Duration,
    pub(super) scroll_only: bool,
    pub(super) level_only: bool,
    pub(super) publish: bool,
    pub(super) client_frames_active: bool,
    pub(super) result: Result<LivePageComposition, DeckError>,
}

pub(super) struct SwipeCompletion {
    pub(super) serial: String,
    pub(super) generation: u64,
    pub(super) result: Result<(), DeckError>,
}

#[derive(Debug)]
pub(super) struct CatalogAdmissionRetry {
    pub(super) deadline: Option<tokio::time::Instant>,
    delay: Duration,
    pub(super) paused: bool,
}

impl Default for CatalogAdmissionRetry {
    fn default() -> Self {
        Self {
            deadline: None,
            delay: Duration::from_secs(1),
            paused: false,
        }
    }
}

impl CatalogAdmissionRetry {
    pub(super) fn failed(&mut self, error: &DeckError) -> bool {
        if !matches!(
            error,
            DeckError::StoreNotLoaded {
                store: DeckStore::DeckState,
                ..
            }
        ) {
            return false;
        }
        if !self.paused {
            tracing::warn!(
                ?error,
                "physical deck admission paused until deck_state is restored"
            );
            self.paused = true;
        }
        self.deadline = Some(tokio::time::Instant::now() + self.delay);
        self.delay = (self.delay * 2).min(Duration::from_secs(30));
        true
    }

    pub(super) fn recovered(&mut self) {
        self.deadline = None;
        if self.paused {
            tracing::info!("physical deck admission resumed");
        }
        self.paused = false;
        self.delay = Duration::from_secs(1);
    }

    pub(super) fn wake(&mut self) -> bool {
        if self.deadline.is_some() {
            self.deadline = Some(tokio::time::Instant::now());
            true
        } else {
            false
        }
    }

    pub(super) fn delay(&self) -> Option<Duration> {
        self.deadline
            .map(|deadline| deadline.saturating_duration_since(tokio::time::Instant::now()))
    }

    pub(super) fn take_due(&mut self) -> bool {
        if self
            .deadline
            .is_some_and(|deadline| deadline <= tokio::time::Instant::now())
        {
            self.deadline = None;
            true
        } else {
            false
        }
    }
}
