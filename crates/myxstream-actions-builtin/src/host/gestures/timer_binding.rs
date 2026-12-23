//! Binding comparisons for preserving active timers.

use myxstream_actions::events::ContextBinding;
use serde_json::{Map, Value};

pub(super) fn timer_binding_equal(
    catalogue: &myxstream_actions::manifest::Catalogue,
    left: &ContextBinding,
    right: &ContextBinding,
) -> bool {
    let ContextBinding {
        action: left_action,
        controller: left_controller,
        device: left_device,
        position: left_position,
        deployment: left_deployment,
        settings: left_settings,
        resources: left_resources,
        state: left_state,
        is_in_multi_action: left_is_in_multi_action,
        composition: left_composition,
    } = left;
    let ContextBinding {
        action: right_action,
        controller: right_controller,
        device: right_device,
        position: right_position,
        deployment: right_deployment,
        settings: right_settings,
        resources: right_resources,
        state: right_state,
        is_in_multi_action: right_is_in_multi_action,
        composition: right_composition,
    } = right;
    left_action == right_action
        && left_controller == right_controller
        && left_device == right_device
        && left_position == right_position
        && left_deployment == right_deployment
        && timer_settings_equal(
            catalogue,
            &left_action.action,
            left_settings,
            right_settings,
        )
        && left_resources == right_resources
        && left_state == right_state
        && left_is_in_multi_action == right_is_in_multi_action
        && timer_composition_equal(catalogue, left_composition, right_composition)
}

fn timer_composition_equal(
    catalogue: &myxstream_actions::manifest::Catalogue,
    left: &myxstream_actions::events::Composition,
    right: &myxstream_actions::events::Composition,
) -> bool {
    let myxstream_actions::events::Composition {
        children: left_children,
        double_press: left_double_press,
        hold: left_hold,
        bank: left_bank,
    } = left;
    let myxstream_actions::events::Composition {
        children: right_children,
        double_press: right_double_press,
        hold: right_hold,
        bank: right_bank,
    } = right;
    timer_children_equal(catalogue, left_children, right_children)
        && timer_optional_child_equal(
            catalogue,
            left_double_press.as_ref(),
            right_double_press.as_ref(),
        )
        && timer_optional_child_equal(catalogue, left_hold.as_ref(), right_hold.as_ref())
        && timer_children_equal(catalogue, left_bank, right_bank)
}

fn timer_optional_child_equal(
    catalogue: &myxstream_actions::manifest::Catalogue,
    left: Option<&myxstream_actions::events::ChildBinding>,
    right: Option<&myxstream_actions::events::ChildBinding>,
) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => timer_child_equal(catalogue, left, right),
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
    }
}

fn timer_children_equal(
    catalogue: &myxstream_actions::manifest::Catalogue,
    left: &[myxstream_actions::events::ChildBinding],
    right: &[myxstream_actions::events::ChildBinding],
) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| timer_child_equal(catalogue, left, right))
}

fn timer_child_equal(
    catalogue: &myxstream_actions::manifest::Catalogue,
    left: &myxstream_actions::events::ChildBinding,
    right: &myxstream_actions::events::ChildBinding,
) -> bool {
    let myxstream_actions::events::ChildBinding {
        id: left_id,
        action: left_action,
        available: left_available,
        controller: left_controller,
        settings: left_settings,
        container: left_container,
        title: left_title,
        states: left_states,
    } = left;
    let myxstream_actions::events::ChildBinding {
        id: right_id,
        action: right_action,
        available: right_available,
        controller: right_controller,
        settings: right_settings,
        container: right_container,
        title: right_title,
        states: right_states,
    } = right;
    if left_action != right_action
        || left_id != right_id
        || left_available != right_available
        || left_controller != right_controller
        || left_container != right_container
    {
        return false;
    }
    if left_action.plugin.as_str() != crate::manifests::ids::PROVIDER
        || left_action.action.as_str() != crate::manifests::ids::DECK_TIMER
    {
        return left_settings == right_settings
            && left_title == right_title
            && left_states == right_states;
    }
    timer_settings_equal(
        catalogue,
        &left_action.action,
        left_settings,
        right_settings,
    )
}

fn timer_settings_equal(
    catalogue: &myxstream_actions::manifest::Catalogue,
    action: &myxstream_actions::ActionUuid,
    left: &Map<String, Value>,
    right: &Map<String, Value>,
) -> bool {
    if action.as_str() != crate::manifests::ids::DECK_TIMER {
        return left == right;
    }
    let Some(schema) = crate::manifests::find_action(catalogue, action)
        .and_then(|action| action.extension.as_ref())
        .and_then(|extension| extension.schema().ok())
    else {
        return false;
    };
    let appearance = |key: &str| {
        schema.fields().iter().any(|field| {
            field.tab == myxstream_actions::schema::FieldTab::Appearance
                && field.stored_keys().any(|stored| stored == key)
        })
    };
    left.iter()
        .filter(|(key, _)| !appearance(key))
        .all(|(key, value)| right.get(key) == Some(value))
        && right
            .iter()
            .filter(|(key, _)| !appearance(key))
            .all(|(key, value)| left.get(key) == Some(value))
}
