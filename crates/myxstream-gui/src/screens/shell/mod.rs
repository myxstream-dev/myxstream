//! The shell:
//! the window's own chrome around the desks.
//!
//! - [`header`]: `XHeader` (wordmark, desk tabs, connection dot and
//!   context, `? Keys`, `Settings`), hidden in compact and recovery;
//! - the store banner ([`banner`]) under the header, or first in
//!   the compact or recovery view;
//! - the desk body between header and footer (the Audio or Control Desk's
//!   view, handed in by the root);
//! - [`footer`]: `XFooter` (hint and activity);
//! - [`compact`]: the compact mixer frame and the recovery view;
//! - the audio error toast (z 95);
//! - [`reference`]: the keyboard reference overlay;
//! - the Settings opener (the sheet is its own screen, opened here as its
//!   overlay entry `settingsSheet`).
//!
//! Root state the shell reads: the workspace and layout, the link mirrors,
//! the toasts, the overlay stack and the focus model ([`ViewCtx`]), plus the
//! desks' footer reports ([`FooterState`], `RootCtx::footer`). The root
//! calls two hooks besides the [`Screen`] trait: [`Shell::layout_changed`]
//! (focus memory across compact and recovery) and
//! [`Shell::links_changed`] (the banner's live region).
//!
//! The screen never styles: it composes `myxstream-widgets`
//! primitives with `ctx.skin`; its layout distances are `Metrics::space`
//! or named layout constants.

pub mod banner;
pub mod compact;
pub mod footer;
pub mod header;
pub mod mount;
pub mod reference;

#[cfg(test)]
mod tests;

use iced::keyboard::Key;
use iced::keyboard::key::Named;
use iced::widget::{Column, Space, column, container, row, stack};
use iced::{Element, Length, Padding, Task};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::om::{DialogDismiss, OmChip, OmImage, OmTabs, OmToast, ToastStatus};
use myxstream_widgets::semantics::{Node, SemanticTree};
use myxstream_widgets::style::ChipKind;
use myxstream_widgets::theme::Skin;

pub use footer::{AudioHint, ControlFooter, FooterState, InspectorPane, OutputTab};
pub(crate) use footer::{
    AutoswitchActivity, ControlActivity, ControlActivityState, TransitionOpacity,
};

use crate::app::{CollectSemantics, Layout, RootCtx, ViewCtx, Workspace};
use crate::models::overlay::{DismissReason, EntryId, OverlayEntry, OverlayKind};
use crate::models::shortcuts::LiveAction;
use crate::models::toasts::Severity;
use crate::screens::{KeyRoute, OverlayContent, Screen, ScreenKey};

/// The object names and focus ids the shell renders.
pub mod ids {
    /// `headerTabs`.
    pub const HEADER_TABS: &str = "headerTabs";
    /// `headerKeys`.
    pub const HEADER_KEYS: &str = "headerKeys";
    /// `headerSettings`.
    pub const HEADER_SETTINGS: &str = "headerSettings";
    /// `compactOpenFull`.
    pub const COMPACT_OPEN_FULL: &str = "compactOpenFull";
    /// `openFullButton`.
    pub const RECOVERY_OPEN_FULL: &str = "openFullButton";
    /// `referenceHeaderClose`.
    pub const REFERENCE_CLOSE: &str = "referenceHeaderClose";
    /// `keyboardReferenceScroller`.
    pub const REFERENCE_SCROLLER: &str = "keyboardReferenceScroller";
    /// `compactMixer`: focused on entering compact.
    pub const COMPACT_VIEW: &str = "compactMixer";
    /// `tooSmallRecovery`: focused on entering recovery.
    pub const RECOVERY_VIEW: &str = "tooSmallRecovery";
    /// `audioDesk`: the Audio Desk body's focus anchor,
    /// focused when no remembered control remains.
    pub const AUDIO_DESK: &str = "audioDesk";
    /// `settingsSheet`: the Settings sheet, opened here.
    pub const SETTINGS_SHEET: &str = "settingsSheet";
    /// `routeId: "application.settings"`.
    pub const SETTINGS_ROUTE: &str = "application.settings";
}

