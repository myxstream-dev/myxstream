//! `DragHost`: the root owner of the in-window drag.
//!
//! It owns the widgets' [`DragController`], the ghost position the root
//! draws with `pin`, and the screen that started the drag. A window resize,
//! a focus loss or the Control Desk being hidden cancel a visible drag; the
//! reason goes to that screen.

use std::time::{Duration, Instant};

use iced::Point;
use myxstream_core::skin::Color as SkinColor;
use myxstream_widgets::deck::GhostKind;
use myxstream_widgets::drag::{
    CancelReason, DragController, DragPayload, DragState, DropOutcome, DropTarget, DropTargetId,
};
use myxstream_widgets::semantics::{Node, SemanticTree};

use crate::screens::ScreenKey;

const DRAG_RETURN_DURATION: Duration = Duration::from_millis(120);

/// A cancellation the root forwards to the drag's screen.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DragCancelled {
    pub screen: ScreenKey,
    pub reason: CancelReason,
}

/// Immutable visual data captured when a drag first becomes visible.
#[derive(Clone, Debug, PartialEq)]
pub struct DragPresentation {
    pub kind: GhostKind,
    pub icon: Option<(String, SkinColor)>,
}

#[derive(Clone, Debug, PartialEq)]
struct ReturningGhost {
    started: Instant,
    from: Point,
    to: Point,
    label: String,
    presentation: DragPresentation,
}

/// The root drag state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DragHost {
    controller: DragController,
    screen: Option<ScreenKey>,
    targets: Vec<DropTarget>,
    ghost_label: String,
    source_target: Option<DropTargetId>,
    source_point: Option<Point>,
    presentation: Option<DragPresentation>,
    returning: Option<Box<ReturningGhost>>,
    released: Option<Box<ReturningGhost>>,
}

