//! Page, appearance, profile and history methods.

use super::*;

impl ControlDesk {
    /// No RPC when
    /// the page is already live; otherwise R-NAV with the progress notice
    /// "Showing “Page N”…", cleared when the page is live.
    pub(in crate::screens::control_desk) fn navigate(
        &mut self,
        page: &str,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if Self::live_page(ctx).as_deref() == Some(page) {
            self.pending_live_page = None;
            return Task::none();
        }
        let Some(scope) = Self::scope(ctx, page) else {
            return self.reject_navigation(ctx);
        };
        if scope.page.as_str() != page {
            return self.reject_navigation(ctx);
        }
        let Some(handle) = ctx.deck().handle().cloned() else {
            return self.reject_navigation(ctx);
        };
        let name = self
            .slots
            .iter()
            .find(|slot| slot.id == page)
            .map_or("page", |slot| slot.name.as_str());
        let notice = format!("Showing “{name}”…");
        self.operation(notice, ctx);
        self.pending_live_page = Some(page.to_owned());
        let generation = handle.generation();
        Task::perform(
            handle.call::<profile::Navigate>(profile::NavigateParams {
                device_id: scope.device,
                page_id: scope.page,
                expected_revision: Some(scope.revision),
            }),
            move |result| Message::Navigation(generation, Box::new(result)),
        )
    }

    pub(in crate::screens::control_desk) fn reject_navigation(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        self.pending_live_page = None;
        self.clear_progress_notice("Showing “");
        let effects = self.carousel.reject_navigation(
            &self.slots,
            Self::live_page(ctx).as_deref(),
            "Page change refused",
            ctx.now(),
        );
        self.effects(effects, ctx)
    }

    pub(in crate::screens::control_desk) fn effects(
        &mut self,
        effects: Vec<CarouselEffect>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let mut tasks = Vec::new();
        for effect in effects {
            match effect {
                CarouselEffect::Navigate { page, source } => {
                    self.page_affordances_started = Some(ctx.now());
                    if source == Source::DragHold
                        && let Some(drag) = &mut self.control_drag
                        // clone: the continuing drag owns its new page id.
                        && let Ok(page_id) = Id::new(page.clone())
                    {
                        drag.page = page_id;
                        drag.absorbed_revision = true;
                    }
                    if source == Source::DragHold
                        && let Some(drag) = &mut self.action_drag
                        // clone: the continuing action drag owns its new page id.
                        && let Ok(page_id) = Id::new(page.clone())
                    {
                        drag.page = page_id;
                        drag.absorbed_revision = true;
                    }
                    tasks.push(self.request_navigation(PendingNavigation::Page(page), ctx));
                }
                CarouselEffect::Settled(page) => {
                    if let Some(slot) = self.slots.iter().find(|slot| slot.id == page) {
                        let name = if slot.name.is_empty() {
                            "Page"
                        } else {
                            &slot.name
                        };
                        ctx.announce(format!("{name}, page selected"));
                    }
                }
                CarouselEffect::FocusNewPageSlot => {
                    ctx.focus_control(carousel_stop_id(&CarouselStop::Slot));
                }
                CarouselEffect::EdgeReached(_) | CarouselEffect::NavigationRejected(_) => {}
            }
        }
        Task::batch(tasks)
    }

    /// Seeding, after a `getFrames` reply for the shown device:
    /// the first count information for this link generation and device
    /// sets the baseline and shows nothing. Once seeded, by a reply or a
    /// forwarded map, replies never move it. A presentation table shows no
    /// control, so it sets nothing.
    pub(crate) fn busy_presses_reply(&mut self, deck: &DeckLinkState) {
        let (Some(generation), Some(device)) = (
            deck.handle().map(crate::links::deck::Handle::generation),
            deck.shown(),
        ) else {
            return;
        };
        if self
            .busy_press_baseline
            .as_ref()
            .is_some_and(|baseline| baseline.is_for(generation, device))
        {
            return;
        }
        let Some(faces) = deck
            .model()
            .faces
            .get(device)
            .filter(|faces| faces.source == FrameSource::Page)
        else {
            return;
        };
        let counts = faces
            .slots
            .iter()
            .filter_map(|slot| {
                let parts = slot.parts();
                let count = parts.busy_presses.filter(|count| *count != Count::ZERO)?;
                // clone: the baseline outlives the frame table.
                Some((parts.control_id.as_ref()?.clone(), count))
            })
            .collect();
        self.busy_press_baseline = Some(BusyPressBaseline {
            generation,
            // clone: the baseline outlives the link's shown id.
            device: device.clone(),
            counts,
        });
    }

