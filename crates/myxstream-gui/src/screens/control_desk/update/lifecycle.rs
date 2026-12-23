//! Timers, restore flow and virtual-surface lifecycle methods.

use crate::screens::control_desk::setup::SetupRestoreConfirmation;

use super::{
    Arc, AtLeastOne, AuthoringResult, ClientError, ClientPath, ControlDesk, ControlTimer, Cover,
    DeviceId, Dialog, Duration, EditOp, FocusId, Generation, Message, Patch, RootCtx, SETUP_OPEN,
    SETUP_PRIMARY, SettingsRequest, SetupChoice, SetupFlow, Source, Task, UpdateSettings,
    UpdateSettingsParams, VirtualSurfacePatch, backup, deck_error_text, virtual_deck,
};

impl ControlDesk {
    #[expect(
        clippy::too_many_lines,
        reason = "the timer dispatcher keeps each bounded Control Desk deadline explicit"
    )]
    pub(super) fn timer(&mut self, timer: ControlTimer, ctx: &mut RootCtx<'_>) -> Task<Message> {
        self.now = ctx.now();
        match timer {
            ControlTimer::Preview => {
                if self.appearance.preview_at.is_some_and(|at| ctx.now() >= at)
                    && self.dialog() == Some(Dialog::PageBackground)
                {
                    self.appearance.preview_at = None;
                    self.preview_page(true, ctx)
                } else {
                    Task::none()
                }
            }
            ControlTimer::Notice => {
                if self.notice_until.is_some_and(|at| ctx.now() >= at) {
                    self.notice_until = None;
                    self.operation_notice.clear();
                }
                Task::none()
            }
            ControlTimer::SaveAsNotice => {
                if self
                    .save_as_notice
                    .as_ref()
                    .is_some_and(|notice| ctx.now() >= notice.until)
                {
                    self.save_as_notice = None;
                }
                Task::none()
            }
            ControlTimer::Hold => {
                let Some(page) = self.carousel.poll_hold(ctx.now()) else {
                    return Task::none();
                };
                let effects =
                    self.carousel
                        .request_page(&self.slots, &page, Source::DragHold, ctx.now());
                self.effects(effects, ctx)
            }
            ControlTimer::Assign => self.commit_assign(ctx),
            ControlTimer::SetupReady => {
                let ready = match &self.setup {
                    SetupFlow::Progress(progress)
                        if progress.activation_confirmed_at.is_some_and(|at| {
                            ctx.now().saturating_duration_since(at) >= Duration::from_secs(2)
                        }) =>
                    {
                        Some((
                            progress.device.clone(),       // clone: ready state owns the selected device.
                            progress.display_name.clone(), // clone: ready state owns its visible device name.
                            progress.profile.clone(), // clone: Ready resolves its copy after Progress is replaced.
                            progress.live_since,
                            progress.restore_status.clone(), // clone: Ready owns the restore status after Progress is replaced.
                        ))
                    }
                    _ => None,
                };
                if let Some((device, display_name, profile, live_since, restore_status)) = ready {
                    let profile_name =
                        Self::setup_profile_name(&device, profile.as_ref(), ctx.deck());
                    self.setup_transition = Some(crate::screens::control_desk::SetupTransition {
                        route: crate::screens::control_desk::SetupTransitionRoute::Column,
                        started: ctx.now(),
                    });
                    self.setup = SetupFlow::Ready {
                        device,
                        display_name,
                        profile_name,
                        restore_status,
                        live_since,
                    };
                    ctx.focus_control(FocusId(SETUP_OPEN.to_owned()));
                }
                Task::none()
            }
            ControlTimer::SetupArmRetry => {
                if !self.setup_arm.in_flight
                    && matches!(&self.setup, SetupFlow::Choose(chooser) if chooser.token.is_none())
                {
                    self.arm_setup_devices(Self::waiting_devices(ctx), ctx)
                } else {
                    Task::none()
                }
            }
            ControlTimer::FaceReady => Task::none(),
            ControlTimer::CarryExpiry => self.expire_carried_faces(ctx),
            ControlTimer::CarouselRasterRetry => {
                if let Some(retry) = &mut self.carousel_raster_retry {
                    retry.ready = true;
                }
                self.rebuild_carousel_rasters(ctx)
            }
            ControlTimer::DeckSwitch => {
                if let Some(switch) = self.deck_switch.take() {
                    if ctx.deck().shown() != Some(&switch.target) {
                        return Task::none();
                    }
                    self.deck_switch_fallback = Some(switch.target);
                    self.slots = crate::screens::control_desk::with_new_page_slot(&[]);
                    self.carousel = crate::screens::control_desk::Carousel::new(
                        &self.slots,
                        "",
                        ctx.skin().motion(),
                    );
                    self.carousel_scope = None;
                    self.reset_carousel_raster_state(ctx);
                    self.cover = Cover::Hidden;
                    self.sync(ctx)
                } else {
                    Task::none()
                }
            }
            ControlTimer::ThemeFrame => {
                if let Some(hold) = self.theme_frame_hold.take() {
                    self.theme_frame_timed_out =
                        Some(crate::screens::control_desk::ThemeFrameStatus {
                            device: hold.device,
                            digest: hold.expected,
                        });
                    self.rebuild_carousel_rasters(ctx)
                } else {
                    Task::none()
                }
            }
            ControlTimer::NewTileRing => {
                if self.new_tile_motion.as_ref().is_some_and(|motion| {
                    ctx.now().saturating_duration_since(motion.started)
                        >= Duration::from_millis(600)
                }) {
                    self.new_tile_motion = None;
                }
                Task::none()
            }
        }
    }

    /// `deck.backup.inspectDevice` for the chosen
    /// backup, still on Configure.
    pub(super) fn inspect_restore(
        &mut self,
        path: Result<ClientPath, String>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let SetupFlow::Configure(configure) = &mut self.setup else {
            return Task::none();
        };
        if configure.choice != SetupChoice::Restore || configure.restore_confirmation.is_some() {
            return Task::none();
        }
        let path = match path {
            Ok(path) => path,
            Err(error) => {
                configure.restore_error = Some(error);
                return Task::none();
            }
        };
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::none();
        };
        self.restore_requests = self.restore_requests.wrapping_add(1);
        let request = self.restore_requests;
        configure.restore_request = Some(request);
        let device = configure.device.clone(); // clone: the reply names the deck it was made for.
        let params = backup::DevicePathParams {
            device_id: configure.device.clone(), // clone: the inspection request owns the target id.
            path: path.clone(), // clone: the reply carries the path on to the restore.
        };
        Task::perform(
            async move { handle.call_long::<backup::InspectDevice>(params).await },
            move |result| Message::SetupRestoreInspected {
                device,
                request,
                path,
                result: Box::new(result),
            },
        )
    }

    /// An incompatible or unreadable backup says why inside its card
    /// and stays on Configure. Included plugin settings require confirmation.
    pub(super) fn restore_inspected(
        &mut self,
        device: &DeviceId,
        request: u64,
        path: ClientPath,
        result: Result<backup::InspectionResult, ClientError>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let SetupFlow::Configure(configure) = &mut self.setup else {
            return Task::none();
        };
        // Only the reply to this Configure's live request applies: a late
        // reply for another deck, or one superseded by Back or a card
        // change, never restores.
        if configure.choice != SetupChoice::Restore
            || &configure.device != device
            || configure.restore_request != Some(request)
        {
            return Task::none();
        }
        configure.restore_request = None;
        match result {
            Ok(result) => {
                let inspection = result.inspection.parts();
                if !inspection.compatible {
                    configure.restore_error = Some(format!(
                        "This backup is for a {}",
                        inspection.source_model.as_str()
                    ));
                    return Task::none();
                }
                configure.restore_error = None;
                let digest = inspection.archive_sha256.clone(); // clone: the restore binds the inspected bytes.
                if let Some(plugins) = result.plugin_settings_disclosure() {
                    configure.restore_confirmation = Some(SetupRestoreConfirmation {
                        path,
                        digest,
                        plugins,
                    });
                    ctx.focus_control(FocusId("controlSetupRestoreCancel".to_owned()));
                    Task::none()
                } else {
                    self.start_restore(path, digest, ctx)
                }
            }
            Err(error) => {
                configure.restore_error = Some(deck_error_text(&error));
                Task::none()
            }
        }
    }

    pub(super) fn finish_restore_confirmation(
        &mut self,
        confirm: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Option<Task<Message>> {
        let SetupFlow::Configure(configure) = &mut self.setup else {
            return None;
        };
        let pending = configure.restore_confirmation.take()?;
        if confirm {
            Some(self.start_restore(pending.path, pending.digest, ctx))
        } else {
            ctx.focus_control(FocusId(SETUP_PRIMARY.to_owned()));
            Some(Task::none())
        }
    }

    /// The reverse glide from the workbench into the chooser
    /// ring, offering every waiting deck. Whether the chooser opened.
    pub(super) fn open_setup_chooser(&mut self, ctx: &mut RootCtx<'_>) -> bool {
        let waiting = Self::waiting_devices(ctx);
        if waiting.is_empty() {
            return false;
        }
        let workbench_kind = {
            let deck = ctx.deck();
            deck.shown()
                .and_then(|shown| deck.model().device(shown))
                .and_then(Self::setup_kind)
        };
        let Some(workbench_kind) = workbench_kind else {
            return false;
        };
        self.setup_origin_device = Self::prepared_shown_device(ctx.deck());
        self.setup_offered.extend(waiting.iter().cloned());
        let workbench_selection = (self.selection, self.selection_active);
        self.prepare_setup_entry(ctx);
        // Frame zero is the settled workbench. Retain its visual
        // selection until the first transition tick, while all
        // workbench-owned editor state is already gone.
        self.selection = workbench_selection.0;
        self.selection_active = workbench_selection.1;
        self.setup = SetupFlow::Choose(crate::screens::control_desk::SetupChooser {
            index: 0,
            target_index: 0,
            order: waiting,
            position_from: 0.0,
            position_target: 0.0,
            rest_since: ctx.now(),
            entry_started: ctx.now(),
            rotation_started: None,
            rotation_duration: crate::screens::control_desk::SETUP_ROTATION,
            hovered: false,
            pointer_resume_focus_revision: None,
            token: None,
            token_observed: false,
            focus: None,
        });
        self.setup_transition = Some(crate::screens::control_desk::SetupTransition {
            route: crate::screens::control_desk::SetupTransitionRoute::Chooser { workbench_kind },
            started: ctx.now(),
        });
        self.refresh_chrome_skin(ctx.skin());
        self.cover = Cover::Unprepared;
        self.setup_entry_focus_pending = ctx.workspace() != crate::app::Workspace::Control;
        true
    }

    /// Settings → Deck Devices' **Add as
    /// new deck** for a connected deck that is not set up. It takes the
    /// captured-press route: the chooser opens, its ring turns to
    /// that deck, then Configure opens for it.
    pub(super) fn setup_add_as_new(
        &mut self,
        device: DeviceId,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if !Self::waiting_devices(ctx).contains(&device) {
            return Task::none();
        }
        if matches!(self.setup, SetupFlow::Inactive) && !self.open_setup_chooser(ctx) {
            let waiting = Self::waiting_devices(ctx);
            self.setup_origin_device = Self::prepared_shown_device(ctx.deck());
            self.setup_offered.extend(waiting.iter().cloned());
            self.prepare_setup_entry(ctx);
            self.setup = SetupFlow::Choose(crate::screens::control_desk::SetupChooser {
                index: 0,
                target_index: 0,
                order: waiting,
                position_from: 0.0,
                position_target: 0.0,
                rest_since: ctx.now(),
                entry_started: ctx.now(),
                rotation_started: None,
                rotation_duration: crate::screens::control_desk::SETUP_ROTATION,
                hovered: false,
                pointer_resume_focus_revision: None,
                token: None,
                token_observed: false,
                focus: None,
            });
        }
        if !matches!(self.setup, SetupFlow::Choose(_)) {
            return Task::none();
        }
        self.setup_entry_focus_pending = false;
        self.begin_setup_focus(device, 0, true, ctx)
    }

    /// An authoring mutation's reply (R-LIVE, R-INIT, R-MANAGE).
    #[expect(
        clippy::too_many_lines,
        reason = "mutation settlement keeps its commit, error and follow-up state transitions together"
    )]
    pub(super) fn mutated(
        &mut self,
        generation: Generation,
        result: Result<AuthoringResult, ClientError>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let enter_placed_editor = std::mem::take(&mut self.pending_placement_enter_editor);
        let placement_reply =
            enter_placed_editor || self.pending_assign.is_some() || self.submitted;
        self.busy = false;
        self.submitted = false;
        self.clear_progress_notice(crate::screens::control_desk::INFOBAR_COPY_NOTICE);
        self.clear_progress_notice(crate::screens::control_desk::TOUCH_STRIP_COPY_NOTICE);
        if self
            .pending_cross_move
            .as_ref()
            .is_some_and(|cross| cross.generation != generation)
        {
            self.pending_cross_move = None;
        }
        if self
            .pending_drop_refusal
            .is_some_and(|(_, pending_generation)| pending_generation != generation)
        {
            self.pending_drop_refusal = None;
        }
        let mut created = None;
        let committed = result.is_ok();
        let removal_close_requested = std::mem::take(&mut self.pending_container_removal_close);
        if removal_close_requested {
            if committed {
                self.promote_container_removal_close = true;
            } else {
                self.retain_container_removal_editor = false;
            }
        }
        let cross_pending = self.pending_cross_move.is_some();
        // Only a drop that touched a container is a tray refusal; a plain
        // placement keeps the ordinary error.
        let drop_refusal_target = self.pending_drop_refusal.map(|(target, _)| target);
        let tray_write = self
            .container_tray
            .as_ref()
            .is_some_and(|tray| tray.pending_selected.is_some());
        self.settle_stage_selection(committed);
        let after_commit = self.navigation_after_commit.take();
        let undo_pending = std::mem::take(&mut self.undo_pending);
        let tray_history = self.pending_tray_history.take();
        let removal_history = self.pending_removal_history.take();
        let container_removal = self.pending_container_removal.take();
        let container_removal_reply = container_removal.is_some();
        let mut removal_confirmation = None;
        let mut stage_to_open = None;
        let mut animate_opened_tile = false;
        let enter_inserted_editor = std::mem::take(&mut self.pending_container_enter_editor);
        let keep_insert_library = self.pending_container_focus_tile
            && self.release_editor_for_actions
            && ctx.window_size().width >= crate::screens::control_editor::SIDE_EDITOR_MIN_WIDTH;
        match result {
            Ok(result) => {
                self.pending_drop_refusal = None;
                if !cross_pending {
                    ctx.drag().clear_released();
                }
                self.error.clear();
                let result_changed = result.changed;
                let unchanged_undo = undo_pending && !result_changed;
                self.preserve_pin_on_sync |= placement_reply && self.pinned.is_some();
                let raster_seed = self.created_raster_seed.take();
                let seed_source_raster = raster_seed
                    .as_ref()
                    .and_then(|seed| match seed {
                        crate::screens::control_desk::CreatedRasterSeed::Empty => None,
                        crate::screens::control_desk::CreatedRasterSeed::Duplicate(page) => {
                            Some(page.as_str())
                        }
                    })
                    .and_then(|page| self.carousel_rasters.get(page))
                    .map(Arc::clone); // clone: a duplicate can reuse the source pixels before the model moves.
                // The desk moves to a created page. The desk
                // shows the live page, so it follows with R-NAV.
                created.clone_from(&result.created.page_id); // clone: the follow-up owns the new page id.
                let created_page = created.as_ref().and_then(|created| {
                    result.profiles.as_slice().iter().find_map(|profile| {
                        let parts = profile.parts();
                        let layout = &parts.layout;
                        let pages = layout.parts().pages.as_slice();
                        pages.iter().find(|page| page.id == *created).map(|page| {
                            (
                                // clone: the seed owns the page after the model takes the result.
                                page.clone(),
                                crate::screens::control_desk::page_position(pages, page),
                            )
                        })
                    })
                });
                let _changed = ctx
                    .deck()
                    .model_mut()
                    .apply_authoring_result(generation, result);
                if undo_pending
                    && let Some(parent) = self.container_tray.as_ref().map(|tray| tray.parent)
                    && self.selection != parent
                {
                    self.selection = parent;
                    self.selection_active = true;
                    ctx.focus_control(crate::screens::control_desk::canvas_stop_focus(parent));
                }
                if tray_write {
                    let focus_tile =
                        std::mem::replace(&mut self.pending_container_focus_tile, true);
                    if let Some(confirmation) = self.pending_container_confirmation.take() {
                        let new_action = confirmation.starts_with("Added ")
                            || confirmation.starts_with("Pasted ")
                            || confirmation.starts_with("Duplicated ");
                        self.operation(confirmation, ctx);
                        if new_action
                            && let Some(selected) =
                                self.container_tray.as_ref().and_then(|tray| tray.selected)
                        {
                            self.animate_new_container_tile(selected, ctx);
                        }
                    }
                    if focus_tile
                        && let Some(selected) =
                            self.container_tray.as_ref().and_then(|tray| tray.selected)
                    {
                        let focus = self.container_child_focus(selected, ctx);
                        ctx.focus_control(focus);
                    }
                }
                if !tray_write
                    && let Some(confirmation) = self.pending_container_confirmation.take()
                {
                    if container_removal_reply {
                        removal_confirmation = Some(confirmation);
                    } else {
                        animate_opened_tile = confirmation.starts_with("Added ")
                            || confirmation.starts_with("Pasted ")
                            || confirmation.starts_with("Duplicated ");
                        self.operation(confirmation, ctx);
                    }
                }
                if !cross_pending && let Some(target) = drop_refusal_target {
                    self.select_slot_now(target, ctx);
                    ctx.focus_control(crate::screens::control_desk::canvas_stop_focus(target));
                }
                if let Some(((page_id, (page, position)), seed)) = created
                    .as_ref()
                    .zip(created_page.as_ref())
                    .zip(raster_seed.as_ref())
                {
                    self.seed_page_raster(
                        page_id.as_str(),
                        page,
                        *position,
                        seed,
                        seed_source_raster,
                        ctx,
                    );
                }
                stage_to_open = self.open_stage_after_save.take();
                if unchanged_undo {
                    self.footer_notice("Nothing to undo.", Duration::from_secs(3), ctx);
                }
            }
            Err(error) => {
                if matches!(
                    &error,
                    ClientError::Rpc(rpc)
                        if rpc.code() == myxstream_ipc::error::Code::Conflict
                ) && let Some(handle) = ctx.deck().handle()
                    && !handle.reload(crate::links::deck::Read::Authoring)
                {
                    tracing::debug!(
                        "Control Desk command queue full; conflict refresh was not sent"
                    );
                }
                self.pending_container_confirmation = None;
                self.pending_container_focus_tile = true;
                self.created_raster_seed = None;
                self.error = deck_error_text(&error);
                self.open_stage_after_save = None;
                self.open_stage_child_after_save = None;
                if self.pending_live_profile.take().is_some() {
                    self.clear_progress_notice("Switching to “");
                }
                if cross_pending {
                    self.error.clear();
                    if let Some(cross) = self.pending_cross_move.take() {
                        // A lost race names what changed;
                        // a move refused for any other reason is not a
                        // valid drop. A copy keeps the lost-race toast.
                        let lost_race = matches!(
                            &error,
                            ClientError::Rpc(rpc) if rpc.code() == myxstream_ipc::error::Code::Conflict
                        );
                        if lost_race || !cross.remove_source {
                            let source_refused = match &error {
                                ClientError::Rpc(rpc) => matches!(
                                    rpc.data().get("path"),
                                    Some(myxstream_ipc::error::DataValue::Text(path))
                                        if path.starts_with("/op/writes/1")
                                ),
                                _ => false,
                            };
                            let changed = if source_refused {
                                &cross.source_name
                            } else {
                                &cross.target_name
                            };
                            self.tray_refusal(
                                format!(
                                    "Not applied · {changed} changed elsewhere. The tray now shows the current actions."
                                ),
                                ctx,
                            );
                        } else {
                            self.tray_refusal(crate::screens::control_desk::MOVE_NOT_VALID, ctx);
                        }
                    }
                } else if tray_write {
                    self.error.clear();
                    let control = self
                        .container_tray
                        .as_ref()
                        .map_or_else(|| "Control".to_owned(), |tray| tray.parent.slot_name());
                    self.tray_refusal(
                        format!(
                            "Not applied · {control} changed elsewhere. The tray now shows the current actions."
                        ),
                        ctx,
                    );
                } else if let Some(target) = drop_refusal_target {
                    self.pending_drop_refusal = None;
                    self.error.clear();
                    self.tray_refusal(
                        format!(
                            "Not applied · {} changed elsewhere. The tray now shows the current actions.",
                            target.slot_name()
                        ),
                        ctx,
                    );
                }
            }
        }
        if let Some(selection) = stage_to_open {
            self.open_container_tray(selection, ctx);
            if let Some(child) = self.open_stage_child_after_save.take()
                && let Some(stage) = &mut self.container_tray
            {
                stage.selected = Some(child);
                self.pin_container_child(child, ctx);
                let focus = self.container_child_focus(child, ctx);
                ctx.focus_control(focus);
            }
        }
        if animate_opened_tile
            && let Some(selected) = self.container_tray.as_ref().and_then(|tray| tray.selected)
        {
            self.animate_new_container_tile(selected, ctx);
        }
        match self.deck_key_follow.take() {
            Some(follow) if committed => self.follow_deck_key(follow, ctx),
            Some(_) => self.pending_cut = None,
            None => {}
        }
        if committed && let Some(cross) = self.pending_cross_move.take() {
            ctx.drag().clear_released();
            if cross.source_is_page {
                // The container's tray opens (or stays open) on
                // the moved tile, which takes focus.
                if self.container_tray.as_ref().map(|tray| tray.parent) == Some(cross.target) {
                    self.selection = cross.target;
                    self.selection_active = true;
                    self.rebuild_container_tray(ctx);
                } else {
                    self.replace_container_tray(cross.target, ctx);
                }
                if let Some(tray) = &mut self.container_tray {
                    tray.selected = Some(cross.source_index);
                }
                self.pin_container_child(cross.source_index, ctx);
                let focus = self.container_child_focus(cross.source_index, ctx);
                ctx.focus_control(focus);
            } else if cross.close_source_tray {
                // A tile moved out to the page leaves through the tray's door,
                // and the placed control is selected with its editor open
                // The editor stays docked throughout.
                self.tray_move_out_history =
                    Self::scope(ctx, self.carousel.state().settled.as_str()).map(|scope| {
                        Box::new(crate::screens::control_desk::TrayMoveOutHistory {
                            source_parent: cross.source_parent,
                            source_index: cross.source_index,
                            target: cross.target,
                            undone: false,
                            entry: Self::history_head(ctx, &scope.device, &scope.profile, false),
                            device: scope.device,
                            profile: scope.profile,
                            page: scope.page,
                        })
                    });
                self.close_container_tray(ctx);
                self.select_slot_now(cross.target, ctx);
                self.pin(cross.target, ctx);
                ctx.focus_control(crate::screens::control_desk::canvas_stop_focus(
                    cross.target,
                ));
            } else if cross.remove_source {
                // The source tray stays open and selected, with focus on
                // the tile now drawn where the moved one was (its row and
                // position in that row), else that row's Add slot; in a
                // Trigger or Key Logic, on the slot it emptied.
                self.selection = cross.source_parent;
                self.selection_active = true;
                if let (Some(row), Some(tray)) = (cross.source_row, &mut self.container_tray) {
                    tray.list = Some(row);
                }
                self.rebuild_container_tray(ctx);
                let replacement = self
                    .container_tray
                    .as_ref()
                    .filter(|_| cross.source_slot.is_none())
                    .and_then(|tray| tray.visible_children.get(cross.source_position))
                    .copied();
                if let Some(replacement) = replacement {
                    if let Some(tray) = &mut self.container_tray {
                        tray.selected = Some(replacement);
                    }
                    self.pin_container_child(replacement, ctx);
                    let focus = self.container_child_focus(replacement, ctx);
                    ctx.focus_control(focus);
                } else {
                    if let Some(tray) = &mut self.container_tray {
                        tray.selected = None;
                        if cross.source_slot.is_some() {
                            tray.slot.clone_from(&cross.source_slot);
                        }
                    }
                    self.pin(cross.source_parent, ctx);
                    let focus = match (&cross.source_slot, cross.source_row) {
                        (Some(slot), _) => format!("containerTraySlot-{slot}"),
                        (None, Some(row)) => format!(
                            "{}-{row}",
                            crate::screens::control_desk::CONTAINER_ADD_FOCUS
                        ),
                        (None, None) => {
                            crate::screens::control_desk::CONTAINER_ADD_FOCUS.to_owned()
                        }
                    };
                    ctx.focus_control(FocusId(focus));
                }
            } else {
                self.selection = cross.source_parent;
                self.selection_active = true;
                if let Some(tray) = &mut self.container_tray {
                    tray.selected = Some(cross.source_index);
                }
                self.pin_container_child(cross.source_index, ctx);
                let focus = self.container_child_focus(cross.source_index, ctx);
                ctx.focus_control(focus);
            }
            self.operation(cross.confirmation, ctx);
        }
        if committed && let Some(history) = tray_history {
            let (redo, history) = *history;
            if redo {
                self.close_container_tray(ctx);
                self.select_slot_now(history.target, ctx);
                self.pin(history.target, ctx);
                ctx.focus_control(crate::screens::control_desk::canvas_stop_focus(
                    history.target,
                ));
            } else if self.replace_container_tray(history.source_parent, ctx) {
                if let Some(tray) = &mut self.container_tray {
                    tray.selected = Some(history.source_index);
                }
                self.rebuild_container_tray(ctx);
                self.pin_container_child(history.source_index, ctx);
                let focus = self.container_child_focus(history.source_index, ctx);
                ctx.focus_control(focus);
            }
            // The entry that reverses it next: redo once undone, else undo.
            let entry = Self::history_head(ctx, &history.device, &history.profile, !redo);
            self.tray_move_out_history =
                Some(Box::new(crate::screens::control_desk::TrayMoveOutHistory {
                    undone: !redo,
                    entry,
                    ..history
                }));
        }
        if committed && let Some(history) = removal_history {
            let (redo, history) = *history;
            if !redo {
                // The restored container is selected, and selecting is
                // opening: its tray opens with the open motion. A redo
                // removes it again, and the sync
                // below closes its tray with the close motion.
                if !self.replace_container_tray(history.container, ctx) {
                    self.select_slot_now(history.container, ctx);
                    self.pin(history.container, ctx);
                }
            }
            let entry = Self::history_head(ctx, &history.device, &history.profile, !redo);
            self.container_removal_history = Some(Box::new(
                crate::screens::control_desk::ContainerRemovalHistory {
                    undone: !redo,
                    entry,
                    ..history
                },
            ));
        }
        if committed
            && let Some(container) = container_removal
            && let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str())
        {
            self.container_removal_history = Some(Box::new(
                crate::screens::control_desk::ContainerRemovalHistory {
                    container,
                    undone: false,
                    entry: Self::history_head(ctx, &scope.device, &scope.profile, false),
                    device: scope.device,
                    profile: scope.profile,
                    page: scope.page,
                },
            ));
        }
        let sync = self.sync(ctx);
        let enter_editor = if committed && enter_inserted_editor && !keep_insert_library {
            // Explicit activation enters the editor. Where it shares a
            // sidebar with the library, give the editor that allocation.
            if self.release_editor_for_actions
                || ctx.window_size().width < crate::screens::control_editor::SIDE_EDITOR_MIN_WIDTH
            {
                self.fold_actions(ctx);
            }
            self.enter_container_child(false, ctx)
        } else {
            Task::none()
        };
        let enter_placed = if committed && enter_placed_editor {
            // A panel survives beside a tray only. An
            // ordinary placement returns it to its rail at every width.
            if self.container_tray.is_none() {
                self.fold_actions(ctx);
            }
            Self::enter_control_editor(ctx)
        } else {
            Task::none()
        };
        if let Some(confirmation) = removal_confirmation {
            // The removed tray closes during sync and clears its old tray
            // status. Publish the removal afterwards so Closed never wins a
            // frame and the confirmation remains through the closing paint.
            self.operation(confirmation, ctx);
        }
        // The navigation that flushed a placed action runs once its commit
        // has landed; a failed commit refuses it.
        let follow = match after_commit {
            Some(intent) if committed => self.request_navigation(intent, ctx),
            Some(intent) => self.refuse_navigation(&intent, ctx),
            None => Task::none(),
        };
        match created {
            Some(page) => Task::batch([
                sync,
                follow,
                enter_editor,
                enter_placed,
                self.navigate(page.as_str(), ctx),
            ]),
            None => Task::batch([sync, follow, enter_editor, enter_placed]),
        }
    }

    pub(super) fn confirm(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let dialog = self.dialog();
        if dialog != Some(Dialog::PageBackground) {
            self.close_dialog(ctx);
        }
        match dialog {
            Some(Dialog::SaveAs) => self.duplicate_profile(ctx),
            Some(Dialog::RemoveControl) => self.remove_selection(ctx),
            Some(Dialog::DeleteProfile) => self.delete_profile(ctx),
            Some(Dialog::RemovePage) => {
                let Some(scope) = Self::write_scope(ctx, self.carousel.state().settled.as_str())
                else {
                    return Task::none();
                };
                self.mutation(
                    EditOp::PageRemove(myxstream_ipc::dto::deck::authoring::PageRemove {
                        profile_id: scope.profile,
                        page_id: scope.page,
                        confirm: true,
                    }),
                    ctx,
                )
            }
            Some(Dialog::PageBackground) => self.apply_appearance(ctx),
            Some(Dialog::CopyInfobar) => self.copy_infobar(ctx),
            Some(Dialog::CopyTouchStrip) => self.copy_touch_strip(ctx),
            None => Task::none(),
        }
    }

    /// One `page.copy_touch_strip_to_pages` edit from
    /// the page the confirmation described, at the revision it opened at,
    /// with its progress notice until deckd answers.
    pub(super) fn copy_touch_strip(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(scope) = self.touch_strip_copy_scope.take() else {
            return Task::none();
        };
        let Ok(copy) = self.touch_strip_copy(&scope, ctx) else {
            return Task::none();
        };
        let was_busy = self.busy;
        let task = self.mutation_for(
            scope.device,
            scope.revision,
            EditOp::PageCopyTouchStripToPages(
                myxstream_ipc::dto::deck::authoring::PageCopyTouchStripToPages {
                    profile_id: scope.profile,
                    page_id: scope.page,
                },
            ),
            ctx,
        );
        // As the Infobar copy: the notice only when the edit was sent.
        if !was_busy && self.busy {
            self.operation(
                format!(
                    "{}{} page{}…",
                    crate::screens::control_desk::TOUCH_STRIP_COPY_NOTICE,
                    copy.others,
                    if copy.others == 1 { "" } else { "s" }
                ),
                ctx,
            );
        }
        task
    }

    /// One `infobar.copy_to_pages` edit from the page
    /// the confirmation described, at the revision it opened at, with its
    /// progress notice until deckd answers.
    pub(super) fn copy_infobar(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(scope) = self.infobar_copy_scope.take() else {
            return Task::none();
        };
        let Some(copy) = Self::infobar_copy(&scope, ctx).filter(|copy| copy.others > 0) else {
            return Task::none();
        };
        let was_busy = self.busy;
        let task = self.mutation_for(
            scope.device,
            scope.revision,
            EditOp::InfobarCopyToPages(myxstream_ipc::dto::deck::authoring::InfobarCopyToPages {
                profile_id: scope.profile,
                page_id: scope.page,
            }),
            ctx,
        );
        // `mutation_for` marks the desk busy only when it sends the edit;
        // busy, or without deckd, nothing is sent and no notice appears.
        if !was_busy && self.busy {
            self.operation(
                format!(
                    "{}{} page{}…",
                    crate::screens::control_desk::INFOBAR_COPY_NOTICE,
                    copy.others,
                    if copy.others == 1 { "" } else { "s" }
                ),
                ctx,
            );
        }
        task
    }

    /// The Profiles button: Settings on Deck
    /// Profiles with this deck and profile.
    pub(super) fn request_deck_profiles(&mut self, ctx: &mut RootCtx<'_>) {
        if self.busy {
            return;
        }
        let link = ctx.deck();
        self.settings_request = link.shown().cloned().map(|device| {
            let profile = link
                .model()
                .authoring
                .get(&device)
                .and_then(|view| view.collection.as_ref())
                .and_then(|collection| collection.parts().selected_profile_id.clone()); // clone: the settings request owns its selected profile id.
            SettingsRequest::DeckProfiles { device, profile }
        });
    }

    /// Asks the seam about the shown virtual deck only when the shown id
    /// differs from the one already answered or asked about, never on every
    /// model or frame event.
    pub(super) fn refresh_virtual_surface_status(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let shown = ctx.deck().shown().cloned(); // clone: release the link borrow before reading the model.
        let device = shown.and_then(|shown| {
            ctx.deck()
                .model()
                .device(&shown)
                .filter(|device| device.parts().is_virtual)
                .map(|device| device.parts().device_id.clone()) // clone: the status worker owns the shown id.
        });
        let Some(device) = device else {
            self.virtual_surface_status = None;
            self.virtual_surface_status_pending = None;
            return Task::none();
        };
        let known = self
            .virtual_surface_status
            .as_ref()
            .map(|(known, _)| known)
            .or_else(|| {
                self.virtual_surface_status_pending
                    .as_ref()
                    .map(|(asked, _)| asked)
            });
        if known == Some(&device) {
            return Task::none();
        }
        self.refresh_virtual_surface_status_for(device, ctx)
    }

    /// One status query for `device`; its answer supersedes every earlier
    /// query's (the toolbar action re-asks even while one is in flight).
    pub(super) fn refresh_virtual_surface_status_for(
        &mut self,
        device: DeviceId,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        self.virtual_surface_status_seq = self.virtual_surface_status_seq.wrapping_add(1);
        let seq = self.virtual_surface_status_seq;
        self.virtual_surface_asked_at = Some((device.clone(), ctx.now())); // clone: the ordering mark and the query each own the id.
        self.virtual_surface_status_pending = Some((device.clone(), seq)); // clone: the answer guard and worker own the target id.
        let service = Arc::clone(&ctx.platform().virtual_deck); // clone: the blocking worker owns the platform seam.
        Task::perform(
            async move {
                // clone: the blocking worker and completion each own the target id.
                let status = virtual_deck::observe(service, device.clone()).await;
                (device, status)
            },
            move |(device, status)| Message::VirtualSurfaceStatus(device, seq, status),
        )
    }

    pub(super) fn set_virtual_surface(
        &mut self,
        visible: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.busy {
            return Task::none();
        }
        let shown = ctx.deck().shown().cloned(); // clone: release the link borrow before reading the model.
        let Some(device) = shown.and_then(|shown| {
            ctx.deck()
                .model()
                .device(&shown)
                .filter(|device| device.parts().is_virtual)
                .map(|device| device.parts().device_id.clone()) // clone: the action owns its shown target.
        }) else {
            return Task::none();
        };
        // clone: the ordering mark and the action each own the id.
        self.virtual_surface_asked_at = Some((device.clone(), ctx.now()));
        if !visible {
            return self.write_virtual_visibility(device, false, ctx);
        }
        let running = self
            .virtual_surface_status
            .as_ref()
            .filter(|(status_device, _)| status_device == &device)
            .is_some_and(|(_, status)| status.is_running());
        if running {
            return self.write_virtual_visibility(device, true, ctx);
        }
        let service = Arc::clone(&ctx.platform().virtual_deck); // clone: the blocking start worker owns the seam.
        self.busy = true;
        self.error.clear();
        Task::perform(
            async move {
                // clone: the blocking worker and completion each own the target id.
                let result = virtual_deck::launch(service, device.clone()).await;
                (device, result)
            },
            |(device, result)| Message::VirtualSurfaceStarted(device, Arc::new(result)),
        )
    }

    pub(super) fn write_virtual_visibility(
        &mut self,
        device: DeviceId,
        visible: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let params = UpdateSettingsParams {
            device_id: device.clone(), // clone: the request and completion own the target id.
            name: Patch::Absent,
            sleep_after_minutes: None,
            sleep_on_lock: None,
            swipe_changes_page: None,
            touch_brightness: None,
            colour_trim: Patch::Absent,
            screensaver: Patch::Absent,
            virtual_surface: Some(VirtualSurfacePatch {
                visible: Some(visible),
                ..VirtualSurfacePatch::default()
            }),
        };
        let Ok(params) = AtLeastOne::new(params) else {
            return Task::none();
        };
        let Some(handle) = ctx.deck().handle().cloned() else {
            ctx.deck().error().clone_into(&mut self.error);
            return Task::none();
        };
        let generation = handle.generation();
        self.busy = true;
        Task::perform(handle.call::<UpdateSettings>(params), move |result| {
            Message::VirtualSurfaceWritten(
                generation,
                device,
                Arc::new(result.map_err(|error| deck_error_text(&error))),
            )
        })
    }
}
