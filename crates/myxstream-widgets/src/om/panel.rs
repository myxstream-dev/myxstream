//! A dock/sheet panel with a scrolling body and pinned footer.

use std::borrow::Cow;

use iced::widget::{column, container};
use iced::{Element, Length, Padding};

use super::control::{Click, Control, KeyOutcome, Paint};
use super::{OmChip, OmDivider, OmScrollView};
use crate::fields::editor_layout;
use crate::focus::FocusId;
use crate::semantics::{Role, SemanticWidget, Semantics};
use crate::style::{ChipKind, ChipState, RingTarget};
use crate::text::{OmText, TextRole, Wrap};
use crate::theme::Skin;

/// Shared panel composition for the Control Desk editor and picker.
pub struct OmPanel<'a, Message> {
    header: Element<'a, Message>,
    body: Element<'a, Message>,
    footer: Option<Element<'a, Message>>,
    skin: &'a Skin,
    width: f32,
    body_id: Option<&'static str>,
    persistent_body_bar: bool,
    scroll_body: bool,
    inset: Option<u32>,
    editor_form: bool,
}

impl<Message> std::fmt::Debug for OmPanel<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmPanel")
            .field("width", &self.width)
            .field("has_footer", &self.footer.is_some())
            .finish_non_exhaustive()
    }
}

impl<'a, Message: 'a> OmPanel<'a, Message> {
    #[must_use]
    pub fn new(
        header: impl Into<Element<'a, Message>>,
        body: impl Into<Element<'a, Message>>,
        width: f32,
        skin: &'a Skin,
    ) -> Self {
        Self {
            header: header.into(),
            body: body.into(),
            footer: None,
            skin,
            width,
            body_id: None,
            persistent_body_bar: false,
            scroll_body: true,
            inset: None,
            editor_form: false,
        }
    }

    #[must_use]
    pub fn footer(mut self, footer: impl Into<Element<'a, Message>>) -> Self {
        self.footer = Some(footer.into());
        self
    }

    /// Give the panel body scroller one semantic and iced id.
    #[must_use]
    pub fn body_id(mut self, id: &'static str) -> Self {
        self.body_id = Some(id);
        self
    }

    /// Keep the panel body's overflow bar visible at rest.
    #[must_use]
    pub fn persistent_body_bar(mut self, persistent: bool) -> Self {
        self.persistent_body_bar = persistent;
        self
    }

    /// Let a body that already owns its scrolling consume the panel's full
    /// body region without adding a nested scroll view.
    #[must_use]
    pub fn fixed_body(mut self) -> Self {
        self.scroll_body = false;
        self
    }

    /// Override the standard panel inset for a height-constrained host.
    #[must_use]
    pub fn inset(mut self, inset: u32) -> Self {
        self.inset = Some(inset);
        self
    }

    /// Apply the control editor's dedicated dock and footer geometry.
    #[must_use]
    pub fn editor_form(mut self) -> Self {
        self.editor_form = true;
        self
    }
}

impl<'a, Message: Clone + 'a> From<OmPanel<'a, Message>> for Element<'a, Message> {
    fn from(panel: OmPanel<'a, Message>) -> Self {
        let editor_layout = editor_layout(panel.skin);
        let padding = if panel.editor_form {
            editor_layout.editor_panel_padding
        } else {
            panel.inset.map_or_else(
                || f32::from(u16::try_from(panel.skin.metrics().panel_padding).unwrap_or(u16::MAX)),
                |inset| f32::from(u16::try_from(inset).unwrap_or(u16::MAX)),
            )
        };
        let body = container(panel.body)
            .padding(Padding::default().right(if panel.editor_form { 0.0 } else { padding }))
            .width(Length::Fill);
        let body_id = panel.body_id.unwrap_or("omPanelBody");
        let body: Element<'a, Message> = if panel.scroll_body {
            OmScrollView::new(body, panel.skin)
                .width(Length::Fill)
                .height(Length::Fill)
                .persistent_bars(panel.persistent_body_bar)
                .focus_reveal_id(body_id)
                .into()
        } else {
            let mut semantics = Semantics::new("OmPanelBody", Role::Group);
            semantics.object_name = Some(body_id.to_owned());
            SemanticWidget::new(semantics, body.height(Length::Fill)).into()
        };
        let mut header_semantics = Semantics::new("OmPanelHeader", Role::Group);
        header_semantics.object_name = Some("omPanelHeader".to_owned());
        let header: Element<'a, Message> = if panel.editor_form {
            container(SemanticWidget::new(header_semantics, panel.header))
                .padding(Padding::default().right(padding).left(padding))
                .width(Length::Fill)
                .into()
        } else {
            SemanticWidget::new(header_semantics, panel.header).into()
        };
        let mut content = column![header, body,].spacing(if panel.editor_form {
            let ring = panel
                .skin
                .style()
                .focus_ring(panel.skin, RingTarget::Control)
                .outset;
            (editor_layout.editor_header_body_gap - ring).max(0.0)
        } else {
            padding
        });
        if let Some(footer) = panel.footer {
            let mut semantics = Semantics::new("OmPanelFooter", Role::Group);
            semantics.object_name = Some("omPanelFooter".to_owned());
            if panel.editor_form {
                let footer = SemanticWidget::new(
                    semantics,
                    container(footer)
                        .padding(
                            Padding::default()
                                .top(editor_layout.editor_footer_padding)
                                .right(padding)
                                .bottom(editor_layout.editor_footer_padding)
                                .left(padding),
                        )
                        .width(Length::Fill),
                );
                content = column![
                    content.height(Length::Fill),
                    OmDivider::new(panel.skin),
                    footer
                ];
            } else {
                content = content
                    .push(OmDivider::new(panel.skin))
                    .push(SemanticWidget::new(semantics, footer));
            }
        }
        let outer_padding = if panel.editor_form {
            Padding::default().top(padding)
        } else {
            Padding::from(padding)
        };
        OmChip::new(
            container(content)
                .padding(outer_padding)
                .width(Length::Fixed(panel.width))
                .height(Length::Fill),
            ChipKind::OverlayPanel,
            panel.skin,
        )
        .into()
    }
}

