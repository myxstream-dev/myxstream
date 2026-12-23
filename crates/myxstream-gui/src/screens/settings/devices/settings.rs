//! Device menus, settings fields and virtual-deck creation.

use super::{
    ADD_VIRTUAL_ENTRY, Arc, CreateVirtual, CreateVirtualParams, CreateVirtualResult,
    DeckCoreNotification, DeviceId, DeviceResult, DeviceState, DevicesHost, EntryId, Event,
    FIT_CHOICES, FITS, Fit, Generation, HexColor, MAX_PAGE_KEYS, MENU_ENTRY, MenuEvent, MenuRow,
    MenuState, MenuTarget, MonitorName, Name, OpenMenu, OverlayEntry, OverlayKind, PaletteChoice,
    Patch, Rectangle, ReshapeVirtual, ReshapeVirtualParams, RootCtx, SAVER_CHOICES, SCREENSAVERS,
    SaverPreset, ScreensaverPatch, ScreensaverSource, SleepPreset, State, Task,
    UpdateSettingsParams, ViewCtx, VirtualDimension, VirtualKeySize, VirtualOpacity,
    VirtualPlacement, VirtualShape, VirtualSurfacePatch, WorkspaceName, add_virtual_refusal,
    black_background, device_menu_rows, edge_from_key, edge_key, edge_options, empty_settings,
    fit_value, monitor_rows, ordered, palette_choice, poster_theme, reshape_refusal,
    screensaver_key, sleep_options, sleep_value, token_patch, valid_background,
    virtual_create_error, virtual_deck, workspace_rows,
};

