//! Keyboard routing, activation and canvas roving methods.

use super::{
    ACTION_SEARCH_FOCUS, APPEARANCE_CLEAR_FOCUS, APPEARANCE_CLEAR_IMAGE_FOCUS,
    APPEARANCE_COLOUR_FOCUS, APPEARANCE_FIT_FOCUS, APPEARANCE_IMAGE_FOCUS, ActionTab, CANVAS_FOCUS,
    COMPACT_DRAWER_WIDTH, CONTROL_HEIGHT, CarouselEvent, CarouselStop, ContainerCommand,
    ControlDesk, Controller, Cover, DELETE_FOCUS, DESK_FOCUS, DEVICE_SELECT_FOCUS,
    DIALOG_ACCEPT_FOCUS, DIALOG_CANCEL_FOCUS, DRAWER_BACK, DRAWER_DEVICE_PREFIX, DRAWER_PLUGINS,
    DRAWER_PREPARE, DRAWER_SETTINGS, DRAWER_TOGGLE, Dialog, EDIT_MENU_FOCUS, FocusId, Key,
    KeyChord, KeyRoute, LiveAction, MenuEvent, Message, Named, OmMenu, OmTabs, PAGE_DELETE_FOCUS,
    PAGE_MOVE_EARLIER_FOCUS, PAGE_MOVE_LATER_FOCUS, PANEL_TABS_FOCUS, PROFILE_SELECT_FOCUS,
    PROFILES_FOCUS, PendingNavigation, Point, RAIL_DIALS_FOCUS, RAIL_KEYS_FOCUS, Rectangle,
    RootCtx, RouteSheet, RowKind, SAVE_AS_FOCUS, SAVE_AS_NAME_FOCUS, SELECT_WIDTH,
    SETUP_ENTRY_FOCUS, SETUP_FOCUS, STRIP_ZONE_PREFIX, Screen, SelectKind, Selection, SetupFlow,
    Size, Source, StripEvent, TOUCH_CHOICES, TOUCH_PICKER_WIDTH, TOUCH_ROWS, TOUCH_STRIP_FOCUS,
    Task, TreeEvent, action_row_focus, carousel_stop_id, select_trigger, shown_deck_has_dials,
    shown_deck_has_infobar, strip_zone_index, touch_choice_of, touch_option_id,
};

