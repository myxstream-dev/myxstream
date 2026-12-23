//! Native rendering responsibilities.

use super::{
    Arc, ArtworkPalette, ArtworkRole, BTreeMap, BTreeSet, BrandMark, ComposedSlot,
    DEFAULT_TOUCH_BRIGHTNESS, DeckError, DeviceDescriptor, Duration, FaceTime, FitMode,
    InfobarCadence, InfobarFace, InfobarPage, InfobarPalette, KeyComposition, KeyFacePresentation,
    KeyPalette, LiveTouchPoints, ModelClass, NativeFace, NativePresentation, NativeSurfaces,
    PageSurface, PluginPresentation, PresentationGeometry, Raster, RenderFailure, Renderer, Rgba,
    RuntimeClock, ScreensaverPoster, SlotImageResolver, SlotKind, Snapshot, Timestamp,
    TouchBrightness, blank_window, class_for_product, descriptors, infobar_touch_tint,
    render_brand_presentation, render_screensaver_presentation, render_surface, stored,
    touch_light_colour,
};

/// A deck's touch light brightness: its stored value, else
/// the default 100, also while its settings file failed to load.
pub(super) fn touch_brightness(
    snapshot: &Snapshot,
    device_id: &myxstream_core::values::Id,
) -> TouchBrightness {
    snapshot
        .settings
        .get(device_id)
        .and_then(|document| document.settings().touch_brightness)
        .unwrap_or(TouchBrightness::clamped(DEFAULT_TOUCH_BRIGHTNESS))
}

pub(super) fn touch_key_colours(
    descriptor: &DeviceDescriptor,
    rgb: [u8; 3],
) -> Result<Vec<(u8, [u8; 3])>, DeckError> {
    let first_touch_key =
        u8::try_from(descriptor.key_count()).map_err(|_| DeckError::OutsideGeometry)?;
    (0..descriptor.touch_keys)
        .map(|offset| {
            first_touch_key
                .checked_add(offset)
                .map(|index| (index, rgb))
                .ok_or(DeckError::OutsideGeometry)
        })
        .collect()
}

/// What a page's Infobar slot shows.
#[derive(Debug)]
pub(super) enum InfobarSlot<'a> {
    /// The slot's presented face.
    Face(&'a InfobarFace),
    /// A retained invalid assignment.
    Invalid,
    /// The slot's control awaits its provider's first presentation: the
    /// window and the touch points keep their pixels.
    Awaiting,
    /// An empty slot, or a provider that presents no
    /// Infobar face (a provider fault): a blank window and the accent rule.
    Blank,
}

pub(super) fn infobar_slot<'a>(
    control: Option<&stored::Control>,
    presentations: &'a BTreeMap<String, Arc<NativePresentation>>,
    awaiting: &BTreeSet<String>,
) -> InfobarSlot<'a> {
    let Some(control) = control else {
        return InfobarSlot::Blank;
    };
    if control.invalid_in_tree().is_some() {
        return InfobarSlot::Invalid;
    }
    if awaiting.contains(control.id.as_str()) {
        return InfobarSlot::Awaiting;
    }
    match presentations
        .get(control.id.as_str())
        .and_then(|presentation| presentation.face.as_ref())
    {
        Some(NativeFace::Infobar(face)) => InfobarSlot::Face(face),
        _ => InfobarSlot::Blank,
    }
}

