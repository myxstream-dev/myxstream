//! The control editor's live-configuration area.
//!
//! The editor embeds [`live_configuration`] where its plugin
//! route's **Configure action…** row is and maps the [`Request`]s to its
//! own message, which calls `RootCtx::live_configuration`. While the helper
//! window exists the area reads **Live configuration open**
//! (activating the text presents the window); when no helper window
//! exists after a failure it reads **Property Inspector host unavailable**
//! with **Retry** and **Close**. Primitives and `ctx.skin` only (screens
//! never style).

use iced::widget::row;
use iced::{Alignment, Element};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::om::{ButtonVariant, OmButton};
use myxstream_widgets::semantics::{Role, SemanticWidget, Semantics};
use myxstream_widgets::text::OmText;

use super::{EditorHostState, Request};
use crate::app::ViewCtx;

/// The area's semantic object name.
pub const AREA: &str = "liveConfiguration";
/// Its text's object name.
pub const AREA_TEXT: &str = "liveConfigurationText";
/// The Close button's object name and focus id.
pub const AREA_CLOSE: &str = "liveConfigurationClose";
/// The Retry button's object name and focus id.
pub const AREA_RETRY: &str = "liveConfigurationRetry";

/// The exact editor-area copy while the helper window exists.
pub const LIVE_CONFIGURATION_OPEN: &str = "Live configuration open";
/// The unavailable copy.
pub const HOST_UNAVAILABLE: &str = "Property Inspector host unavailable";
/// Launch diagnostics (editor state inventory, live-configuration-open).
pub(super) const HELPER_MISSING: &str = "A usable myxstream-inspector program is missing. Reinstall the myXstream packages, then retry.";
pub(super) const HELPER_START_FAILED: &str = "The myxstream-inspector program could not start. Reinstall the myXstream packages, then retry.";
/// The buttons.
pub const CLOSE: &str = "Close";
pub const RETRY: &str = "Retry";

/// The area, or `None` while no host exists and nothing failed (the editor
/// then shows **Configure action…**). `on` maps the area's requests to the
/// caller's message.
pub fn live_configuration<'a, M: Clone + 'a>(
    ctx: &ViewCtx<'a>,
    on: impl Fn(Request) -> M,
) -> Option<Element<'a, M>> {
    let skin = ctx.skin;
    let button = |label: &'static str, id: &'static str, request: Request| {
        let focus = FocusId(id.to_owned());
        OmButton::new(label, skin)
            .variant(ButtonVariant::Secondary)
            .object_name(id)
            // clone: the widget and the ring query each take the id.
            .focus(focus.clone(), ctx.focus.is_focused(&focus))
            .ring_visible(ctx.focus.shows_ring(&focus))
            .on_press(on(request))
    };
    let content: Element<'a, M> = match ctx.inspector {
        EditorHostState::Closed => return None,
        EditorHostState::Opening | EditorHostState::LiveConfigurationOpen => {
            OmButton::new(LIVE_CONFIGURATION_OPEN, skin)
                .variant(ButtonVariant::Link)
                .object_name(AREA_TEXT)
                .focus(
                    FocusId(AREA_TEXT.to_owned()),
                    ctx.focus.is_focused(&FocusId(AREA_TEXT.to_owned())),
                )
                .ring_visible(ctx.focus.shows_ring(&FocusId(AREA_TEXT.to_owned())))
                .on_press(on(Request::Present))
                .into()
        }
        EditorHostState::Unavailable => row![
            OmText::new(ctx.inspector_refusal.unwrap_or(HOST_UNAVAILABLE), skin)
                .object_name(AREA_TEXT)
                .shrink_in_row()
                .wrap(myxstream_widgets::text::Wrap::Word),
            button(RETRY, AREA_RETRY, Request::Retry),
            button(CLOSE, AREA_CLOSE, Request::Close),
        ]
        .spacing(skin.metrics().space(8.0))
        .align_y(Alignment::Center)
        .into(),
    };
    let mut semantics = Semantics::new("XLiveConfiguration", Role::Group);
    semantics.object_name = Some(AREA.to_owned());
    Some(SemanticWidget::new(semantics, content).into())
}
