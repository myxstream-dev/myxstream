//! Pure catalogue authoring operations with caller-supplied identity generation.

use std::collections::HashMap;

use serde_json::Value;

use crate::Error;
use crate::containers::Controller;

/// Caller-supplied source of new edit identities.
pub trait IdGenerator {
    /// Return one new persisted id.
    ///
    /// # Errors
    ///
    /// Propagates a caller-side generation failure.
    fn next_id(&mut self) -> Result<String, Error>;
}

/// Provider policy needed by generic authoring validation.
pub trait ActionPolicy {
    /// Whether `data` may be placed on the requested controller.
    fn supports_controller(&self, data: &Value, controller: Controller) -> bool;

    /// Validate one provider-owned control for publication.
    ///
    /// # Errors
    ///
    /// Returns a provider policy error for invalid settings or placement.
    fn validate_for_publication(&self, data: &Value, controller: Controller) -> Result<(), Error>;

    /// Rewrite provider-owned page and folder references after a layout copy.
    fn remap_layout_references(
        &self,
        _data: &mut Value,
        _page_ids: &HashMap<String, String>,
        _folder_ids: &HashMap<String, String>,
    ) {
    }

    /// Rewrite provider-owned references to a profile after a copy or retarget.
    fn remap_profile_references(&self, _data: &mut Value, _source: &str, _target: &str) {}

    /// Return whether provider-owned data refers to the given profile.
    fn references_profile(&self, _data: &Value, _profile_id: &str) -> bool {
        false
    }

    /// Build a provider-specific starter profile, when supported.
    ///
    /// # Errors
    ///
    /// Returns a provider policy or caller-side identity-generation error.
    fn audio_starter_profile(
        &self,
        _name: &str,
        _targets: &Value,
        _step: u8,
        _geometry: Geometry,
        _ids: &mut dyn IdGenerator,
    ) -> Result<Value, Error> {
        Err(Error::Invalid("audio starter profile is unavailable"))
    }
}

/// Slot geometry used by edits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Geometry {
    /// Key slots per page.
    pub keys: usize,
    /// Dial slots per page.
    pub dials: usize,
}
