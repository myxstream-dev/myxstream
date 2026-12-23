//! Live rendering responsibilities.
//!
//! `slot_composition` covers live slot raster composition and isolated rendering failures.

mod slot_composition;

#[cfg(test)]
pub(crate) use slot_composition::diagnostic_slot_face;
pub(super) use slot_composition::{
    compose_live_rasters, dial_over_strip, empty_dial_container, isolate_slot_face,
    mark_empty_dial_container, presentation_yields_ground,
};

use myxstream_core::values::FaceBackground;

use super::authoring_rendering::preview_attention;
use super::composition_rendering::{colour, effective_dial_background};
use super::plugin_rendering::PluginStrip;
#[cfg(test)]
use super::*;
use super::{
    ActionAvailability, ActionContract, Arc, ArtworkPalette, ArtworkRole, BTreeMap, BTreeSet,
    BoundedVec, ComposeInput, CompositionTheme, Count, DeckArt, DeckError, DeviceDescriptor,
    DialCompositionCounts, Digest, Duration, FitMode, FrameSource, InfobarPalette, KeyComposition,
    KeyPalette, LiveAudio, LiveDial, LiveFrameScheduler, LiveSlot, LiveSlotParts, LiveSlots,
    LiveTouchPoints, LruCache, ModelClass, Mutex, NativePresentation, NonZeroUsize,
    PageBackgroundFrame, PageSurface, PluginPresentation, PoisonError, PresentDisposition,
    PresentationGeometry, Raster, RenderFailure, RenderScheduler, RenderSlot, Renderer,
    RuntimeClock, SLOT_FAILURE_WARNING_LIMIT, SLOT_FAILURE_WARNINGS, ScrollKey, SendLevel,
    SharedRaster, SlotFailureCause, SlotFailureWarning, SlotImage, SlotImageResolver, SlotKind,
    SlotStatus, Snapshot, StateIndex, Timestamp, TriggerDescriptions, WriteClass, by_vid_pid,
    clock_presentation_at, compose_brand_rasters, compose_key_composition,
    compose_native_surfaces_at, compose_plugin_feedback, compose_presented_over,
    compose_screensaver_rasters, compose_setup_window_rasters, composed_clock_redraw_delay,
    composed_interval, composite_page_face, descriptor_for_class, fingerprint,
    moving_trigger_feedback, offline_authoring_presentation, offline_infobar_slot,
    page_strip_from_slots, plugin_triggers, presentation_time_at, profile_pages, pulse_channel,
    render_page_backgrounds, render_state, screensaver_keeps_page_strip,
    screensaver_refresh_interval_at, selected_presentation_state, stored, strip_ground, style,
    touch_brightness,
};

