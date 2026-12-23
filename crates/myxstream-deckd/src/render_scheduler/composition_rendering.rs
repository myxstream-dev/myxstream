//! Composition rendering responsibilities.

use myxstream_actions::presentation::{DialBackground, LegacyFaceField};
use myxstream_core::values::{DeckColourRole, FaceBackground, PlateColour};
use myxstream_render::SlotBackground;

#[cfg(test)]
use super::*;
use super::{
    Alignment, Arc, BTreeMap, CardSlot, Color, ColorOrTheme, ComposeInput, DeckError, DialImage,
    Duration, FaceTime, FontFamily, GlyphRequest, GlyphRole, GlyphSource, GlyphStyle,
    KeyComposition, KeyFacePresentation, KeyImage, KeyPalette, MemberAlignment, MemberFontFamily,
    MemberState, MemberTitle, NativeFace, NativePresentation, PluginPresentation, Raster,
    RenderFailure, Renderer, RuntimeClock, ScrollKey, SlotImage, SlotImageResolver, SlotKind,
    SlotStyle, TimerBackground, TriggerCaption, TriggerSlot, WheelFace, empty_dial_container,
    encode_preview_png, face_role_color, stored,
};
#[cfg(all(feature = "bench", not(test)))]
use super::{ArtworkPalette, DeckArt, DeckTheme, native_rendering::artwork_tokens};

#[expect(
    clippy::too_many_arguments,
    reason = "live composition adds one provider-owned presentation snapshot to the authored inputs"
)]
pub(super) fn compose_presented(
    renderer: &Renderer,
    palette: &KeyPalette,
    images: &dyn SlotImageResolver,
    width: u32,
    height: u32,
    state: &stored::State,
    presentation: Option<&NativePresentation>,
    plugin: Option<&PluginPresentation>,
    time: Option<FaceTime>,
) -> Result<Raster, DeckError> {
    compose_presented_over(
        renderer,
        palette,
        images,
        SlotKind::Key,
        width,
        height,
        state,
        presentation,
        plugin,
        time,
        None,
        None,
        None,
        None,
    )
}

