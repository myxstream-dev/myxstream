//! `XGestureList`: the key editor's Press, Double press and Hold rows.
//!
//! Rows come only from the editor's projected gestures. The chosen row has
//! no fill: its label turns accent and a bold accent "›" marks it. A row
//! that is not selectable (KE-D40, "No hold options for Mute") is dimmed to
//! 0.45, says why on its action line, still takes the click, and is skipped
//! by ↑/↓. Return/Enter/Space re-choose the current gesture (an empty one
//! reopens the chooser).

use iced::keyboard::key::Named;
use iced::widget::{Column, column, container, row, space};
use iced::{Alignment, Element, Length, Padding};
use myxstream_core::skin::Tokens;

use super::nodes::node;
use super::state_rail::mark_text;
use super::style::GestureRowState;
use crate::focus::FocusId;
use crate::om::chip::Decorated;
use crate::om::control::{Click, Control, Decoration, KeyOutcome, Target};
use crate::semantics::{Role, SemanticWidget, Semantics};
use crate::style::{Edges, Stroke};
use crate::text::{Elide, OmSectionLabel, OmText, TextRole, Wrap};
use crate::theme::{Roles, Skin};

/// The header's top margin and the section label's inset
/// (0 in a dialogue, else 16; inset 16).
const HEADER_TOP: f32 = 16.0;
const HEADER_INSET: f32 = 16.0;
/// The note's gap under the rows (10) and its side inset (16, so its width
/// is the list width less 32).
const NOTE_TOP: f32 = 10.0;
const NOTE_INSET: f32 = 16.0;
/// A row's left and right insets and the gap between its columns
/// (16, 16 + 96 + 10, and a right margin of 12).
const ROW_LEFT: f32 = 16.0;
const ROW_RIGHT: f32 = 12.0;
const COLUMN_GAP: f32 = 10.0;
/// The rules' room: a row's top rule and the sheet's closing rule are 1 px
/// tall. Layout: the skin's
/// stroke is painted into it, never resizes it.
const RULE: f32 = 1.0;

/// One gesture row (`gestures[i]`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GestureRow<'a> {
    /// `slot`: "single", "double" or "hold" (names the row's nodes).
    pub slot: &'a str,
    /// "Press", "Double press", "Hold".
    pub label: &'a str,
    pub action_name: &'a str,
    /// The meta line, or the reason an unavailable row gives.
    pub meta: &'a str,
    /// No action yet: "Add action…".
    pub empty: bool,
    pub selectable: bool,
}

/// What the list asks for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GestureEvent {
    /// Row `index` is chosen. A pointer choice also takes focus for the
    /// rows.
    Chosen { index: usize, pointer: bool },
}

/// The gesture list of one key editor.
#[derive(Debug)]
pub struct XGestureList<'a> {
    skin: &'a Skin,
    tokens: &'a Tokens,
    gestures: &'a [GestureRow<'a>],
    selected: usize,
    double_note: &'a str,
    dialog: bool,
    focus: Option<FocusId>,
    focused: bool,
    ring_visible: bool,
}