impl DragHost {
    /// The controller's state.
    #[must_use]
    pub const fn state(&self) -> &DragState {
        self.controller.state()
    }

    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.controller.is_dragging()
    }

    /// The reason the last visible drag was cancelled.
    #[must_use]
    pub const fn last_cancel(&self) -> Option<CancelReason> {
        self.controller.last_cancel()
    }

    /// Where the ghost is drawn: the pointer, while a drag is visible.
    #[must_use]
    pub const fn ghost(&self) -> Option<Point> {
        match self.controller.state() {
            DragState::Dragging { pointer, .. } => Some(*pointer),
            DragState::Idle | DragState::Pressed { .. } => None,
        }
    }

    /// The source label recovered from the current semantic tree.
    #[must_use]
    pub fn ghost_label(&self) -> &str {
        if self.ghost_label.is_empty() {
            "Control"
        } else {
            &self.ghost_label
        }
    }

    /// The drag tile data captured before page or panel state can change.
    #[must_use]
    pub const fn presentation(&self) -> Option<&DragPresentation> {
        self.presentation.as_ref()
    }

    /// The animated refusal ghost, until its 120 ms return has completed.
    #[must_use]
    pub fn returning(&self, now: Instant) -> Option<(Point, &str, &DragPresentation)> {
        let returning = self.returning.as_ref()?;
        let elapsed = now.saturating_duration_since(returning.started);
        if elapsed >= DRAG_RETURN_DURATION {
            return None;
        }
        let progress = elapsed.as_secs_f32() / DRAG_RETURN_DURATION.as_secs_f32();
        let point = Point::new(
            returning.from.x + (returning.to.x - returning.from.x) * progress,
            returning.from.y + (returning.to.y - returning.from.y) * progress,
        );
        Some((point, returning.label.as_str(), &returning.presentation))
    }

    /// Removes a pending return, including the reduced-motion path.
    pub fn clear_return(&mut self) {
        self.returning = None;
        self.released = None;
    }

    /// Forgets an accepted release once its write has settled. A later,
    /// unrelated refusal must never replay an old ghost.
    pub fn clear_released(&mut self) {
        self.released = None;
    }

    /// Turns the last accepted release back into a refusal return when the
    /// daemon later rejects its write.
    pub fn return_last_release(&mut self) {
        if self.returning.is_none() {
            self.returning = self.released.take();
        }
    }

    /// Aligns the return with the application's clock (manual in tests).
    pub fn align_return(&mut self, now: Instant) {
        if let Some(returning) = &mut self.returning {
            returning.started = now;
        }
    }

    /// Captures the tile kind and icon once for this drag.
    pub fn capture_presentation(&mut self, presentation: DragPresentation) {
        if self.presentation.is_none() {
            self.presentation = Some(presentation);
        }
    }

    /// Supplies a source label when the drag source's primitive has no name.
    pub fn set_ghost_label(&mut self, label: impl Into<String>) {
        self.ghost_label = label.into();
    }

    /// Whether the currently hovered target is the control's own source.
    #[must_use]
    pub fn hovering_source(&self) -> bool {
        self.hovered()
            .is_some_and(|hovered| Some(hovered) == self.source_target.as_ref())
    }

    /// The semantic target currently under the visible drag.
    #[must_use]
    pub const fn hovered(&self) -> Option<&DropTargetId> {
        match self.controller.state() {
            DragState::Dragging { hovered, .. } => hovered.as_ref(),
            DragState::Idle | DragState::Pressed { .. } => None,
        }
    }

    /// The screen that owns the current press or drag.
    #[must_use]
    pub const fn screen(&self) -> Option<ScreenKey> {
        self.screen
    }

    /// A press on a drag source in `screen`.
    pub fn start(&mut self, screen: ScreenKey, payload: DragPayload, origin: Point) {
        self.screen = Some(screen);
        self.ghost_label.clear();
        self.source_target = None;
        self.source_point = None;
        self.presentation = None;
        self.returning = None;
        self.released = None;
        self.controller.start(payload, origin);
    }

    /// Pointer movement; returns the hovered target while dragging.
    pub fn move_to(&mut self, pointer: Point, targets: &[DropTarget]) -> Option<&DropTargetId> {
        self.controller.move_to(pointer, targets)
    }

    /// Rebuilds the current screen's drop targets from semantic bounds.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "semantic bounds are window-logical f64 values represented by iced as f32"
    )]
    pub fn collect_targets(&mut self, tree: &SemanticTree) {
        self.targets.clear();
        let (kind, source) = match self.controller.state() {
            DragState::Pressed { payload, .. } | DragState::Dragging { payload, .. } => {
                (payload.kind, Some(&payload.source))
            }
            DragState::Idle => return,
        };
        for root in &tree.roots {
            collect_node(root, kind, &mut self.targets);
        }
        if let Some(source) = source
            && let Some(node) = source_node(&tree.roots, source)
        {
            if self.ghost_label.is_empty() {
                self.ghost_label = node
                    .semantics
                    .state
                    .title
                    .as_ref()
                    .or(node.semantics.name.as_ref())
                    .filter(|label| !label.is_empty())
                    .cloned()
                    .or_else(|| descendant_text(node))
                    .unwrap_or_default();
            }
            self.source_target.clone_from(&node.semantics.drop_target);
            self.source_point = Some(Point::new(
                (node.bounds.x + node.bounds.w / 2.0) as f32,
                (node.bounds.y + node.bounds.h / 2.0) as f32,
            ));
        }
    }

    /// Moves against the latest targets collected after view layout.
    pub fn move_collected(&mut self, pointer: Point) -> Option<&DropTargetId> {
        self.controller.move_to(pointer, &self.targets)
    }

    /// Releases against the latest targets collected after view layout.
    pub fn release_collected(
        &mut self,
        pointer: Point,
        refused: bool,
        can_accept: impl FnOnce(&DragPayload, &DropTarget) -> bool,
    ) -> DropOutcome {
        let outcome = self.controller.release(pointer, &self.targets, can_accept);
        // clone: a refused or later-rejected release outlives the active drag presentation.
        let presentation = self.presentation.clone();
        let released = if let (Some(to), Some(presentation)) = (self.source_point, presentation) {
            Some(Box::new(ReturningGhost {
                started: Instant::now(),
                from: pointer,
                to,
                label: self.ghost_label.clone(), // clone: the return outlives the active drag.
                presentation,
            }))
        } else {
            None
        };
        if refused && matches!(outcome, DropOutcome::Cancelled(_)) {
            self.returning = released;
        } else if matches!(outcome, DropOutcome::Dropped { .. }) {
            self.released = released;
        }
        self.screen = None;
        self.targets.clear();
        self.ghost_label.clear();
        self.source_target = None;
        self.source_point = None;
        self.presentation = None;
        outcome
    }

    #[must_use]
    pub fn targets(&self) -> &[DropTarget] {
        &self.targets
    }

    /// Pointer release over `targets`.
    pub fn release(
        &mut self,
        pointer: Point,
        targets: &[DropTarget],
        can_accept: impl FnOnce(&DragPayload, &DropTarget) -> bool,
    ) -> DropOutcome {
        let outcome = self.controller.release(pointer, targets, can_accept);
        self.screen = None;
        self.ghost_label.clear();
        self.source_target = None;
        self.presentation = None;
        outcome
    }

    /// The window was resized.
    pub fn window_resized(&mut self) -> Option<DragCancelled> {
        self.cancel(CancelReason::LayoutResized)
    }

    /// The window lost focus.
    pub fn focus_lost(&mut self) -> Option<DragCancelled> {
        self.cancel(CancelReason::FocusLost)
    }

    /// The Control Desk was hidden: workspace switch or a compact
    /// presentation.
    pub fn hidden(&mut self) -> Option<DragCancelled> {
        self.cancel(CancelReason::Hidden)
    }

    /// Cancels a visible drag for `reason`; returns the cancellation to
    /// forward, or `None` when no drag was visible (a press is just
    /// dropped).
    pub fn cancel(&mut self, reason: CancelReason) -> Option<DragCancelled> {
        self.returning = None;
        self.released = None;
        let screen = self.screen.take();
        if self.controller.cancel(reason) {
            self.targets.clear();
            self.ghost_label.clear();
            self.source_target = None;
            self.presentation = None;
            screen.map(|screen| DragCancelled { screen, reason })
        } else {
            self.targets.clear();
            self.ghost_label.clear();
            self.source_target = None;
            self.presentation = None;
            None
        }
    }
}