/// [`compose_presented`] for an explicitly typed slot. A dial face may yield
/// its ground to `wall`, its strip crop.
#[expect(
    clippy::too_many_arguments,
    reason = "compose_presented's inputs plus the strip crop the face yields to"
)]
#[expect(
    clippy::too_many_lines,
    reason = "the ordered native, glyph, deck-key and authored-image fallbacks stay together"
)]
pub(super) fn compose_presented_over(
    renderer: &Renderer,
    palette: &KeyPalette,
    images: &dyn SlotImageResolver,
    kind: SlotKind,
    width: u32,
    height: u32,
    state: &stored::State,
    presentation: Option<&NativePresentation>,
    plugin: Option<&PluginPresentation>,
    time: Option<FaceTime>,
    wall: Option<&Raster>,
    scroll_phase: Option<Duration>,
    scroll_key: Option<&mut Option<ScrollKey>>,
    composition_clock: Option<&dyn RuntimeClock>,
) -> Result<Raster, DeckError> {
    if kind == SlotKind::Dial
        && !empty_dial_container(presentation)
        && let Some(composition) = presentation.and_then(|value| value.key_composition.as_ref())
    {
        let mut raster = compose_key_composition(
            renderer,
            palette,
            images,
            width,
            height,
            composition,
            state,
            time,
            wall,
            scroll_phase,
            scroll_key,
            composition_clock,
            None,
        )?;
        if presentation.is_some_and(NativePresentation::shows_setup_mark) {
            renderer
                .draw_needs_setup_mark(&mut raster, palette)
                .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))?;
        }
        return Ok(raster);
    }
    // Clock members use the member's authored state as the standalone dial's
    // state. Treating it as a contained member suppresses the native face's
    // fallback or authored caption.
    let standalone_member_state = presentation
        .filter(|presentation| {
            matches!(
                presentation.face,
                Some(NativeFace::Clock(_) | NativeFace::WorldClock(_))
            )
        })
        .and_then(|presentation| presentation.member_state.as_ref())
        .map(stored_state_from_member);
    let state = standalone_member_state.as_ref().unwrap_or(state);
    let member_state = presentation
        .and_then(|value| value.member_state.as_ref())
        .filter(|_| standalone_member_state.is_none());
    let native_reference = presentation
        .filter(|_| member_state.is_none())
        .and_then(|value| value.child.as_ref())
        .map_or_else(|| state.image.as_str(), |child| child.image.as_str());
    let native_reference = member_state.map_or(native_reference, |state| state.image.as_str());
    let uses_default_image = uses_provider_default_image(state, native_reference);
    let default_image = plugin
        .filter(|_| uses_default_image)
        .and_then(PluginPresentation::shown_default)
        .map_or(native_reference, |default| {
            default.image.as_deref().unwrap_or_default()
        });
    let runtime_override = plugin
        .filter(|_| uses_default_image)
        .and_then(PluginPresentation::shown_override);
    let runtime_raster = runtime_override.and_then(|state| state.raster.as_ref());
    let runtime_image = runtime_override
        .and_then(|state| state.image.as_deref())
        .or_else(|| runtime_raster.map(|_| "runtime-picture"));
    let reference = runtime_image.unwrap_or(default_image);
    // A glyph is resolved with the icon hidden too: the renderer skips the
    // image layer, and the title keeps the layout its Position gives it on
    // a glyph.
    let glyph_reference = reference.starts_with("glyph:");
    let deck_key_glyph_reference =
        myxstream_core::deck_geometry::is_deck_key_glyph_reference(reference);
    let presented_face = presentation.and_then(|value| value.face.as_ref());
    let face = presented_face.filter(|face| {
        !matches!(face, NativeFace::TimerKey(timer) if !timer.reading.is_empty())
            || state.show_readout
    });
    // A provider's run-time glyph stands in for the action's default state
    // glyph only; an author's own image is kept.
    let (face, swapped) = match face {
        Some(NativeFace::GlyphKey {
            glyph,
            role,
            replaces,
        }) => (
            None,
            Some((glyph.as_str(), role.as_deref(), replaces.as_str())),
        ),
        other => (other, None),
    };
    let glyph = if glyph_reference {
        match parse_glyph_reference(reference) {
            Ok(Some((id, stored_role))) => Some(match swapped {
                Some((glyph, role, replaces)) if id == replaces => {
                    (glyph, role.map_or(stored_role, GlyphRole::named))
                }
                _ => (id, stored_role),
            }),
            Ok(glyph) => glyph,
            Err(DeckError::Render(RenderFailure::InvalidGlyphReference)) => {
                // An invalid glyph reference contributes no image, leaving
                // the ordinary title visible.
                tracing::debug!(
                    cause = ?RenderFailure::InvalidGlyphReference,
                    "deck slot glyph fell back to its title"
                );
                None
            }
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    let deck_key = crate::glyphs::stored_deck_key(reference);
    // Resolve a native-face key's chosen image even when Show · Icon is off:
    // its presence selects ordinary-key composition, whose stored toggle
    // then suppresses the image.
    let key_field = if kind == SlotKind::Key {
        face.map_or(LegacyFaceField::State, NativeFace::key_field)
    } else {
        LegacyFaceField::State
    };
    let native_face_key = key_field == LegacyFaceField::NativeKey;
    // A Dial Stack member's image obeys the member's own Show · Icon, never
    // the stack's.
    let show_image = member_state.map_or(state.show_image, |member| member.show_image);
    let image = if (show_image || native_face_key)
        && !reference.is_empty()
        && !glyph_reference
        && glyph.is_none()
        && deck_key.is_none()
    {
        // Only a runtime image goes to the plugin resolver; the user's image
        // is an ordinary stored reference.
        if let Some(picture) = runtime_raster {
            Some(picture.shared_raster())
        } else if let Some(plugin) = plugin.filter(|_| runtime_image.is_some()) {
            // The arrival path already decoded this value. A package that
            // changes or disappears later affects this context only: the bad
            // image is dropped instead of aborting the page render
            // (`setImage`).
            plugin
                .image_root
                .as_deref()
                .and_then(|root| images.resolve_plugin_image(reference, root, (width, height)))
                .or_else(|| images.resolve_sized(default_image, (width, height)))
        } else {
            Some(
                images
                    .resolve_sized(reference, (width, height))
                    .ok_or(DeckError::Render(RenderFailure::MissingSlotImage))?,
            )
        }
    } else {
        None
    };
    let face_owns_readout = matches!(face, Some(NativeFace::LevelDial(_)));
    // The state's own image, before any native face: the slot image of a
    // faceless state. On a native key face a state is at its default only
    // when its stored image equals the reference its provider seeded for it,
    // compared as whole strings; any other image is chosen and replaces the
    // whole key.
    let default_image = presentation.and_then(|value| value.default_image.as_deref());
    let is_default = Some(reference) == default_image;
    let chosen_image =
        myxstream_core::deck_geometry::is_chosen_image_reference(reference, default_image);
    let default_native_face = native_face_key && (reference.is_empty() || is_default);
    let state_image = if let Some((id, role)) = glyph {
        crate::glyphs::masks(id).map_or_else(
            || {
                tracing::debug!(
                    cause = ?RenderFailure::MissingGlyph,
                    "deck slot glyph fell back to its letter disc"
                );
                SlotImage::Glyph(GlyphRequest {
                    id,
                    source: GlyphSource::LetterDisc,
                    role,
                    style: GlyphStyle::Themed,
                })
            },
            |masks| {
                SlotImage::Glyph(GlyphRequest {
                    id,
                    source: GlyphSource::Masks(masks),
                    role,
                    style: GlyphStyle::Themed,
                })
            },
        )
    } else if let Some(key) = deck_key {
        crate::glyphs::masks(&key.glyph).map_or_else(
            || {
                tracing::debug!(
                    cause = ?RenderFailure::MissingGlyph,
                    "deck slot glyph fell back to its title"
                );
                SlotImage::None
            },
            |masks| {
                SlotImage::Glyph(GlyphRequest {
                    id: &key.id,
                    source: GlyphSource::Masks(masks),
                    role: key.role,
                    style: key.style,
                })
            },
        )
    } else {
        image.as_deref().map_or(SlotImage::None, SlotImage::Raster)
    };
    let (slot_image, state_image) = match face {
        Some(face) if native_face_key => (
            SlotImage::NativeFace(face),
            // Whole-string equality alone distinguishes the native default
            // from a chosen image. Ordinary composition applies Show · Icon.
            if is_default {
                SlotImage::None
            } else {
                state_image
            },
        ),
        Some(NativeFace::TimerKey(timer)) if timer.reading.is_empty() => {
            (state_image, SlotImage::None)
        }
        Some(face) => (SlotImage::NativeFace(face), SlotImage::None),
        None => (state_image, SlotImage::None),
    };
    let title = member_state.map_or_else(
        || {
            presentation
                .and_then(|value| value.child.as_ref())
                .map_or_else(
                    || {
                        plugin.map_or_else(
                            || stored_title(state),
                            |plugin| plugin_title(state, plugin),
                        )
                    },
                    |child| child.title.as_str(),
                )
        },
        |_| "",
    );
    let failure_band = presentation.and_then(|value| value.failure_band.as_deref());
    // The readout line carries host status only, never a plugin's title.
    let readout = failure_band.unwrap_or_else(|| {
        presentation
            .and_then(|value| value.readout.as_deref())
            .unwrap_or_else(|| {
                member_state.map_or_else(|| state.text.as_str(), |state| state.text.as_str())
            })
    });
    let mut slot_style = style(state, palette);
    if let Some(state) = member_state {
        apply_member_state(&mut slot_style, state, palette);
    }
    if slot_style.face_background == SlotBackground::Legacy && !key_field.reads_state(chosen_image)
    {
        slot_style.background_color = None;
    }
    if let SlotBackground::Transparent(ink) = &mut slot_style.face_background
        && let Some((_, role)) =
            default_image.and_then(|image| parse_glyph_reference(image).ok().flatten())
    {
        *ink = face_role_color(crate::glyphs::role_name(role), palette);
    }
    // Panning belongs to any authored image which differs from this state's
    // provider default. Runtime images and defaults stay centred; authored
    // offsets remain stored for the next chosen image.
    if runtime_image.is_some() || !chosen_image {
        slot_style.image_offset_x = 0;
        slot_style.image_offset_y = 0;
    }
    let shown_default_glyph = is_default && matches!(slot_image, SlotImage::Glyph(_));
    slot_style.default_icon =
        shown_default_glyph || matches!(slot_image, SlotImage::NativeFace(NativeFace::TimerKey(_)));
    slot_style.needs_setup = presentation.is_some_and(NativePresentation::shows_setup_mark);
    if presentation.is_some_and(|value| value.needs_setup) {
        slot_style.show_title = true;
    }
    if kind == SlotKind::Dial
        && shown_default_glyph
        && slot_style.show_image
        && slot_style.alignment == Alignment::Bottom
    {
        // A strip bar owns one fitted title size. The stored value remains
        // untouched and becomes active again as soon as the title is free.
        slot_style.font_size = 64;
    }
    if presentation.is_some_and(|value| value.diagnostic) {
        slot_style.show_readout = true;
        slot_style.inherit_background = true;
    }
    slot_style.readout_classified = presentation.is_some() && !chosen_image;
    slot_style.readout_live = presentation.is_some_and(|value| value.readout_live)
        || presentation.is_some_and(|value| value.diagnostic);
    slot_style.free_title_contrast = runtime_image.is_none()
        && (matches!(slot_image, SlotImage::Glyph(_) | SlotImage::Raster(_))
            || matches!(state_image, SlotImage::Glyph(_) | SlotImage::Raster(_)));
    let author_show_image = slot_style.show_image;
    slot_style.failure_band = failure_band.is_some();
    let icon_dial = kind == SlotKind::Dial
        && slot_style.show_image
        && plugin.is_none()
        && deck_key_glyph_reference
        && matches!(slot_image, SlotImage::Glyph(_))
        && face.is_none();
    slot_style.full_deck_key_band = icon_dial;
    let background =
        member_state.map_or(state.background_colour, |member| member.background_colour);
    let dial_background =
        (kind == SlotKind::Dial).then(|| effective_dial_background(background, presented_face));
    let themed_dial = dial_background == Some(FaceBackground::Themed);
    if themed_dial {
        slot_style.inherit_background = false;
    }
    if default_native_face {
        // Default native-key drawings own these layers. The
        // ordinary Show toggles apply only after an author chooses an image.
        slot_style.show_image = true;
        slot_style.show_readout = true;
    }
    if kind == SlotKind::Dial
        && icon_dial
        && matches!(
            slot_style.face_background,
            SlotBackground::Legacy | SlotBackground::Themed
        )
        && slot_style.background_color.is_none()
        && !slot_style.inherit_background
        && let Some((_, role)) = glyph
    {
        slot_style.background_color =
            Some(face_role_color(crate::glyphs::role_name(role), palette));
        slot_style.inherit_background = false;
    }
    if slot_style.background_color.is_none()
        && let Some(NativeFace::TimerKey(timer)) = presented_face
    {
        let timer_background = match slot_style.face_background {
            SlotBackground::Legacy => Some(timer.background),
            SlotBackground::Themed => Some(TimerBackground::Themed),
            SlotBackground::Plate(_)
            | SlotBackground::ThemedDial(_)
            | SlotBackground::Transparent(_) => None,
        };
        let role = match timer_background {
            Some(TimerBackground::Themed) if slot_style.show_image => {
                glyph.map(|(_, role)| crate::glyphs::role_name(role))
            }
            Some(TimerBackground::Plate) => Some(timer.plate_colour.as_str()),
            Some(TimerBackground::Transparent) => Some("key_ground"),
            _ => None,
        };
        if let Some(role) = role {
            slot_style.background_color = Some(face_role_color(role, palette));
            slot_style.inherit_background = false;
        }
    }
    // Full-width Deck-Key glyphs already have their field and band. Keep
    // their original ink, just as for other faces already using a full field.
    if themed_dial && !slot_style.full_deck_key_band {
        let colour = match (presented_face, slot_image) {
            (
                Some(
                    NativeFace::VolumeDial(_)
                    | NativeFace::LevelDial(_)
                    | NativeFace::Multimedia(_),
                ),
                _,
            ) => palette.key_surface,
            (
                Some(NativeFace::Clock(_) | NativeFace::WorldClock(_) | NativeFace::GaugeKey(_)),
                _,
            ) => palette.background_deep,
            (_, SlotImage::Glyph(request)) if author_show_image => match request.style {
                GlyphStyle::Fixed { field, .. } => field,
                GlyphStyle::Themed => {
                    face_role_color(crate::glyphs::role_name(request.role), palette)
                }
            },
            _ => slot_style
                .background_color
                .unwrap_or(palette.background_deep),
        };
        apply_themed_dial_ground(&mut slot_style, colour);
    } else if let Some(background @ FaceBackground::Plate(_)) = dial_background {
        apply_dial_plate(&mut slot_style, background, palette);
    }
    let wall = wall.filter(|_| !themed_dial);
    let input = ComposeInput {
        state_image,
        title,
        // A level-dial face owns its value text. Painting the provider
        // readout again produced the Brightness dial's second, stale value.
        // Other native faces keep the ordinary readout layer (notably
        // Page Indicator's large page number plus its `position/count`).
        readout: if slot_style.failure_band || (slot_style.show_readout && !face_owns_readout) {
            readout
        } else {
            ""
        },
        image: slot_image,
        style: slot_style,
        palette,
    };
    let composed = match (kind, wall, scroll_phase) {
        (SlotKind::Dial, Some(wall), Some(scroll_phase)) => renderer
            .compose_segment_over_scrolled(width, height, &input, wall, time, scroll_phase)
            .map(|value| (value.raster, value.scroll_key)),
        (SlotKind::Dial, Some(wall), None) => renderer
            .compose_segment_over(width, height, &input, wall, time)
            .map(|raster| (raster, None)),
        (SlotKind::Key, _, Some(scroll_phase)) => time.map_or_else(
            || {
                renderer
                    .compose_key_rect_scrolled(width, height, &input, scroll_phase)
                    .map(|value| (value.raster, value.scroll_key))
            },
            |time| {
                renderer
                    .compose_key_rect_at_scrolled(width, height, &input, time, scroll_phase)
                    .map(|value| (value.raster, value.scroll_key))
            },
        ),
        (SlotKind::Key | SlotKind::Infobar, _, _) => time.map_or_else(
            || {
                renderer
                    .compose_key_rect(width, height, &input)
                    .map(|raster| (raster, None))
            },
            |time| {
                renderer
                    .compose_key_rect_at(width, height, &input, time)
                    .map(|raster| (raster, None))
            },
        ),
        (SlotKind::Dial, None, Some(scroll_phase)) => time.map_or_else(
            || {
                renderer
                    .compose_segment_scrolled(width, height, &input, scroll_phase)
                    .map(|value| (value.raster, value.scroll_key))
            },
            |time| {
                renderer
                    .compose_segment_at_scrolled(width, height, &input, time, scroll_phase)
                    .map(|value| (value.raster, value.scroll_key))
            },
        ),
        (SlotKind::Dial, None, None) => time.map_or_else(
            || {
                renderer
                    .compose_segment(width, height, &input)
                    .map(|raster| (raster, None))
            },
            |time| {
                renderer
                    .compose_segment_at(width, height, &input, time)
                    .map(|raster| (raster, None))
            },
        ),
    }
    .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))?;
    if let Some(scroll_key) = scroll_key {
        *scroll_key = composed.1;
    }
    let mut raster = composed.0;
    if let Some((mark, _)) = plugin.and_then(|display| display.result) {
        mark.draw(renderer, palette, &mut raster)?;
    }
    Ok(raster)
}

