//! Refresh and carry the desk's live faces and carousel rasters.

use super::super::{
    Arc, BTreeMap, BTreeSet, CarouselCurrentRasterPending, CarouselRasterBatch,
    CarouselRasterSignature, ControlDesk, ControlTimer, Dialog, DrawnSlots, FaceSlot, FrameSource,
    Message, Ordering, PaletteChoice, RasterSource, Revision, RootCtx, SetupFlow, SlotKey,
    SlotKind, Task, WorkbenchFront, carousel_face_spec, carousel_palette_identity,
    compose_page_with_base, decode_faces, device_face_colors, faces, frames_signature,
    page_position, table_context,
};

impl ControlDesk {
    /// Why a model change ends the visible drag, if it does.
    pub(in crate::screens::control_desk) fn drag_scope_reason(
        &mut self,
        device_changed: bool,
        scope_changed: bool,
        page_changed: bool,
        revision: Revision,
        profile_revision: Revision,
        current: &str,
    ) -> Option<myxstream_widgets::drag::CancelReason> {
        use myxstream_widgets::drag::CancelReason;
        let (drag_revision, drag_profile_revision, absorbed, drag_page) =
            match (&mut self.control_drag, &mut self.action_drag) {
                (Some(drag), _) => (
                    &mut drag.revision,
                    &mut drag.profile_revision,
                    &mut drag.absorbed_revision,
                    drag.page.as_str(),
                ),
                (None, Some(drag)) => (
                    &mut drag.revision,
                    &mut drag.profile_revision,
                    &mut drag.absorbed_revision,
                    drag.page.as_str(),
                ),
                (None, None) => return None,
            };
        if device_changed {
            return Some(CancelReason::DeviceChanged);
        }
        if scope_changed {
            return Some(CancelReason::ProfileChanged);
        }
        if page_changed && drag_page != current {
            return Some(CancelReason::PageChanged);
        }
        if revision != *drag_revision || profile_revision != *drag_profile_revision {
            // Metadata-only catalogue movement leaves
            // this stable-id drag intact and advances its write baseline.
            if profile_revision == *drag_profile_revision {
                *drag_revision = revision;
                *absorbed = false;
                return None;
            }
            // The hold's own navigation reply becomes the new baseline, once.
            if *absorbed && drag_page == current {
                *drag_revision = revision;
                *drag_profile_revision = profile_revision;
                *absorbed = false;
                return None;
            }
            return Some(CancelReason::LayoutChanged);
        }
        None
    }

    /// Clears a progress notice that starts with `prefix`.
    pub(in crate::screens::control_desk) fn clear_progress_notice(&mut self, prefix: &str) {
        if self.operation_notice.starts_with(prefix) && self.operation_notice.ends_with('…') {
            self.operation_notice.clear();
            self.notice_until = None;
        }
    }

    pub(in crate::screens::control_desk) fn reset_cold_page_arrival(
        &mut self,
        source: Option<FrameSource>,
    ) -> bool {
        if !self.cold_page_handoff_pending || source != Some(FrameSource::Page) {
            return false;
        }
        self.cold_page_handoff_pending = false;
        self.faces.reset_arrival()
    }

