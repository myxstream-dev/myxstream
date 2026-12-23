//! State, preview, thumbnail and live-edit projection methods.

use std::collections::BTreeSet;

use myxstream_actions::schema::{FieldTab, FieldZone};

use super::{
    ActionCatalog, BoundedVec, ControlInput, ControlSet, Controller, DeckLinkState, Duration,
    EditOp, FaceImage, FaceRead, GestureChoiceSpec, GesturesSpec, JsonObject, KEY_PREVIEW_DELAY,
    LIVE_WAIT_BOUND, LiveEditOp, LivePreviewWait, Message, OptionPreviews, Patch, PreviewIdentity,
    PreviewKeyParams, PreviewOptions, PreviewOptionsParams, ProbeCommandPaths,
    ProbeCommandPathsParams, QueuedEdit, Revision, RootCtx, SaveState, ScreenDue, SettingKey,
    Settings, SlotKind, State, StateIndex, StateInput, StoredGesture, TEXT_COMMIT_DELAY, Tab, Task,
    TitleAlignment, View, WriteIdentity, builtin_action, category_glyph_role, category_role,
    deck_error_text, editor_schema, effective_states, glyph_id, load_library_names,
    option_preview_native, plugin_action, plugin_action_for_ref, preview_key_details,
    preview_key_face, route_children, schema_form, send_live_edit, stored_settings,
    update_route_child, write_key,
};

use crate::screens::control_editor::AppearanceSection;

impl State {
    /// Restore every manifest setting owned by one Appearance zone. Disabled
    /// fields participate because reset is a section operation, not an edit
    /// of only the controls which happen to be enabled now.
    pub(in crate::screens::control_editor) fn reset_appearance_settings(
        &mut self,
        section: AppearanceSection,
        ctx: &mut RootCtx<'_>,
    ) {
        let Some(draft) = self.draft.as_ref() else {
            return;
        };
        let child = self
            .selection
            .as_ref()
            .and_then(|selection| selection.child)
            .and_then(|index| {
                route_children(draft)
                    .get(index)
                    .map(|child| (index, child.controller))
            });
        let controller = child.map_or(draft.controller, |(_, controller)| controller);
        let catalog = ctx.deck().plugins().catalog.as_ref();
        let schema = match child {
            Some(_) => self
                .shown_action(catalog)
                .map(|action| action.settings.schema()),
            None => editor_schema(Some(draft), catalog),
        };
        let Some(schema) = schema else { return };
        let zone = match section {
            AppearanceSection::Text => FieldZone::Text,
            AppearanceSection::Icon => FieldZone::Icon,
            AppearanceSection::Face => FieldZone::Face,
        };
        let unzoned_belongs_here = match controller {
            Controller::Keypad => section == AppearanceSection::Icon,
            Controller::Encoder | Controller::Neo => section == AppearanceSection::Face,
        };
        let defaults = schema.defaults(controller);
        let keys: Vec<String> = schema
            .fields_for(controller, myxstream_actions::schema::Surface::Editor)
            .into_iter()
            .filter(|field| {
                field.tab == FieldTab::Appearance
                    && (field.zone == Some(zone) || unzoned_belongs_here && field.zone.is_none())
            })
            .flat_map(|field| field.stored_keys().map(str::to_owned))
            .collect();
        // clone: reset validation must not mutate the accepted canonical map.
        let mut candidate = child
            .and_then(|_| {
                self.route
                    .as_ref()
                    // clone: the reset candidate owns the selected member's canonical settings.
                    .map(|(_, route)| route.canonical.clone())
            })
            // clone: a top-level reset owns the control's canonical settings.
            .unwrap_or_else(|| self.canonical.clone());
        for key in keys {
            if let Some(value) = defaults.get(&key) {
                // clone: the candidate owns values borrowed from schema defaults.
                candidate.insert(key, value.clone());
            } else {
                candidate.remove(&key);
            }
        }
        let candidate = serde_json::Value::Object(candidate);
        match JsonObject::try_from(&candidate) {
            Ok(settings) => {
                let serde_json::Value::Object(candidate) = candidate else {
                    return;
                };
                if let Some((index, _)) = child {
                    if let Some((_, route)) = &mut self.route {
                        route.canonical = candidate;
                    }
                    update_route_child(&mut self.draft, index, |child| {
                        child.settings = Some(settings);
                    });
                } else {
                    self.canonical = candidate;
                    if let Some(draft) = &mut self.draft {
                        draft.settings = Some(settings);
                    }
                }
            }
            Err(error) => {
                self.save = SaveState::Invalid(error.to_string());
            }
        }
    }

    pub(in crate::screens::control_editor) fn command_path_values(
        &self,
    ) -> Option<(String, String)> {
        if !self.canonical.contains_key("executable") || !self.canonical.contains_key("startIn") {
            return None;
        }
        let value = |key: &str| {
            self.fields
                .draft(key)
                .or_else(|| self.canonical.get(key).and_then(serde_json::Value::as_str))
                .unwrap_or("")
                .to_owned()
        };
        Some((value("executable"), value("startIn")))
    }

