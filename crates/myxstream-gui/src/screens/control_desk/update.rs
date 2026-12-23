//! The Control Desk reducer: messages, keys, live shortcuts, overlays and
//! drag cancellation, plus the footer it reports to the shell.
//! `reduce` holds control Desk message reduction.
//! `lifecycle` holds timers, restore flow and virtual-surface lifecycle methods.
//! `controls` holds action, edit, touch and colour control methods.
//! `footer` holds footer text, focus regions and landing-exit methods.
//! `keyboard` holds keyboard routing, activation and canvas roving methods.

use crate::models::shortcuts::FooterScope;
use crate::models::toasts::Severity;
use crate::platform::virtual_deck;
use crate::screens::shell::{
    AutoswitchActivity, ControlActivity, ControlActivityState, ControlFooter,
};

use super::view::swallow;
use super::{
    ACTION_SEARCH_FOCUS, APPEARANCE_CLEAR_FOCUS, APPEARANCE_CLEAR_IMAGE_FOCUS,
    APPEARANCE_COLOUR_FOCUS, APPEARANCE_FIT_FOCUS, APPEARANCE_IMAGE_FOCUS, AbsoluteOffset,
    ActionTab, AppearanceTarget, Arc, AtLeastOne, AuthoringResult, BTreeSet, BackgroundInput,
    BackgroundInputParts, CANVAS_FOCUS, CAROUSEL_RASTER_MAX_ATTEMPTS, CAROUSEL_RASTER_RETRY_DELAY,
    COMPACT_DRAWER_WIDTH, CONTROL_HEIGHT, CarouselEvent, CarouselRasterBatch,
    CarouselRasterFailure, CarouselRasterInputs, CarouselRasterRetry, CarouselStop, ClientError,
    ColorOrTheme, ColourEvent, ColourField, ColourOutcome, ColourPickerState, ContainerCommand,
    ControlDesk, ControlTimer, Controller, Cover, DELETE_FOCUS, DESK_FOCUS, DEVICE_SELECT_FOCUS,
    DIALOG_ACCEPT_FOCUS, DIALOG_CANCEL_FOCUS, DRAWER_BACK, DRAWER_DEVICE_PREFIX, DRAWER_PLUGINS,
    DRAWER_PREPARE, DRAWER_SETTINGS, DRAWER_TOGGLE, DeckCoreNotification, DeckKeyEvent,
    DeckLinkState, DeviceId, Dialog, DockMotion, Duration, EDIT_MENU_FOCUS, EditMenu,
    EditMenuEnablement, EditOp, Element, EntryId, FileDialogKind, Fit, FocusId, Generation, Key,
    KeyChord, KeyRoute, Length, LiveAction, MenuEvent, MenuState, Message, Named, Neutral, OmMenu,
    OmSolidSurface, OmTabs, Ordering, OverlayContent, OverlayEntry, OverlayKind, PAGE_DELETE_FOCUS,
    PAGE_MOVE_EARLIER_FOCUS, PAGE_MOVE_LATER_FOCUS, PANEL_TABS_FOCUS, PROFILE_SELECT_FOCUS,
    PROFILES_FOCUS, PageClearAppearance, PageSetAppearance, PageSetAppearanceParts, Patch, PathBuf,
    PendingNavigation, Placement, Point, RAIL_DIALS_FOCUS, RAIL_KEYS_FOCUS, ROOT, RailEvent,
    RailTab, RasterSource, Rectangle, Role, RootCtx, RouteSheet, RowKind, SAVE_AS_FOCUS,
    SAVE_AS_NAME_FOCUS, SELECT_WIDTH, SETUP_DWELL, SETUP_ENTRY_FOCUS, SETUP_FOCUS, SETUP_OPEN,
    SETUP_PRIMARY, SETUP_RESUME, STRIP_ZONE_PREFIX, SaveState, Screen, ScreenKey, SelectKind,
    Selection, SemanticWidget, Semantics, SettingsRequest, SetupChoice, SetupFlow, SetupOperation,
    SetupTarget, Size, Source, StripEvent, TOUCH_CHOICES, TOUCH_PICKER_WIDTH, TOUCH_ROWS,
    TOUCH_STRIP_FOCUS, Task, TouchChoice, TouchPicker, TreeEvent, UpdateSettings,
    UpdateSettingsParams, ViewCtx, VirtualSurfacePatch, action_row_focus, carousel_stop_id,
    container, deck_error_text, focused_carousel_stop, parse_drop_target, parse_fit, scratch,
    select_trigger, shown_deck_has_dials, shown_deck_has_infobar, strip_zone_index,
    touch_choice_of, touch_option_id, touch_source_id,
};
use myxstream_ipc::dto::audio::target::{ControlTarget, ControlTargetInput};
use myxstream_ipc::dto::deck::{backup, device};
use myxstream_ipc::types::ClientPath;
use myxstream_widgets::om::OmSurface;

