//! Device mutations, confirmations and keyboard interaction.

use super::{
    ADD_VIRTUAL_ENTRY, Arc, AtLeastOne, ClientPath, DEVICE_IMPORT_ENTRY, DEVICE_REMOVE_ENTRY,
    DevicePathParams, DeviceResult, DevicesHost, DismissReason, DisplayPowerParams, DisplayState,
    EntryId, Event, ExportDevice, FaceImage, FileDialogKind, FocusId, ImportAsset, InspectDevice,
    Key, KeyChord, MENU_ENTRY, MenuTarget, OverlayEntry, OverlayKind, PathBuf, PathParams,
    PendingImport, PowerState, Rectangle, Remove, RemoveParams, RemoveTarget, Reset, ResetParams,
    RestoreDevice, RestoreDeviceParams, RootCtx, SetDisplayPower, State, Task, UpdateSettings,
    UpdateSettingsParams, awaiting_setup, backup_export_error, ids,
};

impl State {
    /// `deck.device.updateSettings`, never with a revision.
    pub(super) fn update_settings(
        &mut self,
        params: UpdateSettingsParams,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        let Ok(params) = AtLeastOne::new(params) else {
            return Task::none();
        };
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::done(Event::DeviceWritten(Arc::new(Err(ctx
                .deck()
                .error()
                .to_owned()))));
        };
        self.busy = true;
        Task::perform(handle.call::<UpdateSettings>(params), |result| {
            Event::DeviceWritten(Arc::new(result.map_err(|error| error.to_string())))
        })
    }

    /// **Sleep now** / **Wake**.
    pub(super) fn display_power(
        &mut self,
        state: PowerState,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        let Some(device) = self.selected_update(ctx) else {
            return Task::none();
        };
        let sleeping = device.parts().display.parts().state == DisplayState::Sleeping;
        let allowed = device.parts().connected
            && !self.busy
            && match state {
                PowerState::Sleeping => !sleeping,
                PowerState::Awake => sleeping,
            };
        if !allowed {
            return Task::none();
        }
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::done(Event::DeviceWritten(Arc::new(Err(ctx
                .deck()
                .error()
                .to_owned()))));
        };
        self.busy = true;
        let params = DisplayPowerParams {
            device_id: device.parts().device_id.clone(), // clone: the request owns the device id.
            state,
        };
        Task::perform(handle.call::<SetDisplayPower>(params), |result| {
            Event::DeviceWritten(Arc::new(result.map_err(|error| error.to_string())))
        })
    }

    /// **Remove device…** (only while offline). The dialogue binds the
    /// device, its name and the catalogue revision it was opened for.
    pub(super) fn open_remove(&mut self, ctx: &mut RootCtx<'_>) {
        let Some(device) = self.selected_update(ctx) else {
            return;
        };
        let Some(catalog_revision) = ctx.deck().model().catalog_revision else {
            return;
        };
        if (device.parts().connected && !device.parts().is_virtual) || self.busy {
            return;
        }
        self.remove_target = Some(RemoveTarget {
            device: device.parts().device_id.clone(), // clone: the confirmation owns its target.
            name: device.parts().name.to_string(),
            catalog_revision,
            is_virtual: device.parts().is_virtual,
        });
        let _opened = ctx.try_open_overlay(
            OverlayEntry::new(
                EntryId::new(DEVICE_REMOVE_ENTRY),
                self.screen,
                OverlayKind::Dialog,
            )
            .route(match self.host {
                DevicesHost::Settings => "settings.devices.remove",
                DevicesHost::LegacySheet => "device.remove",
            })
            .owner_entry(self.owner_entry.clone()) // clone: the entry names its owner.
            .initial_focus(FocusId(ids::CONFIRM_CANCEL.to_owned())),
        );
    }

    /// **Reset deck…**: connected physical
    /// decks bind their identity, display name and catalogue revision when
    /// the confirmation opens.
    pub(super) fn open_reset(&mut self, ctx: &mut RootCtx<'_>) {
        let Some(device) = self.selected_update(ctx) else {
            return;
        };
        let Some(catalog_revision) = ctx.deck().model().catalog_revision else {
            return;
        };
        if (!super::can_reset_invalid(&device)
            && (self.host != DevicesHost::Settings
                || !device.parts().connected
                || device.parts().is_virtual
                || awaiting_setup(&device)))
            || self.busy
        {
            return;
        }
        self.reset_target = Some(RemoveTarget {
            device: device.parts().device_id.clone(), // clone: the confirmation owns its target.
            name: device.parts().name.to_string(),
            catalog_revision,
            is_virtual: false,
        });
        let _opened = ctx.try_open_overlay(
            OverlayEntry::new(
                EntryId::new(DEVICE_REMOVE_ENTRY),
                self.screen,
                OverlayKind::Dialog,
            )
            .route("settings.devices.reset")
            .owner_entry(self.owner_entry.clone()) // clone: the entry names its owner.
            .initial_focus(FocusId(ids::CONFIRM_CANCEL.to_owned())),
        );
    }

    /// **Import**: only a compatible inspection,
    /// for the device and catalogue revision it was inspected against, and
    /// only while that device is still connected.
    pub(super) fn restore(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        if self.busy || ctx.overlays().top_id().map(EntryId::as_str) != Some(DEVICE_IMPORT_ENTRY) {
            return Task::none();
        }
        let (Some(pending), Some(inspection)) =
            (self.pending_import.as_ref(), self.inspection.as_ref())
        else {
            return Task::none();
        };
        let parts = inspection.inspection.parts();
        if !parts.compatible {
            return Task::none();
        }
        let model = ctx.deck().model();
        let still_bound = parts.device_id == pending.device
            && model.catalog_revision == Some(parts.catalog_revision)
            && model
                .device(&parts.device_id)
                .is_some_and(|device| device.parts().connected);
        if !still_bound {
            self.error = Some("The device changed since the backup was inspected.".to_owned());
            self.clear_confirmation(ctx);
            return Task::none();
        }
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::done(Event::WriteFinished(Err(Arc::from(ctx.deck().error()))));
        };
        let device = parts.device_id.clone(); // clone: the result names the restored device.
        let params = RestoreDeviceParams {
            device_id: parts.device_id.clone(), // clone: the request owns the inspected device id.
            path: pending.path.clone(),         // clone: the request owns the inspected path.
            expected_revision: parts.catalog_revision,
            expected_archive_sha256: parts.archive_sha256.clone(), // clone: the request binds the inspected digest.
            confirm: true,
        };
        self.busy = true;
        self.clear_confirmation(ctx);
        Task::perform(handle.call_long::<RestoreDevice>(params), move |result| {
            Event::Restored(device, Arc::new(result.map_err(|error| error.to_string())))
        })
    }

    /// **Remove device**: the bound device, still
    /// offline, at the catalogue revision the dialogue opened on.
    pub(super) fn remove_device(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        if self.busy {
            return Task::none();
        }
        // clone: the request reads the bound target.
        let Some(target) = self.remove_target.clone() else {
            // clone: the request reads the bound target.
            return Task::none();
        };
        let model = ctx.deck().model();
        let removable = model.catalog_revision == Some(target.catalog_revision)
            && model
                .device(&target.device)
                .is_some_and(|device| device.parts().is_virtual || !device.parts().connected);
        if !removable {
            self.error = Some("The device changed. Review it before removing.".to_owned());
            self.clear_confirmation(ctx);
            return Task::none();
        }
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::done(Event::WriteFinished(Err(Arc::from(ctx.deck().error()))));
        };
        let params = RemoveParams {
            device_id: target.device,
            expected_revision: target.catalog_revision,
            confirm: true,
        };
        self.busy = true;
        self.clear_confirmation(ctx);
        if self.host == DevicesHost::LegacySheet {
            // The sheet closes with the dialog.
            ctx.close_overlay(self.owner_entry.clone()); // clone: the request names the entry.
        }
        let generation = handle.generation();
        Task::perform(handle.call::<Remove>(params), move |result| {
            Event::Removed(
                generation,
                result
                    .map(|reply| reply.catalog_revision)
                    .map_err(|error| Arc::from(error.to_string())),
            )
        })
    }

    /// **Reset deck**: send M48 for the captured connected device and
    /// revision, then reconcile the returned unprepared row immediately.
    pub(super) fn reset_device(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        if self.busy {
            return Task::none();
        }
        // clone: the request reads the bound target.
        let Some(target) = self.reset_target.clone() else {
            return Task::none();
        };
        let model = ctx.deck().model();
        let still_connected = model.catalog_revision == Some(target.catalog_revision)
            && model
                .device(&target.device)
                .is_some_and(|device| device.parts().connected);
        if !still_connected {
            self.error = Some("The device changed. Review it before resetting.".to_owned());
            self.clear_confirmation(ctx);
            return Task::none();
        }
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::done(Event::DeviceWritten(Arc::new(Err(ctx
                .deck()
                .error()
                .to_owned()))));
        };
        let params = ResetParams {
            device_id: target.device.clone(), // clone: Control records the reset target before the RPC can publish notifications.
            expected_revision: target.catalog_revision,
            confirm: true,
        };
        ctx.settings_reset_started(target.device.clone()); // clone: Settings retains the target until this request completes.
        self.reset_in_flight = Some(target.device);
        self.busy = true;
        self.clear_confirmation(ctx);
        Task::perform(handle.call::<Reset>(params), |result| {
            Event::DeviceWritten(Arc::new(
                result
                    .map(|reply| DeviceResult {
                        revision: reply.revision,
                        device: reply.device,
                    })
                    .map_err(|error| error.to_string()),
            ))
        })
    }

    /// Every dismissal clears the pending import.
    pub(super) fn clear_confirmation(&mut self, ctx: &mut RootCtx<'_>) {
        self.pending_import = None;
        self.inspection = None;
        self.remove_target = None;
        self.reset_target = None;
        for entry in [DEVICE_IMPORT_ENTRY, DEVICE_REMOVE_ENTRY] {
            let id = EntryId::new(entry);
            if ctx.overlays().contains(&id) {
                ctx.close_overlay(id);
            }
        }
    }

    pub fn file_chosen(
        &mut self,
        kind: FileDialogKind,
        path: Option<PathBuf>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        let banner_restore = self.banner_restore.take();
        let Some(path) = path else {
            if matches!(
                kind,
                FileDialogKind::ImportDeviceSettings | FileDialogKind::RestoreDeviceBackup
            ) {
                self.pending_import = None;
            }
            return Task::none();
        };
        // The chooser opened on a set-up deck; a reset meanwhile leaves
        // nothing to export or import, so the reduced form's refusal holds
        // after the chooser too.
        let backup = matches!(
            kind,
            FileDialogKind::ExportDeviceSettings | FileDialogKind::BackUpDevice
        );
        let restore = matches!(
            kind,
            FileDialogKind::ImportDeviceSettings | FileDialogKind::RestoreDeviceBackup
        );
        // The unprepared banner's own chooser restores the deck it opened
        // for.
        let from_banner = restore && banner_restore.is_some() && banner_restore == self.selected;
        if (backup || restore) && self.selected_awaits_setup(ctx) && !from_banner {
            if restore {
                self.pending_import = None;
            }
            return Task::none();
        }
        let preview_path = path.clone(); // clone: the local preview reads the same file.
        let Some(client) = path
            .to_str()
            .and_then(|text| ClientPath::new(text.to_owned()).ok())
        else {
            return Task::none();
        };
        // clone: the request owns the device id.
        let Some(device_id) = self.selected.clone() else {
            return Task::none();
        };
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::done(Event::WriteFinished(Err(Arc::from(ctx.deck().error()))));
        };
        match kind {
            FileDialogKind::ExportDeviceSettings | FileDialogKind::BackUpDevice => {
                self.busy = true;
                let device = device_id.clone(); // clone: the result names the exported device.
                Task::perform(
                    handle.call_long::<ExportDevice>(DevicePathParams {
                        device_id,
                        path: client,
                    }),
                    move |result| {
                        let result = result.map_err(|error| backup_export_error(&error));
                        Event::Exported(device, Arc::new(result))
                    },
                )
            }
            FileDialogKind::ImportDeviceSettings | FileDialogKind::RestoreDeviceBackup => {
                if !self.connected(ctx) {
                    return Task::none();
                }
                self.pending_import = Some(PendingImport {
                    device: device_id.clone(), // clone: the pending import binds its device.
                    path: client.clone(),      // clone: the restore reuses the inspected path.
                });
                self.busy = true;
                Task::perform(
                    handle.call_long::<InspectDevice>(DevicePathParams {
                        device_id,
                        path: client,
                    }),
                    |result| Event::Inspected(Arc::new(result.map_err(|error| error.to_string()))),
                )
            }
            FileDialogKind::ScreensaverImage => {
                if !self.connected(ctx) {
                    return Task::none();
                }
                self.busy = true;
                let import = Task::perform(
                    handle.call::<ImportAsset>(PathParams { path: client }),
                    |result| {
                        Event::AssetImported(Arc::new(result.map_err(|error| error.to_string())))
                    },
                );
                let preview = Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let bytes = std::fs::read(&preview_path).map_err(|error| {
                                format!("screensaver image read failed: {error}")
                            })?;
                            FaceImage::decode(&bytes, "image://myxart/saver/custom")
                                .map_err(|error| error.to_string())
                        })
                        .await
                        .map_err(|error| format!("screensaver image worker failed: {error}"))?
                    },
                    |result| Event::CustomPreviewLoaded(Arc::new(result)),
                );
                Task::batch([import, preview])
            }
            _ => Task::none(),
        }
    }

    pub fn dismissed(
        &mut self,
        entry: &EntryId,
        _reason: DismissReason,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        match entry.as_str() {
            ADD_VIRTUAL_ENTRY => {
                self.add_virtual = None;
                self.menu = None;
            }
            DEVICE_IMPORT_ENTRY | DEVICE_REMOVE_ENTRY => {
                self.clear_confirmation(ctx);
            }
            MENU_ENTRY => self.menu = None,
            _ => {}
        }
        Task::none()
    }

    /// Return/Enter/Space or an AT Click on a control of this form; every
    /// guard the view applies is re-checked by the event handlers.
    pub fn activate(&mut self, id: &str, ctx: &mut RootCtx<'_>) -> Option<Task<Event>> {
        let device = self.selected_update(ctx);
        let event = match id {
            ids::ADD_VIRTUAL => Event::OpenAddVirtual,
            ids::ADD_VIRTUAL_COLUMNS_DOWN => Event::AddVirtualColumns(-1),
            ids::ADD_VIRTUAL_COLUMNS_UP => Event::AddVirtualColumns(1),
            ids::ADD_VIRTUAL_ROWS_DOWN => Event::AddVirtualRows(-1),
            ids::ADD_VIRTUAL_ROWS_UP => Event::AddVirtualRows(1),
            ids::VIRTUAL_COLUMNS_DOWN => Event::VirtualColumns(-1),
            ids::VIRTUAL_COLUMNS_UP => Event::VirtualColumns(1),
            ids::VIRTUAL_ROWS_DOWN => Event::VirtualRows(-1),
            ids::VIRTUAL_ROWS_UP => Event::VirtualRows(1),
            ids::ADD_VIRTUAL_EDGE => Event::OpenMenu(MenuTarget::AddEdge, Rectangle::default()),
            ids::ADD_VIRTUAL_MONITOR => {
                Event::OpenMenu(MenuTarget::AddMonitor, Rectangle::default())
            }
            ids::ADD_VIRTUAL_CANCEL => Event::AddVirtualCancel,
            ids::ADD_VIRTUAL_CONFIRM => Event::AddVirtualConfirm,
            ids::VIRTUAL_EDGE => Event::OpenMenu(MenuTarget::VirtualEdge, Rectangle::default()),
            ids::VIRTUAL_WORKSPACE => {
                Event::OpenMenu(MenuTarget::VirtualWorkspace, Rectangle::default())
            }
            ids::ADD_VIRTUAL_WORKSPACE => {
                Event::OpenMenu(MenuTarget::AddWorkspace, Rectangle::default())
            }
            ids::VIRTUAL_MONITOR => {
                Event::OpenMenu(MenuTarget::VirtualMonitor, Rectangle::default())
            }
            ids::VIRTUAL_VISIBILITY => Event::VirtualVisibility(
                !device
                    .as_ref()
                    .and_then(|device| device.parts().settings.parts().virtual_surface.as_ref())
                    .is_some_and(|surface| surface.visible),
            ),
            ids::VIRTUAL_COPY => Event::CopyVirtualBind,
            ids::SELECT => Event::OpenMenu(MenuTarget::Device, Rectangle::default()),
            ids::SWIPE => Event::ToggleSwipe(
                !device
                    .as_ref()
                    .is_some_and(|device| device.parts().settings.parts().swipe_changes_page),
            ),
            ids::SLEEP => Event::OpenMenu(MenuTarget::Sleep, Rectangle::default()),
            ids::SLEEP_NOW => Event::DisplayPower(PowerState::Sleeping),
            ids::WAKE => Event::DisplayPower(PowerState::Awake),
            ids::COLOUR_TRIM_RESET => Event::ColourTrimReset,
            ids::SAVER => Event::OpenMenu(MenuTarget::Saver, Rectangle::default()),
            ids::SAVER_TIMEOUT => Event::OpenMenu(MenuTarget::SaverTimeout, Rectangle::default()),
            ids::CHOOSE_IMAGE => Event::ChooseImage,
            ids::CLEAR_IMAGE => Event::ClearImage,
            ids::FIT => Event::OpenMenu(MenuTarget::Fit, Rectangle::default()),
            ids::EXPORT => Event::Export,
            ids::IMPORT => Event::Import,
            ids::BANNER_RESTORE => Event::RestoreFromBackup,
            ids::ADD_AS_NEW => Event::AddAsNewDeck,
            // Diagnostics opens through `Event::Diagnostics`, connected only.
            ids::DIAGNOSTICS => {
                if !device
                    .as_ref()
                    .is_some_and(|device| device.parts().connected)
                {
                    return Some(Task::none());
                }
                return Some(Task::done(Event::Diagnostics));
            }
            ids::REMOVE => Event::Remove,
            ids::RESET => Event::Reset,
            ids::RESET_EXPORT => Event::ResetExport,
            ids::CONFIRM_CANCEL => Event::CancelConfirmation,
            ids::RESTORE_CONFIRM => Event::ConfirmImport,
            ids::REMOVE_CONFIRM => Event::ConfirmRemove,
            ids::RESET_CONFIRM => Event::ConfirmReset,
            ids::ROUTE_CLOSE => Event::CloseRoute,
            _ => return None,
        };
        Some(self.update(event, ctx))
    }

    /// AT `SetValue`: typed input, validated as typed (a value
    /// that is not a finite number is refused, never sent).
    pub fn set_value(
        &mut self,
        id: &str,
        text: String,
        ctx: &mut RootCtx<'_>,
    ) -> Option<Task<Event>> {
        match id {
            ids::ADD_VIRTUAL_NAME => Some(self.update(Event::AddVirtualName(text), ctx)),
            ids::NAME => Some(self.update(Event::NameCommit(text), ctx)),
            ids::BACKGROUND => Some(self.update(Event::BackgroundCommit(text), ctx)),
            ids::BRIGHTNESS => Some(
                text.trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite())
                    .map_or_else(Task::none, |value| {
                        self.update(Event::Brightness(value), ctx)
                    }),
            ),
            ids::COLOUR_TRIM_RED
            | ids::COLOUR_TRIM_GREEN
            | ids::COLOUR_TRIM_BLUE
            | ids::COLOUR_TRIM_GAMMA => Some(
                text.trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite())
                    .map_or_else(Task::none, |value| {
                        let channel = match id {
                            ids::COLOUR_TRIM_RED => super::ColourTrimChannel::Red,
                            ids::COLOUR_TRIM_GREEN => super::ColourTrimChannel::Green,
                            ids::COLOUR_TRIM_BLUE => super::ColourTrimChannel::Blue,
                            _ => super::ColourTrimChannel::Gamma,
                        };
                        self.update(Event::ColourTrim(channel, value), ctx)
                    }),
            ),
            // A typed value is a settled one.
            ids::TOUCH_BRIGHTNESS => Some(
                text.trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite())
                    .map_or_else(Task::none, |value| {
                        self.update(Event::TouchBrightnessCommit(value), ctx)
                    }),
            ),
            ids::ADD_VIRTUAL_KEY_SIZE => Some(
                text.trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite())
                    .map_or_else(Task::none, |value| {
                        self.update(Event::AddVirtualKeySize(value), ctx)
                    }),
            ),
            ids::ADD_VIRTUAL_OPACITY => Some(
                text.trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite())
                    .map_or_else(Task::none, |value| {
                        self.update(Event::AddVirtualOpacity(value), ctx)
                    }),
            ),
            ids::VIRTUAL_KEY_SIZE => Some(
                text.trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite())
                    .map_or_else(Task::none, |value| {
                        self.update(Event::VirtualKeySize(value), ctx)
                    }),
            ),
            ids::VIRTUAL_OPACITY => Some(
                text.trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite())
                    .map_or_else(Task::none, |value| {
                        self.update(Event::VirtualOpacity(value), ctx)
                    }),
            ),
            _ => None,
        }
    }

    /// Field mnemonics and Alt+O footer close in the Control Desk sheet.
    pub fn mnemonic(
        &mut self,
        letter: char,
        scope: Option<&EntryId>,
        ctx: &mut RootCtx<'_>,
    ) -> Option<Task<Event>> {
        if self.host != DevicesHost::LegacySheet || scope != Some(&self.owner_entry) {
            return None;
        }
        match letter.to_ascii_lowercase() {
            'n' => {
                ctx.focus_text_input(FocusId(ids::NAME.to_owned()));
                Some(Task::none())
            }
            'b' => {
                ctx.focus_control(FocusId(ids::BRIGHTNESS.to_owned()));
                Some(Task::none())
            }
            'i' => {
                ctx.focus_control(FocusId(ids::SLEEP.to_owned()));
                Some(Task::none())
            }
            'o' => Some(self.update(Event::CloseRoute, ctx)),
            _ => None,
        }
    }

    /// The Control Desk confirmations' bare C/R keys. The host forwards plain keys
    /// while one of them is the top entry.
    pub fn key(&mut self, chord: &KeyChord, ctx: &mut RootCtx<'_>) -> Option<Task<Event>> {
        if self.host != DevicesHost::LegacySheet {
            return None;
        }
        if chord.modifiers.control() && chord.modifiers.alt() && !chord.modifiers.logo() {
            let Key::Character(text) = &chord.key else {
                return None;
            };
            let target = if text.eq_ignore_ascii_case("f") {
                ids::FIT
            } else if text.eq_ignore_ascii_case("b") {
                ids::BACKGROUND
            } else {
                return None;
            };
            ctx.focus_control(FocusId(target.to_owned()));
            return Some(Task::none());
        }
        if !chord.modifiers.is_empty() {
            return None;
        }
        let top = ctx
            .overlays()
            .top_id()
            .map(|entry| entry.as_str().to_owned())?;
        let iced::keyboard::Key::Character(text) = &chord.key else {
            return None;
        };
        let letter = text.chars().next()?.to_ascii_lowercase();
        let event = match (top.as_str(), letter) {
            (DEVICE_IMPORT_ENTRY | DEVICE_REMOVE_ENTRY, 'c') => Event::CancelConfirmation,
            _ => return None,
        };
        Some(self.update(event, ctx))
    }
}