    pub(in crate::screens::control_editor) fn probe_command_paths(
        &self,
        generation: u64,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let (Some((executable, start_in)), Some(handle)) =
            (self.command_path_values(), ctx.deck().handle().cloned())
        else {
            return Task::none();
        };
        let (Ok(executable_text), Ok(start_in_text)) = (
            myxstream_ipc::types::Text::<4096, 0, 16_384>::new(executable.as_str()),
            myxstream_ipc::types::Text::<4096, 0, 16_384>::new(start_in.as_str()),
        ) else {
            return Task::none();
        };
        Task::perform(
            async move {
                handle
                    .call::<ProbeCommandPaths>(ProbeCommandPathsParams {
                        executable: executable_text,
                        start_in: start_in_text,
                    })
                    .await
                    .map_err(|error| deck_error_text(&error))
            },
            move |result| Message::CommandPathsProbed {
                generation,
                executable,
                start_in,
                result,
            },
        )
    }

    /// The rail's row count: the effective states the stored control holds
    /// (a surplus stored state is kept and not shown).
    pub(in crate::screens::control_editor) fn state_count(&self) -> usize {
        self.rail_projection
            .as_ref()
            .map_or(0, |projection| projection.borrow_owner().rows.len())
    }

    /// The state rail shows with two or more effective states, unless the
    /// face contract reads no image.
    pub(in crate::screens::control_editor) fn rail_visible(&self) -> bool {
        self.state_count() >= 2 && self.reads(FaceRead::Image)
    }

    /// Whether the edited face reads an L1 field: always without a face
    /// contract.
    pub(in crate::screens::control_editor) fn reads(&self, read: FaceRead) -> bool {
        self.face_reads
            .as_ref()
            .is_none_or(|reads| reads.contains(&read))
    }

    /// No face contract: every L1 appearance field shows.
    pub(in crate::screens::control_editor) const fn full_appearance(&self) -> bool {
        self.face_reads.is_none()
    }

    /// Whether the control holds a stored gesture action or a choice its
    /// action does not declare in that slot, the only cases with a Gestures
    /// block.
    pub(in crate::screens::control_editor) fn gestures_block(&self) -> bool {
        self.gesture_list
            .as_ref()
            .is_some_and(|rows| rows.borrow_owner().rows.len() > 1)
    }

    pub(in crate::screens::control_editor) fn footer_text(&self) -> String {
        match &self.save {
            SaveState::Invalid(_) => "Invalid".to_owned(),
            SaveState::Conflict => "Conflict".to_owned(),
            SaveState::Editing => "Editing…".to_owned(),
            SaveState::Saving => "Saving…".to_owned(),
            SaveState::AwaitingEcho => "Awaiting echo…".to_owned(),
            SaveState::Offline => "Offline".to_owned(),
            SaveState::Error(error) => format!("Error · {error}"),
            SaveState::Clean => self.unconfigured_hint.clone().unwrap_or_default(), // clone: the footer owns the cached hint.
        }
    }

    /// The state the deck shows for the selected slot (`liveKeyStateIndex`,
    /// from the live faces).
    pub(super) fn live_state(&self, deck: &DeckLinkState) -> Option<usize> {
        let selection = self.selection.as_ref()?;
        deck.model()
            .faces
            .get(&selection.device)?
            .slots
            .iter()
            .find(|slot| {
                let slot = slot.parts();
                slot.kind == selection.slot.kind
                    && i64::try_from(slot.index.get()).ok() == Some(selection.slot.index.get())
            })
            .and_then(|slot| slot.parts().state_index)
            .map(|state| usize::from(state.get()))
    }

    /// An edit's authored raster waits for its own face: one composed at or
    /// after the edit's revision. Faces of older
    /// compositions keep arriving while deckd applies the edit (a ticking
    /// clock, a decode finishing), and none of them ends the wait; the
    /// backstop does, 400 ms after the echo.
    pub(crate) fn set_host_live_face_at(
        &mut self,
        face: Option<FaceImage>,
        revision: Option<Revision>,
    ) {
        let waiting = self.live_preview_wait.is_some();
        // Below the floor (or without a revision while a
        // floor stands) the face counts as absent everywhere, so no reader
        // (`StateChosen`, `Previewed`, a remount) can show it.
        let face = face.filter(|_| self.above_floor(revision));
        if !waiting && self.host_face_is_selected_preview() && face.is_some() {
            self.preview_face.clone_from(&face);
            self.preview_error = false;
        }
        self.host_live_face = face;
        self.host_face_revision = revision;
        if waiting && self.edit_face_arrived() {
            self.finish_live_preview_wait();
        }
    }

    /// The edit's own echo: its revision (until the reply gives the exact
    /// one) and the 400 ms backstop.
    pub(super) fn edit_echoed(&mut self, echoed: Option<Revision>, ctx: &mut RootCtx<'_>) {
        // An echo arriving while the form is dirty is an
        // earlier write's; the wait ends on the later write's reply or echo.
        let dirty = self.dirty;
        if let Some(wait) = &mut self.live_preview_wait
            && !wait.echo_received
            && !dirty
        {
            wait.echo_received = true;
            if wait.edit_revision.is_none() {
                wait.edit_revision = echoed;
            }
            let at = ctx.now();
            wait.echo_at = Some(at);
            ctx.schedule(at + LIVE_WAIT_BOUND, ScreenDue::EditorLiveWaitBound);
        }
        if self.edit_face_arrived() {
            self.finish_live_preview_wait();
        }
    }

