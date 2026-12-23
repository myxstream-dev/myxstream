//! `FocusModel`: keyboard focus as application state.
//!
//! iced focuses only its text inputs, so the root owns the focused
//! [`FocusId`]. The Tab chain is computed from the live semantic tree in
//! tree order over focusable nodes. Inside a dialogue the
//! chain is that dialogue's subtree and wraps; the trap is the top overlay entry's (the entries are the opener stack,
//! [`crate::models::overlay`]). A non-modal editor can enter the same shared
//! scoped traversal while it owns focus; a dialogue temporarily takes
//! precedence. A roving group is one Tab stop whose arrows move within it.
//! Rings show only after keyboard use (`RingPolicy`).
//!
//! An iced text input that gains model focus must also get iced's own
//! focus; [`FocusChange::text_input`] says when the root must issue
//! `widget::focus(id)`.

use std::collections::BTreeMap;

use myxstream_widgets::focus::{FocusId, RingPolicy, RovingGroup};
use myxstream_widgets::semantics::{Node, Role, SemanticTree};

use crate::models::overlay::{OverlayEntry, OverlayStack, RestorePlan};
use crate::screens::Direction;

/// Whether a semantic focus anchor wraps an iced text-entry widget. Number
/// fields expose the accessible `SpinButton` role but are still backed by an
/// iced `text_input`, so model focus must drive iced focus for both roles.
#[must_use]
pub(crate) const fn is_text_entry(role: Role) -> bool {
    matches!(role, Role::TextInput | Role::SpinButton)
}

/// A focus move the root applies.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FocusChange {
    pub id: FocusId,
    /// The node is an iced text input: sync with `widget::focus`.
    pub text_input: bool,
}

/// What an arrow on the focused control does.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ArrowOutcome {
    /// The focused control is a roving group: its active member moved.
    Roved { group: FocusId, active: FocusId },
    /// Not a roving group: the owning screen handles the arrow.
    Forward(FocusId),
    /// Nothing is focused.
    Unfocused,
}

/// The root focus state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FocusModel {
    focused: Option<FocusId>,
    /// Increments for every focus request, including a request for the
    /// already-focused control. Async focus work uses this to avoid
    /// overwriting a newer pointer gesture.
    revision: u64,
    scope_root: Option<String>,
    scope_order: Vec<FocusId>,
    ring: RingPolicy,
    roving: BTreeMap<FocusId, RovingGroup>,
}

impl FocusModel {
    /// The focused control.
    #[must_use]
    pub fn focused(&self) -> Option<&FocusId> {
        self.focused.as_ref()
    }

    #[must_use]
    pub fn is_focused(&self, id: &FocusId) -> bool {
        self.focused.as_ref() == Some(id)
    }

    /// The generation of the most recent focus request.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Reserves a generation for asynchronous programmatic focus work.
    /// A later request or pointer focus invalidates work carrying the old
    /// generation before it can overwrite the newer traversal origin.
    pub fn begin_focus_request(&mut self) -> u64 {
        self.revision = self.revision.wrapping_add(1);
        self.revision
    }

    /// The ring policy widgets draw with.
    #[must_use]
    pub const fn ring(&self) -> RingPolicy {
        self.ring
    }

    /// Whether `id` shows its focus ring now.
    #[must_use]
    pub fn shows_ring(&self, id: &FocusId) -> bool {
        self.ring.show(self.is_focused(id))
    }

    /// Focuses `id` (a click, an initial focus or a screen request).
    pub fn focus(&mut self, id: FocusId) {
        self.set_focused(Some(id), "programmatic");
    }

    /// Focuses `id` while deliberately hiding the keyboard ring.
    pub fn focus_quiet(&mut self, id: FocusId) {
        self.ring.pointer_used();
        self.set_focused(Some(id), "quiet");
    }

    /// Focuses `id` from a completed pointer gesture.
    pub fn pointer_focus(&mut self, id: FocusId) {
        self.set_focused(Some(id), "pointer");
    }

    /// Drops focus.
    pub fn clear(&mut self) {
        self.set_focused(None, "programmatic");
    }

    fn set_focused(&mut self, next: Option<FocusId>, trigger: &'static str) {
        let old = self.focused.as_ref().map_or("<none>", |id| id.0.as_str());
        let new = next.as_ref().map_or("<none>", |id| id.0.as_str());
        tracing::debug!(
            target: "myxstream_gui::focus",
            old,
            new,
            trigger,
            "focus changed"
        );
        self.revision = self.revision.wrapping_add(1);
        self.focused = next;
    }

    /// Constrains Tab traversal to the live semantic subtree named `root`.
    /// Dialog traps still take precedence. This is application focus state,
    /// not widget-local state.
    pub fn enter_scope(&mut self, root: impl Into<String>, order: Vec<FocusId>) {
        self.scope_root = Some(root.into());
        self.scope_order = order;
    }

