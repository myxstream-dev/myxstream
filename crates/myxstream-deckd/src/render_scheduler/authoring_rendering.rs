//! Authoring rendering responsibilities.
//!
//! `members` covers contained action faces and option preview composition.

mod members;

#[cfg(test)]
pub(super) use members::bounded_contained_faces;
use members::{render_contained, render_options};

use std::collections::HashSet;

use myxstream_actions::{
    presentation::{LegacyFaceField, WheelFace},
    provider::ContainedFace,
};

use super::{
    ActionAvailability, ActionContract, Arc, ArtworkPalette, BoundedVec, ComposedSlot, DeckArt,
    DeckError, DeviceDescriptor, DialImage, Digest, FaceRead, FaceTime, InfobarFace, InfobarPage,
    InfobarPalette, JsonPointer, KeyImage, KeyPalette, LiveSlot, LiveTouchPoints, NativeFace,
    NativePresentation, Patch, PresentationGeometry, Raster, RenderFailure, RenderFuture,
    RenderScheduler, RenderSeam, RenderSlot, Renderer, Rgba, RuntimeClock, SlotImageResolver,
    SlotKind, Snapshot, TouchBrightness, View, authoring, compose_presented,
    compose_presented_over, dial_over_strip, encode_preview_png, engine_authoring, fingerprint,
    infobar_touch_tint, isolate_slot_face, live_slot, mark_empty_dial_container, member_state,
    missing_presentation, page_backgrounds, png_dial, png_key, presentation_geometry,
    presentation_time_at, presentation_yields_ground, selected_presentation_state, stored,
    touch_brightness, touch_light_colour,
};
use crate::engine::actions::nested_controls;

/// Read the provider's resting observations and propagate them through the
/// placed tree before the preview is drawn.
pub(super) fn preview_attention<'a>(
    actions: &dyn ActionContract,
    device: &str,
    controls: impl IntoIterator<Item = &'a stored::Control>,
) -> HashSet<String> {
    let mut pending = controls.into_iter().collect::<Vec<_>>();
    let mut tree = Vec::new();
    while let Some(control) = pending.pop() {
        pending.extend(nested_controls(control));
        tree.push(control);
    }
    let mut attention = HashSet::new();
    for control in tree.into_iter().rev() {
        if actions.authoring_target_unavailable(device, control)
            || nested_controls(control)
                .iter()
                .any(|child| attention.contains(child.id.as_str()))
        {
            attention.insert(control.id.as_str().to_owned());
        }
    }
    attention
}

fn mark_attention(presentation: &mut Option<NativePresentation>, attention: bool) {
    if attention {
        presentation
            .get_or_insert_with(|| NativePresentation {
                available: true,
                ..NativePresentation::default()
            })
            .target_unavailable = true;
    }
}

