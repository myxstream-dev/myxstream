//! `OmToast`.

use std::borrow::Cow;

use iced::font::Weight;
use iced::widget::{column, container, row};
use iced::{Alignment, Element, Length, Padding};

use super::control::{Click, Control, Decoration, Paint, Target};
use crate::focus::FocusId;
use crate::semantics::{Role, Semantics};
use crate::text::{OmText, TextRole, Wrap};
use crate::theme::Skin;

/// The notice's width: the Tier A design's (the captured `errorToast` dump).
/// It is layout, not look: a skin changes how the notice
/// looks, never how its text wraps.
const WIDTH: f32 = 360.0;

/// The notice's `status`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ToastStatus {
    #[default]
    Neutral,
    Success,
    Warning,
    Error,
}

/// A 360 px notice: status glyph, bold title and secondary detail, ✕ on the
/// right; 14 px padding; 1 px border in the status colour.
///
/// The ✕ (brightening on hover) emits `dismissed`; the toast never
/// dismisses itself - its owner times it.
pub struct OmToast<'a, Message> {
    skin: &'a Skin,
    status: ToastStatus,
    title: Cow<'a, str>,
    detail: Cow<'a, str>,
    object_name: Option<String>,
    close_focus: Option<FocusId>,
    on_dismiss: Option<Message>,
}

impl<Message> std::fmt::Debug for OmToast<'_, Message> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OmToast")
            .field("status", &self.status)
            .field("title", &self.title)
            .field("detail", &self.detail)
            .finish_non_exhaustive()
    }
}

impl<'a, Message> OmToast<'a, Message> {
    #[must_use]
    pub fn new(title: impl Into<Cow<'a, str>>, skin: &'a Skin) -> Self {
        Self {
            skin,
            status: ToastStatus::Neutral,
            title: title.into(),
            detail: Cow::Borrowed(""),
            object_name: None,
            close_focus: None,
            on_dismiss: None,
        }
    }

    #[must_use]
    pub fn status(mut self, status: ToastStatus) -> Self {
        self.status = status;
        self
    }

    #[must_use]
    pub fn detail(mut self, detail: impl Into<Cow<'a, str>>) -> Self {
        self.detail = detail.into();
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }

    /// The ✕'s focus identity, the anchor assistive technology activates
    /// it by (the app routes an AT click as
    /// `KeyRoute::Activate(id)` and the owner answers it with the dismissal).
    /// It is not a Tab stop: the ✕ takes no keyboard focus.
    #[must_use]
    pub fn close_focus(mut self, id: FocusId) -> Self {
        self.close_focus = Some(id);
        self
    }

    #[must_use]
    pub fn on_dismiss(mut self, message: Message) -> Self {
        self.on_dismiss = Some(message);
        self
    }
}

impl<'a, Message: Clone + 'a> From<OmToast<'a, Message>> for Element<'a, Message> {
    fn from(toast: OmToast<'a, Message>) -> Self {
        let skin = toast.skin;
        let style = skin.style().toast(skin, toast.status);
        let glyph = match toast.status {
            // Keep each status recognisable without colour. In particular,
            // the error mark must not collapse to the warning triangle and
            // the informational mark must be more legible than a dot.
            ToastStatus::Error => "⊗",
            ToastStatus::Warning => "⚠",
            ToastStatus::Success => "✓",
            ToastStatus::Neutral => "i",
        };
        let mut body = column![
            // clone: a `Cow` clone re-borrows (or copies a short label) for the text node.
            OmText::new(toast.title.clone(), skin)
                .weight(Weight::Bold)
                .color(style.title_ink)
                .width(Length::Fill)
                .wrap(Wrap::Word)
        ]
        .spacing(style.line_gap)
        .width(Length::Fill);
        if !toast.detail.is_empty() {
            body = body.push(
                // clone: a `Cow` clone re-borrows (or copies a short label) for the text node.
                OmText::new(toast.detail.clone(), skin)
                    .role(TextRole::BodySmall)
                    .color(style.detail_ink)
                    .width(Length::Fill)
                    .wrap(Wrap::Word),
            );
        }
        // The ✕ is an `OmText` with its own hover handler and mouse area;
        // the `Item` carries them.
        let mut close_semantics = Semantics::new("Item", Role::Button);
        close_semantics.name = Some("✕".to_owned());
        close_semantics.actions.press = toast.on_dismiss.is_some();
        close_semantics.focus = toast.close_focus;
        let close = Control::new(
            close_semantics,
            OmText::new("✕", skin)
                .color(style.close_ink.rest)
                .inherit_ink(),
        )
        .ink(Paint::Hover {
            rest: style.close_ink.rest,
            hover: style.close_ink.hover,
        })
        .on_click(toast.on_dismiss.map(Click::Message));
        let content = container(
            row![
                OmText::new(glyph, skin)
                    .pixels(style.glyph_pixels)
                    .color(style.glyph_ink)
                    .width(style.glyph_width),
                container(body)
                    .padding(
                        Padding::default()
                            .left(style.text_gap)
                            .right(style.text_gap)
                    )
                    .width(Length::Fill),
                close,
            ]
            .align_y(Alignment::Start),
        )
        .padding(style.padding)
        .width(WIDTH);
        let mut semantics = Semantics::new("OmToast", Role::Group);
        semantics.object_name = toast.object_name;
        semantics.name = Some(toast.title.to_string());
        semantics.description = Some(toast.detail.to_string()).filter(|detail| !detail.is_empty());
        semantics.state.title = Some(toast.title.to_string());
        semantics.state.radius = Some(f64::from(style.radius.top_left));
        Control::new(semantics, content)
            .semantic_fill()
            .decoration(
                Decoration::fill(Target::Whole, Paint::Fixed(style.fill))
                    .border(style.edge.width, style.edge.color)
                    .corners(style.radius),
            )
            .interactive(false)
            .into()
    }
}

#[cfg(test)]
mod tests;