impl State {
    pub(super) fn menu_rows(&self, target: MenuTarget, ctx: &ViewCtx<'_>) -> Vec<MenuRow<'static>> {
        let selected = self.selected_device(ctx);
        match target {
            MenuTarget::Device => device_menu_rows(ctx.deck.model()),
            MenuTarget::Sleep => selected
                .map(|device| {
                    sleep_options(device)
                        .into_iter()
                        .map(|(value, label)| MenuRow::new(label, value))
                        .collect()
                })
                .unwrap_or_default(),
            MenuTarget::SaverTimeout => SAVER_CHOICES
                .iter()
                .map(|(value, label, _)| MenuRow::new(*label, *value))
                .collect(),
            MenuTarget::Saver => SCREENSAVERS
                .iter()
                .map(|(value, label)| MenuRow::new(*label, *value))
                .collect(),
            MenuTarget::Fit => FIT_CHOICES
                .iter()
                .map(|(value, label)| MenuRow::new(*label, *value))
                .collect(),
            MenuTarget::AddEdge | MenuTarget::VirtualEdge => edge_options()
                .into_iter()
                .map(|(value, label)| MenuRow::new(label, value))
                .collect(),
            MenuTarget::AddMonitor | MenuTarget::VirtualMonitor => {
                let current = self.menu_value(target, selected);
                monitor_rows(&self.monitors, &self.outputs, &current)
                    .into_iter()
                    .map(|(value, label)| MenuRow::new(label, value))
                    .collect()
            }
            MenuTarget::AddWorkspace | MenuTarget::VirtualWorkspace => {
                let current = self.menu_value(target, selected);
                let monitor = self.workspace_monitor(target, selected);
                workspace_rows(&self.outputs, &monitor, &current)
                    .into_iter()
                    .map(|(value, label)| MenuRow::new(label, value))
                    .collect()
            }
        }
    }

    /// The monitor whose workspaces a WORKSPACE select lists.
    fn workspace_monitor(&self, target: MenuTarget, device: Option<&DeviceState>) -> String {
        let monitor = if target == MenuTarget::AddWorkspace {
            MenuTarget::AddMonitor
        } else {
            MenuTarget::VirtualMonitor
        };
        self.menu_value(monitor, device)
    }

    pub(super) fn menu_value(&self, target: MenuTarget, device: Option<&DeviceState>) -> String {
        match target {
            MenuTarget::AddEdge => self
                .add_virtual
                .as_ref()
                .map_or_else(String::new, |draft| edge_key(draft.edge).to_owned()),
            MenuTarget::AddMonitor => self
                .add_virtual
                .as_ref()
                // clone: the select widget owns its current value beyond the borrowed draft.
                .map_or_else(String::new, |draft| draft.monitor.clone()),
            MenuTarget::VirtualEdge => device
                .and_then(|device| device.parts().settings.parts().virtual_surface.as_ref())
                .map_or_else(String::new, |surface| edge_key(surface.edge).to_owned()),
            MenuTarget::VirtualMonitor => device
                .and_then(|device| device.parts().settings.parts().virtual_surface.as_ref())
                .map_or_else(String::new, |surface| surface.monitor.as_str().to_owned()),
            MenuTarget::AddWorkspace => self
                .add_virtual
                .as_ref()
                // clone: the select widget owns its current value beyond the borrowed draft.
                .map_or_else(String::new, |draft| draft.workspace.clone()),
            MenuTarget::VirtualWorkspace => device
                .and_then(|device| device.parts().settings.parts().virtual_surface.as_ref())
                .map_or_else(String::new, |surface| surface.workspace.as_str().to_owned()),
            MenuTarget::Device => device
                .map(|device| device.parts().device_id.to_string())
                .unwrap_or_default(),
            MenuTarget::Sleep => device.map(sleep_value).unwrap_or_default(),
            MenuTarget::SaverTimeout => device.map_or_else(String::new, |device| {
                device
                    .parts()
                    .settings
                    .parts()
                    .screensaver
                    .timeout_minutes
                    .minutes()
                    .to_string()
            }),
            MenuTarget::Saver => device.map(screensaver_key).unwrap_or_default(),
            MenuTarget::Fit => device.map_or_else(String::new, |device| {
                fit_value(device.parts().settings.parts().screensaver.fit).to_owned()
            }),
        }
    }

    /// Opens a select's menu; a disabled select opens nothing
    /// (`enabledAction`).
    pub(super) fn open_menu(
        &mut self,
        target: MenuTarget,
        anchor: Rectangle,
        ctx: &mut RootCtx<'_>,
    ) {
        let device = self.selected_update(ctx);
        let allowed = match target {
            MenuTarget::Device => {
                self.host == DevicesHost::Settings
                    && !ordered(&ctx.deck().model().devices).is_empty()
            }
            MenuTarget::Sleep | MenuTarget::Saver | MenuTarget::Fit => device
                .as_ref()
                .is_some_and(|device| device.parts().connected),
            MenuTarget::SaverTimeout => device
                .as_ref()
                .is_some_and(|device| device.parts().connected && screensaver_key(device) != "off"),
            MenuTarget::AddEdge | MenuTarget::AddMonitor | MenuTarget::AddWorkspace => {
                self.add_virtual.is_some()
            }
            MenuTarget::VirtualEdge | MenuTarget::VirtualMonitor | MenuTarget::VirtualWorkspace => {
                device
                    .as_ref()
                    .is_some_and(|device| device.parts().is_virtual)
            }
        };
        if !allowed {
            return;
        }
        let rows: Vec<MenuRow<'static>> = match target {
            MenuTarget::Device => device_menu_rows(ctx.deck().model()),
            MenuTarget::Sleep => device
                .as_ref()
                .map(|device| {
                    sleep_options(device)
                        .into_iter()
                        .map(|(value, label)| MenuRow::new(label, value))
                        .collect()
                })
                .unwrap_or_default(),
            MenuTarget::SaverTimeout => SAVER_CHOICES
                .iter()
                .map(|(value, label, _)| MenuRow::new(*label, *value))
                .collect(),
            MenuTarget::Saver => SCREENSAVERS
                .iter()
                .map(|(value, label)| MenuRow::new(*label, *value))
                .collect(),
            MenuTarget::Fit => FIT_CHOICES
                .iter()
                .map(|(value, label)| MenuRow::new(*label, *value))
                .collect(),
            MenuTarget::AddEdge | MenuTarget::VirtualEdge => edge_options()
                .into_iter()
                .map(|(value, label)| MenuRow::new(label, value))
                .collect(),
            MenuTarget::AddMonitor | MenuTarget::VirtualMonitor => {
                let current = self.menu_value(target, device.as_ref());
                monitor_rows(&self.monitors, &self.outputs, &current)
                    .into_iter()
                    .map(|(value, label)| MenuRow::new(label, value))
                    .collect()
            }
            MenuTarget::AddWorkspace | MenuTarget::VirtualWorkspace => {
                let current = self.menu_value(target, device.as_ref());
                let monitor = self.workspace_monitor(target, device.as_ref());
                workspace_rows(&self.outputs, &monitor, &current)
                    .into_iter()
                    .map(|(value, label)| MenuRow::new(label, value))
                    .collect()
            }
        };
        let selected = self.menu_value(target, device.as_ref());
        self.menu = Some(OpenMenu {
            target,
            anchor,
            state: MenuState::shown(&rows, Some(&selected)),
        });
        let _opened = ctx.try_open_overlay(
            OverlayEntry::new(EntryId::new(MENU_ENTRY), self.screen, OverlayKind::Popup)
                .route("settings.devices.select-menu")
                .owner_entry(
                    if matches!(
                        target,
                        MenuTarget::AddEdge | MenuTarget::AddMonitor | MenuTarget::AddWorkspace
                    ) {
                        EntryId::new(ADD_VIRTUAL_ENTRY)
                    } else {
                        self.owner_entry.clone() // clone: the entry names its owner.
                    },
                ),
        );
    }

