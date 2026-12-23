//! Action catalogue lookup, state projection and display labels.

use super::{
    ActionCatalog, ActionRefInput, ActionUuid, BuiltinAction, ControlSpec, Controller,
    DeckLinkState, EditorSelection, FaceRead, PackageId, Plugin, Schema, Settings, SlotKind,
};

pub(super) fn builtin_action<'a>(
    draft: &ControlSpec,
    catalog: Option<&'a ActionCatalog>,
) -> Option<&'a BuiltinAction> {
    builtin_for_action(&draft.action, catalog)
}

pub(super) fn builtin_for_action<'a>(
    action_ref: &ActionRefInput,
    catalog: Option<&'a ActionCatalog>,
) -> Option<&'a BuiltinAction> {
    builtin_by_ids(&action_ref.plugin, &action_ref.uuid, catalog)
}

fn builtin_by_ids<'a>(
    plugin: &PackageId,
    uuid: &ActionUuid,
    catalog: Option<&'a ActionCatalog>,
) -> Option<&'a BuiltinAction> {
    let provider = catalog?.get().builtin.get();
    (provider.plugin == *plugin).then_some(())?;
    provider
        .actions
        .as_slice()
        .iter()
        .find(|action| action.uuid == *uuid)
}

/// State choices for an eligible contained action (`Sets`).
pub(crate) fn set_state_names(
    plugin: &PackageId,
    uuid: &ActionUuid,
    catalog: Option<&ActionCatalog>,
) -> Option<Vec<String>> {
    if let Some(action) = builtin_by_ids(plugin, uuid, catalog) {
        let [first, second] = action.states.as_slice() else {
            return None;
        };
        return (action.set_state
            && !first.name.as_str().is_empty()
            && !second.name.as_str().is_empty())
        .then(|| {
            vec![
                first.name.as_str().to_owned(),
                second.name.as_str().to_owned(),
            ]
        });
    }
    let action = plugin_by_ids(plugin, uuid, catalog)?;
    (action.states.as_slice().len() >= 2).then(|| plugin_state_names(action))
}

pub(super) fn plugin_action<'a>(
    draft: &ControlSpec,
    catalog: Option<&'a ActionCatalog>,
) -> Option<&'a myxstream_ipc::dto::plugin::catalog::PluginAction> {
    plugin_action_for_ref(&draft.action, catalog)
}

pub(super) fn plugin_action_for_ref<'a>(
    action_ref: &ActionRefInput,
    catalog: Option<&'a ActionCatalog>,
) -> Option<&'a myxstream_ipc::dto::plugin::catalog::PluginAction> {
    plugin_by_ids(&action_ref.plugin, &action_ref.uuid, catalog)
}

fn plugin_by_ids<'a>(
    plugin: &PackageId,
    uuid: &ActionUuid,
    catalog: Option<&'a ActionCatalog>,
) -> Option<&'a myxstream_ipc::dto::plugin::catalog::PluginAction> {
    catalog?
        .get()
        .plugins
        .as_slice()
        .iter()
        .find_map(|provider| (provider.get().plugin == *plugin).then_some(provider.get()))?
        .actions
        .as_slice()
        .iter()
        .find(|action| action.uuid == *uuid)
}

/// The manifest description shown in every editor header. Built-ins carry
/// `description`; imported actions carry their optional manifest `Tooltip`.
pub(super) fn action_ref_description<'a>(
    action_ref: &ActionRefInput,
    catalog: Option<&'a ActionCatalog>,
) -> Option<&'a str> {
    if let Some(action) = builtin_for_action(action_ref, catalog) {
        return (!action.description.as_str().is_empty()).then(|| action.description.as_str());
    }
    plugin_action_for_ref(action_ref, catalog)
        .and_then(|action| action.tooltip.as_ref())
        .map(myxstream_ipc::types::ExternalText::as_str)
        .filter(|description| !description.is_empty())
}