    /// Decodes the device's live faces (`deck.device.getFrames` /
    /// `deck.device.frames`) off the UI thread, through the
    /// artwork-verified PNG path, only when the frames change.
    pub(in crate::screens::control_desk) fn rebuild_faces(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.dialog() != Some(Dialog::PageBackground) {
            self.preview_faces = None;
        }
        let link = ctx.deck();
        let setup_device = match &self.setup {
            SetupFlow::Progress(progress) | SetupFlow::Error(progress) => {
                Some(progress.device.clone()) // clone: the decode task owns its setup target.
            }
            SetupFlow::Ready { device, .. } => Some(device.clone()), // clone: as above for ready.
            _ => None,
        };
        let Some(device_id) = setup_device.or_else(|| link.shown().cloned()) else {
            return Task::none();
        };
        // clone: the face cache retains the selected device beside the link model.
        if self.faces.begin(device_id.clone()) {
            self.preview_faces = None;
        }
        let model = link.model();
        let live = model.faces.get(&device_id);
        // Only the live page's composition reaches the
        // canvas. A screensaver, brand wall, set-up preview or empty table
        // leaves the held tables, their images and the latch untouched, so
        // the canvas keeps the last page faces through it.
        // Arrival is still evaluated: a deck that draws nothing (the Pedal,
        // whose tables are `none`) is face-ready without any table.
        if live.is_some_and(|faces| faces.source != FrameSource::Page) {
            self.cold_page_handoff_pending |= !self.faces.held(self.settled_page());
            self.update_face_readiness(false, ctx);
            return Task::none();
        }
        let signature = frames_signature(&device_id, live);
        if !self.faces.signature_changed(&signature) {
            return Task::none();
        }
        let reapply = self.faces.take_reapply();
        self.faces
            .trigger_scope(faces::TriggerScope::of(link, live));
        let table = table_context(self.now, model, &device_id, live);
        let page = live
            .and_then(|faces| faces.page_id.as_ref())
            .map(|page| page.as_str().to_owned());
        let cancel_cold_face_timer = self.reset_cold_page_arrival(live.map(|faces| faces.source));
        let mut current = BTreeSet::new();
        let mut slots = BTreeMap::new();
        let mut pngs = Vec::new();
        if let Some(faces) = live {
            for slot in &faces.slots {
                let kind = match slot.parts().kind {
                    SlotKind::Key => "key",
                    SlotKind::Dial => "dial",
                    SlotKind::Infobar => "infobar",
                };
                let slot_key = format!("{kind}:{}", slot.parts().index.get());
                slots.insert(
                    // clone: the decode job also owns the textual slot key.
                    slot_key.clone(),
                    FaceSlot {
                        // clone: the held table owns identities apart from the live model.
                        control_id: slot.parts().control_id.clone(),
                        // clone: the held table owns digests apart from the live model.
                        fingerprint: slot.parts().fingerprint.clone(),
                        previous_fingerprint: None,
                        carry_expired: false,
                        touch_points: slot.parts().touch_points,
                        trigger_feedback: slot.parts().trigger_feedback,
                    },
                );
                let Some(fingerprint) = slot.parts().fingerprint.as_ref() else {
                    continue;
                };
                // clone: eviction retains the current digest set through decoding.
                if current.insert(fingerprint.clone())
                    && !self.faces.contains_image(fingerprint)
                    && !self.faces.decode_failed(fingerprint)
                    && let Some(image) = faces.image(slot)
                {
                    pngs.push((
                        fingerprint.clone(), // clone: the decode job owns the digest after the link model changes.
                        image.clone(), // clone: the blocking decoder owns one PNG per missing digest.
                        slot_key,
                        // clone: each decode failure record owns its device identity.
                        device_id.clone(),
                    ));
                }
            }
        }
        let changed = self
            .faces
            // clone: the cache owns the page identity after the borrowed live frame expires.
            .apply_table(&signature, &current, slots, page.clone(), table);
        let incremental = self.faces.incremental();
        if cancel_cold_face_timer {
            ctx.cancel_control(ControlTimer::FaceReady);
        }
        self.update_face_readiness(true, ctx);
        if pngs.is_empty() {
            return self.refresh_for_table(page.as_deref(), changed, reapply, incremental, ctx);
        }
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || decode_faces(pngs))
                    .await
                    .unwrap_or_default()
            },
            move |(decoded, failed)| Message::DecodedFaces {
                signature,
                current,
                incremental,
                decoded,
                failed,
            },
        )
    }

    /// Arms the one wake-up at which carried images expire.
    pub(in crate::screens::control_desk) fn arm_carry_expiry(&self, ctx: &mut RootCtx<'_>) {
        if let Some(at) = self.faces.next_carry_deadline() {
            ctx.schedule_control(at, ControlTimer::CarryExpiry);
        }
    }

    /// The carried images reached their expiry bound: their slots draw the
    /// honest text fallback, and the current page's raster follows.
    pub(in crate::screens::control_desk) fn expire_carried_faces(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let expired = self.faces.expire_carries(self.now);
        self.arm_carry_expiry(ctx);
        match self.faces.current_page().map(str::to_owned) {
            Some(page) if expired.contains(&page) => {
                self.refresh_current_carousel_raster(&page, ctx)
            }
            _ => Task::none(),
        }
    }

    /// The current-page raster after a table whose images are all decoded.
    pub(in crate::screens::control_desk) fn refresh_for_table(
        &mut self,
        page: Option<&str>,
        changed: bool,
        reapply: bool,
        incremental: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        // A scope change has already invalidated the whole raster set; its
        // rebuild consumes this table, so a current-only composition here
        // would be redundant.
        let Some(page) = page.filter(|_| !reapply) else {
            return Task::none();
        };
        // A table that changes no control and no rendered
        // image (the deck's transitional table, its trailing twin) keeps the
        // page's live raster, so a plane in flight is not re-warped.
        let held_live = self
            .carousel_rasters
            .get(page)
            .is_some_and(|raster| matches!(raster.source(), RasterSource::Live { .. }));
        if incremental && held_live {
            // A lazy slot update only marks the page. It recomposes now only
            // when that page is the settled one and its front reads the page
            // plane; any other page refreshes when it is next shown.
            self.dirty_carousel_rasters.insert(page.to_owned());
            let compose_pending = self
                .carousel_current_raster_pending
                .as_ref()
                .is_some_and(|pending| pending.page == page);
            if compose_pending || page != self.settled_page() || self.shown_front_is_live(ctx) {
                return Task::none();
            }
        } else if !changed && held_live {
            return Task::none();
        }
        self.refresh_current_carousel_raster(page, ctx)
    }

    pub(in crate::screens::control_desk) fn shown_front_is_live(
        &self,
        ctx: &mut RootCtx<'_>,
    ) -> bool {
        let settled = self.settled_page();
        let settled_latched = {
            let link = ctx.deck();
            link.shown()
                .and_then(|shown| link.model().device(shown))
                .map(|device| DrawnSlots::from_capabilities(device.parts().capabilities))
                .is_some_and(|drawn| self.faces.status(settled, drawn).latched)
        };
        if !settled_latched {
            return false;
        }
        matches!(self.selected_front(ctx.deck()), WorkbenchFront::Live)
    }

    /// Refreshes a lazy slot update whenever the front stops drawing live
    /// faces and reads the page plane: a theme hold, cold presentation or
    /// incomplete face table. A pending compose owns that plane; its
    /// completion observes the retained dirty mark and starts the successor.
    pub(in crate::screens::control_desk) fn refresh_dirty_front_raster(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let page = self.settled_page().to_owned();
        if !self.dirty_carousel_rasters.contains(&page) {
            return Task::none();
        }
        let compose_pending = self
            .carousel_current_raster_pending
            .as_ref()
            .is_some_and(|pending| pending.page == page);
        if !compose_pending && !self.shown_front_is_live(ctx) {
            self.refresh_current_carousel_raster(&page, ctx)
        } else {
            Task::none()
        }
    }

    /// Rebuilds only the live page from digest-keyed device frames. The page
    /// id travels with those frames, so a late decode can never repaint a
    /// different page. Preview-overlay faces are deliberately excluded so a
    /// Page Background draft can never be baked into the page-owned raster.
    #[expect(
        clippy::too_many_lines,
        reason = "one guarded task snapshots the page, live faces and skin before composing off-thread"
    )]
    pub(in crate::screens::control_desk) fn refresh_current_carousel_raster(
        &mut self,
        page: &str,
        ctx: &RootCtx<'_>,
    ) -> Task<Message> {
        let window_size = ctx.window_size();
        let app_layout = ctx.layout();
        let compact = Self::workbench_compact(window_size);
        let Some((device, profile, pages, face, look, mut spec)) = (|| {
            let link = ctx.deck_ref();
            let device = link.shown()?.clone(); // clone: the blocking compositor owns the selected device id.
            let device_state = link
                .model()
                .devices
                .iter()
                .find(|candidate| candidate.parts().device_id == device)?;
            let look = carousel_palette_identity(link.model().status.as_ref());
            let device_faces =
                device_face_colors(device_state, link.model().status.as_ref(), ctx.skin());
            let view = link.model().authoring.get(&device)?;
            let collection = view.collection.as_ref()?;
            let profile_id = collection
                .parts()
                .selected_profile_id
                .as_ref()
                .or_else(|| collection.parts().profile_order.as_slice().first())?;
            let profile = view.profile(profile_id)?;
            let profile_parts = profile.parts();
            let layout = &profile_parts.layout;
            let pages = layout.parts().pages.as_slice().to_vec();
            let page = layout
                .parts()
                .pages
                .as_slice()
                .iter()
                .find(|candidate| candidate.id.as_str() == page)?;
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
                profile_parts.id.clone(), // clone: the raster signature owns the profile identity.
                pages,
                face,
                look,
                carousel_face_spec(
                    page,
                    page_position(layout.parts().pages.as_slice(), page),
                    columns,
                    face,
                    kind,
                    virtual_device,
                    device_faces,
                ),
            ))
        })() else {
            return Task::none();
        };
        for (index, key) in spec.keys.iter_mut().enumerate() {
            key.face = self
                .live_face_for_slot_on_page(SlotKey::Key(index), page)
                .cloned();
        }
        if let Some(strip) = &mut spec.strip {
            for (index, zone) in strip.zones.iter_mut().enumerate() {
                zone.face = self
                    .live_face_for_slot_on_page(SlotKey::Dial(index), page)
                    .cloned();
            }
        }
        if let Some(bar) = &mut spec.info_bar {
            self.fill_live_info_bar(bar, page);
        }
        let scale = ctx.scale_factor();
        let table_theme = (look.palette == PaletteChoice::Themed)
            .then(|| {
                ctx.deck_ref()
                    .model()
                    .faces
                    .get(&device)
                    // clone: the composition signature owns the exact table identity.
                    .map(|faces| faces.theme_digest.clone())
                    // Before the first table, compose for the palette that
                    // deckd is expected to stamp. The arriving table then
                    // changes the signature only when its exact composition
                    // identity differs.
                    // clone: the cold signature owns the expected status identity.
                    .or_else(|| look.theme.clone())
            })
            .flatten();
        let signature = CarouselRasterSignature {
            device,
            profile,
            pages,
            compact,
            scale_bits: scale.to_bits(),
            face_width_bits: face.width.to_bits(),
            face_height_bits: face.height.to_bits(),
            palette: look.palette,
            theme: look.theme,
            table_theme,
            tokens: Arc::clone(ctx.skin().shared_tokens()), // clone: the task retains the skin generation.
        };
        let generation = self
            .carousel_counters
            .current_raster_generation
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        let guard = Arc::clone(&self.carousel_counters.current_raster_generation); // clone: the blocking task checks supersession.
        #[cfg(test)]
        let compose_calls = Arc::clone(&self.carousel_counters.compose_calls); // clone: the isolated test counter follows this desk.
        #[cfg(test)]
        let compose_failure = Arc::clone(&self.carousel_counters.compose_failure); // clone: the test seam follows this composition.
        let tokens = Arc::clone(ctx.skin().shared_tokens()); // clone: composition owns immutable skin tokens.
        let unresolved = self.faces.awaiting_fallbacks(&spec, page);
        #[cfg(test)]
        let unresolved = if self
            .carousel_counters
            .compose_regression
            .load(Ordering::Acquire)
        {
            unresolved.saturating_add(1)
        } else {
            unresolved
        };
        let table_generation = self.faces.table_generation(page);
        let controls = self.faces.control_signature(page);
        let source = RasterSource::Live {
            table: self.faces.signature().to_owned(),
            generation: table_generation.unwrap_or_default(),
            unresolved,
            controls,
        };
        let page = page.to_owned();
        self.carousel_current_raster_pending = Some(CarouselCurrentRasterPending {
            page: page.clone(), // clone: the task and its pending guard both own the page identity.
            signature: signature.clone(), // clone: the task and its pending guard both own the render inputs.
            table_generation,
            controls,
        });
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    if guard.load(Ordering::Acquire) != generation {
                        return None;
                    }
                    #[cfg(test)]
                    compose_calls.fetch_add(1, Ordering::Relaxed);
                    #[cfg(test)]
                    if compose_failure.load(Ordering::Acquire) {
                        return None;
                    }
                    let raster = compose_page_with_base(&spec, &tokens, scale)?.with_source(source);
                    (guard.load(Ordering::Acquire) == generation).then_some(
                        CarouselRasterBatch::Current {
                            signature,
                            page,
                            raster: Arc::new(raster),
                        },
                    )
                })
                .await
                .ok()
                .flatten()
            },
            move |result| Message::CarouselRasters {
                generation,
                current: true,
                result,
            },
        )
    }
}
