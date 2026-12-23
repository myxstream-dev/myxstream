//! `OmDialog` provides the host-managed
//! blocking modal, and the focus scope it reports for the app's trap.

use std::borrow::Cow;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::keyboard::key::Named;
use iced::widget::{Row, Space, column, container, row};
use iced::{Alignment, Element, Event, Length, Point, Rectangle, Size, Vector};

use super::OmDivider;
use super::control::{Decoration, KeyPress, Paint, Target, paint_decoration};
use super::popup::PopupDismiss;
use super::scrim::OmScrim;
use super::switch::rectangle;
use crate::focus::{FocusId, FocusScope};
use crate::semantics::{Node, Role, SemanticWidget, Semantics};
use crate::style::ScrimKind;
use crate::text::{OmSectionLabel, OmText, TextRole, Wrap};
use crate::theme::Skin;

/// The frame keeps this far inside its bounds scope on each axis
/// (`max(0, scope width - 16)`).
const SCOPE_MARGIN: f32 = 16.0;
/// A present header region is at least this tall.
const HEADER_MIN: f32 = 40.0;
/// A present footer region is at least this tall.
const FOOTER_MIN: f32 = 44.0;
/// The floor of the natural height.
const NATURAL_MIN: f32 = 80.0;
/// Standard product-dialog body inset.
pub const STANDARD_PADDING: f32 = 18.0;
const STANDARD_GAP: f32 = 10.0;
/// Horizontal separation between actions in every standard dialogue footer.
pub const DIALOG_ACTION_GAP: f32 = STANDARD_GAP;
const HEADER_STACK_GAP: f32 = 2.0;

/// Why a dialogue asks to close: a scrim click or Escape.
pub type DialogDismiss = PopupDismiss;

/// `boundsScope`: the window, or a rectangle of it (`controlBody`), in the
/// overlay host's layer coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum BoundsScope {
    #[default]
    Window,
    Area(Rectangle),
}

/// A blocking modal over a 55 % `bgDeeper` scrim.
///
/// - A scrim click asks for `Outside` dismissal when `dismiss_on_outside`;
///   the wheel is swallowed on scrim and frame.
/// - Escape asks for `Escape` dismissal when `dismiss_on_escape`, after the
///   content had the key; while a native file dialogue is open every key is
///   swallowed.
/// - Tab/Shift+Tab stay inside: the app's focus model traps them in the
///   [`focus_scope`] this dialogue reports.
/// - The frame is centred in its bounds scope, `min(width, scope − 16)`
///   wide, 2 px accent edge (`accent`), with optional header (≥ 40 px) and
///   footer (≥ 44 px) regions around the body.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the dialog's boolean states are independent"
)]
pub struct OmDialog<'a, Message> {
    body: Element<'a, Message>,
    header: Option<Element<'a, Message>>,
    footer: Option<Element<'a, Message>>,
    skin: &'a Skin,
    /// The dimming layer, drawn and reported over the bounds scope. It is
    /// not a tree child: it has no state, takes the scope's rectangle and
    /// publishes nothing (outside clicks are the dialogue's own).
    scrim: Element<'a, ()>,
    title: Cow<'a, str>,
    width: f32,
    height: f32,
    padding: f32,
    accent: bool,
    scope: BoundsScope,
    dismiss_on_outside: bool,
    dismiss_on_escape: bool,
    native_child: bool,
    object_name: Option<String>,
    component_type: &'static str,
    value: Option<String>,
    focus: Option<FocusId>,
    on_dismiss: Option<Box<dyn Fn(DialogDismiss) -> Message + 'a>>,
}

impl<Message> std::fmt::Debug for OmDialog<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmDialog")
            .field("title", &self.title)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

