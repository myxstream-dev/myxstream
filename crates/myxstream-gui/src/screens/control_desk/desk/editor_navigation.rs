//! Editor flushing, navigation and device selection methods.

use super::*;

impl ControlDesk {
    /// Returns and clears the route sheet
    /// the desk asked for: the device rail's Plugins… / Device settings…
    /// and Alt+K. The root mounts the shared sheet component for it with
    /// `ScreenKey::Control` as the host and the desk's owner entry, and
    /// forwards bare keys to the sheet while it is on top.
    pub fn take_route_sheet(&mut self) -> Option<RouteSheet> {
        self.route_sheet.take()
    }

    /// Returns and clears the
    /// Profiles button's request: the
    /// shown deck and its selected profile. On merge the root opens
    /// Settings → Deck Profiles with it.
    pub fn take_settings_request(&mut self) -> Option<SettingsRequest> {
        self.settings_request.take()
    }

    /// Installs an editor host bridge (a stub in isolated desk tests).
    pub fn install_editor_flush_hook(&mut self, hook: Box<dyn EditorFlushHook>) {
        self.editor_flush = hook;
    }

    /// Returns and clears the product editor flush requested by a guarded
    /// device/profile/page navigation.
    pub fn take_editor_flush_request(&mut self) -> bool {
        std::mem::take(&mut self.editor_flush_requested)
    }

    /// Completes a product-host flush request after the registered editor
    /// has synchronously validated and staged (or refused) its current form.
    pub(in crate::screens::control_desk) fn editor_flush_result(
        &mut self,
        result: EditorFlushResult,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        match result {
            EditorFlushResult::Staged => {
                self.editor_status.awaiting_echo = true;
                Task::none()
            }
            EditorFlushResult::Writing | EditorFlushResult::Departed => {
                self.editor_writing = result == EditorFlushResult::Writing;
                self.editor_status = EditorStatus::default();
                self.pending_navigation
                    .take()
                    .map_or_else(Task::none, |intent| self.depart_editor(intent, ctx))
            }
            EditorFlushResult::Refused => self
                .pending_navigation
                .take()
                .map_or_else(Task::none, |intent| self.refuse_failed_flush(&intent, ctx)),
            EditorFlushResult::Requested => Task::none(),
        }
    }

    /// Receives the editor-host state needed by the Control Desk footer and
    /// navigation guards. The product root wires real editor events here.
    pub fn editor_event(&mut self, event: &EditorEvent, ctx: &mut RootCtx<'_>) -> Task<Message> {
        match event {
            EditorEvent::Dirty(dirty) => {
                self.editor_status.dirty = *dirty;
                if !*dirty {
                    self.editor_status.invalid = false;
                }
            }
            EditorEvent::Invalid(invalid) => self.editor_status.invalid = *invalid,
            EditorEvent::AwaitingEcho(awaiting) => self.editor_status.awaiting_echo = *awaiting,
            EditorEvent::Conflict(conflict) => self.editor_status.conflict = *conflict,
            EditorEvent::Writing(writing) => {
                self.editor_writing = *writing;
                if !*writing
                    && let Some(pending) = self.navigation_after_editor_write.take()
                    && ctx.deck().shown() == Some(&pending.0)
                {
                    return self.execute_navigation(pending.1, ctx);
                }
            }
            EditorEvent::Closed => self.editor_closed(ctx),
            EditorEvent::ShowInAudioDesk { channel_id, mix_id } => {
                return self.request_navigation(
                    PendingNavigation::AudioTarget {
                        // clone: the pending guarded route outlives this borrowed editor event.
                        channel_id: channel_id.clone(),
                        // clone: the pending guarded route outlives this borrowed editor event.
                        mix_id: mix_id.clone(),
                    },
                    ctx,
                );
            }
            EditorEvent::OpenContainer(slot) => {
                let Ok(index) = usize::try_from(slot.index.get()) else {
                    return Task::none();
                };
                let selection = match slot.kind {
                    SlotKind::Key => Selection::Key(index),
                    SlotKind::Dial => Selection::Dial(index),
                    SlotKind::Infobar => Selection::Infobar,
                };
                if self.open_container_tray(selection, ctx) {
                    return self.request_container_faces(ctx);
                }
            }
            EditorEvent::ReplaceInvalidAction(kind) => {
                let tab = match kind {
                    SlotKind::Key => ActionTab::Keys,
                    SlotKind::Dial => ActionTab::Dials,
                    SlotKind::Infobar => ActionTab::Infobar,
                };
                return self.open_actions(tab, true, ctx);
            }
            EditorEvent::RemoveContainerChild => {
                return self.request_navigation(
                    PendingNavigation::Container(ContainerCommand::Remove),
                    ctx,
                );
            }
            EditorEvent::DuplicateContainerChild => {
                return self.request_navigation(
                    PendingNavigation::Container(ContainerCommand::Duplicate),
                    ctx,
                );
            }
            EditorEvent::ContainerStateSelected(index) => {
                let parent = self.container_tray.as_ref().map(|tray| tray.parent);
                let list = parent
                    .and_then(|parent| self.container_context(parent, ctx))
                    .and_then(|context| context.declaration.lists)
                    .and_then(|selector| selector.options.get(*index).cloned())
                    .and_then(|option| option.value.as_i64());
                if let (Some(parent), Some(list), Some(tray)) =
                    (parent, list, &mut self.container_tray)
                {
                    tray.list = Some(list);
                    tray.selected = None;
                    self.rebuild_container_tray(ctx);
                    self.pin(parent, ctx);
                }
                return Task::none();
            }
            EditorEvent::ContainerConfirmation(confirmation) => {
                self.operation(confirmation, ctx);
            }
            EditorEvent::LeaveContainer => {
                return self
                    .request_navigation(PendingNavigation::Container(ContainerCommand::Back), ctx);
            }
            EditorEvent::RouteRequested(_) | EditorEvent::OpenLiveConfiguration(_) => {}
        }
        if matches!(event, EditorEvent::Invalid(true)) && self.pending_navigation.is_some() {
            self.editor_flush_requested = true;
            return Task::none();
        }
        let write_failed =
            matches!(event, EditorEvent::AwaitingEcho(false)) && self.editor_status.dirty;
        if write_failed && let Some(intent) = self.pending_navigation.take() {
            return self.refuse_failed_flush(&intent, ctx);
        }
        self.complete_pending_navigation(ctx)
    }

