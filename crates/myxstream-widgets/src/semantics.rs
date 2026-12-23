//! The single semantic tree consumed by instrumentation, tests and accessibility.
//!
//! Every custom widget reports a [`Semantics`] value from `Widget::operate`.
//! [`SemanticsOp`] rebuilds the nesting from the `custom` and
//! `traverse` calls and maps boxes to window space through the scrollable
//! translations iced reports. [`dump_json`] serialises the tree in the
//! instrumentation dump schema, which is the schema
//! authority.
//!
//! `dump` serialises the semantic tree and supplies the test inventory.
//! `tests` covers tree traversal and dump encoding.

mod dump;

#[cfg(any(test, feature = "test-support"))]
pub use dump::inventory;
pub use dump::{dump_json, node_json};

use std::any::Any;
use std::collections::BTreeMap;
use std::fmt;

use iced::advanced::layout::{self, Layout};
use iced::advanced::overlay;
use iced::advanced::renderer;
use iced::advanced::widget::{self, Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell, mouse};
use iced::{Element, Event, Length, Rectangle, Size, Vector};
use serde::Serialize;

use crate::drag::DropTargetId;
use crate::focus::FocusId;

/// Accessibility role attached to one semantic node.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Role {
    Window,
    Group,
    Text,
    Button,
    CheckBox,
    RadioButton,
    Switch,
    Slider,
    TextInput,
    ComboBox,
    List,
    ListItem,
    Dialog,
    Image,
    ScrollView,
    Tab,
    TabList,
    ProgressBar,
    /// `Accessible.SpinBox` (`OmNumberField`).
    SpinButton,
    /// `Accessible.MenuItem` (`OmMenuItem`).
    MenuItem,
    /// A menu list (`OmMenu`).
    Menu,
    /// A tooltip popup.
    ToolTip,
    #[default]
    Generic,
}

/// Actions exposed to assistive technology for one semantic node.
#[expect(
    clippy::struct_excessive_bools,
    reason = "assistive-technology actions are independent flags"
)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Actions {
    pub press: bool,
    pub focus: bool,
    pub increment: bool,
    pub decrement: bool,
    pub set_value: bool,
    /// `Accessible.onPreviousPageAction` (the page carousel): AT can page
    /// back.
    pub previous_page: bool,
    /// `Accessible.onNextPageAction`.
    pub next_page: bool,
}

/// The `font` object of the dump: `{family, pixelSize, pointSize, weight, bold}`.
///
/// The dump reports `pointSize` as `-1.0` whenever a pixel size is set, which
/// is how every `OmText` sizes itself.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FontInfo {
    pub family: String,
    pub pixel_size: i32,
    pub point_size: f64,
    pub weight: i32,
    pub bold: bool,
}

impl FontInfo {
    /// A pixel-sized font as the dump reports it; `bold` follows `QFont::bold()`,
    /// which is true for any weight above Medium (500).
    #[must_use]
    pub fn pixel_sized(family: impl Into<String>, pixel_size: i32, weight: i32) -> Self {
        Self {
            family: family.into(),
            pixel_size,
            point_size: -1.0,
            weight,
            bold: weight > 500,
        }
    }
}

/// An RGBA value serialised in the dump's lowercase `HexArgb` form (`#aarrggbb`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SemanticColor {
    pub alpha: u8,
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl SemanticColor {
    /// Quantises a renderer colour to the 8-bit channels the dump stores.
    #[must_use]
    pub fn from_iced(color: iced::Color) -> Self {
        let [red, green, blue, alpha] = color.into_rgba8();
        Self {
            alpha,
            red,
            green,
            blue,
        }
    }

    /// `QColor::name(QColor::HexArgb)`.
    #[must_use]
    pub fn hex_argb(self) -> String {
        format!(
            "#{:02x}{:02x}{:02x}{:02x}",
            self.alpha, self.red, self.green, self.blue
        )
    }
}

/// The `value` property: numeric on sliders and number fields, a string on
/// selects, tabs and menu items (observed across the captured layout dumps).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum SemanticValue {
    Number(f64),
    Text(String),
}