/// Resolve the dial's state and action settings to the mode shown in the
/// editor. An unset background resolves to Themed.
pub(super) fn effective_dial_background(
    background: FaceBackground,
    face: Option<&NativeFace>,
) -> FaceBackground {
    let FaceBackground::Legacy(colour) = background else {
        return background;
    };
    if let Ok(plate) = PlateColour::try_from(colour) {
        return FaceBackground::Plate(plate);
    }
    let from_role = |role: &str| {
        FaceBackground::Plate(PlateColour::Role(
            DeckColourRole::parse(role).unwrap_or(DeckColourRole::KeyGround),
        ))
    };
    let from_settings = |mode, role: &str, default| {
        if mode == default && (mode != DialBackground::Plate || role == "key_ground") {
            FaceBackground::Themed
        } else if mode == DialBackground::Plate {
            from_role(role)
        } else {
            FaceBackground::Transparent
        }
    };
    let plate = DialBackground::Plate;
    let transparent = DialBackground::Transparent;
    match face {
        Some(NativeFace::Clock(face)) => {
            from_settings(face.background, &face.plate_colour, transparent)
        }
        Some(NativeFace::WorldClock(face)) => {
            from_settings(face.background, &face.plate_colour, transparent)
        }
        Some(NativeFace::GaugeKey(face)) => {
            from_settings(face.background, &face.plate_colour, transparent)
        }
        Some(NativeFace::VolumeDial(face)) => {
            from_settings(face.background, &face.plate_colour, plate)
        }
        Some(NativeFace::LevelDial(face)) => {
            from_settings(face.background, &face.plate_colour, plate)
        }
        Some(NativeFace::Multimedia(face)) => {
            from_settings(face.background, &face.plate_colour, plate)
        }
        Some(NativeFace::TimerKey(face)) => match face.background {
            TimerBackground::Themed => FaceBackground::Themed,
            TimerBackground::Plate => from_role(&face.plate_colour),
            TimerBackground::Transparent => FaceBackground::Transparent,
        },
        _ => FaceBackground::Themed,
    }
}