impl RenderScheduler {
    /// One live pass. Its dial segments go to the writer queue in `write`'s
    /// class (a pass the level gate started is [`WriteClass::Level`]); every
    /// other write of the pass is interactive.
    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "composition joins immutable catalog, provider, hardware, display and clock inputs"
    )]
    pub(crate) async fn compose_live_page_with_theme(
        &self,
        frames: &LiveFrameScheduler,
        snapshot: Arc<Snapshot>,
        device_id: myxstream_core::values::Id,
        info: myxstream_deck_hid::DeckInfo,
        geometry: Option<PresentationGeometry>,
        presentations: BTreeMap<String, Arc<NativePresentation>>,
        plugin_presentations: BTreeMap<String, Arc<PluginPresentation>>,
        awaiting_presentations: BTreeSet<String>,
        selection: Option<(myxstream_core::values::Id, myxstream_core::values::Id)>,
        display: crate::device_runtime::DisplayMode,
        setup_window: bool,
        clock: Arc<dyn RuntimeClock>,
        composition_theme: CompositionTheme,
        write: WriteClass,
        scroll_phases: BTreeMap<(SlotKind, u8), ScrollPhase>,
        client_frames_active: bool,
        publish_page: bool,
    ) -> Result<LivePageComposition, DeckError> {
        let renderer = Arc::clone(&self.renderer); // clone: the blocking composition shares the renderer caches.
        let images = Arc::clone(&self.images); // clone: the blocking composition shares the admitted asset resolver.
        let action_availability = Arc::clone(&self.action_availability); // clone: the blocking composition shares the live package snapshot.
        let brand = self.brand.clone(); // clone: the blocking presentation owns canonical brand art.
        let theme_digest = composition_theme.digest;
        let theme = composition_theme.theme;
        let palette = theme.keys;
        let art_palette = theme.art_palette;
        let art = theme.art;
        let class = info.class;
        // An empty live page has one dial slot per physical dial; virtual
        // decks have none (the set-up window keeps that table shape).
        let dial_count = if geometry.is_none() {
            class.dial_count()
        } else {
            0
        };
        let descriptor = if geometry.is_none() {
            Some(by_vid_pid(info.vendor_id, info.product_id).ok_or(DeckError::Unsupported)?)
        } else {
            None
        };
        let geometry = geometry.map_or_else(
            || {
                descriptor
                    .ok_or(DeckError::Unsupported)
                    .and_then(presentation_geometry)
            },
            Ok,
        )?;
        #[cfg(test)]
        // clone: the blocking test probe shares its counter with the scheduler.
        let live_compositions = Arc::clone(&self.live_compositions);
        #[cfg(test)]
        // clone: the blocking test probe shares per-dial counts with the scheduler.
        let dial_compositions = Some(Arc::clone(&self.dial_compositions));
        #[cfg(not(test))]
        let dial_compositions: Option<Arc<DialCompositionCounts>> = None;
        // Clock deadlines are measured against the wall time at this pass's
        // start, not after blocking composition work.
        let wall_now = clock.now();
        let screensaver_interval = (display == crate::device_runtime::DisplayMode::Screensaver)
            .then(|| screensaver_refresh_interval_at(&snapshot, &device_id, &wall_now))
            .flatten();
        let page_only = display != crate::device_runtime::DisplayMode::Awake
            && selection.is_some()
            && publish_page;
        let write_to_device = display != crate::device_runtime::DisplayMode::Sleeping;
        let screensaver_page_strip = display == crate::device_runtime::DisplayMode::Screensaver
            && screensaver_keeps_page_strip(&snapshot, &device_id)
            && class.touchscreen().is_some();
        // Unbounded: the job sends at most one message per composed slot.
        let (hashed_tx, mut hashed) = tokio::sync::mpsc::unbounded_channel();
        let job = tokio::task::spawn_blocking(move || {
            // A screensaving deck has two consumers: the presentation stays
            // on hardware while IPC retains the real page. Compose
            // the page once, also reusing it for policies whose strip keeps
            // the page.
            let client_page = if display == crate::device_runtime::DisplayMode::Screensaver
                && selection.is_some()
                && (publish_page || screensaver_page_strip)
            {
                #[cfg(test)]
                live_compositions.fetch_add(1, Ordering::SeqCst);
                match compose_live_rasters(
                    renderer.as_ref(),
                    &palette,
                    &art_palette,
                    art,
                    images.as_ref(),
                    &snapshot,
                    &device_id,
                    geometry,
                    &presentations,
                    &plugin_presentations,
                    &awaiting_presentations,
                    selection.as_ref(),
                    clock.as_ref(),
                    &wall_now,
                    false,
                    true,
                    &scroll_phases,
                    dial_compositions.as_deref(),
                    action_availability.as_ref(),
                ) {
                    Ok(page) => Some(page),
                    Err(error) => {
                        tracing::warn!(?error, "screensaver page strip composition failed");
                        None
                    }
                }
            } else {
                None
            };
            // `source`: each retained table names what it shows.
            let (source, composed) = if display == crate::device_runtime::DisplayMode::Screensaver {
                let page_strip = if screensaver_page_strip {
                    client_page
                        .as_ref()
                        .and_then(|slots| page_strip_from_slots(class, &palette, slots).ok())
                        .flatten()
                } else {
                    None
                };
                (
                    FrameSource::Screensaver,
                    compose_screensaver_rasters(
                        &art_palette,
                        art.wordmark,
                        images.as_ref(),
                        brand.as_deref(),
                        page_strip.as_ref(),
                        &snapshot,
                        &device_id,
                        geometry,
                        clock.as_ref(),
                        &wall_now,
                    ),
                )
            } else if selection.is_some() && publish_page {
                #[cfg(test)]
                live_compositions.fetch_add(1, Ordering::SeqCst);
                (
                    FrameSource::Page,
                    compose_live_rasters(
                        renderer.as_ref(),
                        &palette,
                        &art_palette,
                        art,
                        images.as_ref(),
                        &snapshot,
                        &device_id,
                        geometry,
                        &presentations,
                        &plugin_presentations,
                        &awaiting_presentations,
                        selection.as_ref(),
                        clock.as_ref(),
                        &wall_now,
                        false,
                        true,
                        &scroll_phases,
                        dial_compositions.as_deref(),
                        action_availability.as_ref(),
                    ),
                )
            } else if setup_window {
                // The set-up window's blank keys are not a page composition.
                (
                    FrameSource::None,
                    compose_setup_window_rasters(&palette, geometry, dial_count),
                )
            } else {
                (
                    FrameSource::Brand,
                    compose_brand_rasters(&art_palette, art.wordmark, brand.as_deref(), geometry),
                )
            };
            let composed = composed?;
            let device_shortest_interval = composed_interval(&composed);
            let device_clock_delay = composed_clock_redraw_delay(&composed, &wall_now);
            let client_shortest_interval = client_page
                .as_ref()
                .and_then(|page| composed_interval(page));
            let client_clock_delay = client_page
                .as_ref()
                .and_then(|page| composed_clock_redraw_delay(page, &wall_now));
            let native = descriptor.map_or_else(
                || {
                    Ok(NativeSurfaces {
                        window: None,
                        colours: Vec::new(),
                        aligned_delay: None,
                        live: None,
                    })
                },
                |descriptor| {
                    compose_native_surfaces_at(
                        renderer.as_ref(),
                        &palette,
                        &art_palette,
                        images.as_ref(),
                        &snapshot,
                        &device_id,
                        descriptor,
                        selection.as_ref(),
                        if display == crate::device_runtime::DisplayMode::Sleeping {
                            crate::device_runtime::DisplayMode::Awake
                        } else {
                            display
                        },
                        &presentations,
                        &awaiting_presentations,
                        clock.as_ref(),
                        &wall_now,
                    )
                },
            )?;
            let client_native = if client_page.is_some() {
                descriptor
                    .map(|descriptor| {
                        compose_native_surfaces_at(
                            renderer.as_ref(),
                            &palette,
                            &art_palette,
                            images.as_ref(),
                            &snapshot,
                            &device_id,
                            descriptor,
                            selection.as_ref(),
                            crate::device_runtime::DisplayMode::Awake,
                            &presentations,
                            &awaiting_presentations,
                            clock.as_ref(),
                            &wall_now,
                        )
                    })
                    .transpose()?
            } else {
                None
            };
            // Fingerprint each raster this pass writes here, off the async
            // workers, and hand it over at once so its write
            // overlaps the next slot's hash. Every fallible step is above, so
            // a failed pass writes nothing; an awaiting slot is never written.
            for mut slot in composed {
                let frame = if slot.suppress_write {
                    None
                } else {
                    slot.raster.take().map(SharedRaster::new)
                };
                let publication = slot.publication_raster.take().map(SharedRaster::new);
                if hashed_tx
                    .send((
                        slot,
                        frame,
                        publication,
                        display == crate::device_runtime::DisplayMode::Sleeping,
                    ))
                    .is_err()
                {
                    break;
                }
            }
            let client_page_ready = client_page.is_some();
            if let Some(client_page) = client_page {
                for mut slot in client_page {
                    let frame = if slot.suppress_write {
                        None
                    } else {
                        slot.raster.take().map(SharedRaster::new)
                    };
                    let publication = slot.publication_raster.take().map(SharedRaster::new);
                    if hashed_tx.send((slot, frame, publication, true)).is_err() {
                        break;
                    }
                }
            }
            drop(hashed_tx);
            let (
                window,
                colours,
                infobar_delay,
                infobar,
                client_window,
                client_infobar_delay,
                client_infobar,
            ) = if write_to_device {
                let (client_window, client_infobar_delay, client_infobar) =
                    client_native.map_or((None, None, None), |native| {
                        (
                            native.window.map(SharedRaster::new),
                            native.aligned_delay,
                            native.live,
                        )
                    });
                (
                    native.window.map(SharedRaster::new),
                    native.colours,
                    native.aligned_delay,
                    native.live,
                    client_window,
                    client_infobar_delay,
                    client_infobar,
                )
            } else {
                (
                    None,
                    Vec::new(),
                    None,
                    None,
                    native.window.map(SharedRaster::new),
                    native.aligned_delay,
                    native.live,
                )
            };
            Ok::<_, DeckError>((
                if page_only && client_page_ready {
                    FrameSource::Page
                } else {
                    source
                },
                if page_only && client_frames_active {
                    [client_shortest_interval, device_shortest_interval]
                        .into_iter()
                        .flatten()
                        .min()
                } else if page_only {
                    None
                } else {
                    device_shortest_interval
                },
                if page_only && client_frames_active {
                    [client_clock_delay, client_infobar_delay, device_clock_delay]
                        .into_iter()
                        .flatten()
                        .min()
                } else if page_only {
                    None
                } else {
                    device_clock_delay
                },
                wall_now,
                window,
                colours,
                infobar_delay,
                infobar,
                client_window,
                client_infobar,
            ))
        });
        // The model's keys plus dials: exactly what a live page or the set-up
        // window composes, and an upper bound for the brand and screensaver
        // walls, which give a dial without a display no segment.
        let mut slots = Vec::with_capacity(
            usize::from(geometry.key_columns)
                .saturating_mul(usize::from(geometry.key_rows))
                .saturating_add(usize::from(
                    geometry.dial_segments.max(u16::from(dial_count)),
                )),
        );
        let mut rasters = Vec::new();
        let mut client_slots = Vec::with_capacity(slots.capacity());
        let mut client_rasters = Vec::new();
        let mut admission_pending = false;
        let mut scrolling_segments = Vec::new();
        let written = async {
            while let Some((composed, frame, publication, client_only)) = hashed.recv().await {
                if composed.suppress_write {
                    if composed.kind == SlotKind::Dial {
                        tracing::debug!(
                            target: "myxstream_deckd",
                            serial = %info.serial,
                            dial_index = composed.index,
                            context = composed.control_id.as_ref().map_or("", |id| id.as_str()),
                            "dial write awaiting first face"
                        );
                    }
                    if client_only {
                        client_slots.push(live_slot(composed, None)?);
                    } else {
                        slots.push(live_slot(composed, None)?);
                    }
                    continue;
                }
                if client_only {
                    let published = publication.or(frame);
                    let fingerprint = published
                        .map(|frame| {
                            let digest =
                                Digest::new(frame.fingerprint().to_hex()).map_err(|_| {
                                    DeckError::Render(RenderFailure::InvalidFingerprint)
                                })?;
                            client_rasters.push((
                                composed.kind,
                                composed.index,
                                digest.clone(), // clone: retained pixels and the slot table share the identity.
                                frame.into_raster(),
                            ));
                            Ok::<_, DeckError>(digest)
                        })
                        .transpose()?;
                    if let Some(scroll_key) = composed.scroll_key {
                        scrolling_segments.push((composed.kind, composed.index, scroll_key));
                    }
                    client_slots.push(live_slot(composed, fingerprint)?);
                    continue;
                }
                let presented = match composed.kind {
                    SlotKind::Key => {
                        frames
                            .present_key_shared(
                                info.serial.clone(), // clone: each queued slot write owns the device serial.
                                info.class,
                                composed.index,
                                frame,
                                None,
                                None,
                            )
                            .await?
                    }
                    SlotKind::Dial => {
                        let Some(frame) = frame else {
                            slots.push(live_slot(composed, None)?);
                            continue;
                        };
                        frames
                            .present_dial_shared(
                                info.serial.clone(), // clone: each queued slot write owns the device serial.
                                info.class,
                                composed.index,
                                frame,
                                composed
                                    .control_id
                                    .as_ref()
                                    .map(myxstream_core::values::Id::as_str),
                                None,
                                None,
                                write,
                            )
                            .await?
                    }
                    // The Infobar face reaches the window through the
                    // native-surface path, never a slot write.
                    SlotKind::Infobar => {
                        slots.push(live_slot(composed, None)?);
                        continue;
                    }
                };
                // GUI subscribers and getFrames follow the exact completed
                // marquee or level raster sent to the device.
                let published = publication.or(presented.raster);
                let fingerprint = published
                    .map(|frame| {
                        let digest = Digest::new(frame.fingerprint().to_hex())
                            .map_err(|_| DeckError::Render(RenderFailure::InvalidFingerprint))?;
                        rasters.push((
                            composed.kind,
                            composed.index,
                            digest.clone(), // clone: the raster cache and LiveSlot share the checked fingerprint.
                            frame.into_raster(),
                        ));
                        Ok::<_, DeckError>(digest)
                    })
                    .transpose()?;
                if let Some(scroll_key) = composed.scroll_key {
                    scrolling_segments.push((composed.kind, composed.index, scroll_key));
                }
                admission_pending |= presented.disposition == PresentDisposition::Pending;
                slots.push(live_slot(composed, fingerprint)?);
                // Every device write of the pass is a suspension point, so a
                // stop request (`RenderWorker::stop`, identify flash start)
                // lands between two writes, never later. Without it the pass
                // suspends only where an encode or the composition happens
                // to be pending: on a loaded host both can be ready, and the
                // pass then runs to its end through the stop.
                // The window and touch-colour writes below
                // yield the same way.
                tokio::task::yield_now().await;
            }
            Ok::<_, DeckError>(())
        }
        .await;
        // Join the job before returning either outcome: it owns no output
        // and stops at its next send once `hashed` is gone.
        drop(hashed);
        let composition = job
            .await
            .map_err(|_| DeckError::Internal("live composition worker failed"));
        written?;
        let (
            source,
            shortest_interval,
            clock_delay,
            wall_now,
            window,
            colours,
            infobar_delay,
            infobar,
            client_window,
            client_infobar,
        ) = composition??;
        let mut window_fingerprint = None;
        if let Some(window) = window {
            let serial = info.serial.clone(); // clone: the queued window write owns the device serial.
            let presented = frames
                .present_window_shared(serial, info.class, window, None, None)
                .await?;
            admission_pending |= presented.disposition == PresentDisposition::Pending;
            if let Some(frame) = presented.raster {
                let digest = Digest::new(frame.fingerprint().to_hex())
                    .map_err(|_| DeckError::Render(RenderFailure::InvalidFingerprint))?;
                rasters.push((
                    SlotKind::Infobar,
                    0,
                    digest.clone(), // clone: the raster cache and LiveSlot share the checked fingerprint.
                    frame.into_raster(),
                ));
                window_fingerprint = Some(digest);
            }
            // A stop point after the window write too.
            tokio::task::yield_now().await;
        }
        if let Some(infobar) = infobar {
            slots.push(live_slot(infobar, window_fingerprint)?);
        }
        if let Some(infobar) = client_infobar {
            let fingerprint = client_window
                .map(|frame| {
                    let digest = Digest::new(frame.fingerprint().to_hex())
                        .map_err(|_| DeckError::Render(RenderFailure::InvalidFingerprint))?;
                    client_rasters.push((
                        SlotKind::Infobar,
                        0,
                        digest.clone(), // clone: retained pixels and the slot table share the identity.
                        frame.into_raster(),
                    ));
                    Ok::<_, DeckError>(digest)
                })
                .transpose()?;
            client_slots.push(live_slot(infobar, fingerprint)?);
        }
        for (index, rgb) in colours {
            let disposition = frames
                .present_colour(
                    info.serial.clone(), // clone: each queued colour write owns the device serial.
                    index,
                    rgb,
                )
                .await?;
            admission_pending |= disposition == PresentDisposition::Pending;
            // A stop point after each touch-colour write too.
            tokio::task::yield_now().await;
        }
        if page_only && source == FrameSource::Page {
            slots = client_slots;
            rasters = client_rasters;
        }
        Ok(LivePageComposition {
            theme_digest,
            source,
            slots: LiveSlots::new(BoundedVec::new(slots).map_err(|_| DeckError::PreviewTooLarge)?)
                .map_err(|_| DeckError::PreviewTooLarge)?,
            rasters,
            shortest_interval,
            wall_now,
            aligned_delay: [screensaver_interval, clock_delay, infobar_delay]
                .into_iter()
                .flatten()
                .min(),
            admission_pending,
            scrolling_segments,
        })
    }

    /// Compose the known-but-disconnected preview state without touching the
    /// HID output path. The runtime retains these rasters for `getFrames`.
    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "the offline page joins snapshot, device, model, selection, clock and action contract"
    )]
    pub(crate) async fn compose_offline_page(
        &self,
        snapshot: Arc<Snapshot>,
        device_id: myxstream_core::values::Id,
        class: ModelClass,
        profile_id: myxstream_core::values::Id,
        page_id: myxstream_core::values::Id,
        clock: Arc<dyn RuntimeClock>,
        actions: Arc<dyn ActionContract>,
    ) -> Result<LivePageComposition, DeckError> {
        // clone: the blocking offline job shares the renderer cache owner.
        let renderer = Arc::clone(&self.renderer);
        let images = Arc::clone(&self.images); // clone: offline composition shares the admitted image resolver.
        let action_availability = Arc::clone(&self.action_availability); // clone: offline composition shares the availability snapshot but gives Offline precedence.
        let composition_theme = self.composition_theme();
        let theme_digest = composition_theme.digest;
        let theme = composition_theme.theme;
        let palette = theme.keys;
        let art_palette = theme.art_palette;
        let art = theme.art;
        let descriptor = descriptor_for_class(class)?;
        let action_device = myxstream_actions::DeviceId::new(device_id.as_str());
        tokio::task::spawn_blocking(move || {
            let page = snapshot
                .catalog
                .state()
                .collections
                .get(&device_id)
                .and_then(|collection| collection.profiles.get(&profile_id))
                .and_then(|profile| profile.layout.page(&page_id))
                .ok_or(DeckError::NothingLive)?;
            let attention = preview_attention(
                actions.as_ref(),
                device_id.as_str(),
                page.keys
                    .iter()
                    .chain(&page.dials)
                    .filter_map(Option::as_deref),
            );
            let presentations = page
                .keys
                .iter()
                .chain(&page.dials)
                .filter_map(Option::as_deref)
                .map(|control| {
                    (
                        control.id.as_str().to_owned(),
                        Arc::new(offline_authoring_presentation(
                            control,
                            actions.as_ref(),
                            Some(&action_device),
                            attention.contains(control.id.as_str()),
                        )),
                    )
                })
                .collect::<BTreeMap<_, _>>();
            let selection = (profile_id, page_id);
            let plugin_presentations = BTreeMap::new();
            let wall_now = clock.now();
            let composed = compose_live_rasters(
                renderer.as_ref(),
                &palette,
                &art_palette,
                art,
                images.as_ref(),
                &snapshot,
                &device_id,
                presentation_geometry(descriptor)?,
                &presentations,
                &plugin_presentations,
                &BTreeSet::new(),
                Some(&selection),
                clock.as_ref(),
                &wall_now,
                true,
                true,
                &BTreeMap::new(),
                None,
                action_availability.as_ref(),
            )?;
            let mut slots = Vec::with_capacity(composed.len());
            let mut rasters = Vec::with_capacity(composed.len());
            for mut composed in composed {
                let digest = composed
                    .raster
                    .take()
                    .map(|raster| {
                        let digest = Digest::new(fingerprint(&raster).to_hex())
                            .map_err(|_| DeckError::Render(RenderFailure::InvalidFingerprint))?;
                        rasters.push((
                            composed.kind,
                            composed.index,
                            // clone: the raster-cache row and live slot share the digest.
                            digest.clone(),
                            Arc::new(raster),
                        ));
                        Ok(digest)
                    })
                    .transpose()?;
                slots.push(live_slot(composed, digest)?);
            }
            // The Infobar slot, drawn as a page preview draws it.
            if let Some((slot, raster)) = offline_infobar_slot(
                renderer.as_ref(),
                &InfobarPalette::new(&palette, &art_palette),
                (descriptor, touch_brightness(&snapshot, &device_id)),
                (profile_pages(&snapshot, &device_id, &selection.0), page),
                clock.as_ref(),
                actions.as_ref(),
                Some(&action_device),
            )? {
                slots.push(slot);
                rasters.push(raster);
            }
            Ok(LivePageComposition {
                theme_digest,
                source: FrameSource::Page,
                slots: LiveSlots::new(
                    BoundedVec::new(slots).map_err(|_| DeckError::PreviewTooLarge)?,
                )
                .map_err(|_| DeckError::PreviewTooLarge)?,
                rasters,
                shortest_interval: None,
                wall_now,
                aligned_delay: None,
                admission_pending: false,
                scrolling_segments: Vec::new(),
            })
        })
        .await
        .map_err(|_| DeckError::Internal("offline composition worker failed"))?
    }
}