/// Observable state shared by instrumentation and accessibility.
///
/// `None` means the node type has no such property, so the dump omits it,
/// exactly as the dump omits properties the item lacks.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the instrumentation schema defines independent state flags"
)]
#[derive(Clone, Debug, PartialEq)]
pub struct SemanticState {
    pub text: Option<String>,
    pub title: Option<String>,
    pub placeholder: Option<String>,
    pub label: Option<String>,
    pub display_text: Option<String>,
    pub color: Option<SemanticColor>,
    pub source: Option<String>,
    pub font: Option<FontInfo>,
    pub value: Option<SemanticValue>,
    pub from: Option<f64>,
    pub to: Option<f64>,
    pub checked: Option<bool>,
    pub down: Option<bool>,
    pub highlighted: Option<bool>,
    pub current_index: Option<i64>,
    pub count: Option<i64>,
    pub radius: Option<f64>,
    /// A preview menu's row: whether its rendered preview has arrived
    /// dumped as `preview: present | none`.
    pub preview: Option<bool>,
    pub enabled: bool,
    pub active_focus: bool,
    pub clip: bool,
    pub opacity: f64,
    pub z: f64,
    pub visible: bool,
}

impl Default for SemanticState {
    fn default() -> Self {
        Self {
            text: None,
            title: None,
            placeholder: None,
            label: None,
            display_text: None,
            color: None,
            source: None,
            font: None,
            value: None,
            from: None,
            to: None,
            checked: None,
            down: None,
            highlighted: None,
            current_index: None,
            count: None,
            radius: None,
            preview: None,
            enabled: true,
            active_focus: false,
            clip: false,
            opacity: 1.0,
            z: 0.0,
            visible: true,
        }
    }
}

/// State exposed to assistive technology only.
///
/// The layout dump carries a property only where the captured item has it;
/// custom items such as `XFaderRow` expose their value as `level`, which
/// the dump never lists. Values that accessibility needs but the dump lacks
/// live here, are never serialised by [`node_json`], and so leave `ui-diff`
/// comparisons unchanged. They are mapped into the AccessKit tree.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccessibleState {
    /// An AT-only disabled state for controls whose reported `enabled` property
    /// remains true while their action is unavailable.
    pub disabled: Option<bool>,
    /// A slider, meter or progress value.
    pub value: Option<SemanticValue>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// A toggle's state (a mute square, a radio swatch).
    pub checked: Option<bool>,
    /// A selected list item or cell.
    pub selected: Option<bool>,
    /// The item under a keyboard cursor that is not input focus (the matrix
    /// cursor).
    pub current: Option<bool>,
    /// The current item of a list or group.
    pub current_index: Option<i64>,
    pub count: Option<i64>,
    /// Decorative: hidden from assistive technology while the layout dump
    /// keeps it (a menu row's preview raster).
    pub hidden: bool,
}

/// Semantic metadata carried by every custom widget.
#[derive(Clone, Debug, PartialEq)]
pub struct Semantics {
    /// Canonical component name (`OmButton`, `OmText`, `Item`…).
    pub component_type: &'static str,
    pub object_name: Option<String>,
    pub role: Role,
    pub name: Option<String>,
    pub description: Option<String>,
    pub state: SemanticState,
    pub actions: Actions,
    pub focus: Option<FocusId>,
    pub drop_target: Option<DropTargetId>,
    /// Accessibility-only state; never in the layout dump.
    pub accessible: AccessibleState,
    /// The Alt+letter mnemonic a control answers to (`OmButton.mnemonic`,
    /// `OmTabs` with `mnemonicLabels`), lower-cased; AccessKit's access key.
    pub access_key: Option<char>,
}

impl Semantics {
    #[must_use]
    pub fn new(component_type: &'static str, role: Role) -> Self {
        Self {
            component_type,
            object_name: None,
            role,
            name: None,
            description: None,
            state: SemanticState::default(),
            actions: Actions::default(),
            focus: None,
            drop_target: None,
            accessible: AccessibleState::default(),
            access_key: None,
        }
    }
}