    /// Leaves a non-modal Tab scope. The focused control is retained until
    /// its owner restores or replaces it.
    pub fn leave_scope(&mut self) {
        self.scope_root = None;
        self.scope_order.clear();
    }

    #[must_use]
    pub fn scope_root(&self) -> Option<&str> {
        self.scope_root.as_deref()
    }

    /// A pointer press hides the rings.
    pub fn pointer_used(&mut self) {
        self.ring.pointer_used();
    }

    /// Keyboard navigation shows the rings.
    pub fn keyboard_used(&mut self) {
        self.ring.keyboard_used();
    }

    /// Registers (or replaces) a roving group: one Tab stop, arrows move
    /// the active member. The active member is kept when it still exists.
    pub fn register_roving(&mut self, group: FocusId, members: Vec<FocusId>) {
        let active = self
            .roving
            .get(&group)
            .and_then(RovingGroup::active)
            .cloned(); // clone: the previous active member survives the replacement.
        let mut roving = RovingGroup::new(members);
        if let Some(active) = active {
            let _kept = roving.activate(&active);
        }
        self.roving.insert(group, roving);
    }

    /// The active member of a roving group.
    #[must_use]
    pub fn roving_active(&self, group: &FocusId) -> Option<&FocusId> {
        self.roving.get(group).and_then(RovingGroup::active)
    }

    /// The trap root for `overlays`: the topmost trapping (dialogue) entry,
    /// even under a non-trapping popup such as a select or menu. The popup handles its own keys; the
    /// background stays out of reach while the dialogue is open.
    #[must_use]
    pub fn trap_root(overlays: &OverlayStack) -> Option<&str> {
        overlays
            .shown()
            .rev()
            .find(|entry| entry.kind.traps_focus())
            .map(|entry| entry.semantics_root.as_str())
    }

    /// What assistive technology may reach while a dialogue traps focus: the
    /// trap root, then the roots of the entries open above it (a select
    /// or menu over the dialogue, which the pointer reaches too). Empty when
    /// nothing traps.
    #[must_use]
    pub fn reachable_roots(overlays: &OverlayStack) -> Vec<&str> {
        let entries: Vec<&OverlayEntry> = overlays.shown().collect();
        let Some(trap) = entries.iter().rposition(|entry| entry.kind.traps_focus()) else {
            return Vec::new();
        };
        entries
            .iter()
            .skip(trap)
            .map(|entry| entry.semantics_root.as_str())
            .collect()
    }

    /// Tab / Shift+Tab over `tree`: the next Tab stop in tree
    /// order within the trap (or the window), wrapping. From a focused
    /// anchor that is not a Tab stop (an activated tab, a menu row) the
    /// walk continues from that anchor's place in the tree; from anything
    /// outside the tree it starts at the first (last) stop. A trap with no
    /// Tab stop focuses its own frame. Returns the change to apply, or `None`
    /// when nothing is focusable.
    pub fn tab(
        &mut self,
        tree: &SemanticTree,
        trap_root: Option<&str>,
        backwards: bool,
    ) -> Option<FocusChange> {
        let anchors = anchored(tree, trap_root);
        self.tab_anchors(&anchors, trap_root, tree, backwards)
    }

    fn tab_anchors(
        &mut self,
        anchors: &[Anchor],
        trap_root: Option<&str>,
        tree: &SemanticTree,
        backwards: bool,
    ) -> Option<FocusChange> {
        let count = anchors.len();
        let current = self
            .focused
            .as_ref()
            .and_then(|focused| anchors.iter().position(|anchor| &anchor.id == focused));
        let next = match current {
            // The next stop after (before) the current anchor, wrapping; a
            // lone stop reaches itself.
            Some(at) => (1..=count)
                .map(|step| {
                    if backwards {
                        (at + count - step % count) % count
                    } else {
                        (at + step) % count
                    }
                })
                .filter_map(|index| anchors.get(index))
                .find(|anchor| anchor.tab_stop),
            None if backwards => anchors.iter().rev().find(|anchor| anchor.tab_stop),
            None => anchors.iter().find(|anchor| anchor.tab_stop),
        }
        .or_else(|| trap_root.and_then(|root| frame_anchor(tree, root, anchors)))?;
        let text_input = next.text_input;
        let next = next.id.clone(); // clone: the model stores the new focus.
        self.keyboard_used();
        // clone: the model and the change each keep the id.
        self.set_focused(
            // clone: the returned change retains `next` after the model stores it.
            Some(next.clone()),
            if backwards { "Shift+Tab" } else { "Tab" },
        );
        Some(FocusChange {
            id: next,
            text_input,
        })
    }