pub(super) fn identify_pulse(
    accent: myxstream_core::skin::Color,
    background: myxstream_core::skin::Color,
    bright: bool,
) -> myxstream_core::skin::Color {
    if bright {
        accent
    } else {
        myxstream_core::skin::Color::from_channels(
            pulse_channel(accent.red, background.red),
            pulse_channel(accent.green, background.green),
            pulse_channel(accent.blue, background.blue),
        )
    }
}

#[derive(Debug)]
pub(crate) struct LivePageComposition {
    /// The renderer palette snapshot that produced every face in this table.
    pub(crate) theme_digest: Digest,
    /// What the table shows (`source`), stamped by the branch
    /// that composed it.
    pub(crate) source: FrameSource,
    pub(crate) slots: LiveSlots,
    pub(crate) rasters: Vec<(SlotKind, u8, Digest, Arc<Raster>)>,
    /// The shortest refresh interval of the composed faces,
    /// checked with the face ticker's half-tick allowance. Wall-clock faces
    /// use `aligned_delay` instead.
    pub(crate) shortest_interval: Option<Duration>,
    /// The single wall time used to compose every time-bearing face.
    pub(crate) wall_now: Timestamp,
    /// The delay from this pass's start to the next wall-clock-aligned
    /// redraw (Clock, World Clock, Infobar or the screensaver strip clock).
    /// An exact deadline, kept apart from the interval faces.
    pub(crate) aligned_delay: Option<Duration>,
    pub(crate) admission_pending: bool,
    /// Overflowing marked key or dial lines and their phase identities.
    pub(crate) scrolling_segments: Vec<(SlotKind, u8, ScrollKey)>,
}