impl ControlDesk {
    /// Render against the space the host actually gives the desk.
    pub(crate) fn view_for_size<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        window_size: Size,
    ) -> Element<'a, Message> {
        let sized = ViewCtx {
            window_size,
            ..*ctx
        };
        let cover = self.cover_for_view(&sized);
        let mut content = if !matches!(self.setup, SetupFlow::Inactive) {
            self.view_cover(cover, &sized)
        } else if cover.blocks_input() && self.carousel_scope.is_some() {
            iced::widget::stack![
                self.view_workbench(&sized),
                swallow(OmSolidSurface::new(
                    self.view_cover(cover, &sized),
                    sized.skin
                )),
            ]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        } else if cover.blocks_input() {
            self.view_cover(cover, &sized)
        } else {
            self.view_workbench(&sized)
        };
        if !matches!(self.setup, SetupFlow::Inactive) {
            let mut setup = Semantics::new("SetupFlow", Role::Group);
            setup.object_name = Some("controlSetupPane".to_owned());
            setup.name = Some("Deck set-up".to_owned());
            content = SemanticWidget::new(setup, content).into();
        }
        let mut semantics = Semantics::new("ControlDesk", Role::Group);
        semantics.object_name = Some(ROOT.to_owned());
        semantics.name = Some("Control Desk".to_owned());
        semantics.focus = Some(FocusId(DESK_FOCUS.to_owned()));
        OmSurface::new(
            SemanticWidget::new(
                semantics,
                container(content).width(Length::Fill).height(Length::Fill),
            ),
            sized.skin,
        )
        .into()
    }
}

impl Screen for ControlDesk {
    type Message = Message;

    fn update(&mut self, message: Message, ctx: &mut RootCtx<'_>) -> Task<Message> {
        self.place_before = self.place_inputs(ctx.window_size());
        let previous_error = self.error.clone(); // clone: compare the pre-reduction value after mutable dispatch.
        let task = self.reduce(message, ctx);
        self.settle_sidebars(ctx);
        let task = Task::batch([task, self.resume_deferred_setup_offer(ctx)]);
        if let Some(warning) = self.setup_disconnect_notice.take() {
            ctx.notify(
                "control-desk-setup-disconnected",
                "Control Desk",
                warning.clone(), // clone: the toast owns its text while the accessibility announcement borrows it below.
                Severity::Warning,
                false,
            );
            ctx.announce(&warning);
        }
        if self.error != previous_error && !self.error.is_empty() {
            ctx.notify(
                "control-desk-error",
                "Control Desk",
                self.error.clone(), // clone: the window notification owns the current daemon error.
                Severity::Error,
                false,
            );
        }
        self.refresh_footer(ctx);
        task
    }

