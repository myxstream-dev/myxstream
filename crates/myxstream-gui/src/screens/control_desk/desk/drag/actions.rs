//! Action-tree dragging, drop admission and tree events.

use super::{
    ActionChoice, ActionDrag, ActionRef, ActionRefInput, ActionTab, ContainerCommand, ControlDesk,
    ControlTimer, Controller, DOUBLE_ACTIVATION_MILLIS, DragKind, DragPayload, DragSource,
    DropAddress, DropOutcome, Duration, FocusId, Message, PendingNavigation, Point, RootCtx,
    ScreenKey, Selection, SlotKind, Task, TreeEvent, action_row_focus, child_list, compatible_slot,
    container_action_room, container_children, container_full_body, container_insertion,
    parse_drop_target,
};

impl ControlDesk {
    pub(in crate::screens::control_desk) fn action_choice(
        &self,
        index: usize,
    ) -> Option<ActionChoice> {
        self.action_tree
            .borrow_owner()
            .rows
            .get(index)?
            .choice
            .clone() // clone: a gesture owns its catalogue address beyond the projection borrow.
    }

    pub(in crate::screens::control_desk) fn action_ref(
        choice: &ActionChoice,
        controller: Controller,
        ctx: &mut RootCtx<'_>,
    ) -> Option<ActionRefInput> {
        let catalog = ctx.deck().plugins().catalog.as_ref()?.get();
        match *choice {
            ActionChoice::Builtin(index) => {
                let provider = catalog.builtin.get();
                let action = provider.actions.as_slice().get(index)?;
                action
                    .controllers
                    .contains(controller)
                    .then(|| ActionRefInput {
                        plugin: provider.plugin.clone(), // clone: the drag or edit owns the provider id.
                        uuid: action.uuid.clone(), // clone: the drag or edit owns the action id.
                    })
            }
            ActionChoice::Plugin { provider, action } => {
                let provider = catalog.plugins.as_slice().get(provider)?.get();
                let action = provider.actions.as_slice().get(action)?;
                action
                    .controllers
                    .contains(controller)
                    .then(|| ActionRefInput {
                        plugin: provider.plugin.clone(), // clone: the drag or edit owns the provider id.
                        uuid: action.uuid.clone(), // clone: the drag or edit owns the action id.
                    })
            }
        }
    }