/// A segment's phase is valid for the marked line's complete text and box.
/// Other resting pixels may change without restarting a moving caption.
#[derive(Clone, Debug)]
pub(crate) struct ScrollPhase {
    pub(crate) scroll_key: ScrollKey,
    pub(crate) elapsed: Duration,
}

#[derive(Debug)]
pub(super) struct ComposedSlot {
    pub(super) kind: SlotKind,
    pub(super) index: u8,
    pub(super) control_id: Option<myxstream_core::values::Id>,
    pub(super) state_index: Option<u8>,
    pub(super) raster: Option<Raster>,
    /// A rest face published to N7 instead of a transient hardware-only
    /// Trigger feedback frame.
    pub(super) publication_raster: Option<Raster>,
    pub(super) presentation: Option<Arc<NativePresentation>>,
    pub(super) plugin_presentation: Option<Arc<PluginPresentation>>,
    pub(super) suppress_write: bool,
    /// The `infobar` slot only: the touch points' colour.
    pub(super) touch_points: Option<LiveTouchPoints>,
    pub(super) scroll_key: Option<ScrollKey>,
    pub(super) invalid: Option<myxstream_ipc::dto::deck::common::StoredIssue>,
}

pub(super) fn invalid_issue(
    control: &stored::Control,
) -> Option<myxstream_ipc::dto::deck::common::StoredIssue> {
    crate::wire::stored_issue(control.invalid_in_tree()?.error())
}

