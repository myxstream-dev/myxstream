//! Device events, brightness and virtual-surface value updates.

use super::{
    Arc, BackupStatus, BrightnessHold, BrightnessParams, ColourGain, ColourGamma,
    ColourTrimChannel, ColourTrimPatch, DEVICE_IMPORT_ENTRY, DeckCoreNotification, DeviceResult,
    DevicesHost, EntryId, Event, FileDialogKind, Fit, FloatingWorkspace, FocusId, MAX_PAGE_KEYS,
    OverlayEntry, OverlayKind, PaletteChoice, Patch, Percent, RootCtx, ScreenDue, ScreensaverPatch,
    ScreensaverSource, SetBrightness, State, Task, UpdateSettingsParams, VIRTUAL_COORDINATE_MAX,
    VIRTUAL_COORDINATE_STEP, VirtualCoordinate, VirtualKeySize, VirtualOpacity, VirtualPlacement,
    VirtualSurfacePatch, VirtualValue, awaiting_setup, black_background, counted,
    deck_store_failure, empty_settings, floating_workspace, ids, palette_choice,
    placement_from_key, poster_art_token, preview_art_token, rounded_i64, whole_percent,
};

impl State {
    pub fn update(&mut self, event: Event, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let selection = self.reconcile_selection(ctx);
        let handled = self.handle(event, ctx);
        match selection {
            Some(selection) => Task::batch([selection, handled]),
            None => handled,
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the shared form keeps its closed event inventory in one dispatcher"
    )]
    fn handle(&mut self, event: Event, ctx: &mut RootCtx<'_>) -> Task<Event> {
        match event {
            // The Settings screen opens the dialogue for `Diagnostics`.
            Event::Entered => {}
            Event::VirtualColumns(delta) => return self.reshape(delta, 0, ctx),
            Event::VirtualRows(delta) => return self.reshape(0, delta, ctx),
            Event::Reshaped(generation, device, result) => {
                self.busy = false;
                // clone: another view may retain the shared reply.
                match Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone()) {
                    Ok(reply) => {
                        self.shape_error = None;
                        let current = ctx
                            .deck()
                            .handle()
                            .map(crate::links::deck::Handle::generation);
                        if current == Some(generation) {
                            let model = ctx.deck().model_mut();
                            let _current =
                                model.advance_catalog_revision(generation, reply.catalog_revision);
                            let _applied = model.apply_reply(
                                generation,
                                DeckCoreNotification::DeviceChanged(DeviceResult {
                                    revision: reply.revision,
                                    device: reply.device,
                                }),
                            );
                        }
                    }
                    Err(refusal) => self.shape_error = Some((device, refusal)),
                }
            }
            // **Diagnostics…** opens its dialogue in both hosts, connected
            // only, through the root (the dialogue belongs to Settings).
            Event::Diagnostics => {
                if self.connected(ctx) {
                    // clone: the request names the hosting entry.
                    ctx.open_diagnostics(self.owner_entry.clone());
                }
            }
            Event::FieldFocused(id) => ctx.focus().focus(FocusId(id.to_owned())),
            Event::OpenMenu(target, anchor) => self.open_menu(target, anchor, ctx),
            Event::Menu(target, event) => return self.menu_event(target, event, ctx),
            Event::NameEdited(text) => self.name_draft = Some(text),
            Event::NameCommit(text) => return self.commit_name(&text, ctx),
            Event::Brightness(value) => return self.brightness_moved(value, ctx),
            Event::BrightnessTick => {
                if let Some(send) = self.brightness.tick(ctx.now()) {
                    return self.set_brightness(send, ctx);
                }
            }
            Event::BrightnessSettle => {
                if let Some(daemon) = self.daemon_brightness(ctx) {
                    let _shown = self.brightness.value(daemon, ctx.now());
                }
            }
            Event::ColourTrim(channel, value) => {
                return self.colour_trim_moved(channel, value, ctx);
            }
            Event::ColourTrimTick => {
                let now = ctx.now();
                let mut sends = Vec::new();
                for channel in ColourTrimChannel::ALL {
                    if let Some(value) = self.colour_trim_hold(channel).tick(now) {
                        sends.push(self.set_colour_trim(channel, value, ctx));
                    }
                }
                return Task::batch(sends);
            }
            Event::ColourTrimSettle => {
                if let Some(values) = self.daemon_colour_trim(ctx) {
                    let now = ctx.now();
                    for (channel, daemon) in ColourTrimChannel::ALL.into_iter().zip(values) {
                        let _shown = self.colour_trim_hold(channel).value(daemon, now);
                    }
                }
            }
            Event::ColourTrimReset => return self.reset_colour_trim(ctx),
            Event::TouchBrightness(value) => {
                if self.connected(ctx)
                    && self.daemon_touch_brightness(ctx).is_some()
                    && let Some(value) = whole_percent(value)
                {
                    self.touch_brightness.moved(value);
                }
            }
            Event::TouchBrightnessCommit(value) => return self.commit_touch_brightness(value, ctx),
            Event::TouchBrightnessSettle => {
                if let Some(daemon) = self.daemon_touch_brightness(ctx) {
                    let _shown = self.touch_brightness.value(daemon, ctx.now());
                }
            }
            Event::ToggleSwipe(enabled) => {
                let Some(device) = self.selected_update(ctx) else {
                    return Task::none();
                };
                if !device.parts().connected || !device.parts().capabilities.touch_strip {
                    return Task::none();
                }
                return self.update_settings(
                    UpdateSettingsParams {
                        swipe_changes_page: Some(enabled),
                        ..empty_settings(device.parts().device_id.clone()) // clone: the request owns the device id.
                    },
                    ctx,
                );
            }
            Event::DisplayPower(state) => return self.display_power(state, ctx),
            Event::BackgroundEdited(text) => self.background_draft = Some(text),
            Event::BackgroundCommit(text) => return self.commit_background(text, ctx),
            Event::ChooseImage => {
                if self.connected(ctx) && !self.busy {
                    ctx.choose_file(
                        FileDialogKind::ScreensaverImage,
                        Some(self.owner_entry.clone()), // clone: the chooser names its owner.
                    );
                }
            }
            Event::ClearImage => return self.clear_image(ctx),
            Event::Export => {
                if self.selected.is_some() && !self.busy && !self.selected_awaits_setup(ctx) {
                    ctx.choose_file(
                        FileDialogKind::ExportDeviceSettings,
                        Some(self.owner_entry.clone()), // clone: the chooser names its owner.
                    );
                }
            }
            Event::Import => {
                if self.connected(ctx) && !self.busy && !self.selected_awaits_setup(ctx) {
                    ctx.choose_file(
                        FileDialogKind::ImportDeviceSettings,
                        Some(self.owner_entry.clone()), // clone: the chooser names its owner.
                    );
                }
            }
            Event::RestoreFromBackup => {
                let device = self.selected_update(ctx);
                if self.host == DevicesHost::Settings
                    && !self.busy
                    && let Some(device) = device.filter(|device| {
                        awaiting_setup(device)
                            && device.parts().connected
                            && deck_store_failure(ctx.deck().model()).is_none()
                    })
                {
                    // clone: the banner restore binds its device.
                    self.banner_restore = Some(device.parts().device_id.clone());
                    ctx.choose_file(
                        FileDialogKind::ImportDeviceSettings,
                        Some(self.owner_entry.clone()), // clone: the chooser names its owner.
                    );
                }
            }
            Event::AddAsNewDeck => {
                let device = self.selected_update(ctx);
                if self.host == DevicesHost::Settings
                    && !self.busy
                    && let Some(device) = device.filter(|device| {
                        awaiting_setup(device)
                            && device.parts().connected
                            && deck_store_failure(ctx.deck().model()).is_none()
                    })
                {
                    // Settings closes; the Control Desk turns its chooser to
                    // this deck and opens Configure.
                    ctx.close_overlay(self.owner_entry.clone()); // clone: the request names the entry.
                    // clone: the request owns the device id.
                    ctx.add_as_new_deck(device.parts().device_id.clone());
                }
            }
            Event::Remove => self.open_remove(ctx),
            Event::Reset => self.open_reset(ctx),
            Event::ResetExport => {
                self.clear_confirmation(ctx);
                ctx.focus_control(FocusId(ids::RESET.to_owned()));
                return self.update(Event::Export, ctx);
            }
            Event::OpenAddVirtual => return self.open_add_virtual(ctx),
            Event::AddVirtualName(text) => {
                if let Some(draft) = self.add_virtual.as_mut() {
                    draft.name = text;
                    draft.name_refusal_shown = true;
                }
            }
            Event::AddVirtualColumns(delta) => {
                if let Some(draft) = self.add_virtual.as_mut() {
                    let columns = (draft.columns + i64::from(delta)).clamp(1, 8);
                    let cap = i64::try_from(MAX_PAGE_KEYS).unwrap_or(i64::MAX);
                    if columns.saturating_mul(draft.rows) <= cap {
                        draft.columns = columns;
                    }
                }
                self.fit_add_virtual();
            }
            Event::AddVirtualRows(delta) => {
                if let Some(draft) = self.add_virtual.as_mut() {
                    let rows = (draft.rows + i64::from(delta)).clamp(1, 8);
                    let cap = i64::try_from(MAX_PAGE_KEYS).unwrap_or(i64::MAX);
                    if draft.columns.saturating_mul(rows) <= cap {
                        draft.rows = rows;
                    }
                }
                self.fit_add_virtual();
            }
            Event::AddVirtualKeySize(value) => {
                if let Some(draft) = self.add_virtual.as_mut()
                    && let Some(value) = rounded_i64(value, 48, 160)
                {
                    draft.key_size = value;
                    draft.key_size_chosen = true;
                }
            }
            Event::AddVirtualOpacity(value) => {
                if let Some(draft) = self.add_virtual.as_mut()
                    && let Some(value) = rounded_i64(value, 20, 100)
                {
                    draft.opacity = value;
                }
            }
            Event::AddVirtualPlacement(value) => {
                if let Some(draft) = self.add_virtual.as_mut() {
                    draft.placement = placement_from_key(&value);
                }
            }
            // An Add in flight cannot be cancelled: its reply closes the
            // dialog.
            Event::AddVirtualCancel if self.adding() => {}
            Event::AddVirtualCancel => self.close_add_virtual(ctx),
            Event::AddVirtualConfirm => return self.create_virtual(ctx),
            Event::MonitorsLoaded(names, outputs) => {
                self.monitors = if outputs.is_empty() {
                    names
                } else {
                    outputs.iter().map(|output| output.name.clone()).collect() // clone: the names list owns its copies.
                };
                self.outputs = outputs;
                self.fit_add_virtual();
            }
            Event::VirtualKeySize(value) => {
                let Some(value) = rounded_i64(value, 48, 160) else {
                    return Task::none();
                };
                return self.virtual_value_moved(VirtualValue::KeySize, value, ctx);
            }
            Event::VirtualKeySizeTick => {
                if let Some(value) = self.virtual_key_size.tick(ctx.now()) {
                    return self.set_virtual_value(VirtualValue::KeySize, value, ctx);
                }
            }
            Event::VirtualKeySizeSettle => {
                if let Some((key_size, _, _, _)) = self.daemon_virtual_values(ctx) {
                    let _shown = self.virtual_key_size.value(key_size, ctx.now());
                }
            }
            Event::VirtualOpacity(value) => {
                let Some(value) = rounded_i64(value, 20, 100) else {
                    return Task::none();
                };
                return self.virtual_value_moved(VirtualValue::Opacity, value, ctx);
            }
            Event::VirtualOpacityTick => {
                if let Some(value) = self.virtual_opacity.tick(ctx.now()) {
                    return self.set_virtual_value(VirtualValue::Opacity, value, ctx);
                }
            }
            Event::VirtualOpacitySettle => {
                if let Some((_, opacity, _, _)) = self.daemon_virtual_values(ctx) {
                    let _shown = self.virtual_opacity.value(opacity, ctx.now());
                }
            }
            Event::VirtualX(delta) => {
                return self.move_virtual_coordinate(VirtualValue::X, delta, ctx);
            }
            Event::VirtualXTick => {
                if let Some(value) = self.virtual_x.tick(ctx.now()) {
                    return self.set_virtual_value(VirtualValue::X, value, ctx);
                }
            }
            Event::VirtualXSettle => {
                if let Some((_, _, x, _)) = self.daemon_virtual_values(ctx) {
                    let _shown = self.virtual_x.value(x, ctx.now());
                }
            }
            Event::VirtualY(delta) => {
                return self.move_virtual_coordinate(VirtualValue::Y, delta, ctx);
            }
            Event::VirtualYTick => {
                if let Some(value) = self.virtual_y.tick(ctx.now()) {
                    return self.set_virtual_value(VirtualValue::Y, value, ctx);
                }
            }
            Event::VirtualYSettle => {
                if let Some((_, _, _, y)) = self.daemon_virtual_values(ctx) {
                    let _shown = self.virtual_y.value(y, ctx.now());
                }
            }
            Event::VirtualPlacement(value) => {
                let placement = placement_from_key(&value);
                // Going floating names the workspace the monitor shows, so
                // WORKSPACE never shows a placeholder.
                let mut workspace = None;
                if placement == VirtualPlacement::Floating
                    && let Some(device) = self.selected_update(ctx)
                    && let Some(surface) = device.parts().settings.parts().virtual_surface.as_ref()
                {
                    match floating_workspace(&self.outputs, surface) {
                        FloatingWorkspace::Stored => {}
                        FloatingWorkspace::Name(name) => workspace = Some(name),
                        // deckd refuses floating without a workspace;
                        // the tab is disabled, and nothing else sends it.
                        FloatingWorkspace::Unavailable => return Task::none(),
                    }
                }
                return self.virtual_patch(
                    VirtualSurfacePatch {
                        placement: Some(placement),
                        workspace,
                        ..VirtualSurfacePatch::default()
                    },
                    ctx,
                );
            }
            Event::VirtualVisibility(visible) => {
                if visible {
                    let running = self
                        .selected
                        .as_ref()
                        .and_then(|selected| {
                            self.virtual_status
                                .as_ref()
                                .filter(|(device, _)| device == selected)
                        })
                        .is_some_and(|(_, status)| status.is_running());
                    if running {
                        self.virtual_visibility_write = true;
                        return self.virtual_patch(
                            VirtualSurfacePatch {
                                visible: Some(true),
                                ..VirtualSurfacePatch::default()
                            },
                            ctx,
                        );
                    }
                    return self.start_virtual_surface(ctx);
                }
                self.virtual_visibility_write = true;
                return self.virtual_patch(
                    VirtualSurfacePatch {
                        visible: Some(visible),
                        ..VirtualSurfacePatch::default()
                    },
                    ctx,
                );
            }
            Event::VirtualStarted(device, result) => {
                // clone: another task may still retain the shared worker result.
                match Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone()) {
                    Ok(status) => {
                        self.virtual_status = Some((device.clone(), status)); // clone: status and visibility completion share the target id.
                        self.virtual_error = None;
                        self.virtual_visibility_write = true;
                        return self.virtual_patch_for(
                            device,
                            VirtualSurfacePatch {
                                visible: Some(true),
                                ..VirtualSurfacePatch::default()
                            },
                            ctx,
                        );
                    }
                    Err(error) => {
                        self.busy = false;
                        self.virtual_error =
                            Some(format!("Could not start the on-screen deck. {error}"));
                    }
                }
            }
            Event::VirtualStatus(device, status) => {
                if self.selected.as_ref() == Some(&device) {
                    self.virtual_status = Some((device, status));
                }
            }
            Event::CopyVirtualBind => {
                let Some(device) = self.selected_update(ctx) else {
                    return Task::none();
                };
                return iced::clipboard::write(
                    ctx.platform()
                        .virtual_deck
                        .bind(device.parts().device_id.as_str()),
                );
            }
            Event::VirtualCreated(generation, result) => {
                self.busy = false;
                // clone: another view may retain the shared reply.
                match Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone()) {
                    Ok(reply) => return self.virtual_created(generation, reply, ctx),
                    Err(error) => self.add_virtual_error = Some(error),
                }
            }
            Event::CancelConfirmation => self.clear_confirmation(ctx),
            Event::ConfirmImport => return self.restore(ctx),
            Event::ConfirmRemove => return self.remove_device(ctx),
            Event::ConfirmReset => return self.reset_device(ctx),
            Event::DeviceWritten(result) => {
                self.busy = false;
                // clone: another view may retain the shared reply.
                let result = Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone());
                if result.is_err()
                    && let Some(device) = self.reset_in_flight.take()
                {
                    ctx.settings_reset_failed(device);
                }
                match result {
                    Ok(reply) => {
                        self.reset_in_flight = None;
                        self.error = None;
                        if let Some(generation) = ctx
                            .deck()
                            .handle()
                            .map(crate::links::deck::Handle::generation)
                        {
                            let _applied = ctx.deck().model_mut().apply_reply(
                                generation,
                                DeckCoreNotification::DeviceChanged(reply),
                            );
                        }
                    }
                    Err(error) => self.error = Some(error),
                }
                let reconciled = self.deck_changed(ctx);
                if std::mem::take(&mut self.virtual_visibility_write) {
                    return Task::batch([reconciled, self.refresh_virtual_status(ctx)]);
                }
                return reconciled;
            }
            Event::WriteFinished(result) => {
                self.busy = false;
                match result {
                    Ok(()) => self.error = None,
                    Err(error) => self.error = Some(error.to_string()),
                }
            }
            Event::Removed(generation, result) => {
                self.busy = false;
                match result {
                    // The removal notification carries no catalogue revision; without
                    // the reply's, the next Add or Remove reports a revision conflict.
                    Ok(revision) => {
                        self.error = None;
                        let _current = ctx
                            .deck()
                            .model_mut()
                            .advance_catalog_revision(generation, revision);
                    }
                    Err(error) => self.error = Some(error.to_string()),
                }
            }
            Event::Exported(device, result) => {
                self.busy = false;
                // clone: another view may retain the shared reply.
                match Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone()) {
                    Ok(reply) => {
                        self.error = None;
                        self.status = Some(BackupStatus {
                            device,
                            restore: false,
                            text: crate::screens::backup_text::created(
                                format!(
                                    "Backup created with {}, {} and {}.",
                                    counted(reply.summary.profile_count.get(), "profile"),
                                    counted(reply.summary.control_count.get(), "control"),
                                    counted(reply.summary.resource_count.get(), "image resource")
                                ),
                                &reply.summary.plugin_settings,
                            ),
                        });
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            Event::Restored(device, result) => {
                self.busy = false;
                // clone: another view may retain the shared reply.
                match Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone()) {
                    Ok(reply) => {
                        self.error = None;
                        let parts = reply.inspection.parts();
                        // Each noun is singular for 1.
                        self.status = Some(BackupStatus {
                            device,
                            restore: true,
                            text: format!(
                                "Restored {}, {} and {}.\n{}",
                                counted(parts.profile_count.get(), "profile"),
                                counted(parts.control_count.get(), "control"),
                                counted(parts.resource_count.get(), "image resource"),
                                crate::screens::backup_text::restored(&reply)
                            ),
                        });
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            Event::Inspected(result) => {
                self.busy = false;
                // clone: another view may retain the shared reply.
                match Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone()) {
                    // Only a reply for the pending path opens the
                    // confirmation.
                    Ok(inspection) if self.pending_import.is_some() => {
                        self.inspection = Some(inspection);
                        let _opened = ctx.try_open_overlay(
                            OverlayEntry::new(
                                EntryId::new(DEVICE_IMPORT_ENTRY),
                                self.screen,
                                OverlayKind::Dialog,
                            )
                            .route(match self.host {
                                DevicesHost::Settings => "settings.devices.import-confirm",
                                DevicesHost::LegacySheet => "device.restore",
                            })
                            .owner_entry(self.owner_entry.clone()) // clone: the entry names its owner.
                            .initial_focus(FocusId(ids::CONFIRM_CANCEL.to_owned())),
                        );
                    }
                    Ok(_) => {}
                    Err(error) => {
                        self.pending_import = None;
                        self.error = Some(error);
                    }
                }
            }
            Event::AssetImported(result) => {
                self.busy = false;
                // clone: another view may retain the shared reply.
                match Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone()) {
                    Ok(result) => {
                        let custom = self.selected_update(ctx).is_some_and(|device| {
                            device.parts().settings.parts().screensaver.source
                                == ScreensaverSource::CustomImage
                        });
                        let asset = Patch::Set(result.asset.parts().asset.clone()); // clone: the settings request owns the imported asset.
                        let patch = if custom {
                            ScreensaverPatch {
                                asset,
                                ..ScreensaverPatch::default()
                            }
                        } else {
                            // Custom image starts at `fit` on a black background.
                            ScreensaverPatch {
                                enabled: Some(true),
                                source: Some(ScreensaverSource::CustomImage),
                                asset,
                                fit: Some(Fit::Fit),
                                background: black_background(),
                                ..ScreensaverPatch::default()
                            }
                        };
                        return self.screensaver_patch(patch, ctx);
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            Event::PosterLoaded {
                class,
                source,
                art,
                result,
            } => {
                // A poster retinted for an earlier deck theme is dropped.
                let choice = self.selected.as_ref().and_then(|id| {
                    let model = ctx.deck().model();
                    model
                        .device(id)
                        .map(|_| palette_choice(model.status.as_ref()))
                });
                let expected = choice.map(|choice| {
                    let theme = match choice {
                        PaletteChoice::Themed => ctx.deck_art(),
                        PaletteChoice::Neutral => myxstream_artwork::DeckTheme::neutral_ref(),
                    };
                    poster_art_token(choice, theme)
                });
                if expected.as_deref() != Some(art.as_ref()) {
                    return Task::none();
                }
                // clone: another view may retain the shared decode reply.
                if let Ok(images) =
                    // clone: another view may retain the shared reply.
                    Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone())
                {
                    self.posters.insert((class, source), images);
                    self.posters_palette = choice;
                }
            }
            Event::BrandingLoaded { art, result } => {
                let projection = self.selected.as_ref().and_then(|id| {
                    let model = ctx.deck().model();
                    model.device(id).map(|device| {
                        (
                            palette_choice(model.status.as_ref()),
                            device.parts().settings.parts().screensaver.background,
                        )
                    })
                });
                let expected = projection.map(|(choice, background)| {
                    let theme = match choice {
                        PaletteChoice::Themed => ctx.deck_art(),
                        PaletteChoice::Neutral => myxstream_artwork::DeckTheme::neutral_ref(),
                    };
                    preview_art_token(choice, theme, background)
                });
                if expected.as_deref() != Some(art.as_ref()) {
                    return Task::none();
                }
                // clone: another view may retain the shared decode reply.
                if let Ok(image) =
                    // clone: another view may retain the shared reply.
                    Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone())
                {
                    self.branding = Some(image);
                } else {
                    self.branding_art = None;
                }
            }
            Event::CustomPreviewLoaded(result) => {
                // clone: another view may retain the shared decode reply.
                if let Ok(image) =
                    // clone: another view may retain the shared reply.
                    Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone())
                {
                    self.custom_preview = Some(image);
                }
            }
            Event::CloseRoute => {
                ctx.close_overlay(self.owner_entry.clone()); // clone: the request names the entry.
            }
        }
        Task::none()
    }

    /// `onMoved`: the value is
    /// pending; a send leaves at most every 50 ms and the slider holds its
    /// value until deckd reports it or 1000 ms pass.
    fn brightness_moved(&mut self, value: f64, ctx: &mut RootCtx<'_>) -> Task<Event> {
        if !self.connected(ctx) || !value.is_finite() {
            return Task::none();
        }
        let Ok(percent) = format!("{:.0}", value.clamp(0.0, 100.0)).parse::<u8>() else {
            return Task::none();
        };
        let now = ctx.now();
        if let Some(send) = self.brightness.moved(percent, now) {
            return self.set_brightness(send, ctx);
        }
        ctx.schedule(
            now + BrightnessHold::SEND_INTERVAL,
            ScreenDue::DevicesBrightnessSend(self.host),
        );
        Task::none()
    }

    /// A settled touch light value is shown at once and stored
    /// through `deck.device.updateSettings`; the slider holds it until
    /// deckd reports it or 1000 ms pass.
    fn commit_touch_brightness(&mut self, value: f64, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(device) = self.selected_update(ctx) else {
            return Task::none();
        };
        let (Some(value), Some(_)) = (
            whole_percent(value),
            device.parts().settings.parts().touch_brightness,
        ) else {
            return Task::none();
        };
        if !device.parts().connected {
            return Task::none();
        }
        let Some(percent) = Percent::new(value) else {
            return Task::none();
        };
        let now = ctx.now();
        self.touch_brightness.committed(value, now);
        ctx.schedule(
            now + BrightnessHold::SETTLE_TIMEOUT,
            ScreenDue::DevicesTouchBrightnessSettle(self.host),
        );
        self.update_settings(
            UpdateSettingsParams {
                touch_brightness: Some(percent),
                ..empty_settings(device.parts().device_id.clone()) // clone: the request owns the device id.
            },
            ctx,
        )
    }

    fn set_brightness(&mut self, value: u8, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let now = ctx.now();
        ctx.schedule(
            now + BrightnessHold::SETTLE_TIMEOUT,
            ScreenDue::DevicesBrightnessSettle(self.host),
        );
        let (Some(device_id), Some(percent)) =
            // clone: the request owns the device id.
            (self.selected.clone(), Percent::new(i64::from(value)))
        else {
            return Task::none();
        };
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::done(Event::WriteFinished(Err(Arc::from(ctx.deck().error()))));
        };
        Task::perform(
            handle.call::<SetBrightness>(BrightnessParams { device_id, percent }),
            |result| {
                Event::WriteFinished(
                    result
                        .map(|_| ())
                        .map_err(|error| Arc::from(error.to_string())),
                )
            },
        )
    }

    fn colour_trim_moved(
        &mut self,
        channel: ColourTrimChannel,
        value: f64,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        let Some(device) = self.selected_update(ctx) else {
            return Task::none();
        };
        if !device.parts().connected
            || device.parts().is_virtual
            || !device.parts().capabilities.visual
            || !value.is_finite()
        {
            return Task::none();
        }
        let (minimum, maximum) = channel.range();
        let scaled = if channel == ColourTrimChannel::Gamma {
            value * 100.0
        } else {
            value
        };
        #[expect(clippy::cast_precision_loss, reason = "small bounded display values")]
        let Ok(value) = format!("{:.0}", scaled.clamp(minimum as f64, maximum as f64)).parse()
        else {
            return Task::none();
        };
        let now = ctx.now();
        if let Some(send) = self.colour_trim_hold(channel).moved(value, now) {
            return self.set_colour_trim(channel, send, ctx);
        }
        ctx.schedule(
            now + BrightnessHold::SEND_INTERVAL,
            ScreenDue::DevicesColourTrimSend(self.host),
        );
        Task::none()
    }

    fn set_colour_trim(
        &mut self,
        channel: ColourTrimChannel,
        value: i64,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        let Some(device) = self.selected_update(ctx) else {
            return Task::none();
        };
        let mut patch = ColourTrimPatch::default();
        match channel {
            ColourTrimChannel::Red => patch.red = ColourGain::new(value),
            ColourTrimChannel::Green => patch.green = ColourGain::new(value),
            ColourTrimChannel::Blue => patch.blue = ColourGain::new(value),
            ColourTrimChannel::Gamma => patch.gamma = ColourGamma::new(value),
        }
        let Ok(patch) = super::AtLeastOne::new(patch) else {
            return Task::none();
        };
        ctx.schedule(
            ctx.now() + BrightnessHold::SETTLE_TIMEOUT,
            ScreenDue::DevicesColourTrimSettle(self.host),
        );
        self.update_settings(
            UpdateSettingsParams {
                colour_trim: Patch::Set(patch),
                ..empty_settings(device.parts().device_id.clone()) // clone: the selected snapshot retains its device id.
            },
            ctx,
        )
    }

    fn reset_colour_trim(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(device) = self.selected_update(ctx) else {
            return Task::none();
        };
        if !device.parts().connected
            || device.parts().is_virtual
            || !device.parts().capabilities.visual
        {
            return Task::none();
        }
        for channel in ColourTrimChannel::ALL {
            self.colour_trim_hold(channel).clear();
        }
        self.update_settings(
            UpdateSettingsParams {
                colour_trim: Patch::Clear,
                ..empty_settings(device.parts().device_id.clone()) // clone: the selected snapshot retains its device id.
            },
            ctx,
        )
    }

    fn virtual_value_moved(
        &mut self,
        field: VirtualValue,
        value: i64,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        let Some(device) = self.selected_update(ctx) else {
            return Task::none();
        };
        if !device.parts().is_virtual {
            return Task::none();
        }
        let now = ctx.now();
        let hold = match field {
            VirtualValue::KeySize => &mut self.virtual_key_size,
            VirtualValue::Opacity => &mut self.virtual_opacity,
            VirtualValue::X => &mut self.virtual_x,
            VirtualValue::Y => &mut self.virtual_y,
        };
        if let Some(send) = hold.moved(value, now) {
            return self.set_virtual_value(field, send, ctx);
        }
        let due = match field {
            VirtualValue::KeySize | VirtualValue::X | VirtualValue::Y => {
                ScreenDue::DevicesVirtualKeySizeSend(self.host)
            }
            VirtualValue::Opacity => ScreenDue::DevicesVirtualOpacitySend(self.host),
        };
        ctx.schedule(now + BrightnessHold::SEND_INTERVAL, due);
        Task::none()
    }

    fn move_virtual_coordinate(
        &mut self,
        field: VirtualValue,
        delta: i32,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        let Some((_, _, daemon_x, daemon_y)) = self.daemon_virtual_values(ctx) else {
            return Task::none();
        };
        let current = match field {
            VirtualValue::X => self.virtual_x.shown(daemon_x),
            VirtualValue::Y => self.virtual_y.shown(daemon_y),
            VirtualValue::KeySize | VirtualValue::Opacity => return Task::none(),
        };
        let value = current
            .saturating_add(i64::from(delta).saturating_mul(VIRTUAL_COORDINATE_STEP))
            .clamp(0, VIRTUAL_COORDINATE_MAX);
        self.virtual_value_moved(field, value, ctx)
    }

    fn set_virtual_value(
        &mut self,
        field: VirtualValue,
        value: i64,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        let due = match field {
            VirtualValue::KeySize | VirtualValue::X | VirtualValue::Y => {
                ScreenDue::DevicesVirtualKeySizeSettle(self.host)
            }
            VirtualValue::Opacity => ScreenDue::DevicesVirtualOpacitySettle(self.host),
        };
        ctx.schedule(ctx.now() + BrightnessHold::SETTLE_TIMEOUT, due);
        let patch = match field {
            VirtualValue::KeySize => {
                let Some(value) = VirtualKeySize::new(value) else {
                    return Task::none();
                };
                VirtualSurfacePatch {
                    key_size: Some(value),
                    ..VirtualSurfacePatch::default()
                }
            }
            VirtualValue::Opacity => {
                let Some(value) = VirtualOpacity::new(value) else {
                    return Task::none();
                };
                VirtualSurfacePatch {
                    opacity: Some(value),
                    ..VirtualSurfacePatch::default()
                }
            }
            VirtualValue::X | VirtualValue::Y => {
                let Some(value) = VirtualCoordinate::new(value) else {
                    return Task::none();
                };
                if field == VirtualValue::X {
                    VirtualSurfacePatch {
                        x: Some(value),
                        ..VirtualSurfacePatch::default()
                    }
                } else {
                    VirtualSurfacePatch {
                        y: Some(value),
                        ..VirtualSurfacePatch::default()
                    }
                }
            }
        };
        self.virtual_patch(patch, ctx)
    }
}