    /// deckd went away: a floor or a wait from before
    /// the restart means nothing after it, whatever order the events arrive.
    pub(crate) fn deck_disconnected(&mut self) {
        self.face_floor = None;
        self.live_preview_wait = None;
        self.submitted.clear();
        self.library_names.forget();
    }

    /// Whether a face composed at `revision` may show: always without a
    /// floor; with one, only at or above it.
    pub(in crate::screens::control_editor) fn above_floor(
        &self,
        revision: Option<Revision>,
    ) -> bool {
        self.face_floor
            .is_none_or(|floor| revision.is_some_and(|composed| composed >= floor))
    }

    /// Whether the host face is the edit's own: composed at or after it.
    pub(in crate::screens::control_editor) fn edit_face_arrived(&self) -> bool {
        self.host_live_face.is_some()
            && self
                .live_preview_wait
                .as_ref()
                .and_then(|wait| wait.edit_revision)
                .zip(self.host_face_revision)
                .is_some_and(|(edit, composed)| composed >= edit)
    }

    /// Whether the form's fields take input. A write in flight ("Saving…")
    /// leaves them enabled, so a held stepper's repeats or a quick second edit
    /// never fade the form; the write queue sends
    /// an edit made meanwhile after the write in flight. A removal in flight,
    /// or a close or removal waiting for a write, disables them: an edit then
    /// would be discarded or would hold the close back.
    pub(in crate::screens::control_editor) const fn form_enabled(&self) -> bool {
        !(self.removing || self.close_after_write || self.remove_after_write)
    }

    /// Whether the slot's live face shows the selected state. Never for a
    /// Dial Stack member: the slot shows the stack's active member, so a
    /// member's face is always asked of the provider
    /// (`appearance.member`).
    pub(in crate::screens::control_editor) fn selected_state_is_live(&self) -> bool {
        self.selected_member().is_none() && self.selected_index == self.last_live.unwrap_or(0)
    }

    /// Whether the host-supplied raster is exactly the selected preview.
    /// For an ordinary control this is its live selected state; for every
    /// contained action it is the state-free `previewContained` tile.
    pub(in crate::screens::control_editor) fn host_face_is_selected_preview(&self) -> bool {
        self.selection
            .as_ref()
            .is_some_and(|selection| selection.child.is_some())
            || self.selected_state_is_live()
    }

    /// The Dial Stack member the editor shows: a stage child of a bank.
    pub(super) fn selected_member(&self) -> Option<usize> {
        let index = self.selection.as_ref()?.child?;
        matches!(self.draft.as_ref()?.dial_bank, Patch::Set(_)).then_some(index)
    }

    /// Whether the host's live face is the selected state's preview: the
    /// selected state is live and the face has arrived.
    pub(in crate::screens::control_editor) fn live_face_shows_selected_state(&self) -> bool {
        self.host_face_is_selected_preview() && self.host_live_face.is_some()
    }

    pub(in crate::screens::control_editor) fn finish_live_preview_wait(&mut self) {
        self.live_preview_wait = None;
        // An absent live face leaves the authored raster up.
        if self.host_face_is_selected_preview() && self.host_live_face.is_some() {
            self.preview_face.clone_from(&self.host_live_face);
            self.preview_error = false;
        }
    }

    /// A pending image import no longer belongs to the form: its reply is
    /// dropped, and the "Saving…" it showed gives way to what it replaced.
    pub(in crate::screens::control_editor) fn invalidate_import(&mut self) {
        self.image_request_identity = self.image_request_identity.wrapping_add(1);
        if let Some(previous) = self.import_save.take()
            && self.save == SaveState::Saving
        {
            self.save = previous;
        }
    }

    /// Starts an image import: the reply must carry this identity.
    pub(in crate::screens::control_editor) fn begin_import(&mut self) -> u64 {
        self.invalidate_import();
        self.import_save = Some(std::mem::replace(&mut self.save, SaveState::Saving));
        self.image_request_identity
    }

    /// "Key n" / "Dial n" for the selected slot.
    pub(in crate::screens::control_editor) fn slot_label(&self) -> String {
        self.selection
            .as_ref()
            .map_or_else(String::new, |selection| {
                let noun = match selection.slot.kind {
                    SlotKind::Key => "Key",
                    SlotKind::Dial => "Dial",
                    SlotKind::Infobar => return "Infobar".to_owned(),
                };
                format!("{noun} {}", selection.slot.index.get().saturating_add(1))
            })
    }

    /// The chosen audio target's display name (`targetName`).
    pub(in crate::screens::control_editor) fn target_name(&self) -> Option<&str> {
        let (channel_id, mix_id) = self.audio_target_ids()?;
        self.sources
            .targets
            .iter()
            .find(|target| target.channel_id == channel_id && target.mix_id == mix_id)
            .map(|target| target.name.as_str())
    }

    pub(in crate::screens::control_editor) fn audio_target_ids(
        &self,
    ) -> Option<(Option<String>, Option<String>)> {
        let target = self.canonical.get("target")?.as_object()?;
        let kind = target.get("kind")?.as_str()?;
        if !matches!(kind, "input" | "output" | "mix") {
            return None;
        }
        let channel_id = target
            .get("channelId")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let mix_id = target
            .get("mixId")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        Some((channel_id, mix_id))
    }