pub(super) fn live_slot(
    composed: ComposedSlot,
    fingerprint: Option<Digest>,
) -> Result<LiveSlot, DeckError> {
    let native_status = composed
        .presentation
        .as_ref()
        .and_then(|value| value.report.as_ref().or(value.readout.as_ref()))
        .map(String::as_str);
    let status = composed
        .invalid
        .as_ref()
        .map(|_| "invalid")
        .or_else(|| {
            composed
                .plugin_presentation
                .as_ref()
                .map(|value| value.status())
                .or(native_status)
        })
        .and_then(|value| SlotStatus::new(value).ok());
    let available = composed.invalid.is_none()
        && composed
            .presentation
            .as_ref()
            .is_none_or(|value| value.available);
    let audio = composed.presentation.as_ref().and_then(|value| {
        value.audio.as_ref().map(|audio| LiveAudio {
            volume: audio.volume.and_then(SendLevel::new),
            muted: audio.muted,
            monitored: audio.monitored,
            routed: audio.routed,
        })
    });
    let dial = (composed.kind == SlotKind::Dial)
        .then(|| {
            if let Some(plugin) = composed.plugin_presentation.as_ref() {
                return Some(LiveDial {
                    active_child: None,
                    children: None,
                    triggers: plugin_triggers(&plugin.triggers),
                });
            }
            composed.presentation.as_ref()?.dial.map(|dial| LiveDial {
                active_child: u64::try_from(dial.active_child).ok().and_then(Count::new),
                children: u64::try_from(dial.children).ok().and_then(Count::new),
                triggers: TriggerDescriptions::default(),
            })
        })
        .flatten();
    LiveSlot::new(LiveSlotParts {
        kind: composed.kind,
        index: Count::new(u64::from(composed.index)).ok_or(DeckError::OutsideGeometry)?,
        control_id: composed.control_id,
        fingerprint,
        state_index: composed.state_index.and_then(StateIndex::new),
        status,
        invalid: composed.invalid,
        available,
        audio,
        dial,
        busy_presses: composed.presentation.as_ref().and_then(|value| {
            (value.busy_presses > 0)
                .then(|| Count::new(value.busy_presses.min(Count::MAX.get())).unwrap_or(Count::MAX))
        }),
        image: None,
        touch_points: composed.touch_points,
        trigger_feedback: None,
    })
    .map_err(|_| DeckError::PreviewTooLarge)
}