impl RenderSeam for RenderScheduler {
    fn preview_icon(
        &self,
        image: &stored::StateImage,
    ) -> RenderFuture<'_, myxstream_ipc::dto::deck::values::IconPreview> {
        let images = Arc::clone(&self.images); // clone: the blocking preview owns the production asset resolver.
        let renderer = Arc::clone(&self.renderer); // clone: the blocking preview shares the renderer.
        let palette = self
            .composition_theme_for_choice(self.palette_choice())
            .theme
            .keys;
        // clone: the blocking preview owns the reference it composes.
        let image = image.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                // A theme glyph is the deck's glyph state at 72 px in the
                // active theme; a verified stored
                // asset is thumbnailed to at most 72 px (`includePreviews`).
                // Each is PNG encoded.
                let raster = if image.as_str().starts_with("glyph:") {
                    Arc::new(glyph_icon_preview(
                        renderer.as_ref(),
                        &palette,
                        images.as_ref(),
                        image,
                    )?)
                } else {
                    images
                        .resolve(image.as_str(), 72)
                        .ok_or(DeckError::Render(RenderFailure::MissingPreviewAsset))?
                };
                let png = encode_preview_png(&raster)
                    .map_err(|_| DeckError::Render(RenderFailure::PreviewEncoding))?;
                myxstream_ipc::dto::deck::values::IconPreview::from_png(png)
                    .map_err(|_| DeckError::Render(RenderFailure::PreviewEncoding))
            })
            .await
            .map_err(|_| DeckError::Internal("icon preview worker failed"))?
        })
    }

    fn preview_page(
        &self,
        snapshot: Arc<Snapshot>,
        params: authoring::PreviewPageParams,
        actions: Arc<dyn ActionContract>,
    ) -> RenderFuture<'_, authoring::PreviewPageResult> {
        let renderer = Arc::clone(&self.renderer); // clone: the blocking preview job shares the renderer.
        let choice = self.palette_choice();
        let theme = self.composition_theme_for_choice(choice).theme;
        let palette = theme.keys;
        let art_palette = theme.art_palette;
        let art = theme.art;
        let images = Arc::clone(&self.images); // clone: the blocking preview job shares the image resolver.
        let clock = self.preview_clock.clone(); // clone: the blocking preview job shares the wall clock.
        let action_availability = Arc::clone(&self.action_availability); // clone: the blocking preview shares the live package snapshot.
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                render_page(
                    renderer.as_ref(),
                    &palette,
                    &art_palette,
                    art,
                    images.as_ref(),
                    &snapshot,
                    params,
                    clock.as_deref(),
                    actions.as_ref(),
                    action_availability.as_ref(),
                )
            })
            .await
            .map_err(|_| DeckError::Internal("preview render worker failed"))?
        })
    }

    fn preview_contained(
        &self,
        snapshot: Arc<Snapshot>,
        params: authoring::PreviewContainedParams,
        actions: Arc<dyn ActionContract>,
    ) -> RenderFuture<'_, authoring::PreviewContainedResult> {
        // clone: the blocking render worker owns its renderer handle.
        let renderer = Arc::clone(&self.renderer);
        let choice = self.palette_choice();
        let theme = self.composition_theme_for_choice(choice).theme;
        let palette = theme.keys;
        let art_palette = theme.art_palette;
        let art = theme.art;
        let images = Arc::clone(&self.images); // clone: the blocking render worker owns its image cache handle.
        let clock = self.preview_clock.clone(); // clone: the blocking render worker owns its optional clock.
        let action_availability = Arc::clone(&self.action_availability); // clone: the worker owns its availability snapshot handle.
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                render_contained(
                    renderer.as_ref(),
                    &palette,
                    &art_palette,
                    art,
                    images.as_ref(),
                    &snapshot,
                    params,
                    clock.as_deref(),
                    actions.as_ref(),
                    action_availability.as_ref(),
                )
            })
            .await
            .map_err(|_| DeckError::Internal("contained preview render worker failed"))?
        })
    }

    fn preview_options(
        &self,
        snapshot: Arc<Snapshot>,
        params: authoring::PreviewOptionsParams,
        actions: Arc<dyn ActionContract>,
    ) -> RenderFuture<'_, authoring::PreviewOptionsResult> {
        let renderer = Arc::clone(&self.renderer); // clone: the blocking preview job shares the renderer.
        let choice = self.palette_choice();
        let theme = self.composition_theme_for_choice(choice).theme;
        let palette = theme.keys;
        let art_palette = theme.art_palette;
        let art = theme.art;
        let images = Arc::clone(&self.images); // clone: the blocking preview job shares the image resolver.
        let clock = self.preview_clock.clone(); // clone: the blocking preview job shares the wall clock.
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                render_options(
                    renderer.as_ref(),
                    &palette,
                    (&art_palette, art),
                    images.as_ref(),
                    &snapshot,
                    params,
                    clock.as_deref(),
                    actions.as_ref(),
                )
            })
            .await
            .map_err(|_| DeckError::Internal("preview render worker failed"))?
        })
    }

    fn preview_key(
        &self,
        snapshot: Arc<Snapshot>,
        params: authoring::PreviewKeyParams,
        actions: Arc<dyn ActionContract>,
    ) -> RenderFuture<'_, authoring::PreviewKeyResult> {
        let renderer = Arc::clone(&self.renderer); // clone: the blocking preview job shares the renderer.
        let choice = self.palette_choice();
        let theme = self.composition_theme_for_choice(choice).theme;
        let palette = theme.keys;
        let art_palette = theme.art_palette;
        let art = theme.art;
        let images = Arc::clone(&self.images); // clone: the blocking preview job shares the image resolver.
        let clock = self.preview_clock.clone(); // clone: the blocking preview job shares the wall clock.
        let action_availability = Arc::clone(&self.action_availability); // clone: the blocking key preview shares the live package snapshot.
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                render_key(
                    renderer.as_ref(),
                    &palette,
                    &art_palette,
                    art,
                    images.as_ref(),
                    &snapshot,
                    params,
                    clock.as_deref(),
                    actions.as_ref(),
                    action_availability.as_ref(),
                )
            })
            .await
            .map_err(|_| DeckError::Internal("preview render worker failed"))?
        })
    }
}

/// A library icon's theme glyph (`glyph:<id>:<role>`) composed as the deck
/// composes a state showing it, at the 72 px preview size.
pub(super) fn glyph_icon_preview(
    renderer: &Renderer,
    palette: &KeyPalette,
    images: &dyn SlotImageResolver,
    image: stored::StateImage,
) -> Result<Raster, DeckError> {
    let state = stored::State {
        image,
        ..stored::State::default()
    };
    compose_presented(renderer, palette, images, 72, 72, &state, None, None, None)
}

/// The key image edge of a custom-grid virtual deck (96 × 96 key images);
/// the runtime's live geometry uses it too.
pub(crate) const VIRTUAL_GRID_KEY_PX: u16 = 96;

/// What a preview renders for one catalogue device, resolved as the live
/// path resolves it (`RuntimeConnection::presentation_geometry`):
/// hardware by its registry descriptor, a virtual deck of a model's shape
/// by that model's keys alone, and a custom-grid virtual deck by its grid
/// of 96 × 96 keys. Only the registry form can be unsupported.
#[derive(Clone, Copy, Debug)]
pub(super) enum PreviewShape {
    Registry {
        descriptor: &'static DeviceDescriptor,
        keys_only: bool,
    },
    Grid {
        columns: u16,
        rows: u16,
    },
}

