//! Field, confirmation and route editing methods.

use crate::screens::Screen as _;

use super::{
    CONFIRM_ID, Confirmation, ControlClear, Duration, EditOp, EditorEvent, EntryId, FIELD_MENU_ID,
    FieldMsg, FieldOutput, FieldOwner, FocusId, IconLibraryEvent, JsonObject, KEY_PREVIEW_DELAY,
    LiveEdit, LiveEditOp, LiveEditParams, MenuEvent, MenuPart, Message, OmMenu, OmTabs,
    OptionPreviews, OverlayEntry, OverlayKind, RootCtx, RouteMessage, RouteState, SaveState,
    ScreenKey, SoundEvent, State, StoredGesture, Task, WriteFailure, apply_route_message,
    builtin_action, builtin_for_action, deck_error_text, editor_schema, field_dialog, focus,
    gesture_action, inspector, nested_settings, route_children, route_sheet, schema_form,
    update_gesture_action, update_route_child,
};

impl State {
    #[expect(
        clippy::too_many_lines,
        reason = "the field dispatcher keeps schema outputs and their ordered follow-up tasks together"
    )]
    pub(in crate::screens::control_editor) fn apply_field(
        &mut self,
        message: FieldMsg,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let finishing_draft = matches!(&message, FieldMsg::DraftDone(_, _));
        let edited_area = match &message {
            // clone: the key is still needed after consuming the edit.
            FieldMsg::Editor(key, action) if action.is_edit() => Some(key.clone()),
            _ => None,
        };
        let clears_field_note = match &message {
            FieldMsg::Edit(key, _)
            | FieldMsg::Set(key, _)
            | FieldMsg::Remove(key)
            | FieldMsg::Accept(key, _)
            // clone: note clearing outlives the borrowed input message.
            | FieldMsg::Draft(key, _) => Some(key.clone()),
            _ => None,
        };
        let clears_command_path_note = match &message {
            // clone: the asynchronous probe owns the committed field key.
            FieldMsg::Draft(key, _) if key == "executable" || key == "startIn" => Some(key.clone()),
            _ => None,
        };
        let probes_command_path = matches!(
            &message,
            FieldMsg::DraftDone(key, _) | FieldMsg::Set(key, _)
                if key == "executable" || key == "startIn"
        );
        let Some(draft) = self.draft.as_ref() else {
            return Task::none();
        };
        let Some(schema) = editor_schema(Some(draft), ctx.deck().plugins().catalog.as_ref()) else {
            return Task::none();
        };
        // Iced can publish an input event with the same text, for example
        // on Delete at the end. The field's feedback belongs to that value.
        if let FieldMsg::Draft(key, text) = &message
            && (self.fields.validation_error(key).is_some()
                || self.fields.notes().contains_key(key))
            && self
                .fields
                .draft_matches(schema, &self.canonical, key, text)
        {
            return Task::none();
        }
        // An `optionPreview` select fetches its previews as it opens;
        // the menu never waits for them.
        let preview_key = match &message {
            FieldMsg::MenuOpen(target, _) if target.part == MenuPart::Options => schema
                .fields()
                .iter()
                .any(|field| {
                    field.option_preview.is_face() && field.key.as_deref() == Some(&target.key)
                })
                // clone: the request names its field after the message is consumed.
                .then(|| target.key.clone()),
            _ => None,
        };
        // clone: the states follow the change from these settings.
        let previous = self.canonical.clone();
        let outputs = self
            .fields
            .update(message, schema, &self.canonical, &self.sources);
        if edited_area
            .as_deref()
            .is_some_and(|key| self.fields.editor_error(key).is_some())
        {
            // A refused draft has no settings output. Advancing the edit
            // generation keeps earlier write replies from replacing Invalid.
            self.generation = self.generation.wrapping_add(1);
        }
        self.note_pending_text_draft();
        let mut tasks = Vec::new();
        if let Some(key) = preview_key {
            tasks.push(self.request_option_previews(key, ctx));
        }
        for output in outputs {
            match output {
                FieldOutput::Edit(key, value) => {
                    // clone: validation must not mutate the accepted canonical map.
                    let mut candidate = self.canonical.clone();
                    candidate.insert(key, value);
                    // clone: validation consumes its JSON value while acceptance retains the map.
                    match JsonObject::try_from(&serde_json::Value::Object(candidate.clone())) {
                        Ok(settings) => {
                            self.canonical = candidate;
                            if let Some(draft) = &mut self.draft {
                                draft.settings = Some(settings);
                            }
                            tasks.push(self.mark_edited(true, ctx));
                        }
                        Err(error) => self.save = SaveState::Invalid(error.to_string()),
                    }
                }
                FieldOutput::Remove(key) => {
                    // clone: validation must not mutate the accepted canonical map.
                    let mut candidate = self.canonical.clone();
                    candidate.remove(&key);
                    // clone: validation consumes its JSON value while acceptance retains the map.
                    match JsonObject::try_from(&serde_json::Value::Object(candidate.clone())) {
                        Ok(settings) => {
                            self.canonical = candidate;
                            if let Some(draft) = &mut self.draft {
                                draft.settings = Some(settings);
                            }
                            tasks.push(self.mark_edited(true, ctx));
                        }
                        Err(error) => self.save = SaveState::Invalid(error.to_string()),
                    }
                }
                FieldOutput::Commit(key) => {
                    self.last_committed_field = (!key.is_empty()).then_some(key);
                    self.draft_commit_pending |= finishing_draft;
                    tasks.push(self.mark_edited(false, ctx));
                }
                FieldOutput::FillTitle(title) => {
                    if self
                        .selected_state()
                        .and_then(|state| state.title.as_ref())
                        .is_none_or(|title| title.as_str().is_empty())
                        && let Ok(title) = myxstream_ipc::dto::deck::layout::StateText::new(title)
                        && self.update_selected_state(|state| state.title = Some(title))
                    {
                        tasks.push(self.mark_edited(false, ctx));
                    }
                }
                FieldOutput::Focus(id) => {
                    ctx.focus_text_input(id);
                }
                FieldOutput::PickFile(key, kind) => {
                    self.field_file = Some((FieldOwner::Main, key));
                    ctx.choose_file(field_dialog(kind), None);
                }
                FieldOutput::OpenSound(context, sound, file, options) => {
                    tasks.push(self.open_sound(
                        FieldOwner::Main,
                        &context,
                        sound,
                        file,
                        options,
                        ctx,
                    ));
                }
                FieldOutput::OpenRoute(route) => {
                    self.request_schema_route(&route);
                }
            }
        }
        if previous != self.canonical {
            self.conform_states(&previous, ctx);
        }
        if let Some(key) = clears_field_note {
            self.fields.remove_note(&key);
            self.fields.remove_validation_error(&key);
        }
        if let Some(refusal) = self.pending_field_refusal() {
            self.save = SaveState::Invalid(refusal.to_owned());
        }
        if let Some(key) = clears_command_path_note {
            debug_assert!(key == "executable" || key == "startIn");
            self.command_probe_generation = None;
        }
        if probes_command_path {
            self.command_probe_generation = Some(self.generation);
            ctx.schedule_editor_preview(KEY_PREVIEW_DELAY, self.generation);
        }
        self.sync_derived(ctx);
        self.sync_field_menu(ctx);
        Task::batch(tasks)
    }

    fn note_pending_text_draft(&mut self) {
        // A rejected full-length draft stays visible while its form is open.
        if !self.fields.pending_drafts().is_empty() || self.fields.has_editor_error() {
            self.dirty = true;
            if let Some(error) = self.fields.pending_editor_error() {
                self.save = SaveState::Invalid(error.to_owned());
            }
        }
    }

    fn request_schema_route(&mut self, route: &str) {
        // The only schema route is Sleep's "Open Settings…", the device
        // settings sheet owned by Settings.
        if route == "settings.devices"
            && let Some(selection) = &self.selection
        {
            self.events.push(EditorEvent::RouteRequested(
                // clone: the host event owns the device identity.
                crate::screens::RouteSheet::DeviceSettings(selection.device.clone()),
            ));
        }
    }

    /// What an assistive-technology Click on a tab, a menu row, an icon tile
    /// or a sound tile sends: the pointer's messages for the same control
    /// (tab and row ids, `tile_activation`). Empty for any
    /// other id.
    pub(in crate::screens::control_editor) fn at_activation(
        &self,
        id: &FocusId,
        ctx: &mut RootCtx<'_>,
    ) -> Vec<Message> {
        use myxstream_widgets::pickers::icon_library::focus as icon_focus;
        if let Some(value) = OmTabs::<Message>::tab_value(&focus("tabs"), id) {
            return vec![Message::Tab(value.to_owned())];
        }
        if let Some(value) = OmTabs::<Message>::tab_value(&focus("dial-position"), id) {
            return vec![Message::Alignment(value.to_owned())];
        }
        if let Some(menu) = &self.menu
            && let Some(value) = OmMenu::<Message>::row_value(&focus(menu.kind.opener()).0, id)
        {
            let index = self
                .menu_rows_for(menu.kind, true, ctx.deck().plugins().catalog.as_ref())
                .iter()
                .position(|row| row.value == value)
                .unwrap_or_default();
            // A row click closes the menu, then triggers.
            return vec![Message::Menu(
                menu.kind,
                MenuEvent::Triggered {
                    index,
                    value: value.to_owned(),
                },
            )];
        }
        if self.icons.is_open() {
            if let Some(event) = self.icons.tile_activation(id) {
                return vec![Message::Icons(event)];
            }
            if let Some(value) = OmTabs::<Message>::tab_value(&icon_focus::size(), id) {
                return vec![Message::Icons(IconLibraryEvent::Size(value.to_owned()))];
            }
        }
        // A sound tile: as a pointer click, the grid takes focus and the
        // tile is selected.
        if let Some(event) = self
            .sound
            .as_ref()
            .and_then(|sound| sound.state.tile_activation(id))
        {
            return vec![
                Message::Sound(SoundEvent::Focus(
                    myxstream_widgets::pickers::sound_library::focus::grid(),
                )),
                Message::Sound(event),
            ];
        }
        let catalog = ctx.deck().plugins().catalog.as_ref();
        if let Some((_, route)) = &self.route
            && let Some(child) = self
                .draft
                .as_ref()
                .and_then(|draft| route_children(draft).get(route.selected))
            && let Some(schema) =
                builtin_for_action(&child.action, catalog).map(|action| action.settings.schema())
        {
            let messages = schema_form::at_activation(schema, &route.fields, id);
            if !messages.is_empty() {
                return messages
                    .into_iter()
                    .map(|message| Message::Route(RouteMessage::Field(message)))
                    .collect();
            }
        }
        if let Some(child) = gesture_action(self.draft.as_ref(), self.selected_gesture)
            && let Some(schema) =
                builtin_for_action(&child.action, catalog).map(|action| action.settings.schema())
        {
            let messages = schema_form::at_activation(schema, &self.gesture_fields, id);
            if !messages.is_empty() {
                return messages.into_iter().map(Message::GestureField).collect();
            }
        }
        editor_schema(self.draft.as_ref(), catalog).map_or_else(Vec::new, |schema| {
            schema_form::at_activation(schema, &self.fields, id)
                .into_iter()
                .map(Message::Field)
                .collect()
        })
    }

    pub(in crate::screens::control_editor) fn field_at_message(
        &self,
        target: &FocusId,
        value: Option<&str>,
        ctx: &mut RootCtx<'_>,
    ) -> Option<(FieldOwner, FieldMsg)> {
        if let Some((_, route)) = &self.route
            && let Some(child) = self
                .draft
                .as_ref()
                .and_then(|draft| route_children(draft).get(route.selected))
            && let Some(schema) =
                builtin_for_action(&child.action, ctx.deck().plugins().catalog.as_ref())
                    .map(|action| action.settings.schema())
        {
            let message = value.map_or_else(
                || schema_form::activate(schema, &route.canonical, target),
                |text| schema_form::set_value(schema, target, text.to_owned()),
            );
            if let Some(message) = message {
                return Some((FieldOwner::RouteChild, message));
            }
        }
        if let Some(child) = gesture_action(self.draft.as_ref(), self.selected_gesture)
            && let Some(schema) =
                builtin_for_action(&child.action, ctx.deck().plugins().catalog.as_ref())
                    .map(|action| action.settings.schema())
        {
            let message = value.map_or_else(
                || schema_form::activate(schema, &self.gesture_canonical, target),
                |text| schema_form::set_value(schema, target, text.to_owned()),
            );
            if let Some(message) = message {
                return Some((FieldOwner::Gesture, message));
            }
        }
        let draft = self.draft.as_ref()?;
        let schema = editor_schema(Some(draft), ctx.deck().plugins().catalog.as_ref())?;
        let message = value.map_or_else(
            || schema_form::activate(schema, &self.canonical, target),
            |text| schema_form::set_value(schema, target, text.to_owned()),
        )?;
        Some((FieldOwner::Main, message))
    }

    pub(super) fn sync_field_menu(&mut self, ctx: &mut RootCtx<'_>) {
        let open = self.fields.menu().is_some()
            || self.gesture_fields.menu().is_some()
            || self
                .route
                .as_ref()
                .is_some_and(|(_, route)| route.fields.menu().is_some());
        if open && self.field_entry.is_none() {
            let mut entry = OverlayEntry::new(
                EntryId::new(FIELD_MENU_ID),
                ScreenKey::Editor,
                OverlayKind::Popup,
            )
            .route("control.editor.field-menu")
            .semantics_root("controlEditorFieldMenu");
            if let Some((route, _)) = &self.route {
                // clone: the field menu is a child of the route sheet.
                entry = entry.owner_entry(route.clone());
            }
            self.field_entry = Some(ctx.open_overlay(entry));
        } else if !open && let Some(entry) = self.field_entry.take() {
            ctx.close_overlay_quietly(entry);
        }
    }

    pub(in crate::screens::control_editor) fn close(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let sound = self.take_sound_session(ctx, true).1;
        self.selection = None;
        self.clear_form();
        self.events.push(EditorEvent::Closed);
        if self.live_configuration_requested || ctx.inspector_state().host_exists() {
            self.live_configuration_requested = false;
            ctx.live_configuration(inspector::Request::Close);
        }
        ctx.shortcut_state().inspector_pinned = false;
        sound
    }

    pub(in crate::screens::control_editor) fn theme_changed(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        // The GUI poll may arrive before or after deckd's model update. In
        // either order, adopt the latest effective palette immediately so
        // chips, swatches and an already-open picker move together.
        self.refresh_sources(ctx);
        // Previews drawn in the previous theme are dropped; an open menu
        // keeps its placeholders and the next open fetches fresh ones.
        self.option_previews_for = None;
        self.option_previews_asked = None;
        for previews in self.sources.option_previews.values_mut() {
            *previews = OptionPreviews::new(previews.native);
        }
        if self.selection.is_some() {
            ctx.schedule_editor_preview(Duration::ZERO, self.generation);
        }
        // The icon library follows deckd's palette, not this poll
        // ([`Self::deck_theme_seen`]).
        Task::none()
    }

    /// Reads the icon library again when deckd's palette digest moves:
    /// its previews are drawn in deckd's palette,
    /// which can change after the GUI's own theme poll has seen the theme.
    /// The first digest seen only records it.
    pub(in crate::screens::control_editor) fn deck_theme_seen(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let current = ctx
            .deck()
            .model()
            .status
            .as_ref()
            // clone: the editor keeps the digest beyond this read of the model.
            .map(|status| status.parts().theme_digest.clone());
        if current.is_none() || current == self.library_theme {
            return Task::none();
        }
        let previous = std::mem::replace(&mut self.library_theme, current);
        if previous.is_none() {
            return Task::none();
        }
        let effects = self.icons.theme_changed();
        self.icon_effects(effects, ctx)
    }

    pub(in crate::screens::control_editor) fn open_confirmation(
        &mut self,
        confirmation: Confirmation,
        ctx: &mut RootCtx<'_>,
    ) {
        if self.confirm.is_some() {
            return;
        }
        let entry = OverlayEntry::new(
            EntryId::new(CONFIRM_ID),
            ScreenKey::Editor,
            OverlayKind::Dialog,
        )
        .route("control.editor.confirm")
        .semantics_root("controlEditorConfirm")
        .initial_focus(focus("confirm.cancel"));
        let id = ctx.open_overlay(entry);
        self.confirm = Some((id, confirmation));
        // A modal always advertises its initial focus, even when a pointer
        // opened it.
        ctx.focus().keyboard_used();
        ctx.focus_control(focus("confirm.cancel"));
    }

    pub(in crate::screens::control_editor) fn request_gesture_choice(
        &mut self,
        slot: usize,
        choice: String,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let has_legacy_action = self.draft.as_ref().is_some_and(|draft| {
            draft.gestures.as_ref().is_some_and(|gestures| {
                matches!(gestures.double_press, Some(StoredGesture::Action(_)))
                    || matches!(gestures.hold, Some(StoredGesture::Action(_)))
            })
        });
        if has_legacy_action {
            self.open_confirmation(Confirmation::Gesture { slot, choice }, ctx);
            Task::none()
        } else {
            self.choose_gesture_choice(slot, &choice, ctx)
        }
    }

    pub(in crate::screens::control_editor) fn remove_control(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.dirty || matches!(self.save, SaveState::Saving) {
            self.remove_after_write = true;
            return if self.dirty {
                self.commit(self.generation, ctx)
            } else {
                Task::none()
            };
        }
        let (Some(selection), Some(handle)) =
            (self.selection.as_ref(), ctx.deck().handle().cloned())
        else {
            self.save = SaveState::Offline;
            return Task::none();
        };
        let Ok(op) = LiveEditOp::new(EditOp::ControlClear(ControlClear {
            // clone: the RPC owns identifiers while the mounted selection remains available.
            profile_id: selection.profile.clone(),
            // clone: the RPC owns identifiers while the mounted selection remains available.
            page_id: selection.page.clone(),
            kind: selection.slot.kind,
            index: selection.slot.index,
            confirm: true,
        })) else {
            self.save = SaveState::Error("This control cannot be removed live".to_owned());
            return Task::none();
        };
        let expected_revision = ctx
            .deck()
            .model()
            .authoring
            .get(&selection.device)
            .map_or(selection.revision, |view| {
                view.catalog_revision.max(selection.revision)
            });
        let params = LiveEditParams {
            // clone: the RPC owns the device identifier independently of editor selection.
            device_id: selection.device.clone(),
            expected_revision,
            op,
        };
        self.save = SaveState::Saving;
        self.removing = true;
        Task::perform(handle.call::<LiveEdit>(params), |result| {
            Message::Removed(result.map(Box::new).map_err(|error| match &error {
                myxstream_ipc::client::ClientError::Rpc(rpc)
                    if rpc.code() == myxstream_ipc::error::Code::Conflict =>
                {
                    WriteFailure::Conflict
                }
                _ => WriteFailure::Failed(deck_error_text(&error)),
            }))
        })
    }

    pub(in crate::screens::control_editor) fn confirm_accept(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some((entry, confirmation)) = self.confirm.take() else {
            return Task::none();
        };
        ctx.close_overlay_quietly(entry);
        match confirmation {
            Confirmation::DirtySelect(selection) => self.mount(selection, ctx),
            Confirmation::Gesture { slot, choice } => {
                if let Some(gestures) = self
                    .draft
                    .as_mut()
                    .and_then(|draft| draft.gestures.as_mut())
                {
                    if matches!(gestures.double_press, Some(StoredGesture::Action(_))) {
                        gestures.double_press = None;
                    }
                    if matches!(gestures.hold, Some(StoredGesture::Action(_))) {
                        gestures.hold = None;
                    }
                }
                self.choose_gesture_choice(slot, &choice, ctx)
            }
            Confirmation::RemoveControl => self.remove_control(ctx),
        }
    }

    pub(in crate::screens::control_editor) fn configure_plugin(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if let Some(target) = self.inspector_target(ctx) {
            self.live_configuration_requested = true;
            self.events
                // clone: the editor event and the host request each own the slot.
                .push(EditorEvent::OpenLiveConfiguration(target.slot.clone()));
            ctx.live_configuration(inspector::Request::Open(target));
        }
        Task::none()
    }

    /// The form state of a container stage's selected child: the
    /// container's slot, list and delay declaration and the child rows.
    pub(super) fn child_route_state(&self, ctx: &mut RootCtx<'_>) -> Option<RouteState> {
        let draft = self.draft.as_ref()?;
        let catalog = ctx.deck().plugins().catalog.as_ref();
        let children = builtin_action(draft, catalog)?
            .children
            .as_ref()?
            .children();
        let mut state = RouteState {
            delays_enabled: children.delays,
            ..RouteState::default()
        };
        if children.controller == myxstream_actions::Controller::Keypad
            && children.kind != myxstream_actions::manifest::ChildrenKind::Bank
        {
            state.state_ownership = route_sheet::StateOwnership::Owned;
        }
        if let Some(selector) = &children.slots {
            // clone: route state owns display text after the catalogue borrow ends.
            state.slot_label = Some(selector.label.clone());
            state.slot_options = selector
                .options
                .iter()
                .filter_map(|option| {
                    option
                        .value
                        .as_str()
                        // clone: route options own labels after the catalogue borrow ends.
                        .map(|value| (value.to_owned(), option.label.clone()))
                })
                .collect();
        }
        if let Some(selector) = &children.lists {
            // clone: route state owns display text after the catalogue borrow ends.
            state.list_label = Some(selector.label.clone());
            state.list_options = selector
                .options
                .iter()
                .filter_map(|option| {
                    option
                        .value
                        .as_i64()
                        // clone: route options own labels after the catalogue borrow ends.
                        .map(|value| (value.to_string(), option.label.clone()))
                })
                .collect();
        }
        Some(state)
    }

    pub(super) fn sync_route_form(&mut self, ctx: &mut RootCtx<'_>) {
        let selected = self.route.as_ref().map_or(0, |(_, route)| route.selected);
        let Some(child) = self
            .draft
            .as_ref()
            .and_then(|draft| route_children(draft).get(selected).cloned())
        else {
            if let Some((_, route)) = &mut self.route {
                route.canonical.clear();
                route.fields.reset();
            }
            return;
        };
        let Some(schema) = builtin_for_action(&child.action, ctx.deck().plugins().catalog.as_ref())
            .map(|action| {
                // clone: route events may mutably use RootCtx after catalogue lookup.
                action.settings.schema().clone()
            })
        else {
            return;
        };
        let stored = nested_settings(&child);
        let canonical = schema_form::canonical(&schema, child.controller, &stored);
        if let Some((_, route)) = &mut self.route {
            route.fields.sync(&schema, child.controller, &canonical);
            route.canonical = canonical;
        }
    }

    pub(in crate::screens::control_editor) fn route_event(
        &mut self,
        message: RouteMessage,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if let RouteMessage::Field(message) = message {
            return self.apply_route_field(message, ctx);
        }
        let Some((_, route)) = &mut self.route else {
            return Task::none();
        };
        match message {
            RouteMessage::Focus(id) => {
                route.fields.focus_changed(Some(&id));
                ctx.focus_text_input(id);
                Task::none()
            }
            RouteMessage::ConfigurePlugin => self.configure_plugin(ctx),
            RouteMessage::LiveConfiguration(request) => {
                self.update(Message::LiveConfiguration(request), ctx)
            }
            other => {
                let selected = route.selected;
                // clone: the persisted edit is accepted only when the projected rows changed.
                let before = route.children.clone();
                // clone: route state and the persisted draft apply the same edit.
                let draft_message = other.clone();
                route.update(&other);
                if route.children != before
                    && apply_route_message(&mut self.draft, selected, &draft_message)
                {
                    self.pending_container_confirmation = None;
                    self.sync_route_form(ctx);
                    return self.mark_edited(false, ctx);
                }
                Task::none()
            }
        }
    }

    pub(in crate::screens::control_editor) fn apply_route_field(
        &mut self,
        message: FieldMsg,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let finishing_draft = matches!(&message, FieldMsg::DraftDone(_, _));
        let inline_child = self.stage_child_selected();
        let selected = self.route.as_ref().map_or(0, |(_, route)| route.selected);
        let Some(child) = self
            .draft
            .as_ref()
            .and_then(|draft| route_children(draft).get(selected).cloned())
        else {
            return Task::none();
        };
        let Some(schema) = builtin_for_action(&child.action, ctx.deck().plugins().catalog.as_ref())
            .map(|action| {
                // clone: route events may mutably use RootCtx after catalogue lookup.
                action.settings.schema().clone()
            })
        else {
            return Task::none();
        };
        let preview_key = match &message {
            FieldMsg::MenuOpen(target, _) if target.part == MenuPart::Options => schema
                .fields()
                .iter()
                .any(|field| {
                    field.option_preview.is_face() && field.key.as_deref() == Some(&target.key)
                })
                // clone: the asynchronous preview request owns the selected field key.
                .then(|| target.key.clone()),
            _ => None,
        };
        let preview = preview_key.map(|key| self.request_option_previews(key, ctx));
        let Some((route_entry, route)) = &mut self.route else {
            return Task::none();
        };
        let outputs = route
            .fields
            .update(message, &schema, &route.canonical, &self.sources);
        let mut changed = false;
        let mut immediate = false;
        let mut sound_request = None;
        for output in outputs {
            match output {
                FieldOutput::Edit(key, value) => {
                    route.canonical.insert(key, value);
                    changed = true;
                }
                FieldOutput::Remove(key) => {
                    route.canonical.remove(&key);
                    changed = true;
                }
                FieldOutput::Commit(_) => {
                    immediate = true;
                    self.draft_commit_pending |= finishing_draft;
                }
                FieldOutput::Focus(id) => ctx.focus_text_input(id),
                FieldOutput::PickFile(key, kind) => {
                    self.field_file = Some((FieldOwner::RouteChild, key));
                    // The inline child editor is itself live; the retained
                    // synthetic route entry was closed after projection.
                    ctx.choose_file(
                        field_dialog(kind),
                        // clone: a modal route keeps its live owner until the native dialogue returns.
                        (!inline_child).then(|| route_entry.clone()),
                    );
                }
                FieldOutput::OpenSound(context, sound, file, options) => {
                    sound_request = Some((context, sound, file, options));
                }
                FieldOutput::OpenRoute(_) | FieldOutput::FillTitle(_) => {}
            }
        }
        if let Some((context, sound, file, options)) = sound_request {
            let sound =
                self.open_sound(FieldOwner::RouteChild, &context, sound, file, options, ctx);
            return Task::batch(preview.into_iter().chain([sound]));
        }
        if changed {
            let validated = match schema_form::validate(&schema, child.controller, &route.canonical)
            {
                Ok(settings) => settings,
                Err(error) => {
                    self.save = SaveState::Invalid(error.to_string());
                    return Task::none();
                }
            };
            let Ok(settings) = JsonObject::try_from(&serde_json::Value::Object(validated)) else {
                return Task::none();
            };
            if update_route_child(&mut self.draft, selected, |child| {
                child.settings = Some(settings);
            }) {
                let task = self.mark_edited(!immediate, ctx);
                self.sync_field_menu(ctx);
                return Task::batch(preview.into_iter().chain([task]));
            }
        }
        self.sync_field_menu(ctx);
        Task::batch(preview)
    }

    pub(in crate::screens::control_editor) fn apply_gesture_field(
        &mut self,
        message: FieldMsg,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let finishing_draft = matches!(&message, FieldMsg::DraftDone(_, _));
        let slot = self.selected_gesture;
        let Some(child) = gesture_action(self.draft.as_ref(), slot).cloned() else {
            return Task::none();
        };
        let Some(schema) = builtin_for_action(&child.action, ctx.deck().plugins().catalog.as_ref())
            // clone: field updates mutably borrow editor state after releasing the catalogue borrow.
            .map(|action| action.settings.schema().clone())
        else {
            return Task::none();
        };
        let outputs =
            self.gesture_fields
                .update(message, &schema, &self.gesture_canonical, &self.sources);
        let mut changed = false;
        let mut immediate = false;
        let mut tasks = Vec::new();
        for output in outputs {
            match output {
                FieldOutput::Edit(key, value) => {
                    self.gesture_canonical.insert(key, value);
                    changed = true;
                }
                FieldOutput::Remove(key) => {
                    self.gesture_canonical.remove(&key);
                    changed = true;
                }
                FieldOutput::Commit(_) => {
                    immediate = true;
                    self.draft_commit_pending |= finishing_draft;
                }
                FieldOutput::Focus(id) => ctx.focus_text_input(id),
                FieldOutput::FillTitle(title) => {
                    if self
                        .selected_state()
                        .and_then(|state| state.title.as_ref())
                        .is_none_or(|title| title.as_str().is_empty())
                        && let Ok(title) = myxstream_ipc::dto::deck::layout::StateText::new(title)
                        && self.update_selected_state(|state| state.title = Some(title))
                    {
                        tasks.push(self.mark_edited(false, ctx));
                    }
                }
                FieldOutput::PickFile(key, kind) => {
                    self.field_file = Some((FieldOwner::Gesture, key));
                    ctx.choose_file(field_dialog(kind), None);
                }
                FieldOutput::OpenSound(context, sound, file, options) => {
                    tasks.push(self.open_sound(
                        FieldOwner::Gesture,
                        &context,
                        sound,
                        file,
                        options,
                        ctx,
                    ));
                }
                FieldOutput::OpenRoute(route) => {
                    if route == "settings.devices"
                        && let Some(selection) = &self.selection
                    {
                        self.events.push(EditorEvent::RouteRequested(
                            // clone: the host event owns the device identity.
                            crate::screens::RouteSheet::DeviceSettings(selection.device.clone()),
                        ));
                    }
                }
            }
        }
        if !changed {
            self.sync_field_menu(ctx);
            return Task::batch(tasks);
        }
        let validated =
            match schema_form::validate(&schema, child.controller, &self.gesture_canonical) {
                Ok(validated) => validated,
                Err(error) => {
                    self.save = SaveState::Invalid(error.to_string());
                    self.sync_field_menu(ctx);
                    return Task::batch(tasks);
                }
            };
        let Ok(settings) = JsonObject::try_from(&serde_json::Value::Object(validated)) else {
            self.save = SaveState::Invalid("The gesture action settings are too large".to_owned());
            self.sync_field_menu(ctx);
            return Task::batch(tasks);
        };
        if update_gesture_action(&mut self.draft, slot, |child| {
            child.settings = Some(settings);
        }) {
            tasks.push(self.mark_edited(!immediate, ctx));
        }
        self.sync_field_menu(ctx);
        Task::batch(tasks)
    }
}
