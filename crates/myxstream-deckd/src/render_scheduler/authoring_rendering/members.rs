//! Contained action faces and option preview composition.

use super::{
    ActionAvailability, ActionContract, ArtworkPalette, BoundedVec, ContainedFace, DeckArt,
    DeckError, DialImage, FaceTime, InfobarPage, InfobarPalette, JsonPointer, KeyPalette,
    NativeFace, NativePresentation, PresentationGeometry, PreviewShape, Raster, RenderFailure,
    RenderSlot, Renderer, RuntimeClock, SlotImageResolver, SlotKind, Snapshot, View,
    apply_dial_face_contract, authoring, authoring_presentation, compose_presented_over,
    dial_over_strip, isolate_slot_face, layout, mark_attention, member_state, page_backgrounds,
    png_dial, presentation_time_at, presentation_yields_ground, preview_attention, render_state,
    selected_presentation_state, stored,
};

/// Compose every stored contained action once, in stored
/// order, through the parent container provider's face hook.
pub(in super::super) const PREVIEW_CONTAINED_MAX_BYTES: usize = 4 * 1024 * 1024;

pub(in super::super) fn bounded_contained_faces(
    faces: Vec<Option<DialImage>>,
) -> Result<BoundedVec<Option<DialImage>, 0, 64>, DeckError> {
    let bytes = faces
        .iter()
        .filter_map(Option::as_ref)
        .map(|face| face.png().len())
        .try_fold(0_usize, usize::checked_add)
        .ok_or(DeckError::PreviewTooLarge)?;
    if bytes > PREVIEW_CONTAINED_MAX_BYTES {
        return Err(DeckError::PreviewTooLarge);
    }
    BoundedVec::new(faces).map_err(|_| DeckError::PreviewTooLarge)
}