impl PreviewShape {
    pub(super) fn of(device: &stored::Device) -> Result<Self, DeckError> {
        if device.virtual_device
            && let Some((columns, rows)) = device.descriptor_id.virtual_grid()
        {
            // An admitted grid is 1…8 by 1…8 (`descriptor_id`).
            let dimension = |value: usize| {
                u16::try_from(value)
                    .map_err(|_| DeckError::Internal("admitted virtual grid exceeds u16"))
            };
            return Ok(Self::Grid {
                columns: dimension(columns)?,
                rows: dimension(rows)?,
            });
        }
        let descriptor = device
            .descriptor_id
            .registry()
            .ok_or(DeckError::Unsupported)?;
        Ok(Self::Registry {
            descriptor,
            keys_only: device.virtual_device,
        })
    }

    /// The composition geometry; a deck without a display has none.
    pub(super) fn geometry(self) -> Result<PresentationGeometry, DeckError> {
        match self {
            Self::Grid { columns, rows } => Ok(PresentationGeometry {
                key_columns: columns,
                key_rows: rows,
                key_width: VIRTUAL_GRID_KEY_PX,
                key_height: VIRTUAL_GRID_KEY_PX,
                dial_segments: 0,
                strip_width: 0,
                strip_height: 0,
            }),
            Self::Registry {
                descriptor,
                keys_only,
            } => {
                let geometry = presentation_geometry(descriptor)?;
                Ok(if keys_only {
                    PresentationGeometry {
                        dial_segments: 0,
                        strip_width: 0,
                        strip_height: 0,
                        ..geometry
                    }
                } else {
                    geometry
                })
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "a page preview joins renderer, palettes, images, snapshot, request and clock for every surface"
)]
pub(super) fn render_page(
    renderer: &Renderer,
    palette: &KeyPalette,
    art_palette: &ArtworkPalette,
    art: DeckArt,
    images: &dyn SlotImageResolver,
    snapshot: &Snapshot,
    params: authoring::PreviewPageParams,
    clock: Option<&dyn RuntimeClock>,
    actions: &dyn ActionContract,
    action_availability: &ActionAvailability,
) -> Result<authoring::PreviewPageResult, DeckError> {
    let source = params.source.unwrap_or(View::Draft);
    let device_id = params.device_id.id();
    let action_device = myxstream_actions::DeviceId::new(device_id.as_str());
    let device = snapshot
        .catalog
        .state()
        .devices
        .get(device_id)
        // clone: the error owns the rejected request identifier.
        .ok_or_else(|| DeckError::UnknownDeck(params.device_id.clone()))?;
    let shape = PreviewShape::of(device)?;
    let layout = layout(snapshot, device_id, &params.profile_id, source)?;
    let mut page = layout
        .page(&params.page_id)
        .cloned()
        // clone: the error owns the rejected request identifier.
        .ok_or_else(|| DeckError::UnknownPage(params.page_id.clone()))?;
    match params.page_appearance {
        Patch::Absent => {}
        Patch::Clear => page.appearance = stored::Appearance::default(),
        Patch::Set(value) => page.appearance = crate::wire::appearance_from_input(value),
    }
    let geometry = shape.geometry()?;
    let mut backgrounds = page_backgrounds(&page, geometry, images, palette, art_palette, art)?;

    let override_slot = params.appearance;
    if let Some(appearance) = &override_slot
        && let Some(member) = appearance.member
    {
        preview_member_exists(&page, appearance.kind, appearance.index, member)?;
    }
    let attention = preview_attention(
        actions,
        device_id.as_str(),
        page.keys
            .iter()
            .chain(&page.dials)
            .filter_map(Option::as_deref),
    );
    let mut keys = Vec::with_capacity(page.keys.len());
    for (index, control) in page.keys.iter().enumerate() {
        let patch = override_slot.as_ref().filter(|appearance| {
            appearance.kind == SlotKind::Key
                && usize::try_from(appearance.index.get()).ok() == Some(index)
        });
        keys.push(render_control_key(
            renderer,
            palette,
            images,
            geometry.key_width.into(),
            geometry.key_height.into(),
            index,
            control.as_deref(),
            control.as_deref().and_then(|control| {
                let mut presentation =
                    preview_presentation(actions, control, Some(&action_device), None);
                mark_attention(&mut presentation, attention.contains(control.id.as_str()));
                presentation
            }),
            None,
            // clone: a render override is owned independently of the request.
            patch.map(|appearance| appearance.state.clone()),
            clock,
            backgrounds.keys.get_mut(index).and_then(Option::take),
            control
                .as_deref()
                .is_some_and(|control| action_availability.is_missing(control)),
        )?);
    }
    let segment_size = dial_segment_size(geometry);
    let mut dials = Vec::with_capacity(page.dials.len());
    for (index, control) in page.dials.iter().enumerate() {
        let Some((segment_width, segment_height)) = segment_size else {
            dials.push(None);
            continue;
        };
        let patch = override_slot.as_ref().filter(|appearance| {
            appearance.kind == SlotKind::Dial
                && usize::try_from(appearance.index.get()).ok() == Some(index)
        });
        dials.push(render_control_dial(
            renderer,
            palette,
            images,
            u32::from(segment_width),
            u32::from(segment_height),
            index,
            control.as_deref(),
            // clone: a render override is owned independently of the request.
            patch.map(|appearance| appearance.state.clone()),
            patch
                .and_then(|appearance| appearance.member)
                .and_then(|member| usize::try_from(member.get()).ok()),
            backgrounds.segments.get_mut(index).and_then(Option::take),
            clock,
            actions,
            Some(&action_device),
            action_availability,
            &attention,
        )?);
    }
    let infobar_palette = InfobarPalette::new(palette, art_palette);
    let infobar = preview_infobar(
        renderer,
        &infobar_palette,
        shape,
        &layout.pages,
        &page,
        clock,
        (actions, Some(&action_device)),
    )?;
    let infobar_touch_points = preview_touch_points(
        shape,
        touch_brightness(snapshot, device_id),
        &layout.pages,
        &page,
        &infobar_palette,
        actions,
        Some(&action_device),
    );
    Ok(authoring::PreviewPageResult {
        revision: snapshot.revision,
        device_id: params.device_id,
        catalog_revision: engine_authoring::catalog_revision(&snapshot.catalog)?,
        profile_id: params.profile_id,
        page_id: params.page_id,
        source,
        keys: BoundedVec::new(keys).map_err(|_| DeckError::PreviewTooLarge)?,
        dials: BoundedVec::new(dials).map_err(|_| DeckError::PreviewTooLarge)?,
        infobar,
        infobar_touch_points,
    })
}

/// `appearance.member` names a member of the Dial Stack on
/// that dial slot of the page; anything else is refused at its path.
pub(super) fn preview_member_exists(
    page: &stored::Page,
    kind: SlotKind,
    index: myxstream_ipc::dto::deck::common::SlotIndex,
    member: myxstream_ipc::dto::deck::authoring::MemberIndex,
) -> Result<(), DeckError> {
    let exists = kind == SlotKind::Dial
        && usize::try_from(index.get())
            .ok()
            .and_then(|index| page.dials.get(index))
            .and_then(|control| control.as_deref())
            .and_then(|control| control.dial_bank.as_ref())
            .zip(usize::try_from(member.get()).ok())
            .is_some_and(|(bank, member)| member < bank.members.len());
    if exists {
        Ok(())
    } else {
        Err(DeckError::InvalidParameter {
            path: JsonPointer::root().key("appearance").key("member"),
            reason: myxstream_ipc::error::Reason::UnknownValue,
        })
    }
}

pub(super) fn dial_segment_size(geometry: PresentationGeometry) -> Option<(u16, u16)> {
    (geometry.dial_segments != 0).then(|| {
        (
            geometry.strip_width / geometry.dial_segments,
            geometry.strip_height,
        )
    })
}

/// The face a page preview draws for an Infobar slot's control:
/// the face the control's provider describes from its stored
/// settings (deckd reads no action's settings), or none when its
/// provider describes no Infobar face.
pub(super) fn preview_infobar_face(
    control: &stored::Control,
    actions: &dyn ActionContract,
    device: Option<&myxstream_actions::DeviceId>,
) -> Option<InfobarFace> {
    if control.invalid_in_tree().is_some() {
        return None;
    }
    match actions.native_face(control, device)? {
        NativeFace::Infobar(face) => Some(face),
        _ => None,
    }
}

/// A blank Neo window: the window ground and nothing else.
pub(super) fn blank_window(size: [u16; 2], palette: &InfobarPalette) -> Result<Raster, DeckError> {
    let ground = palette.background();
    Raster::filled(
        u32::from(size[0]),
        u32::from(size[1]),
        Rgba::new(ground.red, ground.green, ground.blue, 255),
    )
    .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))
}