/// A full-width two-line action card used inside an [`OmPanel`].
///
/// Both selected and unselected cards keep the same field-box geometry;
/// selection adds the skin's tinted active fill and accent edge.
#[expect(
    clippy::struct_excessive_bools,
    reason = "selection, availability and focus are independent card states"
)]
pub struct OmPanelCard<'a, Message> {
    title: Cow<'a, str>,
    detail: Cow<'a, str>,
    skin: &'a Skin,
    selected: bool,
    enabled: bool,
    object_name: Option<String>,
    accessible_name: Option<String>,
    focus: Option<FocusId>,
    focused: bool,
    ring_visible: bool,
    on_press: Option<Message>,
}

impl<Message> std::fmt::Debug for OmPanelCard<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmPanelCard")
            .field("title", &self.title)
            .field("detail", &self.detail)
            .field("selected", &self.selected)
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmPanelCard<'a, Message> {
    #[must_use]
    pub fn new(
        title: impl Into<Cow<'a, str>>,
        detail: impl Into<Cow<'a, str>>,
        skin: &'a Skin,
    ) -> Self {
        Self {
            title: title.into(),
            detail: detail.into(),
            skin,
            selected: false,
            enabled: true,
            object_name: None,
            accessible_name: None,
            focus: None,
            focused: false,
            ring_visible: false,
            on_press: None,
        }
    }

    #[must_use]
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    #[must_use]
    pub fn enabled_action(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }

    #[must_use]
    pub fn accessible_name(mut self, name: impl Into<String>) -> Self {
        self.accessible_name = Some(name.into());
        self
    }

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

    #[must_use]
    pub fn on_press(mut self, message: Message) -> Self {
        self.on_press = Some(message);
        self
    }
}

impl<'a, Message: Clone + 'a> From<OmPanelCard<'a, Message>> for Element<'a, Message> {
    fn from(card: OmPanelCard<'a, Message>) -> Self {
        let state = ChipState {
            enabled: card.enabled,
            selected: card.selected,
            focused: card.focused && card.ring_visible,
            active: card.selected,
            ..ChipState::default()
        };
        let style = card.skin.style().chip(card.skin, ChipKind::FieldBox, state);
        let mut decoration = style.decoration;
        if !card.selected
            && let Some(Paint::Fixed(rest)) = decoration.fill
        {
            decoration.fill = Some(Paint::Hover {
                rest,
                hover: card.skin.roles().state_fill_hover,
            });
        }
        let accessible_name = card
            .accessible_name
            .unwrap_or_else(|| card.title.to_string());
        let description = card.detail.to_string();
        let body = container(
            column![
                OmText::new(card.title, card.skin)
                    .role(TextRole::BodySmall)
                    .bold(),
                OmText::new(card.detail, card.skin)
                    .role(TextRole::BodySmall)
                    .color(card.skin.roles().text_secondary)
                    .wrap(Wrap::Word)
                    .width(Length::Fill),
            ]
            .spacing(card.skin.metrics().space(2.0))
            .width(Length::Fill),
        )
        .padding(card.skin.metrics().space(8.0))
        .width(Length::Fill);
        let mut semantics = Semantics::new("OmPanelCard", Role::Button);
        semantics.object_name = card.object_name;
        semantics.name = Some(accessible_name);
        semantics.description = Some(description);
        semantics.focus = card.focus;
        semantics.state.active_focus = card.focused;
        semantics.actions.press = card.enabled;
        semantics.actions.focus = card.enabled;
        semantics.accessible.disabled = (!card.enabled).then_some(true);
        semantics.accessible.selected = Some(card.selected);
        Control::new(semantics, body)
            .semantic_fill()
            .decoration(decoration)
            .interactive(card.enabled)
            .focused(card.focused)
            .on_click(card.on_press.map(Click::Message))
            .on_key(|press| press.is_activation().then_some(KeyOutcome::Click))
            .into()
    }
}
