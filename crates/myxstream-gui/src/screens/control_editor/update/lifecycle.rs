//! Editor mounting, model synchronisation and form lifecycle methods.

use super::{
    ActionCatalog, BuiltinAction, ControlSpec, Controller, Duration, EditorEvent, EditorSelection,
    EntryId, FaceRead, FieldMsg, GestureRowVm, GestureVm, HotkeyPreset, KEY_PREVIEW_DELAY,
    ListDesktopApplications, ListHotkeyPresets, Message, NamedRow, NoParams, PageNumber, Patch,
    ROUTE_ID, Revision, RootCtx, SaveState, State, StateRailRowVm, StateRailVm, Tab, Task,
    action_labels, builtin_action, builtin_for_action, deck_error_text, double_press_note,
    editor_schema, effective_states, face_reads, focus, gesture_action, gesture_projection,
    hotkey_text, inspector, nested_settings, plugin_action_for_ref, route_child_row,
    route_children, route_sheet, same_parent_control, schema_form, secondary_gesture_rows,
    selected_control, state_names, state_rail_projection, stored_settings,
};
use crate::screens::control_editor::{NativeTitleLimit, containers::audio_targets};
use myxstream_ipc::dto::deck::common::DeviceId;

impl State {
    /// Instrument-only capture blockers owned by the live editor.
    #[cfg(feature = "instrument")]
    pub(crate) fn capture_pending(
        &self,
        inspector_state: inspector::EditorHostState,
    ) -> (usize, usize) {
        let replies = self.writes.pending_len()
            + usize::from(matches!(
                self.save,
                SaveState::Saving | SaveState::AwaitingEcho
            ))
            + self.submitted.len()
            + usize::from(self.import_save.is_some())
            + usize::from(self.icons.busy())
            + usize::from(
                self.live_configuration_requested
                    && matches!(
                        inspector_state,
                        inspector::EditorHostState::Closed | inspector::EditorHostState::Opening
                    ),
            );
        let queued = usize::from(self.close_after_write)
            + usize::from(self.remove_after_write)
            + self.events.len();
        (replies, queued)
    }

    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Current host selection, for the Control Desk's `EditorHost` bridge.
    #[must_use]
    pub const fn selection(&self) -> Option<&EditorSelection> {
        self.selection.as_ref()
    }

    /// Whether the mounted editor is the inline child panel owned by an
    /// open Control Desk container stage.
    #[must_use]
    pub fn stage_child_selected(&self) -> bool {
        self.selection
            .as_ref()
            .and_then(|selection| selection.child)
            .is_some()
    }

    /// Whether a Control Desk container tray is open for the mounted
    /// control. Every full Control Desk keeps the editor beside the canvas.
    #[must_use]
    pub fn tray_open(&self) -> bool {
        self.selection
            .as_ref()
            .is_some_and(|selection| selection.stage)
    }

    /// Whether `model` holds another control for the mounted slot than the
    /// editor last read: a write the host applied itself (a placement
    /// reply) that no deckd notification has announced yet.
    #[must_use]
    pub fn behind(&self, model: &crate::model::deck::DeckModel) -> bool {
        self.selection
            .as_ref()
            .is_some_and(|selection| selected_control(selection, model) != self.model_seen.as_ref())
    }

    /// Whether the Control Desk, rather than the standalone editor harness,
    /// owns this selection and therefore supplies the right dock.
    #[must_use]
    pub const fn dock_hosted(&self) -> bool {
        self.dock_hosted
    }

    #[must_use]
    pub const fn dirty(&self) -> bool {
        self.dirty
    }

    #[must_use]
    pub fn invalid(&self) -> bool {
        matches!(self.save, SaveState::Invalid(_))
    }

    /// The invalid field's validation message, while the form is invalid
    /// (the text of `controlEditorInvalidReason`).
    #[must_use]
    pub fn invalid_reason(&self) -> Option<&str> {
        match &self.save {
            SaveState::Invalid(reason) => Some(reason),
            _ => None,
        }
    }

    pub(in crate::screens::control_editor) fn write_in_flight(&self) -> bool {
        self.selection
            .as_ref()
            .is_some_and(|selection| self.writes.is_busy(&super::write_key(selection)))
    }

    pub(in crate::screens::control_editor) fn change_tab(
        &mut self,
        tab: Tab,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        self.tab = tab;
        if self
            .selection
            .as_ref()
            .is_some_and(|selection| selection.stage && selection.child.is_none())
            && let Some(control) = &self.source_control
        {
            self.container_tabs
                .insert(control.parts().id.clone(), self.tab); // clone: the per-control tab map owns its key.
        }
        if let Some((entry, _)) = self.colour.take() {
            ctx.close_overlay(entry);
        }
        if let Some(field) = self.fields.first_error_field() {
            ctx.focus_text_input(myxstream_widgets::fields::field_focus(field));
        }
        ctx.schedule_editor_preview(KEY_PREVIEW_DELAY, self.generation);
        self.request_thumbnails(ctx)
    }

    #[must_use]
    pub const fn tab(&self) -> Tab {
        self.tab
    }

    #[must_use]
    pub const fn save_state(&self) -> &SaveState {
        &self.save
    }

    /// Events waiting for the Control Desk host. Draining is explicit so a
    /// host can forward them in its own update without an app-level bus.
    pub fn take_events(&mut self) -> Vec<EditorEvent> {
        std::mem::take(&mut self.events)
    }