fn source_node<'a>(
    nodes: &'a [Node],
    source: &myxstream_widgets::drag::DragSource,
) -> Option<&'a Node> {
    use myxstream_widgets::drag::DragSource;

    let object = match source {
        DragSource::Action(action) => format!("action:{}:{}", action.provider, action.action),
        DragSource::Slot(slot) if slot.kind == "container-child" => {
            format!("containerChild_{}", slot.index)
        }
        DragSource::Slot(slot) if slot.kind == "key" => format!("deckKey_{}", slot.index),
        DragSource::Slot(slot) => format!("touchZone_{}", slot.index),
    };
    find_object(nodes, &object)
}

fn find_object<'a>(nodes: &'a [Node], object: &str) -> Option<&'a Node> {
    nodes.iter().find_map(|node| {
        (node.semantics.object_name.as_deref() == Some(object))
            .then_some(node)
            .or_else(|| find_object(&node.children, object))
    })
}

fn descendant_text(node: &Node) -> Option<String> {
    node.children.iter().find_map(|child| {
        child
            .semantics
            .state
            .text
            .as_ref()
            .filter(|text| !text.is_empty() && text.as_str() != "+")
            .cloned()
            .or_else(|| descendant_text(child))
    })
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "semantic bounds are window-logical f64 values represented by iced as f32"
)]
fn collect_node(node: &Node, kind: myxstream_widgets::drag::DragKind, out: &mut Vec<DropTarget>) {
    if let Some(id) = node.semantics.drop_target.as_ref() {
        let bounds = node.bounds;
        out.push(DropTarget {
            id: id.clone(), // clone: the drag host owns target identities between view passes.
            bounds: iced::Rectangle::new(
                iced::Point::new(bounds.x as f32, bounds.y as f32),
                iced::Size::new(bounds.w as f32, bounds.h as f32),
            ),
            accepts: kind,
        });
    }
    for child in &node.children {
        collect_node(child, kind, out);
    }
}

#[cfg(test)]
mod tests;
