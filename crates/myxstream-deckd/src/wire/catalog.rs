//! Provider catalogues projected into `action.catalog`.

use myxstream_actions::manifest::{Catalogue, Manifest};
use myxstream_actions::{Controller, PluginUuid};
use myxstream_ipc::dto::deck::common::NonEmptyExternalText;
use myxstream_ipc::dto::plugin::catalog as wire;
use myxstream_ipc::dto::plugin::values::PluginIcon;
use myxstream_ipc::types::{BoundedVec, ExternalText, Id, PackageId, Revision};
use serde_json::{Value, json};

use super::ConversionError;

fn invalid(path: &'static str) -> ConversionError {
    ConversionError::at(path)
}

fn trigger_object(
    value: &myxstream_actions::manifest::TriggerDescriptions,
) -> serde_json::Map<String, Value> {
    let mut triggers = serde_json::Map::new();
    for (name, text) in [
        ("rotate", value.rotate.as_ref()),
        ("push", value.push.as_ref()),
        ("touch", value.touch.as_ref()),
        ("longTouch", value.long_touch.as_ref()),
    ] {
        // clone: the bounded trigger text owns its value after this borrowed projection.
        if let Some(text) = text.and_then(|text| ExternalText::<256>::new(text.clone()).ok()) {
            triggers.insert(name.to_owned(), Value::String(text.into_string()));
        }
    }
    triggers
}