/// The delay to the wall-clock boundary a face changes at, 50 ms late as
/// the screensaver clocks are and never under 100 ms.
/// One redraw a second stays far below the per-device ceiling.
pub(super) fn infobar_redraw_delay(
    cadence: InfobarCadence,
    wall_now: &Timestamp,
) -> Option<Duration> {
    let period = match cadence {
        InfobarCadence::Never => return None,
        InfobarCadence::Minute => Duration::from_secs(60),
        InfobarCadence::Second => Duration::from_secs(1),
    };
    wall_redraw_delay_at(period, wall_now)
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "native surfaces join descriptor, page, presentation, theme, clock and screensaver snapshots"
)]
pub(super) fn compose_native_surfaces_at(
    renderer: &Renderer,
    palette: &KeyPalette,
    art_palette: &ArtworkPalette,
    images: &dyn SlotImageResolver,
    snapshot: &Snapshot,
    device_id: &myxstream_core::values::Id,
    descriptor: &DeviceDescriptor,
    selection: Option<&(myxstream_core::values::Id, myxstream_core::values::Id)>,
    display: crate::device_runtime::DisplayMode,
    presentations: &BTreeMap<String, Arc<NativePresentation>>,
    awaiting: &BTreeSet<String>,
    clock: &dyn RuntimeClock,
    wall_now: &Timestamp,
) -> Result<NativeSurfaces, DeckError> {
    use myxstream_deck_model::codec::values::Fit as StoredFit;

    let page = selection.and_then(|(profile_id, page_id)| {
        let profile = snapshot
            .catalog
            .state()
            .collections
            .get(device_id)?
            .profiles
            .get(profile_id)?;
        let index = profile
            .layout
            .pages
            .iter()
            .position(|page| &page.id == page_id)?;
        Some((
            profile.layout.pages.get(index)?,
            index + 1,
            profile.layout.pages.len(),
        ))
    });
    let infobar = InfobarPalette::new(palette, art_palette);
    let control = page.and_then(|(page, _, _)| page.infobar.as_deref());
    let slot = page.map(|_| infobar_slot(control, presentations, awaiting));
    let pages = page.map_or(0, |(_, _, total)| total);
    let face = match &slot {
        Some(InfobarSlot::Face(face)) => Some(*face),
        _ => None,
    };
    // The deck's touch light brightness scales the colour the touch points
    // show; the GUI plate reports the same scaled colour.
    let touch_brightness = touch_brightness(snapshot, device_id);
    let tint = (!matches!(slot, Some(InfobarSlot::Awaiting)))
        .then(|| infobar_touch_tint(face, pages, &infobar))
        .map(|tint| {
            let [red, green, blue] =
                touch_light_colour([tint.red, tint.green, tint.blue], touch_brightness);
            myxstream_core::skin::Color::from_channels(red, green, blue)
        });
    let colours = match tint {
        Some(tint) => touch_key_colours(descriptor, [tint.red, tint.green, tint.blue])?,
        None => Vec::new(),
    };
    // The GUI plate shows the colour the device shows.
    let touch_points = tint
        .filter(|_| descriptor.touch_keys > 0)
        .map(|tint| LiveTouchPoints {
            rgb: myxstream_core::values::HexColor::from_skin(tint),
            lit: pages > 1,
        });
    let screensaver = display == crate::device_runtime::DisplayMode::Screensaver;
    let aligned_delay = face
        .filter(|_| !screensaver && descriptor.window_size.is_some())
        .and_then(|face| infobar_redraw_delay(face.cadence(), wall_now));
    let window = descriptor
        .window_size
        .map(|size| {
            if screensaver {
                let saver = snapshot
                    .settings
                    .get(device_id)
                    .map(myxstream_deck_model::codec::device_settings::DeviceSettingsDocument::settings)
                    .ok_or(DeckError::NothingLive)?
                    .screensaver
                    .clone(); // clone: native window composition owns a stable settings snapshot.
                let reference = (saver.effective_fit() == StoredFit::Fill)
                    .then_some(saver.touch_asset.as_ref())
                    .flatten();
                let image = reference.and_then(|asset| {
                    images.resolve(asset.as_str(), u32::from(size[0].max(size[1])))
                });
                render_surface(
                    PageSurface {
                        image: image.as_deref(),
                        fit: match saver.effective_fit() {
                            StoredFit::Fit => FitMode::Fit,
                            StoredFit::Fill => FitMode::Fill,
                            StoredFit::Stretch => FitMode::Stretch,
                            StoredFit::Tile => FitMode::Tile,
                            StoredFit::Center => FitMode::Center,
                        },
                        background: saver.background.rgb(),
                    },
                    u32::from(size[0]),
                    u32::from(size[1]),
                )
                .map(Some)
                .map_err(|_| DeckError::Render(RenderFailure::ScreensaverComposition))
            } else {
                match (page, &slot) {
                    (Some((page, current, total)), Some(InfobarSlot::Face(face))) => renderer
                        .render_infobar(
                            u32::from(size[0]),
                            u32::from(size[1]),
                            face,
                            InfobarPage {
                                // An unnamed page shows its position.
                                name: &page.display_name(current.saturating_sub(1)),
                                position: current,
                                count: total,
                            },
                            clock.face_time_at(face.zone.as_deref(), wall_now),
                            &infobar,
                        )
                        .map(Some)
                        .map_err(|_| DeckError::Render(RenderFailure::FaceComposition)),
                    (_, Some(InfobarSlot::Awaiting)) => Ok(None),
                    (_, Some(InfobarSlot::Invalid)) => {
                        super::authoring_rendering::invalid_window(renderer, size, &infobar)
                            .map(Some)
                    }
                    _ => blank_window(size, &infobar).map(Some),
                }
            }
        })
        .transpose()?
        .flatten();
    // N7 and `getFrames` carry the window as the `infobar` slot after the
    // dial slots; a screensaver window is a presentation tile.
    let awaiting = matches!(slot, Some(InfobarSlot::Awaiting));
    let live = (descriptor.window_size.is_some() && (window.is_some() || awaiting)).then(|| {
        let control = control.filter(|_| !screensaver);
        ComposedSlot {
            invalid: control.and_then(super::live_rendering::invalid_issue),
            kind: SlotKind::Infobar,
            index: 0,
            control_id: control.map(|control| control.id.clone()), // clone: LiveSlot owns the deployed control identity.
            state_index: None,
            raster: None,
            publication_raster: None,
            presentation: control
                .and_then(|control| presentations.get(control.id.as_str()))
                .cloned(), // clone: the slot and the presentation snapshot share immutable provider output.
            plugin_presentation: None,
            suppress_write: awaiting,
            touch_points,
            scroll_key: None,
        }
    });
    Ok(NativeSurfaces {
        window,
        colours,
        aligned_delay,
        live,
    })
}