    pub(in crate::screens::control_editor) fn selected_state(&self) -> Option<&StateInput> {
        if let Some(child) = self
            .selection
            .as_ref()
            .and_then(|selection| selection.child)
        {
            return self
                .draft
                .as_ref()
                .and_then(|draft| route_children(draft).get(child))?
                .states
                .as_ref()?
                .as_slice()
                .get(self.selected_index);
        }
        self.draft
            .as_ref()?
            .states
            .as_ref()?
            .as_slice()
            .get(self.selected_index)
    }

    pub(in crate::screens::control_editor) fn update_selected_state(
        &mut self,
        change: impl FnOnce(&mut StateInput),
    ) -> bool {
        if let Some(child) = self
            .selection
            .as_ref()
            .and_then(|selection| selection.child)
        {
            return update_route_child(&mut self.draft, child, |child| {
                let Some(states) = child.states.take() else {
                    return;
                };
                let mut states = states.into_vec();
                if let Some(state) = states.get_mut(self.selected_index) {
                    change(state);
                }
                child.states = BoundedVec::new(states).ok();
            });
        }
        let Some(states) = self.draft.as_mut().and_then(|draft| draft.states.take()) else {
            return false;
        };
        let mut states = states.into_vec();
        let changed = if let Some(state) = states.get_mut(self.selected_index) {
            change(state);
            true
        } else {
            false
        };
        if let Some(draft) = &mut self.draft {
            draft.states = BoundedVec::new(states).ok();
        }
        changed
    }

    pub(super) fn choose_gesture_choice(
        &mut self,
        slot: usize,
        choice_id: &str,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let choice = self
            .draft
            .as_ref()
            .and_then(|draft| builtin_action(draft, ctx.deck().plugins().catalog.as_ref()))
            .and_then(|action| {
                let choices = action.gestures.choices();
                match slot {
                    1 => choices.double.iter(),
                    2 => choices.hold.iter(),
                    _ => return None,
                }
                .find(|choice| choice.id == choice_id)
                // clone: the manifest choice must outlive the immutable catalogue borrow.
                .cloned()
            });
        let Some(choice) = choice else {
            return Task::none();
        };
        let Some(draft) = &mut self.draft else {
            return Task::none();
        };
        let mut settings = stored_settings(draft);
        settings.extend(choice.settings);
        let Ok(settings) = JsonObject::try_from(&serde_json::Value::Object(settings)) else {
            self.save = SaveState::Invalid("Gesture settings are too large.".to_owned());
            return Task::none();
        };
        draft.settings = Some(settings);
        let gestures = draft.gestures.get_or_insert_with(GesturesSpec::default);
        let Ok(choice_name) = myxstream_ipc::dto::deck::layout::ChoiceName::new(choice.id) else {
            return Task::none();
        };
        let stored = StoredGesture::Choice(GestureChoiceSpec {
            choice: choice_name,
            settings: None,
        });
        match slot {
            1 => gestures.double_press = Some(stored),
            2 => gestures.hold = Some(stored),
            _ => return Task::none(),
        }
        self.refresh_form(ctx);
        self.mark_edited(false, ctx)
    }

    pub(in crate::screens::control_editor) fn remove_gesture(
        &mut self,
        slot: usize,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let selected_choice = self.draft.as_ref().and_then(|draft| {
            let gestures = draft.gestures.as_ref()?;
            let gesture = match slot {
                1 => gestures.double_press.as_ref(),
                2 => gestures.hold.as_ref(),
                _ => None,
            }?;
            match gesture {
                StoredGesture::Choice(choice) => Some(choice.choice.as_str().to_owned()),
                StoredGesture::Action(_) => None,
            }
        });
        let clear = selected_choice.as_deref().and_then(|selected| {
            self.draft
                .as_ref()
                .and_then(|draft| builtin_action(draft, ctx.deck().plugins().catalog.as_ref()))
                .and_then(|action| {
                    let choices = action.gestures.choices();
                    match slot {
                        1 => choices.double.iter(),
                        2 => choices.hold.iter(),
                        _ => return None,
                    }
                    .find(|choice| choice.id == selected)
                    // clone: the clear patch must outlive the immutable catalogue borrow.
                    .map(|choice| choice.clear.clone())
                })
        });
        let Some(draft) = &mut self.draft else {
            return Task::none();
        };
        if let Some(clear) = clear {
            let mut settings = stored_settings(draft);
            settings.extend(clear);
            let Ok(settings) = JsonObject::try_from(&serde_json::Value::Object(settings)) else {
                self.save = SaveState::Invalid("Gesture settings are too large.".to_owned());
                return Task::none();
            };
            draft.settings = Some(settings);
        }
        if let Some(gestures) = &mut draft.gestures {
            match slot {
                1 => gestures.double_press = None,
                2 => gestures.hold = None,
                _ => return Task::none(),
            }
        }
        // `clearGesture` returns to Press.
        self.selected_gesture = 0;
        self.refresh_form(ctx);
        self.mark_edited(false, ctx)
    }

