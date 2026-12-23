//! The two presentations that replace header, desks and footer when the
//! window is small:
//!
//! - the compact mixer frame (screen 1g):
//!   wordmark, connection dot, `connected`/`offline`, and input and output
//!   channel sliders. The rows are the Audio Desk's,
//!   handed in by the root;
//! - the recovery view: the product mark and status, "Window too small",
//!   and one "Restore Window" action.
//!
//! In both, the store banner is the first row, so a persistence
//! failure is never hidden.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use iced::widget::image::Handle;
use iced::widget::{Space, center, column, container, row};
use iced::{Alignment, Element, Length};
use myxstream_artwork::{BrandMark, Raster, decode_untrusted};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::om::{ButtonVariant, OmButton, OmImage};
use myxstream_widgets::semantics::{Role, SemanticColor, SemanticWidget, Semantics};
use myxstream_widgets::style::ChipKind;
use myxstream_widgets::text::{Align, Elide, OmSectionLabel, OmText, TextRole};
use myxstream_widgets::theme::Skin;

use super::{Message, chip, ids, wordmark};
use crate::app::ViewCtx;

/// The compact header row (`height: 32`).
pub const COMPACT_HEADER_HEIGHT: f32 = 32.0;
/// The compact wordmark box (117 × 24) keeps the drawn wordmark 22.5 px high.
pub const COMPACT_WORDMARK_WIDTH: f32 = 117.0;
pub const COMPACT_WORDMARK_HEIGHT: f32 = 24.0;
/// The recovery mark (`width: 40; height: 40`).
pub const RECOVERY_MARK_SIZE: f32 = 40.0;
/// The recovery column's margin (the column is 32 narrower than its parent).
pub const RECOVERY_MARGIN: f32 = 16.0;

/// The recovery copy.
pub const RECOVERY_TITLE: &str = "Window too small";
pub const RECOVERY_ACTION: &str = "Restore Window";
/// The packaged stand-alone X artwork.
pub const RECOVERY_MARK_SOURCE: &str = "myxstream-icon.png";
const RECOVERY_MARK_PNG: &[u8] = include_bytes!("../../../assets/myxstream-icon.png");

fn recovery_mark(skin: &Skin) -> Option<Handle> {
    static ICON: OnceLock<Option<Raster>> = OnceLock::new();
    static TINTED: OnceLock<Mutex<BTreeMap<u32, Handle>>> = OnceLock::new();
    let icon = ICON
        .get_or_init(|| {
            decode_untrusted(RECOVERY_MARK_PNG)
                .ok()
                .map(myxstream_artwork::DecodedImage::into_raster)
        })
        .as_ref()?;
    let accent = skin.tokens().design.accent;
    let key = u32::from_be_bytes([0, accent.red, accent.green, accent.blue]);
    let mut cache = TINTED
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Some(
        cache
            .entry(key)
            .or_insert_with(|| {
                let tinted = BrandMark::themed_icon(icon, accent);
                Handle::from_rgba(tinted.width(), tinted.height(), tinted.into_rgba8())
            })
            // clone: the widget shares the cached handle and its pixels.
            .clone(),
    )
}