    /// The `busyPresses` map deckd reports for the shown device replaces
    /// the baseline; when any control's count is higher than in the map it
    /// replaces, the usual 4.5 second notice (re)starts. The first count
    /// information for this link generation and device only seeds.
    pub(crate) fn busy_presses(
        &mut self,
        device: DeviceId,
        counts: BTreeMap<Id, Count>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(generation) = ctx
            .deck()
            .handle()
            .map(crate::links::deck::Handle::generation)
        else {
            return Task::none();
        };
        if ctx.deck().shown() != Some(&device) {
            return Task::none();
        }
        let counts: BTreeMap<Id, Count> = counts
            .into_iter()
            .filter(|(_, count)| *count != Count::ZERO)
            .collect();
        let rose = if let Some(baseline) = self
            .busy_press_baseline
            .as_mut()
            .filter(|baseline| baseline.is_for(generation, &device))
        {
            let rose = baseline.rises(&counts);
            baseline.counts = counts;
            rose
        } else {
            self.busy_press_baseline = Some(BusyPressBaseline {
                generation,
                device,
                counts,
            });
            false
        };
        if rose {
            self.footer_notice(BUSY_NOTICE, Duration::from_millis(NOTICE_MILLIS), ctx);
        }
        Task::none()
    }

    pub(in crate::screens::control_desk) fn carousel_event(
        &mut self,
        event: CarouselEvent,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let starts_move = matches!(
            &event,
            CarouselEvent::Neighbour(_)
                | CarouselEvent::Adjacent(_)
                | CarouselEvent::Chip(_)
                | CarouselEvent::Wheel(_)
        );
        if starts_move && self.container_tray.is_some() {
            return Task::none();
        }
        let page = self.settled_page().to_owned();
        if starts_move && self.dirty_carousel_rasters.contains(&page) {
            let refresh = self.refresh_current_carousel_raster(&page, ctx);
            if self.carousel_current_raster_pending.is_some() {
                self.dirty_carousel_event = Some(event);
                return refresh;
            }
            // No composition could start for this page: the move runs on the
            // held plane rather than losing the gesture.
            return Task::batch([refresh, self.apply_carousel_event(event, ctx)]);
        }
        self.apply_carousel_event(event, ctx)
    }

    /// Applies a carousel event once any deferred plane refresh is settled.
    pub(in crate::screens::control_desk) fn apply_carousel_event(
        &mut self,
        event: CarouselEvent,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let now = ctx.now();
        let effects = match event {
            CarouselEvent::Neighbour(page) => {
                self.carousel
                    .request_page(&self.slots, &page, Source::Neighbour, now)
            }
            CarouselEvent::AddPage => return self.new_page(ctx),
            CarouselEvent::DuplicatePage => return self.duplicate_page(ctx),
            CarouselEvent::MoveEarlier => {
                return if self.page_control_flags(ctx.deck()).0 {
                    self.move_page(-1, ctx)
                } else {
                    Task::none()
                };
            }
            CarouselEvent::DeletePage => {
                if self.page_control_flags(ctx.deck()).2 {
                    self.open_dialog(Dialog::RemovePage, ctx);
                }
                return Task::none();
            }
            CarouselEvent::MoveLater => {
                return if self.page_control_flags(ctx.deck()).1 {
                    self.move_page(1, ctx)
                } else {
                    Task::none()
                };
            }
            CarouselEvent::Adjacent(delta) => {
                return self.carousel_adjacent(delta, Source::Button, ctx);
            }
            CarouselEvent::Chip(page) => {
                self.carousel
                    .request_page(&self.slots, &page, Source::Chip, now)
            }
            CarouselEvent::Wheel(delta) => self.carousel.handle_wheel(&self.slots, delta, now).1,
            CarouselEvent::DragHover(page) => {
                self.carousel.set_hold(page.as_deref(), now);
                self.carousel.track_drag_hover(page.as_deref(), now);
                if let Some(due) = self.carousel.hold_due() {
                    ctx.schedule_control(due, ControlTimer::Hold);
                } else {
                    ctx.cancel_control(ControlTimer::Hold);
                }
                Vec::new()
            }
            CarouselEvent::DragMoved(position) => {
                if self.action_drag.is_some() {
                    self.move_action_drag(position, ctx);
                } else if self.control_drag.is_some() {
                    self.move_control_drag(position, ctx);
                }
                return Task::none();
            }
        };
        self.effects(effects, ctx)
    }

    pub(in crate::screens::control_desk) fn carousel_adjacent(
        &mut self,
        delta: i32,
        source: Source,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.container_tray.is_some() {
            return Task::none();
        }
        let effects = self
            .carousel
            .request_adjacent(&self.slots, delta, source, ctx.now());
        self.effects(effects, ctx)
    }

    /// Creates the new page, at
    /// the still-live page's scope when the New page slot is current. It
    /// starts bare: the GUI sends no `touchStrip`, so the current page's is
    /// not copied.
    pub(in crate::screens::control_desk) fn new_page(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let blocked = self.busy || self.dialog.is_some();
        // The New-page slot has no control scope; the page is created in the
        // still-live page's profile.
        let settled = self.carousel.state().settled.clone(); // clone: scope resolution mutably borrows the root after reading carousel state.
        let source_page = if self.carousel.new_page_current() {
            Self::live_page(ctx).unwrap_or_default()
        } else {
            settled
        };
        let scope = Self::scope(ctx, &source_page);
        let (Some(scope), false) = (scope, blocked) else {
            self.operation("Page not created: the deck is busy. Try again.", ctx);
            return Task::none();
        };
        self.mutation_for(
            scope.device,
            scope.revision,
            // A new page is unnamed and shows "Page N" by position.
            EditOp::PageCreate(PageCreate {
                profile_id: scope.profile,
                name: None,
                touch_strip: None,
            }),
            ctx,
        )
    }