pub(super) fn descriptor_for_class(
    class: ModelClass,
) -> Result<&'static DeviceDescriptor, DeckError> {
    descriptors()
        .iter()
        .find(|descriptor| {
            class_for_product(descriptor.vid, descriptor.canonical_pid())
                .is_some_and(|value| value == class)
        })
        .ok_or(DeckError::Unsupported)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NeoNavigation {
    Previous,
    Next,
}

/// Maps Neo's two input-only touch keys onto the ordinary page-navigation
/// path. The runtime calls this before attempting to resolve a layout slot.
#[must_use]
pub(crate) fn neo_touch_navigation(
    descriptor: &DeviceDescriptor,
    index: u8,
) -> Option<NeoNavigation> {
    if descriptor.id != "streamdeck-neo" {
        return None;
    }
    match index {
        8 => Some(NeoNavigation::Previous),
        9 => Some(NeoNavigation::Next),
        _ => None,
    }
}

pub(super) fn presentation_slots(
    frame: myxstream_render::PresentationFrame,
) -> Result<Vec<ComposedSlot>, DeckError> {
    let mut slots = Vec::with_capacity(frame.keys.len() + frame.segments.len());
    for (index, raster) in frame.keys.into_iter().enumerate() {
        slots.push(ComposedSlot {
            invalid: None,
            kind: SlotKind::Key,
            index: u8::try_from(index).map_err(|_| DeckError::OutsideGeometry)?,
            control_id: None,
            state_index: None,
            raster: Some(raster),
            publication_raster: None,
            presentation: None,
            plugin_presentation: None,
            suppress_write: false,
            touch_points: None,
            scroll_key: None,
        });
    }
    for (index, raster) in frame.segments.into_iter().enumerate() {
        slots.push(ComposedSlot {
            invalid: None,
            kind: SlotKind::Dial,
            index: u8::try_from(index).map_err(|_| DeckError::OutsideGeometry)?,
            control_id: None,
            state_index: None,
            raster: Some(raster),
            publication_raster: None,
            presentation: None,
            plugin_presentation: None,
            suppress_write: false,
            touch_points: None,
            scroll_key: None,
        });
    }
    Ok(slots)
}