/// `errorToast`'s margins (`anchors.margins: 16`).
pub const TOAST_MARGIN: f32 = 16.0;
/// The full Audio Desk toolbar's one-row height: 28 px controls plus its
/// 8 px top and bottom insets.
/// The one-row toolbar applies at the working minimum.
const FULL_TOOLBAR_HEIGHT: f32 = 44.0;

/// Notifications begin one outer gutter below the last full-layout header
/// row, aligned just inside the matrix/inspector content region.
pub const FULL_NOTIFICATION_TOP: f32 =
    FRAME_INSET + header::HEIGHT + FULL_TOOLBAR_HEIGHT + TOAST_MARGIN;

/// Compact notifications start one gutter below the compact header and its
/// surrounding 10/12 px row insets.
pub const COMPACT_NOTIFICATION_TOP: f32 =
    FRAME_INSET + 10.0 + compact::COMPACT_HEADER_HEIGHT + 12.0 + TOAST_MARGIN;

/// The two desks' views, in their fixed places (the root hands them in;
/// an unregistered desk is an empty `Space`).
pub struct Desks<'a, M> {
    pub audio: Element<'a, M>,
    pub control: Element<'a, M>,
}

impl<M> std::fmt::Debug for Desks<'_, M> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Desks").finish_non_exhaustive()
    }
}

/// An empty slot: keeps the tree's shape where a part is absent.
pub(crate) fn empty<'a, M: 'a>() -> Element<'a, M> {
    Space::new().into()
}

/// The shell's messages.
#[derive(Clone, Debug)]
pub enum Message {
    /// A header tab was activated (click, or Alt+←/→ on the strip).
    SelectDesk(String),
    /// `? Keys`.
    KeysPressed,
    /// `Settings`.
    SettingsPressed,
    /// `Open full` / `Open full window`.
    OpenFull,
    /// The recovery view asks for the wide layout's minimum floating size.
    RestoreWindow,
    /// The reference's Close.
    ReferenceClose,
    /// The reference dialogue asked to close (Escape).
    ReferenceDismissed(DialogDismiss),
    /// The toast's ✕.
    ToastDismissed(u64),
    /// The turn after the window left compact or recovery on the Audio
    /// workspace: restore the remembered desk focus.
    RestoreDeskFocus(SemanticTree),
}

/// The shell's own state: the focus to return to after compact or
/// recovery, and the banner entry the live region last spoke.
#[derive(Debug, Default)]
pub struct Shell {
    /// `audioReturnFocus`.
    audio_return_focus: Option<FocusId>,
    /// The banner's first entry when it was last announced.
    announced: Option<String>,
    /// Segment cursor while the header's single Tab stop owns focus. It is
    /// independent of the selected desk until Space/Return activates it.
    header_segment: Option<Workspace>,
}

/// The one place the shell builds an [`OmChip`].
pub(crate) fn chip<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    kind: ChipKind,
    skin: &'a Skin,
) -> Element<'a, M> {
    OmChip::new(content, kind, skin).into()
}

/// A shell wordmark backed by the logo handle prepared when the skin loaded.
pub(crate) fn wordmark<'a>(
    ctx: &ViewCtx<'_>,
    object_name: &str,
    width: f32,
    height: f32,
) -> OmImage<'a> {
    OmImage::new(
        ctx.logo.handle.clone(), // clone: preserves the prebuilt renderer cache id.
        ctx.logo.source.clone(), // clone: the semantic node owns the logical source.
    )
    .object_name(object_name)
    .width(width)
    .height(height)
}

