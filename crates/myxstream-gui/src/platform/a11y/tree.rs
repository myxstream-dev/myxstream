//! The semantic tree as AccessKit nodes.
//!
//! [`build`] turns one [`SemanticTree`] into the complete AccessKit node set:
//! a frame node for the window, then every semantic node in tree order. It
//! depends on semantics only (role, names, state, actions, focus ids),
//! never on style, so a skin change never changes the accessibility tree.
//!
//! **Node ids** are stable per [`FocusId`] or, for a node without one, per
//! object-name path ([`NodeIds`]): the id survives every rebuild in which
//! the node keeps its key, which is what lets [`super::Adapter`] diff two
//! builds into a small update and lets an action request name a node.

use std::collections::HashMap;

use accesskit::{Action, Affine, AriaCurrent, Live, Node, NodeId, Rect, Role as AkRole, Toggled};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::semantics::{
    Bounds, Node as SemanticNode, Role, SemanticTree, SemanticValue, Semantics,
};

use crate::models::overlay::{OverlayKind, OverlayStack};

/// The window: the frame node every other node hangs from.
pub const FRAME: NodeId = NodeId(1);
/// The polite live region `announce` writes to.
pub const LIVE_REGION: NodeId = NodeId(2);
/// The first id handed to a semantic node.
const FIRST_ALLOCATED: u64 = 3;

/// Separates path segments in a node key (never part of an object name).
const SEPARATOR: char = '\u{1f}';
/// Starts the key of a node identified by its focus id.
const FOCUS_KEY: char = '\u{1e}';

/// What the application knows beyond the semantic tree.
#[derive(Clone, Debug)]
pub struct View<'a> {
    /// The frame's name: the window title.
    pub title: &'a str,
    /// The control `FocusModel` has focused.
    pub focused: Option<&'a FocusId>,
    /// The overlay stack: a popup's opener reports `expanded`.
    pub overlays: &'a OverlayStack,
    /// The window's scale factor: node bounds are logical pixels.
    pub scale_factor: f32,
    /// While a dialogue traps focus, the object names whose subtrees are
    /// reachable (`FocusModel::reachable_roots`: the trap root, then any
    /// popup above it); empty when nothing traps. Each name marks the
    /// subtree of the **first** enabled, visible node in tree order that
    /// carries it, the rule the keyboard trap's `tab_stops` uses.
    pub reachable: Vec<&'a str>,
}

/// What an action request on a node can reach (see [`super::Adapter::request`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    /// The node's own focus id: the anchor of its activation.
    pub focus: Option<FocusId>,
    /// Its Alt mnemonic.
    pub access_key: Option<char>,
    /// It is a text entry (focus syncs iced's own focus).
    pub text_input: bool,
    /// The widget's window-logical rectangle, used as the anchor when an
    /// assistive-technology press opens a popup.
    pub bounds: Bounds,
    /// It and every ancestor are enabled.
    pub enabled: bool,
    /// It lies inside the trapping dialogue, or no dialogue traps focus.
    pub in_scope: bool,
    /// The actions its node advertises; a request for any other is
    /// refused (an AT-SPI client may ask for anything).
    pub offered: Vec<Action>,
}

impl Target {
    /// Whether the node advertises `action`.
    #[must_use]
    pub fn offers(&self, action: Action) -> bool {
        self.offered.contains(&action)
    }
}

/// The actions the router can carry out.
const ROUTABLE: [Action; 5] = [
    Action::Click,
    Action::Focus,
    Action::Increment,
    Action::Decrement,
    Action::SetValue,
];

/// One build: every node, the action targets and the focused node.
#[derive(Debug)]
pub struct Built {
    /// The frame first, then the semantic nodes in tree order.
    pub nodes: Vec<(NodeId, Node)>,
    pub targets: HashMap<NodeId, Target>,
    /// The node of the focused control, or the frame.
    pub focus: NodeId,
}

/// Node ids by key, kept from one build to the next.
#[derive(Debug)]
pub struct NodeIds {
    ids: HashMap<String, NodeId>,
    next: u64,
}

