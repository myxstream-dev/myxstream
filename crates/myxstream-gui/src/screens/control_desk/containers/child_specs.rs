//! Nested control specifications, slot metadata and write projection.

use super::{
    ActionCatalog, ActionRefInput, BoundedVec, BuiltinAction, CategoryRole, Children,
    ContainerDataInput, ContainerSlot, Control, ControlSpec, Controller, DialBankSpec,
    DialBankSpecParts, NestedControlSpec, Patch, SwitchList, catalogue_settings, catalogue_states,
};

/// Projects a built-in container declaration into an empty typed request.
/// No action identity is hard-coded in the GUI: the catalogue owns the
/// parent, controller and container kind.
pub(in super::super) fn builtin_control_spec(
    plugin: &myxstream_ipc::types::PackageId,
    action: &BuiltinAction,
    role: CategoryRole,
    controller: Controller,
) -> Option<ControlSpec> {
    let settings = catalogue_settings(action, controller, None)?;
    let states = catalogue_states(action, role, controller)?;
    let mut children = None;
    let mut dial_bank = Patch::Absent;
    if let Some(declaration) = action
        .children
        .as_ref()
        .map(myxstream_ipc::dto::plugin::catalog::ChildrenSpec::children)
    {
        if declaration.kind == myxstream_actions::manifest::ChildrenKind::Bank {
            let members = BoundedVec::new(Vec::new()).ok()?;
            dial_bank = Patch::Set(
                DialBankSpec::new(DialBankSpecParts {
                    members,
                    selected: None,
                })
                .ok()?,
            );
        } else {
            children = Some(BoundedVec::new(Vec::new()).ok()?);
        }
    }
    Some(ControlSpec {
        action: ActionRefInput {
            plugin: plugin.clone(),    // clone: the request owns the provider identity.
            uuid: action.uuid.clone(), // clone: the request owns the action identity.
        },
        controller,
        resources: None,
        settings: Some(settings),
        states: Some(states),
        initial_state: None,
        children,
        gestures: None,
        dial_bank,
        container: Patch::Absent,
    })
}

pub(in super::super) fn child_container_input(declaration: &Children) -> Patch<ContainerDataInput> {
    let mut container = ContainerDataInput::default();
    if let Some(value) = declaration
        .slots
        .as_ref()
        .and_then(|selector| selector.options.first())
        .and_then(|option| option.value.as_str())
        .and_then(|value| serde_json::from_value::<ContainerSlot>(serde_json::json!(value)).ok())
    {
        container.slot = Patch::Set(value);
    }
    if let Some(value) = declaration
        .lists
        .as_ref()
        .and_then(|selector| selector.options.first())
        .and_then(|option| option.value.as_i64())
        .and_then(SwitchList::new)
    {
        container.list = Patch::Set(value);
    }
    if matches!(container.slot, Patch::Absent) && matches!(container.list, Patch::Absent) {
        Patch::Absent
    } else {
        Patch::Set(container)
    }
}

pub(in super::super) const fn container_slot_value(slot: ContainerSlot) -> &'static str {
    match slot {
        ContainerSlot::Single => "single",
        ContainerSlot::Double => "double",
        ContainerSlot::Hold => "hold",
        ContainerSlot::RotateCcw => "rotate_ccw",
        ContainerSlot::Press => "press",
        ContainerSlot::RotateCw => "rotate_cw",
    }
}

pub(in super::super) fn child_list(control: &Control) -> Option<i64> {
    control
        .parts()
        .container
        .as_ref()
        .and_then(|container| container.list)
        .map(SwitchList::get)
}

pub(in super::super) fn input_child_list(control: &NestedControlSpec) -> Option<i64> {
    match &control.container {
        Patch::Set(container) => match container.list {
            Patch::Set(list) => Some(list.get()),
            Patch::Absent | Patch::Clear => None,
        },
        Patch::Absent | Patch::Clear => None,
    }
}