/// The content's inset from the window edge (`anchors.margins: 2` on the
/// header, footer, desks, compact and recovery views), so content never
/// sits under the 2 px frame.
pub const FRAME_INSET: f32 = 2.0;

/// Equal left and right padding of `value`.
#[must_use]
pub fn horizontal(value: f32) -> Padding {
    Padding::ZERO.left(value).right(value)
}

/// Whether `id` is a control the shell renders outside overlays (and so
/// stays shown whichever desk is).
#[must_use]
pub fn shell_owned(id: &FocusId) -> bool {
    [
        ids::HEADER_TABS,
        ids::HEADER_KEYS,
        ids::HEADER_SETTINGS,
        ids::COMPACT_OPEN_FULL,
        ids::RECOVERY_OPEN_FULL,
        ids::COMPACT_VIEW,
        ids::RECOVERY_VIEW,
    ]
    .contains(&id.0.as_str())
}

/// Finds a node by its focus id.
fn find_focus<'t>(nodes: &'t [Node], id: &FocusId) -> Option<&'t Node> {
    nodes.iter().find_map(|node| {
        if node.semantics.focus.as_ref() == Some(id) {
            Some(node)
        } else {
            find_focus(&node.children, id)
        }
    })
}

impl Shell {
    /// The window body: the header, banner,
    /// both desks and footer, with the compact mixer (and the Audio Desk's
    /// `compact_rows`) or the recovery view over them when the window is
    /// small. The notification stack is [`Self::toasts`], the app's top
    /// layer.
    ///
    /// The tree keeps one shape whatever the layout, the banner or the
    /// toast: every slot is always present, an absent
    /// part as an empty `Space`, so a desk's widget state (a field's iced
    /// focus, a scroll offset) never moves to another tree position. Both
    /// desks stay mounted ([`mount::Mounted`]); only the workspace's desk
    /// is drawn and interactive, and neither is while the window is small.
    pub fn frame<'a, M: Clone + 'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        map: fn(Message) -> M,
        desks: Desks<'a, M>,
        compact_rows: Option<Element<'a, M>>,
    ) -> Element<'a, M> {
        let inset = FRAME_INSET;
        let small = ctx.layout.audio_small();
        let header: Element<'a, M> = if small {
            empty()
        } else {
            header::view(ctx, self.header_segment.unwrap_or(ctx.workspace)).map(map)
        };
        let footer: Element<'a, M> = if small {
            empty()
        } else {
            footer::view(ctx).map(map)
        };
        let shown = |workspace| !small && ctx.workspace == workspace;
        let full: Element<'a, M> = column![
            header,
            container(stack![
                mount::Mounted::new(desks.audio, shown(Workspace::Audio)),
                mount::Mounted::new(desks.control, shown(Workspace::Control)),
            ])
            .width(Length::Fill)
            .height(Length::Fill),
            footer,
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into();
        let small_view: Element<'a, M> = match ctx.layout {
            Layout::Recovery => {
                let height = (ctx.window_size.height - 2.0 * inset).max(0.0);
                compact::recovery(ctx, None, height).map(map)
            }
            Layout::Compact => compact::view(ctx, map, None, compact_rows),
            Layout::Full => empty(),
        };
        container(stack![full, small_view])
            .padding(inset)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    /// The shell notification stack.
    /// The app stacks it above the window body, the frame and the overlay
    /// host, so a toast is never covered or dimmed
    /// by Settings or a dialogue and its ✕ always takes the click. With no
    /// toast it is an empty layer, so the tree keeps one shape.
    pub fn toasts<'a, M: Clone + 'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        map: fn(Message) -> M,
    ) -> Element<'a, M> {
        let skin = ctx.skin;
        let mut notices = Column::new().spacing(skin.metrics().space(8.0));
        for (index, notice) in ctx.toasts.visible().iter().enumerate() {
            let status = match notice.severity {
                Severity::Error => ToastStatus::Error,
                Severity::Warning => ToastStatus::Warning,
                Severity::Info => ToastStatus::Neutral,
            };
            let object = if notice.source == "store-health" {
                "storeBanner".to_owned()
            } else if index == 0 && notice.source == "audio" {
                "errorToast".to_owned()
            } else {
                format!("notificationToast:{}", notice.generation)
            };
            let toast: Element<'a, Message> = OmToast::new(notice.title.as_str(), skin)
                .status(status)
                .detail(notice.text.as_str())
                .object_name(object)
                .on_dismiss(Message::ToastDismissed(notice.generation))
                .into();
            // The card captures press and release
            // across its bounds, so a click on it never reaches Settings'
            // scrim or anything else beneath the top layer.
            notices = notices.push(iced::widget::opaque(toast.map(map)));
        }
        if ctx.toasts.visible().is_empty() {
            empty()
        } else {
            // Top-right of content, one gutter below the
            // final header/toolbar row, newest first.
            let top = match ctx.layout {
                Layout::Full => FULL_NOTIFICATION_TOP,
                Layout::Compact => COMPACT_NOTIFICATION_TOP,
                // The recovery product/status hero is centred with the
                // short title/action group. Its lower edge plus the outer
                // gutter lands at the window's vertical midpoint.
                Layout::Recovery => ctx.window_size.height / 2.0,
            };
            column![
                Space::new().height(Length::Fixed(top)),
                row![
                    Space::new().width(Length::Fill),
                    notices,
                    Space::new().width(Length::Fixed(TOAST_MARGIN)),
                ],
                Space::new().height(Length::Fill),
            ]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        }
    }

    /// The window layout changed (`onAudioSmallChanged`).
    /// Entering compact or recovery remembers an Audio Desk control that
    /// had focus and focuses the compact or recovery view; leaving them on
    /// the Audio workspace restores that control on the next turn, or the
    /// desk body; leaving them on the Control workspace restores nothing.
    pub fn layout_changed(&mut self, previous: Layout, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let now = ctx.layout();
        if previous.audio_small() == now.audio_small() {
            return Task::none();
        }
        if now.audio_small() {
            // `belongsTo(activeFocusItem, audioDeskBody)`: on the Audio
            // workspace with no overlay open, a focused control the shell
            // does not own is the Audio Desk's.
            let in_desk = ctx.workspace() == Workspace::Audio && ctx.overlays().is_empty();
            self.audio_return_focus = ctx
                .focus()
                .focused()
                .filter(|id| in_desk && !shell_owned(id))
                .cloned(); // clone: the shell keeps the id to restore.
            let view = if now == Layout::Recovery {
                ids::RECOVERY_VIEW
            } else {
                ids::COMPACT_VIEW
            };
            ctx.focus().focus(FocusId(view.to_owned()));
            return Task::none();
        }
        if ctx.workspace() == Workspace::Audio {
            CollectSemantics::task().map(Message::RestoreDeskFocus)
        } else {
            self.audio_return_focus = None;
            Task::none()
        }
    }

    /// A link event was applied: speak the banner when it appears or its
    /// first entry changes.
    /// `banner` is [`banner::from_models`] over the root's mirrors.
    pub fn links_changed(&mut self, banner: Option<banner::Banner>, ctx: &mut RootCtx<'_>) {
        match banner {
            Some(banner) if self.announced.as_deref() != Some(banner.first.as_str()) => {
                self.announced = Some(banner.first);
                ctx.announce(banner.text);
            }
            Some(_) => {}
            None => self.announced = None,
        }
    }

    /// `?` or `? Keys`: open the reference, or close it if open
    /// (`keyboardReference.opened = !opened`).
    fn toggle_reference(opener: Option<FocusId>, ctx: &mut RootCtx<'_>) {
        let entry = EntryId::new(reference::ENTRY);
        if ctx.overlays().contains(&entry) {
            ctx.close_overlay(entry);
        } else {
            let _opened = ctx.open_overlay(reference::entry(opener));
        }
    }

    /// `Settings`: the Settings sheet, with the header button as its opener.
    fn open_settings(ctx: &mut RootCtx<'_>) {
        let entry = OverlayEntry::new(
            EntryId::new(ids::SETTINGS_SHEET),
            ScreenKey::Settings,
            OverlayKind::Dialog,
        )
        .route(ids::SETTINGS_ROUTE)
        .opener(
            Some(FocusId(ids::HEADER_SETTINGS.to_owned())),
            Some(ids::HEADER_SETTINGS.to_owned()),
        );
        let _opened = ctx.open_overlay(entry);
    }

    /// A header tab, by value (`onDeskRequested`).
    fn select_desk(value: &str, ctx: &mut RootCtx<'_>) {
        match value {
            "audio" => ctx.select_workspace(Workspace::Audio),
            "control" => ctx.select_workspace(Workspace::Control),
            _ => {}
        }
    }

    /// `restoreFocus` after compact.
    fn restore_desk_focus(&mut self, tree: &SemanticTree, ctx: &mut RootCtx<'_>) {
        let remembered = self.audio_return_focus.take();
        // A turn that arrives after the window went small again, or after
        // a switch to the Control Desk, restores nothing (only the Audio
        // workspace restores).
        if ctx.layout().audio_small() || ctx.workspace() != Workspace::Audio {
            return;
        }
        let node = remembered
            .as_ref()
            .and_then(|id| find_focus(&tree.roots, id))
            .filter(|node| node.semantics.state.visible && node.semantics.state.enabled);
        let text_input =
            node.is_some_and(|node| crate::models::focus::is_text_entry(node.semantics.role));
        match remembered.filter(|_| node.is_some()) {
            Some(id) if text_input => ctx.focus_text_input(id),
            Some(id) => ctx.focus().focus(id),
            None => ctx.focus().focus(FocusId(ids::AUDIO_DESK.to_owned())),
        }
    }
}