    /// Tab / Shift+Tab using the top dialogue trap, then a non-modal scope
    /// while it contains model focus, then the whole window. A temporarily
    /// hidden scope is retained across a desk switch, but cannot affect the
    /// shown desk because neither its root nor its focused child is live.
    pub fn tab_scoped(
        &mut self,
        tree: &SemanticTree,
        overlays: &OverlayStack,
        backwards: bool,
    ) -> Option<FocusChange> {
        if let Some(root) = Self::trap_root(overlays) {
            return self.tab(tree, Some(root), backwards);
        }
        if let Some(root) = self.scope_root.as_deref()
            && find(tree, |node| {
                node.semantics.object_name.as_deref() == Some(root)
            })
            .is_some()
        {
            // The root borrow is confined to this block before the model is
            // mutated. Unlike a creation-order default, a declared
            // editor scope supplies its visual control order. Unlisted
            // dynamic controls remain reachable after the declared stops.
            let root = root.to_owned();
            let mut anchors = anchored(tree, Some(&root));
            let owns_focus = self
                .focused
                .as_ref()
                .is_some_and(|focused| anchors.iter().any(|anchor| &anchor.id == focused));
            let focus_is_live = self.focused.as_ref().is_some_and(|focused| {
                find(tree, |node| node.semantics.focus.as_ref() == Some(focused)).is_some()
            });
            if !owns_focus && focus_is_live {
                return self.tab(tree, None, backwards);
            }
            anchors.sort_by(|left, right| {
                let left_rank = self
                    .scope_order
                    .iter()
                    .position(|id| id == &left.id)
                    .unwrap_or(usize::MAX);
                let right_rank = self
                    .scope_order
                    .iter()
                    .position(|id| id == &right.id)
                    .unwrap_or(usize::MAX);
                left_rank.cmp(&right_rank)
            });
            return self.tab_anchors(&anchors, Some(&root), tree, backwards);
        }
        self.tab(tree, None, backwards)
    }

    /// Focuses a requested control in the current non-modal scope, falling
    /// back to its first live Tab stop in declared order when that target is
    /// absent. The asynchronous caller supplies `root` so a stale request
    /// cannot redirect a newer or already-closed scope.
    pub fn focus_scoped_target(
        &mut self,
        tree: &SemanticTree,
        root: &str,
        target: &FocusId,
        requested_at: u64,
    ) -> Option<FocusChange> {
        if self.scope_root.as_deref() != Some(root) || self.revision != requested_at {
            return None;
        }
        let mut anchors = anchored(tree, Some(root));
        anchors.sort_by(|left, right| {
            let left_rank = self
                .scope_order
                .iter()
                .position(|id| id == &left.id)
                .unwrap_or(usize::MAX);
            let right_rank = self
                .scope_order
                .iter()
                .position(|id| id == &right.id)
                .unwrap_or(usize::MAX);
            left_rank.cmp(&right_rank)
        });
        let next = anchors
            .iter()
            .find(|anchor| &anchor.id == target)
            .or_else(|| anchors.iter().find(|anchor| anchor.tab_stop))
            .or_else(|| frame_anchor(tree, root, &anchors))?;
        let change = FocusChange {
            // clone: the returned focus change owns the id while the anchor remains borrowed.
            id: next.id.clone(),
            text_input: next.text_input,
        };
        // clone: the model retains the focused id while returning the change to the caller.
        self.set_focused(Some(change.id.clone()), "programmatic");
        Some(change)
    }

    /// An arrow on the focused control.
    pub fn arrow(&mut self, direction: Direction) -> ArrowOutcome {
        // clone: the outcome carries the focused id out of the borrow.
        let Some(focused) = self.focused.clone() else {
            return ArrowOutcome::Unfocused;
        };
        self.keyboard_used();
        let Some(group) = self.roving.get_mut(&focused) else {
            return ArrowOutcome::Forward(focused);
        };
        let delta = match direction {
            Direction::Left | Direction::Up => -1,
            Direction::Right | Direction::Down => 1,
        };
        match group.move_by(delta) {
            Some(active) => ArrowOutcome::Roved {
                group: focused,
                active: active.clone(), // clone: the outcome reports the new member.
            },
            None => ArrowOutcome::Forward(focused),
        }
    }

    /// The entry's initial focus item when it is visible and enabled, else
    /// its first Tab stop, else the frame itself when it has a focus
    /// identity (the same rule as `OmDialog::initial_focus`).
    pub fn focus_first(
        &mut self,
        tree: &SemanticTree,
        root: &str,
        initial: Option<&FocusId>,
    ) -> Option<FocusChange> {
        let anchored = anchored(tree, Some(root));
        // The initial item need not be a Tab stop (a menu's list holds focus
        // with `activeFocusOnTab: false`); the fallback is the first stop.
        let stop = initial
            .and_then(|initial| anchored.iter().find(|stop| &stop.id == initial))
            .or_else(|| anchored.iter().find(|stop| stop.tab_stop))
            .or_else(|| frame_anchor(tree, root, &anchored))?;
        // Taking modal initial focus is keyboard modality even when a
        // pointer opened the modal, so the safe default action is visible.
        self.keyboard_used();
        // clone: the model and the change each keep the id.
        self.set_focused(Some(stop.id.clone()), "programmatic");
        Some(FocusChange {
            id: stop.id.clone(), // clone: as above.
            text_input: stop.text_input,
        })
    }