    pub(super) fn menu_event(
        &mut self,
        target: MenuTarget,
        event: MenuEvent,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        match event {
            MenuEvent::State(state) => {
                if let Some(open) = self.menu.as_mut() {
                    open.state = state;
                }
                Task::none()
            }
            MenuEvent::Close => {
                self.menu = None;
                ctx.close_overlay(EntryId::new(MENU_ENTRY));
                Task::none()
            }
            MenuEvent::Triggered { value, .. } => {
                self.menu = None;
                ctx.close_overlay(EntryId::new(MENU_ENTRY));
                self.choose(target, &value, ctx)
            }
        }
    }

    /// `onChosen` of each select: only the chosen option is written.
    fn choose(&mut self, target: MenuTarget, value: &str, ctx: &mut RootCtx<'_>) -> Task<Event> {
        match target {
            MenuTarget::Device => self.select_device(value, ctx),
            MenuTarget::Sleep => self.choose_sleep(value, ctx),
            MenuTarget::SaverTimeout => self.choose_saver_timeout(value, ctx),
            MenuTarget::Saver => self.choose_saver(value, ctx),
            MenuTarget::Fit => self.choose_fit(value, ctx),
            MenuTarget::AddEdge => {
                if let Some(edge) = edge_from_key(value)
                    && let Some(draft) = self.add_virtual.as_mut()
                {
                    draft.edge = edge;
                }
                Task::none()
            }
            MenuTarget::AddMonitor => {
                let current = self
                    .add_virtual
                    .as_ref()
                    .map_or("", |draft| draft.monitor.as_str());
                if self.monitor_known(value, current)
                    && let Some(draft) = self.add_virtual.as_mut()
                {
                    value.clone_into(&mut draft.monitor);
                    draft.workspace.clear();
                    self.fit_add_virtual();
                }
                Task::none()
            }
            MenuTarget::AddWorkspace => {
                if let Some(draft) = self.add_virtual.as_mut() {
                    value.clone_into(&mut draft.workspace);
                }
                Task::none()
            }
            MenuTarget::VirtualWorkspace => {
                let Ok(workspace) = WorkspaceName::new(value.to_owned()) else {
                    return Task::none();
                };
                if workspace.as_str().is_empty() {
                    return Task::none();
                }
                self.virtual_patch(
                    VirtualSurfacePatch {
                        workspace: Some(workspace),
                        ..VirtualSurfacePatch::default()
                    },
                    ctx,
                )
            }
            MenuTarget::VirtualEdge => edge_from_key(value).map_or_else(Task::none, |edge| {
                self.virtual_patch(
                    VirtualSurfacePatch {
                        edge: Some(edge),
                        ..VirtualSurfacePatch::default()
                    },
                    ctx,
                )
            }),
            MenuTarget::VirtualMonitor => self.choose_virtual_monitor(value, ctx),
        }
    }

