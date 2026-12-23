//! Control, action and nested-container drag methods.
//! `actions` holds action-tree dragging, drop admission and tree events.

mod actions;

use super::*;

const fn drop_selection(target: &DropAddress) -> Selection {
    match target.kind {
        SlotKind::Key => Selection::Key(target.index),
        SlotKind::Dial => Selection::Dial(target.index),
        SlotKind::Infobar => Selection::Infobar,
    }
}

impl ControlDesk {
    pub(in crate::screens::control_desk) fn begin_control_drag(
        &mut self,
        selection: Selection,
        origin: Point,
        position: Point,
        ctx: &mut RootCtx<'_>,
    ) {
        self.selection = selection;
        self.selection_active = true;
        let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str()) else {
            return;
        };
        let Some((control, controller)) = self.selected_control(ctx) else {
            return;
        };
        let copy = ctx.modifiers().control();
        let index = u16::try_from(selection.index()).unwrap_or(u16::MAX);
        let kind = match selection {
            Selection::Key(_) => "key",
            Selection::Dial(_) => "dial",
            // The Infobar's control stays on its bar.
            Selection::Infobar => return,
        };
        self.control_drag = Some(ControlDrag {
            device: scope.device.clone(), // clone: the drag snapshot owns its validation scope.
            profile: scope.profile.clone(), // clone: the drag snapshot owns its profile scope.
            source_page: scope.page.clone(), // clone: source dimming never follows a hold rebase.
            page: scope.page.clone(),     // clone: validation starts on the source page.
            revision: scope.revision,
            profile_revision: scope.profile_revision,
            absorbed_revision: false,
            control,
            controller,
            source: selection,
        });
        ctx.drag().start(
            ScreenKey::Control,
            DragPayload {
                kind: DragKind::Control,
                source: DragSource::Slot(SlotRef {
                    device_id: scope.device.as_str().to_owned(),
                    kind: kind.to_owned(),
                    index,
                }),
                copy,
            },
            origin,
        );
        let _target = ctx.drag().move_collected(position);
        self.ctrl_held = copy;
    }

    pub(in crate::screens::control_desk) fn move_control_drag(
        &mut self,
        position: Point,
        ctx: &mut RootCtx<'_>,
    ) {
        let _target = ctx.drag().move_collected(position);
        self.ctrl_held = ctx.modifiers().control();
        self.update_drag_refusal(ctx);
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one release distinguishes tray copies, container copies and page relocation"
    )]
    pub(in crate::screens::control_desk) fn finish_control_drag(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let refused = std::mem::replace(&mut self.drag_refused, false);
        let pointer = ctx.drag().ghost().unwrap_or(Point::ORIGIN);
        let hovered = ctx.drag().hovered().cloned();
        let refused = refused
            && !self.control_drag.as_ref().is_some_and(|drag| {
                self.wrong_kind_ordinary_page_target(drag.controller, hovered.as_ref(), ctx)
            });
        if let Some(slot) = hovered
            .as_ref()
            .and_then(|target| target.0.strip_prefix("container-slot:"))
            .map(str::to_owned)
            && let Some(drag) = self.control_drag.take()
        {
            return self.drop_page_control_in_slot(
                drag,
                &slot,
                refused,
                pointer,
                hovered.as_ref(),
                ctx,
            );
        }
        if let Some((list, insertion)) = hovered
            .as_ref()
            .and_then(|target| container_insertion(&target.0))
            && let Some(drag) = self.control_drag.take()
        {
            let copy = ctx.modifiers().control();
            let Some(stored) = self.stored_control_at(drag.source, ctx) else {
                return Task::none();
            };
            let label = {
                let plugins = ctx.deck().plugins();
                stage_child_metadata(&stored, plugins.catalog.as_ref(), &plugins.packages)
                    .map_or_else(|| "Action".to_owned(), |metadata| metadata.0)
            };
            let container_name = self
                .container_tray
                .as_ref()
                .and_then(|stage| self.container_context(stage.parent, ctx))
                .map_or_else(|| "container".to_owned(), |context| context.name);
            let target_parent = self.container_tray.as_ref().map(|stage| stage.parent);
            let refusal = target_parent
                .zip(ControlSpec::try_from(stored.clone()).ok()) // clone: acceptance checking must preserve the stored control for insertion.
                .and_then(|(parent, spec)| {
                    self.nested_drop_refusal_body(&nested_control_spec(spec), parent, ctx)
                })
                .or_else(|| {
                    target_parent.and_then(|parent| {
                        self.container_list_refusal(parent, list, None, true, ctx)
                    })
                });
            let outcome = ctx
                .drag()
                .release_collected(pointer, refused, |payload, candidate| {
                    refusal.is_none()
                        && payload.kind == DragKind::Control
                        && hovered.as_ref() == Some(&candidate.id)
                });
            self.ctrl_held = false;
            if let Some(reason) = refusal {
                self.tray_refusal(
                    format!(
                        "{} · {reason}",
                        if copy { "Not added" } else { "Not moved" }
                    ),
                    ctx,
                );
                return Task::none();
            }
            if !matches!(outcome, DropOutcome::Dropped { .. }) {
                return Task::none();
            }
            let Ok(mut child) = NestedControlSpec::try_from(stored) else {
                return Task::none();
            };
            if copy {
                child.id = None;
            }
            set_child_destination(&mut child, list, None);
            let at = self.container_insertion_index(list, insertion, ctx);
            if !copy {
                // A plain drag moves the page control in, named as the
                // tray header names the container.
                let target = target_parent.map_or_else(String::new, Selection::slot_name);
                let confirmation =
                    format!("Moved {label} to {container_name} · {target} · Ctrl+Z undoes");
                return self.move_page_control_into_tray(drag, child, at, confirmation, ctx);
            }
            let destination = list
                .and_then(|list| {
                    target_parent
                        .and_then(|parent| self.container_context(parent, ctx))?
                        .declaration
                        .lists?
                        .options
                        .iter()
                        .find(|option| option.value.as_i64() == Some(list))
                        // clone: the confirmation owns the list label beyond this projection.
                        .map(|option| option.label.clone())
                })
                .unwrap_or(container_name);
            let confirmation = format!(
                "Added {label} as action {} of {destination} · Ctrl+Z undoes",
                insertion.saturating_add(1)
            );
            let task = self.write_container_tray(
                move |children| {
                    children.insert(at.min(children.len()), child);
                    true
                },
                Some(at),
                Some("Not added"),
                ctx,
            );
            if self.busy {
                self.pending_container_confirmation = Some(confirmation);
            }
            return task;
        }
        if let Some(target) = hovered.as_ref().and_then(parse_drop_target)
            && let Some(selection) = match target.kind {
                SlotKind::Key => Some(Selection::Key(target.index)),
                SlotKind::Dial => Some(Selection::Dial(target.index)),
                SlotKind::Infobar => None,
            }
            && self.slot_has_control(selection, ctx)
            && self.container_context(selection, ctx).is_some()
            && self
                .control_drag
                .as_ref()
                .is_some_and(|drag| drag.source != selection)
            && let Some(drag) = self.control_drag.take()
        {
            let copy = ctx.modifiers().control();
            let Some(stored) = self.stored_control_at(drag.source, ctx) else {
                return Task::none();
            };
            let refusal = ControlSpec::try_from(stored.clone()) // clone: acceptance checking must preserve the stored control for insertion.
                .ok()
                .map(nested_control_spec)
                .and_then(|child| self.nested_drop_refusal_body(&child, selection, ctx));
            let outcome = ctx
                .drag()
                .release_collected(pointer, refused, |payload, candidate| {
                    refusal.is_none()
                        && payload.kind == DragKind::Control
                        && hovered.as_ref() == Some(&candidate.id)
                });
            self.ctrl_held = false;
            if let Some(reason) = refusal {
                self.tray_refusal(
                    format!(
                        "{} · {reason}",
                        if copy { "Not added" } else { "Not moved" }
                    ),
                    ctx,
                );
                return Task::none();
            }
            if !matches!(outcome, DropOutcome::Dropped { .. }) {
                return Task::none();
            }
            let Ok(mut child) = NestedControlSpec::try_from(stored) else {
                return Task::none();
            };
            if copy {
                child.id = None;
                return self.drop_nested_on_page(child, &target, None, ctx);
            }
            let insertion = self
                .stored_control_at(selection, ctx)
                .map_or(0, |control| container_children(&control).len());
            let Some(index) = slot_index(drag.source) else {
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
                source_parent: selection,
                source_index: insertion,
                source_row: None,
                source_position: insertion,
                source_slot: None,
                source_name: drag.source.slot_name(),
                target_name: selection.slot_name(),
                target: selection,
                close_source_tray: false,
                generation,
                // drop_nested_on_page names the place it lands.
                confirmation: String::new(),
                remove_source: true,
                source_write: Some(ControlWrite {
                    page_id: drag.source_page,
                    kind: selection_kind(drag.source),
                    index,
                    control: None,
                }),
            };
            return self.drop_nested_on_page(child, &target, Some(cross), ctx);
        }
        let target = hovered.as_ref().and_then(parse_drop_target);
        let drag = self.control_drag.take();
        let valid = drag
            .as_ref()
            .zip(target.as_ref())
            .is_some_and(|(drag, target)| {
                !self.editor_status.dirty && Self::valid_control_drop(drag, target, ctx)
            });
        let outcome = ctx.drag().release_collected(pointer, refused, |payload, candidate| {
            valid
                && payload.kind == DragKind::Control
                && hovered.as_ref() == Some(&candidate.id)
                && matches!(&payload.source, DragSource::Slot(slot) if slot.device_id == drag.as_ref().map_or("", |drag| drag.device.as_str()))
        });
        self.carousel.set_hold(None, ctx.now());
        self.carousel.track_drag_hover(None, ctx.now());
        ctx.cancel_control(ControlTimer::Hold);
        let copy = ctx.modifiers().control();
        self.ctrl_held = false;
        let (Some(drag), Some(target), DropOutcome::Dropped { .. }) = (drag, target, outcome)
        else {
            return Task::none();
        };
        self.selection = match target.kind {
            SlotKind::Key => Selection::Key(target.index),
            SlotKind::Dial => Selection::Dial(target.index),
            SlotKind::Infobar => return Task::none(),
        };
        self.selection_active = true;
        let Some(index) = SlotIndex::new(i64::try_from(target.index).unwrap_or(i64::MAX)) else {
            return Task::none();
        };
        self.operation(
            if copy {
                "Copying the control live…"
            } else {
                "Moving the control live…"
            },
            ctx,
        );
        self.mutation(
            if copy {
                EditOp::ControlCopy(ControlCopy {
                    profile_id: drag.profile,
                    control_id: drag.control,
                    source: None,
                    page_id: target.page,
                    kind: target.kind,
                    index,
                })
            } else {
                EditOp::ControlMove(ControlRelocate {
                    profile_id: drag.profile,
                    control_id: drag.control,
                    page_id: target.page,
                    kind: target.kind,
                    index,
                })
            },
            ctx,
        )
    }

    /// Ends whichever drag is live. An accepted drop that sent no write (a
    /// tile back in its own place) leaves nothing to return, so a later,
    /// unrelated refusal never replays its ghost.
    pub(in crate::screens::control_desk) fn finish_drag(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let task = if self.container_drag.is_some() {
            self.finish_container_drag(ctx)
        } else if self.action_drag.is_some() {
            self.finish_action_drag(ctx)
        } else {
            self.finish_control_drag(ctx)
        };
        if !self.busy {
            ctx.drag().clear_released();
        }
        self.update_part_motion(None, ctx);
        task
    }

    pub(in crate::screens::control_desk) fn select_container_tile(
        &mut self,
        index: usize,
        pointer: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if pointer {
            ctx.focus().pointer_used();
        } else {
            ctx.focus().keyboard_used();
        }
        self.request_navigation(
            PendingNavigation::Container(ContainerCommand::SelectTile { index, menu: None }),
            ctx,
        )
    }

    pub(in crate::screens::control_desk) fn begin_container_tile_drag(
        &mut self,
        index: usize,
        origin: Point,
        position: Point,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        let drag_label = self
            .container_tray
            .as_ref()
            .and_then(|stage| self.stored_control_at(stage.parent, ctx))
            .and_then(|control| {
                container_children(&control).get(index).and_then(|child| {
                    let plugins = ctx.deck().plugins();
                    stage_child_metadata(child, plugins.catalog.as_ref(), &plugins.packages)
                        .map(|metadata| metadata.0)
                })
            });
        self.container_drag = Some(index);
        ctx.drag().start(
            ScreenKey::Control,
            DragPayload {
                kind: DragKind::Control,
                source: DragSource::Slot(SlotRef {
                    device_id: scope.device.as_str().to_owned(),
                    kind: "container-child".to_owned(),
                    index: u16::try_from(index).unwrap_or(u16::MAX),
                }),
                copy: false,
            },
            origin,
        );
        if let Some(label) = drag_label {
            ctx.drag().set_ghost_label(label);
        }
        let _target = ctx.drag().move_collected(position);
        self.update_drag_refusal(ctx);
        Task::none()
    }

    pub(in crate::screens::control_desk) fn container_key_tile_event(
        &mut self,
        index: usize,
        event: DeckKeyEvent,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        match event {
            DeckKeyEvent::Tapped => self.select_container_tile(index, true, ctx),
            DeckKeyEvent::Activated => {
                let task = self.select_container_tile(index, false, ctx);
                Task::batch([task, self.enter_container_child(false, ctx)])
            }
            DeckKeyEvent::DragStarted {
                origin, position, ..
            } => self.begin_container_tile_drag(index, origin, position, ctx),
            DeckKeyEvent::DragMoved { position, .. } => {
                let _target = ctx.drag().move_collected(position);
                self.update_drag_refusal(ctx);
                Task::none()
            }
            DeckKeyEvent::DragFinished => self.finish_drag(ctx),
            DeckKeyEvent::FocusMove {
                horizontal,
                vertical,
            } => self.move_container_tile_focus(index, horizontal, vertical, ctx),
            DeckKeyEvent::PageRequested(delta) => {
                self.carousel_adjacent(delta, Source::Keyboard, ctx)
            }
            DeckKeyEvent::Hovered(hovered) => {
                Task::done(Message::ContainerTileHovered(index, hovered))
            }
            DeckKeyEvent::ContextRequested(anchor) => self.request_navigation(
                PendingNavigation::Container(ContainerCommand::SelectTile {
                    index,
                    menu: Some(anchor),
                }),
                ctx,
            ),
        }
    }

    pub(in crate::screens::control_desk) fn move_container_tile_focus(
        &mut self,
        index: usize,
        horizontal: i32,
        vertical: i32,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(stage) = &self.container_tray else {
            return Task::none();
        };
        let shown_list = stage.list;
        let visible_children = stage
            .visible_children
            .iter()
            .copied()
            .filter(|candidate| {
                stage.layout != ContainerTrayLayout::Lists
                    || self
                        .container_tiles
                        .iter()
                        .find(|tile| tile.stored_index == *candidate)
                        .is_some_and(|tile| tile.list == shown_list)
            })
            .collect::<Vec<_>>();
        let Some(position) = visible_children
            .iter()
            .position(|candidate| *candidate == index)
        else {
            return Task::none();
        };
        if stage.layout == ContainerTrayLayout::Lists && horizontal < 0 && position == 0 {
            let list = shown_list.unwrap_or(0);
            ctx.focus_control(FocusId(format!("containerTrayList-{list}")));
            return Task::none();
        }
        if vertical < 0 {
            let parent = stage.parent;
            ctx.focus_control(canvas_stop_focus(parent));
            return self
                .request_navigation(PendingNavigation::Container(ContainerCommand::Back), ctx);
        }
        if vertical > 0 {
            return Task::none();
        }
        let delta = isize::try_from(horizontal.signum()).unwrap_or_default();
        let target = if delta == 0 {
            None
        } else {
            position.checked_add_signed(delta)
        }
        .and_then(|position| visible_children.get(position))
        .copied();
        let Some(target) = target else {
            let list = self
                .container_tiles
                .iter()
                .find(|tile| tile.stored_index == index)
                .and_then(|tile| tile.list);
            if (horizontal > 0 || vertical > 0)
                && position + 1 == visible_children.len()
                && self.tray_landing_drawn(list, ctx)
            {
                let landing = list.map_or_else(
                    || CONTAINER_ADD_FOCUS.to_owned(),
                    |list| format!("{CONTAINER_ADD_FOCUS}-{list}"),
                );
                ctx.focus_control(FocusId(landing));
            }
            return Task::none();
        };
        ctx.focus_control(container_row_focus(target));
        self.select_container_tile(target, false, ctx)
    }

    pub(in crate::screens::control_desk) fn container_dial_tile_event(
        &mut self,
        index: usize,
        event: StripEvent,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        match event {
            StripEvent::Tapped(_) => self.select_container_tile(index, true, ctx),
            StripEvent::Activated(_) => {
                let task = self.select_container_tile(index, false, ctx);
                Task::batch([task, self.enter_container_child(false, ctx)])
            }
            StripEvent::DragStarted {
                origin, position, ..
            } => self.begin_container_tile_drag(index, origin, position, ctx),
            StripEvent::DragMoved { position, .. } => {
                let _target = ctx.drag().move_collected(position);
                self.update_drag_refusal(ctx);
                Task::none()
            }
            StripEvent::DragFinished => self.finish_drag(ctx),
            StripEvent::FocusMove {
                horizontal,
                vertical,
                ..
            } => self.move_container_tile_focus(index, horizontal, vertical, ctx),
            StripEvent::PageRequested(delta) => {
                self.carousel_adjacent(delta, Source::Keyboard, ctx)
            }
            StripEvent::Hovered(hovered) => {
                Task::done(Message::ContainerTileHovered(index, hovered.is_some()))
            }
            StripEvent::ContextRequested { anchor, .. } => self.request_navigation(
                PendingNavigation::Container(ContainerCommand::SelectTile {
                    index,
                    menu: Some(anchor),
                }),
                ctx,
            ),
            StripEvent::BackgroundRequested(_) | StripEvent::DisplayPlaced(_) => Task::none(),
        }
    }

    pub(in crate::screens::control_desk) fn nested_drop_refusal_body(
        &self,
        child: &NestedControlSpec,
        selection: Selection,
        ctx: &mut RootCtx<'_>,
    ) -> Option<String> {
        let control = self.stored_control_at(selection, ctx)?;
        let context = self.container_context(selection, ctx)?;
        let catalog = ctx.deck().plugins().catalog.as_ref()?;
        let (child_name, child_is_container) = {
            let catalog = catalog.get();
            let builtin = catalog.builtin.get();
            if child.action.plugin == builtin.plugin {
                builtin
                    .actions
                    .as_slice()
                    .iter()
                    .find(|action| action.uuid == child.action.uuid)
                    .map_or_else(
                        || ("Action".to_owned(), false),
                        |action| (action.name.as_str().to_owned(), action.children.is_some()),
                    )
            } else {
                catalog
                    .plugins
                    .as_slice()
                    .iter()
                    .find_map(|provider| {
                        let provider = provider.get();
                        (provider.plugin == child.action.plugin)
                            .then(|| {
                                provider
                                    .actions
                                    .as_slice()
                                    .iter()
                                    .find(|action| action.uuid == child.action.uuid)
                            })
                            .flatten()
                    })
                    .map_or_else(
                        || ("Action".to_owned(), false),
                        |action| (action.name.as_str().to_owned(), false),
                    )
            }
        };
        if child_is_container {
            return Some(format!(
                "{child_name} cannot go inside {} · {}. A container cannot hold another container.",
                context.name,
                selection.slot_name()
            ));
        }
        if child.controller == Controller::Keypad
            && context.declaration.controller == Controller::Encoder
        {
            return Some(format!(
                "{child_name} is a key action. A {} holds dial actions only.",
                context.name
            ));
        }
        if child.controller == Controller::Encoder
            && context.declaration.controller == Controller::Keypad
        {
            return Some(format!(
                "{child_name} is a dial action. A {} holds key actions.",
                context.name
            ));
        }
        let children = container_children(&control);
        if children.len() >= context.declaration.max {
            return Some(container_full_body(
                &format!("{} · {}", context.name, selection.slot_name()),
                children.len(),
                context.declaration.max,
            ));
        }
        (!Self::copied_child_accepted(child, &context.declaration, catalog))
            .then(|| format!("{child_name} cannot go inside a container."))
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the page drop validates and prepares both empty slots and destination containers"
    )]
    pub(in crate::screens::control_desk) fn drop_nested_on_page(
        &mut self,
        mut child: NestedControlSpec,
        target: &DropAddress,
        mut cross: Option<CrossMove>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let selection = match target.kind {
            SlotKind::Key => Selection::Key(target.index),
            SlotKind::Dial => Selection::Dial(target.index),
            SlotKind::Infobar => return Task::none(),
        };
        if let Some(control) = self.stored_control_at(selection, ctx) {
            let Some(context) = self.container_context(selection, ctx) else {
                self.tray_refusal(
                    "Not added · A container cannot hold another container.",
                    ctx,
                );
                return Task::none();
            };
            if let Some(reason) = self.nested_drop_refusal_body(&child, selection, ctx) {
                self.tray_refusal(format!("Not added · {reason}"), ctx);
                return Task::none();
            }
            let children = container_children(&control);
            let visible_len = children.len();
            let (insertion, slot) = match Self::container_child_insertion(
                &context.declaration,
                &children,
                visible_len,
                None,
                None,
                &format!("{} · {}", context.name, selection.slot_name()),
            ) {
                Ok(target) => target,
                Err(reason) => {
                    self.tray_refusal(reason, ctx);
                    return Task::none();
                }
            };
            let moved = cross.as_ref().is_some_and(|cross| cross.remove_source);
            if !moved {
                child.id = None;
            }
            let child_name = nested_action_name(&child, ctx.deck().plugins().catalog.as_ref());
            let list = context
                .declaration
                .lists
                .as_ref()
                .and_then(|selector| selector.options.first())
                .and_then(|option| option.value.as_i64());
            set_child_destination(&mut child, list, slot);
            // The action joins the end of the first row (a Switch's First
            // press) or fills a slot; the confirmation names that place.
            let position = list
                .map_or(visible_len, |list| {
                    children
                        .iter()
                        .filter(|stored| child_list(stored).unwrap_or(0) == list)
                        .count()
                })
                .saturating_add(1);
            let Ok(mut target_spec) = ControlSpec::try_from(control) else {
                return Task::none();
            };
            if !crate::screens::edit_container_children(&mut target_spec, move |children| {
                children.insert(insertion.min(children.len()), child);
                true
            }) {
                return Task::none();
            }
            let refusal_title = if cross.as_ref().is_some_and(|cross| cross.remove_source) {
                "Not moved"
            } else {
                "Not added"
            };
            if self.container_write_refused(selection, &target_spec, refusal_title, ctx) {
                return Task::none();
            }
            let row = list
                .and_then(|list| {
                    context
                        .declaration
                        .lists
                        .as_ref()?
                        .options
                        .iter()
                        .find(|option| option.value.as_i64() == Some(list))
                        // clone: the confirmation owns the row label beyond the declaration.
                        .map(|option| option.label.clone())
                })
                .unwrap_or_else(|| context.name.clone()); // clone: the context's name is read again below.
            let filled = slot_label(&context.declaration, slot.map(container_slot_value));
            // A tile moved from a tray names the container it went to, as
            // its status line did; a copy or a panel action
            // names the place it takes there.
            let confirmation = if moved {
                format!(
                    "Moved {child_name} to {} · {} · Ctrl+Z undoes",
                    context.name,
                    selection.slot_name()
                )
            } else if let Some(slot) = filled {
                format!("Added {child_name} to {slot} · Ctrl+Z undoes")
            } else {
                format!("Added {child_name} as action {position} of {row} · Ctrl+Z undoes")
            };
            if let Some(cross) = &mut cross {
                cross.confirmation.clone_from(&confirmation);
                if cross.source_is_page {
                    // The moved control's place in the tray that opens.
                    cross.source_index = insertion;
                    cross.source_position = insertion;
                }
            }
            let opens_target = cross.is_none();
            let task = self.write_control_at_cross(selection, target_spec, cross, ctx);
            if self.busy && opens_target {
                self.pending_container_confirmation = Some(confirmation);
                self.open_stage_after_save = Some(selection);
                self.open_stage_child_after_save = Some(insertion);
            }
            return task;
        }
        if !compatible_slot(child.controller, target.kind) {
            return Task::none();
        }
        child.id = None;
        child.container = Patch::Absent;
        let spec = top_level_control_spec(child);
        if let Some(cross) = &mut cross {
            cross.confirmation = format!(
                "{} {} to {} · Ctrl+Z undoes",
                if cross.remove_source {
                    "Moved"
                } else {
                    "Added"
                },
                cross.confirmation,
                cross.target_name
            );
        }
        self.write_control_at_cross(selection, spec, cross, ctx)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one tile release handles slots, rows, page placement and cross-container moves"
    )]
    pub(in crate::screens::control_desk) fn finish_container_drag(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let refused = std::mem::replace(&mut self.drag_refused, false);
        let pointer = ctx.drag().ghost().unwrap_or(Point::ORIGIN);
        let hovered = ctx.drag().hovered().cloned();
        let source = self.container_drag.take();
        let slot = hovered
            .as_ref()
            .and_then(|target| target.0.strip_prefix("container-slot:"))
            .map(str::to_owned);
        let insertion = hovered
            .as_ref()
            .and_then(|target| container_insertion(&target.0));
        let page_target = hovered.as_ref().and_then(parse_drop_target);
        let Some(source) = source else {
            let _outcome = ctx
                .drag()
                .release_collected(pointer, false, |_payload, _candidate| false);
            return Task::none();
        };
        let Some(parent) = self.container_tray.as_ref().map(|stage| stage.parent) else {
            return Task::none();
        };
        let Some(control) = self.stored_control_at(parent, ctx) else {
            return Task::none();
        };
        let children = container_children(&control);
        let Some(stored) = children.get(source) else {
            return Task::none();
        };
        let dragged_name = {
            let plugins = ctx.deck().plugins();
            stage_child_metadata(stored, plugins.catalog.as_ref(), &plugins.packages)
                .map_or_else(|| "Action".to_owned(), |(name, _, _)| name)
        };
        // clone: the live-edit request owns its nested control independently.
        let Ok(mut dragged) = NestedControlSpec::try_from((*stored).clone()) else {
            return Task::none();
        };
        let copy = ctx.modifiers().control();
        let refusal = if let Some(target) = &page_target {
            let selection = drop_selection(target);
            if selection == parent {
                Some(String::new())
            } else if self.slot_has_control(selection, ctx) {
                if self.container_context(selection, ctx).is_none() {
                    Some(String::new())
                } else {
                    self.nested_drop_refusal_body(&dragged, selection, ctx)
                }
            } else if compatible_slot(dragged.controller, target.kind) {
                None
            } else {
                Some(String::new())
            }
        } else if let Some(target_slot) = slot.as_deref() {
            (copy
                && children
                    .iter()
                    .any(|child| child_slot(child) == Some(target_slot)))
            .then(|| {
                format!(
                    "{} already has an action. Remove it first, or use an empty slot.",
                    self.tray_slot_label(target_slot, ctx)
                )
            })
        } else if let Some((list, _)) = insertion {
            let nested = if copy {
                self.nested_drop_refusal_body(&dragged, parent, ctx)
            } else {
                None
            };
            nested.or_else(|| self.container_list_refusal(parent, list, Some(source), copy, ctx))
        } else {
            None
        };
        let valid =
            (insertion.is_some() || slot.is_some() || page_target.is_some()) && refusal.is_none();
        let outcome = ctx
            .drag()
            .release_collected(pointer, refused, |payload, candidate| {
                valid
                    && payload.kind == DragKind::Control
                    && hovered.as_ref() == Some(&candidate.id)
            });
        if !matches!(outcome, DropOutcome::Dropped { .. }) {
            if let Some(reason) = refusal.filter(|reason| !reason.is_empty()) {
                self.tray_refusal(format!("Not added · {reason}"), ctx);
            }
            return Task::none();
        }
        if let Some(target) = page_target {
            let target_selection = drop_selection(&target);
            let close_source_tray = self.stored_control_at(target_selection, ctx).is_none();
            let Some(generation) = ctx
                .deck()
                .handle()
                .map(crate::links::deck::Handle::generation)
            else {
                return Task::none();
            };
            let source_write = if copy {
                None
            } else {
                let Some(scope) = Self::write_scope(ctx, self.carousel.state().settled.as_str())
                else {
                    return Task::none();
                };
                let Some(index) = slot_index(parent) else {
                    return Task::none();
                };
                // clone: the source container edit owns a mutable copy of the displayed control.
                let Ok(mut source_spec) = ControlSpec::try_from(control.clone()) else {
                    return Task::none();
                };
                if !crate::screens::edit_container_children(&mut source_spec, move |children| {
                    if source >= children.len() {
                        return false;
                    }
                    children.remove(source);
                    true
                }) {
                    return Task::none();
                }
                let Ok(source_control) = ControlInput::new(source_spec) else {
                    return Task::none();
                };
                Some(ControlWrite {
                    page_id: scope.page,
                    kind: selection_kind(parent),
                    index,
                    control: Some(source_control),
                })
            };
            let layout = self.container_tray.as_ref().map(|stage| stage.layout);
            let source_row = (layout == Some(ContainerTrayLayout::Lists))
                .then(|| child_list(stored).unwrap_or(0));
            let source_position = children
                .iter()
                .take(source)
                .filter(|child| source_row.is_none_or(|row| child_list(child).unwrap_or(0) == row))
                .count();
            let source_slot = (layout == Some(ContainerTrayLayout::Slots))
                .then(|| child_slot(stored).map(str::to_owned))
                .flatten();
            let cross = Some(CrossMove {
                source_is_page: false,
                source_parent: parent,
                source_index: source,
                source_row,
                source_position,
                source_slot,
                source_name: parent.slot_name(),
                target_name: target_selection.slot_name(),
                target: target_selection,
                close_source_tray,
                generation,
                confirmation: dragged_name,
                remove_source: !copy,
                source_write,
            });
            return self.drop_nested_on_page(dragged, &target, cross, ctx);
        }
        if let Some(slot) = slot {
            let source_slot = child_slot(stored).and_then(parse_container_slot);
            let target = children
                .iter()
                .position(|child| child_slot(child) == Some(slot.as_str()));
            let Some(destination) = parse_container_slot(slot.as_str()) else {
                return Task::none();
            };
            let slot_label = self
                .container_context(parent, ctx)
                .and_then(|context| context.declaration.slots)
                .and_then(|selector| {
                    selector
                        .options
                        .iter()
                        .find(|option| option.value.as_str() == Some(slot.as_str()))
                        // clone: the move confirmation owns the destination slot label.
                        .map(|option| option.label.clone())
                })
                // clone: the fallback confirmation owns the parsed slot name.
                .unwrap_or_else(|| slot.clone());
            let confirmation = format!("Moved {dragged_name} to {slot_label} · Ctrl+Z undoes");
            if copy {
                dragged.id = None;
                set_child_destination(&mut dragged, None, Some(destination));
                let inserted = children.len();
                let confirmation = format!("Added {dragged_name} to {slot_label} · Ctrl+Z undoes");
                let task = self.write_container_tray(
                    move |children| {
                        children.push(dragged);
                        true
                    },
                    Some(inserted),
                    Some("Not added"),
                    ctx,
                );
                if self.busy {
                    self.pending_container_confirmation = Some(confirmation);
                }
                return task;
            }
            let task = self.write_container_tray(
                move |children| {
                    if source >= children.len() {
                        return false;
                    }
                    if let Some(target) = target {
                        if target == source {
                            return false;
                        }
                        if let Some(source_slot) = source_slot {
                            let Some(target_child) = children.get_mut(target) else {
                                return false;
                            };
                            set_child_destination(target_child, None, Some(source_slot));
                        }
                    }
                    let Some(source_child) = children.get_mut(source) else {
                        return false;
                    };
                    set_child_destination(source_child, None, Some(destination));
                    true
                },
                Some(source),
                Some("Not moved"),
                ctx,
            );
            if self.busy {
                self.pending_container_confirmation = Some(confirmation);
            }
            return task;
        }
        let Some((list, insertion)) = insertion else {
            return Task::none();
        };
        set_child_destination(&mut dragged, list, None);
        let target = self.container_insertion_index(list, insertion, ctx);
        let adjusted_target = target.saturating_sub(usize::from(target > source));
        if !copy && adjusted_target == source && child_list(stored) == list {
            return Task::none();
        }
        if let (Some(list), Some(stage)) = (list, &mut self.container_tray) {
            stage.list = Some(list);
        }
        let destination_count = children
            .iter()
            .filter(|child| child_list(child) == list)
            .count()
            + usize::from(copy || child_list(stored) != list);
        let source_shown = children
            .iter()
            .filter(|child| child_list(child) == child_list(stored))
            .position(|child| std::ptr::eq(*child, *stored))
            .unwrap_or(source);
        let shown_position = insertion
            .saturating_sub(usize::from(
                !copy && child_list(stored) == list && source_shown < insertion,
            ))
            .saturating_add(1);
        let context = self.container_context(parent, ctx);
        let destination = list
            .and_then(|list| {
                context
                    .as_ref()?
                    .declaration
                    .lists
                    .as_ref()?
                    .options
                    .iter()
                    .find(|option| option.value.as_i64() == Some(list))
                    // clone: the drop confirmation owns the destination label.
                    .map(|option| option.label.clone())
            })
            .or_else(|| context.map(|context| context.name))
            .unwrap_or_else(|| "container".to_owned());
        let confirmation = if copy {
            format!(
                "Added {dragged_name} as action {shown_position} of {destination} · Ctrl+Z undoes"
            )
        } else {
            format!(
                "Moved {dragged_name} to action {shown_position} of {destination_count} · Ctrl+Z undoes"
            )
        };
        let task = self.write_container_tray(
            move |children| {
                if source >= children.len() {
                    return false;
                }
                if copy {
                    dragged.id = None;
                    children.insert(target.min(children.len()), dragged);
                    return true;
                }
                let child = children.remove(source);
                children.insert(adjusted_target.min(children.len()), {
                    let mut child = child;
                    set_child_destination(&mut child, list, None);
                    child
                });
                true
            },
            Some(if copy { target } else { adjusted_target }),
            Some(if copy { "Not added" } else { "Not moved" }),
            ctx,
        );
        if self.busy {
            self.pending_container_confirmation = Some(confirmation);
        }
        task
    }

    pub(in crate::screens::control_desk) fn container_insertion_index(
        &self,
        list: Option<i64>,
        insertion: usize,
        ctx: &mut RootCtx<'_>,
    ) -> usize {
        let Some(stage) = &self.container_tray else {
            return insertion;
        };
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
            stage.visible_children.clone() // clone: insertion mapping owns the filtered indices.
        };
        visible
            .get(insertion)
            .copied()
            .or_else(|| visible.last().map(|index| index.saturating_add(1)))
            .unwrap_or_else(|| {
                self.stored_control_at(stage.parent, ctx)
                    .map_or(0, |control| container_children(&control).len())
            })
    }

    pub(crate) const fn drag_refused(&self) -> bool {
        self.drag_refused
    }

    /// Whether the drag in flight is refused over the open tray's `slot`.
    pub(in crate::screens::control_desk) fn slot_drag_refused(
        &self,
        slot: &str,
        ctx: &mut RootCtx<'_>,
    ) -> bool {
        if let Some(drag) = &self.control_drag {
            self.page_control_slot_refusal(drag.source, slot, ctx)
                .is_some()
        } else if self.container_drag.is_some() && ctx.modifiers().control() {
            self.stage_slot_child(slot, ctx).is_some()
        } else {
            self.action_drag.is_some() && self.stage_slot_child(slot, ctx).is_some()
        }
    }

    pub(in crate::screens::control_desk) fn container_tile_page_refused(
        &self,
        source: usize,
        selection: Selection,
        target: &DropAddress,
        ctx: &mut RootCtx<'_>,
    ) -> bool {
        let Some(stage) = &self.container_tray else {
            return false;
        };
        let child = self
            .stored_control_at(stage.parent, ctx)
            .and_then(|control| {
                container_children(&control)
                    .get(source)
                    // clone: validation converts an owned child after the page borrow ends.
                    .map(|child| (*child).clone())
            });
        child.is_none_or(|child| {
            if selection == stage.parent {
                true
            } else if self.container_context(selection, ctx).is_some() {
                NestedControlSpec::try_from(child).map_or(true, |child| {
                    self.nested_drop_refusal_body(&child, selection, ctx)
                        .is_some()
                })
            } else if self.slot_has_control(selection, ctx) {
                true
            } else {
                NestedControlSpec::try_from(child).map_or(true, |child| {
                    !compatible_slot(child.controller, target.kind)
                })
            }
        })
    }

    pub(in crate::screens::control_desk) fn update_drag_refusal(&mut self, ctx: &mut RootCtx<'_>) {
        let hovered = ctx.drag().hovered().cloned();
        self.drag_refused = if let Some(slot) = hovered
            .as_ref()
            .and_then(|target| target.0.strip_prefix("container-slot:"))
        {
            self.slot_drag_refused(slot, ctx)
        } else if let Some((list, _)) = hovered
            .as_ref()
            .and_then(|target| container_insertion(&target.0))
        {
            let parent = self.container_tray.as_ref().map(|stage| stage.parent);
            if let Some(drag) = &self.control_drag {
                parent.is_none_or(|parent| {
                    let nested = self
                        .stored_control_at(drag.source, ctx)
                        .and_then(|control| NestedControlSpec::try_from(control).ok())
                        .is_none_or(|child| {
                            self.nested_drop_refusal_body(&child, parent, ctx).is_some()
                        });
                    nested
                        || self
                            .container_list_refusal(parent, list, None, true, ctx)
                            .is_some()
                })
            } else if let (Some(source), Some(parent)) = (self.container_drag, parent) {
                self.container_list_refusal(
                    parent,
                    list,
                    Some(source),
                    ctx.modifiers().control(),
                    ctx,
                )
                .is_some()
            } else {
                false
            }
        } else if let Some(target) = hovered.as_ref().and_then(parse_drop_target) {
            let selection = drop_selection(&target);
            if let Some(drag) = &self.action_drag {
                if self.container_context(selection, ctx).is_some() {
                    !self.valid_action_drop(drag, &target, ctx)
                } else {
                    !compatible_slot(drag.controller, target.kind)
                }
            } else if let Some(drag) = &self.control_drag {
                if self.slot_has_control(selection, ctx)
                    && selection != drag.source
                    && self.container_context(selection, ctx).is_some()
                {
                    let source = self
                        .stored_control_at(drag.source, ctx)
                        .and_then(|control| NestedControlSpec::try_from(control).ok());
                    source.is_none_or(|source| {
                        self.nested_drop_refusal_body(&source, selection, ctx)
                            .is_some()
                    })
                } else {
                    !compatible_slot(drag.controller, target.kind)
                }
            } else if let Some(source) = self.container_drag {
                self.container_tile_page_refused(source, selection, &target, ctx)
            } else {
                false
            }
        } else {
            false
        };
        let part_target = (!self.drag_refused)
            .then_some(hovered.as_ref())
            .flatten()
            .filter(|target| container_insertion(&target.0).is_some())
            // clone: motion state owns its target after the drag borrow ends.
            .map(|target| target.0.clone());
        self.update_part_motion(part_target, ctx);
    }

    /// An ordinary wrong-kind page slot is a hover refusal but keeps its
    /// silent, cut release. A page container keeps its return and toast.
    fn wrong_kind_ordinary_page_target(
        &self,
        controller: Controller,
        hovered: Option<&DropTargetId>,
        ctx: &mut RootCtx<'_>,
    ) -> bool {
        let Some(target) = hovered.and_then(parse_drop_target) else {
            return false;
        };
        if compatible_slot(controller, target.kind) {
            return false;
        }
        let selection = drop_selection(&target);
        self.container_context(selection, ctx).is_none()
    }

    pub(in crate::screens::control_desk) fn valid_control_drop(
        drag: &ControlDrag,
        target: &DropAddress,
        ctx: &mut RootCtx<'_>,
    ) -> bool {
        let Some(scope) = Self::write_scope(ctx, target.page.as_str()) else {
            return false;
        };
        if scope.device != drag.device
            || scope.profile != drag.profile
            || scope.page != drag.page
            || !drop_revision_matches(drag, scope.revision)
            || target.page != drag.page
        {
            return false;
        }
        let in_bounds = match target.kind {
            SlotKind::Key => target.index < scope.columns.saturating_mul(scope.rows),
            SlotKind::Dial => target.index < scope.dials,
            SlotKind::Infobar => false,
        };
        compatible_slot(drag.controller, target.kind)
            && in_bounds
            && !Self::slot_occupied(&scope, target, ctx)
    }

    pub(in crate::screens::control_desk) fn slot_occupied(
        scope: &Scope,
        target: &DropAddress,
        ctx: &mut RootCtx<'_>,
    ) -> bool {
        let link = ctx.deck();
        let Some(view) = link.model().authoring.get(&scope.device) else {
            return true;
        };
        let Some(profile) = view.profile(&scope.profile) else {
            return true;
        };
        let parts = profile.parts();
        let layout = &parts.layout;
        let Some(page) = layout
            .parts()
            .pages
            .as_slice()
            .iter()
            .find(|page| page.id == target.page)
        else {
            return true;
        };
        match target.kind {
            SlotKind::Key => page.keys.as_slice().get(target.index),
            SlotKind::Dial => page.dials.as_slice().get(target.index),
            SlotKind::Infobar => return matches!(page.infobar, Patch::Set(_)),
        }
        .is_none_or(Option::is_some)
    }
}

#[cfg(test)]
mod impl_tests;