    /// A device, profile or page selection request: refused while
    /// busy or while a deferred intent waits; a dirty form is flushed first
    /// and an ordinary pending flush completes after its echo. Refused
    /// drafts and already dispatched checks release the navigation.
    pub(in crate::screens::control_desk) fn request_navigation(
        &mut self,
        intent: PendingNavigation,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.busy
            || self.pending_navigation.is_some()
            || self.navigation_after_commit.is_some()
            || self.navigation_after_editor_write.is_some()
        {
            return self.refuse_navigation(&intent, ctx);
        }
        // A placed action is an edited live form (`chooseAction` calls
        // `markEdited()`): it is committed now, to the page it was placed
        // on, and the intent runs after the reply. A commit that cannot be
        // sent refuses the navigation, as a failed flush does.
        if self.pending_assign.is_some() {
            ctx.cancel_control(ControlTimer::Assign);
            let commit = self.commit_assign(ctx);
            if !self.busy {
                return Task::batch([commit, self.refuse_navigation(&intent, ctx)]);
            }
            self.navigation_after_commit = Some(intent);
            return commit;
        }
        if !self.editor_status.dirty
            && !self.editor_status.awaiting_echo
            && !self.editor_status.invalid
        {
            return self.depart_editor(intent, ctx);
        }
        let result = self.editor_flush.flush_dirty_editor();
        match result {
            EditorFlushResult::Requested => {
                self.pending_navigation = Some(intent);
                self.editor_flush_requested = true;
                Task::none()
            }
            EditorFlushResult::Staged => {
                self.pending_navigation = Some(intent);
                self.editor_status.awaiting_echo = true;
                Task::none()
            }
            EditorFlushResult::Writing | EditorFlushResult::Departed => {
                self.editor_writing = result == EditorFlushResult::Writing;
                self.editor_status = EditorStatus::default();
                self.depart_editor(intent, ctx)
            }
            EditorFlushResult::Refused => self.refuse_failed_flush(&intent, ctx),
        }
    }

    fn depart_editor(&mut self, intent: PendingNavigation, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if !self.editor_writing || !intent.mutates_catalogue() {
            return self.execute_navigation(intent, ctx);
        }
        // clone: the deferred navigation is bound to the originating deck.
        let Some(device) = ctx.deck().shown().cloned() else {
            return self.execute_navigation(intent, ctx);
        };
        let container = matches!(intent, PendingNavigation::Container(_));
        self.navigation_after_editor_write = Some(Box::new((device, intent)));
        if let Some(tray) = &self.container_tray
            && container
        {
            // Release the member editor. Keep the tray target for the command.
            self.pin(tray.parent, ctx);
        } else {
            self.close_container_tray(ctx);
            self.pinned = None;
        }
        Task::none()
    }

