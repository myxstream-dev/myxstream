//! Control bindings and provider deployment projections.

use super::{
    ActionDeviceId, ActionId, ChildBinding, Composition, ContextBinding, ControlPosition,
    Controller, DeckError, MemberAlignment, MemberFontFamily, MemberState, MemberTitle, SlotKind,
};

#[cfg(test)]
use super::{ProviderIndex, Snapshot, deployed_context_binding};

/// The binding stored dial `control` appears with at dial `index` on
/// `device`: what a provider's authoring preview of that dial reads, so it
/// presents what the deployed context would. `available` decides
/// each child's presence as the deployment does.
pub(crate) fn dial_preview_binding(
    device: &ActionDeviceId,
    control: &myxstream_deck_model::codec::deck_state::Control,
    index: u8,
    available: impl Copy + Fn(&myxstream_deck_model::codec::deck_state::Control) -> bool,
) -> Result<ContextBinding, DeckError> {
    binding_at(
        // clone: the binding owns the previewed device identity.
        device.clone(),
        control,
        SlotKind::Dial,
        ControlPosition {
            column: u16::from(index),
            row: 0,
        },
        available,
    )
}

pub(super) fn binding_at(
    device: ActionDeviceId,
    control: &myxstream_deck_model::codec::deck_state::Control,
    kind: SlotKind,
    position: ControlPosition,
    available: impl Copy + Fn(&myxstream_deck_model::codec::deck_state::Control) -> bool,
) -> Result<ContextBinding, DeckError> {
    Ok(ContextBinding {
        action: ActionId {
            plugin: myxstream_actions::PluginUuid::new(control.action.plugin.as_str()),
            action: myxstream_actions::ActionUuid::new(control.action.uuid.as_str()),
        },
        controller: action_controller(control.controller),
        device,
        position,
        deployment: None,
        settings: control.settings.clone(), // clone: the appeared provider context owns admitted settings.
        resources: control.resources.clone(), // clone: the deployed context owns package-relative references.
        state: (kind == SlotKind::Key)
            .then(|| u16::try_from(control.initial_state.get()).ok())
            .flatten(),
        is_in_multi_action: false,
        composition: Box::new(composition(control, available)?),
    })
}

pub(super) const fn action_controller(
    controller: myxstream_deck_model::containers::Controller,
) -> Controller {
    match controller {
        myxstream_deck_model::containers::Controller::Keypad => Controller::Keypad,
        myxstream_deck_model::containers::Controller::Encoder => Controller::Encoder,
        myxstream_deck_model::containers::Controller::Neo => Controller::Neo,
    }
}

pub(super) const fn controller_key(controller: Controller) -> u8 {
    match controller {
        Controller::Keypad => 0,
        Controller::Encoder => 1,
        Controller::Neo => 2,
    }
}

pub(super) fn composition(
    control: &myxstream_deck_model::codec::deck_state::Control,
    available: impl Copy + Fn(&myxstream_deck_model::codec::deck_state::Control) -> bool,
) -> Result<Composition, DeckError> {
    let children = control
        .children
        .iter()
        .map(|child| child_binding(child, available(child)))
        .collect::<Result<Vec<_>, _>>()?;
    let gesture_child =
        |gesture: &myxstream_deck_model::codec::deck_state::Gesture| match &gesture.kind {
            myxstream_deck_model::codec::deck_state::GestureKind::Action { control } => {
                child_binding(control, available(control)).map(Some)
            }
            myxstream_deck_model::codec::deck_state::GestureKind::Choice { .. } => Ok(None),
        };
    let double_press = control
        .gestures
        .double_press
        .as_ref()
        .map(gesture_child)
        .transpose()?
        .flatten();
    let hold = control
        .gestures
        .hold
        .as_ref()
        .map(gesture_child)
        .transpose()?
        .flatten();
    let bank = control.dial_bank.as_ref().map_or(Ok(Vec::new()), |bank| {
        bank.members
            .iter()
            .map(|member| child_binding(member, available(member)))
            .collect::<Result<Vec<_>, _>>()
    })?;
    Ok(Composition {
        children,
        double_press,
        hold,
        bank,
    })
}

pub(super) fn child_binding(
    control: &myxstream_deck_model::codec::deck_state::Control,
    available: bool,
) -> Result<ChildBinding, DeckError> {
    let container = control
        .container
        .as_ref()
        .map(serde_json::to_value)
        .transpose()
        .map_err(|_| DeckError::Internal("container binding could not be encoded"))?
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    Ok(ChildBinding {
        id: control.id.as_str().to_owned(),
        action: ActionId {
            plugin: myxstream_actions::PluginUuid::new(control.action.plugin.as_str()),
            action: myxstream_actions::ActionUuid::new(control.action.uuid.as_str()),
        },
        available,
        controller: action_controller(control.controller),
        settings: control.settings.clone(), // clone: the appeared composition owns child settings.
        container,
        title: control
            .states
            .first()
            .map_or_else(String::new, |state| state.title.as_str().to_owned()),
        states: control
            .states
            .iter()
            .map(|state| MemberState {
                title: MemberTitle {
                    text: state.title.as_str().to_owned(),
                    show: state.show_title,
                    colour: state.colour,
                    font_family: match state.font_family {
                        myxstream_deck_model::codec::deck_state::FontFamily::Sans => {
                            MemberFontFamily::Sans
                        }
                        myxstream_deck_model::codec::deck_state::FontFamily::Serif => {
                            MemberFontFamily::Serif
                        }
                        myxstream_deck_model::codec::deck_state::FontFamily::Mono => {
                            MemberFontFamily::Mono
                        }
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
                    myxstream_deck_model::codec::deck_state::Alignment::Top => MemberAlignment::Top,
                    myxstream_deck_model::codec::deck_state::Alignment::Middle => {
                        MemberAlignment::Middle
                    }
                    myxstream_deck_model::codec::deck_state::Alignment::Bottom => {
                        MemberAlignment::Bottom
                    }
                },
                image_scale: u16::try_from(state.image_scale.get()).unwrap_or(100),
                image_offset_x: i16::try_from(state.image_offset_x.get()).unwrap_or(0),
                image_offset_y: i16::try_from(state.image_offset_y.get()).unwrap_or(0),
            })
            .collect(),
    })
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::context_binding;
