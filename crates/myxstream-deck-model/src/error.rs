//! Deck-model errors.

/// A rejected deck-model value or operation.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// JSON could not be decoded or encoded.
    #[error("invalid deck JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// A value violates a deck behaviour contract.
    ///
    /// From an action policy this is a provider settings validation error.
    #[error("{0}")]
    Invalid(&'static str),
    /// A control's `container` member breaks the manifest-derived parent
    /// rules.
    #[error("{0}")]
    Container(ContainerViolation),
    /// A supplied identifier is absent from the model.
    #[error("unknown {kind}: {id}")]
    Unknown {
        /// Identifier kind.
        kind: &'static str,
        /// Supplied identifier.
        id: String,
    },
    /// The expected catalogue revision does not match.
    #[error("revision conflict: expected {expected}, current {current}")]
    RevisionConflict {
        /// Caller-supplied revision.
        expected: u64,
        /// Current committed revision.
        current: u64,
    },
}

/// Which `container` rule a control breaks.
///
/// Rules that name actions (delays on a Delay or Audio condition step, slot
/// uniqueness, list counts, the wait budget) are provider rules and arrive as
/// [`Error::Invalid`] instead.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ContainerViolation {
    /// `container` on a control that is not an element of a container's
    /// `children` (`container_not_child`).
    #[error("Only a child of a container can have container settings.")]
    NotChild,
    /// A member the parent does not own, or a `slot` outside the parent's
    /// declared options (`container_member`).
    #[error("The child's container settings do not match its container.")]
    Member,
    /// A required member (`slot`) is absent (`container_required`).
    #[error("The child's container settings do not match its container.")]
    Required,
    /// `container` is not a well-formed `ContainerData` (wrong type, value
    /// out of range, unknown slot). The wire refuses this at decoding
    /// (`-32602`); a load fails with reason `bounds`.
    #[error("invalid container data")]
    Malformed,
}

impl ContainerViolation {
    /// The `rule` value the wire error reports, when one exists.
    /// Deckd maps these conditions to the reply's `data.rule`.
    #[must_use]
    pub const fn rule(self) -> Option<&'static str> {
        match self {
            Self::NotChild => Some("container_not_child"),
            Self::Member => Some("container_member"),
            Self::Required => Some("container_required"),
            Self::Malformed => None,
        }
    }
}
