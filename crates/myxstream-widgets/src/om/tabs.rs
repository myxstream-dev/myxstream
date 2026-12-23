//! `OmTabs`.

use std::borrow::Cow;

use iced::keyboard::key::Named;
use iced::widget::{Row, container, row};
use iced::{Alignment, Element};

use super::control::{Click, Control, Decoration, KeyOutcome, Paint, Target};
use super::style_controls::{TabsState, TabsStyle};
use crate::focus::FocusId;
use crate::semantics::{Role, SemanticColor, SemanticValue, Semantics};
use crate::style::Edges;
use crate::text::OmText;
use crate::theme::Skin;

/// Between a strip's id and a tab's value in the tab's focus id.
const TAB_SEPARATOR: &str = ".tab.";

/// Horizontal chrome added by a tab strip around measured label and
/// ordinal text.
#[must_use]
pub fn tab_strip_chrome_width(
    skin: &Skin,
    variant: TabsVariant,
    numbered: bool,
    count: usize,
) -> f32 {
    let style = skin.style().tabs(
        skin,
        TabsState {
            variant,
            ..TabsState::default()
        },
    );
    (0..count).fold(0.0, |width, index| {
        width
            + style.cell_padding.left
            + style.cell_padding.right
            + if numbered { style.ordinal_gap } else { 0.0 }
            + if index == 0 { 0.0 } else { style.gap }
    })
}

/// The strip's `variant`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TabsVariant {
    /// One bordered strip, tabs divided by 1 px rules.
    #[default]
    Joined,
    /// No border, 6 px gaps, selection shown by heading colour.
    Strip,
    /// Separate 1 px boxes, 8 px gaps, selection filled and bold.
    Segmented,
}

/// One entry of `items`: `{value, label, mnemonic?}`, and whether it can
/// be chosen.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TabItem<'a> {
    pub value: Cow<'a, str>,
    pub label: Cow<'a, str>,
    pub mnemonic: Option<Cow<'a, str>>,
    /// A tab that cannot be chosen now: drawn in the
    /// skin's disabled look, inert to pointer, keyboard and assistive
    /// technology, and reported disabled.
    pub disabled: bool,
}

impl<'a> TabItem<'a> {
    #[must_use]
    pub fn new(value: impl Into<Cow<'a, str>>, label: impl Into<Cow<'a, str>>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            mnemonic: None,
            disabled: false,
        }
    }

    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    #[must_use]
    pub fn mnemonic(mut self, letter: impl Into<Cow<'a, str>>) -> Self {
        self.mnemonic = Some(letter.into());
        self
    }

    /// `modelData.mnemonic || modelData.label.charAt(0)`.
    fn letter(&self) -> String {
        self.mnemonic
            .as_deref()
            .filter(|letter| !letter.is_empty())
            .map_or_else(
                || {
                    self.label
                        .chars()
                        .next()
                        .map(String::from)
                        .unwrap_or_default()
                },
                str::to_owned,
            )
    }
}