pub(super) fn compose_brand_rasters(
    palette: &ArtworkPalette,
    wordmark: myxstream_core::skin::Color,
    brand: Option<&BrandMark>,
    geometry: PresentationGeometry,
) -> Result<Vec<ComposedSlot>, DeckError> {
    let brand = brand.ok_or(DeckError::ArtworkUnavailable)?;
    let frame = render_brand_presentation(geometry, brand, palette, wordmark)
        .map_err(|_| DeckError::Render(RenderFailure::ScreensaverComposition))?;
    presentation_slots(frame)
}

/// Set-up window: from
/// `deck.authoring.initialize` until the deck's first live selection, a
/// prepared deck shows the empty-page look, not the brand wall. The slot
/// table is exactly what an empty live page without a strip appearance
/// publishes (see [`compose_live_rasters`]): every key without a face (the
/// model's blank), one slot per physical dial, each display-backed segment
/// the default empty segment and a dial without a display (Studio) no
/// image. So the first empty page changes neither the faces nor the shape.
pub(super) fn compose_setup_window_rasters(
    palette: &KeyPalette,
    geometry: PresentationGeometry,
    dial_count: u8,
) -> Result<Vec<ComposedSlot>, DeckError> {
    let keys = geometry
        .key_columns
        .checked_mul(geometry.key_rows)
        .ok_or(DeckError::OutsideGeometry)?;
    let empty = |kind: SlotKind, index: u16, raster: Option<Raster>| {
        Ok(ComposedSlot {
            invalid: None,
            kind,
            index: u8::try_from(index).map_err(|_| DeckError::OutsideGeometry)?,
            control_id: None,
            state_index: None,
            raster,
            publication_raster: None,
            presentation: None,
            plugin_presentation: None,
            suppress_write: false,
            touch_points: None,
            scroll_key: None,
        })
    };
    let mut slots = (0..keys)
        .map(|index| empty(SlotKind::Key, index, None))
        .collect::<Result<Vec<_>, DeckError>>()?;
    let dial_width = u32::from(geometry.strip_width) / u32::from(geometry.dial_segments.max(1));
    let dial_height = u32::from(geometry.strip_height);
    for index in 0..u16::from(dial_count) {
        let raster = if index < geometry.dial_segments {
            Some(strip_ground(palette, dial_width, dial_height)?)
        } else {
            None
        };
        slots.push(empty(SlotKind::Dial, index, raster)?);
    }
    Ok(slots)
}

pub(super) fn strip_ground(
    palette: &KeyPalette,
    width: u32,
    height: u32,
) -> Result<Raster, DeckError> {
    let ground = palette.background_deep;
    Raster::filled(
        width,
        height,
        Rgba::new(ground.red, ground.green, ground.blue, u8::MAX),
    )
    .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))
}

