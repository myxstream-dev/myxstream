//! Live slot raster composition and isolated rendering failures.

use super::{
    ActionAvailability, Arc, ArtworkPalette, BTreeMap, BTreeSet, ComposeInput, ComposedSlot,
    DeckArt, DeckError, DialCompositionCounts, Duration, FaceBackground, KeyComposition,
    KeyPalette, LruCache, Mutex, NativePresentation, NonZeroUsize, PluginPresentation, PluginStrip,
    PoisonError, PresentationGeometry, Raster, RenderFailure, RenderSlot, Renderer, RuntimeClock,
    SLOT_FAILURE_WARNING_LIMIT, SLOT_FAILURE_WARNINGS, ScrollKey, ScrollPhase, SlotFailureCause,
    SlotFailureWarning, SlotImage, SlotImageResolver, SlotKind, Snapshot, Timestamp,
    clock_presentation_at, compose_key_composition, compose_plugin_feedback,
    compose_presented_over, composite_page_slot, diagnostic_presentation,
    effective_dial_background, invalid_issue, missing_presentation, moving_trigger_feedback,
    offline_presentation, page_backgrounds, presentation_time_at, render_state,
    selected_presentation_state, stored, strip_ground, style, unavailable_presentation,
};

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "blocking live composition receives immutable renderer, catalog, device, output and time inputs"
)]
pub(in super::super) fn compose_live_rasters(
    renderer: &Renderer,
    palette: &KeyPalette,
    art_palette: &ArtworkPalette,
    art: DeckArt,
    images: &dyn SlotImageResolver,
    snapshot: &Snapshot,
    device_id: &myxstream_core::values::Id,
    geometry: PresentationGeometry,
    presentations: &BTreeMap<String, Arc<NativePresentation>>,
    plugin_presentations: &BTreeMap<String, Arc<PluginPresentation>>,
    awaiting_presentations: &BTreeSet<String>,
    selection: Option<&(myxstream_core::values::Id, myxstream_core::values::Id)>,
    clock: &dyn RuntimeClock,
    wall_now: &Timestamp,
    force_readout: bool,
    empty_dial_segments: bool,
    scroll_phases: &BTreeMap<(SlotKind, u8), ScrollPhase>,
    dial_compositions: Option<&DialCompositionCounts>,
    action_availability: &ActionAvailability,
) -> Result<Vec<ComposedSlot>, DeckError> {
    let collection = snapshot
        .catalog
        .state()
        .collections
        .get(device_id)
        .ok_or(DeckError::NothingLive)?;
    let profile_id = selection
        .map(|selection| &selection.0)
        .ok_or(DeckError::NothingLive)?;
    let page_id = selection
        .map(|selection| &selection.1)
        .ok_or(DeckError::NothingLive)?;
    let page = collection
        .profiles
        .get(profile_id)
        .and_then(|profile| profile.layout.page(page_id))
        .ok_or_else(|| DeckError::UnknownPage(page_id.clone()))?; // clone: the error owns the invalid live selection.
    let key_width = u32::from(geometry.key_width);
    let key_height = u32::from(geometry.key_height);
    let dial_width = u32::from(geometry.strip_width) / u32::from(geometry.dial_segments.max(1));
    let dial_height = u32::from(geometry.strip_height);
    let mut backgrounds = page_backgrounds(page, geometry, images, palette, art_palette, art)?;
    let mut slots = Vec::with_capacity(page.keys.len() + page.dials.len());
    for (index, control) in page.keys.iter().enumerate() {
        let mut presentation = control
            .as_deref()
            .and_then(|control| presentations.get(control.id.as_str()))
            .cloned()
            .map(|presentation| clock_presentation_at(presentation, wall_now)); // clone: this pass owns its wall-aligned timer caption.
        let plugin_presentation = control
            .as_deref()
            .and_then(|control| plugin_presentations.get(control.id.as_str()))
            .or_else(|| {
                presentation
                    .as_ref()
                    .and_then(|presentation| presentation.child.as_ref())
                    .and_then(|child| child.context.as_deref())
                    .and_then(|context| plugin_presentations.get(context))
            })
            .cloned();
        let selected = selected_presentation_state(
            control.as_deref(),
            presentation.as_deref(),
            plugin_presentation.as_deref(),
        );
        let awaiting = control
            .as_deref()
            .is_some_and(|control| awaiting_presentations.contains(control.id.as_str()));
        let mut state = if awaiting {
            None
        } else {
            render_state(control.as_deref(), selected, None)?
        };
        if control
            .as_deref()
            .is_some_and(|control| control.invalid_in_tree().is_some())
        {
            let state = state.get_or_insert_with(stored::State::default);
            presentation = Some(diagnostic_presentation(state, "Invalid"));
        } else if force_readout {
            let state = state.get_or_insert_with(stored::State::default);
            presentation = Some(offline_presentation(state, presentation));
        } else if control
            .as_deref()
            .is_some_and(|control| action_availability.is_missing(control))
        {
            let state = state.get_or_insert_with(stored::State::default);
            presentation = Some(missing_presentation(state));
        } else if control
            .as_deref()
            .is_some_and(|control| action_availability.is_unavailable(control))
        {
            let state = state.get_or_insert_with(stored::State::default);
            presentation = Some(unavailable_presentation(state));
        }
        let slot_index = u8::try_from(index).map_err(|_| DeckError::OutsideGeometry)?;
        let slot = RenderSlot {
            kind: SlotKind::Key,
            index,
            control: control.as_ref().map(|value| value.id.as_str()),
        };
        let background = backgrounds.keys.get_mut(index).and_then(Option::take);
        let compose_key = |phase: Option<Duration>, scroll_key: Option<&mut Option<ScrollKey>>| {
            let face = state
                .as_ref()
                .map(|state| {
                    compose_presented_over(
                        renderer,
                        palette,
                        images,
                        SlotKind::Key,
                        key_width,
                        key_height,
                        state,
                        presentation.as_deref(),
                        plugin_presentation.as_deref(),
                        Some(presentation_time_at(
                            presentation.as_deref(),
                            clock,
                            wall_now,
                        )),
                        None,
                        phase,
                        scroll_key,
                        Some(clock),
                    )
                })
                .transpose();
            isolate_slot_face(
                renderer,
                palette,
                (key_width, key_height),
                slot,
                background.clone(), // clone: phase validation can reuse the immutable slot background.
                face,
            )
        };
        let previous_phase = scroll_phases.get(&(SlotKind::Key, slot_index));
        let phase = previous_phase.map_or(Duration::ZERO, |phase| phase.elapsed);
        let mut scroll_key = None;
        let mut raster = compose_key(Some(phase), Some(&mut scroll_key))?;
        if let Some(key) = scroll_key {
            let phase_matches = previous_phase.is_some_and(|previous| previous.scroll_key == key);
            if !phase.is_zero() && !phase_matches {
                let mut reset_key = None;
                raster = compose_key(Some(Duration::ZERO), Some(&mut reset_key))?;
                debug_assert_eq!(reset_key, Some(key));
            }
        }
        slots.push(ComposedSlot {
            invalid: control.as_deref().and_then(invalid_issue),
            kind: SlotKind::Key,
            index: slot_index,
            control_id: control.as_ref().map(|value| value.id.clone()), // clone: LiveSlot owns the deployed control identity.
            state_index: selected
                .and_then(|value| u8::try_from(value).ok())
                .or_else(|| {
                    control
                        .as_ref()
                        .and_then(|value| u8::try_from(value.initial_state.get()).ok())
                }),
            raster,
            publication_raster: None,
            presentation,
            plugin_presentation,
            suppress_write: awaiting,
            touch_points: None,
            scroll_key,
        });
    }
    for (index, control) in page.dials.iter().enumerate() {
        let mut presentation = control
            .as_deref()
            .and_then(|control| presentations.get(control.id.as_str()))
            .cloned()
            .map(|presentation| clock_presentation_at(presentation, wall_now)); // clone: this pass owns its wall-aligned timer caption.
        let child_context = presentation
            .as_ref()
            .and_then(|presentation| presentation.child.as_ref())
            .and_then(|child| child.context.as_deref());
        let plugin_presentation = control
            .as_deref()
            .and_then(|control| plugin_presentations.get(control.id.as_str()))
            .or_else(|| child_context.and_then(|context| plugin_presentations.get(context)))
            .cloned();
        let child_state =
            child_context
                .zip(plugin_presentation.as_deref())
                .and_then(|(context, plugin)| {
                    dial_member_state(control.as_deref(), context, plugin.state)
                });
        let selected = selected_presentation_state(
            control.as_deref(),
            presentation.as_deref(),
            plugin_presentation.as_deref(),
        );
        let awaiting = control
            .as_deref()
            .is_some_and(|control| awaiting_presentations.contains(control.id.as_str()));
        let empty_segment = control.is_none()
            && !awaiting
            && empty_dial_segments
            && page.appearance.touch_strip.is_none();
        let mut state = if awaiting {
            None
        } else {
            render_state(control.as_deref(), selected, None)?
        };
        if let (Some(control), Some(state)) = (control.as_deref(), state.as_mut()) {
            action_availability.apply_live_dial_contract(state, control);
        }
        if control
            .as_deref()
            .is_some_and(|control| control.invalid_in_tree().is_some())
        {
            let state = state.get_or_insert_with(stored::State::default);
            presentation = Some(diagnostic_presentation(state, "Invalid"));
        } else if force_readout {
            let state = state.get_or_insert_with(stored::State::default);
            presentation = Some(offline_presentation(state, presentation));
        } else if control
            .as_deref()
            .is_some_and(|control| action_availability.is_missing(control))
        {
            let state = state.get_or_insert_with(stored::State::default);
            presentation = Some(missing_presentation(state));
        } else if control
            .as_deref()
            .is_some_and(|control| action_availability.is_unavailable(control))
        {
            let state = state.get_or_insert_with(stored::State::default);
            presentation = Some(unavailable_presentation(state));
        }
        if geometry.dial_segments == 0 {
            slots.push(ComposedSlot {
                invalid: control.as_deref().and_then(invalid_issue),
                kind: SlotKind::Dial,
                index: u8::try_from(index).map_err(|_| DeckError::OutsideGeometry)?,
                // clone: the composed slot owns its control identity beyond this borrowed page.
                control_id: control.as_ref().map(|value| value.id.clone()),
                state_index: None,
                raster: None,
                publication_raster: None,
                presentation,
                plugin_presentation,
                suppress_write: awaiting,
                touch_points: None,
                scroll_key: None,
            });
            continue;
        }
        let feedback = plugin_presentation
            .as_ref()
            .and_then(|value| value.feedback.as_ref());
        // SDK layouts own their items and default canvas. Only the ground
        // beneath those items follows Face Background.
        let yields = if feedback.is_some() {
            state.as_ref().is_some_and(|state| {
                state.background_colour == FaceBackground::Transparent
                    || matches!(state.background_colour, FaceBackground::Plate(_))
                        && state.inherit_background
            })
        } else {
            state.as_ref().is_some_and(|state| {
                presentation_yields_ground(state, presentation.as_deref(), force_readout)
            })
        };
        let mut segment = backgrounds.segments.get_mut(index).and_then(Option::take);
        if segment.is_none() && empty_segment {
            segment = Some(strip_ground(palette, dial_width, dial_height)?);
        }
        let slot = RenderSlot {
            kind: SlotKind::Dial,
            index,
            control: control.as_ref().map(|value| value.id.as_str()),
        };
        let slot_index = u8::try_from(index).map_err(|_| DeckError::OutsideGeometry)?;
        let compose_dial =
            |segment: Option<Raster>,
             phase: Option<Duration>,
             scroll_key: Option<&mut Option<ScrollKey>>,
             native_presentation: Option<&NativePresentation>| {
                if let Some(counts) = dial_compositions {
                    *counts
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .entry(slot_index)
                        .or_default() += 1;
                }
                let (face, beneath) = dial_over_strip(segment, yields, |wall| {
                    if let Some(feedback) = feedback {
                        let default_state = stored::State::default();
                        let parent_state = state.as_ref().unwrap_or(&default_state);
                        compose_plugin_feedback(
                            renderer,
                            palette,
                            images,
                            (dial_width, dial_height),
                            PluginStrip {
                                feedback,
                                state: child_state.unwrap_or(parent_state),
                                background: parent_state.background_colour,
                                presentation: plugin_presentation.as_deref(),
                            },
                            wall,
                        )
                        .map(Some)
                    } else if !empty_dial_container(native_presentation)
                        && let (Some(state), Some(composition)) = (
                            state.as_ref(),
                            native_presentation.and_then(|value| value.key_composition.as_ref()),
                        )
                    {
                        // A Wheel or Trigger draws its plugin children's tiles
                        // from their own live presentations.
                        let mut raster = compose_key_composition(
                            renderer,
                            palette,
                            images,
                            dial_width,
                            dial_height,
                            composition,
                            state,
                            Some(presentation_time_at(native_presentation, clock, wall_now)),
                            wall,
                            phase,
                            scroll_key,
                            Some(clock),
                            Some(plugin_presentations),
                        )?;
                        if native_presentation.is_some_and(NativePresentation::shows_setup_mark) {
                            renderer
                                .draw_needs_setup_mark(&mut raster, palette)
                                .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))?;
                        }
                        Ok(Some(raster))
                    } else {
                        state
                            .as_ref()
                            .map(|state| {
                                compose_presented_over(
                                    renderer,
                                    palette,
                                    images,
                                    SlotKind::Dial,
                                    dial_width,
                                    dial_height,
                                    state,
                                    native_presentation,
                                    None,
                                    Some(presentation_time_at(
                                        native_presentation,
                                        clock,
                                        wall_now,
                                    )),
                                    wall,
                                    phase,
                                    scroll_key,
                                    Some(clock),
                                )
                            })
                            .transpose()
                    }
                });
                let mut segment = isolate_slot_face(
                    renderer,
                    palette,
                    (dial_width, dial_height),
                    slot,
                    beneath,
                    face,
                )?;
                if let Some(raster) = segment.as_mut()
                    && let Some((mark, _)) =
                        plugin_presentation.as_ref().and_then(|value| value.result)
                {
                    mark.draw(renderer, palette, raster)?;
                }
                Ok::<_, DeckError>(segment)
            };
        let previous_phase = scroll_phases.get(&(SlotKind::Dial, slot_index));
        let phase = previous_phase.map_or(Duration::ZERO, |phase| phase.elapsed);
        let mut scroll_key = None;
        let mut raster = compose_dial(
            // clone: Trigger publication and phase validation can reuse this strip crop.
            segment.clone(),
            Some(phase),
            Some(&mut scroll_key),
            presentation.as_deref(),
        )?;
        // N7 and getFrames publish a Trigger's rest face while the device
        // draws a moving N5 sample, so the GUI's own timeline is never added
        // to the device's displacement. Only a moving sample differs from
        // the rest face, so only that pass composes the dial a second time;
        // every other pass publishes its one hardware raster.
        let rest_presentation = presentation
            .as_deref()
            .filter(|value| moving_trigger_feedback(value))
            .map(|value| {
                let mut rest = value.clone(); // clone: the rest publication drops only the transient sample.
                if let Some(KeyComposition::Trigger { feedback, .. }) =
                    rest.key_composition.as_mut()
                {
                    *feedback = None;
                }
                rest
            });
        let publication_raster = rest_presentation
            .as_ref()
            .map(|rest| {
                // clone: the rest publication renders from the same immutable strip crop.
                compose_dial(segment.clone(), Some(phase), None, Some(rest))
            })
            .transpose()?
            .flatten();
        if let Some(key) = scroll_key {
            let phase_matches = previous_phase.is_some_and(|previous| previous.scroll_key == key);
            if !phase.is_zero() && !phase_matches {
                let mut reset_key = None;
                raster = compose_dial(
                    segment,
                    Some(Duration::ZERO),
                    Some(&mut reset_key),
                    presentation.as_deref(),
                )?;
                debug_assert_eq!(reset_key, Some(key));
            }
        }
        slots.push(ComposedSlot {
            invalid: control.as_deref().and_then(invalid_issue),
            kind: SlotKind::Dial,
            index: slot_index,
            control_id: control.as_ref().map(|value| value.id.clone()), // clone: LiveSlot owns the deployed control identity.
            state_index: None,
            raster,
            publication_raster,
            presentation,
            plugin_presentation,
            suppress_write: awaiting,
            touch_points: None,
            scroll_key,
        });
    }
    Ok(slots)
}