pub(super) fn invalid_window(
    renderer: &Renderer,
    size: [u16; 2],
    palette: &InfobarPalette,
) -> Result<Raster, DeckError> {
    renderer
        .render_infobar_diagnostic(size, "Invalid", palette)
        .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))
}

/// A page's Infobar slot rendered for a preview at the window's size: a
/// blank window for an empty slot, else its control's
/// face at the face's zone time, or `None` when no face can be drawn for
/// its control.
pub(super) fn infobar_preview_raster(
    renderer: &Renderer,
    palette: &InfobarPalette,
    size: [u16; 2],
    pages: &[stored::Page],
    page: &stored::Page,
    clock: &dyn RuntimeClock,
    authoring: (&dyn ActionContract, Option<&myxstream_actions::DeviceId>),
) -> Result<Option<Raster>, DeckError> {
    let (actions, device) = authoring;
    let Some(control) = page.infobar.as_deref() else {
        return blank_window(size, palette).map(Some);
    };
    if control.invalid_in_tree().is_some() {
        return invalid_window(renderer, size, palette).map(Some);
    }
    let Some(face) = preview_infobar_face(control, actions, device) else {
        return Ok(None);
    };
    let position = pages
        .iter()
        .position(|candidate| candidate.id == page.id)
        .unwrap_or(0);
    renderer
        .render_infobar(
            u32::from(size[0]),
            u32::from(size[1]),
            &face,
            InfobarPage {
                name: &page.display_name(position),
                position: position + 1,
                count: pages.len(),
            },
            clock.face_time(face.zone.as_deref()),
            palette,
        )
        .map(Some)
        .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))
}

/// One servable raster row of a composition: its slot and fingerprint.
pub(super) type ServableRaster = (SlotKind, u8, Digest, Arc<Raster>);

