//! Focus value types: focus is application state.
//!
//! iced only focuses text inputs, so the GUI's `FocusModel` owns the focused
//! [`FocusId`], dialogue traps ([`FocusScope`]) and roving tab stops
//! ([`RovingGroup`]); widgets only draw a ring when told they are focused.

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FocusId(pub String);

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FocusScope {
    ids: Vec<FocusId>,
    trapped: bool,
}

impl FocusScope {
    #[must_use]
    pub fn new(ids: Vec<FocusId>, trapped: bool) -> Self {
        Self { ids, trapped }
    }

    #[must_use]
    pub fn ids(&self) -> &[FocusId] {
        &self.ids
    }

    #[must_use]
    pub const fn is_trapped(&self) -> bool {
        self.trapped
    }

    #[must_use]
    pub fn next(&self, current: Option<&FocusId>, backwards: bool) -> Option<&FocusId> {
        if self.ids.is_empty() {
            return None;
        }
        let position = current.and_then(|id| self.ids.iter().position(|candidate| candidate == id));
        let next = match (position, backwards) {
            (Some(0), true) if self.trapped => self.ids.len().saturating_sub(1),
            (Some(0), true) => return None,
            (Some(index), true) => index.saturating_sub(1),
            (Some(index), false) if index + 1 < self.ids.len() => index + 1,
            (Some(_), false) if self.trapped => 0,
            (Some(_), false) => return None,
            (None, true) => self.ids.len().saturating_sub(1),
            (None, false) => 0,
        };
        self.ids.get(next)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RovingGroup {
    ids: Vec<FocusId>,
    active: usize,
}

impl RovingGroup {
    #[must_use]
    pub fn new(ids: Vec<FocusId>) -> Self {
        Self { ids, active: 0 }
    }

    #[must_use]
    pub fn active(&self) -> Option<&FocusId> {
        self.ids.get(self.active)
    }

    pub fn move_by(&mut self, delta: isize) -> Option<&FocusId> {
        if self.ids.is_empty() {
            return None;
        }
        let len = isize::try_from(self.ids.len()).unwrap_or(isize::MAX);
        let active = isize::try_from(self.active).unwrap_or_default();
        self.active = usize::try_from((active + delta).rem_euclid(len)).unwrap_or_default();
        self.active()
    }

    pub fn activate(&mut self, id: &FocusId) -> bool {
        let Some(index) = self.ids.iter().position(|candidate| candidate == id) else {
            return false;
        };
        self.active = index;
        true
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum InputModality {
    Keyboard,
    #[default]
    Pointer,
}

/// Focus rings become visible only after keyboard navigation.
///
/// The policy decides only *when* focus shows. *How* it shows (stroke,
/// outset, colour, radius) is the skin's
/// [`CoreStyle::focus_ring`](crate::style::CoreStyle::focus_ring).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RingPolicy {
    modality: InputModality,
}

impl RingPolicy {
    pub fn keyboard_used(&mut self) {
        self.modality = InputModality::Keyboard;
    }

    pub fn pointer_used(&mut self) {
        self.modality = InputModality::Pointer;
    }

    #[must_use]
    pub const fn show(self, focused: bool) -> bool {
        focused && matches!(self.modality, InputModality::Keyboard)
    }
}

#[cfg(test)]
mod tests;
