//! Setup rendering responsibilities.

#[cfg(test)]
use super::*;
use super::{
    ActionAvailability, Arc, ArtworkRole, AtomicBool, BTreeMap, BoundedVec, BrandMark, Catalogue,
    ComposedSlot, CompositionTheme, DeckError, DeckTheme, Digest, EmptyPixmaps, Layout,
    LayoutColor, LayoutContent, LayoutFill, LayoutItem, LayoutRect, LiveFrameScheduler, LiveSlots,
    Ordering, PaletteChoice, PoisonError, Raster, RenderFailure, RenderScheduler, Renderer, Rgba,
    RoomBudget, RuntimeClock, RwLock, SETUP_FREE_KEY, SetupPreviewTiles, SetupSurfaces,
    SharedRaster, SlotImageResolver, SlotKind, TextAlignment, TextItem, TextOverflow,
    VirtualPresentationGeometry, WriteClass, crop_raster, descriptor_for_class, fingerprint,
    identify_pulse, identify_wash_key, identify_wash_virtual_key, live_slot, setup_tile_raster,
    touch_key_colours,
};

impl RenderScheduler {
    /// Production constructor. The canonical wordmark is packaged with deckd
    /// and decoded exactly once while deckd constructs the renderer.
    ///
    /// # Errors
    ///
    /// Returns [`DeckError::ArtworkUnavailable`] only for a corrupt bundled
    /// asset, which is a build defect.
    pub(crate) fn new_with_brand(
        renderer: Arc<Renderer>,
        theme: DeckTheme,
        desktop_theme: bool,
        images: Arc<dyn SlotImageResolver>,
    ) -> Result<Self, DeckError> {
        let wordmark =
            myxstream_artwork::decode_untrusted(myxstream_artwork::screensaver_branding())
                .map_err(|_| DeckError::ArtworkUnavailable)?
                .into_raster();
        let brand = BrandMark::from_wordmark(&wordmark)
            .map(Arc::new)
            .map_err(|_| DeckError::ArtworkUnavailable)?;
        Ok(Self {
            renderer,
            themed: RwLock::new(CompositionTheme::new(theme)),
            neutral: CompositionTheme::new(DeckTheme::neutral()),
            desktop_theme,
            follow_theme: AtomicBool::new(true),
            images,
            brand: Some(brand),
            preview_clock: None,
            action_availability: Arc::new(ActionAvailability::new(&Catalogue::default(), None)),
            #[cfg(test)]
            live_compositions: Arc::new(AtomicUsize::new(0)),
            #[cfg(test)]
            dial_compositions: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    /// Gives page previews the wall clock their Infobar faces show
    /// (`infobar`). Without it a preview's Infobar is `null`.
    #[must_use]
    pub(crate) fn with_preview_clock(mut self, clock: Arc<dyn RuntimeClock>) -> Self {
        self.preview_clock = Some(clock);
        self
    }

    /// Installs the one availability snapshot shared by live and preview
    /// composition. Package operations update the snapshot in place.
    #[must_use]
    pub(crate) fn with_action_availability(
        mut self,
        availability: Arc<ActionAvailability>,
    ) -> Self {
        self.action_availability = availability;
        self
    }

    /// The shared availability snapshot, for the live runtime's container
    /// preflight.
    pub(crate) fn action_availability(&self) -> Arc<ActionAvailability> {
        Arc::clone(&self.action_availability) // clone: the runtime's provider index reads the same live snapshot.
    }

    pub(super) fn composition_theme_for_choice(&self, choice: PaletteChoice) -> CompositionTheme {
        match choice {
            PaletteChoice::Themed => self
                .themed
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(), // clone: the blocking composition owns one coherent theme snapshot.
            PaletteChoice::Neutral => self.neutral.clone(), // clone: as above for the constant theme.
        }
    }

    pub(crate) fn composition_theme(&self) -> CompositionTheme {
        self.composition_theme_for_choice(self.palette_choice())
    }

    pub(crate) fn setup_composition_digest(&self) -> Digest {
        self.composition_theme_for_choice(self.palette_choice())
            .digest()
    }

    /// The palette of the icon library's previews, which belong to no deck:
    /// the theme while deckd follows the desktop's, else the neutral one.
    pub(crate) fn palette_choice(&self) -> PaletteChoice {
        if self.desktop_theme && self.follow_theme.load(Ordering::Acquire) {
            PaletteChoice::Themed
        } else {
            PaletteChoice::Neutral
        }
    }

    pub(crate) fn set_follow_theme(&self, follow_theme: bool) {
        self.follow_theme.store(follow_theme, Ordering::Release);
    }

    /// The canonical skin-backed unconfigured palette, resolved by the
    /// shared core slot contract and available without a GUI connection.
    pub(crate) fn wash_colour(&self, slot: u8) -> myxstream_core::skin::Color {
        self.composition_theme_for_choice(self.palette_choice())
            .theme
            .wash
            .colour(slot)
    }

    /// Replace the live theme. Palette-keyed bounded caches retain neutral
    /// and previous-theme entries until ordinary LRU eviction.
    pub(crate) fn update_theme(&self, theme: DeckTheme, digest: Digest) {
        debug_assert_eq!(theme.digest(), digest);
        *self.themed.write().unwrap_or_else(PoisonError::into_inner) =
            CompositionTheme { theme, digest };
    }

    /// Draw one phase of the temporary identification pulse.
    /// The device actor owns timing and restoration.
    #[expect(
        clippy::too_many_lines,
        reason = "the temporary painter composes and submits both key and optional strip faces"
    )]
    #[expect(
        clippy::too_many_arguments,
        reason = "the identify frame owns device geometry, phase, token, room and the deck's effective palette"
    )]
    pub(crate) async fn present_identify(
        &self,
        frames: &LiveFrameScheduler,
        info: &myxstream_deck_hid::DeckInfo,
        model: String,
        serial_suffix: String,
        bright: bool,
        virtual_geometry: Option<VirtualPresentationGeometry>,
        choice: PaletteChoice,
        token: Option<u64>,
    ) -> Result<(), DeckError> {
        let renderer = Arc::clone(&self.renderer); // clone: the blocking identification composition shares renderer fonts.
        let theme = self.composition_theme_for_choice(choice).theme;
        let palette = theme.keys;
        let accent = theme
            .art_palette
            .color(ArtworkRole::Accent)
            .unwrap_or(palette.cyan);
        let background = palette.background_deep;
        let pulse = identify_pulse(accent, background, bright);
        let class = info.class;
        let composed = tokio::task::spawn_blocking(move || {
            let (key_width, key_height) = virtual_geometry
                .map(|geometry| (geometry.width, geometry.height))
                .or_else(|| {
                    class
                        .key_image()
                        .map(|spec| (u32::from(spec.width), u32::from(spec.height)))
                })
                .ok_or(DeckError::NoDisplay)?;
            let key = Raster::filled(
                key_width,
                key_height,
                Rgba::new(pulse.red, pulse.green, pulse.blue, 255),
            )
            .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))?;
            let touch = virtual_geometry
                .is_none()
                .then(|| class.touchscreen())
                .flatten()
                .map(|touch| {
                    let label = format!("{model} · {serial_suffix}");
                    let ink = palette.foreground_bright;
                    let layout = Layout {
                        id: String::from("myxstream-identify"),
                        items: vec![LayoutItem {
                            key: String::from("identity"),
                            rect: LayoutRect::new(0, 0, 200, 100),
                            z_order: 0,
                            enabled: true,
                            opacity: 1.0,
                            background: Some(LayoutFill::Solid(LayoutColor::new(
                                pulse.red,
                                pulse.green,
                                pulse.blue,
                                255,
                            ))),
                            content: LayoutContent::Text(TextItem {
                                value: label,
                                size: 24,
                                weight: 600,
                                alignment: TextAlignment::Center,
                                overflow: TextOverflow::Ellipsis,
                                color: LayoutColor::new(ink.red, ink.green, ink.blue, 255),
                            }),
                        }],
                    };
                    renderer
                        .render_layout(
                            u32::from(touch.width),
                            u32::from(touch.height),
                            &layout,
                            &EmptyPixmaps,
                            &palette,
                            false,
                        )
                        .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))
                });
            Ok::<_, DeckError>((SharedRaster::new(key), touch.transpose()?))
        })
        .await
        .map_err(|_| DeckError::Internal("identification frame worker failed"))??;

        let key_count = virtual_geometry.map_or_else(|| class.key_count(), |value| value.count);
        for index in 0..key_count {
            let _ = frames
                .present_key_shared(
                    info.serial.clone(), // clone: each physical key submission owns its serial.
                    class,
                    index,
                    Some(composed.0.clone()), // clone: every key shares the one hashed pulse raster.
                    token,
                    None,
                )
                .await?;
        }
        if let Some(strip) = composed.1 {
            let dials = class.dial_count();
            if dials != 0 {
                let width = strip.width() / u32::from(dials);
                for index in 0..dials {
                    let segment = crop_raster(&strip, u32::from(index) * width, width)?;
                    let _ = frames
                        .present_dial_shared(
                            info.serial.clone(), // clone: each touch segment submission owns its serial.
                            class,
                            index,
                            SharedRaster::new(segment),
                            None,
                            token,
                            None,
                            WriteClass::Interactive,
                        )
                        .await?;
                }
            }
        }
        Ok(())
    }

    /// [`Self::present_identify_wash`] within the current wash step's
    /// queue-room budget, shared by every deck the step paints.
    #[expect(
        clippy::too_many_arguments,
        reason = "the painter's six inputs plus the step's shared queue-room budget"
    )]
    pub(crate) async fn present_identify_wash_within(
        &self,
        frames: &LiveFrameScheduler,
        info: &myxstream_deck_hid::DeckInfo,
        colour: myxstream_core::skin::Color,
        strength: f32,
        token: u64,
        virtual_geometry: Option<VirtualPresentationGeometry>,
        room: &mut RoomBudget,
    ) -> Result<(), DeckError> {
        let class = info.class;
        // One solid raster per tick, hashed once and shared by every key.
        let key = SharedRaster::new(virtual_geometry.map_or_else(
            || identify_wash_key(class, colour, strength),
            |geometry| identify_wash_virtual_key(geometry.width, geometry.height, colour, strength),
        )?);
        let key_count = virtual_geometry.map_or_else(|| class.key_count(), |value| value.count);
        for index in 0..key_count {
            // A step submits every key of every washing deck at once; a write
            // that needs a new slot waits for the writer.
            let _ = frames
                .present_key_shared(
                    info.serial.clone(), // clone: each queued surface write owns its serial.
                    class,
                    index,
                    Some(key.clone()), // clone: every key shares the one hashed wash raster.
                    Some(token),
                    Some(&mut *room),
                )
                .await?;
        }
        let wash = key.raster().pixel(0, 0).ok_or(DeckError::NoDisplay)?;
        if virtual_geometry.is_some() {
            return Ok(());
        }
        if let Some(touch) = class.touchscreen() {
            let dials = class.dial_count();
            if dials != 0 {
                // A uniform strip crops into identical segments, so one
                // segment-sized fill gives every dial the same bytes.
                let width = u32::from(touch.width) / u32::from(dials);
                let segment = SharedRaster::new(
                    Raster::filled(width, u32::from(touch.height), wash)
                        .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))?,
                );
                for index in 0..dials {
                    let _ = frames
                        .present_dial_shared(
                            info.serial.clone(), // clone: each queued strip segment owns the serial.
                            class,
                            index,
                            segment.clone(), // clone: every dial shares the one hashed segment.
                            None,
                            Some(token),
                            Some(&mut *room),
                            WriteClass::Interactive,
                        )
                        .await?;
                }
            }
        }
        if let Some(window) = class.window_image() {
            let raster = Raster::filled(u32::from(window.width), u32::from(window.height), wash)
                .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))?;
            let _ = frames
                .present_window_shared(
                    info.serial.clone(), // clone: the queued window frame owns the serial.
                    class,
                    SharedRaster::new(raster),
                    Some(token),
                    Some(&mut *room),
                )
                .await?;
        }
        let descriptor = descriptor_for_class(class)?;
        let theme = self
            .composition_theme_for_choice(self.palette_choice())
            .theme;
        let palette = theme.keys;
        let dim = theme
            .art_palette
            .color(ArtworkRole::Dim)
            .unwrap_or(palette.surface);
        for (index, rgb) in touch_key_colours(descriptor, [dim.red, dim.green, dim.blue])? {
            let _ = frames
                .present_override_colour(
                    info.serial.clone(), // clone: each queued colour frame owns the serial.
                    index,
                    rgb,
                    token,
                )
                .await?;
        }
        Ok(())
    }

    /// Paint the action-agnostic set-up lease supplied by the GUI: listed
    /// keys and strip segments as solid tiles in their colour, the rest as
    /// the dark free tile, and the Neo window filled.
    pub(crate) async fn present_setup_preview(
        &self,
        frames: &LiveFrameScheduler,
        info: &myxstream_deck_hid::DeckInfo,
        keys: &[(u8, myxstream_core::skin::Color)],
        surfaces: &SetupSurfaces,
        token: u64,
        virtual_geometry: Option<VirtualPresentationGeometry>,
    ) -> Result<(), DeckError> {
        let class = info.class;
        let (key_width, key_height) = virtual_geometry
            .map(|geometry| (geometry.width, geometry.height))
            .or_else(|| {
                class
                    .key_image()
                    .map(|spec| (u32::from(spec.width), u32::from(spec.height)))
            })
            .ok_or(DeckError::NoDisplay)?;
        let key_count = virtual_geometry.map_or_else(|| class.key_count(), |value| value.count);
        let key_colours = keys.iter().copied().collect::<BTreeMap<_, _>>();
        if key_colours.keys().any(|index| *index >= key_count) {
            return Err(DeckError::OutsideGeometry);
        }
        for index in 0..key_count {
            let colour = key_colours.get(&index).copied().unwrap_or(SETUP_FREE_KEY);
            let raster = Some(setup_tile_raster(key_width, key_height, colour)?);
            let _ = frames
                // clone: each asynchronous frame command owns the serial.
                .present_override_key(info.serial.clone(), class, index, raster, token)
                .await?;
        }
        if virtual_geometry.is_some() {
            return Ok(());
        }
        if let Some(touch) = class.touchscreen() {
            let dials = class.dial_count();
            if dials == 0 {
                return Err(DeckError::OutsideGeometry);
            }
            let width = u32::from(touch.width / u16::from(dials));
            let height = u32::from(touch.height);
            // Each segment is its own tile, so the dividers between dials
            // show as the keys' outlines do.
            let segment_colours = surfaces
                .strip
                .as_deref()
                .map(|segments| segments.iter().copied().collect::<BTreeMap<_, _>>());
            if let Some(colours) = &segment_colours
                && colours.keys().any(|index| *index >= dials)
            {
                return Err(DeckError::OutsideGeometry);
            }
            for index in 0..dials {
                let raster = match &segment_colours {
                    Some(colours) => setup_tile_raster(
                        width,
                        height,
                        colours.get(&index).copied().unwrap_or(SETUP_FREE_KEY),
                    )?,
                    None => Raster::filled(width, height, Rgba::new(0, 0, 0, 255))
                        .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))?,
                };
                let _ = frames
                    .present_dial_shared(
                        // clone: each asynchronous strip command owns the serial.
                        info.serial.clone(),
                        class,
                        index,
                        SharedRaster::new(raster),
                        None,
                        Some(token),
                        None,
                        WriteClass::Interactive,
                    )
                    .await?;
            }
        }
        if let Some(window) = class.window_image() {
            let colour = surfaces.window.unwrap_or(myxstream_core::skin::Color {
                red: 0,
                green: 0,
                blue: 0,
            });
            let raster = Raster::filled(
                u32::from(window.width),
                u32::from(window.height),
                Rgba::new(colour.red, colour.green, colour.blue, 255),
            )
            .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))?;
            let _ = frames
                .present_window_shared(
                    info.serial.clone(), // clone: the queued window frame owns the serial.
                    class,
                    SharedRaster::new(raster),
                    Some(token),
                    None,
                )
                .await?;
        }
        Ok(())
    }

    /// Composes the tiles [`Self::present_setup_preview`] paints, as a
    /// published table for a virtual deck, whose output never reaches HID:
    /// every key slot has
    /// `controlId: null` and the fingerprint of its tile, a leased key its
    /// colour and a free key the dark tile. CPU work: call it off the
    /// async threads.
    pub(crate) fn compose_setup_preview_tiles(
        keys: &[(u8, myxstream_core::skin::Color)],
        geometry: VirtualPresentationGeometry,
        theme_digest: Digest,
    ) -> Result<SetupPreviewTiles, DeckError> {
        let key_colours = keys.iter().copied().collect::<BTreeMap<_, _>>();
        if key_colours.keys().any(|index| *index >= geometry.count) {
            return Err(DeckError::OutsideGeometry);
        }
        let mut slots = Vec::with_capacity(usize::from(geometry.count));
        let mut rasters = Vec::with_capacity(usize::from(geometry.count));
        for index in 0..geometry.count {
            let colour = key_colours.get(&index).copied().unwrap_or(SETUP_FREE_KEY);
            let raster = setup_tile_raster(geometry.width, geometry.height, colour)?;
            let digest = Digest::new(fingerprint(&raster).to_hex())
                .map_err(|_| DeckError::Render(RenderFailure::InvalidFingerprint))?;
            slots.push(live_slot(
                ComposedSlot {
                    invalid: None,
                    kind: SlotKind::Key,
                    index,
                    control_id: None,
                    state_index: None,
                    raster: None,
                    publication_raster: None,
                    presentation: None,
                    plugin_presentation: None,
                    suppress_write: false,
                    touch_points: None,
                    scroll_key: None,
                },
                Some(digest.clone()), // clone: the slot and the getFrames raster cache share the digest.
            )?);
            rasters.push((SlotKind::Key, index, digest, Arc::new(raster)));
        }
        Ok(SetupPreviewTiles {
            theme_digest,
            slots: LiveSlots::new(BoundedVec::new(slots).map_err(|_| DeckError::PreviewTooLarge)?)
                .map_err(|_| DeckError::PreviewTooLarge)?,
            rasters,
        })
    }

    /// Called by the runtime's blocking picture worker.
    pub(crate) fn decode_plugin_picture(
        &self,
        context: &str,
        reference: &str,
        package_root: &std::path::Path,
        size: (u32, u32),
    ) -> Option<Arc<Raster>> {
        self.images
            .resolve_live_plugin_picture(context, reference, package_root, size)
    }

    pub(crate) fn refuse_plugin_picture(
        &self,
        context: &str,
        reference: &str,
        package_root: &std::path::Path,
    ) {
        self.images
            .refuse_plugin_picture(context, reference, package_root);
    }
}

#[cfg(test)]
mod impl_tests;