/// A profile's pages, empty when the profile is unknown.
pub(super) fn profile_pages<'a>(
    snapshot: &'a Snapshot,
    device_id: &myxstream_core::values::Id,
    profile_id: &myxstream_core::values::Id,
) -> &'a [stored::Page] {
    snapshot
        .catalog
        .state()
        .collections
        .get(device_id)
        .and_then(|collection| collection.profiles.get(profile_id))
        .map_or(&[], |profile| profile.layout.pages.as_slice())
}

/// The offline (known but disconnected) page's `infobar` live slot and its
/// servable raster, as a page preview draws it: a blank window under the
/// accent rule for an empty slot, or when no provider describes the
/// control's face.
pub(super) fn offline_infobar_slot(
    renderer: &Renderer,
    palette: &InfobarPalette,
    (descriptor, touch_brightness): (&DeviceDescriptor, TouchBrightness),
    (pages, page): (&[stored::Page], &stored::Page),
    clock: &dyn RuntimeClock,
    actions: &dyn ActionContract,
    device: Option<&myxstream_actions::DeviceId>,
) -> Result<Option<(LiveSlot, ServableRaster)>, DeckError> {
    let Some(size) = descriptor.window_size else {
        return Ok(None);
    };
    // A control no provider describes a face for (a plugin action) gets a
    // blank window under the accent rule, as the connected path draws a
    // provider fault.
    let raster = match infobar_preview_raster(
        renderer,
        palette,
        size,
        pages,
        page,
        clock,
        (actions, device),
    )? {
        Some(raster) => raster,
        None => blank_window(size, palette)?,
    };
    let digest = Digest::new(fingerprint(&raster).to_hex())
        .map_err(|_| DeckError::Render(RenderFailure::InvalidFingerprint))?;
    let control_id = page.infobar.as_ref().map(|control| control.id.clone()); // clone: LiveSlot owns the stored control identity.
    let face = page
        .infobar
        .as_deref()
        .and_then(|control| preview_infobar_face(control, actions, device));
    let touch_points = stored_touch_points(
        descriptor,
        touch_brightness,
        pages.len(),
        face.as_ref(),
        palette,
    );
    let slot = live_slot(
        ComposedSlot {
            invalid: page
                .infobar
                .as_deref()
                .and_then(super::live_rendering::invalid_issue),
            kind: SlotKind::Infobar,
            index: 0,
            presentation: control_id.as_ref().map(|_| {
                Arc::new(NativePresentation {
                    readout: Some(String::from("Offline")),
                    available: false,
                    ..NativePresentation::default()
                })
            }),
            control_id,
            state_index: None,
            raster: None,
            publication_raster: None,
            plugin_presentation: None,
            suppress_write: false,
            touch_points,
            scroll_key: None,
        },
        // clone: the raster-cache row and live slot share the digest.
        Some(digest.clone()),
    )?;
    Ok(Some((
        slot,
        (SlotKind::Infobar, 0, digest, Arc::new(raster)),
    )))
}

/// The touch points a deck with them lights for a page whose Infobar face
/// is `face`, described from stored settings (`None` lights the accent
/// rule), among `pages` pages, at the deck's touch light brightness.
/// The offline slot and the page preview
/// report them.
pub(super) fn stored_touch_points(
    descriptor: &DeviceDescriptor,
    touch_brightness: TouchBrightness,
    pages: usize,
    face: Option<&InfobarFace>,
    palette: &InfobarPalette,
) -> Option<LiveTouchPoints> {
    (descriptor.touch_keys > 0).then(|| {
        let tint = infobar_touch_tint(face, pages, palette);
        let [red, green, blue] =
            touch_light_colour([tint.red, tint.green, tint.blue], touch_brightness);
        LiveTouchPoints {
            rgb: myxstream_core::values::HexColor::from_skin(
                myxstream_core::skin::Color::from_channels(red, green, blue),
            ),
            lit: pages > 1,
        }
    })
}

/// A page preview's `infobarTouchPoints`: what the
/// deck would light for the previewed page, so a page plane deckd is not
/// showing draws the touch points of the revision it previews. Absent
/// wherever `infobar` is absent, and on a deck without touch points.
pub(super) fn preview_touch_points(
    shape: PreviewShape,
    touch_brightness: TouchBrightness,
    pages: &[stored::Page],
    page: &stored::Page,
    palette: &InfobarPalette,
    actions: &dyn ActionContract,
    device: Option<&myxstream_actions::DeviceId>,
) -> Option<LiveTouchPoints> {
    let PreviewShape::Registry {
        descriptor,
        keys_only: false,
    } = shape
    else {
        return None;
    };
    descriptor.window_size?;
    let face = page
        .infobar
        .as_deref()
        .and_then(|control| preview_infobar_face(control, actions, device));
    stored_touch_points(
        descriptor,
        touch_brightness,
        pages.len(),
        face.as_ref(),
        palette,
    )
}

