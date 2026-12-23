//! Container child editing and page-control methods.
//! `clipboard` holds copying and transferring controls across slots and decks.

mod clipboard;

use super::*;
use serde_json::Value;

impl ControlDesk {
    /// One-based position inside the row that paints `stored_index`.
    /// The open tray's first missing action as its full sentence: what the
    /// container then runs, the plugin and the remedy. `None` when nothing is
    /// missing.
    pub(in crate::screens::control_desk) fn container_missing_sentence(
        &self,
        kind: ContainerKind,
        slot_name: &str,
    ) -> Option<String> {
        let missing = self.container_tiles.iter().find(|tile| tile.missing)?;
        let position = self.container_tile_position(missing.stored_index);
        let plugin = &missing.missing_plugin;
        Some(if kind.missing_runs_nothing() {
            format!(
                "Action {position} is missing, so {slot_name} runs nothing. Install the {plugin} plugin, or remove the action."
            )
        } else {
            format!(
                "Action {position} is missing. {slot_name} shows Missing when it reaches it. Install the {plugin} plugin, or remove the action."
            )
        })
    }

    /// The tray heading's short line for the open tray's first missing
    /// action: `Action n missing · <plugin>`, or
    /// `Action n missing` when the action names no plugin.
    pub(in crate::screens::control_desk) fn container_missing_line(&self) -> Option<String> {
        let missing = self.container_tiles.iter().find(|tile| tile.missing)?;
        let position = self.container_tile_position(missing.stored_index);
        Some(if missing.missing_plugin.is_empty() {
            format!("Action {position} missing")
        } else {
            format!("Action {position} missing · {}", missing.missing_plugin)
        })
    }

    pub(in crate::screens::control_desk) fn container_tile_position(
        &self,
        stored_index: usize,
    ) -> usize {
        let list = self
            .container_tiles
            .iter()
            .find(|tile| tile.stored_index == stored_index)
            .and_then(|tile| tile.list);
        self.container_tiles
            .iter()
            .filter(|tile| tile.list == list && tile.stored_index <= stored_index)
            .count()
            .max(1)
    }