/// Contains one slot's face failure: that slot gets the
/// "Display rendering unavailable" diagnostic face while every other slot
/// remains paintable.
pub(in super::super) fn isolate_slot_face(
    renderer: &Renderer,
    palette: &KeyPalette,
    size: (u32, u32),
    slot: RenderSlot<'_>,
    background: Option<Raster>,
    face: Result<Option<Raster>, DeckError>,
) -> Result<Option<Raster>, DeckError> {
    match face.and_then(|face| composite_page_slot(background, face)) {
        Ok(raster) => Ok(raster),
        Err(error) => {
            log_slot_failure(slot, &error);
            diagnostic_slot_face(renderer, palette, slot.kind, size).map(Some)
        }
    }
}

pub(in super::super) fn presentation_yields_ground(
    state: &stored::State,
    presentation: Option<&NativePresentation>,
    offline: bool,
) -> bool {
    let diagnostic = offline || presentation.is_some_and(|value| value.diagnostic);
    let container_reveals = state.inherit_background
        && matches!(
            effective_dial_background(state.background_colour, None),
            FaceBackground::Plate(_)
        );
    let yields = |background, face, reveal| match effective_dial_background(background, face) {
        FaceBackground::Transparent => true,
        FaceBackground::Plate(_) => reveal || diagnostic,
        _ => false,
    };
    if let Some(child) = presentation
        .and_then(|presentation| presentation.key_composition.as_ref())
        .and_then(|composition| match composition {
            KeyComposition::Wheel { child } => child.as_deref(),
            KeyComposition::Trigger { .. } => None,
        })
        .filter(|child| {
            child.wheel_face == myxstream_actions::presentation::WheelFace::StandaloneDial
        })
    {
        return yields(
            child.appearance.background_colour,
            child.face.as_ref(),
            container_reveals || child.appearance.inherit_background || child.diagnostic,
        );
    }
    let (background, reveal) = presentation
        .and_then(|presentation| presentation.member_state.as_ref())
        .map_or(
            (state.background_colour, state.inherit_background),
            |member| {
                (
                    member.background_colour,
                    container_reveals || member.inherit_background,
                )
            },
        );
    yields(
        background,
        presentation.and_then(|value| value.face.as_ref()),
        reveal,
    )
}

