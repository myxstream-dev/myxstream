//! Keep provider-owned fields out of unedited authoring echoes.

use myxstream_ipc::dto::deck::authoring::ProfileState;
use myxstream_ipc::dto::deck::layout::{
    ActionRef, ActionRefInput, Control, ControlInput, ControlSpec, DialBankSpec, GestureSpec,
    GesturesSpec, NestedControlSpec,
};
use myxstream_ipc::dto::deck::notifications::ControlSettingsChangedParams;
use myxstream_ipc::dto::plugin::catalog::ActionCatalog;
use myxstream_ipc::types::{BoundedVec, Id, JsonObject, PackageId, Patch};

fn matches(input: &ActionRefInput, stored: &ActionRef) -> bool {
    input.plugin == stored.plugin && input.uuid == stored.uuid
}

fn nested<'a>(
    children: &'a mut Option<BoundedVec<NestedControlSpec, 0, 64>>,
    gestures: &'a mut Option<GesturesSpec>,
    bank: &'a mut Patch<DialBankSpec>,
    mut visit: impl FnMut(&mut NestedControlSpec),
) {
    if let Some(children) = children {
        children.as_mut_slice().iter_mut().for_each(&mut visit);
    }
    if let Some(gestures) = gestures {
        for gesture in [&mut gestures.double_press, &mut gestures.hold]
            .into_iter()
            .flatten()
        {
            if let GestureSpec::Action(action) = gesture {
                visit(&mut action.control);
            }
        }
    }
    if let Patch::Set(bank) = bank {
        bank.members_mut().iter_mut().for_each(visit);
    }
}

fn visit_spec(spec: &mut ControlSpec, mut visit: impl FnMut(&mut NestedControlSpec)) {
    nested(
        &mut spec.children,
        &mut spec.gestures,
        &mut spec.dial_bank,
        |child| {
            visit_tree(child, &mut visit);
        },
    );
}

fn visit_tree(child: &mut NestedControlSpec, visit: &mut impl FnMut(&mut NestedControlSpec)) {
    visit(child);
    nested(
        &mut child.children,
        &mut child.gestures,
        &mut child.dial_bank,
        |child| {
            visit_tree(child, visit);
        },
    );
}

fn omit(
    action: &ActionRefInput,
    settings: &mut Option<JsonObject>,
    resources: &mut Option<JsonObject>,
    previous: &Control,
    builtin: Option<&PackageId>,
) {
    let previous = previous.parts();
    if matches(action, &previous.action) {
        // A schema-driven editor submits built-in settings with the edit.
        // Plugin settings may have changed since the GUI read the control.
        if builtin != Some(&action.plugin) && settings.as_ref() == Some(&previous.settings) {
            *settings = None;
        }
        if *resources == previous.resources {
            *resources = None;
        }
    }
}

pub(super) fn omit_unchanged(
    spec: &mut ControlSpec,
    previous: [Option<&Control>; 2],
    catalog: Option<&ActionCatalog>,
) {
    let builtin = catalog.map(|catalog| &catalog.get().builtin.get().plugin);
    if let Some(control) = previous[0] {
        omit(
            &spec.action,
            &mut spec.settings,
            &mut spec.resources,
            control,
            builtin,
        );
    }
    visit_spec(spec, |child| {
        let Some(id) = &child.id else { return };
        if let Some(control) = previous
            .into_iter()
            .flatten()
            .find_map(|root| root.find(id))
        {
            omit(
                &child.action,
                &mut child.settings,
                &mut child.resources,
                control,
                builtin,
            );
        }
    });
}

pub(super) fn rebase(
    spec: &mut ControlSpec,
    previous: &Control,
    root: bool,
    notice: &ControlSettingsChangedParams,
) {
    let previous = previous.parts();
    let update = |action: &ActionRefInput,
                  settings: &mut Option<JsonObject>,
                  resources: &mut Option<JsonObject>| {
        if matches(action, &previous.action) {
            if settings.as_ref() == Some(&previous.settings) {
                // clone: the editor owns its updated fields independently of the event.
                *settings = Some(notice.settings.clone());
            }
            if *resources == previous.resources {
                *resources = (!notice.resources.is_empty()).then(|| notice.resources.clone()); // clone: the editor owns the refreshed field.
            }
        }
    };
    if root {
        update(&spec.action, &mut spec.settings, &mut spec.resources);
    } else {
        visit_spec(spec, |child| {
            if child.id.as_ref() == Some(&notice.control_id) {
                update(&child.action, &mut child.settings, &mut child.resources);
            }
        });
    }
}

pub(super) fn at_slot<'a>(
    profile: &'a ProfileState,
    page: &Id,
    kind: myxstream_ipc::dto::deck::common::SlotKind,
    index: i64,
) -> Option<&'a Control> {
    use myxstream_ipc::dto::deck::common::SlotKind;
    let page = profile
        .parts()
        .layout
        .parts()
        .pages
        .as_slice()
        .iter()
        .find(|row| &row.id == page)?;
    let index = usize::try_from(index).ok()?;
    match kind {
        SlotKind::Key => page.keys.as_slice().get(index)?.as_ref(),
        SlotKind::Dial => page.dials.as_slice().get(index)?.as_ref(),
        SlotKind::Infobar => match &page.infobar {
            Patch::Set(control) if index == 0 => Some(control),
            _ => None,
        },
    }
}

fn echo(
    input: ControlInput,
    previous: [Option<&Control>; 2],
    catalog: Option<&ActionCatalog>,
) -> Result<ControlInput, myxstream_ipc::types::ValueError> {
    let mut spec = input.into_inner();
    omit_unchanged(&mut spec, previous, catalog);
    ControlInput::new(spec)
}

pub(super) fn omit_desk_echoes(
    op: myxstream_ipc::dto::deck::authoring::EditOp,
    view: Option<&crate::model::deck::AuthoringView>,
    catalog: Option<&ActionCatalog>,
) -> Result<myxstream_ipc::dto::deck::authoring::EditOp, myxstream_ipc::types::ValueError> {
    use myxstream_ipc::dto::deck::authoring::{ControlWrites, EditOp};
    match op {
        EditOp::ControlSet(mut set) => {
            let previous = view
                .and_then(|view| view.profile(&set.profile_id))
                .and_then(|profile| at_slot(profile, &set.page_id, set.kind, set.index.get()));
            set.control = echo(set.control, [previous, None], catalog)?;
            Ok(EditOp::ControlSet(set))
        }
        EditOp::ControlSetMany(mut set) => {
            let profile = view.and_then(|view| view.profile(&set.profile_id));
            let mut writes = set.writes.into_parts().into_vec();
            if let [first, second] = writes.as_mut_slice() {
                let get = |write: &myxstream_ipc::dto::deck::authoring::ControlWrite| {
                    at_slot(profile?, &write.page_id, write.kind, write.index.get())
                };
                let target = get(first);
                let source = get(second);
                let first_previous = if second.control.is_none() {
                    target.or(source)
                } else {
                    target
                };
                first.control = first
                    .control
                    .take()
                    .map(|input| echo(input, [first_previous, source], catalog))
                    .transpose()?;
                second.control = second
                    .control
                    .take()
                    .map(|input| echo(input, [source, target], catalog))
                    .transpose()?;
            }
            set.writes = ControlWrites::new(BoundedVec::new(writes)?)?;
            Ok(EditOp::ControlSetMany(set))
        }
        other => Ok(other),
    }
}