/// A page preview's Infobar member (`infobar`):
/// absent unless a registry deck with a window shows the page, `null` when
/// no face can be drawn for the slot's control (or no clock is set), else
/// the face at the window's size and the face's zone time.
pub(super) fn preview_infobar(
    renderer: &Renderer,
    palette: &InfobarPalette,
    shape: PreviewShape,
    pages: &[stored::Page],
    page: &stored::Page,
    clock: Option<&dyn RuntimeClock>,
    authoring: (&dyn ActionContract, Option<&myxstream_actions::DeviceId>),
) -> Result<Patch<DialImage>, DeckError> {
    let PreviewShape::Registry {
        descriptor,
        keys_only: false,
    } = shape
    else {
        return Ok(Patch::Absent);
    };
    let Some(size) = descriptor.window_size else {
        return Ok(Patch::Absent);
    };
    let Some(clock) = clock else {
        return Ok(Patch::Clear);
    };
    match infobar_preview_raster(renderer, palette, size, pages, page, clock, authoring)? {
        Some(raster) => png_dial(&raster).map(Patch::Set),
        None => Ok(Patch::Clear),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "a key preview joins renderer, palettes, assets, snapshot, request and action face"
)]
pub(super) fn render_key(
    renderer: &Renderer,
    palette: &KeyPalette,
    art_palette: &ArtworkPalette,
    art: DeckArt,
    images: &dyn SlotImageResolver,
    snapshot: &Snapshot,
    params: authoring::PreviewKeyParams,
    clock: Option<&dyn RuntimeClock>,
    actions: &dyn ActionContract,
    action_availability: &ActionAvailability,
) -> Result<authoring::PreviewKeyResult, DeckError> {
    let source = params.source.unwrap_or(View::Draft);
    let device_id = params.device_id.id();
    let action_device = myxstream_actions::DeviceId::new(device_id.as_str());
    let device = snapshot
        .catalog
        .state()
        .devices
        .get(device_id)
        // clone: the error owns the rejected request identifier.
        .ok_or_else(|| DeckError::UnknownDeck(params.device_id.clone()))?;
    let shape = PreviewShape::of(device)?;
    let layout = layout(snapshot, device_id, &params.profile_id, source)?;
    let page = layout
        .page(&params.page_id)
        // clone: the error owns the rejected request identifier.
        .ok_or_else(|| DeckError::UnknownPage(params.page_id.clone()))?;
    let index = usize::try_from(params.index.get())
        .map_err(|_| DeckError::IndexOutOfRange(JsonPointer::root().key("index")))?;
    let control = page
        .keys
        .get(index)
        .ok_or_else(|| DeckError::IndexOutOfRange(JsonPointer::root().key("index")))?
        .as_deref()
        .ok_or(DeckError::EmptySlot)?;
    let state_index = usize::from(params.state_index.get());
    if state_index >= control.states.len() {
        return Err(DeckError::StateOutOfRange(
            JsonPointer::root().key("stateIndex"),
        ));
    }
    let geometry = shape.geometry()?;
    let attention = preview_attention(actions, device_id.as_str(), [control]);
    let mut presentation =
        preview_presentation(actions, control, Some(&action_device), Some(state_index));
    mark_attention(&mut presentation, attention.contains(control.id.as_str()));
    let title_size_limit = presentation
        .as_ref()
        .and_then(|presentation| presentation.face.as_ref())
        .and_then(|face| {
            myxstream_render::native_title_size(
                face,
                geometry.key_width.into(),
                geometry.key_height.into(),
            )
        })
        .and_then(|size| myxstream_ipc::types::Int::new(i64::from(size)));
    let image = render_control_key(
        renderer,
        palette,
        images,
        u32::from(geometry.key_width),
        u32::from(geometry.key_height),
        index,
        Some(control),
        presentation,
        Some(state_index),
        params.appearance,
        clock,
        page_backgrounds(page, geometry, images, palette, art_palette, art)?
            .keys
            .into_iter()
            .nth(index)
            .flatten(),
        action_availability.is_missing(control),
    )?;
    Ok(authoring::PreviewKeyResult {
        revision: snapshot.revision,
        device_id: params.device_id,
        catalog_revision: engine_authoring::catalog_revision(&snapshot.catalog)?,
        profile_id: params.profile_id,
        page_id: params.page_id,
        index: params.index,
        state_index: params.state_index,
        image,
        title_size_limit,
    })
}

pub(super) fn layout<'a>(
    snapshot: &'a Snapshot,
    device: &myxstream_core::values::Id,
    profile: &myxstream_core::values::Id,
    source: View,
) -> Result<&'a stored::Layout, DeckError> {
    let collection = snapshot
        .catalog
        .state()
        .collections
        .get(device)
        .ok_or(DeckError::NotPrepared)?;
    let committed = collection
        .profiles
        .get(profile)
        // clone: the error owns the rejected profile identifier.
        .ok_or_else(|| DeckError::UnknownProfile(profile.clone()))?;
    if source == View::Draft
        && let Some(draft) = snapshot
            .sessions
            .get(device)
            .and_then(|sessions| sessions.get(profile))
            .and_then(|session| session.draft.as_ref())
    {
        return Ok(draft);
    }
    Ok(&committed.layout)
}