    /// MONITOR of the selected virtual deck: a connected or the stored
    /// output, never empty; a floating deck takes the workspace the new
    /// output shows.
    fn choose_virtual_monitor(&mut self, value: &str, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let current = self.selected_update(ctx).and_then(|device| {
            device
                .parts()
                .settings
                .parts()
                .virtual_surface
                .as_ref()
                .map(|surface| surface.monitor.as_str().to_owned())
        });
        if !self.monitor_known(value, current.as_deref().unwrap_or("")) {
            return Task::none();
        }
        let Ok(monitor) = MonitorName::new(value.to_owned()) else {
            return Task::none();
        };
        // A floating deck moves to the workspace the new monitor
        // shows: its workspace always belongs to its monitor.
        let floating = self.selected_update(ctx).is_some_and(|device| {
            device
                .parts()
                .settings
                .parts()
                .virtual_surface
                .as_ref()
                .is_some_and(|surface| surface.placement == VirtualPlacement::Floating)
        });
        let workspace = floating
            .then(|| {
                self.outputs
                    .iter()
                    .find(|output| output.name == value)
                    .and_then(|output| output.active_workspace.clone()) // clone: the patch owns the name.
                    .and_then(|name| WorkspaceName::new(name).ok())
            })
            .flatten();
        self.virtual_patch(
            VirtualSurfacePatch {
                monitor: Some(monitor),
                workspace,
                ..VirtualSurfacePatch::default()
            },
            ctx,
        )
    }

    /// `onSelectedSerialChanged`: selects the chosen device.
    fn select_device(&mut self, value: &str, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let chosen = ctx
            .deck()
            .model()
            .devices
            .iter()
            .find(|device| device.parts().device_id.to_string() == value)
            .map(|device| device.parts().device_id.clone()); // clone: the selection owns the id.
        match chosen {
            Some(chosen) if self.selected.as_ref() != Some(&chosen) => {
                self.change_selection(Some(chosen), ctx)
            }
            _ => Task::none(),
        }
    }

    /// The one selection path: the picker, a successful Add and
    /// reconciliation all select through here.
    /// It drops every per-device draft, hold and status, then loads the new
    /// deck's posters and asks for its on-screen surface status.
    pub(super) fn change_selection(
        &mut self,
        device: Option<DeviceId>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        self.reset_selection(device);
        let branding = self.load_branding(ctx);
        Task::batch([
            self.load_selected_posters(ctx),
            branding,
            self.refresh_virtual_status(ctx),
        ])
    }

    /// [`Self::change_selection`]'s state half, for the Control Desk's
    /// request before Settings opens (its `entered` loads the rest).
    pub(super) fn reset_selection(&mut self, device: Option<DeviceId>) {
        self.selected = device;
        self.name_draft = None;
        self.background_draft = None;
        self.brightness.clear();
        self.colour_trim_red.clear();
        self.colour_trim_green.clear();
        self.colour_trim_blue.clear();
        self.colour_trim_gamma.clear();
        self.touch_brightness.clear();
        self.virtual_key_size.clear();
        self.virtual_opacity.clear();
        self.virtual_x.clear();
        self.virtual_y.clear();
        self.virtual_status = None;
        self.virtual_error = None;
        self.shape_error = None;
        self.posters.clear();
        self.posters_palette = None;
        self.branding_art = None;
        self.branding = None;
        self.custom_preview = None;
    }