    pub(crate) fn has_field_draft(
        &self,
        id: &myxstream_widgets::focus::FocusId,
        catalogue: Option<&ActionCatalog>,
    ) -> bool {
        let Some(key) = id.0.strip_prefix("field.") else {
            return false;
        };
        let main = editor_schema(self.draft.as_ref(), catalogue)
            .is_some_and(|schema| self.fields.has_changed_draft(key, schema, &self.canonical));
        let route = self.route.as_ref().is_some_and(|(_, route)| {
            self.draft
                .as_ref()
                .and_then(|draft| route_children(draft).get(route.selected))
                .and_then(|child| builtin_for_action(&child.action, catalogue))
                .is_some_and(|action| {
                    route
                        .fields
                        .has_changed_draft(key, action.settings.schema(), &route.canonical)
                })
        });
        let gesture = gesture_action(self.draft.as_ref(), self.selected_gesture)
            .and_then(|child| builtin_for_action(&child.action, catalogue))
            .is_some_and(|action| {
                self.gesture_fields.has_changed_draft(
                    key,
                    action.settings.schema(),
                    &self.gesture_canonical,
                )
            });
        main || route || gesture
    }

    pub(crate) fn writes_pending_on(&self, device: Option<&DeviceId>) -> bool {
        device.is_some_and(|device| {
            let prefix = format!("{}:", device.as_str());
            self.writes.any_pending(|key| key.starts_with(&prefix))
        })
    }

    /// Drafts, a dispatched write and refused values can leave immediately.
    pub(crate) fn should_leave_immediately(&self) -> bool {
        self.departure_refused() || self.has_pending_draft_commit() || self.write_in_flight()
    }

    fn departure_refused(&self) -> bool {
        self.invalid() || self.pending_field_refusal().is_some()
    }

    pub(in crate::screens::control_editor) fn pending_field_refusal(&self) -> Option<&str> {
        [&self.fields, &self.gesture_fields]
            .into_iter()
            .chain(self.route.as_ref().map(|(_, route)| &route.fields))
            .find_map(|fields| {
                fields
                    .pending_editor_error()
                    .or_else(|| fields.pending_draft_error())
                    .or_else(|| fields.pending_validation_error())
            })
    }