    /// A request a dirty editor could not flush for (its write failed, or
    /// its form is in conflict). A page request snaps back as any refused
    /// page request does; a slot or menu request is a warning toast that
    /// names it, since nothing else would show it.
    pub(in crate::screens::control_desk) fn refuse_failed_flush(
        &mut self,
        intent: &PendingNavigation,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        match intent {
            PendingNavigation::Slot { menu: Some(_), .. } => {
                self.operation(MENU_REFUSED_NOTICE, ctx);
            }
            PendingNavigation::Slot { menu: None, .. }
            | PendingNavigation::EnterSlot(_)
            | PendingNavigation::Rove(_) => {
                self.operation(SLOT_REFUSED_NOTICE, ctx);
            }
            PendingNavigation::SetupChooser
            | PendingNavigation::Device(_)
            | PendingNavigation::Profile(_)
            | PendingNavigation::Page(_)
            | PendingNavigation::AudioTarget { .. }
            | PendingNavigation::Actions { .. }
            | PendingNavigation::Container(_) => {}
        }
        self.refuse_navigation(intent, ctx)
    }

    /// A refused page request puts the carousel back on the editor's page,
    /// silently.
    pub(in crate::screens::control_desk) fn refuse_navigation(
        &mut self,
        intent: &PendingNavigation,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if let PendingNavigation::Container(_) = intent {
            // A stage command waiting on a write in flight is never silent.
            self.tray_refusal(TRAY_BUSY_NOTICE, ctx);
            return Task::none();
        }
        let PendingNavigation::Page(_) = intent else {
            return Task::none();
        };
        let effects = self.carousel.reject_navigation(
            &self.slots,
            Self::live_page(ctx).as_deref(),
            "Page change refused",
            ctx.now(),
        );
        self.effects(effects, ctx)
    }

    pub(in crate::screens::control_desk) fn execute_navigation(
        &mut self,
        intent: PendingNavigation,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if intent.mutates_catalogue() {
            ctx.deck().project_editor_replies();
        }
        if self.container_tray.is_some()
            && matches!(
                &intent,
                PendingNavigation::Device(_)
                    | PendingNavigation::Profile(_)
                    | PendingNavigation::Page(_)
            )
        {
            self.close_container_tray(ctx);
        }
        match intent {
            PendingNavigation::SetupChooser => {
                self.setup_offer_deferred = false;
                Task::done(Message::SetupOpenChooser)
            }
            PendingNavigation::Device(device) => {
                let prepared = ctx
                    .deck()
                    .model()
                    .device(&device)
                    .is_some_and(|row| row.parts().prepared);
                if prepared {
                    self.show_device(device, ctx);
                    ctx.focus_control(FocusId(CANVAS_FOCUS.to_owned()));
                    Task::none()
                } else {
                    Task::done(Message::SetupOpenChooser)
                }
            }
            PendingNavigation::Profile(profile) => {
                ctx.focus_control(FocusId(PROFILE_SELECT_FOCUS.to_owned()));
                self.activate_profile(profile, ctx)
            }
            PendingNavigation::Page(page) => self.navigate(&page, ctx),
            PendingNavigation::Slot { selection, menu } => {
                if menu.is_some() {
                    self.select_slot_now(selection, ctx);
                    self.follow_docked_editor(selection, ctx);
                } else {
                    self.activate_slot_now(selection, ctx);
                }
                let menu_task = menu.map_or_else(Task::none, |anchor| {
                    // Defer the popup until the root has mounted any compact
                    // editor sheet caused by the successful selection. The
                    // popup must be the top overlay, just as it is beside a
                    // docked editor at wide sizes.
                    Task::done(Message::OpenEditMenu(anchor))
                });
                Task::batch([menu_task, self.request_container_faces(ctx)])
            }
            PendingNavigation::EnterSlot(selection) => {
                self.activate_slot_now(selection, ctx);
                let entry = if self.container_tray.is_none()
                    && self.pinned.as_ref().is_some_and(|pin| pin.child.is_none())
                {
                    Self::enter_control_editor_tab(ControlEntryTab::Shown, ctx)
                } else {
                    Task::none()
                };
                Task::batch([entry, self.request_container_faces(ctx)])
            }
            PendingNavigation::Rove(selection) => {
                let editor_follows = self.pinned.is_some();
                if self
                    .container_tray
                    .as_ref()
                    .is_some_and(|tray| tray.parent != selection)
                {
                    self.close_container_tray(ctx);
                }
                self.select_slot_now(selection, ctx);
                if editor_follows && self.slot_has_control(selection, ctx) {
                    self.pin(selection, ctx);
                } else {
                    self.follow_docked_editor(selection, ctx);
                }
                ctx.focus_control(canvas_stop_focus(selection));
                Task::none()
            }
            PendingNavigation::AudioTarget { channel_id, mix_id } => {
                self.reveal_audio_target(channel_id, mix_id, ctx)
            }
            PendingNavigation::Actions { tab, pointer } => {
                self.open_actions_now(tab, pointer, ctx);
                Task::none()
            }
            PendingNavigation::Container(command) => self.execute_container(command, ctx),
        }
    }