impl<'a> XGestureList<'a> {
    /// The rows with `selected` the chosen one (`selectedGesture`).
    #[must_use]
    pub fn new(gestures: &'a [GestureRow<'a>], selected: usize, skin: &'a Skin) -> Self {
        Self {
            skin,
            tokens: skin.tokens(),
            gestures,
            selected,
            double_note: "",
            dialog: false,
            focus: None,
            focused: false,
            ring_visible: false,
        }
    }

    /// `doubleNote`: the line under the rows (inline editor only).
    #[must_use]
    pub fn note(mut self, note: &'a str) -> Self {
        self.double_note = note;
        self
    }

    /// The compact sheet's list: no header, 36 px rows, no meta lines.
    #[must_use]
    pub fn dialog(mut self, dialog: bool) -> Self {
        self.dialog = dialog;
        self
    }

    /// The rows' focus identity and whether they have focus.
    #[must_use]
    pub fn focus(mut self, id: FocusId, focused: bool) -> Self {
        self.focus = Some(id);
        self.focused = focused;
        self
    }

    #[must_use]
    pub fn ring_visible(mut self, visible: bool) -> Self {
        self.ring_visible = visible;
        self
    }

    /// `rowHeight: dialog ? 36 : 44`.
    const fn row_height(&self) -> f32 {
        if self.dialog { 36.0 } else { 44.0 }
    }

    #[must_use]
    pub fn into_element(self) -> Element<'a, GestureEvent> {
        let tokens = self.tokens;
        let skin = self.skin;
        let roles = Roles::from_tokens(tokens);
        let selected = self.selected.min(self.gestures.len().saturating_sub(1));
        let selectable: Vec<bool> = self
            .gestures
            .iter()
            .map(|gesture| gesture.selectable)
            .collect();
        let rows = self.gestures.iter().enumerate().map(|(index, gesture)| {
            gesture_row(
                index,
                gesture,
                index == selected,
                self.focused && self.ring_visible,
                self.dialog,
                self.row_height(),
                skin,
                tokens,
            )
        });
        let mut list = node("QQuickColumn", Some("keyGestureRows"));
        list.role = Role::List;
        list.name = Some("Gestures".to_owned());
        list.focus.clone_from(&self.focus);
        list.actions.focus = true;
        list.state.active_focus = self.focused;
        list.accessible.count = i64::try_from(self.gestures.len()).ok();
        list.accessible.current_index = i64::try_from(selected).ok();
        let rows = Control::new(list, Column::with_children(rows).width(Length::Fill))
            .focused(self.focused)
            .on_key(move |press| match press.named() {
                // Arrows move to the next selectable row.
                Some(Named::ArrowUp) => Some(chosen(next_selectable(&selectable, selected, -1))),
                Some(Named::ArrowDown) => Some(chosen(next_selectable(&selectable, selected, 1))),
                // Re-choose the current gesture.
                Some(Named::Enter | Named::Space) => {
                    Some(KeyOutcome::Publish(GestureEvent::Chosen {
                        index: selected,
                        pointer: false,
                    }))
                }
                _ => None,
            });
        let mut content = Column::new().width(Length::Fill);
        if !self.dialog {
            // `keyGestureHeader`: 16 px down, 36 tall, "Gestures" at x 16.
            content = content.push(SemanticWidget::new(
                node("QQuickItem", Some("keyGestureHeader")),
                container(OmSectionLabel::new("Gestures", skin))
                    .padding(Padding::default().top(HEADER_TOP).left(HEADER_INSET))
                    .height(HEADER_TOP + 36.0)
                    .width(Length::Fill),
            ));
        }
        content = content.push(rows);
        if self.dialog {
            content = content.push(rule(skin.style().gesture_list(skin).rule));
        } else if !self.double_note.is_empty() {
            content = content.push(
                container(
                    OmText::new(self.double_note, skin)
                        .role(TextRole::BodySmall)
                        .wrap(Wrap::Word)
                        .color(roles.text_secondary)
                        .width(Length::Fill)
                        .object_name("keyGestureDoubleNote"),
                )
                .padding(
                    Padding::default()
                        .top(NOTE_TOP)
                        .left(NOTE_INSET)
                        .right(NOTE_INSET),
                ),
            );
        }
        let mut semantics = node("QQuickItem", Some("keyGestureList"));
        semantics.role = Role::Group;
        SemanticWidget::new(semantics, content).into()
    }
}

fn chosen(index: Option<usize>) -> KeyOutcome<GestureEvent> {
    index.map_or(KeyOutcome::Swallow, |index| {
        KeyOutcome::Publish(GestureEvent::Chosen {
            index,
            pointer: false,
        })
    })
}

/// The next selectable row in
/// that direction, skipping the unselectable ones.
#[must_use]
pub fn next_selectable(selectable: &[bool], from: usize, delta: isize) -> Option<usize> {
    let mut index = from.checked_add_signed(delta)?;
    while let Some(ok) = selectable.get(index) {
        if *ok {
            return Some(index);
        }
        index = index.checked_add_signed(delta)?;
    }
    None
}

/// The skin's `stroke` as a top edge.
fn top_edge(stroke: Stroke) -> Edges {
    Edges {
        top: Some(stroke),
        ..Edges::NONE
    }
}

/// A [`RULE`]-tall rule the width of the list, painted with `stroke`.
fn rule<'a, Message: 'a>(stroke: Stroke) -> Element<'a, Message> {
    Decorated::new(
        container(space().height(RULE))
            .width(Length::Fill)
            .height(RULE),
        Decoration::empty(Target::Whole).edges(top_edge(stroke)),
    )
    .into()
}