    pub(in crate::screens::control_editor) fn mark_edited(
        &mut self,
        delayed: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self
            .selection
            .as_ref()
            .is_some_and(|selection| selection.slot.kind == SlotKind::Key)
        {
            // A wait whose echo has arrived belongs to a finished write;
            // this edit starts its own.
            if self
                .live_preview_wait
                .as_ref()
                .is_some_and(|wait| wait.echo_received)
            {
                self.live_preview_wait = None;
            }
            let wait = self.live_preview_wait.get_or_insert(LivePreviewWait {
                edit_revision: None,
                echo_received: false,
                echo_at: None,
            });
            // An earlier write's reply named its revision; this edit's face
            // comes from a later one (final fix 2).
            wait.edit_revision = None;
        }
        self.dirty = true;
        self.save = if self.write_in_flight() {
            SaveState::Saving
        } else {
            SaveState::Editing
        };
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        ctx.schedule_editor_commit(
            if delayed {
                TEXT_COMMIT_DELAY
            } else {
                Duration::ZERO
            },
            generation,
        );
        ctx.schedule_editor_preview(KEY_PREVIEW_DELAY, generation);
        self.read_library_names(ctx)
    }

    pub(in crate::screens::control_editor) fn preview(
        &mut self,
        generation: u64,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if generation != self.generation {
            return Task::none();
        }
        // A contained action's face is its tile's, from the tray's
        // `previewContained`. `previewKey` and `previewPage`
        // draw the container's slot, so they would show the container's
        // face under the action's appearance (D1); every contained action,
        // including a Dial Stack member, keeps that one shared tile raster.
        if self
            .selection
            .as_ref()
            .is_some_and(|selection| selection.stage && selection.child.is_some())
        {
            return Task::none();
        }
        // Appearance previews the selected state, Action the live one.
        let index = if self.tab == Tab::Action {
            self.live_state(ctx.deck()).unwrap_or(0)
        } else {
            self.selected_index
        };
        let (Some(selection), Some(appearance), Some(handle)) = (
            self.selection.as_ref(),
            self.draft
                .as_ref()
                .and_then(|draft| draft.states.as_ref())
                .and_then(|states| states.as_slice().get(index))
                .cloned(),
            ctx.deck().handle().cloned(),
        ) else {
            return Task::none();
        };
        let mut tasks = Vec::new();
        if selection.slot.kind == SlotKind::Key
            && let Some(state_index) = u8::try_from(index).ok().and_then(StateIndex::new)
        {
            let params = PreviewKeyParams {
                // clone: the asynchronous preview request owns stable selection identifiers.
                device_id: selection.device.clone(),
                // clone: the asynchronous preview request owns stable selection identifiers.
                profile_id: selection.profile.clone(),
                // clone: the asynchronous preview request owns stable selection identifiers.
                page_id: selection.page.clone(),
                index: selection.slot.index,
                state_index,
                appearance: Some(appearance),
                source: Some(View::Committed),
            };
            tasks.push(Task::perform(
                preview_key_details(handle, params),
                move |result| Message::Previewed(generation, result),
            ));
        }
        tasks.push(self.request_thumbnails(ctx));
        Task::batch(tasks)
    }

    /// Asks deckd for every rail row's composed face, the rows' thumbnails
    /// once per edit generation, while the
    /// Appearance tab shows a key's rail in a layout that draws them. Each
    /// composes the draft state.
    pub(in crate::screens::control_editor) fn request_thumbnails(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.tab != Tab::Appearance
            || !self.rail_visible()
            || self.thumbnails == Some(self.generation)
        {
            return Task::none();
        }
        let (Some(selection), Some(states), Some(handle)) = (
            self.selection.as_ref(),
            self.draft.as_ref().and_then(|draft| draft.states.as_ref()),
            ctx.deck().handle(),
        ) else {
            return Task::none();
        };
        if selection.slot.kind != SlotKind::Key {
            return Task::none();
        }
        let generation = self.generation;
        let tasks: Vec<_> = states
            .as_slice()
            .iter()
            .take(self.state_count())
            .enumerate()
            .filter_map(|(index, state)| {
                let state_index = u8::try_from(index).ok().and_then(StateIndex::new)?;
                let params = PreviewKeyParams {
                    // clone: each request owns stable selection identifiers.
                    device_id: selection.device.clone(),
                    // clone: each request owns stable selection identifiers.
                    profile_id: selection.profile.clone(),
                    // clone: each request owns stable selection identifiers.
                    page_id: selection.page.clone(),
                    index: selection.slot.index,
                    state_index,
                    // clone: the request composes its own copy of the draft state.
                    appearance: Some(state.clone()),
                    source: Some(View::Committed),
                };
                Some(Task::perform(
                    // clone: every request owns a connection handle.
                    preview_key_face(handle.clone(), params),
                    move |result| Message::Thumbnail(generation, index, result),
                ))
            })
            .collect();
        self.thumbnails = Some(generation);
        Task::batch(tasks)
    }

    /// The selected state's original look: a
    /// built-in action's default for that state of its effective list (its
    /// glyph in the category colour, a glyph state at Position Bottom, as a
    /// placed control starts), or no user value at all for a plugin, whose
    /// runtime and manifest looks then show. Every other member is
    /// absent, so deckd stores its default.
    pub(in crate::screens::control_editor) fn default_state(
        &self,
        ctx: &mut RootCtx<'_>,
    ) -> Option<StateInput> {
        let catalog = ctx.deck().plugins().catalog.as_ref();
        if self.shown_action(catalog).is_none() {
            let draft = self.draft.as_ref()?;
            let plugin = self
                .selection
                .as_ref()
                .and_then(|selection| selection.child)
                .and_then(|index| route_children(draft).get(index))
                .and_then(|child| plugin_action_for_ref(&child.action, catalog))
                .or_else(|| plugin_action(draft, catalog));
            return plugin.map(|_| StateInput::default());
        }
        let image = self.default_image(self.selected_index, catalog);
        Some(StateInput {
            alignment: image.as_ref().map(|_| TitleAlignment::Bottom),
            image,
            ..StateInput::default()
        })
    }