    pub(in crate::screens::control_desk) fn copy_container_child(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> bool {
        let Some((_, mut child)) = self.selected_container_child(ctx) else {
            return false;
        };
        let available = ctx
            .deck()
            .plugins()
            .catalog
            .as_ref()
            .is_some_and(|catalog| Self::child_action_is_available(&child, catalog));
        if !available {
            // A row the stage still names (an installed plugin that is not
            // in the catalogue) says why, as its row does.
            let reason = if self.selected_child_is_named(ctx) {
                PLUGIN_UNAVAILABLE_NOTICE
            } else {
                MISSING_STEP_COPY_NOTICE
            };
            self.tray_refusal(reason, ctx);
            return false;
        }
        // An instance id belongs to its source layout position, not to the
        // action/settings/title/timing copied between containers.
        child.id = None;
        let name = self.selected_container_action_name(ctx);
        self.clipboard = None;
        self.container_clipboard = Some(child);
        self.operation(
            format!("Copied {name} · Ctrl+V pastes it after the selection"),
            ctx,
        );
        true
    }

    /// Whether the selected stage row names its action
    /// (`stage_child_metadata`, the row's own label source).
    pub(in crate::screens::control_desk) fn selected_child_is_named(
        &self,
        ctx: &mut RootCtx<'_>,
    ) -> bool {
        let Some(stage) = self.container_tray.as_ref() else {
            return false;
        };
        let Some(selected) = stage.selected else {
            return false;
        };
        let Some(control) = self.stored_control_at(stage.parent, ctx) else {
            return false;
        };
        let plugins = ctx.deck().plugins();
        container_children(&control)
            .get(selected)
            .is_some_and(|child| {
                stage_child_metadata(child, plugins.catalog.as_ref(), &plugins.packages).is_some()
            })
    }

    pub(in crate::screens::control_desk) fn child_action_is_available(
        child: &NestedControlSpec,
        catalog: &ActionCatalog,
    ) -> bool {
        let catalog = catalog.get();
        let builtin = catalog.builtin.get();
        if child.action.plugin == builtin.plugin {
            return builtin
                .actions
                .as_slice()
                .iter()
                .any(|action| action.uuid == child.action.uuid);
        }
        catalog.plugins.as_slice().iter().any(|provider| {
            let provider = provider.get();
            provider.plugin == child.action.plugin
                && provider
                    .actions
                    .as_slice()
                    .iter()
                    .any(|action| action.uuid == child.action.uuid)
        })
    }

    pub(in crate::screens::control_desk) fn copied_child_accepted(
        child: &NestedControlSpec,
        declaration: &Children,
        catalog: &ActionCatalog,
    ) -> bool {
        child.controller == declaration.controller
            && child_admission(
                catalog.get(),
                &child.action.plugin,
                &child.action.uuid,
                declaration,
            )
            .is_some()
    }

    pub(in crate::screens::control_desk) fn first_empty_container_slot(
        declaration: &Children,
        children: &[&Control],
    ) -> Option<ContainerSlot> {
        declaration
            .slots
            .as_ref()?
            .options
            .iter()
            .find_map(|option| {
                let value = option.value.as_str()?;
                (!children
                    .iter()
                    .any(|child| child_slot(child) == Some(value)))
                .then(|| serde_json::from_value(serde_json::json!(value)).ok())
                .flatten()
            })
    }

    /// The insertion decision shared by Duplicate and Paste: fixed slots
    /// use the first empty manifest slot, while lists and ordinary
    /// containers use their shown and total caps.
    /// `container` names the target as the tray header does, for the
    /// refusal of a full container.
    pub(in crate::screens::control_desk) fn container_child_insertion(
        declaration: &Children,
        children: &[&Control],
        visible_len: usize,
        after: Option<usize>,
        preferred_slot: Option<ContainerSlot>,
        container: &str,
    ) -> Result<(usize, Option<ContainerSlot>), String> {
        let slot = preferred_slot
            .filter(|slot| {
                !children
                    .iter()
                    .any(|child| child_slot(child) == Some(container_slot_value(*slot)))
            })
            .or_else(|| Self::first_empty_container_slot(declaration, children));
        let full = |count, of| format!("Not added · {}", container_full_body(container, count, of));
        if let Some(slots) = &declaration.slots
            && slot.is_none()
        {
            return Err(full(children.len(), slots.options.len()));
        }
        if children.len() >= declaration.max {
            return Err(full(children.len(), declaration.max));
        }
        let capacity = Self::stage_capacity(declaration);
        if visible_len >= capacity {
            return Err(full(visible_len, capacity));
        }
        let insertion = after.map_or(children.len(), |selected| {
            selected.saturating_add(1).min(children.len())
        });
        Ok((insertion, slot))
    }

    #[expect(
        clippy::too_many_lines,
        reason = "paste validation and metadata preparation form one atomic container operation"
    )]
    pub(in crate::screens::control_desk) fn paste_container_child_now(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(stage) = self.container_tray.as_ref() else {
            return Task::none();
        };
        let parent = stage.parent;
        let selected = stage.selected;
        let stage_list = stage.list;
        let stage_slot = stage
            .slot
            .as_deref()
            .and_then(|slot| serde_json::from_value::<ContainerSlot>(serde_json::json!(slot)).ok());
        let visible_len = stage.visible_children.len();
        let Some(context) = self.container_context(parent, ctx) else {
            return Task::none();
        };
        // clone: Paste owns a new child while the clipboard remains available.
        let Some(mut child) = self.container_clipboard.clone() else {
            self.tray_refusal("Not pasted · Nothing copied yet.", ctx);
            return Task::none();
        };
        let Some(catalog) = ctx.deck().plugins().catalog.as_ref() else {
            return Task::none();
        };
        if !Self::copied_child_accepted(&child, &context.declaration, catalog) {
            let name = {
                let catalog = catalog.get();
                let builtin = catalog.builtin.get();
                if child.action.plugin == builtin.plugin {
                    builtin
                        .actions
                        .as_slice()
                        .iter()
                        .find(|action| action.uuid == child.action.uuid)
                        .map_or("Action", |action| action.name.as_str())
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
                        .map_or("Action", |action| action.name.as_str())
                }
            };
            let family = if child.controller == Controller::Encoder {
                "dial"
            } else {
                "key"
            };
            let reason = if child.controller == Controller::Keypad
                && context.declaration.controller == Controller::Encoder
            {
                format!(
                    "{name} is a key action. A {} holds dial actions only.",
                    context.name
                )
            } else {
                format!(
                    "{name} is a {family} action and cannot go into {}.",
                    context.name
                )
            };
            self.tray_refusal(format!("Not pasted · {reason}"), ctx);
            return Task::none();
        }
        let Some(control) = self.stored_control_at(parent, ctx) else {
            return Task::none();
        };
        let children = container_children(&control);
        let (insertion, target_slot) = match Self::container_child_insertion(
            &context.declaration,
            &children,
            visible_len,
            selected,
            stage_slot,
            &format!("{} · {}", context.name, parent.slot_name()),
        ) {
            Ok(target) => target,
            Err(reason) => {
                self.tray_refusal(reason, ctx);
                return Task::none();
            }
        };

        let delays = match &child.container {
            // clone: the target metadata owns the copied timing independently of the child.
            Patch::Set(container) => container.delays.clone(),
            Patch::Absent | Patch::Clear => Patch::Absent,
        };
        let mut container = ContainerDataInput::default();
        if context.declaration.delays {
            container.delays = delays;
        }
        if let Some(list) = stage_list.and_then(SwitchList::new) {
            container.list = Patch::Set(list);
        }
        if let Some(slot) = target_slot {
            container.slot = Patch::Set(slot);
        }
        child.container = if matches!(container.delays, Patch::Absent)
            && matches!(container.list, Patch::Absent)
            && matches!(container.slot, Patch::Absent)
        {
            Patch::Absent
        } else {
            Patch::Set(container)
        };
        child.id = None;
        let name = self
            .container_clipboard
            .as_ref()
            .and_then(|clipboard| {
                let catalog = ctx.deck().plugins().catalog.as_ref()?.get();
                let builtin = catalog.builtin.get();
                if clipboard.action.plugin == builtin.plugin {
                    return builtin
                        .actions
                        .as_slice()
                        .iter()
                        .find(|action| action.uuid == clipboard.action.uuid)
                        .map(|action| action.name.as_str().to_owned());
                }
                catalog.plugins.as_slice().iter().find_map(|provider| {
                    let provider = provider.get();
                    (provider.plugin == clipboard.action.plugin)
                        .then(|| {
                            provider
                                .actions
                                .as_slice()
                                .iter()
                                .find(|action| action.uuid == clipboard.action.uuid)
                        })
                        .flatten()
                        .map(|action| action.name.as_str().to_owned())
                })
            })
            .unwrap_or_else(|| "Action".to_owned());
        let destination = stage_list
            .and_then(|list| {
                context
                    .declaration
                    .lists
                    .as_ref()?
                    .options
                    .iter()
                    .find(|option| option.value.as_i64() == Some(list))
                    // clone: the paste confirmation owns the destination label.
                    .map(|option| option.label.clone())
            })
            .unwrap_or(context.name);
        let position = stage
            .visible_children
            .iter()
            .position(|stored| Some(*stored) == selected)
            .map_or(visible_len.saturating_add(1), |position| position + 2);
        // A Trigger or Key Logic names the slot the action fills.
        let confirmation = slot_label(&context.declaration, target_slot.map(container_slot_value))
            .map_or_else(
                || format!("Pasted {name} as action {position} of {destination} · Ctrl+Z undoes"),
                |slot| format!("Pasted {name} to {slot} · Ctrl+Z undoes"),
            );
        self.operation("Pasting the action…", ctx);
        let task = self.write_container_tray(
            move |children| {
                children.insert(insertion.min(children.len()), child);
                true
            },
            Some(insertion),
            Some("Not pasted"),
            ctx,
        );
        if self.busy {
            self.pending_container_confirmation = Some(confirmation);
        }
        task
    }

    pub(in crate::screens::control_desk) fn duplicate_container_child_now(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some((selected, duplicate_child)) = self.selected_container_child(ctx) else {
            return Task::none();
        };
        let Some(stage) = self.container_tray.as_ref() else {
            return Task::none();
        };
        let parent = stage.parent;
        let visible_len = stage.visible_children.len();
        let Some(context) = self.container_context(parent, ctx) else {
            return Task::none();
        };
        let Some(control) = self.stored_control_at(parent, ctx) else {
            return Task::none();
        };
        let children = container_children(&control);
        let (duplicate, duplicate_slot) = match Self::container_child_insertion(
            &context.declaration,
            &children,
            visible_len,
            Some(selected),
            None,
            &format!("{} · {}", context.name, parent.slot_name()),
        ) {
            Ok(target) => target,
            Err(reason) => {
                self.tray_refusal(reason, ctx);
                return Task::none();
            }
        };
        let position = stage
            .visible_children
            .iter()
            .position(|stored| *stored == selected)
            .map_or(duplicate.saturating_add(1), |position| position + 2);
        let name = self.selected_container_action_name(ctx);
        // A Trigger or Key Logic names the slot the copy fills.
        let confirmation = slot_label(
            &context.declaration,
            duplicate_slot.map(container_slot_value),
        )
        .map_or_else(
            || format!("Duplicated {name} as action {position} · Ctrl+Z undoes"),
            |slot| format!("Duplicated {name} to {slot} · Ctrl+Z undoes"),
        );
        let task = self.write_container_tray(
            move |children| {
                let mut child = duplicate_child;
                if let Some(slot) = duplicate_slot
                    && let Patch::Set(container) = &mut child.container
                {
                    container.slot = Patch::Set(slot);
                }
                children.insert(duplicate.min(children.len()), child);
                true
            },
            Some(duplicate),
            Some("Not added"),
            ctx,
        );
        if self.busy {
            self.pending_container_confirmation = Some(confirmation);
        }
        task
    }

    /// The stage's end target, `+ Add a step`: it adds the actions
    /// panel's selected action after the selected row, or focuses the
    /// panel when no action is selected there.
    pub(in crate::screens::control_desk) fn add_stage_step(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let choice = self.action_focus.and_then(|index| {
            self.action_tree
                .borrow_owner()
                .rows
                .get(index)
                .filter(|row| row.kind == RowKind::Action)
                .and_then(|row| row.choice.clone()) // clone: the guarded command owns its catalogue choice.
        });
        if let Some(choice) = choice {
            return self.request_navigation(
                PendingNavigation::Container(ContainerCommand::Insert {
                    choice,
                    at: None,
                    focus_tile: true,
                }),
                ctx,
            );
        }
        let tab = self
            .container_tray
            .as_ref()
            .and_then(|tray| self.container_context(tray.parent, ctx))
            .map_or(ActionTab::Keys, |context| {
                if context.declaration.accepts == ContainerAcceptance::DialStack {
                    ActionTab::Dials
                } else {
                    ActionTab::Keys
                }
            });
        let task = self.open_actions(tab, false, ctx);
        if self.action_tab != ActionTab::Closed {
            ctx.focus_text_input(FocusId(ACTION_SEARCH_FOCUS.to_owned()));
        }
        task
    }

    /// A click or Return on an action row prepares the selected empty slot;
    /// the live edit is committed 350 ms later. A tab of the
    /// other kind or a valid occupied slot does nothing.
    pub(in crate::screens::control_desk) fn place_action(
        &mut self,
        choice: &ActionChoice,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.container_tray.is_some() {
            return self.request_navigation(
                PendingNavigation::Container(ContainerCommand::Insert {
                    // clone: the guarded command owns its catalogue choice until the editor echo.
                    choice: choice.clone(),
                    at: None,
                    focus_tile: false,
                }),
                ctx,
            );
        }
        let Some(controller) = self.tab_controller() else {
            return Task::none();
        };
        if !compatible_slot(controller, selection_kind(self.selection))
            || self.busy
            || self.dialog.is_some()
            || (self.selection_occupied(ctx)
                && self
                    .stored_control_at(self.selection, ctx)
                    .is_none_or(|control| control.parts().invalid.is_none()))
        {
            return Task::none();
        }
        let Some(action) = Self::action_ref(choice, controller, ctx) else {
            self.operation("That action is no longer available or compatible.", ctx);
            return Task::none();
        };
        let Some(target) = Self::write_scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        if !Self::action_opens_container(&action, ctx) {
            self.fold_actions_without_tray();
            // Replace the list with the editor in one update and discard the
            // list's closing paint before pinning the editor.
            self.closing_action_tab = None;
            self.dock_motion.from.panel = 0.0;
            self.dock_motion.to.panel = 0.0;
            ctx.focus_control(canvas_stop_focus(self.selection));
        }
        self.pending_assign = Some(PendingAssign {
            action,
            controller,
            selection: self.selection,
            target,
        });
        self.pin(self.selection, ctx);
        self.operation("Action prepared for this control.", ctx);
        let due = ctx.now() + std::time::Duration::from_millis(ASSIGN_MILLIS);
        ctx.schedule_control(due, ControlTimer::Assign);
        Task::none()
    }

    fn action_opens_container(action: &ActionRefInput, ctx: &mut RootCtx<'_>) -> bool {
        ctx.deck()
            .plugins()
            .catalog
            .as_ref()
            .is_some_and(|catalog| {
                let builtin = catalog.get().builtin.get();
                builtin.plugin == action.plugin
                    && builtin.actions.as_slice().iter().any(|candidate| {
                        candidate.uuid == action.uuid && candidate.children.is_some()
                    })
            })
    }

    /// The 350 ms commit of a placed action (`commitLiveControl`).
    pub(in crate::screens::control_desk) fn commit_assign(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(pending) = self.pending_assign.take() else {
            return Task::none();
        };
        let task = self.set_control(
            pending.action,
            pending.controller,
            pending.selection,
            &pending.target,
            ctx,
        );
        self.pending_placement_enter_editor = self.busy;
        // `submittedForm`: the footer reads "Saving…" until the reply.
        self.submitted = self.busy;
        task
    }

    /// R-LIVE(`control.set`) for `selection` on `target`'s page (read
    /// again, so a deck, profile or page that has gone refuses the write):
    /// the manifest's defaults and starter children.
    pub(in crate::screens::control_desk) fn set_control(
        &mut self,
        action: ActionRefInput,
        controller: Controller,
        selection: Selection,
        target: &Scope,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(scope) = Self::scope_of(ctx, target) else {
            return Task::none();
        };
        let Some(index) = slot_index(selection) else {
            return Task::none();
        };
        if Self::action_opens_container(&action, ctx) {
            self.open_stage_after_save = Some(selection);
        }
        let replacing_invalid = self
            .stored_control_at(selection, ctx)
            .is_some_and(|control| control.parts().invalid.is_some());
        let mut spec = ctx
            .deck()
            .plugins()
            .catalog
            .as_ref()
            .and_then(|catalog| {
                let builtin = catalog.get().builtin.get();
                (builtin.plugin == action.plugin)
                    .then(|| {
                        builtin
                            .actions
                            .as_slice()
                            .iter()
                            .find(|candidate| candidate.uuid == action.uuid)
                    })
                    .flatten()
                    .and_then(|builtin_action| {
                        let role = builtin
                            .categories
                            .as_slice()
                            .iter()
                            .find(|category| category.id == builtin_action.category)?
                            .role;
                        builtin_control_spec(&builtin.plugin, builtin_action, role, controller)
                    })
            })
            .unwrap_or(ControlSpec {
                action,
                controller,
                resources: None,
                settings: None,
                states: None,
                initial_state: None,
                children: None,
                gestures: None,
                dial_bank: Patch::Absent,
                container: Patch::Absent,
            });
        if replacing_invalid && spec.settings.is_none() {
            spec.settings = Some(JsonObject::default());
        }
        let Ok(control) = ControlInput::new(spec) else {
            return Task::none();
        };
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

    /// Pins the editor on `selection`.
    pub(in crate::screens::control_desk) fn pin(
        &mut self,
        selection: Selection,
        ctx: &mut RootCtx<'_>,
    ) {
        if self.carousel.new_page_current() {
            return;
        }
        self.selection_active = true;
        // Selecting an editor below 1400 px returns the actions panel
        // to its rail before the editor is pinned beside the canvas.
        if ctx.window_size().width < 1_400.0 && self.action_tab != ActionTab::Closed {
            self.action_tab = ActionTab::Closed;
            self.clear_action_picker();
            self.release_editor_for_actions = false;
        }
        let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str()) else {
            return;
        };
        let Some(index) = slot_index(selection) else {
            return;
        };
        let stage = self
            .container_tray
            .as_ref()
            .is_some_and(|stage| stage.parent == selection);
        self.pinned = Some(EditorSelection {
            device: scope.device.clone(), // clone: the selection and the slot each own the id.
            profile: scope.profile,
            page: scope.page,
            slot: myxstream_ipc::dto::deck::common::SlotRef {
                device_id: scope.device,
                kind: selection_kind(selection),
                index,
            },
            child: None,
            stage,
            revision: scope.revision,
        });
        // The editor holds its column again: an open actions panel no
        // longer stands in for it, so its Close is a tray door.
        self.release_editor_for_actions = false;
    }

    pub(in crate::screens::control_desk) fn pin_container_child(
        &mut self,
        index: usize,
        ctx: &mut RootCtx<'_>,
    ) {
        let Some(parent) = self.container_tray.as_ref().map(|stage| stage.parent) else {
            return;
        };
        self.pin(parent, ctx);
        if let Some(selection) = &mut self.pinned {
            selection.child = Some(index);
        }
    }

    /// Activates a slot: an assigned slot
    /// opens the editor; an empty one is selected for placement, the pin
    /// released, and its matching actions panel opened. A newly selected slot
    /// keeps canvas focus; reactivation moves focus to search.
    pub(in crate::screens::control_desk) fn activate_slot(
        &mut self,
        selection: Selection,
        enter: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.carousel.new_page_current() {
            return Task::none();
        }
        let now = ctx.now();
        let double_activation = self.last_slot_activation.is_some_and(|(previous, at)| {
            previous == selection
                && now.saturating_duration_since(at)
                    <= Duration::from_millis(DOUBLE_ACTIVATION_MILLIS)
        });
        self.last_slot_activation = Some((selection, now));
        if double_activation && self.open_container_tray(selection, ctx) {
            return self.request_container_faces(ctx);
        }
        let intent = if enter && !matches!(selection, Selection::Infobar) {
            PendingNavigation::EnterSlot(selection)
        } else {
            PendingNavigation::Slot {
                selection,
                menu: None,
            }
        };
        self.request_navigation(intent, ctx)
    }

    pub(in crate::screens::control_desk) fn activate_slot_now(
        &mut self,
        selection: Selection,
        ctx: &mut RootCtx<'_>,
    ) {
        let already_selected = self.selection_active && self.selection == selection;
        if self
            .container_tray
            .as_ref()
            .is_some_and(|tray| tray.parent == selection)
        {
            if let Some(tray) = &mut self.container_tray {
                tray.selected = None;
            }
            self.pin(selection, ctx);
            self.rebuild_container_tray(ctx);
            ctx.focus_control(canvas_stop_focus(selection));
            return;
        }
        if self.container_tray.is_some() {
            if self.container_context(selection, ctx).is_some() {
                if self.replace_container_tray(selection, ctx) {
                    return;
                }
            } else {
                self.close_container_tray(ctx);
            }
        }
        self.select_slot_now(selection, ctx);
        // Focus lands on the activated slot's own stop (a dial's
        // strip zone), so the focused control is the one just activated.
        // An empty Infobar is an empty slot like any other.
        if self.slot_has_control(selection, ctx) {
            self.pin(selection, ctx);
            if self.open_container_tray(selection, ctx) {
                return;
            }
            ctx.focus_control(canvas_stop_focus(selection));
        } else {
            self.pinned = None;
            let tab = match selection {
                Selection::Key(_) => ActionTab::Keys,
                Selection::Dial(_) => ActionTab::Dials,
                Selection::Infobar => ActionTab::Infobar,
            };
            let pointer = !ctx.focus().shows_ring(&canvas_stop_focus(selection));
            self.open_actions_now(tab, pointer, ctx);
            if already_selected {
                ctx.focus_text_input(FocusId(ACTION_SEARCH_FOCUS.to_owned()));
            } else {
                ctx.focus_control(canvas_stop_focus(selection));
            }
        }
    }

    /// Selects a slot for a context request without opening or closing the
    /// editor. An already docked editor follows the selection separately.
    pub(in crate::screens::control_desk) fn select_slot_now(
        &mut self,
        selection: Selection,
        _ctx: &mut RootCtx<'_>,
    ) {
        self.selection = selection;
        self.selection_active = true;
    }

    /// A docked editor follows a selection made by an arrow or the context
    /// menu exactly as it follows a click: an
    /// assigned slot re-pins it; an empty one releases it, and the dock
    /// closes unless the action picker is open. With no docked editor this
    /// does nothing, so the dock never opens here.
    pub(in crate::screens::control_desk) fn follow_docked_editor(
        &mut self,
        selection: Selection,
        ctx: &mut RootCtx<'_>,
    ) {
        let Some(pinned) = &self.pinned else {
            return;
        };
        let same_slot = slot_index(selection).is_some_and(|index| {
            pinned.slot.kind == selection_kind(selection) && pinned.slot.index == index
        });
        if same_slot {
            return;
        }
        if self.slot_has_control(selection, ctx) {
            self.pin(selection, ctx);
        } else {
            self.pinned = None;
        }
    }

    pub(in crate::screens::control_desk) fn selection_occupied(
        &self,
        ctx: &mut RootCtx<'_>,
    ) -> bool {
        self.selection_active && self.slot_has_control(self.selection, ctx)
    }

    pub(in crate::screens::control_desk) fn slot_has_control(
        &self,
        selection: Selection,
        ctx: &mut RootCtx<'_>,
    ) -> bool {
        self.control_at(selection, ctx).is_some()
    }

    pub(in crate::screens::control_desk) fn stored_control_at(
        &self,
        selection: Selection,
        ctx: &mut RootCtx<'_>,
    ) -> Option<Control> {
        let scope = Self::scope(ctx, self.carousel.state().settled.as_str())?;
        let link = ctx.deck();
        let view = link.model().authoring.get(&scope.device)?;
        let profile = view.profile(&scope.profile)?;
        let page = profile
            .parts()
            .layout
            .parts()
            .pages
            .as_slice()
            .iter()
            .find(|page| page.id == scope.page)?;
        page_control(page, selection).cloned()
    }

    pub(in crate::screens::control_desk) fn container_context(
        &self,
        selection: Selection,
        ctx: &mut RootCtx<'_>,
    ) -> Option<ContainerContext> {
        let control = self.stored_control_at(selection, ctx)?;
        let catalog = ctx.deck().plugins().catalog.as_ref()?;
        container_context_of(&control, catalog)
    }

    pub(in crate::screens::control_desk) fn open_container_tray(
        &mut self,
        selection: Selection,
        ctx: &mut RootCtx<'_>,
    ) -> bool {
        let Some(snapshot) = self.stored_control_at(selection, ctx) else {
            return false;
        };
        let Some(container) = self.container_context(selection, ctx) else {
            return false;
        };
        let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str()) else {
            return false;
        };
        let keyboard_open = ctx.focus().shows_ring(&canvas_stop_focus(selection));
        self.selection = selection;
        self.selection_active = true;
        let list = container
            .declaration
            .lists
            .as_ref()
            .and_then(|selector| selector.options.first())
            .and_then(|option| option.value.as_i64());
        // Named slots are choices, not an implicit selection. Trigger and
        // Key Logic open with the parent container selected.
        let slot = None;
        let layout = if container.declaration.slots.is_some() {
            ContainerTrayLayout::Slots
        } else if container.declaration.lists.is_some() {
            ContainerTrayLayout::Lists
        } else {
            ContainerTrayLayout::Grid
        };
        self.container_tray = Some(ContainerTray {
            parent: selection,
            page: scope.page,
            selected: None,
            pending_selected: None,
            list,
            slot,
            visible_children: Vec::new(),
            layout,
            captured_width: None,
        });
        self.closing_container_tray = None;
        self.container_control_snapshot = Some(Box::new(snapshot));
        self.animate_container_tray(true, ctx);
        self.container_tray_scroll_x = 0.0;
        self.container_switch_scroll_x.clear();
        self.container_caption_hover = None;
        self.container_caption_attention = None;
        self.container_add_hover = None;
        self.container_face_signature = None;
        // Pinned after the tray exists, so the editor follows its selection.
        self.pin(selection, ctx);
        let tab = match container.declaration.controller {
            Controller::Encoder => ActionTab::Dials,
            Controller::Neo => ActionTab::Infobar,
            Controller::Keypad => ActionTab::Keys,
        };
        if ctx.window_size().width >= 1_400.0 {
            self.open_actions_now(tab, true, ctx);
        } else {
            self.action_tab = ActionTab::Closed;
            self.clear_action_picker();
        }
        self.rebuild_container_tray(ctx);
        if ContainerKind::of(&container.declaration).missing_runs_nothing()
            && let Some(missing) = self.container_tiles.iter().find(|tile| tile.missing)
        {
            let body = format!(
                "Action {} ({}) is missing. Install the {} plugin, or remove the action.",
                self.container_tile_position(missing.stored_index),
                missing.missing_plugin,
                missing.missing_plugin
            );
            self.tray_refusal(
                format!("{} runs nothing · {body}", selection.slot_name()),
                ctx,
            );
        }
        if keyboard_open {
            ctx.focus_control(FocusId("editor.tabs".to_owned()));
        } else {
            ctx.focus_control(canvas_stop_focus(selection));
        }
        true
    }

    pub(in crate::screens::control_desk) fn request_container_faces(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(stage) = self.container_tray.as_ref() else {
            return Task::none();
        };
        let (Some(scope), Some(handle), Some(index), Some(control)) = (
            Self::scope(ctx, self.carousel.state().settled.as_str()),
            ctx.deck().handle().cloned(),
            slot_index(stage.parent),
            self.stored_control_at(stage.parent, ctx),
        ) else {
            return Task::none();
        };
        // Clone the small presentation mirror before borrowing deck state:
        // RootCtx exposes the two links independently and neither borrow is
        // retained across the other.
        let channels = ctx.audio().model().channels.clone(); // clone: retain past the model borrow.
        let mixes = ctx.audio().model().mixes.clone(); // clone: retain past the model borrow.
        let audio_signature = ctx
            .deck()
            .plugins()
            .catalog
            .as_ref()
            .map(myxstream_ipc::dto::plugin::catalog::ActionCatalog::get)
            .map(|catalog| {
                let builtin = catalog.builtin.get();
                container_children(&control)
                    .into_iter()
                    .filter_map(|child| {
                        let parts = child.parts();
                        if parts.action.plugin != builtin.plugin {
                            return None;
                        }
                        let action = builtin
                            .actions
                            .as_slice()
                            .iter()
                            .find(|action| action.uuid == parts.action.uuid)?;
                        let settings = parts
                            .settings
                            .to_serde_value()
                            .as_object()
                            .cloned()
                            .unwrap_or_default();
                        audio_face_signature(action, parts.controller, &settings, &channels, &mixes)
                    })
                    .collect::<Vec<_>>()
                    .join("|")
            })
            .unwrap_or_default();
        let signature = format!(
            "{}:{}:{}:{}:{:?}:{audio_signature}",
            scope.device.as_str(),
            scope.profile.as_str(),
            scope.page.as_str(),
            scope.revision.get(),
            control.parts()
        );
        if self.container_face_signature.as_deref() == Some(signature.as_str()) {
            return Task::none();
        }
        self.container_face_signature = Some(signature);
        self.container_face_generation = self.container_face_generation.wrapping_add(1);
        let generation = self.container_face_generation;
        let face_keys = self
            .container_tiles
            .iter()
            .map(|tile| tile.face_key.clone()) // clone: the asynchronous reply owns the requested tile identities.
            .collect::<Vec<_>>();
        let Ok(params) = PreviewContainedParams::new(PreviewContainedParamsParts {
            device_id: scope.device,
            profile_id: scope.profile,
            page_id: scope.page,
            kind: selection_kind(stage.parent),
            index,
            source: Some(View::Committed),
        }) else {
            return Task::none();
        };
        Task::perform(preview_container_faces(handle, params), move |result| {
            Message::ContainerFaces(generation, face_keys, result)
        })
    }

    /// Closes the tray at once through a door out: the selection,
    /// editor and focus return now, so a caller that selects something next
    /// keeps it, and the actions panel returns to its rail, as it does
    /// whenever no tray is open. Only the drawing
    /// stays while the close motion runs.
    pub(in crate::screens::control_desk) fn close_container_tray(&mut self, ctx: &mut RootCtx<'_>) {
        if self.end_container_tray(ctx) {
            self.fold_actions_without_tray();
        }
    }

    /// One container's tray replaces another's: the open tray closes and
    /// `selection`'s opens, and the actions panel stays as it stands. When `selection`'s tray cannot open, no tray is
    /// left, so the panel returns to its rail.
    pub(in crate::screens::control_desk) fn replace_container_tray(
        &mut self,
        selection: Selection,
        ctx: &mut RootCtx<'_>,
    ) -> bool {
        self.end_container_tray(ctx);
        let opened = self.open_container_tray(selection, ctx);
        if !opened {
            self.fold_actions_without_tray();
        }
        opened
    }

    /// The actions panel returns to its rail once no tray is open. The next
    /// opening rebuilds its list for what is then selected.
    pub(in crate::screens::control_desk) fn fold_actions_without_tray(&mut self) {
        self.action_tab = ActionTab::Closed;
        self.clear_action_picker();
    }

    /// Ends the open tray, leaving the actions panel as it is; every caller
    /// either folds the panel or opens another tray. Returns whether a tray
    /// was open.
    pub(in crate::screens::control_desk) fn end_container_tray(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> bool {
        if self.container_tray.is_none() {
            return false;
        }
        // Capture the tile viewport before the band starts following the
        // closing editor. The viewport retains its scroll position and clips.
        let tray_width = self.tray_band_width(ctx.window_size(), ctx.layout(), ctx.skin());
        // Before anything changes: the motion records the tray-open place.
        self.animate_container_tray(false, ctx);
        self.closing_container_control = self.container_control_snapshot.take().or_else(|| {
            self.container_tray
                .as_ref()
                .and_then(|stage| self.stored_control_at(stage.parent, ctx))
                .map(Box::new)
        });
        let Some(mut stage) = self.container_tray.take() else {
            return false;
        };
        self.selection = stage.parent;
        self.release_editor_for_actions = false;
        self.last_slot_activation = None;
        self.selection_active = false;
        // The sidebars follow at the end of this route (`sync_sidebars`):
        // the tray's panel and editor stay drawn and slide out with the
        // deck's glide home.
        self.clear_tray_status();
        self.pinned = None;
        ctx.focus_control(canvas_stop_focus(stage.parent));
        if self.container_motion.animating {
            stage.captured_width = Some(tray_width);
            self.closing_container_tray = Some(stage);
        } else {
            self.finish_close_container_tray();
        }
        true
    }

    /// The tray's Close and the editor's Close: the tray
    /// closes, and the status bar reads `Closed <container> · <control> ·
    /// <n> actions · click the key to open it again` through the usual
    /// 4.5 s notice.
    pub(in crate::screens::control_desk) fn close_container_tray_with_line(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) {
        let line = self
            .container_tray
            .as_ref()
            .map(|tray| tray.parent)
            .and_then(|parent| {
                let name = self.container_context(parent, ctx)?.name;
                let count = self
                    .stored_control_at(parent, ctx)
                    .map_or(0, |control| container_children(&control).len());
                Some(format!(
                    "Closed {name} · {} · {} · click the key to open it again",
                    parent.slot_name(),
                    action_count_words(count)
                ))
            });
        self.close_container_tray(ctx);
        if let Some(line) = line {
            self.footer_notice(line, Duration::from_millis(NOTICE_MILLIS), ctx);
        }
    }

    /// The close animation has ended: the closing tray's drawing goes.
    pub(in crate::screens::control_desk) fn finish_close_container_tray(&mut self) {
        self.closing_container_tray = None;
        self.closing_container_control = None;
        self.container_control_snapshot = None;
        if self.container_tray.is_some() {
            return;
        }
        self.container_faces.clear();
        self.container_faces_revision = Revision::ZERO;
        self.container_tiles.clear();
        self.container_tray_scroll_x = 0.0;
        self.container_switch_scroll_x.clear();
        self.container_face_signature = None;
        self.container_face_generation = self.container_face_generation.wrapping_add(1);
    }

    /// The focus stop of stored action `index` in the open tray: its slot
    /// in a Trigger or Key Logic, whose tray draws one stop per slot, else
    /// its tile.
    pub(in crate::screens::control_desk) fn container_child_focus(
        &self,
        index: usize,
        ctx: &mut RootCtx<'_>,
    ) -> FocusId {
        let slot = self
            .container_tray
            .as_ref()
            .filter(|tray| tray.layout == ContainerTrayLayout::Slots)
            .and_then(|tray| self.stored_control_at(tray.parent, ctx))
            .and_then(|control| {
                container_children(&control)
                    .get(index)
                    .and_then(|child| child_slot(child))
                    .map(str::to_owned)
            });
        slot.map_or_else(
            || container_row_focus(index),
            |slot| FocusId(format!("containerTraySlot-{slot}")),
        )
    }

    /// The tray the view draws: the open one, else the one still closing.
    pub(in crate::screens::control_desk) fn drawn_container_tray(&self) -> Option<&ContainerTray> {
        self.container_tray
            .as_ref()
            .or(self.closing_container_tray.as_ref())
    }

    pub(in crate::screens::control_desk) fn selected_control(
        &self,
        ctx: &mut RootCtx<'_>,
    ) -> Option<(Id, Controller)> {
        self.selection_active
            .then(|| self.control_at(self.selection, ctx))?
    }

    /// The control on `selection`'s slot of the settled page.
    pub(in crate::screens::control_desk) fn control_at(
        &self,
        selection: Selection,
        ctx: &mut RootCtx<'_>,
    ) -> Option<(Id, Controller)> {
        let scope = Self::scope(ctx, self.carousel.state().settled.as_str())?;
        let link = ctx.deck();
        let view = link.model().authoring.get(&scope.device)?;
        let profile = view.profile(&scope.profile)?;
        let parts = profile.parts();
        let layout = &parts.layout;
        let page = layout
            .parts()
            .pages
            .as_slice()
            .iter()
            .find(|page| page.id == scope.page)?;
        let control = page_control(page, selection)?;
        let parts = control.parts();
        Some((
            parts.id.clone(), // clone: the clipboard or RPC owns the control identity.
            parts.controller,
        ))
    }

    /// The action name of a page control, as the page's keyboard
    /// confirmations name it (`Moved Mute to Key 3`).
    pub(in crate::screens::control_desk) fn page_control_name(
        control: &Control,
        ctx: &mut RootCtx<'_>,
    ) -> String {
        let plugins = ctx.deck().plugins();
        stage_child_metadata(control, plugins.catalog.as_ref(), &plugins.packages)
            .map_or_else(|| control_title(control).to_owned(), |metadata| metadata.0)
    }

    /// The slot of the same kind next to `from` in one direction, or `None`
    /// off the edge (Shift+arrows).
    pub(in crate::screens::control_desk) fn neighbour_slot(
        from: Selection,
        horizontal: i32,
        vertical: i32,
        columns: usize,
        rows: usize,
        dials: usize,
    ) -> Option<Selection> {
        let step = |value: usize, by: i32, limit: usize| {
            let next = i64::try_from(value).ok()? + i64::from(by);
            usize::try_from(next).ok().filter(|next| *next < limit)
        };
        match from {
            Selection::Key(index) if columns > 0 => {
                let column = step(index % columns, horizontal, columns)?;
                let row = step(index / columns, vertical, rows)?;
                Some(Selection::Key(row * columns + column))
            }
            Selection::Dial(index) if vertical == 0 => {
                step(index, horizontal, dials).map(Selection::Dial)
            }
            Selection::Key(_) | Selection::Dial(_) | Selection::Infobar => None,
        }
    }

    /// A deck key's write was accepted: the cut
    /// control goes on the clipboard, and the selection follows through the
    /// usual doors. An open tray follows its container when that is what
    /// moved; any other change of selection closes it through its door.
    /// The docked editor then follows the selection as an arrow's does.
    pub(in crate::screens::control_desk) fn follow_deck_key(
        &mut self,
        follow: DeckKeyFollow,
        ctx: &mut RootCtx<'_>,
    ) {
        if let Some((control, source, name)) = self.pending_cut.take() {
            self.put_on_clipboard(&control, source, &name);
        }
        let docked = self.pinned.is_some();
        match self.container_tray.as_ref().map(|tray| tray.parent) {
            Some(parent) if follow.moves && parent == follow.source => {
                if let Some(tray) = &mut self.container_tray {
                    tray.parent = follow.target;
                    tray.selected = None;
                }
                self.select_slot_now(follow.target, ctx);
                self.pin(follow.target, ctx);
                self.rebuild_container_tray(ctx);
                ctx.focus_control(canvas_stop_focus(follow.target));
                return;
            }
            Some(_) => self.close_container_tray(ctx),
            None => {}
        }
        self.select_slot_now(follow.target, ctx);
        if docked && self.pinned.is_none() && self.slot_has_control(follow.target, ctx) {
            self.pin(follow.target, ctx);
        } else {
            self.follow_docked_editor(follow.target, ctx);
        }
        ctx.focus_control(canvas_stop_focus(follow.target));
    }
}
