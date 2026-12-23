//! Container validation and starter-layout authoring helpers.

use super::{
    AuthoringIds, ChildSlot, Children, ChildrenKind, ContainerData, ContainerOwner, ContainerRule,
    ContainerViolation, Control, Controller, DeckError, Geometry, GestureKind, IdAllocator,
    JsonPointer, Layout, State, SwitchList, check_container_child, check_not_container_child,
};

pub(super) struct ProviderIds<'a>(pub(super) &'a mut IdAllocator);

impl AuthoringIds for ProviderIds<'_> {
    fn next_id(&mut self) -> Result<String, myxstream_actions::Error> {
        self.0
            .allocate()
            .map(|id| id.as_str().to_owned())
            .map_err(|error| myxstream_actions::Error::Provider(error.to_string()))
    }
}

/// The controls a control holds directly: children, gesture actions and dial
/// stack members.
pub(crate) fn nested_controls(control: &Control) -> Vec<&Control> {
    let gestures = [
        control.gestures.double_press.as_ref(),
        control.gestures.hold.as_ref(),
    ]
    .into_iter()
    .flatten()
    .filter_map(|gesture| match &gesture.kind {
        GestureKind::Action { control } => Some(control.as_ref()),
        GestureKind::Choice { .. } => None,
    });
    let members = control.dial_bank.iter().flat_map(|bank| &bank.members);
    control
        .children
        .iter()
        .chain(gestures)
        .chain(members)
        .collect()
}

pub(super) fn visit_controls_mut(control: &mut Control, visit: &mut impl FnMut(&mut Control)) {
    visit(control);
    for child in &mut control.children {
        visit_controls_mut(child, visit);
    }
    for gesture in [
        control.gestures.double_press.as_mut(),
        control.gestures.hold.as_mut(),
    ]
    .into_iter()
    .flatten()
    {
        if let GestureKind::Action { control } = &mut gesture.kind {
            visit_controls_mut(control, visit);
        }
    }
    if let Some(bank) = &mut control.dial_bank {
        for member in &mut bank.members {
            visit_controls_mut(member, visit);
        }
    }
}

pub(super) fn validate_container_tree(
    control: &Control,
    path: &JsonPointer,
    non_child: bool,
    declaration: &dyn Fn(&Control) -> Option<Children>,
) -> Result<(), DeckError> {
    if non_child {
        check_not_container_child(control.container.as_ref())
            .map_err(|violation| container_error(violation, path.to_owned().key("container")))?;
    }

    if let Some(children) = declaration(control)
        && children.kind != ChildrenKind::Bank
    {
        let owner = container_owner(&children).ok_or_else(container_fallback)?;
        for (index, child) in control.children.iter().enumerate() {
            let child_path = path.to_owned().key("children").index(index);
            check_container_child(child.container.as_ref(), &owner).map_err(|violation| {
                let path = container_mismatch_path(
                    child.container.as_ref(),
                    &owner,
                    child_path.clone(), // clone: the error and recursive descent each own the same bounded pointer.
                );
                container_error(violation, path)
            })?;
            validate_container_tree(child, &child_path, false, declaration)?;
        }
    }

    for (name, gesture) in [
        ("doublePress", control.gestures.double_press.as_ref()),
        ("hold", control.gestures.hold.as_ref()),
    ] {
        let Some(gesture) = gesture else { continue };
        if let myxstream_deck_model::codec::deck_state::GestureKind::Action { control } =
            &gesture.kind
        {
            let control_path = path.to_owned().key("gestures").key(name).key("control");
            validate_container_tree(control, &control_path, true, declaration)?;
        }
    }
    if let Some(bank) = &control.dial_bank {
        for (index, member) in bank.members.iter().enumerate() {
            let member_path = path.to_owned().key("dialBank").key("members").index(index);
            validate_container_tree(member, &member_path, true, declaration)?;
        }
    }
    Ok(())
}

fn container_owner(declaration: &Children) -> Option<ContainerOwner> {
    let lists = declaration
        .lists
        .iter()
        .flat_map(|selector| &selector.options)
        .map(|option| {
            option
                .value
                .as_u64()
                .and_then(|value| u8::try_from(value).ok())
                .and_then(|value| SwitchList::try_from(value).ok())
        })
        .collect::<Option<Vec<_>>>()?;
    let slots = declaration
        .slots
        .iter()
        .flat_map(|selector| &selector.options)
        .map(|option| {
            serde_json::from_value::<ChildSlot>(option.value.clone()).ok() // clone: typed decoding consumes a manifest value the catalogue retains.
        })
        .collect::<Option<Vec<_>>>()?;
    Some(ContainerOwner {
        delays: declaration.delays,
        lists,
        slots,
        state: declaration.controller == myxstream_actions::Controller::Keypad
            && declaration.kind != ChildrenKind::Bank,
    })
}

fn container_mismatch_path(
    container: Option<&ContainerData>,
    owner: &ContainerOwner,
    path: JsonPointer,
) -> JsonPointer {
    let path = path.key("container");
    let Some(container) = container else {
        return path;
    };
    if container.delays.is_some() && !owner.delays {
        return path.key("delays");
    }
    if container
        .list
        .is_some_and(|value| !owner.lists.contains(&value))
    {
        return path.key("list");
    }
    if container
        .slot
        .is_some_and(|value| !owner.slots.contains(&value))
    {
        return path.key("slot");
    }
    if container.state.is_some() && !owner.state {
        return path.key("state");
    }
    path
}