    /// Start a deferred hot-plug offer only after its modal and editor
    /// guards are clear. A dirty editor enters the ordinary flush protocol;
    /// the chooser message is emitted only after the clean echo arrives.
    pub(in crate::screens::control_desk) fn resume_deferred_setup_offer(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if !self.setup_offer_deferred
            || self.dialog.is_some()
            || !matches!(self.setup, SetupFlow::Inactive)
            || self.pending_navigation.is_some()
            || self.navigation_after_commit.is_some()
        {
            return Task::none();
        }
        self.request_navigation(PendingNavigation::SetupChooser, ctx)
    }

    /// Rejects a stale target before changing workspace, with a notice.
    pub(in crate::screens::control_desk) fn reveal_audio_target(
        &mut self,
        channel_id: Option<String>,
        mix_id: Option<String>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let model = ctx.audio().model();
        let available = match (&channel_id, &mix_id) {
            (Some(channel), None) => model.channels.iter().any(|row| row.id.as_str() == channel),
            (None, Some(mix)) => model.mixes.iter().any(|row| row.id.as_str() == mix),
            (Some(channel), Some(mix)) => model
                .routes
                .iter()
                .any(|row| row.channel_id.as_str() == channel && row.mix_id.as_str() == mix),
            (None, None) => false,
        };
        if !available {
            self.operation(
                "That audio target is not currently available in Audio Desk.",
                ctx,
            );
            return Task::none();
        }
        ctx.show_audio_target(channel_id, mix_id);
        Task::none()
    }

    fn editor_closed(&mut self, ctx: &mut RootCtx<'_>) {
        let exchanging_sidebars = self.release_editor_for_actions;
        if !exchanging_sidebars && self.container_tray.is_some() {
            self.close_container_tray_with_line(ctx);
        }
        self.editor_status = EditorStatus::default();
        self.pinned = None;
    }