    pub(in crate::screens::control_editor) fn finish_departing_drafts(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Option<Task<Message>> {
        if self.departure_refused() || self.conflict {
            return None;
        }
        if let Some(task) = self.flush_pending_drafts(ctx) {
            return Some(task);
        }
        self.dirty.then(|| self.commit(self.generation, ctx))
    }

    /// Finish the departing tab's edits. A valid local projection stays
    /// visible until the write and its echo arrive.
    pub(crate) fn leave_unsettled_form(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let commit = self.finish_departing_drafts(ctx).unwrap_or_else(Task::none);
        if self.departure_refused() {
            return Task::batch([commit, self.reload_departed_form(ctx)]);
        }
        if self.write_in_flight() {
            self.departed_through = Some(self.generation);
        }
        commit
    }

    pub(in crate::screens::control_editor) fn reload_departed_form(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        ctx.deck().project_editor_replies();
        let selected = self.selected_index;
        let sound = self.reload_from_model(ctx);
        if selected < self.state_count() {
            self.selected_index = selected;
            self.refresh_editor_projections(ctx);
        }
        ctx.schedule_editor_preview(KEY_PREVIEW_DELAY, self.generation);
        sound
    }

    /// Stage an ordinary dirty form through the desk's write and echo guard.
    pub(crate) fn flush_for_navigation(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        self.commit(self.generation, ctx)
    }

    /// Finish every field draft against its current owner and dispatch the
    /// old form once before navigation replaces it. `DraftDone` may already
    /// have arrived earlier in the same batch, so `draft_commit_pending`
    /// also carries a finished zero-delay write across that boundary.
    pub(in crate::screens::control_editor) fn flush_pending_drafts(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Option<Task<Message>> {
        let main = self.fields.pending_drafts();
        let route = self
            .route
            .as_ref()
            .map_or_else(Vec::new, |(_, route)| route.fields.pending_drafts());
        let gesture = self.gesture_fields.pending_drafts();
        if main.is_empty()
            && route.is_empty()
            && gesture.is_empty()
            && !self.draft_commit_pending
            && !self.fields.has_editor_error()
        {
            return None;
        }
        let mut tasks = Vec::new();
        for (key, text) in main {
            tasks.push(self.apply_field(FieldMsg::DraftDone(key, text), ctx));
        }
        for (key, text) in route {
            tasks.push(self.apply_route_field(FieldMsg::DraftDone(key, text), ctx));
        }
        for (key, text) in gesture {
            tasks.push(self.apply_gesture_field(FieldMsg::DraftDone(key, text), ctx));
        }
        let invalid_draft_remains = self.fields.has_editor_error()
            || !self.fields.pending_drafts().is_empty()
            || self
                .route
                .as_ref()
                .is_some_and(|(_, route)| !route.fields.pending_drafts().is_empty())
            || !self.gesture_fields.pending_drafts().is_empty();
        if invalid_draft_remains {
            let sentence = self
                .fields
                .pending_editor_error()
                .or_else(|| self.fields.pending_draft_error())
                .or_else(|| {
                    self.route
                        .as_ref()
                        .and_then(|(_, route)| route.fields.pending_draft_error())
                })
                .or_else(|| self.gesture_fields.pending_draft_error())
                .unwrap_or("The highlighted field is invalid.");
            self.save = SaveState::Invalid(sentence.to_owned());
            self.dirty = true;
            self.draft_commit_pending = false;
            return Some(Task::batch(tasks));
        }
        let dispatched = self
            .submitted
            .iter()
            .any(|submitted| submitted.generation == self.generation);
        if !dispatched {
            tasks.push(self.commit(self.generation, ctx));
        }
        self.draft_commit_pending = false;
        Some(Task::batch(tasks))
    }

    #[must_use]
    pub(crate) fn has_pending_draft_commit(&self) -> bool {
        self.draft_commit_pending
            || !self.fields.pending_drafts().is_empty()
            || self
                .route
                .as_ref()
                .is_some_and(|(_, route)| !route.fields.pending_drafts().is_empty())
            || !self.gesture_fields.pending_drafts().is_empty()
    }

    /// Mount a selected control from the current authoring mirror. The
    /// draft layout wins over the committed layout.
    ///
    /// Selecting a different control opens its Appearance tab; mounting the
    /// control already shown keeps the tab. The
    /// selected state's preview is asked for at once unless the host's live
    /// face already shows it: the selected state is the live one and that
    /// face is here.
    pub fn mount(
        &mut self,
        mut selection: EditorSelection,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let flush = (self.should_leave_immediately()
            && self.selection.as_ref() != Some(&selection))
        .then(|| self.finish_departing_drafts(ctx))
        .flatten();
        self.invalidate_import();
        if let Some(view) = ctx.deck().model().authoring.get(&selection.device) {
            selection.revision = view.catalog_revision;
        }
        let container_id = selection
            .stage
            .then(|| selected_control(&selection, ctx.deck().model()))
            .flatten()
            .map(|control| control.parts().id.clone()); // clone: editor state keeps the parent id after the model borrow ends.
        let shown = self.selection.as_ref();
        let same_parent = shown.is_some_and(|shown| same_parent_control(shown, &selection));
        let same_face_owner = shown.is_some_and(|shown| {
            shown.device == selection.device
                && shown.profile == selection.profile
                && shown.page == selection.page
                && shown.slot == selection.slot
                && shown.child == selection.child
        });
        let child_changed =
            shown.map(|shown| shown.child) != Some(selection.child) && selection.child.is_some();
        // The stage's child panel keeps its form in a hidden route state; the
        // parent never inherits it.
        let child_to_parent =
            shown.is_some_and(|shown| shown.child.is_some()) && selection.child.is_none();
        // Leaving the stage reselects the parent on Action, where its
        // `Open steps…` button lives.
        let leaving_stage =
            same_parent && shown.is_some_and(|shown| shown.stage) && !selection.stage;
        if !same_parent {
            self.tab = container_id
                .as_ref()
                .and_then(|id| self.container_tabs.get(id))
                .copied()
                .unwrap_or(Tab::Appearance);
        }
        if !same_parent || child_to_parent {
            self.route = None;
        }
        if leaving_stage {
            self.tab = Tab::Action;
        }
        if !same_face_owner {
            self.thumbnail_faces.clear();
            self.fields.clear_notes();
        }
        self.selection = Some(selection);
        self.host_live_face = None;
        self.host_face_revision = None;
        self.face_floor = None;
        let sound = self.reload_from_model(ctx);
        self.mount_stage_child(ctx);
        if !same_face_owner
            && (self.live_configuration_requested
                || ctx.inspector_state() != inspector::EditorHostState::Closed)
        {
            if let Some(target) = self.inspector_target(ctx) {
                ctx.live_configuration(inspector::Request::Retarget(target));
            } else {
                self.live_configuration_requested = false;
                ctx.live_configuration(inspector::Request::Close);
            }
        }
        if child_changed
            && let Some(controller) = self
                .selection
                .as_ref()
                .and_then(|selection| selection.child)
                .and_then(|index| {
                    self.draft.as_ref().and_then(|draft| {
                        route_children(draft)
                            .get(index)
                            .map(|child| child.controller)
                    })
                })
        {
            self.tab = if controller == Controller::Encoder {
                Tab::Appearance
            } else {
                Tab::Action
            };
        }
        self.last_live = self.live_state(ctx.deck());
        self.ensure_host(ctx);
        if !self.live_face_shows_selected_state() {
            self.mount_preview_generation = Some(self.generation);
            ctx.schedule_editor_preview(Duration::ZERO, self.generation);
        }
        let names = self.read_library_names(ctx);
        Task::batch(flush.into_iter().chain([
            sound,
            self.request_thumbnails(ctx),
            names,
            Self::load_remote_sources(ctx),
        ]))
    }

    pub(super) fn mount_stage_child(&mut self, ctx: &mut RootCtx<'_>) {
        let Some(index) = self
            .selection
            .as_ref()
            .and_then(|selection| selection.child)
        else {
            return;
        };
        if self.route.is_none() {
            let Some(state) = self.child_route_state(ctx) else {
                return;
            };
            // The child panel is inline, so its form state has no overlay.
            self.route = Some((EntryId::new(ROUTE_ID), state));
        }
        self.refresh_stage_child(index, ctx);
    }

    /// Reads the stage child at `index` from the draft again: its row, the
    /// selection and its form, so an edit after any stage write lands on
    /// the child the stage shows.
    pub(super) fn refresh_stage_child(&mut self, index: usize, ctx: &mut RootCtx<'_>) {
        let plugins = ctx.deck().plugins();
        let catalog = plugins.catalog.as_ref();
        let packages = plugins.packages.as_slice();
        let packages_loaded = plugins.loaded;
        let owns_state = self
            .route
            .as_ref()
            .is_some_and(|(_, route)| route.state_ownership == route_sheet::StateOwnership::Owned);
        let children = self.draft.as_ref().map_or_else(Vec::new, |draft| {
            route_children(draft)
                .iter()
                .map(|child| route_child_row(child, catalog, packages, packages_loaded, owns_state))
                .collect()
        });
        let Some((_, route)) = &mut self.route else {
            return;
        };
        route.children = children;
        route.selected = index.min(route.children.len().saturating_sub(1));
        self.sync_route_form(ctx);
        self.face_reads = self.selected_face_reads(ctx.deck().plugins().catalog.as_ref());
    }

    /// The built-in action the editor shows: the selected stage child's,
    /// else the control's.
    pub(in crate::screens::control_editor) fn shown_action<'a>(
        &self,
        catalog: Option<&'a ActionCatalog>,
    ) -> Option<&'a BuiltinAction> {
        let draft = self.draft.as_ref()?;
        match self
            .selection
            .as_ref()
            .and_then(|selection| selection.child)
        {
            Some(index) => builtin_for_action(&route_children(draft).get(index)?.action, catalog),
            None => builtin_action(draft, catalog),
        }
    }

