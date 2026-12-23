//! Wheel cards and the three Action Trigger columns.

use myxstream_actions::{
    ActionUuid, Settings,
    manifest::Catalogue,
    presentation::{
        KeyComposition, KeyFacePresentation, NativeFace, TriggerCaption, TurnMark, WheelFace,
    },
};
use myxstream_deck_model::containers::ChildSlot;

use super::super::{
    context::{Child, Context, FaceFailure, Validity},
    outcome,
    services::{ControlRows, HostSnapshot},
};
use super::{
    child_label, child_view, composition_child, feedback_of, non_empty, plain_readout,
    presented_state, zone_caption,
};
use crate::manifests::ActionKind;

/// What a dial key composition reads besides its context: the
/// catalogue and snapshots it presents from, and where each child's key
/// picture comes from. The live actor passes the child's live key face; the
/// authoring preview passes the face its provider poses for a stored control.
pub(in crate::host) struct CompositionSources<'a> {
    pub(in crate::host) catalogue: &'a Catalogue,
    pub(in crate::host) rows: &'a ControlRows,
    pub(in crate::host) host: &'a HostSnapshot,
    /// The child's key face in its presented state.
    pub(in crate::host) face: &'a dyn Fn(&Child, u16, bool) -> Option<NativeFace>,
    pub(in crate::host) target_unavailable: &'a dyn Fn(&str) -> bool,
}

/// An Action Trigger's columns in turn-left, press, turn-right order.
const TRIGGER_SLOTS: [ChildSlot; 3] = [ChildSlot::RotateCcw, ChildSlot::Press, ChildSlot::RotateCw];

/// The Wheel card or Trigger strip `context` presents, or `None`
/// for any other action. The live slot and the authoring preview both build
/// it here, so a preview reads exactly what the deck reads for the same
/// runtime memory.
pub(in crate::host) fn key_composition(
    context: &Context,
    sources: &CompositionSources<'_>,
) -> Option<KeyComposition> {
    match context.kind {
        ActionKind::DialSelector => Some(KeyComposition::Wheel {
            child: composition_child(context).map(|selected| {
                let wheel_face = crate::manifests::find_action(sources.catalogue, &selected.uuid)
                    .and_then(|action| action.extension.as_ref()?.wheel_face)
                    .unwrap_or_default();
                let readout = (wheel_face == WheelFace::Card)
                    .then(|| wheel_readout(context, selected, sources.rows, sources.host));
                // A report outranks the readout, except for a missing child,
                // which always reads `Missing`.
                let readout = match (readout, context.memory.report.as_deref()) {
                    (Some(_), Some(report)) if report != outcome::READY && !selected.missing => {
                        Some(report.to_owned())
                    }
                    (readout, _) => readout,
                };
                Box::new(key_face_presentation(
                    context, selected, sources, readout, wheel_face,
                ))
            }),
        }),
        ActionKind::DialTrigger => {
            let children = TRIGGER_SLOTS.map(|slot| {
                context
                    .children
                    .iter()
                    .find(|child| child.slot() == Some(slot))
            });
            let slots = children.map(|child| {
                child.map(|child| {
                    Box::new(key_face_presentation(
                        context,
                        child,
                        sources,
                        None,
                        WheelFace::Card,
                    ))
                })
            });
            let [left, press, right] = children;
            let [left_face, press_face, right_face] = slots.each_ref();
            let [left_slot, press_slot, right_slot] = TRIGGER_SLOTS;
            let caption = |slot, child: Option<&Child>, face: &Option<Box<KeyFacePresentation>>| {
                trigger_caption(sources.catalogue, context, slot, child, face.as_deref())
            };
            let captions = [
                caption(left_slot, left, left_face),
                caption(press_slot, press, press_face),
                caption(right_slot, right, right_face),
            ];
            Some(KeyComposition::Trigger {
                slots,
                captions,
                status: trigger_status(context),
                feedback: context.memory.trigger_feedback,
            })
        }
        _ => None,
    }
}

/// The selected Wheel child's readout: `Missing`, `Unavailable`,
/// `Navigate`, `Muted` or `Live`, its own status, else `Push to run`.
pub(super) fn wheel_readout(
    context: &Context,
    child: &Child,
    rows: &ControlRows,
    host: &HostSnapshot,
) -> String {
    let view = child_view(context, child);
    let feedback = feedback_of(context, &view, rows, host);
    if child.missing {
        String::from(outcome::MISSING)
    } else if !feedback.available {
        String::from(outcome::UNAVAILABLE)
    } else if child.kind == Some(ActionKind::Navigate) {
        String::from("Navigate")
    } else if child.kind == Some(ActionKind::AudioMute) {
        let muted = feedback.row.and_then(|row| row.muted) == Some(true);
        String::from(if muted { "Muted" } else { "Live" })
    } else if feedback.status.is_empty() {
        String::from("Push to run")
    } else {
        feedback.status
    }
}

/// One Trigger column's caption. An empty slot reads its manifest
/// slot word, with the turn slots' direction as a separate mark. An occupied
/// slot reads `Missing` for a missing child, `Configure` while its settings
/// are unconfigured or invalid, `Unavailable` while it cannot run, and
/// otherwise its name.
fn trigger_caption(
    catalogue: &Catalogue,
    context: &Context,
    slot: ChildSlot,
    child: Option<&Child>,
    face: Option<&KeyFacePresentation>,
) -> TriggerCaption {
    let (Some(child), Some(face)) = (child, face) else {
        return empty_slot_caption(catalogue, &context.uuid, slot);
    };
    let text = if child.missing {
        String::from(outcome::MISSING)
    } else if !matches!(child.settings, Validity::Valid(_)) {
        String::from("Configure")
    } else if !face.available {
        String::from(outcome::UNAVAILABLE)
    } else {
        // clone: the caption owns its text independently of the child face.
        face.label.clone()
    };
    TriggerCaption { text, mark: None }
}