#[expect(
    clippy::too_many_arguments,
    reason = "a contained preview joins renderer, palettes, assets, snapshot, clock and provider policy"
)]
pub(in super::super) fn render_contained(
    renderer: &Renderer,
    palette: &KeyPalette,
    art_palette: &ArtworkPalette,
    art: DeckArt,
    images: &dyn SlotImageResolver,
    snapshot: &Snapshot,
    params: authoring::PreviewContainedParams,
    clock: Option<&dyn RuntimeClock>,
    actions: &dyn ActionContract,
    action_availability: &ActionAvailability,
) -> Result<authoring::PreviewContainedResult, DeckError> {
    let params = params.into_parts();
    let source = params.source.unwrap_or(View::Draft);
    let device_id = params.device_id.id();
    let device = snapshot
        .catalog
        .state()
        .devices
        .get(device_id)
        // clone: the error owns the validated id while params remains in use.
        .ok_or_else(|| DeckError::UnknownDeck(params.device_id.clone()))?;
    let shape = PreviewShape::of(device)?;
    let geometry = shape.geometry()?;
    let layout = layout(snapshot, device_id, &params.profile_id, source)?;
    let page = layout
        .page(&params.page_id)
        // clone: the error owns the page id while params remains in use.
        .ok_or_else(|| DeckError::UnknownPage(params.page_id.clone()))?;
    let outside = || DeckError::IndexOutOfRange(JsonPointer::root().key("index"));
    let index = usize::try_from(params.index.get()).map_err(|_| outside())?;
    let slot = match params.kind {
        SlotKind::Key => page.keys.get(index).ok_or_else(outside)?,
        SlotKind::Dial => page
            .dials
            .get(index)
            .filter(|_| index < usize::from(geometry.dial_segments))
            .ok_or_else(outside)?,
        SlotKind::Infobar => return Err(outside()),
    };
    let container = slot.as_deref().ok_or(DeckError::EmptyControl)?;
    if !actions.is_container(container) {
        return Err(DeckError::InvalidParameter {
            path: JsonPointer::root().key("index"),
            reason: myxstream_ipc::error::Reason::UnknownValue,
        });
    }
    let attention = preview_attention(actions, device_id.as_str(), [container]);
    let members = container.dial_bank.as_ref().map(|bank| &bank.members);
    let children = members.unwrap_or(&container.children);
    let container_state = render_state(
        (params.kind == SlotKind::Dial).then_some(container),
        None,
        None,
    )?;
    let backgrounds = page_backgrounds(page, geometry, images, palette, art_palette, art)?;
    let mut faces = Vec::with_capacity(children.len());
    let pages = layout
        .pages
        .iter()
        .map(|page| page.id.as_str())
        .collect::<Vec<_>>();
    for child in children {
        if action_availability.is_missing(child) {
            faces.push(None);
            continue;
        }
        let (kind, size, background) = match child.controller {
            myxstream_deck_model::containers::Controller::Keypad => (
                SlotKind::Key,
                (
                    u32::from(geometry.key_width),
                    u32::from(geometry.key_height),
                ),
                backgrounds.keys.get(index).cloned().flatten(),
            ),
            myxstream_deck_model::containers::Controller::Encoder => (
                SlotKind::Dial,
                (
                    u32::from(geometry.strip_width / geometry.dial_segments.max(1)),
                    u32::from(geometry.strip_height),
                ),
                backgrounds.segments.get(index).cloned().flatten(),
            ),
            myxstream_deck_model::containers::Controller::Neo => {
                faces.push(None);
                continue;
            }
        };
        let raster = contained_action_raster(
            renderer,
            palette,
            images,
            kind,
            size,
            index,
            child,
            background,
            container_state.as_ref(),
            actions.contained_face(container, child, &pages),
            clock,
            actions,
            attention.contains(child.id.as_str()),
        )?;
        faces.push(raster.as_ref().map(png_dial).transpose()?);
    }
    Ok(authoring::PreviewContainedResult {
        revision: snapshot.revision,
        profile_id: params.profile_id,
        page_id: params.page_id,
        kind: params.kind,
        index: params.index,
        faces: bounded_contained_faces(faces)?,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "one contained face keeps its explicit controller geometry, wall and provider inputs"
)]
fn contained_action_raster(
    renderer: &Renderer,
    palette: &KeyPalette,
    images: &dyn SlotImageResolver,
    kind: SlotKind,
    size: (u32, u32),
    index: usize,
    control: &stored::Control,
    background: Option<Raster>,
    container_state: Option<&stored::State>,
    native: Option<ContainedFace>,
    clock: Option<&dyn RuntimeClock>,
    actions: &dyn ActionContract,
    attention: bool,
) -> Result<Option<Raster>, DeckError> {
    let selected = usize::try_from(control.initial_state.get()).unwrap_or(0);
    let (face, time, readout) = native.map_or((None, None, None), |preview| {
        let time = preview.local_time.map(|timestamp| {
            let local = timestamp.as_datetime();
            FaceTime::new(
                local.hour(),
                local.minute(),
                local.second(),
                local.day(),
                local.weekday().number_days_from_monday(),
            )
            .with_month(u8::from(local.month()))
        });
        (Some(preview.face), time, preview.readout)
    });
    let mut presentation = authoring_presentation(actions, control, selected, face);
    mark_attention(&mut presentation, attention);
    if let Some(presentation) = &mut presentation {
        presentation.readout = readout;
        presentation.readout_live = presentation.readout.is_some();
    }
    let mut state = render_state(Some(control), Some(selected), None)?;
    if let Some(state) = state.as_mut() {
        state.title = stored::StateText::empty();
    }
    if kind == SlotKind::Dial
        && let Some(state) = state.as_mut()
    {
        apply_dial_face_contract(state, control, actions);
        if container_state.is_some() {
            presentation
                .get_or_insert_with(|| NativePresentation {
                    available: true,
                    ..NativePresentation::default()
                })
                .member_state = Some(member_state(state));
        }
    }
    let compose = |wall: Option<&Raster>| {
        state
            .as_ref()
            .map(|state| {
                compose_presented_over(
                    renderer,
                    palette,
                    images,
                    kind,
                    size.0,
                    size.1,
                    state,
                    presentation.as_ref(),
                    None,
                    time,
                    wall,
                    None,
                    None,
                    clock,
                )
            })
            .transpose()
    };
    let (face, background) = if kind == SlotKind::Dial {
        let yields = container_state
            .or(state.as_ref())
            .is_some_and(|state| presentation_yields_ground(state, presentation.as_ref(), false));
        dial_over_strip(background, yields, compose)
    } else {
        (compose(None), background)
    };
    let face = face?;
    isolate_slot_face(
        renderer,
        palette,
        size,
        RenderSlot {
            kind,
            index,
            control: Some(control.id.as_str()),
        },
        background,
        Ok(face),
    )
}

/// Resolves the direct child selected for contained option previews.
pub(in super::super) fn option_preview_control<'a>(
    parent: &'a stored::Control,
    child_id: Option<&myxstream_ipc::types::Id>,
) -> Result<&'a stored::Control, DeckError> {
    let Some(child_id) = child_id else {
        return Ok(parent);
    };
    parent
        .children
        .iter()
        .chain(parent.dial_bank.iter().flat_map(|bank| bank.members.iter()))
        .find(|child| child.id == *child_id)
        .ok_or_else(|| DeckError::InvalidParameter {
            path: JsonPointer::root().key("childId"),
            reason: myxstream_ipc::error::Reason::UnknownValue,
        })
}

