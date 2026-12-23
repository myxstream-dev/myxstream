//! Control editor screen integration, input routing and overlays.

use super::{
    AppearanceSection, Arc, AssetImport, BTreeMap, ButtonVariant, CONFIRM_WIDTH, ColourEvent,
    ColourField, CommandPathStatus, Confirmation, Controller, DismissReason, EditorEvent, Element,
    EntryId, FieldMsg, FieldOwner, FileDialogKind, FocusId, FontFamily, FontSize, GestureEvent,
    ICON_MENU_WIDTH, IconLibraryEvent, ImageOffset, ImageScale, KEY_PREVIEW_DELAY, Key, KeyRoute,
    LIVE_WAIT_BOUND, Length, MenuKind, Message, Named, NativeTitleLimit, OmButton, OmDialog,
    OmMenu, OmScrim, OmSelect, OmText, OverlayContent, OverlayEntry, PackImport, PackSource,
    PathParams, Placement, ROOT_NAME, Rectangle, Role, RootCtx, RouteMessage, SaveState, Screen,
    ScreenDue, SemanticWidget, Semantics, SlotKind, SoundEvent, Space, State, StateRailEvent,
    StoredGesture, Surface, Tab, Task, TitleAlignment, ViewCtx, WriteFailure, XColourPicker,
    XKeyIconLibrary, XSoundLibrary, action_labels, bounded_integer, builtin_action,
    builtin_for_action, deck_error_text, editor_schema, focus, gesture_action, inspector,
    route_children, schema_form, send_live_edit, write_key,
};

impl Screen for State {
    type Message = Message;