#[expect(
    clippy::too_many_arguments,
    reason = "screensaver composition joins policy, artwork, geometry and clock inputs"
)]
pub(super) fn compose_screensaver_rasters(
    target_palette: &ArtworkPalette,
    wordmark: myxstream_core::skin::Color,
    images: &dyn SlotImageResolver,
    brand: Option<&BrandMark>,
    page_strip: Option<&Raster>,
    snapshot: &Snapshot,
    device_id: &myxstream_core::values::Id,
    geometry: PresentationGeometry,
    clock: &dyn RuntimeClock,
    wall_now: &Timestamp,
) -> Result<Vec<ComposedSlot>, DeckError> {
    use myxstream_deck_model::codec::values::Fit as StoredFit;

    let settings = snapshot
        .settings
        .get(device_id)
        .map(myxstream_deck_model::codec::device_settings::DeviceSettingsDocument::settings)
        .ok_or(DeckError::NothingLive)?;
    let saver = &settings.screensaver;
    let (columns, rows) = (geometry.key_columns, geometry.key_rows);
    let wall_pixels = u32::from(geometry.key_width)
        .saturating_mul(u32::from(columns))
        .max(u32::from(geometry.key_height).saturating_mul(u32::from(rows)))
        .max(1);
    let key_asset = saver
        .asset
        .as_ref()
        .and_then(|asset| images.resolve(asset.as_str(), wall_pixels));
    let strip_asset = saver.touch_asset.as_ref().and_then(|asset| {
        images.resolve(
            asset.as_str(),
            if geometry.strip_width != 0 {
                u32::from(geometry.strip_width)
            } else {
                wall_pixels
            },
        )
    });
    let clock_only = saver
        .source_id
        .as_ref()
        .is_some_and(|source| source.as_str() == "clock")
        && key_asset.is_none();
    let art = artwork_palette_background(target_palette, saver.background.rgb());
    let source_palette = saver.source_id.as_ref().and_then(|source| {
        is_builtin_screensaver(source.as_str())
            .then_some(())
            .and(saver.asset_theme_id.as_ref())
            .and_then(|theme| packaged_screensaver_palette(theme.as_str()))
    });
    let frame = if key_asset.is_none() && !clock_only {
        render_brand_presentation(
            geometry,
            brand.ok_or(DeckError::ArtworkUnavailable)?,
            &art,
            wordmark,
        )
    } else {
        render_screensaver_presentation(
            geometry,
            ScreensaverPoster {
                key_wall: key_asset.as_deref(),
                strip: strip_asset.as_deref(),
                fit: match saver.effective_fit() {
                    StoredFit::Fit => FitMode::Fit,
                    StoredFit::Fill => FitMode::Fill,
                    StoredFit::Stretch => FitMode::Stretch,
                    StoredFit::Tile => FitMode::Tile,
                    StoredFit::Center => FitMode::Center,
                },
                source_palette: source_palette.as_ref(),
                target_palette: source_palette.as_ref().map(|_| target_palette),
                background: saver.background.rgb(),
                brand,
                page_strip,
                clock: saver.source_id.as_ref().and_then(|source| {
                    (is_builtin_screensaver(source.as_str()) || source.as_str() == "clock")
                        .then(|| clock.face_time_at(None, wall_now))
                }),
                clock_backdrop: !clock_only,
            },
            &art,
        )
    }
    .map_err(|_| DeckError::Render(RenderFailure::ScreensaverComposition))?;
    presentation_slots(frame)
}

pub(super) fn screensaver_keeps_page_strip(
    snapshot: &Snapshot,
    device_id: &myxstream_core::values::Id,
) -> bool {
    snapshot.settings.get(device_id).is_some_and(|document| {
        document
            .settings()
            .screensaver
            .source_id
            .as_ref()
            .is_some_and(|source| source.as_str() == "clock")
    })
}