impl<'a, Message: 'a> OmDialog<'a, Message> {
    #[must_use]
    pub fn new(body: impl Into<Element<'a, Message>>, skin: &'a Skin) -> Self {
        Self {
            body: body.into(),
            header: None,
            footer: None,
            skin,
            scrim: OmScrim::new(skin)
                .kind(ScrimKind::Dialog)
                .object_name("omDialogScrim")
                .into(),
            title: Cow::Borrowed("Dialog"),
            width: 420.0,
            height: 0.0,
            padding: 0.0,
            accent: true,
            scope: BoundsScope::Window,
            dismiss_on_outside: true,
            dismiss_on_escape: true,
            native_child: false,
            object_name: None,
            component_type: "OmDialog",
            value: None,
            focus: None,
            on_dismiss: None,
        }
    }

    /// The shared product-dialog chrome: optional eyebrow, title and the
    /// Escape affordance above a divider, with an 18 px body inset.
    #[must_use]
    pub fn standard(
        body: impl Into<Element<'a, Message>>,
        eyebrow: Option<impl Into<Cow<'a, str>>>,
        title: impl Into<Cow<'a, str>>,
        skin: &'a Skin,
    ) -> Self {
        Self::standard_named(body, eyebrow, title, "standardDialogTitle", skin)
    }

    /// [`Self::standard`] with the product surface's retained title object
    /// name for layout and accessibility probes.
    #[must_use]
    pub fn standard_named(
        body: impl Into<Element<'a, Message>>,
        eyebrow: Option<impl Into<Cow<'a, str>>>,
        title: impl Into<Cow<'a, str>>,
        title_object: impl Into<String>,
        skin: &'a Skin,
    ) -> Self {
        Self::standard_named_with_wrap(body, eyebrow, title, title_object, false, skin)
    }

    /// [`Self::standard`] with a title constrained to the room left by the
    /// Escape affordance and wrapped on words.
    #[must_use]
    pub fn standard_wrapped(
        body: impl Into<Element<'a, Message>>,
        eyebrow: Option<impl Into<Cow<'a, str>>>,
        title: impl Into<Cow<'a, str>>,
        skin: &'a Skin,
    ) -> Self {
        Self::standard_named_with_wrap(body, eyebrow, title, "standardDialogTitle", true, skin)
    }

    fn standard_named_with_wrap(
        body: impl Into<Element<'a, Message>>,
        eyebrow: Option<impl Into<Cow<'a, str>>>,
        title: impl Into<Cow<'a, str>>,
        title_object: impl Into<String>,
        wrap_title: bool,
        skin: &'a Skin,
    ) -> Self {
        let title = title.into();
        let inset = skin.metrics().space(STANDARD_PADDING);
        let mut heading = column![].spacing(HEADER_STACK_GAP);
        if let Some(eyebrow) = eyebrow {
            heading = heading.push(
                OmSectionLabel::new(eyebrow.into(), skin).object_name("standardDialogEyebrow"),
            );
        }
        let title_line =
            // clone: the visible heading and dialogue accessible title share this text.
            OmText::new(title.clone(), skin)
                .role(TextRole::Title)
                .bold()
                .object_name(title_object);
        heading = heading.push(if wrap_title {
            title_line.width(Length::Fill).wrap(Wrap::Word)
        } else {
            title_line
        });
        let escape = || {
            OmText::new("Esc closes", skin)
                .role(TextRole::Caption)
                .object_name("standardDialogEscape")
        };
        let heading: Element<'a, Message> = if wrap_title {
            row![heading.width(Length::Fill), escape()]
                .spacing(STANDARD_GAP)
                .align_y(Alignment::Center)
                .into()
        } else {
            row![heading, Space::new().width(Length::Fill), escape()]
                .spacing(STANDARD_GAP)
                .align_y(Alignment::Center)
                .into()
        };
        let header = column![
            container(heading).padding(inset).width(Length::Fill),
            OmDivider::new(skin),
        ];
        let mut semantics = Semantics::new("QQuickItem", Role::Group);
        semantics.object_name = Some("standardDialogContent".to_owned());
        let body = SemanticWidget::new(semantics, body.into());
        Self::new(body, skin)
            .title(title)
            .header(header)
            .padding(inset)
    }

    /// A standard dialogue footer: divider, optional key hint on the left,
    /// and the caller's actions on the right, in order, [`DIALOG_ACTION_GAP`]
    /// apart (the chrome, not each caller, spaces them).
    #[must_use]
    pub fn standard_footer(
        caption: Option<impl Into<Cow<'a, str>>>,
        actions: impl IntoIterator<Item = Element<'a, Message>>,
        skin: &'a Skin,
    ) -> Element<'a, Message> {
        Self::standard_footer_named(caption, "standardDialogHint", actions, skin)
    }

    /// [`Self::standard_footer`] with a retained caption object name.
    #[must_use]
    pub fn standard_footer_named(
        caption: Option<impl Into<Cow<'a, str>>>,
        caption_object: impl Into<String>,
        actions: impl IntoIterator<Item = Element<'a, Message>>,
        skin: &'a Skin,
    ) -> Element<'a, Message> {
        let inset = skin.metrics().space(STANDARD_PADDING);
        let mut controls = row![].spacing(DIALOG_ACTION_GAP).align_y(Alignment::Center);
        if let Some(caption) = caption {
            controls = controls.push(
                OmText::new(caption.into(), skin)
                    .role(TextRole::Caption)
                    .wrap(Wrap::Word)
                    .width(Length::Fill)
                    .object_name(caption_object),
            );
        } else {
            controls = controls.push(Space::new().width(Length::Fill));
        }
        controls = controls.push(Self::actions(actions));
        column![
            OmDivider::new(skin),
            container(controls).padding(inset).width(Length::Fill),
        ]
        .into()
    }

    /// A standard footer whose leading control can be a destructive action
    /// rather than a caption. The trailing actions remain right-aligned and
    /// are spaced as [`Self::standard_footer`] spaces them.
    #[must_use]
    pub fn standard_footer_split(
        leading: Option<Element<'a, Message>>,
        actions: impl IntoIterator<Item = Element<'a, Message>>,
        skin: &'a Skin,
    ) -> Element<'a, Message> {
        let inset = skin.metrics().space(STANDARD_PADDING);
        let mut controls = row![].spacing(DIALOG_ACTION_GAP).align_y(Alignment::Center);
        if let Some(leading) = leading {
            controls = controls.push(leading);
        }
        controls = controls
            .push(Space::new().width(Length::Fill))
            .push(Self::actions(actions));
        column![
            OmDivider::new(skin),
            container(controls).padding(inset).width(Length::Fill),
        ]
        .into()
    }

    /// A standard footer's actions: one row, in order, [`DIALOG_ACTION_GAP`]
    /// apart.
    fn actions(actions: impl IntoIterator<Item = Element<'a, Message>>) -> Element<'a, Message> {
        Row::with_children(actions)
            .spacing(DIALOG_ACTION_GAP)
            .align_y(Alignment::Center)
            .into()
    }

    /// A standard footer whose leading slot is a status line the caller
    /// builds (for example a refusal or an error in its own colour role).
    /// The slot takes the width the actions leave whatever the status's own
    /// width (an empty `Space` when there is nothing to say), so the actions
    /// always stay right-aligned, spaced as
    /// [`Self::standard_footer`] spaces them.
    #[must_use]
    pub fn standard_footer_status(
        status: impl Into<Element<'a, Message>>,
        actions: impl IntoIterator<Item = Element<'a, Message>>,
        skin: &'a Skin,
    ) -> Element<'a, Message> {
        let inset = skin.metrics().space(STANDARD_PADDING);
        let status = container(status).width(Length::Fill);
        let controls = row![status, Self::actions(actions)]
            .spacing(DIALOG_ACTION_GAP)
            .align_y(Alignment::Center);
        column![
            OmDivider::new(skin),
            container(controls).padding(inset).width(Length::Fill),
        ]
        .into()
    }

    /// The component type the dialogue reports when a component derives from
    /// `OmDialog` (`XColourPicker`, `XKeyIconLibrary`), as the captured dumps do.
    #[must_use]
    pub fn component_type(mut self, component_type: &'static str) -> Self {
        self.component_type = component_type;
        self
    }

    /// A `value` property the deriving component reports
    /// (`XColourPicker.value`).
    #[must_use]
    pub fn value(mut self, value: impl Into<String>) -> Self {
        self.value = Some(value.into());
        self
    }

    /// The accessible name (`title`, "Dialog" by default).
    #[must_use]
    pub fn title(mut self, title: impl Into<Cow<'a, str>>) -> Self {
        self.title = title.into();
        self
    }

    #[must_use]
    pub fn header(mut self, header: impl Into<Element<'a, Message>>) -> Self {
        self.header = Some(header.into());
        self
    }

    #[must_use]
    pub fn footer(mut self, footer: impl Into<Element<'a, Message>>) -> Self {
        self.footer = Some(footer.into());
        self
    }

    /// `dialogWidth` (420 by default).
    #[must_use]
    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    /// `dialogHeight`; 0 uses the natural height.
    #[must_use]
    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    #[must_use]
    pub fn padding(mut self, padding: f32) -> Self {
        self.padding = padding;
        self
    }

    /// `accent`: 2 px accent edge (default) or 1 px `stateBorder`.
    #[must_use]
    pub fn accent(mut self, accent: bool) -> Self {
        self.accent = accent;
        self
    }

    #[must_use]
    pub fn scope(mut self, scope: BoundsScope) -> Self {
        self.scope = scope;
        self
    }

    #[must_use]
    pub fn dismiss_on_outside(mut self, dismiss: bool) -> Self {
        self.dismiss_on_outside = dismiss;
        self
    }

    #[must_use]
    pub fn dismiss_on_escape(mut self, dismiss: bool) -> Self {
        self.dismiss_on_escape = dismiss;
        self
    }

    /// The overlay host's `nativeChildActive`.
    #[must_use]
    pub fn native_child(mut self, active: bool) -> Self {
        self.native_child = active;
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }

    /// The frame's identity: focused when it has no Tab stop
    /// (`frame.forceActiveFocus()`).
    #[must_use]
    pub fn focus(mut self, id: FocusId) -> Self {
        self.focus = Some(id);
        self
    }

    #[must_use]
    pub fn on_dismiss(mut self, build: impl Fn(DialogDismiss) -> Message + 'a) -> Self {
        self.on_dismiss = Some(Box::new(build));
        self
    }
}