    /// `commitName`: the trimmed
    /// text, or the model name when empty, is written only when it differs.
    pub(super) fn commit_name(&mut self, text: &str, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(device) = self.selected_update(ctx) else {
            return Task::none();
        };
        let parts = device.parts();
        let trimmed = text.trim();
        let wanted = if trimmed.is_empty() {
            parts.model.as_str()
        } else {
            trimmed
        };
        self.name_draft = None;
        if wanted == parts.name.as_str() {
            return Task::none();
        }
        let Ok(name) = Name::new(wanted.to_owned()) else {
            return Task::none();
        };
        self.update_settings(
            UpdateSettingsParams {
                name: Patch::Set(name),
                ..empty_settings(parts.device_id.clone()) // clone: the request owns the device id.
            },
            ctx,
        )
    }

    /// Presets; "When desktop locks" is
    /// `sleepOnLock` with no timer.
    fn choose_sleep(&mut self, value: &str, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(device) = self.selected_update(ctx) else {
            return Task::none();
        };
        if !device.parts().connected
            || !sleep_options(&device)
                .iter()
                .any(|(candidate, _)| *candidate == value)
        {
            return Task::none();
        }
        let Some(choice) = crate::vm::settings::SLEEP_CHOICES
            .iter()
            .find(|choice| choice.key == value)
        else {
            return Task::none();
        };
        let Ok(minutes) = u8::try_from(choice.minutes) else {
            return Task::none();
        };
        self.update_settings(
            UpdateSettingsParams {
                sleep_after_minutes: SleepPreset::new(minutes),
                sleep_on_lock: Some(choice.on_lock),
                ..empty_settings(device.parts().device_id.clone()) // clone: the request owns the device id.
            },
            ctx,
        )
    }

    /// A patch of the timeout alone.
    fn choose_saver_timeout(&mut self, value: &str, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(device) = self.selected_update(ctx) else {
            return Task::none();
        };
        if !device.parts().connected || screensaver_key(&device) == "off" {
            return Task::none();
        }
        let Some(minutes) = SAVER_CHOICES
            .iter()
            .find(|(candidate, _, _)| *candidate == value)
            .and_then(|(_, _, minutes)| u8::try_from(*minutes).ok())
        else {
            return Task::none();
        };
        self.screensaver_patch(
            ScreensaverPatch {
                timeout_minutes: SaverPreset::new(minutes),
                ..ScreensaverPatch::default()
            },
            ctx,
        )
    }

    /// Themes, Off, Clock only, and the options
    /// (myXstream branding, Custom image…).
    fn choose_saver(&mut self, value: &str, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(device) = self.selected_update(ctx) else {
            return Task::none();
        };
        if !device.parts().connected
            || !SCREENSAVERS
                .iter()
                .any(|(candidate, _)| *candidate == value)
        {
            return Task::none();
        }
        let choice = palette_choice(ctx.deck().model().status.as_ref());
        let theme_id = match choice {
            PaletteChoice::Themed => poster_theme(&ctx.deck_art().theme),
            PaletteChoice::Neutral => {
                poster_theme(&myxstream_artwork::DeckTheme::neutral_ref().theme)
            }
        };
        let current = device.parts().settings.parts().screensaver.clone(); // clone: the patch reads the stored policy.
        let timeout = Some(current.timeout_minutes);
        let patch = match value {
            "off" => ScreensaverPatch {
                enabled: Some(false),
                timeout_minutes: timeout,
                fit: Some(Fit::Fill),
                background: black_background(),
                ..ScreensaverPatch::default()
            },
            "branding" => ScreensaverPatch {
                enabled: Some(true),
                timeout_minutes: timeout,
                source: Some(ScreensaverSource::Branding),
                source_id: Patch::Clear,
                fit: Some(Fit::Fill),
                background: black_background(),
                ..ScreensaverPatch::default()
            },
            "custom" => ScreensaverPatch {
                enabled: Some(true),
                timeout_minutes: timeout,
                source: Some(ScreensaverSource::CustomImage),
                source_id: Patch::Clear,
                fit: Some(Fit::Fit),
                background: black_background(),
                ..ScreensaverPatch::default()
            },
            source => ScreensaverPatch {
                enabled: Some(true),
                timeout_minutes: timeout,
                source: Some(ScreensaverSource::Theme),
                source_id: token_patch(source),
                theme_id: token_patch(&theme_id),
                fit: Some(Fit::Fill),
                background: black_background(),
                ..ScreensaverPatch::default()
            },
        };
        self.screensaver_patch(patch, ctx)
    }

