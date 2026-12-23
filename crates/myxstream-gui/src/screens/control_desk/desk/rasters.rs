//! Carousel raster composition and action-tree rebuilding methods.

use super::*;

impl ControlDesk {
    /// Gives a newly allocated page pixels before `sync` starts its first
    /// flight. Duplicates reuse the source page's exact held pixels; creates
    /// synchronously compose their empty layout and are replaced by the next
    /// complete preview batch.
    /// Seeds a created page's raster at once. `position` is the page's
    /// number and the page count in the new layout, which a Neo's composed
    /// info bar shows. A duplicate reuses the source page's pixels, except
    /// a Neo duplicate whose source faces are held live: that is composed
    /// afresh with those faces, so its bar names the new page and its place
    /// at once.
    pub(in crate::screens::control_desk) fn seed_page_raster(
        &mut self,
        page_id: &str,
        page: &Page,
        position: Option<(usize, usize)>,
        seed: &CreatedRasterSeed,
        source_raster: Option<Arc<FaceRaster>>,
        ctx: &mut RootCtx<'_>,
    ) {
        let window_size = ctx.window_size();
        let app_layout = ctx.layout();
        let device_skin = ctx.skin().clone(); // clone: palette resolution and the mutable link borrow stay disjoint.
        let Some(mut spec) = (|| {
            let link = ctx.deck();
            let device = link.shown()?;
            let device_state = link.model().device(device)?;
            let device_faces =
                device_face_colors(device_state, link.model().status.as_ref(), &device_skin);
            let columns = usize::try_from(device_state.parts().capabilities.key_columns.get())
                .unwrap_or(usize::MAX);
            let kind = Self::setup_kind(device_state)?;
            let virtual_device = device_state.parts().is_virtual;
            let target_width = Self::workbench_face_size(kind, window_size, app_layout).width;
            let face = myxstream_widgets::deck::deck_geometry(kind, target_width)?
                .chassis
                .size();
            Some(carousel_face_spec(
                page,
                position,
                columns,
                face,
                kind,
                virtual_device,
                device_faces,
            ))
        })() else {
            return;
        };
        if let CreatedRasterSeed::Duplicate(source) = seed {
            // A Neo duplicate is composed afresh (its own bar
            // text) only when every assigned key of the source has a live
            // face to carry over; the authoring rasters' decoded preview
            // faces are not kept. Otherwise it reuses the source's pixels,
            // keeping their faces, and the next raster batch corrects the bar.
            let faces: Vec<Option<FaceImage>> = spec
                .keys
                .iter()
                .enumerate()
                .map(|(index, _)| {
                    self.live_face_for_slot_on_page(SlotKey::Key(index), source)
                        .cloned()
                })
                .collect();
            let faces_held = spec
                .keys
                .iter()
                .zip(&faces)
                .all(|(key, face)| key.empty || face.is_some());
            if spec.info_bar.is_none() || !faces_held {
                if let Some(raster) = source_raster {
                    #[cfg(test)]
                    {
                        let seeded = Arc::clone(&raster); // clone: the test record shares the seeded pixels.
                        self.carousel_seeded_raster = Some((page_id.to_owned(), seeded));
                    }
                    Arc::make_mut(&mut self.carousel_rasters).insert(page_id.to_owned(), raster);
                    return;
                }
            } else {
                for (key, face) in spec.keys.iter_mut().zip(faces) {
                    key.face = face;
                }
            }
        }
        #[cfg(test)]
        self.carousel_counters
            .compose_calls
            .fetch_add(1, Ordering::Relaxed);
        if let Some(raster) = compose_page_with_base(&spec, ctx.skin().tokens(), ctx.scale_factor())
        {
            let raster = Arc::new(raster);
            #[cfg(test)]
            {
                // clone: the test record shares the seeded pixels.
                self.carousel_seeded_raster = Some((page_id.to_owned(), Arc::clone(&raster)));
            }
            Arc::make_mut(&mut self.carousel_rasters).insert(page_id.to_owned(), raster);
        }
    }

    pub(in crate::screens::control_desk) fn apply_decoded_faces(
        &mut self,
        current: &BTreeSet<Digest>,
        decoded: HashMap<Digest, FaceImage>,
    ) {
        self.faces.apply_decoded(current, decoded);
    }

