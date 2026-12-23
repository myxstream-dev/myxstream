//! State rail, action, gesture and footer views.

use super::{
    BuiltinAction, ButtonVariant, Column, ContainerAcceptance, ContainerSlot, ControlSpec,
    Controller, DeckLinkState, Element, Elide, FieldTab, FocusId, GESTURE_LIST_WIDTH, Int,
    KEY_SHEET_WIDTH, Length, MenuKind, Message, OmButton, OmPanelCard, OmScrollView,
    OmSectionLabel, OmSelect, OmText, Patch, SaveState, Space, State, StateRow, StoredGesture, Tab,
    TextRole, ViewCtx, Wrap, XGestureList, XKeyStateRail, action_labels, action_ref_labels,
    action_zone, builtin_action, builtin_for_action, cell, column_gutter, container, content_row,
    dial_action_head, dial_gesture_rows, editor_layout, focus, gesture_action, inspector,
    label_gap, milliseconds_as_seconds, nested_settings, plugin_action, plugin_action_for_ref,
    route_children, row, schema_form,
};

impl State {
    pub(super) fn state_rail<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        dense: bool,
        panel: bool,
    ) -> Element<'a, Message> {
        let Some(projection) = &self.rail_projection else {
            return Space::new().into();
        };
        let rows = projection.borrow_dependent();
        let list_id = focus("states");
        let title = self
            .selected_state()
            .and_then(|state| state.title.as_ref())
            .map_or("", |title| title.as_str());
        let key_aspect = self
            .selection
            .as_ref()
            .and_then(|selection| ctx.deck.model().device(&selection.device))
            .and_then(|device| {
                myxstream_core::deck_geometry::DeckModel::from_descriptor_id(
                    device.parts().descriptor_id.as_str(),
                )
            })
            .map_or(1.0, |model| {
                let size = myxstream_core::deck_geometry::geometry(model).key_size;
                f32::from(size.width) / f32::from(size.height.max(1))
            });
        let rows: &'a [StateRow<'a>] = if self.rail_visible() { &rows.0 } else { &[] };
        // Thumbnails need the stacked panel rail's width; the narrow side
        // rails keep their names whole.
        XKeyStateRail::new(rows, ctx.skin)
            .appearance_tab(self.tab == Tab::Appearance)
            .thumbnails(panel && self.tab == Tab::Appearance)
            .dialog(dense)
            .stacked(panel)
            .band(dense && !panel)
            .preview(None, title, self.preview_error)
            .show_preview(!panel)
            .key_aspect(key_aspect)
            .pixel_exact_at(ctx.scale_factor)
            // clone: focus styling borrows the id after the widget takes its own copy.
            .list_focus(list_id.clone(), ctx.focus.is_focused(&list_id))
            .ring_visible(ctx.focus.shows_ring(&list_id))
            .into_element()
            .map(Message::StateRail)
    }

    /// A key's Action tab: the
    /// preview over the inert rail, then the Press action's form with its
    /// declared gesture choices as selects and its notes. A stored gesture
    /// action brings the Gestures block back, a card per gesture
    /// with its own settings and Remove.
    #[expect(
        clippy::too_many_lines,
        reason = "the gesture editor follows the specified declaration order"
    )]
    pub(super) fn action<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        dense: bool,
        panel: bool,
        compact_form: bool,
    ) -> Element<'a, Message> {
        let Some(draft) = &self.draft else {
            return Space::new().into();
        };
        if draft.controller == Controller::Encoder {
            return self.dial_action(ctx, dense, panel, compact_form);
        }
        let (name, provider, _) = action_labels(
            draft,
            ctx.deck.plugins().catalog.as_ref(),
            &ctx.deck.plugins().packages,
            ctx.deck.plugins().loaded,
        );
        let manifest = builtin_action(draft, ctx.deck.plugins().catalog.as_ref());
        let block = self.gestures_block();
        let gesture = if block { self.selected_gesture } else { 0 };
        let gesture_cards: Element<'a, Message> = match &self.gesture_list {
            Some(projection) if block => {
                let mut cards = Column::new().spacing(ctx.skin.metrics().space(8.0));
                let rows = projection.borrow_dependent();
                for (index, (row, view_model)) in rows
                    .0
                    .iter()
                    .zip(&projection.borrow_owner().rows)
                    .enumerate()
                {
                    let detail = if row.meta.is_empty() {
                        row.action_name.to_owned()
                    } else {
                        format!("{} · {}", row.action_name, row.meta)
                    };
                    let id = FocusId(format!("editor.gesture.{}", row.slot));
                    cards = cards.push(
                        OmPanelCard::new(row.label, detail, ctx.skin)
                            .selected(view_model.gesture == self.selected_gesture)
                            .enabled_action(row.selectable)
                            .accessible_name(row.label)
                            .object_name(format!("keyGestureRows_{}", row.slot))
                            .focus(id.clone(), ctx.focus.is_focused(&id)) // clone: the card owns its focus id.
                            .ring_visible(ctx.focus.shows_ring(&id))
                            .on_press(Message::GestureChosen(index)),
                    );
                }
                cards.into()
            }
            _ => Space::new().into(),
        };
        let legacy_gesture_list: Element<'a, Message> = match &self.gesture_list {
            Some(projection) if block => {
                let rows = projection.borrow_dependent();
                let list_id = focus("gestures");
                let selected = projection
                    .borrow_owner()
                    .rows
                    .iter()
                    .position(|row| row.gesture == self.selected_gesture)
                    .unwrap_or(0);
                XGestureList::new(&rows.0, selected, ctx.skin)
                    .note(
                        if matches!(
                            draft
                                .gestures
                                .as_ref()
                                .and_then(|rows| rows.double_press.as_ref()),
                            Some(StoredGesture::Action(_))
                        ) {
                            self.double_press_note.as_str()
                        } else {
                            ""
                        },
                    )
                    .dialog(false)
                    // clone: focus styling borrows the id after the widget takes its copy.
                    .focus(list_id.clone(), ctx.focus.is_focused(&list_id))
                    .ring_visible(ctx.focus.shows_ring(&list_id))
                    .into_element()
                    .map(Message::GestureList)
            }
            _ => Space::new().into(),
        };
        let line_gap = ctx.skin.metrics().space(4.0);
        let mut body = Column::new().spacing(editor_layout(ctx.skin).editor_section_gap);
        if block {
            // The editor column's header (`gestureEditorModel`),
            // naming the selected card.
            let row_name = self
                .gesture_list
                .as_ref()
                .and_then(|rows| {
                    rows.borrow_owner()
                        .rows
                        .iter()
                        .find(|row| row.gesture == gesture)
                })
                .map_or("", |row| row.action_name.as_str());
            let (heading, column_name, column_provider) = match gesture {
                0 => (
                    "PRESS",
                    name.to_owned(),
                    if provider == "built-in" {
                        "myXstream · built-in".to_owned()
                    } else {
                        provider.to_owned()
                    },
                ),
                slot => (
                    if slot == 1 { "DOUBLE PRESS" } else { "HOLD" },
                    row_name.to_owned(),
                    format!("{name}, this key"),
                ),
            };
            let identity = Column::new()
                .spacing(line_gap)
                .push(OmSectionLabel::new(heading, ctx.skin).object_name("keyGestureEditorLabel"))
                .push(
                    OmText::new(column_name, ctx.skin)
                        .role(TextRole::Heading)
                        .object_name("keyGestureEditorName"),
                )
                .push(
                    OmText::new(column_provider, ctx.skin)
                        .role(TextRole::BodySmall)
                        .object_name("keyGestureEditorProvider"),
                );
            body = body.push(identity);
        }
        let note = |text: &str, object: &'static str| {
            OmText::new(
                text.replace("{target}", self.target_name().unwrap_or("the target")),
                ctx.skin,
            )
            .object_name(object)
            .wrap(Wrap::Word)
            .width(Length::Fill)
        };
        if gesture == 0 {
            let form = self.tab_fields(draft, ctx, dense, FieldTab::Action);
            let selects: Vec<_> = [1, 2]
                .into_iter()
                .filter_map(|slot| self.gesture_select(slot, ctx, dense, panel))
                .collect();
            if form.is_none()
                && selects.is_empty()
                && !plugin_action(draft, ctx.deck.plugins().catalog.as_ref())
                    .is_some_and(|action| action.property_inspector)
            {
                body = body.push(action_zone(
                    "keyActionEmptyZone",
                    "keyActionEmptyHeader",
                    "keyActionEmptyContent",
                    name.to_owned(),
                    OmText::new("This action has no settings.", ctx.skin),
                    ctx.skin,
                ));
            }
            if let Some(form) = form {
                body = body.push(form);
            }
            let has_selects = !selects.is_empty();
            let mut gesture_content = Column::new().spacing(line_gap).width(Length::Fill);
            for select in selects {
                gesture_content = gesture_content.push(select);
            }
            let mut has_gesture_content = has_selects;
            if self.stored_choice(1).is_some() {
                gesture_content =
                    gesture_content.push(note(&self.double_press_note, "keyGestureDoubleNote"));
                has_gesture_content = true;
            }
            if self.stored_choice(2).is_some()
                && let Some(text) = manifest
                    .and_then(|action| action.presentation.as_ref())
                    .and_then(|presentation| presentation.hold_note.as_ref())
            {
                gesture_content = gesture_content.push(note(text.as_str(), "keyGestureHoldNote"));
                has_gesture_content = true;
            }
            if let Some(text) = manifest
                .and_then(|action| action.presentation.as_ref())
                .and_then(|presentation| presentation.press_note.as_ref())
            {
                // `gestureEditorNote`: "the target" without one (`DA:1188-1195`).
                gesture_content = gesture_content.push(note(text.as_str(), "keyGesturePressNote"));
                has_gesture_content = true;
            }
            if has_gesture_content {
                body = body.push(action_zone(
                    "keyGestureZone",
                    "keyGestureZoneHeader",
                    "keyGestureZoneContent",
                    "Gestures".to_owned(),
                    gesture_content,
                    ctx.skin,
                ));
            }
        } else {
            if let Some(child) = gesture_action(self.draft.as_ref(), gesture)
                && let Some(schema) =
                    builtin_for_action(&child.action, ctx.deck.plugins().catalog.as_ref())
                        .map(|action| action.settings.schema())
                        .filter(|schema| !schema.fields().is_empty())
            {
                body = body
                    .push(
                        OmSectionLabel::new("Action settings", ctx.skin)
                            .object_name("keyGestureLegacyFields"),
                    )
                    .push(
                        schema_form::child_view(
                            schema,
                            &self.gesture_canonical,
                            child.controller,
                            &self.sources,
                            &self.gesture_fields,
                            ctx.skin,
                            ctx.focus.focused(),
                            ctx.focus.ring().show(true),
                            self.form_enabled(),
                            KEY_SHEET_WIDTH,
                        )
                        .map(Message::GestureField),
                    );
            }
            body = body.push(
                OmButton::new("Remove", ctx.skin)
                    .app(true)
                    .variant(ButtonVariant::Danger)
                    .object_name("keyGestureRemove")
                    .focus(
                        focus("gesture.remove"),
                        ctx.focus.is_focused(&focus("gesture.remove")),
                    )
                    .ring_visible(ctx.focus.shows_ring(&focus("gesture.remove")))
                    .on_press(Message::RemoveGesture(gesture)),
            );
            if gesture == 1 {
                body = body.push(note(&self.double_press_note, "keyGestureDoubleNote"));
            }
        }
        if let Some(children) = Self::container_contains_section(draft, manifest, ctx) {
            body = body.push(children);
        } else if let Some(section) = self.plugin_section(draft, ctx) {
            body = body.push(action_zone(
                "keyPluginZone",
                "keyPluginZoneHeader",
                "keyPluginZoneContent",
                "Plugin action".to_owned(),
                section,
                ctx.skin,
            ));
        }
        // The rail stays on the Action tab, inert, with its "when" lines;
        // the editor column scrolls.
        let mut settings = Column::new().spacing(ctx.skin.metrics().space(16.0));
        if block && panel {
            settings = settings
                .push(OmSectionLabel::new("GESTURES", ctx.skin))
                .push(gesture_cards);
        }
        let editor_column = OmScrollView::new(
            container(settings.push(body.width(Length::Fill)).width(Length::Fill)),
            ctx.skin,
        )
        .overlay_bar(editor_layout(ctx.skin).editor_scrollbar_width)
        .width(Length::Fill)
        .height(Length::Fill)
        .focus_reveal_id("keyEditorColumn");
        if panel {
            if self.rail_visible() {
                iced::widget::column![
                    container(self.state_rail(ctx, dense, true))
                        .padding(
                            iced::Padding::default()
                                .right(editor_layout(ctx.skin).editor_panel_padding)
                                .left(editor_layout(ctx.skin).editor_panel_padding),
                        )
                        .width(Length::Fill),
                    editor_column
                ]
                .spacing(ctx.skin.metrics().space(16.0))
                .width(Length::Fill)
                .into()
            } else {
                editor_column.into()
            }
        } else {
            let mut children = vec![self.state_rail(ctx, dense, false)];
            if block {
                children.push(
                    container(legacy_gesture_list)
                        .width(Length::Fixed(GESTURE_LIST_WIDTH))
                        .into(),
                );
            }
            children.push(editor_column.into());
            content_row(children, ctx.skin.metrics().space(8.0))
        }
    }

    /// A declared gesture choice slot as a select: its label, then
    /// `Nothing` and the choices; `None` when the Press action declares no
    /// choice for the slot, or the slot holds a stored gesture action, whose
    /// card and Remove manage it.
    pub(super) fn gesture_select<'a>(
        &'a self,
        slot: usize,
        ctx: &ViewCtx<'a>,
        _dense: bool,
        panel: bool,
    ) -> Option<Element<'a, Message>> {
        let catalog = ctx.deck.plugins().catalog.as_ref();
        let options = self.gesture_options(slot, catalog);
        if options.is_empty() || self.card_managed(slot, catalog) {
            return None;
        }
        let (kind, label, object) = if slot == 1 {
            (
                MenuKind::GestureDouble,
                "Double press",
                "keyGestureSelect_double",
            )
        } else {
            (MenuKind::GestureHold, "Hold", "keyGestureSelect_hold")
        };
        let id = focus(kind.opener());
        let select = OmSelect::new(
            options,
            self.stored_choice(slot).unwrap_or_default().to_owned(),
            ctx.skin,
        )
        .open(self.menu.as_ref().is_some_and(|menu| menu.kind == kind))
        .app(true)
        .accessible_name(label)
        .object_name(object)
        // clone: focus styling borrows the id after the widget takes its own copy.
        .focus(id.clone(), ctx.focus.is_focused(&id))
        .ring_visible(ctx.focus.shows_ring(&id))
        .width(Length::Fill)
        .on_open(move |bounds| Message::OpenMenu(kind, Some(bounds)))
        .on_focus(Message::Focus(id));
        Some(cell(
            &format!("{object}Cell"),
            iced::widget::column![OmSectionLabel::new(label, ctx.skin), select]
                .spacing(label_gap(ctx.skin, panel)),
        ))
    }

    /// The single entry for a plugin action's settings page.
    pub(super) fn plugin_section<'a>(
        &'a self,
        draft: &ControlSpec,
        ctx: &ViewCtx<'a>,
    ) -> Option<Element<'a, Message>> {
        plugin_action(draft, ctx.deck.plugins().catalog.as_ref())?;
        if let Some(area) = inspector::live_configuration(ctx, Message::LiveConfiguration) {
            return Some(area);
        }
        let id = focus("configure-plugin");
        Some(
            OmButton::new("Configure action…", ctx.skin)
                .app(true)
                .object_name("inspectorAction_propertyInspector")
                .enabled_action(self.live_eligible(ctx.deck))
                // clone: the widget owns its focus id while styling borrows it.
                .focus(id.clone(), ctx.focus.is_focused(&id))
                .ring_visible(ctx.focus.shows_ring(&id))
                .on_press(Message::ConfigurePlugin)
                .into(),
        )
    }

    /// `canConfigureLive`: deckd connected and the plugin action has a
    /// Property Inspector the helper can host.
    pub(in crate::screens::control_editor) fn live_eligible(&self, deck: &DeckLinkState) -> bool {
        deck.model().is_connected()
            && self.draft.as_ref().is_some_and(|draft| {
                self.selection
                    .as_ref()
                    .and_then(|selection| selection.child)
                    .and_then(|child| route_children(draft).get(child))
                    .and_then(|child| {
                        plugin_action_for_ref(&child.action, deck.plugins().catalog.as_ref())
                    })
                    .or_else(|| plugin_action(draft, deck.plugins().catalog.as_ref()))
                    .is_some_and(|action| action.property_inspector)
            })
    }

    /// Whether a dial's Action tab shows something besides its schema form:
    /// declared gesture lines, children or a plugin section.
    pub(super) fn dial_frame_declared(draft: &ControlSpec, ctx: &ViewCtx<'_>, panel: bool) -> bool {
        let catalog = ctx.deck.plugins().catalog.as_ref();
        let manifest = builtin_action(draft, catalog);
        manifest
            .and_then(|action| action.encoder.as_ref())
            .is_some_and(|encoder| !dial_gesture_rows(&encoder.triggers, ctx, panel).is_empty())
            || manifest.is_some_and(|action| action.children.is_some())
            || plugin_action(draft, catalog).is_some()
    }

    /// The gestures by which a dial container chooses or runs its actions.
    #[expect(
        clippy::too_many_lines,
        reason = "one container gesture zone keeps its fixed and assigned-slot rows aligned"
    )]
    pub(super) fn dial_container_gestures<'a>(
        draft: &'a ControlSpec,
        manifest: Option<&'a BuiltinAction>,
        ctx: &ViewCtx<'a>,
        panel: bool,
    ) -> Option<Element<'a, Message>> {
        let children = manifest
            .and_then(|action| action.children.as_ref())
            .map(myxstream_ipc::dto::plugin::catalog::ChildrenSpec::children)?;
        let fixed_rows: &[(&str, &str)] = match children.accepts {
            ContainerAcceptance::DialStack => &[
                ("Push", "Shows the next dial in the stack"),
                ("Turn or touch", "Controls the dial that is showing"),
            ],
            ContainerAcceptance::ActionWheel => &[
                ("Turn", "Picks an action"),
                ("Press or touch", "Runs the picked action"),
            ],
            ContainerAcceptance::ActionTrigger => &[],
            ContainerAcceptance::MultiAction | ContainerAcceptance::KeyLogic => return None,
        };
        let trigger_rows = [
            ("Turn left", ContainerSlot::RotateCcw),
            ("Press or touch", ContainerSlot::Press),
            ("Turn right", ContainerSlot::RotateCw),
        ];
        let label_width = fixed_rows
            .iter()
            .map(|(gesture, _)| OmSectionLabel::line_width(gesture, ctx.skin))
            .chain(
                (children.accepts == ContainerAcceptance::ActionTrigger)
                    .then_some(trigger_rows)
                    .into_iter()
                    .flatten()
                    .map(|(gesture, _)| OmSectionLabel::line_width(gesture, ctx.skin)),
            )
            .fold(0.0_f32, f32::max);
        let gutter = column_gutter(ctx.skin, panel);
        let mut content = Column::new().spacing(ctx.skin.metrics().space(4.0));
        for (index, (gesture, effect)) in fixed_rows.iter().enumerate() {
            content = content.push(
                row![
                    OmSectionLabel::new(*gesture, ctx.skin)
                        .width(Length::Fixed(label_width))
                        .object_name(format!("dialContainerGestureLabel_{index}")),
                    OmText::new(*effect, ctx.skin)
                        .wrap(Wrap::Word)
                        .width(Length::Fill)
                        .object_name(format!("dialContainerGestureText_{index}")),
                ]
                .spacing(gutter),
            );
        }
        if children.accepts == ContainerAcceptance::ActionTrigger {
            for (index, (gesture, slot)) in trigger_rows.into_iter().enumerate() {
                let effect = route_children(draft)
                    .iter()
                    .find(|child| match &child.container {
                        Patch::Set(container) => container.slot() == Some(slot),
                        Patch::Absent | Patch::Clear => false,
                    })
                    .map_or_else(
                        || "Empty".to_owned(),
                        |child| {
                            child
                                .states
                                .as_ref()
                                .and_then(|states| states.as_slice().first())
                                .and_then(|state| state.title.as_ref())
                                .filter(|title| !title.as_str().is_empty())
                                .map_or_else(
                                    || {
                                        action_ref_labels(
                                            &child.action,
                                            ctx.deck.plugins().catalog.as_ref(),
                                            &ctx.deck.plugins().packages,
                                            ctx.deck.plugins().loaded,
                                        )
                                        .0
                                        .to_owned()
                                    },
                                    |title| title.as_str().to_owned(),
                                )
                        },
                    );
                content = content.push(
                    row![
                        OmSectionLabel::new(gesture, ctx.skin)
                            .width(Length::Fixed(label_width))
                            .object_name(format!("dialContainerGestureLabel_{index}")),
                        OmText::new(effect, ctx.skin)
                            .wrap(Wrap::Word)
                            .width(Length::Fill)
                            .object_name(format!("dialContainerGestureText_{index}")),
                    ]
                    .spacing(gutter),
                );
            }
            content = content.push(
                OmText::new("Turn, press or touch to run the assigned action.", ctx.skin)
                    .role(TextRole::Caption),
            );
        }
        Some(action_zone(
            "dialContainerGesturesZone",
            "dialContainerGesturesHeader",
            "dialContainerGesturesContent",
            "Gestures".to_owned(),
            content,
            ctx.skin,
        ))
    }

    /// A container's Action tab points to the tray instead of repeating its
    /// actions or opening a second authoring surface.
    pub(super) fn container_contains_section<'a>(
        draft: &'a ControlSpec,
        manifest: Option<&'a BuiltinAction>,
        ctx: &ViewCtx<'a>,
    ) -> Option<Element<'a, Message>> {
        let declaration = manifest
            .and_then(|action| action.children.as_ref())
            .map(myxstream_ipc::dto::plugin::catalog::ChildrenSpec::children)?;
        let actions = route_children(draft);
        let count = actions.len();
        let maximum = declaration.max;
        let container_name = action_labels(
            draft,
            ctx.deck.plugins().catalog.as_ref(),
            &ctx.deck.plugins().packages,
            ctx.deck.plugins().loaded,
        )
        .0;
        let description = if count == 0 {
            "Nothing yet. Drag actions into the tray under the deck.".to_owned()
        } else if count >= maximum {
            format!("{count} of {maximum} actions. This {container_name} is full.")
        } else {
            format!("{count} of {maximum} actions, shown under the deck.")
        };
        let mut content = Column::new().spacing(ctx.skin.metrics().space(4.0));
        content = content.push(
            OmText::new(description, ctx.skin)
                .role(TextRole::BodySmall)
                .wrap(Wrap::Word)
                .width(Length::Fill)
                .object_name("containerContainsDescription"),
        );
        let catalog = ctx.deck.plugins().catalog.as_ref();
        let delay_ms: i64 =
            actions
                .iter()
                .map(|child| {
                    let container_delay = match &child.container {
                        Patch::Set(container) => match &container.delays {
                            Patch::Set(delays) => {
                                delays.press_release_ms.map_or(0, Int::get)
                                    + delays.after_ms.map_or(0, Int::get)
                            }
                            Patch::Absent | Patch::Clear => 0,
                        },
                        Patch::Absent | Patch::Clear => 0,
                    };
                    let settings = nested_settings(child);
                    let setting_wait =
                        builtin_for_action(&child.action, catalog)
                            .and_then(|action| {
                                action.settings.schema().fields().iter().find(|field| {
                                    field.step_wait && field.applies_to(child.controller)
                                })
                            })
                            .and_then(|field| field.key.as_deref())
                            .and_then(|key| settings.get(key))
                            .and_then(serde_json::Value::as_i64)
                            .unwrap_or(0)
                            .max(0);
                    container_delay + setting_wait
                })
                .sum();
        if let Some(budget_ms) = declaration.delay_budget_ms
            && delay_ms > 0
        {
            let used = milliseconds_as_seconds(delay_ms);
            let budget = milliseconds_as_seconds(i64::from(budget_ms));
            content = content.push(
                OmText::new(
                    format!("{used} s of the {budget} s delay allowance is used."),
                    ctx.skin,
                )
                .role(TextRole::BodySmall)
                .object_name("containerContainsDelay"),
            );
        }
        Some(action_zone(
            "containerContainsZone",
            "containerContainsHeader",
            "containerContainsContent",
            "Contains".to_owned(),
            content,
            ctx.skin,
        ))
    }

    pub(super) fn dial_action<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        dense: bool,
        panel: bool,
        compact_form: bool,
    ) -> Element<'a, Message> {
        let Some(draft) = &self.draft else {
            return Space::new().into();
        };
        let manifest = builtin_action(draft, ctx.deck.plugins().catalog.as_ref());
        let (identity, gestures) = dial_action_head(draft, manifest, ctx, compact_form);
        // A dial container's declaration owns its
        // one Gestures zone. Its manifest rows remain catalogue data for
        // other consumers but are not a second editor zone.
        let gestures = gestures.filter(|_| manifest.is_none_or(|action| action.children.is_none()));
        let mut body = Column::new().spacing(editor_layout(ctx.skin).editor_section_gap);
        let mut body_has_section = false;
        if let Some(dial_input) = Self::dial_container_gestures(draft, manifest, ctx, panel) {
            body = body.push(dial_input);
            body_has_section = true;
        }
        if let Some(children) = Self::container_contains_section(draft, manifest, ctx) {
            body = body.push(children);
            body_has_section = true;
        }
        if let Some(section) = self.plugin_section(draft, ctx) {
            body = body.push(action_zone(
                "dialPluginZone",
                "dialPluginZoneHeader",
                "dialPluginZoneContent",
                "Plugin action".to_owned(),
                section,
                ctx.skin,
            ));
            body_has_section = true;
        }
        let declared = Self::dial_frame_declared(draft, ctx, panel);
        let form_is_first = gestures.is_none() && !body_has_section;
        match self.action_fields(draft, ctx, dense, form_is_first) {
            Some(form) => body = body.push(form),
            // A dial whose Action tab holds only its gesture lines, its
            // children or its plugin section needs no "no settings" line.
            _ if declared => {}
            _ => {
                body = body.push(action_zone(
                    "dialActionEmptyZone",
                    "dialActionEmptyHeader",
                    "dialActionEmptyContent",
                    action_labels(
                        draft,
                        ctx.deck.plugins().catalog.as_ref(),
                        &ctx.deck.plugins().packages,
                        ctx.deck.plugins().loaded,
                    )
                    .0
                    .to_owned(),
                    OmText::new("This action has no settings.", ctx.skin),
                    ctx.skin,
                ));
            }
        }
        // The sections scroll.
        let mut sections = Column::new().spacing(editor_layout(ctx.skin).editor_section_gap);
        if let Some(identity) = identity {
            sections = sections.push(identity);
        }
        if let Some(gestures) = gestures {
            sections = sections.push(action_zone(
                "dialGestureZone",
                "dialGestureZoneHeader",
                "dialGestureZoneContent",
                "Gestures".to_owned(),
                gestures,
                ctx.skin,
            ));
        }
        let sections = sections.push(body.width(Length::Fill));
        OmScrollView::new(container(sections.width(Length::Fill)), ctx.skin)
            .overlay_bar(editor_layout(ctx.skin).editor_scrollbar_width)
            .width(Length::Fill)
            .height(Length::Fill)
            .focus_reveal_id("dialSections")
            .into()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the shared footer projects save, conflict, removal and host-specific actions"
    )]
    pub(super) fn footer<'a>(&'a self, ctx: &ViewCtx<'a>, panel: bool) -> Element<'a, Message> {
        let child = self
            .selection
            .as_ref()
            .and_then(|selection| selection.child)
            .is_some();
        let dial = self
            .draft
            .as_ref()
            .is_some_and(|draft| draft.controller == Controller::Encoder);
        let close = || {
            let close_id = focus("close");
            OmButton::new("Close", ctx.skin)
                .compact(panel)
                .variant(if panel {
                    ButtonVariant::Outline
                } else {
                    ButtonVariant::Primary
                })
                .object_name("controlEditorClose")
                // clone: focus styling borrows the id after the widget takes its own copy.
                .focus(close_id.clone(), ctx.focus.is_focused(&close_id))
                .ring_visible(ctx.focus.shows_ring(&close_id))
                .on_press(Message::Close)
        };
        let mut actions = row![].spacing(ctx.skin.metrics().space(8.0));
        if child {
            let id = focus("remove");
            actions = actions.push(
                OmButton::new("Remove action", ctx.skin)
                    .compact(panel)
                    .variant(ButtonVariant::Danger)
                    .object_name("containerChildRemove")
                    .focus(id.clone(), ctx.focus.is_focused(&id)) // clone: focus styling borrows the id after the button owns it.
                    .ring_visible(ctx.focus.shows_ring(&id))
                    .on_press(Message::RequestRemove),
            );
            let duplicate_id = focus("duplicate");
            actions = actions.push(
                OmButton::new("Duplicate", ctx.skin)
                    .compact(panel)
                    .variant(ButtonVariant::Outline)
                    .object_name("containerChildDuplicate")
                    // clone: focus styling borrows the id after the button owns its copy.
                    .focus(duplicate_id.clone(), ctx.focus.is_focused(&duplicate_id))
                    .ring_visible(ctx.focus.shows_ring(&duplicate_id))
                    .on_press(Message::RequestDuplicate),
            );
        } else if dial {
            if self.audio_target_ids().is_some() {
                let id = focus(MenuKind::DialMore.opener());
                actions = actions.push(
                    OmButton::new("Show in Audio Desk", ctx.skin)
                        .compact(panel)
                        .variant(ButtonVariant::Outline)
                        .accessible_name("Show in Audio Desk")
                        .object_name("dialMore")
                        // clone: focus styling borrows the id after the widget takes its own copy.
                        .focus(id.clone(), ctx.focus.is_focused(&id))
                        .ring_visible(ctx.focus.shows_ring(&id))
                        .on_press_with(|bounds| {
                            Message::OpenMenu(MenuKind::DialMore, Some(bounds))
                        }),
                );
            }
            let id = focus("remove");
            actions = actions.push(
                OmButton::new("Remove…", ctx.skin)
                    .compact(panel)
                    .variant(ButtonVariant::Danger)
                    .object_name("dialRemove")
                    // clone: focus styling borrows the id after the widget takes its own copy.
                    .focus(id.clone(), ctx.focus.is_focused(&id))
                    .ring_visible(ctx.focus.shows_ring(&id))
                    .on_press(Message::RequestRemove),
            );
        } else if panel && self.draft.is_some() {
            let id = focus("remove");
            actions = actions.push(
                OmButton::new("Remove…", ctx.skin)
                    .compact(panel)
                    .variant(ButtonVariant::Danger)
                    .object_name("controlEditorRemove")
                    // clone: focus styling borrows the id after the widget takes its own copy.
                    .focus(id.clone(), ctx.focus.is_focused(&id))
                    .ring_visible(ctx.focus.shows_ring(&id))
                    .on_press(Message::RequestRemove),
            );
        }
        // A docked editor that shows a status gives the status the spare
        // width: a filling spacer here would halve the row and clip Close.
        let panel_status = panel
            && matches!(
                self.save,
                SaveState::Conflict | SaveState::Error(_) | SaveState::Invalid(_)
            );
        if !panel_status {
            actions = actions.push(Space::new().width(Length::Fill));
        }
        if !panel {
            actions = actions.push(close());
        }
        if matches!(self.save, SaveState::Conflict) {
            let id = focus("reload");
            actions = actions.push(
                OmButton::new("Reload Saved", ctx.skin)
                    .compact(panel)
                    .object_name("controlEditorReload")
                    // clone: focus styling borrows the id after the widget takes its own copy.
                    .focus(id.clone(), ctx.focus.is_focused(&id))
                    .ring_visible(ctx.focus.shows_ring(&id))
                    .on_press(Message::Reload),
            );
        } else if matches!(self.save, SaveState::Error(_)) {
            let id = focus("retry");
            actions = actions.push(
                OmButton::new("Retry", ctx.skin)
                    .compact(panel)
                    .object_name("controlEditorRetry")
                    // clone: focus styling borrows the id after the widget takes its own copy.
                    .focus(id.clone(), ctx.focus.is_focused(&id))
                    .ring_visible(ctx.focus.shows_ring(&id))
                    .on_press(Message::Retry),
            );
        }
        if panel {
            actions = actions.push(close());
        }
        let mut status = row![]
            .spacing(ctx.skin.metrics().space(8.0))
            .width(Length::Fill);
        if !panel || matches!(self.save, SaveState::Conflict | SaveState::Error(_)) {
            let mut text = OmText::new(self.footer_text(), ctx.skin)
                .role(TextRole::BodySmall)
                .width(Length::Fill);
            text = if matches!(self.save, SaveState::Error(_)) {
                text.wrap(Wrap::Word)
            } else {
                text.elide(Elide::Right)
            };
            if panel {
                text = text.color(ctx.skin.roles().red);
            }
            status = status.push(text.object_name("controlEditorStatus"));
        }
        if let Some(reason) = self.invalid_reason() {
            status = status.push(
                OmText::new(reason, ctx.skin)
                    .role(TextRole::BodySmall)
                    .wrap(Wrap::Word)
                    .width(Length::Fill)
                    .object_name("controlEditorInvalidReason"),
            );
        }
        if panel
            && !matches!(
                self.save,
                SaveState::Conflict | SaveState::Error(_) | SaveState::Invalid(_)
            )
        {
            return actions.into();
        }
        row![status, actions]
            .spacing(ctx.skin.metrics().space(8.0))
            .width(Length::Fill)
            .into()
    }
}