    /// The image state `index` of a built-in starts with: its default glyph
    /// in the action's category colour, `glyph:<id>:<role>`. `None` for a
    /// plugin, whose default state has no user image, and for a state the
    /// manifest gives no glyph.
    pub(in crate::screens::control_editor) fn default_image(
        &self,
        index: usize,
        catalog: Option<&ActionCatalog>,
    ) -> Option<myxstream_ipc::dto::deck::layout::StateImage> {
        let action = self.shown_action(catalog)?;
        let settings = self
            .selection
            .as_ref()
            .and_then(|selection| selection.child)
            .and_then(|_| self.route.as_ref().map(|(_, route)| &route.canonical))
            .unwrap_or(&self.canonical);
        effective_states(action, settings)
            .0
            .get(index)
            .map(|state| state.image.as_str())
            .filter(|image| !image.is_empty())
            .zip(category_role(action, catalog))
            .and_then(|(image, role)| {
                myxstream_ipc::dto::deck::layout::StateImage::new(format!(
                    "glyph:{image}:{}",
                    category_glyph_role(role)
                ))
                .ok()
            })
    }

    /// Whether state `index` shows the image it started with: its stored
    /// image equals its default reference, compared as whole strings.
    pub(in crate::screens::control_editor) fn at_default_image(
        &self,
        index: usize,
        catalog: Option<&ActionCatalog>,
    ) -> bool {
        let draft = self.draft.as_ref();
        let selected_child = self
            .selection
            .as_ref()
            .and_then(|selection| selection.child);
        let stored = selected_child
            .and_then(|child| draft.and_then(|draft| route_children(draft).get(child)))
            .and_then(|child| child.states.as_ref())
            .or_else(|| {
                selected_child
                    .is_none()
                    .then(|| draft.and_then(|draft| draft.states.as_ref()))
                    .flatten()
            })
            .and_then(|states| states.as_slice().get(index))
            .and_then(|state| state.image.as_ref());
        stored.is_none_or(|stored| {
            if stored.as_str().is_empty() {
                let controller = self
                    .selection
                    .as_ref()
                    .and_then(|selection| selection.child)
                    .and_then(|index| {
                        self.draft
                            .as_ref()
                            .and_then(|draft| route_children(draft).get(index))
                    })
                    .map_or_else(
                        || self.draft.as_ref().map(|draft| draft.controller),
                        |child| Some(child.controller),
                    );
                return controller == Some(Controller::Keypad) && self.face_reads.is_some();
            }
            !myxstream_core::deck_geometry::is_chosen_image_reference(
                stored.as_str(),
                self.default_image(index, catalog)
                    .as_ref()
                    .map(myxstream_ipc::dto::deck::layout::StateImage::as_str),
            )
        })
    }

    /// Reads every library row's name once, when a state of the selected
    /// control shows an image other than its default: the Icon button then
    /// names a library image before the picker has opened.
    pub(in crate::screens::control_editor) fn read_library_names(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let (sources_known, bundled_packs) = ctx.deck().model().icon_packs.as_ref().map_or_else(
            || (false, BTreeSet::new()),
            |packs| {
                (
                    true,
                    packs
                        .iter()
                        .filter(|pack| {
                            pack.parts().source
                                == myxstream_ipc::dto::deck::asset::PackSource::Bundled
                        })
                        .map(|pack| pack.parts().id.as_str().to_owned())
                        .collect(),
                )
            },
        );
        self.library_names.observe_sources(sources_known);
        if !self.library_names.unread() {
            return Task::none();
        }
        let catalog = ctx.deck().plugins().catalog.as_ref();
        let chosen = self
            .draft
            .as_ref()
            .and_then(|draft| draft.states.as_ref())
            .is_some_and(|states| {
                states.as_slice().iter().enumerate().any(|(index, state)| {
                    state
                        .image
                        .as_ref()
                        .is_some_and(|image| !image.as_str().is_empty())
                        && !self.at_default_image(index, catalog)
                })
            });
        let Some(handle) = ctx.deck().handle().cloned().filter(|_| chosen) else {
            return Task::none();
        };
        if !sources_known {
            let _queued = handle.load_icon_packs();
        }
        let read = self.library_names.reading();
        Task::perform(load_library_names(handle, bundled_packs), move |result| {
            Message::LibraryNames(read, result)
        })
    }