fn container_error(violation: ContainerViolation, path: JsonPointer) -> DeckError {
    match violation {
        ContainerViolation::NotChild => DeckError::ContainerNotChild(path),
        ContainerViolation::Member => DeckError::ContainerMismatch {
            rule: ContainerRule::Member,
            path,
        },
        ContainerViolation::Required => DeckError::ContainerMismatch {
            rule: ContainerRule::Required,
            path,
        },
        _ => container_fallback(),
    }
}

fn container_fallback() -> DeckError {
    DeckError::Internal("container validation returned an unknown invariant")
}

pub(super) fn starter_layout(
    value: &serde_json::Value,
    geometry: Geometry,
) -> Result<Layout, DeckError> {
    let page = value
        .pointer("/draft/layout/pages/0")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(starter_error)?;
    let page_id = page
        .get("id")
        .and_then(serde_json::Value::as_str)
        .and_then(|value| myxstream_core::values::Id::new(value).ok())
        .ok_or_else(starter_error)?;
    // An absent name is an unnamed page, shown as "Page N" by position.
    let name = page
        .get("name")
        .map(|name| {
            name.as_str()
                .and_then(myxstream_deck_model::codec::values::Name::new)
                .ok_or_else(starter_error)
        })
        .transpose()?;
    let keys = starter_slots(
        page.get("keys"),
        geometry.keys,
        myxstream_deck_model::containers::Controller::Keypad,
    )?;
    let dials = starter_slots(
        page.get("dials"),
        geometry.dials,
        myxstream_deck_model::containers::Controller::Encoder,
    )?;
    Ok(Layout {
        pages: vec![myxstream_deck_model::codec::deck_state::Page {
            invalid: None,
            id: page_id,
            name,
            keys,
            dials,
            infobar: None,
            appearance: myxstream_deck_model::codec::deck_state::Appearance::default(),
            extra: serde_json::Map::new(),
        }],
        unplaced: Vec::new(),
        extra: serde_json::Map::new(),
    })
}

fn starter_slots(
    value: Option<&serde_json::Value>,
    expected: usize,
    controller: myxstream_deck_model::containers::Controller,
) -> Result<Vec<Option<Box<Control>>>, DeckError> {
    let slots = value
        .and_then(serde_json::Value::as_array)
        .filter(|slots| slots.len() == expected)
        .ok_or_else(starter_error)?;
    slots
        .iter()
        .map(|value| {
            if value.is_null() {
                Ok(None)
            } else {
                starter_control(value, controller).map(|control| Some(Box::new(control)))
            }
        })
        .collect()
}

fn starter_control(
    value: &serde_json::Value,
    controller: myxstream_deck_model::containers::Controller,
) -> Result<Control, DeckError> {
    let id = value
        .get("id")
        .and_then(serde_json::Value::as_str)
        .and_then(|value| myxstream_core::values::Id::new(value).ok())
        .ok_or_else(starter_error)?;
    let data = value
        .get("data")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(starter_error)?;
    let action = data
        .get("action")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(starter_error)?;
    let plugin = action
        .get("plugin")
        .and_then(serde_json::Value::as_str)
        .and_then(|value| myxstream_core::values::PackageId::new(value).ok())
        .ok_or_else(starter_error)?;
    let uuid = action
        .get("uuid")
        .and_then(serde_json::Value::as_str)
        .and_then(myxstream_deck_model::codec::values::ActionUuid::new)
        .ok_or_else(starter_error)?;
    let mut control = Control::new(
        id,
        myxstream_deck_model::codec::deck_state::ActionRef {
            plugin,
            uuid,
            extra: serde_json::Map::new(),
        },
        controller,
    );
    control.settings = data
        .get("settings")
        .and_then(serde_json::Value::as_object)
        .cloned()
        .ok_or_else(starter_error)?;
    let state = data
        .get("states")
        .and_then(serde_json::Value::as_array)
        .and_then(|states| states.first())
        .and_then(serde_json::Value::as_object)
        .ok_or_else(starter_error)?;
    let stored_state = State {
        title: state
            .get("title")
            .and_then(serde_json::Value::as_str)
            .and_then(myxstream_deck_model::codec::deck_state::StateText::new)
            .ok_or_else(starter_error)?,
        font_size: state
            .get("font_size")
            .and_then(serde_json::Value::as_i64)
            .and_then(myxstream_deck_model::codec::deck_state::FontSize::new)
            .ok_or_else(starter_error)?,
        ..State::default()
    };
    control.states = vec![stored_state];
    Ok(control)
}

fn starter_error() -> DeckError {
    DeckError::Internal("action provider returned an invalid starter profile")
}

pub(super) const fn stored_controller(
    value: Controller,
) -> myxstream_deck_model::containers::Controller {
    match value {
        Controller::Keypad => myxstream_deck_model::containers::Controller::Keypad,
        Controller::Encoder => myxstream_deck_model::containers::Controller::Encoder,
        Controller::Neo => myxstream_deck_model::containers::Controller::Neo,
    }
}

pub(super) const fn provider_controller(
    value: myxstream_deck_model::containers::Controller,
) -> Controller {
    match value {
        myxstream_deck_model::containers::Controller::Keypad => Controller::Keypad,
        myxstream_deck_model::containers::Controller::Encoder => Controller::Encoder,
        myxstream_deck_model::containers::Controller::Neo => Controller::Neo,
    }
}
