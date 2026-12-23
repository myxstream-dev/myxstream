//! Footer text, focus regions and landing-exit methods.

use super::{
    ActionTab, AutoswitchActivity, CANVAS_FOCUS, CarouselStop, ContainerCommand, ControlActivity,
    ControlActivityState, ControlDesk, ControlFooter, ControlTimer, Controller, DeckLinkState,
    FocusId, FooterScope, Message, PAGE_DELETE_FOCUS, PAGE_MOVE_EARLIER_FOCUS,
    PAGE_MOVE_LATER_FOCUS, PANEL_TABS_FOCUS, PendingNavigation, RAIL_DIALS_FOCUS, RAIL_KEYS_FOCUS,
    RootCtx, RowKind, SETUP_OPEN, SETUP_PRIMARY, SaveState, Selection, SetupChoice, SetupFlow,
    Severity, TOUCH_STRIP_FOCUS, Task, focused_carousel_stop, parse_drop_target,
    shown_deck_has_dials, shown_deck_has_infobar, strip_zone_index,
};

impl ControlDesk {
    /// `footerHint` and `footerStatus`, reported
    /// to the shell's footer, which draws them.
    pub(in crate::screens::control_desk) fn refresh_footer(&mut self, ctx: &mut RootCtx<'_>) {
        if self
            .save_as_notice
            .as_ref()
            .is_some_and(|notice| !notice.is_current(ctx.deck()))
        {
            self.save_as_notice = None;
            ctx.cancel_control(ControlTimer::SaveAsNotice);
        }
        self.refresh_stale_draft_notice(ctx);
        self.park_disabled_page_control_focus(ctx);
        self.park_orphaned_editor_focus(ctx);
        self.refresh_default_action(ctx);
        if let Some(switch) = &self.deck_switch {
            self.footer_hint.clone_from(&switch.footer_hint);
            self.footer_status = self.footer_status_text(ctx);
        } else {
            self.footer_hint = self.footer_hint_text(ctx);
            self.footer_status = self.footer_status_text(ctx);
        }
        let activity = self.footer_activity(ctx);
        let scope = match &self.setup {
            SetupFlow::Choose(chooser) if chooser.order.len() == 1 => {
                FooterScope::ControlSetupChooseSingle
            }
            SetupFlow::Choose(_) => FooterScope::ControlSetupChoose,
            SetupFlow::Configure(_) => FooterScope::ControlSetupConfigure,
            SetupFlow::Progress(_) => FooterScope::ControlSetupProgress,
            SetupFlow::Error(_) | SetupFlow::Ready { .. } => FooterScope::ControlSetupAction,
            SetupFlow::Inactive => FooterScope::Control,
        };
        let unchanged = ctx.footer().control.as_ref().is_some_and(|footer| {
            footer.hint == self.footer_hint
                && footer.status == self.footer_status
                && footer.activity.as_ref() == &activity
                && footer.scope == scope
        });
        if !unchanged {
            ctx.footer().control = Some(ControlFooter {
                hint: self.footer_hint.clone(), // clone: the shell's footer owns what it draws.
                status: self.footer_status.clone(), // clone: as above.
                activity: Box::new(activity),
                scope,
                opacity: self.chrome_opacity.clone(), // clone: the footer observes exact evidence seeks and live ticks.
            });
        }
    }

    /// Return's folded-keyboard fallback exists only while a truthful,
    /// enabled set-up primary is visible. Every transition and non-action
    /// state explicitly clears it.
    pub(super) fn refresh_default_action(&self, ctx: &mut RootCtx<'_>) {
        let target = if self.setup_transition.is_some() {
            None
        } else {
            match &self.setup {
                SetupFlow::Configure(configure)
                    if configure.restore_confirmation.is_none()
                        && (configure.choice != SetupChoice::Audio
                            || (!configure.loading_targets && !configure.targets.is_empty())) =>
                {
                    Some(SETUP_PRIMARY)
                }
                SetupFlow::Ready { .. } => Some(SETUP_OPEN),
                SetupFlow::Inactive
                | SetupFlow::Choose(_)
                | SetupFlow::Configure(_)
                | SetupFlow::Progress(_)
                | SetupFlow::Error(_) => None,
            }
        };
        ctx.set_default_action(target.map(|target| FocusId(target.to_owned())));
    }