    /// Keeps the draft's states in step with the action's effective state
    /// list after a settings edit, as deckd does on the write:
    /// a state still showing the previous list's default takes the new
    /// list's, keeping a colour role the user gave it; a longer list adds
    /// states with their default image and state 0's title, Show toggles,
    /// Position, font, size and style; a shorter one deletes none. A dial
    /// has deckd's one state drawn from the action icon, which no setting
    /// changes, and an empty default image is no image, as deckd stores it.
    pub(super) fn conform_states(&mut self, previous: &Settings, ctx: &mut RootCtx<'_>) {
        let catalog = ctx.deck().plugins().catalog.as_ref();
        let Some(draft) = self
            .draft
            .as_mut()
            .filter(|draft| draft.controller != Controller::Encoder)
        else {
            return;
        };
        let Some(action) = builtin_action(draft, catalog) else {
            return;
        };
        if action.state_alternatives.as_slice().is_empty() {
            return;
        }
        let Some(role) = category_role(action, catalog) else {
            return;
        };
        let role = category_glyph_role(role);
        let glyph = |image: &str, role: &str| {
            (!image.is_empty())
                .then(|| {
                    myxstream_ipc::dto::deck::layout::StateImage::new(format!(
                        "glyph:{image}:{role}"
                    ))
                    .ok()
                })
                .flatten()
        };
        let old = effective_states(action, previous).0;
        let new = effective_states(action, &self.canonical).0;
        let Some(states) = draft.states.take() else {
            return;
        };
        let mut states = states.into_vec();
        for ((state, old), new) in states.iter_mut().zip(old).zip(new) {
            let stored = state
                .image
                .as_ref()
                .map_or("", myxstream_ipc::dto::deck::layout::StateImage::as_str);
            if glyph_id(stored) == old.image.as_str() && old.image != new.image {
                let role = stored
                    .strip_prefix("glyph:")
                    .and_then(|rest| rest.split(':').nth(1))
                    .unwrap_or(role);
                state.image = glyph(new.image.as_str(), role);
            }
        }
        if let Some(template) = states.first().cloned() {
            // clone: the template stays the first state while copies are added.
            for default in new.iter().skip(states.len()) {
                states.push(StateInput {
                    // clone: the added state owns copies of state 0's text fields.
                    title: template.title.clone(),
                    show_title: template.show_title,
                    show_image: template.show_image,
                    show_readout: template.show_readout,
                    font_family: template.font_family,
                    font_size: template.font_size,
                    bold: template.bold,
                    italic: template.italic,
                    alignment: template.alignment,
                    image: glyph(default.image.as_str(), role),
                    ..StateInput::default()
                });
            }
        }
        draft.states = BoundedVec::new(states).ok();
    }

    /// `deck.authoring.previewOptions` for the edited slot's
    /// `key`, unless the previews held are for this slot, key and edit
    /// generation. The menu shows placeholders sized for the slot's face at
    /// once; deckd offline or a failed request leaves them (no error text).
    pub(super) fn request_option_previews(
        &mut self,
        key: String,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(selection) = self.selection.as_ref() else {
            return Task::none();
        };
        let child = selection.child.and_then(|index| {
            self.draft
                .as_ref()
                .and_then(|draft| route_children(draft).get(index))
                // clone: the request owns the selected child's stable wire identifier.
                .and_then(|child| child.id.clone())
        });
        if selection.child.is_some() && child.is_none() {
            return Task::none();
        }
        let identity = PreviewIdentity {
            slot: (
                // clone: the identity owns the slot it names.
                selection.device.clone(),
                // clone: the identity owns the slot it names.
                selection.profile.clone(),
                // clone: the identity owns the slot it names.
                selection.page.clone(),
                selection.slot.kind,
                selection.slot.index.get(),
            ),
            child,
            key,
            generation: self.generation,
        };
        // deckd's authoring of the slot's profile, as the model last merged it.
        let current = ctx
            .deck()
            .model()
            .authoring
            .get(&selection.device)
            .and_then(|view| view.profile_revision(&selection.profile));
        let held = self
            .option_previews_for
            .as_ref()
            .is_some_and(|(held, revision)| {
                *held == identity && current.is_none_or(|current| current <= *revision)
            })
            && self.sources.option_previews.contains_key(&identity.key);
        if held || self.option_previews_asked.as_ref() == Some(&identity) {
            return Task::none();
        }
        self.sources.option_previews.clear();
        self.option_previews_for = None;
        self.option_previews_asked = None;
        let Some(native) = option_preview_native(selection, ctx.deck()) else {
            return Task::none();
        };
        self.sources
            .option_previews
            // clone: the held previews and the request each name the field.
            .insert(identity.key.clone(), OptionPreviews::new(native));
        let (Some(handle), Ok(setting)) = (
            ctx.deck().handle().cloned(),
            SettingKey::new(identity.key.as_str()),
        ) else {
            return Task::none();
        };
        // clone: the reply is matched against the identity asked here.
        self.option_previews_asked = Some(identity.clone());
        let params = PreviewOptionsParams {
            // clone: the asynchronous request owns stable selection identifiers.
            device_id: selection.device.clone(),
            // clone: the asynchronous request owns stable selection identifiers.
            profile_id: selection.profile.clone(),
            // clone: the asynchronous request owns stable selection identifiers.
            page_id: selection.page.clone(),
            kind: selection.slot.kind,
            index: selection.slot.index,
            // clone: the request owns the selected contained action identity.
            child_id: identity.child.clone(),
            key: setting,
            source: Some(View::Committed),
        };
        Task::perform(
            async move {
                let result = handle
                    .call::<PreviewOptions>(params)
                    .await
                    .map_err(|error| deck_error_text(&error))?;
                let revision = result.revision;
                tokio::task::spawn_blocking(move || {
                    let faces = result
                        .previews
                        .into_vec()
                        .into_iter()
                        .map(|preview| {
                            preview.and_then(|image| {
                                FaceImage::decode(image.png(), image.to_wire()).ok()
                            })
                        })
                        .collect::<Vec<_>>();
                    (revision, faces)
                })
                .await
                .map_err(|error| error.to_string())
            },
            move |result| Message::OptionPreviews(identity, result),
        )
    }

