//! Deck set-up workflow and activation methods.

use super::*;
use crate::screens::control_desk::setup::STARTER_CHANGED;

impl ControlDesk {
    pub(in crate::screens::control_desk) fn set_up(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        self.setup_entry_focus_pending = false;
        if matches!(self.setup, SetupFlow::Inactive) {
            self.setup_origin_device = Self::prepared_shown_device(ctx.deck());
            let waiting = Self::waiting_devices(ctx);
            if waiting.is_empty() {
                return Task::none();
            }
            self.setup = SetupFlow::Choose(SetupChooser {
                index: 0,
                target_index: 0,
                order: waiting.clone(), // clone: chooser order is retained independently of the model.
                position_from: 0.0,
                position_target: 0.0,
                rest_since: ctx.now(),
                entry_started: ctx.now(),
                rotation_started: None,
                rotation_duration: SETUP_ROTATION,
                hovered: false,
                pointer_resume_focus_revision: None,
                token: None,
                token_observed: false,
                focus: None,
            });
            return self.arm_setup_devices(waiting, ctx);
        }
        let device = match &self.setup {
            SetupFlow::Choose(chooser) => Self::waiting_devices(ctx).get(chooser.index).cloned(),
            _ => None,
        };
        let Some(device) = device else {
            return Task::none();
        };
        self.begin_setup_focus(device, 0, false, ctx)
    }

    pub(in crate::screens::control_desk) fn move_setup_chooser(
        &mut self,
        delta: isize,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if matches!(&self.setup, SetupFlow::Choose(chooser) if chooser.focus.is_some()) {
            return Task::none();
        }
        let count = Self::waiting_devices(ctx).len();
        if count < 2 {
            return Task::none();
        }
        let SetupFlow::Choose(chooser) = &mut self.setup else {
            return Task::none();
        };
        let now = ctx.now();
        Self::settle_completed_setup_turn(chooser, now);
        let position = Self::setup_carousel_position(chooser, now);
        let automatic = matches!(
            chooser.rotation_started,
            Some((_, SetupRotationSource::Automatic))
        );
        let origin = if automatic {
            chooser.index
        } else {
            chooser.target_index
        };
        chooser.target_index = if delta < 0 {
            origin.checked_sub(1).unwrap_or(count.saturating_sub(1))
        } else {
            (origin + 1) % count
        };
        chooser.position_from = position;
        chooser.position_target = if automatic {
            chooser.position_target - 1.0 + if delta < 0 { -1.0 } else { 1.0 }
        } else {
            chooser.position_target + if delta < 0 { -1.0 } else { 1.0 }
        };
        if self.setup_reduced {
            chooser.index = chooser.target_index;
            chooser.position_from = chooser.position_target;
            chooser.rotation_started = None;
        } else {
            chooser.rotation_started = Some((now, SetupRotationSource::User));
            chooser.rotation_duration = SETUP_ROTATION;
        }
        chooser.pointer_resume_focus_revision = None;
        chooser.rest_since = now;
        ctx.focus().keyboard_used();
        ctx.focus_control(FocusId(SETUP_FOCUS.to_owned()));
        Task::none()
    }

    pub(in crate::screens::control_desk) fn setup_carousel_position(
        chooser: &SetupChooser,
        now: Instant,
    ) -> f32 {
        let Some((started, _)) = chooser.rotation_started else {
            return chooser.position_target;
        };
        let raw = now.saturating_duration_since(started).as_secs_f32()
            / chooser.rotation_duration.as_secs_f32();
        let fraction = raw.clamp(0.0, 1.0);
        let eased = if fraction < 0.5 {
            4.0 * fraction * fraction * fraction
        } else {
            1.0 - (-2.0 * fraction + 2.0).powi(3) / 2.0
        };
        chooser.position_from + (chooser.position_target - chooser.position_from) * eased
    }

    pub(in crate::screens::control_desk) fn settle_setup_turn(
        chooser: &mut SetupChooser,
        now: Instant,
    ) {
        chooser.index = chooser.target_index;
        chooser.position_from = chooser.position_target;
        chooser.rotation_started = None;
        chooser.rotation_duration = SETUP_ROTATION;
        chooser.rest_since = now;
    }

    pub(in crate::screens::control_desk) fn settle_completed_setup_turn(
        chooser: &mut SetupChooser,
        now: Instant,
    ) {
        if chooser.rotation_started.is_some_and(|(started, _)| {
            now.saturating_duration_since(started) >= chooser.rotation_duration
        }) {
            Self::settle_setup_turn(chooser, now);
        }
    }

    pub(in crate::screens::control_desk) fn setup_chooser_entered(&mut self, now: Instant) {
        let SetupFlow::Choose(chooser) = &mut self.setup else {
            return;
        };
        if let Some((device, _, _)) = &chooser.focus
            && let Some(index) = chooser
                .order
                .iter()
                .position(|candidate| candidate == device)
        {
            chooser.index = index;
        }
        let position = f32::from(u16::try_from(chooser.index).unwrap_or(u16::MAX));
        chooser.target_index = chooser.index;
        chooser.position_from = position;
        chooser.position_target = position;
        chooser.rotation_started = None;
        chooser.rotation_duration = SETUP_ROTATION;
        chooser.rest_since = now;
        chooser.entry_started = now;
        chooser.hovered = false;
        chooser.pointer_resume_focus_revision = None;
    }