    /// The face contract of what the editor shows: the selected stage
    /// child's own action over its settings, else the control's.
    pub(super) fn selected_face_reads(
        &self,
        catalog: Option<&ActionCatalog>,
    ) -> Option<Vec<FaceRead>> {
        let draft = self.draft.as_ref()?;
        let Some(index) = self
            .selection
            .as_ref()
            .and_then(|selection| selection.child)
        else {
            return builtin_action(draft, catalog)
                .and_then(|action| face_reads(action, draft.controller, &self.canonical));
        };
        let child = route_children(draft).get(index)?;
        let action = builtin_for_action(&child.action, catalog)?;
        match &self.route {
            Some((_, route)) => face_reads(action, child.controller, &route.canonical),
            None => face_reads(
                action,
                child.controller,
                &schema_form::canonical(
                    action.settings.schema(),
                    child.controller,
                    &nested_settings(child),
                ),
            ),
        }
    }

    /// Mount from the Control Desk bridge into the shared right dock.
    pub fn mount_from_host(
        &mut self,
        selection: EditorSelection,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        self.dock_hosted = true;
        self.mount(selection, ctx)
    }

    /// Removes the inline editor when its Control Desk pin disappears.
    /// Guarded navigation has already flushed or refused before this point.
    pub fn unmount_from_host(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        self.dock_hosted = false;
        let sound = self.take_sound_session(ctx, true).1;
        if self.selection.is_none() {
            return sound;
        }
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

    pub(super) fn inspector_target(&self, ctx: &mut RootCtx<'_>) -> Option<inspector::Target> {
        if !self.live_eligible(ctx.deck()) {
            return None;
        }
        let selection = self.selection.as_ref()?;
        let view = ctx.deck().model().authoring.get(&selection.device)?;
        let profile = view.profile(&selection.profile)?;
        let profile = profile.parts();
        let layout = &profile.layout;
        let index = layout
            .parts()
            .pages
            .as_slice()
            .iter()
            .position(|page| page.id == selection.page)?;
        Some(inspector::Target {
            slot: selection.slot.clone(), // clone: the inspector session owns its address.
            page: PageNumber::new(i64::try_from(index + 1).ok()?)?,
            context: match selection.child {
                Some(child) => self
                    .draft
                    .as_ref()
                    .and_then(|draft| route_children(draft).get(child))
                    .and_then(|child| child.id.clone()), // clone: the inspector request owns the child's id.
                None => selected_control(selection, ctx.deck().model())
                    .map(|control| control.parts().id.clone()), // clone: the inspector request owns the selected control's id.
            },
            deployment: myxstream_ipc::dto::plugin::inspector::InspectorDeployment {
                profile_id: selection.profile.clone(), // clone: the inspector request owns the selected profile id.
                page_id: selection.page.clone(), // clone: the inspector request owns the selected page id.
            },
            opener: focus("configure-plugin"),
        })
    }

    pub(in crate::screens::control_editor) fn refresh_sources(&mut self, ctx: &mut RootCtx<'_>) {
        let deck_theme = ctx.deck_art().clone(); // clone: the editor owns its effective palette snapshot.
        let deck = ctx.deck().model();
        self.sources.neutral_palette = self
            .selection
            .as_ref()
            .and_then(|selection| deck.device(&selection.device))
            .is_none_or(|_| {
                crate::model::deck::palette_choice(deck.status.as_ref())
                    == crate::model::deck::PaletteChoice::Neutral
            });
        self.sources.deck_theme = Some(if self.sources.neutral_palette {
            myxstream_artwork::DeckTheme::neutral_ref().clone() // clone: the editor owns its effective palette snapshot.
        } else {
            deck_theme
        });
        self.refresh_colour_picker_palette();
        self.sources.decks = deck
            .devices
            .iter()
            .map(|device| {
                let device = device.parts();
                NamedRow::new(device.device_id.as_str(), device.name.as_str())
            })
            .collect();
        self.sources.virtual_decks = deck
            .devices
            .iter()
            .filter(|device| device.parts().is_virtual)
            .map(|device| {
                let device = device.parts();
                NamedRow::new(device.device_id.as_str(), device.name.as_str())
            })
            .collect();
        self.sources.profiles.clear();
        self.sources.pages.clear();
        if let Some(selection) = &self.selection
            && let Some(view) = deck.authoring.get(&selection.device)
        {
            self.sources.profiles = view
                .profiles
                .iter()
                .map(|profile| {
                    let profile = profile.parts();
                    NamedRow::new(profile.id.as_str(), profile.name.as_str())
                })
                .collect();
            if let Some(profile) = view.profile(&selection.profile) {
                let profile = profile.parts();
                let layout = &profile.layout;
                self.sources.pages = layout
                    .parts()
                    .pages
                    .as_slice()
                    .iter()
                    .enumerate()
                    .map(|(index, page)| {
                        // An unnamed page shows its position.
                        let name = page.name.as_ref().map_or_else(
                            || format!("Page {}", index + 1),
                            |name| name.as_str().to_owned(),
                        );
                        NamedRow::new(page.id.as_str(), &name)
                    })
                    .collect();
            }
        }
        self.sources.targets = audio_targets(ctx);
    }

    fn refresh_colour_picker_palette(&mut self) {
        if let (Some((_, picker)), Some(theme)) =
            (&mut self.colour, self.sources.deck_theme.as_ref())
        {
            picker.palette_changed(&theme.keys);
        }
    }

    pub(in crate::screens::control_editor) fn load_remote_sources(
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::none();
        };
        // clone: the two independent catalogue calls each own a connection handle.
        let applications_handle = handle.clone();
        Task::batch([
            Task::perform(
                applications_handle.call::<ListDesktopApplications>(NoParams {}),
                |result| {
                    Message::ApplicationsLoaded(result.map_or_else(
                        |error| Err(deck_error_text(&error)),
                        |result| {
                            let browser_ids = result.browser_ids.as_slice();
                            let applications: Vec<_> = result
                                .applications
                                .as_slice()
                                .iter()
                                .map(|row| NamedRow::new(row.id.as_str(), row.name.as_str()))
                                .collect();
                            let browsers = result
                                .applications
                                .as_slice()
                                .iter()
                                .filter(|row| browser_ids.contains(&row.id))
                                .map(|row| NamedRow::new(row.id.as_str(), row.name.as_str()))
                                .collect();
                            let ai_agents = result
                                .ai_agents
                                .as_slice()
                                .iter()
                                .map(|row| NamedRow::new(row.id.as_str(), row.name.as_str()))
                                .collect();
                            let mut seen = std::collections::BTreeSet::new();
                            let ai_limits = result
                                .ai_agents
                                .as_slice()
                                .iter()
                                .flat_map(|row| row.limits.as_slice())
                                .filter(|label| seen.insert(label.as_str().to_owned()))
                                .map(|label| NamedRow::new(label.as_str(), label.as_str()))
                                .collect();
                            Ok((applications, browsers, ai_agents, ai_limits))
                        },
                    ))
                },
            ),
            Task::perform(handle.call::<ListHotkeyPresets>(NoParams {}), |result| {
                Message::PresetsLoaded(result.map_or_else(
                    |error| Err(deck_error_text(&error)),
                    |result| {
                        Ok(result
                            .presets
                            .into_vec()
                            .into_iter()
                            .filter_map(|row| {
                                serde_json::to_value(row.hotkey)
                                    .ok()
                                    .map(|hotkey| HotkeyPreset {
                                        group: row.group.as_str().to_owned(),
                                        label: row.label.as_str().to_owned(),
                                        hotkey,
                                    })
                            })
                            .collect())
                    },
                ))
            }),
        ])
    }