/// The Tab stops of a dialogue's semantic node, in tree order, trapped
/// (visible, enabled, `activeFocusOnTab`).
#[must_use]
pub fn focus_scope(dialog: &Node) -> FocusScope {
    fn walk(node: &Node, ids: &mut Vec<FocusId>) {
        for child in &node.children {
            if child.semantics.state.enabled {
                if child.semantics.actions.focus
                    && let Some(id) = &child.semantics.focus
                {
                    // clone: the scope owns the identifiers it cycles.
                    ids.push(id.clone());
                }
                walk(child, ids);
            }
        }
    }
    let mut ids = Vec::new();
    walk(dialog, &mut ids);
    FocusScope::new(ids, true)
}

/// Where focus goes when the dialogue opens or becomes top again:
/// `initial` when it is a visible,
/// enabled node of the dialogue, else the first Tab stop, else the frame.
#[must_use]
pub fn initial_focus(dialog: &Node, initial: Option<&FocusId>) -> Option<FocusId> {
    fn contains(node: &Node, id: &FocusId) -> bool {
        node.children.iter().any(|child| {
            child.semantics.state.enabled
                && (child.semantics.focus.as_ref() == Some(id) || contains(child, id))
        })
    }
    if let Some(initial) = initial
        && contains(dialog, initial)
    {
        // clone: the caller receives its own identifier.
        return Some(initial.clone());
    }
    let scope = focus_scope(dialog);
    scope
        .ids()
        .first()
        .cloned()
        // clone: the frame's identity is handed to the caller.
        .or_else(|| dialog.semantics.focus.clone())
}

