//! The keyboard reference.
//!
//! A 520 px `OmDialog` (at most 700 px tall and 16 px inside the window)
//! titled `Keyboard · Audio Desk` / `Keyboard · Control Desk`, `<N>
//! commands` in its heading, the grouped rows of
//! [`ShortcutTable::help_rows`] in a persistent-bar scroller, and the two
//! hint lines in its footer. Outside clicks do nothing
//! (`dismissOnOutside: false`); Escape, `?` and Close dismiss it. The
//! title and rows follow the workspace while it is open.
//!
//! The rows are the commands, plus the eight
//! Audio Desk header accelerators: 18 Audio and 34 Control commands.

use iced::widget::operation::AbsoluteOffset;
use iced::widget::{Column, Space, column, container, row};
use iced::{Alignment, Element, Length};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::om::{ButtonVariant, OmButton, OmDialog, OmDivider, OmKeycap, OmScrollView};
use myxstream_widgets::semantics::{Role, SemanticWidget, Semantics};
use myxstream_widgets::text::{OmSectionLabel, OmText, TextRole, Wrap};

use super::{Message, ids};
use crate::app::{ViewCtx, Workspace};
use crate::models::overlay::{EntryId, OverlayEntry, OverlayKind};
use crate::models::shortcuts::{HelpRow, ShortcutTable};
use crate::screens::{OverlayContent, Placement, ScreenKey};

/// The entry id and object name.
pub const ENTRY: &str = "keyboardReferenceOverlay";
/// `routeId: "modal.help"`.
pub const ROUTE: &str = "modal.help";
/// `dialogWidth: 520`.
pub const WIDTH: f32 = 520.0;
/// The dialogue height is the smaller of the window height less 16 and 700;
/// `OmDialog` applies the 16 px margin.
pub const MAX_HEIGHT: f32 = 700.0;
/// The header height.
pub const HEADER_HEIGHT: f32 = 48.0;
/// The footer height.
pub const FOOTER_HEIGHT: f32 = 44.0;
/// Down/Up scroll by 33 px.
pub const LINE_STEP: f32 = 33.0;
/// Page Down/Up scroll by 85 % of the viewport.
pub const PAGE_SHARE: f32 = 0.85;
/// The row label's indent.
pub const LABEL_INDENT: f32 = 182.0;
/// A row's minimum height (the larger of 34 and the label height plus 12).
pub const ROW_MIN_HEIGHT: f32 = 34.0;
/// The window margin `OmDialog` keeps.
pub const WINDOW_MARGIN: f32 = 16.0;

/// The footer's two hint lines.
pub const NAVIGATION_HINT: &str = "Wheel / arrows / Page Up / Page Down / Home / End";
pub const OPEN_CLOSE_HINT: &str = "? opens · Escape closes";

/// The entry the shell opens (`openerKey: "headerKeys"`).
#[must_use]
pub fn entry(opener: Option<FocusId>) -> OverlayEntry {
    OverlayEntry::new(EntryId::new(ENTRY), ScreenKey::Shell, OverlayKind::Dialog)
        .route(ROUTE)
        .opener(opener, Some(ids::HEADER_KEYS.to_owned()))
        .dismiss_on_outside(false)
        .semantics_root(ENTRY)
        .initial_focus(FocusId(ids::REFERENCE_CLOSE.to_owned()))
}

/// The dialogue title.
#[must_use]
pub fn title(workspace: Workspace) -> &'static str {
    match workspace {
        Workspace::Audio => "Keyboard · Audio Desk",
        Workspace::Control => "Keyboard · Control Desk",
    }
}

/// The group label for a shortcut scope.
#[must_use]
pub fn group_label(scope: &str) -> &'static str {
    if scope == "global" {
        "Application"
    } else if scope == "modal.help" {
        "Keyboard reference"
    } else if scope.starts_with("control.canvas") {
        "Control canvas"
    } else if scope.starts_with("control.inspector") {
        "Control inspector"
    } else if scope.starts_with("control.") {
        "Control Desk"
    } else if scope.starts_with("audio.canvas") {
        "Audio matrix"
    } else if scope.starts_with("audio.") {
        "Audio Desk"
    } else {
        "Keyboard"
    }
}