pub(super) fn page_strip_from_slots(
    class: ModelClass,
    palette: &KeyPalette,
    slots: &[ComposedSlot],
) -> Result<Option<Raster>, DeckError> {
    let Some(touch) = class.touchscreen() else {
        return Ok(None);
    };
    let mut bytes = Raster::filled(
        u32::from(touch.width),
        u32::from(touch.height),
        Rgba::new(
            palette.background_deep.red,
            palette.background_deep.green,
            palette.background_deep.blue,
            255,
        ),
    )
    .map_err(|_| DeckError::Render(RenderFailure::PageStripComposition))?
    .into_rgba8();
    let segment_width = u32::from(touch.width) / u32::from(class.dial_count().max(1));
    for slot in slots.iter().filter(|slot| slot.kind == SlotKind::Dial) {
        let Some(raster) = slot.raster.as_ref() else {
            continue;
        };
        let left = u32::from(slot.index).saturating_mul(segment_width);
        let copy_width = raster
            .width()
            .min(u32::from(touch.width).saturating_sub(left));
        let copy_height = raster.height().min(u32::from(touch.height));
        for row in 0..copy_height {
            let source = usize::try_from(row.saturating_mul(raster.width()).saturating_mul(4))
                .map_err(|_| DeckError::Render(RenderFailure::PageStripComposition))?;
            let target = usize::try_from(
                (row.saturating_mul(u32::from(touch.width))
                    .saturating_add(left))
                .saturating_mul(4),
            )
            .map_err(|_| DeckError::Render(RenderFailure::PageStripComposition))?;
            let count = usize::try_from(copy_width.saturating_mul(4))
                .map_err(|_| DeckError::Render(RenderFailure::PageStripComposition))?;
            let source = raster
                .as_rgba8()
                .get(source..source + count)
                .ok_or(DeckError::Render(RenderFailure::PageStripComposition))?;
            bytes
                .get_mut(target..target + count)
                .ok_or(DeckError::Render(RenderFailure::PageStripComposition))?
                .copy_from_slice(source);
        }
    }
    Raster::from_rgba8(u32::from(touch.width), u32::from(touch.height), bytes)
        .map(Some)
        .map_err(|_| DeckError::Render(RenderFailure::PageStripComposition))
}

pub(super) fn is_builtin_screensaver(source: &str) -> bool {
    matches!(
        source,
        "decrypt"
            | "rain"
            | "beams"
            | "synthgrid"
            | "waves"
            | "burn"
            | "matrix"
            | "blackhole"
            | "spotlights"
            | "vhstape"
    )
}

pub(super) fn wall_redraw_delay_at(period: Duration, now: &Timestamp) -> Option<Duration> {
    const LATE_NANOS: i128 = 50_000_000;
    const FLOOR_NANOS: i128 = 100_000_000;

    let period = i128::try_from(period.as_nanos()).ok()?;
    let now = now.get().as_datetime().unix_timestamp_nanos();
    let delay = (period + LATE_NANOS - now.rem_euclid(period)).max(FLOOR_NANOS);
    u64::try_from(delay).ok().map(Duration::from_nanos)
}

/// Bundled and clock screensavers redraw just after the next minute
/// boundary, never with a sub-100 ms busy deadline.
pub(super) fn screensaver_refresh_interval_at(
    snapshot: &Snapshot,
    device_id: &myxstream_core::values::Id,
    wall_now: &Timestamp,
) -> Option<Duration> {
    let source = snapshot
        .settings
        .get(device_id)?
        .settings()
        .screensaver
        .source_id
        .as_ref()?;
    if !is_builtin_screensaver(source.as_str()) && source.as_str() != "clock" {
        return None;
    }
    wall_redraw_delay_at(Duration::from_secs(60), wall_now)
}

/// Frozen palettes of the packaged screensaver artwork. The
/// `asset_theme_id` gate prevents a custom asset that reuses a built-in
/// source id from being recoloured as package-owned art.
pub(super) fn packaged_screensaver_palette(theme: &str) -> Option<ArtworkPalette> {
    myxstream_artwork::packaged::palette(theme)
}

pub(super) fn artwork_palette_background(
    palette: &ArtworkPalette,
    background: myxstream_core::skin::Color,
) -> ArtworkPalette {
    let roles = [
        ArtworkRole::Background,
        ArtworkRole::BackgroundDeeper,
        ArtworkRole::Foreground,
        ArtworkRole::ForegroundBright,
        ArtworkRole::Accent,
        ArtworkRole::Dim,
        ArtworkRole::Red,
        ArtworkRole::Orange,
        ArtworkRole::Yellow,
        ArtworkRole::Cyan,
        ArtworkRole::Hot,
    ]
    .into_iter()
    .filter_map(|role| {
        (role == ArtworkRole::Background)
            .then_some((role, background))
            .or_else(|| palette.color(role).map(|color| (role, color)))
    });
    ArtworkPalette::new(roles, palette.ramp_colors().iter().flatten().copied())
}