    /// The editor is drawn only where the Control Desk docks it (beside
    /// the deck, or below it under 1400 px). While the shell is compact or
    /// recovery it keeps its selection, draft and tab, draws nothing and
    /// takes no input.
    pub(in crate::screens::control_editor) fn ensure_host(&mut self, ctx: &mut RootCtx<'_>) {
        ctx.shortcut_state().inspector_pinned = self.selection.is_some();
    }

    pub(in crate::screens::control_editor) fn reload_from_model(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        // Any delayed commit/preview, and any image import in flight,
        // belongs to the form being replaced.
        self.generation = self.generation.wrapping_add(1);
        self.form_generation = self.generation;
        self.invalidate_import();
        self.submitted.clear();
        self.departed_through = None;
        self.live_preview_wait = None;
        let sound = self.take_sound_session(ctx, true).1;
        let Some(selection) = &mut self.selection else {
            self.clear_form();
            return sound;
        };
        // The reloaded form is at the model's catalogue revision.
        if let Some(view) = ctx.deck().model().authoring.get(&selection.device) {
            selection.revision = view.catalog_revision;
        }
        let selection = &*selection;
        let control = selected_control(selection, ctx.deck().model()).cloned();
        let mut notes = if control
            .as_ref()
            .zip(self.source_control.as_ref())
            .is_some_and(|(next, previous)| {
                next.parts().id == previous.parts().id
                    && next.parts().action == previous.parts().action
            }) {
            self.fields.take_notes()
        } else {
            std::collections::BTreeMap::new()
        };
        let previous = std::mem::take(&mut self.canonical);
        self.source_control.clone_from(&control);
        self.model_seen.clone_from(&control);
        self.draft = control.and_then(|control| ControlSpec::try_from(control).ok());
        self.fields.reset();
        self.preview_face = None;
        self.native_title_limit = NativeTitleLimit::Pending;
        self.preview_error = false;
        self.selected_index = 0;
        self.selected_gesture = 0;
        // Keep the preceding State-row faces until their replacements
        // arrive. A Show State echo must not flash a faceless rail between
        // the model reload and preview replies.
        self.thumbnails = None;
        self.dirty = false;
        self.draft_commit_pending = false;
        self.last_committed_field = None;
        self.close_after_write = false;
        self.remove_after_write = false;
        self.conflict = false;
        self.save = if ctx.deck().model().is_connected() {
            SaveState::Clean
        } else {
            SaveState::Offline
        };
        self.refresh_sources(ctx);
        self.refresh_form(ctx);
        notes.retain(|key, _| {
            self.canonical
                .get(key)
                .is_some_and(|value| previous.get(key) == Some(value))
        });
        self.fields.set_notes(notes);
        // A stage child's form is read from the reloaded draft too, so an
        // edit after a stage write lands on the child the stage shows.
        if let Some(child) = self
            .selection
            .as_ref()
            .and_then(|selection| selection.child)
            && self.route.is_some()
        {
            self.refresh_stage_child(child, ctx);
        }
        sound
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one ordered reconciliation protects editor writes, echoes and external changes"
    )]
    pub(in crate::screens::control_editor) fn model_changed(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.selection.is_none() {
            return Task::none();
        }
        // Device-backed selects are global model sources, not properties of
        // the selected control. Refresh them even when that control is
        // unchanged or the local draft is dirty.
        self.refresh_sources(ctx);
        let Some(selection) = &self.selection else {
            return Task::none();
        };
        // clone: the record outlives this read of the model.
        self.model_seen = selected_control(selection, ctx.deck().model()).cloned();
        if !ctx.deck().model().is_connected() {
            self.save = SaveState::Offline;
            return Task::none();
        }
        let Some(selection) = &self.selection else {
            return Task::none();
        };
        let deck = ctx.deck().model();
        let (catalog_revision, content_revision, echoed) = deck
            .authoring
            .get(&selection.device)
            .map(|view| {
                (
                    Some(view.catalog_revision),
                    Some(view.display_catalog_revision()),
                    Some(view.revision),
                )
            })
            .unwrap_or_default();
        let incoming = selected_control(selection, deck).cloned();
        let source_changed = incoming.as_ref() != self.source_control.as_ref();
        let incoming_spec = incoming
            .clone() // clone: the comparison converts its own copy.
            .and_then(|control| ControlSpec::try_from(control).ok());
        let own_echo = self.retire_submitted(incoming_spec.as_ref(), content_revision);
        let accepted_revision = if own_echo || !source_changed {
            catalog_revision
        } else {
            content_revision
        };
        if let (Some(selection), Some(revision)) = (&mut self.selection, accepted_revision)
            && (!source_changed || own_echo)
        {
            // An unrelated change, or our own echo while the user keeps
            // typing (`DA:4533-4537`): the form is at the current revision.
            selection.revision = selection.revision.max(revision);
        }
        if self.submitted.is_empty() && self.save == SaveState::AwaitingEcho {
            self.save = SaveState::Clean;
        }
        if own_echo {
            self.source_control = incoming;
            self.edit_echoed(echoed, ctx);
            if self.submitted.is_empty()
                && !self.dirty
                && !self.write_in_flight()
                && !matches!(
                    self.save,
                    SaveState::Invalid(_) | SaveState::Conflict | SaveState::Error(_)
                )
            {
                self.save = SaveState::Clean;
            }
            return Task::none();
        }
        let Some(selection) = &self.selection else {
            return Task::none();
        };
        if source_changed && catalog_revision.is_some_and(|revision| revision < selection.revision)
        {
            // An acknowledged older write can reach the root after a newer
            // reply. Its snapshot must not replace the newest local draft.
            return Task::none();
        }
        if self.dirty
            && source_changed
            && catalog_revision.is_some_and(|revision| revision > selection.revision)
        {
            self.conflict = true;
            if !self.invalid() {
                self.save = SaveState::Conflict;
            }
            return Task::none();
        }
        let live = self.live_state(ctx.deck());
        if live != self.last_live {
            self.last_live = live;
            if self.tab == Tab::Action {
                // The Action tab's preview follows the live state.
                ctx.schedule_editor_preview(KEY_PREVIEW_DELAY, self.generation);
            }
        }
        let mut form_task = Task::none();
        if self.dirty || !source_changed {
            self.refresh_form(ctx);
        } else {
            // A control appearing under the pinned
            // editor (a drop pins before `liveEdit` lands) has no live face
            // until the deck presents it; preview it at once.
            let appeared = self.source_control.is_none() && incoming.is_some();
            let tab = self.tab;
            let state = self.selected_index;
            let gesture = self.selected_gesture;
            form_task = self.reload_from_model(ctx);
            self.tab = tab;
            self.selected_index = state.min(self.state_count().saturating_sub(1));
            self.selected_gesture = gesture.min(2);
            self.refresh_editor_projections(ctx);
            // Another client's edit reloads the clean form.
            let delay = if appeared && self.host_live_face.is_none() {
                Duration::ZERO
            } else {
                KEY_PREVIEW_DELAY
            };
            ctx.schedule_editor_preview(delay, self.generation);
        }
        if self.icons.is_open() {
            // Mirror only: the open library asked for the list once
            // (a model change while the request is in flight must not send
            // it again).
            return Task::batch([form_task, self.sync_icon_packs(false, ctx)]);
        }
        form_task
    }

    pub(crate) fn provider_settings_changed(
        &mut self,
        change: &myxstream_ipc::dto::deck::notifications::ControlSettingsChangedParams,
    ) {
        let Some(selection) = &self.selection else {
            return;
        };
        if selection.device != change.device_id || selection.profile != change.profile_id {
            return;
        }
        let Some(source) = &mut self.source_control else {
            return;
        };
        let root = source.parts().id == change.control_id;
        // clone: the earlier fields distinguish an authored edit from an echo.
        let Some(previous) = source.find(&change.control_id).cloned() else {
            return;
        };
        if !source.apply_provider_settings(change) {
            return;
        }
        for spec in self
            .draft
            .iter_mut()
            .chain(self.submitted.iter_mut().map(|edit| &mut edit.control))
        {
            crate::screens::control_values::rebase(spec, &previous, root, change);
        }
    }

    pub(super) fn retire_submitted(
        &mut self,
        incoming: Option<&ControlSpec>,
        catalog_revision: Option<Revision>,
    ) -> bool {
        let mut own_echo = false;
        if let Some(catalog_revision) = catalog_revision {
            self.submitted.retain(|submitted| {
                let retire = submitted
                    .revision
                    .is_some_and(|revision| revision <= catalog_revision);
                if retire && incoming == Some(&submitted.control) {
                    own_echo = true;
                }
                !retire
            });
        }
        if !own_echo
            && let Some(submitted) = incoming.and_then(|incoming| {
                self.submitted.iter_mut().find(|submitted| {
                    submitted.revision.is_none() && &submitted.control == incoming
                })
            })
        {
            submitted.echoed = true;
            own_echo = true;
        }
        own_echo
    }

    pub(in crate::screens::control_editor) fn acknowledge_submitted(
        &mut self,
        generation: u64,
        revision: Revision,
        changed: bool,
    ) {
        self.submitted.retain_mut(|submitted| {
            if submitted.generation != generation {
                return true;
            }
            if changed && !submitted.echoed {
                submitted.revision = Some(revision);
                return true;
            }
            false
        });
    }

    pub(in crate::screens::control_editor) fn clear_form(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.form_generation = self.generation;
        self.invalidate_import();
        self.draft = None;
        self.source_control = None;
        self.model_seen = None;
        self.fields.reset();
        self.canonical.clear();
        self.unconfigured_hint = None;
        self.dirty = false;
        self.draft_commit_pending = false;
        self.last_committed_field = None;
        self.close_after_write = false;
        self.remove_after_write = false;
        self.conflict = false;
        self.save = SaveState::Clean;
        self.colour = None;
        self.route = None;
        self.icons.close();
        self.sound = None;
        self.sound_file_pending = false;
        self.rail_projection = None;
        self.face_reads = None;
        self.thumbnail_faces.clear();
        self.thumbnails = None;
        self.gesture_list = None;
        self.gesture_fields.reset();
        self.gesture_canonical.clear();
        self.icon_entry = None;
        self.icon_confirm = None;
        self.field_entry = None;
        self.field_file = None;
        self.confirm = None;
        self.menu = None;
        self.preview_face = None;
        self.host_live_face = None;
        self.host_face_revision = None;
        self.face_floor = None;
        self.live_preview_wait = None;
        self.mount_preview_generation = None;
        self.command_probe_generation = None;
        // Dispatched writes still own their original address after the form closes.
        self.submitted.clear();
        self.departed_through = None;
        self.preview_error = false;
        self.removing = false;
    }

    pub(super) fn refresh_form(&mut self, ctx: &mut RootCtx<'_>) {
        self.unconfigured_hint = None;
        if let (Some(draft), Some(schema)) = (
            self.draft.as_ref(),
            editor_schema(self.draft.as_ref(), ctx.deck().plugins().catalog.as_ref()),
        ) {
            let stored = stored_settings(draft);
            self.canonical = schema_form::canonical(schema, draft.controller, &stored);
            self.unconfigured_hint = schema
                .fields()
                .iter()
                .find(|field| {
                    field.kind == myxstream_actions::schema::FieldType::Target
                        && field.applies_to(draft.controller)
                        && field
                            .key
                            .as_ref()
                            .is_some_and(|key| !stored.contains_key(key))
                })
                .map(|field| {
                    field
                        .placeholder
                        // clone: the editor retains its own hint after the catalogue borrow ends.
                        .clone()
                        .unwrap_or_else(|| "Choose a channel".to_owned())
                });
            self.fields.sync(schema, draft.controller, &self.canonical);
        } else {
            self.canonical.clear();
        }
        self.sync_derived(ctx);
    }

    /// What follows the canonical settings: the hotkey fields' display text
    /// (`hotkeyDisplay`) and the rail's "when" lines naming the target.
    pub(super) fn sync_derived(&mut self, ctx: &mut RootCtx<'_>) {
        self.sources.hotkey_display.clear();
        if let Some(schema) =
            editor_schema(self.draft.as_ref(), ctx.deck().plugins().catalog.as_ref())
        {
            for field in schema.fields() {
                if field.kind == myxstream_actions::schema::FieldType::Hotkey
                    && let Some(key) = field.key.as_deref()
                {
                    let shown = self
                        .canonical
                        .get(key)
                        .map_or_else(String::new, hotkey_text::display);
                    self.sources.hotkey_display.insert(key.to_owned(), shown);
                }
            }
        }
        self.refresh_editor_projections(ctx);
    }

    /// Rebuilds what follows the draft and the catalogue: the rail's rows
    /// (one per effective state), the face contract, and the
    /// gesture cards, which exist only for a stored gesture action.
    /// A declared gesture choice is a
    /// select in the Action form instead.
    #[expect(
        clippy::too_many_lines,
        reason = "state names, run lines and face projections are refreshed atomically"
    )]
    pub(in crate::screens::control_editor) fn refresh_editor_projections(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) {
        self.double_press_note = double_press_note(ctx.deck().model().double_press_seconds);
        let Some(draft) = self.draft.as_ref() else {
            self.rail_projection = None;
            self.face_reads = None;
            self.gesture_list = None;
            return;
        };
        let selected_child = self
            .selection
            .as_ref()
            .and_then(|selection| selection.child)
            .and_then(|index| route_children(draft).get(index));
        let active_state = selected_child
            .is_none()
            .then(|| self.live_state(ctx.deck()))
            .flatten();
        let plugins = ctx.deck().plugins();
        let catalog = plugins.catalog.as_ref();
        let packages = plugins.packages.as_slice();
        let packages_loaded = plugins.loaded;
        let manifest = selected_child
            .and_then(|child| builtin_for_action(&child.action, catalog))
            .or_else(|| builtin_action(draft, catalog));
        let settings = selected_child
            .and_then(|_| self.route.as_ref().map(|(_, route)| &route.canonical))
            .unwrap_or(&self.canonical);
        let stored = selected_child.map_or_else(
            || {
                draft
                    .states
                    .as_ref()
                    .map_or(0, |states| states.as_slice().len())
            },
            |child| {
                child
                    .states
                    .as_ref()
                    .map_or(0, |states| states.as_slice().len())
            },
        );
        let names = if let Some(action) = manifest {
            effective_states(action, settings)
                .0
                .iter()
                .map(|state| state.name.as_str().to_owned())
                .collect()
        } else if let Some(action) =
            selected_child.and_then(|child| plugin_action_for_ref(&child.action, catalog))
        {
            action
                .states
                .as_slice()
                .iter()
                .enumerate()
                .map(|(index, state)| {
                    myxstream_widgets::deck::state_name(
                        state
                            .name
                            .as_ref()
                            .map(myxstream_ipc::types::ExternalText::as_str),
                        index,
                    )
                })
                .collect()
        } else {
            state_names(draft, catalog, settings, stored)
        };
        let switch_rows = manifest
            .and_then(|action| action.children.as_ref())
            .and_then(|children| children.children().lists.as_ref())
            .map(|selector| {
                selector
                    .options
                    .iter()
                    .enumerate()
                    .filter_map(|(index, option)| {
                        let value = option.value.as_i64()?;
                        let count = route_children(draft)
                            .iter()
                            .filter(|child| {
                                matches!(
                                    &child.container,
                                    Patch::Set(container)
                                        if matches!(container.list, Patch::Set(list) if list.get() == value)
                                )
                            })
                            .count();
                        let ordinal = if index == 0 { "first" } else { "second" };
                        Some((
                            // clone: the rail projection owns the manifest row label.
                            option.label.clone(),
                            format!(
                                "Runs the {ordinal} row · {count} {}",
                                if count == 1 { "action" } else { "actions" }
                            ),
                        ))
                    })
                    .collect::<Vec<_>>()
            });
        // `States[]` carries the per-state "when" templates; an alternative
        // list has none.
        let base = manifest.is_some_and(|action| effective_states(action, settings).1);
        let count = names.len().min(stored);
        if self.selected_index >= count {
            self.selected_index = 0;
        }
        let target_name = self.target_name();
        let rail_rows = (0..count)
            .map(|index| StateRailRowVm {
                name: switch_rows
                    .as_ref()
                    .and_then(|rows| rows.get(index))
                    .map_or_else(
                        || {
                            names
                                .get(index)
                                .cloned()
                                .unwrap_or_else(|| format!("State {}", index + 1))
                        },
                        |(name, _)| {
                            // clone: the rail row owns the projected switch label.
                            name.clone()
                        },
                    ),
                when: switch_rows
                    .as_ref()
                    .and_then(|rows| rows.get(index))
                    .map_or_else(
                        || {
                            manifest
                                .filter(|_| base)
                                .and_then(|action| action.presentation.as_ref())
                                .and_then(|presentation| {
                                    presentation.state_when.as_slice().get(index)
                                })
                                .map_or_else(String::new, |when| {
                                    // `keyStateWhen` names "Target" without one (`DA:486`).
                                    when.as_str()
                                        .replace("{target}", target_name.unwrap_or("Target"))
                                })
                        },
                        |(_, line)| {
                            // clone: the rail row owns the projected run description.
                            line.clone()
                        },
                    ),
                selected: index == self.selected_index,
                active: active_state == Some(index),
                // clone: the row shares the cached thumbnail (a reference count).
                thumbnail: self.thumbnail_faces.get(index).cloned().flatten(),
            })
            .collect();
        self.rail_projection = Some(state_rail_projection(StateRailVm { rows: rail_rows }));
        self.thumbnail_faces.resize(count, None);
        self.face_reads = self.selected_face_reads(catalog);

        let (name, provider, _) = action_labels(draft, catalog, packages, packages_loaded);
        let gestures = draft.gestures.as_ref();
        let mut gesture_rows = vec![GestureRowVm {
            gesture: 0,
            slot: "single".to_owned(),
            label: "Press".to_owned(),
            action_name: name.to_owned(),
            meta: provider.to_owned(),
            empty: false,
            selectable: true,
        }];
        gesture_rows.extend(secondary_gesture_rows(
            gestures,
            manifest,
            catalog,
            packages,
            packages_loaded,
        ));
        if !gesture_rows
            .iter()
            .any(|row| row.gesture == self.selected_gesture)
        {
            self.selected_gesture = 0;
        }
        self.gesture_list = Some(gesture_projection(GestureVm { rows: gesture_rows }));
        let child = gesture_action(self.draft.as_ref(), self.selected_gesture).cloned();
        if let Some(child) = child
            && let Some(schema) =
                builtin_for_action(&child.action, catalog).map(|action| action.settings.schema())
        {
            self.gesture_canonical =
                schema_form::canonical(schema, child.controller, &nested_settings(&child));
            self.gesture_fields
                .sync(schema, child.controller, &self.gesture_canonical);
        } else {
            self.gesture_canonical.clear();
            self.gesture_fields.reset();
        }
    }
}

#[cfg(test)]
mod impl_tests;