    pub(in crate::screens::control_desk) fn finish_setup_chooser_transition(
        &mut self,
        now: Instant,
    ) {
        let SetupFlow::Choose(chooser) = &mut self.setup else {
            return;
        };
        let landed = chooser.rotation_started.is_some_and(|(started, _)| {
            now.saturating_duration_since(started) >= chooser.rotation_duration
        });
        if landed {
            Self::settle_setup_turn(chooser, now);
        } else if chooser.rotation_started.is_none() {
            chooser.rest_since = now;
        }
        chooser.entry_started = now;
    }

    pub(in crate::screens::control_desk) fn tick_setup(
        &mut self,
        now: Instant,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if matches!(
            &self.setup_transition,
            Some(SetupTransition {
                route: SetupTransitionRoute::Chooser { .. },
                started,
            }) if now > *started
        ) {
            self.selection = Selection::Key(0);
            self.selection_active = false;
        }
        if let Some(SetupTransition {
            route: SetupTransitionRoute::Next { advanced },
            started,
        }) = &mut self.setup_transition
            && !*advanced
            && now.saturating_duration_since(*started) >= Duration::from_millis(300)
        {
            *advanced = true;
            return self.next_setup_deck(ctx);
        }
        if let Some(transition) = &self.setup_transition
            && now.saturating_duration_since(transition.started)
                >= self.setup_transition_duration(&transition.route)
        {
            let finished = self.setup_transition.take().map(|value| value.route);
            self.chrome_skin = None;
            self.chrome_opacity.set(1.0);
            match finished {
                Some(SetupTransitionRoute::Workbench { .. }) => {
                    self.setup = SetupFlow::Inactive;
                    self.setup_origin_device = None;
                    self.restore_workbench_selection(ctx);
                    return self.sync(ctx);
                }
                Some(SetupTransitionRoute::Back { mut chooser }) => {
                    chooser.rest_since = now;
                    chooser.entry_started = now;
                    chooser.rotation_started = None;
                    self.setup = SetupFlow::Choose(chooser);
                    return self.focus_and_arm_setup_devices(Self::waiting_devices(ctx), ctx);
                }
                Some(SetupTransitionRoute::Chooser { .. }) => {
                    self.finish_setup_chooser_transition(now);
                    return self.focus_and_arm_setup_devices(Self::waiting_devices(ctx), ctx);
                }
                _ => {}
            }
        }
        let count = Self::waiting_devices(ctx).len();
        let (focus_revision, keyboard_paused) = {
            let focus_model = ctx.focus();
            let focused = focus_model.focused().filter(|focus| {
                focus.0.starts_with(SETUP_DECK_PREFIX)
                    || [
                        SETUP_PREVIOUS,
                        SETUP_NEXT,
                        SETUP_NOT_NOW,
                        SETUP_FOCUS,
                        SETUP_BACK,
                    ]
                    .iter()
                    .any(|id| focus.0 == *id)
            });
            (
                focus_model.revision(),
                focused.is_some_and(|focus| focus_model.shows_ring(focus)),
            )
        };
        let SetupFlow::Choose(chooser) = &mut self.setup else {
            return Task::none();
        };
        if self.setup_reduced {
            if chooser.rotation_started.is_some() {
                Self::settle_setup_turn(chooser, now);
            }
            return self.finish_setup_turn(now, ctx);
        }
        if count < 2 || chooser.focus.is_some() {
            return self.finish_setup_turn(now, ctx);
        }
        // A completed turn is committed before hover or keyboard focus parks
        // the chooser, so every visible projection keeps naming its front deck.
        Self::settle_completed_setup_turn(chooser, now);
        let keyboard_paused =
            keyboard_paused && chooser.pointer_resume_focus_revision != Some(focus_revision);
        if chooser.hovered || keyboard_paused {
            chooser.rest_since = now
                .checked_sub(SETUP_DWELL.saturating_sub(SETUP_RESUME))
                .unwrap_or(now);
            return Task::none();
        }
        if chooser.rotation_started.is_none()
            && now.saturating_duration_since(chooser.rest_since) >= SETUP_DWELL
            && now.saturating_duration_since(chooser.entry_started) >= SETUP_DWELL
        {
            chooser.target_index = (chooser.index + 1) % count;
            chooser.position_from = chooser.position_target;
            chooser.position_target += 1.0;
            chooser.rotation_duration = SETUP_ROTATION;
            chooser.rotation_started = Some((now, SetupRotationSource::Automatic));
        }
        Task::none()
    }

    pub(in crate::screens::control_desk) fn next_setup_deck(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        self.prepare_setup_entry(ctx);
        let ready = match &self.setup {
            SetupFlow::Ready { device, .. } => Some(device.clone()), // clone: filtering owns the completed device identifier.
            _ => None,
        };
        let mut waiting = Self::waiting_devices(ctx);
        if let Some(ready) = ready {
            waiting.retain(|device| device != &ready);
        }
        if waiting.is_empty() {
            self.setup = SetupFlow::Inactive;
            self.restore_workbench_selection(ctx);
            return self.sync(ctx);
        }
        self.setup = SetupFlow::Choose(SetupChooser {
            index: 0,
            target_index: 0,
            order: waiting.clone(), // clone: chooser order and setup selection each own the waiting set.
            position_from: 0.0,
            position_target: 0.0,
            rest_since: ctx.now(),
            entry_started: ctx.now(),
            rotation_started: None,
            rotation_duration: SETUP_ROTATION,
            hovered: false,
            pointer_resume_focus_revision: None,
            token: None,
            token_observed: false,
            focus: None,
        });
        self.focus_and_arm_setup_devices(waiting, ctx)
    }