/// The native size of the edited slot's face, which sizes an
/// `optionPreview` menu's placeholders before its rasters arrive:
/// a key face at the deck's key image size, a dial's segment of the
/// touch display, the Neo's Infobar window.
pub(super) fn option_preview_native(
    selection: &EditorSelection,
    deck: &DeckLinkState,
) -> Option<iced::Size<u32>> {
    let parts = deck.model().device(&selection.device)?.parts();
    let display =
        myxstream_core::deck_geometry::DeckModel::from_descriptor_id(parts.descriptor_id.as_str())
            .and_then(|model| myxstream_core::deck_geometry::geometry(model).display)
            .map(|display| display.size);
    let capabilities = &parts.capabilities;
    match selection.slot.kind {
        SlotKind::Key => Some(iced::Size::new(
            u32::try_from(capabilities.key_width.get()).ok()?,
            u32::try_from(capabilities.key_height.get()).ok()?,
        )),
        SlotKind::Dial => {
            let display = display?;
            let dials = u16::try_from(capabilities.dial_count.get())
                .ok()
                .filter(|dials| *dials > 0)?;
            Some(iced::Size::new(
                u32::from(display.width / dials),
                u32::from(display.height),
            ))
        }
        SlotKind::Infobar => display
            .map(|display| iced::Size::new(u32::from(display.width), u32::from(display.height))),
    }
}

/// The effective state list of a built-in action: the first `x-myxstream.states` alternative whose `when`
/// holds over `settings`, else `States[]`, and whether it is `States[]`.
/// `settings` are the default-filled canonical settings, so an omitted
/// setting takes its default, as the provider evaluates it.
pub(super) fn effective_states<'a>(
    action: &'a BuiltinAction,
    settings: &Settings,
) -> (
    &'a [myxstream_ipc::dto::plugin::catalog::BuiltinState],
    bool,
) {
    action
        .state_alternatives
        .as_slice()
        .iter()
        .find(|alternative| expression_holds(alternative.when.as_str(), settings))
        .map_or((action.states.as_slice(), true), |alternative| {
            (alternative.states.as_slice(), false)
        })
}

/// The rail's state names: a built-in action's effective states, a
/// plugin's `States[]` (plugins carry no alternatives), else one
/// "State n" per stored state.
pub(super) fn state_names(
    draft: &ControlSpec,
    catalog: Option<&ActionCatalog>,
    settings: &Settings,
    stored: usize,
) -> Vec<String> {
    if let Some(action) = builtin_action(draft, catalog) {
        return effective_states(action, settings)
            .0
            .iter()
            .map(|state| state.name.as_str().to_owned())
            .collect();
    }
    if let Some(action) = plugin_action(draft, catalog) {
        return plugin_state_names(action);
    }
    (0..stored)
        .map(|index| myxstream_widgets::deck::state_name(None, index))
        .collect()
}

fn plugin_state_names(action: &myxstream_ipc::dto::plugin::catalog::PluginAction) -> Vec<String> {
    action
        .states
        .as_slice()
        .iter()
        .enumerate()
        .map(|(index, state)| {
            myxstream_widgets::deck::state_name(
                state
                    .name
                    .as_ref()
                    .map(myxstream_ipc::types::ExternalText::as_str),
                index,
            )
        })
        .collect()
}

/// What a built-in action's native face reads on `controller` with
/// `settings` (`x-myxstream.faces`): the first entry for the
/// controller whose `visibleWhen` holds, `None` when none does (the full L1
/// set shows).
pub(super) fn face_reads(
    action: &BuiltinAction,
    controller: Controller,
    settings: &Settings,
) -> Option<Vec<FaceRead>> {
    action
        .faces
        .as_slice()
        .iter()
        .find(|face| {
            face.controller == controller
                && face
                    .visible_when
                    .as_ref()
                    .is_none_or(|expression| expression_holds(expression.as_str(), settings))
        })
        .map(|face| face.reads.as_slice().to_vec())
}