fn apply_themed_dial_ground(style: &mut SlotStyle, colour: Color) {
    style.background_color = Some(colour);
    style.face_background = SlotBackground::ThemedDial(colour);
    style.inherit_background = false;
}

fn apply_dial_plate(style: &mut SlotStyle, background: FaceBackground, palette: &KeyPalette) {
    let (colour, mode) = SlotBackground::resolve(background, palette, palette.foreground_bright);
    style.background_color = colour;
    style.face_background = mode;
}

fn composition_plugin<'a>(
    child: &KeyFacePresentation,
    plugins: Option<&'a BTreeMap<String, Arc<PluginPresentation>>>,
) -> Option<&'a PluginPresentation> {
    child
        .context
        .as_deref()
        .and_then(|context| plugins?.get(context))
        .map(Arc::as_ref)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Wheel composition keeps geometry, clock, wall and plugin inputs explicit"
)]
fn compose_wheel(
    renderer: &Renderer,
    palette: &KeyPalette,
    images: &dyn SlotImageResolver,
    width: u32,
    height: u32,
    child: Option<&KeyFacePresentation>,
    time: Option<FaceTime>,
    wall: Option<&Raster>,
    scroll_phase: Option<Duration>,
    scroll_key: Option<&mut Option<ScrollKey>>,
    composition_clock: Option<&dyn RuntimeClock>,
    plugins: Option<&BTreeMap<String, Arc<PluginPresentation>>>,
    slot: CardSlot<'_>,
) -> Result<Raster, DeckError> {
    if let Some(child) = child.filter(|child| child.wheel_face == WheelFace::StandaloneDial) {
        let mut child_state = stored_state_from_member(&child.appearance);
        child_state.background_colour = LegacyFaceField::for_control(
            myxstream_actions::Controller::Encoder,
            child.face.is_some(),
            child.wheel_face,
        )
        .background(child_state.background_colour, false);
        let child_presentation = NativePresentation {
            diagnostic: child.diagnostic,
            needs_setup: child.needs_setup,
            target_unavailable: child.target_unavailable,
            face: child.face.clone(), // clone: the synthetic standalone presentation owns the provider's typed face.
            ..NativePresentation::default()
        };
        return compose_presented_over(
            renderer,
            palette,
            images,
            SlotKind::Dial,
            width,
            height,
            &child_state,
            Some(&child_presentation),
            composition_plugin(child, plugins),
            child_face_time(child, time, composition_clock),
            wall,
            scroll_phase,
            scroll_key,
            composition_clock,
        );
    }
    let child_raster = child
        .map(|child| {
            compose_key_face(
                renderer,
                palette,
                images,
                child,
                composition_plugin(child, plugins),
                64,
                child_face_time(child, time, composition_clock),
            )
        })
        .transpose()?;
    let composed = renderer
        .compose_wheel_card(
            child_raster.as_ref(),
            child.map_or("", |child| child.label.as_str()),
            child
                .and_then(|child| child.readout.as_deref())
                .unwrap_or(""),
            slot,
            scroll_phase,
        )
        .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))?;
    // An overlong name scrolls on the same paced frames as every other
    // marked line.
    if let Some(scroll_key) = scroll_key {
        *scroll_key = scroll_phase.and(composed.scroll_key);
    }
    Ok(composed.raster)
}

