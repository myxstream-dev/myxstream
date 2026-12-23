//! Device selection, entry, deck changes and preview loading.

use super::{
    ADD_VIRTUAL_ENTRY, AddVirtualDraft, Arc, DeckModel, DeviceId, DeviceState, DevicesHost,
    EntryId, Event, FocusId, Instant, OverlayEntry, OverlayKind, OverlayStack,
    PACKAGED_SAVER_SOURCES, PaletteChoice, Percent, PosterImages, RootCtx, SETTINGS_ENTRY,
    ScreenDue, ScreenKey, State, SurfaceStatus, Task, ViewCtx, artwork_class_name, awaiting_setup,
    ids, ordered, palette_choice, poster_art_token, poster_theme, preview_art_token, retinted_face,
    status_line, themed_branding_face, virtual_deck,
};

impl State {
    /// Requests the workbench deck for the next Settings entry. An unknown id falls back in `reconcile_selection`.
    pub fn inspect(&mut self, device: Option<DeviceId>) {
        if device.is_some() {
            // `entered` loads the posters and the surface status.
            self.reset_selection(device);
        }
    }

    /// The Control Desk's `RouteSheet::DeviceSettings(id)` hosts the form
    /// without the selector, in a sheet titled **Device settings ·
    /// <device>**, owned by `screen`'s overlay entry `owner_entry`.
    #[must_use]
    pub fn legacy(device: DeviceId, screen: ScreenKey, owner_entry: EntryId) -> Self {
        Self {
            host: DevicesHost::LegacySheet,
            screen,
            owner_entry,
            selected: Some(device),
            ..Self::default()
        }
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn entered(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let selection = match self.reconcile_selection(ctx) {
            Some(changed) => changed,
            None => Task::batch([
                self.load_selected_posters(ctx),
                self.refresh_virtual_status(ctx),
            ]),
        };
        let branding = self.load_branding(ctx);
        Task::batch([selection, branding, Self::load_monitors(ctx)])
    }

    /// The connected outputs: the virtual-deck desktop's outputs
    /// with sizes and workspaces, and the placement seam's names for a
    /// desktop that only lists names.
    fn load_monitors(ctx: &RootCtx<'_>) -> Task<Event> {
        let placement = Arc::clone(&ctx.platform().placement); // clone: the blocking monitor query owns the seam.
        let desktop = Arc::clone(&ctx.platform().virtual_deck); // clone: as above.
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || (placement.monitors(), desktop.outputs()))
                    .await
                    .unwrap_or_default()
            },
            |(names, outputs)| Event::MonitorsLoaded(names, outputs),
        )
    }

    /// The Add dialogue's monitor-dependent defaults: a connected monitor, the window's own first; a floating deck's
    /// workspace, the one that monitor shows; and, until moved, the largest
    /// key size up to 96 whose grid fits that monitor.
    pub(super) fn fit_add_virtual(&mut self) {
        let Some(draft) = self.add_virtual.as_mut() else {
            return;
        };
        if !self.monitors.contains(&draft.monitor) {
            let window = self
                .outputs
                .iter()
                .find(|output| output.has_app_window)
                .map(|output| output.name.as_str());
            if let Some(monitor) = window.or_else(|| self.monitors.first().map(String::as_str)) {
                monitor.clone_into(&mut draft.monitor);
            }
        }
        let output = self
            .outputs
            .iter()
            .find(|output| output.name == draft.monitor);
        if let Some(output) = output {
            if !output.workspaces.contains(&draft.workspace) {
                draft.workspace = output.active_workspace.clone().unwrap_or_default(); // clone: the draft owns its workspace.
            }
            if !draft.key_size_chosen {
                draft.key_size = i64::from(crate::vdeck::model::floating_key_size(
                    usize::try_from(draft.columns).unwrap_or(1),
                    usize::try_from(draft.rows).unwrap_or(1),
                    1.0,
                    96,
                    crate::vdeck::model::Viewport {
                        width: output.width,
                        height: output.height,
                    },
                ));
            }
        }
    }

    /// The header status line of `device`, with the surface status this
    /// form observed for it.
    pub(super) fn status_line(&self, device: &DeviceState) -> String {
        let surface = self
            .virtual_status
            .as_ref()
            .filter(|(id, _)| *id == device.parts().device_id)
            .map(|(_, status)| status);
        status_line(device, surface, &self.monitors)
    }

    fn selected_virtual_id(&self, ctx: &mut RootCtx<'_>) -> Option<DeviceId> {
        let selected = self.selected.as_ref()?;
        ctx.deck()
            .model()
            .device(selected)
            .filter(|device| device.parts().is_virtual)
            .map(|device| device.parts().device_id.clone()) // clone: the status worker owns the selected id.
    }

    pub(super) fn refresh_virtual_status(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(device_id) = self.selected_virtual_id(ctx) else {
            return Task::none();
        };
        self.virtual_status_asked_at = Some((device_id.clone(), ctx.now())); // clone: the ordering mark and the query each own the id.
        let service = Arc::clone(&ctx.platform().virtual_deck); // clone: the blocking status worker owns the seam.
        Task::perform(
            async move {
                // clone: the worker consumes one identity while the completion keeps another.
                let status = virtual_deck::observe(service, device_id.clone()).await;
                (device_id, status)
            },
            |(device, status)| Event::VirtualStatus(device, status),
        )
    }

    /// The root's shared poll answered for `device`, its observation
    /// started at `started`. The form keeps it for its selection
    /// unless it has queried or started that surface since; it never
    /// selects or asks anything itself.
    pub(crate) fn virtual_status_observed(
        &mut self,
        device: &DeviceId,
        started: Instant,
        status: &SurfaceStatus,
    ) {
        let older = self
            .virtual_status_asked_at
            .as_ref()
            .is_some_and(|(asked, at)| asked == device && started <= *at);
        if !older && self.selected.as_ref() == Some(device) {
            // clone: the form keeps its own copy of the shared answer.
            self.virtual_status = Some((device.clone(), status.clone()));
        }
    }

    /// The virtual deck whose surface status this form shows now: the
    /// selected deck, when it is virtual and the form's sheet is open. The
    /// root's one five-second poll observes it (it stops when the
    /// sheet closes and resumes when it opens again).
    pub(crate) fn watched_virtual_surface(
        &self,
        overlays: &OverlayStack,
        deck: &DeckModel,
    ) -> Option<DeviceId> {
        let selected = self.selected.as_ref()?;
        (overlays.contains(&self.owner_entry)
            && deck
                .device(selected)
                .is_some_and(|device| device.parts().is_virtual))
        .then(|| selected.clone()) // clone: the poll owns the watched id.
    }

    /// Opens the Add virtual deck dialogue and refreshes the output
    /// list through the desktop seam. The compositor request is blocking,
    /// so it runs away from iced's runtime thread.
    pub fn open_add_virtual(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        if self.busy {
            return Task::none();
        }
        self.add_virtual = Some(AddVirtualDraft::default());
        self.add_virtual_error = None;
        self.fit_add_virtual();
        let _opened = ctx.try_open_overlay(
            OverlayEntry::new(
                EntryId::new(ADD_VIRTUAL_ENTRY),
                ScreenKey::Settings,
                OverlayKind::Dialog,
            )
            .route("settings.devices.add-virtual")
            .owner_entry(EntryId::new(SETTINGS_ENTRY))
            .initial_focus(FocusId(ids::ADD_VIRTUAL_NAME.to_owned())),
        );
        Self::load_monitors(ctx)
    }

    /// A deck link event: keep the selection valid and release the held
    /// brightness once deckd reports the last value sent.
    /// A deadline this host's form scheduled; `None` when it belongs to
    /// another host or surface. The hosting screen calls this from
    /// `Screen::due` in Settings or the Control Desk.
    pub fn due(&mut self, due: ScreenDue, ctx: &mut RootCtx<'_>) -> Option<Task<Event>> {
        match due {
            ScreenDue::DevicesBrightnessSend(host) if host == self.host => {
                Some(self.update(Event::BrightnessTick, ctx))
            }
            ScreenDue::DevicesBrightnessSettle(host) if host == self.host => {
                Some(self.update(Event::BrightnessSettle, ctx))
            }
            ScreenDue::DevicesColourTrimSend(host) if host == self.host => {
                Some(self.update(Event::ColourTrimTick, ctx))
            }
            ScreenDue::DevicesColourTrimSettle(host) if host == self.host => {
                Some(self.update(Event::ColourTrimSettle, ctx))
            }
            ScreenDue::DevicesTouchBrightnessSettle(host) if host == self.host => {
                Some(self.update(Event::TouchBrightnessSettle, ctx))
            }
            ScreenDue::DevicesVirtualKeySizeSend(host) if host == self.host => Some(Task::batch([
                self.update(Event::VirtualKeySizeTick, ctx),
                self.update(Event::VirtualXTick, ctx),
                self.update(Event::VirtualYTick, ctx),
            ])),
            ScreenDue::DevicesVirtualKeySizeSettle(host) if host == self.host => {
                Some(Task::batch([
                    self.update(Event::VirtualKeySizeSettle, ctx),
                    self.update(Event::VirtualXSettle, ctx),
                    self.update(Event::VirtualYSettle, ctx),
                ]))
            }
            ScreenDue::DevicesVirtualOpacitySend(host) if host == self.host => {
                Some(self.update(Event::VirtualOpacityTick, ctx))
            }
            ScreenDue::DevicesVirtualOpacitySettle(host) if host == self.host => {
                Some(self.update(Event::VirtualOpacitySettle, ctx))
            }
            _ => None,
        }
    }

    /// A deck link event was applied. The hosting screen calls this for
    /// each mounted form, including the Control Desk sheet.
    pub fn deck_changed(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let selection = self.reconcile_selection(ctx);
        if let Some(daemon) = self.daemon_brightness(ctx) {
            let _shown = self.brightness.value(daemon, ctx.now());
        }
        if let Some(values) = self.daemon_colour_trim(ctx) {
            for (channel, daemon) in super::ColourTrimChannel::ALL.into_iter().zip(values) {
                let _shown = self.colour_trim_hold(channel).value(daemon, ctx.now());
            }
        }
        if let Some(daemon) = self.daemon_touch_brightness(ctx) {
            let _shown = self.touch_brightness.value(daemon, ctx.now());
        }
        // A deck that goes offline mid-drag drops the held
        // value; the disabled slider shows the stored one.
        if !self.connected(ctx) {
            self.touch_brightness.clear();
        }
        if let Some((key_size, opacity, x, y)) = self.daemon_virtual_values(ctx) {
            let _shown = self.virtual_key_size.value(key_size, ctx.now());
            let _shown = self.virtual_opacity.value(opacity, ctx.now());
            let _shown = self.virtual_x.value(x, ctx.now());
            let _shown = self.virtual_y.value(y, ctx.now());
        }
        let selection = selection.unwrap_or_else(Task::none);
        let current_projection = self.selected.as_ref().and_then(|id| {
            let model = ctx.deck().model();
            model.device(id).map(|device| {
                (
                    palette_choice(model.status.as_ref()),
                    device.parts().settings.parts().screensaver.background,
                )
            })
        });
        let current_palette = current_projection.map(|(choice, _background)| choice);
        let current_art = current_projection.map(|(choice, background)| {
            let theme = match choice {
                PaletteChoice::Themed => ctx.deck_art(),
                PaletteChoice::Neutral => myxstream_artwork::DeckTheme::neutral_ref(),
            };
            preview_art_token(choice, theme, background)
        });
        let posters_changed =
            self.posters_palette.is_some() && self.posters_palette != current_palette;
        let branding_changed =
            self.branding_art.is_some() && self.branding_art.as_deref() != current_art.as_deref();
        if posters_changed {
            self.posters.clear();
            self.posters_palette = None;
        }
        if branding_changed {
            self.branding = None;
            self.branding_art = None;
        }
        if posters_changed || branding_changed {
            let posters = self.load_selected_posters(ctx);
            let branding = self.load_branding(ctx);
            return Task::batch([selection, posters, branding]);
        }
        selection
    }

    pub(super) fn daemon_brightness(&self, ctx: &mut RootCtx<'_>) -> Option<u8> {
        let selected = self.selected.as_ref()?;
        ctx.deck()
            .model()
            .device(selected)
            .and_then(|device| u8::try_from(device.parts().settings.parts().brightness.get()).ok())
    }

    pub(super) fn daemon_colour_trim(&self, ctx: &mut RootCtx<'_>) -> Option<[i64; 4]> {
        let selected = self.selected.as_ref()?;
        let model = ctx.deck().model();
        let trim = model
            .device(selected)?
            .parts()
            .settings
            .parts()
            .colour_trim?;
        Some([
            trim.red.get(),
            trim.green.get(),
            trim.blue.get(),
            trim.gamma.get(),
        ])
    }

    /// The selected deck's stored touch light brightness; `None` on a deck
    /// without touch points.
    pub(super) fn daemon_touch_brightness(&self, ctx: &mut RootCtx<'_>) -> Option<i64> {
        let selected = self.selected.as_ref()?;
        ctx.deck()
            .model()
            .device(selected)
            .and_then(|device| device.parts().settings.parts().touch_brightness)
            .map(Percent::get)
    }

    pub(super) fn daemon_virtual_values(
        &self,
        ctx: &mut RootCtx<'_>,
    ) -> Option<(i64, i64, i64, i64)> {
        let selected = self.selected.as_ref()?;
        let surface = ctx
            .deck()
            .model()
            .device(selected)?
            .parts()
            .settings
            .parts()
            .virtual_surface
            .as_ref()?;
        Some((
            surface.key_size.get(),
            surface.opacity.get(),
            surface.x.get(),
            surface.y.get(),
        ))
    }

    pub(super) fn load_branding(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some((choice, background)) = self.selected.as_ref().and_then(|id| {
            let model = ctx.deck().model();
            model.device(id).map(|device| {
                (
                    palette_choice(model.status.as_ref()),
                    device.parts().settings.parts().screensaver.background,
                )
            })
        }) else {
            return Task::none();
        };
        let theme = match choice {
            PaletteChoice::Themed => ctx.deck_art(),
            PaletteChoice::Neutral => myxstream_artwork::DeckTheme::neutral_ref(),
        };
        let art: Arc<str> = Arc::from(preview_art_token(choice, theme, background));
        if self.branding_art.as_deref() == Some(art.as_ref()) {
            return Task::none();
        }
        self.branding_art = Some(Arc::clone(&art)); // clone: the pending marker and reply share the projection token.
        let palette = theme.art_palette.clone(); // clone: the blocking composition owns the chosen palette.
        let wordmark = theme.art.wordmark;
        let reply_art = Arc::clone(&art); // clone: the event validates its worker against the current projection.
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    themed_branding_face(
                        &palette,
                        wordmark,
                        background.rgb(),
                        format!("image://myxart/saver/branding/{art}"),
                    )
                })
                .await
                .map_err(|error| format!("screensaver branding worker failed: {error}"))?
            },
            move |result| Event::BrandingLoaded {
                art: reply_art,
                result: Arc::new(result),
            },
        )
    }

    /// The skin's deck theme or art roles changed: the posters are retinted
    /// again for the new live palette.
    /// Nothing happens before the posters were first shown.
    pub fn deck_art_changed(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let reload_posters = !self.posters.is_empty() || self.posters_palette.is_some();
        let reload_branding = self.branding.is_some() || self.branding_art.is_some();
        if !reload_posters && !reload_branding {
            return Task::none();
        }
        let neutral = {
            let model = ctx.deck().model();
            self.selected
                .as_ref()
                .and_then(|id| model.device(id))
                .is_none_or(|_| palette_choice(model.status.as_ref()) == PaletteChoice::Neutral)
        };
        if neutral {
            return Task::none();
        }
        let posters = if reload_posters {
            self.posters.clear();
            self.posters_palette = None;
            self.load_selected_posters(ctx)
        } else {
            Task::none()
        };
        let branding = if reload_branding {
            self.branding = None;
            self.branding_art = None;
            self.load_branding(ctx)
        } else {
            Task::none()
        };
        Task::batch([posters, branding])
    }

    /// Decodes the selected deck's packaged posters off the async threads
    /// (`FaceImage::decode` in `spawn_blocking`), recoloured
    /// from the palette they were drawn in
    /// (`myxstream_artwork::packaged::screensaver_base`) to the live deck
    /// palette; the id names the deck theme (`safeTheme()`).
    pub(super) fn load_selected_posters(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some((class, choice)) = self.selected.as_ref().and_then(|id| {
            let model = ctx.deck().model();
            model.device(id).map(|device| {
                (
                    device.parts().capabilities.artwork_class,
                    palette_choice(model.status.as_ref()),
                )
            })
        }) else {
            return Task::none();
        };
        self.posters_palette = Some(choice);
        let class_name = artwork_class_name(class);
        let deck_art = match choice {
            PaletteChoice::Themed => ctx.deck_art(),
            PaletteChoice::Neutral => myxstream_artwork::DeckTheme::neutral_ref(),
        };
        let art: Arc<str> = Arc::from(poster_art_token(choice, deck_art));
        let theme: Arc<str> = Arc::from(poster_theme(&deck_art.theme));
        let target = Arc::new(deck_art.art_palette.clone()); // clone: the decode workers share the live palette.
        let drawn_in = Arc::new(
            myxstream_artwork::packaged::screensaver_base()
                .and_then(myxstream_artwork::packaged::palette),
        );
        Task::batch(PACKAGED_SAVER_SOURCES.into_iter().filter_map(|source| {
            if self.posters.contains_key(&(class, source)) {
                return None;
            }
            let poster = myxstream_artwork::screensaver_poster(class_name, source)?;
            // clone: each worker owns its handles to the shared inputs.
            let theme = Arc::clone(&theme);
            // clone: as above.
            let target = Arc::clone(&target);
            // clone: as above.
            let drawn_in = Arc::clone(&drawn_in);
            let art = Arc::clone(&art); // clone: the reply names the projection it was made for.
            Some(Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let drawn_in = drawn_in.as_ref().as_ref();
                        let keys = retinted_face(
                            poster.keys,
                            drawn_in,
                            &target,
                            format!("image://myxart/saver/{class_name}/{source}/{theme}"),
                        )?;
                        let strip = poster
                            .strip
                            .map(|bytes| {
                                retinted_face(
                                    bytes,
                                    drawn_in,
                                    &target,
                                    format!("image://myxart/saver/plus/{source}/{theme}/strip"),
                                )
                            })
                            .transpose()?;
                        Ok(PosterImages { keys, strip })
                    })
                    .await
                    .map_err(|error| format!("screensaver poster worker failed: {error}"))?
                },
                move |result| Event::PosterLoaded {
                    class,
                    source,
                    art,
                    result: Arc::new(result),
                },
            ))
        }))
    }

    /// `onDevicesChanged`: keep the
    /// selection while the device is known, else take the first through
    /// [`Self::change_selection`]. `None` when the selection stands.
    pub(super) fn reconcile_selection(&mut self, ctx: &mut RootCtx<'_>) -> Option<Task<Event>> {
        let model = ctx.deck().model();
        if self
            .selected
            .as_ref()
            .is_some_and(|selected| model.device(selected).is_some())
        {
            return None;
        }
        if self.host == DevicesHost::LegacySheet {
            return None;
        }
        let first = ordered(&model.devices)
            .first()
            // clone: the selection owns the device id.
            .map(|device| device.parts().device_id.clone());
        Some(self.change_selection(first, ctx))
    }

    pub(super) fn selected_update(&self, ctx: &mut RootCtx<'_>) -> Option<DeviceState> {
        let selected = self.selected.as_ref()?;
        // clone: the caller reads the row after the context is reborrowed.
        ctx.deck().model().device(selected).cloned()
    }

    pub(super) fn selected_device<'a>(&self, ctx: &ViewCtx<'a>) -> Option<&'a DeviceState> {
        ctx.deck.model().device(self.selected.as_ref()?)
    }

    /// Whether the selected deck shows the reduced not-set-up form.
    pub(super) fn selected_awaits_setup(&self, ctx: &mut RootCtx<'_>) -> bool {
        self.selected_update(ctx)
            .is_some_and(|device| awaiting_setup(&device))
    }

    pub(super) fn connected(&self, ctx: &mut RootCtx<'_>) -> bool {
        self.selected_update(ctx)
            .is_some_and(|device| device.parts().connected)
    }
}

#[cfg(test)]
mod impl_tests;