impl Default for NodeIds {
    fn default() -> Self {
        Self {
            ids: HashMap::new(),
            next: FIRST_ALLOCATED,
        }
    }
}

/// Builds the AccessKit nodes of `tree`, with the live region holding
/// `announcement` when there is one.
pub fn build(
    tree: &SemanticTree,
    view: &View<'_>,
    announcement: Option<&str>,
    ids: &mut NodeIds,
) -> Built {
    let mut builder = Builder {
        view,
        previous: std::mem::take(&mut ids.ids),
        roots_found: vec![false; view.reachable.len()],
        fresh: HashMap::new(),
        next: ids.next,
        nodes: vec![(FRAME, Node::default())],
        targets: HashMap::new(),
        focus: None,
    };
    let mut frame = Node::new(AkRole::Window);
    frame.set_label(clean(view.title));
    let mut children = Vec::new();
    let mut top_level = Occurrences::default();
    let scope = Scope {
        in_trap: view.reachable.is_empty(),
        enabled: true,
    };
    for (index, root) in tree.roots.iter().enumerate() {
        if index == 0 && root.semantics.role == Role::Window {
            // The window's own semantic root is the frame: its children
            // become the frame's, its box the frame's box.
            frame.set_bounds(rect(&root.bounds));
            let base = segment(&root.semantics);
            let mut occurrences = Occurrences::default();
            for child in &root.children {
                let own = occurrences.next(segment(&child.semantics));
                let inherited = Scope {
                    enabled: root.semantics.state.enabled
                        && root.semantics.accessible.disabled != Some(true),
                    ..scope
                };
                children.push(builder.visit(child, &base, &own, inherited));
            }
        } else {
            let own = top_level.next(segment(&root.semantics));
            children.push(builder.visit(root, "", &own, scope));
        }
    }
    if let Some(text) = announcement {
        let mut live = Node::new(AkRole::Status);
        live.set_live(Live::Polite);
        live.set_label(clean(text));
        builder.nodes.push((LIVE_REGION, live));
        children.push(LIVE_REGION);
    }
    frame.set_children(children);
    if (view.scale_factor - 1.0).abs() > f32::EPSILON && view.scale_factor.is_finite() {
        frame.set_transform(Affine::scale(f64::from(view.scale_factor)));
    }
    if let Some(slot) = builder.nodes.first_mut() {
        slot.1 = frame;
    }
    ids.ids = builder.fresh;
    ids.next = builder.next;
    Built {
        nodes: builder.nodes,
        targets: builder.targets,
        focus: builder.focus.unwrap_or(FRAME),
    }
}

/// A path segment uses the object name or falls back to the component type.
fn segment(semantics: &Semantics) -> String {
    semantics
        .object_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(semantics.component_type)
        .to_owned()
}

/// Numbers repeated segments among siblings (`keyTile`, `keyTile#1`, …).
#[derive(Debug, Default)]
struct Occurrences(HashMap<String, usize>);

impl Occurrences {
    fn next(&mut self, segment: String) -> String {
        let count = self.0.entry(segment.clone()).or_insert(0); // clone: the counter keeps the bare segment as its key.
        let numbered = if *count == 0 {
            segment
        } else {
            format!("{segment}#{count}")
        };
        *count += 1;
        numbered
    }
}

struct Builder<'v, 'a> {
    view: &'v View<'a>,
    /// The previous build's ids, taken as their keys reappear.
    previous: HashMap<String, NodeId>,
    /// This build's ids.
    fresh: HashMap<String, NodeId>,
    /// Which reachable roots have been matched (first match only).
    roots_found: Vec<bool>,
    next: u64,
    nodes: Vec<(NodeId, Node)>,
    targets: HashMap<NodeId, Target>,
    focus: Option<NodeId>,
}

impl Builder<'_, '_> {
    /// `key`, made unique within this build: AccessKit rejects a tree that
    /// lists one id twice, so even a pathological key (an object name that
    /// mimics a path) never shares an id.
    fn unique(&self, key: String) -> String {
        if !self.fresh.contains_key(&key) {
            return key;
        }
        // Among `len + 1` candidates at least one is free.
        let bound = u64::try_from(self.fresh.len())
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        (1..=bound)
            .map(|n| format!("{key}{SEPARATOR}#{n}"))
            .find(|candidate| !self.fresh.contains_key(candidate))
            .unwrap_or(key)
    }