impl Screen for Shell {
    type Message = Message;

    fn update(&mut self, message: Message, ctx: &mut RootCtx<'_>) -> Task<Message> {
        match message {
            Message::SelectDesk(value) => {
                self.header_segment = match value.as_str() {
                    "audio" => Some(Workspace::Audio),
                    "control" => Some(Workspace::Control),
                    _ => None,
                };
                Self::select_desk(&value, ctx);
            }
            Message::KeysPressed => {
                Self::toggle_reference(Some(FocusId(ids::HEADER_KEYS.to_owned())), ctx);
            }
            Message::SettingsPressed => Self::open_settings(ctx),
            Message::OpenFull => ctx.open_full_window(),
            Message::RestoreWindow => ctx.restore_window(),
            Message::ReferenceClose => ctx.close_overlay(EntryId::new(reference::ENTRY)),
            Message::ReferenceDismissed(reason) => {
                // An outside click does not dismiss; Escape closes.
                if reason == DialogDismiss::Escape
                    && ctx.overlays().top_id() == Some(&EntryId::new(reference::ENTRY))
                {
                    ctx.close_overlay(EntryId::new(reference::ENTRY));
                }
            }
            Message::ToastDismissed(generation) => ctx.toasts().dismissed(generation),
            Message::RestoreDeskFocus(tree) => self.restore_desk_focus(&tree, ctx),
        }
        Task::none()
    }

