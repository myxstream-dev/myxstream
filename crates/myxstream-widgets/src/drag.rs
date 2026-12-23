//! App-owned in-window drag and drop.
//!
//! iced has no drag-and-drop widget, and the product needs none outside the
//! window. Sources forward press and move coordinates; views register drop
//! targets by bounds; the application model owns a [`DragController`].
//! The topmost registered target under the pointer is
//! the candidate, the drop is then validated, and every cancel records one
//! of the fixed reasons.

use iced::{Point, Rectangle};

/// Stable identity of a drop target registered by a view.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DropTargetId(pub String);

/// A deck slot address, without a wire-layer dependency.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SlotRef {
    pub device_id: String,
    pub kind: String,
    pub index: u16,
}

/// A provider action identity, without a wire-layer dependency.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ActionRef {
    pub provider: String,
    pub action: String,
}

/// The two drag families: an action row onto a slot, or a placed control.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DragKind {
    Action,
    Control,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DragSource {
    Slot(SlotRef),
    Action(ActionRef),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DragPayload {
    pub kind: DragKind,
    pub source: DragSource,
    /// Ctrl held at the start: copy instead of move.
    pub copy: bool,
}

/// Why a visible drag ended without a drop.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CancelReason {
    Escape,
    LayoutResized,
    FocusLost,
    PageChanged,
    ProfileChanged,
    DeviceChanged,
    LayoutChanged,
    Hidden,
    /// Released over no target, or over one that refuses the payload.
    DropRejected,
}

impl CancelReason {
    pub const ALL: [Self; 9] = [
        Self::Escape,
        Self::LayoutResized,
        Self::FocusLost,
        Self::PageChanged,
        Self::ProfileChanged,
        Self::DeviceChanged,
        Self::LayoutChanged,
        Self::Hidden,
        Self::DropRejected,
    ];

    /// The recorded reason text. The external-change texts are the
    /// named ones; Escape and a refused drop use the two other literals. The tile ghost
    /// never displays them.
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::Escape => "Cancelled",
            Self::LayoutResized => "Layout resized",
            Self::FocusLost => "Window focus lost",
            Self::PageChanged => "Page changed",
            Self::ProfileChanged => "Profile changed",
            Self::DeviceChanged => "Device changed",
            Self::LayoutChanged => "Layout changed",
            Self::Hidden => "Control Desk hidden",
            Self::DropRejected => "Drop cancelled",
        }
    }
}

/// A drop target a view registered for the current frame.
#[derive(Clone, Debug, PartialEq)]
pub struct DropTarget {
    pub id: DropTargetId,
    /// Window-logical bounds.
    pub bounds: Rectangle,
    pub accepts: DragKind,
}