#[expect(
    clippy::too_many_arguments,
    reason = "key composition needs authored, provider, wall, scroll and clock inputs"
)]
pub(super) fn compose_key_composition(
    renderer: &Renderer,
    palette: &KeyPalette,
    images: &dyn SlotImageResolver,
    width: u32,
    height: u32,
    composition: &KeyComposition,
    state: &stored::State,
    time: Option<FaceTime>,
    wall: Option<&Raster>,
    scroll_phase: Option<Duration>,
    scroll_key: Option<&mut Option<ScrollKey>>,
    composition_clock: Option<&dyn RuntimeClock>,
    plugins: Option<&BTreeMap<String, Arc<PluginPresentation>>>,
) -> Result<Raster, DeckError> {
    let slot_style = key_composition_slot_style(state, palette, composition);
    let slot = CardSlot {
        style: &slot_style,
        palette,
        wall: wall.filter(|_| !matches!(slot_style.face_background, SlotBackground::ThemedDial(_))),
    };
    match composition {
        KeyComposition::Wheel { child } => compose_wheel(
            renderer,
            palette,
            images,
            width,
            height,
            child.as_deref(),
            time,
            wall,
            scroll_phase,
            scroll_key,
            composition_clock,
            plugins,
            slot,
        ),
        KeyComposition::Trigger {
            slots,
            captions,
            status,
            feedback,
        } => {
            let faces = slots.each_ref().map(|slot| {
                slot.as_deref()
                    .map(|child| {
                        compose_key_face(
                            renderer,
                            palette,
                            images,
                            child,
                            composition_plugin(child, plugins),
                            40,
                            child_face_time(child, time, composition_clock),
                        )
                    })
                    .transpose()
            });
            let [left_face, press_face, right_face] = faces;
            let (left_face, press_face, right_face) = (left_face?, press_face?, right_face?);
            let [left, press, right] = captions.each_ref();
            let columns = [
                trigger_column(
                    left_face.as_ref(),
                    left,
                    feedback.as_ref().filter(|value| value.slot == 0),
                ),
                trigger_column(
                    press_face.as_ref(),
                    press,
                    feedback.as_ref().filter(|value| value.slot == 1),
                ),
                trigger_column(
                    right_face.as_ref(),
                    right,
                    feedback.as_ref().filter(|value| value.slot == 2),
                ),
            ];
            renderer
                .compose_trigger_strip(columns, status.as_deref(), slot)
                .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))
        }
    }
}