    /// The frame with no desk content; the root draws [`Shell::frame`]
    /// with the visible desk instead.
    fn view<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        let identity: fn(Message) -> Message = std::convert::identity;
        let desks = Desks {
            audio: empty(),
            control: empty(),
        };
        self.frame(ctx, identity, desks, None)
    }

    fn semantics_root(&self) -> &'static str {
        "appHeader"
    }

    fn key(&mut self, route: KeyRoute, ctx: &mut RootCtx<'_>) -> Task<Message> {
        match route {
            KeyRoute::Activate { target: id, .. } => match id.0.as_str() {
                ids::HEADER_TABS => {
                    let workspace = self.header_segment.unwrap_or(ctx.workspace());
                    ctx.select_workspace(workspace);
                }
                ids::HEADER_KEYS => Self::toggle_reference(Some(id), ctx),
                ids::HEADER_SETTINGS => Self::open_settings(ctx),
                ids::COMPACT_OPEN_FULL => ctx.open_full_window(),
                ids::RECOVERY_OPEN_FULL => ctx.restore_window(),
                ids::REFERENCE_CLOSE => ctx.close_overlay(EntryId::new(reference::ENTRY)),
                // The strip is one Tab stop and takes no activation key of
                // its own. Each tab is an
                // activation-only anchor: an accessibility click on it is
                // the tab's `activated(value)`.
                _ => {
                    let strip = FocusId(ids::HEADER_TABS.to_owned());
                    if let Some(value) = OmTabs::<Message>::tab_value(&strip, &id) {
                        Self::select_desk(value, ctx);
                    }
                }
            },
            KeyRoute::Key {
                chord,
                focused: Some(focused),
            } => match (focused.0.as_str(), &chord.key) {
                // The page shortcuts stood down (an overlay, a
                // Control modal or a text field), so the strip takes the
                // key as `OmTabs.Keys.onPressed` would: the neighbour,
                // clamped.
                (ids::HEADER_TABS, Key::Named(named @ (Named::ArrowLeft | Named::ArrowRight)))
                    if !chord.modifiers.control() && !chord.modifiers.logo() =>
                {
                    let workspace = if *named == Named::ArrowLeft {
                        Workspace::Audio
                    } else {
                        Workspace::Control
                    };
                    if chord.modifiers.alt() {
                        self.header_segment = Some(workspace);
                        ctx.select_workspace(workspace);
                    } else if chord.modifiers.is_empty() {
                        self.header_segment = Some(workspace);
                    }
                }
                (ids::HEADER_TABS, Key::Character(number))
                    if chord.modifiers.is_empty() && (number == "1" || number == "2") =>
                {
                    let workspace = if number == "1" {
                        Workspace::Audio
                    } else {
                        Workspace::Control
                    };
                    self.header_segment = Some(workspace);
                    ctx.select_workspace(workspace);
                }
                (ids::REFERENCE_SCROLLER, Key::Named(named))
                    if !chord.modifiers.alt()
                        && !chord.modifiers.control()
                        && !chord.modifiers.logo() =>
                {
                    let height = ctx.window_size().height;
                    return reference::scroll_task(*named, height).unwrap_or_else(Task::none);
                }
                _ => {}
            },
            KeyRoute::Roved { .. }
            | KeyRoute::Mnemonic { .. }
            | KeyRoute::Escape
            | KeyRoute::Key { focused: None, .. }
            | KeyRoute::SetValue { .. } => {}
        }
        Task::none()
    }

    fn shortcut(&mut self, action: LiveAction, ctx: &mut RootCtx<'_>) -> Task<Message> {
        match action {
            LiveAction::ToggleKeyboardReference => {
                // The opener is the active focus item (the default).
                Self::toggle_reference(None, ctx);
            }
            LiveAction::AudioSettings => Self::open_settings(ctx),
            _ => {}
        }
        Task::none()
    }

    fn overlay<'a>(
        &'a self,
        entry: &OverlayEntry,
        ctx: &ViewCtx<'a>,
    ) -> Option<OverlayContent<'a, Message>> {
        (entry.id.as_str() == reference::ENTRY).then(|| reference::view(ctx))
    }

    fn overlay_dismissed(
        &mut self,
        _entry: &EntryId,
        _reason: DismissReason,
        _ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        // The reference's open state is the overlay stack's: nothing to drop.
        Task::none()
    }
}