/// The shipped built-in provider, including its exact manifest extensions.
///
/// # Errors
///
/// Returns a stable member name when a build-time manifest cannot inhabit
/// the bounded wire catalogue. Product startup treats this as fatal.
pub(crate) fn builtin_provider(
    plugin: &PluginUuid,
    catalogue: &Catalogue,
) -> Result<wire::BuiltinProvider, ConversionError> {
    let mut categories = Vec::new();
    let mut actions = Vec::new();
    for manifest in &catalogue.manifests {
        let extension = manifest
            .extension
            .as_ref()
            .ok_or_else(|| invalid("builtin.categories"))?;
        categories.push(json!({
            "id": extension.category_id,
            "name": manifest.category.as_deref().unwrap_or(&manifest.name),
            "icon": manifest.category_icon.as_deref().unwrap_or(""),
            "order": extension.order,
            "role": extension.role,
        }));
        for action in &manifest.actions {
            let action_extension = action
                .extension
                .as_ref()
                .ok_or_else(|| invalid("builtin.actions"))?;
            let aliases = action_extension
                .extra
                .get("aliases")
                .cloned()
                .unwrap_or_else(|| json!([]));
            let encoder = action.encoder.as_ref().map(|encoder| {
                json!({
                    "layout": encoder.layout,
                    "stackColor": encoder.stack_color,
                    "triggers": trigger_object(&encoder.trigger_description),
                })
            });
            let mut projected = json!({
                "uuid": action.uuid.as_str(),
                "name": action.name,
                "category": extension.category_id,
                "description": action.tooltip,
                "icon": action.icon,
                "controllers": action.controllers,
                "states": action.states.iter().map(|state| json!({
                    "image": state.image,
                    "name": state.name,
                })).collect::<Vec<_>>(),
                "supportedInMultiActions": action.supported_in_multi_actions,
                "setState": action_extension.set_state,
                "visible": action.visible_in_actions_list,
                "containers": action_extension.containers,
                "aliases": aliases,
                "settings": action_extension.settings,
                "children": action_extension.children,
                "gestures": action_extension.gestures,
                "encoder": encoder,
                "presentation": action_extension.presentation,
                "unconfiguredField": action_extension.unconfigured_field,
                "stateAlternatives": action_extension.states.iter().map(|alternative| json!({
                    "when": alternative.when,
                    "states": alternative.states.iter().map(|state| json!({
                        "image": state.image,
                        "name": state.name,
                    })).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
                "faces": action_extension.faces,
            });
            if let Some(members) = projected.as_object_mut() {
                if let Some(key_face_field) = action_extension.key_face_field {
                    members.insert("keyFaceField".to_owned(), json!(key_face_field));
                }
                if let Some(wheel_face) = action_extension.wheel_face {
                    members.insert("wheelFace".to_owned(), json!(wheel_face));
                }
                if let Some(default_title) = action_extension.default_title.as_ref() {
                    members.insert("defaultTitle".to_owned(), json!(default_title));
                }
                if let Some(title_placeholder) = action_extension.title_placeholder.as_ref() {
                    members.insert("titlePlaceholder".to_owned(), json!(title_placeholder));
                }
                if action_extension.terminal_last {
                    members.insert("terminalLast".to_owned(), json!(true));
                }
                if action_extension.terminal_last_page {
                    members.insert("terminalLastPage".to_owned(), json!(true));
                }
                if !action_extension.terminal_last_operations.is_empty() {
                    members.insert(
                        "terminalLastOperations".to_owned(),
                        json!(action_extension.terminal_last_operations),
                    );
                }
            }
            actions.push(projected);
        }
    }
    serde_json::from_value(json!({
        "plugin": plugin.as_str(),
        "name": "myXstream",
        "categories": categories,
        "actions": actions,
    }))
    .map_err(|_| invalid("builtin"))
}

pub(crate) fn plugin_provider_with_icons<'a>(
    installation_id: &Id,
    manifest: &Manifest,
    icon: Option<PluginIcon>,
    category_icon: Option<PluginIcon>,
    icon_for_action: &dyn Fn(&str) -> Option<&'a PluginIcon>,
) -> Result<Option<wire::PluginProvider>, ConversionError> {
    let Some(plugin) = manifest.uuid.as_ref() else {
        return Err(invalid("plugins.plugin"));
    };
    if manifest.actions.is_empty() {
        return Ok(None);
    }
    let mut actions = manifest.actions.iter().collect::<Vec<_>>();
    actions.sort_by(|left, right| left.uuid.as_str().cmp(right.uuid.as_str()));
    let actions = actions
        .into_iter()
        .map(|action| {
            let mut controllers = action.controllers.clone(); // clone: the wire row owns the admitted controller list.
            controllers.sort_by_key(|controller| match controller {
                Controller::Encoder => 0,
                Controller::Keypad => 1,
                Controller::Neo => 2,
            });
            let inspector = action
                .property_inspector_path
                .as_deref()
                .or(manifest.property_inspector_path.as_deref())
                .is_some_and(|path| !path.is_empty());
            let encoder = action.encoder.as_ref().map(|encoder| {
                json!({
                    "layout": encoder.layout,
                    "triggerDescription": trigger_object(&encoder.trigger_description),
                })
            });
            // clone: the new owner retains this value independently of the current borrow.
            let tooltip = ExternalText::<256>::new(action.tooltip.clone()).ok();
            let mut row = json!({
                "uuid": action.uuid.as_str(),
                "name": action.name,
                "tooltip": tooltip,
                "controllers": controllers,
                "states": action.states.iter().map(|state| json!({
                    // Descriptive plugin text is nullable, never provider-fatal
                    // clone: the nullable wire state owns its text.
                    "name": ExternalText::<64>::new(state.name.clone()).ok(),
                })).collect::<Vec<_>>(),
                "supportedInMultiActions": action.supported_in_multi_actions,
                "propertyInspector": inspector,
                "userTitleEnabled": action.user_title_enabled,
                "disableAutomaticStates": action.disable_automatic_states,
                "encoder": encoder,
            });
            if let Some(icon) = icon_for_action(action.uuid.as_str())
                && let Some(row) = row.as_object_mut()
            {
                row.insert("icon".to_owned(), json!(icon));
            }
            row
        })
        .collect::<Vec<_>>();
    let description = manifest
        .extra
        .get("Description")
        .and_then(Value::as_str)
        .and_then(|text| ExternalText::<256>::new(text.to_owned()).ok());
    let category = manifest
        .category
        .as_deref()
        .filter(|category| !category.is_empty())
        .unwrap_or(&manifest.name);
    let fields = wire::PluginProviderFields {
        plugin: PackageId::new(plugin.as_str()).map_err(|_| invalid("plugins.plugin"))?,
        installation_id: installation_id.clone(), // clone: the result owns its installation identity.
        // clone: the wire snapshot owns the manifest version string.
        version: ExternalText::new(manifest.version.clone())
            .map_err(|_| invalid("plugins.version"))?,
        // clone: the wire snapshot owns the manifest display name.
        name: NonEmptyExternalText::new(manifest.name.clone())
            .map_err(|_| invalid("plugins.name"))?,
        category: NonEmptyExternalText::new(category.to_owned())
            .map_err(|_| invalid("plugins.category"))?,
        description,
        icon,
        category_icon,
        actions: serde_json::from_value(Value::Array(actions))
            .map_err(|_| invalid("plugins.actions"))?,
    };
    wire::PluginProvider::new(fields)
        .map(Some)
        .map_err(|error| {
            if error.reason() == myxstream_ipc::error::Reason::TooLong {
                ConversionError::too_large("plugins")
            } else {
                invalid("plugins")
            }
        })
}

/// Compose the one built-in provider and every running SDK provider.
///
/// # Errors
///
/// Returns a stable path when ordering, identity or count invariants fail.
pub(crate) fn action_catalog(
    revision: Revision,
    builtin: wire::BuiltinProvider,
    mut plugins: Vec<wire::PluginProvider>,
) -> Result<wire::ActionCatalog, ConversionError> {
    plugins.sort_by(|left, right| {
        left.get()
            .plugin
            .cmp(&right.get().plugin)
            .then_with(|| left.get().installation_id.cmp(&right.get().installation_id))
    });
    wire::ActionCatalog::new(wire::ActionCatalogFields {
        revision,
        builtin,
        plugins: BoundedVec::new(plugins).map_err(|_| invalid("plugins"))?,
    })
    .map_err(|_| invalid("catalog"))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::plugin_provider;