/// One Tab stop over a row of tabs; the owner decides what is current.
///
/// - Clicking a tab emits `activated(value)`.
/// - Focused: Alt+←/→ activates the neighbour, clamped at the ends (the end
///   tab re-emits itself); plain ←/→ only with `handoff_arrows`, emitting
///   `plain_arrow(±1)`; otherwise plain arrows pass on.
/// - `mnemonic_labels`: each label underlines its letter and each tab node
///   reports it as `access_key`; the app routes Alt+letter to that tab's
///   `activated(value)` (see [`super`]).
/// - The current tab takes the selected fill and heading ink, a hovered one
///   the hover fill (120 ms); the strip borders accent while showing focus
///   (`focused && ring_visible`). Every
///   tab reports whether it is the current one to assistive technology
///   (`accessible.selected`).
/// - With a strip [`focus`](OmTabs::focus) id, every tab carries its own
///   [`tab_focus_id`](OmTabs::tab_focus_id) with the press action but not
///   the focus action: assistive technology can activate it (the app routes
///   `KeyRoute::Activate(id)` to the owner, who answers with the tab's
///   `activated(value)`), while the strip stays the one Tab stop.
/// - A [`disabled`](TabItem::disabled) tab takes the skin's disabled look
///   (unless it is the current one), publishes nothing when clicked, has no
///   press action, focus id or access key, reports `enabled: false` and
///   the accessible disabled state, and Alt+←/→ steps over it.
/// - The look (frame, fills, edges, divider rules, insets, ink, weight) is
///   the skin's [`ControlStyle::tabs`](crate::style::ControlStyle::tabs);
///   this file holds no look literal.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the tabs' boolean states are independent"
)]
pub struct OmTabs<'a, Message> {
    items: Vec<TabItem<'a>>,
    value: Cow<'a, str>,
    skin: &'a Skin,
    variant: TabsVariant,
    numbered: bool,
    app: bool,
    compact: bool,
    handoff_arrows: bool,
    alt_arrows: bool,
    mnemonic_labels: bool,
    object_name: Option<String>,
    focus: Option<FocusId>,
    focused: bool,
    focus_value: Option<Cow<'a, str>>,
    ring_visible: bool,
    on_activate: Option<Box<dyn Fn(String) -> Message + 'a>>,
    on_plain_arrow: Option<Box<dyn Fn(i32) -> Message + 'a>>,
}

impl<Message> std::fmt::Debug for OmTabs<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmTabs")
            .field("items", &self.items)
            .field("value", &self.value)
            .field("variant", &self.variant)
            .field("focused", &self.focused)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmTabs<'a, Message> {
    #[must_use]
    pub fn new(
        items: impl IntoIterator<Item = TabItem<'a>>,
        value: impl Into<Cow<'a, str>>,
        skin: &'a Skin,
    ) -> Self {
        Self {
            items: items.into_iter().collect(),
            value: value.into(),
            skin,
            variant: TabsVariant::Joined,
            numbered: false,
            app: false,
            compact: false,
            handoff_arrows: false,
            alt_arrows: true,
            mnemonic_labels: false,
            object_name: None,
            focus: None,
            focused: false,
            focus_value: None,
            ring_visible: false,
            on_activate: None,
            on_plain_arrow: None,
        }
    }

    #[must_use]
    pub fn variant(mut self, variant: TabsVariant) -> Self {
        self.variant = variant;
        self
    }

    /// Ordinals before the labels (the header's `1 Audio  2 Control`).
    #[must_use]
    pub fn numbered(mut self, numbered: bool) -> Self {
        self.numbered = numbered;
        self
    }

    #[must_use]
    pub fn app(mut self, app: bool) -> Self {
        self.app = app;
        self
    }

    #[must_use]
    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    #[must_use]
    pub fn mnemonic_labels(mut self, mnemonic_labels: bool) -> Self {
        self.mnemonic_labels = mnemonic_labels;
        self
    }

    /// Whether focused Alt+Left/Right changes tabs. Screens with a more
    /// specific Alt-arrow shortcut opt out so the event reaches the app.
    #[must_use]
    pub fn alt_arrows(mut self, enabled: bool) -> Self {
        self.alt_arrows = enabled;
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }

    /// The tabs' single focus stop and whether the app has it focused.
    #[must_use]
    pub fn focus(mut self, id: FocusId, focused: bool) -> Self {
        self.focus = Some(id);
        self.focused = focused;
        self
    }

    /// The segment under the keyboard cursor. Selection remains `value`
    /// until the owner activates this segment with Space or Return.
    #[must_use]
    pub fn focus_value(mut self, value: impl Into<Cow<'a, str>>) -> Self {
        self.focus_value = Some(value.into());
        self
    }

    /// Whether focus is shown (the app's ring policy).
    #[must_use]
    pub fn ring_visible(mut self, visible: bool) -> Self {
        self.ring_visible = visible;
        self
    }

    #[must_use]
    pub fn on_activate(mut self, build: impl Fn(String) -> Message + 'a) -> Self {
        self.on_activate = Some(Box::new(build));
        self
    }

    /// `handoffArrows`: plain ←/→ emit `plainArrowRequested(direction)`.
    #[must_use]
    pub fn on_plain_arrow(mut self, build: impl Fn(i32) -> Message + 'a) -> Self {
        self.handoff_arrows = true;
        self.on_plain_arrow = Some(Box::new(build));
        self
    }

    /// The focus identity the tab of `value` reports under the strip `id`:
    /// the id an accessibility click on that tab arrives with.
    #[must_use]
    pub fn tab_focus_id(id: &FocusId, value: &str) -> FocusId {
        FocusId(format!("{}{TAB_SEPARATOR}{value}", id.0))
    }

    /// The tab value an id from [`OmTabs::tab_focus_id`] names under the
    /// strip `strip`, so an owner maps `KeyRoute::Activate(id)` back to
    /// `activated(value)` without parsing ids.
    #[must_use]
    pub fn tab_value<'i>(strip: &FocusId, id: &'i FocusId) -> Option<&'i str> {
        id.0.strip_prefix(strip.0.as_str())?
            .strip_prefix(TAB_SEPARATOR)
    }

    /// The tabs' look under their skin.
    fn look(&self) -> TabsStyle {
        self.skin.style().tabs(
            self.skin,
            TabsState {
                variant: self.variant,
                app: self.app,
                compact: self.compact,
                shows_focus: self.focused && self.ring_visible,
            },
        )
    }
}