/// A composition card stands on the slot's own ground: an authored colour,
/// the revealed strip wall, or an empty Wheel's default glyph-role ground.
pub(super) fn key_composition_slot_style(
    state: &stored::State,
    palette: &KeyPalette,
    composition: &KeyComposition,
) -> SlotStyle {
    let mut slot_style = style(state, palette);
    slot_style.full_deck_key_band = matches!(composition, KeyComposition::Wheel { child: None });
    if matches!(composition, KeyComposition::Wheel { child: None })
        && matches!(
            slot_style.face_background,
            SlotBackground::Legacy | SlotBackground::Themed
        )
        && slot_style.background_color.is_none()
        && !slot_style.inherit_background
    {
        let role = parse_glyph_reference(state.image.as_str())
            .ok()
            .flatten()
            .map(|(_, role)| role)
            .or_else(|| crate::glyphs::stored_deck_key(state.image.as_str()).map(|key| key.role));
        if let Some(role) = role {
            slot_style.background_color =
                Some(face_role_color(crate::glyphs::role_name(role), palette));
        }
    }
    match effective_dial_background(state.background_colour, None) {
        FaceBackground::Themed => {
            let colour = slot_style.background_color.unwrap_or(palette.key_surface);
            apply_themed_dial_ground(&mut slot_style, colour);
        }
        background @ FaceBackground::Plate(_) => {
            apply_dial_plate(&mut slot_style, background, palette);
        }
        _ => {}
    }
    slot_style
}

/// Whether a dial's presentation is a Trigger drawing an N5 sample away
/// from rest. The settled sample (scale 100, no offset) draws exactly the
/// rest face.
pub(super) fn moving_trigger_feedback(presentation: &NativePresentation) -> bool {
    matches!(
        presentation.key_composition.as_ref(),
        Some(KeyComposition::Trigger {
            feedback: Some(feedback),
            ..
        }) if feedback.scale != 100 || feedback.offset_x != 0
    )
}

/// One Trigger column for the renderer: the composed tile, the provider's
/// caption text and its separate turn mark.
pub(super) fn trigger_column<'a>(
    face: Option<&'a Raster>,
    caption: &'a TriggerCaption,
    feedback: Option<&myxstream_actions::presentation::TriggerFeedback>,
) -> TriggerSlot<'a> {
    TriggerSlot {
        face,
        caption: caption.text.as_str(),
        mark: caption.mark,
        scale: feedback.map_or(100, |value| value.scale),
        offset_x: feedback.map_or(0, |value| value.offset_x),
    }
}

pub(super) fn child_face_time(
    child: &KeyFacePresentation,
    fallback: Option<FaceTime>,
    clock: Option<&dyn RuntimeClock>,
) -> Option<FaceTime> {
    let zone = match child.face.as_ref() {
        Some(NativeFace::Clock(face)) => face.zone.as_deref(),
        Some(NativeFace::WorldClock(face)) => face.zone.as_deref(),
        _ => return fallback,
    };
    clock
        .map(|clock| clock.face_time_at(zone, &clock.now()))
        .or(fallback)
}

/// A Wheel or Trigger child's tile: its key reduced to the picture layer.
/// A missing child keeps the missing treatment a missing key's
/// picture gets: its stored picture on the inherited
/// ground, else the missing-picture letter disc. A child picture that cannot
/// be resolved falls back within its own tile, never across the strip. A
/// running plugin child's `plugin` view supplies its runtime image under
/// the plugin key's precedence.
pub(super) fn compose_key_face(
    renderer: &Renderer,
    palette: &KeyPalette,
    images: &dyn SlotImageResolver,
    child: &KeyFacePresentation,
    plugin: Option<&PluginPresentation>,
    side: u32,
    time: Option<FaceTime>,
) -> Result<Raster, DeckError> {
    let mut state = stored_state_from_member(&child.appearance);
    state.show_title = false;
    state.show_readout = false;
    if child.diagnostic {
        state.inherit_background = true;
        if state.image.as_str().is_empty() {
            return missing_child_picture(renderer, palette, &state, side);
        }
    }
    let presentation = NativePresentation {
        state: child.state,
        readout: None,
        available: child.available,
        diagnostic: false,
        needs_setup: child.needs_setup,
        target_unavailable: child.target_unavailable,
        face: child.face.clone(), // clone: key composition owns a temporary typed face for this draw.
        default_image: child.default_image.clone(), // clone: native-default selection outlives the borrowed payload.
        ..NativePresentation::default()
    };
    let compose = |state: &stored::State| {
        compose_presented_over(
            renderer,
            palette,
            images,
            SlotKind::Key,
            side,
            side,
            state,
            Some(&presentation),
            plugin,
            time,
            None,
            None,
            None,
            None,
        )
    };
    match compose(&state) {
        Err(DeckError::Render(RenderFailure::MissingSlotImage)) if child.diagnostic => {
            missing_child_picture(renderer, palette, &state, side)
        }
        Err(DeckError::Render(RenderFailure::MissingSlotImage)) => {
            state.image = stored::StateImage::default();
            compose(&state)
        }
        result => result,
    }
}