    fn view<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        self.view_for_size(ctx, ctx.window_size)
    }

    fn semantics_root(&self) -> &'static str {
        ROOT
    }

    fn key(&mut self, route: KeyRoute, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let task = self.route(route, ctx);
        self.settle_sidebars(ctx);
        self.refresh_footer(ctx);
        task
    }

    fn pointer_enter(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let target = if self.cover.blocks_input() {
            FocusId(DESK_FOCUS.to_owned())
        } else {
            super::canvas_stop_focus(self.selection)
        };
        ctx.focus_control(target);
        Task::none()
    }

    fn shortcut(&mut self, action: LiveAction, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let task = self.live_action(action, ctx);
        self.settle_sidebars(ctx);
        self.refresh_footer(ctx);
        task
    }

    fn overlay<'a>(
        &'a self,
        entry: &OverlayEntry,
        ctx: &ViewCtx<'a>,
    ) -> Option<OverlayContent<'a, Message>> {
        if let Some(menu) = self
            .select_menu
            .as_ref()
            .filter(|menu| menu.entry == entry.id)
        {
            return Some(OverlayContent::new(
                Self::select_menu_view(menu, ctx),
                Placement::At(Point::ORIGIN),
            ));
        }
        if let Some(menu) = self
            .edit_menu
            .as_ref()
            .filter(|menu| menu.entry == entry.id)
        {
            return Some(OverlayContent::new(
                Self::edit_menu_view(menu, ctx),
                Placement::At(Point::ORIGIN),
            ));
        }
        if let Some(picker) = self
            .touch_picker
            .as_ref()
            .filter(|picker| picker.entry == entry.id)
        {
            return Some(OverlayContent::new(
                self.touch_picker_view(picker, ctx),
                Placement::At(Point::ORIGIN),
            ));
        }
        if let Some((state, _)) = self.colour.as_ref().filter(|(_, own)| *own == entry.id) {
            return Some(Self::colour_view(state, ctx));
        }
        let (dialog, own) = self.dialog.as_ref()?;
        (own == &entry.id).then(|| self.dialog_view(*dialog, entry, ctx))
    }

    fn overlay_dismissed(
        &mut self,
        entry: &EntryId,
        _reason: crate::models::overlay::DismissReason,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self
            .select_menu
            .as_ref()
            .is_some_and(|menu| &menu.entry == entry)
        {
            self.select_menu = None;
        }
        if self
            .edit_menu
            .as_ref()
            .is_some_and(|menu| &menu.entry == entry)
        {
            self.edit_menu = None;
        }
        if self
            .touch_picker
            .as_ref()
            .is_some_and(|picker| &picker.entry == entry)
        {
            self.touch_picker = None;
        }
        if self.colour.as_ref().is_some_and(|(_, own)| own == entry) {
            self.colour = None;
            return Task::none();
        }
        let dismissed = self
            .dialog
            .as_ref()
            .filter(|(_, own)| own == entry)
            .map(|(dialog, _)| *dialog);
        let Some(dialog) = dismissed else {
            return Task::none();
        };
        self.dialog = None;
        ctx.shortcut_state().control_modal_open = false;
        match dialog {
            Dialog::PageBackground => self.appearance_closed(ctx),
            _ => Task::none(),
        }
    }

    fn drag_cancelled(
        &mut self,
        _reason: myxstream_widgets::drag::CancelReason,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        self.carousel.set_hold(None, ctx.now());
        self.carousel.track_drag_hover(None, ctx.now());
        ctx.cancel_control(ControlTimer::Hold);
        self.ctrl_held = false;
        self.control_drag = None;
        self.action_drag = None;
        self.container_drag = None;
        self.pending_cross_move = None;
        self.pending_drop_refusal = None;
        self.drag_refused = false;
        self.part_motion = super::PartMotion::default();
        ctx.drag().clear_return();
        self.refresh_footer(ctx);
        Task::none()
    }

    fn file_chosen(
        &mut self,
        kind: FileDialogKind,
        path: Option<PathBuf>,
        _ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if kind == FileDialogKind::RestoreDeviceBackup {
            let Some(path) = path else {
                return Task::none();
            };
            return Task::perform(
                async move {
                    scratch::client_path_for_read(&path)
                        .await
                        .map_err(|error| error.to_string())
                },
                Message::SetupRestorePath,
            );
        }
        if kind == FileDialogKind::ImportProfile {
            let Some(path) = path else {
                return Task::none();
            };
            return Task::perform(
                async move {
                    scratch::client_path_for_read(&path)
                        .await
                        .map_err(|error| error.to_string())
                },
                Message::SetupImportPath,
            );
        }
        if kind != FileDialogKind::PageBackgroundImage {
            return Task::none();
        }
        let Some(path) = path else {
            return Task::none();
        };
        Task::perform(
            async move {
                scratch::client_path_for_read(&path)
                    .await
                    .map_err(|error| error.to_string())
            },
            Message::AppearancePath,
        )
    }
}

mod controls;
mod footer;
mod keyboard;
mod lifecycle;
mod reduce;

/// The pointer presses on the workbench outside the actions panel.
const fn pressed_outside_panel(message: &Message) -> bool {
    matches!(
        message,
        Message::PressedMain
            | Message::Key(_, DeckKeyEvent::Tapped | DeckKeyEvent::ContextRequested(_))
            | Message::Strip(
                StripEvent::Tapped(_)
                    | StripEvent::ContextRequested { .. }
                    | StripEvent::BackgroundRequested(_)
            )
            | Message::Carousel(
                CarouselEvent::Neighbour(_)
                    | CarouselEvent::Chip(_)
                    | CarouselEvent::Adjacent(_)
                    | CarouselEvent::AddPage
                    | CarouselEvent::MoveEarlier
                    | CarouselEvent::DeletePage
                    | CarouselEvent::MoveLater
            )
            | Message::OpenDeviceSelect(_)
            | Message::OpenProfileSelect(_)
            | Message::OpenSaveAs
            | Message::RequestDeleteProfile
            | Message::OpenProfilesScreen
            | Message::CopySelection
            | Message::Paste
            | Message::RequestRemove
            | Message::Undo
    )
}

/// The captured front is visual evidence only. Its controls describe the
/// preceding deck and must never act while the logical selection already
/// describes the target deck.
const fn deck_switch_front_input(message: &Message) -> bool {
    matches!(
        message,
        Message::Carousel(_)
            | Message::Key(_, _)
            | Message::Strip(_)
            | Message::Infobar(_)
            | Message::Rail(_)
            | Message::PressedMain
            | Message::PointerReleased
            | Message::OpenProfileSelect(_)
            | Message::OpenEditMenu(_)
            | Message::OpenSaveAs
            | Message::RequestDeleteProfile
            | Message::RequestRemove
            | Message::Undo
            | Message::CopySelection
            | Message::Paste
            | Message::ActionsTab(_)
            | Message::ActionTree(_)
            | Message::AssignHighlighted
            | Message::TouchStripChosen(_)
            | Message::ClearAppearance
            | Message::AppearanceFit(_)
            | Message::OpenColourPicker
            | Message::ClearAppearanceImage
            | Message::ChooseAppearanceImage
            | Message::ApplyAppearance
    )
}