/// Window-logical bounds, rounded to 2 dp as the dump does.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// One node in the semantic tree.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub semantics: Semantics,
    pub bounds: Bounds,
    pub children: Vec<Node>,
}

/// Result of one semantic traversal.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SemanticTree {
    pub roots: Vec<Node>,
}

impl SemanticTree {
    /// Debug invariant for the application focus model: one `FocusId` may
    /// identify only one semantic node. The failure names both stable tree
    /// paths so a duplicated builder id can be located immediately.
    ///
    /// # Panics
    ///
    /// In debug or `test-support` builds, when two nodes share a `FocusId`.
    pub fn debug_assert_unique_focus_ids(&self) {
        if !cfg!(any(debug_assertions, feature = "test-support")) {
            return;
        }
        let mut seen = BTreeMap::<&FocusId, String>::new();
        let mut duplicate = None;
        for (index, root) in self.roots.iter().enumerate() {
            find_duplicate_focus(root, &format!("/root[{index}]"), &mut seen, &mut duplicate);
        }
        assert!(
            duplicate.is_none(),
            "duplicate FocusId: {}",
            duplicate.map_or_else(String::new, |(id, first, second)| {
                format!("{} at {first} and {second}", id.0)
            })
        );
    }
}

fn find_duplicate_focus<'a>(
    node: &'a Node,
    path: &str,
    seen: &mut BTreeMap<&'a FocusId, String>,
    duplicate: &mut Option<(&'a FocusId, String, String)>,
) {
    if duplicate.is_some() {
        return;
    }
    let label = node
        .semantics
        .object_name
        .as_deref()
        .unwrap_or(node.semantics.component_type);
    let path = format!("{path}/{label}");
    if let Some(id) = node.semantics.focus.as_ref()
        // clone: the map owns the first occurrence while this traversal keeps its path.
        && let Some(first) = seen.insert(id, path.clone())
    {
        *duplicate = Some((id, first, path));
        return;
    }
    for (index, child) in node.children.iter().enumerate() {
        find_duplicate_focus(child, &format!("{path}/child[{index}]"), seen, duplicate);
    }
}

/// Window fields surrounding the tree in a dump.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowInfo {
    pub boot_ns: u64,
    pub title: String,
    /// `QWindow::width()`/`height()` are integers.
    pub width: u32,
    pub height: u32,
    pub device_pixel_ratio: f64,
    pub color: SemanticColor,
}

#[derive(Debug)]
enum Pending {
    Node(Box<Node>),
    Omitted,
}

/// Custom iced operation which reconstructs semantic nesting and scroll offsets.
///
/// **Widget contract.** A semantic *container* reports `custom` and then
/// calls `traverse` for its children ([`SemanticWidget`] does). A semantic
/// *leaf* calls only `custom`. The reported node stays pending until the next
/// callback: a `traverse` opens it as the parent of what follows; any other
/// callback (`custom`, `container`, `scrollable`, `focusable`, `text_input`,
/// `text`), the end of the enclosing traversal, or [`SemanticsOp::finish`]
/// first closes it as a childless leaf, or drops it if it was hidden.
///
/// Every iced 0.14 *widget* container calls `container` or `scrollable`
/// before its own `traverse`, so inside a widget tree a pending leaf is never
/// mistaken for a container. iced's overlay group does not: `Group::operate`
/// traverses without calling `container`
/// (`iced_core-0.14.0/src/overlay/group.rs:123-136`). A leaf still pending
/// when an overlay group starts (the window root itself, or a previous
/// overlay's top-level node) would therefore be adopted as the parent of
/// that overlay's content. Hence two rules for screens: the window root
/// and the content of every overlay must each start with a
/// [`SemanticWidget`] container, never a bare leaf; a container's traversal
/// closes every leaf inside it before the next overlay begins.
///
/// iced calls `scrollable` immediately before the scrollable traverses its
/// content (`iced_widget-0.14.2/src/scrollable.rs:554-566`). The translation
/// is therefore held as pending and applied only inside that next traversal,
/// so it never leaks to the scrollable's later siblings.
///
/// Overlays (`UserInterface::operate` runs them after the root,
/// `iced_runtime-0.14.0/src/user_interface.rs:539-577`) arrive as further
/// roots; [`dump_json`] places them under a `QQuickOverlay`, as the captured dumps do.
#[derive(Debug, Default)]
pub struct SemanticsOp {
    roots: Vec<Node>,
    path: Vec<usize>,
    pending: Option<Pending>,
    pending_scroll: Option<Vector>,
    translation: Vector,
}