pub(super) fn page_backgrounds(
    page: &stored::Page,
    geometry: PresentationGeometry,
    images: &dyn SlotImageResolver,
    palette: &KeyPalette,
    art_palette: &ArtworkPalette,
    art: DeckArt,
) -> Result<PageBackgroundFrame, DeckError> {
    let wall_pixels = u32::from(geometry.key_width)
        .saturating_mul(u32::from(geometry.key_columns))
        .max(u32::from(geometry.key_height).saturating_mul(u32::from(geometry.key_rows)))
        .max(u32::from(geometry.strip_width))
        .max(1);
    let key_image = page
        .appearance
        .keys
        .as_ref()
        .and_then(|background| background.asset.as_ref())
        .and_then(|asset| images.resolve(asset.as_str(), wall_pixels));
    let strip_image = page
        .appearance
        .touch_strip
        .as_ref()
        .map(|background| {
            if let Some(source) = background.source_id.as_ref() {
                crate::bundled_touch::wall(*source, art.follow, art_palette).map(Some)
            } else {
                Ok(background
                    .asset
                    .as_ref()
                    .and_then(|asset| images.resolve(asset.as_str(), wall_pixels)))
            }
        })
        .transpose()?
        .flatten();
    render_page_backgrounds(
        geometry,
        page.appearance
            .keys
            .as_ref()
            .map(|background| page_surface(background, key_image.as_deref(), palette)),
        page.appearance.touch_strip.as_ref().map(|background| {
            let mut surface = page_surface(background, strip_image.as_deref(), palette);
            if background.source_id.is_some() {
                surface.fit = FitMode::Fill;
                surface.background =
                    art_palette
                        .color(ArtworkRole::Background)
                        .unwrap_or_else(|| {
                            colour(background.background, palette).unwrap_or(palette.key_surface)
                        });
            }
            surface
        }),
    )
    .map_err(|_| DeckError::Render(RenderFailure::PageBackground))
}