#[expect(
    clippy::too_many_arguments,
    reason = "the preview slot keeps explicit renderer, geometry, override and background inputs"
)]
pub(super) fn render_control_key(
    renderer: &Renderer,
    palette: &KeyPalette,
    images: &dyn SlotImageResolver,
    width: u32,
    height: u32,
    index: usize,
    control: Option<&stored::Control>,
    mut presentation: Option<NativePresentation>,
    selected_state: Option<usize>,
    patch: Option<myxstream_ipc::dto::deck::layout::StatePatch>,
    clock: Option<&dyn RuntimeClock>,
    background: Option<Raster>,
    missing: bool,
) -> Result<Option<KeyImage>, DeckError> {
    let face = render_state(control, selected_state, patch).and_then(|mut state| {
        let invalid = control.is_some_and(|control| control.invalid_in_tree().is_some());
        if invalid && let Some(state) = state.as_mut() {
            presentation = Some(Arc::unwrap_or_clone(
                super::live_rendering::diagnostic_presentation(state, "Invalid"),
            ));
        } else if missing && let Some(state) = state.as_mut() {
            presentation = Some(Arc::unwrap_or_clone(missing_presentation(state)));
        }
        state
            .map(|state| {
                compose_presented(
                    renderer,
                    palette,
                    images,
                    width,
                    height,
                    &state,
                    presentation.as_ref(),
                    None,
                    clock.map(|clock| {
                        presentation_time_at(presentation.as_ref(), clock, &clock.now())
                    }),
                )
            })
            .transpose()
    });
    isolate_slot_face(
        renderer,
        palette,
        (width, height),
        RenderSlot {
            kind: SlotKind::Key,
            index,
            control: control.map(|value| value.id.as_str()),
        },
        background,
        face,
    )?
    .as_ref()
    .map(png_key)
    .transpose()
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the dial preview chooses its provider face and composes it over the resolved strip crop"
)]
pub(super) fn render_control_dial(
    renderer: &Renderer,
    palette: &KeyPalette,
    images: &dyn SlotImageResolver,
    width: u32,
    height: u32,
    index: usize,
    control: Option<&stored::Control>,
    patch: Option<myxstream_ipc::dto::deck::layout::StatePatch>,
    member: Option<usize>,
    background: Option<Raster>,
    clock: Option<&dyn RuntimeClock>,
    actions: &dyn ActionContract,
    device: Option<&myxstream_actions::DeviceId>,
    availability: &ActionAvailability,
    attention: &HashSet<String>,
) -> Result<Option<DialImage>, DeckError> {
    let missing = control.is_some_and(|control| availability.is_missing(control));
    let key_composition =
        control
            .zip(device)
            .zip(u8::try_from(index).ok())
            .and_then(|((control, device), index)| {
                actions.key_composition_preview(
                    control,
                    device,
                    index,
                    &|child, container| availability.is_installed_container_child(child, container),
                    &|id| attention.contains(id),
                )
            });
    let composition = key_composition
        .is_none()
        .then(|| control.and_then(|control| actions.composition_preview(control, member)))
        .flatten();
    let member_missing = composition
        .as_ref()
        .is_some_and(|preview| availability.is_missing(preview.member));
    let visual_control = composition
        .as_ref()
        .map_or(control, |preview| Some(preview.member));
    let (mut presentation, selected) = dial_preview_presentation(actions, visual_control, device);
    let mut state = render_state(visual_control, selected, patch);
    if let (Some(control), Ok(Some(state))) = (visual_control, state.as_mut()) {
        apply_dial_face_contract(state, control, actions);
    }
    if let (Some(composition), Ok(Some(state))) = (composition.as_ref(), state.as_ref()) {
        let presentation = presentation.get_or_insert_with(NativePresentation::default);
        presentation.available = !member_missing;
        presentation.dial = Some(composition.position);
        presentation.member_state = Some(member_state(state));
        if member_missing {
            // A missing member keeps its own stored face and reads
            // `Missing`, as the deck draws it while that member is selected.
            presentation.readout = Some(String::from("Missing"));
            presentation.diagnostic = true;
        }
    }
    if let Some(key_composition) = key_composition {
        let presentation = presentation.get_or_insert_with(NativePresentation::default);
        presentation.available = !missing;
        presentation.key_composition = Some(key_composition);
    }
    if control.is_some_and(|control| actions.needs_setup(control)) {
        // A selected Dial Stack member supplies the visible face, but the
        // container remains incomplete while any of its children needs set-up.
        presentation
            .get_or_insert_with(NativePresentation::default)
            .needs_setup = true;
    }
    mark_attention(
        &mut presentation,
        control.is_some_and(|control| attention.contains(control.id.as_str())),
    );
    mark_empty_dial_container(visual_control, &mut presentation);
    if control.is_some_and(|control| control.invalid_in_tree().is_some())
        && let Ok(Some(state)) = state.as_mut()
    {
        presentation = Some(Arc::unwrap_or_clone(
            super::live_rendering::diagnostic_presentation(state, "Invalid"),
        ));
    } else if missing && let Ok(Some(state)) = state.as_mut() {
        presentation = Some(Arc::unwrap_or_clone(missing_presentation(state)));
    }
    let parent = render_state(control.filter(|_| composition.is_some()), None, None)?;
    let yields = parent
        .as_ref()
        .or(state.as_ref().ok().and_then(Option::as_ref))
        .is_some_and(|state| presentation_yields_ground(state, presentation.as_ref(), false));
    let (face, background) = dial_over_strip(background, yields, |wall| {
        state.and_then(|state| {
            state
                .map(|state| {
                    compose_presented_over(
                        renderer,
                        palette,
                        images,
                        SlotKind::Dial,
                        width,
                        height,
                        &state,
                        presentation.as_ref(),
                        None,
                        clock.map(|clock| {
                            presentation_time_at(presentation.as_ref(), clock, &clock.now())
                        }),
                        wall,
                        None,
                        None,
                        clock,
                    )
                })
                .transpose()
        })
    });
    isolate_slot_face(
        renderer,
        palette,
        (width, height),
        RenderSlot {
            kind: SlotKind::Dial,
            index,
            control: control.map(|value| value.id.as_str()),
        },
        background,
        face,
    )?
    .as_ref()
    .map(png_dial)
    .transpose()
}