pub(in super::super) fn option_preview_surface(
    requested: SlotKind,
    child_selected: bool,
    control: &stored::Control,
    geometry: PresentationGeometry,
    window: Option<[u16; 2]>,
) -> Result<(SlotKind, (u16, u16)), DeckError> {
    let kind = if child_selected {
        match control.controller {
            myxstream_deck_model::containers::Controller::Keypad => SlotKind::Key,
            myxstream_deck_model::containers::Controller::Encoder => SlotKind::Dial,
            myxstream_deck_model::containers::Controller::Neo => SlotKind::Infobar,
        }
    } else {
        requested
    };
    let size = match kind {
        SlotKind::Key => (geometry.key_width, geometry.key_height),
        SlotKind::Dial => (
            geometry.strip_width / geometry.dial_segments.max(1),
            geometry.strip_height,
        ),
        SlotKind::Infobar => window
            .map(|size| (size[0], size[1]))
            .ok_or_else(|| DeckError::IndexOutOfRange(JsonPointer::root().key("index")))?,
    };
    Ok((kind, size))
}

/// `deck.authoring.previewOptions`: per declared
/// option of the selected control's `optionPreview` select, the face its
/// provider describes with that option chosen and every other setting as it
/// is, composed at that control's own geometry in the live theme at deckd's
/// wall clock, as `previewPage` composes. deckd reads no action's settings.
#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "an option preview joins renderer, palettes, page background, images, snapshot, request, clock and actions"
)]
pub(in super::super) fn render_options(
    renderer: &Renderer,
    palette: &KeyPalette,
    (art_palette, art): (&ArtworkPalette, DeckArt),
    images: &dyn SlotImageResolver,
    snapshot: &Snapshot,
    params: authoring::PreviewOptionsParams,
    clock: Option<&dyn RuntimeClock>,
    actions: &dyn ActionContract,
) -> Result<authoring::PreviewOptionsResult, DeckError> {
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
    let position = layout
        .pages
        .iter()
        .position(|page| page.id == params.page_id)
        // clone: the error owns the rejected request identifier.
        .ok_or_else(|| DeckError::UnknownPage(params.page_id.clone()))?;
    let page = layout
        .pages
        .get(position)
        // clone: the error owns the rejected request identifier.
        .ok_or_else(|| DeckError::UnknownPage(params.page_id.clone()))?;
    let outside = || DeckError::IndexOutOfRange(JsonPointer::root().key("index"));
    let index = usize::try_from(params.index.get()).map_err(|_| outside())?;
    let geometry = shape.geometry()?;
    let window = match shape {
        PreviewShape::Registry {
            descriptor,
            keys_only: false,
        } => descriptor.window_size,
        _ => None,
    };
    let slot = match params.kind {
        SlotKind::Key => page.keys.get(index).ok_or_else(outside)?,
        SlotKind::Dial => page
            .dials
            .get(index)
            .filter(|_| index < usize::from(geometry.dial_segments))
            .ok_or_else(outside)?,
        SlotKind::Infobar => {
            window.filter(|_| index == 0).ok_or_else(outside)?;
            &page.infobar
        }
    };
    let parent = slot.as_deref().ok_or(DeckError::EmptyControl)?;
    let control = option_preview_control(parent, params.child_id.as_ref())?;
    let (kind, size) = option_preview_surface(
        params.kind,
        params.child_id.is_some(),
        control,
        geometry,
        window,
    )?;
    let faces = actions
        .option_faces(control, Some(&action_device), params.key.as_str())
        .ok_or_else(|| DeckError::InvalidParameter {
            path: JsonPointer::root().key("key"),
            reason: myxstream_ipc::error::Reason::UnknownValue,
        })?;
    let infobar = InfobarPalette::new(palette, art_palette);
    // A key or dial preview is composed as the live page composes that slot,
    // over the page's key wall or strip segment. A key child
    // of a dial container has no key of its own, so it stands on the
    // theme's key ground, as a key on a page without a wall would.
    let background = match (kind, kind == params.kind) {
        (SlotKind::Key, true) => {
            page_backgrounds(page, geometry, images, palette, art_palette, art)?
                .keys
                .into_iter()
                .nth(index)
                .flatten()
        }
        (SlotKind::Dial, true) => {
            page_backgrounds(page, geometry, images, palette, art_palette, art)?
                .segments
                .into_iter()
                .nth(index)
                .flatten()
        }
        (SlotKind::Infobar, _) | (_, false) => None,
    };
    let page_label = InfobarPage {
        // An unnamed page shows its position.
        name: &page.display_name(position),
        position: position + 1,
        count: layout.pages.len(),
    };
    let mut previews = Vec::with_capacity(faces.len());
    for face in faces {
        let raster = match (clock, face) {
            (Some(clock), Some(face)) => option_face(
                renderer,
                (palette, &infobar),
                images,
                (kind, index, size),
                (control, background.clone()), // clone: each option composes over its own copy of the slot's ground.
                &page_label,
                face,
                clock,
                actions,
            )?,
            _ => None,
        };
        previews.push(raster.as_ref().map(png_dial).transpose()?);
    }
    Ok(authoring::PreviewOptionsResult {
        revision: snapshot.revision,
        key: params.key,
        previews: BoundedVec::new(previews).map_err(|_| DeckError::PreviewTooLarge)?,
    })
}