impl SemanticsOp {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn finish(mut self) -> SemanticTree {
        self.flush();
        SemanticTree { roots: self.roots }
    }

    /// Closes a pending node as a leaf of the current node, or drops it if
    /// it was hidden.
    fn flush(&mut self) {
        if let Some(Pending::Node(mut node)) = self.pending.take() {
            if self
                .current_mut()
                .is_some_and(|parent| !parent.semantics.state.enabled)
            {
                node.semantics.state.enabled = false;
            }
            if let Some(parent) = self.current_mut() {
                parent.children.push(*node);
            } else {
                self.roots.push(*node);
            }
        }
    }

    fn current_mut(&mut self) -> Option<&mut Node> {
        let (first, rest) = self.path.split_first()?;
        let mut node = self.roots.get_mut(*first)?;
        for index in rest {
            node = node.children.get_mut(*index)?;
        }
        Some(node)
    }

    fn push(&mut self, mut node: Node) {
        if self
            .current_mut()
            .is_some_and(|parent| !parent.semantics.state.enabled)
        {
            node.semantics.state.enabled = false;
        }
        let index = if let Some(parent) = self.current_mut() {
            parent.children.push(node);
            parent.children.len().saturating_sub(1)
        } else {
            self.roots.push(node);
            self.roots.len().saturating_sub(1)
        };
        self.path.push(index);
    }

    fn window_bounds(&self, bounds: Rectangle) -> Bounds {
        Bounds {
            x: round2(f64::from(bounds.x + self.translation.x)),
            y: round2(f64::from(bounds.y + self.translation.y)),
            w: round2(f64::from(bounds.width)),
            h: round2(f64::from(bounds.height)),
        }
    }
}

impl Operation for SemanticsOp {
    fn container(&mut self, _id: Option<&widget::Id>, _bounds: Rectangle) {
        self.flush();
    }

    fn focusable(
        &mut self,
        _id: Option<&widget::Id>,
        _bounds: Rectangle,
        _state: &mut dyn widget::operation::Focusable,
    ) {
        self.flush();
    }

    fn text_input(
        &mut self,
        _id: Option<&widget::Id>,
        _bounds: Rectangle,
        _state: &mut dyn widget::operation::TextInput,
    ) {
        self.flush();
    }

    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        let pending = self.pending.take();
        if matches!(pending, Some(Pending::Omitted)) {
            // An invisible or transparent node hides its whole subtree.
            self.pending_scroll = None;
            return;
        }
        let saved = self.translation;
        if let Some(scroll) = self.pending_scroll.take() {
            self.translation -= scroll;
        }
        let pushed = if let Some(Pending::Node(node)) = pending {
            self.push(*node);
            true
        } else {
            false
        };
        operate(self);
        // A leaf reported last inside this traversal belongs to it.
        self.flush();
        if pushed {
            let _ = self.path.pop();
        }
        self.translation = saved;
    }

    fn scrollable(
        &mut self,
        _id: Option<&widget::Id>,
        bounds: Rectangle,
        _content_bounds: Rectangle,
        translation: Vector,
        _state: &mut dyn widget::operation::Scrollable,
    ) {
        self.flush();
        // A semantic node that is exactly the scrollable's box is the
        // scrollable itself (OmScrollView, Flickable): it clips.
        let viewport = self.window_bounds(bounds);
        if let Some(node) = self.current_mut()
            && node.bounds == viewport
        {
            node.semantics.state.clip = true;
        }
        self.pending_scroll = Some(translation);
    }

    fn text(&mut self, _id: Option<&widget::Id>, _bounds: Rectangle, text: &str) {
        self.flush();
        // A text node wrapped around a plain iced `text` takes that text, as
        // the S3 spike's nested `OmText` does. Other nodes keep what their
        // widget reported: an `Item` has no `text` property.
        if let Some(node) = self.current_mut()
            && node.semantics.role == Role::Text
            && node.semantics.state.text.is_none()
        {
            node.semantics.state.text = Some(text.to_owned());
        }
    }

    fn custom(&mut self, _id: Option<&widget::Id>, bounds: Rectangle, state: &mut dyn Any) {
        self.flush();
        let Some(semantics) = state.downcast_ref::<Semantics>() else {
            return;
        };
        // Invisible or zero-opacity items and their subtrees are omitted.
        if !semantics.state.visible || semantics.state.opacity == 0.0 {
            self.pending = Some(Pending::Omitted);
            return;
        }
        // clone: the operation owns a snapshot independent of the widget tree.
        let semantics = semantics.clone();
        let bounds = self.window_bounds(bounds);
        self.pending = Some(Pending::Node(Box::new(Node {
            semantics,
            bounds,
            children: Vec::new(),
        })));
    }
}