    /// An entry shown again after its owner's suspension takes focus as on opening
    /// ([`Self::focus_first`]), unless focus already rests inside it.
    pub fn focus_returned(
        &mut self,
        tree: &SemanticTree,
        root: &str,
        initial: Option<&FocusId>,
    ) -> Option<FocusChange> {
        let inside = self.focused().is_some_and(|focused| {
            anchored(tree, Some(root))
                .iter()
                .any(|stop| &stop.id == focused)
        });
        if inside {
            return None;
        }
        self.focus_first(tree, root, initial)
    }

    /// Applies a [`RestorePlan`] on the turn after an overlay closed:
    /// only if the top
    /// entry is still the one the plan saw; the opener if it is still
    /// visible and enabled, else the control whose `objectName` is the
    /// opener key.
    pub fn restore(
        &mut self,
        plan: &RestorePlan,
        overlays: &OverlayStack,
        tree: &SemanticTree,
    ) -> Option<FocusChange> {
        if overlays.top_id() != plan.top_after_close.as_ref()
            || self.revision != plan.focus_revision
        {
            return None;
        }
        let by_id = plan
            .opener
            .as_ref()
            .and_then(|opener| find(tree, |node| node.semantics.focus.as_ref() == Some(opener)));
        let target = by_id.or_else(|| {
            plan.opener_key.as_deref().and_then(|key| {
                find(tree, |node| {
                    node.semantics.object_name.as_deref() == Some(key)
                })
            })
        })?;
        // clone: the model and the change each keep the resolved id.
        let id = target.semantics.focus.clone()?;
        let text_input = is_text_entry(target.semantics.role);
        // clone: as above.
        self.set_focused(Some(id.clone()), "programmatic");
        Some(FocusChange { id, text_input })
    }
}

/// The trap root's own anchor, when the frame has a focus identity: where
/// focus goes when the trap holds no Tab stop.
fn frame_anchor<'a>(tree: &SemanticTree, root: &str, anchors: &'a [Anchor]) -> Option<&'a Anchor> {
    let frame = find(tree, |node| {
        node.semantics.object_name.as_deref() == Some(root)
    })
    .and_then(|node| node.semantics.focus.as_ref())?;
    anchors.iter().find(|anchor| &anchor.id == frame)
}

/// A node with a focus identity, collected from the tree.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Anchor {
    id: FocusId,
    text_input: bool,
    /// A Tab stop: the node offers the focus action. A node with a focus
    /// identity but no focus action (a tab of `OmTabs`, an `OmMenu` row) is
    /// reachable by assistive technology and the app, never by Tab.
    tab_stop: bool,
}

/// The nodes with a focus identity in tree order inside `trap_root` (or
/// everywhere). A disabled node disables its subtree.
fn anchored(tree: &SemanticTree, trap_root: Option<&str>) -> Vec<Anchor> {
    let mut stops = Vec::new();
    match trap_root {
        Some(root) => {
            if let Some(node) = find(tree, |node| {
                node.semantics.object_name.as_deref() == Some(root)
            }) {
                collect(node, &mut stops);
            }
        }
        None => {
            for root in &tree.roots {
                collect(root, &mut stops);
            }
        }
    }
    stops
}

fn collect(node: &Node, stops: &mut Vec<Anchor>) {
    let state = &node.semantics.state;
    if !state.enabled || !state.visible {
        return;
    }
    if let Some(id) = &node.semantics.focus {
        stops.push(Anchor {
            id: id.clone(), // clone: the chain owns its ids.
            text_input: is_text_entry(node.semantics.role),
            tab_stop: node.semantics.actions.focus,
        });
    }
    for child in &node.children {
        collect(child, stops);
    }
}

/// The first node in tree order that is visible, enabled (with every
/// ancestor) and matches `predicate`.
fn find(tree: &SemanticTree, predicate: impl Fn(&Node) -> bool + Copy) -> Option<&Node> {
    fn walk(node: &Node, predicate: impl Fn(&Node) -> bool + Copy) -> Option<&Node> {
        if !node.semantics.state.enabled || !node.semantics.state.visible {
            return None;
        }
        if predicate(node) {
            return Some(node);
        }
        node.children
            .iter()
            .find_map(|child| walk(child, predicate))
    }
    tree.roots.iter().find_map(|root| walk(root, predicate))
}

#[cfg(test)]
mod tests;