#[derive(Debug, Default)]
struct DialogState {
    scrim_pressed: bool,
    /// Scrim and frame relative to the dialogue's layer, from the last layout.
    frame: Option<Geometry>,
}

/// The scrim and frame rectangles worked out at layout.
#[derive(Clone, Copy, Debug)]
struct Geometry {
    scrim: Rectangle,
    frame: Rectangle,
    header: f32,
    footer: f32,
}

impl Geometry {
    /// `omDialogBody`: the full region between header and footer; the
    /// dialogue's `padding` applies to the content inside it.
    fn body(&self) -> Rectangle {
        Rectangle {
            y: self.frame.y + self.header,
            height: (self.frame.height - self.header - self.footer).max(0.0),
            ..self.frame
        }
    }
}

impl<Message> OmDialog<'_, Message> {
    fn regions(&self) -> impl Iterator<Item = &Element<'_, Message>> {
        self.header
            .iter()
            .chain(std::iter::once(&self.body))
            .chain(self.footer.iter())
    }

    fn scrim(&self, bounds: Size) -> Rectangle {
        match self.scope {
            BoundsScope::Window => Rectangle::new(Point::ORIGIN, bounds),
            BoundsScope::Area(area) => area,
        }
    }
}

/// The frame from the last layout, in window coordinates.
fn frame(tree: &Tree, layout: Layout<'_>) -> Option<Geometry> {
    let origin = Vector::new(layout.bounds().x, layout.bounds().y);
    tree.state
        .downcast_ref::<DialogState>()
        .frame
        .map(|frame| Geometry {
            scrim: frame.scrim + origin,
            frame: frame.frame + origin,
            ..frame
        })
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for OmDialog<'_, Message> {
    fn tag(&self) -> iced::advanced::widget::tree::Tag {
        iced::advanced::widget::tree::Tag::of::<DialogState>()
    }

    fn state(&self) -> iced::advanced::widget::tree::State {
        iced::advanced::widget::tree::State::new(DialogState::default())
    }

    fn children(&self) -> Vec<Tree> {
        self.regions().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        let regions: Vec<&Element<'_, Message>> = self.regions().collect();
        tree.diff_children(&regions);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = limits.max();
        let scrim = self.scrim(size);
        let width = self.width.min((scrim.width - SCOPE_MARGIN).max(0.0));
        let inner = (width - self.padding * 2.0).max(0.0);
        let padding = self.padding;
        let has_header = self.header.is_some();
        let has_footer = self.footer.is_some();
        let mut children = tree.children.iter_mut();
        let measure = |element: &mut Element<'_, Message>, tree: Option<&mut Tree>, width: f32| {
            tree.map(|tree| {
                element.as_widget_mut().layout(
                    tree,
                    renderer,
                    &layout::Limits::new(Size::new(width, 0.0), Size::new(width, f32::INFINITY)),
                )
            })
        };
        // Natural sizes first (`childrenRect.height`, `implicitHeight`).
        let header_node = match self.header.as_mut() {
            Some(header) => measure(header, children.next(), width),
            None => None,
        };
        let body_tree = children.next();
        let natural_body = body_tree.map(|tree| {
            self.body
                .as_widget_mut()
                .layout(
                    tree,
                    renderer,
                    &layout::Limits::new(Size::new(inner, 0.0), Size::new(inner, f32::INFINITY)),
                )
                .size()
                .height
        });
        let natural_body = natural_body
            .filter(|height| height.is_finite())
            .unwrap_or(0.0);
        let footer_node = match self.footer.as_mut() {
            Some(footer) => measure(footer, children.next(), width),
            None => None,
        };
        let header_height = header_node
            .as_ref()
            .map_or(0.0, |node| node.size().height.max(HEADER_MIN));
        let footer_height = footer_node
            .as_ref()
            .map_or(0.0, |node| node.size().height.max(FOOTER_MIN));
        // `naturalHeight = max(80, header + footer + padding × 2 + body)`.
        let natural =
            (header_height + footer_height + padding * 2.0 + natural_body).max(NATURAL_MIN);
        let height = (if self.height > 0.0 {
            self.height
        } else {
            natural
        })
        .min((scrim.height - SCOPE_MARGIN).max(0.0));
        let x = (scrim.x + (scrim.width - width) / 2.0).round();
        let y = (scrim.y + (scrim.height - height) / 2.0).round();
        let body_height = (height - header_height - footer_height - padding * 2.0).max(0.0);
        let mut nodes = Vec::new();
        let mut children = tree.children.iter_mut();
        if has_header && let (Some(header), Some(child)) = (self.header.as_mut(), children.next()) {
            let region = Size::new(width, header_height);
            nodes.push(
                header
                    .as_widget_mut()
                    .layout(child, renderer, &layout::Limits::new(region, region))
                    .move_to(Point::new(x, y)),
            );
        }
        if let Some(child) = children.next() {
            let region = Size::new(inner, body_height);
            nodes.push(
                self.body
                    .as_widget_mut()
                    .layout(child, renderer, &layout::Limits::new(region, region))
                    .move_to(Point::new(x + padding, y + header_height + padding)),
            );
        }
        if has_footer && let (Some(footer), Some(child)) = (self.footer.as_mut(), children.next()) {
            let region = Size::new(width, footer_height);
            nodes.push(
                footer
                    .as_widget_mut()
                    .layout(child, renderer, &layout::Limits::new(region, region))
                    .move_to(Point::new(x, y + height - footer_height)),
            );
        }
        tree.state.downcast_mut::<DialogState>().frame = Some(Geometry {
            scrim,
            frame: Rectangle {
                x,
                y,
                width,
                height,
            },
            header: header_height,
            footer: footer_height,
        });
        layout::Node::with_children(size, nodes)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let Some(frame) = frame(tree, layout) else {
            return;
        };
        let style = self.skin.style().dialog(self.skin, self.accent);
        let mut semantics = Semantics::new(self.component_type, Role::Dialog);
        semantics.object_name.clone_from(&self.object_name);
        semantics.state.value = self
            .value
            .as_ref()
            // clone: the reported node owns its value text.
            .map(|value| crate::semantics::SemanticValue::Text(value.clone()));
        semantics.name = Some(self.title.to_string());
        semantics.state.title = Some(self.title.to_string());
        semantics.focus.clone_from(&self.focus);
        let mut names = Vec::new();
        if self.header.is_some() {
            names.push("omDialogHeader");
        }
        names.push("omDialogBody");
        if self.footer.is_some() {
            names.push("omDialogFooter");
        }
        // `anchors.fill: parent`: the dialogue item spans its layer; scrim and
        // frame are its two rectangles, the regions the frame's children.
        operation.custom(None, layout.bounds(), &mut semantics);
        let scrim = &mut self.scrim;
        operation.traverse(&mut |operation| {
            let node = scrim_node(frame.scrim);
            let mut scrim_tree = Tree::new(&*scrim);
            scrim
                .as_widget_mut()
                .operate(&mut scrim_tree, Layout::new(&node), renderer, operation);
            let mut frame_node = rectangle(style.frame_fill);
            frame_node.state.radius = Some(f64::from(style.radius.top_left));
            frame_node.object_name = Some("omDialogFrame".to_owned());
            frame_node.state.clip = true;
            operation.custom(None, frame.frame, &mut frame_node);
            operation.traverse(&mut |operation| {
                let elements = self
                    .header
                    .iter_mut()
                    .chain(std::iter::once(&mut self.body))
                    .chain(self.footer.iter_mut());
                for (((name, element), child), region) in names
                    .iter()
                    .zip(elements)
                    .zip(tree.children.iter_mut())
                    .zip(layout.children())
                {
                    let mut item = Semantics::new("Item", Role::Group);
                    item.object_name = Some((*name).to_owned());
                    item.state.clip = true;
                    let bounds = if *name == "omDialogBody" {
                        frame.body()
                    } else {
                        region.bounds()
                    };
                    operation.custom(None, bounds, &mut item);
                    operation.traverse(&mut |operation| {
                        element
                            .as_widget_mut()
                            .operate(child, region, renderer, operation);
                    });
                }
            });
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let Some(frame) = frame(tree, layout) else {
            return;
        };
        if matches!(event, Event::Keyboard(_)) && self.native_child {
            // `overlayHost.nativeChildActive`: every key is swallowed.
            shell.capture_event();
            return;
        }
        let header = self.header.as_mut();
        let footer = self.footer.as_mut();
        let elements = header
            .into_iter()
            .chain(std::iter::once(&mut self.body))
            .chain(footer);
        for ((element, child), region) in elements
            .zip(tree.children.iter_mut())
            .zip(layout.children())
        {
            element.as_widget_mut().update(
                child, event, region, cursor, renderer, clipboard, shell, viewport,
            );
        }
        if shell.is_event_captured() {
            return;
        }
        let state = tree.state.downcast_mut::<DialogState>();
        let publish = |shell: &mut Shell<'_, Message>, reason| {
            if let Some(build) = &self.on_dismiss {
                shell.publish(build(reason));
            }
        };
        match event {
            Event::Keyboard(_) => {
                if self.dismiss_on_escape
                    && KeyPress::from_event(event)
                        .is_some_and(|press| press.named() == Some(Named::Escape))
                {
                    publish(shell, DialogDismiss::Escape);
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(_)) => {
                if cursor.is_over(frame.frame) {
                    shell.capture_event();
                } else if cursor.is_over(frame.scrim) {
                    state.scrim_pressed = true;
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(_)) if state.scrim_pressed => {
                state.scrim_pressed = false;
                shell.capture_event();
                if self.dismiss_on_outside
                    && cursor.is_over(frame.scrim)
                    && !cursor.is_over(frame.frame)
                {
                    publish(shell, DialogDismiss::Outside);
                }
            }
            Event::Mouse(mouse::Event::WheelScrolled { .. })
                if cursor.is_over(frame.scrim) || cursor.is_over(frame.frame) =>
            {
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let Some(frame) = frame(tree, layout) else {
            return;
        };
        let look = self.skin.style().dialog(self.skin, self.accent);
        let node = scrim_node(frame.scrim);
        self.scrim.as_widget().draw(
            &Tree::new(&self.scrim),
            renderer,
            theme,
            style,
            Layout::new(&node),
            cursor,
            &frame.scrim,
        );
        let mut fill =
            Decoration::fill(Target::Whole, Paint::Fixed(look.frame_fill)).corners(look.radius);
        if let Some(shadow) = look.shadow {
            fill = fill.shadow(shadow);
        }
        paint_decoration(renderer, frame.frame, &fill, Some(look.frame_fill), 1.0);
        renderer::Renderer::with_layer(renderer, frame.frame, |renderer| {
            for ((element, child), region) in
                self.regions().zip(&tree.children).zip(layout.children())
            {
                element.as_widget().draw(
                    child,
                    renderer,
                    theme,
                    style,
                    region,
                    cursor,
                    &frame.frame,
                );
            }
        });
        // The edge is drawn over the content.
        let edge = Decoration::empty(Target::Whole)
            .border(look.edge.width, look.edge.color)
            .corners(look.radius);
        paint_decoration(renderer, frame.frame, &edge, None, 1.0);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let inner = self
            .regions()
            .zip(&tree.children)
            .zip(layout.children())
            .map(|((element, child), region)| {
                element
                    .as_widget()
                    .mouse_interaction(child, region, cursor, viewport, renderer)
            })
            .max()
            .unwrap_or(mouse::Interaction::None);
        if inner == mouse::Interaction::None
            && frame(tree, layout)
                .is_some_and(|frame| cursor.is_over(frame.scrim) || cursor.is_over(frame.frame))
        {
            mouse::Interaction::Idle
        } else {
            inner
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        let elements = self
            .header
            .iter_mut()
            .chain(std::iter::once(&mut self.body))
            .chain(self.footer.iter_mut());
        let overlays: Vec<_> = elements
            .zip(tree.children.iter_mut())
            .zip(layout.children())
            .filter_map(|((element, child), region)| {
                element
                    .as_widget_mut()
                    .overlay(child, region, renderer, viewport, translation)
            })
            .collect();
        (!overlays.is_empty()).then(|| overlay::Group::with_children(overlays).overlay())
    }
}

/// The scrim's leaf layout: the bounds scope, in window coordinates.
fn scrim_node(scope: Rectangle) -> layout::Node {
    layout::Node::new(scope.size()).move_to(scope.position())
}

impl<'a, Message: 'a> From<OmDialog<'a, Message>> for Element<'a, Message> {
    fn from(dialog: OmDialog<'a, Message>) -> Self {
        Self::new(dialog)
    }
}

#[cfg(test)]
mod tests;
