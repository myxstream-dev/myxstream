//! Action, edit, touch and colour control methods.

use super::{
    ActionTab, AppearanceTarget, BackgroundInput, BackgroundInputParts, ColourEvent, ColourField,
    ColourOutcome, ColourPickerState, ContainerCommand, ControlDesk, DeckKeyEvent, Dialog,
    EDIT_MENU_FOCUS, EditMenu, EditMenuEnablement, EditOp, EntryId, FocusId, MenuEvent, MenuState,
    Message, OverlayEntry, OverlayKind, PANEL_TABS_FOCUS, PageClearAppearance, PageSetAppearance,
    PageSetAppearanceParts, PendingNavigation, Rectangle, RootCtx, ScreenKey, Selection, Source,
    StripEvent, TOUCH_CHOICES, TOUCH_STRIP_FOCUS, Task, TouchChoice, TouchPicker, touch_option_id,
    touch_source_id,
};
use crate::screens::control_desk::{
    CONTAINER_ADD_FOCUS, ContainerTrayLayout, EditMenuTarget, PaletteChoice, Scope,
    shown_palette_choice,
};

impl ControlDesk {
    /// `openActionsPanel(tab, focus)`: the header tab takes focus, with the ring only after
    /// keyboard input.
    pub(in crate::screens::control_desk) fn open_actions(
        &mut self,
        tab: ActionTab,
        pointer: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if ctx.drag().is_dragging() {
            return Task::none();
        }
        if self.pinned.is_some()
            && (ctx.window_size().width < 1_400.0
                || self.editor_status.invalid
                || self.editor_status.awaiting_echo)
        {
            return self.request_navigation(PendingNavigation::Actions { tab, pointer }, ctx);
        }
        self.open_actions_now(tab, pointer, ctx);
        Task::none()
    }

    pub(in crate::screens::control_desk) fn open_actions_now(
        &mut self,
        tab: ActionTab,
        pointer: bool,
        ctx: &mut RootCtx<'_>,
    ) {
        // Below 1400 px the side editor and the
        // open actions panel exclude each other. The tray remains open.
        if ctx.window_size().width < 1_400.0 {
            self.release_editor_for_actions = self.pinned.is_some();
            self.pinned = None;
        }
        if self.action_tab != tab {
            self.clear_action_picker();
        }
        self.action_tab = tab;
        self.rebuild_action_tree(ctx);
        if pointer {
            ctx.focus().pointer_used();
        } else {
            ctx.focus().keyboard_used();
        }
        ctx.focus_control(FocusId(PANEL_TABS_FOCUS.to_owned()));
    }

    /// Closes the actions panel: focus returns to the selected slot.
    pub(super) fn close_actions(&mut self, ctx: &mut RootCtx<'_>) {
        self.fold_actions(ctx);
        self.focus_after_actions_closed(ctx);
    }

    /// Returns the actions panel to its rail, and below 1400 px the editor
    /// it released to its column, without moving keyboard focus.
    pub(super) fn fold_actions(&mut self, ctx: &mut RootCtx<'_>) {
        self.action_tab = ActionTab::Closed;
        self.clear_action_picker();
        let restore = (ctx.window_size().width < 1_400.0 && self.release_editor_for_actions)
            .then(|| {
                self.container_tray
                    .as_ref()
                    .map(|tray| (tray.parent, tray.selected))
            })
            .flatten();
        self.release_editor_for_actions = false;
        if let Some((parent, selected)) = restore {
            if let Some(index) = selected {
                self.pin_container_child(index, ctx);
            } else {
                self.pin(parent, ctx);
            }
        }
    }

    /// Where focus goes when the actions panel closes: the selected slot,
    /// unless a drag owns the pointer.
    pub(super) fn focus_after_actions_closed(&self, ctx: &mut RootCtx<'_>) {
        if self.action_drag.is_none() && self.control_drag.is_none() {
            ctx.focus_control(crate::screens::control_desk::canvas_stop_focus(
                self.selection,
            ));
        }
    }