    /// Shows another deck: the link reads its authoring state
    /// (R-INSPECT) and the editor pin is released.
    pub(in crate::screens::control_desk) fn show_device(
        &mut self,
        device: DeviceId,
        ctx: &mut RootCtx<'_>,
    ) {
        if self.container_tray.is_some() {
            self.close_container_tray(ctx);
        }
        self.editor_writing = false;
        let skin = ctx.skin().clone(); // clone: a held front retains its prior palette.
        let (previous, front, target_shape) = {
            let link = ctx.deck();
            let previous = link.shown().cloned();
            let target_shape = link.model().device(&device).map(|state| {
                let capabilities = state.parts().capabilities;
                (
                    usize::try_from(capabilities.key_count.get()).unwrap_or(usize::MAX),
                    usize::try_from(capabilities.dial_count.get()).unwrap_or(usize::MAX),
                    deck_has_infobar(state),
                )
            });
            let front = previous
                .as_ref()
                .and_then(|shown| link.model().device(shown))
                .and_then(|state| {
                    let authoring = link.model().authoring.get(previous.as_ref()?).cloned();
                    let profile = authoring
                        .as_ref()
                        .and_then(|view| {
                            view.collection
                                .as_ref()
                                .map(|collection| (view, collection))
                        })
                        .and_then(|(view, collection)| {
                            let profile_id = collection
                                .parts()
                                .selected_profile_id
                                .as_ref()
                                .or_else(|| collection.parts().profile_order.as_slice().first())?;
                            view.profile(profile_id)
                        })
                        .map_or_else(String::new, |profile| profile.parts().name.to_string());
                    Some((
                        previous.as_ref()?.clone(), // clone: the switch front owns the source identity.
                        authoring,
                        Self::setup_kind(state)?,
                        device_face_colors(state, link.model().status.as_ref(), &skin),
                        profile,
                    ))
                });
            (previous, front, target_shape)
        };
        if previous.as_ref() == Some(&device) {
            return;
        }
        if let Some((keys, dials, infobar)) = target_shape {
            self.clamp_selection(keys, dials, infobar, true);
        }
        if self.theme_frame_hold.take().is_some() {
            ctx.cancel_control(ControlTimer::ThemeFrame);
        }
        ctx.deck().show_fresh_device(device.clone()); // clone: the switch snapshot owns the target identity.
        // A device switch rebuilds the dials' live state, even when the held
        // front keeps the previous deck's tables in the cache meanwhile.
        self.faces.forget_trigger_baselines();
        if let Some(switch) = &mut self.deck_switch {
            // A second choice during the bound keeps the exact front which
            // preceded the first choice. Only its logical destination moves;
            // recapturing here would put the old pixels in the new model's
            // geometry.
            switch.target = device;
            ctx.schedule_control(
                ctx.now() + Duration::from_millis(250),
                ControlTimer::DeckSwitch,
            );
            self.cover = Cover::Preparing;
        } else if let Some((source, authoring, kind, device_colors, profile)) = front {
            let footer_hint = self
                .deck_switch_footer_snapshot
                .take()
                .unwrap_or_else(|| self.footer_hint.clone()); // clone: the held front owns the source hint.
            self.deck_switch = Some(DeckSwitchFront {
                source,
                target: device,
                authoring,
                kind,
                carousel: self.carousel.clone(), // clone: the held front owns its settled carousel state.
                slots: self.slots.clone(),       // clone: the held front owns its page ring.
                rasters: Arc::clone(&self.carousel_rasters), // clone: the held front shares immutable rasters.
                new_page_raster: self.new_page_raster.clone(), // clone: the held front owns the optional slot raster.
                skin,
                device_colors,
                current_outline: self.selection_active.then_some(match self.selection {
                    Selection::Key(index) => CurrentOutline::Key(index),
                    Selection::Dial(index) => CurrentOutline::Dial(index),
                    Selection::Infobar => CurrentOutline::Infobar,
                }),
                focused_stop: focused_carousel_stop(ctx.focus().focused(), &self.slots),
                profile,
                footer_hint,
            });
            ctx.schedule_control(
                ctx.now() + Duration::from_millis(250),
                ControlTimer::DeckSwitch,
            );
            self.cover = Cover::Preparing;
        } else {
            self.cover = Cover::Preparing;
        }
        self.device_drawer_open = false;
        self.pinned = None;
    }

    pub(in crate::screens::control_desk) fn complete_pending_navigation(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.editor_status.dirty || self.editor_status.awaiting_echo {
            return Task::none();
        }
        self.pending_navigation
            .take()
            .map_or_else(Task::none, |intent| self.execute_navigation(intent, ctx))
    }

    /// The page the deck shows (`authoringState.livePageId`).
    pub(in crate::screens::control_desk) fn live_page(ctx: &mut RootCtx<'_>) -> Option<String> {
        let link = ctx.deck();
        let device = link.shown()?;
        link.model()
            .authoring
            .get(device)?
            .collection
            .as_ref()?
            .parts()
            .live_page_id
            .as_ref()
            .map(|page| page.as_str().to_owned())
    }

    /// When the shown deck is not usable, prefer the first connected
    /// prepared deck, then offline prepared deck, then connected supported
    /// deck awaiting set-up. An offline deck that was never prepared is not
    /// a Control Desk destination.
    pub(in crate::screens::control_desk) fn auto_select_device(ctx: &mut RootCtx<'_>) {
        let link = ctx.deck();
        if !link.model().is_connected() {
            return;
        }
        let shown_visible = link.shown().is_some_and(|shown| {
            link.model().devices.iter().any(|device| {
                let parts = device.parts();
                &parts.device_id == shown && (parts.prepared || parts.connected && parts.supported)
            })
        });
        if shown_visible {
            return;
        }
        let devices = &link.model().devices;
        let first = devices
            .iter()
            .find(|device| {
                let parts = device.parts();
                parts.connected && parts.prepared
            })
            .or_else(|| {
                devices.iter().find(|device| {
                    let parts = device.parts();
                    !parts.connected && parts.prepared
                })
            })
            .or_else(|| {
                devices.iter().find(|device| {
                    let parts = device.parts();
                    parts.connected && !parts.prepared && parts.supported
                })
            })
            .map(|device| device.parts().device_id.clone()); // clone: the link owns its shown id.
        if first.is_some() || link.shown().is_some() {
            ctx.show_device(first);
        }
    }
}