    /// Invalidates every in-flight raster guard without leaving a pending
    /// signature behind. The next synchronisation may immediately start the
    /// replacement work.
    pub(in crate::screens::control_desk) fn reset_carousel_raster_state(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) {
        self.carousel_raster_signature = None;
        self.carousel_raster_inputs.clear();
        self.carousel_current_raster_pending = None;
        self.carousel_raster_pending = None;
        self.carousel_raster_retry = None;
        self.dirty_carousel_rasters.clear();
        self.dirty_carousel_event = None;
        ctx.cancel_control(ControlTimer::CarouselRasterRetry);
        self.carousel_counters
            .raster_generation
            .fetch_add(1, Ordering::AcqRel);
        self.carousel_counters
            .current_raster_generation
            .fetch_add(1, Ordering::AcqRel);
    }

    /// Requests the missing daemon-rendered page previews and composes each
    /// arriving neighbour plane off the UI thread.
    #[expect(
        clippy::too_many_lines,
        reason = "the snapshot, bounded RPC batch and per-page compositor results form one stale-result guard"
    )]
    pub(in crate::screens::control_desk) fn rebuild_carousel_rasters(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let window_size = ctx.window_size();
        let app_layout = ctx.layout();
        let compact = Self::workbench_compact(window_size);
        let link = ctx.deck_ref();
        let preview_device = match &self.setup {
            SetupFlow::Ready { device, .. } => Some(device),
            _ => link.shown(),
        };
        let Some((
            device,
            profile_id,
            pages,
            face,
            look,
            columns,
            kind,
            virtual_device,
            device_state,
        )) = (|| {
            let device = preview_device?;
            let device_state = link
                .model()
                .devices
                .iter()
                .find(|candidate| &candidate.parts().device_id == device)?;
            let look = carousel_palette_identity(link.model().status.as_ref());
            let view = link.model().authoring.get(device)?;
            let collection = view.collection.as_ref()?;
            let profile_id = collection
                .parts()
                .selected_profile_id
                .as_ref()
                .or_else(|| collection.parts().profile_order.as_slice().first())?;
            let profile = view.profile(profile_id)?;
            let profile_parts = profile.parts();
            let layout = &profile_parts.layout;
            let pages = layout.parts().pages.as_slice();
            let columns = usize::try_from(device_state.parts().capabilities.key_columns.get())
                .unwrap_or(usize::MAX);
            let kind = Self::setup_kind(device_state)?;
            let virtual_device = device_state.parts().is_virtual;
            let target_width = Self::workbench_face_size(kind, window_size, app_layout).width;
            let face = myxstream_widgets::deck::deck_geometry(kind, target_width)?
                .chassis
                .size();
            Some((
                device,
                &profile_parts.id,
                pages,
                face,
                look,
                columns,
                kind,
                virtual_device,
                device_state,
            ))
        })()
        else {
            self.reset_carousel_raster_state(ctx);
            return Task::none();
        };
        let scale = ctx.scale_factor();
        let table_theme = (look.palette == PaletteChoice::Themed)
            .then(|| {
                link.model()
                    .faces
                    .get(device)
                    // clone: the batch signature owns the exact table identity.
                    .map(|faces| faces.theme_digest.clone())
                    // No table exists on the cold path, so the status
                    // identity is the only composition target until deckd
                    // publishes one.
                    // clone: the cold batch owns the expected status identity.
                    .or_else(|| look.theme.clone())
            })
            .flatten();
        let signature = CarouselRasterSignature {
            device: device.clone(), // clone: the signature survives the task's RPC parameters.
            profile: profile_id.clone(), // clone: the signature survives the task's RPC parameters.
            pages,
            compact,
            scale_bits: scale.to_bits(),
            face_width_bits: face.width.to_bits(),
            face_height_bits: face.height.to_bits(),
            palette: look.palette,
            theme: look.theme,
            table_theme,
            tokens: Arc::clone(ctx.skin().shared_tokens()), // clone: the signature holds the skin generation cheaply.
        };
        let current_page = self.faces.current_page().map(str::to_owned);
        let superseded_content = self.carousel_current_raster_pending.as_ref().is_some_and(
            |pending| {
                current_page.as_deref() == Some(pending.page.as_str())
                    && pending.signature.same_live_scope(&signature)
                    && !pending.signature.same_render_inputs(&signature)
                    && !self.carousel_rasters.get(&pending.page).is_some_and(|raster| {
                        matches!(raster.source(), RasterSource::Live { table, generation, controls, .. }
                            if table == self.faces.signature()
                                && Some(*generation) == self.faces.table_generation(&pending.page)
                                && *controls == self.faces.control_signature(&pending.page))
                    })
            },
        );
        let scope_changed = self
            .carousel_current_raster_pending
            .as_ref()
            .is_some_and(|pending| !pending.signature.same_live_scope(&signature));
        if scope_changed
            || self
                .carousel_current_raster_pending
                .as_ref()
                .is_some_and(|pending| {
                    current_page.as_deref() != Some(pending.page.as_str())
                        || !pending.signature.same_render_inputs(&signature)
                })
        {
            // A deferred move belongs to the profile it was made on.
            if scope_changed {
                self.dirty_carousel_event = None;
            }
            self.carousel_current_raster_pending = None;
            self.carousel_counters
                .current_raster_generation
                .fetch_add(1, Ordering::AcqRel);
        }
        let installed_inputs = CarouselRasterInputs::from(&signature);
        let current_task =
            match current_page {
                Some(ref page)
                    if self.faces.held(page)
                        && (superseded_content
                            || self.carousel_raster_inputs.get(page).is_some_and(
                                |installed| {
                                    installed.same_live_scope(&installed_inputs)
                                        && installed != &installed_inputs
                                },
                            ))
                        && !self.carousel_current_raster_pending.as_ref().is_some_and(
                            |pending| {
                                pending.page == *page
                                    && pending.signature.same_live_scope(&signature)
                                    && pending.signature.same_render_inputs(&signature)
                            },
                        ) =>
                {
                    self.refresh_current_carousel_raster(page, ctx)
                }
                Some(_) | None => Task::none(),
            };
        let retry_changed = self
            .carousel_raster_retry
            .as_ref()
            .is_some_and(|retry| retry.signature != signature);
        if retry_changed {
            self.carousel_raster_retry = None;
        }
        let installed = self
            .carousel_raster_signature
            .as_ref()
            .is_some_and(|installed| installed == &signature);
        if installed
            && self
                .carousel_raster_pending
                .as_ref()
                .is_some_and(|pending| pending != &signature)
        {
            self.carousel_raster_pending = None;
            self.carousel_counters
                .raster_generation
                .fetch_add(1, Ordering::AcqRel);
        }
        let reuse = installed
            || self
                .carousel_raster_pending
                .as_ref()
                .is_some_and(|pending| pending == &signature)
            || self.carousel_raster_retry.as_ref().is_some_and(|retry| {
                !retry.ready || retry.attempts >= CAROUSEL_RASTER_MAX_ATTEMPTS
            });
        let batch = (!reuse)
            .then(|| {
                if self
                    .new_page_raster
                    .as_ref()
                    .is_none_or(|raster| raster.page() != face)
                {
                    self.new_page_raster =
                        compose_new_page_slot(face, ctx.skin(), scale).map(Arc::new);
                }
                let generation = self
                    .carousel_counters
                    .raster_generation
                    .fetch_add(1, Ordering::AcqRel)
                    .wrapping_add(1);
                let Some(handle) = link.handle().cloned() else {
                    self.carousel_raster_pending = None;
                    return None;
                };
                let device_faces =
                    device_face_colors(device_state, link.model().status.as_ref(), ctx.skin());
                let missing = self
                    .carousel_raster_retry
                    .as_ref()
                    .map(|retry| &retry.missing);
                let table = self.faces.signature().to_owned();
                let specs: Vec<(Id, FaceSpec, RasterSource, PreviewSlots)> = pages
                    .iter()
                    .enumerate()
                    .filter(|(_, page)| {
                        missing.is_none_or(|missing| missing.contains(page.id.as_str()))
                    })
                    .map(|(index, page)| {
                        #[cfg(test)]
                        self.carousel_counters
                            .batch_page_specs
                            .fetch_add(1, Ordering::Relaxed);
                        let mut spec = carousel_face_spec(
                            page,
                            Some((index + 1, pages.len())),
                            columns,
                            face,
                            kind,
                            virtual_device,
                            device_faces,
                        );
                        let live = self.faces.held(page.id.as_str());
                        let mut previewed = PreviewSlots::default();
                        if live {
                            // Deckd refreshes only the table of the page
                            // it shows, so a slot whose held control the layout
                            // has replaced (Copy to all other pages) draws the
                            // preview until the page's next table.
                            let superseded = |slot: SlotKey| {
                                let key = slot.cache_key();
                                self.faces.superseded(
                                    &key,
                                    page.id.as_str(),
                                    self.authored_control_id(&key, page.id.as_str()),
                                )
                            };
                            for (index, key) in spec.keys.iter_mut().enumerate() {
                                key.face = self
                                    .live_face_for_slot_on_page(
                                        SlotKey::Key(index),
                                        page.id.as_str(),
                                    )
                                    .cloned();
                                if superseded(SlotKey::Key(index)) {
                                    previewed.keys.insert(index);
                                }
                            }
                            if let Some(strip) = &mut spec.strip {
                                for (index, zone) in strip.zones.iter_mut().enumerate() {
                                    zone.face = self
                                        .live_face_for_slot_on_page(
                                            SlotKey::Dial(index),
                                            page.id.as_str(),
                                        )
                                        .cloned();
                                    if superseded(SlotKey::Dial(index)) {
                                        previewed.dials.insert(index);
                                    }
                                }
                            }
                            if let Some(bar) = &mut spec.info_bar {
                                self.fill_live_info_bar(bar, page.id.as_str());
                                previewed.infobar = superseded(SlotKey::Infobar);
                            }
                        } else {
                            previewed = PreviewSlots::all(&spec);
                        }
                        let source = if live {
                            RasterSource::Live {
                                // clone: every held page raster records the table generation used to compose it.
                                table: table.clone(),
                                generation: self
                                    .faces
                                    .table_generation(page.id.as_str())
                                    .unwrap_or_default(),
                                unresolved: self.faces.awaiting_fallbacks(&spec, page.id.as_str()),
                                controls: self.faces.control_signature(page.id.as_str()),
                            }
                        } else {
                            RasterSource::Authoring
                        };
                        (page.id.clone(), spec, source, previewed) // clone: the RPC and compositor own the page identity independently.
                    })
                    .collect();
                Some((handle, generation, signature.into_owned(), specs))
            })
            .flatten();
        if retry_changed {
            ctx.cancel_control(ControlTimer::CarouselRasterRetry);
        }
        let Some((handle, generation, signature, specs)) = batch else {
            return current_task;
        };
        let expected = specs
            .iter()
            .map(|(page, _, _, _)| page.as_str().to_owned())
            .collect::<BTreeSet<_>>();
        let transition_page = self.settled_page().to_owned();
        let device = signature.device.clone(); // clone: preview RPCs own their device independently of the result signature.
        let profile_id = signature.profile.clone(); // clone: preview RPCs own their profile independently of the result signature.
        let skin = ctx.skin().clone(); // clone: the blocking compositor owns the current skin.
        #[cfg(test)]
        let compose_calls = Arc::clone(&self.carousel_counters.compose_calls); // clone: the isolated test counter follows this desk.
        if let Some(retry) = self
            .carousel_raster_retry
            .as_mut()
            .filter(|retry| retry.signature == signature)
        {
            retry.ready = false;
        }
        // clone: the pending guard retains the signature while the task owns its copy.
        self.carousel_raster_pending = Some(signature.clone());
        let generation_guard = Arc::clone(&self.carousel_counters.raster_generation); // clone: concurrent requests observe supersession.
        let all_pages_task = Task::perform(
            async move {
                let requests = stream::iter(specs).map(|(page_id, spec, source, previewed)| {
                    let handle = handle.clone(); // clone: at most four concurrent preview calls share the link.
                    let device_id = device.clone(); // clone: each request owns the same device id.
                    let profile_id = profile_id.clone(); // clone: each request owns the same profile id.
                    let guard = Arc::clone(&generation_guard); // clone: each request checks supersession before and after its RPC.
                    async move {
                        if guard.load(Ordering::Acquire) != generation {
                            return None;
                        }
                        let requested_page = page_id.clone(); // clone: the result retains the page id after the request owns its parameter.
                        let result = handle
                            .call::<authoring::PreviewPage>(PreviewPageParams {
                                device_id,
                                profile_id,
                                page_id: requested_page,
                                // The live GUI draws the committed layout,
                                // never a session draft.
                                source: Some(View::Committed),
                                appearance: None,
                                page_appearance: Patch::Absent,
                            })
                            .await;
                        (guard.load(Ordering::Acquire) == generation)
                            .then_some((page_id, spec, source, previewed, result))
                    }
                });
                // At most four page RPCs are live, and the whole refresh has
                // a two-second UI deadline instead of inheriting 256 × the
                // protocol's ten-second call timeout.
                let deadline = tokio::time::Instant::now() + CAROUSEL_RASTER_BATCH_DEADLINE;
                let mut replies = requests.buffer_unordered(4);
                let mut returned = Vec::new();
                loop {
                    match tokio::time::timeout_at(deadline, replies.next()).await {
                        Ok(Some(Some(reply))) => returned.push(reply),
                        Ok(Some(None)) => return None,
                        Ok(None) | Err(_) => break,
                    }
                }
                if generation_guard.load(Ordering::Acquire) != generation {
                    return None;
                }
                let mut failures = expected
                    .into_iter()
                    .map(|page| (page, CarouselRasterFailure::Timeout))
                    .collect::<BTreeMap<_, _>>();
                let mut pages = Vec::new();
                for (page_id, spec, source, previewed, result) in returned {
                    let page_id = page_id.as_str().to_owned();
                    failures.remove(&page_id);
                    match result {
                        Ok(preview) => pages.push((page_id, spec, preview, source, previewed)),
                        Err(_) => {
                            failures.insert(page_id, CarouselRasterFailure::RpcError);
                        }
                    }
                }
                tokio::task::spawn_blocking(move || {
                    let mut rasters = HashMap::new();
                    for (page_id, mut spec, preview, source, previewed) in pages {
                        if apply_page_preview(&mut spec, &preview, &previewed).is_none() {
                            failures.insert(page_id, CarouselRasterFailure::ComposeFailure);
                            continue;
                        }
                        #[cfg(test)]
                        compose_calls.fetch_add(1, Ordering::Relaxed);
                        let raster = if transition_page == page_id {
                            compose_page_with_base(&spec, skin.tokens(), scale)
                        } else {
                            compose_page(&spec, skin.tokens(), scale)
                        };
                        let Some(raster) = raster else {
                            failures.insert(page_id, CarouselRasterFailure::ComposeFailure);
                            continue;
                        };
                        rasters.insert(page_id, Arc::new(raster.with_source(source)));
                    }
                    let slot = compose_new_page_slot(face, &skin, scale).map(Arc::new);
                    Some(CarouselRasterBatch::All {
                        signature,
                        pages: Arc::new(rasters),
                        slot,
                        failures,
                    })
                })
                .await
                .ok()
                .flatten()
            },
            move |result| Message::CarouselRasters {
                generation,
                current: false,
                result,
            },
        );
        Task::batch([current_task, all_pages_task])
    }

    /// Builds the Touch Strip picker's previews while it is open, once per
    /// deck art (a closed picker never asks for them; deckd's theme digest
    /// reloads them).
    pub(in crate::screens::control_desk) fn refresh_touch_previews(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.touch_picker.is_none() {
            return Task::none();
        }
        let choice = shown_palette_choice(ctx.deck());
        let digest = ctx
            .deck()
            .model()
            .status
            .as_ref()
            .map(|status| status.parts().theme_digest.as_str())
            .unwrap_or_default();
        let token = format!("{choice:?}:{digest}");
        if self.touch_previews_token.as_deref() == Some(token.as_str()) {
            return Task::none();
        }
        self.touch_previews_token = Some(token.clone()); // clone: the completion proves it still owns this request.
        let source = std::sync::Arc::clone(&ctx.platform().deck_art); // clone: the blocking read owns a handle.
        let known = self.touch_previews_digest.clone(); // clone: the task compares against the held set.
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let art = match choice {
                        PaletteChoice::Themed => source.read(),
                        PaletteChoice::Neutral => crate::platform::deck_art::PreviewArt::of(
                            myxstream_artwork::DeckTheme::neutral_ref(),
                        ),
                    };
                    let key = preview_key(&art);
                    if known.as_deref() == Some(key.as_str()) {
                        return None;
                    }
                    Some((key, touch_previews(&art)))
                })
                .await
                .ok()
                .flatten()
            },
            move |result| Message::TouchPreviews { token, result },
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the projection keeps controller admission, search and row construction together"
    )]
    pub(in crate::screens::control_desk) fn rebuild_action_tree(&mut self, ctx: &mut RootCtx<'_>) {
        if (self.action_tab == ActionTab::Dials && !shown_deck_has_dials(ctx.deck()))
            || (self.action_tab == ActionTab::Infobar && !shown_deck_has_infobar(ctx.deck()))
        {
            self.action_tab = ActionTab::Keys;
        }
        let shown = ctx.deck().shown().cloned(); // clone: picker state owns the shown deck identity.
        if self.action_picker_device != shown {
            self.clear_action_picker();
            self.action_picker_device = shown;
        }
        let stage_parent = self.container_tray.as_ref().map(|stage| stage.parent);
        let stage_context = stage_parent.and_then(|parent| self.container_context(parent, ctx));
        let controller = stage_context.as_ref().map_or_else(
            || match self.action_tab {
                ActionTab::Keys | ActionTab::Closed => Controller::Keypad,
                ActionTab::Dials => Controller::Encoder,
                ActionTab::Infobar => Controller::Neo,
            },
            |stage| stage.declaration.controller,
        );
        let needle = self.action_search.trim().to_lowercase();
        let searching = !needle.is_empty();
        let mut rows = Vec::new();
        // In a stage, an action whose seeded Target has nothing to
        // offer is listed but unavailable, with its reason.
        let child_sources = stage_context
            .is_some()
            .then(|| crate::screens::control_editor::ChildSources::read(ctx));
        self.stage_unavailable.clear();
        if let Some(catalog) = ctx.deck().plugins().catalog.as_ref() {
            let fields = catalog.get();
            let builtin = fields.builtin.get();
            let group_key = format!("provider:{}", builtin.plugin.as_str());
            let mut categories = Vec::new();
            for category in builtin.categories.as_slice() {
                let actions: Vec<_> = builtin
                    .actions
                    .as_slice()
                    .iter()
                    .enumerate()
                    .filter(|(_, action)| {
                        stage_context.as_ref().map_or_else(
                            || action.visible && action.controllers.contains(controller),
                            |stage| {
                                child_admission(
                                    fields,
                                    &builtin.plugin,
                                    &action.uuid,
                                    &stage.declaration,
                                )
                                .is_some()
                            },
                        ) && (needle.is_empty()
                            || builtin.name.as_str().to_lowercase().contains(&needle)
                            || category.name.as_str().to_lowercase().contains(&needle)
                            || action.name.as_str().to_lowercase().contains(&needle)
                            || action
                                .aliases
                                .as_slice()
                                .iter()
                                .any(|alias| alias.as_str().to_lowercase().contains(&needle)))
                            && action.category == category.id
                    })
                    .collect();
                if !actions.is_empty() {
                    categories.push((category, actions));
                }
            }
            if !categories.is_empty() {
                let total = categories
                    .iter()
                    .map(|(_, actions)| actions.len())
                    .sum::<usize>();
                let group_open = branch_open(
                    self.action_branches.get(&group_key).copied(),
                    true,
                    searching,
                );
                rows.push(ActionRowVm {
                    kind: RowKind::Group,
                    key: group_key.clone(), // clone: child rows retain the provider parent key.
                    parent: String::new(),
                    label: builtin.name.as_str().to_owned(),
                    description: String::new(),
                    meta: total.to_string(),
                    glyph: "◆".to_owned(),
                    icon: None,
                    color: "accent".to_owned(),
                    open: group_open,
                    compatible: false,
                    choice: None,
                });
                if group_open {
                    for (category, actions) in categories {
                        let category_key = format!(
                            "category:{}:{}",
                            builtin.plugin.as_str(),
                            category.id.as_str()
                        );
                        let category_open = branch_open(
                            self.action_branches.get(&category_key).copied(),
                            true,
                            searching,
                        );
                        rows.push(ActionRowVm {
                            kind: RowKind::Category,
                            key: category_key.clone(), // clone: action rows retain the category parent key.
                            parent: group_key.clone(), // clone: the category row owns its parent key.
                            label: category.name.as_str().to_owned(),
                            description: String::new(),
                            meta: actions.len().to_string(),
                            glyph: String::new(),
                            icon: Some(category.icon.as_str().to_owned()),
                            color: category_role(category.role).to_owned(),
                            open: category_open,
                            compatible: false,
                            choice: None,
                        });
                        if category_open {
                            for (index, action) in actions {
                                let key = format!(
                                    "action:{}:{}",
                                    builtin.plugin.as_str(),
                                    action.uuid.as_str()
                                );
                                let unavailable = child_sources
                                    .as_ref()
                                    .and_then(|sources| sources.unavailable(action, controller));
                                let meta = if unavailable.is_some() {
                                    "unavailable".to_owned()
                                } else {
                                    String::new()
                                };
                                if let Some(reason) = unavailable {
                                    // clone: the reason map and the row each own the key.
                                    self.stage_unavailable.insert(key.clone(), reason);
                                }
                                rows.push(ActionRowVm {
                                    kind: RowKind::Action,
                                    key,
                                    parent: category_key.clone(), // clone: the action row owns its parent key.
                                    label: action.name.as_str().to_owned(),
                                    description: action.description.as_str().to_owned(),
                                    meta,
                                    glyph: String::new(),
                                    icon: Some(action.icon.as_str().to_owned()),
                                    color: "textBody".to_owned(),
                                    open: false,
                                    compatible: true,
                                    choice: Some(ActionChoice::Builtin(index)),
                                });
                            }
                        }
                    }
                }
            }

            for (provider_index, provider) in fields.plugins.as_slice().iter().enumerate() {
                let provider = provider.get();
                let actions: Vec<_> = provider
                    .actions
                    .as_slice()
                    .iter()
                    .enumerate()
                    .filter(|(_, action)| {
                        stage_context.as_ref().map_or_else(
                            || action.controllers.contains(controller),
                            |stage| {
                                child_admission(
                                    fields,
                                    &provider.plugin,
                                    &action.uuid,
                                    &stage.declaration,
                                )
                                .is_some()
                            },
                        ) && (needle.is_empty()
                            || provider.name.as_str().to_lowercase().contains(&needle)
                            || provider.category.as_str().to_lowercase().contains(&needle)
                            || action.name.as_str().to_lowercase().contains(&needle))
                    })
                    .collect();
                if actions.is_empty() {
                    continue;
                }
                let group_key = format!("provider:{}", provider.plugin.as_str());
                let group_open = branch_open(
                    self.action_branches.get(&group_key).copied(),
                    false,
                    searching,
                );
                rows.push(ActionRowVm {
                    kind: RowKind::Group,
                    key: group_key.clone(), // clone: child rows retain the provider parent key.
                    parent: String::new(),
                    label: provider.name.as_str().to_owned(),
                    description: String::new(),
                    meta: actions.len().to_string(),
                    glyph: "◆".to_owned(),
                    icon: None,
                    color: "accent".to_owned(),
                    open: group_open,
                    compatible: false,
                    choice: None,
                });
                if !group_open {
                    continue;
                }
                for (action_index, action) in actions {
                    rows.push(ActionRowVm {
                        kind: RowKind::Action,
                        key: format!(
                            "action:{}:{}",
                            provider.plugin.as_str(),
                            action.uuid.as_str()
                        ),
                        parent: group_key.clone(), // clone: the action row owns its parent key.
                        label: action.name.as_str().to_owned(),
                        description: action
                            .tooltip
                            .as_ref()
                            .map_or_else(String::new, |tooltip| tooltip.as_str().to_owned()),
                        meta: stage_context.as_ref().map_or_else(String::new, |_| {
                            format!("{} · plugin", provider.name.as_str())
                        }),
                        glyph: String::new(),
                        icon: Some("app".to_owned()),
                        color: "textBody".to_owned(),
                        open: false,
                        compatible: true,
                        choice: Some(ActionChoice::Plugin {
                            provider: provider_index,
                            action: action_index,
                        }),
                    });
                }
            }
        }
        self.action_focus = self.action_focus.filter(|index| *index < rows.len());
        self.action_tree = action_tree_projection(ActionTreeVm { rows });
    }
}