impl ControlDesk {
    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive keyboard router keeps modal and workbench priority visible"
    )]
    pub(super) fn route(&mut self, route: KeyRoute, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if self.deck_switch.is_some() && !matches!(route, KeyRoute::Escape) {
            return Task::none();
        }
        if self.setup_transition.is_some() {
            let chooser_entry_arrow = matches!(
                self.setup_transition
                    .as_ref()
                    .map(|transition| &transition.route),
                Some(crate::screens::control_desk::SetupTransitionRoute::Chooser { .. })
            ) && matches!(
                &route,
                KeyRoute::Key { chord, .. }
                    if chord.modifiers.is_empty()
                        && matches!(
                            chord.key,
                            Key::Named(Named::ArrowLeft | Named::ArrowRight)
                        )
            );
            if !chooser_entry_arrow {
                // Transition frames own the stage. Escape and activation are
                // deliberately ignored here: no half-transition can
                // commission a deck. A chooser arrow only changes the safe
                // destination already represented by the keyframe model.
                return Task::none();
            }
        }
        if self.dialog.is_none()
            && let KeyRoute::Key { chord, focused } = &route
            && chord.key == Key::Named(Named::F6)
            && !chord.modifiers.control()
            && !chord.modifiers.alt()
            && !chord.modifiers.logo()
        {
            let regions = self.focus_regions(ctx);
            let current = focused
                .as_ref()
                .map(Self::focus_region_of)
                .and_then(|region| regions.iter().position(|(kind, _)| *kind == region));
            let next = current.map_or(0, |current| {
                if chord.modifiers.shift() {
                    current.checked_sub(1).unwrap_or(regions.len() - 1)
                } else {
                    (current + 1) % regions.len()
                }
            });
            if let Some((_, entry)) = regions.into_iter().nth(next) {
                ctx.focus().keyboard_used();
                ctx.focus_control(entry);
            }
            return Task::none();
        }
        if self.container_tray.is_some()
            && let KeyRoute::Key { chord, focused } = &route
        {
            let parent_focus = self
                .container_tray
                .as_ref()
                .map(|tray| crate::screens::control_desk::canvas_stop_focus(tray.parent));
            let tray_focused = focused.as_ref().is_some_and(|id| {
                id.0.starts_with("containerTray")
                    || id
                        .0
                        .starts_with(crate::screens::control_desk::CONTAINER_ADD_FOCUS)
            });
            let focused_list = focused.as_ref().and_then(|id| {
                id.0.strip_prefix("containerTrayList-")
                    .and_then(|value| value.parse::<i64>().ok())
            });
            match &chord.key {
                Key::Named(Named::ArrowUp | Named::ArrowDown)
                    if chord.modifiers.is_empty() && focused_list.is_some() =>
                {
                    let current = focused_list.unwrap_or(0);
                    let down = chord.key == Key::Named(Named::ArrowDown);
                    let target = self
                        .container_tray
                        .as_ref()
                        .map(|tray| tray.parent)
                        .and_then(|parent| self.container_context(parent, ctx))
                        .and_then(|context| context.declaration.lists)
                        .and_then(|selector| {
                            let position = selector
                                .options
                                .iter()
                                .position(|option| option.value.as_i64() == Some(current))?;
                            let target = if down {
                                position.checked_add(1)?
                            } else {
                                position.checked_sub(1)?
                            };
                            selector.options.get(target)?.value.as_i64()
                        });
                    if let Some(list) = target {
                        ctx.focus_control(FocusId(format!("containerTrayList-{list}")));
                        return self.request_navigation(
                            PendingNavigation::Container(ContainerCommand::List(list)),
                            ctx,
                        );
                    }
                    return Task::none();
                }
                Key::Named(Named::ArrowRight)
                    if chord.modifiers.is_empty() && focused_list.is_some() =>
                {
                    let list = focused_list.unwrap_or(0);
                    if let Some(index) = self
                        .container_tiles
                        .iter()
                        .find(|tile| tile.list.unwrap_or(0) == list)
                        .map(|tile| tile.stored_index)
                    {
                        ctx.focus_control(crate::screens::control_desk::container_row_focus(index));
                        return self.request_navigation(
                            PendingNavigation::Container(ContainerCommand::SelectInList {
                                list,
                                index,
                            }),
                            ctx,
                        );
                    }
                    if self.tray_landing_drawn(Some(list), ctx) {
                        ctx.focus_control(FocusId(format!(
                            "{}-{list}",
                            crate::screens::control_desk::CONTAINER_ADD_FOCUS
                        )));
                    }
                    return Task::none();
                }
                Key::Character(character)
                    if character.eq_ignore_ascii_case("c")
                        && chord.modifiers.control()
                        && !chord.modifiers.alt()
                        && !chord.modifiers.logo()
                        && !chord.modifiers.shift()
                        && tray_focused =>
                {
                    return self.request_navigation(
                        PendingNavigation::Container(ContainerCommand::Copy),
                        ctx,
                    );
                }
                Key::Character(character)
                    if character.eq_ignore_ascii_case("v")
                        && chord.modifiers.control()
                        && !chord.modifiers.alt()
                        && !chord.modifiers.logo()
                        && !chord.modifiers.shift()
                        && tray_focused =>
                {
                    return self.request_navigation(
                        PendingNavigation::Container(ContainerCommand::Paste),
                        ctx,
                    );
                }
                Key::Character(character)
                    if character.eq_ignore_ascii_case("x")
                        && chord.modifiers.control()
                        && !chord.modifiers.alt()
                        && !chord.modifiers.logo()
                        && !chord.modifiers.shift()
                        && tray_focused =>
                {
                    return self.request_navigation(
                        PendingNavigation::Container(ContainerCommand::Cut),
                        ctx,
                    );
                }
                Key::Character(character)
                    if character.eq_ignore_ascii_case("d")
                        && chord.modifiers.control()
                        && !chord.modifiers.alt()
                        && !chord.modifiers.logo()
                        && !chord.modifiers.shift()
                        && tray_focused =>
                {
                    return self.request_navigation(
                        PendingNavigation::Container(ContainerCommand::Duplicate),
                        ctx,
                    );
                }
                Key::Character(character)
                    if character.eq_ignore_ascii_case("a")
                        && chord.modifiers.is_empty()
                        && tray_focused =>
                {
                    if self.action_tab == ActionTab::Closed {
                        let tab = self
                            .container_tray
                            .as_ref()
                            .map(|tray| tray.parent)
                            .and_then(|parent| self.container_context(parent, ctx))
                            .map_or(ActionTab::Keys, |context| {
                                if context.declaration.controller == Controller::Encoder {
                                    ActionTab::Dials
                                } else {
                                    ActionTab::Keys
                                }
                            });
                        let task = self.open_actions(tab, false, ctx);
                        if self.action_tab != ActionTab::Closed {
                            let target = self.action_focus.unwrap_or(0);
                            ctx.focus_control(crate::screens::control_desk::action_row_focus(
                                target,
                            ));
                        }
                        return task;
                    }
                    let target = self.action_focus.unwrap_or(0);
                    ctx.focus_control(crate::screens::control_desk::action_row_focus(target));
                    return Task::none();
                }
                Key::Named(Named::Enter) if chord.modifiers.is_empty() && tray_focused => {
                    return self.enter_container_child(false, ctx);
                }
                Key::Named(Named::Delete) if chord.modifiers.is_empty() && tray_focused => {
                    if let Some(parent) = self
                        .container_tray
                        .as_ref()
                        .filter(|tray| tray.selected.is_none())
                        .map(|tray| tray.parent)
                    {
                        return self.request_remove(parent, ctx);
                    }
                    return self.request_navigation(
                        PendingNavigation::Container(ContainerCommand::Remove),
                        ctx,
                    );
                }
                Key::Named(Named::ArrowLeft | Named::ArrowRight)
                    if chord.modifiers.shift() && tray_focused =>
                {
                    let delta = if chord.key == Key::Named(Named::ArrowLeft) {
                        -1
                    } else {
                        1
                    };
                    let command = self.container_tray.as_ref().map_or(
                        ContainerCommand::Move(delta),
                        |tray| match tray.layout {
                            crate::screens::control_desk::ContainerTrayLayout::Slots => {
                                ContainerCommand::MoveSlot(delta)
                            }
                            crate::screens::control_desk::ContainerTrayLayout::Grid
                            | crate::screens::control_desk::ContainerTrayLayout::Lists => {
                                ContainerCommand::Move(delta)
                            }
                        },
                    );
                    return self.request_navigation(PendingNavigation::Container(command), ctx);
                }
                Key::Named(Named::ArrowUp | Named::ArrowDown)
                    if chord.modifiers.shift() && tray_focused =>
                {
                    let delta = if chord.key == Key::Named(Named::ArrowUp) {
                        -1
                    } else {
                        1
                    };
                    let command = self.container_tray.as_ref().map(|tray| match tray.layout {
                        crate::screens::control_desk::ContainerTrayLayout::Lists => {
                            ContainerCommand::MoveList(delta)
                        }
                        crate::screens::control_desk::ContainerTrayLayout::Slots => {
                            ContainerCommand::MoveSlot(delta)
                        }
                        crate::screens::control_desk::ContainerTrayLayout::Grid => {
                            ContainerCommand::Move(delta)
                        }
                    });
                    if let Some(command) = command {
                        return self.request_navigation(PendingNavigation::Container(command), ctx);
                    }
                }
                Key::Named(Named::Home | Named::End)
                    if chord.modifiers.is_empty() && tray_focused =>
                {
                    let selected = self.container_tray.as_ref().and_then(|tray| {
                        if chord.key == Key::Named(Named::Home) {
                            tray.visible_children.first()
                        } else {
                            tray.visible_children.last()
                        }
                        .copied()
                    });
                    if let Some(index) = selected {
                        ctx.focus_control(crate::screens::control_desk::container_row_focus(index));
                        return self.request_navigation(
                            PendingNavigation::Container(ContainerCommand::Select(index)),
                            ctx,
                        );
                    }
                }
                Key::Named(Named::Tab)
                    if chord.modifiers.is_empty() && focused.as_ref() == parent_focus.as_ref() =>
                {
                    if self.container_tray.as_ref().is_some_and(|tray| {
                        tray.layout == crate::screens::control_desk::ContainerTrayLayout::Lists
                    }) {
                        if let Some(entry) = self.tray_entry_focus(ctx) {
                            ctx.focus_control(entry);
                        }
                        return Task::none();
                    }
                    if self.container_tray.as_ref().is_some_and(|tray| {
                        tray.layout == crate::screens::control_desk::ContainerTrayLayout::Slots
                    }) {
                        let first = self
                            .container_tray
                            .as_ref()
                            .map(|tray| tray.parent)
                            .and_then(|parent| self.container_context(parent, ctx))
                            .and_then(|context| context.declaration.slots)
                            .and_then(|selector| selector.options.first().cloned())
                            .and_then(|option| option.value.as_str().map(str::to_owned));
                        if let Some(slot) = first {
                            ctx.focus_control(FocusId(format!("containerTraySlot-{slot}")));
                            return self.request_navigation(
                                PendingNavigation::Container(ContainerCommand::Slot(slot)),
                                ctx,
                            );
                        }
                    }
                    if let Some(index) = self
                        .container_tray
                        .as_ref()
                        .and_then(|tray| tray.visible_children.first())
                        .copied()
                    {
                        ctx.focus_control(crate::screens::control_desk::container_row_focus(index));
                        return self.request_navigation(
                            PendingNavigation::Container(ContainerCommand::Select(index)),
                            ctx,
                        );
                    }
                    if let Some(entry) = self.tray_entry_focus(ctx) {
                        ctx.focus_control(entry);
                    }
                    return Task::none();
                }
                Key::Named(Named::ArrowUp) if chord.modifiers.is_empty() && tray_focused => {
                    return self.leave_tray_to_container(ctx);
                }
                Key::Named(Named::ArrowLeft | Named::ArrowRight) if chord.modifiers.is_empty() => {
                    let focused_index = focused
                        .as_ref()
                        .and_then(|id| id.0.strip_prefix("containerTrayRow-"))
                        .and_then(|value| value.parse::<usize>().ok());
                    if chord.key == Key::Named(Named::ArrowLeft)
                        && let Some(index) = focused_index
                        && let Some(list) = self.container_tray.as_ref().and_then(|tray| {
                            (tray.layout
                                == crate::screens::control_desk::ContainerTrayLayout::Lists)
                                .then_some(tray.list)
                                .flatten()
                        })
                        && self
                            .container_tiles
                            .iter()
                            .find(|tile| tile.list == Some(list))
                            .is_some_and(|tile| tile.stored_index == index)
                    {
                        ctx.focus_control(FocusId(format!("containerTrayList-{list}")));
                        return Task::none();
                    }
                    let adjacent = focused_index.and_then(|focused_index| {
                        let visible = &self.container_tray.as_ref()?.visible_children;
                        let position = visible
                            .iter()
                            .position(|stored_index| *stored_index == focused_index)?;
                        let next = if chord.key == Key::Named(Named::ArrowLeft) {
                            position.checked_sub(1)?
                        } else {
                            position
                                .checked_add(1)
                                .filter(|next| *next < visible.len())?
                        };
                        visible.get(next).copied()
                    });
                    if let Some(index) = adjacent {
                        ctx.focus_control(crate::screens::control_desk::container_row_focus(index));
                        return self.request_navigation(
                            PendingNavigation::Container(ContainerCommand::Select(index)),
                            ctx,
                        );
                    }
                    if chord.key == Key::Named(Named::ArrowRight)
                        && let Some(index) = focused_index
                        && let Some(tile) = self
                            .container_tiles
                            .iter()
                            .find(|tile| tile.stored_index == index)
                        && let list = tile.list
                        && self
                            .container_tiles
                            .iter()
                            .rfind(|candidate| candidate.list == list)
                            .is_some_and(|last| last.stored_index == index)
                    {
                        if self.tray_landing_drawn(list, ctx) {
                            let landing = list.map_or_else(
                                || crate::screens::control_desk::CONTAINER_ADD_FOCUS.to_owned(),
                                |list| {
                                    format!(
                                        "{}-{list}",
                                        crate::screens::control_desk::CONTAINER_ADD_FOCUS
                                    )
                                },
                            );
                            ctx.focus_control(FocusId(landing));
                        }
                        return Task::none();
                    }
                    if chord.key == Key::Named(Named::ArrowLeft)
                        && let Some(id) = focused.as_ref()
                        && crate::screens::control_desk::is_landing(id)
                    {
                        return self.leave_landing_left(
                            crate::screens::control_desk::landing_list(id),
                            ctx,
                        );
                    }
                }
                Key::Named(Named::Tab) if chord.modifiers.is_empty() => {
                    let focused_index = focused
                        .as_ref()
                        .and_then(|id| id.0.strip_prefix("containerTrayRow-"))
                        .and_then(|value| value.parse::<usize>().ok());
                    if let Some(index) = focused_index
                        && let Some(tile) = self
                            .container_tiles
                            .iter()
                            .find(|tile| tile.stored_index == index)
                        && let list = tile.list
                        && self
                            .container_tiles
                            .iter()
                            .rfind(|candidate| candidate.list == list)
                            .is_some_and(|last| last.stored_index == index)
                    {
                        if self.tray_landing_drawn(list, ctx) {
                            let landing = list.map_or_else(
                                || crate::screens::control_desk::CONTAINER_ADD_FOCUS.to_owned(),
                                |list| {
                                    format!(
                                        "{}-{list}",
                                        crate::screens::control_desk::CONTAINER_ADD_FOCUS
                                    )
                                },
                            );
                            ctx.focus_control(FocusId(landing));
                        }
                        return Task::none();
                    }
                }
                _ => {}
            }
        }
        match route {
            KeyRoute::Activate { target, .. }
                if matches!(self.setup, SetupFlow::Choose(_))
                    && target
                        .0
                        .starts_with(crate::screens::control_desk::SETUP_DECK_PREFIX) =>
            {
                let Some(index) = target
                    .0
                    .strip_prefix(crate::screens::control_desk::SETUP_DECK_PREFIX)
                    .and_then(|value| value.parse::<usize>().ok())
                    .filter(|index| *index < Self::waiting_devices(ctx).len())
                else {
                    return Task::none();
                };
                // Return on a deck's dot does what a
                // click on it does and only turns the ring to it; Configure
                // opens from a captured press or Set up this deck.
                self.reduce(Message::SetupDeck(index), ctx)
            }
            KeyRoute::Activate { target, .. }
                if matches!(self.setup, SetupFlow::Choose(_)) && target.0 == DESK_FOCUS =>
            {
                self.set_up(ctx)
            }
            KeyRoute::Activate { target, .. } => self.activate(&target, ctx),
            KeyRoute::Roved { active, .. } if active.0.starts_with("containerTrayRow-") => {
                self.activate(&active, ctx)
            }
            KeyRoute::SetValue { target, text } => {
                self.set_value(&target, text, ctx);
                Task::none()
            }
            // Alt+K / Alt+E stay live in cover states, only where
            // their routes are reachable.
            KeyRoute::Mnemonic {
                letter,
                scope: None,
            } if self.cover.blocks_input() => match letter {
                'k' if ctx.deck().model().is_connected() && !self.busy => {
                    self.route_sheet = Some(RouteSheet::Plugins);
                    Task::none()
                }
                'e' if self.cover == Cover::Unprepared => self.set_up(ctx),
                _ => Task::none(),
            },
            KeyRoute::Key { chord, .. }
                if matches!(
                    self.dialog(),
                    Some(
                        Dialog::DeleteProfile
                            | Dialog::RemoveControl
                            | Dialog::RemovePage
                            | Dialog::CopyInfobar
                            | Dialog::CopyTouchStrip
                    )
                ) =>
            {
                // C may still cancel, but Danger must first receive focus.
                match &chord.key {
                    Key::Named(Named::ArrowLeft) if chord.modifiers.is_empty() => {
                        ctx.focus_control(FocusId(DIALOG_CANCEL_FOCUS.to_owned()));
                        Task::none()
                    }
                    Key::Named(Named::ArrowRight) if chord.modifiers.is_empty() => {
                        ctx.focus_control(FocusId(DIALOG_ACCEPT_FOCUS.to_owned()));
                        Task::none()
                    }
                    Key::Character(text) if text.eq_ignore_ascii_case("c") => {
                        self.close_dialog(ctx);
                        Task::none()
                    }
                    _ => Task::none(),
                }
            }
            KeyRoute::Key { chord, .. } if matches!(self.setup, SetupFlow::Choose(_)) => {
                match &chord.key {
                    Key::Named(Named::ArrowLeft) if chord.modifiers.is_empty() => {
                        self.move_setup_chooser(-1, ctx)
                    }
                    Key::Named(Named::ArrowRight) if chord.modifiers.is_empty() => {
                        self.move_setup_chooser(1, ctx)
                    }
                    Key::Named(Named::Enter) if chord.modifiers.is_empty() => self.set_up(ctx),
                    _ => Task::none(),
                }
            }
            KeyRoute::Key { chord, focused }
                if self.touch_picker.is_some()
                    && focused
                        .as_ref()
                        .is_some_and(|id| touch_choice_of(id).is_some()) =>
            {
                self.picker_key(&chord);
                if let Some(choice) = self
                    .touch_picker
                    .as_ref()
                    .and_then(|picker| TOUCH_ROWS.get(picker.current))
                {
                    ctx.focus().focus(touch_option_id(*choice));
                }
                Task::none()
            }
            KeyRoute::Escape => {
                // Unwind the transient layers one at a time, then return to canvas.
                if ctx.drag().is_dragging() {
                    if ctx
                        .drag()
                        .cancel(myxstream_widgets::drag::CancelReason::Escape)
                        .is_some()
                    {
                        return self
                            .drag_cancelled(myxstream_widgets::drag::CancelReason::Escape, ctx);
                    }
                } else if self.action_tab != ActionTab::Closed && ctx.window_size().width < 1_400.0
                {
                    ctx.focus().keyboard_used();
                    self.close_actions(ctx);
                } else if self.container_tray.is_some() {
                    ctx.focus().keyboard_used();
                    if let Some(selected) =
                        self.container_tray.as_ref().and_then(|tray| tray.selected)
                        && ctx.focus().focused().is_some_and(|id| {
                            id.0.starts_with("editor.") || id.0.starts_with("route.child.")
                        })
                    {
                        let focus = self.container_child_focus(selected, ctx);
                        ctx.focus_control(focus);
                        return Task::none();
                    }
                    return self.request_navigation(
                        PendingNavigation::Container(ContainerCommand::Back),
                        ctx,
                    );
                } else if matches!(self.setup, SetupFlow::Configure(_)) {
                    return self
                        .finish_restore_confirmation(false, ctx)
                        .unwrap_or_else(|| self.back_from_setup(ctx));
                } else if matches!(self.setup, SetupFlow::Choose(_))
                    && Self::setup_not_now_available(&ctx.deck().model().devices)
                {
                    // Only Escape is a keyboard route out of the chooser; a
                    // mouse Not now must not show the focus ring.
                    ctx.focus().keyboard_used();
                    return Task::done(Message::SetupNotNow);
                } else if self.action_tab != ActionTab::Closed {
                    ctx.focus().keyboard_used();
                    self.close_actions(ctx);
                } else if self.pinned.is_some() {
                    ctx.focus().keyboard_used();
                    self.pinned = None;
                    ctx.focus_control(crate::screens::control_desk::canvas_stop_focus(
                        self.selection,
                    ));
                } else {
                    ctx.focus().keyboard_used();
                    ctx.focus_control(crate::screens::control_desk::canvas_stop_focus(
                        self.selection,
                    ));
                }
                Task::none()
            }
            // Ctrl+D on the focused New page
            // slot duplicates the inspected page.
            KeyRoute::Key { chord, focused }
                if focused.as_ref() == Some(&carousel_stop_id(&CarouselStop::Slot))
                    && chord.modifiers.control()
                    && matches!(&chord.key, Key::Character(text) if text.eq_ignore_ascii_case("d")) =>
            {
                self.duplicate_page(ctx)
            }
            KeyRoute::Key { chord, focused }
                if focused.as_ref().is_some_and(|id| {
                    id.0 == CANVAS_FOCUS
                        || id.0.starts_with(STRIP_ZONE_PREFIX)
                        || id.0 == crate::screens::control_desk::INFOBAR_FOCUS
                }) =>
            {
                self.canvas_key(&chord, ctx)
            }
            KeyRoute::Key { chord, focused }
                if focused.as_ref().is_some_and(|id| id.0 == TOUCH_STRIP_FOCUS) =>
            {
                self.touch_display_key(&chord, ctx)
            }
            KeyRoute::Key { chord, focused }
                if focused.as_ref().is_some_and(|id| id.0 == PANEL_TABS_FOCUS) =>
            {
                self.panel_tab_key(&chord, ctx);
                Task::none()
            }
            KeyRoute::Key { chord, focused }
                if focused
                    .as_ref()
                    .is_some_and(|id| id.0 == ACTION_SEARCH_FOCUS) =>
            {
                match chord.key {
                    Key::Named(Named::ArrowDown)
                        if !self.action_tree.borrow_owner().rows.is_empty() =>
                    {
                        self.action_focus = Some(0);
                        ctx.focus().keyboard_used();
                        ctx.focus_control(action_row_focus(0));
                    }
                    Key::Named(Named::ArrowUp) => {
                        ctx.focus().keyboard_used();
                        ctx.focus_control(FocusId(PANEL_TABS_FOCUS.to_owned()));
                    }
                    _ => {}
                }
                Task::none()
            }
            KeyRoute::Key { chord, focused }
                if focused.as_ref().is_some_and(|id| {
                    id.0.starts_with("controlCarousel-")
                        && !matches!(
                            id.0.as_str(),
                            PAGE_MOVE_EARLIER_FOCUS | PAGE_DELETE_FOCUS | PAGE_MOVE_LATER_FOCUS
                        )
                }) =>
            {
                match chord.key {
                    Key::Named(Named::ArrowLeft | Named::ArrowUp) => {
                        self.carousel_adjacent(-1, Source::Keyboard, ctx)
                    }
                    Key::Named(Named::ArrowRight | Named::ArrowDown) => {
                        self.carousel_adjacent(1, Source::Keyboard, ctx)
                    }
                    _ => Task::none(),
                }
            }
            _ => Task::none(),
        }
    }

    /// ↑/↓ wrap, Home/End, over the rows
    /// that are enabled (a disabled copy row is skipped).
    pub(super) fn picker_key(&mut self, chord: &KeyChord) {
        let Some(picker) = self.touch_picker.as_mut() else {
            return;
        };
        let count = if picker.copy_enabled {
            TOUCH_ROWS.len()
        } else {
            TOUCH_CHOICES.len()
        };
        let current = picker.current.min(count - 1);
        picker.current = match chord.key {
            Key::Named(Named::ArrowDown) => (current + 1) % count,
            Key::Named(Named::ArrowUp) => (current + count - 1) % count,
            Key::Named(Named::Home) => 0,
            Key::Named(Named::End) => count - 1,
            _ => current,
        };
    }

    /// A header tab: ←/→ swap; ↓, Return or
    /// Space focus the search; a printable key also types into it.
    pub(super) fn panel_tab_key(&mut self, chord: &KeyChord, ctx: &mut RootCtx<'_>) {
        let search = FocusId(ACTION_SEARCH_FOCUS.to_owned());
        match &chord.key {
            Key::Named(Named::ArrowLeft | Named::ArrowRight) if !ctx.drag().is_dragging() => {
                self.clear_action_picker();
                let other = if shown_deck_has_dials(ctx.deck()) {
                    ActionTab::Dials
                } else if shown_deck_has_infobar(ctx.deck()) {
                    ActionTab::Infobar
                } else {
                    ActionTab::Keys
                };
                self.action_tab = if self.action_tab == ActionTab::Keys {
                    other
                } else {
                    ActionTab::Keys
                };
                self.rebuild_action_tree(ctx);
            }
            Key::Named(Named::ArrowDown | Named::Enter | Named::Space) => {
                ctx.focus_text_input(search);
            }
            Key::Character(text)
                if !chord.modifiers.control()
                    && !chord.modifiers.alt()
                    && !chord.modifiers.logo() =>
            {
                self.action_search.push_str(text);
                self.rebuild_action_tree(ctx);
                ctx.focus_text_input(search);
            }
            _ => {}
        }
    }

    pub(super) fn set_value(&mut self, target: &FocusId, text: String, ctx: &mut RootCtx<'_>) {
        match target.0.as_str() {
            CANVAS_FOCUS => {
                let Ok(number) = text.parse::<usize>() else {
                    return;
                };
                let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str()) else {
                    return;
                };
                let count = match self.selection {
                    Selection::Key(_) => scope.columns.saturating_mul(scope.rows),
                    Selection::Dial(_) => scope.dials,
                    Selection::Infobar => return,
                };
                if count == 0 {
                    return;
                }
                let index = number.saturating_sub(1).min(count - 1);
                self.selection = match self.selection {
                    Selection::Key(_) => Selection::Key(index),
                    Selection::Dial(_) => Selection::Dial(index),
                    Selection::Infobar => Selection::Infobar,
                };
                self.selection_active = true;
            }
            // AT sets the name only; submitting stays the user's Return.
            SAVE_AS_NAME_FOCUS => self.save_as_name = text,
            ACTION_SEARCH_FOCUS => {
                self.action_search = text;
                self.rebuild_action_tree(ctx);
            }
            _ => {}
        }
    }

    pub(super) fn live_action(
        &mut self,
        action: LiveAction,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.deck_switch.is_some() {
            return Task::none();
        }
        match action {
            LiveAction::ControlSearch => {
                // The open tab, else
                // the selected control's kind.
                if self.cover.blocks_input() || ctx.drag().is_dragging() {
                    return Task::none();
                }
                let task = if self.action_tab == ActionTab::Closed {
                    let tab = match self.selection {
                        Selection::Key(_) => ActionTab::Keys,
                        Selection::Dial(_) => ActionTab::Dials,
                        Selection::Infobar => ActionTab::Infobar,
                    };
                    self.open_actions(tab, false, ctx)
                } else {
                    self.rebuild_action_tree(ctx);
                    Task::none()
                };
                if self.action_tab != ActionTab::Closed {
                    ctx.focus_text_input(FocusId(ACTION_SEARCH_FOCUS.to_owned()));
                }
                task
            }
            LiveAction::ControlActionsSelected => {
                if self.cover.blocks_input() {
                    return Task::none();
                }
                let tab = match self.selection {
                    Selection::Key(_) => ActionTab::Keys,
                    Selection::Dial(_) => ActionTab::Dials,
                    Selection::Infobar => ActionTab::Infobar,
                };
                let task = self.open_actions(tab, false, ctx);
                if self.action_tab != ActionTab::Closed
                    && self.container_tray.is_some()
                    && let Some(index) = self.action_focus.or_else(|| {
                        self.action_tree.borrow_owner().rows.iter().position(|row| {
                            row.kind == crate::screens::control_desk::RowKind::Action
                        })
                    })
                {
                    self.action_focus = Some(index);
                    ctx.focus_control(crate::screens::control_desk::action_row_focus(index));
                }
                task
            }
            LiveAction::ControlActionsDials => {
                if self.cover.blocks_input() {
                    return Task::none();
                }
                self.open_actions(ActionTab::Dials, false, ctx)
            }
            LiveAction::ControlToggleRail => {
                // `toggleRail`: only the
                // below-960 overlay is visible.
                if ctx.window_size().width < COMPACT_DRAWER_WIDTH && self.cover.blocks_input() {
                    self.device_drawer_open = !self.device_drawer_open;
                }
                Task::none()
            }
            LiveAction::ControlPagePrevious => self.carousel_adjacent(-1, Source::Keyboard, ctx),
            LiveAction::ControlPageNext => self.carousel_adjacent(1, Source::Keyboard, ctx),
            LiveAction::ControlUndo => self.history(false, ctx),
            LiveAction::ControlRedo => self.history(true, ctx),
            _ => Task::none(),
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "accessibility activation exhaustively mirrors every rendered control"
    )]
    pub(super) fn activate(&mut self, id: &FocusId, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if let Some(task) = self.activate_anchor(id, ctx) {
            return task;
        }
        if id.0 == crate::screens::control_desk::CONTAINER_ADD_FOCUS
            || id.0.starts_with(&format!(
                "{}-",
                crate::screens::control_desk::CONTAINER_ADD_FOCUS
            ))
        {
            return self.add_stage_step(ctx);
        }
        let anchor = |width| Rectangle::new(Point::ORIGIN, Size::new(width, CONTROL_HEIGHT));
        match id.0.as_str() {
            "containerTrayClose" => self.request_navigation(
                PendingNavigation::Container(ContainerCommand::CloseButton),
                ctx,
            ),
            SETUP_FOCUS | SETUP_ENTRY_FOCUS | DRAWER_PREPARE => self.set_up(ctx),
            DRAWER_TOGGLE | DRAWER_BACK => {
                self.device_drawer_open = !self.device_drawer_open;
                Task::none()
            }
            DRAWER_PLUGINS => self.reduce(Message::DrawerPlugins, ctx),
            DRAWER_SETTINGS => self.reduce(Message::DrawerDeviceSettings, ctx),
            DEVICE_SELECT_FOCUS => {
                self.open_select(SelectKind::Device, anchor(SELECT_WIDTH), ctx);
                Task::none()
            }
            PROFILE_SELECT_FOCUS => {
                self.open_select(SelectKind::Profile, anchor(SELECT_WIDTH), ctx);
                Task::none()
            }
            SAVE_AS_FOCUS => self.reduce(Message::OpenSaveAs, ctx),
            DELETE_FOCUS => self.preview_delete_profile(ctx),
            PROFILES_FOCUS => {
                self.request_deck_profiles(ctx);
                Task::none()
            }
            CANVAS_FOCUS => {
                ctx.focus().keyboard_used();
                self.activate_slot(self.selection, true, ctx)
            }
            RAIL_KEYS_FOCUS => self.open_actions(ActionTab::Keys, false, ctx),
            RAIL_DIALS_FOCUS => self.open_actions(ActionTab::Dials, false, ctx),
            PANEL_TABS_FOCUS => {
                ctx.focus_text_input(FocusId(ACTION_SEARCH_FOCUS.to_owned()));
                Task::none()
            }
            PAGE_MOVE_EARLIER_FOCUS => self.carousel_event(CarouselEvent::MoveEarlier, ctx),
            PAGE_DELETE_FOCUS => self.carousel_event(CarouselEvent::DeletePage, ctx),
            PAGE_MOVE_LATER_FOCUS => self.carousel_event(CarouselEvent::MoveLater, ctx),
            // An activation routed here (assistive technology; the
            // strip handles the keys) opens the picker at the display.
            TOUCH_STRIP_FOCUS => self.open_touch_picker(
                self.touch_display_anchor
                    .unwrap_or_else(|| anchor(TOUCH_PICKER_WIDTH)),
                ctx,
            ),
            APPEARANCE_COLOUR_FOCUS => {
                self.open_colour_picker(ctx);
                Task::none()
            }
            APPEARANCE_IMAGE_FOCUS => self.reduce(Message::ChooseAppearanceImage, ctx),
            APPEARANCE_CLEAR_IMAGE_FOCUS => self.reduce(Message::ClearAppearanceImage, ctx),
            APPEARANCE_CLEAR_FOCUS => self.clear_appearance(ctx),
            DIALOG_CANCEL_FOCUS => self.reduce(Message::CloseDialog, ctx),
            DIALOG_ACCEPT_FOCUS => self.confirm(ctx),
            "controlCarousel-previous" => self.carousel_adjacent(-1, Source::Accessibility, ctx),
            "controlCarousel-next" => self.carousel_adjacent(1, Source::Accessibility, ctx),
            "controlCarousel-new-page" | "controlCarousel-slot" => self.new_page(ctx),
            value if value.starts_with("controlCarousel-page-") => {
                let page = value.trim_start_matches("controlCarousel-page-").to_owned();
                self.carousel_event(CarouselEvent::Chip(page), ctx)
            }
            value if value.starts_with("controlActionRow-") => {
                let Some(index) = value
                    .trim_start_matches("controlActionRow-")
                    .parse::<usize>()
                    .ok()
                else {
                    return Task::none();
                };
                let row = self.action_tree.borrow_owner().rows.get(index).map(|row| {
                    (row.kind, row.key.clone()) // clone: activation owns the branch key after the projection borrow.
                });
                match row {
                    Some((RowKind::Action, _)) => {
                        self.action_tree_event(TreeEvent::Placed(index), ctx)
                    }
                    Some((_, key)) => self.action_tree_event(TreeEvent::BranchToggled(key), ctx),
                    None => Task::none(),
                }
            }
            value if value.starts_with("containerTrayRow-") => {
                let Some(index) = value
                    .trim_start_matches("containerTrayRow-")
                    .parse::<usize>()
                    .ok()
                    .and_then(|row| {
                        self.container_tray
                            .as_ref()
                            .and_then(|stage| stage.visible_children.get(row))
                            .copied()
                    })
                else {
                    return Task::none();
                };
                self.request_navigation(
                    PendingNavigation::Container(ContainerCommand::Select(index)),
                    ctx,
                )
            }
            value if value.starts_with("containerTrayList-") => value
                .trim_start_matches("containerTrayList-")
                .parse::<i64>()
                .ok()
                .map_or_else(Task::none, |list| {
                    self.request_navigation(
                        PendingNavigation::Container(ContainerCommand::List(list)),
                        ctx,
                    )
                }),
            value if value.starts_with("containerTraySlot-") => self.request_navigation(
                PendingNavigation::Container(ContainerCommand::Slot(
                    value.trim_start_matches("containerTraySlot-").to_owned(),
                )),
                ctx,
            ),
            value if value.starts_with(DRAWER_DEVICE_PREFIX) => {
                let wanted = value.trim_start_matches(DRAWER_DEVICE_PREFIX);
                let device = ctx
                    .deck()
                    .model()
                    .devices
                    .iter()
                    .find(|device| device.parts().device_id.as_str() == wanted)
                    .map(|device| device.parts().device_id.clone()); // clone: the root owns the selected device id.
                device.map_or_else(Task::none, |device| {
                    self.request_navigation(PendingNavigation::Device(device), ctx)
                })
            }
            _ => {
                if let Some(choice) = touch_choice_of(id) {
                    self.choose_touch_strip(choice, ctx)
                } else {
                    tracing::debug!(focus_id = %id.0, "ignored unhandled focus activation");
                    Task::none()
                }
            }
        }
    }

    /// The activation-only anchors that carry a value: a tab of
    /// the panel header or the placement tabs, a row of the open select
    /// menu, a touch-strip zone that is not the roving stop. Each answers
    /// an accessibility Click with the message its pointer click sends; the
    /// values come from the widgets' reverse helpers, never parsed here.
    pub(super) fn activate_anchor(
        &mut self,
        id: &FocusId,
        ctx: &mut RootCtx<'_>,
    ) -> Option<Task<Message>> {
        let panel = FocusId(PANEL_TABS_FOCUS.to_owned());
        if let Some(value) = OmTabs::<Message>::tab_value(&panel, id) {
            return Some(self.reduce(Message::ActionsTab(value.to_owned()), ctx));
        }
        let fit = FocusId(APPEARANCE_FIT_FOCUS.to_owned());
        if let Some(value) = OmTabs::<Message>::tab_value(&fit, id) {
            return Some(self.reduce(Message::AppearanceFit(value.to_owned()), ctx));
        }
        if let Some(menu) = &self.edit_menu
            && let Some(value) = OmMenu::<Message>::row_value(EDIT_MENU_FOCUS, id)
        {
            if !menu.enablement.allows(value) {
                return Some(Task::none());
            }
            let value = value.to_owned();
            let index = menu
                .enablement
                .rows()
                .iter()
                .position(|row| row.value == value)?;
            let close = self.edit_menu_event(MenuEvent::Close, ctx);
            let trigger = self.edit_menu_event(MenuEvent::Triggered { index, value }, ctx);
            return Some(Task::batch([close, trigger]));
        }
        if let Some(kind) = self.select_menu.as_ref().map(|menu| menu.kind)
            && let Some(value) = OmMenu::<Message>::row_value(select_trigger(kind), id)
        {
            let value = value.to_owned();
            let index = Self::menu_rows(kind, ctx.deck())
                .iter()
                .position(|row| row.value == value)?;
            // A row click closes, then triggers.
            let close = self.select_menu_event(MenuEvent::Close, ctx);
            let trigger = self.select_menu_event(MenuEvent::Triggered { index, value }, ctx);
            return Some(Task::batch([close, trigger]));
        }
        if id.0 == crate::screens::control_desk::INFOBAR_FOCUS {
            return Some(self.infobar_event(StripEvent::Activated(0), ctx));
        }
        strip_zone_index(id).map(|index| self.strip_event(StripEvent::Activated(index), ctx))
    }

    pub(super) fn canvas_key(&mut self, chord: &KeyChord, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let plain = chord.modifiers.is_empty();
        // Shift alone moves the control; Alt, Ctrl or Logo with it do not.
        let shift_only = chord.modifiers == iced::keyboard::Modifiers::SHIFT;
        match &chord.key {
            Key::Character(text)
                if chord.modifiers.control()
                    && !chord.modifiers.alt()
                    && !chord.modifiers.logo()
                    && !chord.modifiers.shift()
                    && text.eq_ignore_ascii_case("c") =>
            {
                self.copy_selection(ctx);
                Task::none()
            }
            Key::Character(text)
                if chord.modifiers.control()
                    && !chord.modifiers.alt()
                    && !chord.modifiers.logo()
                    && !chord.modifiers.shift()
                    && text.eq_ignore_ascii_case("x") =>
            {
                self.cut_page_control(ctx)
            }
            Key::Character(text)
                if chord.modifiers.control()
                    && !chord.modifiers.alt()
                    && !chord.modifiers.logo()
                    && !chord.modifiers.shift()
                    && text.eq_ignore_ascii_case("v") =>
            {
                self.paste(ctx)
            }
            Key::Character(text)
                if chord.modifiers.control()
                    && !chord.modifiers.alt()
                    && !chord.modifiers.logo()
                    && !chord.modifiers.shift()
                    && text.eq_ignore_ascii_case("d") =>
            {
                self.duplicate_page_control(ctx)
            }
            Key::Named(Named::ArrowLeft) if shift_only => self.move_page_control(-1, 0, ctx),
            Key::Named(Named::ArrowRight) if shift_only => self.move_page_control(1, 0, ctx),
            Key::Named(Named::ArrowUp) if shift_only => self.move_page_control(0, -1, ctx),
            Key::Named(Named::ArrowDown) if shift_only => self.move_page_control(0, 1, ctx),
            // Home and End select the first and last control of the
            // focused row, as the arrows select.
            Key::Named(named @ (Named::Home | Named::End)) if plain => {
                let from = self.keyboard_target(ctx);
                let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str()) else {
                    return Task::none();
                };
                let end = *named == Named::End;
                let next = match from {
                    Selection::Key(index) if scope.columns > 0 => {
                        let row = index / scope.columns * scope.columns;
                        Selection::Key(if end { row + scope.columns - 1 } else { row })
                    }
                    Selection::Dial(_) if scope.dials > 0 => {
                        Selection::Dial(if end { scope.dials - 1 } else { 0 })
                    }
                    Selection::Key(_) | Selection::Dial(_) | Selection::Infobar => {
                        return Task::none();
                    }
                };
                ctx.focus().keyboard_used();
                self.request_navigation(
                    crate::screens::control_desk::PendingNavigation::Rove(next),
                    ctx,
                )
            }
            Key::Named(Named::ArrowLeft) if plain => self.rove(-1, 0, ctx),
            Key::Named(Named::ArrowRight) if plain => self.rove(1, 0, ctx),
            Key::Named(Named::ArrowUp) if plain => self.rove(0, -1, ctx),
            Key::Named(Named::ArrowDown) if plain => self.rove(0, 1, ctx),
            // D and Delete act on the focused control.
            Key::Named(Named::Delete) if plain => {
                let target = self.keyboard_target(ctx);
                self.request_remove(target, ctx)
            }
            Key::Character(text) if plain && text.eq_ignore_ascii_case("d") => {
                let target = self.keyboard_target(ctx);
                self.request_remove(target, ctx)
            }
            _ => Task::none(),
        }
    }

    /// `moveCanvasFocus`: the
    /// ring moves with the selection.
    ///
    /// The arrow moves from the focused stop, and the move is a
    /// navigation: it selects the slot and a docked editor
    /// follows only through the guard, which refuses while busy or awaiting
    /// an echo, refuses an invalid form with its notice, and flushes a dirty
    /// one before it moves.
    pub(super) fn rove(
        &mut self,
        horizontal: i32,
        vertical: i32,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let from = self.keyboard_target(ctx);
        self.rove_from(from, horizontal, vertical, ctx)
    }

    /// An arrow on the touch display's own stop: ↓ enters
    /// the dials at the strip's roving zone, and ←, ↑ and → move as from
    /// that zone, so the arrows never stop at the panel. Any other key is
    /// left alone: the stop has no control for Delete or D to remove.
    pub(super) fn touch_display_key(
        &mut self,
        chord: &KeyChord,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if !chord.modifiers.is_empty() {
            return Task::none();
        }
        let (horizontal, vertical) = match &chord.key {
            Key::Named(Named::ArrowLeft) => (-1, 0),
            Key::Named(Named::ArrowRight) => (1, 0),
            Key::Named(Named::ArrowUp) => (0, -1),
            Key::Named(Named::ArrowDown) => (0, 1),
            _ => return Task::none(),
        };
        let zone =
            crate::screens::control_desk::strip_stop_index(self.selection, self.selection_active);
        self.rove_from(Selection::Dial(zone), horizontal, vertical, ctx)
    }

    /// The arrow move of [`Self::rove`], from the stop `from`.
    pub(super) fn rove_from(
        &mut self,
        from: Selection,
        horizontal: i32,
        vertical: i32,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        let next = from.rove_with_infobar(
            horizontal,
            vertical,
            scope.columns,
            scope.rows,
            scope.dials,
            scope.infobar,
        );
        ctx.focus().keyboard_used();
        self.request_navigation(PendingNavigation::Rove(next), ctx)
    }
}