    pub(in crate::screens::control_desk) fn focus_and_arm_setup_devices(
        &mut self,
        waiting: Vec<DeviceId>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        // A deck already chosen while the ring opened is not
        // re-armed: Configure follows once its turn, if any, has ended.
        if matches!(&self.setup, SetupFlow::Choose(chooser) if chooser.focus.is_some()) {
            return self.finish_setup_turn(self.now, ctx);
        }
        ctx.focus_control(FocusId(SETUP_FOCUS.to_owned()));
        self.arm_setup_devices(waiting, ctx)
    }

    pub(in crate::screens::control_desk) fn setup_profile_name(
        device: &DeviceId,
        profile: Option<&Id>,
        link: &DeckLinkState,
    ) -> String {
        let view = link.model().authoring.get(device);
        // A restore names the restored collection's live profile,
        // or its first.
        let profile = profile.or_else(|| {
            let collection = view?.collection.as_ref()?.parts();
            collection
                .live_profile_id
                .as_ref()
                .or_else(|| collection.profile_order.as_slice().first())
        });
        profile
            .and_then(|profile| view?.profile(profile))
            .map_or("Default", |profile| profile.parts().name.as_str())
            .to_owned()
    }

    pub(in crate::screens::control_desk) fn setup_wash_for(
        &self,
        device: &DeviceId,
    ) -> Option<WashSlot> {
        self.setup_washes.get(device).copied()
    }

    pub(in crate::screens::control_desk) fn waiting_devices(
        ctx: &mut RootCtx<'_>,
    ) -> Vec<DeviceId> {
        let mut waiting = ctx
            .deck()
            .model()
            .devices
            .iter()
            .filter(|device| {
                let parts = device.parts();
                is_waiting(parts)
            })
            // clone: chooser state owns identifiers independently of the model snapshot.
            .map(|device| device.parts().device_id.clone())
            .collect::<Vec<_>>();
        waiting.sort_by(|left, right| {
            let model = ctx.deck().model();
            let serial = |id: &DeviceId| {
                model
                    .devices
                    .iter()
                    .find(|device| device.parts().device_id == *id)
                    .map(|device| device.parts().serial.as_str())
                    .unwrap_or_default()
            };
            serial(left).cmp(serial(right))
        });
        waiting
    }

    pub(in crate::screens::control_desk) fn arm_setup_devices(
        &mut self,
        devices: Vec<DeviceId>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.setup_arm.in_flight {
            self.setup_arm.rearm = true;
            return Task::none();
        }
        let (Some(handle), Ok(device_ids)) = (
            ctx.deck().handle().cloned(),
            myxstream_ipc::types::UniqueVec::new(devices),
        ) else {
            return Task::none();
        };
        // The new set replaces any held one at deckd: a reply that fails
        // must leave no token behind, so the next synchronisation re-arms.
        if let SetupFlow::Choose(chooser) = &mut self.setup {
            chooser.token = None;
            chooser.token_observed = false;
        }
        self.setup_arm.in_flight = true;
        Task::perform(
            handle.call::<device::ArmIdentifySet>(device::ArmIdentifySetParams {
                device_ids,
                seconds: None,
            }),
            |result| Message::SetupArmed(Box::new(result)),
        )
    }

    pub(in crate::screens::control_desk) fn cancel_setup_identify(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let token = match &mut self.setup {
            SetupFlow::Choose(chooser) => chooser.token.take(),
            _ => None,
        };
        token.map_or_else(Task::none, |token| Self::cancel_identify_token(token, ctx))
    }