/// A missing child with no picture to keep: the disc a key draws for a
/// picture it cannot find, always reading `?`, the
/// not-found mark, never a letter of the child's Title, on the inherited
/// ground.
pub(super) fn missing_child_picture(
    renderer: &Renderer,
    palette: &KeyPalette,
    state: &stored::State,
    side: u32,
) -> Result<Raster, DeckError> {
    let mut slot_style = style(state, palette);
    slot_style.show_image = true;
    let input = ComposeInput {
        state_image: SlotImage::None,
        title: "",
        readout: "",
        image: SlotImage::Glyph(GlyphRequest {
            id: "?",
            source: GlyphSource::LetterDisc,
            role: GlyphRole::Nav,
            style: GlyphStyle::Themed,
        }),
        style: slot_style,
        palette,
    };
    renderer
        .compose_key_rect(side, side, &input)
        .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))
}

pub(super) fn stored_state_from_member(member: &MemberState) -> stored::State {
    stored::State {
        title: stored::StateText::new(member.title.text.as_str())
            .unwrap_or_else(stored::StateText::empty),
        text: stored::StateText::new(member.text.as_str()).unwrap_or_else(stored::StateText::empty),
        show_title: member.title.show,
        show_image: member.show_image,
        show_readout: member.show_readout,
        colour: member.title.colour,
        background_colour: member.background_colour,
        font_family: match member.title.font_family {
            MemberFontFamily::Sans => stored::FontFamily::Sans,
            MemberFontFamily::Serif => stored::FontFamily::Serif,
            MemberFontFamily::Mono => stored::FontFamily::Mono,
        },
        font_size: stored::FontSize::clamped(i64::from(member.title.font_size)),
        bold: member.title.bold,
        italic: member.title.italic,
        inherit_background: member.inherit_background,
        alignment: match member.alignment {
            MemberAlignment::Top => stored::Alignment::Top,
            MemberAlignment::Middle => stored::Alignment::Middle,
            MemberAlignment::Bottom => stored::Alignment::Bottom,
        },
        image: stored::StateImage::new(member.image.as_str()).unwrap_or_default(),
        image_scale: stored::ImageScale::clamped(i64::from(member.image_scale)),
        image_offset_x: stored::ImageOffset::clamped(i64::from(member.image_offset_x)),
        image_offset_y: stored::ImageOffset::clamped(i64::from(member.image_offset_y)),
        extra: serde_json::Map::new(),
    }
}

pub(super) fn apply_member_state(style: &mut SlotStyle, state: &MemberState, palette: &KeyPalette) {
    style.show_title = false;
    style.text_color = colour(state.title.colour, palette);
    style.font_family = match state.title.font_family {
        MemberFontFamily::Sans => FontFamily::Sans,
        MemberFontFamily::Serif => FontFamily::Serif,
        MemberFontFamily::Mono => FontFamily::Mono,
    };
    style.font_size = state.title.font_size;
    style.bold = state.title.bold;
    style.italic = state.title.italic;
    style.show_image = state.show_image;
    style.show_readout = state.show_readout;
    (style.background_color, style.face_background) =
        background_style(state.background_colour, &state.image, palette);
    style.inherit_background = state.inherit_background;
    style.alignment = match state.alignment {
        MemberAlignment::Top => Alignment::Top,
        MemberAlignment::Middle => Alignment::Middle,
        MemberAlignment::Bottom => Alignment::Bottom,
    };
    style.image_scale = state.image_scale;
    style.image_offset_x = state.image_offset_x;
    style.image_offset_y = state.image_offset_y;
}

pub(super) fn member_state(state: &stored::State) -> MemberState {
    MemberState {
        title: MemberTitle {
            text: stored_title(state).to_owned(),
            show: state.show_title,
            colour: state.colour,
            font_family: match state.font_family {
                stored::FontFamily::Sans => MemberFontFamily::Sans,
                stored::FontFamily::Serif => MemberFontFamily::Serif,
                stored::FontFamily::Mono => MemberFontFamily::Mono,
            },
            font_size: u16::try_from(state.font_size.get()).unwrap_or(18),
            bold: state.bold,
            italic: state.italic,
        },
        text: state.text.as_str().to_owned(),
        image: state.image.as_str().to_owned(),
        show_image: state.show_image,
        show_readout: state.show_readout,
        background_colour: state.background_colour,
        inherit_background: state.inherit_background,
        alignment: match state.alignment {
            stored::Alignment::Top => MemberAlignment::Top,
            stored::Alignment::Middle => MemberAlignment::Middle,
            stored::Alignment::Bottom => MemberAlignment::Bottom,
        },
        image_scale: u16::try_from(state.image_scale.get()).unwrap_or(100),
        image_offset_x: i16::try_from(state.image_offset_x.get()).unwrap_or(0),
        image_offset_y: i16::try_from(state.image_offset_y.get()).unwrap_or(0),
    }
}

fn stored_title(state: &stored::State) -> &str {
    let user = state.title.as_str();
    if user.is_empty() {
        state
            .extra
            .get("providerDefaultTitle")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
    } else {
        user
    }
}

pub(super) fn uses_provider_default_image(state: &stored::State, reference: &str) -> bool {
    reference.is_empty()
        || state
            .extra
            .get("providerDefaultImage")
            .and_then(serde_json::Value::as_str)
            == Some(reference)
}

pub(super) fn provider_default_title<'a>(
    state: &'a stored::State,
    plugin: &'a PluginPresentation,
) -> Option<&'a str> {
    plugin
        .shown_default()
        .and_then(|state| state.title.as_deref())
        .or_else(|| {
            state
                .extra
                .get("providerDefaultTitle")
                .and_then(serde_json::Value::as_str)
        })
}

