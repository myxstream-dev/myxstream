//! Container admission, writes and editor-entry methods.

use super::*;

impl ControlDesk {
    /// The controller the open actions tab places.
    pub(in crate::screens::control_desk) const fn tab_controller(&self) -> Option<Controller> {
        match self.action_tab {
            ActionTab::Keys => Some(Controller::Keypad),
            ActionTab::Dials => Some(Controller::Encoder),
            ActionTab::Infobar => Some(Controller::Neo),
            ActionTab::Closed => None,
        }
    }

    /// Every stage transition and mutation crosses the editor flush gate.
    /// This is the only executor reached once that gate is clean.
    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive command executor keeps every tray focus transition auditable"
    )]
    pub(in crate::screens::control_desk) fn execute_container(
        &mut self,
        command: ContainerCommand,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        self.clear_tray_status();
        match command {
            ContainerCommand::Close => {
                self.close_container_tray(ctx);
                Task::none()
            }
            ContainerCommand::CloseButton => {
                self.close_container_tray_with_line(ctx);
                Task::none()
            }
            ContainerCommand::Back => {
                let parent = self.container_tray.as_ref().map(|tray| tray.parent);
                let action_selected = self
                    .container_tray
                    .as_ref()
                    .is_some_and(|tray| tray.selected.is_some());
                if action_selected {
                    if let Some(tray) = &mut self.container_tray {
                        tray.selected = None;
                    }
                    self.rebuild_container_tray(ctx);
                    if let Some(parent) = parent {
                        self.pin(parent, ctx);
                    }
                    self.container_caption_hover = None;
                    self.container_caption_attention = None;
                    if let Some(parent) = parent {
                        ctx.focus_control(canvas_stop_focus(parent));
                    }
                } else {
                    self.close_container_tray(ctx);
                }
                Task::none()
            }
            ContainerCommand::Select(index) | ContainerCommand::SelectTile { index, .. } => {
                let metadata = if matches!(command, ContainerCommand::SelectTile { .. }) {
                    let Some((list, slot)) = self
                        .container_tray
                        .as_ref()
                        .map(|stage| stage.parent)
                        .and_then(|parent| self.stored_control_at(parent, ctx))
                        .and_then(|control| {
                            container_children(&control).get(index).map(|child| {
                                (child_list(child), child_slot(child).map(str::to_owned))
                            })
                        })
                    else {
                        return Task::none();
                    };
                    (list, slot)
                } else {
                    (None, None)
                };
                if let Some(stage) = &mut self.container_tray {
                    stage.selected = Some(index);
                    if let Some(list) = metadata.0 {
                        stage.list = Some(list);
                    }
                    if let Some(slot) = metadata.1 {
                        stage.slot = Some(slot);
                    }
                }
                self.rebuild_container_tray(ctx);
                self.container_caption_attention = Some(Box::new((index, ctx.now())));
                self.pin_container_child(index, ctx);
                if let ContainerCommand::SelectTile {
                    menu: Some(anchor), ..
                } = command
                {
                    self.open_container_edit_menu(Some(index), anchor, ctx);
                }
                Task::none()
            }
            ContainerCommand::SelectInList { list, index } => {
                if let Some(stage) = &mut self.container_tray {
                    stage.list = Some(list);
                    stage.selected = Some(index);
                }
                self.rebuild_container_tray(ctx);
                self.pin_container_child(index, ctx);
                Task::none()
            }
            ContainerCommand::List(list) => {
                let parent = self.container_tray.as_ref().map(|stage| stage.parent);
                let first = self
                    .container_tiles
                    .iter()
                    .find(|tile| tile.list.unwrap_or(0) == list)
                    .map(|tile| tile.stored_index);
                if let Some(stage) = &mut self.container_tray {
                    stage.list = Some(list);
                    stage.selected = first;
                }
                self.rebuild_container_tray(ctx);
                if let Some(first) = first {
                    self.container_caption_attention = Some(Box::new((first, ctx.now())));
                    self.pin_container_child(first, ctx);
                    ctx.focus_control(container_row_focus(first));
                } else if let Some(parent) = parent {
                    self.pin(parent, ctx);
                    let target = if self.tray_landing_drawn(Some(list), ctx) {
                        format!("{CONTAINER_ADD_FOCUS}-{list}")
                    } else {
                        format!("containerTrayList-{list}")
                    };
                    ctx.focus_control(FocusId(target));
                }
                Task::none()
            }
            ContainerCommand::Slot(slot) => {
                self.select_container_slot(slot, None, ctx);
                Task::none()
            }
            ContainerCommand::ContextSlot { slot, anchor } => {
                self.select_container_slot(slot, Some(anchor), ctx);
                Task::none()
            }
            ContainerCommand::Insert {
                choice,
                at,
                focus_tile,
            } => self.insert_container_action_now(&choice, at, focus_tile, ctx),
            ContainerCommand::Move(delta) => self.move_container_child_now(delta, ctx),
            ContainerCommand::MoveList(delta) => self.move_container_child_list_now(delta, ctx),
            ContainerCommand::MoveSlot(delta) => self.move_container_child_slot_now(delta, ctx),
            ContainerCommand::Remove => self.remove_container_child_now(ctx),
            ContainerCommand::Cut => {
                if self.copy_container_child(ctx) {
                    self.remove_container_child_now(ctx)
                } else {
                    Task::none()
                }
            }
            ContainerCommand::Duplicate => self.duplicate_container_child_now(ctx),
            ContainerCommand::Copy => {
                self.copy_container_child(ctx);
                Task::none()
            }
            ContainerCommand::Paste => self.paste_container_child_now(ctx),
        }
    }

    fn select_container_slot(
        &mut self,
        slot: String,
        menu: Option<Rectangle>,
        ctx: &mut RootCtx<'_>,
    ) {
        let Some(parent) = self.container_tray.as_ref().map(|stage| stage.parent) else {
            return;
        };
        let selected = self.stage_slot_child(&slot, ctx);
        if let Some(stage) = &mut self.container_tray {
            stage.slot = Some(slot);
            stage.selected = selected;
        }
        if let Some(selected) = selected {
            self.pin_container_child(selected, ctx);
        } else {
            self.pin(parent, ctx);
            if let Some(anchor) = menu {
                self.open_container_edit_menu(None, anchor, ctx);
            }
        }
    }

    /// The stored index of the child that holds `slot`, if any.
    /// The open tray's label for `slot` (`Turn left`), else the value.
    pub(in crate::screens::control_desk) fn tray_slot_label(
        &self,
        slot: &str,
        ctx: &mut RootCtx<'_>,
    ) -> String {
        self.container_tray
            .as_ref()
            .and_then(|stage| self.container_context(stage.parent, ctx))
            .and_then(|context| slot_label(&context.declaration, Some(slot)))
            .unwrap_or_else(|| slot.to_owned())
    }

    /// Why the page control at `source` cannot go into the open tray's
    /// `slot` (a Trigger's or Key Logic's): the slot is filled, or the
    /// container refuses the action.
    pub(in crate::screens::control_desk) fn page_control_slot_refusal(
        &self,
        source: Selection,
        slot: &str,
        ctx: &mut RootCtx<'_>,
    ) -> Option<String> {
        if self.stage_slot_child(slot, ctx).is_some() {
            let label = self.tray_slot_label(slot, ctx);
            return Some(format!(
                "{label} already has an action. Remove it first, or use an empty slot."
            ));
        }
        let parent = self.container_tray.as_ref()?.parent;
        let child = self
            .stored_control_at(source, ctx)
            .and_then(|control| NestedControlSpec::try_from(control).ok())?;
        self.nested_drop_refusal_body(&child, parent, ctx)
    }

    pub(in crate::screens::control_desk) fn stage_slot_child(
        &self,
        slot: &str,
        ctx: &mut RootCtx<'_>,
    ) -> Option<usize> {
        let parent = self.container_tray.as_ref()?.parent;
        let control = self.stored_control_at(parent, ctx)?;
        container_children(&control)
            .iter()
            .position(|child| child_slot(child) == Some(slot))
    }

    /// Writes one stage edit as a live `control.set`. `selected_after` is
    /// the row the edit selects; it is applied only when deckd accepts the
    /// write, so a refused write leaves the selection as it was.
    pub(in crate::screens::control_desk) fn write_container_tray(
        &mut self,
        change: impl FnOnce(&mut Vec<NestedControlSpec>) -> bool,
        selected_after: Option<usize>,
        refusal_title: Option<&'static str>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(parent) = self.container_tray.as_ref().map(|stage| stage.parent) else {
            return Task::none();
        };
        self.write_container_at(parent, change, selected_after, refusal_title, ctx)
    }

    /// A page control released on an open tray's empty slot (a Trigger's
    /// or Key Logic's): a plain drag moves it into
    /// that slot in one `control.set_many` with a null source, Ctrl copies
    /// it in; a filled slot or the container's rules refuse it.
    pub(in crate::screens::control_desk) fn drop_page_control_in_slot(
        &mut self,
        drag: ControlDrag,
        slot: &str,
        refused: bool,
        pointer: Point,
        hovered: Option<&DropTargetId>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let copy = ctx.modifiers().control();
        let refusal = self.page_control_slot_refusal(drag.source, slot, ctx);
        let outcome = ctx
            .drag()
            .release_collected(pointer, refused, |payload, candidate| {
                refusal.is_none()
                    && payload.kind == DragKind::Control
                    && hovered == Some(&candidate.id)
            });
        self.ctrl_held = false;
        if let Some(reason) = refusal {
            let title = if copy { "Not added" } else { "Not moved" };
            self.tray_refusal(format!("{title} · {reason}"), ctx);
            return Task::none();
        }
        if !matches!(outcome, DropOutcome::Dropped { .. }) {
            return Task::none();
        }
        let Some(stored) = self.stored_control_at(drag.source, ctx) else {
            return Task::none();
        };
        let label = Self::page_control_name(&stored, ctx);
        let Ok(mut child) = NestedControlSpec::try_from(stored) else {
            return Task::none();
        };
        if copy {
            child.id = None;
        }
        set_child_destination(&mut child, None, parse_container_slot(slot));
        let at = self
            .container_tray
            .as_ref()
            .and_then(|stage| self.stored_control_at(stage.parent, ctx))
            .map_or(0, |control| container_children(&control).len());
        let slot_label = self.tray_slot_label(slot, ctx);
        if !copy {
            let confirmation = format!("Moved {label} to {slot_label} · Ctrl+Z undoes");
            return self.move_page_control_into_tray(drag, child, at, confirmation, ctx);
        }
        let confirmation = format!("Added {label} to {slot_label} · Ctrl+Z undoes");
        let task = self.write_container_tray(
            move |children| {
                children.push(child);
                true
            },
            Some(at),
            Some("Not added"),
            ctx,
        );
        if self.busy {
            self.pending_container_confirmation = Some(confirmation);
        }
        task
    }

    /// Moves a top-level page control into the open tray in one
    /// `control.set_many`: the target container first, then a null source.
    pub(in crate::screens::control_desk) fn move_page_control_into_tray(
        &mut self,
        drag: ControlDrag,
        child: NestedControlSpec,
        insertion: usize,
        confirmation: String,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(parent) = self.container_tray.as_ref().map(|stage| stage.parent) else {
            return Task::none();
        };
        let Some(control) = self.stored_control_at(parent, ctx) else {
            return Task::none();
        };
        let Ok(mut target_spec) = ControlSpec::try_from(control) else {
            return Task::none();
        };
        if !crate::screens::edit_container_children(&mut target_spec, move |children| {
            children.insert(insertion.min(children.len()), child);
            true
        }) {
            return Task::none();
        }
        // The container's own rules (terminal-last) refuse before a write.
        if self.container_write_refused(parent, &target_spec, "Not moved", ctx) {
            return Task::none();
        }
        let Some(source_index) = slot_index(drag.source) else {
            return Task::none();
        };
        let Some(generation) = ctx
            .deck()
            .handle()
            .map(crate::links::deck::Handle::generation)
        else {
            return Task::none();
        };
        let cross = CrossMove {
            source_is_page: true,
            source_parent: parent,
            source_index: insertion,
            source_row: None,
            source_position: insertion,
            source_slot: None,
            source_name: drag.source.slot_name(),
            target_name: parent.slot_name(),
            target: parent,
            close_source_tray: false,
            generation,
            confirmation,
            remove_source: true,
            source_write: Some(ControlWrite {
                page_id: drag.source_page,
                kind: selection_kind(drag.source),
                index: source_index,
                control: None,
            }),
        };
        self.write_control_at_cross(parent, target_spec, Some(cross), ctx)
    }

    /// Writes an edit of the container on `parent` as a live `control.set`.
    /// Only that container's open tray takes `selected_after`.
    pub(in crate::screens::control_desk) fn write_container_at(
        &mut self,
        parent: Selection,
        change: impl FnOnce(&mut Vec<NestedControlSpec>) -> bool,
        selected_after: Option<usize>,
        refusal_title: Option<&'static str>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.busy || self.dialog.is_some() {
            self.tray_refusal(TRAY_BUSY_NOTICE, ctx);
            return Task::none();
        }
        let Some(scope) = Self::write_scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        let Some(control) = self.stored_control_at(parent, ctx) else {
            return Task::none();
        };
        let Ok(mut spec) = ControlSpec::try_from(control) else {
            self.tray_refusal("That container could not be edited.", ctx);
            return Task::none();
        };
        if !crate::screens::edit_container_children(&mut spec, change) {
            return Task::none();
        }
        if refusal_title
            .is_some_and(|title| self.container_write_refused(parent, &spec, title, ctx))
        {
            return Task::none();
        }
        let Ok(control) = ControlInput::new(spec) else {
            self.tray_refusal("That container change is not valid.", ctx);
            return Task::none();
        };
        let Some(index) = slot_index(parent) else {
            return Task::none();
        };
        self.preserve_pin_on_sync = true;
        let task = self.mutation_for(
            scope.device,
            scope.revision,
            EditOp::ControlSet(ControlSet {
                profile_id: scope.profile,
                page_id: scope.page,
                kind: selection_kind(parent),
                index,
                control,
            }),
            ctx,
        );
        if self.busy
            && let Some(stage) = &mut self.container_tray
            && stage.parent == parent
        {
            stage.pending_selected =
                Some(selected_after.map_or(TraySelection::Parent, TraySelection::Child));
        }
        task
    }

    /// Refuses a finished container before any write path can send it. This
    /// is shared by tray edits and drops onto a container on the page.
    pub(in crate::screens::control_desk) fn container_write_refused(
        &mut self,
        parent: Selection,
        spec: &ControlSpec,
        title: &str,
        ctx: &mut RootCtx<'_>,
    ) -> bool {
        let terminal_rule = self.container_context(parent, ctx).is_some_and(|context| {
            context
                .declaration
                .rules
                .contains(&ChildrenRule::TerminalLast)
        });
        if !terminal_rule {
            return false;
        }
        let violation = ctx
            .deck()
            .plugins()
            .catalog
            .as_ref()
            .and_then(|catalog| {
                container_terminal_last_violation(
                    spec.children
                        .as_ref()
                        .map_or(&[], |children| children.as_slice()),
                    catalog.get(),
                )
            })
            .map(|refusal| refusal.body());
        let Some(body) = violation else {
            return false;
        };
        self.tray_refusal(format!("{title} · {body}"), ctx);
        true
    }

    /// Writes a complete control to an arbitrary slot on the settled page.
    pub(in crate::screens::control_desk) fn write_control_at(
        &mut self,
        selection: Selection,
        spec: ControlSpec,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.busy || self.dialog.is_some() {
            return Task::none();
        }
        let Some(scope) = Self::write_scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        let Ok(control) = ControlInput::new(spec) else {
            self.tray_refusal("That drop is not valid.", ctx);
            return Task::none();
        };
        let Some(index) = slot_index(selection) else {
            return Task::none();
        };
        self.preserve_pin_on_sync = true;
        self.mutation_for(
            scope.device,
            scope.revision,
            EditOp::ControlSet(ControlSet {
                profile_id: scope.profile,
                page_id: scope.page,
                kind: selection_kind(selection),
                index,
                control,
            }),
            ctx,
        )
    }

    /// Writes a cross-container move atomically, or a target-only copy.
    pub(in crate::screens::control_desk) fn write_control_at_cross(
        &mut self,
        selection: Selection,
        spec: ControlSpec,
        cross: Option<CrossMove>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let was_busy = self.busy;
        let generation = ctx
            .deck()
            .handle()
            .map(crate::links::deck::Handle::generation);
        let refusal_target = cross.is_none().then_some(selection);
        let task = if let Some(source) =
            cross.as_ref().and_then(|cross| cross.source_write.as_ref())
        {
            if self.busy || self.dialog.is_some() {
                return Task::none();
            }
            let Some(scope) = Self::write_scope(ctx, self.carousel.state().settled.as_str()) else {
                return Task::none();
            };
            let Ok(control) = ControlInput::new(spec) else {
                self.tray_refusal(MOVE_NOT_VALID, ctx);
                return Task::none();
            };
            let Some(index) = slot_index(selection) else {
                return Task::none();
            };
            let Ok(writes) = BoundedVec::new(vec![
                ControlWrite {
                    page_id: scope.page,
                    kind: selection_kind(selection),
                    index,
                    control: Some(control),
                },
                // clone: the queued batch owns the source write while the pending move retains it.
                source.clone(),
            ]) else {
                return Task::none();
            };
            // Both controls together over `control.set`'s bound: deckd would
            // refuse it as too long, so it is refused here.
            let Ok(writes) = ControlWrites::new(writes) else {
                self.tray_refusal(MOVE_NOT_VALID, ctx);
                return Task::none();
            };
            self.preserve_pin_on_sync = true;
            self.mutation_for(
                scope.device,
                scope.revision,
                EditOp::ControlSetMany(ControlSetMany {
                    profile_id: scope.profile,
                    writes,
                }),
                ctx,
            )
        } else {
            self.write_control_at(selection, spec, ctx)
        };
        if !was_busy && self.busy {
            self.pending_cross_move = cross.map(Box::new);
            self.pending_drop_refusal = refusal_target.zip(generation);
        } else {
            self.pending_cross_move = None;
            self.pending_drop_refusal = None;
        }
        task
    }

    /// Applies or drops the selection a stage write asked for, once deckd
    /// has answered it.
    pub(in crate::screens::control_desk) fn settle_stage_selection(&mut self, accepted: bool) {
        if let Some(stage) = &mut self.container_tray {
            let selected = stage.pending_selected.take();
            if accepted && let Some(selected) = selected {
                stage.selected = match selected {
                    TraySelection::Parent => None,
                    TraySelection::Child(index) => Some(index),
                };
            }
            stage.follow_selected_slot(&self.container_tiles);
        }
    }

    /// The per-list cap of a Switch list, or the container's cap.
    pub(in crate::screens::control_desk) fn stage_capacity(declaration: &Children) -> usize {
        declaration
            .lists
            .as_ref()
            .map_or(declaration.max, |selector| {
                declaration
                    .max
                    .checked_div(selector.options.len())
                    .unwrap_or(declaration.max)
            })
    }

    /// Whether the open tray draws the landing tile for `list`. This is the
    /// same capacity rule as [`view::ControlDesk::view_container_tray`], kept
    /// here so keyboard focus never enters an absent widget.
    pub(in crate::screens::control_desk) fn tray_landing_drawn(
        &self,
        list: Option<i64>,
        ctx: &mut RootCtx<'_>,
    ) -> bool {
        let Some(stage) = self.container_tray.as_ref() else {
            return false;
        };
        let parent = stage.parent;
        let Some(control) = self.stored_control_at(parent, ctx) else {
            return false;
        };
        let Some(context) = self.container_context(parent, ctx) else {
            return false;
        };
        if context.declaration.slots.is_some() {
            return false;
        }
        let children = container_children(&control);
        if children.len() >= context.declaration.max {
            return false;
        }
        let capacity = Self::stage_capacity(&context.declaration);
        context.declaration.lists.as_ref().map_or_else(
            || children.len() < capacity,
            |_| {
                children
                    .iter()
                    .filter(|child| child_list(child).unwrap_or(0) == list.unwrap_or(0))
                    .count()
                    < capacity
            },
        )
    }

    pub(in crate::screens::control_desk) fn container_list_refusal(
        &self,
        parent: Selection,
        list: Option<i64>,
        source: Option<usize>,
        copy: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Option<String> {
        let list = list?;
        let context = self.container_context(parent, ctx)?;
        context.declaration.lists.as_ref()?;
        let control = self.stored_control_at(parent, ctx)?;
        let children = container_children(&control);
        let count = children
            .iter()
            .filter(|child| child_list(child).unwrap_or(0) == list)
            .count();
        let same_list = source
            .and_then(|index| children.get(index))
            .is_some_and(|child| child_list(child).unwrap_or(0) == list);
        let capacity = Self::stage_capacity(&context.declaration);
        (count + usize::from(copy || !same_list) > capacity).then(|| {
            container_full_body(
                &format!("{} · {}", context.name, parent.slot_name()),
                count,
                capacity,
            )
        })
    }

    /// Where an add goes in the open tray: its list or slot, and after its
    /// selected action.
    pub(in crate::screens::control_desk) fn tray_insert_target(&self) -> Option<TrayInsertTarget> {
        let stage = self.container_tray.as_ref()?;
        Some(TrayInsertTarget {
            parent: stage.parent,
            list: stage.list,
            slot: stage.slot.clone(), // clone: the add owns the slot it aims at.
            shown: Some(stage.visible_children.len()),
            selected: stage.selected,
        })
    }

    /// Where a panel action dropped on a container on the page goes, its
    /// tray closed: a Switch's First press, the first
    /// empty slot, or the end of the stack.
    pub(in crate::screens::control_desk) fn page_container_insert_target(
        &self,
        selection: Selection,
        ctx: &mut RootCtx<'_>,
    ) -> Option<TrayInsertTarget> {
        let context = self.container_context(selection, ctx)?;
        let control = self.stored_control_at(selection, ctx)?;
        let children = container_children(&control);
        let list = context
            .declaration
            .lists
            .as_ref()
            .and_then(|selector| selector.options.first())
            .and_then(|option| option.value.as_i64());
        let slot = Self::first_empty_container_slot(&context.declaration, &children)
            .map(|slot| container_slot_value(slot).to_owned());
        let shown = list.map(|list| {
            children
                .iter()
                .filter(|child| child_list(child).unwrap_or(0) == list)
                .count()
        });
        Some(TrayInsertTarget {
            parent: selection,
            list,
            slot,
            shown,
            selected: None,
        })
    }

    pub(in crate::screens::control_desk) fn insert_container_action_now(
        &mut self,
        choice: &ActionChoice,
        at: Option<usize>,
        focus_tile: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(target) = self.tray_insert_target() else {
            return Task::none();
        };
        self.insert_container_action(choice, at, target, focus_tile, ctx)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one insertion transaction validates the manifest choice, defaults and container metadata"
    )]
    pub(in crate::screens::control_desk) fn insert_container_action(
        &mut self,
        choice: &ActionChoice,
        at: Option<usize>,
        target: TrayInsertTarget,
        focus_tile: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let parent = target.parent;
        let Some(container) = self.container_context(parent, ctx) else {
            return Task::none();
        };
        let candidate_name = ctx
            .deck()
            .plugins()
            .catalog
            .as_ref()
            .and_then(|catalog| choice_name(catalog.get(), choice))
            .unwrap_or("Action")
            .to_owned();
        let candidate = ctx.deck().plugins().catalog.as_ref().and_then(|catalog| {
            let catalog = catalog.get();
            let (plugin, uuid) = choice_identity(catalog, choice)?;
            match child_admission(catalog, plugin, uuid, &container.declaration)? {
                ChildAdmission::Builtin(action) => {
                    let builtin = catalog.builtin.get();
                    let role = builtin
                        .categories
                        .as_slice()
                        .iter()
                        .find(|category| category.id == action.category)?
                        .role;
                    Some((
                        ActionRefInput {
                            // clone: the authored child owns its provider identity.
                            plugin: builtin.plugin.clone(),
                            // clone: the authored child owns its action identity.
                            uuid: action.uuid.clone(),
                        },
                        // clone: default derivation owns the catalogue action.
                        Some((action.clone(), role)),
                        None,
                    ))
                }
                ChildAdmission::Plugin { provider, action } => Some((
                    ActionRefInput {
                        // clone: the authored child owns its provider identity.
                        plugin: provider.plugin.clone(),
                        // clone: the authored child owns its action identity.
                        uuid: action.uuid.clone(),
                    },
                    None,
                    BoundedVec::new(vec![StateInput::default(); action.states.as_slice().len()])
                        .ok(),
                )),
            }
        });
        let Some((action_ref, builtin, plugin_states)) = candidate else {
            self.tray_refusal(
                format!("Not added · {candidate_name} cannot go inside a container."),
                ctx,
            );
            return Task::none();
        };
        let defaults = builtin.map_or_else(
            || Ok((None, plugin_states)),
            |(action, role)| {
                crate::screens::control_editor::container_child_defaults(
                    &action,
                    role,
                    container.declaration.controller,
                    ctx,
                )
                .map(|(settings, states)| (Some(settings), Some(states)))
            },
        );
        let (settings, states) = match defaults {
            Ok(defaults) => defaults,
            Err(reason) => {
                self.tray_refusal(&reason, ctx);
                return Task::none();
            }
        };
        let mut child = NestedControlSpec {
            id: None,
            action: action_ref,
            controller: container.declaration.controller,
            resources: None,
            settings,
            states,
            initial_state: None,
            children: None,
            gestures: None,
            dial_bank: Patch::Absent,
            container: Patch::Absent,
        };
        child.container = child_container_input(&container.declaration);
        let stage_list = target.list;
        let stage_slot = target.slot;
        if let Patch::Set(data) = &mut child.container {
            if let Some(list) = stage_list.and_then(SwitchList::new) {
                data.list = Patch::Set(list);
            }
            if let Some(slot) = stage_slot.as_deref().and_then(|slot| {
                serde_json::from_value::<ContainerSlot>(serde_json::json!(slot)).ok()
            }) {
                data.slot = Patch::Set(slot);
            }
        }
        let stored = self.stored_control_at(parent, ctx);
        let children = stored.as_ref().map(container_children).unwrap_or_default();
        let current_len = children.len();
        let occupied_slot = stage_slot
            .as_deref()
            .is_some_and(|slot| children.iter().any(|child| child_slot(child) == Some(slot)));
        if occupied_slot {
            let label = container
                .declaration
                .slots
                .as_ref()
                .and_then(|selector| {
                    selector.options.iter().find_map(|option| {
                        (option.value.as_str() == stage_slot.as_deref())
                            .then_some(option.label.as_str())
                    })
                })
                .unwrap_or("This slot");
            self.tray_refusal(
                format!(
                    "Not added · {label} already has an action. Remove it first, or use an empty slot."
                ),
                ctx,
            );
            return Task::none();
        }
        {
            let shown = target.shown.unwrap_or(current_len);
            let capacity = Self::stage_capacity(&container.declaration);
            if current_len >= container.declaration.max || shown >= capacity {
                let (count, maximum) = if container.declaration.lists.is_some() {
                    (shown, capacity)
                } else {
                    (current_len, container.declaration.max)
                };
                self.tray_refusal(
                    format!(
                        "Not added · {}",
                        container_full_body(
                            &format!("{} · {}", container.name, parent.slot_name()),
                            count,
                            maximum,
                        )
                    ),
                    ctx,
                );
                return Task::none();
            }
        }
        let insertion = at.map_or_else(
            || {
                target.selected.map_or(current_len, |selected| {
                    selected.saturating_add(1).min(current_len)
                })
            },
            |insertion| insertion.min(current_len),
        );
        let shown_position = children
            .iter()
            .take(insertion)
            .filter(|child| {
                target
                    .list
                    .is_none_or(|list| child_list(child).unwrap_or(0) == list)
            })
            .count()
            .saturating_add(1);
        let destination = target.list.and_then(|list| {
            container
                .declaration
                .lists
                .as_ref()?
                .options
                .iter()
                .find(|option| option.value.as_i64() == Some(list))
                // clone: the confirmation owns its label beyond the borrowed declaration.
                .map(|option| option.label.clone())
        });
        let confirmation = match slot_label(&container.declaration, stage_slot.as_deref()) {
            Some(slot) => format!("Added {candidate_name} to {slot} · Ctrl+Z undoes"),
            None => format!(
                "Added {candidate_name} as action {shown_position} of {} · Ctrl+Z undoes",
                destination.unwrap_or(container.name)
            ),
        };
        self.operation("Adding the action…", ctx);
        let task = self.write_container_at(
            parent,
            move |children| {
                children.insert(insertion, child);
                true
            },
            Some(insertion),
            Some("Not added"),
            ctx,
        );
        if self.busy {
            self.pending_container_confirmation = Some(confirmation);
            self.pending_container_focus_tile = focus_tile;
            self.pending_container_enter_editor = true;
        }
        task
    }

    pub(in crate::screens::control_desk) fn move_container_child_now(
        &mut self,
        delta: isize,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(stage) = self.container_tray.as_ref() else {
            return Task::none();
        };
        let Some(selected) = stage.selected else {
            return Task::none();
        };
        let visible = &stage.visible_children;
        let Some(position) = visible.iter().position(|index| *index == selected) else {
            return Task::none();
        };
        let Some(target_position) = position.checked_add_signed(delta) else {
            return Task::none();
        };
        let Some(&target) = visible.get(target_position) else {
            return Task::none();
        };
        let visible_len = visible.len();
        let name = self.selected_container_action_name(ctx);
        let confirmation = format!(
            "Moved {name} to action {} of {} · Ctrl+Z undoes",
            target_position + 1,
            visible_len
        );
        let task = self.write_container_tray(
            move |children| {
                if selected >= children.len() || target >= children.len() {
                    return false;
                }
                children.swap(selected, target);
                true
            },
            Some(target),
            Some("Not moved"),
            ctx,
        );
        if self.busy {
            self.pending_container_confirmation = Some(confirmation);
        }
        task
    }

    pub(in crate::screens::control_desk) fn move_container_child_list_now(
        &mut self,
        delta: isize,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(stage) = self.container_tray.as_ref() else {
            return Task::none();
        };
        let Some(selected) = stage.selected else {
            return Task::none();
        };
        let parent = stage.parent;
        let Some(context) = self.container_context(parent, ctx) else {
            return Task::none();
        };
        let Some(selector) = context.declaration.lists.as_ref() else {
            return Task::none();
        };
        let current = self
            .container_tiles
            .iter()
            .find(|tile| tile.stored_index == selected)
            .and_then(|tile| tile.list)
            .unwrap_or(0);
        let Some(position) = selector
            .options
            .iter()
            .position(|option| option.value.as_i64() == Some(current))
        else {
            return Task::none();
        };
        let Some(target_position) = position.checked_add_signed(delta) else {
            return Task::none();
        };
        let Some(target) = selector.options.get(target_position) else {
            return Task::none();
        };
        // clone: the asynchronous write confirmation owns the target row label.
        let (Some(value), label) = (target.value.as_i64(), target.label.clone()) else {
            return Task::none();
        };
        if let Some(reason) =
            self.container_list_refusal(parent, Some(value), Some(selected), false, ctx)
        {
            self.tray_refusal(reason, ctx);
            return Task::none();
        }
        if let Some(stage) = self.container_tray.as_mut() {
            stage.list = Some(value);
        }
        let name = self.selected_container_action_name(ctx);
        let task = self.write_container_tray(
            move |children| {
                let Some(child) = children.get_mut(selected) else {
                    return false;
                };
                let Patch::Set(container) = &mut child.container else {
                    return false;
                };
                let Some(list) = SwitchList::new(value) else {
                    return false;
                };
                container.list = Patch::Set(list);
                true
            },
            Some(selected),
            Some("Not moved"),
            ctx,
        );
        if self.busy {
            self.pending_container_confirmation =
                Some(format!("Moved {name} to {label} · Ctrl+Z undoes"));
        }
        task
    }

    pub(in crate::screens::control_desk) fn move_container_child_slot_now(
        &mut self,
        delta: isize,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(stage) = self.container_tray.as_ref() else {
            return Task::none();
        };
        let Some(selected) = stage.selected else {
            return Task::none();
        };
        let parent = stage.parent;
        let Some(context) = self.container_context(parent, ctx) else {
            return Task::none();
        };
        let Some(selector) = context.declaration.slots.as_ref() else {
            return Task::none();
        };
        let Some(current) = self
            .container_tiles
            .iter()
            .find(|tile| tile.stored_index == selected)
            .and_then(|tile| tile.slot.as_deref())
        else {
            return Task::none();
        };
        let mut options = selector.options.iter().collect::<Vec<_>>();
        if context.declaration.accepts == ContainerAcceptance::ActionTrigger {
            options.sort_by_key(|option| match option.value.as_str() {
                Some("rotate_ccw") => 0,
                Some("press") => 1,
                Some("rotate_cw") => 2,
                _ => 3,
            });
        }
        let Some(position) = options
            .iter()
            .position(|option| option.value.as_str() == Some(current))
        else {
            return Task::none();
        };
        let Some(target_position) = position.checked_add_signed(delta) else {
            return Task::none();
        };
        let Some(target) = options.get(target_position) else {
            return Task::none();
        };
        // clone: the asynchronous write confirmation owns the target slot label.
        let (Some(value), label) = (target.value.as_str(), target.label.clone()) else {
            return Task::none();
        };
        let value = value.to_owned();
        let occupied = self.stage_slot_child(value.as_str(), ctx);
        let name = self.selected_container_action_name(ctx);
        let task = self.write_container_tray(
            move |children| {
                let Some(target_slot) = parse_container_slot(value.as_str()) else {
                    return false;
                };
                let Some(source_slot) =
                    children
                        .get(selected)
                        .and_then(|child| match &child.container {
                            Patch::Set(container) => match container.slot {
                                Patch::Set(slot) => Some(slot),
                                Patch::Absent | Patch::Clear => None,
                            },
                            Patch::Absent | Patch::Clear => None,
                        })
                else {
                    return false;
                };
                if let Some(other) = occupied
                    && let Some(child) = children.get_mut(other)
                    && let Patch::Set(container) = &mut child.container
                {
                    container.slot = Patch::Set(source_slot);
                }
                let Some(child) = children.get_mut(selected) else {
                    return false;
                };
                let Patch::Set(container) = &mut child.container else {
                    return false;
                };
                container.slot = Patch::Set(target_slot);
                true
            },
            Some(selected),
            Some("Not moved"),
            ctx,
        );
        if self.busy {
            self.pending_container_confirmation =
                Some(format!("Moved {name} to {label} · Ctrl+Z undoes"));
        }
        task
    }

    pub(in crate::screens::control_desk) fn remove_container_child_now(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(stage) = self.container_tray.as_ref() else {
            return Task::none();
        };
        let Some(selected) = stage.selected else {
            return Task::none();
        };
        // The next action in the shown row takes the selection, or the
        // previous one when the last was removed. Rows interleave in the
        // stored array, so the neighbour comes from the row, and its stored
        // index drops by one when it followed the removed action.
        let position = stage
            .visible_children
            .iter()
            .position(|index| *index == selected)
            .unwrap_or(0);
        let neighbour = stage
            .visible_children
            .get(position + 1)
            .or_else(|| {
                position
                    .checked_sub(1)
                    .and_then(|previous| stage.visible_children.get(previous))
            })
            .copied();
        let selected_after =
            neighbour.map(|index| if index > selected { index - 1 } else { index });
        let parent = stage.parent;
        let name = self.selected_container_action_name(ctx);
        let container = self
            .container_context(parent, ctx)
            .map_or_else(|| "container".to_owned(), |context| context.name);
        let task = self.write_container_tray(
            move |children| {
                if selected >= children.len() {
                    return false;
                }
                children.remove(selected);
                true
            },
            selected_after,
            None,
            ctx,
        );
        if self.busy {
            self.pending_container_confirmation =
                Some(format!("Removed {name} from {container} · Ctrl+Z undoes"));
        }
        task
    }

    /// The selected stored child as the request DTO used by both Duplicate
    /// and Ctrl+C. Keeping this conversion shared prevents the two copy
    /// paths from drifting as the nested-control grammar changes.
    pub(in crate::screens::control_desk) fn selected_container_child(
        &self,
        ctx: &mut RootCtx<'_>,
    ) -> Option<(usize, NestedControlSpec)> {
        let stage = self.container_tray.as_ref()?;
        let selected = stage.selected?;
        let control = self.stored_control_at(stage.parent, ctx)?;
        // clone: the clipboard or Duplicate write owns the stored child's request DTO.
        let child = (*container_children(&control).get(selected)?).clone();
        NestedControlSpec::try_from(child)
            .ok()
            .map(|spec| (selected, spec))
    }

    pub(in crate::screens::control_desk) fn selected_container_action_name(
        &self,
        ctx: &mut RootCtx<'_>,
    ) -> String {
        let Some(stage) = self.container_tray.as_ref() else {
            return "Action".to_owned();
        };
        let Some(selected) = stage.selected else {
            return "Action".to_owned();
        };
        let Some(control) = self.stored_control_at(stage.parent, ctx) else {
            return "Action".to_owned();
        };
        let children = container_children(&control);
        let Some(child) = children.get(selected) else {
            return "Action".to_owned();
        };
        let plugins = ctx.deck().plugins();
        stage_child_metadata(child, plugins.catalog.as_ref(), &plugins.packages)
            .map_or_else(|| "Action".to_owned(), |(name, _, _)| name)
    }

    /// Return on a tray tile: focus goes to the first control the action's
    /// editor draws. The editor's zones depend on
    /// the action, the container and the tab shown (State, Gesture,
    /// Settings, Sets, Plugin, Timing), so the live tree, read on the next
    /// turn, says which control that is.
    pub(in crate::screens::control_desk) fn enter_container_child(
        &mut self,
        turned: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self
            .container_tray
            .as_ref()
            .and_then(|tray| tray.selected)
            .is_none()
        {
            return Task::none();
        }
        ctx.focus().keyboard_used();
        let requested_at = ctx.focus().begin_focus_request();
        crate::app::CollectSemantics::task().map(move |tree| Message::ContainerChildEntry {
            tree,
            requested_at,
            turned,
        })
    }

    /// The turn after Return on a tray tile: focus enters the first Tab stop
    /// of the editor's shown tab. A tab with none (a key action with no
    /// setting in a container with no delays) turns the editor to its other
    /// tab once, and focus enters that tab's first control. A newer focus
    /// move since the Return wins.
    pub(in crate::screens::control_desk) fn container_child_entry(
        &mut self,
        tree: &myxstream_widgets::semantics::SemanticTree,
        requested_at: u64,
        turned: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if ctx.focus().revision() != requested_at
            || self
                .container_tray
                .as_ref()
                .and_then(|tray| tray.selected)
                .is_none()
        {
            return Task::none();
        }
        if let Some((id, text_entry)) = child_tab_first_stop(&tree.roots) {
            if text_entry {
                ctx.focus_text_input(id);
            } else {
                ctx.focus_control(id);
            }
            return Task::none();
        }
        if turned {
            return Task::none();
        }
        let Some(other) = unselected_child_tab(&tree.roots) else {
            return Task::none();
        };
        ctx.show_editor_tab(other.as_str());
        self.enter_container_child(true, ctx)
    }

    /// After deckd accepts an actions-panel placement, read the mounted
    /// editor and enter its first form control.
    pub(in crate::screens::control_desk) fn enter_control_editor(
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        Self::enter_control_editor_tab(ControlEntryTab::Placed, ctx)
    }

    pub(in crate::screens::control_desk) fn enter_control_editor_tab(
        tab: ControlEntryTab,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        ctx.focus().keyboard_used();
        let requested_at = ctx.focus().begin_focus_request();
        crate::app::CollectSemantics::task().map(move |tree| Message::ControlEntry {
            tree,
            requested_at,
            tab,
        })
    }

    pub(in crate::screens::control_desk) fn control_editor_entry(
        &mut self,
        tree: &myxstream_widgets::semantics::SemanticTree,
        requested_at: u64,
        tab: ControlEntryTab,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if ctx.focus().revision() != requested_at {
            self.pending_control_entry = None;
            return Task::none();
        }
        if let Some((id, text_entry)) = control_editor_first_stop(&tree.roots, tab) {
            self.pending_control_entry = None;
            if text_entry {
                ctx.focus_text_input(id);
            } else {
                ctx.focus_control(id);
            }
            return Task::none();
        }
        let key_editor = named_node(&tree.roots, CONTROL_EDITOR).is_some();
        let infobar_editor = named_node(&tree.roots, INFOBAR_EDITOR).is_some();
        if !key_editor && !infobar_editor {
            self.pending_control_entry = Some((requested_at, tab));
            return Task::none();
        }
        self.pending_control_entry = None;
        if tab != ControlEntryTab::Placed || !key_editor {
            return Task::none();
        }
        ctx.show_editor_tab("action");
        Self::enter_control_editor_tab(ControlEntryTab::PlacedAction, ctx)
    }

    pub(in crate::screens::control_desk) fn retry_control_editor_entry(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some((requested_at, tab)) = self.pending_control_entry.take() else {
            return Task::none();
        };
        if ctx.focus().revision() != requested_at {
            return Task::none();
        }
        crate::app::CollectSemantics::task().map(move |tree| Message::ControlEntry {
            tree,
            requested_at,
            tab,
        })
    }
}