/// One gesture row.
#[expect(
    clippy::too_many_arguments,
    reason = "one row takes the independent properties of a gesture choice"
)]
fn gesture_row<'a>(
    index: usize,
    gesture: &GestureRow<'a>,
    is_chosen: bool,
    focus_shown: bool,
    dialog: bool,
    height: f32,
    skin: &'a Skin,
    tokens: &'a Tokens,
) -> Element<'a, GestureEvent> {
    let slot = gesture.slot;
    let unavailable = !gesture.empty && gesture.action_name.is_empty();
    let style = skin.style().gesture_row(
        skin,
        GestureRowState {
            chosen: is_chosen,
            selectable: gesture.selectable,
            shows_focus: focus_shown,
            quiet: gesture.empty || unavailable,
        },
    );
    let opacity = style.opacity;
    let action_text = if unavailable {
        gesture.meta
    } else if gesture.empty {
        "Add action…"
    } else {
        gesture.action_name
    };
    let label = OmText::new(gesture.label, skin)
        .elide(Elide::Right)
        .color(style.label_ink)
        .opacity(opacity)
        .width(96)
        .object_name(format!("keyGestureLabel_{slot}"));
    let mut action = OmText::new(action_text, skin)
        .leading(1.3)
        .elide(Elide::Right)
        .color(style.action_ink)
        .opacity(opacity)
        .width(Length::Fill)
        .object_name(format!("keyGestureAction_{slot}"));
    let line = 1.3 * f32::from(u16::try_from(tokens.metrics.body).unwrap_or(u16::MAX));
    // The reason takes both lines of the row when it needs them.
    let lines = if unavailable {
        action = action.wrap(Wrap::Word);
        2.0
    } else {
        1.0
    };
    let mut detail =
        column![container(action).max_height(lines * line).clip(true)].width(Length::Fill);
    if !dialog && !gesture.meta.is_empty() && !gesture.action_name.is_empty() {
        detail = detail.push(
            OmText::new(gesture.meta, skin)
                .role(TextRole::BodySmall)
                .leading(1.3)
                .elide(Elide::Right)
                .color(style.meta_ink)
                .opacity(opacity)
                .width(Length::Fill)
                .object_name(format!("keyGestureMeta_{slot}")),
        );
    }
    let marker: Element<'a, GestureEvent> = if is_chosen {
        mark_text(&style.marker, skin)
            .color(style.marker_ink)
            .weight(style.marker_weight)
            .width(10)
            .object_name(format!("keyGestureMarker_{slot}"))
            .into()
    } else {
        space().width(10).into()
    };
    let body = container(
        row![label, detail, marker]
            .spacing(COLUMN_GAP)
            .align_y(Alignment::Center),
    )
    .padding(Padding::default().left(ROW_LEFT).right(ROW_RIGHT))
    .width(Length::Fill)
    .center_y(height);
    // The rule's room is layout; the skin's stroke is painted into it as a
    // top edge. It is the row's content, not its decoration, so a dimmed
    // row's rule stays at full strength as before (the 02fb digests).
    let top_rule = column![rule(style.rule), body].width(Length::Fill);
    let mut semantics = Semantics::new("QQuickRectangle", Role::ListItem);
    semantics.object_name = Some(format!("keyGestureRow_{slot}"));
    semantics.name = Some(gesture.label.to_owned());
    semantics.description = (!gesture.selectable).then(|| gesture.meta.to_owned());
    semantics.state.radius = Some(0.0);
    semantics.state.opacity = f64::from(opacity);
    semantics.accessible.selected = Some(is_chosen);
    // The 1 px border of a chosen row in a focused list is in the style's
    // decoration.
    let decoration = style.decoration;
    let click = if gesture.selectable {
        Click::Message(GestureEvent::Chosen {
            index,
            pointer: true,
        })
    } else {
        // An unselectable row still takes the click, so it never reaches
        // the canvas under the sheet.
        Click::Messages(Vec::new())
    };
    Control::new(
        semantics,
        container(top_rule).height(height).width(Length::Fill),
    )
    .semantic_fill()
    .decoration(decoration)
    .opacity(opacity)
    .on_click(Some(click))
    .into()
}

#[cfg(test)]
mod tests;
