//! Semantic-only identity for effect graphs.

use super::effect_graph::XEffectGraph;
use crate::semantics::Semantics;

impl XEffectGraph<'_> {
    /// The graph's displayed effect name for assistive technology.
    #[must_use]
    pub fn accessible_name(mut self, name: impl Into<String>) -> Self {
        self.semantic_names.1 = Some(name.into());
        self
    }
}

pub(super) fn populate(semantics: &mut Semantics, names: &(Option<String>, Option<String>)) {
    semantics.object_name = Some(names.0.as_deref().unwrap_or("effectGraph").to_owned());
    semantics.name = names.1.as_deref().map(str::to_owned);
}