    /// The footer while a control or action drag is in flight
    /// (`dragHint`).
    #[expect(
        clippy::too_many_lines,
        reason = "one status projection names every accepted and refused drag result"
    )]
    pub(super) fn drag_hint_text(&self, ctx: &mut RootCtx<'_>) -> String {
        if let Some(page) = self.carousel.hovered_page()
            && let Some(index) = self
                .slots
                .iter()
                .filter(|slot| !slot.new_page)
                .position(|slot| slot.id == page)
        {
            return format!("Hold to move to page {}", index + 1);
        }
        // A page control dragged into a tray is named by its action, as
        // the tray names what it holds; every other drag by its ghost's
        // label (the action or the contained action).
        let label = self
            .control_drag
            .as_ref()
            .and_then(|drag| self.stored_control_at(drag.source, ctx))
            .and_then(|control| {
                let plugins = ctx.deck().plugins();
                crate::screens::control_desk::stage_child_metadata(
                    &control,
                    plugins.catalog.as_ref(),
                    &plugins.packages,
                )
                .map(|metadata| metadata.0)
            })
            .unwrap_or_else(|| ctx.drag().ghost_label().to_owned());
        if self.drag_refused
            && let (Some(drag), Some(target)) = (
                self.action_drag.as_ref(),
                ctx.drag().hovered().and_then(parse_drop_target),
            )
            && let Some(reason) = self.action_drop_refusal_body(drag, &target, ctx)
        {
            return format!("{reason} · Esc cancels");
        }
        if self.drag_refused
            && let (Some(source), Some(stage), Some(target)) = (
                self.container_drag,
                self.container_tray.as_ref(),
                ctx.drag().hovered().and_then(parse_drop_target),
            )
        {
            let selection = match target.kind {
                crate::screens::control_desk::SlotKind::Key => Selection::Key(target.index),
                crate::screens::control_desk::SlotKind::Dial => Selection::Dial(target.index),
                crate::screens::control_desk::SlotKind::Infobar => Selection::Infobar,
            };
            if let Some(child) = self
                .stored_control_at(stage.parent, ctx)
                .and_then(|control| {
                    crate::screens::control_desk::container_children(&control)
                        .get(source)
                        .map(|child| (*child).clone()) // clone: refusal checking needs an owned child after the control borrow.
                })
                .and_then(|child| {
                    crate::screens::control_desk::NestedControlSpec::try_from(child).ok()
                })
                && let Some(reason) = self.nested_drop_refusal_body(&child, selection, ctx)
            {
                return format!("{reason} · Esc cancels");
            }
        }
        if self.drag_refused
            && let (Some(source), Some(stage), Some((list, _))) = (
                self.container_drag,
                self.container_tray.as_ref(),
                ctx.drag().hovered().and_then(|target| {
                    crate::screens::control_desk::container_insertion(&target.0)
                }),
            )
            && let Some(reason) = self.container_list_refusal(
                stage.parent,
                list,
                Some(source),
                ctx.modifiers().control(),
                ctx,
            )
        {
            return format!("{reason} · Esc cancels");
        }
        // A page control over an open tray's empty slot: the refusal's reason, else the move or (with Ctrl) the copy,
        // naming the slot.
        if let (Some(drag), Some(slot)) = (
            self.control_drag.as_ref(),
            ctx.drag()
                .hovered()
                .and_then(|target| target.0.strip_prefix("container-slot:"))
                .map(str::to_owned),
        ) {
            if let Some(reason) = self.page_control_slot_refusal(drag.source, &slot, ctx) {
                return format!("{reason} · Esc cancels");
            }
            let verb = if ctx.modifiers().control() {
                "copy"
            } else {
                "move"
            };
            let slot = self.tray_slot_label(&slot, ctx);
            return format!("Release to {verb} {label} to {slot} · Esc cancels");
        }
        // A page control over an open tray or over a container on the page:
        // the refusal's reason, else the move or
        // (with Ctrl) the copy, naming the container as the tray header does.
        if let Some(drag) = self.control_drag.as_ref() {
            let hovered = ctx.drag().hovered().cloned();
            let insertion = hovered
                .as_ref()
                .and_then(|target| crate::screens::control_desk::container_insertion(&target.0));
            let target = if insertion.is_some() {
                self.container_tray.as_ref().map(|stage| stage.parent)
            } else {
                hovered
                    .as_ref()
                    .and_then(parse_drop_target)
                    .and_then(|target| match target.kind {
                        crate::screens::control_desk::SlotKind::Key => {
                            Some(Selection::Key(target.index))
                        }
                        crate::screens::control_desk::SlotKind::Dial => {
                            Some(Selection::Dial(target.index))
                        }
                        crate::screens::control_desk::SlotKind::Infobar => None,
                    })
                    .filter(|selection| {
                        *selection != drag.source
                            && self.container_context(*selection, ctx).is_some()
                    })
            };
            if let Some(parent) = target {
                let reason = self
                    .stored_control_at(drag.source, ctx)
                    .and_then(|control| {
                        crate::screens::control_desk::NestedControlSpec::try_from(control).ok()
                    })
                    .and_then(|child| self.nested_drop_refusal_body(&child, parent, ctx))
                    .or_else(|| {
                        insertion.and_then(|(list, _)| {
                            self.container_list_refusal(parent, list, None, true, ctx)
                        })
                    });
                if let Some(reason) = reason {
                    return format!("{reason} · Esc cancels");
                }
                if let Some(context) = self.container_context(parent, ctx) {
                    let verb = if ctx.modifiers().control() {
                        "copy"
                    } else {
                        "move"
                    };
                    return format!(
                        "Release to {verb} {label} to {} · {} · Esc cancels",
                        context.name,
                        parent.slot_name()
                    );
                }
            }
        }
        // A tile over the page: another container or an empty control of
        // its kind names the result. Its own container, an ordinary control
        // and an empty control of the other kind are silent targets:
        // they keep the drag's idle line.
        if let Some(target) = ctx.drag().hovered().and_then(parse_drop_target)
            && let (Some(source), Some(stage)) = (self.container_drag, self.container_tray.as_ref())
        {
            let selection = match target.kind {
                crate::screens::control_desk::SlotKind::Key => Selection::Key(target.index),
                crate::screens::control_desk::SlotKind::Dial => Selection::Dial(target.index),
                crate::screens::control_desk::SlotKind::Infobar => Selection::Infobar,
            };
            let copy = ctx.modifiers().control();
            let child_controller = self
                .container_tiles
                .iter()
                .find(|tile| tile.stored_index == source)
                .map(|tile| tile.controller);
            let occupied = self.slot_has_control(selection, ctx);
            if selection != stage.parent
                && occupied
                && let Some(context) = self.container_context(selection, ctx)
            {
                let verb = if copy { "copy" } else { "move" };
                return format!(
                    "Release to {verb} {label} to {} · {} · Esc cancels",
                    context.name,
                    selection.slot_name()
                );
            }
            if !occupied
                && child_controller.is_some_and(|controller| {
                    crate::screens::control_desk::compatible_slot(controller, target.kind)
                })
            {
                let destination = selection.slot_name();
                return if copy {
                    format!("Release to copy {label} to {destination} · Esc cancels")
                } else {
                    format!("Release to place {label} on {destination} · Esc cancels")
                };
            }
        }
        if let Some(slot) = ctx
            .drag()
            .hovered()
            .and_then(|target| target.0.strip_prefix("container-slot:"))
            .map(str::to_owned)
        {
            let occupied = self.stage_slot_child(&slot, ctx).is_some();
            let slot_label = self
                .container_tray
                .as_ref()
                .and_then(|stage| self.container_context(stage.parent, ctx))
                .and_then(|context| context.declaration.slots)
                .and_then(|selector| {
                    selector.options.into_iter().find_map(|option| {
                        (option.value.as_str() == Some(slot.as_str())).then_some(option.label)
                    })
                })
                .unwrap_or(slot);
            if self.container_drag.is_some() {
                return if ctx.modifiers().control() && occupied {
                    format!(
                        "{slot_label} already has an action. Remove it first, or use an empty slot. · Esc cancels"
                    )
                } else if ctx.modifiers().control() {
                    format!("Release to copy {label} to {slot_label} · Esc cancels")
                } else if occupied {
                    format!("Release to swap {label} with {slot_label} · Esc cancels")
                } else {
                    format!("Release to fill {slot_label} with {label} · Esc cancels")
                };
            }
            if self.action_drag.is_some() && !occupied {
                return format!("Release to fill {slot_label} with {label} · Esc cancels");
            }
            if self.action_drag.is_some() && occupied {
                return format!(
                    "{slot_label} already has an action. Remove it first, or use an empty slot. · Esc cancels"
                );
            }
        }
        if let Some((list, insertion)) = ctx
            .drag()
            .hovered()
            .and_then(|target| crate::screens::control_desk::container_insertion(&target.0))
        {
            let target_children = self.container_tray.as_ref().map_or_else(Vec::new, |stage| {
                if let Some(list) = list {
                    self.stored_control_at(stage.parent, ctx)
                        .map_or_else(Vec::new, |control| {
                            crate::screens::control_desk::container_children(&control)
                                .iter()
                                .enumerate()
                                .filter_map(|(index, child)| {
                                    (crate::screens::control_desk::child_list(child) == Some(list))
                                        .then_some(index)
                                })
                                .collect()
                        })
                } else {
                    stage.visible_children.clone() // clone: status calculation owns the target row's indices.
                }
            });
            let shown = target_children.len();
            let insertion = self.container_drag.map_or(insertion, |source| {
                if ctx.modifiers().control() {
                    return insertion;
                }
                target_children
                    .iter()
                    .position(|candidate| *candidate == source)
                    .map_or(insertion, |source_position| {
                        insertion.saturating_sub(usize::from(insertion > source_position))
                    })
            });
            let container_adds = self.container_drag.is_some_and(|source| {
                ctx.modifiers().control() || !target_children.contains(&source)
            });
            let result_count = shown.saturating_add(usize::from(
                self.action_drag.is_some() || self.control_drag.is_some() || container_adds,
            ));
            // A panel drag inserts or appends; it never moves.
            let verb = if self.action_drag.is_some() {
                if insertion >= shown {
                    "append"
                } else {
                    "insert"
                }
            } else if self.control_drag.is_some()
                || (self.container_drag.is_some() && ctx.modifiers().control())
            {
                "copy"
            } else if self.container_drag.is_some() {
                "move"
            } else if insertion >= shown {
                "append"
            } else {
                "insert"
            };
            if verb == "append" {
                return format!(
                    "Release to append {label} as action {result_count} of {result_count} · Esc cancels"
                );
            }
            if verb == "move" {
                return format!(
                    "Release to move {label} to action {} of {result_count} · Esc cancels",
                    insertion.saturating_add(1)
                );
            }
            return format!(
                "Release to {verb} {label} as action {} of {result_count} · Esc cancels",
                insertion.saturating_add(1)
            );
        }
        if !self.drag_refused
            && self.action_drag.is_some()
            && let Some(target) = ctx.drag().hovered().and_then(parse_drop_target)
        {
            let selection = match target.kind {
                crate::screens::control_desk::SlotKind::Key => Selection::Key(target.index),
                crate::screens::control_desk::SlotKind::Dial => Selection::Dial(target.index),
                crate::screens::control_desk::SlotKind::Infobar => Selection::Infobar,
            };
            if let (Some(context), Some(control)) = (
                self.container_context(selection, ctx),
                self.stored_control_at(selection, ctx),
            ) {
                let children = crate::screens::control_desk::container_children(&control);
                if let Some(slots) = &context.declaration.slots
                    && let Some(empty) = slots.options.iter().find(|option| {
                        option.value.as_str().is_some_and(|slot| {
                            !children.iter().any(|child| {
                                crate::screens::control_desk::child_slot(child) == Some(slot)
                            })
                        })
                    })
                {
                    return format!("Release to fill {} with {label} · Esc cancels", empty.label);
                }
                let count = children.len().saturating_add(1);
                return format!(
                    "Release to append {label} to {} · {} as action {count} of {count} · Esc cancels",
                    context.name,
                    selection.slot_name()
                );
            }
        }
        // `dragHoverSlot` is set only over an accepting slot
        // (`canAcceptVisibleDrop`).
        let hovered = ctx.drag().hovered().and_then(parse_drop_target);
        let accepts = hovered.as_ref().is_some_and(|target| {
            let valid = match (&self.control_drag, &self.action_drag) {
                (Some(drag), _) => Self::valid_control_drop(drag, target, ctx),
                (None, Some(drag)) => self.valid_action_drop(drag, target, ctx),
                (None, None) => false,
            };
            valid && !self.editor_status.dirty
        });
        if accepts {
            let container = self.action_drag.as_ref().is_some_and(|drag| {
                let Some(catalog) = ctx.deck().plugins().catalog.as_ref() else {
                    return false;
                };
                match drag.action {
                    crate::screens::control_desk::ActionChoice::Builtin(index) => catalog
                        .get()
                        .builtin
                        .get()
                        .actions
                        .as_slice()
                        .get(index)
                        .is_some_and(|action| action.children.is_some()),
                    crate::screens::control_desk::ActionChoice::Plugin { .. } => false,
                }
            });
            if container {
                return format!("Release to place {label} · Esc cancels");
            }
            return "Release to assign".to_owned();
        }
        let dials = self
            .control_drag
            .as_ref()
            .map(|drag| drag.controller)
            .or_else(|| self.action_drag.as_ref().map(|drag| drag.controller))
            == Some(Controller::Encoder);
        format!(
            "Drop on a highlighted {} · hold over a side page to move there · Esc cancels",
            if dials { "dial" } else { "key" }
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one ordered table preserves footer ownership and priority"
    )]
    pub(super) fn footer_hint_text(&self, ctx: &mut RootCtx<'_>) -> String {
        if self.control_drag.is_some()
            || self.action_drag.is_some()
            || self.container_drag.is_some()
        {
            return self.drag_hint_text(ctx);
        }
        if self.cover.blocks_input() && self.deck_switch.is_none() {
            return "Select a key or dial · Alt + ← → pages · Ctrl + F actions".to_owned();
        }
        // The footer describes the focused control. A focused
        // editor control owns it; focus never outlives the
        // editor (`park_orphaned_editor_focus`).
        let in_tray_action = self
            .container_tray
            .as_ref()
            .is_some_and(|tray| tray.selected.is_some());
        if let (Some(id), label) = ctx.focused_label()
            && let Some(hint) = crate::screens::control_editor::footer_hint(
                id,
                label,
                in_tray_action,
                ctx.focused_editor_draft(),
            )
        {
            return hint;
        }
        // A workbench toolbar stop names itself, by the name the desk
        // renders for it now (never a tree read that could be stale).
        // clone: the id outlives the focus borrow while the deck is read.
        let focused = ctx.focus().focused().cloned();
        if let Some(name) = focused.as_ref().and_then(|id| match id.0.as_str() {
            crate::screens::shell::ids::HEADER_KEYS => Some("? Keys"),
            crate::screens::shell::ids::HEADER_SETTINGS => Some("Settings"),
            _ => None,
        }) {
            return format!("{name} · Return/Space activates");
        }
        if let Some(name) = focused
            .as_ref()
            .and_then(|id| self.toolbar_name(id.0.as_str(), ctx.deck()))
        {
            return format!("{name} · Return/Space activates");
        }
        // The actions rail and panel stops describe themselves too.
        if let Some(hint) = focused
            .as_ref()
            .and_then(|id| self.actions_hint(id, ctx.deck()))
        {
            return hint;
        }
        if let Some(stage) = &self.container_tray {
            if focused.as_ref().is_some_and(|id| {
                id.0.starts_with(crate::screens::control_desk::CONTAINER_ADD_FOCUS)
            }) {
                return "Return adds the highlighted action · otherwise opens the actions panel"
                    .to_owned();
            }
            // The selected action's line while focus is on its tile (in a
            // Trigger or Key Logic, its slot).
            if let Some(selected) = stage.selected
                && focused
                    .as_ref()
                    .is_some_and(|id| *id == self.container_child_focus(selected, ctx))
            {
                let position = stage
                    .visible_children
                    .iter()
                    .position(|index| *index == selected)
                    .map_or(1, |position| position + 1);
                let container = self
                    .container_context(stage.parent, ctx)
                    .map_or_else(|| "container".to_owned(), |context| context.name);
                let move_keys =
                    if stage.layout == crate::screens::control_desk::ContainerTrayLayout::Lists {
                        "Shift+↑/↓ moves list"
                    } else {
                        "Shift+←/→ moves"
                    };
                return format!(
                    "Action {position} of {} · ←/→ select · {move_keys} · Ctrl+C copies · Ctrl+D duplicates · Delete removes · Esc back to {container}",
                    stage.visible_children.len()
                );
            }
            if let Some(context) = self.container_context(stage.parent, ctx) {
                let count = self
                    .stored_control_at(stage.parent, ctx)
                    .map_or(0, |control| {
                        crate::screens::control_desk::container_children(&control).len()
                    });
                if count == 0 {
                    return format!(
                        "{} · {} · empty · drag actions in · Return adds the highlighted action · Esc closes",
                        context.name,
                        stage.parent.slot_name()
                    );
                }
                let count = crate::screens::control_desk::action_count_words(count);
                // A missing action's full sentence leads the line, so the
                // status bar keeps it whole when narrower widths drop the
                // trailing segments; the tray heading shows only its short
                // line.
                let missing = self
                    .container_missing_sentence(
                        crate::screens::control_desk::ContainerKind::of(&context.declaration),
                        &stage.parent.slot_name(),
                    )
                    .map_or_else(String::new, |sentence| format!("{sentence} · "));
                return format!(
                    "{missing}{} · {} · {count} · Tab moves into the actions · 1 · 2 switch tabs · Esc closes",
                    context.name,
                    stage.parent.slot_name()
                );
            }
        }
        let focused = ctx.focus().focused();
        match focused_carousel_stop(focused, &self.slots) {
            Some(CarouselStop::MoveEarlier) => {
                return "Return moves this page earlier".to_owned();
            }
            Some(CarouselStop::DeletePage) => return "Return removes this page".to_owned(),
            Some(CarouselStop::MoveLater) => {
                return "Return moves this page later".to_owned();
            }
            Some(CarouselStop::Previous) => {
                return "Return shows the previous page · Alt + ← → pages".to_owned();
            }
            Some(CarouselStop::Chip(page)) => {
                let number = self
                    .slots
                    .iter()
                    .filter(|slot| !slot.new_page)
                    .position(|slot| slot.id == page)
                    .map_or(1, |index| index + 1);
                return format!("Return shows page {number}");
            }
            Some(CarouselStop::NewPage) => return "Return adds a page".to_owned(),
            Some(CarouselStop::Next) => {
                return "Return shows the next page · Alt + ← → pages".to_owned();
            }
            Some(CarouselStop::Slot) | None => {}
        }
        if focused.is_some_and(|id| id.0 == TOUCH_STRIP_FOCUS) {
            return "Touch strip · Return opens the background menu · ↓ enters the dials"
                .to_owned();
        }
        if self.carousel.new_page_current() {
            return "New page · Return creates · Ctrl + D duplicates · Alt + ← → pages".to_owned();
        }
        if let Some(index) = focused.and_then(strip_zone_index) {
            return self.slot_footer_hint(Selection::Dial(index), ctx);
        }
        // The footer names the focused control.
        let target = self.keyboard_target(ctx);
        self.slot_footer_hint(target, ctx)
    }

    /// The footer of a focused actions rail tab, panel tab or tree row
    /// (the footer describes the focused control).
    pub(super) fn actions_hint(&self, id: &FocusId, deck: &DeckLinkState) -> Option<String> {
        match id.0.as_str() {
            RAIL_KEYS_FOCUS => {
                return Some("Key actions · Return/Space opens the panel".to_owned());
            }
            RAIL_DIALS_FOCUS => {
                return Some("Dial actions · Return/Space opens the panel".to_owned());
            }
            PANEL_TABS_FOCUS => {
                let tab = match self.action_tab {
                    ActionTab::Dials => "Dials tab",
                    ActionTab::Infobar => "Infobar tab",
                    ActionTab::Keys | ActionTab::Closed => "Keys tab",
                };
                let switch = if shown_deck_has_dials(deck) || shown_deck_has_infobar(deck) {
                    " · ←/→ switch tabs"
                } else {
                    ""
                };
                return Some(format!(
                    "{tab}{switch} · ↓/Return searches · Esc closes the panel"
                ));
            }
            _ => {}
        }
        let index = crate::screens::control_desk::action_row_index(id)?;
        let row = self.action_tree.borrow_owner().rows.get(index)?;
        Some(match row.kind {
            RowKind::Action => format!(
                "{} · ↑/↓ move · Return/Space assigns · drag onto a slot · Esc closes the panel",
                row.label
            ),
            RowKind::Group | RowKind::Category => format!(
                "{} · ↑/↓ move · ←/→ or Return/Space folds · Esc closes the panel",
                row.label
            ),
        })
    }

    pub(super) fn slot_footer_hint(&self, selection: Selection, ctx: &mut RootCtx<'_>) -> String {
        // The hint describes the focused slot as it is stored: a control
        // left focused when nothing is selected (a closed tray's container)
        // is still occupied.
        if !self.slot_has_control(selection, ctx) {
            return format!("{} · A assigns", selection.slot_name());
        }
        if selection == Selection::Infobar {
            // The Infobar takes no drag and has no neighbour to arrow to.
            return "Infobar · Return opens editor · Delete removes · Ctrl + Z undoes · Alt + ← → pages"
                .to_owned();
        }
        format!(
            "{} {} · Return opens editor · arrows move · Ctrl + drag copies · Delete removes · Ctrl + Z undoes · Alt + ← → pages",
            selection.kind_name(),
            selection.index() + 1
        )
    }

    pub(super) fn park_disabled_page_control_focus(&mut self, ctx: &mut RootCtx<'_>) {
        let control = match ctx.focus().focused().map(|id| id.0.as_str()) {
            Some(PAGE_MOVE_EARLIER_FOCUS) => CarouselStop::MoveEarlier,
            Some(PAGE_DELETE_FOCUS) => CarouselStop::DeletePage,
            Some(PAGE_MOVE_LATER_FOCUS) => CarouselStop::MoveLater,
            _ => return,
        };
        let page_count = self.slots.iter().filter(|slot| !slot.new_page).count();
        let mut pages = self.slots.iter().filter(|slot| !slot.new_page);
        let current = pages.position(|slot| slot.id == self.carousel.state().settled);
        let ready = !self.busy && ctx.deck().shown().is_some() && current.is_some();
        let index = current.unwrap_or_default();
        let enabled = match control {
            CarouselStop::MoveEarlier | CarouselStop::DeletePage => ready && index > 0,
            CarouselStop::MoveLater => ready && index + 1 < page_count,
            CarouselStop::Previous
            | CarouselStop::Chip(_)
            | CarouselStop::NewPage
            | CarouselStop::Next
            | CarouselStop::Slot => true,
        };
        if !enabled {
            ctx.focus().focus_quiet(FocusId(CANVAS_FOCUS.to_owned()));
        }
    }

    /// Tab or Shift+Tab onto a canvas stop. With no docked editor it selects
    /// the control it focuses. With an editor docked, Tab moves
    /// focus and the footer only: the selection and
    /// the editor change only on arrows, Return, a click or the context menu,
    /// so they never disagree and every editor field stays reachable with
    /// forward Tab.
    pub(super) fn select_tabbed_canvas_stop(&mut self, ctx: &mut RootCtx<'_>) {
        if self.pinned.is_some() {
            return;
        }
        let selection = match ctx.focus().focused() {
            Some(id) if id.0 == CANVAS_FOCUS => Some(Selection::Key(self.selection.index())),
            Some(id) if id.0 == crate::screens::control_desk::INFOBAR_FOCUS => {
                Some(Selection::Infobar)
            }
            Some(id) => strip_zone_index(id).map(Selection::Dial),
            None => None,
        };
        if let Some(selection) = selection {
            self.select_slot_now(selection, ctx);
        }
    }

    /// A stale CLI draft of the shown deck's selected profile is a
    /// persistent stale-draft warning while it lasts.
    /// The desk never draws or edits the
    /// draft; the warning clears when deckd reports it gone or current.
    pub(super) fn refresh_stale_draft_notice(&mut self, ctx: &mut RootCtx<'_>) {
        let link = ctx.deck();
        let view = link
            .shown()
            .and_then(|device| link.model().authoring.get(device));
        let stale = view
            .and_then(|view| {
                // The profile the desk draws: the selected one, else the
                // first in order.
                let collection = view.collection.as_ref()?.parts();
                let profile = collection
                    .selected_profile_id
                    .as_ref()
                    .or_else(|| collection.profile_order.as_slice().first())?;
                view.profile(profile)
            })
            .is_some_and(|profile| profile.parts().session.parts().stale);
        if stale == self.stale_draft_notice {
            return;
        }
        self.stale_draft_notice = stale;
        let text = if stale {
            myxstream_ipc::dto::deck::DeckText::DraftStale.as_str()
        } else {
            ""
        };
        ctx.notify(
            crate::screens::control_desk::STALE_DRAFT_SOURCE,
            "Control Desk",
            text,
            Severity::Warning,
            true,
        );
    }

    pub(super) fn footer_status_text(&self, ctx: &mut RootCtx<'_>) -> String {
        let link = ctx.deck();
        if !link.error().is_empty() {
            return link.error().to_owned();
        }
        // `footerStatus`: the deck's error, as
        // the daemon worded it, outranks every save state.
        if !self.error.is_empty() {
            return self.error.clone(); // clone: the footer owns its text.
        }
        if self.cover.blocks_input() {
            return String::new();
        }
        self.footer_activity(ctx).text()
    }

    fn save_state(&self, link: &DeckLinkState) -> SaveState {
        // "Conflict" is a form-edit conflict only; a stale CLI draft is the
        // persistent warning of `refresh_stale_draft_notice`.
        if !link.model().is_connected() {
            SaveState::Offline
        } else if self.editor_status.conflict {
            SaveState::Conflict
        } else if self.editor_status.dirty && self.editor_status.invalid {
            SaveState::Invalid
        } else if self.submitted || self.editor_writing {
            SaveState::Saving
        } else if self.editor_status.awaiting_echo {
            SaveState::AwaitingEcho
        } else if self.editor_status.dirty || self.pending_assign.is_some() {
            SaveState::Editing
        } else {
            SaveState::Clean
        }
    }

    fn autoswitch_activity(link: &DeckLinkState) -> Option<AutoswitchActivity> {
        let view = link
            .shown()
            .and_then(|device| link.model().authoring.get(device));
        let collection = view
            .and_then(|view| view.collection.as_ref())
            .map(myxstream_ipc::dto::deck::authoring::CollectionHeader::parts);
        // The prefix names the profile a
        // Profile Autoswitch rule showed and the rule's app, from the shown
        // deck's context decision. With myXstream focused the deck is
        // back on the chosen profile and the prefix describes the last
        // decision made for another app.
        link.shown()
            .and_then(|shown| link.model().device(shown))
            .and_then(|device| {
                let rules = collection.map_or(&[][..], |collection| {
                    collection.context.parts().rules.as_slice()
                });
                let matched = crate::vm::settings::auto_switched(&device.parts().context, rules)?;
                let name = view?.profile(matched.profile_id)?.parts().name.as_str();
                let app = rules
                    .iter()
                    .find(|candidate| &candidate.id == matched.rule_id)
                    .map(|rule| rule.name.as_str())
                    .filter(|rule| !rule.is_empty())
                    .unwrap_or(matched.application_class);
                Some(AutoswitchActivity {
                    profile: name.to_owned(),
                    application: app.to_owned(),
                })
            })
    }

    fn footer_activity(&self, ctx: &mut RootCtx<'_>) -> ControlActivity {
        // A device switch holds the preceding deck visually while the target
        // view loads, but its activity must already stop naming that deck.
        if self.cover.blocks_input() && self.deck_switch.is_none() {
            return ControlActivity::default();
        }
        let link = ctx.deck();
        let state = self.save_state(link);
        let outranks = matches!(
            state,
            SaveState::Offline | SaveState::Conflict | SaveState::Saving | SaveState::Invalid
        );
        if !outranks && !self.operation_notice.is_empty() {
            return ControlActivity {
                state: ControlActivityState::Status(self.operation_notice.clone()), // clone: the footer owns its text.
                autoswitch: None,
            };
        }
        let text = if state == SaveState::Clean {
            // clone: the footer owns its current notice.
            self.save_as_notice
                .as_ref()
                .map_or_else(String::new, |notice| notice.text.clone()) // clone: the rendered footer owns its text.
        } else {
            state.text()
        };
        let state = ControlActivityState::Status(text);
        ControlActivity {
            state,
            autoswitch: Self::autoswitch_activity(link),
        }
    }

    /// The F6 regions in focus order, each with the control focus enters
    /// it on: the
    /// toolbar, the deck, the tray with a container selected, the editor,
    /// the actions panel or its rail, and the status bar.
    pub(super) fn focus_regions(
        &self,
        ctx: &mut RootCtx<'_>,
    ) -> Vec<(crate::screens::control_desk::FocusRegion, FocusId)> {
        use crate::screens::control_desk::FocusRegion;
        let mut regions = vec![(
            FocusRegion::Toolbar,
            FocusId(crate::screens::control_desk::DEVICE_SELECT_FOCUS.to_owned()),
        )];
        regions.push((
            FocusRegion::Deck,
            FocusId(crate::screens::control_desk::CANVAS_FOCUS.to_owned()),
        ));
        if let Some(entry) = self.tray_entry_focus(ctx) {
            regions.push((FocusRegion::Tray, entry));
        }
        if let Some(pinned) = &self.pinned {
            // A selected action's editor draws its own tab strip.
            let tabs = if pinned.child.is_some() {
                "editor.child-tabs"
            } else {
                "editor.tabs"
            };
            regions.push((FocusRegion::Editor, FocusId(tabs.to_owned())));
        }
        regions.push((
            FocusRegion::Panel,
            FocusId(
                if self.action_tab == ActionTab::Closed {
                    crate::screens::control_desk::RAIL_KEYS_FOCUS
                } else {
                    crate::screens::control_desk::PANEL_TABS_FOCUS
                }
                .to_owned(),
            ),
        ));
        regions.push((FocusRegion::StatusBar, FocusId("footerHint".to_owned())));
        regions
    }

    /// The region that holds the focused control `id`.
    pub(super) fn focus_region_of(id: &FocusId) -> crate::screens::control_desk::FocusRegion {
        use crate::screens::control_desk::FocusRegion;
        let id_text = id.0.as_str();
        if id_text.starts_with("containerTray")
            || id_text.starts_with(crate::screens::control_desk::CONTAINER_ADD_FOCUS)
        {
            FocusRegion::Tray
        } else if crate::screens::control_editor::owns_focus(id)
            || id_text.starts_with("route.")
            || id_text.starts_with("container-child")
        {
            FocusRegion::Editor
        } else if id_text.starts_with("controlAction")
            || id_text.starts_with("actionsPanel")
            || id_text.starts_with("action:")
        {
            FocusRegion::Panel
        } else if id_text == "footerHint" {
            FocusRegion::StatusBar
        } else if id_text == crate::screens::control_desk::CANVAS_FOCUS
            || id_text.starts_with(crate::screens::control_desk::STRIP_ZONE_PREFIX)
            || id_text == crate::screens::control_desk::TOUCH_STRIP_FOCUS
            || id_text == crate::screens::control_desk::INFOBAR_FOCUS
            || id_text.starts_with("controlCarousel")
        {
            FocusRegion::Deck
        } else {
            FocusRegion::Toolbar
        }
    }

    /// Where focus enters the open tray, as ↓ from its container does: the
    /// selected action, else the first action, else the Add landing tile.
    /// Left on the focused Add landing tile.
    pub(super) fn leave_focused_landing_left(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(list) = ctx
            .focus()
            .focused()
            .filter(|id| crate::screens::control_desk::is_landing(id))
            .map(crate::screens::control_desk::landing_list)
        else {
            return Task::none();
        };
        self.leave_landing_left(list, ctx)
    }

    /// Up on the focused key Add landing tile: from a Switch's
    /// later row to the row above it (its last action, else its drawn Add
    /// tile), and from the top row to the container on the deck with the
    /// tray still open, as a dial tray's Add tile does.
    pub(super) fn leave_focused_landing_up(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(list) = ctx
            .focus()
            .focused()
            .filter(|id| crate::screens::control_desk::is_landing(id))
            .map(crate::screens::control_desk::landing_list)
        else {
            return Task::none();
        };
        if let Some(above) = list
            .and_then(|list| list.checked_sub(1))
            .filter(|above| *above >= 0)
        {
            if let Some(index) = self
                .container_tiles
                .iter()
                .rfind(|tile| tile.list == Some(above))
                .map(|tile| tile.stored_index)
            {
                ctx.focus_control(crate::screens::control_desk::container_row_focus(index));
                return self.request_navigation(
                    PendingNavigation::Container(ContainerCommand::Select(index)),
                    ctx,
                );
            }
            if self.tray_landing_drawn(Some(above), ctx) {
                ctx.focus_control(FocusId(format!(
                    "{}-{above}",
                    crate::screens::control_desk::CONTAINER_ADD_FOCUS
                )));
                return Task::none();
            }
        }
        self.leave_tray_to_container(ctx)
    }

    /// Focus and selection back to the container on the deck, the tray still
    /// open.
    pub(super) fn leave_tray_to_container(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(tray) = self.container_tray.as_ref() else {
            return Task::none();
        };
        if tray.selected.is_some() {
            ctx.focus_control(FocusId(
                crate::screens::control_desk::CANVAS_FOCUS.to_owned(),
            ));
            return self
                .request_navigation(PendingNavigation::Container(ContainerCommand::Back), ctx);
        }
        ctx.focus_control(crate::screens::control_desk::canvas_stop_focus(tray.parent));
        Task::none()
    }

    /// Left from the Add landing tile of `list`: to the list's last action,
    /// or, when the list is empty, to the container on the deck with the
    /// tray still open, as Up from the top row does.
    pub(super) fn leave_landing_left(
        &mut self,
        list: Option<i64>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if let Some(index) = self
            .container_tiles
            .iter()
            .rfind(|tile| tile.list == list)
            .map(|tile| tile.stored_index)
        {
            ctx.focus_control(crate::screens::control_desk::container_row_focus(index));
            return self.request_navigation(
                PendingNavigation::Container(ContainerCommand::Select(index)),
                ctx,
            );
        }
        if let Some(list) = list {
            ctx.focus_control(FocusId(format!("containerTrayList-{list}")));
            return Task::none();
        }
        self.leave_tray_to_container(ctx)
    }

    pub(super) fn tray_entry_focus(&self, ctx: &mut RootCtx<'_>) -> Option<FocusId> {
        let tray = self.container_tray.as_ref()?;
        if tray.layout == crate::screens::control_desk::ContainerTrayLayout::Lists {
            return Some(FocusId(format!(
                "containerTrayList-{}",
                tray.list.unwrap_or(0)
            )));
        }
        if tray.layout == crate::screens::control_desk::ContainerTrayLayout::Slots {
            // clone: the focus id owns the selected slot's value beyond the tray borrow.
            let slot = tray.slot.clone().or_else(|| {
                let context = self.container_context(tray.parent, ctx)?;
                let selector = context.declaration.slots?;
                let option = if context.declaration.accepts
                    == crate::screens::control_desk::ContainerAcceptance::ActionTrigger
                {
                    selector
                        .options
                        .iter()
                        .min_by_key(|option| match option.value.as_str() {
                            Some("rotate_ccw") => 0,
                            Some("press") => 1,
                            Some("rotate_cw") => 2,
                            _ => 3,
                        })
                } else {
                    selector.options.first()
                }?;
                option.value.as_str().map(str::to_owned)
            })?;
            return Some(FocusId(format!("containerTraySlot-{slot}")));
        }
        if let Some(index) = tray
            .selected
            .or_else(|| tray.visible_children.first().copied())
        {
            return Some(crate::screens::control_desk::container_row_focus(index));
        }
        Some(FocusId(tray.list.map_or_else(
            || crate::screens::control_desk::CONTAINER_ADD_FOCUS.to_owned(),
            |list| {
                format!(
                    "{}-{list}",
                    crate::screens::control_desk::CONTAINER_ADD_FOCUS
                )
            },
        )))
    }
}