pub(super) fn page_surface<'a>(
    background: &stored::Background,
    image: Option<&'a Raster>,
    palette: &KeyPalette,
) -> PageSurface<'a> {
    use myxstream_deck_model::codec::values::Fit as StoredFit;

    PageSurface {
        image,
        fit: match background.fit {
            StoredFit::Fit => FitMode::Fit,
            StoredFit::Fill => FitMode::Fill,
            StoredFit::Stretch => FitMode::Stretch,
            StoredFit::Tile => FitMode::Tile,
            StoredFit::Center => FitMode::Center,
        },
        background: colour(background.background, palette).unwrap_or(palette.key_surface),
    }
}

pub(super) fn composite_page_slot(
    background: Option<Raster>,
    face: Option<Raster>,
) -> Result<Option<Raster>, DeckError> {
    match (background, face) {
        (Some(mut background), Some(face)) => {
            composite_page_face(&mut background, &face)
                .map_err(|_| DeckError::Render(RenderFailure::PageComposite))?;
            Ok(Some(background))
        }
        (background, face) => Ok(background.or(face)),
    }
}

pub(super) fn offline_presentation(
    state: &mut stored::State,
    presentation: Option<Arc<NativePresentation>>,
) -> Arc<NativePresentation> {
    state.show_readout = true;
    state.inherit_background = true;
    presentation.unwrap_or_else(|| {
        Arc::new(NativePresentation {
            readout: Some(String::from("Offline")),
            available: false,
            ..NativePresentation::default()
        })
    })
}