    fn choose_fit(&mut self, value: &str, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(fit) = FIT_CHOICES
            .iter()
            .position(|(candidate, _)| *candidate == value)
            .and_then(|index| FITS.get(index).copied())
        else {
            return Task::none();
        };
        if !self.connected(ctx) {
            return Task::none();
        }
        self.screensaver_patch(
            ScreensaverPatch {
                fit: Some(fit),
                ..ScreensaverPatch::default()
            },
            ctx,
        )
    }

    /// An invalid colour is flagged inline and not sent.
    pub(super) fn commit_background(&mut self, text: String, ctx: &mut RootCtx<'_>) -> Task<Event> {
        if !valid_background(&text) {
            self.background_draft = Some(text);
            return Task::none();
        }
        let Ok(background) = HexColor::parse(&text) else {
            self.background_draft = Some(text);
            return Task::none();
        };
        self.background_draft = None;
        if !self.connected(ctx) {
            return Task::none();
        }
        self.screensaver_patch(
            ScreensaverPatch {
                background: Some(background),
                ..ScreensaverPatch::default()
            },
            ctx,
        )
    }

    /// **Clear image**: the asset goes and the select returns to
    /// myXstream branding.
    pub(super) fn clear_image(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let has_asset = self.selected_update(ctx).is_some_and(|device| {
            device.parts().connected && device.parts().settings.parts().screensaver.asset.is_some()
        });
        if !has_asset || self.busy {
            return Task::none();
        }
        self.custom_preview = None;
        self.screensaver_patch(
            ScreensaverPatch {
                source: Some(ScreensaverSource::Branding),
                asset: Patch::Clear,
                touch_asset: Patch::Clear,
                fit: Some(Fit::Fill),
                ..ScreensaverPatch::default()
            },
            ctx,
        )
    }

    pub(super) fn screensaver_patch(
        &mut self,
        patch: ScreensaverPatch,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        // clone: the request owns the device id.
        let Some(device_id) = self.selected.clone() else {
            return Task::none();
        };
        self.update_settings(
            UpdateSettingsParams {
                screensaver: Patch::Set(patch),
                ..empty_settings(device_id)
            },
            ctx,
        )
    }