    pub(in crate::screens::control_desk) fn begin_action_drag(
        &mut self,
        index: usize,
        origin: Point,
        position: Point,
        ctx: &mut RootCtx<'_>,
    ) {
        let Some(choice) = self.action_choice(index) else {
            return;
        };
        let controller = match self.action_tab {
            ActionTab::Keys => Controller::Keypad,
            ActionTab::Dials => Controller::Encoder,
            ActionTab::Infobar => Controller::Neo,
            ActionTab::Closed => return,
        };
        let Some(action) = Self::action_ref(&choice, controller, ctx) else {
            return;
        };
        let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str()) else {
            return;
        };
        self.action_drag = Some(ActionDrag {
            device: scope.device.clone(), // clone: the drag snapshot owns its validation scope.
            profile: scope.profile.clone(), // clone: the drag snapshot owns its profile scope.
            page: scope.page.clone(),     // clone: the drag snapshot owns its source page.
            revision: scope.revision,
            profile_revision: scope.profile_revision,
            absorbed_revision: false,
            action: choice,
            controller,
        });
        ctx.drag().start(
            ScreenKey::Control,
            DragPayload {
                kind: DragKind::Action,
                source: DragSource::Action(ActionRef {
                    provider: action.plugin.as_str().to_owned(),
                    action: action.uuid.as_str().to_owned(),
                }),
                copy: true,
            },
            origin,
        );
        let _target = ctx.drag().move_collected(position);
    }

    pub(in crate::screens::control_desk) fn move_action_drag(
        &mut self,
        position: Point,
        ctx: &mut RootCtx<'_>,
    ) {
        let hovered = ctx
            .drag()
            .move_collected(position)
            .map(|target| target.0.clone()); // clone: carousel hover state outlives the drag-host borrow.
        self.update_drag_refusal(ctx);
        let page = hovered.as_deref().and_then(|target| {
            if let Some(page) = target.strip_prefix("carousel-page:") {
                return Some(page.to_owned());
            }
            target
                .strip_prefix("carousel-adjacent:")
                .and_then(|delta| delta.parse::<i32>().ok())
                .and_then(|delta| {
                    myxstream_widgets::deck::carousel::model::adjacent_page_id(
                        self.carousel.state(),
                        &self.slots,
                        delta,
                    )
                })
        });
        self.carousel.set_hold(page.as_deref(), ctx.now());
        self.carousel.track_drag_hover(page.as_deref(), ctx.now());
        if let Some(due) = self.carousel.hold_due() {
            ctx.schedule_control(due, ControlTimer::Hold);
        } else {
            ctx.cancel_control(ControlTimer::Hold);
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one release transaction handles stage slots, stage insertion and deck targets"
    )]
    pub(in crate::screens::control_desk) fn finish_action_drag(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let refused = std::mem::replace(&mut self.drag_refused, false);
        let pointer = ctx.drag().ghost().unwrap_or(Point::ORIGIN);
        let hovered = ctx.drag().hovered().cloned();
        let refused = refused
            && !self.action_drag.as_ref().is_some_and(|drag| {
                self.wrong_kind_ordinary_page_target(drag.controller, hovered.as_ref(), ctx)
            });
        if let Some(slot) = hovered
            .as_ref()
            .and_then(|target| target.0.strip_prefix("container-slot:"))
            .map(str::to_owned)
            && let Some(drag) = self.action_drag.take()
        {
            if self.stage_slot_child(&slot, ctx).is_some() {
                let _outcome =
                    ctx.drag()
                        .release_collected(pointer, true, |_payload, _candidate| false);
                let label = self
                    .container_tray
                    .as_ref()
                    .and_then(|stage| self.container_context(stage.parent, ctx))
                    .and_then(|context| context.declaration.slots)
                    .and_then(|selector| {
                        selector.options.into_iter().find_map(|option| {
                            (option.value.as_str() == Some(slot.as_str())).then_some(option.label)
                        })
                    })
                    .unwrap_or_else(|| slot.clone()); // clone: the refusal notice owns the fallback slot label.
                self.tray_refusal(
                    format!(
                        "Not added · {label} already has an action. Remove it first, or use an empty slot."
                    ),
                    ctx,
                );
                return Task::none();
            }
            let outcome = ctx
                .drag()
                .release_collected(pointer, refused, |payload, candidate| {
                    payload.kind == DragKind::Action
                        && hovered.as_ref() == Some(&candidate.id)
                        && matches!(&payload.source, DragSource::Action(_))
                });
            if !matches!(outcome, DropOutcome::Dropped { .. }) {
                return Task::none();
            }
            // Only an empty slot accepts a panel action.
            if let Some(stage) = &mut self.container_tray {
                stage.slot = Some(slot);
            }
            return self.request_navigation(
                PendingNavigation::Container(ContainerCommand::Insert {
                    choice: drag.action,
                    at: None,
                    focus_tile: true,
                }),
                ctx,
            );
        }
        if let Some((list, insertion)) = hovered
            .as_ref()
            .and_then(|target| container_insertion(&target.0))
            && let Some(drag) = self.action_drag.take()
        {
            let outcome = ctx
                .drag()
                .release_collected(pointer, refused, |payload, candidate| {
                    payload.kind == DragKind::Action
                        && hovered.as_ref() == Some(&candidate.id)
                        && matches!(&payload.source, DragSource::Action(_))
                });
            if matches!(outcome, DropOutcome::Dropped { .. }) {
                let at = self.container_tray.as_ref().and_then(|stage| {
                    let visible = if let Some(list) = list {
                        self.stored_control_at(stage.parent, ctx)
                            .map(|control| {
                                container_children(&control)
                                    .into_iter()
                                    .enumerate()
                                    .filter_map(|(index, child)| {
                                        (child_list(child) == Some(list)).then_some(index)
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default()
                    } else {
                        stage.visible_children.clone() // clone: the move calculation needs an owned list before mutating stage.
                    };
                    visible
                        .get(insertion)
                        .copied()
                        .or_else(|| visible.last().map(|index| index.saturating_add(1)))
                });
                if let (Some(list), Some(stage)) = (list, &mut self.container_tray) {
                    stage.list = Some(list);
                }
                return self.request_navigation(
                    PendingNavigation::Container(ContainerCommand::Insert {
                        choice: drag.action,
                        at,
                        focus_tile: true,
                    }),
                    ctx,
                );
            }
            return Task::none();
        }
        let target = hovered.as_ref().and_then(parse_drop_target);
        let drag = self.action_drag.take();
        let valid = drag
            .as_ref()
            .zip(target.as_ref())
            .is_some_and(|(drag, target)| {
                !self.editor_status.dirty && self.valid_action_drop(drag, target, ctx)
            });
        let outcome = ctx
            .drag()
            .release_collected(pointer, refused, |payload, candidate| {
                valid
                    && payload.kind == DragKind::Action
                    && hovered.as_ref() == Some(&candidate.id)
                    && matches!(&payload.source, DragSource::Action(_))
            });
        self.carousel.set_hold(None, ctx.now());
        self.carousel.track_drag_hover(None, ctx.now());
        ctx.cancel_control(ControlTimer::Hold);
        let refusal = drag
            .as_ref()
            .zip(target.as_ref())
            .and_then(|(drag, target)| self.action_drop_refusal_body(drag, target, ctx));
        let (Some(drag), Some(target), DropOutcome::Dropped { .. }) = (drag, target, outcome)
        else {
            if let Some(reason) = refusal {
                self.tray_refusal(format!("Not added · {reason}"), ctx);
            }
            return Task::none();
        };
        let selection = match target.kind {
            SlotKind::Key => Selection::Key(target.index),
            SlotKind::Dial => Selection::Dial(target.index),
            SlotKind::Infobar => Selection::Infobar,
        };
        if self.slot_has_control(selection, ctx) {
            // A drop on a container appends to its first list, its
            // first empty slot or the end of the stack. Nothing on screen
            // changes until deckd accepts the write; then its tray opens on
            // the new action.
            let Some(target) = self.page_container_insert_target(selection, ctx) else {
                return Task::none();
            };
            // With nothing selected in it, the add goes at the end.
            let appended = self
                .stored_control_at(selection, ctx)
                .map_or(0, |control| container_children(&control).len());
            let was_busy = self.busy;
            let generation = ctx
                .deck()
                .handle()
                .map(crate::links::deck::Handle::generation);
            let task = self.insert_container_action(&drag.action, None, target, true, ctx);
            if !was_busy && self.busy {
                self.open_stage_after_save = Some(selection);
                self.open_stage_child_after_save = Some(appended);
                self.pending_drop_refusal = Some(selection).zip(generation);
            }
            return task;
        }
        // The drop submits
        // at once and pins the placed control.
        let Some(action) = Self::action_ref(&drag.action, drag.controller, ctx) else {
            return Task::none();
        };
        let Some(scope) = Self::write_scope(ctx, target.page.as_str()) else {
            return Task::none();
        };
        self.selection = selection;
        self.pin(selection, ctx);
        self.operation("Creating the control live…", ctx);
        let task = self.set_control(action, drag.controller, selection, &scope, ctx);
        self.pending_placement_enter_editor = self.busy;
        task
    }

    pub(in crate::screens::control_desk) fn valid_action_drop(
        &self,
        drag: &ActionDrag,
        target: &DropAddress,
        ctx: &mut RootCtx<'_>,
    ) -> bool {
        let Some(scope) = Self::write_scope(ctx, target.page.as_str()) else {
            return false;
        };
        let revision_matches = scope.revision == drag.revision
            || (drag.absorbed_revision
                && drag
                    .revision
                    .get()
                    .checked_add(1)
                    .is_some_and(|next| next == scope.revision.get()));
        let in_bounds = match target.kind {
            SlotKind::Key => target.index < scope.columns.saturating_mul(scope.rows),
            SlotKind::Dial => target.index < scope.dials,
            SlotKind::Infobar => target.index == 0 && scope.infobar,
        };
        let selection = match target.kind {
            SlotKind::Key => Selection::Key(target.index),
            SlotKind::Dial => Selection::Dial(target.index),
            SlotKind::Infobar => Selection::Infobar,
        };
        let target_accepts = if Self::slot_occupied(&scope, target, ctx) {
            let controller_matches =
                self.container_context(selection, ctx)
                    .is_some_and(|context| {
                        context.declaration.slots.is_some()
                            || context.declaration.controller == drag.controller
                    });
            let nested_container = match drag.action {
                ActionChoice::Builtin(index) => ctx
                    .deck()
                    .plugins()
                    .catalog
                    .as_ref()
                    .and_then(|catalog| catalog.get().builtin.get().actions.as_slice().get(index))
                    .is_some_and(|action| action.children.is_some()),
                ActionChoice::Plugin { .. } => false,
            };
            controller_matches
                && !nested_container
                && self.container_takes(drag, selection, ctx) == Some(true)
        } else {
            compatible_slot(drag.controller, target.kind)
        };
        scope.device == drag.device
            && scope.profile == drag.profile
            && scope.page == drag.page
            && target.page == drag.page
            && revision_matches
            && target_accepts
            && in_bounds
    }

    /// The refusal sentence for a panel action over a page container.
    /// Admission and copy both derive from the same manifest declaration;
    /// this only explains the already-refused result.
    pub(in crate::screens::control_desk) fn action_drop_refusal_body(
        &self,
        drag: &ActionDrag,
        target: &DropAddress,
        ctx: &mut RootCtx<'_>,
    ) -> Option<String> {
        let selection = match target.kind {
            SlotKind::Key => Selection::Key(target.index),
            SlotKind::Dial => Selection::Dial(target.index),
            SlotKind::Infobar => return None,
        };
        let control = self.stored_control_at(selection, ctx)?;
        let context = self.container_context(selection, ctx)?;
        let catalog = ctx.deck().plugins().catalog.as_ref()?.get();
        let (name, is_container) = match drag.action {
            ActionChoice::Builtin(index) => {
                let action = catalog.builtin.get().actions.as_slice().get(index)?;
                (action.name.as_str().to_owned(), action.children.is_some())
            }
            ActionChoice::Plugin { provider, action } => {
                let action = catalog
                    .plugins
                    .as_slice()
                    .get(provider)?
                    .get()
                    .actions
                    .as_slice()
                    .get(action)?;
                (action.name.as_str().to_owned(), false)
            }
        };
        if is_container {
            return Some(format!(
                "{name} cannot go inside {} · {}. A container cannot hold another container.",
                context.name,
                selection.slot_name()
            ));
        }
        if context.declaration.slots.is_none()
            && drag.controller == Controller::Keypad
            && context.declaration.controller == Controller::Encoder
        {
            return Some(format!(
                "{name} is a key action. A {} holds dial actions only.",
                context.name
            ));
        }
        if context.declaration.slots.is_none()
            && drag.controller == Controller::Encoder
            && context.declaration.controller == Controller::Keypad
        {
            return Some(format!(
                "{name} is a dial action. A {} holds key actions.",
                context.name
            ));
        }
        let children = container_children(&control);
        let container = format!("{} · {}", context.name, selection.slot_name());
        if let Some(slots) = &context.declaration.slots
            && Self::first_empty_container_slot(&context.declaration, &children).is_none()
        {
            return Some(container_full_body(
                &container,
                children.len(),
                slots.options.len(),
            ));
        }
        if children.len() >= context.declaration.max {
            return Some(container_full_body(
                &container,
                children.len(),
                context.declaration.max,
            ));
        }
        (self.container_takes(drag, selection, ctx) != Some(true))
            .then(|| format!("{name} cannot go inside a container."))
    }

    /// Whether the container on `selection` takes the dragged action:
    /// `None` when no container accepting it is there, `Some(false)` when
    /// it would but has no room (every slot filled, its first list or the
    /// stack at its cap).
    pub(in crate::screens::control_desk) fn container_takes(
        &self,
        drag: &ActionDrag,
        selection: Selection,
        ctx: &mut RootCtx<'_>,
    ) -> Option<bool> {
        let container = self.container_context(selection, ctx)?;
        let control = self.stored_control_at(selection, ctx)?;
        let children = container_children(&control);
        let catalog = ctx.deck().plugins().catalog.as_ref()?;
        container_action_room(
            catalog.get(),
            &drag.action,
            &container.declaration,
            &children,
        )
    }

    pub(in crate::screens::control_desk) fn action_tree_event(
        &mut self,
        event: TreeEvent,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.container_tray.is_some() {
            // In a stage a tap selects an action and a double-click
            // adds it; Return and the panel's button add it at once.
            match &event {
                TreeEvent::Focused {
                    index,
                    pointer: true,
                } => self.stage_pointer_tap = Some(*index),
                TreeEvent::Placed(index) => {
                    if self.stage_pointer_tap.take() == Some(*index) {
                        let now = ctx.now();
                        let double = self.last_stage_tap.is_some_and(|(row, at)| {
                            row == *index
                                && now.saturating_duration_since(at)
                                    <= Duration::from_millis(DOUBLE_ACTIVATION_MILLIS)
                        });
                        if !double {
                            self.last_stage_tap = Some((*index, now));
                            return Task::none();
                        }
                        self.last_stage_tap = None;
                    }
                }
                _ => self.stage_pointer_tap = None,
            }
        }
        match event {
            TreeEvent::Focused { index, pointer } => {
                self.action_focus = Some(index);
                if pointer {
                    ctx.focus().pointer_used();
                } else {
                    ctx.focus().keyboard_used();
                }
                ctx.focus_control(action_row_focus(index));
                Task::none()
            }
            TreeEvent::TopBoundary => {
                ctx.focus().focus(FocusId("controlActionSearch".to_owned()));
                Task::none()
            }
            TreeEvent::BranchToggled(key) => {
                let open = self
                    .action_tree
                    .borrow_owner()
                    .rows
                    .iter()
                    .find(|row| row.key == key)
                    .is_some_and(|row| !row.open);
                self.action_branches.insert(key, open);
                self.rebuild_action_tree(ctx);
                Task::none()
            }
            TreeEvent::Placed(index) => self
                .action_choice(index)
                .map_or_else(Task::none, |choice| self.place_action(&choice, ctx)),
            TreeEvent::DragStarted {
                index,
                origin,
                position,
            } => {
                self.begin_action_drag(index, origin, position, ctx);
                Task::none()
            }
            TreeEvent::DragMoved { position, .. } => {
                self.move_action_drag(position, ctx);
                Task::none()
            }
            TreeEvent::DragFinished => self.finish_drag(ctx),
        }
    }
}