    /// 400 ms after the echo the wait ends. A
    /// resolved face composed at or after the edit's revision shows;
    /// otherwise the raster stays and no older composition's face replaces
    /// it later (`face_floor`).
    fn due(&mut self, due: ScreenDue, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if due == ScreenDue::EditorLiveWaitBound
            && self
                .live_preview_wait
                .as_ref()
                .and_then(|wait| wait.echo_at)
                .is_some_and(|at| ctx.now() >= at + LIVE_WAIT_BOUND)
        {
            // The wait ends, but a face composed before the edit never
            // shows: the tile keeps its raster until one at or after the
            // edit's revision arrives.
            if self.edit_face_arrived() {
                self.finish_live_preview_wait();
            } else {
                self.face_floor = self
                    .live_preview_wait
                    .take()
                    .and_then(|wait| wait.edit_revision);
                if !self.above_floor(self.host_face_revision) {
                    self.host_live_face = None;
                }
            }
        }
        Task::none()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive arm per editor message"
    )]
    fn update(&mut self, message: Message, ctx: &mut RootCtx<'_>) -> Task<Message> {
        self.ensure_host(ctx);
        match message {
            Message::Select(selection) => {
                if self.dirty
                    && !self.should_leave_immediately()
                    && self.selection.as_ref() != Some(&selection)
                {
                    self.open_confirmation(Confirmation::DirtySelect(selection), ctx);
                    return Task::none();
                }
                self.mount(selection, ctx)
            }
            Message::ModelChanged => {
                let library = self.deck_theme_seen(ctx);
                Task::batch([library, self.model_changed(ctx)])
            }
            Message::ThemeChanged => self.theme_changed(ctx),
            Message::AudioChanged => {
                // Target choices are projected directly from the Audio Desk
                // mirror, so standalone Mute/Volume choices already follow
                // name, icon and colour changes without a deck face cache.
                self.refresh_sources(ctx);
                Task::none()
            }
            // A resize into the docked panel asks for the thumbnails its
            // rail now draws.
            Message::Rehost => self.request_thumbnails(ctx),
            #[cfg(test)]
            Message::DockHosted => {
                self.dock_hosted = true;
                self.request_thumbnails(ctx)
            }
            Message::Close => {
                if self.stage_child_selected() {
                    self.events.push(EditorEvent::LeaveContainer);
                    Task::none()
                } else if self.should_leave_immediately() {
                    let commit = self.finish_departing_drafts(ctx);
                    Task::batch(commit.into_iter().chain([self.close(ctx)]))
                } else if self.dirty {
                    self.close_after_write = true;
                    let commit = self.commit(self.generation, ctx);
                    if self.invalid() {
                        return self.close(ctx);
                    }
                    commit
                } else {
                    self.close(ctx)
                }
            }
            Message::BackToContainer => {
                self.events.push(EditorEvent::LeaveContainer);
                Task::none()
            }
            // Retry re-submits the form the deck refused (`DA:120-125`).
            Message::Retry if self.dirty => self.commit(self.generation, ctx),
            Message::Reload | Message::Retry => {
                let sound = self.reload_from_model(ctx);
                ctx.schedule_editor_preview(KEY_PREVIEW_DELAY, self.generation);
                Task::batch([sound, Self::load_remote_sources(ctx)])
            }
            Message::Tab(tab) => {
                let tab = Tab::parse(&tab);
                if self.tab == tab {
                    return Task::none();
                }
                let departure = self.leave_unsettled_form(ctx);
                Task::batch([departure, self.change_tab(tab, ctx)])
            }
            Message::StateChosen(index) => {
                if index < self.state_count() {
                    let switch_parent = self
                        .selection
                        .as_ref()
                        .is_some_and(|selection| selection.stage && selection.child.is_none())
                        && self.draft.as_ref().is_some_and(|draft| {
                            builtin_action(draft, ctx.deck().plugins().catalog.as_ref())
                                .and_then(|action| action.children.as_ref())
                                .is_some_and(|children| children.children().lists.is_some())
                        });
                    let departure = switch_parent.then(|| self.leave_unsettled_form(ctx));
                    self.invalidate_import();
                    self.selected_index = index;
                    if switch_parent {
                        self.events.push(EditorEvent::ContainerStateSelected(index));
                    }
                    if let Some((entry, _)) = self.colour.take() {
                        ctx.close_overlay(entry);
                    }
                    self.refresh_editor_projections(ctx);
                    // Selecting a key state requests the authored face at once;
                    // retain the live tile
                    // until that response arrives.
                    self.preview_face.clone_from(&self.host_live_face);
                    self.preview_error = false;
                    ctx.schedule_editor_preview(KEY_PREVIEW_DELAY, self.generation);
                    return departure.unwrap_or_else(Task::none);
                }
                Task::none()
            }
            Message::StateRail(StateRailEvent::StateChosen { index, pointer }) => {
                // A pointer choice takes keyboard focus.
                if pointer {
                    ctx.focus().focus(focus("states"));
                } else {
                    ctx.reveal_focused_selection();
                }
                self.update(Message::StateChosen(index), ctx)
            }
            Message::StateRail(StateRailEvent::Preview(_)) => Task::none(),
            Message::GestureChosen(index) => {
                // The list reports its visible row. Store the logical gesture
                // so an omitted Double row cannot turn Hold into Double.
                if let Some(row) = self
                    .gesture_list
                    .as_ref()
                    .and_then(|rows| rows.borrow_owner().rows.get(index))
                    .filter(|row| row.selectable)
                {
                    self.selected_gesture = row.gesture;
                    self.refresh_editor_projections(ctx);
                }
                Task::none()
            }
            Message::GestureList(GestureEvent::Chosen { index, pointer }) => {
                // A pointer choice takes keyboard focus.
                if pointer {
                    ctx.focus().focus(focus("gestures"));
                } else {
                    ctx.reveal_focused_selection();
                }
                self.update(Message::GestureChosen(index), ctx)
            }
            Message::GestureField(message) => self.apply_gesture_field(message, ctx),

            Message::ChooseGestureChoice { slot, choice } => {
                self.request_gesture_choice(slot, choice, ctx)
            }
            Message::RemoveGesture(slot) => self.remove_gesture(slot, ctx),
            Message::RequestReplace => {
                if let Some(selection) = &self.selection {
                    self.events
                        .push(EditorEvent::ReplaceInvalidAction(selection.slot.kind));
                }
                Task::none()
            }
            Message::RequestRemove => {
                if self
                    .selection
                    .as_ref()
                    .and_then(|selection| selection.child)
                    .is_some()
                {
                    self.events.push(EditorEvent::RemoveContainerChild);
                    return Task::none();
                }
                let empty_container = self.draft.as_ref().is_some_and(|draft| {
                    builtin_action(draft, ctx.deck().plugins().catalog.as_ref())
                        .and_then(|action| action.children.as_ref())
                        .is_some()
                        && route_children(draft).is_empty()
                });
                if empty_container {
                    return self.remove_control(ctx);
                }
                if !ctx.prefs().confirm_control_removal
                    && self.selection.as_ref().is_some_and(|selection| {
                        matches!(selection.slot.kind, SlotKind::Key | SlotKind::Dial)
                    })
                {
                    return self.remove_control(ctx);
                }
                self.open_confirmation(Confirmation::RemoveControl, ctx);
                Task::none()
            }
            Message::RequestDuplicate => {
                if self
                    .selection
                    .as_ref()
                    .and_then(|selection| selection.child)
                    .is_some()
                {
                    self.events.push(EditorEvent::DuplicateContainerChild);
                }
                Task::none()
            }
            Message::ShowInAudioDesk => {
                if let Some((channel_id, mix_id)) = self.audio_target_ids() {
                    self.events
                        .push(EditorEvent::ShowInAudioDesk { channel_id, mix_id });
                }
                Task::none()
            }
            Message::LiveConfiguration(request) => {
                match &request {
                    inspector::Request::Open(_) => self.live_configuration_requested = true,
                    inspector::Request::Close => self.live_configuration_requested = false,
                    inspector::Request::Retarget(_)
                    | inspector::Request::Retry
                    | inspector::Request::Present => {}
                }
                ctx.live_configuration(request);
                Task::none()
            }
            Message::ConfirmCancel => {
                if let Some((entry, _)) = self.confirm.take() {
                    ctx.close_overlay_quietly(entry);
                }
                Task::none()
            }
            Message::ConfirmAccept => self.confirm_accept(ctx),
            Message::ConfigurePlugin => self.configure_plugin(ctx),
            Message::TitleEdited(title) => {
                if let Ok(title) = myxstream_ipc::dto::deck::layout::StateText::new(title) {
                    self.update_selected_state(|state| state.title = Some(title));
                    return self.mark_edited(true, ctx);
                }
                Task::none()
            }
            Message::TitleCommitted => self.mark_edited(false, ctx),
            Message::ResetAppearance(section) => {
                let Some(default) = self.default_state(ctx) else {
                    return Task::none();
                };
                self.update_selected_state(|state| match section {
                    AppearanceSection::Text => {
                        state.show_title = default.show_title;
                        state.show_readout = default.show_readout;
                        state.alignment = default.alignment;
                        state.font_family = default.font_family;
                        state.font_size = default.font_size;
                        state.bold = default.bold;
                        state.italic = default.italic;
                        state.colour = default.colour;
                    }
                    AppearanceSection::Icon => {
                        state.image = default.image;
                        state.show_image = default.show_image;
                        state.image_scale = default.image_scale;
                        state.image_offset_x = default.image_offset_x;
                        state.image_offset_y = default.image_offset_y;
                    }
                    AppearanceSection::Face => {
                        state.background_colour =
                            Some(myxstream_core::values::FaceBackground::Themed);
                        state.inherit_background = default.inherit_background;
                    }
                });
                self.reset_appearance_settings(section, ctx);
                self.mark_edited(false, ctx)
            }
            Message::ToggleTitle(value) => {
                self.update_selected_state(|state| state.show_title = Some(value));
                self.mark_edited(false, ctx)
            }
            Message::ToggleImage(value) => {
                self.update_selected_state(|state| {
                    state.show_image = (!value).then_some(false);
                });
                self.mark_edited(false, ctx)
            }
            Message::ToggleReadout(value) => {
                self.update_selected_state(|state| {
                    state.show_readout = (!value).then_some(false);
                });
                self.mark_edited(false, ctx)
            }
            Message::Alignment(value) => {
                let alignment = match value.as_str() {
                    "top" => TitleAlignment::Top,
                    "bottom" => TitleAlignment::Bottom,
                    _ => TitleAlignment::Middle,
                };
                self.update_selected_state(|state| state.alignment = Some(alignment));
                self.mark_edited(false, ctx)
            }
            Message::Font(value) => {
                let family = match value.as_str() {
                    "serif" => FontFamily::Serif,
                    "mono" => FontFamily::Mono,
                    _ => FontFamily::Sans,
                };
                self.update_selected_state(|state| state.font_family = Some(family));
                self.mark_edited(false, ctx)
            }
            Message::FontSize(value) => {
                let value = bounded_integer(value, 6, 64);
                if let Some(size) = FontSize::new(value) {
                    self.update_selected_state(|state| state.font_size = Some(size));
                    return self.mark_edited(false, ctx);
                }
                Task::none()
            }
            Message::ToggleBold(value) => {
                self.update_selected_state(|state| state.bold = Some(value));
                self.mark_edited(false, ctx)
            }
            Message::ToggleItalic(value) => {
                self.update_selected_state(|state| state.italic = Some(value));
                self.mark_edited(false, ctx)
            }
            Message::ImageScale(value) => {
                let minimum = if self
                    .draft
                    .as_ref()
                    .is_some_and(|draft| draft.controller == Controller::Keypad)
                {
                    10
                } else {
                    1
                };
                let value = bounded_integer(value, minimum, 200);
                if let Some(scale) = ImageScale::new(value) {
                    self.update_selected_state(|state| state.image_scale = Some(scale));
                    return self.mark_edited(false, ctx);
                }
                Task::none()
            }
            Message::ImageOffsetX(value) => {
                let value = bounded_integer(value, -100, 100);
                if let Some(offset) = ImageOffset::new(value) {
                    self.update_selected_state(|state| state.image_offset_x = Some(offset));
                    return self.mark_edited(false, ctx);
                }
                Task::none()
            }
            Message::ImageOffsetY(value) => {
                let value = bounded_integer(value, -100, 100);
                if let Some(offset) = ImageOffset::new(value) {
                    self.update_selected_state(|state| state.image_offset_y = Some(offset));
                    return self.mark_edited(false, ctx);
                }
                Task::none()
            }
            Message::ToggleInheritBackground(value) => {
                if self.face_background_value(ctx.deck().plugins().catalog.as_ref()) != "plate" {
                    return Task::none();
                }
                self.update_selected_state(|state| {
                    state.inherit_background = value.then_some(true);
                });
                self.mark_edited(false, ctx)
            }
            Message::Field(message) => self.apply_field(message, ctx),
            Message::OpenColour(field) => {
                self.open_colour(field, ctx);
                Task::none()
            }
            Message::Colour(event) => self.colour_event(event, ctx),
            Message::OpenMenu(kind, anchor) => {
                self.open_menu(kind, anchor, ctx);
                Task::none()
            }
            Message::Menu(kind, event) => self.menu_event(kind, event, ctx),
            Message::OpenIcons => self.open_icons(ctx),
            Message::ChooseImage => {
                ctx.choose_file(FileDialogKind::ControlImage, None);
                Task::none()
            }
            Message::PasteImage => {
                let (Some(roots), Some(handle)) =
                    (ctx.roots().cloned(), ctx.deck().handle().cloned())
                else {
                    self.save = SaveState::Offline;
                    return Task::none();
                };
                // clone: the blocking clipboard task owns the platform seam.
                let clipboard = Arc::clone(&ctx.platform().clipboard);
                let identity = self.begin_import();
                Task::perform(
                    async move {
                        let bytes = tokio::task::spawn_blocking(move || {
                            crate::platform::clipboard::clipboard_png(clipboard.as_ref())
                        })
                        .await
                        .map_err(|error| error.to_string())?
                        .map_err(|error| error.text().to_owned())?;
                        crate::links::scratch::with_staged_png(&roots, &bytes, |path| async move {
                            handle
                                .call::<AssetImport>(PathParams { path })
                                .await
                                .map(|result| result.asset.parts().asset.as_str().to_owned())
                                .map_err(|error| deck_error_text(&error))
                        })
                        .await
                        .map_err(|error| error.to_string())?
                    },
                    move |result| Message::ImageImported { identity, result },
                )
            }
            Message::Icons(event) => {
                let effects = self.icons.update(event);
                let task = self.icon_effects(effects, ctx);
                self.sync_icon_confirm(ctx);
                task
            }
            Message::Sound(event) => self.sound_event(event, ctx),
            Message::SoundPreviewed(result) => {
                if let Err(error) = result
                    && let Some(sound) = &mut self.sound
                {
                    sound.state.preview_failed(error);
                    ctx.announce("Sound preview unavailable.");
                }
                Task::none()
            }
            Message::IconRows(pack, result) => {
                match result {
                    Ok(rows) => {
                        let bundled = self.icons.packs().iter().any(|candidate| {
                            candidate.id == pack && candidate.source == PackSource::Bundled
                        });
                        self.library_names.merge(
                            rows.iter()
                                .map(|row| (row.reference.as_str(), row.name.as_str())),
                            bundled,
                        );
                        let effects = self.icons.set_pack_icons(&pack, rows);
                        return self.icon_effects(effects, ctx);
                    }
                    Err(error) => self.icons.set_pack_error(&pack, error),
                }
                Task::none()
            }
            Message::IconPreview {
                pack,
                generation,
                index,
                preview,
            } => {
                self.icons.insert_preview(&pack, generation, index, preview);
                Task::none()
            }
            Message::LibraryNames(read, result) => {
                match result {
                    Ok(rows) => self.library_names.read(read, rows),
                    Err(_) => self.library_names.failed(read),
                }
                Task::none()
            }
            Message::IconPackImported(result) => {
                self.icons.set_busy(false);
                match result {
                    Ok(pack) => {
                        if let Some(handle) = ctx.deck().handle() {
                            let _queued = handle.load_icon_packs();
                        }
                        // The pack's rows join the library: names are read again.
                        self.library_names.forget();
                        let names = self.read_library_names(ctx);
                        let effects = self.icons.reveal_pack(&pack);
                        Task::batch([self.icon_effects(effects, ctx), names])
                    }
                    Err(error) => {
                        self.icons.set_status(error);
                        Task::none()
                    }
                }
            }
            Message::IconPackRemoved(result) => {
                self.icons.set_busy(false);
                match result {
                    Ok(_) => {
                        if let Some(handle) = ctx.deck().handle() {
                            let _queued = handle.load_icon_packs();
                        }
                        // The pack's rows leave the library: names are read again.
                        self.library_names.forget();
                        self.library_names.clear();
                        return self.read_library_names(ctx);
                    }
                    Err(error) => self.icons.set_status(error),
                }
                Task::none()
            }
            Message::Route(message) => self.route_event(message, ctx),
            Message::CommitDue(generation) => self.commit(generation, ctx),
            Message::PreviewDue(generation) => {
                let command_probe = if self.command_probe_generation == Some(generation) {
                    self.command_probe_generation = None;
                    self.probe_command_paths(generation, ctx)
                } else {
                    Task::none()
                };
                if self.mount_preview_generation == Some(generation) {
                    self.mount_preview_generation = None;
                    if self.live_face_shows_selected_state() {
                        return command_probe;
                    }
                }
                Task::batch([command_probe, self.preview(generation, ctx)])
            }
            Message::Previewed(generation, result) => {
                if generation == self.generation {
                    match result {
                        Ok((face, title_size_limit)) => {
                            self.native_title_limit = NativeTitleLimit::Known(title_size_limit);
                            if self.live_preview_wait.is_some()
                                || !self.host_face_is_selected_preview()
                                || self.host_live_face.is_none()
                            {
                                self.preview_face = face;
                                self.preview_error = false;
                            }
                        }
                        Err(error) => {
                            self.preview_error = true;
                            if !matches!(self.save, SaveState::Invalid(_) | SaveState::Conflict) {
                                self.save = SaveState::Error(error);
                            }
                        }
                    }
                }
                Task::none()
            }
            Message::CommandPathsProbed {
                generation,
                executable,
                start_in,
                result,
            } => {
                if generation == self.generation
                    && self.command_path_values().as_ref() == Some(&(executable, start_in))
                {
                    let mut notes = BTreeMap::new();
                    if let Ok(statuses) = result {
                        let executable_note = match statuses.executable {
                            CommandPathStatus::Missing => Some("No file at this path."),
                            CommandPathStatus::NotExecutable => {
                                Some("This file cannot be run as a program.")
                            }
                            CommandPathStatus::Directory => {
                                Some("This is a folder, not a program.")
                            }
                            CommandPathStatus::Empty
                            | CommandPathStatus::Invalid
                            | CommandPathStatus::NotDirectory
                            | CommandPathStatus::Ready => None,
                        };
                        if let Some(note) = executable_note {
                            notes.insert("executable".to_owned(), note.to_owned());
                        }
                        let start_note = match statuses.start_in {
                            CommandPathStatus::Missing => Some("No folder at this path."),
                            CommandPathStatus::NotDirectory => Some("This is not a folder."),
                            CommandPathStatus::Empty
                            | CommandPathStatus::Invalid
                            | CommandPathStatus::NotExecutable
                            | CommandPathStatus::Directory
                            | CommandPathStatus::Ready => None,
                        };
                        if let Some(note) = start_note {
                            notes.insert("startIn".to_owned(), note.to_owned());
                        }
                    }
                    self.fields.set_notes(notes);
                }
                Task::none()
            }
            Message::OptionPreviews(identity, result) => {
                // A failed request keeps the placeholders: the labels are
                // the contract, the previews are help. It is not
                // held, so the next open asks again.
                if result.is_err() && self.option_previews_asked.as_ref() == Some(&identity) {
                    self.option_previews_asked = None;
                }
                if let Ok(reply) = result {
                    let field = if let Some(child_id) = identity.child.as_ref() {
                        self.draft
                            .as_ref()
                            .and_then(|draft| {
                                route_children(draft)
                                    .iter()
                                    .find(|child| child.id.as_ref() == Some(child_id))
                            })
                            .and_then(|child| {
                                builtin_for_action(
                                    &child.action,
                                    ctx.deck().plugins().catalog.as_ref(),
                                )
                            })
                            .and_then(|action| {
                                action.settings.schema().fields().iter().find(|field| {
                                    field.key.as_deref() == Some(identity.key.as_str())
                                })
                            })
                    } else {
                        editor_schema(self.draft.as_ref(), ctx.deck().plugins().catalog.as_ref())
                            .and_then(|schema| {
                                schema.fields().iter().find(|field| {
                                    field.key.as_deref() == Some(identity.key.as_str())
                                })
                            })
                    };
                    let options = field.map(|field| {
                        field
                            .options
                            .iter()
                            // clone: the values outlive the catalogue borrow.
                            .map(|option| option.value.clone())
                            .collect::<Vec<_>>()
                    });
                    if let Some(options) = options {
                        self.option_previews_arrived(identity, &options, reply);
                    }
                }
                Task::none()
            }
            Message::Thumbnail(generation, index, result) => {
                if self.thumbnails == Some(generation)
                    && let Some(face) = self.thumbnail_faces.get_mut(index)
                {
                    *face = result.ok().flatten().map(Arc::new);
                    self.refresh_editor_projections(ctx);
                }
                Task::none()
            }
            Message::Written {
                connection,
                key,
                generation,
                result,
            } => {
                let identity = self
                    .submitted
                    .iter()
                    .find(|submitted| {
                        submitted.generation == generation && submitted.identity.key == key
                    })
                    // clone: completion mutates the submitted queue while this handler retains its routing identity.
                    .map(|submitted| submitted.identity.clone());
                let shown_reply = identity.as_ref().is_some_and(|identity| {
                    generation == self.generation
                        && identity.generation == generation
                        && self.selection.as_ref().is_some_and(|selection| {
                            write_key(selection) == identity.key
                                && selection.child == identity.child
                        })
                        && self.selected_index == identity.state
                });
                let departed = identity.is_some()
                    && self
                        .departed_through
                        .is_some_and(|departed| generation <= departed);
                if shown_reply {
                    self.draft_commit_pending = false;
                }
                let revision = match &result {
                    Ok(result) => {
                        let revision = result.head.catalog_revision;
                        self.acknowledge_submitted(generation, revision, result.changed);
                        if identity.is_some()
                            && let Some(selection) = &mut self.selection
                        {
                            selection.revision = selection.revision.max(revision);
                        }
                        if let Some(connection) = connection {
                            // clone: navigation can use the reply before the subscription echoes it.
                            ctx.deck()
                                .remember_editor_reply(connection, (**result).clone()); // clone: the accepted result remains available to this form.
                        }
                        Some(revision)
                    }
                    Err(_) => None,
                };
                let dispatch = if !shown_reply
                    && identity.is_some()
                    && !departed
                    && matches!(&result, Err(WriteFailure::Invalid { .. }))
                {
                    self.submitted.retain(|edit| edit.generation != generation);
                    self.writes.complete_refused(&key)
                } else {
                    self.writes.complete(&key, revision)
                };
                if let Some(dispatch) = dispatch {
                    let Some(handle) = ctx.deck().handle().cloned() else {
                        self.writes.clear();
                        self.save = SaveState::Offline;
                        return Task::none();
                    };
                    let (task, submitted) = send_live_edit(&handle, dispatch);
                    if submitted.generation >= self.form_generation
                        && self.selection.as_ref().is_some_and(|selection| {
                            write_key(selection) == key
                                && selection.child == submitted.identity.child
                        })
                    {
                        if let (Some(selection), Some(revision)) = (&mut self.selection, revision) {
                            selection.revision = selection.revision.max(revision);
                        }
                        if submitted.generation == self.generation {
                            self.save = SaveState::Saving;
                        }
                        self.submitted.push(submitted);
                    }
                    return task;
                }
                match result {
                    Ok(result) => {
                        let changed = result.changed;
                        let confirmation = (generation == self.generation && changed)
                            .then(|| self.pending_container_confirmation.take())
                            .flatten();
                        if shown_reply {
                            if let Some(field) = identity
                                .as_ref()
                                .and_then(|identity| identity.field.as_ref())
                            {
                                self.fields.remove_validation_error(field);
                            }
                            // The revision this edit produced.
                            if let Some(wait) = &mut self.live_preview_wait {
                                wait.edit_revision = Some(result.revision);
                            }
                            if self.edit_face_arrived() {
                                self.finish_live_preview_wait();
                            }
                            self.dirty = false;
                            if let Some(confirmation) = confirmation {
                                self.events
                                    .push(EditorEvent::ContainerConfirmation(confirmation));
                            }
                            self.save = if self.submitted.is_empty() {
                                SaveState::Clean
                            } else {
                                SaveState::AwaitingEcho
                            };
                            if self.close_after_write {
                                return self.close(ctx);
                            } else if self.remove_after_write {
                                self.remove_after_write = false;
                                return self.remove_control(ctx);
                            }
                            return Task::none();
                        }
                        if identity.is_some() && self.save == SaveState::Saving {
                            self.save = if self.dirty {
                                SaveState::Editing
                            } else if self.submitted.is_empty() {
                                SaveState::Clean
                            } else {
                                SaveState::AwaitingEcho
                            };
                        }
                    }
                    Err(failure) => {
                        if departed {
                            return self.reload_departed_form(ctx);
                        }
                        if !shown_reply {
                            // The old form has been left. Its refusal must not
                            // bring back the draft, move focus or show a toast.
                            return Task::none();
                        }
                        if self.close_after_write && matches!(failure, WriteFailure::Invalid { .. })
                        {
                            return self.close(ctx);
                        }
                        self.pending_container_confirmation = None;
                        self.submitted.clear();
                        self.finish_live_preview_wait();
                        self.close_after_write = false;
                        self.remove_after_write = false;
                        self.save = match failure {
                            // A revision conflict offers Reload Saved, as a conflict seen on the
                            // model would.
                            WriteFailure::Conflict => {
                                self.conflict = true;
                                if let Some(handle) = ctx.deck().handle()
                                    && !handle.reload(crate::links::deck::Read::Authoring)
                                {
                                    tracing::debug!(
                                        "Control Desk command queue full; editor conflict refresh was not sent"
                                    );
                                }
                                SaveState::Conflict
                            }
                            WriteFailure::Invalid { sentence, field } => {
                                if let Some(field) = field {
                                    self.fields
                                        // clone: the error map owns the key and sentence while focus and save state retain them.
                                        .set_validation_error(field.clone(), sentence.clone());
                                    ctx.focus_text_input(myxstream_widgets::fields::field_focus(
                                        &field,
                                    ));
                                }
                                SaveState::Invalid(sentence)
                            }
                            WriteFailure::Failed(error) => SaveState::Error(error),
                        };
                    }
                }
                Task::none()
            }
            Message::Removed(result) => {
                self.removing = false;
                match result {
                    Ok(_) => {
                        let deck = ctx.deck();
                        let plugins = deck.plugins();
                        let confirmation = self.draft.as_ref().and_then(|draft| {
                            builtin_action(draft, plugins.catalog.as_ref())
                                .and_then(|action| action.children.as_ref())?;
                            let name = action_labels(
                                draft,
                                plugins.catalog.as_ref(),
                                &plugins.packages,
                                plugins.loaded,
                            )
                            .0;
                            Some(format!(
                                "Removed {name} from {} · Ctrl+Z undoes",
                                self.slot_label()
                            ))
                        });
                        let task = self.close(ctx);
                        if let Some(confirmation) = confirmation {
                            self.events
                                .push(EditorEvent::ContainerConfirmation(confirmation));
                        }
                        return task;
                    }
                    Err(WriteFailure::Conflict) => {
                        self.conflict = true;
                        if let Some(handle) = ctx.deck().handle()
                            && !handle.reload(crate::links::deck::Read::Authoring)
                        {
                            tracing::debug!(
                                "Control Desk command queue full; editor remove conflict refresh was not sent"
                            );
                        }
                        self.save = SaveState::Conflict;
                    }
                    Err(WriteFailure::Failed(error)) => {
                        self.save = SaveState::Error(error);
                    }
                    Err(WriteFailure::Invalid { sentence, .. }) => {
                        self.save = SaveState::Invalid(sentence);
                    }
                }
                Task::none()
            }
            Message::ImageImported {
                identity,
                result: _,
            } if identity != self.image_request_identity => Task::none(),
            Message::ImageImported { result, .. } => match result.inspect(|_| {
                self.import_save = None;
            }) {
                Ok(reference) => {
                    if let Ok(image) = myxstream_ipc::dto::deck::layout::StateImage::new(reference)
                    {
                        self.update_selected_state(|state| state.image = Some(image));
                        self.mark_edited(true, ctx)
                    } else {
                        self.save = SaveState::Error("The imported image was invalid".to_owned());
                        Task::none()
                    }
                }
                Err(error) => {
                    self.save = SaveState::Error(error);
                    Task::none()
                }
            },
            Message::ApplicationsLoaded(result) => {
                match result {
                    Ok((applications, browsers, ai_agents, ai_limits)) => {
                        self.sources.applications = applications;
                        self.sources.browsers = browsers;
                        self.sources.ai_agents = ai_agents;
                        self.sources.ai_limits = ai_limits;
                    }
                    Err(error) => {
                        tracing::warn!(
                            error = %error,
                            "Control editor desktop application list could not be loaded"
                        );
                    }
                }
                Task::none()
            }
            Message::PresetsLoaded(result) => {
                match result {
                    Ok(presets) => self.sources.hotkey_presets = presets,
                    Err(error) => {
                        tracing::warn!(
                            error = %error,
                            "Control editor hotkey preset list could not be loaded"
                        );
                    }
                }
                Task::none()
            }
            Message::Focus(id) => {
                self.fields.focus_changed(Some(&id));
                ctx.focus_text_input(id);
                Task::none()
            }
        }
    }

    fn view<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        let _ = ctx;
        let mut root = Semantics::new("XControlInspector", Role::Group);
        root.object_name = Some(ROOT_NAME.to_owned());
        SemanticWidget::new(root, Space::new()).into()
    }

    fn semantics_root(&self) -> &'static str {
        ROOT_NAME
    }

    #[expect(
        clippy::match_same_arms,
        clippy::too_many_lines,
        reason = "the accessibility route table is intentionally exhaustive"
    )]
    fn key(&mut self, route: KeyRoute, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if self.confirm.is_some() {
            return match route {
                KeyRoute::Escape => self.update(Message::ConfirmCancel, ctx),
                KeyRoute::Activate { target: id, .. } if id == focus("confirm.cancel") => {
                    self.update(Message::ConfirmCancel, ctx)
                }
                KeyRoute::Activate { target: id, .. } if id == focus("confirm.accept") => {
                    self.update(Message::ConfirmAccept, ctx)
                }
                KeyRoute::Mnemonic { letter: 'c', .. } => self.update(Message::ConfirmCancel, ctx),
                KeyRoute::Key { chord, .. }
                    if chord.modifiers.is_empty()
                        && matches!(&chord.key, Key::Character(value) if value.eq_ignore_ascii_case("c")) =>
                {
                    self.update(Message::ConfirmCancel, ctx)
                }
                KeyRoute::Key { chord, .. }
                    if chord.modifiers.is_empty()
                        && matches!(chord.key, Key::Named(Named::ArrowLeft)) =>
                {
                    ctx.focus_control(focus("confirm.cancel"));
                    Task::none()
                }
                KeyRoute::Key { chord, .. }
                    if chord.modifiers.is_empty()
                        && matches!(chord.key, Key::Named(Named::ArrowRight)) =>
                {
                    ctx.focus_control(focus("confirm.accept"));
                    Task::none()
                }
                _ => Task::none(),
            };
        }
        let escape = matches!(&route, KeyRoute::Escape)
            || matches!(&route, KeyRoute::Key { chord, .. } if chord.key == Key::Named(Named::Escape));
        if escape && ctx.focus().is_focused(&focus("title")) {
            if let Some(child) = self
                .selection
                .as_ref()
                .and_then(|selection| selection.child)
            {
                ctx.focus_control(FocusId(format!("containerTrayRow-{child}")));
            } else {
                ctx.focus_control(focus("tabs"));
            }
            return Task::none();
        }
        if self.fields.captures_keys(ctx.focus().focused()) {
            return Task::none();
        }
        // Escape in a container stage is Back.
        if escape && self.tray_open() && !ctx.focus().is_focused(&focus("title")) {
            self.events.push(EditorEvent::LeaveContainer);
            return Task::none();
        }
        if let Some((_, sheet)) = &self.route {
            let message = match &route {
                KeyRoute::Activate { target: id, .. } => sheet.activate(id),
                KeyRoute::SetValue { target, text } => sheet.set_value(target, text),
                _ => None,
            };
            if let Some(message) = message {
                return self.route_event(message, ctx);
            }
        }
        if let KeyRoute::Activate { target: id, .. } = &route {
            let messages = self.at_activation(id, ctx);
            if !messages.is_empty() {
                let tasks: Vec<_> = messages
                    .into_iter()
                    .map(|message| self.update(message, ctx))
                    .collect();
                return Task::batch(tasks);
            }
        }
        let field_route = match &route {
            KeyRoute::Activate { target, .. } => self.field_at_message(target, None, ctx),
            KeyRoute::SetValue { target, text } => {
                self.field_at_message(target, Some(text.as_str()), ctx)
            }
            _ => None,
        };
        if let Some((owner, message)) = field_route {
            return match owner {
                FieldOwner::Main => self.apply_field(message, ctx),
                FieldOwner::RouteChild => self.apply_route_field(message, ctx),
                FieldOwner::Gesture => self.apply_gesture_field(message, ctx),
            };
        }
        match route {
            KeyRoute::Escape if ctx.focus().is_focused(&focus("title")) => {
                ctx.focus_control(focus("tabs"));
                Task::none()
            }
            KeyRoute::Escape => {
                ctx.focus_text_input(FocusId("control.canvas".to_owned()));
                Task::none()
            }
            KeyRoute::Activate { target: id, .. } if id == focus("close") => {
                self.update(Message::Close, ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("container-child-back") => {
                self.update(Message::BackToContainer, ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("retry") => {
                self.update(Message::Retry, ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("reload") => {
                self.update(Message::Reload, ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("show-title") => {
                let next = !self
                    .selected_state()
                    .and_then(|s| s.show_title)
                    .unwrap_or(true);
                self.update(Message::ToggleTitle(next), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("reset-text") => {
                self.update(Message::ResetAppearance(AppearanceSection::Text), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("reset-icon") => {
                self.update(Message::ResetAppearance(AppearanceSection::Icon), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("reset-face") => {
                self.update(Message::ResetAppearance(AppearanceSection::Face), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("show-icon") => {
                let next = !self
                    .selected_state()
                    .and_then(|s| s.show_image)
                    .unwrap_or(true);
                self.update(Message::ToggleImage(next), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("show-readout") => {
                let next = !self
                    .selected_state()
                    .and_then(|s| s.show_readout)
                    .unwrap_or(true);
                self.update(Message::ToggleReadout(next), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("text-colour") => {
                self.update(Message::OpenColour(ColourField::Foreground), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus(MenuKind::Background.opener()) => {
                self.update(Message::OpenMenu(MenuKind::Background, None), ctx)
            }
            KeyRoute::Activate { target: id, .. }
                if id == focus(MenuKind::PlateColour.opener()) =>
            {
                self.update(Message::OpenMenu(MenuKind::PlateColour, None), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus(MenuKind::Icon.opener()) => {
                self.update(Message::OpenMenu(MenuKind::Icon, None), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus(MenuKind::Position.opener()) => {
                self.update(Message::OpenMenu(MenuKind::Position, None), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus(MenuKind::Font.opener()) => {
                self.update(Message::OpenMenu(MenuKind::Font, None), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus(MenuKind::DialMore.opener()) => {
                self.update(Message::OpenMenu(MenuKind::DialMore, None), ctx)
            }
            KeyRoute::Activate { target: id, .. }
                if id == focus(MenuKind::GestureDouble.opener()) =>
            {
                self.update(Message::OpenMenu(MenuKind::GestureDouble, None), ctx)
            }
            KeyRoute::Activate { target: id, .. }
                if id == focus(MenuKind::GestureHold.opener()) =>
            {
                self.update(Message::OpenMenu(MenuKind::GestureHold, None), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("dial-colour-picker.0") => {
                self.update(Message::OpenColour(ColourField::Foreground), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("bold") => {
                let next = !self.selected_state().and_then(|s| s.bold).unwrap_or(false);
                self.update(Message::ToggleBold(next), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("italic") => {
                let next = !self
                    .selected_state()
                    .and_then(|s| s.italic)
                    .unwrap_or(false);
                self.update(Message::ToggleItalic(next), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("inherit-background") => {
                let next = !self
                    .selected_state()
                    .and_then(|s| s.inherit_background)
                    .unwrap_or(false);
                self.update(Message::ToggleInheritBackground(next), ctx)
            }

            KeyRoute::Activate { target: id, .. } if id == focus("gesture.remove") => {
                self.update(Message::RemoveGesture(self.selected_gesture), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("configure-plugin") => {
                self.update(Message::ConfigurePlugin, ctx)
            }
            KeyRoute::Activate { target: id, .. }
                if id == FocusId(inspector::AREA_TEXT.to_owned()) =>
            {
                self.update(Message::LiveConfiguration(inspector::Request::Present), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("remove") => {
                self.update(Message::RequestRemove, ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("audio-desk") => {
                self.update(Message::ShowInAudioDesk, ctx)
            }
            KeyRoute::Activate { target: id, .. }
                if id == FocusId(inspector::AREA_CLOSE.to_owned()) =>
            {
                self.update(Message::LiveConfiguration(inspector::Request::Close), ctx)
            }
            KeyRoute::Activate { target: id, .. }
                if id == FocusId(inspector::AREA_RETRY.to_owned()) =>
            {
                self.update(Message::LiveConfiguration(inspector::Request::Retry), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("states") => {
                self.update(Message::StateChosen(self.selected_index), ctx)
            }
            KeyRoute::Activate { target: id, .. } if id == focus("gestures") => {
                let index = self
                    .gesture_list
                    .as_ref()
                    .and_then(|rows| {
                        rows.borrow_owner()
                            .rows
                            .iter()
                            .position(|row| row.gesture == self.selected_gesture)
                    })
                    .unwrap_or(0);
                self.update(Message::GestureChosen(index), ctx)
            }

            KeyRoute::SetValue { target, text } if target == focus("title") => {
                let edit = self.update(Message::TitleEdited(text), ctx);
                Task::batch([edit, self.update(Message::TitleCommitted, ctx)])
            }
            KeyRoute::SetValue { target, text } if target == focus("font-size") => {
                text.parse::<f64>().map_or_else(
                    |_| Task::none(),
                    |value| self.update(Message::FontSize(value), ctx),
                )
            }
            KeyRoute::SetValue { target, text } if target == focus("image-scale") => {
                text.parse::<f64>().map_or_else(
                    |_| Task::none(),
                    |value| self.update(Message::ImageScale(value), ctx),
                )
            }
            KeyRoute::Key { chord, .. } => match &chord.key {
                Key::Character(value) if !chord.modifiers.control() && !chord.modifiers.alt() => {
                    match value.as_str() {
                        "1" => self.update(Message::Tab("appearance".to_owned()), ctx),
                        "2" => self.update(Message::Tab("action".to_owned()), ctx),
                        _ => Task::none(),
                    }
                }
                Key::Named(Named::Escape) if ctx.focus().is_focused(&focus("title")) => {
                    ctx.focus_control(focus("tabs"));
                    Task::none()
                }
                Key::Named(Named::Escape) => {
                    ctx.focus_text_input(FocusId("control.canvas".to_owned()));
                    Task::none()
                }
                _ => Task::none(),
            },
            _ => Task::none(),
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the screen owns four related overlay projections"
    )]
    fn overlay<'a>(
        &'a self,
        entry: &OverlayEntry,
        ctx: &ViewCtx<'a>,
    ) -> Option<OverlayContent<'a, Message>> {
        if let Some((confirm_entry, confirmation)) = &self.confirm
            && confirm_entry == &entry.id
        {
            let (category, heading, body, affirmative, destructive) = match confirmation {
                Confirmation::DirtySelect(_) => (
                    "UNSAVED CHANGES",
                    "Discard unsaved form?".to_owned(),
                    "The current form has unsaved changes. Discard them to edit another control? Your saved control and live device are unchanged.",
                    "Discard",
                    false,
                ),
                Confirmation::Gesture { .. } => {
                    let (double, hold) = self.draft.as_ref().map_or((false, false), |draft| {
                        draft.gestures.as_ref().map_or((false, false), |gestures| {
                            (
                                matches!(
                                    gestures.double_press.as_ref(),
                                    Some(StoredGesture::Action(_))
                                ),
                                matches!(gestures.hold.as_ref(), Some(StoredGesture::Action(_))),
                            )
                        })
                    });
                    let heading = match (double, hold) {
                        (true, false) => "Double press action will be removed",
                        (false, true) => "Hold action will be removed",
                        _ => "Double press and Hold actions will be removed",
                    };
                    let body = match (double, hold) {
                        (true, false) => "The Double press action will be removed.",
                        (false, true) => "The Hold action will be removed.",
                        _ => "Double press and Hold actions will be removed.",
                    };
                    (
                        "GESTURE CONFLICT",
                        heading.to_owned(),
                        body,
                        "Remove",
                        false,
                    )
                }
                Confirmation::RemoveControl => {
                    let children = self
                        .draft
                        .as_ref()
                        .map_or(0, |draft| route_children(draft).len());
                    let container = self.draft.as_ref().map(|draft| {
                        action_labels(
                            draft,
                            ctx.deck.plugins().catalog.as_ref(),
                            &ctx.deck.plugins().packages,
                            ctx.deck.plugins().loaded,
                        )
                        .0
                    });
                    let heading = if children > 0 {
                        format!(
                            "Remove {} and its {children} {} from {}?",
                            container.unwrap_or("container"),
                            if children == 1 { "action" } else { "actions" },
                            self.slot_label(),
                        )
                    } else if self.selection.is_some() {
                        format!("Remove {}?", self.slot_label())
                    } else {
                        "Remove control?".to_owned()
                    };
                    (
                        "CONTROL",
                        heading,
                        "Remove this control from the live layout? The GUI and device update together.",
                        "Remove",
                        true,
                    )
                }
            };
            let cancel_id = focus("confirm.cancel");
            let accept_id = focus("confirm.accept");
            let accept = OmButton::new(affirmative, ctx.skin)
                .variant(if destructive {
                    ButtonVariant::Danger
                } else {
                    ButtonVariant::Primary
                })
                // clone: focus styling borrows the id after the widget takes its own copy.
                .focus(accept_id.clone(), ctx.focus.is_focused(&accept_id))
                .ring_visible(ctx.focus.shows_ring(&accept_id))
                .on_press(Message::ConfirmAccept);
            let body = OmText::new(body, ctx.skin)
                .wrap(myxstream_widgets::text::Wrap::Word)
                .width(Length::Fill)
                .object_name("controlEditorConfirmBody");
            let actions: [Element<'a, Message>; 2] = [
                OmButton::new("Cancel", ctx.skin)
                    .mnemonic("c")
                    .variant(ButtonVariant::Outline)
                    .object_name("controlEditorConfirmCancel")
                    // clone: focus styling borrows the id after the widget takes its own copy.
                    .focus(cancel_id.clone(), ctx.focus.is_focused(&cancel_id))
                    .ring_visible(ctx.focus.shows_ring(&cancel_id))
                    .on_press(Message::ConfirmCancel)
                    .into(),
                accept.into(),
            ];
            let frame: Element<'a, Message> = OmDialog::standard_named(
                body,
                Some(category),
                heading,
                "controlEditorConfirmHeading",
                ctx.skin,
            )
            .footer(OmDialog::standard_footer_named(
                None::<&'static str>,
                "controlEditorConfirmHint",
                actions,
                ctx.skin,
            ))
            .on_dismiss(|_| Message::ConfirmCancel)
            .width(CONFIRM_WIDTH)
            .object_name("controlEditorConfirmation")
            .into();
            return Some(
                OverlayContent::new(frame, Placement::Centered)
                    .backdrop(OmScrim::new(ctx.skin).object_name("controlEditorConfirmScrim")),
            );
        }
        if let Some(menu) = &self.menu
            && menu.entry == entry.id
        {
            let kind = menu.kind;
            let rows = self.menu_rows_for(
                kind,
                ctx.clipboard_has_image,
                ctx.deck.plugins().catalog.as_ref(),
            );
            let available = Rectangle::new(iced::Point::ORIGIN, ctx.window_size);
            let mut widget = OmMenu::new(rows, &menu.state, ctx.skin, available)
                .width(match (kind, menu.anchor) {
                    (
                        MenuKind::Position
                        | MenuKind::Font
                        | MenuKind::Background
                        | MenuKind::PlateColour
                        | MenuKind::GestureDouble
                        | MenuKind::GestureHold,
                        Some(anchor),
                    ) => OmSelect::<Message>::menu_width(anchor),
                    _ => ICON_MENU_WIDTH,
                })
                .accessible_name(match kind {
                    MenuKind::Icon => "Icon",
                    MenuKind::Position => "Title position",
                    MenuKind::Font => "Title font",
                    MenuKind::Background => "Background",
                    MenuKind::PlateColour => "Plate colour",
                    MenuKind::DialMore => "More",
                    MenuKind::GestureDouble => "Double press",
                    MenuKind::GestureHold => "Hold",
                })
                .object_name(kind.object_name())
                .owner(focus(kind.opener()))
                .on_event(move |event| Message::Menu(kind, event));
            if let Some(anchor) = menu.anchor {
                widget = widget.anchor(anchor);
            }
            if let Some(selected) = self.menu_selected(kind, ctx.deck.plugins().catalog.as_ref()) {
                widget = widget.selected_value(selected);
            }
            return Some(OverlayContent::new(
                Element::from(widget),
                Placement::At(iced::Point::ORIGIN),
            ));
        }
        if self.field_entry.as_ref() == Some(&entry.id) {
            let available = iced::Rectangle::new(iced::Point::ORIGIN, ctx.window_size);
            if let Some((_, route)) = &self.route
                && route.fields.menu().is_some()
                && let Some(child) = self
                    .draft
                    .as_ref()
                    .and_then(|draft| route_children(draft).get(route.selected))
                && let Some(schema) =
                    builtin_for_action(&child.action, ctx.deck.plugins().catalog.as_ref())
                        .map(|action| action.settings.schema())
                && let Some(menu) = schema_form::menu(
                    schema,
                    &route.canonical,
                    child.controller,
                    Surface::Child,
                    &self.sources,
                    &route.fields,
                    ctx.skin,
                    available,
                )
            {
                return Some(OverlayContent::new(
                    menu.map(|message| Message::Route(RouteMessage::Field(message))),
                    Placement::At(iced::Point::ORIGIN),
                ));
            }
            if self.gesture_fields.menu().is_some()
                && let Some(child) = gesture_action(self.draft.as_ref(), self.selected_gesture)
                && let Some(schema) =
                    builtin_for_action(&child.action, ctx.deck.plugins().catalog.as_ref())
                        .map(|action| action.settings.schema())
                && let Some(menu) = schema_form::menu(
                    schema,
                    &self.gesture_canonical,
                    child.controller,
                    Surface::Child,
                    &self.sources,
                    &self.gesture_fields,
                    ctx.skin,
                    available,
                )
            {
                return Some(OverlayContent::new(
                    menu.map(Message::GestureField),
                    Placement::At(iced::Point::ORIGIN),
                ));
            }
            if let Some(draft) = &self.draft
                && let Some(schema) =
                    editor_schema(Some(draft), ctx.deck.plugins().catalog.as_ref())
                && let Some(menu) = schema_form::menu(
                    schema,
                    &self.canonical,
                    draft.controller,
                    Surface::Editor,
                    &self.sources,
                    &self.fields,
                    ctx.skin,
                    available,
                )
            {
                return Some(OverlayContent::new(
                    menu.map(Message::Field),
                    Placement::At(iced::Point::ORIGIN),
                ));
            }
            return None;
        }
        if let Some((colour_entry, picker)) = &self.colour
            && colour_entry == &entry.id
        {
            let theme = self
                .sources
                .deck_theme
                .as_ref()
                .unwrap_or_else(|| myxstream_artwork::DeckTheme::neutral_ref());
            let dialog: Element<'a, ColourEvent> =
                XColourPicker::new(picker, ctx.skin, &theme.keys, self.sources.neutral_palette)
                    .focused(ctx.focus.focused(), ctx.focus.ring().show(true))
                    .into_dialog()
                    .into();
            let dialog = dialog.map(Message::Colour);
            return Some(
                OverlayContent::new(dialog, Placement::Centered)
                    .backdrop(OmScrim::new(ctx.skin).object_name("colourPickerScrim")),
            );
        }

        if self.icon_confirm.as_ref() == Some(&entry.id) {
            let dialog = XKeyIconLibrary::new(&self.icons, ctx.skin).remove_dialog()?;
            let frame: Element<'a, IconLibraryEvent> = dialog.into();
            return Some(
                OverlayContent::new(frame.map(Message::Icons), Placement::Centered)
                    .backdrop(OmScrim::new(ctx.skin).object_name("iconPackRemoveScrim")),
            );
        }
        if self.icon_entry.as_ref() == Some(&entry.id) {
            let frame: Element<'a, IconLibraryEvent> = XKeyIconLibrary::new(&self.icons, ctx.skin)
                .focused(ctx.focus.focused(), ctx.focus.ring().show(true))
                .into_dialog()
                .into();
            return Some(
                OverlayContent::new(frame.map(Message::Icons), Placement::Centered)
                    .backdrop(OmScrim::new(ctx.skin).object_name("iconLibraryScrim")),
            );
        }
        if self
            .sound
            .as_ref()
            .is_some_and(|sound| sound.entry == entry.id)
        {
            let sound = self.sound.as_ref()?;
            let frame: Element<'a, SoundEvent> =
                XSoundLibrary::new(&sound.state, ctx.skin, &self.tree_icons)
                    .focused(ctx.focus.focused(), ctx.focus.ring().show(true))
                    .into_dialog()
                    .into();
            return Some(
                OverlayContent::new(frame.map(Message::Sound), Placement::Centered)
                    .backdrop(OmScrim::new(ctx.skin).object_name("soundLibraryScrim")),
            );
        }
        None
    }

    fn overlay_dismissed(
        &mut self,
        entry: &EntryId,
        _reason: DismissReason,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.confirm.as_ref().is_some_and(|(id, _)| id == entry) {
            self.confirm = None;
            return Task::none();
        }
        if self
            .sound
            .as_ref()
            .is_some_and(|sound| &sound.entry == entry)
        {
            return self.take_sound_session(ctx, false).1;
        }
        if self.colour.as_ref().is_some_and(|(id, _)| id == entry) {
            self.colour = None;
        }
        if self.menu.as_ref().is_some_and(|menu| &menu.entry == entry) {
            self.menu = None;
        }
        if self.route.as_ref().is_some_and(|(id, _)| id == entry) {
            self.route = None;
        }
        if self.icon_confirm.as_ref() == Some(entry) {
            self.icon_confirm = None;
            let _effects = self.icons.update(IconLibraryEvent::CancelRemove);
        }
        if self.icon_entry.as_ref() == Some(entry) {
            self.icon_entry = None;
            self.icons.close();
        }
        if self.field_entry.as_ref() == Some(entry) {
            self.field_entry = None;
            if let Some((_, route)) = &mut self.route
                && route.fields.menu().is_some()
                && let Some(child) = self
                    .draft
                    .as_ref()
                    .and_then(|draft| route_children(draft).get(route.selected))
                && let Some(schema) =
                    builtin_for_action(&child.action, ctx.deck().plugins().catalog.as_ref())
                        .map(|action| action.settings.schema())
            {
                let _outputs = route.fields.update(
                    FieldMsg::MenuClose,
                    schema,
                    &route.canonical,
                    &self.sources,
                );
            } else if self.gesture_fields.menu().is_some()
                && let Some(child) = gesture_action(self.draft.as_ref(), self.selected_gesture)
                && let Some(schema) =
                    builtin_for_action(&child.action, ctx.deck().plugins().catalog.as_ref())
                        .map(|action| action.settings.schema())
            {
                let _outputs = self.gesture_fields.update(
                    FieldMsg::MenuClose,
                    schema,
                    &self.gesture_canonical,
                    &self.sources,
                );
            } else if let Some(draft) = &self.draft
                && let Some(schema) =
                    editor_schema(Some(draft), ctx.deck().plugins().catalog.as_ref())
            {
                let _outputs =
                    self.fields
                        .update(FieldMsg::MenuClose, schema, &self.canonical, &self.sources);
            }
        }
        Task::none()
    }

    fn file_chosen(
        &mut self,
        kind: FileDialogKind,
        path: Option<std::path::PathBuf>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(path) = path else {
            self.sound_file_pending = false;
            self.field_file = None;
            return Task::none();
        };
        if self.sound_file_pending {
            self.sound_file_pending = false;
            let effects = self.sound.as_mut().map_or_else(Vec::new, |sound| {
                sound.state.set_file(path.to_string_lossy().into_owned())
            });
            return self.sound_effects(effects, ctx);
        }
        if let Some((owner, key)) = self.field_file.take() {
            let message = FieldMsg::Set(
                key,
                serde_json::Value::String(path.to_string_lossy().into_owned()),
            );
            return match owner {
                FieldOwner::Main => self.apply_field(message, ctx),
                FieldOwner::RouteChild => self.apply_route_field(message, ctx),
                FieldOwner::Gesture => self.apply_gesture_field(message, ctx),
            };
        }
        let Some(handle) = ctx.deck().handle().cloned() else {
            self.save = SaveState::Offline;
            return Task::none();
        };
        if kind == FileDialogKind::IconPack {
            self.icons.set_busy(true);
            return Task::perform(
                async move {
                    let path = crate::links::scratch::client_path_for_read(&path)
                        .await
                        .map_err(|error| error.to_string())?;
                    let result = handle
                        .call_long::<PackImport>(PathParams { path })
                        .await
                        .map_err(|error| deck_error_text(&error))?;
                    Ok(result.pack.parts().id.as_str().to_owned())
                },
                Message::IconPackImported,
            );
        }
        if kind != FileDialogKind::ControlImage {
            return Task::none();
        }
        let identity = self.begin_import();
        Task::perform(
            async move {
                let path = crate::links::scratch::client_path_for_read(&path)
                    .await
                    .map_err(|error| error.to_string())?;
                let result = handle
                    .call::<AssetImport>(PathParams { path })
                    .await
                    .map_err(|error| deck_error_text(&error))?;
                Ok(result.asset.parts().asset.as_str().to_owned())
            },
            move |result| Message::ImageImported { identity, result },
        )
    }

    fn on_quit(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        ctx.live_configuration(inspector::Request::Close);
        Task::none()
    }
}