fn dial_member_state<'a>(
    control: Option<&'a stored::Control>,
    context: &str,
    selected: u16,
) -> Option<&'a stored::State> {
    let member = control?
        .dial_bank
        .as_ref()?
        .members
        .iter()
        .find(|member| member.id.as_str() == context)?;
    member
        .states
        .get(usize::from(selected))
        .or_else(|| member.states.first())
}

pub(in super::super) fn empty_dial_container(presentation: Option<&NativePresentation>) -> bool {
    presentation.is_some_and(|presentation| match presentation.key_composition.as_ref() {
        Some(KeyComposition::Wheel { child }) => child.is_none(),
        Some(KeyComposition::Trigger { slots, .. }) => slots.iter().all(Option::is_none),
        None => presentation
            .dial
            .is_some_and(|position| position.children == 0),
    })
}

pub(in super::super) fn mark_empty_dial_container(
    control: Option<&stored::Control>,
    presentation: &mut Option<NativePresentation>,
) {
    let empty_stack = control.is_some_and(|control| {
        control
            .dial_bank
            .as_ref()
            .is_some_and(|bank| bank.members.is_empty())
    });
    let empty_wheel = control.is_some_and(|control| control.children.is_empty())
        && presentation.as_ref().is_some_and(|presentation| {
            matches!(
                presentation.key_composition,
                Some(KeyComposition::Wheel { child: None })
            )
        });
    if empty_stack || empty_wheel {
        let presentation = presentation.get_or_insert_with(NativePresentation::default);
        presentation.available = true;
        presentation.dial = Some(myxstream_actions::presentation::DialPosition {
            active_child: 0,
            children: 0,
        });
    }
}