#[cfg(any(test, feature = "bench"))]
pub(super) fn artwork_tokens(
    keys: &KeyPalette,
    background: myxstream_core::skin::Color,
) -> myxstream_core::skin::DeckArtworkTokens {
    myxstream_core::skin::DeckArtworkTokens {
        background,
        background_deeper: keys.background_deep,
        foreground: keys.foreground_bright,
        foreground_bright: keys.foreground_bright,
        accent: keys.cyan,
        dim: keys.surface,
        red: keys.red,
        orange: keys.orange,
        yellow: keys.yellow,
        cyan: keys.cyan,
    }
}

pub(super) fn presentation_time_at(
    presentation: Option<&NativePresentation>,
    clock: &dyn RuntimeClock,
    wall_now: &Timestamp,
) -> FaceTime {
    let zone = match presentation.and_then(|presentation| presentation.face.as_ref()) {
        Some(myxstream_actions::presentation::NativeFace::Clock(face)) => face.zone.as_deref(),
        Some(myxstream_actions::presentation::NativeFace::WorldClock(face)) => face.zone.as_deref(),
        _ => None,
    };
    clock.face_time_at(zone, wall_now)
}

pub(super) fn clock_presentation_at(
    presentation: Arc<NativePresentation>,
    wall_now: &Timestamp,
) -> Arc<NativePresentation> {
    let has_timer = matches!(presentation.face.as_ref(), Some(NativeFace::Clock(face)) if face.timer.is_some())
        || presentation
            .key_composition
            .as_ref()
            .is_some_and(|composition| match composition {
                KeyComposition::Wheel { child } => child.as_deref().is_some_and(key_face_has_timer),
                KeyComposition::Trigger { slots, .. } => slots
                    .iter()
                    .filter_map(Option::as_deref)
                    .any(key_face_has_timer),
            });
    if !has_timer {
        return presentation;
    }
    let mut presentation = (*presentation).clone(); // clone: this pass owns its derived timer captions.
    if let Some(face) = presentation.face.as_mut() {
        update_timer_face(face, wall_now);
    }
    if let Some(composition) = presentation.key_composition.as_mut() {
        match composition {
            KeyComposition::Wheel { child } => {
                if let Some(child) = child.as_deref_mut()
                    && let Some(face) = child.face.as_mut()
                {
                    update_timer_face(face, wall_now);
                }
            }
            KeyComposition::Trigger { slots, .. } => {
                for child in slots.iter_mut().filter_map(Option::as_deref_mut) {
                    if let Some(face) = child.face.as_mut() {
                        update_timer_face(face, wall_now);
                    }
                }
            }
        }
    }
    Arc::new(presentation)
}

pub(super) fn key_face_has_timer(face: &KeyFacePresentation) -> bool {
    matches!(face.face.as_ref(), Some(NativeFace::Clock(face)) if face.timer.is_some())
}

pub(super) fn update_timer_face(face: &mut NativeFace, wall_now: &Timestamp) {
    let NativeFace::Clock(face) = face else {
        return;
    };
    let Some(timer) = face.timer else {
        return;
    };
    let now = wall_now.get().as_datetime().unix_timestamp_nanos();
    let deadline = i128::from(timer.deadline_unix_millis).saturating_mul(1_000_000);
    let remaining = deadline.saturating_sub(now).max(0);
    let seconds = remaining.saturating_add(999_999_999) / 1_000_000_000;
    let minutes = seconds / 60;
    let seconds = seconds % 60;
    face.label = format!("TIMER {minutes}:{seconds:02}");
}

pub(super) fn selected_presentation_state(
    control: Option<&stored::Control>,
    presentation: Option<&NativePresentation>,
    plugin: Option<&PluginPresentation>,
) -> Option<usize> {
    let control = control?;
    let state = presentation
        .map(|value| value.state)
        .or_else(|| plugin.map(|value| value.state))?;
    Some(usize::from(state).min(control.states.len().saturating_sub(1)))
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(super) use fixture_tests::{
    artwork_palette, compose_native_surfaces, presentation_time, screensaver_refresh_interval,
};
