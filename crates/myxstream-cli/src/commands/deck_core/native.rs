//! Native action validation run in the CLI, with deckd's own
//! validators (`myxstream-actions-builtin`), before anything is sent.
//!
//! - [`validate`] validates an action's settings for the Keypad controller:
//!   it returns the canonical settings or the validator's text,
//!   reported as `myxstream: <text>`, exit 1.
//! - [`sequence_children_valid`] checks sequence children:
//!   1…32 built-in Keypad steps that a Multi Action accepts, terminal steps
//!   last, the 30 000 ms wait budget. It runs the built-in
//!   container policy over a Multi Action holding the children, without a
//!   profile map, so profile and page references are
//!   shape-checked, not looked up (deckd looks them up at publication).
//!
//! Time zones: the CLI has no zone catalogue of its own, so every zone name
//! is admitted here and deckd checks availability (no CLI leaf authors a
//! clock directly; only `--steps-json` could carry one). A `--steps-json`
//! child with an `Encoder` controller passes too: the policy takes the child
//! controller from the Multi Action declaration, and deckd's answer stands.

use std::collections::HashSet;

use myxstream_actions_builtin::policy::BuiltinActionPolicy;
use myxstream_actions_builtin::validators::Validators;
use myxstream_actions_builtin::{ActionUuid, Controller, Settings};
use myxstream_deck_model::authoring::ActionPolicy;
use myxstream_deck_model::containers::{Controller as SlotController, stored_child};
use serde_json::{Map, Value};

use crate::errors::CliError;
use myxstream_actions_builtin::ids;

/// Every zone is available to the CLI's checks (module note).
fn any_zone(_: &str) -> bool {
    true
}

/// Validates and canonicalises the Keypad `settings` of the built-in
/// `action`.
///
/// # Errors
///
/// `InvalidValue` with the validator's text on a refusal; `Internal` when the
/// embedded manifests cannot be loaded (a build defect).
pub(super) fn validate(action: &str, settings: &Settings) -> Result<Settings, CliError> {
    let validators = Validators::new().map_err(|error| CliError::Internal(error.to_string()))?;
    validators
        .validate(
            &ActionUuid::new(action),
            Controller::Keypad,
            settings,
            &any_zone,
        )
        .map_err(|error| match error {
            myxstream_actions_builtin::Error::Manifest(text) => CliError::Internal(text),
            other => CliError::InvalidValue(other.to_string()),
        })
}

/// The default Multi Action settings: the container rules do not depend on
/// them beyond a valid step timeout.
fn default_sequence_settings() -> Value {
    let mut settings = Map::new();
    settings.insert(String::from("failurePolicy"), Value::from("stop"));
    settings.insert(String::from("stepTimeoutMs"), Value::from(5000));
    settings.insert(String::from("secondPress"), Value::from("ignore"));
    Value::Object(settings)
}

/// Whether `children` (wire `ControlSpec` child form) are valid Multi Action
/// steps (module note).
///
/// # Errors
///
/// `Internal` when the embedded manifests cannot be loaded.
pub(super) fn sequence_children_valid(children: &[Value]) -> Result<bool, CliError> {
    let mut profiles = HashSet::new();
    let mut pages = HashSet::new();
    for child in children {
        let settings = child.get("settings").and_then(Value::as_object);
        for key in ["profileId", "page", "pageId"] {
            if let Some(reference) = settings
                .and_then(|settings| settings.get(key))
                .and_then(Value::as_str)
            {
                let known = if key == "profileId" {
                    &mut profiles
                } else {
                    &mut pages
                };
                known.insert(reference.to_owned());
            }
        }
    }
    let zones = any_zone;
    let policy = BuiltinActionPolicy::new(&zones, &profiles, &pages)
        .map_err(|error| CliError::Internal(error.to_string()))?;
    let mut action = Map::new();
    action.insert(String::from("plugin"), Value::from(ids::PROVIDER));
    action.insert(String::from("uuid"), Value::from(ids::WORKFLOW_SEQUENCE));
    let mut control = Map::new();
    control.insert(String::from("action"), Value::Object(action));
    control.insert(String::from("controller"), Value::from("Keypad"));
    control.insert(String::from("settings"), default_sequence_settings());
    control.insert(
        String::from("children"),
        Value::Array(children.iter().map(stored_child).collect()),
    );
    Ok(policy
        .validate_for_publication(&Value::Object(control), SlotController::Keypad)
        .is_ok())
}

#[cfg(test)]
mod tests;