    /// `deck.device.cancelIdentifySet` for `token`; deckd idles only the
    /// members still holding it.
    pub(in crate::screens::control_desk) fn cancel_identify_token(
        token: myxstream_ipc::dto::deck::values::IdentifyToken,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::none();
        };
        Task::perform(
            handle.call::<device::CancelIdentifySet>(device::CancelIdentifySetParams { token }),
            |_| Message::ModelChanged,
        )
    }

    /// A captured control (`turn`) first turns the ring to its
    /// deck; **Set up this deck** returns an in-flight turn to its
    /// landed front deck before starting the transition.
    pub(in crate::screens::control_desk) fn begin_setup_focus(
        &mut self,
        device: DeviceId,
        key: usize,
        turn: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let waiting = Self::waiting_devices(ctx);
        let mut spin = false;
        let SetupFlow::Choose(chooser) = &mut self.setup else {
            return self.enter_setup_configure(device, ctx);
        };
        {
            // A second capture or activation while the ring turns to
            // the first one is ignored.
            if chooser.focus.is_some() {
                return Task::none();
            }
            if let Some(index) = waiting.iter().position(|candidate| candidate == &device) {
                let position = Self::setup_carousel_position(chooser, ctx.now());
                chooser.target_index = index;
                let count = f32::from(u16::try_from(waiting.len()).unwrap_or(u16::MAX));
                if !turn && chooser.rotation_started.is_some() {
                    let direction = chooser.position_target - chooser.position_from;
                    let landed = f32::from(u16::try_from(index).unwrap_or(u16::MAX));
                    let target = if direction >= 0.0 {
                        position - (position - landed).rem_euclid(count)
                    } else {
                        position + (landed - position).rem_euclid(count)
                    };
                    chooser.position_from = position;
                    chooser.position_target = target;
                    chooser.rotation_duration =
                        SETUP_ROTATION.mul_f32((position - target).abs().min(1.0));
                } else {
                    let current = chooser.position_target.rem_euclid(count);
                    let mut delta = f32::from(u16::try_from(index).unwrap_or(u16::MAX)) - current;
                    if delta > count * 0.5 {
                        delta -= count;
                    } else if delta < -count * 0.5 {
                        delta += count;
                    }
                    chooser.position_from = position;
                    chooser.position_target += delta;
                    chooser.rotation_duration = SETUP_ROTATION;
                }
                // A chooser still opening also defers Configure.
                spin = self.setup_transition.is_some()
                    || (!self.setup_reduced
                        && (chooser.position_target - chooser.position_from).abs() > f32::EPSILON);
                if self.setup_reduced {
                    chooser.index = chooser.target_index;
                    chooser.position_from = chooser.position_target;
                }
            }
            // clone: focus animation and configuration each own the selected identifier.
            chooser.focus = Some((device.clone(), ctx.now(), key));
            chooser.rotation_started =
                (!self.setup_reduced && spin).then_some((ctx.now(), SetupRotationSource::User));
        }
        let cancel = self.cancel_setup_identify(ctx);
        if spin {
            // The press chose the deck; the ring turns
            // to it first, with the ripple on its key, and `tick_setup`
            // enters Configure from the front slot when the turn or scaled
            // return glide ends (at most 900 ms).
            ctx.show_device(Some(device));
            return cancel;
        }
        Task::batch([cancel, self.enter_focused_setup(ctx)])
    }

    /// Configure opens once the turn to a pressed deck ends.
    pub(in crate::screens::control_desk) fn finish_setup_turn(
        &mut self,
        now: Instant,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let turned = if let SetupFlow::Choose(chooser) = &mut self.setup {
            let turned = chooser.focus.is_some()
                && chooser.rotation_started.is_none_or(|(started, _)| {
                    now.saturating_duration_since(started) >= chooser.rotation_duration
                });
            if turned {
                Self::settle_setup_turn(chooser, now);
            }
            turned
        } else {
            false
        };
        if turned && self.setup_transition.is_none() {
            return self.enter_focused_setup(ctx);
        }
        Task::none()
    }

    /// Runs the choose → configure transition for the chooser's focused
    /// deck from the front slot.
    pub(in crate::screens::control_desk) fn enter_focused_setup(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let SetupFlow::Choose(chooser) = &self.setup else {
            return Task::none();
        };
        let Some((device, _, _)) = &chooser.focus else {
            return Task::none();
        };
        let device = device.clone(); // clone: Configure owns the focused identifier.
        // clone: the entry transition owns the chooser keyframe model.
        let origin = chooser.clone();
        let configure = self.enter_setup_configure(device, ctx);
        self.setup_transition = Some(SetupTransition {
            route: SetupTransitionRoute::Enter { chooser: origin },
            started: ctx.now(),
        });
        configure
    }

    pub(in crate::screens::control_desk) fn enter_setup_configure(
        &mut self,
        device: DeviceId,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        self.prepare_setup_entry(ctx);
        ctx.show_device(Some(device.clone())); // clone: shown-device state and setup configuration share the identifier.
        let deck_model = ctx.deck().model();
        let display_name = deck_model
            .devices
            .iter()
            .find(|candidate| candidate.parts().device_id == device)
            .map_or_else(|| "Stream Deck".to_owned(), deck_display_name);
        // The cached rows until `control.list` answers: outputs, then
        // inputs; routed mixes arrive with the reply.
        let audio = ctx.audio().model();
        let outputs = audio.mixes.iter().enumerate().filter_map(|(index, mix)| {
            let id = TargetId::new(mix.id.as_str().to_owned()).ok()?;
            Some(SetupTarget {
                name: mix.name.as_str().to_owned(),
                value: ControlTargetInput(
                    myxstream_ipc::dto::audio::target::ControlTarget::Output { mix_id: id },
                ),
                selected: index == 0,
            })
        });
        let inputs = audio.channels.iter().filter_map(|channel| {
            let id = TargetId::new(channel.id.as_str().to_owned()).ok()?;
            Some(SetupTarget {
                name: channel.name.as_str().to_owned(),
                value: ControlTargetInput(
                    myxstream_ipc::dto::audio::target::ControlTarget::Input { channel_id: id },
                ),
                selected: false,
            })
        });
        let targets: Vec<SetupTarget> = outputs.chain(inputs).collect();
        let preview_target_count = targets.iter().filter(|target| target.selected).count();
        self.setup = SetupFlow::Configure(SetupConfigure {
            device,
            display_name,
            choice: SetupChoice::Audio,
            targets,
            preview_target_count,
            loading_targets: ctx.audio().handle().is_some(),
            targets_arrived_at: None,
            restore_error: None,
            restore_request: None,
            restore_confirmation: None,
        });
        ctx.focus_control(FocusId(SETUP_PRIMARY.to_owned()));
        let preview = self.send_setup_preview(ctx);
        let Some(handle) = ctx.audio().handle().cloned() else {
            return preview;
        };
        Task::batch([
            preview,
            Task::perform(
                handle.call::<myxstream_ipc::dto::audio::control::List>(NoParams {}),
                |result| Message::SetupControls(Box::new(result)),
            ),
        ])
    }

    fn setup_preview_wash(
        &self,
        ctx: &mut RootCtx<'_>,
        device_id: &DeviceId,
    ) -> myxstream_ipc::types::HexColor {
        let wash_slot = self
            .setup_wash_for(device_id)
            .or_else(|| {
                ctx.deck()
                    .model()
                    .device(device_id)
                    .and_then(|device| device.parts().wash_slot)
            })
            .map_or(0, |slot| u8::try_from(slot.get()).unwrap_or_default());
        let status = ctx.deck().model().status.clone(); // clone: releases the model borrow before reading the skin.
        myxstream_ipc::types::HexColor::from_skin(
            crate::screens::control_desk::carousel::deck_wash_colour(
                status.as_ref(),
                ctx.skin(),
                wash_slot,
            ),
        )
    }

    pub(in crate::screens::control_desk) fn send_setup_preview(
        &self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if matches!(
            self.setup_transition,
            Some(SetupTransition {
                route: SetupTransitionRoute::Back { .. },
                ..
            })
        ) {
            return Task::none();
        }
        let SetupFlow::Configure(configure) = &self.setup else {
            return Task::none();
        };
        let device_id = configure.device.clone(); // clone: the asynchronous preview task owns the id.
        let Some((key_count, dial_count, touch_strip, visual)) =
            ctx.deck().model().devices.iter().find_map(|device| {
                (device.parts().device_id == device_id).then(|| {
                    (
                        usize::try_from(device.parts().capabilities.key_count.get()).unwrap_or(0),
                        usize::try_from(device.parts().capabilities.dial_count.get()).unwrap_or(0),
                        device.parts().capabilities.touch_strip,
                        device.parts().capabilities.visual,
                    )
                })
            })
        else {
            return Task::none();
        };
        if !visual {
            return Task::none();
        }
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::none();
        };
        // One colour, the deck's wash, for everything lit; Import and
        // Restore light nothing, as the hero shows every key unlit.
        let wash = self.setup_preview_wash(ctx, &device_id);
        let selected_targets = configure
            .targets
            .iter()
            .filter(|target| target.selected)
            .count();
        let audio_plan = AuthoringGeometry {
            keys: key_count,
            dials: dial_count,
        }
        .audio_starter_plan(selected_targets);
        let (shown_keys, shown_dials) = match (configure.choice, audio_plan) {
            (SetupChoice::Audio, Some(plan)) => (plan.keys, plan.dials),
            _ => (0, 0),
        };
        let rows = (0..shown_keys)
            .filter_map(|index| {
                Some(device::SetupPreviewKey {
                    index: myxstream_ipc::types::Int::new(i64::try_from(index).ok()?)?,
                    rgb: wash,
                })
            })
            .collect();
        let Ok(keys) = myxstream_ipc::types::UniqueVec::new(rows) else {
            return Task::none();
        };
        // Each assigned dial's segment in the wash, the rest dark.
        let strip = (touch_strip && shown_dials > 0)
            .then(|| {
                myxstream_ipc::types::UniqueVec::new(
                    (0..shown_dials.min(dial_count))
                        .filter_map(|index| {
                            Some(device::SetupPreviewSegment {
                                index: myxstream_ipc::types::Int::new(i64::try_from(index).ok()?)?,
                                rgb: wash,
                            })
                        })
                        .collect(),
                )
                .ok()
            })
            .flatten();
        // The Neo window carries the wash while keys are lit; deckd
        // ignores it on a deck without a window.
        let window = if shown_keys > 0 {
            myxstream_ipc::types::Patch::Set(wash)
        } else {
            myxstream_ipc::types::Patch::Absent
        };
        Task::perform(
            handle.call::<device::SetupPreviewSet>(device::SetupPreviewSetParams {
                device_id,
                keys,
                strip,
                window,
            }),
            |_| Message::ModelChanged,
        )
    }

    pub(in crate::screens::control_desk) fn clear_setup_preview(
        device_id: DeviceId,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::none();
        };
        Task::perform(
            handle.call::<device::SetupPreviewClear>(device::DeviceParams { device_id }),
            |_| Message::ModelChanged,
        )
    }

    pub(in crate::screens::control_desk) fn back_from_setup(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if let SetupFlow::Error(progress) = &self.setup {
            if progress.completed >= 2
                || ctx.deck().model().devices.iter().any(|device| {
                    device.parts().device_id == progress.device && device.parts().prepared
                })
            {
                return Task::none();
            }
            let configure = SetupConfigure {
                device: progress.device.clone(), // clone: Configure resumes with the failed operation's device identity.
                display_name: progress.display_name.clone(), // clone: Configure owns display copy retained by Error.
                choice: progress.choice,
                targets: progress.targets.clone(), // clone: Back restores the failed operation's selected targets.
                preview_target_count: progress
                    .targets
                    .iter()
                    .filter(|target| target.selected)
                    .count(),
                loading_targets: false,
                targets_arrived_at: None,
                restore_error: None,
                restore_request: None,
                restore_confirmation: None,
            };
            self.setup = SetupFlow::Configure(configure);
            ctx.focus_control(FocusId(SETUP_PRIMARY.to_owned()));
            self.setup_transition = Some(SetupTransition {
                route: SetupTransitionRoute::Column,
                started: ctx.now(),
            });
            return self.send_setup_preview(ctx);
        }
        let SetupFlow::Configure(configure) = &self.setup else {
            return Task::none();
        };
        let selected = configure.device.clone(); // clone: preview clear and chooser each own the selected id.
        let order = Self::waiting_devices(ctx);
        let index = order
            .iter()
            .position(|device| device == &selected)
            .unwrap_or_default();
        let position = f32::from(u16::try_from(index).unwrap_or(u16::MAX));
        let chooser = SetupChooser {
            index,
            target_index: index,
            order,
            position_from: position,
            position_target: position,
            rest_since: ctx.now(),
            entry_started: ctx.now(),
            rotation_started: None,
            rotation_duration: SETUP_ROTATION,
            hovered: false,
            pointer_resume_focus_revision: None,
            token: None,
            token_observed: false,
            focus: None,
        };
        self.setup_transition = Some(SetupTransition {
            route: SetupTransitionRoute::Back { chooser },
            started: ctx.now(),
        });
        ctx.focus().clear();
        Self::clear_setup_preview(selected, ctx)
    }

    pub(in crate::screens::control_desk) fn start_setup(
        &mut self,
        path: Option<ClientPath>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let SetupFlow::Configure(configure) = &self.setup else {
            return Task::none();
        };
        let mut progress = SetupProgress {
            device: configure.device.clone(), // clone: progress state owns the configured device identifier.
            display_name: configure.display_name.clone(), // clone: progress keeps its label after Configure is replaced.
            choice: configure.choice,
            completed: usize::from(path.is_none()),
            failed: None,
            error: String::new(),
            targets: configure
                .targets
                .iter()
                .filter(|target| target.selected)
                .cloned()
                .collect(),
            path,
            digest: None,
            profile: None,
            discarded_starter: None,
            restore_status: None,
            activation_confirmed_at: None,
            live_since: None,
            frames_before_activation: ctx
                .deck()
                .model()
                .faces
                .get(&configure.device)
                .map(|frames| (frames.revision, frames.generation)),
        };
        self.prepare_setup_entry(ctx);
        self.setup_transition = Some(SetupTransition {
            route: SetupTransitionRoute::Column,
            started: ctx.now(),
        });
        self.cover = Cover::SettingUp;
        if progress.choice == SetupChoice::Import {
            self.setup = SetupFlow::Progress(progress.clone()); // clone: import inspection borrows a separately owned progress snapshot.
            return Self::inspect_setup_import(&progress, ctx);
        }
        progress.completed = 1;
        self.setup = SetupFlow::Progress(progress);
        self.run_setup_operation(SetupOperation::Initialize, ctx)
    }

    /// A compatible backup was inspected on
    /// Configure; Progress shows Inspect done, then restores it.
    pub(in crate::screens::control_desk) fn start_restore(
        &mut self,
        path: ClientPath,
        digest: Digest,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let SetupFlow::Configure(configure) = &self.setup else {
            return Task::none();
        };
        let progress = SetupProgress {
            device: configure.device.clone(), // clone: progress state owns the configured device identifier.
            display_name: configure.display_name.clone(), // clone: progress keeps its label after Configure is replaced.
            choice: SetupChoice::Restore,
            completed: 1,
            failed: None,
            error: String::new(),
            targets: Vec::new(),
            path: Some(path),
            digest: Some(digest),
            profile: None,
            discarded_starter: None,
            restore_status: None,
            activation_confirmed_at: None,
            live_since: None,
            frames_before_activation: ctx
                .deck()
                .model()
                .faces
                .get(&configure.device)
                .map(|frames| (frames.revision, frames.generation)),
        };
        self.prepare_setup_entry(ctx);
        self.setup_transition = Some(SetupTransition {
            route: SetupTransitionRoute::Column,
            started: ctx.now(),
        });
        self.cover = Cover::SettingUp;
        self.setup = SetupFlow::Progress(progress);
        self.run_setup_operation(SetupOperation::Restore, ctx)
    }

    pub(in crate::screens::control_desk) fn inspect_setup_import(
        progress: &SetupProgress,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        // clone: the long-running inspect request owns its client path.
        let (Some(path), Some(handle)) = (progress.path.clone(), ctx.deck().handle().cloned())
        else {
            return Task::none();
        };
        let pace = ctx.now() + Duration::from_millis(350);
        Task::perform(
            async move {
                let result = handle
                    .call_long::<backup::InspectProfile>(PathParams { path })
                    .await;
                if result.is_ok() {
                    tokio::time::sleep_until(pace.into()).await;
                }
                result
            },
            |result| Message::SetupInspected(Box::new(result)),
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive dispatcher keeps every truthful set-up RPC step adjacent"
    )]
    pub(in crate::screens::control_desk) fn run_setup_operation(
        &mut self,
        operation: SetupOperation,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let progress = match &self.setup {
            // clone: the asynchronous operation owns a stable progress snapshot.
            SetupFlow::Progress(progress) | SetupFlow::Error(progress) => progress.clone(),
            _ => return Task::none(),
        };
        let (Some(revision), Some(handle)) = (
            ctx.deck().model().catalog_revision,
            ctx.deck().handle().cloned(),
        ) else {
            return Task::none();
        };
        let generation = handle.generation();
        let pace = ctx.now() + Duration::from_millis(350);
        match operation {
            SetupOperation::Inspect => Self::inspect_setup_import(&progress, ctx),
            SetupOperation::Initialize => Task::perform(
                async move {
                    let result = handle
                        .call::<authoring::Initialize>(DeviceRevisionParams {
                            device_id: progress.device,
                            expected_revision: revision,
                        })
                        .await;
                    if result.is_ok() {
                        tokio::time::sleep_until(pace.into()).await;
                    }
                    result
                },
                move |result| Message::SetupAuthoring(generation, operation, Box::new(result)),
            ),
            SetupOperation::Create if progress.choice == SetupChoice::Blank => {
                let Ok(name) = Name::new("Default".to_owned()) else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        let result = handle
                            .call::<profile::Create>(profile::CreateParams {
                                device_id: progress.device,
                                expected_revision: revision,
                                name,
                                activate: Some(true),
                            })
                            .await;
                        if result.is_ok() {
                            tokio::time::sleep_until(pace.into()).await;
                        }
                        result
                    },
                    move |result| Message::SetupAuthoring(generation, operation, Box::new(result)),
                )
            }
            SetupOperation::Create if progress.choice == SetupChoice::Audio => {
                let (Ok(name), Some(step)) = (Name::new("Default".to_owned()), StarterStep::new(5))
                else {
                    return self.setup_failed(operation, "No audio output is available.", ctx);
                };
                let starter_targets = progress
                    .targets
                    .into_iter()
                    .map(|target| StarterTarget {
                        name: Name::new(target.name).unwrap_or(name.clone()), // clone: each invalid target receives the fallback name.
                        target: target.value,
                    })
                    .collect();
                let Ok(targets) = StarterTargets::new(starter_targets) else {
                    return self.setup_failed(operation, "The audio target is not usable.", ctx);
                };
                Task::perform(
                    async move {
                        let result = handle
                            .call::<profile::CreateAudioStarter>(AudioStarterParams {
                                device_id: progress.device,
                                expected_revision: revision,
                                name,
                                targets,
                                step,
                            })
                            .await;
                        if result.is_ok() {
                            tokio::time::sleep_until(pace.into()).await;
                        }
                        result
                    },
                    move |result| Message::SetupAuthoring(generation, operation, Box::new(result)),
                )
            }
            SetupOperation::Import => {
                let (Some(path), Some(expected_archive_sha256)) = (progress.path, progress.digest)
                else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        let result = handle
                            .call_long::<backup::ImportProfile>(backup::ImportProfileParams {
                                device_id: progress.device,
                                expected_revision: revision,
                                path,
                                expected_archive_sha256: Some(expected_archive_sha256),
                            })
                            .await;
                        if result.is_ok() {
                            tokio::time::sleep_until(pace.into()).await;
                        }
                        result
                    },
                    move |result| Message::SetupAuthoring(generation, operation, Box::new(result)),
                )
            }
            SetupOperation::Publish => self.publish_setup_starter(revision, ctx),
            SetupOperation::RestoreStarter => {
                let Some(head) = ctx
                    .deck()
                    .model()
                    .head(&progress.device)
                    .filter(|head| !progress.starter_changed(Some(head)))
                else {
                    return self.setup_failed(operation, STARTER_CHANGED, ctx);
                };
                let Some(profile_id) = progress.profile else {
                    return Task::none();
                };
                Task::perform(
                    handle.call::<authoring::Edit>(authoring::EditParams {
                        device_id: progress.device,
                        expected_revision: head.catalog_revision,
                        op: EditOp::DraftUndo(DraftProfile { profile_id }),
                    }),
                    move |result| Message::SetupAuthoring(generation, operation, Box::new(result)),
                )
            }
            SetupOperation::Activate => {
                let Some(profile_id) = progress.profile else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        let result = handle
                            .call::<profile::Activate>(profile::ActivateParams {
                                device_id: progress.device,
                                profile_id,
                                page_id: None,
                                expected_revision: None,
                            })
                            .await;
                        if result.is_ok() {
                            tokio::time::sleep_until(pace.into()).await;
                        }
                        result
                    },
                    move |result| Message::SetupAuthoring(generation, operation, Box::new(result)),
                )
            }
            SetupOperation::Restore => {
                let (Some(path), Some(expected_archive_sha256)) = (progress.path, progress.digest)
                else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        let result = handle
                            .call_long::<backup::RestoreDevice>(backup::RestoreDeviceParams {
                                device_id: progress.device,
                                path,
                                expected_revision: revision,
                                expected_archive_sha256,
                                confirm: true,
                            })
                            .await;
                        if result.is_ok() {
                            tokio::time::sleep_until(pace.into()).await;
                        }
                        result
                    },
                    |result| Message::SetupRestored(Box::new(result)),
                )
            }
            SetupOperation::Create => Task::none(),
        }
    }

    fn publish_setup_starter(
        &self,
        expected_revision: Revision,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let SetupFlow::Progress(progress) = &self.setup else {
            return Task::none();
        };
        let (Some(profile_id), Some(handle)) =
            (progress.profile.as_ref(), ctx.deck().handle().cloned())
        else {
            return Task::none();
        };
        let generation = handle.generation();
        let pace = ctx.now() + Duration::from_millis(350);
        // clone: both RPCs and the failure reply retain the starter's device identity.
        let device = progress.device.clone();
        let profile_id = profile_id.clone(); // clone: both RPCs target the starter profile.
        Task::future(async move {
            match handle
                .call::<authoring::Publish>(authoring::PublishParams {
                    device_id: device.clone(), // clone: a failure still needs the device for draft cleanup.
                    expected_revision,
                    profile_id: profile_id.clone(), // clone: cleanup targets this same profile.
                    activate: Some(true),
                })
                .await
            {
                Ok(result) => {
                    tokio::time::sleep_until(pace.into()).await;
                    Message::SetupAuthoring(
                        generation,
                        SetupOperation::Publish,
                        Box::new(Ok(result)),
                    )
                }
                Err(error) => {
                    let discard = handle
                        .call::<authoring::Edit>(authoring::EditParams {
                            device_id: device.clone(), // clone: the app also scopes the failure to this device.
                            // A newer revision could contain another client's edit.
                            expected_revision,
                            op: EditOp::DraftDiscard(DraftProfile { profile_id }),
                        })
                        .await;
                    Message::SetupPublishFailed {
                        generation,
                        device,
                        error: deck_error_text(&error),
                        discard: Box::new(discard),
                    }
                }
            }
        })
    }

    pub(in crate::screens::control_desk) fn setup_publish_failed(
        &mut self,
        generation: Generation,
        device: &DeviceId,
        error: String,
        discard: Result<AuthoringResult, ClientError>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if ctx.deck().model().generation != Some(generation) {
            return Task::none();
        }
        let SetupFlow::Progress(progress) = &mut self.setup else {
            return Task::none();
        };
        if &progress.device != device {
            return Task::none();
        }
        if let Ok(result) = discard {
            if result.changed {
                progress.discarded_starter = result
                    .head
                    .profiles
                    .as_slice()
                    .iter()
                    .find(|profile| Some(&profile.id) == progress.profile.as_ref())
                    .map(|profile| profile.digest.clone()); // clone: retry retains the head identity after the reply is merged.
            }
            ctx.deck()
                .model_mut()
                .apply_authoring_result(generation, result);
        } else {
            tracing::warn!("Could not discard the set-up starter draft");
        }
        self.setup_failed(SetupOperation::Publish, error, ctx)
    }

    pub(in crate::screens::control_desk) fn setup_failed(
        &mut self,
        operation: SetupOperation,
        error: impl Into<String>,
        _ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let progress = match &self.setup {
            // clone: error state rebuilds from an owned progress snapshot.
            SetupFlow::Progress(progress) | SetupFlow::Error(progress) => progress.clone(),
            _ => return Task::none(),
        };
        self.setup_transition = Some(SetupTransition {
            route: SetupTransitionRoute::Column,
            started: self.now,
        });
        self.setup = SetupFlow::Error(SetupProgress {
            failed: Some(operation),
            error: error.into(),
            ..progress
        });
        Task::none()
    }

    pub(in crate::screens::control_desk) fn setup_authoring_result(
        &mut self,
        generation: Generation,
        operation: SetupOperation,
        result: Result<AuthoringResult, ClientError>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if ctx.deck().model().generation != Some(generation) {
            return Task::none();
        }
        let result = match result {
            Ok(result) => result,
            Err(error) => return self.setup_failed(operation, deck_error_text(&error), ctx),
        };
        // clone: setup retains the created profile after the model consumes the result.
        let created = result.created.profile_id.clone();
        let revision = result.head.catalog_revision;
        let changed = result.changed;
        let _changed = ctx
            .deck()
            .model_mut()
            .apply_authoring_result(generation, result);
        if matches!(operation, SetupOperation::Create | SetupOperation::Import) && created.is_none()
        {
            return self.setup_failed(
                operation,
                "The control service did not return the new profile.",
                ctx,
            );
        }
        if operation == SetupOperation::RestoreStarter && !changed {
            return self.setup_failed(operation, STARTER_CHANGED, ctx);
        }
        let (next, ready) = {
            let SetupFlow::Progress(progress) = &mut self.setup else {
                return Task::none();
            };
            progress.error.clear();
            progress.failed = None;
            if created.is_some() {
                progress.profile = created;
            }
            match operation {
                // A restore's reply is `SetupRestored`, never an authoring result.
                SetupOperation::Inspect | SetupOperation::Restore => (None, None),
                SetupOperation::Initialize => {
                    progress.complete(2, ctx.now());
                    (
                        Some(if progress.choice == SetupChoice::Import {
                            SetupOperation::Import
                        } else {
                            SetupOperation::Create
                        }),
                        None,
                    )
                }
                SetupOperation::Create => {
                    progress.complete(3, ctx.now());
                    if progress.choice == SetupChoice::Blank {
                        progress.complete(4, ctx.now());
                        (None, Some(progress.device.clone())) // clone: ready state owns the completed device identifier.
                    } else {
                        (Some(SetupOperation::Publish), None)
                    }
                }
                SetupOperation::Import => {
                    progress.complete(3, ctx.now());
                    (Some(SetupOperation::Activate), None)
                }
                SetupOperation::RestoreStarter => {
                    progress.discarded_starter = None;
                    (Some(SetupOperation::Publish), None)
                }
                SetupOperation::Publish | SetupOperation::Activate => {
                    progress.complete(4, ctx.now());
                    (None, Some(progress.device.clone())) // clone: ready state owns the completed device identifier.
                }
            }
        };
        if let Some(device) = ready {
            self.confirm_setup_activation(device, ctx)
        } else if next == Some(SetupOperation::Publish) {
            self.publish_setup_starter(revision, ctx)
        } else {
            next.map_or_else(Task::none, |operation| {
                self.run_setup_operation(operation, ctx)
            })
        }
    }

    /// The set-up's last step succeeded: Ready follows the first fresh
    /// live composition, or the 2 s fallback.
    pub(in crate::screens::control_desk) fn confirm_setup_activation(
        &mut self,
        device: DeviceId,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if let SetupFlow::Progress(progress) = &mut self.setup {
            progress.activation_confirmed_at = Some(ctx.now());
        }
        // Activation can keep the same shown device. `show_device` is
        // deliberately idempotent, so explicitly refresh the live feed
        // instead of waiting for a later realtime notification.
        if let Some(handle) = ctx.deck().handle() {
            let _queued = handle.reload(DeckRead::Frames);
        }
        let live = ctx.deck().model().faces.get(&device).is_some_and(|frames| {
            matches!(&self.setup, SetupFlow::Progress(progress) if progress.activated_by(frames))
        });
        if live {
            self.setup_transition = Some(SetupTransition {
                route: SetupTransitionRoute::Column,
                started: ctx.now(),
            });
            let (display_name, profile, live_since, restore_status) = match &self.setup {
                SetupFlow::Progress(progress) => (
                    progress.display_name.clone(), // clone: Ready outlives the replaced Progress state.
                    progress.profile.as_ref(),
                    progress.live_since,
                    progress.restore_status.clone(), // clone: Ready owns the restore status after Progress is replaced.
                ),
                _ => ("Stream Deck".to_owned(), None, None, None),
            };
            let profile_name = Self::setup_profile_name(&device, profile, ctx.deck());
            self.setup = SetupFlow::Ready {
                device,
                display_name,
                profile_name,
                restore_status,
                live_since,
            };
            ctx.focus_control(FocusId(SETUP_OPEN.to_owned()));
        } else {
            ctx.schedule_control(ctx.now() + Duration::from_secs(2), ControlTimer::SetupReady);
        }
        Task::none()
    }
}