/// One group of rows.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Group {
    pub label: &'static str,
    pub rows: Vec<HelpRow>,
}

/// The help rows grouped by label in first-appearance order.
#[must_use]
pub fn groups(workspace: Workspace) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for row in ShortcutTable.help_rows(workspace) {
        let label = group_label(row.scope);
        if let Some(group) = groups.iter_mut().find(|group| group.label == label) {
            group.rows.push(row);
        } else {
            groups.push(Group {
                label,
                rows: vec![row],
            });
        }
    }
    groups
}

/// The total number of rows across the groups.
#[must_use]
pub fn row_count(groups: &[Group]) -> usize {
    groups.iter().map(|group| group.rows.len()).sum()
}

/// The scroller's viewport height at a window height: the dialogue height
/// less its header and footer (`helpScroll.availableHeight`).
#[must_use]
pub fn viewport_height(window_height: f32) -> f32 {
    let dialog = MAX_HEIGHT.min((window_height - WINDOW_MARGIN).max(0.0));
    (dialog - HEADER_HEIGHT - FOOTER_HEIGHT).max(0.0)
}

/// The scroll a key asks for on the focused scroller,
/// as a task on its iced id.
#[must_use]
pub fn scroll_task(
    named: iced::keyboard::key::Named,
    window_height: f32,
) -> Option<iced::Task<Message>> {
    use iced::keyboard::key::Named;
    let id = || iced::widget::Id::new(ids::REFERENCE_SCROLLER);
    let by = |y: f32| {
        Some(iced::widget::operation::scroll_by(
            id(),
            AbsoluteOffset { x: 0.0, y },
        ))
    };
    let page = viewport_height(window_height) * PAGE_SHARE;
    match named {
        Named::ArrowDown => by(LINE_STEP),
        Named::ArrowUp => by(-LINE_STEP),
        Named::PageDown => by(page),
        Named::PageUp => by(-page),
        Named::Home => Some(iced::widget::operation::scroll_to(
            id(),
            AbsoluteOffset { x: 0.0, y: 0.0 },
        )),
        Named::End => Some(iced::widget::operation::snap_to_end(id())),
        _ => None,
    }
}

/// The dialogue's header: the panel heading and Close.
fn header<'a>(ctx: &ViewCtx<'a>, title: &'static str, count: usize) -> Element<'a, Message> {
    let skin = ctx.skin;
    let roles = skin.roles();
    let mut heading = Semantics::new("XPanelHeading", Role::Group);
    heading.object_name = Some("referenceHeading".to_owned());
    heading.state.title = Some(title.to_owned());
    let heading = SemanticWidget::new(
        heading,
        row![
            OmText::new(title, skin)
                .role(TextRole::Title)
                .bold()
                .color(roles.text_heading)
                .object_name("panelTitle"),
            Space::new().width(Length::Fill),
            OmText::new(format!("{count} commands"), skin)
                .color(roles.text_secondary)
                .object_name("panelMeta"),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill),
    );
    let close_id = FocusId(ids::REFERENCE_CLOSE.to_owned());
    let close = OmButton::new("Close", skin)
        .compact(true)
        .variant(ButtonVariant::Outline)
        .object_name(ids::REFERENCE_CLOSE)
        .focus(close_id.clone(), ctx.focus.is_focused(&close_id)) // clone: the widget and the ring query each take the id.
        .ring_visible(ctx.focus.shows_ring(&close_id))
        .on_press(Message::ReferenceClose);
    column![
        row![
            Space::new().width(Length::Fixed(skin.metrics().space(14.0))),
            heading,
            Space::new().width(Length::Fixed(skin.metrics().space(12.0))),
            close,
            Space::new().width(Length::Fixed(skin.metrics().space(10.0))),
        ]
        .align_y(Alignment::Center)
        .height(Length::Fill),
        OmDivider::new(skin),
    ]
    .height(Length::Fixed(HEADER_HEIGHT))
    .into()
}