    /// The id for `key`: the previous build's, or a new one.
    fn id(&mut self, key: String) -> NodeId {
        let id = self.previous.remove(&key).unwrap_or_else(|| {
            let id = NodeId(self.next);
            self.next = self.next.saturating_add(1);
            id
        });
        self.fresh.insert(key, id);
        id
    }

    /// Whether `semantics` is the first enabled, visible node in tree order
    /// named after a reachable root (the keyboard trap's rule,
    /// `models/focus.rs` `find`); a later or disabled namesake is not.
    fn opens_scope(&mut self, semantics: &Semantics, enabled: bool) -> bool {
        if !enabled || !semantics.state.visible {
            return false;
        }
        let Some(name) = semantics.object_name.as_deref() else {
            return false;
        };
        let view = self.view;
        let found = view
            .reachable
            .iter()
            .zip(self.roots_found.iter_mut())
            .find(|(root, found)| !**found && **root == name);
        match found {
            Some((_, found)) => {
                *found = true;
                true
            }
            None => false,
        }
    }

    /// Converts `node` and its subtree; returns its id.
    fn visit(&mut self, node: &SemanticNode, parent: &str, own: &str, inherited: Scope) -> NodeId {
        let semantics = &node.semantics;
        let enabled = inherited.enabled
            && semantics.state.enabled
            && semantics.accessible.disabled != Some(true);
        let in_trap = inherited.in_trap || self.opens_scope(semantics, enabled);
        let scope = Scope { in_trap, enabled };
        // A focus id names its node wherever it moves; a repeated one (a
        // widget bug) falls back to the path so ids stay unique.
        let key = match &semantics.focus {
            Some(focus) => {
                let key = format!("{FOCUS_KEY}{}", focus.0);
                if self.fresh.contains_key(&key) {
                    format!("{parent}{SEPARATOR}{own}")
                } else {
                    key
                }
            }
            None => format!("{parent}{SEPARATOR}{own}"),
        };
        let key = self.unique(key);
        let id = self.id(key.clone()); // clone: the key is also the children's path prefix.
        let index = self.nodes.len();
        self.nodes.push((id, Node::default()));
        if self.focus.is_none()
            && semantics.focus.is_some()
            && semantics.focus.as_ref() == self.view.focused
        {
            self.focus = Some(id);
        }
        let mut occurrences = Occurrences::default();
        let children: Vec<NodeId> = node
            .children
            .iter()
            .map(|child| {
                let child_segment = occurrences.next(segment(&child.semantics));
                self.visit(child, &key, &child_segment, scope)
            })
            .collect();
        // Outside the trapping dialogue a node is as unreachable as a
        // disabled one: the AT does not offer it.
        let reachable = enabled && in_trap;
        let converted = convert(semantics, &node.bounds, children, reachable, self.view);
        let offered = ROUTABLE
            .into_iter()
            .filter(|action| converted.supports_action(*action))
            .collect();
        if let Some(slot) = self.nodes.get_mut(index) {
            slot.1 = converted;
        }
        self.targets.insert(
            id,
            Target {
                focus: semantics.focus.clone(), // clone: the target outlives this tree.
                access_key: semantics.access_key,
                text_input: crate::models::focus::is_text_entry(semantics.role),
                bounds: node.bounds,
                enabled,
                in_scope: in_trap,
                offered,
            },
        );
        id
    }
}

/// The accessible name: `name`, else `text`, `title` or `label`.
fn name(semantics: &Semantics) -> Option<&str> {
    let state = &semantics.state;
    [
        semantics.name.as_deref(),
        state.text.as_deref(),
        state.title.as_deref(),
        state.label.as_deref(),
    ]
    .into_iter()
    .flatten()
    .find(|text| !text.is_empty())
}