    /// One COLUMNS or ROWS step of the selected virtual deck,
    /// sent as `deck.device.reshapeVirtual` with the catalogue revision held
    /// (M50). Bounds are the Add dialogue's: 1…8 each, at most
    /// `MAX_PAGE_KEYS` keys.
    pub(super) fn reshape(
        &mut self,
        columns: i32,
        rows: i32,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        let Some(device) = self.selected_update(ctx) else {
            return Task::none();
        };
        if !device.parts().is_virtual || self.busy {
            return Task::none();
        }
        let capabilities = &device.parts().capabilities;
        let current = (
            i64::try_from(capabilities.key_columns.get()).unwrap_or(1),
            i64::try_from(capabilities.key_rows.get()).unwrap_or(1),
        );
        let wanted = (
            (current.0 + i64::from(columns)).clamp(1, 8),
            (current.1 + i64::from(rows)).clamp(1, 8),
        );
        let cap = i64::try_from(MAX_PAGE_KEYS).unwrap_or(i64::MAX);
        if wanted == current || wanted.0.saturating_mul(wanted.1) > cap {
            return Task::none();
        }
        let (Some(new_columns), Some(new_rows), Some(expected_revision)) = (
            VirtualDimension::new(wanted.0),
            VirtualDimension::new(wanted.1),
            ctx.deck().model().catalog_revision,
        ) else {
            return Task::none();
        };
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::none();
        };
        // clone: the request and the reply each name the device.
        let device_id = device.parts().device_id.clone();
        let params = ReshapeVirtualParams {
            device_id: device_id.clone(), // clone: as above.
            columns: new_columns,
            rows: new_rows,
            expected_revision,
        };
        let generation = handle.generation();
        self.busy = true;
        self.shape_error = None;
        Task::perform(handle.call::<ReshapeVirtual>(params), move |result| {
            Event::Reshaped(
                generation,
                device_id,
                Arc::new(result.map_err(|error| reshape_refusal(&error, wanted))),
            )
        })
    }

    /// A `deck.device.createVirtual` sent from the open dialogue awaits its
    /// reply: the dialogue is modal and opens only while nothing else is busy.
    pub(super) fn adding(&self) -> bool {
        self.busy && self.add_virtual.is_some()
    }

    pub(super) fn close_add_virtual(&mut self, ctx: &mut RootCtx<'_>) {
        self.add_virtual = None;
        self.add_virtual_error = None;
        self.menu = None;
        let entry = EntryId::new(ADD_VIRTUAL_ENTRY);
        if ctx.overlays().contains(&entry) {
            ctx.close_overlay(entry);
        }
    }

    pub(super) fn create_virtual(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        if self.busy {
            return Task::none();
        }
        self.add_virtual_error = None;
        // An Add attempt shows the NAME refusal.
        if let Some(draft) = self.add_virtual.as_mut() {
            draft.name_refusal_shown = true;
        }
        let Some(draft) = self.add_virtual.as_ref() else {
            return Task::none();
        };
        // The handler re-checks every refusal the view applies: deckd
        // refuses an empty monitor, and no request goes out for one.
        if add_virtual_refusal(draft, ctx.deck().model().catalog_revision, &self.outputs).is_some()
        {
            return Task::none();
        }
        let Ok(name) = Name::new(draft.name.trim().to_owned()) else {
            self.add_virtual_error = Some("Enter a valid name.".to_owned());
            return Task::none();
        };
        let Some(expected_revision) = ctx.deck().model().catalog_revision else {
            self.add_virtual_error = Some("Device catalogue is unavailable.".to_owned());
            return Task::none();
        };
        // Grid only.
        let cap = i64::try_from(MAX_PAGE_KEYS).unwrap_or(i64::MAX);
        if draft.columns.saturating_mul(draft.rows) > cap {
            self.add_virtual_error = Some(format!(
                "A virtual deck can have at most {MAX_PAGE_KEYS} keys."
            ));
            return Task::none();
        }
        let (Some(columns), Some(rows)) = (
            VirtualDimension::new(draft.columns),
            VirtualDimension::new(draft.rows),
        ) else {
            return Task::none();
        };
        let shape = VirtualShape { columns, rows };
        let (Some(key_size), Some(opacity)) = (
            VirtualKeySize::new(draft.key_size),
            VirtualOpacity::new(draft.opacity),
        ) else {
            return Task::none();
        };
        // There is no "Any"; the refusals above keep the monitor
        // a connected output's name.
        // clone: the validated IPC name owns the monitor while the draft remains open.
        let monitor = MonitorName::new(draft.monitor.clone()).ok();
        let params = CreateVirtualParams {
            name,
            shape,
            expected_revision,
            virtual_surface: Some(VirtualSurfacePatch {
                key_size: Some(key_size),
                opacity: Some(opacity),
                placement: Some(draft.placement),
                edge: Some(draft.edge),
                monitor,
                // A floating deck stays on its workspace.
                workspace: (draft.placement == VirtualPlacement::Floating)
                    .then(|| WorkspaceName::new(draft.workspace.clone()).ok()) // clone: the request owns the name.
                    .flatten(),
                ..VirtualSurfacePatch::default()
            }),
        };
        let Some(handle) = ctx.deck().handle().cloned() else {
            self.add_virtual_error = Some(ctx.deck().error().to_owned());
            return Task::none();
        };
        let generation = handle.generation();
        self.busy = true;
        Task::perform(handle.call::<CreateVirtual>(params), move |result| {
            Event::VirtualCreated(
                generation,
                Arc::new(result.map_err(|error| virtual_create_error(&error))),
            )
        })
    }

    /// A successful `deck.device.createVirtual` reply is proof
    /// of creation. deckd checks `expectedRevision` before it creates
    /// anything and announces its notifications before it replies, so the
    /// model may already hold the new catalogue
    /// revision and the device: the reply is never stale. Only a revision conflict (an
    /// error reply) means nothing was created. The dialogue closes, the new
    /// deck is selected and the Show sequence puts it on screen.
    pub(super) fn virtual_created(
        &mut self,
        generation: Generation,
        reply: CreateVirtualResult,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        self.add_virtual_error = None;
        let created = reply.device.parts().device_id.clone(); // clone: the selection and the reply's device each own the id.
        let current = ctx
            .deck()
            .handle()
            .map(crate::links::deck::Handle::generation);
        if current == Some(generation) {
            // `set_head` keeps the catalogue revision monotonic; so does this.
            let model = ctx.deck().model_mut();
            let _current = model.advance_catalog_revision(generation, reply.catalog_revision);
            let _applied = model.apply_reply(
                generation,
                DeckCoreNotification::DeviceChanged(DeviceResult {
                    revision: reply.revision,
                    device: reply.device,
                }),
            );
        }
        // After a reconnect the snapshot has re-synced the model: the
        // reply is still proof, but only a device the model knows can be
        // selected and shown.
        let known = ctx.deck().model().device(&created).is_some();
        self.close_add_virtual(ctx);
        if !known {
            return self.reconcile_selection(ctx).unwrap_or_else(Task::none);
        }
        let selection = if self.selected.as_ref() == Some(&created) {
            Task::none()
        } else {
            self.change_selection(Some(created), ctx)
        };
        // Add shows the new deck at once.
        Task::batch([selection, Task::done(Event::VirtualVisibility(true))])
    }

    pub(super) fn virtual_patch(
        &mut self,
        patch: VirtualSurfacePatch,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        let Some(device) = self.selected_update(ctx) else {
            return Task::none();
        };
        if !device.parts().is_virtual {
            return Task::none();
        }
        // clone: the update task owns the selected device identity.
        self.virtual_patch_for(device.parts().device_id.clone(), patch, ctx)
    }

    pub(super) fn virtual_patch_for(
        &mut self,
        device_id: DeviceId,
        patch: VirtualSurfacePatch,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        if !ctx
            .deck()
            .model()
            .device(&device_id)
            .is_some_and(|device| device.parts().is_virtual)
        {
            return Task::none();
        }
        self.update_settings(
            UpdateSettingsParams {
                virtual_surface: Some(patch),
                ..empty_settings(device_id)
            },
            ctx,
        )
    }

    pub(super) fn start_virtual_surface(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        if self.busy {
            return Task::none();
        }
        let Some(device) = self.selected_update(ctx) else {
            return Task::none();
        };
        if !device.parts().is_virtual {
            return Task::none();
        }
        // clone: the asynchronous task must own the selected device identity.
        let device_id = device.parts().device_id.clone();
        // clone: the ordering mark and the start each own the id.
        self.virtual_status_asked_at = Some((device_id.clone(), ctx.now()));
        // clone: the blocking worker shares the platform service implementation.
        let service = Arc::clone(&ctx.platform().virtual_deck);
        self.busy = true;
        self.virtual_error = None;
        Task::perform(
            async move {
                // clone: the worker consumes one identity while the completion keeps another.
                let result = virtual_deck::launch(service, device_id.clone()).await;
                (device_id, result)
            },
            |(device, result)| Event::VirtualStarted(device, Arc::new(result)),
        )
    }

    /// A connected output, or the stored one (no "Any").
    fn monitor_known(&self, value: &str, current: &str) -> bool {
        !value.is_empty()
            && (value == current || self.monitors.iter().any(|monitor| monitor == value))
    }
}