fn dial_preview_presentation(
    actions: &dyn ActionContract,
    control: Option<&stored::Control>,
    device: Option<&myxstream_actions::DeviceId>,
) -> (Option<NativePresentation>, Option<usize>) {
    let needs_setup = control.is_some_and(|control| actions.needs_setup(control));
    let native = control.and_then(|control| {
        actions
            .native_face(control, device)
            .map(|face| NativePresentation {
                available: true,
                needs_setup,
                face: Some(face),
                ..NativePresentation::default()
            })
    });
    let selected = selected_presentation_state(control, native.as_ref(), None);
    let default_image = control.and_then(|control| {
        actions.default_image(
            control,
            selected.unwrap_or_else(|| usize::try_from(control.initial_state.get()).unwrap_or(0)),
        )
    });
    let presentation = (native.is_some() || default_image.is_some() || needs_setup).then(|| {
        let mut presentation = native.unwrap_or_default();
        presentation.available = true;
        presentation.needs_setup = needs_setup;
        presentation.default_image = default_image;
        presentation
    });
    (presentation, selected)
}

/// The native face a preview of `control` draws, with that state's manifest
/// default image. A preview of one state (`Some`) draws the face its
/// provider poses for that state; a page preview
/// (`None`) draws the live face at the authored initial state.
pub(super) fn preview_presentation(
    actions: &dyn ActionContract,
    control: &stored::Control,
    device: Option<&myxstream_actions::DeviceId>,
    state: Option<usize>,
) -> Option<NativePresentation> {
    let face = match state {
        Some(state) => actions.native_face_at(control, device, state),
        None => actions.native_face(control, device),
    };
    let state = state
        .or_else(|| usize::try_from(control.initial_state.get()).ok())
        .unwrap_or(0);
    authoring_presentation(actions, control, state, face)
}

fn authoring_presentation(
    actions: &dyn ActionContract,
    control: &stored::Control,
    state: usize,
    face: Option<NativeFace>,
) -> Option<NativePresentation> {
    let default_image = actions.default_image(control, state);
    let needs_setup = actions.needs_setup(control);
    (face.is_some() || default_image.is_some() || needs_setup).then_some(NativePresentation {
        available: true,
        needs_setup,
        face,
        default_image,
        ..NativePresentation::default()
    })
}

pub(super) fn offline_authoring_presentation(
    control: &stored::Control,
    actions: &dyn ActionContract,
    device: Option<&myxstream_actions::DeviceId>,
    target_unavailable: bool,
) -> NativePresentation {
    NativePresentation {
        state: u16::try_from(control.initial_state.get()).unwrap_or(0),
        readout: Some(String::from("Offline")),
        available: false,
        needs_setup: actions.needs_setup(control),
        target_unavailable,
        face: actions.native_face(control, device),
        default_image: usize::try_from(control.initial_state.get())
            .ok()
            .and_then(|state| actions.default_image(control, state)),
        ..NativePresentation::default()
    }
}

/// Apply only the L1 fields an Encoder native-face contract reads. The
/// stored state remains untouched: this is the effective render state.
pub(super) fn apply_dial_face_contract(
    state: &mut stored::State,
    control: &stored::Control,
    actions: &dyn ActionContract,
) {
    let reads = actions.face_reads(control);
    state.background_colour = LegacyFaceField::for_control(
        super::stored_controller(control.controller),
        reads.is_some(),
        WheelFace::Card,
    )
    .background(state.background_colour, false);
    if reads.is_some_and(|reads| !reads.contains(&FaceRead::Image)) {
        state.show_image = true;
    }
}

pub(super) fn render_state(
    control: Option<&stored::Control>,
    selected_state: Option<usize>,
    patch: Option<myxstream_ipc::dto::deck::layout::StatePatch>,
) -> Result<Option<stored::State>, DeckError> {
    let Some(control) = control else {
        return Ok(None);
    };
    let index = selected_state
        .or_else(|| usize::try_from(control.initial_state.get()).ok())
        .ok_or_else(|| DeckError::StateOutOfRange(JsonPointer::root().key("stateIndex")))?;
    let mut state = control
        .states
        .get(index)
        .cloned()
        .ok_or_else(|| DeckError::StateOutOfRange(JsonPointer::root().key("stateIndex")))?;
    if let Some(patch) = patch {
        state = crate::wire::state_from_input(patch, state)
            .map_err(|_| DeckError::Internal("admitted preview state did not convert"))?;
    }
    Ok(Some(state))
}