/// An empty Trigger slot's caption: the manifest slot label, whose turn
/// direction becomes the mark (`Turn left` reads `Turn` with a left mark).
fn empty_slot_caption(
    catalogue: &Catalogue,
    action: &ActionUuid,
    slot: ChildSlot,
) -> TriggerCaption {
    let value = serde_json::to_value(slot).ok();
    let label = crate::manifests::find_action(catalogue, action)
        .and_then(|action| action.extension.as_ref()?.children.as_ref()?.slots.as_ref())
        .and_then(|selector| {
            selector
                .options
                .iter()
                .find(|option| Some(&option.value) == value.as_ref())
        })
        .map_or("", |option| option.label.as_str());
    let (mark, direction) = match slot {
        ChildSlot::RotateCcw => (Some(TurnMark::Left), " left"),
        ChildSlot::RotateCw => (Some(TurnMark::Right), " right"),
        _ => (None, ""),
    };
    let text = mark
        .and_then(|_| label.strip_suffix(direction))
        .unwrap_or(label);
    TriggerCaption {
        text: text.to_owned(),
        mark,
    }
}

/// The Trigger's status line: only the last gesture's failure.
/// Static problems belong to their own slot and never make siblings inert.
fn trigger_status(context: &Context) -> Option<String> {
    context
        .memory
        .report
        .as_ref()
        .filter(|_| context.memory.report_failed)
        // clone: the status owns its text independently of the slot memory.
        .cloned()
}

pub(super) fn failure_band(context: &Context) -> Option<String> {
    matches!(
        context.memory.face_failure,
        Some(FaceFailure::FailureBand(_))
    )
    .then(|| context.memory.report.as_deref().map(outcome::failure_band))
    .flatten()
}

/// What to call a composition child: its Title, a clock's zone caption, its
/// contextual label, else its action's name.
pub(super) fn composition_label(
    catalogue: &Catalogue,
    child: &Child,
    rows: &ControlRows,
    state: u16,
) -> String {
    if !child.title.is_empty() {
        return child.title.clone(); // clone: the card or caption owns its label.
    }
    if matches!(child.kind, Some(ActionKind::Clock | ActionKind::WorldClock)) {
        return child
            .settings
            .settings()
            .map(|settings| zone_caption(settings, state).1)
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| {
                String::from(match child.kind {
                    Some(ActionKind::WorldClock) => "Local",
                    _ => "Local time",
                })
            });
    }
    let contextual = child_label(child, rows);
    if !contextual.is_empty() {
        return contextual;
    }
    crate::manifests::find_action(catalogue, &child.uuid)
        .map(|action| action.name.clone()) // clone: the presentation owns the manifest label.
        .unwrap_or_default()
}

/// One child as the key it would be: its presented state, stored
/// appearance, label, readout, availability and key face.
fn key_face_presentation(
    context: &Context,
    child: &Child,
    sources: &CompositionSources<'_>,
    readout: Option<String>,
    wheel_face: WheelFace,
) -> KeyFacePresentation {
    let mut view = child_view(context, child);
    view.dial = wheel_face == WheelFace::StandaloneDial;
    let feedback = feedback_of(context, &view, sources.rows, sources.host);
    let state = presented_state(&view, &feedback, false);
    let index = usize::from(state).min(child.states.len().saturating_sub(1));
    let mut appearance = child.states.get(index).cloned().unwrap_or_default();
    if wheel_face == WheelFace::Card {
        appearance.title.text.clear();
    }
    if appearance.image.is_empty() {
        child.face(state).clone_into(&mut appearance.image);
    }
    let mut face = (sources.face)(child, state, view.dial);
    let empty = Settings::default();
    let settings = child.settings.face_settings().unwrap_or(&empty);
    let default_image =
        crate::manifests::seeded_images(sources.catalogue, &child.uuid, child.controller, settings)
            .and_then(|images| images.into_iter().nth(index).flatten());
    if let (Some(default), Some(NativeFace::GlyphKey { replaces, .. })) =
        (default_image.as_ref(), face.as_mut())
        && let Some(action) = crate::manifests::find_action(sources.catalogue, &child.uuid)
    {
        let states = action.effective_states(child.controller, settings);
        if let Some(image) = states.get(index).map(|state| state.image.as_str()) {
            image.clone_into(replaces);
        } else {
            default.clone_into(replaces);
        }
    }
    let fallback = plain_readout(sources.catalogue, &view, &feedback, false);
    let fallback = (!(matches!(child.settings, Validity::Unconfigured(_))
        && fallback == outcome::CONFIGURE_ACTION))
        .then_some(fallback)
        .and_then(non_empty);
    KeyFacePresentation {
        // clone: the tile owns the plugin child's context id.
        context: child.external.then(|| child.id.clone()),
        state,
        label: composition_label(sources.catalogue, child, sources.rows, view.state),
        appearance,
        readout: readout.or(fallback),
        available: feedback.available && !child.missing,
        needs_setup: matches!(child.settings, Validity::Unconfigured(_)),
        target_unavailable: (sources.target_unavailable)(&child.id)
            || super::super::system::child_target_unavailable(
                context,
                child,
                sources.host,
                sources.rows,
            ),
        diagnostic: child.missing,
        face,
        default_image,
        wheel_face,
    }
}