/// A plugin key's one title for the presented state: the user's,
/// unless empty or locked by
/// `UserTitleEnabled: false`; else the plugin's runtime title
/// (`setTitle`, where `""` is an empty title); else the manifest's
/// `States[i].Title`.
pub(super) fn plugin_title<'a>(
    state: &'a stored::State,
    plugin: &'a PluginPresentation,
) -> &'a str {
    let user = state.title.as_str();
    if plugin.user_title_enabled && !user.is_empty() {
        return user;
    }
    plugin
        .shown_override()
        .and_then(|state| state.title.as_deref())
        .or_else(|| provider_default_title(state, plugin))
        .unwrap_or_default()
}

pub(super) fn parse_glyph_reference(
    reference: &str,
) -> Result<Option<(&str, GlyphRole)>, DeckError> {
    let Some(value) = reference.strip_prefix("glyph:") else {
        return Ok(None);
    };
    let mut parts = value.split(':');
    let id = parts.next().unwrap_or_default();
    let role = match parts.next().unwrap_or_default() {
        "red" => GlyphRole::Red,
        "green" => GlyphRole::Green,
        "blue" => GlyphRole::Blue,
        "cyan" => GlyphRole::Cyan,
        "magenta" => GlyphRole::Magenta,
        "yellow" => GlyphRole::Yellow,
        "orange" => GlyphRole::Orange,
        "nav" => GlyphRole::Nav,
        _ => return Err(DeckError::Render(RenderFailure::InvalidGlyphReference)),
    };
    let style = parts.next().unwrap_or("action");
    if id.is_empty() || !matches!(style, "action" | "rest" | "nav") || parts.next().is_some() {
        return Err(DeckError::Render(RenderFailure::InvalidGlyphReference));
    }
    Ok(Some((id, role)))
}

pub(super) fn style(state: &stored::State, palette: &KeyPalette) -> SlotStyle {
    let (background_color, face_background) =
        background_style(state.background_colour, state.image.as_str(), palette);
    SlotStyle {
        show_image: state.show_image,
        show_title: state.show_title,
        show_readout: state.show_readout,
        text_color: colour(state.colour, palette),
        background_color,
        face_background,
        font_family: match state.font_family {
            stored::FontFamily::Sans => FontFamily::Sans,
            stored::FontFamily::Serif => FontFamily::Serif,
            stored::FontFamily::Mono => FontFamily::Mono,
        },
        font_size: u16::try_from(state.font_size.get()).unwrap_or(18),
        bold: state.bold,
        italic: state.italic,
        inherit_background: state.inherit_background,
        full_deck_key_band: false,
        failure_band: false,
        readout_classified: false,
        readout_live: false,
        default_icon: false,
        needs_setup: false,
        free_title_contrast: false,
        alignment: match state.alignment {
            stored::Alignment::Top => Alignment::Top,
            stored::Alignment::Middle => Alignment::Middle,
            stored::Alignment::Bottom => Alignment::Bottom,
        },
        image_scale: u16::try_from(state.image_scale.get()).unwrap_or(100),
        image_offset_x: i16::try_from(state.image_offset_x.get()).unwrap_or(0),
        image_offset_y: i16::try_from(state.image_offset_y.get()).unwrap_or(0),
    }
}

fn background_style(
    background: FaceBackground,
    image: &str,
    palette: &KeyPalette,
) -> (Option<Color>, SlotBackground) {
    let role = parse_glyph_reference(image)
        .ok()
        .flatten()
        .map(|(_, role)| role)
        .or_else(|| crate::glyphs::stored_deck_key(image).map(|key| key.role));
    let ink = role.map_or(palette.foreground_bright, |role| {
        face_role_color(crate::glyphs::role_name(role), palette)
    });
    SlotBackground::resolve(background, palette, ink)
}

pub(super) fn colour(value: ColorOrTheme, palette: &KeyPalette) -> Option<Color> {
    match value {
        ColorOrTheme::Theme => None,
        ColorOrTheme::Hex(value) => Some(value.rgb()),
        ColorOrTheme::Role(role) => Some(myxstream_artwork::deck_colour(role, palette)),
    }
}

pub(super) fn png_key(raster: &Raster) -> Result<KeyImage, DeckError> {
    let png = encode_preview_png(raster).map_err(|_| DeckError::PreviewTooLarge)?;
    KeyImage::from_png(png).map_err(|_| DeckError::PreviewTooLarge)
}

pub(super) fn png_dial(raster: &Raster) -> Result<DialImage, DeckError> {
    let png = encode_preview_png(raster).map_err(|_| DeckError::PreviewTooLarge)?;
    DialImage::from_png(png).map_err(|_| DeckError::PreviewTooLarge)
}

#[cfg(any(test, feature = "bench"))]
pub(crate) fn synthetic_theme_for_tests() -> DeckTheme {
    use myxstream_core::skin::source::SkinSource as _;
    let keys = KeyPalette::from_theme_text(None);
    let artwork = artwork_tokens(&keys, keys.background_deep);
    DeckTheme {
        art_palette: ArtworkPalette::complete(artwork, None),
        artwork,
        keys,
        wash: myxstream_artwork::FixedSkinSource::builtin()
            .read()
            .mapping
            .deck
            .wash,
        theme: String::from("test"),
        art: test_art(),
    }
}

/// The built-in skin's art choices for a theme it does not know: the
/// default `follow` wall and the skin's wordmark role.
#[cfg(any(test, feature = "bench"))]
pub(crate) fn test_art() -> DeckArt {
    use myxstream_core::skin::source::SkinSource as _;
    DeckArt {
        follow: myxstream_artwork::FollowArt::Default,
        wordmark: myxstream_artwork::FixedSkinSource::builtin()
            .read()
            .mapping
            .deck
            .wordmark,
    }
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::{compose, synthetic_brand_for_tests};
