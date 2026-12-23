//! Reconcile the Control Desk with the current device and authoring model.

use super::super::{
    ActionTab, Arc, BTreeMap, CANVAS_FOCUS, Carousel, ControlDesk, ControlTimer, Cover, DeviceId,
    Duration, FocusId, FrameSource, Id, Message, Page, PageSlot, PaletteChoice, Patch, RootCtx,
    SETUP_OPEN, SETUP_ROTATION, Screen, SetupChooser, SetupFlow, SetupTransition,
    SetupTransitionRoute, SetupWashClock, SlotKind, Task, ThemeFrameHold, ThemeFrameStatus,
    carousel_palette_identity, changed_slots, deck_has_infobar, device, identify_ripple_key,
    is_waiting, page_display_name, palette_live_page, shown_palette_choice,
    supersede_palette_pages, with_new_page_slot,
};

impl ControlDesk {
    #[expect(
        clippy::too_many_lines,
        reason = "one borrowed deck projection atomically synchronises cover, carousel and canvas"
    )]
    pub(in crate::screens::control_desk) fn sync(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let preserve_pin = std::mem::take(&mut self.preserve_pin_on_sync);
        self.now = ctx.now();
        let now = self.now;
        Self::auto_select_device(ctx);
        let shown = ctx.deck().shown().cloned(); // clone: hold validation outlives the link borrow.
        let palette_choice = shown_palette_choice(ctx.deck());
        if self
            .deck_switch
            .as_ref()
            .is_some_and(|switch| shown.as_ref() != Some(&switch.target))
        {
            self.deck_switch = None;
            ctx.cancel_control(ControlTimer::DeckSwitch);
        }
        if self.theme_frame_hold.as_ref().is_some_and(|hold| {
            shown.as_ref() != Some(&hold.device) || palette_choice != PaletteChoice::Themed
        }) {
            self.theme_frame_hold = None;
            ctx.cancel_control(ControlTimer::ThemeFrame);
        }
        let theme_status = if palette_choice == PaletteChoice::Themed {
            shown.as_ref().zip(
                ctx.deck()
                    .model()
                    .status
                    .as_ref()
                    .map(|status| &status.parts().theme_digest),
            )
        } else {
            None
        };
        match theme_status {
            Some((device, digest)) => {
                let next = ThemeFrameStatus {
                    device: device.clone(), // clone: the status marker owns the device identity.
                    digest: digest.clone(), // clone: the status marker owns the observed digest.
                };
                if self.theme_frame_status.as_ref() != Some(&next) {
                    self.theme_frame_timed_out = None;
                    let skin_matches = self.theme_frame_skin.as_ref() == Some(&next);
                    let same_device = self
                        .theme_frame_status
                        .as_ref()
                        .is_some_and(|status| status.device == *device);
                    self.theme_frame_status = Some(next);
                    if same_device && !(skin_matches && self.theme_frame_hold.is_none()) {
                        let page = self.settled_page().to_owned();
                        if let Some(hold) = &mut self.theme_frame_hold {
                            if hold.expected != *digest {
                                hold.expected = digest.clone(); // clone: the hold owns its target digest.
                                hold.page = page;
                                hold.skin_ready = false;
                            }
                        } else {
                            let previous_raster = self.carousel_rasters.get(&page).cloned();
                            self.theme_frame_hold = Some(ThemeFrameHold {
                                device: device.clone(),   // clone: the hold owns the device identity.
                                expected: digest.clone(), // clone: the hold owns the target digest.
                                previous_skin: Arc::new(ctx.skin().clone()), // clone: the hold owns the prior palette.
                                page,
                                skin_ready: false,
                                table_waiting: false,
                                previous_raster,
                            });
                        }
                        ctx.schedule_control(
                            now + Duration::from_secs(1),
                            ControlTimer::ThemeFrame,
                        );
                    }
                }
            }
            None => self.theme_frame_status = None,
        }
        let page = self.settled_page().to_owned();
        let (live_theme, status_theme) = shown.as_ref().map_or((None, None), |device| {
            let model = ctx.deck().model();
            let live_theme = model
                .faces
                .get(device)
                .filter(|live| {
                    live.source == FrameSource::Page
                        && live
                            .page_id
                            .as_ref()
                            .is_some_and(|live_page| live_page.as_str() == page)
                })
                // clone: correlation owns the table identity beyond the link borrow.
                .map(|live| live.theme_digest.clone());
            let status_theme = model
                .status
                .as_ref()
                // clone: correlation owns the status identity beyond the link borrow.
                .map(|status| status.parts().theme_digest.clone());
            (live_theme, status_theme)
        });
        if palette_choice == PaletteChoice::Themed
            && let (Some(device), Some(live_theme)) = (shown.as_ref(), live_theme)
        {
            if let Some(hold) = &mut self.theme_frame_hold
                && hold.device == *device
                && hold.expected == live_theme
            {
                hold.table_waiting = true;
            } else if self.theme_frame_hold.is_none()
                && !self
                    .theme_frame_timed_out
                    .as_ref()
                    .is_some_and(|timed_out| {
                        timed_out.device == *device
                            && status_theme.as_ref() == Some(&timed_out.digest)
                    })
                && status_theme.is_some_and(|status_theme| status_theme != live_theme)
            {
                self.theme_frame_hold = Some(ThemeFrameHold {
                    // clone: the hold survives the borrowed shown-device projection.
                    device: device.clone(),
                    expected: live_theme,
                    // clone: held rendering retains the palette that is still visible.
                    previous_skin: Arc::new(ctx.skin().clone()),
                    // clone: the hold owns its page across asynchronous composition.
                    page: page.clone(),
                    skin_ready: false,
                    table_waiting: true,
                    previous_raster: self.carousel_rasters.get(&page).cloned(),
                });
                ctx.schedule_control(now + Duration::from_secs(1), ControlTimer::ThemeFrame);
            }
        }
        // An open Touch Strip picker's copy row
        // follows the model, as another client may set or clear the page's
        // background or pages while it is open.
        if self.touch_picker.is_some() {
            let enabled = Self::scope(ctx, self.carousel.state().settled.as_str())
                .is_some_and(|scope| self.touch_strip_copy(&scope, ctx).is_ok());
            if let Some(picker) = &mut self.touch_picker {
                picker.copy_enabled = enabled;
            }
        }
        self.delete_reason = Self::delete_refusal(ctx);
        let history_scope_matches = self.tray_move_out_history.as_ref().is_none_or(|history| {
            Self::scope(ctx, self.carousel.state().settled.as_str()).is_some_and(|scope| {
                history.device == scope.device
                    && history.profile == scope.profile
                    && history.page == scope.page
            })
        });
        if !history_scope_matches {
            self.tray_move_out_history = None;
            self.pending_tray_history = None;
        }
        let removal_scope_matches = self
            .container_removal_history
            .as_ref()
            .is_none_or(|history| {
                Self::scope(ctx, self.carousel.state().settled.as_str()).is_some_and(|scope| {
                    history.device == scope.device
                        && history.profile == scope.profile
                        && history.page == scope.page
                })
            });
        if !removal_scope_matches {
            self.container_removal_history = None;
            self.pending_removal_history = None;
        }
        let stage_page_changed = self.container_tray.as_ref().is_some_and(|stage| {
            Self::scope(ctx, self.carousel.state().settled.as_str())
                .is_none_or(|scope| scope.page != stage.page)
        });
        let stage_parent = self.container_tray.as_ref().map(|stage| stage.parent);
        let stage_parent_missing = !stage_page_changed
            && stage_parent.is_some_and(|parent| self.container_context(parent, ctx).is_none());
        if !stage_page_changed
            && !stage_parent_missing
            && let Some(control) =
                stage_parent.and_then(|parent| self.stored_control_at(parent, ctx))
        {
            self.container_control_snapshot = Some(Box::new(control));
        }
        if stage_page_changed || stage_parent_missing {
            self.pending_cross_move = None;
            self.pending_drop_refusal = None;
            self.close_container_tray(ctx);
        }
        self.rebuild_action_tree(ctx);
        self.rebuild_container_tray(ctx);
        // The editor follows the stage's selection by stored index after
        // every echo: a row that moved re-pins its new index, and no row
        // selected re-pins the parent itself. Where the open library is
        // using the shared sidebar, keep that allocation on model echoes.
        if let Some((parent, selected)) = self
            .container_tray
            .as_ref()
            .map(|stage| (stage.parent, stage.selected))
            && !self.release_editor_for_actions
        {
            match selected {
                Some(selected) => self.pin_container_child(selected, ctx),
                None => self.pin(parent, ctx),
            }
        }
        let motion = ctx.skin().motion();
        let reduced = motion.reduced;
        self.setup_reduced = reduced;
        let shown_device = ctx.deck().shown().cloned(); // clone: reset edge handling compares against the stable shown deck while the model is borrowed.
        let (automatic_setup_entry, hotplug_offer, connected_inventory) = {
            let model = ctx.deck().model();
            self.setup_reset_waiting.extend(
                model
                    .devices
                    .iter()
                    .filter(|device| {
                        let parts = device.parts();
                        !parts.prepared && self.setup_prepared_rows.contains(&parts.device_id)
                    })
                    .map(|device| device.parts().device_id.clone()), // clone: the pending edge survives until the head follows.
            );
            self.setup_reset_waiting.retain(|device| {
                model
                    .device(device)
                    .is_some_and(|state| !state.parts().prepared)
            });
            let reset_waiting = self.setup_reset_waiting.clone(); // clone: this synchronisation consumes a stable edge set while updating its history.
            for device in &reset_waiting {
                if shown_device.as_ref() == Some(device)
                    || self.settings_reset_device.as_ref() == Some(device)
                {
                    self.setup_offered.remove(device);
                } else {
                    // Only the deck whose workbench is visible may interrupt
                    // that workbench after a reset. Other reset decks remain
                    // available through the selector's waiting count.
                    self.setup_offered.insert(device.clone()); // clone: the session offer set owns reset identities independently of the model.
                }
            }
            self.setup_prepared_rows = model
                .devices
                .iter()
                .filter(|device| {
                    let parts = device.parts();
                    parts.connected && parts.prepared
                })
                .map(|device| device.parts().device_id.clone()) // clone: the next synchronisation compares the row edge by identity.
                .collect();
            if self.settings_reset_device.as_ref().is_some_and(|device| {
                reset_waiting.contains(device)
                    && model.head(device).is_some_and(|head| !head.prepared)
            }) {
                self.settings_reset_device = None;
            }
            let entering = matches!(self.setup, SetupFlow::Inactive)
                && model.devices.iter().any(|device| {
                    let parts = device.parts();
                    is_waiting(parts) && !self.setup_offered.contains(&parts.device_id)
                });
            let has_workbench = model.devices.iter().any(|device| {
                let parts = device.parts();
                parts.connected && parts.prepared && Self::setup_kind(device).is_some()
            });
            self.setup_reset_waiting.retain(|device| {
                !reset_waiting.contains(device)
                    || model.head(device).is_some_and(|head| head.prepared)
            });
            (
                entering,
                entering
                    && (has_workbench || !reset_waiting.is_empty())
                    && self.setup_inventory_seen,
                model.is_connected(),
            )
        };
        self.setup_inventory_seen |= connected_inventory;
        if automatic_setup_entry && !hotplug_offer {
            self.setup_origin_device = Self::prepared_shown_device(ctx.deck());
            self.prepare_setup_entry(ctx);
        }
        if hotplug_offer {
            self.setup_offer_deferred = true;
        }
        let link = ctx.deck();
        let model = link.model();
        if matches!(self.setup, SetupFlow::Inactive) && self.setup_transition.is_none() {
            self.setup_washes.clear();
        }
        // deckd's slot is stable only for one connected unconfigured
        // lifetime (`washEpoch`): a departed deck forgets its
        // latch, and a slot the snapshot carries always replaces the latch.
        // Only a connected deck whose row has dropped `washSlot` on prepare
        // keeps the latched value.
        self.setup_washes.retain(|id, _| {
            model
                .device(id)
                .is_some_and(|device| device.parts().connected)
        });
        for device in &model.devices {
            let parts = device.parts();
            if parts.connected
                && parts.supported
                && !parts.prepared
                && let Some(wash) = parts.wash_slot
            {
                self.setup_washes.insert(
                    parts.device_id.clone(), // clone: the set-up flow owns the identity-colour key after the snapshot changes.
                    wash,
                );
            }
        }
        let not_now_available = Self::setup_not_now_available(&model.devices);
        self.update_setup_not_now_visibility(not_now_available, now);
        if !model.is_connected() {
            self.setup = SetupFlow::Inactive;
            self.cover = Cover::DeckdUnavailable;
            self.slots = with_new_page_slot(&[]);
            self.pinned = None;
            return Task::none();
        }
        let mut waiting: Vec<DeviceId> = model
            .devices
            .iter()
            .filter(|device| {
                let parts = device.parts();
                is_waiting(parts)
            })
            // clone: waiting state owns identifiers independently of the model snapshot.
            .map(|device| device.parts().device_id.clone())
            .collect();
        waiting.sort_by(|left, right| {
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
        let active_setup = match &self.setup {
            SetupFlow::Configure(state) => Some((&state.device, state.display_name.as_str())),
            SetupFlow::Progress(state) | SetupFlow::Error(state) => {
                Some((&state.device, state.display_name.as_str()))
            }
            SetupFlow::Ready {
                device,
                display_name,
                ..
            } => Some((device, display_name.as_str())),
            SetupFlow::Inactive | SetupFlow::Choose(_) => None,
        };
        // The deck being set up has gone: still known but not connected is a
        // disconnect, which warns; no longer in the catalogue is a removal
        // the user confirmed, whose feedback is the deck
        // leaving the selector and count. Both leave the flow alike.
        let gone_setup = active_setup.and_then(|(device, name)| {
            let known = model
                .devices
                .iter()
                .find(|candidate| candidate.parts().device_id == *device);
            (!known.is_some_and(|candidate| candidate.parts().connected))
                .then(|| (name.to_owned(), known.is_some()))
        });
        if let Some((name, disconnected)) = gone_setup {
            if disconnected {
                self.setup_disconnect_notice = Some(format!("{name} was disconnected."));
            }
            self.setup_transition = None;
            if waiting.is_empty() {
                self.setup = SetupFlow::Inactive;
                let _ = link;
                self.restore_workbench_selection(ctx);
                return self.sync(ctx);
            }
            self.prepare_setup_entry(ctx);
            self.setup = SetupFlow::Choose(SetupChooser {
                index: 0,
                target_index: 0,
                order: waiting.clone(), // clone: the chooser owns the order while re-arm below owns the same candidates.
                position_from: 0.0,
                position_target: 0.0,
                rest_since: now,
                entry_started: now,
                rotation_started: None,
                rotation_duration: SETUP_ROTATION,
                hovered: false,
                pointer_resume_focus_revision: None,
                token: None,
                token_observed: false,
                focus: None,
            });
            return self.focus_and_arm_setup_devices(waiting, ctx);
        }
        for device in &model.devices {
            let parts = device.parts();
            let Some(epoch) = parts.wash_epoch else {
                self.setup_wash_clocks.remove(&parts.device_id);
                continue;
            };
            if self
                .setup_wash_clocks
                .get(&parts.device_id)
                .is_none_or(|clock| clock.epoch != epoch)
            {
                let wall_now = time::OffsetDateTime::now_utc().unix_timestamp_nanos();
                let wall_epoch = epoch.get().as_datetime().unix_timestamp_nanos();
                let nanos = u64::try_from(wall_now.saturating_sub(wall_epoch)).unwrap_or_default();
                self.setup_wash_clocks.insert(
                    parts.device_id.clone(), // clone: each phase clock owns its inventory key.
                    SetupWashClock {
                        epoch,
                        observed: now,
                        elapsed_at_observed: Duration::from_nanos(nanos),
                    },
                );
            }
        }
        let live_ready = match &self.setup {
            SetupFlow::Progress(progress) if progress.activation_confirmed_at.is_some() => model
                .faces
                .get(&progress.device)
                .filter(|frames| progress.activated_by(frames))
                .map(|_| {
                    (
                        progress.device.clone(),       // clone: ready state owns the selected device.
                        progress.display_name.clone(), // clone: ready state owns its visible device name.
                        progress.profile.clone(), // clone: the Ready copy resolves the created profile after Progress is replaced.
                        progress.live_since,
                        progress.restore_status.clone(), // clone: Ready owns the restore status after Progress is replaced.
                    )
                }),
            _ => None,
        };
        let became_live_ready = live_ready.is_some();
        if let Some((device, display_name, profile, live_since, restore_status)) = live_ready {
            let profile_name = Self::setup_profile_name(&device, profile.as_ref(), link);
            self.setup_transition = Some(SetupTransition {
                route: SetupTransitionRoute::Column,
                started: now,
            });
            self.setup = SetupFlow::Ready {
                device,
                display_name,
                profile_name,
                restore_status,
                live_since,
            };
        }
        let newly_waiting = waiting
            .iter()
            .any(|device| !self.setup_offered.contains(device));
        if matches!(self.setup, SetupFlow::Inactive) && newly_waiting && !self.setup_offer_deferred
        {
            self.setup_offered.extend(waiting.iter().cloned());
            self.setup = SetupFlow::Choose(SetupChooser {
                index: 0,
                target_index: 0,
                order: waiting.clone(), // clone: chooser order and setup selection each own the waiting set.
                position_from: 0.0,
                position_target: 0.0,
                rest_since: now,
                entry_started: now,
                rotation_started: None,
                rotation_duration: SETUP_ROTATION,
                hovered: false,
                pointer_resume_focus_revision: None,
                token: None,
                token_observed: false,
                focus: None,
            });
        }
        let mut setup_order_changed = false;
        if let SetupFlow::Choose(chooser) = &mut self.setup
            && chooser.order != waiting
        {
            setup_order_changed = true;
            // A deck shown in the chooser counts as offered for this
            // session, whenever it joined, so Open workbench never glides
            // back to the chooser for it.
            self.setup_offered.extend(waiting.iter().cloned());
            // A pressed deck that left during its turn is not entered.
            if chooser
                .focus
                .as_ref()
                .is_some_and(|(device, _, _)| !waiting.contains(device))
            {
                chooser.focus = None;
            }
            let focused = chooser.focus.as_ref().map(|(device, _, _)| device);
            let front = chooser.order.get(chooser.index).cloned();
            chooser.order.clone_from(&waiting);
            chooser.index = focused
                .and_then(|device| waiting.iter().position(|candidate| candidate == device))
                .or_else(|| {
                    front
                        .as_ref()
                        .and_then(|device| waiting.iter().position(|candidate| candidate == device))
                })
                .unwrap_or(0);
            chooser.target_index = chooser.index;
            let index = f32::from(u16::try_from(chooser.index).unwrap_or(u16::MAX));
            chooser.position_from = index;
            chooser.position_target = index;
            chooser.rotation_started = None;
            chooser.rest_since = now;
        }
        if let SetupFlow::Choose(chooser) = &mut self.setup
            && let Some(token) = chooser.token
        {
            let active = model
                .devices
                .iter()
                .any(|device| match &device.parts().identify {
                    device::IdentifyState::Armed(armed) => armed.token == token,
                    device::IdentifyState::Captured(captured) => captured.token == token,
                    device::IdentifyState::Idle(_) => false,
                });
            chooser.token_observed |= active;
            if chooser.token_observed
                && waiting.iter().all(|waiting_id| {
                    model.devices.iter().any(|device| {
                        device.parts().device_id == *waiting_id
                            && matches!(device.parts().identify, device::IdentifyState::Idle(_))
                    })
                })
            {
                // The daemon returns every member to idle when the identify
                // set expires. Drop the spent token so this synchronisation
                // arms a fresh bounded set while the chooser remains open.
                chooser.token = None;
                chooser.token_observed = false;
            }
        }
        let captured = if let SetupFlow::Choose(chooser) = &self.setup {
            chooser.token.and_then(|token| {
                model
                    .devices
                    .iter()
                    .find_map(|device| match &device.parts().identify {
                        device::IdentifyState::Captured(captured) if captured.token == token => {
                            Some((
                                // clone: capture handling owns the selected device identifier.
                                device.parts().device_id.clone(),
                                identify_ripple_key(
                                    captured.index.get(),
                                    device.parts().capabilities.key_count.get(),
                                ),
                            ))
                        }
                        _ => None,
                    })
            })
        } else {
            None
        };
        if matches!(self.setup, SetupFlow::Choose(_)) && waiting.is_empty() {
            let cancel = self.cancel_setup_identify(ctx);
            self.setup = SetupFlow::Inactive;
            self.restore_workbench_selection(ctx);
            ctx.focus_control(FocusId(CANVAS_FOCUS.to_owned()));
            return Task::batch([cancel, self.sync(ctx)]);
        }
        if let Some((device, key)) = captured {
            return self.begin_setup_focus(device, key, true, ctx);
        }
        if setup_order_changed && matches!(self.setup, SetupFlow::Choose(_)) {
            let had_token =
                matches!(&self.setup, SetupFlow::Choose(chooser) if chooser.token.is_some());
            let cancel = self.cancel_setup_identify(ctx);
            return if had_token {
                cancel
            } else {
                self.arm_setup_devices(waiting, ctx)
            };
        }
        let mounting_workbench = matches!(
            self.setup_transition,
            Some(SetupTransition {
                route: SetupTransitionRoute::Workbench { .. }
                    | SetupTransitionRoute::Chooser { .. },
                ..
            })
        );
        if !matches!(self.setup, SetupFlow::Inactive) && !mounting_workbench {
            self.cover = if matches!(self.setup, SetupFlow::Progress(_)) {
                Cover::SettingUp
            } else {
                Cover::Unprepared
            };
            self.slots = with_new_page_slot(&[]);
            let ready_needs_raster = match &self.setup {
                SetupFlow::Ready { device, .. } => model.faces.get(device).is_some_and(|faces| {
                    matches!(faces.source, FrameSource::Screensaver | FrameSource::Brand)
                }),
                _ => false,
            };
            let faces = if matches!(
                self.setup,
                SetupFlow::Progress(_) | SetupFlow::Error(_) | SetupFlow::Ready { .. }
            ) {
                self.rebuild_faces(ctx)
            } else {
                Task::none()
            };
            let rasters = if ready_needs_raster {
                self.rebuild_carousel_rasters(ctx)
            } else {
                Task::none()
            };
            if became_live_ready {
                ctx.focus_control(FocusId(SETUP_OPEN.to_owned()));
            }
            if !self.setup_arm.in_flight
                && matches!(&self.setup, SetupFlow::Choose(chooser) if chooser.focus.is_none() && chooser.token.is_none())
            {
                return Task::batch([faces, rasters, self.arm_setup_devices(waiting, ctx)]);
            }
            return Task::batch([faces, rasters]);
        }
        let Some(device_id) = link.shown().cloned() else {
            self.cover = Cover::NoDevice;
            self.slots = with_new_page_slot(&[]);
            self.pinned = None;
            return Task::none();
        };
        let Some(device) = model
            .devices
            .iter()
            .find(|device| device.parts().device_id == device_id)
        else {
            self.cover = Cover::NoDevice;
            self.slots = with_new_page_slot(&[]);
            return Task::none();
        };
        let shown_device_changed = self
            .selection_scope
            .as_ref()
            .is_some_and(|(device, _)| device != &device_id)
            || self
                .carousel_scope
                .as_ref()
                .is_some_and(|(device, _)| device != &device_id);
        if shown_device_changed {
            let capabilities = device.parts().capabilities;
            let keys = usize::try_from(capabilities.key_count.get()).unwrap_or(usize::MAX);
            let dials = usize::try_from(capabilities.dial_count.get()).unwrap_or(usize::MAX);
            self.clamp_selection(keys, dials, deck_has_infobar(device), true);
            self.selection_scope = Some((device_id.clone(), String::new())); // clone: retain the shown deck while authoring loads.
        }
        if !device.parts().prepared {
            self.cover = if self.busy {
                Cover::SettingUp
            } else {
                Cover::Unprepared
            };
            self.slots = with_new_page_slot(&[]);
            return Task::none();
        }
        let Some(view) = model.authoring.get(&device_id) else {
            self.cover = if link.authoring_failed() {
                Cover::DeckdUnavailable
            } else if self.deck_switch_fallback.as_ref() == Some(&device_id)
                || self.carousel_scope.is_some()
            {
                Cover::Hidden
            } else {
                Cover::Preparing
            };
            if self.carousel_scope.is_none() {
                self.slots = with_new_page_slot(&[]);
            }
            return Task::none();
        };
        self.deck_switch_fallback = None;
        let Some(collection) = view.collection.as_ref() else {
            self.cover = if link.authoring_failed() {
                Cover::DeckdUnavailable
            } else if self.carousel_scope.is_some() {
                Cover::Hidden
            } else {
                Cover::Preparing
            };
            if self.carousel_scope.is_none() {
                self.slots = with_new_page_slot(&[]);
            }
            return Task::none();
        };
        if collection.parts().profile_order.as_slice().is_empty() {
            // A prepared deck with
            // no earlier profiles is an empty workbench, not a loading state.
            self.cover = Cover::Hidden;
            self.slots.clear();
            self.carousel_scope = None;
            self.carousel = Carousel::new(&[], "", motion.with_reduced(reduced));
            self.can_live_edit = false;
            self.pinned = None;
            return Task::none();
        }
        let selected = collection
            .parts()
            .selected_profile_id
            .as_ref()
            .or_else(|| collection.parts().profile_order.as_slice().first());
        let Some(profile) = selected.and_then(|id| view.profile(id)) else {
            self.cover = if self.carousel_scope.is_some() {
                Cover::Hidden
            } else {
                Cover::Preparing
            };
            if self.carousel_scope.is_none() {
                self.slots = with_new_page_slot(&[]);
            }
            return Task::none();
        };
        let profile_parts = profile.parts();
        let layout = &profile_parts.layout;
        let authored = layout.parts().pages.as_slice();
        // An authoring reply can replace one profile at the same stream revision.
        // Check the slots themselves before reusing the face guard's identities.
        if self.authored_face_ids.len() != authored.len()
            || !authored.iter().all(|page| {
                self.authored_face_ids
                    .get(page.id.as_str())
                    .is_some_and(|ids| face_ids_match(page, ids))
            })
        {
            self.authored_face_ids = authored
                .iter()
                .map(|page| {
                    let ids = page
                        .keys
                        .as_slice()
                        .iter()
                        .enumerate()
                        .filter_map(|(index, control)| {
                            control.as_ref().map(|control| {
                                (
                                    format!("key:{index}"),
                                    control.parts().id.clone(), // clone: the face guard owns the authored identity.
                                )
                            })
                        })
                        .chain(page.dials.as_slice().iter().enumerate().filter_map(
                            |(index, control)| {
                                control.as_ref().map(|control| {
                                    (
                                        format!("dial:{index}"),
                                        control.parts().id.clone(), // clone: as above for a dial identity.
                                    )
                                })
                            },
                        ))
                        .chain(match &page.infobar {
                            Patch::Set(control) => {
                                // clone: as above for the Infobar's identity.
                                let id = control.parts().id.clone();
                                Some(("infobar:0".to_owned(), id))
                            }
                            Patch::Absent | Patch::Clear => None,
                        })
                        .collect();
                    (page.id.as_str().to_owned(), ids)
                })
                .collect();
        }
        // Every image deckd publishes for
        // a slot draws the slot's control over its page's background. Once
        // per authoring revision, the layout is compared with the last one
        // seen, so a held slot an edit elsewhere changed (another client,
        // a copy across pages) is superseded below.
        let authored_key_revision = view.revision;
        let authored_key = (
            device_id.clone(),        // clone: the comparison key owns the deck identity.
            profile_parts.id.clone(), // clone: as above for the profile.
            view.revision,
        );
        let slot_changes = if self.authored_key.as_ref() == Some(&authored_key) {
            BTreeMap::new()
        } else {
            let mut previous = std::mem::take(&mut self.authored_pages);
            let mut changes = BTreeMap::new();
            self.authored_pages = authored
                .iter()
                .map(|page| match previous.remove_entry(page.id.as_str()) {
                    Some((id, old)) if old == *page => (id, old),
                    Some((id, old)) => {
                        let slots = changed_slots(&old, page);
                        if !slots.is_empty() {
                            changes.insert(page.id.as_str(), slots);
                        }
                        // clone: the changed page becomes the next comparison baseline.
                        (id, page.clone())
                    }
                    // clone: the desk retains the initial contents of a new page.
                    None => (page.id.as_str().to_owned(), page.clone()),
                })
                .collect();
            self.authored_key = Some(authored_key);
            changes
        };
        let pages: Vec<PageSlot> = layout
            .parts()
            .pages
            .as_slice()
            .iter()
            .enumerate()
            .map(|(index, page)| {
                PageSlot::named(page.id.as_str(), page_display_name(page, index + 1))
            })
            .collect();
        let live_page = collection.parts().live_page_id.as_ref();
        let valid_live_page = palette_live_page(live_page, &pages);
        let current = valid_live_page.map_or_else(
            || pages.first().map_or("", |page| page.id.as_str()),
            Id::as_str,
        );
        // Progress wording goes when its page or profile is live.
        let live_profile = collection.parts().live_profile_id.as_ref();
        let mut cleared = Vec::new();
        if self
            .pending_live_page
            .as_deref()
            .is_some_and(|page| live_page.is_some_and(|live| live.as_str() == page))
        {
            self.pending_live_page = None;
            cleared.push("Showing “");
        }
        if self
            .pending_live_profile
            .as_ref()
            .is_some_and(|profile| live_profile == Some(profile))
        {
            self.pending_live_profile = None;
            cleared.push("Switching to “");
        }
        let scope = (device_id.clone(), profile_parts.id.clone()); // clone: carousel scope survives this model borrow.
        let revision = view.catalog_revision;
        let old_pages: Vec<&str> = self
            .slots
            .iter()
            .filter(|slot| !slot.new_page)
            .map(|slot| slot.id.as_str())
            .collect();
        let new_pages: Vec<&str> = pages.iter().map(|page| page.id.as_str()).collect();
        let scope_changed = self.carousel_scope.as_ref() != Some(&scope);
        let palette_identity = carousel_palette_identity(model.status.as_ref());
        let pages_changed = old_pages != new_pages;
        let device_changed = self
            .carousel_scope
            .as_ref()
            .is_some_and(|(device, _)| device != &scope.0);
        // Deckd's live page moved: the carousel may rest on a page deckd does not
        // show, so its settled page is no measure of that.
        let live_moved = self.carousel_host.as_deref() != Some(current);
        let cancel_face_timer = if scope_changed {
            self.carousel_palette_identity = Some(palette_identity.clone()); // clone: the scope reset and later comparison own the same small identity.
            self.faces.clear_pages_and_invalidate()
        } else if pages_changed {
            self.faces.retain_pages(&new_pages);
            false
        } else {
            false
        };
        if !scope_changed {
            if self.carousel_palette_identity.as_ref() != Some(&palette_identity) {
                supersede_palette_pages(&mut self.faces, live_page, &pages);
            }
            self.carousel_palette_identity = Some(palette_identity);
            // An Infobar face draws its page's display name, number
            // and the page count; a held table composed before they changed
            // (a page added, removed, moved or renamed) does not show them.
            let context = |slots: &[PageSlot]| {
                let real: Vec<&PageSlot> = slots.iter().filter(|slot| !slot.new_page).collect();
                real.iter()
                    .enumerate()
                    .map(|(index, slot)| {
                        (slot.id.clone(), (slot.name.clone(), index, real.len())) // clone: the comparison owns each page's context.
                    })
                    .collect::<BTreeMap<_, _>>()
            };
            let before = context(&self.slots);
            let after = context(&pages);
            let changed: Vec<&str> = after
                .iter()
                .filter(|(page, now)| before.get(*page).is_some_and(|then| then != *now))
                .map(|(page, _)| page.as_str())
                .collect();
            self.faces
                .supersede_infobars(&changed, authored_key_revision);
            for (page, slots) in &slot_changes {
                self.faces
                    .supersede_slots(page, slots, authored_key_revision);
            }
        }
        self.slots = with_new_page_slot(&pages);
        // The carousel animates with the skin's motion; the
        // desk is built before it sees the skin, so it adopts the skin's
        // durations here, between flights. The preference follows below.
        if self.carousel.motion().with_reduced(motion.reduced) != motion
            && !self.carousel.is_moving()
        {
            let settled = self.carousel.state().settled.clone(); // clone: the new carousel starts on the settled page.
            let kept = self.carousel.reduced_motion();
            self.carousel = if self.carousel_scope.is_none() {
                // Keep construction empty so the first populated model still
                // passes through `pages_changed` below.
                Carousel::new(&[], "", motion.with_reduced(kept))
            } else {
                // The rebuilt carousel starts on a real page; deckd's page
                // is presented to it again below.
                self.carousel_host = None;
                Carousel::new(&self.slots, &settled, motion.with_reduced(kept))
            };
        }
        let initial_scope = self.carousel_scope.is_none();
        let mut carousel_effects = self.carousel.set_reduced_motion(reduced, &self.slots, now);
        carousel_effects.extend(if initial_scope {
            // Component construction has no previous scope to switch away
            // from. The first meaningful signal is the populated pages
            // model, whose reducer source is `pages`.
            self.carousel.pages_changed(&self.slots, current, now)
        } else if scope_changed {
            self.carousel.scope_changed(&self.slots, current, now)
        } else {
            // The pages and the current page are change signals: both run
            // when both changed, neither when a model change (a live dial level
            // frame, say) leaves the pages and deckd's page as they were. A
            // destination deckd does not show, such as the New page slot,
            // then holds.
            let mut effects = if pages_changed {
                self.carousel.pages_changed(&self.slots, current, now)
            } else {
                Vec::new()
            };
            if self.carousel_host.as_deref() != Some(current) {
                effects.extend(self.carousel.current_changed(&self.slots, current, now));
            }
            effects
        });
        self.carousel_scope = Some(scope);
        current.clone_into(self.carousel_host.get_or_insert_with(String::new));
        self.cover = Cover::Hidden;
        // Live editing needs the inspected profile to be the live one and not
        // read-only.
        self.can_live_edit = live_profile == Some(&profile_parts.id)
            && !profile_parts
                .bundle_source
                .as_ref()
                .is_some_and(|source| source.readonly);
        let capabilities = device.parts().capabilities;
        // Deckd refuses live undo and redo while a CLI draft is dirty.
        // The GUI disables both because it cannot publish or discard the draft.
        let session = profile_parts.session.parts();
        let live_history = session.draft.is_none();
        let undo_available =
            live_history
                && session.undo.as_slice().iter().any(|entry| {
                    entry.mode == myxstream_ipc::dto::deck::authoring::HistoryMode::Live
                });
        let redo_available =
            live_history
                && session.redo.as_slice().iter().any(|entry| {
                    entry.mode == myxstream_ipc::dto::deck::authoring::HistoryMode::Live
                });
        let keys = usize::try_from(capabilities.key_count.get()).unwrap_or(usize::MAX);
        let dials = usize::try_from(capabilities.dial_count.get()).unwrap_or(usize::MAX);
        let has_window = deck_has_infobar(device);
        for prefix in cleared {
            self.clear_progress_notice(prefix);
        }
        let selection_scope_changed = self
            .selection_scope
            .as_ref()
            .is_some_and(|(device, page)| device != &device_id || page != current);
        self.selection_scope = Some((device_id.clone(), current.to_owned())); // clone: selection state survives the model snapshot.
        self.clamp_selection(
            keys,
            dials,
            has_window,
            device_changed || live_moved || selection_scope_changed,
        );
        // A clean pin is released when
        // the live profile or page moves under it.
        let mut close_tray_with_page = false;
        let pinned_missing = self.pinned.as_ref().is_some_and(|pinned| {
            if preserve_pin || self.busy || self.submitted || self.pending_assign.is_some() {
                return false;
            }
            if pinned.device != device_id
                || pinned.profile != profile_parts.id
                || pinned.page.as_str() != current
            {
                return false;
            }
            let Some(index) = usize::try_from(pinned.slot.index.get()).ok() else {
                return true;
            };
            let control_exists = layout
                .parts()
                .pages
                .as_slice()
                .iter()
                .find(|page| page.id.as_str() == current)
                .is_some_and(|page| match pinned.slot.kind {
                    SlotKind::Key => page.keys.as_slice().get(index).is_some_and(Option::is_some),
                    SlotKind::Dial => page
                        .dials
                        .as_slice()
                        .get(index)
                        .is_some_and(Option::is_some),
                    // The Infobar's editor stays while the deck has its
                    // window and the slot its control.
                    SlotKind::Infobar => {
                        index == 0 && has_window && matches!(page.infobar, Patch::Set(_))
                    }
                });
            !control_exists
        });
        if self.pinned.as_ref().is_some_and(|pinned| {
            !self.editor_status.dirty
                && (pinned.profile.as_str() != profile_parts.id.as_str()
                    || pinned.page.as_str() != current)
        }) || pinned_missing
        {
            self.pinned = None;
            if pinned_missing {
                self.action_tab = ActionTab::Closed;
                self.clear_action_picker();
            } else {
                // The tray closes with the page as its pin
                // is released, not once the editor has slid out.
                close_tray_with_page = self.container_tray.is_some();
            }
        }
        let switch_model_ready = self
            .deck_switch
            .as_ref()
            .is_some_and(|switch| model.faces.contains_key(&switch.target));
        // A device,
        // profile, page or layout change under a visible drag cancels it,
        // except the one revision a hold-to-page navigation absorbs.
        let drag_reason = self.drag_scope_reason(
            device_changed,
            scope_changed,
            live_moved,
            revision,
            profile_parts.revision,
            current,
        );
        let shortcuts = ctx.shortcut_state();
        shortcuts.control_modal_open = self.dialog.is_some() || self.colour.is_some();
        shortcuts.undo_available = undo_available;
        shortcuts.redo_available = redo_available;
        shortcuts.inspector_pinned = false;
        let cancel_task = drag_reason.map_or_else(Task::none, |reason| {
            if ctx.drag().cancel(reason).is_some() {
                self.drag_cancelled(reason, ctx)
            } else {
                Task::none()
            }
        });
        let carousel_task = self.effects(carousel_effects, ctx);
        if cancel_face_timer {
            ctx.cancel_control(ControlTimer::FaceReady);
        }
        self.update_face_readiness(false, ctx);
        let previews = self.refresh_touch_previews(ctx);
        let switch_ready = self.deck_switch.as_ref().is_some_and(|switch| {
            switch_model_ready
                && self
                    .carousel_scope
                    .as_ref()
                    .is_some_and(|(device, _)| device == &switch.target)
                && self.carousel_rasters.contains_key(self.settled_page())
        });
        if switch_ready {
            self.deck_switch = None;
            ctx.cancel_control(ControlTimer::DeckSwitch);
        }
        if close_tray_with_page {
            self.close_container_tray_with_line(ctx);
        }
        Task::batch([
            cancel_task,
            carousel_task,
            self.rebuild_faces(ctx),
            self.rebuild_carousel_rasters(ctx),
            previews,
            self.request_container_faces(ctx),
        ])
    }
}

fn face_ids_match(page: &Page, cached: &BTreeMap<String, Id>) -> bool {
    let keys = page.keys.as_slice();
    let dials = page.dials.as_slice();
    let bar = match &page.infobar {
        Patch::Set(control) => Some(control),
        Patch::Absent | Patch::Clear => None,
    };
    let occupied = keys.iter().chain(dials).flatten().count() + usize::from(bar.is_some());
    cached.len() == occupied
        && cached.iter().all(|(slot, id)| {
            let control = match slot.split_once(':') {
                Some(("infobar", "0")) => bar,
                Some(("key", index)) => index
                    .parse::<usize>()
                    .ok()
                    .and_then(|index| keys.get(index))
                    .and_then(Option::as_ref),
                Some(("dial", index)) => index
                    .parse::<usize>()
                    .ok()
                    .and_then(|index| dials.get(index))
                    .and_then(Option::as_ref),
                _ => None,
            };
            control.is_some_and(|control| &control.parts().id == id)
        })
}