    /// The previews of one `previewOptions` reply, matched to the declared
    /// options by position; they are held from now on with the reply's
    /// revision. A stale reply (another slot, key, edit or theme) is
    /// dropped.
    pub(in crate::screens::control_editor) fn option_previews_arrived(
        &mut self,
        identity: PreviewIdentity,
        options: &[serde_json::Value],
        (revision, faces): (Revision, Vec<Option<FaceImage>>),
    ) {
        if self.option_previews_asked.as_ref() != Some(&identity) {
            return;
        }
        self.option_previews_asked = None;
        let Some(previews) = self.sources.option_previews.get_mut(&identity.key) else {
            return;
        };
        for (value, face) in options.iter().zip(faces) {
            if let Some(face) = face {
                previews.insert(value, &face);
            }
        }
        self.option_previews_for = Some((identity, revision));
    }

    pub(in crate::screens::control_editor) fn commit(
        &mut self,
        generation: u64,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if let Some(error) = self.pending_field_refusal() {
            self.save = SaveState::Invalid(error.to_owned());
            return Task::none();
        }
        let (Some(selection), Some(draft)) = (&self.selection, &mut self.draft) else {
            return Task::none();
        };
        let key = write_key(selection);
        if generation != self.generation
            || self
                .submitted
                .iter()
                .any(|edit| edit.generation == generation)
            || self
                .writes
                .waiting(&key, |waiting| waiting.generation == generation)
        {
            return Task::none();
        }
        let deck = ctx.deck();
        let catalog = deck.plugins().catalog.as_ref();
        match validate_draft_settings(draft, catalog) {
            Ok(Some(canonical)) => self.canonical = canonical,
            Ok(None) => {}
            Err(error) => {
                self.save = SaveState::Invalid(error);
                self.close_after_write = false;
                self.remove_after_write = false;
                return Task::none();
            }
        }
        let Some(handle) = deck.handle().cloned() else {
            self.save = SaveState::Offline;
            self.close_after_write = false;
            self.remove_after_write = false;
            return Task::none();
        };
        // clone: validation consumes an owned wire value while the editable draft stays resident.
        let mut request = draft.clone();
        crate::screens::control_values::omit_unchanged(
            &mut request,
            [self.source_control.as_ref(), None],
            catalog,
        );
        let input = match ControlInput::new(request) {
            Ok(input) => input,
            Err(error) => {
                self.save = SaveState::Error(error.to_string());
                self.close_after_write = false;
                self.remove_after_write = false;
                return Task::none();
            }
        };
        let op = EditOp::ControlSet(ControlSet {
            // clone: the queued live edit owns its routing identifiers.
            profile_id: selection.profile.clone(),
            // clone: the queued live edit owns its routing identifiers.
            page_id: selection.page.clone(),
            kind: selection.slot.kind,
            index: selection.slot.index,
            control: input,
        });
        let Ok(op) = LiveEditOp::new(op) else {
            self.save = SaveState::Error("This edit cannot be applied live".to_owned());
            return Task::none();
        };
        self.save = SaveState::Saving;
        let field = self.last_committed_field.take();
        let queued = QueuedEdit {
            // clone: the queued live edit owns its device identifier.
            device_id: selection.device.clone(),
            op,
            generation,
            // clone: the queued write keeps the exact draft used to recognise its echo.
            submitted: draft.clone(),
            // clone: the refusal mapper and completion identity both retain the committed field.
            field: field.clone(),
            identity: WriteIdentity {
                // clone: the completion identity owns the form's queue key.
                key: key.clone(),
                generation,
                child: selection.child,
                state: self.selected_index,
                field,
            },
        };
        // Writes carry the current revision: the newer of the model's
        // catalogue revision and our last reply's.
        let revision = ctx
            .deck()
            .model()
            .authoring
            .get(&selection.device)
            .map_or(selection.revision, |view| {
                view.catalog_revision.max(selection.revision)
            });
        self.conflict = false;
        let Some(dispatch) = self.writes.queue(key, queued, revision) else {
            return Task::none();
        };
        let (task, submitted) = send_live_edit(&handle, dispatch);
        self.submitted.push(submitted);
        task
    }
}

fn validate_draft_settings(
    draft: &mut myxstream_ipc::dto::deck::layout::ControlSpec,
    catalog: Option<&ActionCatalog>,
) -> Result<Option<Settings>, String> {
    let Some(schema) = editor_schema(Some(draft), catalog) else {
        return Ok(None);
    };
    let canonical = schema_form::validate(schema, draft.controller, &stored_settings(draft))
        .map_err(|error| error.to_string())?;
    // clone: the submitted settings and the editor's canonical form both own their values.
    let value = serde_json::Value::Object(canonical.clone());
    draft.settings = Some(JsonObject::try_from(&value).map_err(|error| error.to_string())?);
    Ok(Some(canonical))
}

#[cfg(test)]
mod impl_tests;