/// The AccessKit role for a semantic node. Unnamed structure (`Group`, `Generic`) becomes a generic
/// container, which assistive technology flattens away.
fn role(semantics: &Semantics) -> AkRole {
    match semantics.role {
        Role::Window | Role::Generic | Role::Group => structural_role(semantics),
        Role::Text => AkRole::Label,
        Role::Button => AkRole::Button,
        Role::CheckBox => AkRole::CheckBox,
        Role::RadioButton => AkRole::RadioButton,
        Role::Switch => AkRole::Switch,
        Role::Slider => AkRole::Slider,
        Role::TextInput => AkRole::TextInput,
        Role::ComboBox => AkRole::ComboBox,
        Role::List => AkRole::List,
        Role::ListItem => AkRole::ListItem,
        Role::Dialog => AkRole::Dialog,
        Role::Image => AkRole::Image,
        Role::ScrollView => AkRole::ScrollView,
        Role::Tab => AkRole::Tab,
        Role::TabList => AkRole::TabList,
        Role::ProgressBar => AkRole::ProgressIndicator,
        Role::SpinButton => AkRole::SpinButton,
        Role::MenuItem => AkRole::MenuItem,
        Role::Menu => AkRole::Menu,
        Role::ToolTip => AkRole::Tooltip,
    }
}

/// A structural node (`Window` below the root, `Generic`, `Group`):
/// something pressable is a button whatever structure it claims; unnamed
/// structure is a generic container; a named group stays a group and named
/// generic content (a badge) is a label.
fn structural_role(semantics: &Semantics) -> AkRole {
    if semantics.actions.press && semantics.role != Role::Group {
        AkRole::Button
    } else if name(semantics).is_none() {
        AkRole::GenericContainer
    } else if semantics.role == Role::Generic {
        AkRole::Label
    } else {
        AkRole::Group
    }
}

/// What a node inherits: whether every ancestor is enabled, and whether
/// it lies inside the trapping dialogue's subtree.
#[derive(Clone, Copy, Debug)]
struct Scope {
    in_trap: bool,
    enabled: bool,
}

/// A string without NUL characters, which D-Bus strings may not carry.
fn clean(text: &str) -> String {
    text.replace('\0', "")
}

fn rect(bounds: &Bounds) -> Rect {
    Rect::new(bounds.x, bounds.y, bounds.x + bounds.w, bounds.y + bounds.h)
}

fn non_empty(text: Option<&str>) -> Option<&str> {
    text.filter(|text| !text.is_empty())
}

/// One semantic node as an AccessKit node.
fn convert(
    semantics: &Semantics,
    bounds: &Bounds,
    children: Vec<NodeId>,
    enabled: bool,
    view: &View<'_>,
) -> Node {
    let role = role(semantics);
    let state = &semantics.state;
    let accessible = &semantics.accessible;
    let mut node = Node::new(role);
    if accessible.hidden {
        // Decorative (a menu row's preview): kept in the tree
        // for its bounds, never announced.
        node.set_hidden();
    }
    if role == AkRole::Label {
        // A label's name is its value (AccessKit's `label_comes_from_value`).
        let given = non_empty(semantics.name.as_deref());
        let text = non_empty(state.text.as_deref());
        match (given, text) {
            (Some(given), Some(text)) if given != text => {
                node.set_label(clean(given));
                node.set_value(clean(text));
            }
            (given, text) => {
                if let Some(value) = given.or(text).or_else(|| name(semantics)) {
                    node.set_value(clean(value));
                }
            }
        }
    } else if let Some(name) = name(semantics) {
        node.set_label(clean(name));
    }
    if let Some(description) = non_empty(semantics.description.as_deref()) {
        node.set_description(clean(description));
    }
    node.set_bounds(rect(bounds));
    if !children.is_empty() {
        node.set_children(children);
    }
    values(&mut node, role, semantics);
    if let Some(checked) = accessible.checked.or_else(|| {
        matches!(
            role,
            AkRole::CheckBox | AkRole::RadioButton | AkRole::Switch
        )
        .then_some(state.checked)
        .flatten()
    }) {
        node.set_toggled(Toggled::from(checked));
    }
    if let Some(selected) = accessible.selected {
        node.set_selected(selected);
    }
    if accessible.current == Some(true) {
        node.set_aria_current(AriaCurrent::True);
    }
    if let Some(expanded) = expanded(semantics, role, view.overlays) {
        node.set_expanded(expanded);
    }
    if role == AkRole::Dialog {
        node.set_modal();
    }
    if let Some(letter) = semantics.access_key.filter(|letter| *letter != '\0') {
        node.set_access_key(letter.to_string());
    }
    if enabled {
        actions(&mut node, semantics);
    } else {
        node.set_disabled();
    }
    node
}

