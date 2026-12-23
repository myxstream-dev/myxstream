//! Control Desk message reduction.

use super::{
    AbsoluteOffset, ActionTab, Arc, BTreeSet, CANVAS_FOCUS, CAROUSEL_RASTER_MAX_ATTEMPTS,
    CAROUSEL_RASTER_RETRY_DELAY, COMPACT_DRAWER_WIDTH, CarouselRasterBatch, CarouselRasterFailure,
    CarouselRasterInputs, CarouselRasterRetry, ClientError, ColorOrTheme, ContainerCommand,
    ControlDesk, ControlTarget, ControlTargetInput, ControlTimer, DeckCoreNotification,
    DeckKeyEvent, Dialog, DockMotion, Duration, FileDialogKind, Fit, FocusId, Message, Neutral,
    Ordering, PendingNavigation, RailEvent, RailTab, RasterSource, RootCtx, RouteSheet,
    SETUP_DWELL, SETUP_PRIMARY, SETUP_RESUME, ScreenKey, SelectKind, Selection, SettingsRequest,
    SetupChoice, SetupFlow, SetupOperation, SetupTarget, StripEvent, Task, TreeEvent,
    deck_error_text, deck_switch_front_input, device, parse_fit, pressed_outside_panel,
};

impl ControlDesk {
    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive reducer keeps every typed widget event and RPC completion visible"
    )]
    pub(super) fn reduce(&mut self, message: Message, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if self.setup_transition.is_some()
            && matches!(
                message,
                Message::SetUp
                    | Message::SetupPrevious
                    | Message::SetupNext
                    | Message::SetupDeck(_)
                    | Message::SetupNotNow
                    | Message::SetupBack
                    | Message::SetupChoice(_)
                    | Message::SetupTarget(_)
                    | Message::SetupContinue
                    | Message::SetupConfirmRestore
                    | Message::SetupCancelRestore
                    | Message::SetupRetry
                    | Message::SetupOpenWorkbench
                    | Message::SetupOpenChooser
                    | Message::SetupNextDeck
                    | Message::SetupTransitionBlocked
            )
        {
            return Task::none();
        }
        // While the ring turns to a pressed deck, the chooser's own
        // controls wait for the choose → configure transition.
        if matches!(&self.setup, crate::screens::control_desk::SetupFlow::Choose(chooser) if chooser.focus.is_some())
            && matches!(
                message,
                Message::SetUp
                    | Message::SetupPrevious
                    | Message::SetupNext
                    | Message::SetupDeck(_)
                    | Message::SetupNotNow
            )
        {
            return Task::none();
        }
        if self.deck_switch.is_some() && deck_switch_front_input(&message) {
            return Task::none();
        }
        // `actionsDismissArea`: a
        // press anywhere in the presentation outside the panel closes it.
        // An empty-canvas press is consumed by that dismissal; ordinary
        // targets still act. Empty-slot and container presses keep the panel
        // open so it can follow the slot or stand beside the opening tray.
        // With a tray open, an empty-canvas press is the tray's door out at
        // every width, and the tray takes the panel to its rail as it closes.
        let activates_empty_slot = match &message {
            Message::Key(index, DeckKeyEvent::Tapped) => Some(Selection::Key(*index)),
            Message::Strip(StripEvent::Tapped(index)) => Some(Selection::Dial(*index)),
            Message::Infobar(StripEvent::Tapped(_)) => Some(Selection::Infobar),
            _ => None,
        }
        .is_some_and(|selection| !self.slot_has_control(selection, ctx));
        let activates_container = match &message {
            Message::Key(index, DeckKeyEvent::Tapped) => Some(Selection::Key(*index)),
            Message::Strip(StripEvent::Tapped(index)) => Some(Selection::Dial(*index)),
            Message::Infobar(StripEvent::Tapped(_)) => Some(Selection::Infobar),
            _ => None,
        }
        .is_some_and(|selection| self.container_context(selection, ctx).is_some());
        let dismissed_actions = self.action_tab != ActionTab::Closed
            && (self.container_tray.is_none()
                || (ctx.window_size().width
                    < crate::screens::control_editor::SIDE_EDITOR_MIN_WIDTH
                    && !matches!(message, Message::PressedMain)))
            && pressed_outside_panel(&message)
            && !activates_empty_slot
            && !activates_container;
        if dismissed_actions {
            self.close_actions(ctx);
            ctx.focus().pointer_used();
        }
        match message {
            Message::ModelChanged => {
                let sync = self.sync(ctx);
                Task::batch([
                    sync,
                    self.refresh_dirty_front_raster(ctx),
                    self.refresh_virtual_surface_status(ctx),
                ])
            }
            Message::ThemeFrameChanged {
                previous_skin,
                expected,
            } => {
                if crate::screens::control_desk::shown_palette_choice(ctx.deck())
                    == crate::screens::control_desk::PaletteChoice::Themed
                    && let Some(device) = ctx.deck().shown().cloned()
                {
                    self.theme_frame_timed_out = None;
                    self.theme_frame_skin = Some(crate::screens::control_desk::ThemeFrameStatus {
                        // clone: the skin marker outlives the borrowed link projection.
                        device: device.clone(),
                        // clone: the marker retains the palette identity for later tables.
                        digest: expected.clone(),
                    });
                    let page = self.settled_page().to_owned();
                    if let Some(hold) = &mut self.theme_frame_hold
                        && hold.device == device
                    {
                        // Keep the palette which was actually visible. A
                        // second theme inside the bound must not promote the
                        // unseen intermediate skin.
                        if hold.expected != expected {
                            hold.expected = expected;
                            hold.page = page;
                            hold.table_waiting = false;
                        }
                        hold.skin_ready = true;
                    } else {
                        let previous_raster = self.carousel_rasters.get(&page).cloned();
                        self.theme_frame_hold =
                            Some(crate::screens::control_desk::ThemeFrameHold {
                                device,
                                expected,
                                previous_skin,
                                page,
                                skin_ready: true,
                                table_waiting: false,
                                previous_raster,
                            });
                    }
                    ctx.schedule_control(
                        ctx.now() + Duration::from_secs(1),
                        ControlTimer::ThemeFrame,
                    );
                } else {
                    self.theme_frame_skin = None;
                    if self.theme_frame_hold.take().is_some() {
                        ctx.cancel_control(ControlTimer::ThemeFrame);
                    }
                }
                let sync = self.sync(ctx);
                Task::batch([sync, self.refresh_dirty_front_raster(ctx)])
            }
            Message::SettingsResetStarted(device) => {
                self.settings_reset_device = Some(device);
                Task::none()
            }
            Message::SettingsResetFailed(device) => {
                if self.settings_reset_device.as_ref() == Some(&device) {
                    self.settings_reset_device = None;
                }
                Task::none()
            }
            Message::EditorFlushCompleted(result) => self.editor_flush_result(result, ctx),
            Message::EditorEvent(event) => self.editor_event(&event, ctx),
            Message::Timer(timer) => self.timer(timer, ctx),
            Message::Tick(now) => {
                let tray_drag_scroll = self.tray_drag_scroll(now, ctx);
                self.now = now;
                self.refresh_chrome_skin(ctx.skin());
                self.tick_sidebars(now);
                self.container_motion.progress = self.container_motion.at(now);
                self.container_motion.animating = self.container_motion.is_animating(now);
                if self.closing_container_tray.is_some() && !self.container_motion.animating {
                    self.finish_close_container_tray();
                }
                self.part_motion.progress = self
                    .part_motion
                    .animation
                    .interpolate(0.0_f32, 1.0_f32, now);
                self.part_motion.animating = self.part_motion.animation.is_animating(now);
                if !self.part_motion.animating && self.part_motion.progress <= f32::EPSILON {
                    self.part_motion.target = None;
                }
                if let Some(motion) = &mut self.new_tile_motion {
                    motion.progress = motion.animation.interpolate(0.0_f32, 1.0_f32, now);
                    if now.saturating_duration_since(motion.started) >= Duration::from_millis(600) {
                        self.new_tile_motion = None;
                    }
                }
                let effects = self.carousel.tick(&self.slots, now);
                self.update_face_readiness(false, ctx);
                let restore_scrolls = if self.closing_container_tray.is_some() {
                    let mut tasks = vec![iced::widget::operation::scroll_to(
                        iced::widget::Id::new("containerTrayRowScroll"),
                        AbsoluteOffset {
                            x: self.container_tray_scroll_x,
                            y: 0.0,
                        },
                    )];
                    tasks.extend(self.container_switch_scroll_x.iter().map(|(list, x)| {
                        iced::widget::operation::scroll_to(
                            iced::widget::Id::new(if *list == 0 {
                                "containerSwitchScroll-0"
                            } else {
                                "containerSwitchScroll-1"
                            }),
                            AbsoluteOffset { x: *x, y: 0.0 },
                        )
                    }));
                    Task::batch(tasks)
                } else {
                    Task::none()
                };
                Task::batch([
                    self.effects(effects, ctx),
                    self.tick_setup(now, ctx),
                    tray_drag_scroll,
                    restore_scrolls,
                    self.retry_control_editor_entry(ctx),
                ])
            }
            Message::WindowResized => {
                // Any crossing of 960 px closes the drawer.
                let narrow = ctx.window_size().width < COMPACT_DRAWER_WIDTH;
                if narrow != self.narrow {
                    self.narrow = narrow;
                    self.device_drawer_open = false;
                }
                // Narrowing an arrangement that had both side columns
                // open keeps the editor and returns the actions panel to its
                // 44 px rail before the new geometry is measured. Keyboard
                // focus stays where it was unless the fold takes it away.
                if ctx.window_size().width < 1_400.0
                    && self.pinned.is_some()
                    && self.action_tab != ActionTab::Closed
                {
                    let focus_in_panel = ctx
                        .focus()
                        .focused()
                        .is_some_and(crate::screens::control_desk::focus_in_actions_panel);
                    self.fold_actions(ctx);
                    if focus_in_panel {
                        self.focus_after_actions_closed(ctx);
                    }
                }
                // From 1400 px the editor and the open panel stand side by
                // side, so the panel does not hold the editor's place.
                if ctx.window_size().width >= 1_400.0 {
                    self.release_editor_for_actions = false;
                }
                let effects = self.carousel.settle_before_resize(&self.slots, ctx.now());
                Task::batch([
                    self.effects(effects, ctx),
                    self.rebuild_carousel_rasters(ctx),
                ])
            }
            Message::MotionChanged => {
                let reduced = ctx.skin().motion().reduced;
                self.setup_reduced = reduced;
                if reduced {
                    self.dock_motion =
                        DockMotion::settled(crate::screens::control_desk::SidebarPresence::of(
                            self.pinned.is_some(),
                            self.action_tab != ActionTab::Closed,
                        ));
                    self.closing_pinned = None;
                    self.retain_container_removal_editor = false;
                    self.closing_action_tab = None;
                    // A tray motion in flight finishes as reduced motion's
                    // cross-fade, from where it is.
                    if self.container_motion.is_animating(ctx.now()) {
                        let open = self.container_motion.open;
                        self.container_motion.go(
                            open,
                            ctx.now(),
                            crate::screens::control_desk::TRAY_REDUCED_MOTION,
                        );
                    }
                    self.part_motion.animation =
                        iced::Animation::new(self.part_motion.target.is_some());
                    self.part_motion.progress = f32::from(self.part_motion.target.is_some());
                    self.part_motion.animating = false;
                    if let Some(motion) = &mut self.new_tile_motion {
                        motion.animation = iced::Animation::new(true);
                        motion.progress = 1.0;
                        motion.reduced = true;
                    }
                    if let SetupFlow::Choose(chooser) = &mut self.setup
                        && chooser.rotation_started.is_some()
                    {
                        Self::settle_setup_turn(chooser, ctx.now());
                    }
                }
                let effects = self
                    .carousel
                    .set_reduced_motion(reduced, &self.slots, ctx.now());
                self.effects(effects, ctx)
            }
            Message::PointerReleased => {
                if ctx.drag().screen() == Some(ScreenKey::Control) {
                    self.finish_drag(ctx)
                } else {
                    Task::none()
                }
            }
            Message::PressedMain => {
                if dismissed_actions {
                    ctx.focus().pointer_used();
                } else if self.container_tray.is_some() {
                    ctx.focus().pointer_used();
                    return self.request_navigation(
                        PendingNavigation::Container(ContainerCommand::Close),
                        ctx,
                    );
                } else if self.action_tab != ActionTab::Closed
                    && ctx.window_size().width
                        < crate::screens::control_editor::SIDE_EDITOR_MIN_WIDTH
                {
                    self.close_actions(ctx);
                } else if self.selection_active {
                    self.selection_active = false;
                    self.pinned = None;
                }
                ctx.focus().pointer_used();
                Task::none()
            }
            Message::SetUp => self.set_up(ctx),
            Message::SetupPrevious => self.move_setup_chooser(-1, ctx),
            Message::SetupNext => self.move_setup_chooser(1, ctx),
            Message::SetupDeck(index) => {
                let count = Self::waiting_devices(ctx).len();
                if let SetupFlow::Choose(chooser) = &mut self.setup
                    && index < count
                    && chooser.focus.is_none()
                {
                    let now = ctx.now();
                    Self::settle_completed_setup_turn(chooser, now);
                    chooser.position_from = Self::setup_carousel_position(chooser, now);
                    let count = f32::from(u16::try_from(count).unwrap_or(u16::MAX));
                    let current = chooser.position_target.rem_euclid(count);
                    let mut delta = f32::from(u16::try_from(index).unwrap_or(u16::MAX)) - current;
                    if delta > count * 0.5 {
                        delta -= count;
                    } else if delta < -count * 0.5 {
                        delta += count;
                    }
                    chooser.target_index = index;
                    chooser.position_target += delta;
                    if self.setup_reduced {
                        chooser.index = chooser.target_index;
                        chooser.position_from = chooser.position_target;
                        chooser.rotation_started = None;
                    } else {
                        chooser.rotation_duration = crate::screens::control_desk::SETUP_ROTATION;
                        chooser.rotation_started =
                            Some((now, crate::screens::control_desk::SetupRotationSource::User));
                    }
                    chooser.rest_since = now;
                }
                Task::none()
            }
            Message::SetupHover(hovered) => {
                if let SetupFlow::Choose(chooser) = &mut self.setup {
                    chooser.hovered = hovered;
                    chooser.rest_since = ctx
                        .now()
                        .checked_sub(SETUP_DWELL.saturating_sub(SETUP_RESUME))
                        .unwrap_or_else(|| ctx.now());
                }
                Task::none()
            }
            Message::SetupPointerMoved => {
                let focus_revision = ctx.focus().revision();
                if let SetupFlow::Choose(chooser) = &mut self.setup {
                    chooser.pointer_resume_focus_revision = Some(focus_revision);
                    chooser.rest_since = ctx
                        .now()
                        .checked_sub(SETUP_DWELL.saturating_sub(SETUP_RESUME))
                        .unwrap_or_else(|| ctx.now());
                }
                Task::none()
            }
            Message::SetupEntered => {
                self.setup_chooser_entered(ctx.now());
                Task::none()
            }
            Message::SetupNotNow => {
                self.setup_entry_focus_pending = false;
                let cancel = self.cancel_setup_identify(ctx);
                let configured = self
                    .setup_origin_device
                    .clone() // clone: dismissal restores the saved workbench id after setup mutates.
                    .or_else(|| {
                        let deck = ctx.deck();
                        deck.model()
                            .devices
                            .iter()
                            .find(|device| {
                                let parts = device.parts();
                                parts.connected
                                    && parts.prepared
                                    && Self::setup_kind(device).is_some()
                            })
                            // clone: selection owns the configured device id after the model borrow ends.
                            .map(|device| device.parts().device_id.clone())
                    });
                if let Some(device) = configured {
                    ctx.show_device(Some(device));
                }
                self.setup_transition = Some(crate::screens::control_desk::SetupTransition {
                    route: crate::screens::control_desk::SetupTransitionRoute::Workbench {
                        device: ctx.deck().shown().cloned(),
                        glide: false,
                        ready_front: None,
                        ready_faces: None,
                    },
                    started: ctx.now(),
                });
                ctx.focus_control(FocusId(CANVAS_FOCUS.to_owned()));
                cancel
            }
            Message::SetupBack => self.back_from_setup(ctx),
            Message::SetupChoice(choice) => {
                if let SetupFlow::Configure(configure) = &mut self.setup {
                    configure.choice = choice;
                    configure.restore_error = None;
                    // A card change abandons an inspection in flight.
                    configure.restore_request = None;
                    configure.restore_confirmation = None;
                }
                ctx.focus_control(FocusId(SETUP_PRIMARY.to_owned()));
                self.send_setup_preview(ctx)
            }
            Message::SetupTarget(target) => {
                let capacity = match &self.setup {
                    SetupFlow::Configure(configure) => ctx
                        .deck()
                        .model()
                        .device(&configure.device)
                        .map_or(0, Self::setup_capacity),
                    _ => 0,
                };
                if let SetupFlow::Configure(configure) = &mut self.setup
                    && let Some(row) = configure.targets.get_mut(target)
                    && (row.selected || configure.preview_target_count < capacity)
                {
                    row.selected = !row.selected;
                    configure.preview_target_count = configure
                        .targets
                        .iter()
                        .filter(|target| target.selected)
                        .count();
                }
                ctx.focus_control(FocusId(SETUP_PRIMARY.to_owned()));
                // The hero's plan follows the ticked targets: this toggle and
                // a late mix list (`SetupControls`) both recount it, and the
                // daemon preview is re-sent to match.
                self.send_setup_preview(ctx)
            }
            Message::SetupContinue => {
                if matches!(&self.setup, SetupFlow::Configure(configure) if configure.choice == SetupChoice::Import)
                {
                    ctx.choose_file(FileDialogKind::ImportProfile, None);
                    Task::none()
                } else if let SetupFlow::Configure(configure) = &self.setup
                    && configure.choice == SetupChoice::Restore
                {
                    if configure.restore_confirmation.is_none() {
                        ctx.choose_file(FileDialogKind::RestoreDeviceBackup, None);
                    }
                    Task::none()
                } else {
                    self.start_setup(None, ctx)
                }
            }
            Message::SetupConfirmRestore | Message::SetupCancelRestore => self
                .finish_restore_confirmation(matches!(message, Message::SetupConfirmRestore), ctx)
                .unwrap_or_else(Task::none),
            Message::SetupRetry => {
                let SetupFlow::Error(progress) = &self.setup else {
                    return Task::none();
                };
                if progress.starter_changed(ctx.deck().model().head(&progress.device)) {
                    return Task::none();
                }
                let operation = if progress.failed == Some(SetupOperation::Publish)
                    && progress.discarded_starter.is_some()
                {
                    Some(SetupOperation::RestoreStarter)
                } else {
                    progress.failed
                };
                self.setup = SetupFlow::Progress(progress.clone()); // clone: retry keeps an owned state while dispatching from the borrowed error.
                operation.map_or_else(Task::none, |operation| {
                    self.run_setup_operation(operation, ctx)
                })
            }
            Message::SetupOpenWorkbench => {
                let device = match &self.setup {
                    // clone: the workbench transition owns its destination device.
                    SetupFlow::Ready { device, .. } => Some(device.clone()),
                    SetupFlow::Error(progress)
                        if progress.completed >= 2
                            || ctx.deck().model().devices.iter().any(|device| {
                                device.parts().device_id == progress.device
                                    && device.parts().prepared
                            }) =>
                    {
                        // clone: the workbench transition owns its destination device.
                        Some(progress.device.clone())
                    }
                    _ => None,
                };
                if let Some(device) = device {
                    let ready_state = ctx.deck().model().device(&device).cloned();
                    let ready = ready_state.as_ref().map(|state| {
                        let front = self.selected_front_for(ctx.deck(), &device);
                        (
                            front.source(),
                            self.setup_landing_faces(state, front, ctx.deck())
                                .snapshot(),
                        )
                    });
                    let (ready_front, ready_faces) = ready.unzip();
                    self.restore_workbench_selection(ctx);
                    self.setup_transition = Some(crate::screens::control_desk::SetupTransition {
                        route: crate::screens::control_desk::SetupTransitionRoute::Workbench {
                            device: Some(device),
                            glide: true,
                            ready_front,
                            ready_faces,
                        },
                        started: ctx.now(),
                    });
                    self.refresh_chrome_skin(ctx.skin());
                    ctx.focus_control(FocusId(CANVAS_FOCUS.to_owned()));
                    return self.sync(ctx);
                }
                Task::none()
            }
            Message::SetupOpenChooser => {
                self.open_setup_chooser(ctx);
                Task::none()
            }
            Message::SetupAddAsNew(device) => self.setup_add_as_new(device, ctx),
            Message::SetupNextDeck => {
                self.setup_transition = Some(crate::screens::control_desk::SetupTransition {
                    route: crate::screens::control_desk::SetupTransitionRoute::Next {
                        advanced: false,
                    },
                    started: ctx.now(),
                });
                Task::none()
            }
            Message::FocusChanged => {
                self.select_tabbed_canvas_stop(ctx);
                Task::none()
            }
            Message::WorkspaceLeft => {
                self.deck_switch = None;
                self.theme_frame_hold = None;
                ctx.cancel_control(ControlTimer::DeckSwitch);
                ctx.cancel_control(ControlTimer::ThemeFrame);
                Task::none()
            }
            Message::SetupTransitionBlocked | Message::Swallow => Task::none(),
            Message::SetupArmed(result) => {
                let observed = result.as_ref().as_ref().is_ok_and(|armed| {
                    ctx.deck()
                        .model()
                        .devices
                        .iter()
                        .any(|device| match &device.parts().identify {
                            device::IdentifyState::Armed(state) => state.token == armed.token,
                            device::IdentifyState::Captured(state) => state.token == armed.token,
                            device::IdentifyState::Idle(_) => false,
                        })
                });
                let mut retry_held = false;
                self.setup_arm.in_flight = false;
                let rearm = std::mem::take(&mut self.setup_arm.rearm);
                // The chooser closed while the arm was unanswered (a capture
                // entered Configure, Not now, the last deck left): its set
                // is cancelled, or for up to 10 s it would swallow the first
                // press on every member.
                let late = match (&self.setup, result.as_ref()) {
                    (SetupFlow::Choose(_), _) | (_, Err(_)) => None,
                    (_, Ok(armed)) => Some(armed.token),
                };
                if let SetupFlow::Choose(chooser) = &mut self.setup {
                    match *result {
                        // Superseded: the re-arm below mints the live token.
                        Ok(_) if rearm => {}
                        Ok(result) => {
                            chooser.token = Some(result.token);
                            chooser.token_observed = observed;
                        }
                        Err(error)
                            if matches!(&error, ClientError::Rpc(error)
                            if error.data().get("state").is_some_and(|state| {
                                matches!(state, myxstream_ipc::error::DataValue::Text(value)
                                    if value.as_ref() == "controls_held")
                            })) =>
                        {
                            retry_held = true;
                        }
                        Err(error) => self.error = deck_error_text(&error),
                    }
                }
                if retry_held {
                    ctx.schedule_control(
                        ctx.now() + Duration::from_millis(150),
                        ControlTimer::SetupArmRetry,
                    );
                } else if rearm && matches!(self.setup, SetupFlow::Choose(_)) {
                    return self.arm_setup_devices(Self::waiting_devices(ctx), ctx);
                }
                late.map_or_else(Task::none, |token| Self::cancel_identify_token(token, ctx))
            }
            Message::SetupControls(result) => {
                let SetupFlow::Configure(configure) = &mut self.setup else {
                    return Task::none();
                };
                let capacity = ctx
                    .deck()
                    .model()
                    .device(&configure.device)
                    .map_or(0, Self::setup_capacity);
                configure.loading_targets = false;
                configure.targets_arrived_at = Some(self.now);
                match *result {
                    Ok(result) => {
                        // Every row `control.list` returns, grouped
                        // outputs, inputs, mixes, each group in list order.
                        configure.targets = result
                            .controls
                            .as_slice()
                            .iter()
                            .map(|row| SetupTarget {
                                name: row.name().as_str().to_owned(),
                                // clone: the configuration state owns the selected daemon target.
                                value: ControlTargetInput(row.target().clone()),
                                selected: matches!(row.target(), ControlTarget::Output { .. })
                                    && row.monitored() == Some(true),
                            })
                            .collect();
                        configure.targets.sort_by_key(|target| {
                            crate::screens::control_desk::SetupTargetGroup::of(&target.value.0)
                        });
                        let mut selected = 0;
                        for target in &mut configure.targets {
                            if target.selected && selected < capacity {
                                selected += 1;
                            } else if target.selected {
                                target.selected = false;
                            }
                        }
                        if !configure.targets.iter().any(|target| target.selected)
                            && capacity > 0
                            && let Some(first) = configure.targets.first_mut()
                        {
                            first.selected = true;
                        }
                        configure.preview_target_count = configure
                            .targets
                            .iter()
                            .filter(|target| target.selected)
                            .count();
                    }
                    // Audio enumeration is an optional set-up enhancement.
                    // Keep the cached mix rows prepared on entry instead of
                    // turning a capture into a global Control Desk error.
                    Err(_error) => {}
                }
                self.send_setup_preview(ctx)
            }
            Message::SetupAuthoring(generation, operation, result) => {
                self.setup_authoring_result(generation, operation, *result, ctx)
            }
            Message::SetupPublishFailed {
                generation,
                device,
                error,
                discard,
            } => self.setup_publish_failed(generation, &device, error, *discard, ctx),
            Message::SetupRestorePath(result) => self.inspect_restore(result, ctx),
            Message::SetupRestoreInspected {
                device,
                request,
                path,
                result,
            } => self.restore_inspected(&device, request, path, *result, ctx),
            Message::SetupRestored(result) => match *result {
                Ok(reply) => {
                    let device = match &mut self.setup {
                        SetupFlow::Progress(progress) => {
                            progress.restore_status =
                                Some(crate::screens::backup_text::restored(&reply));
                            progress.complete(2, ctx.now());
                            // clone: Ready owns the restored device identifier.
                            Some(progress.device.clone())
                        }
                        _ => None,
                    };
                    device.map_or_else(Task::none, |device| {
                        self.confirm_setup_activation(device, ctx)
                    })
                }
                Err(error) => {
                    self.setup_failed(SetupOperation::Restore, deck_error_text(&error), ctx)
                }
            },
            Message::SetupInspected(result) => match *result {
                Ok(result) => {
                    if let SetupFlow::Progress(progress) = &mut self.setup {
                        progress.digest = Some(result.summary.archive_sha256);
                        progress.completed = 1;
                    }
                    self.run_setup_operation(SetupOperation::Initialize, ctx)
                }
                Err(error) => {
                    self.setup_failed(SetupOperation::Inspect, deck_error_text(&error), ctx)
                }
            },
            Message::SetupImportPath(result) => match result {
                Ok(path) => self.start_setup(Some(path), ctx),
                Err(error) => {
                    self.error = error;
                    Task::none()
                }
            },
            Message::ProfileDuplicated(generation, result) => {
                let notice =
                    result.as_ref().as_ref().ok().and_then(|result| {
                        super::super::SaveAsNotice::from_result(result, ctx.now())
                    });
                let task = self.mutated(generation, *result, ctx);
                if let Some(notice) = notice.filter(|notice| notice.is_current(ctx.deck())) {
                    ctx.schedule_control(notice.until, ControlTimer::SaveAsNotice);
                    self.save_as_notice = Some(Box::new(notice));
                }
                task
            }
            Message::Mutation(generation, result) => self.mutated(generation, *result, ctx),
            Message::Navigation(generation, result) => {
                if let Ok(result) = *result {
                    let _changed = ctx
                        .deck()
                        .model_mut()
                        .apply_authoring_result(generation, result);
                    self.sync(ctx)
                } else {
                    // A navigate error snaps back silently.
                    self.reject_navigation(ctx)
                }
            }
            Message::DeletePreview(result) => {
                self.busy = false;
                match *result {
                    Ok(preview) => {
                        self.error.clear();
                        self.delete_preview = Some(preview);
                        self.open_dialog(Dialog::DeleteProfile, ctx);
                    }
                    Err(error) => self.error = deck_error_text(&error),
                }
                Task::none()
            }
            Message::ModifiersChanged => {
                self.ctrl_held = ctx.modifiers().control();
                self.update_drag_refusal(ctx);
                self.refresh_footer(ctx);
                Task::none()
            }
            Message::PointerMoved(position) => {
                if self.container_drag.is_some() {
                    let _target = ctx.drag().move_collected(position);
                    self.update_drag_refusal(ctx);
                } else if self.control_drag.is_some() {
                    self.move_control_drag(position, ctx);
                } else if self.action_drag.is_some() {
                    self.move_action_drag(position, ctx);
                }
                self.refresh_footer(ctx);
                Task::none()
            }
            Message::Carousel(event) => self.carousel_event(event, ctx),
            Message::Key(index, event) => self.key_event(Selection::Key(index), event, ctx),
            Message::Strip(event) => self.strip_event(event, ctx),
            Message::Infobar(event) => self.infobar_event(event, ctx),
            Message::ContainerBack => {
                self.request_navigation(PendingNavigation::Container(ContainerCommand::Back), ctx)
            }
            Message::ContainerClose => self.request_navigation(
                PendingNavigation::Container(ContainerCommand::CloseButton),
                ctx,
            ),
            Message::ContainerChild(index) => self.request_navigation(
                PendingNavigation::Container(ContainerCommand::Select(index)),
                ctx,
            ),
            Message::ContainerTrayList(list) => self.request_navigation(
                PendingNavigation::Container(ContainerCommand::List(list)),
                ctx,
            ),
            Message::ContainerTraySlot(slot) => self.request_navigation(
                PendingNavigation::Container(ContainerCommand::Slot(slot)),
                ctx,
            ),
            Message::ContainerSlotContext { slot, anchor } => self.request_navigation(
                PendingNavigation::Container(ContainerCommand::ContextSlot { slot, anchor }),
                ctx,
            ),
            Message::ContainerKeyTile(index, event) => {
                self.container_key_tile_event(index, event, ctx)
            }
            Message::ContainerDialTile(index, event) => {
                self.container_dial_tile_event(index, event, ctx)
            }
            Message::ContainerAddTile(event) => match event {
                DeckKeyEvent::Tapped | DeckKeyEvent::Activated => self.add_stage_step(ctx),
                DeckKeyEvent::ContextRequested(anchor) => {
                    self.open_container_edit_menu(None, anchor, ctx);
                    Task::none()
                }
                DeckKeyEvent::FocusMove { horizontal, .. } if horizontal < 0 => {
                    self.leave_focused_landing_left(ctx)
                }
                DeckKeyEvent::FocusMove { vertical, .. } if vertical < 0 => {
                    self.leave_focused_landing_up(ctx)
                }
                _ => Task::none(),
            },
            Message::ContainerDialAddTile(event) => match event {
                StripEvent::Tapped(_) | StripEvent::Activated(_) => self.add_stage_step(ctx),
                StripEvent::ContextRequested { anchor, .. } => {
                    self.open_container_edit_menu(None, anchor, ctx);
                    Task::none()
                }
                StripEvent::FocusMove { horizontal, .. } if horizontal < 0 => {
                    self.leave_focused_landing_left(ctx)
                }
                StripEvent::FocusMove { vertical, .. } if vertical < 0 => {
                    if let Some(parent) = self.container_tray.as_ref().map(|tray| tray.parent) {
                        ctx.focus_control(crate::screens::control_desk::canvas_stop_focus(parent));
                    }
                    Task::none()
                }
                _ => Task::none(),
            },
            Message::ContainerChildEntry {
                tree,
                requested_at,
                turned,
            } => self.container_child_entry(&tree, requested_at, turned, ctx),
            Message::ControlEntry {
                tree,
                requested_at,
                tab,
            } => self.control_editor_entry(&tree, requested_at, tab, ctx),
            Message::ContainerFaces(generation, keys, result) => {
                if generation == self.container_face_generation {
                    match result {
                        Ok((revision, faces)) => {
                            self.container_faces_revision = revision;
                            self.container_faces = keys
                                .into_iter()
                                .zip(faces)
                                .filter_map(|(key, face)| face.map(|face| (key, face)))
                                .collect();
                        }
                        Err(_) => self.container_face_signature = None,
                    }
                }
                Task::none()
            }
            Message::ContainerTileCaption(index) => {
                let focus = self.container_child_focus(index, ctx);
                ctx.focus().pointer_focus(focus);
                self.select_container_tile(index, true, ctx)
            }
            Message::ContainerTileCaptionContext(index) => Self::caption_edit_menu(index),
            Message::ContainerSlotLabelContext(slot) => Self::slot_label_edit_menu(slot),
            Message::ContainerTileHovered(index, hovered) => {
                // The pointer's attention is its own: leaving a tile hands
                // the selected tile's caption back its pass.
                if hovered {
                    self.container_caption_hover = Some(Box::new((index, ctx.now())));
                } else if self
                    .container_caption_hover
                    .as_deref()
                    .is_some_and(|(hovered, _)| *hovered == index)
                {
                    self.container_caption_hover = None;
                }
                Task::none()
            }
            Message::ContainerAddHovered(target, hovered) => {
                if hovered {
                    self.container_add_hover = Some(Box::new((target, ctx.now())));
                } else if self
                    .container_add_hover
                    .as_deref()
                    .is_some_and(|(hovered, _)| *hovered == target)
                {
                    self.container_add_hover = None;
                }
                Task::none()
            }
            Message::ContainerTrayRowScrolled(offset) => {
                self.container_tray_scroll_x = offset.max(0.0);
                Task::none()
            }
            Message::ContainerSwitchScrolled(list, offset) => {
                self.container_switch_scroll_x.insert(list, offset.max(0.0));
                Task::none()
            }
            Message::ContainerAutoScrolled(list, offset) => {
                if let Some(list) = list {
                    self.container_switch_scroll_x.insert(list, offset.max(0.0));
                } else {
                    self.container_tray_scroll_x = offset.max(0.0);
                }
                Task::none()
            }
            Message::ContainerAudioChanged => {
                if self.container_tray.is_some() {
                    self.rebuild_action_tree(ctx);
                    return self.request_container_faces(ctx);
                }
                Task::none()
            }
            Message::ContainerFacesChanged => {
                if self.container_tray.is_some() {
                    self.container_face_signature = None;
                    return self.request_container_faces(ctx);
                }
                Task::none()
            }
            Message::Rail(event) => {
                let (tab, pointer) = match event {
                    RailEvent::TabClicked(RailTab::Keys) => (ActionTab::Keys, true),
                    RailEvent::TabClicked(RailTab::Dials) => (ActionTab::Dials, true),
                    RailEvent::TabClicked(RailTab::Infobar) => (ActionTab::Infobar, true),
                    RailEvent::TabRequested(RailTab::Keys) => (ActionTab::Keys, false),
                    RailEvent::TabRequested(RailTab::Dials) => (ActionTab::Dials, false),
                    RailEvent::TabRequested(RailTab::Infobar) => (ActionTab::Infobar, false),
                };
                self.open_actions(tab, pointer, ctx)
            }
            Message::ActionsTab(value) => {
                let tab = match value.as_str() {
                    "dials" => ActionTab::Dials,
                    "infobar" => ActionTab::Infobar,
                    _ => ActionTab::Keys,
                };
                if !ctx.drag().is_dragging() && self.action_tab != tab {
                    self.clear_action_picker();
                    self.action_tab = tab;
                    self.rebuild_action_tree(ctx);
                }
                Task::none()
            }
            Message::AssignHighlighted => self
                .action_focus
                .or_else(|| {
                    ctx.focus()
                        .focused()
                        .and_then(crate::screens::control_desk::action_row_index)
                })
                .map_or_else(Task::none, |index| {
                    self.action_tree_event(TreeEvent::Placed(index), ctx)
                }),
            Message::CloseActions => {
                self.close_actions(ctx);
                Task::none()
            }
            Message::Undo => self.history(false, ctx),
            Message::RequestRemove => {
                let target = self.keyboard_target(ctx);
                self.request_remove(target, ctx)
            }
            Message::RequestDeleteProfile => self.preview_delete_profile(ctx),
            Message::ToggleDeviceDrawer => {
                self.device_drawer_open = !self.device_drawer_open;
                Task::none()
            }
            Message::AddVirtual => {
                self.settings_request = Some(SettingsRequest::AddVirtual);
                Task::none()
            }
            Message::SelectDevice(device) => {
                self.request_navigation(PendingNavigation::Device(device), ctx)
            }
            Message::DrawerDeviceSettings => {
                self.route_sheet = ctx.deck().shown().cloned().map(RouteSheet::DeviceSettings);
                Task::none()
            }
            Message::DrawerPlugins => {
                self.route_sheet = Some(RouteSheet::Plugins);
                Task::none()
            }
            Message::OpenProfilesScreen => {
                self.request_deck_profiles(ctx);
                Task::none()
            }
            Message::VirtualSurface(visible) => self.set_virtual_surface(visible, ctx),
            Message::VirtualSurfaceStatus(device, seq, status) => {
                let answered = self.virtual_surface_status_pending.as_ref().is_some_and(
                    |(pending, pending_seq)| pending == &device && *pending_seq == seq,
                );
                if answered {
                    self.virtual_surface_status_pending = None;
                    if ctx.deck().shown() == Some(&device) {
                        self.virtual_surface_status = Some((device, status));
                    }
                }
                Task::none()
            }
            Message::VirtualSurfacePolled(device, started, status) => {
                // The desk's own query (after a deck change or its action)
                // is newer than a poll that started no later: it wins,
                // whether or not it has answered yet.
                let asked = self
                    .virtual_surface_status_pending
                    .as_ref()
                    .is_some_and(|(pending, _)| pending == &device);
                let older = self
                    .virtual_surface_asked_at
                    .as_ref()
                    .is_some_and(|(acted, at)| acted == &device && started <= *at);
                if !asked && !older && ctx.deck().shown() == Some(&device) {
                    self.virtual_surface_status = Some((device, status));
                }
                Task::none()
            }
            Message::VirtualSurfaceStarted(device, result) => {
                self.busy = false;
                // clone: another task may still retain the shared worker result.
                match Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone()) {
                    Ok(status) => {
                        self.virtual_surface_status = Some((device.clone(), status)); // clone: status and visibility completion share the target id.
                        self.write_virtual_visibility(device, true, ctx)
                    }
                    Err(error) => {
                        self.error = format!("Could not start the on-screen deck. {error}");
                        self.refresh_virtual_surface_status_for(device, ctx)
                    }
                }
            }
            Message::VirtualSurfaceWritten(generation, device, result) => {
                self.busy = false;
                // clone: another task may still retain the shared worker result.
                match Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone()) {
                    Ok(reply) => {
                        self.error.clear();
                        let _applied = ctx
                            .deck()
                            .model_mut()
                            .apply_reply(generation, DeckCoreNotification::DeviceChanged(reply));
                    }
                    Err(error) => self.error = error,
                }
                self.refresh_virtual_surface_status_for(device, ctx)
            }
            Message::OpenSaveAs => {
                if !self.busy && Self::menu_selected(SelectKind::Profile, ctx.deck()).is_some() {
                    self.open_dialog(Dialog::SaveAs, ctx);
                }
                Task::none()
            }
            Message::CloseDialog => {
                if self.dialog() == Some(Dialog::PageBackground) {
                    self.close_appearance_dialog(ctx)
                } else {
                    self.close_dialog(ctx);
                    Task::none()
                }
            }
            Message::ConfirmDialog => self.confirm(ctx),
            Message::SaveAsName(name) => {
                self.save_as_name = name;
                Task::none()
            }
            Message::SaveAsAccepted(name) => {
                self.save_as_name = name;
                self.confirm(ctx)
            }
            Message::ActionSearch(search) => {
                self.action_search = search;
                self.rebuild_action_tree(ctx);
                Task::none()
            }
            Message::ActionTree(event) => self.action_tree_event(event, ctx),
            Message::OpenDeviceSelect(anchor) => {
                if self.deck_switch.is_none() {
                    // clone: the pending chooser owns the source hint.
                    self.deck_switch_footer_snapshot = Some(self.footer_hint.clone());
                }
                self.open_select(SelectKind::Device, anchor, ctx);
                Task::none()
            }
            Message::OpenProfileSelect(anchor) => {
                self.open_select(SelectKind::Profile, anchor, ctx);
                Task::none()
            }
            Message::OpenEditMenu(anchor) => {
                self.open_edit_menu(anchor, ctx);
                Task::none()
            }
            Message::EditMenu(event) => self.edit_menu_event(event, ctx),
            Message::SelectMenu(event) => self.select_menu_event(event, ctx),
            Message::TouchStripChosen(choice) => self.choose_touch_strip(choice, ctx),
            Message::CloseTouchPicker => {
                self.close_touch_picker(ctx);
                Task::none()
            }
            Message::ClearAppearance => self.clear_appearance(ctx),
            Message::CopySelection => {
                self.copy_selection(ctx);
                Task::none()
            }
            Message::Paste => self.paste(ctx),
            Message::DecodedFaces {
                signature,
                current,
                incremental,
                decoded,
                failed,
            } => {
                let current_signature = signature == self.faces.signature();
                // A batch may have captured this table before its images decoded.
                if current_signature && !decoded.is_empty() {
                    self.faces.advance_decoded_generation();
                }
                self.apply_decoded_faces(&current, decoded);
                let incremental = incremental && failed.is_empty();
                for (digest, error, slot, device) in failed {
                    // clone: the failure set retains the digest while the warning prints it.
                    if self.faces.mark_decode_failed(digest.clone()) {
                        tracing::warn!(
                            %error,
                            %digest,
                            slot,
                            device = %device.as_str(),
                            "could not decode a live deck face"
                        );
                    }
                }
                if current_signature {
                    self.update_face_readiness(false, ctx);
                    return self
                        .faces
                        .current_page()
                        .map(str::to_owned)
                        .map_or_else(Task::none, |page| {
                            self.refresh_for_table(Some(&page), true, false, incremental, ctx)
                        });
                }
                Task::none()
            }
            Message::TouchPreviews { token, result } => {
                if self.touch_previews_token.as_deref() != Some(token.as_str()) {
                    return Task::none();
                }
                if let Some((key, previews)) = result {
                    self.touch_previews = previews;
                    self.touch_previews_digest = Some(key);
                }
                Task::none()
            }
            Message::AppearanceFit(value) => {
                if let Some(fit) = parse_fit(&value)
                    && fit != self.appearance.fit
                {
                    self.appearance.fit = fit;
                    self.schedule_appearance_preview(ctx);
                }
                Task::none()
            }
            Message::OpenColourPicker => {
                self.open_colour_picker(ctx);
                Task::none()
            }
            Message::ColourPicker(event) => {
                self.colour_event(event, ctx);
                Task::none()
            }
            Message::ClearAppearanceImage => {
                self.appearance.asset = None;
                self.schedule_appearance_preview(ctx);
                Task::none()
            }
            Message::ChooseAppearanceImage => {
                let entry = self.dialog.as_ref().map(|(_, entry)| entry.clone()); // clone: the native-child request owns its overlay id.
                ctx.choose_file(FileDialogKind::PageBackgroundImage, entry);
                Task::none()
            }
            Message::AppearancePath(path) => self.import_appearance_path(path, ctx),
            Message::AppearanceAsset(result) => {
                match *result {
                    Ok(result) => {
                        self.appearance.asset = Some(result.asset.parts().asset.clone()); // clone: the draft keeps the imported content address.
                        if matches!(self.appearance.fit, Fit::Fill | Fit::Stretch | Fit::Tile) {
                            self.appearance.colour = ColorOrTheme::Hex(Neutral::black());
                        }
                        self.schedule_appearance_preview(ctx);
                    }
                    Err(error) => self.error = deck_error_text(&error),
                }
                Task::none()
            }
            Message::ApplyAppearance => self.apply_appearance(ctx),
            Message::Previewed(generation, result) => {
                if generation != self.appearance_preview_generation {
                    return Task::none();
                }
                match *result {
                    Ok(result) => Self::decode_preview(generation, result),
                    Err(error) => {
                        self.error = deck_error_text(&error);
                        Task::none()
                    }
                }
            }
            Message::PreviewFaces(generation, faces) => {
                if generation == self.appearance_preview_generation {
                    self.preview_faces =
                        (self.dialog() == Some(Dialog::PageBackground)).then_some(faces);
                }
                Task::none()
            }
            Message::CarouselRasters {
                generation,
                current,
                result,
            } => {
                let current_generation = current
                    && self
                        .carousel_counters
                        .current_raster_generation
                        .load(Ordering::Acquire)
                        == generation;
                let completed = current_generation
                    .then(|| self.carousel_current_raster_pending.take())
                    .flatten();
                let newer_table_waiting = completed.as_ref().is_some_and(|pending| {
                    self.faces.table_generation(&pending.page) != pending.table_generation
                        || self.faces.control_signature(&pending.page) != pending.controls
                });
                let superseded_without_replacement = current
                    && !current_generation
                    && self.carousel_current_raster_pending.is_none();
                let mut refresh_after_completion =
                    !current || newer_table_waiting || superseded_without_replacement;
                match result {
                    Some(CarouselRasterBatch::All {
                        signature,
                        mut pages,
                        slot,
                        failures,
                    }) if !current
                        && self
                            .carousel_counters
                            .raster_generation
                            .load(Ordering::Acquire)
                            == generation
                        && self.carousel_raster_pending.as_ref() == Some(&signature) =>
                    {
                        let installed_page = !pages.is_empty();
                        if installed_page {
                            let signature_pages = signature
                                .pages
                                .iter()
                                .map(|page| page.id.as_str())
                                .collect::<BTreeSet<_>>();
                            Arc::make_mut(&mut self.carousel_rasters)
                                .retain(|page, _| signature_pages.contains(page.as_str()));
                            self.carousel_raster_inputs
                                .retain(|page, _| signature_pages.contains(page.as_str()));
                            self.dirty_carousel_rasters
                                .retain(|page| signature_pages.contains(page.as_str()));
                            if self
                                .carousel_raster_signature
                                .as_ref()
                                .is_some_and(|recorded| recorded != &signature)
                            {
                                self.carousel_raster_signature = None;
                            }
                        }
                        let mut skipped_theme_page = false;
                        for (page, mut incoming) in std::mem::take(Arc::make_mut(&mut pages)) {
                            if self.theme_frame_hold.as_ref().is_some_and(|hold| {
                                (hold.skin_ready || hold.table_waiting) && hold.page == page
                            }) {
                                skipped_theme_page = true;
                                continue;
                            }
                            let keep_live =
                                self.faces.held(&page)
                                    && self.carousel_rasters.get(&page).is_some_and(|existing| {
                                        match (existing.source(), incoming.source()) {
                                            (
                                                RasterSource::Live { .. },
                                                RasterSource::Authoring,
                                            ) => true,
                                            (
                                                RasterSource::Live {
                                                    generation: existing,
                                                    ..
                                                },
                                                RasterSource::Live {
                                                    generation: incoming,
                                                    ..
                                                },
                                            ) => existing > incoming,
                                            _ => false,
                                        }
                                    });
                            if keep_live && let Some(raster) = self.carousel_rasters.get(&page) {
                                incoming = Arc::clone(raster); // clone: the merged map retains the newer immutable live raster.
                            }
                            if !keep_live {
                                self.carousel_raster_inputs.insert(
                                    page.clone(), // clone: the raster and input maps own the page identity.
                                    CarouselRasterInputs::from(&signature),
                                );
                                self.dirty_carousel_rasters.remove(&page);
                            }
                            Arc::make_mut(&mut self.carousel_rasters).insert(page, incoming);
                        }
                        if slot.is_some() {
                            self.new_page_raster = slot;
                        }
                        self.carousel_raster_pending = None;
                        ctx.cancel_control(ControlTimer::CarouselRasterRetry);
                        if failures.is_empty() && !skipped_theme_page {
                            self.carousel_raster_signature = Some(signature);
                            self.carousel_raster_retry = None;
                        } else if failures.is_empty() {
                            // The held current page was deliberately omitted,
                            // so this signature is not complete. Releasing the
                            // one-second bound must be able to compose it.
                            self.carousel_raster_signature = None;
                            self.carousel_raster_retry = None;
                        } else {
                            let previous = self
                                .carousel_raster_retry
                                .take()
                                .filter(|retry| retry.signature == signature);
                            let attempts = previous
                                .as_ref()
                                .map_or(1, |retry| retry.attempts.saturating_add(1))
                                .min(CAROUSEL_RASTER_MAX_ATTEMPTS);
                            let mut reported_retry_kinds = previous
                                .map_or_else(BTreeSet::new, |retry| retry.reported_retry_kinds);
                            let kinds = failures
                                .values()
                                .copied()
                                .collect::<BTreeSet<CarouselRasterFailure>>();
                            if attempts < CAROUSEL_RASTER_MAX_ATTEMPTS {
                                for kind in &kinds {
                                    if reported_retry_kinds.insert(*kind) {
                                        let missing = failures
                                            .values()
                                            .filter(|failure| *failure == kind)
                                            .count();
                                        #[cfg(test)]
                                        self.carousel_counters
                                            .retry_debug_log_decisions
                                            .fetch_add(1, Ordering::Relaxed);
                                        tracing::debug!(
                                            outcome = kind.as_str(),
                                            missing,
                                            attempt = attempts,
                                            "retrying incomplete carousel raster batch"
                                        );
                                    }
                                }
                                ctx.schedule_control(
                                    ctx.now() + CAROUSEL_RASTER_RETRY_DELAY,
                                    ControlTimer::CarouselRasterRetry,
                                );
                            } else {
                                for kind in kinds {
                                    let missing = failures
                                        .values()
                                        .filter(|failure| **failure == kind)
                                        .count();
                                    #[cfg(test)]
                                    self.carousel_counters
                                        .retry_warn_log_decisions
                                        .fetch_add(1, Ordering::Relaxed);
                                    tracing::warn!(
                                        outcome = kind.as_str(),
                                        missing,
                                        attempts,
                                        "carousel raster batch attempts exhausted"
                                    );
                                }
                            }
                            self.carousel_raster_retry = Some(CarouselRasterRetry {
                                signature,
                                attempts,
                                missing: failures.into_keys().collect(),
                                reported_retry_kinds,
                                ready: false,
                            });
                        }
                    }
                    Some(CarouselRasterBatch::Current {
                        signature,
                        page,
                        raster,
                    }) if current && current_generation => {
                        let theme_waiting = self.theme_frame_hold.as_ref().is_some_and(|hold| {
                            if hold.skin_ready {
                                signature.table_theme.as_ref() != Some(&hold.expected)
                            } else {
                                signature.table_theme.as_ref() == Some(&hold.expected)
                            }
                        });
                        // A page raster never loses
                        // resolved slots for an unchanged control set. The
                        // generation guard above already makes this the
                        // newest table's composition; table generations
                        // restart on a scope reset, so they are not compared.
                        let regresses = self.carousel_rasters.get(&page).is_some_and(|existing| {
                            match (existing.source(), raster.source()) {
                                (
                                    RasterSource::Live {
                                        unresolved: held,
                                        controls: held_controls,
                                        ..
                                    },
                                    RasterSource::Live {
                                        unresolved,
                                        controls,
                                        ..
                                    },
                                ) => unresolved > held && controls == held_controls,
                                _ => false,
                            }
                        });
                        if !regresses && !theme_waiting {
                            refresh_after_completion = true;
                            if self
                                .carousel_raster_signature
                                .as_ref()
                                .is_some_and(|recorded| recorded != &signature)
                            {
                                self.carousel_raster_signature = None;
                            }
                            self.carousel_raster_inputs.insert(
                                page.clone(), // clone: the raster and input maps own the page identity.
                                CarouselRasterInputs::from(&signature),
                            );
                            let newest_table = matches!(
                                raster.source(),
                                RasterSource::Live {
                                    generation,
                                    controls,
                                    ..
                                } if *generation == self.faces.table_generation(&page).unwrap_or_default()
                                    && *controls == self.faces.control_signature(&page)
                            );
                            if newest_table {
                                self.dirty_carousel_rasters.remove(&page);
                            }
                            Arc::make_mut(&mut self.carousel_rasters).insert(page, raster);
                            let releases_theme_hold =
                                self.theme_frame_hold.as_ref().is_some_and(|hold| {
                                    hold.skin_ready
                                        && signature.table_theme.as_ref() == Some(&hold.expected)
                                });
                            if releases_theme_hold && self.theme_frame_hold.take().is_some() {
                                ctx.cancel_control(ControlTimer::ThemeFrame);
                            }
                        }
                    }
                    _ => {}
                }
                let switch_ready = self.deck_switch.as_ref().is_some_and(|switch| {
                    ctx.deck().model().faces.contains_key(&switch.target)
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
                // A current completion settles a deferred move whether the
                // refresh succeeded or failed, so a gesture is never lost or
                // replayed later by an unrelated refresh.
                let deferred =
                    if current_generation && let Some(event) = self.dirty_carousel_event.take() {
                        self.apply_carousel_event(event, ctx)
                    } else {
                        Task::none()
                    };
                // A theme hold may deliberately reject this composition
                // until the matching skin or table arrives. Those events
                // call the refresh path themselves; immediately retrying the
                // same held inputs would form an unbounded compose loop.
                let refresh = if self.theme_frame_hold.is_some() || !refresh_after_completion {
                    Task::none()
                } else {
                    self.refresh_dirty_front_raster(ctx)
                };
                // A superseded compose that no replacement follows settles its
                // move on the held plane, as a gesture with no compose does.
                let superseded_move = if superseded_without_replacement
                    && self.carousel_current_raster_pending.is_none()
                    && let Some(event) = self.dirty_carousel_event.take()
                {
                    self.apply_carousel_event(event, ctx)
                } else {
                    Task::none()
                };
                Task::batch([deferred, refresh, superseded_move])
            }
        }
    }
}