    pub(super) fn key_event(
        &mut self,
        selection: Selection,
        event: DeckKeyEvent,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        match event {
            DeckKeyEvent::Hovered(_) => Task::none(),
            DeckKeyEvent::Tapped => {
                ctx.focus().pointer_used();
                let target = crate::screens::control_desk::canvas_stop_focus(selection);
                ctx.focus_control(target);
                self.activate_slot(selection, false, ctx)
            }
            DeckKeyEvent::Activated => {
                ctx.focus().keyboard_used();
                self.activate_slot(selection, true, ctx)
            }
            DeckKeyEvent::ContextRequested(anchor) => self.request_navigation(
                PendingNavigation::Slot {
                    selection,
                    menu: Some(anchor),
                },
                ctx,
            ),
            DeckKeyEvent::FocusMove {
                horizontal,
                vertical,
            } => self.rove(horizontal, vertical, ctx),
            DeckKeyEvent::PageRequested(delta) => {
                self.carousel_adjacent(delta, Source::Keyboard, ctx)
            }
            DeckKeyEvent::DragFinished => self.finish_drag(ctx),
            DeckKeyEvent::DragStarted {
                origin, position, ..
            } => {
                self.begin_control_drag(selection, origin, position, ctx);
                Task::none()
            }
            DeckKeyEvent::DragMoved { position, .. } => {
                self.move_control_drag(position, ctx);
                Task::none()
            }
        }
    }

    /// The Neo Infobar bar: a click or Return selects the
    /// slot and opens its editor; arrows and Alt+←/→ move as from a key.
    /// The bar has no context menu, background or control drag.
    pub(super) fn infobar_event(
        &mut self,
        event: StripEvent,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        match event {
            StripEvent::Tapped(_) => {
                ctx.focus().pointer_used();
                ctx.focus_control(FocusId(
                    crate::screens::control_desk::INFOBAR_FOCUS.to_owned(),
                ));
                self.activate_slot(Selection::Infobar, false, ctx)
            }
            StripEvent::Activated(_) => {
                ctx.focus().keyboard_used();
                self.activate_slot(Selection::Infobar, false, ctx)
            }
            StripEvent::FocusMove {
                horizontal,
                vertical,
                ..
            } => {
                self.selection = Selection::Infobar;
                self.selection_active = true;
                self.rove(horizontal, vertical, ctx)
            }
            StripEvent::PageRequested(delta) => {
                self.carousel_adjacent(delta, Source::Keyboard, ctx)
            }
            // Right-click, Menu or Shift+F10 opens the Infobar's
            // edit menu, as a key's does.
            StripEvent::ContextRequested { anchor, .. } => self.request_navigation(
                PendingNavigation::Slot {
                    selection: Selection::Infobar,
                    menu: Some(anchor),
                },
                ctx,
            ),
            StripEvent::Hovered(_)
            | StripEvent::BackgroundRequested(_)
            | StripEvent::DisplayPlaced(_)
            | StripEvent::DragStarted { .. }
            | StripEvent::DragMoved { .. }
            | StripEvent::DragFinished => Task::none(),
        }
    }

    pub(super) fn strip_event(
        &mut self,
        event: StripEvent,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        match event {
            StripEvent::Hovered(_) => Task::none(),
            StripEvent::DisplayPlaced(display) => {
                self.touch_display_anchor = Some(display);
                Task::none()
            }
            StripEvent::Tapped(index) => {
                ctx.focus().pointer_used();
                ctx.focus_control(crate::screens::control_desk::strip_zone_id(index));
                self.activate_slot(Selection::Dial(index), false, ctx)
            }
            StripEvent::Activated(index) => {
                ctx.focus().keyboard_used();
                self.activate_slot(Selection::Dial(index), true, ctx)
            }
            StripEvent::ContextRequested { index, anchor } => self.request_navigation(
                PendingNavigation::Slot {
                    selection: Selection::Dial(index),
                    menu: Some(anchor),
                },
                ctx,
            ),
            StripEvent::BackgroundRequested(anchor) => {
                if anchor.width == 0.0 && anchor.height == 0.0 {
                    ctx.focus().pointer_used();
                } else {
                    ctx.focus().keyboard_used();
                }
                ctx.focus_control(FocusId(TOUCH_STRIP_FOCUS.to_owned()));
                self.open_touch_picker(anchor, ctx)
            }
            StripEvent::FocusMove {
                index,
                horizontal,
                vertical,
            } => {
                self.selection = Selection::Dial(index);
                self.selection_active = true;
                self.rove(horizontal, vertical, ctx)
            }
            StripEvent::PageRequested(delta) => {
                self.carousel_adjacent(delta, Source::Keyboard, ctx)
            }
            StripEvent::DragFinished => self.finish_drag(ctx),
            StripEvent::DragStarted {
                index,
                origin,
                position,
                ..
            } => {
                self.begin_control_drag(Selection::Dial(index), origin, position, ctx);
                Task::none()
            }
            StripEvent::DragMoved { position, .. } => {
                self.move_control_drag(position, ctx);
                Task::none()
            }
        }
    }