    /// The stored appearance of the scope's page.
    pub(in crate::screens::control_desk) fn page_appearance(
        scope: &Scope,
        ctx: &mut RootCtx<'_>,
    ) -> Option<myxstream_ipc::dto::deck::layout::Appearance> {
        let link = ctx.deck();
        let view = link.model().authoring.get(&scope.device)?;
        let profile = view.profile(&scope.profile)?;
        let parts = profile.parts();
        let layout = &parts.layout;
        layout
            .parts()
            .pages
            .as_slice()
            .iter()
            .find(|page| page.id == scope.page)
            .map(|page| page.appearance.clone()) // clone: the caller owns the stored appearance.
    }

    /// What "Copy to all other pages…" would do from `scope`'s page:
    /// `None` while that page's Infobar is empty.
    pub(in crate::screens::control_desk) fn infobar_copy(
        scope: &Scope,
        ctx: &mut RootCtx<'_>,
    ) -> Option<InfobarCopy> {
        let link = ctx.deck();
        let view = link.model().authoring.get(&scope.device)?;
        let profile = view.profile(&scope.profile)?;
        let parts = profile.parts();
        let layout = &parts.layout;
        let pages = layout.parts().pages.as_slice();
        let Patch::Set(control) = &pages.iter().find(|page| page.id == scope.page)?.infobar else {
            return None;
        };
        let others = pages.len().saturating_sub(1);
        let replaced = pages
            .iter()
            .filter(|page| page.id != scope.page && matches!(page.infobar, Patch::Set(_)))
            .count();
        let action = &control.parts().action;
        let name = link.plugins().catalog.as_ref().and_then(|catalog| {
            let catalog = catalog.get();
            let builtin = catalog.builtin.get();
            if builtin.plugin == action.plugin {
                return builtin
                    .actions
                    .as_slice()
                    .iter()
                    .find(|known| known.uuid == action.uuid)
                    .map(|known| known.name.as_str().to_owned());
            }
            catalog.plugins.as_slice().iter().find_map(|provider| {
                let provider = provider.get();
                (provider.plugin == action.plugin)
                    .then(|| {
                        provider
                            .actions
                            .as_slice()
                            .iter()
                            .find(|known| known.uuid == action.uuid)
                    })
                    .flatten()
                    .map(|known| known.name.as_str().to_owned())
            })
        });
        let plugin_installed = link
            .plugins()
            .packages
            .iter()
            .any(|package| package.id == action.plugin);
        let package_inventory_known = link.plugins().loaded;
        let name = name.unwrap_or_else(|| {
            absent_infobar_action_name(
                link.plugins().catalog.is_some(),
                package_inventory_known,
                plugin_installed,
            )
            .to_owned()
        });
        Some(InfobarCopy {
            others,
            replaced,
            name,
        })
    }