/// The grouped rows.
fn sheet<'a>(ctx: &ViewCtx<'a>, groups: Vec<Group>) -> Element<'a, Message> {
    let skin = ctx.skin;
    let mut sheet = Column::new()
        .spacing(skin.metrics().space(8.0))
        .width(Length::Fill);
    for group in groups {
        let mut rows = Column::new().width(Length::Fill).push(
            OmSectionLabel::new(group.label, skin)
                .width(Length::Fill)
                .object_name("referenceGroup"),
        );
        for help in group.rows {
            let keys: Vec<std::borrow::Cow<'a, str>> = help
                .keys
                .split(" + ")
                .filter(|part| !part.is_empty())
                .map(|part| std::borrow::Cow::Owned(part.to_owned()))
                .collect();
            let line = row![
                Space::new().height(Length::Fixed(ROW_MIN_HEIGHT)),
                container(OmKeycap::caps(keys, skin).object_name("referenceKeys"))
                    .width(Length::Fixed(LABEL_INDENT)),
                container(
                    OmText::new(help.action, skin)
                        .role(TextRole::Subtitle)
                        .wrap(Wrap::Word)
                        .width(Length::Fill)
                        .object_name("referenceLabel"),
                )
                .width(Length::Fill)
                .padding([skin.metrics().space(6.0), 0.0]),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill);
            rows = rows.push(column![line, OmDivider::new(skin)].width(Length::Fill));
        }
        rows = rows.push(Space::new().height(Length::Fixed(skin.metrics().space(8.0))));
        sheet = sheet.push(rows);
    }
    container(sheet)
        .width(Length::Fill)
        .padding([skin.metrics().space(12.0), skin.metrics().space(16.0)])
        .into()
}

/// The overlay content.
pub fn view<'a>(ctx: &ViewCtx<'a>) -> OverlayContent<'a, Message> {
    let skin = ctx.skin;
    let roles = skin.roles();
    let groups = groups(ctx.workspace);
    let title = title(ctx.workspace);
    let header = header(ctx, title, row_count(&groups));
    let content = sheet(ctx, groups);
    let scroller_id = FocusId(ids::REFERENCE_SCROLLER.to_owned());
    let mut scroller = Semantics::new("OmScrollView", Role::ScrollView);
    scroller.object_name = Some(ids::REFERENCE_SCROLLER.to_owned());
    // The accessible name is "Keyboard commands".
    scroller.name = Some("Keyboard commands".to_owned());
    scroller.state.active_focus = ctx.focus.is_focused(&scroller_id);
    scroller.focus = Some(scroller_id);
    // The scroller takes Tab focus.
    scroller.actions.focus = true;
    let body = SemanticWidget::new(
        scroller,
        OmScrollView::new(content, skin)
            .persistent_bars(true)
            .focus_reveal_id(ids::REFERENCE_SCROLLER),
    );

    let footer = column![
        OmDivider::new(skin),
        row![
            Space::new().width(Length::Fixed(skin.metrics().space(14.0))),
            OmText::new(NAVIGATION_HINT, skin)
                .role(TextRole::BodySmall)
                .color(roles.text_secondary),
            Space::new().width(Length::Fill),
            OmText::new(OPEN_CLOSE_HINT, skin)
                .role(TextRole::BodySmall)
                .color(roles.text_secondary),
            Space::new().width(Length::Fixed(skin.metrics().space(14.0))),
        ]
        .align_y(Alignment::Center)
        .height(Length::Fill),
    ]
    .height(Length::Fixed(FOOTER_HEIGHT));

    let dialog = OmDialog::new(body, skin)
        .component_type("XKeyboardReference")
        .object_name(ENTRY)
        .title(title)
        .width(WIDTH)
        .height(MAX_HEIGHT)
        .header(header)
        .footer(footer)
        .dismiss_on_outside(false)
        .native_child(ctx.overlays.swallows_keys())
        .on_dismiss(Message::ReferenceDismissed);
    OverlayContent::new(dialog, Placement::Centered)
}