impl<'a, Message: Clone + 'a> From<OmTabs<'a, Message>> for Element<'a, Message> {
    #[expect(
        clippy::too_many_lines,
        reason = "one composition keeps the tab's visible and semantic fields together"
    )]
    fn from(tabs: OmTabs<'a, Message>) -> Self {
        let style = tabs.look();
        let motion = tabs.skin.motion();
        let inner_height = style.height - 2.0 * style.frame_inset;
        let messages: Vec<Option<Message>> = tabs
            .items
            .iter()
            .map(|item| {
                tabs.on_activate
                    .as_ref()
                    .filter(|_| !item.disabled)
                    .map(|build| build(item.value.to_string()))
            })
            .collect();
        let enabled: Vec<bool> = tabs.items.iter().map(|item| !item.disabled).collect();
        let current = tabs.items.iter().position(|item| item.value == tabs.value);
        let count = tabs.items.len();

        let mut strip = Row::new().spacing(style.gap).height(inner_height);
        for (index, item) in tabs.items.iter().enumerate() {
            let is_current = current == Some(index);
            let segment_focused =
                tabs.focused && tabs.focus_value.as_deref() == Some(item.value.as_ref());
            let look = if is_current {
                &style.current
            } else if item.disabled {
                &style.disabled
            } else {
                &style.other
            };
            let mut content = row![].spacing(style.ordinal_gap).align_y(Alignment::Center);
            if tabs.numbered {
                content = content.push(
                    OmText::new((index + 1).to_string(), tabs.skin)
                        .leading(style.leading)
                        .role(style.caption_role)
                        .color(look.ordinal_ink),
                );
            }
            // clone: a `Cow` clone re-borrows (or copies a short label) for the text node.
            let mut label = OmText::new(item.label.clone(), tabs.skin)
                .leading(style.leading)
                .role(style.caption_role)
                .object_name(format!("tabLabel_{}", item.value))
                .color(look.ink)
                .weight(look.weight);
            // A disabled tab has no access key, so nothing is underlined.
            if tabs.mnemonic_labels && !item.disabled {
                label = label.mnemonic(&item.letter());
            }
            content = content.push(label);
            // `width: ceil(label.x + label.contentWidth) + 10`; the joined
            // rule is an edge inside the tab's own right side, so the tab
            // keeps that width.
            let divided = index + 1 < count;
            let cell = container(content)
                .padding(style.cell_padding)
                .center_y(inner_height);
            let mut semantics = Semantics::new("Rectangle", Role::Tab);
            semantics.name = Some(item.label.to_string());
            semantics.state.radius = Some(f64::from(look.radius.top_left));
            semantics.state.checked = None;
            semantics.state.active_focus = segment_focused;
            semantics.state.enabled = !item.disabled;
            semantics.accessible.disabled = item.disabled.then_some(true);
            // Activatable by assistive technology, never a Tab stop; a
            // disabled tab is no target at all.
            semantics.actions.press = !item.disabled;
            semantics.focus = tabs
                .focus
                .as_ref()
                .filter(|_| !item.disabled)
                .map(|strip| OmTabs::<Message>::tab_focus_id(strip, &item.value));
            semantics.accessible.selected = Some(is_current);
            semantics.access_key = (tabs.mnemonic_labels && !item.disabled)
                .then(|| item.letter().chars().next())
                .flatten()
                .and_then(|letter| letter.to_lowercase().next());
            let mut fill = Decoration::fill(
                Target::Whole,
                Paint::Hover {
                    rest: look.fill.rest,
                    hover: look.fill.hover,
                },
            )
            .corners(look.radius)
            .tween(look.fill.tween_ms);
            if let Some(edge) = look.edge {
                fill = fill.border(edge.width, edge.color);
            }
            if let Some(rule) = style.divider.filter(|_| divided) {
                fill = fill.edges(Edges {
                    right: Some(rule),
                    ..Edges::NONE
                });
            }
            let mut control = Control::new(semantics, cell.height(inner_height))
                .semantic_fill()
                .decoration(fill)
                .motion(motion)
                .on_click(messages.get(index).cloned().flatten().map(Click::Message));
            if segment_focused && tabs.ring_visible {
                control = control.ring(Decoration::ring_styled(Target::Whole, &style.segment_ring));
            }
            strip = strip.push(control);
        }

        let mut semantics = Semantics::new("OmTabs", Role::TabList);
        semantics.object_name = tabs.object_name;
        semantics.state.value = Some(SemanticValue::Text(tabs.value.to_string()));
        semantics.state.color = style
            .frame
            .fill
            .map(|paint| SemanticColor::from_iced(paint.color(false)));
        semantics.state.radius = Some(f64::from(style.frame.radius.top_left));
        semantics.state.active_focus = tabs.focused;
        semantics.focus = tabs.focus;
        // `activeFocusOnTab: true`.
        semantics.actions.focus = true;

        let plain_arrow = tabs.on_plain_arrow;
        let handoff = tabs.handoff_arrows;
        let alt_arrows = tabs.alt_arrows;
        let body = container(strip).padding(style.frame_inset);
        Control::new(semantics, body)
            .decoration(style.frame)
            .focused(tabs.focused)
            .on_key(move |press| {
                let direction = match press.named() {
                    Some(Named::ArrowRight) => 1,
                    Some(Named::ArrowLeft) => -1,
                    _ => return None,
                };
                if !press.modifiers.alt() {
                    return handoff
                        .then(|| plain_arrow.as_ref().map(|build| build(direction)))
                        .flatten()
                        .map(KeyOutcome::Publish);
                }
                if !alt_arrows {
                    return None;
                }
                if count == 0 {
                    return None;
                }
                // Clamped, not wrapped; an unknown value starts at 0. A
                // disabled tab is stepped over; with no enabled tab in that
                // direction the step stays where it is.
                let index = current.unwrap_or(0);
                let usable = |candidate: &usize| enabled.get(*candidate).copied().unwrap_or(false);
                let next = if direction > 0 {
                    (index + 1..count).find(usable)
                } else {
                    (0..index).rev().find(usable)
                }
                .unwrap_or(index);
                Some(
                    messages
                        .get(next)
                        .cloned()
                        .flatten()
                        .map_or(KeyOutcome::Swallow, KeyOutcome::Publish),
                )
            })
            .into()
    }
}

#[cfg(test)]
mod tests;