/// One option's face composed into its slot's geometry: an
/// Infobar face only into the `infobar` slot, any other face only into a
/// key or dial; `None` for a face that does not fit the slot. A key or dial
/// face takes the live composition's path: the state the presentation
/// selects, the face over it, then the page ground (`isolate_slot_face`).
#[expect(
    clippy::too_many_arguments,
    reason = "one option face joins renderer, palettes, images, slot, state, page and clock"
)]
pub(in super::super) fn option_face(
    renderer: &Renderer,
    (palette, infobar): (&KeyPalette, &InfobarPalette),
    images: &dyn SlotImageResolver,
    (kind, index, size): (SlotKind, usize, (u16, u16)),
    (control, background): (&stored::Control, Option<Raster>),
    page: &InfobarPage<'_>,
    face: NativeFace,
    clock: &dyn RuntimeClock,
    actions: &dyn ActionContract,
) -> Result<Option<Raster>, DeckError> {
    match (kind, face) {
        (SlotKind::Infobar, NativeFace::Infobar(face)) => renderer
            .render_infobar(
                u32::from(size.0),
                u32::from(size.1),
                &face,
                InfobarPage {
                    name: page.name,
                    position: page.position,
                    count: page.count,
                },
                clock.face_time(face.zone.as_deref()),
                infobar,
            )
            .map(Some)
            .map_err(|_| DeckError::Render(RenderFailure::FaceComposition)),
        (SlotKind::Infobar, _) | (_, NativeFace::Infobar(_)) => Ok(None),
        (SlotKind::Key | SlotKind::Dial, face) => {
            let mut presentation = NativePresentation {
                available: true,
                face: Some(face),
                ..NativePresentation::default()
            };
            let selected = selected_presentation_state(Some(control), Some(&presentation), None);
            presentation.default_image =
                selected.and_then(|state| actions.default_image(control, state));
            let mut state = render_state(Some(control), selected, None)?;
            if kind == SlotKind::Dial
                && let Some(state) = state.as_mut()
            {
                apply_dial_face_contract(state, control, actions);
            }
            let size = (u32::from(size.0), u32::from(size.1));
            let yields = kind == SlotKind::Dial
                && state.as_ref().is_some_and(|state| {
                    presentation_yields_ground(state, Some(&presentation), false)
                });
            let (face, beneath) = dial_over_strip(background, yields, |wall| {
                state
                    .as_ref()
                    .map(|state| {
                        compose_presented_over(
                            renderer,
                            palette,
                            images,
                            kind,
                            size.0,
                            size.1,
                            state,
                            Some(&presentation),
                            None,
                            Some(presentation_time_at(
                                Some(&presentation),
                                clock,
                                &clock.now(),
                            )),
                            wall,
                            None,
                            None,
                            Some(clock),
                        )
                    })
                    .transpose()
            });
            isolate_slot_face(
                renderer,
                palette,
                size,
                RenderSlot {
                    kind,
                    index,
                    control: Some(control.id.as_str()),
                },
                beneath,
                face,
            )
        }
    }
}