/// Rounds to `digits` decimals as the dump format requires: correctly rounded
/// decimal of the binary value, ties to even. Rust's fixed-precision
/// formatting rounds the same way.
pub(crate) fn round_dump_decimal(value: f64, digits: usize) -> f64 {
    format!("{value:.digits$}").parse().unwrap_or(value)
}

fn round2(value: f64) -> f64 {
    round_dump_decimal(value, 2)
}

/// A transparent wrapper which attaches [`Semantics`] to any iced element.
pub struct SemanticWidget<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer> {
    semantics: Semantics,
    content: Element<'a, Message, Theme, Renderer>,
}

impl<Message, Theme, Renderer> fmt::Debug for SemanticWidget<'_, Message, Theme, Renderer> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SemanticWidget")
            .field("semantics", &self.semantics)
            .field("content", &"Element(..)")
            .finish()
    }
}

impl<'a, Message, Theme, Renderer> SemanticWidget<'a, Message, Theme, Renderer> {
    #[must_use]
    pub fn new(
        semantics: Semantics,
        content: impl Into<Element<'a, Message, Theme, Renderer>>,
    ) -> Self {
        Self {
            semantics,
            content: content.into(),
        }
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for SemanticWidget<'_, Message, Theme, Renderer>
where
    Renderer: iced::advanced::Renderer,
{
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let Some(child) = tree.children.first_mut() else {
            return layout::Node::new(Size::ZERO);
        };
        self.content.as_widget_mut().layout(child, renderer, limits)
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(self.content.as_widget())]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.custom(None, layout.bounds(), &mut self.semantics);
        operation.traverse(&mut |operation| {
            if let Some(child) = tree.children.first_mut() {
                self.content
                    .as_widget_mut()
                    .operate(child, layout, renderer, operation);
            }
        });
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if let Some(child) = tree.children.first() {
            self.content
                .as_widget()
                .draw(child, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if let Some(child) = tree.children.first_mut() {
            self.content.as_widget_mut().update(
                child, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        tree.children
            .first()
            .map_or(mouse::Interaction::None, |child| {
                self.content
                    .as_widget()
                    .mouse_interaction(child, layout, cursor, viewport, renderer)
            })
    }

    fn overlay<'a>(
        &'a mut self,
        tree: &'a mut Tree,
        layout: Layout<'a>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'a, Message, Theme, Renderer>> {
        let child = tree.children.first_mut()?;
        self.content
            .as_widget_mut()
            .overlay(child, layout, renderer, viewport, translation)
    }
}

impl<'a, Message, Theme, Renderer> From<SemanticWidget<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a,
    Theme: 'a,
    Renderer: iced::advanced::Renderer + 'a,
{
    fn from(widget: SemanticWidget<'a, Message, Theme, Renderer>) -> Self {
        Self::new(widget)
    }
}

#[cfg(test)]
mod tests;