/// The compact mixer (`compactMixer`). `rows` is the Audio Desk's row list
/// for the `compactRowsViewport`; `None` leaves it empty.
pub fn view<'a, M: Clone + 'a>(
    ctx: &ViewCtx<'a>,
    map: fn(Message) -> M,
    banner: Option<Element<'a, Message>>,
    rows: Option<Element<'a, M>>,
) -> Element<'a, M> {
    let skin = ctx.skin;
    let roles = skin.roles();
    let space = |value: f32| Length::Fixed(skin.metrics().space(value));
    let connected = ctx.audio_connected;
    let dot_color = if connected { roles.green } else { roles.red };
    let mut dot = Semantics::new("Rectangle", Role::Generic);
    dot.object_name = Some("compactConnectionDot".to_owned());
    dot.state.color = Some(SemanticColor::from_iced(dot_color));
    let mut header = Semantics::new("Item", Role::Group);
    header.object_name = Some("compactHeader".to_owned());
    let header: Element<'a, Message> = SemanticWidget::new(
        header,
        row![
            wordmark(
                ctx,
                "compactWordmark",
                COMPACT_WORDMARK_WIDTH,
                COMPACT_WORDMARK_HEIGHT,
            ),
            Space::new().width(space(8.0)),
            SemanticWidget::new(
                dot,
                chip(Space::new(), ChipKind::StatusDot(dot_color), skin),
            ),
            Space::new().width(space(5.0)),
            OmText::new(if connected { "connected" } else { "offline" }, skin)
                .role(TextRole::BodySmall)
                .elide(Elide::Right)
                .color(roles.text_secondary)
                .width(Length::Fill)
                .object_name("compactState"),
        ]
        .align_y(Alignment::Center)
        .height(Length::Fixed(COMPACT_HEADER_HEIGHT)),
    )
    .into();
    let rows = rows.unwrap_or_else(|| Space::new().width(Length::Fill).into());
    let mut viewport = Semantics::new("Item", Role::Group);
    viewport.object_name = Some("compactRowsViewport".to_owned());
    viewport.state.clip = true;
    let viewport: Element<'a, M> = SemanticWidget::new(viewport, rows).into();
    let inner = column![
        Space::new().height(space(10.0)),
        header.map(map),
        Space::new().height(space(12.0)),
        container(viewport).height(Length::Fill),
        Space::new().height(space(12.0)),
    ]
    .width(Length::Fill)
    .height(Length::Fill);
    let mut body = column![].width(Length::Fill).height(Length::Fill);
    // The banner's slot is always present.
    body = body.push(banner.map_or_else(super::empty, |banner| banner.map(map)));
    body = body.push(
        container(inner)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(super::horizontal(skin.metrics().space(14.0))),
    );
    let mut semantics = Semantics::new("XCompactMixer", Role::Group);
    semantics.object_name = Some(ids::COMPACT_VIEW.to_owned());
    // Focusable by the shell, not a Tab stop.
    semantics.focus = Some(FocusId(ids::COMPACT_VIEW.to_owned()));
    semantics.actions.focus = false;
    semantics.state.clip = true;
    SemanticWidget::new(semantics, body).into()
}

/// The recovery view (`tooSmallRecovery`); `height` is the view's height.
#[must_use]
pub fn recovery<'a>(
    ctx: &ViewCtx<'a>,
    banner: Option<Element<'a, Message>>,
    _height: f32,
) -> Element<'a, Message> {
    let skin = ctx.skin;
    let roles = skin.roles();
    let open_id = FocusId(ids::RECOVERY_OPEN_FULL.to_owned());
    let (mark, source) = match recovery_mark(skin) {
        Some(mark) => (mark, RECOVERY_MARK_SOURCE),
        // clone: the widget shares the fallback wordmark's handle.
        None => (ctx.logo.handle.clone(), ctx.logo.source.as_str()),
    };
    let status = if ctx.audio_connected {
        "AUDIOD · CONNECTED"
    } else {
        "AUDIOD · DISCONNECTED"
    };
    let hero = row![
        OmImage::new(mark, source)
            .object_name("recoveryMark")
            .width(RECOVERY_MARK_SIZE)
            .height(RECOVERY_MARK_SIZE),
        column![
            OmText::new("myXstream", skin)
                .role(TextRole::Subtitle)
                .bold()
                .color(roles.text_heading)
                .object_name("recoveryProduct"),
            OmSectionLabel::new(status, skin).object_name("recoveryStatus"),
        ]
        .spacing(skin.metrics().space(4.0)),
    ]
    .spacing(skin.metrics().space(12.0))
    .align_y(Alignment::Center);
    let content = column![
        hero,
        OmText::new(RECOVERY_TITLE, skin)
            .role(TextRole::Subtitle)
            .bold()
            .color(roles.text_heading)
            .align(Align::Center)
            .width(Length::Fill)
            .object_name("recoveryTitle"),
        OmButton::new(RECOVERY_ACTION, skin)
            .variant(ButtonVariant::Primary)
            .object_name(ids::RECOVERY_OPEN_FULL)
            .focus(open_id.clone(), ctx.focus.is_focused(&open_id)) // clone: the widget and the ring query each take the id.
            .ring_visible(ctx.focus.shows_ring(&open_id))
            .on_press(Message::RestoreWindow),
    ]
    .spacing(skin.metrics().space(12.0))
    .align_x(Alignment::Center)
    .width(Length::Fill);
    let centred = center(
        container(content)
            .width(Length::Fill)
            .padding(super::horizontal(RECOVERY_MARGIN)),
    );
    let mut body = column![].width(Length::Fill).height(Length::Fill);
    body = body.push(banner.unwrap_or_else(super::empty));
    body = body.push(centred);
    let mut semantics = Semantics::new("XRecovery", Role::Group);
    semantics.object_name = Some(ids::RECOVERY_VIEW.to_owned());
    // Focusable by the shell, not a Tab stop.
    semantics.focus = Some(FocusId(ids::RECOVERY_VIEW.to_owned()));
    semantics.actions.focus = false;
    semantics.state.clip = true;
    SemanticWidget::new(semantics, body).into()
}

#[cfg(test)]
#[path = "tests/recovery_mark_tests.rs"]
mod tests;