/// A dial slot's face and the strip crop still to go beneath it.
/// A face that yields is composed over the crop itself, which
/// `compose` receives, so nothing is left beneath it; any other face, or no
/// face at all, leaves the crop to [`isolate_slot_face`].
pub(in super::super) fn dial_over_strip(
    segment: Option<Raster>,
    yields: bool,
    compose: impl FnOnce(Option<&Raster>) -> Result<Option<Raster>, DeckError>,
) -> (Result<Option<Raster>, DeckError>, Option<Raster>) {
    let over = yields && segment.is_some();
    let face = compose(segment.as_ref().filter(|_| over));
    let composed_over = over && matches!(face, Ok(Some(_)));
    (face, if composed_over { None } else { segment })
}

pub(in super::super) fn log_slot_failure(slot: RenderSlot<'_>, error: &DeckError) {
    let cause = match error {
        DeckError::Render(cause) => SlotFailureCause::Render(*cause),
        _ => SlotFailureCause::Other(std::mem::discriminant(error)),
    };
    let control = slot.control.map_or_else(
        || format!("empty:{:?}:{}", slot.kind, slot.index),
        str::to_owned,
    );
    let warnings = SLOT_FAILURE_WARNINGS.get_or_init(|| {
        Mutex::new(LruCache::new(
            NonZeroUsize::new(SLOT_FAILURE_WARNING_LIMIT).unwrap_or(NonZeroUsize::MIN),
        ))
    });
    let first = warnings
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .put(SlotFailureWarning { control, cause }, ())
        .is_none();
    if first {
        tracing::warn!(
            target: "myxstream_deckd::render_scheduler::live_rendering",
            control_id = slot.control.unwrap_or(""),
            slot_kind = ?slot.kind,
            slot_index = slot.index,
            ?error,
            "deck slot composition failed"
        );
    } else {
        tracing::debug!(
            target: "myxstream_deckd::render_scheduler::live_rendering",
            control_id = slot.control.unwrap_or(""),
            slot_kind = ?slot.kind,
            slot_index = slot.index,
            ?error,
            "deck slot composition still failing"
        );
    }
}

pub(crate) fn diagnostic_slot_face(
    renderer: &Renderer,
    palette: &KeyPalette,
    kind: SlotKind,
    size: (u32, u32),
) -> Result<Raster, DeckError> {
    let state = stored::State {
        show_readout: true,
        ..stored::State::default()
    };
    let input = ComposeInput {
        state_image: SlotImage::None,
        title: "",
        readout: "Display rendering unavailable",
        image: SlotImage::None,
        style: style(&state, palette),
        palette,
    };
    match kind {
        SlotKind::Key | SlotKind::Infobar => renderer.compose_key_rect(size.0, size.1, &input),
        SlotKind::Dial => renderer.compose_segment(size.0, size.1, &input),
    }
    .map_err(|_| DeckError::Render(RenderFailure::ErrorFaceComposition))
}