fn unavailable_presentation(state: &mut stored::State) -> Arc<NativePresentation> {
    state.show_readout = true;
    Arc::new(NativePresentation {
        readout: Some(String::from("Unavailable")),
        available: false,
        diagnostic: true,
        ..NativePresentation::default()
    })
}

pub(super) fn missing_presentation(state: &mut stored::State) -> Arc<NativePresentation> {
    diagnostic_presentation(state, "Missing")
}

pub(super) fn diagnostic_presentation(
    state: &mut stored::State,
    caption: &str,
) -> Arc<NativePresentation> {
    state.show_readout = true;
    state.inherit_background = true;
    Arc::new(NativePresentation {
        readout: Some(String::from(caption)),
        available: false,
        diagnostic: true,
        ..NativePresentation::default()
    })
}

pub(super) fn presentation_geometry(
    descriptor: &DeviceDescriptor,
) -> Result<PresentationGeometry, DeckError> {
    if !descriptor.is_visual {
        return Err(DeckError::NoDisplay);
    }
    Ok(PresentationGeometry {
        key_columns: descriptor.key_cols,
        key_rows: descriptor.key_rows,
        key_width: descriptor.key_size[0],
        key_height: descriptor.key_size[1],
        dial_segments: descriptor
            .touchscreen_size
            .map_or(0, |_| u16::from(descriptor.dials)),
        strip_width: descriptor.touchscreen_size.map_or(0, |size| size[0]),
        strip_height: descriptor.touchscreen_size.map_or(0, |size| size[1]),
    })
}

pub(super) struct NativeSurfaces {
    pub(super) window: Option<Raster>,
    pub(super) colours: Vec<(u8, [u8; 3])>,
    /// The delay to the next wall-clock redraw the Infobar face needs,
    /// measured from this pass.
    pub(super) aligned_delay: Option<Duration>,
    /// The `infobar` live slot the window is published as.
    pub(super) live: Option<ComposedSlot>,
}