/// Values: numeric for range controls, text for entries and selects.
fn values(node: &mut Node, role: AkRole, semantics: &Semantics) {
    let state = &semantics.state;
    let accessible = &semantics.accessible;
    match role {
        AkRole::Slider | AkRole::SpinButton | AkRole::ProgressIndicator => {
            if let Some(value) =
                number(accessible.value.as_ref()).or_else(|| number(state.value.as_ref()))
            {
                node.set_numeric_value(value);
            }
            if let Some(min) = accessible.min.or(state.from).filter(|min| min.is_finite()) {
                node.set_min_numeric_value(min);
            }
            if let Some(max) = accessible.max.or(state.to).filter(|max| max.is_finite()) {
                node.set_max_numeric_value(max);
            }
        }
        AkRole::TextInput => {
            if let Some(value) = non_empty(state.text.as_deref())
                .or_else(|| non_empty(state.display_text.as_deref()))
            {
                node.set_value(clean(value));
            }
            if let Some(placeholder) = non_empty(state.placeholder.as_deref()) {
                node.set_placeholder(clean(placeholder));
            }
        }
        AkRole::ComboBox => {
            if let Some(value) = non_empty(state.display_text.as_deref())
                .or_else(|| non_empty(state.label.as_deref()))
                .or_else(|| text(state.value.as_ref()))
            {
                node.set_value(clean(value));
            }
        }
        AkRole::Label => {}
        _ => {
            if let Some(value) = text(accessible.value.as_ref()) {
                node.set_value(clean(value));
            } else if let Some(value) = number(accessible.value.as_ref()) {
                node.set_numeric_value(value);
            }
        }
    }
}

/// A finite numeric value.
fn number(value: Option<&SemanticValue>) -> Option<f64> {
    match value {
        Some(SemanticValue::Number(number)) if number.is_finite() => Some(*number),
        _ => None,
    }
}

/// A non-empty text value.
fn text(value: Option<&SemanticValue>) -> Option<&str> {
    match value {
        Some(SemanticValue::Text(text)) if !text.is_empty() => Some(text.as_str()),
        _ => None,
    }
}

/// `expanded`: a select reports whether its popup is open; any other
/// control reports it only while it is the opener of an open popup.
fn expanded(semantics: &Semantics, role: AkRole, overlays: &OverlayStack) -> Option<bool> {
    let open = semantics.focus.as_ref().is_some_and(|focus| {
        overlays
            .shown()
            .any(|entry| entry.kind == OverlayKind::Popup && entry.opener.as_ref() == Some(focus))
    });
    if role == AkRole::ComboBox {
        Some(open)
    } else {
        open.then_some(true)
    }
}

/// The actions a node offers: only those the router can carry out, which
/// need the node's focus id (or, for a click, its mnemonic).
fn actions(node: &mut Node, semantics: &Semantics) {
    let actions = semantics.actions;
    let anchored = semantics.focus.is_some();
    if actions.press && (anchored || semantics.access_key.is_some()) {
        node.add_action(Action::Click);
    }
    if anchored && (actions.focus || semantics.role == Role::TextInput) {
        node.add_action(Action::Focus);
    }
    if anchored && actions.increment {
        node.add_action(Action::Increment);
    }
    if anchored && actions.decrement {
        node.add_action(Action::Decrement);
    }
    if anchored && actions.set_value {
        node.add_action(Action::SetValue);
    }
}

#[cfg(test)]
mod impl_tests;