impl DropTarget {
    /// `dropTargetAt`'s test: edges are inside (`local.x <= width`).
    #[must_use]
    pub fn contains(&self, point: Point) -> bool {
        let bounds = self.bounds;
        point.x >= bounds.x
            && point.y >= bounds.y
            && point.x <= bounds.x + bounds.width
            && point.y <= bounds.y + bounds.height
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DragState {
    Idle,
    /// Pressed on a source; not yet past the threshold.
    Pressed {
        payload: DragPayload,
        origin: Point,
        threshold: f32,
    },
    /// A visible drag (`visibleDragActive`).
    Dragging {
        payload: DragPayload,
        pointer: Point,
        hovered: Option<DropTargetId>,
    },
}

/// The result of releasing the pointer.
#[derive(Clone, Debug, PartialEq)]
pub enum DropOutcome {
    /// Released before the threshold: an ordinary click, no drag happened.
    NotDragging,
    Dropped {
        target: DropTargetId,
        payload: DragPayload,
    },
    Cancelled(CancelReason),
}

/// The application-owned drag model.
#[derive(Clone, Debug, PartialEq)]
pub struct DragController {
    state: DragState,
    last_cancel: Option<CancelReason>,
}

impl Default for DragController {
    fn default() -> Self {
        Self {
            state: DragState::Idle,
            last_cancel: None,
        }
    }
}

impl DragController {
    /// The action-row drag threshold.
    pub const THRESHOLD: f32 = 4.0;

    #[must_use]
    pub const fn state(&self) -> &DragState {
        &self.state
    }

    /// The reason the last visible drag was cancelled (`visibleDragReason`).
    #[must_use]
    pub const fn last_cancel(&self) -> Option<CancelReason> {
        self.last_cancel
    }

    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        matches!(self.state, DragState::Dragging { .. })
    }

    /// A press on a source, with the 4 px threshold.
    pub fn start(&mut self, payload: DragPayload, origin: Point) {
        self.start_with_threshold(payload, origin, Self::THRESHOLD);
    }

    /// A press on a source whose handler uses another threshold.
    pub fn start_with_threshold(&mut self, payload: DragPayload, origin: Point, threshold: f32) {
        self.state = DragState::Pressed {
            payload,
            origin,
            threshold,
        };
    }

    /// Advances the press or drag; returns the hovered target while dragging.
    pub fn move_to(&mut self, pointer: Point, targets: &[DropTarget]) -> Option<&DropTargetId> {
        let state = std::mem::replace(&mut self.state, DragState::Idle);
        self.state = match state {
            DragState::Pressed {
                payload,
                origin,
                threshold,
            } if distance(origin, pointer) >= threshold => DragState::Dragging {
                payload,
                pointer,
                // clone: the controller keeps the hovered id across frames.
                hovered: top_target(pointer, targets).map(|target| target.id.clone()),
            },
            DragState::Dragging { payload, .. } => DragState::Dragging {
                payload,
                pointer,
                // clone: the controller keeps the hovered id across frames.
                hovered: top_target(pointer, targets).map(|target| target.id.clone()),
            },
            other => other,
        };
        match &self.state {
            DragState::Dragging { hovered, .. } => hovered.as_ref(),
            DragState::Idle | DragState::Pressed { .. } => None,
        }
    }

    /// Cancels a visible drag; returns whether one was active
    /// (`cancelVisibleDrag` returns false and records nothing otherwise).
    pub fn cancel(&mut self, reason: CancelReason) -> bool {
        let state = std::mem::replace(&mut self.state, DragState::Idle);
        let active = matches!(state, DragState::Dragging { .. });
        if active {
            self.last_cancel = Some(reason);
        }
        active
    }

    /// The topmost registered target under `pointer`, whatever it accepts.
    #[must_use]
    pub fn hit_test<'a>(
        &self,
        pointer: Point,
        targets: &'a [DropTarget],
    ) -> Option<&'a DropTarget> {
        top_target(pointer, targets)
    }

    /// Releases the pointer. The topmost target under it receives the drop
    /// only if it accepts the payload's kind and `can_accept` agrees
    /// (`canAcceptVisibleDrop`); otherwise the drag is cancelled with
    /// "Drop cancelled". The controller is idle afterwards.
    pub fn release(
        &mut self,
        pointer: Point,
        targets: &[DropTarget],
        can_accept: impl FnOnce(&DragPayload, &DropTarget) -> bool,
    ) -> DropOutcome {
        match std::mem::replace(&mut self.state, DragState::Idle) {
            DragState::Idle | DragState::Pressed { .. } => DropOutcome::NotDragging,
            DragState::Dragging { payload, .. } => match top_target(pointer, targets) {
                Some(target) if target.accepts == payload.kind && can_accept(&payload, target) => {
                    DropOutcome::Dropped {
                        // clone: the outcome hands the id to the app's update.
                        target: target.id.clone(),
                        payload,
                    }
                }
                _ => {
                    self.last_cancel = Some(CancelReason::DropRejected);
                    DropOutcome::Cancelled(CancelReason::DropRejected)
                }
            },
        }
    }
}

fn distance(a: Point, b: Point) -> f32 {
    (a.x - b.x).hypot(a.y - b.y)
}

/// `dropTargetAt`: the last registered target containing the point.
fn top_target(pointer: Point, targets: &[DropTarget]) -> Option<&DropTarget> {
    targets.iter().rev().find(|target| target.contains(pointer))
}

#[cfg(test)]
mod tests;