    /// What the touch strip's "Copy to all other pages…" would do
    /// from `scope`'s page, or why it cannot: the missing-background message while the
    /// page has no strip background, or the single-page message while the profile has
    /// no other page, and no text when the layout is not known.
    pub(in crate::screens::control_desk) fn touch_strip_copy(
        &self,
        scope: &Scope,
        ctx: &mut RootCtx<'_>,
    ) -> Result<TouchStripCopy, Option<&'static str>> {
        let link = ctx.deck();
        let layout = link
            .model()
            .authoring
            .get(&scope.device)
            .and_then(|view| view.profile(&scope.profile))
            .map(|profile| {
                let parts = profile.parts();
                &parts.layout
            })
            .ok_or(None)?;
        let pages = layout.parts().pages.as_slice();
        let strip = pages
            .iter()
            .find(|page| page.id == scope.page)
            .ok_or(None)?
            .appearance
            .touch_strip
            .as_ref()
            .ok_or(Some(DeckText::NoTouchStripBackground.as_str()))?;
        let others = pages
            .len()
            .checked_sub(1)
            .filter(|others| *others > 0)
            .ok_or(Some(DeckText::SinglePage.as_str()))?;
        let replaced = pages
            .iter()
            .filter(|page| page.id != scope.page && page.appearance.touch_strip.is_some())
            .count();
        let parts = strip.parts();
        let background = match (parts.source_id, &parts.asset) {
            (Some(TouchSource::Follow), _) => CopiedBackground::Named(self.follow_label.to_owned()),
            (Some(source), _) => {
                CopiedBackground::Named(touch_label(TouchChoice::Source(source)).to_owned())
            }
            (None, Some(_)) => CopiedBackground::Image,
            (None, None) => CopiedBackground::Colour,
        };
        Ok(TouchStripCopy {
            others,
            replaced,
            background,
        })
    }

    pub(in crate::screens::control_desk) fn move_page(
        &mut self,
        delta: isize,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(scope) = Self::write_scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        let Some(current) = self
            .slots
            .iter()
            .filter(|slot| !slot.new_page)
            .position(|slot| slot.id == scope.page.as_str())
        else {
            return Task::none();
        };
        let count = self.slots.iter().filter(|slot| !slot.new_page).count();
        let target = current
            .saturating_add_signed(delta)
            .min(count.saturating_sub(1));
        if target == current {
            return Task::none();
        }
        let Some(index) = u64::try_from(target)
            .ok()
            .and_then(myxstream_ipc::types::Count::new)
        else {
            return Task::none();
        };
        self.mutation(
            EditOp::PageMove(PageMove {
                profile_id: scope.profile,
                page_id: scope.page,
                index,
            }),
            ctx,
        )
    }

    /// The dialogue's
    /// surface is removed from the page and the dialogue closes.
    pub(in crate::screens::control_desk) fn clear_appearance(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(scope) = Self::write_scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        let target = self.appearance.target;
        let restore = self.close_appearance_dialog(ctx);
        let clear = self.mutation(
            EditOp::PageClearAppearance(PageClearAppearance {
                profile_id: scope.profile,
                page_id: scope.page,
                target,
            }),
            ctx,
        );
        Task::batch([clear, restore])
    }

    /// Loads the dialogue for `target`:
    /// the stored surface's asset, fit (else fill) and background (else
    /// black, upper-cased), the "Page N" context, and the 75 ms preview.
    pub(in crate::screens::control_desk) fn load_appearance(
        &mut self,
        target: AppearanceTarget,
        opener: FocusId,
        ctx: &mut RootCtx<'_>,
    ) {
        let settled = self.carousel.state().settled.clone(); // clone: the page id outlives the carousel borrow.
        let Some(scope) = Self::scope(ctx, &settled) else {
            return;
        };
        let stored = Self::page_appearance(&scope, ctx);
        let number = self
            .slots
            .iter()
            .filter(|slot| !slot.new_page)
            .position(|slot| slot.id == scope.page.as_str())
            .map_or_else(String::new, |index| format!("Page {}", index + 1));
        let surface = stored.and_then(|appearance| match target {
            AppearanceTarget::Keys => appearance
                .keys
                .map(|keys| (keys.asset, keys.fit, keys.background)),
            AppearanceTarget::TouchStrip => appearance.touch_strip.map(|strip| {
                let parts = strip.into_parts();
                (parts.asset, parts.fit, parts.background)
            }),
        });
        self.appearance = AppearanceDraft {
            target,
            surface_set: surface.is_some(),
            context: number,
            ..AppearanceDraft::default()
        };
        if let Some((asset, fit, background)) = surface {
            self.appearance.asset = asset;
            self.appearance.fit = fit;
            self.appearance.colour = background;
        }
        self.appearance_opener = Some(opener);
        self.open_dialog(Dialog::PageBackground, ctx);
        self.schedule_appearance_preview(ctx);
    }

    /// The dialogue's background colour.
    pub(in crate::screens::control_desk) const fn appearance_colour(&self) -> ColorOrTheme {
        self.appearance.colour
    }

    /// Whether the dialogue can save: a valid colour, with
    /// or without an image, on either surface. A touch-strip background may
    /// be a colour alone.
    #[expect(
        clippy::unused_self,
        reason = "the dialog predicate remains an instance method at its view call site"
    )]
    pub(in crate::screens::control_desk) fn appearance_can_save(&self) -> bool {
        true
    }

    /// The edited surface: fit, background and, when chosen, the image
    /// (never a source id).
    pub(in crate::screens::control_desk) fn appearance_input(&self) -> Option<BackgroundInput> {
        BackgroundInput::new(BackgroundInputParts {
            source_id: None,
            asset: self.appearance.asset.clone(), // clone: preview/apply own the selected asset.
            fit: Some(self.appearance.fit),
            background: Some(self.appearance_colour()),
        })
        .ok()
    }

    /// `pageAppearancePreviewTimer.restart()`: one preview 75 ms after the
    /// last change, on the root's one-shot clock.
    pub(in crate::screens::control_desk) fn schedule_appearance_preview(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) {
        let due = ctx.now() + std::time::Duration::from_millis(PREVIEW_MILLIS);
        self.appearance.preview_at = Some(due);
        ctx.schedule_control(due, ControlTimer::Preview);
    }

    /// R-PREVIEW: the page with the edited surface, or with no override to restore the saved look.
    pub(in crate::screens::control_desk) fn preview_page(
        &mut self,
        edited: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(scope) = Self::write_scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        let page_appearance = if edited {
            let Some(background) = self.appearance_input() else {
                return Task::none();
            };
            let Some(stored) = Self::page_appearance(&scope, ctx) else {
                return Task::none();
            };
            let touch_strip = match stored.touch_strip {
                Some(strip) => {
                    let parts = strip.into_parts();
                    let Ok(strip) = BackgroundInput::new(BackgroundInputParts {
                        source_id: parts.source_id,
                        asset: parts.asset,
                        fit: Some(parts.fit),
                        background: Some(parts.background),
                    }) else {
                        return Task::none();
                    };
                    Some(strip)
                }
                None => None,
            };
            let mut appearance = AppearanceInput {
                keys: stored.keys.map(|keys| KeyBackgroundInput {
                    asset: keys.asset,
                    fit: Some(keys.fit),
                    background: Some(keys.background),
                }),
                touch_strip,
            };
            match self.appearance.target {
                AppearanceTarget::Keys => {
                    appearance.keys = Some(KeyBackgroundInput {
                        asset: background.parts().asset.clone(), // clone: the key override owns it.
                        fit: background.parts().fit,
                        background: background.parts().background,
                    });
                }
                AppearanceTarget::TouchStrip => appearance.touch_strip = Some(background),
            }
            Patch::Set(appearance)
        } else {
            Patch::Absent
        };
        let Some(handle) = ctx.deck().handle() else {
            return Task::none();
        };
        let generation = self.appearance_preview_generation;
        Task::perform(
            handle.call::<authoring::PreviewPage>(PreviewPageParams {
                device_id: scope.device,
                profile_id: scope.profile,
                page_id: scope.page,
                source: Some(View::Committed),
                appearance: None,
                page_appearance,
            }),
            move |result| Message::Previewed(generation, Box::new(result)),
        )
    }

    /// Saves the surface. A touch-strip colour with no image is not refused:
    /// the surface's colour, fit and any image are applied.
    pub(in crate::screens::control_desk) fn apply_appearance(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(appearance) = self.appearance_input() else {
            return Task::none();
        };
        let Some(scope) = Self::write_scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        let Ok(op) = PageSetAppearance::new(PageSetAppearanceParts {
            profile_id: scope.profile,
            page_id: scope.page,
            target: self.appearance.target,
            appearance,
        }) else {
            return Task::none();
        };
        let restore = self.close_appearance_dialog(ctx);
        Task::batch([self.mutation(EditOp::PageSetAppearance(op), ctx), restore])
    }

    /// The dialogue closed, whatever closed it: pending and late previews of the
    /// edit are dropped and the current live frames are restored locally.
    pub(in crate::screens::control_desk) fn close_appearance_dialog(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.dialog() == Some(Dialog::PageBackground) {
            self.close_dialog(ctx);
        }
        self.appearance_closed(ctx)
    }

    pub(in crate::screens::control_desk) fn appearance_closed(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        self.appearance.preview_at = None;
        ctx.cancel_control(ControlTimer::Preview);
        if let Some((_, entry)) = self.colour.take() {
            ctx.close_overlay(entry);
        }
        self.appearance_preview_generation = self.appearance_preview_generation.wrapping_add(1);
        // Preview faces are gated by the open dialogue, so closing it exposes
        // the retained live digest table immediately without forcing a
        // redundant decode or carousel composition.
        Task::none()
    }

    pub(in crate::screens::control_desk) fn import_appearance_path(
        &mut self,
        path: Result<ClientPath, String>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Ok(path) = path else {
            "The selected image cannot be read.".clone_into(&mut self.error);
            return Task::none();
        };
        let Some(handle) = ctx.deck().handle() else {
            return Task::none();
        };
        Task::perform(
            handle.call::<asset::Import>(PathParams { path }),
            |result| Message::AppearanceAsset(Box::new(result)),
        )
    }

    pub(in crate::screens::control_desk) fn decode_preview(
        generation: u64,
        result: PreviewPageResult,
    ) -> Task<Message> {
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let mut pngs = Vec::new();
                    pngs.extend(result.keys.as_slice().iter().enumerate().filter_map(
                        |(index, image)| {
                            image.as_ref().map(|image| {
                                (
                                    format!("key:{index}"),
                                    image.png().to_vec(),
                                    image.to_wire(),
                                )
                            })
                        },
                    ));
                    pngs.extend(result.dials.as_slice().iter().enumerate().filter_map(
                        |(index, image)| {
                            image.as_ref().map(|image| {
                                (
                                    format!("dial:{index}"),
                                    image.png().to_vec(),
                                    image.to_wire(),
                                )
                            })
                        },
                    ));
                    pngs.into_iter()
                        .filter_map(|(slot, png, source)| {
                            FaceImage::decode(&png, source)
                                .ok()
                                .map(|face| (slot, face))
                        })
                        .collect()
                })
                .await
                .unwrap_or_default()
            },
            move |faces| Message::PreviewFaces(generation, faces),
        )
    }

    /// Ctrl+D on the
    /// New page slot copies the selected page as "Page N".
    pub(in crate::screens::control_desk) fn duplicate_page(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let blocked = self.busy || self.dialog.is_some();
        // The New page slot is never navigated to, so the inspected page is
        // still the live one.
        let page = Self::live_page(ctx).unwrap_or_default();
        let scope = Self::write_scope(ctx, &page);
        let (Some(scope), false) = (scope, blocked) else {
            self.operation("Page not duplicated: the deck is busy. Try again.", ctx);
            return Task::none();
        };
        let device = scope.device.clone(); // clone: the RPC target and page operation share the scope.
        self.mutation_for(
            device,
            scope.revision,
            EditOp::PageDuplicate(PageDuplicate {
                profile_id: scope.profile,
                page_id: scope.page,
                // The copy keeps the source's stored name, or none, so
                // an unnamed page's copy shows "Page N" by its own position.
                name: None,
            }),
            ctx,
        )
    }

    pub(in crate::screens::control_desk) fn duplicate_profile(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        let Ok(name) = Name::new(self.save_as_name.trim().to_owned()) else {
            return Task::none();
        };
        let Some(handle) = ctx.deck().handle() else {
            return Task::none();
        };
        let generation = handle.generation();
        self.busy = true;
        Task::perform(
            handle.call::<profile::Duplicate>(profile::DuplicateParams {
                device_id: scope.device,
                expected_revision: scope.revision,
                profile_id: scope.profile,
                name,
                activate: Some(true),
            }),
            move |result| Message::ProfileDuplicated(generation, Box::new(result)),
        )
    }

    /// No RPC
    /// when the profile is already live; otherwise R-MANAGE(`activate`) with
    /// "Switching to “Q”…" until it is live.
    pub(in crate::screens::control_desk) fn activate_profile(
        &mut self,
        profile_id: Id,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.busy {
            return Task::none();
        }
        let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        let (already_live, name) = {
            let link = ctx.deck();
            let view = link.model().authoring.get(&scope.device);
            let live = view
                .and_then(|view| view.collection.as_ref())
                .and_then(|collection| collection.parts().live_profile_id.as_ref())
                == Some(&profile_id);
            let name = view
                .and_then(|view| view.profile(&profile_id))
                .map(|profile| profile.parts().name.as_str().to_owned());
            (live, name)
        };
        let Some(name) = name else {
            return Task::none();
        };
        if already_live {
            return Task::none();
        }
        if ctx.deck().handle().is_none() {
            return Task::none();
        }
        self.operation(format!("Switching to “{name}”…"), ctx);
        self.pending_live_profile = Some(profile_id.clone()); // clone: the pending marker outlives the request.
        let Some(handle) = ctx.deck().handle() else {
            return Task::none();
        };
        let generation = handle.generation();
        self.busy = true;
        Task::perform(
            handle.call::<profile::Activate>(profile::ActivateParams {
                device_id: scope.device,
                profile_id,
                page_id: None,
                expected_revision: None,
            }),
            move |result| Message::Mutation(generation, Box::new(result)),
        )
    }

    /// Why the selected profile cannot be deleted, if it cannot.
    pub(in crate::screens::control_desk) fn delete_refusal(
        ctx: &mut RootCtx<'_>,
    ) -> Option<&'static str> {
        let link = ctx.deck();
        Self::delete_refusal_for(link, link.shown()?)
    }

    pub(in crate::screens::control_desk) fn delete_refusal_for(
        link: &DeckLinkState,
        device: &DeviceId,
    ) -> Option<&'static str> {
        Self::delete_refusal_in(link.model().authoring.get(device)?)
    }

    pub(in crate::screens::control_desk) fn delete_refusal_in(
        view: &AuthoringView,
    ) -> Option<&'static str> {
        let collection = view.collection.as_ref()?.parts();
        let selected = collection.selected_profile_id.as_ref()?;
        let profile = view.profile(selected)?;
        if collection.profile_order.as_slice().len() <= 1 {
            Some("Keep at least one profile for this device.")
        } else if collection.context.parts().default_profile_id.as_ref() == Some(selected) {
            Some(
                "Default profile cannot be deleted. Choose another default in Deck Profiles first.",
            )
        } else if profile
            .parts()
            .bundle_source
            .as_ref()
            .is_some_and(|source| source.readonly)
        {
            Some("Read-only profiles cannot be deleted.")
        } else {
            None
        }
    }

    /// An ineligible
    /// profile says why; otherwise R-RMPREVIEW opens the dialog.
    pub(in crate::screens::control_desk) fn preview_delete_profile(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.busy {
            return Task::none();
        }
        if Self::delete_refusal(ctx).is_some() {
            return Task::none();
        }
        let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        let Some(handle) = ctx.deck().handle() else {
            return Task::none();
        };
        self.busy = true;
        Task::perform(
            handle.call::<profile::PreviewDelete>(profile::PreviewDeleteParams {
                device_id: scope.device,
                profile_id: scope.profile,
            }),
            |result| Message::DeletePreview(Box::new(result)),
        )
    }

    pub(in crate::screens::control_desk) fn delete_profile(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(preview) = self.delete_preview.take() else {
            return Task::none();
        };
        let parts = preview.parts();
        if !parts.can_delete {
            return Task::none();
        }
        let Some(handle) = ctx.deck().handle() else {
            return Task::none();
        };
        let generation = handle.generation();
        self.busy = true;
        Task::perform(
            handle.call::<profile::Delete>(profile::DeleteParams {
                device_id: parts.device_id.clone(), // clone: the RPC owns the preview-bound device id.
                expected_revision: parts.catalog_revision,
                profile_id: parts.profile_id.clone(), // clone: the RPC owns the preview-bound profile id.
                impact_token: parts.impact_token.clone(), // clone: the RPC owns the preview-bound digest.
                confirm: true,
            }),
            move |result| Message::Mutation(generation, Box::new(result)),
        )
    }

    pub(in crate::screens::control_desk) fn history(
        &mut self,
        redo: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.busy || ctx.deck().handle().is_none() {
            return Task::none();
        }
        let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        let draft = DraftProfile {
            profile_id: scope.profile.clone(), // clone: history matching below retains the live profile id.
        };
        let task = self.mutation(
            if redo {
                EditOp::DraftRedo(draft)
            } else {
                EditOp::DraftUndo(draft)
            },
            ctx,
        );
        self.undo_pending = !redo && self.busy;
        // The entry this undo or redo acts on, whichever client pushed it
        // (another client's edit shares the profile's history).
        let head = Self::history_head(ctx, &scope.device, &scope.profile, redo);
        if self.busy
            // clone: the pending mutation owns the context while history retains it for redo.
            && let Some(history) = self.tray_move_out_history.clone()
            && history.undone == redo
            && history.entry.is_some()
            && history.entry == head
            && history.device == scope.device
            && history.profile == scope.profile
            && history.page == scope.page
        {
            // clone: the accepted mutation keeps its exact history entry after request dispatch.
            self.pending_tray_history = Some(Box::new((redo, (*history).clone())));
        }
        if self.busy
            // clone: as above, for a container's removal.
            && let Some(history) = self.container_removal_history.clone()
            && history.undone == redo
            && history.entry.is_some()
            && history.entry == head
            && history.device == scope.device
            && history.profile == scope.profile
            && history.page == scope.page
        {
            // clone: the accepted mutation keeps its exact history entry after request dispatch.
            self.pending_removal_history = Some(Box::new((redo, (*history).clone())));
            self.pending_container_removal_close = redo;
        }
        // Both undo and redo clear the previous confirmation.
        if self.busy && self.operation_notice.ends_with(" · Ctrl+Z undoes") {
            self.operation_notice.clear();
            self.notice_until = None;
            ctx.cancel_control(ControlTimer::Notice);
        }
        task
    }

    pub(in crate::screens::control_desk) fn remove_selection(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let target = self.remove_target.take().unwrap_or(self.selection);
        let Some(scope) = Self::write_scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        let Some(index) = slot_index(target) else {
            return Task::none();
        };
        let container_name = self
            .container_context(target, ctx)
            .map(|context| context.name);
        let removes_container = container_name.is_some();
        self.operation("Removing assignment live…", ctx);
        let task = self.mutation(
            EditOp::ControlClear(ControlClear {
                profile_id: scope.profile,
                page_id: scope.page,
                kind: selection_kind(target),
                index,
                confirm: true,
            }),
            ctx,
        );
        self.pending_container_removal = (removes_container && self.busy).then_some(target);
        self.pending_container_removal_close = removes_container && self.busy;
        if self.busy
            && let Some(name) = container_name
        {
            self.pending_container_confirmation = Some(format!(
                "Removed {name} from {} · Ctrl+Z undoes",
                target.slot_name()
            ));
        }
        task
    }

    /// The history entry the next undo (or, with `redo`, redo) of `scope`'s
    /// profile acts on, by its `sourceDraftRevision`.
    /// deckd takes it from the session counter, which
    /// advances on every change, undo and redo, so no two entries share it,
    /// whichever client made the change.
    pub(in crate::screens::control_desk) fn history_head(
        ctx: &mut RootCtx<'_>,
        device: &DeviceId,
        profile: &Id,
        redo: bool,
    ) -> Option<Revision> {
        let model = ctx.deck().model();
        let profile = model.authoring.get(device)?.profile(profile)?;
        let session = profile.parts().session.parts();
        let stack = if redo { &session.redo } else { &session.undo };
        stack
            .as_slice()
            .iter()
            .find(|entry| entry.mode == myxstream_ipc::dto::deck::authoring::HistoryMode::Live)
            .map(|entry| entry.source_draft_revision)
    }

    /// Focus never rests on a control that has gone: once the editor
    /// is released for any reason (Close, Done, its Remove, a page or
    /// device change, the slot vanishing), focus left on one of its
    /// controls moves to the selection's canvas stop, as Escape and the
    /// compact sheet's Close do.
    /// Focus elsewhere stays where it is.
    ///
    /// Only the desk's own release counts: a standalone editor host has no
    /// desk pin and keeps its focus.
    pub(in crate::screens::control_desk) fn park_orphaned_editor_focus(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) {
        let released = self.editor_was_pinned && self.pinned.is_none();
        self.editor_was_pinned = self.pinned.is_some();
        if released
            && ctx
                .focus()
                .focused()
                .is_some_and(crate::screens::control_editor::owns_focus)
        {
            ctx.focus_control(canvas_stop_focus(self.selection));
        }
    }

    /// Whether the shown virtual deck's surface is on screen: running and
    /// stored visible. The toolbar's Show on screen / Hide follows it.
    pub(in crate::screens::control_desk) fn virtual_surface_on_screen_for(
        &self,
        deck: &DeckLinkState,
        shown: &DeviceId,
    ) -> bool {
        let visible = deck
            .model()
            .device(shown)
            .filter(|device| device.parts().is_virtual)
            .and_then(|device| device.parts().settings.parts().virtual_surface.as_ref())
            .is_some_and(|surface| surface.visible);
        let running = self
            .virtual_surface_status
            .as_ref()
            .filter(|(device, _)| device == shown)
            .is_some_and(|(_, status)| status.is_running());
        visible && running
    }

    /// A workbench toolbar stop's accessible name, exactly as the toolbar
    /// renders it (`toolbar`, `view.rs`), or `None` for any other id. The
    /// footer names the focused stop by it, so a stop whose name
    /// changes under focus (Show on screen / Hide) never shows a stale one.
    pub(in crate::screens::control_desk) fn toolbar_name(
        &self,
        id: &str,
        deck: &DeckLinkState,
    ) -> Option<&'static str> {
        self.toolbar_name_for(id, deck, deck.shown())
    }

    pub(in crate::screens::control_desk) fn toolbar_name_for(
        &self,
        id: &str,
        deck: &DeckLinkState,
        device: Option<&DeviceId>,
    ) -> Option<&'static str> {
        match id {
            DEVICE_SELECT_FOCUS => Some(device_selector_name(deck)),
            PROFILE_SELECT_FOCUS => Some("Deck profile"),
            SAVE_AS_FOCUS => Some("Save selected profile as a new profile"),
            DELETE_FOCUS => Some("Delete selected profile"),
            VIRTUAL_SURFACE_FOCUS => Some(
                if device.is_some_and(|device| self.virtual_surface_on_screen_for(deck, device)) {
                    "Hide virtual deck"
                } else {
                    "Show virtual deck on screen"
                },
            ),
            PROFILES_FOCUS => Some("Open Deck Profiles settings"),
            _ => None,
        }
    }

    /// The control keyboard actions act on: the focused canvas
    /// stop - a dial's strip zone, or the key grid's stop - and otherwise
    /// the selection. With a docked editor these may differ; with none, Tab
    /// selects, so they agree.
    pub(in crate::screens::control_desk) fn keyboard_target(
        &self,
        ctx: &mut RootCtx<'_>,
    ) -> Selection {
        let focused = ctx.focus().focused();
        if let Some(index) = focused.and_then(strip_zone_index) {
            return Selection::Dial(index);
        }
        if focused.is_some_and(|id| id.0 == CANVAS_FOCUS)
            && let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str())
        {
            return Selection::Key(key_stop_index(self.selection, scope.columns * scope.rows));
        }
        self.selection
    }

    /// D / Delete on a
    /// focused slot, and the edit row's Remove. A refusal says why in the
    /// notice. An assigned key or dial asks first while
    /// `confirm_control_removal` is on; an empty container removes directly.
    pub(in crate::screens::control_desk) fn request_remove(
        &mut self,
        selection: Selection,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let label = selection.slot_name();
        let reason = if self.busy || self.dialog.is_some() {
            Some(format!(
                "The Control Desk is busy; {label} was not removed."
            ))
        } else if !self.slot_has_control(selection, ctx) {
            Some(format!("{label} has no assignment to remove."))
        } else if self.editor_status.dirty {
            Some(format!("Finish the open edit before removing {label}."))
        } else {
            None
        };
        if let Some(reason) = reason {
            self.operation(reason, ctx);
            return Task::none();
        }
        if self
            .stored_control_at(selection, ctx)
            .is_some_and(|control| {
                self.container_context(selection, ctx).is_some()
                    && container_children(&control).is_empty()
            })
        {
            self.remove_target = Some(selection);
            return self.remove_selection(ctx);
        }
        self.remove_target = Some(selection);
        if !ctx.prefs().confirm_control_removal
            && matches!(selection, Selection::Key(_) | Selection::Dial(_))
        {
            return self.remove_selection(ctx);
        }
        // The confirmation names the focused control; the
        // selection, and the editor that shows it, stay where they are.
        self.open_dialog(Dialog::RemoveControl, ctx);
        Task::none()
    }
}