/// Whether a `visibleWhen` expression holds over `settings`; an
/// expression that does not parse never holds.
fn expression_holds(expression: &str, settings: &Settings) -> bool {
    myxstream_actions::schema::parse_visible_when(expression)
        .is_ok_and(|clauses| myxstream_actions::schema::clauses_hold(&clauses, settings))
}

pub(super) fn editor_schema<'a>(
    draft: Option<&ControlSpec>,
    catalog: Option<&'a ActionCatalog>,
) -> Option<&'a Schema> {
    builtin_action(draft?, catalog).map(|action| action.settings.schema())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ActionLabelKind {
    Builtin,
    Plugin,
    Missing,
    Unknown,
}

pub(super) const fn action_badge(kind: ActionLabelKind) -> &'static str {
    match kind {
        ActionLabelKind::Builtin => "built-in",
        ActionLabelKind::Missing => "Missing",
        ActionLabelKind::Plugin | ActionLabelKind::Unknown => "Plugin",
    }
}

pub(super) fn action_labels<'a>(
    draft: &'a ControlSpec,
    catalog: Option<&'a ActionCatalog>,
    packages: &[Plugin],
    packages_loaded: bool,
) -> (&'a str, &'a str, ActionLabelKind) {
    let Some(catalog) = catalog else {
        return ("Unknown action", "Plugin", ActionLabelKind::Unknown);
    };
    let catalog = catalog.get();
    let builtin = catalog.builtin.get();
    if builtin.plugin == draft.action.plugin
        && let Some(action) = builtin
            .actions
            .as_slice()
            .iter()
            .find(|action| action.uuid == draft.action.uuid)
    {
        return (action.name.as_str(), "built-in", ActionLabelKind::Builtin);
    }
    for provider in catalog.plugins.as_slice() {
        let provider = provider.get();
        if provider.plugin == draft.action.plugin
            && let Some(action) = provider
                .actions
                .as_slice()
                .iter()
                .find(|action| action.uuid == draft.action.uuid)
        {
            return (
                action.name.as_str(),
                provider.name.as_str(),
                ActionLabelKind::Plugin,
            );
        }
    }
    if !packages_loaded
        || packages
            .iter()
            .any(|package| package.id == draft.action.plugin && !package.enabled)
    {
        ("Unknown action", "Plugin", ActionLabelKind::Unknown)
    } else {
        (
            "Missing action",
            draft.action.plugin.as_str(),
            ActionLabelKind::Missing,
        )
    }
}

pub(super) fn action_ref_labels<'a>(
    action_ref: &'a ActionRefInput,
    catalog: Option<&'a ActionCatalog>,
    packages: &[Plugin],
    packages_loaded: bool,
) -> (&'a str, &'a str, ActionLabelKind) {
    let Some(catalog) = catalog else {
        return ("Unknown action", "Plugin", ActionLabelKind::Unknown);
    };
    let catalog = catalog.get();
    let builtin = catalog.builtin.get();
    if builtin.plugin == action_ref.plugin
        && let Some(action) = builtin
            .actions
            .as_slice()
            .iter()
            .find(|action| action.uuid == action_ref.uuid)
    {
        return (action.name.as_str(), "built-in", ActionLabelKind::Builtin);
    }
    for provider in catalog.plugins.as_slice() {
        let provider = provider.get();
        if provider.plugin == action_ref.plugin
            && let Some(action) = provider
                .actions
                .as_slice()
                .iter()
                .find(|action| action.uuid == action_ref.uuid)
        {
            return (
                action.name.as_str(),
                provider.name.as_str(),
                ActionLabelKind::Plugin,
            );
        }
    }
    if !packages_loaded
        || packages
            .iter()
            .any(|package| package.id == action_ref.plugin && !package.enabled)
    {
        ("Unknown action", "Plugin", ActionLabelKind::Unknown)
    } else {
        (
            "Missing action",
            action_ref.plugin.as_str(),
            ActionLabelKind::Missing,
        )
    }
}