pub(in super::super) fn nested_control_spec(spec: ControlSpec) -> NestedControlSpec {
    NestedControlSpec {
        id: None,
        action: spec.action,
        controller: spec.controller,
        resources: spec.resources,
        settings: spec.settings,
        states: spec.states,
        initial_state: spec.initial_state,
        children: spec.children,
        gestures: spec.gestures,
        dial_bank: spec.dial_bank,
        container: spec.container,
    }
}

pub(in super::super) fn top_level_control_spec(child: NestedControlSpec) -> ControlSpec {
    ControlSpec {
        action: child.action,
        controller: child.controller,
        resources: child.resources,
        settings: child.settings,
        states: child.states,
        initial_state: child.initial_state,
        children: child.children,
        gestures: child.gestures,
        dial_bank: child.dial_bank,
        container: child.container,
    }
}

/// Retarget a child without disturbing timing metadata owned by its action.
/// A Trigger's or Key Logic's slot by its gesture name, as a confirmation
/// names the place an action filled (a Trigger's
/// positions are its gesture names).
pub(in super::super) fn slot_label(declaration: &Children, slot: Option<&str>) -> Option<String> {
    let slot = slot?;
    declaration
        .slots
        .as_ref()?
        .options
        .iter()
        .find(|option| option.value.as_str() == Some(slot))
        // clone: the confirmation owns the slot label beyond the declaration.
        .map(|option| option.label.clone())
}

pub(in super::super) fn set_child_destination(
    child: &mut NestedControlSpec,
    list: Option<i64>,
    slot: Option<ContainerSlot>,
) {
    let mut destination = match std::mem::replace(&mut child.container, Patch::Absent) {
        Patch::Set(container) => container,
        Patch::Absent | Patch::Clear => ContainerDataInput::default(),
    };
    if let Some(list) = list.and_then(SwitchList::new) {
        destination.list = Patch::Set(list);
    }
    if let Some(slot) = slot {
        destination.slot = Patch::Set(slot);
    }
    child.container = Patch::Set(destination);
}

/// A container's children: a Dial Stack's bank members, else its children.
pub(in super::super) fn container_children(control: &Control) -> Vec<&Control> {
    let parts = control.parts();
    parts.dial_bank.as_ref().map_or_else(
        || parts.children.as_slice().iter().collect(),
        |bank| bank.parts().members.as_slice().iter().collect(),
    )
}

/// The catalogue name, plugin qualifier and icon of a stored child, or
/// `None` when the action is missing.
pub(in super::super) fn stage_child_metadata(
    child: &Control,
    catalog: Option<&ActionCatalog>,
    packages: &[myxstream_ipc::dto::plugin::installed::Plugin],
) -> Option<(String, Option<String>, Option<String>)> {
    let action = &child.parts().action;
    if let Some(catalog) = catalog {
        let catalog = catalog.get();
        let builtin = catalog.builtin.get();
        if builtin.plugin == action.plugin {
            return builtin
                .actions
                .as_slice()
                .iter()
                .find(|candidate| candidate.uuid == action.uuid)
                .map(|candidate| (candidate.name.as_str().to_owned(), None, None));
        }
        if let Some(provider) = catalog
            .plugins
            .as_slice()
            .iter()
            .map(myxstream_ipc::dto::plugin::values::Checked::get)
            .find(|provider| provider.plugin == action.plugin)
        {
            let candidate = provider
                .actions
                .as_slice()
                .iter()
                .find(|candidate| candidate.uuid.as_str() == action.uuid.as_str())?;
            return Some((
                candidate.name.as_str().to_owned(),
                Some(format!("{} · plugin", provider.name.as_str())),
                provider
                    .icon
                    .as_ref()
                    .map(myxstream_ipc::types::DataUri::to_wire),
            ));
        }
    }
    packages
        .iter()
        .find(|package| package.id == action.plugin && !package.enabled)
        .map(|package| {
            (
                package.name.clone(), // clone: an offline row retains the installed plugin’s display name.
                Some(format!("{} · plugin", package.name)),
                None,
            )
        })
}
