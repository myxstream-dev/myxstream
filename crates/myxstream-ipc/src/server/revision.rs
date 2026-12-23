//! The stream revision.

use crate::types::Revision;

/// A daemon's stream revision: starts at 0 when the process starts, lives in
/// memory only, and advances once per commit that emits structural
/// notifications. It is owned by the one actor that emits those
/// notifications, so it needs no synchronisation.
///
/// Deliberately neither `Clone` nor `Copy`: a copy would be a second counter
/// that could hand out the same revision twice.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct StreamRevision(Revision);

impl StreamRevision {
    /// Revision 0, the value before the first commit.
    #[must_use]
    pub const fn new() -> Self {
        Self(Revision::ZERO)
    }

    /// The revision of the last commit.
    #[must_use]
    pub const fn current(&self) -> Revision {
        self.0
    }

    /// Advances by one and returns the new value. `None` at `2^53 − 1`: the
    /// commit must be refused `limit_exceeded` and the revision never wraps.
    #[must_use]
    pub fn advance(&mut self) -> Option<Revision> {
        let next = self.0.checked_add(1)?;
        self.0 = next;
        Some(next)
    }
}

#[cfg(test)]
mod tests;
