//! Namespace `deck.settings`: process-wide deck preferences.

use serde::{Deserialize, Serialize};

use crate::dto::audio::method;

/// Process-wide deck palette preference.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct UpdateParams {
    pub follow_theme: bool,
}

/// Empty successful settings update result. Reply additions are ignored.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct UpdateResult {}

method!(
    /// `deck.settings.update`.
    Update,
    "deck.settings.update",
    UpdateParams,
    UpdateResult
);