    /// Caption presses share the face's menu. Read its window-space bounds
    /// through the same semantics operation used for scroll-aware focus.
    pub(super) fn caption_edit_menu(index: usize) -> Task<Message> {
        Self::tray_menu_at(format!("containerChild_{index}"), move |anchor| {
            Message::ContainerKeyTile(index, DeckKeyEvent::ContextRequested(anchor))
        })
    }

    pub(super) fn slot_label_edit_menu(slot: String) -> Task<Message> {
        Self::tray_menu_at(format!("containerSlotFace_{slot}"), move |anchor| {
            Message::ContainerSlotContext {
                slot: slot.clone(), // clone: the emitted command owns the slot value.
                anchor,
            }
        })
    }

    fn tray_menu_at(
        object: String,
        request: impl Fn(Rectangle) -> Message + Send + 'static,
    ) -> Task<Message> {
        use myxstream_widgets::semantics::Node;

        fn anchor(nodes: &[Node], name: &str) -> Option<iced::Point> {
            nodes.iter().find_map(|node| {
                if node.semantics.object_name.as_deref() == Some(name) {
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "semantic coordinates originate as iced f32"
                    )]
                    let point = iced::Point::new(
                        node.bounds.x as f32,
                        (node.bounds.y + node.bounds.h) as f32,
                    );
                    Some(point)
                } else {
                    anchor(&node.children, name)
                }
            })
        }

        crate::app::CollectSemantics::task().map(move |tree| {
            anchor(&tree.roots, &object).map_or(Message::Swallow, |point| {
                request(Rectangle::new(point, iced::Size::ZERO))
            })
        })
    }

    pub(in crate::screens::control_desk) fn open_edit_menu(
        &mut self,
        anchor: Rectangle,
        ctx: &mut RootCtx<'_>,
    ) {
        if self.busy || self.dialog.is_some() || self.edit_menu.is_some() {
            return;
        }
        let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str()) else {
            return;
        };
        let assigned = self.slot_has_control(self.selection, ctx);
        // One clipboard: a page control, or an
        // action copied in a tray, pastes onto an empty slot of its kind.
        let copied = self
            .clipboard
            .as_ref()
            .map(|clipboard| clipboard.controller)
            .or_else(|| {
                self.container_clipboard
                    .as_ref()
                    .map(|child| child.controller)
            });
        let paste = self.selection_active
            && !assigned
            && copied.is_some_and(|controller| {
                crate::screens::control_desk::compatible_slot(
                    controller,
                    crate::screens::control_desk::selection_kind(self.selection),
                )
            });
        let undo = Self::can_undo(&scope, ctx);
        let copy_pages = (self.selection == Selection::Infobar)
            .then(|| Self::infobar_copy(&scope, ctx).is_some_and(|copy| copy.others > 0));
        let enablement = EditMenuEnablement {
            copy: assigned,
            paste,
            copy_pages,
            remove: assigned,
            undo,
            page_background: matches!(self.selection, Selection::Key(_)),
            strip_background: matches!(self.selection, Selection::Dial(_))
                && crate::screens::control_desk::shown_deck_has_touch_strip(ctx.deck()),
            ..EditMenuEnablement::default()
        };
        self.show_edit_menu(
            anchor,
            EditMenuTarget::Deck,
            crate::screens::control_desk::canvas_stop_focus(self.selection),
            enablement,
            ctx,
        );
    }

    pub(in crate::screens::control_desk) fn open_container_edit_menu(
        &mut self,
        member: Option<usize>,
        anchor: Rectangle,
        ctx: &mut RootCtx<'_>,
    ) {
        if self.busy || self.dialog.is_some() || self.edit_menu.is_some() {
            return;
        }
        let Some(tray) = self.container_tray.as_ref() else {
            return;
        };
        let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str()) else {
            return;
        };
        let target = EditMenuTarget::Tray {
            parent: tray.parent,
            member,
        };
        let opener = if let Some(index) = member {
            self.container_child_focus(index, ctx)
        } else if tray.layout == ContainerTrayLayout::Slots
            && let Some(slot) = tray.slot.as_deref()
        {
            FocusId(format!("containerTraySlot-{slot}"))
        } else {
            FocusId(tray.list.map_or_else(
                || CONTAINER_ADD_FOCUS.to_owned(),
                |list| format!("{CONTAINER_ADD_FOCUS}-{list}"),
            ))
        };
        self.show_edit_menu(
            anchor,
            target,
            opener,
            EditMenuEnablement {
                copy: member.is_some(),
                paste_only: member.is_none(),
                // Admission and limits are checked by the shared Paste command.
                paste: self.container_clipboard.is_some(),
                remove: member.is_some(),
                undo: member.is_some() && Self::can_undo(&scope, ctx),
                ..EditMenuEnablement::default()
            },
            ctx,
        );
    }

    fn can_undo(scope: &Scope, ctx: &mut RootCtx<'_>) -> bool {
        ctx.deck()
            .model()
            .authoring
            .get(&scope.device)
            .and_then(|view| view.profile(&scope.profile))
            .is_some_and(|profile| {
                // A dirty CLI draft makes deckd refuse live undo.
                let session = profile.parts().session.parts();
                session.draft.is_none()
                    && session.undo.as_slice().iter().any(|entry| {
                        entry.mode == myxstream_ipc::dto::deck::authoring::HistoryMode::Live
                    })
            })
    }

    fn show_edit_menu(
        &mut self,
        anchor: Rectangle,
        target: EditMenuTarget,
        opener: FocusId,
        enablement: EditMenuEnablement,
        ctx: &mut RootCtx<'_>,
    ) {
        if anchor.width == 0.0 && anchor.height == 0.0 {
            ctx.focus().pointer_used();
        } else {
            ctx.focus().keyboard_used();
        }
        ctx.focus_control(opener);
        let rows = enablement.rows();
        let state = MenuState::shown(&rows, None);
        let entry = ctx.open_overlay(
            OverlayEntry::new(
                EntryId::new("control.edit-menu"),
                ScreenKey::Control,
                OverlayKind::Popup,
            )
            .route("control.edit-menu")
            .semantics_root(EDIT_MENU_FOCUS)
            .dismiss_on_outside(true),
        );
        self.edit_menu_invocation = (anchor, target);
        self.edit_menu = Some(EditMenu {
            entry,
            anchor,
            state,
            enablement,
        });
    }

    pub(in crate::screens::control_desk) fn close_edit_menu(&mut self, ctx: &mut RootCtx<'_>) {
        if let Some(menu) = self.edit_menu.take() {
            ctx.close_overlay(menu.entry);
        }
    }

    pub(super) fn edit_menu_event(
        &mut self,
        event: MenuEvent,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        match event {
            MenuEvent::State(state) => {
                if let Some(menu) = &mut self.edit_menu {
                    menu.state = state;
                }
                Task::none()
            }
            MenuEvent::Close => {
                self.close_edit_menu(ctx);
                Task::none()
            }
            MenuEvent::Triggered { value, .. } => {
                // A row publishes `Close` before `Triggered`, so the menu is already gone;
                // its anchor outlives it.
                let (anchor, target) = self.edit_menu_invocation;
                self.close_edit_menu(ctx);
                if let EditMenuTarget::Tray { parent, member } = target {
                    if !self.container_tray.as_ref().is_some_and(|tray| {
                        tray.parent == parent
                            && member.is_none_or(|index| tray.selected == Some(index))
                    }) {
                        return Task::none();
                    }
                    let command = match value.as_str() {
                        "copy" if member.is_some() => ContainerCommand::Copy,
                        "paste" => ContainerCommand::Paste,
                        "remove" if member.is_some() => ContainerCommand::Remove,
                        "undo" if member.is_some() => return self.history(false, ctx),
                        _ => return Task::none(),
                    };
                    return self.request_navigation(PendingNavigation::Container(command), ctx);
                }
                let message = match value.as_str() {
                    "copy" => Message::CopySelection,
                    "paste" => Message::Paste,
                    "remove" => Message::RequestRemove,
                    "undo" => Message::Undo,
                    "copy.pages" => {
                        if !self.busy {
                            self.open_dialog(Dialog::CopyInfobar, ctx);
                        }
                        return Task::none();
                    }
                    "page.appearance" => {
                        self.load_appearance(
                            AppearanceTarget::Keys,
                            crate::screens::control_desk::canvas_stop_focus(self.selection),
                            ctx,
                        );
                        return Task::none();
                    }
                    "touch.background" => return self.open_touch_picker(anchor, ctx),
                    _ => return Task::none(),
                };
                self.reduce(message, ctx)
            }
        }
    }

    /// The touch display's context action opens on the page's current choice.
    pub(super) fn open_touch_picker(
        &mut self,
        anchor: Rectangle,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.busy || self.dialog.is_some() || self.touch_picker.is_some() || !self.can_live_edit
        {
            return Task::none();
        }
        let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        self.touch_value = match Self::page_appearance(&scope, ctx).and_then(|a| a.touch_strip) {
            None => "none".to_owned(),
            Some(strip) => strip
                .parts()
                .source_id
                .map_or("custom", touch_source_id)
                .to_owned(),
        };
        self.follow_label = ctx.platform().deck_art.follow_label();
        self.touch_anchor = anchor;
        let current = TOUCH_CHOICES
            .iter()
            .position(|choice| choice.value() == self.touch_value)
            .unwrap_or(0);
        let opener = if ctx
            .focus()
            .focused()
            .is_some_and(|focus| focus.0 == TOUCH_STRIP_FOCUS)
        {
            FocusId(TOUCH_STRIP_FOCUS.to_owned())
        } else {
            crate::screens::control_desk::canvas_stop_focus(self.selection)
        };
        let entry = ctx.open_overlay(
            OverlayEntry::new(
                EntryId::new("control.touch-strip"),
                ScreenKey::Control,
                OverlayKind::Popup,
            )
            .route("control.touch-strip")
            .semantics_root("touchStripPicker")
            .dismiss_on_outside(true),
        );
        let copy_enabled = self.touch_strip_copy(&scope, ctx).is_ok();
        self.touch_picker = Some(TouchPicker {
            entry,
            current,
            copy_enabled,
            opener,
        });
        if let Some(choice) = TOUCH_CHOICES.get(current) {
            ctx.focus().focus(touch_option_id(*choice));
        }
        self.refresh_touch_previews(ctx)
    }

    pub(super) fn close_touch_picker(&mut self, ctx: &mut RootCtx<'_>) {
        if let Some(picker) = self.touch_picker.take() {
            ctx.close_overlay(picker.entry);
        }
    }

    /// `onChosen` → `setPageTouchStrip`: Custom image… opens the strip
    /// dialogue; re-choosing the current value changes nothing; None clears
    /// the strip; a packaged choice writes only its `sourceId`.
    pub(super) fn choose_touch_strip(
        &mut self,
        choice: TouchChoice,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let opener = self.touch_picker.as_ref().map_or_else(
            || crate::screens::control_desk::canvas_stop_focus(self.selection),
            |picker| picker.opener.clone(), // clone: the dialog retains the picker opener after the picker closes.
        );
        self.close_touch_picker(ctx);
        // The copy row confirms first, on the state as
        // it is now; a copy the model no longer allows says why.
        if choice == TouchChoice::CopyToPages {
            if self.busy {
                return Task::none();
            }
            let Some(scope) = Self::write_scope(ctx, self.carousel.state().settled.as_str()) else {
                return Task::none();
            };
            match self.touch_strip_copy(&scope, ctx) {
                Ok(_) => {
                    self.touch_copy_opener = Some(opener);
                    self.open_dialog(Dialog::CopyTouchStrip, ctx);
                }
                Err(Some(refusal)) => self.operation(refusal, ctx),
                Err(None) => {}
            }
            return Task::none();
        }
        if choice == TouchChoice::Custom {
            self.load_appearance(AppearanceTarget::TouchStrip, opener, ctx);
            return Task::none();
        }
        if choice.value() == self.touch_value {
            return Task::none();
        }
        if !self.can_live_edit {
            self.operation(
                "Editing is unavailable right now; nothing was changed.",
                ctx,
            );
            return Task::none();
        }
        let Some(scope) = Self::write_scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        let op = match choice {
            TouchChoice::Source(source) => {
                let Ok(appearance) = BackgroundInput::new(BackgroundInputParts {
                    source_id: Some(source),
                    asset: None,
                    fit: None,
                    background: None,
                }) else {
                    return Task::none();
                };
                let Ok(op) = PageSetAppearance::new(PageSetAppearanceParts {
                    profile_id: scope.profile,
                    page_id: scope.page,
                    target: AppearanceTarget::TouchStrip,
                    appearance,
                }) else {
                    return Task::none();
                };
                EditOp::PageSetAppearance(op)
            }
            _ => EditOp::PageClearAppearance(PageClearAppearance {
                profile_id: scope.profile,
                page_id: scope.page,
                target: AppearanceTarget::TouchStrip,
            }),
        };
        choice.value().clone_into(&mut self.touch_value);
        self.mutation(op, ctx)
    }

    /// "Choose colour…": the shared colour
    /// picker over the dialogue, with deck roles and Custom but no Theme.
    pub(super) fn open_colour_picker(&mut self, ctx: &mut RootCtx<'_>) {
        if self.colour.is_some() || self.dialog() != Some(Dialog::PageBackground) {
            return;
        }
        let title = if self.appearance.target == AppearanceTarget::TouchStrip {
            "Touch strip image"
        } else {
            "Key background"
        };
        let state = ColourPickerState::open(
            ColourField::PageBackground,
            title,
            self.appearance.colour,
            false,
            if shown_palette_choice(ctx.deck()) == PaletteChoice::Neutral {
                &myxstream_artwork::DeckTheme::neutral_ref().keys
            } else {
                &ctx.deck_art().keys
            },
        );
        let entry = ctx.open_overlay(
            OverlayEntry::new(
                EntryId::new("control.colour"),
                ScreenKey::Control,
                OverlayKind::Dialog,
            )
            .route("appearance.colour")
            .semantics_root("keyColourPicker"),
        );
        self.colour = Some((state, entry));
    }

    pub(super) fn colour_event(&mut self, event: ColourEvent, ctx: &mut RootCtx<'_>) {
        let neutral = shown_palette_choice(ctx.deck()) == PaletteChoice::Neutral;
        let theme = if neutral {
            myxstream_artwork::DeckTheme::neutral_ref()
        } else {
            ctx.deck_art()
        };
        let Some((state, entry)) = self.colour.as_mut() else {
            return;
        };
        let entry = entry.clone(); // clone: the overlay id outlives the picker borrow.
        match state.update(event, &theme.keys) {
            Some(ColourOutcome::Applied(value)) => {
                self.colour = None;
                ctx.close_overlay(entry);
                // `setBackground`.
                self.appearance.colour = value;
                self.appearance.asset = None;
                self.schedule_appearance_preview(ctx);
            }
            Some(ColourOutcome::Cancelled) => {
                self.colour = None;
                ctx.close_overlay(entry);
            }
            Some(ColourOutcome::Focus(id)) => ctx.focus().focus(id),
            None => {}
        }
    }
}
